//! Which files of a diff a scope names, and which function of a file.

use std::path::{Path, PathBuf};

use tilth_core::WalkConfig;
use tilth_core::program::canonical;

use super::answer::Function;
use super::change::FileOverlay;
use super::error::DiffError;
use crate::exit::Exit;
use crate::git::{self, GitError};
use crate::p4::{self, P4Error, Workspace};
use crate::scope::{ScopeError, Wide, is_denied, wide};

/// Split `path:function` into its parts. A trailing `:` names no function.
fn split_function(scope: &str) -> (&str, Option<&str>) {
    // A Windows drive colon is part of the path, even on a non-Windows host.
    let prefix_len = match scope.as_bytes() {
        [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic() => 2,
        _ => 0,
    };
    match scope[prefix_len..].split_once(':') {
        Some((path, function)) if !function.is_empty() => {
            (&scope[..prefix_len + path.len()], Some(function))
        }
        _ => (scope, None),
    }
}

/// A `--scope` value: a file or directory, optionally `file:function`.
#[derive(Debug)]
pub(super) struct ScopeSpec {
    /// The path part as the caller wrote it.
    pub raw: String,
    /// The path from the top of the repository, when it lies inside one.
    from_top: Option<PathBuf>,
    /// The caller's relative path with `.` parts dropped, matched as a
    /// trailing part of a changed path (`main.rs` for `src/main.rs`). `None`
    /// when the repository has what the scope names.
    suffix: Option<PathBuf>,
    /// The path exists on disk, so a scope with no changes is not a typo.
    exists: bool,
    /// The caller named a directory with a trailing `/`.
    is_dir: bool,
    /// The path is a directory on disk, in the repository of the diff.
    is_dir_on_disk: bool,
    pub function: Option<String>,
}

/// How the files a scope names show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum View<'a> {
    Overview,
    /// The one file, whole.
    File,
    /// The function of this name in the one file.
    Function(&'a str),
}

/// How a scope names a file, the best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Hit {
    /// The scope is this file (or its path before a rename).
    Exact,
    /// The file lies under the scope directory.
    Under,
    /// The scope names a directory, and the file stands in its place: a
    /// submodule, or the file that the directory replaced.
    InPlace,
    /// The scope is a trailing part of the file's path.
    Suffix,
}

impl ScopeSpec {
    /// `base` is where a relative scope starts: the caller's `root`, or the
    /// cwd. `toplevel` is the repository top, absent for patch and
    /// file-to-file diffs.
    pub fn new(scope: &str, base: &Path, toplevel: Option<&Path>) -> Self {
        let (path, function) = split_function(scope);
        let given = Path::new(path);
        let absolute = canonical::normalize_path(&base.join(given));
        let from_top = match toplevel {
            Some(top) => relative_to(&absolute, top),
            None if given.is_relative() => Some(canonical::normalize_path(given)),
            None => None,
        };
        let exists = absolute.exists();
        let is_there = exists && toplevel.is_some() && from_top.is_some();
        let suffix = (given.is_relative() && !is_there)
            .then(|| canonical::normalize_path(given))
            .filter(|p| !p.as_os_str().is_empty());
        Self {
            raw: path.to_string(),
            from_top,
            suffix,
            exists,
            is_dir: path.ends_with('/'),
            is_dir_on_disk: toplevel.is_some() && absolute.is_dir(),
            function: function.map(str::to_string),
        }
    }

    /// Whether the scope is a folder, by how it is written or by what is on
    /// disk, whatever the change held at its path.
    fn is_folder(&self) -> bool {
        self.is_dir || self.is_dir_on_disk
    }

    /// Refuses `dir:function` where the scope alone says it is a folder. One
    /// that is gone from disk shows only in the files under it.
    pub fn refuse_function_of_folder(&self) -> Result<(), DiffError> {
        if self.is_folder() {
            self.refuse_function()
        } else {
            Ok(())
        }
    }

    /// Refuses `dir:function`: a function is looked up in one file.
    pub fn refuse_function(&self) -> Result<(), DiffError> {
        self.function.as_ref().map_or(Ok(()), |function| {
            Err(DiffError::FunctionInDirectory {
                scope: self.raw.clone(),
                function: function.clone(),
            })
        })
    }

    pub fn hit(&self, overlay: &FileOverlay) -> Option<Hit> {
        self.hit_path(&overlay.path, overlay.old_path.as_deref())
    }

