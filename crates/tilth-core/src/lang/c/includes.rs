//! Which file a quoted C or C++ include names.
//!
//! The build says in which folders a compiler looks for headers, and tilth does
//! not read builds. It looks where projects put them, the nearest first:
//!
//! 1. beside the including file;
//! 2. in an Unreal module, in the folders above the file up to the module's own,
//!    and then in the `Public`, `Private`, `Classes` and `Internal` of the module;
//! 3. in what other modules of its plugin, project and engine show: the module
//!    that shares most of its path with the including one is the nearest;
//! 4. in the folders above that, or above the file where no module holds it.
//!
//! In each folder above the file, an `include` or `inc` there is looked in too.
//!
//! Other modules come before the folders above a module, although those are
//! nearer on disk: Unreal's build gives the compiler the folders that modules
//! show, and none above a module unless a build file names it. So a header that
//! a module shows is one the build finds, and one in `Source/include` a guess.
//!
//! Where two files are equally near, neither is taken.
//!
//! What a folder shows is read once for the life of a [`Manifests`], as is each
//! path asked for. The modules of a project are found by one walk, which stops
//! at each module, and only for a caller with a scope: dependencies have one,
//! and the hint after a read does not. A walk that is cancelled gives nothing.

use std::collections::HashMap;
use std::num::NonZero;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, PoisonError};

use super::is_external;
use crate::canonical;
use crate::lang::import_rules::{Import, Reference, Target};
use crate::manifests::{HeaderFolder, Headers, IncludeRoots, Manifests};
use crate::types::Flag;

/// How many folders above the including file are tried, but for those of its
/// Unreal module, which are tried all. A project's own include folders are one
/// or two up; further away, a file of the same path is likelier another's.
const MAX_CLIMB: usize = 4;

/// The folders that hold headers beside a project's sources.
const INCLUDE_FOLDERS: [&str; 2] = ["include", "inc"];

/// The folders of an Unreal module that its own files include from.
const OWN_FOLDERS: [&str; 4] = ["Public", "Private", "Classes", "Internal"];

/// Those that the files of other modules include from.
const SHOWN_FOLDERS: [&str; 3] = ["Public", "Classes", "Internal"];

/// How deep below `Source` a module is looked for, and below `Plugins` a
/// plugin. Unreal projects group them in up to five folders, one in another. A folder
/// of another project's code holds no module, and can be far deeper.
const MAX_DEPTH: usize = 6;

/// What a search for an include's file came to.
enum Search {
    Found(PathBuf),
    /// These are equally near.
    Unclear(Vec<PathBuf>),
}

/// The file a quoted include in `file` names.
pub(super) fn included_file(
    reference: &Reference,
    file: &Path,
    manifests: &Manifests,
) -> Option<Target> {
    match search(&reference.import()?.source, file, &manifests.headers)? {
        Search::Found(header) => Some(header.into()),
        Search::Unclear(_) => None,
    }
}

/// The files `import`, an include in `file`, may name, where more than one is
/// equally near.
pub(super) fn may_name(import: &Import, file: &Path, manifests: &Manifests) -> Vec<PathBuf> {
    match search(&import.source, file, &manifests.headers) {
        Some(Search::Unclear(files)) => files,
        _ => Vec::new(),
    }
}

/// Looks for the header that `source` names in `file`, as the module's heading
/// says.
fn search(source: &str, file: &Path, headers: &Headers) -> Option<Search> {
    if is_external(source) {
        return None;
    }
    // Windows takes both, and code written there uses both.
    let path = source.trim_matches('"').replace('\\', "/");
    let dir = file.parent()?;
    if let Some(beside) = headers.file(dir, &path) {
        return Some(Search::Found(beside));
    }
    // A name alone is likely a system header's, or a file of another folder
    // that happens to share it. So it is looked for in the folders that hold
    // headers, and not in every folder above the file.
    let is_specific = names_below_a_root(&path)? > 1;
    let above_file = |base: &Path, tiers: &[Vec<PathBuf>]| {
        let here = headers.file(base, &path).filter(|_| is_specific);
        here.map(Search::Found)
            .or_else(|| headers.nearest_of(tiers, &path))
    };

    let mut above = dir.ancestors().enumerate();
    if let Some(module) = headers.module_of(dir) {
        let mut inside = above.by_ref().map(|(_, base)| base);
        let found = inside
            .by_ref()
            .take_while(|base| *base != module)
            .find_map(|base| above_file(base, &headers.folder(base).tiers));
        if found.is_some() {
            return found;
        }
        let folder = headers.folder(module);
        let (own, others) = folder.tiers.split_at(1);
        let own = headers.nearest_of(own, &path);
        let own = own.or_else(|| headers.file(module, &path).map(Search::Found));
        let own = own.or_else(|| headers.nearest_of(others, &path));
        if own.is_some() {
            return own;
        }
        if headers.scope.is_some() {
            match headers.in_other_modules(module, &path) {
                Ok(None) => {}
                Ok(found) => return found,
                Err(Cancelled) => return None,
            }
        }
    }
    let root = headers.root_of(dir)?;
    let mut near =
        above.take_while(|(climbed, base)| *climbed <= MAX_CLIMB && base.starts_with(root));
    near.find_map(|(_, base)| above_file(base, &headers.folder(base).tiers))
}

