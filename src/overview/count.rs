//! How many source files a tree holds, and the language most are in: the
//! whole tree where it is small, else a part that stands for it.
//!
//! The walk shares its entries out: at each folder, every folder below gets
//! as many as its neighbours, so no part of a big tree is counted alone
//! because its name comes first. Wherever the walk stops, what it has counted
//! is spread over the tree. Its order depends on the tree alone.

use std::cmp::{Ordering, Reverse};
use std::collections::HashMap;
use std::ffi::OsString;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Instant;

use ignore::{DirEntry, WalkBuilder, WalkState};

use super::{Deadline, OutOfTime};
use crate::folders;
use tilth_core::program::canonical;
use tilth_core::program::detection::read_prefix;
use tilth_core::program::source::{OpenFile, into_text, strip_bom};
use tilth_core::program::table::spec;
use tilth_core::program::walk::{base_walk_builder, narrow};
use tilth_core::{FileType, Lang, WalkConfig, detect_file_type, detect_file_type_with_content};

/// How many folders are listed at a time, on the walk's threads. The folders
/// of one round are chosen before any of them is read, so fewer would share
/// out better, and more would run faster.
const ROUND: usize = 64;

/// How many folders are listed on threads: starting those takes longer than
/// listing fewer.
const WORTH_THREADS: usize = 48;

/// How many files of an ending that languages share are read to settle it.
const VOTES: usize = 9;

/// How much of each of those files is read, from its start.
const VOTE_BYTES: usize = 64 * 1024;

/// Source files per language, from a walk of the whole tree that may stop
/// at its cap or its deadline.
pub(super) struct SourceCount {
    by_lang: HashMap<Lang, Files>,
    /// The language of each ending that several share.
    settled: HashMap<OsString, Lang>,
    /// Why the walk stopped.
    pub(super) end: WalkEnd,
}

/// The files of one language.
#[derive(Default)]
struct Files {
    /// Those outside every folder of generated or other people's code.
    own: usize,
    all: usize,
}

impl SourceCount {
    /// The language of the most files, and how many are in it. Generated and
    /// other people's files have a say only where there are no others. A tie
    /// goes to the name first in alphabetical order, since the map iterates in a
    /// random one.
    pub(super) fn primary(&self) -> Option<(Lang, usize)> {
        let has_own = self.by_lang.values().any(|files| files.own > 0);
        let rank = |lang, files: &Files| {
            let counted = if has_own { files.own } else { files.all };
            (Reverse(counted), spec(lang).display)
        };
        let counts = self.by_lang.iter();
        let (&lang, files) = counts.min_by_key(|&(&lang, files)| rank(lang, files))?;
        Some((lang, files.all))
    }

    /// The language of the source file at `path`, as this count has it.
    pub(super) fn language(&self, path: &Path) -> Option<Lang> {
        let FileType::Code(lang) = detect_file_type(path) else {
            return None;
        };
        let settled = path.extension().and_then(|ending| self.settled.get(ending));
        Some(settled.copied().unwrap_or(lang))
    }
}

/// Why the walk of the file count stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WalkEnd {
    /// It looked at every entry, so the count is exact.
    Finished,
    /// It reached its cap with entries left, so the count is a lower bound,
    /// as it is on every run over a tree that large.
    Cap,
    /// Its deadline passed with entries left, so the count is a lower bound
    /// a faster run would have raised.
    Deadline,
}