    /// How the scope names the file at `path`, whose path before a rename
    /// was `old_path`.
    pub fn hit_path(&self, path: &Path, old_path: Option<&Path>) -> Option<Hit> {
        let paths = || std::iter::once(path).chain(old_path);
        if let Some(top) = &self.from_top {
            if top.as_os_str().is_empty() {
                return Some(Hit::Under);
            }
            let is_named = paths().any(|p| p == top);
            if is_named && !self.is_folder() {
                return Some(Hit::Exact);
            }
            if paths().any(|p| p != top && p.starts_with(top)) {
                return Some(Hit::Under);
            }
            if is_named {
                return Some(Hit::InPlace);
            }
        }
        match &self.suffix {
            Some(s) if !self.is_dir && paths().any(|p| p.ends_with(s)) => Some(Hit::Suffix),
            _ => None,
        }
    }

    /// Refuses a scope that names no changed file, unless it is there to have
    /// changed.
    pub fn without_a_hit(&self) -> Result<(), DiffError> {
        let scope = || self.raw.clone();
        // With no repository top, an absolute scope matches no path, so its
        // existing on disk says nothing about the diff.
        if self.from_top.is_none() && self.suffix.is_none() {
            Err(DiffError::UnplacedScope { scope: scope() })
        } else if self.exists || self.is_dir {
            Ok(())
        } else {
            Err(DiffError::NotInDiff { scope: scope() })
        }
    }

    /// The best kind of hit among `files`, the only one that counts.
    pub fn best<'a>(&self, files: impl IntoIterator<Item = &'a FileOverlay>) -> Option<Hit> {
        files.into_iter().filter_map(|file| self.hit(file)).min()
    }

    /// The files this scope names and how they show, or `None` when nothing
    /// changed there. Only the best kind of [`Hit`] counts, and a trailing
    /// part of a path must be that of one file.
    pub fn select(
        &self,
        mut files: Vec<FileOverlay>,
    ) -> Result<Option<(View<'_>, Vec<FileOverlay>)>, DiffError> {
        self.refuse_function_of_folder()?;
        let Some(best) = self.best(&files) else {
            return self.without_a_hit().map(|()| None);
        };
        files.retain(|file| self.hit(file) == Some(best));
        match best {
            Hit::Under | Hit::InPlace => {
                self.refuse_function()?;
                return Ok(Some((View::Overview, files)));
            }
            Hit::Suffix if files.len() > 1 => {
                return Err(DiffError::AmbiguousScope {
                    scope: self.raw.clone(),
                    matches: files.into_iter().map(|file| file.path).collect(),
                });
            }
            // A path can be one file's now and was another's before.
            Hit::Exact | Hit::Suffix => files.truncate(1),
        }
        let view = self.function.as_deref().map_or(View::File, View::Function);
        Ok(Some((view, files)))
    }
}

/// What holds the files a diff is asked of.
#[derive(Debug)]
pub(super) enum Repository {
    /// The git repository with this top.
    Git(PathBuf),
    Perforce(Workspace),
}

impl Repository {
    /// The folder its paths start at.
    pub fn top(&self) -> &Path {
        match self {
            Self::Git(top) => top,
            Self::Perforce(workspace) => &workspace.root,
        }
    }
}