/// How many names `path` has, `.` aside. `None` when it does not start at a
/// folder the build looks in: an absolute path, or one with a `..`, which is
/// told from the including file's folder.
fn names_below_a_root(path: &str) -> Option<usize> {
    let mut names = 0;
    for part in Path::new(path).components() {
        match part {
            Component::Normal(_) => names += 1,
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (names > 0).then_some(names)
}

impl Headers {
    /// The file at `path` from `base`, as the disk spells it.
    fn file(&self, base: &Path, path: &str) -> Option<PathBuf> {
        // As it is written: past a link, `..` is not the folder that held it.
        let asked = base.join(path);
        if let Some(known) = self.files.get(&asked) {
            return known.clone();
        }
        let found = asked.is_file().then(|| known_as(&asked, path));
        self.files.insert(asked, found.clone());
        found
    }

    /// The header at `path` from a folder of the first of `tiers` that has it.
    fn nearest_of(&self, tiers: &[Vec<PathBuf>], path: &str) -> Option<Search> {
        tiers.iter().find_map(|tier| {
            let found = tier.iter().filter_map(|root| self.file(root, path));
            one_of(found.collect())
        })
    }

    /// What `dir` shows, read once.
    fn folder(&self, dir: &Path) -> Arc<HeaderFolder> {
        if let Some(known) = self.folders.get(dir) {
            return Arc::clone(&known);
        }
        let read = Arc::new(read_folder(dir));
        self.folders.insert(dir.to_path_buf(), Arc::clone(&read));
        read
    }

    /// The Unreal module that holds `dir`, in the same repository.
    fn module_of<'d>(&self, dir: &'d Path) -> Option<&'d Path> {
        for above in dir.ancestors() {
            let folder = self.folder(above);
            if folder.is_module {
                return Some(above);
            }
            if folder.is_repository {
                break;
            }
        }
        None
    }

    /// The folder no include of a file in `dir` is looked for above: its
    /// repository, or the scope where it is in none.
    fn root_of<'a>(&'a self, dir: &'a Path) -> Option<&'a Path> {
        let mut above = dir.ancestors();
        let repository = above.find(|above| self.folder(above).is_repository);
        repository.or_else(|| self.scope.as_deref().filter(|scope| dir.starts_with(scope)))
    }

    /// The header at `path` in what another module shows to those around
    /// `module`: the one that shares most of its path with `module`.
    fn in_other_modules(&self, module: &Path, path: &str) -> Result<Option<Search>, Cancelled> {
        let first = Path::new(path).components().find_map(|part| match part {
            Component::Normal(name) => name.to_str(),
            _ => None,
        });
        let Some(first) = first else {
            return Ok(None);
        };
        let first = first.to_lowercase();
        let mut found: Vec<PathBuf> = Vec::new();
        for home in self.homes_of(module) {
            let roots = self.roots_in(&home)?;
            let roots = roots.get(&first).into_iter().flatten();
            found.extend(roots.filter_map(|root| self.file(root, path)));
        }
        let shared = |file: &Path| {
            let pairs = file.components().zip(module.components());
            pairs.take_while(|(a, b)| a == b).count()
        };
        let most = found.iter().map(|file| shared(file)).max();
        found.retain(|file| Some(shared(file)) == most);
        Ok(one_of(found))
    }

    /// The directories whose modules code in `module` can include from: its
    /// plugin, its project and the engine.
    fn homes_of(&self, module: &Path) -> Vec<PathBuf> {
        let mut homes: Vec<PathBuf> = Vec::new();
        let mut add = |home: &Path| {
            if !homes.iter().any(|known| known == home) {
                homes.push(home.to_path_buf());
            }
        };
        let mut is_in_source = false;
        for above in module.ancestors().skip(1) {
            let folder = self.folder(above);
            if folder.is_project {
                add(above);
            }
            let is_source = above
                .file_name()
                .is_some_and(|name| is_named(name, "Source"));
            if is_source && !is_in_source {
                is_in_source = true;
                above.parent().into_iter().for_each(&mut add);
            }
            if let Some(engine) = &folder.engine {
                add(engine);
                break;
            }
        }
        homes
    }

    /// The folders that the modules of `home` show, found once: threads that
    /// ask at a time wait for one walk. Only a walk that ended is kept.
    fn roots_in(&self, home: &Path) -> Result<Arc<IncludeRoots>, Cancelled> {
        let known = Arc::clone(&self.roots.entry(home.to_path_buf()).or_default());
        let mut known = known.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(roots) = &*known {
            return Ok(Arc::clone(roots));
        }
        let roots = Arc::new(read_roots(home, &self.cancel)?);
        *known = Some(Arc::clone(&roots));
        Ok(roots)
    }
}