/// Count the source files under `root` by the walk policy every search
/// uses. The walk looks at no more than `cap` entries and stops at
/// `deadline`, so a huge tree stays within the overview's time limit and
/// its count reads as a lower bound. `Err` when the deadline had passed
/// before the walk began.
pub(super) fn count_sources(
    root: &Path,
    walk: WalkConfig,
    cap: usize,
    deadline: Deadline,
) -> Result<SourceCount, OutOfTime> {
    if deadline.passed() {
        return Err(OutOfTime);
    }
    let mut files = Vec::new();
    let mut end = visit(root, walk, cap, deadline, &mut files);

    let mut by_ending: HashMap<(Lang, OsString), Vec<&Path>> = HashMap::new();
    let mut by_lang: HashMap<Lang, Files> = HashMap::new();
    let mut add = |lang, is_own: bool| {
        let files = by_lang.entry(lang).or_default();
        files.all += 1;
        files.own += usize::from(is_own);
    };
    for file in &files {
        match file.path.extension() {
            Some(ending) if spec(file.lang).by_content.is_some() => {
                let ending = (file.lang, ending.to_owned());
                by_ending.entry(ending).or_default().push(&file.path);
            }
            _ => add(file.lang, file.is_own),
        }
    }
    let mut settled = HashMap::new();
    let mut by_ending: Vec<_> = by_ending.into_iter().collect();
    by_ending.sort_unstable_by(|((_, a), _), ((_, b), _)| a.cmp(b));
    for ((lang, ending), paths) in by_ending {
        let Ok(lang) = settle(lang, &paths, deadline) else {
            end = WalkEnd::Deadline;
            break;
        };
        settled.insert(ending, lang);
    }
    let shares_ending = |file: &&File| spec(file.lang).by_content.is_some();
    for file in files.iter().filter(shares_ending) {
        let ending = file.path.extension();
        let lang = ending.and_then(|ending| settled.get(ending));
        add(lang.copied().unwrap_or(file.lang), file.is_own);
    }
    Ok(SourceCount {
        by_lang,
        settled,
        end,
    })
}

/// The language of the files at `paths`, whose shared ending gives them
/// `lang`: the one that most of a few of them hold, read from all over the
/// tree. A header says by its content whose it is.
fn settle(lang: Lang, paths: &[&Path], deadline: Deadline) -> Result<Lang, OutOfTime> {
    let mut votes: HashMap<Lang, usize> = HashMap::new();
    let step = paths.len().div_ceil(VOTES).max(1);
    for path in paths.iter().step_by(step) {
        if deadline.passed() {
            return Err(OutOfTime);
        }
        let Some(text) = start_of(path) else {
            continue;
        };
        if let FileType::Code(lang) = detect_file_type_with_content(path, strip_bom(&text)) {
            *votes.entry(lang).or_default() += 1;
        }
    }
    let votes = votes.into_iter();
    let most = votes.min_by_key(|&(lang, votes)| (Reverse(votes), spec(lang).display));
    Ok(most.map_or(lang, |(lang, _)| lang))
}

/// The first [`VOTE_BYTES`] of the file at `path`, `None` when they are no text.
fn start_of(path: &Path) -> Option<String> {
    let mut file = OpenFile::open(path).ok()??;
    let start = read_prefix(file.reader().ok()?, VOTE_BYTES).ok()?;
    into_text(start)
}

/// A source file the walk came to.
struct File {
    path: PathBuf,
    /// By its name alone.
    lang: Lang,
    /// Whether it is outside every folder of generated or other people's code.
    is_own: bool,
}

/// Collects into `files` the source files under `root`, in the order their
/// folders are reached.
fn visit(
    root: &Path,
    walk: WalkConfig,
    cap: usize,
    deadline: Deadline,
    files: &mut Vec<File>,
) -> WalkEnd {
    let lister = Lister::new(root, walk, cap);
    let mut tree = Tree::new(root);
    let mut seen = 1; // The root.
    loop {
        let round = tree.next_round();
        if round.is_empty() {
            return WalkEnd::Finished;
        }
        let paths: Vec<&Path> = round.iter().map(|&at| &*tree.folders[at].path).collect();
        let mut listed = lister.list(&paths, deadline);
        let is_cut = share_out(&mut listed.entries, cap - seen);
        for (at, entries) in round.into_iter().zip(listed.entries) {
            let is_own = tree.folders[at].is_own;
            for entry in entries {
                seen += 1;
                tree.count(at);
                if entry.is_dir {
                    tree.add(at, entry.path);
                } else if let FileType::Code(lang) = detect_file_type(&entry.path) {
                    let path = entry.path;
                    let is_own = is_own && !is_build_rule(&path);
                    files.push(File { path, lang, is_own });
                }
            }
        }
        if is_cut {
            return WalkEnd::Cap;
        }
        if !listed.is_whole {
            return WalkEnd::Deadline;
        }
    }
}