/// The directory blast counts callers under, and the repository a diff is of:
/// the one git finds, or else the Perforce workspace there. A scope outside
/// both names its own, as [`checkout`] says.
pub(super) fn repository(
    base: &Path,
    scope: Option<&str>,
) -> Result<(Result<PathBuf, Wide>, Repository), DiffError> {
    let git = match checkout(base, scope) {
        Ok((callers_root, top)) => return Ok((callers_root, Repository::Git(top))),
        Err(git) => git,
    };
    let is_elsewhere = match &git {
        DiffError::Git(why) | DiffError::ScopeOutsideGit { source: why, .. } => {
            // Without git, the files may still be Perforce's.
            matches!(why, GitError::NotARepository { .. } | GitError::Io { .. })
        }
        DiffError::Scope(why) => why.exit() != Exit::Denied,
        _ => false,
    };
    if !is_elsewhere {
        return Err(git);
    }
    let dir = scope.map_or_else(
        || base.to_path_buf(),
        |scope| nearest_dir(&placed(split_function(scope).0, base), base).to_path_buf(),
    );
    // A checkout is git's though git cannot start: what a workspace around it
    // has opened is not the diff that was asked for.
    let said_no = matches!(
        &git,
        DiffError::Git(GitError::NotARepository { .. })
            | DiffError::ScopeOutsideGit {
                source: GitError::NotARepository { .. },
                ..
            }
    );
    if !said_no && dir.ancestors().any(|dir| dir.join(".git").exists()) {
        return Err(git);
    }
    match p4::workspace(&dir) {
        Ok(workspace) => {
            let root = &workspace.root;
            let callers_root = if relative_to(base, root).is_some() {
                Ok(base.to_path_buf())
            } else {
                wide(root).map_or_else(|| Ok(root.clone()), Err)
            };
            Ok((callers_root, Repository::Perforce(workspace)))
        }
        // With no Perforce to ask, a scope that is not there is a typo. Where
        // one answers, its failure may hide a file opened for delete.
        Err(P4Error::Missing | P4Error::NoWorkspace { .. } | P4Error::Unreachable { .. })
            if matches!(git, DiffError::Scope(_)) =>
        {
            Err(git)
        }
        Err(perforce) => Err(DiffError::NoRepository {
            git: Box::new(git),
            perforce,
        }),
    }
}

/// The path of a scope, from `base` when it is relative.
fn placed(path: &str, base: &Path) -> PathBuf {
    canonical::normalize_path(&base.join(path))
}

/// The nearest directory at or above `full` that exists. A scope may name a
/// file or directory the diff removed.
fn nearest_dir<'a>(full: &'a Path, base: &'a Path) -> &'a Path {
    full.ancestors().find(|a| a.is_dir()).unwrap_or(base)
}

/// The directory blast counts callers under, and the repository top a git
/// diff runs at.
///
/// `base` (the caller's checkout) picks the repository. A scope
/// that lies outside it names its own instead: a scope in another worktree
/// diffs that worktree, and blast counts callers there (#321), unless that is
/// too [`Wide`].
fn checkout(
    base: &Path,
    scope: Option<&str>,
) -> Result<(Result<PathBuf, Wide>, PathBuf), DiffError> {
    let top = git::toplevel(base);
    let Some((path, _)) = scope.map(split_function) else {
        return Ok((Ok(base.to_path_buf()), top?));
    };
    let full = placed(path, base);
    if let Ok(t) = top
        && relative_to(&full, &t).is_some()
    {
        return Ok((Ok(base.to_path_buf()), t));
    }
    let top = git::toplevel(nearest_dir(&full, base)).map_err(|source| {
        let no_repository = matches!(source, GitError::NotARepository { .. });
        if is_denied(&full) || (no_repository && !full.exists()) {
            let raw = Path::new(path);
            let why = ScopeError::nothing_at(raw, &full, base, WalkConfig::default());
            return DiffError::Scope(why);
        }
        DiffError::ScopeOutsideGit {
            scope: path.to_owned(),
            source,
        }
    })?;
    Ok((wide(&top).map_or_else(|| Ok(top.clone()), Err), top))
}

/// The symbol of `file` that `name` names: a qualified name (`Type::method`,
/// or `Type.method`) or a bare one. A bare name that several changed symbols
/// share is ambiguous. An unchanged symbol of the name is found only when no
/// changed one has it.
pub(super) fn function(file: &FileOverlay, name: &str) -> Function {
    let wanted = name.replace('.', "::");
    let all = || file.symbol_changes.iter().enumerate();
    let mut candidates: Vec<usize> = all()
        .filter(|(_, c)| c.is_at(&wanted))
        .map(|(i, _)| i)
        .collect();
    if candidates.is_empty() {
        candidates = all()
            .filter(|(_, c)| c.is_named(name))
            .map(|(i, _)| i)
            .collect();
    }
    let changed = |i: &usize| file.symbol_changes[*i].is_changed();
    if candidates.iter().any(changed) {
        candidates.retain(changed);
    }
    match candidates.len() {
        0 => Function::NotFound(name.to_owned()),
        1 => Function::Found(candidates[0]),
        _ => Function::Ambiguous {
            name: name.to_owned(),
            matches: candidates,
        },
    }
}

