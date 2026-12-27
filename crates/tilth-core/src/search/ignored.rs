//! Which entries of a tree its ignore files hide from a walk.
//!
//! The `ignore` crate matches the rules of one file. Its walker is not left
//! to choose the files: it cannot say that it skipped something, knows
//! nothing of `.p4ignore`, `core.ignorecase` or where a repository ends when
//! none is required, and drops the rules after a byte that is not UTF-8.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use dashmap::DashMap;
use ignore::Match;
use ignore::gitignore::{Gitignore, GitignoreBuilder, gitconfig_excludes_path};

use crate::canonical;
use crate::source::read_source;

/// A manifest marks a project inside a checkout, so where no `.git` tells
/// where that starts, the outermost of these does.
const PROJECT_MARKERS: [&str; 5] = [
    "Cargo.toml",
    "go.mod",
    "package.json",
    "pyproject.toml",
    "Default.uprojectdirs",
];

/// The rules that hold in one folder.
///
/// A folder without an ignore file shares its parent's, and one with some
/// points at them: copying the compiled rules made a large walk 17 times
/// slower.
struct Folder {
    above: Option<Arc<Self>>,
    /// A repository or project starts here: of the rules above, only those
    /// of `.tilthignore` files hold.
    is_root: bool,
    /// `core.ignorecase` of the repository.
    ignore_case: bool,
    tilth: Gitignore,
    /// `.ignore`, which search tools share.
    tools: Gitignore,
    git: Gitignore,
    p4: Gitignore,
}

impl Folder {
    /// What the rules `of` this folder and those above say of `path`: the
    /// nearest file with an opinion decides. With `in_root` the last folder
    /// asked is a root.
    fn hides(
        &self,
        path: &Path,
        is_dir: bool,
        of: fn(&Self) -> &Gitignore,
        in_root: bool,
    ) -> Option<bool> {
        match of(self).matched(path, is_dir) {
            Match::Ignore(_) => Some(true),
            Match::Whitelist(_) => Some(false),
            Match::None if in_root && self.is_root => None,
            Match::None => self.above.as_ref()?.hides(path, is_dir, of, in_root),
        }
    }
}

/// The rules of the tree under one walk's scope, each folder's read once.
pub(super) struct Rules {
    scope: PathBuf,
    /// `scope`, canonical, which the folders above it are found from.
    base: PathBuf,
    /// Whether the files other than `.tilthignore` count.
    respect: bool,
    /// The user's own excludes file.
    global: Vec<String>,
    folders: DashMap<PathBuf, Arc<Folder>>,
}

/// Why an entry is hidden.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hidden {
    /// By `.tilthignore`, which always counts.
    Always,
    /// By a file that counts only when ignore files are respected.
    Respected,
}

impl Rules {
    pub(super) fn new(scope: &Path, respect: bool) -> Self {
        let base = canonical::path(scope).unwrap_or_else(|_| scope.to_path_buf());
        let global = gitconfig_excludes_path().filter(|_| respect);
        let rules = Self {
            scope: scope.to_path_buf(),
            respect,
            global: global.map_or_else(Vec::new, |path| lines(&path)),
            folders: DashMap::new(),
            base,
        };
        let root = root(&rules.base);
        let mut folder = None;
        let above: Vec<&Path> = rules.base.ancestors().collect();
        for dir in above.into_iter().rev() {
            let respect = respect && dir.starts_with(root);
            folder = Some(rules.read(dir, folder, dir == root, respect));
        }
        if let Some(folder) = folder {
            rules.folders.insert(rules.scope.clone(), folder);
        }
        rules
    }

    /// Whether the entry at `path`, below the scope, is hidden. The walk
    /// leaves out what a hidden folder holds, so no rule brings that back.
    pub(super) fn hides(&self, path: &Path, is_dir: bool) -> Option<Hidden> {
        let folder = self.folder(path.parent()?)?;
        let path = self.base.join(path.strip_prefix(&self.scope).ok()?);
        let hides = |of, in_root| folder.hides(&path, is_dir, of, in_root);
        if let Some(hidden) = hides(|folder| &folder.tilth, false) {
            return hidden.then_some(Hidden::Always);
        }
        if !self.respect {
            return None;
        }
        // `.ignore` is about searching, so it decides over both version
        // control systems, and neither of those brings back what the other hides.
        let hidden = hides(|folder| &folder.tools, true).unwrap_or_else(|| {
            hides(|folder| &folder.git, true) == Some(true)
                || hides(|folder| &folder.p4, true) == Some(true)
        });
        hidden.then_some(Hidden::Respected)
    }