/// The call was cancelled before a walk ended, so what it found is not all.
#[derive(Debug)]
struct Cancelled;

/// The one of `files`, or that they are equally near.
fn one_of(mut files: Vec<PathBuf>) -> Option<Search> {
    files.sort();
    files.dedup();
    match files.len() {
        0 => None,
        1 => files.pop().map(Search::Found),
        _ => Some(Search::Unclear(files)),
    }
}

/// The one path by which the file found at `asked`, through the include `path`,
/// is known: without `.` and `..`, and spelled as on disk.
fn known_as(asked: &Path, path: &str) -> PathBuf {
    let plain = canonical::normalize_path(asked);
    // Windows takes `..` back by name, as `normalize_path` does.
    if cfg!(windows) {
        return spelled_on_disk(&plain, path);
    }
    let climbs = Path::new(path).components();
    let mut climbs = climbs.filter(|part| *part == Component::ParentDir);
    if climbs.next().is_none() {
        return plain;
    }
    match canonical::path(asked) {
        Ok(real) if canonical::path(&plain).ok().as_ref() != Some(&real) => real,
        _ => plain,
    }
}

/// `file`, found by the include `path`, with the names of `path` as the disk
/// has them. Windows finds a file by its name in any case, and a file is known
/// by its path.
fn spelled_on_disk(file: &Path, path: &str) -> PathBuf {
    let Ok(on_disk) = canonical::path(file) else {
        return file.to_path_buf();
    };
    let written = Path::new(path).components().rev();
    let written = written.take_while(|part| matches!(part, Component::Normal(_)));
    let mut base = file;
    let mut names = Vec::new();
    for (asked, there) in file
        .iter()
        .rev()
        .zip(on_disk.iter().rev())
        .take(written.count())
    {
        let Some(above) = base.parent().filter(|_| asked.eq_ignore_ascii_case(there)) else {
            // A link on the way: its target has names of its own.
            return file.to_path_buf();
        };
        base = above;
        names.push(there);
    }
    let mut spelled = base.to_path_buf();
    spelled.extend(names.into_iter().rev());
    spelled
}

/// Whether the file or folder `name` is `word`, in any case.
fn is_named(name: &std::ffi::OsStr, word: &str) -> bool {
    name.eq_ignore_ascii_case(word)
}

/// The names in `dir`, each with whether it is a folder. None where it cannot
/// be read.
fn list(dir: &Path) -> Vec<(PathBuf, bool)> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let entries = entries.filter_map(|entry| {
        let kind = entry.file_type().ok()?;
        let path = entry.path();
        let is_folder = kind.is_dir() || kind.is_symlink() && path.is_dir();
        Some((path, is_folder))
    });
    entries.collect()
}

fn read_folder(dir: &Path) -> HeaderFolder {
    let mut entries = list(dir);
    // The file system lists them in any order.
    entries.sort();
    let named = |word: &str| {
        let mut folders = entries.iter().filter(|(_, is_folder)| *is_folder);
        folders.find(|(path, _)| path.file_name().is_some_and(|name| is_named(name, word)))
    };
    let folders = |words: &[&str]| -> Vec<PathBuf> {
        let found = words.iter().filter_map(|word| named(word));
        found.map(|(path, _)| path.clone()).collect()
    };
    let is_module = holds_file(&entries, ".Build.cs");
    let mut tiers = Vec::new();
    if is_module {
        tiers.push(folders(&OWN_FOLDERS));
    }
    tiers.push(folders(&INCLUDE_FOLDERS));
    HeaderFolder {
        // A linked worktree has a file of this name.
        is_repository: entries.iter().any(|(path, _)| path.ends_with(".git")),
        is_module,
        is_project: holds_file(&entries, ".uproject") || holds_file(&entries, ".uplugin"),
        engine: named("Engine")
            .map(|(path, _)| path.clone())
            .filter(|engine| engine.join("Source").is_dir()),
        tiers,
    }
}

/// Whether a file among `entries` has a name that ends in `ending`.
fn holds_file(entries: &[(PathBuf, bool)], ending: &str) -> bool {
    entries.iter().any(|(path, is_folder)| {
        let name = path.file_name().map(std::ffi::OsStr::as_encoded_bytes);
        let end = name.and_then(|name| name.get(name.len().checked_sub(ending.len())?..));
        !is_folder && end.is_some_and(|end| end.eq_ignore_ascii_case(ending.as_bytes()))
    })
}