/// `path` relative to `top`, comparing through symlinks: on macOS `/tmp` is
/// `/private/tmp`, and git prints the resolved form. The deepest part of
/// `path` that exists is resolved; the rest (a removed directory) is kept.
fn relative_to(path: &Path, top: &Path) -> Option<PathBuf> {
    let top = canonical::path(top).unwrap_or_else(|_| top.to_path_buf());
    let mut existing = path;
    let mut missing: Vec<&std::ffi::OsStr> = Vec::new();
    let resolved = loop {
        if let Ok(p) = canonical::path(existing) {
            break p;
        }
        missing.push(existing.file_name()?);
        existing = existing.parent()?;
    };
    let full = missing.iter().rev().fold(resolved, |p, m| p.join(m));
    full.strip_prefix(&top).ok().map(Path::to_path_buf)
}

#[cfg(test)]
#[expect(
    clippy::disallowed_methods,
    reason = "by design: tests read the files they check directly"
)]
mod tests {
    use std::fs;

    use super::*;
    use crate::diff::sides::Source;
    use crate::diff::tests::{
        TWO_RUNS, commit_all, diff_at, diff_from, file_then_folder, last_commit, log_at, repo_with,
        run_diff_in, setup_test_repo, write_files,
    };
    use crate::git::tests::{git, repo};

    /// A scope is one file or one folder, though the change holds both of its
    /// name: as it is written or, without a `/`, as it is on disk.
    #[test]
    fn a_file_and_a_folder_of_one_name_do_not_mix() {
        let dir = repo_with(&[("item", "old\n"), ("tool/a.rs", "fn a() {}\n")]);
        let there = dir.path();
        git(there, &["rm", "-q", "-r", "item", "tool"]);
        write_files(there, &[("item/b.rs", "fn b() {}\n"), ("tool", "new\n")]);
        commit_all(there, "swap");
        for (scope, shown, hidden) in [
            ("item", "item/b.rs (", "item ("),
            ("item/", "item/b.rs (", "item ("),
            ("tool", "tool (", "tool/a.rs ("),
            ("tool/", "tool/a.rs (", "tool ("),
        ] {
            let diff = diff_at(there, last_commit(), Some(scope)).unwrap();
            let log = log_at(there, "HEAD", Some(scope)).unwrap();
            for out in [diff, log] {
                assert!(out.contains(&format!(" {shown}")), "{scope}: {out}");
                assert!(!out.contains(&format!(" {hidden}")), "{scope}: {out}");
            }
        }
    }

    /// A folder that replaced a file is a folder in the diff that has the file
    /// alone too: it lists what changed, and holds no function to look up.
    #[test]
    fn a_folder_in_the_place_of_a_changed_file_is_a_folder() {
        let dir = file_then_folder();
        let diff = |scope| diff_at(dir.path(), last_commit(), Some(scope));
        let listed = diff("item/").unwrap();
        assert!(listed.starts_with("# Diff: HEAD"), "{listed}");
        assert_eq!(diff("item").unwrap(), listed);
        for scope in ["item:a", "item/:a"] {
            let err = diff(scope).unwrap_err();
            assert!(
                matches!(err, DiffError::FunctionInDirectory { .. }),
                "{scope}: {err}"
            );
        }
    }

    /// A patch does not say where its files lie, so a folder of the name in
    /// the caller's directory says nothing about them.
    #[test]
    fn a_folder_on_disk_is_not_the_file_a_patch_names() {
        let dir = file_then_folder();
        let patch = dir.path().join("p.patch");
        let text = git(dir.path(), &["diff", "HEAD~1", "HEAD"]);
        fs::write(&patch, text).unwrap();
        let out = diff_at(dir.path(), Source::Patch(patch), Some("item")).unwrap();
        assert!(out.starts_with("# Diff: item ("), "{out}");
    }

    /// A file that is there and did not change is not another one whose path
    /// ends in its own.
    #[test]
    fn a_path_that_is_there_names_no_other_file() {
        let dir = repo_with(&[("m.rs", "fn m() {}\n"), ("d/m.rs", "fn m() {}\n")]);
        write_files(dir.path(), &[("d/m.rs", "fn m() { 1; }\n")]);
        let out = diff_at(dir.path(), Source::Uncommitted, Some("m.rs")).unwrap();
        assert!(out.contains("No changes"), "{out}");
    }