    /// The rules in `dir`, the scope or a folder below it.
    fn folder(&self, dir: &Path) -> Option<Arc<Folder>> {
        if let Some(folder) = self.folders.get(dir) {
            return Some(Arc::clone(&folder));
        }
        let below = dir.strip_prefix(&self.scope).ok()?;
        let above = self.folder(dir.parent()?)?;
        // Hardly a folder has a file to read, and on Windows one listing costs
        // far less than asking for each by name.
        let folder = if self.respect && !has_rules(dir) {
            above
        } else {
            let is_root = self.respect && dir.join(".git").exists();
            self.read(&self.base.join(below), Some(above), is_root, self.respect)
        };
        self.folders.insert(dir.to_path_buf(), Arc::clone(&folder));
        Some(folder)
    }

    /// The rules in `dir`: those of its own files, and those `above`.
    fn read(
        &self,
        dir: &Path,
        above: Option<Arc<Folder>>,
        is_root: bool,
        respect: bool,
    ) -> Arc<Folder> {
        let read = |name: &str| lines(&dir.join(name));
        let compile = |lines, ignore_case| {
            // The caller named the scope, so no rule above hides all of it.
            let is_above = dir != self.base && self.base.starts_with(dir);
            let named = is_above.then_some(&*self.base);
            compile(dir, lines, ignore_case, named)
        };
        let mut folder = Folder {
            is_root,
            ignore_case: above.as_ref().is_some_and(|above| above.ignore_case),
            tilth: compile(read(".tilthignore"), false),
            tools: Gitignore::empty(),
            git: Gitignore::empty(),
            p4: Gitignore::empty(),
            above,
        };
        if respect {
            let mut git = Vec::new();
            if is_root {
                let repository = git_dir(dir);
                folder.ignore_case = repository
                    .as_ref()
                    .map_or(cfg!(any(windows, target_os = "macos")), |repository| {
                        ignores_case(&lines(&repository.join("config")))
                    });
                git.clone_from(&self.global);
                git.extend(
                    repository
                        .iter()
                        .flat_map(|dir| lines(&dir.join("info/exclude"))),
                );
            }
            git.extend(read(".gitignore"));
            let p4 = [".p4ignore", ".p4ignore.txt"].into_iter().flat_map(read);
            folder.tools = compile(read(".ignore"), false);
            folder.git = compile(git, folder.ignore_case);
            folder.p4 = compile(
                p4.filter_map(|line| from_p4(&line)).collect(),
                cfg!(windows),
            );
        }
        let own = [&folder.tilth, &folder.tools, &folder.git, &folder.p4];
        match folder.above {
            Some(above) if !is_root && own.iter().all(|rules| rules.is_empty()) => above,
            _ => Arc::new(folder),
        }
    }
}

/// The folder whose rules are the first to hold in `base`: the nearest
/// repository, since the rules of one do not reach into another inside it,
/// else the outermost project, else the root of the file system.
fn root(base: &Path) -> &Path {
    let has = |dir: &&Path, name: &str| dir.join(name).exists();
    let is_project = |dir: &&Path| PROJECT_MARKERS.iter().any(|marker| has(dir, marker));
    base.ancestors()
        .find(|dir| has(dir, ".git"))
        .or_else(|| base.ancestors().filter(is_project).last())
        .or_else(|| base.ancestors().last())
        .unwrap_or(base)
}

/// Whether the listing of `dir` has a name that [`Rules::read`] looks for.
fn has_rules(dir: &Path) -> bool {
    const NAMES: [&str; 6] = [
        ".git",
        ".gitignore",
        ".ignore",
        ".p4ignore",
        ".p4ignore.txt",
        ".tilthignore",
    ];
    std::fs::read_dir(dir).is_ok_and(|entries| {
        let mut entries = entries.flatten();
        entries.any(|entry| NAMES.iter().any(|name| entry.file_name() == *name))
    })
}

/// The lines of the file at `path`; none when it cannot be read.
fn lines(path: &Path) -> Vec<String> {
    let text = read_source(path).ok().flatten().unwrap_or_default();
    text.lines().map(str::to_owned).collect()
}