/// Cuts the entries of a round's folders to `left` in all, and says whether it
/// had to. Each folder has an equal share, and what a small one does not use
/// goes to the larger ones, so one of thousands of files leaves room for the
/// rest.
fn share_out(folders: &mut [Vec<Entry>], mut left: usize) -> bool {
    let is_over = folders.iter().map(Vec::len).sum::<usize>() > left;
    if is_over {
        let mut by_size: Vec<&mut Vec<Entry>> = folders.iter_mut().collect();
        by_size.sort_by_key(|entries| entries.len());
        let mut waiting = by_size.len();
        for entries in by_size {
            entries.truncate(left / waiting);
            left -= entries.len();
            waiting -= 1;
        }
    }
    is_over
}

/// Whether the file at `path` tells Unreal how to build a module or a program:
/// C#, beside code that is not.
fn is_build_rule(path: &Path) -> bool {
    let name = path.file_name().and_then(|name| name.to_str());
    name.is_some_and(|name| name.ends_with(".Build.cs") || name.ends_with(".Target.cs"))
}

/// The folders the walk knows of, and how many entries it has looked at below
/// each.
struct Tree {
    folders: Vec<Folder>,
    /// Folders of generated or other people's code, each with the one it is
    /// in: they wait until the walk has listed all others.
    aside: Vec<(usize, PathBuf)>,
}

struct Folder {
    path: PathBuf,
    /// The folder it is in, by its place in the tree, as is each of `below`.
    above: Option<usize>,
    below: Vec<usize>,
    is_own: bool,
    is_listed: bool,
    /// How many folders are still to be listed: it, and those below it.
    unlisted: usize,
    /// How many entries below it the walk has looked at.
    seen: usize,
}

impl Tree {
    fn new(root: &Path) -> Self {
        let mut tree = Self {
            folders: Vec::new(),
            aside: Vec::new(),
        };
        tree.put(None, root.to_path_buf(), true);
        tree
    }

    /// Adds the folder at `path`, found in the one at `above`.
    fn add(&mut self, above: usize, path: PathBuf) {
        let is_own = self.folders[above].is_own;
        if is_own && path.file_name().is_some_and(folders::is_foreign) {
            self.aside.push((above, path));
        } else {
            self.put(Some(above), path, is_own);
        }
    }

    fn put(&mut self, above: Option<usize>, path: PathBuf, is_own: bool) {
        let at = self.folders.len();
        self.folders.push(Folder {
            path,
            above,
            below: Vec::new(),
            is_own,
            is_listed: false,
            unlisted: 0,
            seen: 0,
        });
        if let Some(above) = above {
            self.folders[above].below.push(at);
        }
        self.each_around(at, |folder| folder.unlisted += 1);
    }

    /// Counts an entry in the folder at `at`.
    fn count(&mut self, at: usize) {
        self.each_around(at, |folder| folder.seen += 1);
    }

    /// Changes the folder at `at` and each it is in.
    fn each_around(&mut self, at: usize, mut change: impl FnMut(&mut Folder)) {
        let mut next = Some(at);
        while let Some(at) = next {
            change(&mut self.folders[at]);
            next = self.folders[at].above;
        }
    }

    /// The folders to list next, none when all are listed.
    fn next_round(&mut self) -> Vec<usize> {
        if self.folders[0].unlisted == 0 {
            for (above, path) in std::mem::take(&mut self.aside) {
                self.put(Some(above), path, false);
            }
        }
        let mut round = Vec::new();
        while round.len() < ROUND
            && let Some(at) = self.next()
        {
            self.folders[at].is_listed = true;
            // Its own share, so the next one of the round is found elsewhere.
            self.each_around(at, |folder| {
                folder.unlisted -= 1;
                folder.seen += 1;
            });
            round.push(at);
        }
        round
    }

    /// The folder whose turn it is: from the root down, the one the walk has
    /// looked at least below. Of several, it is the one found first.
    fn next(&self) -> Option<usize> {
        let mut at = 0;
        while self.folders[at].is_listed {
            let below = self.folders[at].below.iter().copied();
            let open = below.filter(|&at| self.folders[at].unlisted > 0);
            at = open.min_by_key(|&at| self.folders[at].seen)?;
        }
        Some(at)
    }
}