    /// A declaration of several names is one change, found by each of them.
    #[test]
    fn a_change_is_found_by_each_name_it_declares() {
        let dir = repo();
        let file = dir.path().join("a.php");
        let source = "<?php\nclass Purse {\n    private $coins = 1, $notes = 2;\n}\n";
        fs::write(&file, source).unwrap();
        git(dir.path(), &["add", "a.php"]);
        git(dir.path(), &["commit", "-m", "initial"]);
        fs::write(&file, source.replace("= 2", "= 3")).unwrap();
        for scope in ["a.php:notes", "a.php:coins", "a.php:Purse.notes"] {
            let result = run_diff_in(
                dir.path(),
                Source::Uncommitted,
                Some(scope),
                None,
                false,
                None,
            )
            .unwrap();
            assert!(result.contains("$notes = 3"), "{scope}: {result}");
        }
    }

    /// A path above the caller's directory is no trailing part of another.
    #[test]
    fn a_scope_two_folders_up_names_no_file_of_that_name_elsewhere() {
        let dir = repo_with(&[("a/b/here.rs", "fn h() {}\n"), ("c/x.rs", "fn x() {}\n")]);
        write_files(dir.path(), &[("c/x.rs", "fn x() { y() }\n")]);
        let base = dir.path().join("a/b");
        let err = diff_at(&base, Source::Uncommitted, Some("../../x.rs")).unwrap_err();
        assert!(matches!(err, DiffError::NotInDiff { .. }), "{err}");
        let found = diff_at(&base, Source::Uncommitted, Some("../../c/x.rs")).unwrap();
        assert!(found.contains("c/x.rs"), "{found}");
    }

    #[test]
    fn test_file_scope_not_found() {
        let dir = setup_test_repo();
        let main_rs = dir.path().join("src/main.rs");
        let content = fs::read_to_string(&main_rs).unwrap();
        fs::write(
            &main_rs,
            content.replace("println!(\"hello\")", "println!(\"hi\")"),
        )
        .unwrap();

        let result = run_diff_in(
            dir.path(),
            Source::Uncommitted,
            Some("nonexistent.rs"),
            None,
            false,
            None,
        );
        assert!(
            matches!(&result, Err(DiffError::NotInDiff { scope }) if scope == "nonexistent.rs"),
            "{result:?}"
        );
    }

    #[test]
    fn diff_scope_preserves_windows_drive_prefix() {
        for (scope, expected) in [
            (r"C:\a\b.rs", (r"C:\a\b.rs", None)),
            (r"C:\a\b.rs:run", (r"C:\a\b.rs", Some("run"))),
            ("c:/a/b.rs", ("c:/a/b.rs", None)),
            ("c:/a/b.rs:run", ("c:/a/b.rs", Some("run"))),
            ("src/a.rs:run", ("src/a.rs", Some("run"))),
            ("src/a.rs:Type::run", ("src/a.rs", Some("Type::run"))),
            ("src/a.rs:", ("src/a.rs:", None)),
        ] {
            assert_eq!(split_function(scope), expected, "scope: {scope}");
        }
    }

    /// Three changed files, two of them under `src`, one in a sibling
    /// directory whose name starts with `src`.
    fn repo_with_changes_in_src() -> tempfile::TempDir {
        let dir = repo_with(&[
            ("src/first.rs", "fn first() {\n    1\n}\n"),
            ("src/nested/second.rs", "fn second() {\n    2\n}\n"),
            ("src_other/excluded.rs", "fn excluded() {\n    3\n}\n"),
        ]);
        write_files(
            dir.path(),
            &[
                ("src/first.rs", "fn first() {\n    10\n}\n"),
                ("src/nested/second.rs", "fn second() {\n    20\n}\n"),
                ("src_other/excluded.rs", "fn excluded() {\n    30\n}\n"),
            ],
        );
        dir
    }

    #[test]
    fn directory_scope_lists_the_changed_files_under_it() {
        let dir = repo_with_changes_in_src();
        let absolute = dir.path().join("src");
        for scope in ["src", "src/", "./src", absolute.to_str().unwrap()] {
            let out = diff_at(dir.path(), Source::Uncommitted, Some(scope))
                .unwrap_or_else(|e| panic!("scope {scope}: {e}"));
            assert!(
                out.contains("src/first.rs") && out.contains("src/nested/second.rs"),
                "scope {scope} must list both files under src:\n{out}"
            );
            assert!(
                !out.contains("src_other"),
                "scope {scope} must leave out the sibling src_other:\n{out}"
            );
        }
    }