/// The rules `lines` give the folder `dir`. One that cannot be read is left
/// out alone, and so is one that hides all of `named`, a folder below `dir`.
fn compile(
    dir: &Path,
    mut lines: Vec<String>,
    ignore_case: bool,
    named: Option<&Path>,
) -> Gitignore {
    let build = |lines: &mut dyn Iterator<Item = &str>| {
        let mut rules = GitignoreBuilder::new(dir);
        // It only sets the field.
        let _ = rules.case_insensitive(ignore_case);
        for line in lines {
            let _ = rules.add_line(None, line);
        }
        rules.build().unwrap_or_else(|_| Gitignore::empty())
    };
    if lines.is_empty() {
        return Gitignore::empty();
    }
    while let Some(named) = named {
        // One at a time: a later rule may bring the folder back.
        let whole = build(&mut lines.iter().map(|line| folder_of(line)));
        let mut inside = named.ancestors().take_while(|folder| *folder != dir);
        let hiding = inside.find_map(|folder| match whole.matched(folder, true) {
            Match::Ignore(rule) => Some(rule.original().to_owned()),
            _ => None,
        });
        let before = lines.len();
        lines.retain(|line| hiding.as_deref() != Some(folder_of(line).trim_end()));
        if lines.len() == before {
            break;
        }
    }
    build(&mut lines.iter().map(String::as_str))
}

/// The folder whose whole content `rule` hides, as in `Saved/*`, else `rule`.
fn folder_of(rule: &str) -> &str {
    let mut folder = rule.trim_end();
    while let Some(shorter) = folder
        .strip_suffix("/**")
        .or_else(|| folder.strip_suffix("/*"))
    {
        if shorter.is_empty() || rule.starts_with('!') {
            return rule;
        }
        folder = shorter;
    }
    folder
}

/// Where the repository of the checkout at `dir` is, which a worktree or a
/// submodule names in a file.
fn git_dir(dir: &Path) -> Option<PathBuf> {
    let git = dir.join(".git");
    if git.is_dir() {
        return Some(git);
    }
    let first = |path: &Path| lines(path).into_iter().next();
    let own = dir.join(first(&git)?.strip_prefix("gitdir:")?.trim());
    let common = first(&own.join("commondir")).map(|common| own.join(common.trim()));
    Some(common.unwrap_or(own))
}

/// `core.ignorecase` in the `config` of a repository, off where it is not
/// set: `git init` sets it where the file system needs it.
fn ignores_case(config: &[String]) -> bool {
    let (mut in_core, mut ignores) = (false, false);
    for line in config {
        let mut line = line.trim();
        if let Some((section, rest)) = line.strip_prefix('[').and_then(|l| l.split_once(']')) {
            in_core = section.trim().eq_ignore_ascii_case("core");
            line = rest;
        }
        let line = line.split(['#', ';']).next().unwrap_or_default();
        let (key, value) = line.split_once('=').unwrap_or((line, "true"));
        if in_core && key.trim().eq_ignore_ascii_case("ignorecase") {
            let value = value.trim().trim_matches('"').to_ascii_lowercase();
            ignores = !matches!(value.as_str(), "" | "0" | "false" | "no" | "off");
        }
    }
    ignores
}

/// A `.p4ignore` line as a `.gitignore` one; `None` for a comment or a blank.
///
/// Perforce anchors a pattern only where it starts with `/`, and its `**`
/// stands for one folder or more where git's stands for none or more. The
/// tests hold patterns whose translation `p4 ignores -i` agreed with.
fn from_p4(line: &str) -> Option<String> {
    let line = line.trim();
    let (not, pattern) = line
        .strip_prefix('!')
        .map_or(("", line), |rest| ("!", rest));
    if pattern.is_empty() || line.starts_with('#') {
        return None;
    }
    let (anchor, path) = pattern
        .strip_prefix('/')
        .map_or(("**/", pattern), |rest| ("/", rest));
    let last = path.split('/').count() - 1;
    let parts = path.split('/').enumerate().map(|(i, part)| match part {
        "**" if i < last => "*/**",
        part => part,
    });
    Some(format!(
        "{not}{anchor}{}",
        parts.collect::<Vec<_>>().join("/")
    ))
}

#[cfg(test)]
mod tests;
