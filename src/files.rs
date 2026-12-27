//! Where a read, a search or a list takes its files from: the disk, or a
//! commit. What asks for a file asks here, so that no answer about a commit
//! holds a file of the working tree.

use std::io;
use std::num::NonZeroUsize;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError, mpsc};

use tilth_core::program::lang::{is_open_too_large, is_too_large};
use tilth_core::program::source::{OpenFile, into_text, strip_bom};
use tilth_core::program::walk::{walk_builder, walker};
use tilth_core::{TilthError, Walk};

use crate::git::{Hold, MOST_ASKED, Object, Objects};
use crate::revision::{LeftOut, Snapshot, lfs_pointer};

/// Where files are read from.
#[derive(Clone, Copy)]
pub(crate) enum Store<'a> {
    Disk,
    At(&'a Snapshot),
}

/// What a search looks through: a walk, and where its files are.
#[derive(Clone, Copy)]
pub(crate) struct Place<'a> {
    pub walk: Walk<'a>,
    pub files: Store<'a>,
}

impl<'a> From<Walk<'a>> for Place<'a> {
    fn from(walk: Walk<'a>) -> Self {
        let files = Store::Disk;
        Self { walk, files }
    }
}

/// Opens the file a visitor was given, once.
pub(crate) type Open<'o> = &'o mut dyn FnMut() -> io::Result<Option<OpenFile>>;

impl Store<'_> {
    /// The file at `path`, or `None` for a pipe, socket or device.
    pub(crate) fn open(self, path: &Path) -> io::Result<Option<OpenFile>> {
        match self {
            Self::Disk => OpenFile::open(path),
            Self::At(snapshot) => snapshot.open(path).map(Some).map_err(io::Error::other),
        }
    }

    /// The text of the file at `path` without its byte-order mark, where it
    /// has text and is within the parse limit, so that a search may read it
    /// whole: to expand a hit, label the section around it, or outline the
    /// file. Text search also finds hits in bigger files, and those show only
    /// their line.
    pub(crate) fn source(self, path: &Path) -> Option<String> {
        let mut file = self.open(path).ok()??;
        if is_open_too_large(path, &mut file) {
            return None;
        }
        let mut text = into_text(file.read_all().ok()?)?;
        text.drain(..text.len() - strip_bom(&text).len());
        Some(text)
    }

    /// Whether [`source`](Self::source) may read the file at `path`.
    pub(crate) fn is_within_limit(self, path: &Path) -> bool {
        match self {
            Self::Disk => std::fs::metadata(path).is_ok_and(|meta| !is_too_large(path, meta.len())),
            Self::At(_) => self.source(path).is_some(),
        }
    }

    /// The lines that open an answer: none for the disk's files.
    pub(crate) fn head(self) -> String {
        match self {
            Self::Disk => String::new(),
            Self::At(snapshot) => snapshot.head(),
        }
    }
}

impl Place<'_> {
    /// The files of the walk that `is_wanted` takes, at most `depth` levels
    /// below its scope, in no order.
    pub(crate) fn paths(
        self,
        depth: Option<usize>,
        is_wanted: impl Fn(&Path) -> bool,
    ) -> Result<Vec<PathBuf>, TilthError> {
        match self.files {
            Store::Disk => {
                let mut builder = walk_builder(self.walk)?;
                let entries = builder.max_depth(depth).build().flatten();
                let paths = entries.map(ignore::DirEntry::into_path);
                Ok(paths
                    .filter(|path| is_wanted(path) && path.is_file())
                    .collect())
            }
            Store::At(snapshot) => {
                let (files, _) = crate::revision::within(snapshot.files(), self.walk.scope, depth);
                let paths = files.into_iter().map(|file| &file.path);
                Ok(paths.filter(|path| is_wanted(path)).cloned().collect())
            }
        }
    }

    /// What the visitors make of the walk's files, each with its path, in path
    /// order. `visitors` builds one visitor per thread, which is given each
    /// file and what opens it. A commit's binary files are not visited, as no
    /// search finds anything in one.
    pub(crate) fn visit<T, V>(
        self,
        mut visitors: impl FnMut() -> V,
    ) -> Result<Vec<(PathBuf, T)>, TilthError>
    where
        T: Send,
        V: FnMut(&Path, Open<'_>) -> Option<T> + Send,
    {
        match self.files {
            Store::Disk => {
                let found = walker(self.walk)?.collect(|| {
                    let mut visit = visitors();
                    move |path: &Path| {
                        ControlFlow::Continue(visit(path, &mut || OpenFile::open(path)))
                    }
                });
                let found = found.into_iter();
                Ok(found.map(|(file, t)| (file.into_path(), t)).collect())
            }
            Store::At(snapshot) => Ok(visit_commit(snapshot, self.walk, visitors)),
        }
    }
}