    #[test]
    fn directory_scope_resolves_against_a_base_below_the_repository_top() {
        let dir = repo_with_changes_in_src();
        let out = diff_from(
            Source::Uncommitted,
            &dir.path().join("src"),
            Some("nested"),
            None,
            None,
            0,
            None,
        )
        .unwrap();
        assert!(
            out.contains("src/nested/second.rs") && !out.contains("src/first.rs"),
            "`nested` from inside src means src/nested:\n{out}"
        );
        assert!(
            out.contains("[~]") && out.contains("second"),
            "the file read from a subdirectory must still be outlined:\n{out}"
        );
    }

    #[test]
    fn scope_follows_renamed_and_removed_files() {
        let dir = repo_with(&[
            ("old/a.rs", "fn moved() {\n    4\n}\n"),
            ("gone/a.rs", "fn gone() {\n    5\n}\n"),
        ]);
        git(dir.path(), &["mv", "old", "new"]);
        git(dir.path(), &["rm", "-q", "-r", "gone"]);
        commit_all(dir.path(), "move from old");

        let out = diff_at(dir.path(), last_commit(), Some("old")).unwrap();
        assert!(out.contains("new/a.rs"), "rename source dir:\n{out}");
        let out = diff_at(dir.path(), last_commit(), Some("gone/")).unwrap();
        assert!(out.contains("gone/a.rs"), "removed dir:\n{out}");
        assert!(
            out.contains("[-]"),
            "removed dir shows the deletion:\n{out}"
        );

        let log = log_at(dir.path(), "HEAD~1..HEAD", Some("old")).unwrap();
        assert!(
            log.contains("move from old"),
            "log with a dir scope:\n{log}"
        );
    }

    #[test]
    fn scope_on_an_unchanged_directory_says_no_changes() {
        let dir = repo_with_changes_in_src();
        fs::create_dir_all(dir.path().join("docs")).unwrap();
        let out = diff_at(dir.path(), Source::Uncommitted, Some("docs")).unwrap();
        assert!(out.contains("No changes"), "{out}");
        let err = diff_at(dir.path(), Source::Uncommitted, Some("nowhere")).unwrap_err();
        assert!(matches!(err, DiffError::NotInDiff { .. }), "{err}");
    }

    /// An absolute scope names its own checkout. A scope in another worktree
    /// used to be matched against the launch checkout's changes, found none
    /// there and answered "No changes" for a folder full of edits (#321).
    #[test]
    fn absolute_scope_in_another_checkout_diffs_that_checkout() {
        let launch = repo_with(&[("here.rs", "fn here() {\n    1\n}\n")]);
        write_files(launch.path(), &[("here.rs", "fn here() {\n    2\n}\n")]);
        let other = repo_with(&[
            ("prompts/base.rs", "fn hello() {\n    1;\n}\n"),
            ("src/c.rs", "fn caller() {\n    hello();\n}\n"),
        ]);
        write_files(
            other.path(),
            &[("prompts/base.rs", "fn hello(n: u8) {\n    1;\n}\n")],
        );
        let dir = other.path().join("prompts");
        let dir = dir.to_str().unwrap();
        let file = format!("{dir}/base.rs");

        let without_root = run_diff_in(
            launch.path(),
            Source::Uncommitted,
            Some(dir),
            None,
            true,
            None,
        )
        .unwrap();
        let with_root = diff_at(launch.path(), Source::Uncommitted, Some(dir)).unwrap();
        let file_detail = diff_at(launch.path(), Source::Uncommitted, Some(&file)).unwrap();
        for out in [&without_root, &with_root, &file_detail] {
            assert!(
                out.contains("prompts/base.rs") && !out.contains("here.rs"),
                "the scope's checkout, not the launch one:\n{out}"
            );
        }
        assert!(
            without_root.contains("blast: `hello` signature changed — 1 caller may need updating"),
            "blast counts callers in the scope's checkout:\n{without_root}"
        );

        commit_all(other.path(), "change hello");
        let log = log_at(launch.path(), "HEAD~1..HEAD", Some(dir)).unwrap();
        assert!(
            log.contains("change hello"),
            "log in the scope's checkout:\n{log}"
        );
    }

