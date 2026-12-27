//! A sample of the top of the tree that says where its source files are.

use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::count::SourceCount;
use super::{Deadline, OutOfTime};
use crate::folders::{self, Holds};
use tilth_core::program::lang::{test_convention, test_dir};
use tilth_core::program::walk::{base_walk_builder, narrow};
use tilth_core::{Lang, WalkConfig};

/// The depth of the deepest file the `dirs` and `tests` lines look at, below
/// the root or the workspace member it is in: one two directories down.
const SAMPLE_DEPTH: usize = 3;

/// What the walk of the top of the tree found.
#[derive(Default)]
pub(super) struct Sample {
    /// The directories that hold code files, by their path below the root:
    /// a workspace member, or one at most two levels down.
    modules: HashMap<String, Module>,
    /// The code files found.
    pub(super) code_files: Vec<PathBuf>,
    /// The directories found, by their paths below the root.
    pub(super) dirs: BTreeSet<PathBuf>,
    /// The test conventions of the code files found.
    pub(super) test_conventions: BTreeSet<&'static str>,
}

/// A directory that holds code files.
#[derive(Default)]
struct Module {
    /// Whether it is a member of the workspace.
    is_member: bool,
    /// Its code files per language.
    by_lang: HashMap<Lang, usize>,
}

impl Sample {
    /// The directories the `dirs` line lists, most files first: the
    /// workspace's members, and the others with two or more files of `lang`,
    /// but for those whose name says they hold no code of the project's own.
    pub(super) fn dirs<'a>(&'a self, lang: Option<Lang>) -> Vec<String> {
        let listed = |(name, module): (&'a String, &Module)| {
            let files = *module.by_lang.get(&lang?)?;
            (module.is_member || files >= 2).then_some((name.as_str(), files))
        };
        let mut dirs: Vec<(&str, usize)> = self.modules.iter().filter_map(listed).collect();
        // Where one folder holds them all, each is named from there: `diff`,
        // for `src/diff`.
        if let Some(around) = folder_around(&dirs) {
            dirs = dirs
                .into_iter()
                .filter_map(|(name, files)| Some((name.strip_prefix(&around)?, files)))
                .collect();
        }
        dirs.retain(|(name, _)| {
            let mut folders = Path::new(name).ancestors();
            !folders.any(|dir| {
                let name = dir.file_name();
                test_dir(dir, lang).is_some()
                    || name.is_some_and(|name| {
                        Holds::below(name).is_some() || folders::is_foreign(name)
                    })
            })
        });
        dirs.sort_by_key(|&(name, files)| (Reverse(files), name));
        dirs.into_iter().map(|(name, _)| name.to_owned()).collect()
    }
}

/// The folder every one of `dirs` is or is in, with its slash. `None` for a
/// single one, which goes by its whole name.
fn folder_around(dirs: &[(&str, usize)]) -> Option<String> {
    let [(first, _), _, ..] = dirs else {
        return None;
    };
    let top = first.split('/').next()?;
    let around = format!("{top}/");
    let is_in = |&(name, _): &(&str, usize)| name == top || name.starts_with(&around);
    dirs.iter().all(is_in).then_some(around)
}

/// What the sample shows the top of: the project, and each member of its
/// workspace.
struct Units {
    root: PathBuf,
    members: HashSet<PathBuf>,
    /// The members and every directory between the root and one of them.
    leading: HashSet<PathBuf>,
}

impl Units {
    fn new(root: &Path, members: &[PathBuf]) -> Self {
        let members: HashSet<PathBuf> = members
            .iter()
            .filter(|member| *member != root && member.starts_with(root))
            .cloned()
            .collect();
        let leading = members
            .iter()
            .flat_map(|member| member.ancestors().take_while(|dir| *dir != root))
            .map(Path::to_path_buf)
            .collect();
        Self {
            root: root.to_path_buf(),
            members,
            leading,
        }
    }

    /// The innermost member that `path` is, or is in.
    fn member<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        path.ancestors().find(|dir| self.members.contains(*dir))
    }

    /// Whether the sample holds `path`: it is near the top of its unit, or
    /// on the way to a member.
    fn sampled(&self, path: &Path) -> bool {
        self.leading.contains(path)
            || path
                .strip_prefix(self.member(path).unwrap_or(&self.root))
                .is_ok_and(|below| below.components().count() <= SAMPLE_DEPTH)
    }

    /// The depth below the root of the deepest entry the sample can hold.
    fn depth(&self) -> usize {
        let below_root = |member: &PathBuf| {
            member
                .strip_prefix(&self.root)
                .map_or(0, |below| below.components().count())
        };
        SAMPLE_DEPTH + self.members.iter().map(below_root).max().unwrap_or(0)
    }
}

/// The top of the tree the `dirs` and `tests` lines describe: files up to
/// two directories below the root, or below the workspace member in
/// `members` they are in, and directories down to that depth. `Err` when
/// `deadline` passes before the walk is done. `count` tells the language of a
/// file.
pub(super) fn sample_files(
    root: &Path,
    members: &[PathBuf],
    count: &SourceCount,
    walk: WalkConfig,
    deadline: Deadline,
) -> Result<Sample, OutOfTime> {
    let mut sample = Sample::default();
    let units = Arc::new(Units::new(root, members));
    let mut builder = base_walk_builder(root, walk);
    builder.max_depth(Some(units.depth()));
    let of_walk = Arc::clone(&units);
    narrow(&mut builder, root, walk, move |entry| {
        of_walk.sampled(entry.path())
    });
    for entry in builder.build().flatten() {
        if deadline.passed() {
            return Err(OutOfTime);
        }
        let Some(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            // The root is the project, never one of its test directories.
            if entry.depth() == 0 {
                continue;
            }
            let below = entry.path().strip_prefix(root);
            sample.dirs.extend(below.map(Path::to_path_buf));
        } else if ft.is_file() {
            let path = entry.path();
            let Some(lang) = count.language(path) else {
                continue;
            };
            sample.test_conventions.extend(test_convention(path, root));
            sample.code_files.push(path.to_path_buf());

            // A file at the root is in no module.
            let member = units.member(path);
            let (module, levels) = match (member, path.parent()) {
                (Some(member), _) => (member, usize::MAX),
                (None, Some(dir)) => (dir, 2),
                (None, None) => continue,
            };
            let Ok(module) = module.strip_prefix(root) else {
                continue;
            };
            #[expect(
                clippy::disallowed_methods,
                reason = "by design: a module's name, printed through `shown::path`"
            )]
            let dirs: Vec<_> = module
                .components()
                .take(levels)
                .map(|c| c.as_os_str().to_string_lossy())
                .collect();
            if !dirs.is_empty() {
                let module = sample.modules.entry(dirs.join("/")).or_default();
                module.is_member = member.is_some();
                *module.by_lang.entry(lang).or_insert(0) += 1;
            }
        }
    }
    Ok(sample)
}