/// [`Place::visit`] for the files of a commit. Each thread has a git of its
/// own, and takes a few files at a time.
fn visit_commit<T, V>(
    snapshot: &Snapshot,
    walk: Walk<'_>,
    mut visitors: impl FnMut() -> V,
) -> Vec<(PathBuf, T)>
where
    T: Send,
    V: FnMut(&Path, Open<'_>) -> Option<T> + Send,
{
    let files = snapshot.files();
    let threads = walk
        .config
        .threads
        .or_else(|| std::thread::available_parallelism().ok());
    let rounds = files.len().div_ceil(MOST_ASKED);
    let threads = threads.map_or(1, NonZeroUsize::get).min(rounds);
    let next = AtomicUsize::new(0);
    let left_out = Mutex::new(LeftOut::default());
    let (sender, receiver) = mpsc::channel();
    std::thread::scope(|scope| {
        for _ in 0..threads {
            let (next, left_out, sender) = (&next, &left_out, sender.clone());
            let mut visit = visitors();
            scope.spawn(move || {
                let mut own = LeftOut::default();
                let mut objects = None;
                while !walk.config.cancel.is_set() {
                    let from = next.fetch_add(MOST_ASKED, Ordering::Relaxed);
                    let round = files.iter().skip(from).take(MOST_ASKED);
                    let round: Vec<_> = (from..).zip(round).collect();
                    if round.is_empty() {
                        break;
                    }
                    let ids: Vec<&str> = round.iter().map(|(_, file)| file.id.as_str()).collect();
                    each_object(snapshot, &mut objects, &ids, |place, object| {
                        let bytes = match object {
                            Object::Held(bytes) if lfs_pointer(&bytes).is_some() => {
                                own.lfs += 1;
                                return;
                            }
                            Object::Held(bytes) => bytes,
                            Object::Binary => return,
                            Object::TooLarge(_) => {
                                own.too_large += 1;
                                return;
                            }
                            Object::Missing => {
                                own.missing += 1;
                                return;
                            }
                        };
                        let (at, file) = round[place];
                        let mut held = Some(OpenFile::holding(bytes));
                        if let Some(found) = visit(&file.path, &mut || Ok(held.take())) {
                            // It fails only without a receiver, which outlives the threads.
                            let _ = sender.send((at, found));
                        }
                    });
                }
                let mut left_out = left_out.lock().unwrap_or_else(PoisonError::into_inner);
                left_out.lfs += own.lfs;
                left_out.missing += own.missing;
                left_out.too_large += own.too_large;
            });
        }
    });
    drop(sender);
    snapshot.set_left_out(
        left_out
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner),
    );
    let mut found: Vec<(usize, T)> = receiver.into_iter().collect();
    // The threads finish in any order.
    found.sort_unstable_by_key(|&(at, _)| at);
    let found = found.into_iter();
    found.map(|(at, t)| (files[at].path.clone(), t)).collect()
}

/// Gives `each` the objects `ids`, by their place, read through `kept`. A git
/// that ends at one, as an old one does at an object the clone does not hold,
/// counts it as missing, and a new one reads the rest.
fn each_object(
    snapshot: &Snapshot,
    kept: &mut Option<Objects>,
    ids: &[&str],
    mut each: impl FnMut(usize, Object),
) {
    let mut done = 0;
    while done < ids.len() {
        let asked = kept.take().or_else(|| snapshot.reader().ok());
        if let Some(mut objects) = asked
            && objects.ask(ids[done..].iter().copied()).is_ok()
        {
            while done < ids.len() {
                let Ok(object) = objects.next(Hold::Text) else {
                    break;
                };
                each(done, object);
                done += 1;
            }
            if done == ids.len() {
                *kept = Some(objects);
                return;
            }
        }
        each(done, Object::Missing);
        done += 1;
    }
}