    /// A relative scope that climbs out of the root's repository names the
    /// repository it lands in, as an absolute one does.
    #[test]
    fn relative_scope_that_leaves_the_repository_diffs_where_it_lands() {
        let parent = tempfile::tempdir().expect("failed to create tempdir");
        let launch = parent.path().join("launch");
        let other = parent.path().join("other");
        for (repo, file) in [(&launch, "here.rs"), (&other, "prompts/base.rs")] {
            fs::create_dir_all(repo).unwrap();
            git(repo, &["init", "-q"]);
            write_files(repo, &[(file, "fn f() {\n    1\n}\n")]);
            commit_all(repo, "base");
            write_files(repo, &[(file, "fn f() {\n    2\n}\n")]);
        }
        let out = diff_at(&launch, Source::Uncommitted, Some("../other/prompts")).unwrap();
        assert!(
            out.contains("prompts/base.rs") && !out.contains("here.rs"),
            "the checkout the scope lands in:\n{out}"
        );
    }

    /// A patch names its files from a repository it does not record, so an
    /// absolute scope has nothing to match. It is refused, never answered
    /// with "No changes".
    #[test]
    fn absolute_scope_on_a_patch_is_refused() {
        let dir = setup_test_repo();
        let patch = dir.path().join("test.patch");
        fs::write(
            &patch,
            "diff --git a/src/main.rs b/src/main.rs\n--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1,1 +1,1 @@\n-fn hello() {\n+fn hullo() {\n",
        )
        .unwrap();
        let scope = dir.path().join("src");
        let scope = scope.to_str().unwrap();
        let err = diff_at(dir.path(), Source::Patch(patch), Some(scope)).unwrap_err();
        assert!(
            matches!(&err, DiffError::UnplacedScope { scope: named } if named == scope),
            "{err}"
        );
    }

    /// An absolute scope outside every repository has no diff to show, so it
    /// is an error, never "No changes".
    #[test]
    fn absolute_scope_outside_a_repository_is_an_error() {
        let launch = repo_with(&[("here.rs", "fn here() {}\n")]);
        let outside = tempfile::tempdir().expect("failed to create tempdir");
        let scope = outside.path().to_str().unwrap();
        let err = diff_at(launch.path(), Source::Uncommitted, Some(scope)).unwrap_err();
        let DiffError::NoRepository { git, .. } = &err else {
            panic!("{err}");
        };
        assert!(
            matches!(
                &**git,
                DiffError::ScopeOutsideGit { scope: named, source: GitError::NotARepository { .. } }
                    if named == scope
            ),
            "{err}"
        );
    }

    #[test]
    fn scope_that_matches_several_files_by_name_is_ambiguous() {
        let dir = repo_with(&[
            ("a/mod.rs", "fn a() {\n    1\n}\n"),
            ("b/mod.rs", "fn b() {\n    1\n}\n"),
        ]);
        write_files(
            dir.path(),
            &[
                ("a/mod.rs", "fn a() {\n    2\n}\n"),
                ("b/mod.rs", "fn b() {\n    2\n}\n"),
            ],
        );
        let err = diff_at(dir.path(), Source::Uncommitted, Some("mod.rs")).unwrap_err();
        let named = ["a/mod.rs", "b/mod.rs"].map(PathBuf::from);
        assert!(
            matches!(&err, DiffError::AmbiguousScope { matches, .. } if *matches == named),
            "{err}"
        );
        let out = diff_at(dir.path(), Source::Uncommitted, Some("a/mod.rs")).unwrap();
        assert!(out.contains("# Diff: a/mod.rs"), "{out}");
    }

    /// `file:name` picks the one changed symbol of that name. An unchanged
    /// symbol of the same name in another type is no rival.
    #[test]
    fn function_scope_ignores_unchanged_symbols_of_the_same_name() {
        let dir = repo_with(&[("src/service.ts", TWO_RUNS)]);
        let changed = TWO_RUNS.replacen("value = 1", "value = 2", 1);
        write_files(dir.path(), &[("src/service.ts", &changed)]);
        let out = diff_at(dir.path(), Source::Uncommitted, Some("src/service.ts:run")).unwrap();
        assert!(!out.contains("ambiguous"), "{out}");
        assert!(out.contains("A::run") && out.contains("value = 2"), "{out}");
    }
}