/// Lists folders by the walk policy every search uses.
///
/// Of a very large folder it keeps the first `most` entries by name, whatever
/// order they come in, so what it gives depends on the tree alone. It has to
/// look at every name for that, and a walk on threads holds a folder's names
/// itself before it hands them over, up to the deadline. Where the deadline
/// passes first, it gives those it came to by then, which differ from run to
/// run. It looks at the clock between entries: a call into the file system
/// that blocks, and the search of a folder for ignore files, are not cut short.
struct Lister {
    root: PathBuf,
    /// A walk of the root's own entries. Its filter reads each ignore file
    /// once, however many walks are made of it.
    builder: WalkBuilder,
    /// The volume of the root: a walk does not leave it.
    volume: Option<Volume>,
    /// The most entries of one folder it gives.
    most: usize,
    /// Set once the deadline has passed, so the filter takes nothing more.
    is_late: Arc<AtomicBool>,
}

/// What a folder holds.
struct Entry {
    path: PathBuf,
    is_dir: bool,
}

impl Entry {
    fn by_name(&self, other: &Self) -> Ordering {
        self.path.file_name().cmp(&other.path.file_name())
    }
}

struct Listed {
    /// The entries of each folder, by name.
    entries: Vec<Vec<Entry>>,
    /// Whether that is all of them: the time was enough.
    is_whole: bool,
}

impl Listed {
    /// Adds `entry` of the folder at `at`, and drops the last by name where
    /// that folder has twice the `most` to keep.
    fn push(&mut self, at: usize, entry: Entry, most: usize) {
        let entries = &mut self.entries[at];
        entries.push(entry);
        if entries.len() >= most.saturating_mul(2).max(2) {
            entries.select_nth_unstable_by(most, Entry::by_name);
            entries.truncate(most);
        }
    }

    /// The threads find entries in any order, and so do some file systems.
    fn sorted(mut self, most: usize) -> Self {
        for entries in &mut self.entries {
            entries.sort_unstable_by(Entry::by_name);
            entries.truncate(most);
        }
        self
    }
}

impl Lister {
    fn new(root: &Path, walk: WalkConfig, most: usize) -> Self {
        let mut builder = base_walk_builder(root, walk);
        let is_late = Arc::new(AtomicBool::new(false));
        let late = Arc::clone(&is_late);
        narrow(&mut builder, root, walk, move |_| !late.load(Relaxed));
        // `leads_away` sees to the volume, once for each folder.
        builder.max_depth(Some(1)).same_file_system(false);
        // The walker reads 0 as "choose for me".
        builder.threads(walk.threads.map_or(0, NonZeroUsize::get));
        Self {
            root: root.to_path_buf(),
            builder,
            volume: volume(root),
            most,
            is_late,
        }
    }

    fn list(&self, folders: &[&Path], deadline: Deadline) -> Listed {
        let mut builder = self.builder.clone();
        // The walk always lists its root again.
        for folder in folders.iter().filter(|folder| **folder != self.root) {
            builder.add(folder);
        }
        let place: HashMap<&Path, usize> = folders.iter().copied().zip(0..).collect();
        let mut listed = Listed {
            entries: folders.iter().map(|_| Vec::new()).collect(),
            is_whole: true,
        };
        if folders.len() < WORTH_THREADS {
            for entry in builder.build().flatten() {
                if deadline.passed() {
                    listed.is_whole = false;
                    break;
                }
                if let Some((at, entry)) = self.found(entry, &place) {
                    listed.push(at, entry, self.most);
                }
            }
            return listed.sorted(self.most);
        }
        let (sender, receiver) = mpsc::channel();
        std::thread::scope(|scope| {
            let (place, is_late) = (&place, &*self.is_late);
            scope.spawn(move || {
                builder.build_parallel().run(|| {
                    let sender = sender.clone();
                    Box::new(move |entry| {
                        if is_late.load(Relaxed) {
                            return WalkState::Quit;
                        }
                        if let Some(found) = entry.ok().and_then(|entry| self.found(entry, place)) {
                            // It fails only without a receiver, which outlives the walk.
                            let _ = sender.send(found);
                        }
                        WalkState::Continue
                    })
                });
            });
            loop {
                // A thread hands over a folder's entries once it has them all,
                // so the deadline may pass before the first comes.
                let left = deadline.at.saturating_duration_since(Instant::now());
                let found = match receiver.recv_timeout(left) {
                    Err(RecvTimeoutError::Timeout) if !deadline.passed() => {
                        receiver.recv().map_err(|_| RecvTimeoutError::Disconnected)
                    }
                    found => found,
                };
                match found {
                    Err(RecvTimeoutError::Disconnected) => break,
                    Ok((at, entry)) if !deadline.passed() => listed.push(at, entry, self.most),
                    _ => {
                        is_late.store(true, Relaxed);
                        listed.is_whole = false;
                        break;
                    }
                }
            }
            // The threads need not send to the end.
            drop(receiver);
        });
        listed.sorted(self.most)
    }