/// A folder that the walk for modules reads.
enum Place {
    /// `Source` or a folder below it, down to a module, this many folders deep.
    Source(PathBuf, usize),
    /// `Plugins` or a folder below it, down to a plugin.
    Plugins(PathBuf, usize),
    /// A folder that a module shows.
    Shown(PathBuf),
}

/// What reading a [`Place`] gives.
#[derive(Default)]
struct Read {
    /// The files and folders that includes can start at there.
    starts: Vec<PathBuf>,
    /// The folders to read next.
    next: Vec<Place>,
}

/// Finds the modules in the `Source` of `home` and of its `Plugins`. The walk
/// goes into no module but for what it shows, and into no other folder of a
/// plugin. It reads the folders of one depth at a time, on several threads: an
/// engine has thousands, and each read waits for the disk. None is read once
/// `cancel` is set.
fn read_roots(home: &Path, cancel: &Flag) -> Result<IncludeRoots, Cancelled> {
    let mut roots: IncludeRoots = HashMap::new();
    let mut places = vec![
        Place::Source(home.join("Source"), 0),
        Place::Plugins(home.join("Plugins"), 0),
    ];
    let threads = std::thread::available_parallelism().map_or(1, NonZero::get);
    let read = |place: &Place| {
        if cancel.is_set() {
            return Err(Cancelled);
        }
        Ok(place.read())
    };
    while !places.is_empty() {
        let share = places.len().div_ceil(threads).max(MIN_SHARE);
        let read = std::thread::scope(|scope| {
            let shares = places.chunks(share);
            #[expect(
                clippy::needless_collect,
                reason = "by design: every thread starts before the first is waited for"
            )]
            let shares: Vec<_> = shares
                .map(|places| {
                    scope.spawn(|| places.iter().map(read).collect::<Result<Vec<_>, _>>())
                })
                .collect();
            let read = shares.into_iter().map(|share| {
                let read = share.join();
                read.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            });
            read.collect::<Result<Vec<Vec<Read>>, Cancelled>>()
        })?;
        places = Vec::new();
        for Read { starts, next } in read.into_iter().flatten() {
            for start in starts {
                let name = start.file_name().and_then(|name| name.to_str());
                if let (Some(name), Some(root)) = (name, start.parent()) {
                    let holding = roots.entry(name.to_lowercase()).or_default();
                    holding.push(root.to_path_buf());
                }
            }
            places.extend(next);
        }
    }
    Ok(roots)
}

/// The fewest folders worth a thread of their own.
const MIN_SHARE: usize = 8;

impl Place {
    fn read(&self) -> Read {
        match self {
            Self::Source(dir, depth) => {
                let entries = list(dir);
                let is_module = holds_file(&entries, ".Build.cs");
                let folders = entries.into_iter().filter(|(_, is_folder)| *is_folder);
                let folders = folders.map(|(path, _)| path);
                if is_module {
                    let is_shown = |folder: &PathBuf| {
                        let name = folder.file_name().unwrap_or_default();
                        SHOWN_FOLDERS.iter().any(|word| is_named(name, word))
                    };
                    // `Till/Public/Till.h` starts at the folder that holds the
                    // module.
                    return Read {
                        starts: vec![dir.clone()],
                        next: folders.filter(is_shown).map(Self::Shown).collect(),
                    };
                }
                // `Runtime/Till/Public/Till.h` starts at `Source`. No include
                // starts at another folder of modules, or at one without any.
                let folders: Vec<PathBuf> = folders.collect();
                let starts = if *depth == 0 {
                    folders.clone()
                } else {
                    Vec::new()
                };
                let next = folders.into_iter().filter(|_| *depth < MAX_DEPTH);
                Read {
                    starts,
                    next: next.map(|folder| Self::Source(folder, depth + 1)).collect(),
                }
            }
            Self::Plugins(dir, depth) => {
                let entries = list(dir);
                let next = if holds_file(&entries, ".uplugin") {
                    vec![Self::Source(dir.join("Source"), 0)]
                } else {
                    let folders = entries.into_iter().filter(|(_, is_folder)| *is_folder);
                    let folders = folders.filter(|_| *depth < MAX_DEPTH);
                    let folders = folders.map(|(path, _)| Self::Plugins(path, depth + 1));
                    folders.collect()
                };
                Read {
                    starts: Vec::new(),
                    next,
                }
            }
            Self::Shown(dir) => Read {
                starts: list(dir).into_iter().map(|(path, _)| path).collect(),
                next: Vec::new(),
            },
        }
    }
}

#[cfg(test)]
mod tests;
