//! Which file a quoted C or C++ include names.
//!
//! The build says in which folders a compiler looks for headers, and tilth does
//! not read builds. It looks where projects put them, the nearest first:
//!
//! 1. beside the including file;
//! 2. in each folder above it, and in an `include` or `inc` there;
//! 3. in an Unreal module, in the `Public`, `Private`, `Classes` and `Internal`
//!    of the module;
//! 4. in what other modules of its plugin, project and engine show: the module
//!    that shares most of its path with the including one is the nearest.
//!
//! Where two files are equally near, neither is taken.
//!
//! What a folder shows is read once for the life of a [`Manifests`], as is each
//! path asked for. The modules of a project are found by one walk, which stops
//! at each module, and only for a caller with a scope: dependencies have one,
//! and the hint after a read does not.

use std::collections::HashMap;
use std::num::NonZero;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};

use super::is_external;
use crate::canonical;
use crate::lang::import_rules::{Import, Reference, Target};
use crate::manifests::{HeaderFolder, Headers, IncludeRoots, Manifests};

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
/// plugin. Unreal groups them two or three folders deep.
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
    let names = names_below_a_root(&path)?;
    // A name alone is likely a system header's, or a file of another folder
    // that happens to share it. Only a module says where such a file is.
    let is_specific = names > 1;

    let module = headers.module_of(dir);
    let root = headers.root_of(dir);
    let mut above = dir.ancestors().enumerate();
    if let Some(module) = module {
        for (_, base) in above.by_ref() {
            let folder = headers.folder(base);
            let is_module = base == module;
            if is_module && let Some(found) = headers.nearest_of(&folder.tiers[..1], &path) {
                return Some(found);
            }
            let rest = &folder.tiers[usize::from(is_module)..];
            if (is_specific || is_module)
                && let Some(found) = headers.at(base, rest, &path)
            {
                return Some(found);
            }
            if is_module {
                break;
            }
        }
        if headers.scope.is_some()
            && let Some(found) = headers.in_other_modules(module, &path)
        {
            return Some(found);
        }
    }
    let root = root.filter(|_| is_specific)?;
    let near = above.take_while(|(climbed, base)| *climbed <= MAX_CLIMB && base.starts_with(root));
    let mut near = near.map(|(_, base)| headers.at(base, &headers.folder(base).tiers, &path));
    near.find_map(|found| found)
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
        let asked = canonical::normalize_path(&base.join(path));
        if let Some(known) = self.files.get(&asked) {
            return known.clone();
        }
        let found = asked.is_file().then(|| spelled_on_disk(&asked, path));
        self.files.insert(asked, found.clone());
        found
    }

    /// The header at `path` from `base` itself, else from the nearest of
    /// `tiers`.
    fn at(&self, base: &Path, tiers: &[Vec<PathBuf>], path: &str) -> Option<Search> {
        let here = self.file(base, path).map(Search::Found);
        here.or_else(|| self.nearest_of(tiers, path))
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
    fn in_other_modules(&self, module: &Path, path: &str) -> Option<Search> {
        let first = Path::new(path).components().find_map(|part| match part {
            Component::Normal(name) => name.to_str(),
            _ => None,
        })?;
        let first = first.to_lowercase();
        let mut found: Vec<PathBuf> = Vec::new();
        for home in self.homes_of(module) {
            let roots = self.roots_in(&home);
            let roots = roots.get().and_then(|roots| roots.get(&first));
            let roots = roots.into_iter().flatten();
            found.extend(roots.filter_map(|root| self.file(root, path)));
        }
        let shared = |file: &Path| {
            let pairs = file.components().zip(module.components());
            pairs.take_while(|(a, b)| a == b).count()
        };
        let most = found.iter().map(|file| shared(file)).max()?;
        found.retain(|file| shared(file) == most);
        one_of(found)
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
    /// ask at a time wait for one walk.
    fn roots_in(&self, home: &Path) -> Arc<OnceLock<IncludeRoots>> {
        let roots = self.roots.entry(home.to_path_buf()).or_default();
        let roots = Arc::clone(&roots);
        roots.get_or_init(|| read_roots(home));
        roots
    }
}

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

/// `file`, found by the include `path`, with the names of `path` as the disk
/// has them. Windows finds a file by its name in any case, and a file is known
/// by its path.
fn spelled_on_disk(file: &Path, path: &str) -> PathBuf {
    if !cfg!(windows) {
        return file.to_path_buf();
    }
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
/// engine has thousands, and each read waits for the disk.
fn read_roots(home: &Path) -> IncludeRoots {
    let mut roots: IncludeRoots = HashMap::new();
    let mut places = vec![
        Place::Source(home.join("Source"), 0),
        Place::Plugins(home.join("Plugins"), 0),
    ];
    let threads = std::thread::available_parallelism().map_or(1, NonZero::get);
    while !places.is_empty() {
        let share = places.len().div_ceil(threads).max(MIN_SHARE);
        let read = std::thread::scope(|scope| {
            let shares = places.chunks(share);
            #[expect(
                clippy::needless_collect,
                reason = "by design: every thread starts before the first is waited for"
            )]
            let shares: Vec<_> = shares
                .map(|places| scope.spawn(|| places.iter().map(Place::read).collect::<Vec<_>>()))
                .collect();
            let read = shares.into_iter().map(|share| {
                let read = share.join();
                read.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            });
            read.flatten().collect::<Vec<Read>>()
        });
        places = Vec::new();
        for Read { starts, next } in read {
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
    roots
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
                    return Read {
                        starts: Vec::new(),
                        next: folders.filter(is_shown).map(Self::Shown).collect(),
                    };
                }
                // `Till/Public/Till.h` starts at the folder that holds the
                // module.
                let starts: Vec<PathBuf> = folders.collect();
                let next = starts.iter().filter(|_| *depth < MAX_DEPTH);
                let next = next.map(|folder| Self::Source(folder.clone(), depth + 1));
                Read {
                    next: next.collect(),
                    starts,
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