    /// `entry` with the folder of `place` it is in. `None` for what is neither a
    /// file nor a folder the walk may enter.
    fn found(&self, entry: DirEntry, place: &HashMap<&Path, usize>) -> Option<(usize, Entry)> {
        if entry.depth() != 1 {
            return None;
        }
        let at = *place.get(entry.path().parent()?)?;
        let kind = entry.file_type()?;
        let is_dir = kind.is_dir();
        let is_counted = kind.is_file() || is_dir && !self.leads_away(&entry);
        let path = entry.into_path();
        is_counted.then_some((at, Entry { path, is_dir }))
    }

    /// Whether the folder `entry` is on another volume, or a link to a folder
    /// it is in. One walk sees to both itself, but not one per folder.
    fn leads_away(&self, entry: &DirEntry) -> bool {
        let path = entry.path();
        let is_link = entry.path_is_symlink();
        if (is_link || cfg!(unix)) && volume(path) != self.volume {
            return true;
        }
        is_link
            && canonical::path(path).is_ok_and(|target| {
                let around = path.parent().and_then(|dir| canonical::path(dir).ok());
                around.is_some_and(|around| around.starts_with(target))
            })
    }
}

#[cfg(unix)]
type Volume = u64;
#[cfg(not(unix))]
type Volume = OsString;

/// What tells the volume of the folder at `path` from others.
#[cfg(unix)]
fn volume(path: &Path) -> Option<Volume> {
    use std::os::unix::fs::MetadataExt as _;
    std::fs::metadata(path).ok().map(|data| data.dev())
}

/// What tells the volume of the folder at `path` from others: its drive.
#[cfg(not(unix))]
fn volume(path: &Path) -> Option<Volume> {
    let path = canonical::path(path).ok()?;
    let drive = path.components().next()?;
    Some(drive.as_os_str().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A folder's entries were all collected before the cap was looked at.
    #[test]
    fn a_very_large_folder_gives_its_first_names_alone() {
        let entry = |name: usize| Entry {
            path: PathBuf::from(format!("{name:04}")),
            is_dir: false,
        };
        let mut listed = Listed {
            entries: vec![Vec::new()],
            is_whole: true,
        };
        // Each number under 1,000 once, in no order.
        for n in 0..1000 {
            listed.push(0, entry(n * 387 % 1000), 10);
            assert!(listed.entries[0].len() < 20, "{}", listed.entries[0].len());
        }
        let names: Vec<PathBuf> = (0..10).map(|n| entry(n).path).collect();
        let kept = listed.sorted(10).entries.remove(0);
        assert_eq!(kept.into_iter().map(|e| e.path).collect::<Vec<_>>(), names);
    }

    /// A walk whose deadline has passed takes no entry, on threads or not.
    #[test]
    fn a_late_walk_lists_nothing_more() {
        let tmp = tempfile::tempdir().unwrap();
        let folders: Vec<PathBuf> = (0..WORTH_THREADS)
            .map(|n| tmp.path().join(n.to_string()))
            .collect();
        for folder in &folders {
            std::fs::create_dir(folder).unwrap();
            std::fs::write(folder.join("a.py"), "").unwrap();
        }
        let paths: Vec<&Path> = folders.iter().map(|folder| &**folder).collect();
        for paths in [&paths[..1], &paths] {
            let count = |deadline| {
                let lister = Lister::new(tmp.path(), WalkConfig::default(), 10);
                let listed = lister.list(paths, deadline);
                (listed.entries.iter().flatten().count(), listed.is_whole)
            };
            let now = Instant::now();
            assert_eq!(count(Deadline::new(now)), (0, false));
            let ahead = now + Duration::from_secs(600);
            assert_eq!(count(Deadline::new(ahead)), (paths.len(), true));
        }
    }
}
