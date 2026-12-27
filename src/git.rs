//! The one way tilth runs git.
//!
//! Every git command is a [`Git`]: it runs in the directory it is given,
//! pins the settings tilth's parsers depend on, and reads from stdin only
//! what tilth hands it. Options are `&'static str`, so only text tilth wrote
//! can become one. A revision or path from anywhere else goes after
//! `--end-of-options` or `--`, so git never reads it as an option:
//! `--output=<file>` would otherwise make git overwrite that file (#277).
//!
//! A failure is a [`GitError`]. Its text is git's own words after the
//! command that failed, or names the revision git cannot use. Nothing
//! reads meaning out of git's stderr, because git translates it; the variants
//! come from what was asked and how git exited.

mod objects;

use std::collections::HashMap;
use std::io::{self, BufRead, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use thiserror::Error;

use crate::exit::Exit;
use crate::process;

pub(crate) use objects::{Hold, MAX_BLOB, MOST_ASKED, Object, Objects, sizes};

/// Settings pinned on every command, most to git's own default, so the
/// reader's config never changes an answer: which lines a patch holds, which
/// files it pairs and in what order, and the text of a log.
const PINNED: [&str; 14] = [
    // A non-ASCII name as itself, not as octal escapes; the parser reads both.
    "core.quotePath=false",
    // An empty context line keeps its leading space, which the parser needs.
    "diff.suppressBlankEmpty=false",
    "diff.context=3",
    "diff.interHunkContext=0",
    "diff.algorithm=default",
    "diff.indentHeuristic=true",
    "diff.renames=true",
    "status.renames=true",
    "diff.renameLimit=1000",
    // An empty value names a file git then fails to read.
    "diff.orderFile=/dev/null",
    "diff.submodule=short",
    "diff.ignoreSubmodules=untracked",
    "log.showSignature=false",
    "i18n.logOutputEncoding=UTF-8",
];

/// One git command, built up and then run.
#[derive(Debug)]
#[must_use]
pub(crate) struct Git<'a> {
    dir: &'a Path,
    command: &'static str,
    args: Vec<&'static str>,
    revisions: Vec<&'a str>,
    /// The ones of `revisions` that the caller wrote.
    ranges: Vec<&'a str>,
    paths: Vec<&'a Path>,
    /// What git reads from stdin.
    input: Option<String>,
    also_success: Option<i32>,
    deadline: Option<Instant>,
    offline: bool,
}

impl<'a> Git<'a> {
    /// `git <command>`, run in `dir`.
    pub(crate) fn new(dir: &'a Path, command: &'static str) -> Self {
        Self {
            dir,
            command,
            args: Vec::new(),
            revisions: Vec::new(),
            ranges: Vec::new(),
            paths: Vec::new(),
            input: None,
            also_success: None,
            deadline: None,
            offline: false,
        }
    }

    /// Options and other arguments tilth writes itself.
    pub(crate) fn args(mut self, args: &[&'static str]) -> Self {
        self.args.extend_from_slice(args);
        self
    }

    /// A revision, range or `<rev>:<path>` spec, passed after
    /// `--end-of-options`.
    pub(crate) fn revision(mut self, revision: &'a str) -> Self {
        self.revisions.push(revision);
        self
    }

    /// A [`revision`](Self::revision) or range the caller wrote. A command
    /// that fails because of it says so, with [`GitError::UnknownRevision`]
    /// or [`GitError::OneFile`].
    pub(crate) fn range(mut self, range: &'a str) -> Self {
        self.ranges.push(range);
        self.revision(range)
    }

    /// A path, passed after `--`.
    pub(crate) fn path(mut self, path: &'a Path) -> Self {
        self.paths.push(path);
        self
    }

    /// Text for git to read from stdin.
    fn input(mut self, input: String) -> Self {
        self.input = Some(input);
        self
    }

    /// Read exit code `code` as success too. `git diff --no-index` exits 1
    /// when the files differ.
    pub(crate) fn success_on(mut self, code: i32) -> Self {
        self.also_success = Some(code);
        self
    }

    /// Stop git and fail with [`GitError::TimedOut`] if it has not exited
    /// by `deadline`. Several commands can share one deadline, so together
    /// they take no longer than it allows.
    pub(crate) fn deadline(mut self, deadline: Instant) -> Self {
        self.deadline = Some(deadline);
        self
    }

    /// Read only what the repository holds. In a partial clone git otherwise
    /// fetches an object it lacks from the remote. A path is then no pattern
    /// either.
    pub(crate) fn offline(mut self) -> Self {
        self.offline = true;
        self
    }

    /// Run git and return what it printed on stdout.
    pub(crate) fn run(&self) -> Result<String, GitError> {
        self.run_for_bytes().map(|printed| process::text(&printed))
    }

    /// [`run`](Self::run), its output as it was printed.
    pub(crate) fn run_for_bytes(&self) -> Result<Vec<u8>, GitError> {
        let command = self.command;
        // A deadline already past leaves no time to run anything, however
        // fast git would be: deciding before the spawn keeps the outcome
        // independent of how quickly git exits.
        if self
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Err(GitError::TimedOut { command });
        }
        let io = |source| GitError::Io { command, source };
        let output = process::run(self.to_command(), self.input.clone(), self.deadline)
            .map_err(io)?
            .ok_or(GitError::TimedOut { command })?;
        if !(output.status.success() || output.status.code() == self.also_success) {
            let mut ranges = self.ranges.iter();
            let refused = ranges.find_map(|range| refused_range(self.dir, range));
            return Err(refused.unwrap_or_else(|| GitError::Failed {
                command,
                stderr: process::text(&output.stderr).trim().to_string(),
            }));
        }
        Ok(output.stdout)
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "by design: the one place tilth starts git"
    )]
    fn to_command(&self) -> Command {
        let mut cmd = Command::new("git");
        // tilth only reads, so git skips the locks it takes only to write
        // back a refreshed index. A `git status` stopped by a time limit
        // would otherwise leave `.git/index.lock` behind (#357). The
        // variable, unlike `--no-optional-locks`, is ignored by a git
        // older than 2.15 instead of failing the command.
        cmd.env("GIT_OPTIONAL_LOCKS", "0")
            // It sets a diff's context over any config and option.
            .env_remove("GIT_DIFF_OPTS")
            .current_dir(self.dir)
            .args(PINNED.iter().flat_map(|setting| ["-c", setting]))
            .arg(self.command)
            .args(&self.args);
        if self.offline {
            cmd.env("GIT_NO_LAZY_FETCH", "1")
                // A git older than 2.44 does not know the first. This allows
                // no protocol, as none has the name.
                .env("GIT_ALLOW_PROTOCOL", "none")
                .env("GIT_LITERAL_PATHSPECS", "1");
        }
        if !self.revisions.is_empty() {
            cmd.arg("--end-of-options").args(&self.revisions);
        }
        if !self.paths.is_empty() {
            cmd.arg("--").args(&self.paths);
        }
        cmd
    }
}

/// The text of each file that one of `specs` names, as `<rev>:<path>` or, in
/// the index, `:<path>`. One git reads them all: to start git takes longer
/// than to read a file. A spec that names no file gives nothing, and neither
/// does one with a line break, since git reads a spec per line.
pub(crate) fn texts(
    dir: &Path,
    specs: impl Iterator<Item = String>,
) -> Result<HashMap<String, String>, GitError> {
    let specs: Vec<String> = specs.filter(|spec| !spec.contains('\n')).collect();
    if specs.is_empty() {
        return Ok(HashMap::new());
    }
    let command = "cat-file";
    let input = specs
        .iter()
        .flat_map(|spec| [spec.as_str(), "\n"])
        .collect();
    let git = Git::new(dir, command).args(&["--batch"]).input(input);
    let printed = git.run_for_bytes()?;
    let mut rest = &printed[..];
    let texts = specs.into_iter().filter_map(|spec| {
        let text = next_text(&mut rest).transpose()?;
        Some(text.map(|text| (spec, text)))
    });
    let texts: io::Result<_> = texts.collect();
    texts.map_err(|source| GitError::Io { command, source })
}

/// Reads the next answer of `git cat-file --batch` off `printed`: a line
/// `<id> <type> <size>`, the object and a line break, or for a spec that names
/// nothing a line that says so.
fn next_text(printed: &mut &[u8]) -> io::Result<Option<String>> {
    let mut header = String::new();
    printed.read_line(&mut header)?;
    let mut fields = header.trim_end().rsplit(' ');
    let size = fields.next().and_then(|size| size.parse().ok());
    let Some((size, kind)) = size.zip(fields.next()) else {
        return Ok(None);
    };
    let mut object = vec![0; size];
    printed.read_exact(&mut object)?;
    printed.read_exact(&mut [0])?;
    Ok((kind == "blob").then(|| process::text(&object)))
}

/// What is wrong with `range`, where a command failed on it: an end that
/// names nothing in the repository at `dir`, or a single file where a command
/// takes a whole revision.
fn refused_range(dir: &Path, range: &str) -> Option<GitError> {
    let mut ends = range
        .split("..")
        // The third dot of `a...b`.
        .map(|end| end.strip_prefix('.').unwrap_or(end))
        .filter(|end| !end.is_empty());
    if let Some(revision) = ends.find(|end| is_unknown(dir, end)) {
        let revision = revision.to_owned();
        return Some(GitError::UnknownRevision { revision });
    }
    let kind = Git::new(dir, "cat-file").args(&["-t"]).revision(range);
    kind.run()
        .is_ok_and(|kind| kind.trim() == "blob")
        .then(|| GitError::OneFile {
            revision: range.to_owned(),
        })
}

/// Whether `end` names nothing in the repository at `dir`. Git exits 128 for
/// any fatal error, so a command that failed does not tell;
/// `rev-parse --verify --quiet` exits 1 for this alone.
pub(crate) fn is_unknown(dir: &Path, end: &str) -> bool {
    let named = |end: &str| {
        // Git takes any full hash for a revision until it needs the object. A
        // `<rev>:<path>` takes no suffix, which would be part of the path.
        let spec = if end.contains(':') {
            end.to_owned()
        } else {
            format!("{end}^{{object}}")
        };
        Git::new(dir, "rev-parse")
            .args(&["--verify", "--quiet"])
            .revision(&spec)
            .success_on(1)
            .run()
            .map(|id| !id.is_empty())
    };
    match (named(end), end.split_once("@{")) {
        (Ok(named), _) => !named,
        // It is fatal too when a branch has no such entry in its log, or no
        // upstream, though the branch itself is there.
        (Err(_), Some((branch, _))) => {
            let branch = if branch.is_empty() { "HEAD" } else { branch };
            named(branch).unwrap_or(false)
        }
        (Err(_), None) => false,
    }
}

/// The top of the work tree `dir` is in. Git prints every diff path
/// relative to it, wherever it runs.
pub(crate) fn toplevel(dir: &Path) -> Result<PathBuf, GitError> {
    match Git::new(dir, "rev-parse").args(&["--show-toplevel"]).run() {
        Ok(top) => Ok(PathBuf::from(top.trim())),
        // Git finds no work tree at or above `dir`: no repository, a bare
        // one, or one it refuses to trust.
        Err(GitError::Failed { stderr, .. }) => Err(GitError::NotARepository { stderr }),
        Err(e) => Err(e),
    }
}

/// The id of the empty tree, in the hash format of the repository at
/// `dir`.
pub(crate) fn empty_tree(dir: &Path) -> Result<String, GitError> {
    // stdin is empty, so this hashes an empty tree.
    Git::new(dir, "hash-object")
        .args(&["-t", "tree", "--stdin"])
        .run()
        .map(|id| id.trim().to_string())
}

/// `HEAD`, or the empty tree when no commit was made yet on the branch it is.
/// Against the empty tree every file reads as new, so a `HEAD` that git cannot
/// read is an error instead.
pub(crate) fn head_or_empty_tree(dir: &Path) -> Result<String, GitError> {
    let names = |git: Git| match git.run() {
        Ok(name) => Ok(Some(name.trim().to_owned())),
        Err(GitError::Failed { .. }) => Ok(None),
        Err(e) => Err(e),
    };
    let verify = |args| names(Git::new(dir, "rev-parse").args(args));
    if verify(&["--verify", "--quiet", "HEAD^{commit}"])?.is_some() {
        return Ok("HEAD".to_owned());
    }
    // A branch with no commit has a name, but no id and no log.
    let branch = names(Git::new(dir, "symbolic-ref").args(&["--quiet", "HEAD"]))?;
    let Some(branch) = branch else {
        return Err(GitError::BrokenHead);
    };
    let has_id = verify(&["--verify", "--quiet", "HEAD"])?.is_some();
    let log = Git::new(dir, "reflog").args(&["exists"]).revision(&branch);
    if has_id || names(log)?.is_some() {
        return Err(GitError::BrokenHead);
    }
    empty_tree(dir)
}

/// The best common ancestor of `a` and `b`.
pub(crate) fn merge_base(dir: &Path, a: &str, b: &str) -> Result<String, GitError> {
    Git::new(dir, "merge-base")
        .range(a)
        .range(b)
        .run()
        .map(|id| id.trim().to_string())
}

/// Why a git command gave no result.
#[derive(Debug, Error)]
pub enum GitError {
    /// Git could not be started or read. A missing git is this, with
    /// `source.kind()` `NotFound`.
    #[error("failed to run git {command}: {source}")]
    Io {
        command: &'static str,
        source: io::Error,
    },
    /// The directory is in no work tree, from [`toplevel`].
    #[error("git rev-parse failed: {stderr}")]
    NotARepository { stderr: String },
    /// Git knows no `revision`, which the caller named.
    #[error("git knows no revision '{revision}'")]
    UnknownRevision { revision: String },
    /// `revision`, which the caller named, is `<rev>:<file>`, where the
    /// command takes a whole revision.
    #[error(
        "'{revision}' names one file. Name the revision alone, and give the file as the scope."
    )]
    OneFile { revision: String },
    /// `HEAD` names a commit, or a branch that had one, and git cannot read it.
    #[error("HEAD is broken: git cannot read the commit it names. `git fsck` says more")]
    BrokenHead,
    /// Git exited with a failure; `stderr` is what it said.
    #[error("git {command} failed: {stderr}")]
    Failed {
        command: &'static str,
        stderr: String,
    },
    /// Git had not exited by its deadline and was stopped.
    #[error("git {command} did not finish in time")]
    TimedOut { command: &'static str },
}

impl GitError {
    #[must_use]
    pub fn exit(&self) -> Exit {
        match self {
            Self::Io { .. }
            | Self::NotARepository { .. }
            | Self::BrokenHead
            | Self::Failed { .. }
            | Self::TimedOut { .. } => Exit::Failed,
            Self::UnknownRevision { .. } => Exit::Missing,
            Self::OneFile { .. } => Exit::Refused,
        }
    }
}

#[cfg(test)]
#[expect(
    clippy::disallowed_methods,
    reason = "by design: tests read the files they check, and fixtures run git themselves so the runner is not testing itself"
)]
pub(crate) mod tests {
    use std::time::Duration;

    use super::*;

    /// tilth only reads a repository, so git must never take the index lock
    /// for it: a `git status` stopped by the overview's time limit would
    /// leave `.git/index.lock` behind and break the user's next commit
    /// (#357).
    #[test]
    fn every_command_takes_no_optional_locks() {
        let cmd = Git::new(Path::new("."), "status").to_command();
        let locks = cmd
            .get_envs()
            .find(|(name, _)| *name == "GIT_OPTIONAL_LOCKS")
            .and_then(|(_, value)| value);
        assert_eq!(locks, Some(std::ffi::OsStr::new("0")));
    }

    /// Git reads a diff's context from this variable over any option and
    /// config, so no command inherits it.
    #[test]
    fn no_command_inherits_the_context_of_a_diff() {
        let cmd = Git::new(Path::new("."), "diff").to_command();
        let context = cmd.get_envs().find(|(name, _)| *name == "GIT_DIFF_OPTS");
        assert_eq!(context, Some((std::ffi::OsStr::new("GIT_DIFF_OPTS"), None)));
    }

    /// A repository's config, whatever it sets, leaves what a command prints
    /// as it is without it. Each setting is checked on git itself first: one
    /// that changes nothing there would prove nothing here.
    #[test]
    fn the_reader_s_config_changes_no_output() {
        let dir = repo();
        let p = dir.path();
        let write = |name: &str, text: &str| std::fs::write(p.join(name), text).unwrap();
        let submodule = |commit: &str| {
            let entry = format!("160000,{},vendor", commit.repeat(40));
            git(p, &["update-index", "--add", "--cacheinfo", &entry]);
        };
        let lines = |range: std::ops::Range<u32>| -> String {
            let lines: Vec<String> = range.map(|n| format!("line {n}\n")).collect();
            lines.concat()
        };
        let far = lines(0..30);
        write("far.txt", &far);
        write("swap.txt", "one\ntwo\nthree\n");
        write("one.txt", &lines(100..120));
        write("two.txt", &lines(200..220));
        write("loop.txt", "\nfor\n  a\nend\n\nlast\n");
        submodule("1");
        git(p, &["add", "*.txt"]);
        git(p, &["commit", "-qm", "caf\u{e9}"]);
        let edited = far.replace("line 5\n", "five\n");
        write("far.txt", &edited.replace("line 15\n", "fifteen\n"));
        write("swap.txt", "four\nthree\nthree\ntwo\n");
        for (from, to) in [("one.txt", "uno.txt"), ("two.txt", "\u{fc}no.txt")] {
            git(p, &["mv", from, to]);
            let text = std::fs::read_to_string(p.join(to)).unwrap();
            write(to, &format!("{text}more\n"));
        }
        write("loop.txt", "\nfor\n  b\nend\n\nfor\n  a\nend\n\nlast\n");
        submodule("2");
        write("order", "uno.txt\n*\n");
        let order = p.join("order");
        let diff = ["diff", "--no-color", "--cached"];
        git(p, &["add", "*.txt"]);
        let status = ["status", "--porcelain=v2"];
        let log = ["log", "--format=%s"];
        for (setting, value, args) in [
            ("diff.suppressBlankEmpty", "true", &diff[..]),
            ("diff.context", "0", &diff),
            ("diff.interHunkContext", "20", &diff),
            ("diff.algorithm", "patience", &diff),
            ("diff.indentHeuristic", "false", &diff),
            ("diff.renames", "false", &diff),
            ("status.renames", "false", &status),
            ("diff.renameLimit", "1", &diff),
            ("diff.orderFile", order.to_str().unwrap(), &diff),
            ("diff.submodule", "log", &diff),
            ("diff.ignoreSubmodules", "all", &diff),
            ("i18n.logOutputEncoding", "ISO-8859-1", &log),
        ] {
            let prints = || Git::new(p, args[0]).args(&args[1..]).run().unwrap();
            let (before, by_git) = (prints(), git(p, args));
            git(p, &["config", setting, value]);
            assert!(git(p, args) != by_git, "{setting} changes nothing in git");
            assert_eq!(prints(), before, "{setting}");
            git(p, &["config", "--unset", setting]);
        }
    }

    /// `git <args>` in `dir`, built so that nothing outside the repository
    /// steers it: no global or system config, so no signing or hooks, and a
    /// fixed identity, date and first branch, so a commit has the same hash
    /// on every machine and every run. Fixtures run git themselves, outside
    /// the runner, so the runner is not testing itself.
    fn command(dir: &Path, args: &[&str]) -> Command {
        const DATE: &str = "2026-01-01T00:00:00+0000";
        let mut cmd = Command::new("git");
        cmd.current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_DATE", DATE)
            .env("GIT_COMMITTER_DATE", DATE)
            .args([
                "-c",
                "init.defaultBranch=main",
                "-c",
                "user.name=tilth",
                "-c",
                "user.email=tilth@example.invalid",
            ])
            .args(args);
        cmd
    }

    /// What git itself prints on stderr for `args` in `dir`, so a test
    /// compares with git's words in whatever language git speaks here.
    /// Panics when git succeeds.
    pub(crate) fn git_stderr(dir: &Path, args: &[&str]) -> String {
        let out = command(dir, args).output().expect("run git");
        assert!(!out.status.success(), "git {args:?} must fail");
        String::from_utf8_lossy(&out.stderr).trim().to_string()
    }

    /// What `git <args>` prints in `dir`, trimmed. Panics with git's stderr
    /// when it fails.
    pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
        let out = command(dir, args).output().expect("run git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// An empty repository.
    pub(crate) fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("create tempdir");
        git(dir.path(), &["init", "-q"]);
        dir
    }

    /// Before a branch's first commit its files are new. Where git cannot read
    /// the commit, all of them would only look so.
    #[test]
    fn a_head_that_git_cannot_read_is_no_empty_tree() {
        let dir = repo();
        let p = dir.path();
        let empty = empty_tree(p).unwrap();
        assert_eq!(head_or_empty_tree(p).unwrap(), empty);
        std::fs::write(p.join("a.rs"), "fn a() {}\n").unwrap();
        git(p, &["add", "-A"]);
        git(p, &["commit", "-m", "one"]);
        assert_eq!(head_or_empty_tree(p).unwrap(), "HEAD");

        let branch = git(p, &["symbolic-ref", "HEAD"]);
        git(p, &["symbolic-ref", "HEAD", "refs/heads/fresh"]);
        assert_eq!(head_or_empty_tree(p).unwrap(), empty);
        git(p, &["symbolic-ref", "HEAD", branch.trim()]);
        let branch = p.join(".git").join(branch.trim());

        let is_broken = || matches!(head_or_empty_tree(p), Err(GitError::BrokenHead));
        for id in ["garbage\n".to_owned(), format!("{}\n", "12".repeat(20))] {
            std::fs::write(&branch, &id).unwrap();
            assert!(is_broken(), "{id}");
        }
        std::fs::remove_file(&branch).unwrap();
        assert!(is_broken(), "a branch that is gone");
    }

    /// Each text is the one `git show` gives, whatever it holds, and what names
    /// no file leaves the texts after it in their place.
    #[test]
    fn one_git_reads_the_texts_of_many_files() {
        let repo = repo();
        let p = repo.path();
        std::fs::create_dir(p.join("in")).unwrap();
        for (name, text) in [
            ("in/a b.rs", &b"fn a() {}\n"[..]),
            ("empty", b""),
            ("no final break", b"one\ntwo"),
            ("like a header", b"0123 blob 7\nmissing\n\n"),
            ("latin", b"caf\xe9\n"),
        ] {
            std::fs::write(p.join(name), text).unwrap();
        }
        git(
            p,
            &["add", "in", "empty", "no final break", "like a header"],
        );
        git(p, &["commit", "-qm", "files"]);
        git(p, &["add", "latin"]);
        let files = [
            "HEAD:in/a b.rs",
            "HEAD:empty",
            "HEAD:no final break",
            ":like a header",
            ":latin",
        ];
        let none = [
            "HEAD:gone blob 3",
            "HEAD:in",
            "HEAD:latin",
            "HEAD:two\nlines",
        ];
        let asked = none
            .iter()
            .zip(&files)
            .flat_map(|(none, file)| [none, file]);
        let asked = asked.chain(&files[4..]).map(ToString::to_string);
        let given = texts(p, asked).unwrap();
        let alone = files.map(|spec| {
            let text = Git::new(p, "show").revision(spec).run().unwrap();
            (spec.to_owned(), text)
        });
        assert_eq!(given, HashMap::from(alone));
        assert!(texts(p, std::iter::empty()).unwrap().is_empty());
    }

    /// A pipe holds less than either end of this has to say: git waits for a
    /// reader before it has read every spec.
    #[test]
    fn a_long_list_of_files_does_not_hang_git() {
        let repo = repo();
        let text = "line\n".repeat(20_000);
        std::fs::write(repo.path().join("long.txt"), &text).unwrap();
        git(repo.path(), &["add", "long.txt"]);
        let long = std::iter::repeat_n(":long.txt".to_owned(), 20);
        let gone = (0..20_000).map(|n| format!(":gone{n}"));
        let given = texts(repo.path(), long.chain(gone)).unwrap();
        assert_eq!(given, HashMap::from([(":long.txt".to_owned(), text)]));
    }

    /// A revision that starts with `-` still reaches git as a revision:
    /// `git diff --output=<file>` would truncate the file.
    #[test]
    fn a_revision_never_acts_as_an_option() {
        let repo = repo();
        let outside = tempfile::tempdir().expect("create tempdir");
        let victim = outside.path().join("victim.txt");
        std::fs::write(&victim, "keep me\n").unwrap();
        let injected = format!("--output={}", victim.display());

        let result = Git::new(repo.path(), "diff").revision(&injected).run();

        assert!(
            matches!(
                result,
                Err(GitError::Failed {
                    command: "diff",
                    ..
                })
            ),
            "{result:?}"
        );
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep me\n");
    }

    /// A path goes after `--`, so it is read as a path whatever its shape.
    #[test]
    fn a_path_never_acts_as_an_option() {
        let dir = tempfile::tempdir().expect("create tempdir");
        let a = dir.path().join("a.txt");
        let b = dir.path().join("--output=b.txt");
        std::fs::write(&a, "one\n").unwrap();
        std::fs::write(&b, "two\n").unwrap();

        let patch = Git::new(dir.path(), "diff")
            .args(&["--no-index"])
            .path(&a)
            .path(Path::new("--output=b.txt"))
            .success_on(1)
            .run()
            .unwrap();

        assert!(patch.contains("-one\n+two\n"), "{patch}");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "two\n");
    }

    #[test]
    fn outside_a_work_tree_is_not_a_repository() {
        let dir = tempfile::tempdir().expect("create tempdir");
        let err = toplevel(dir.path()).unwrap_err();
        let said = git_stderr(dir.path(), &["rev-parse", "--show-toplevel"]);
        assert!(
            matches!(&err, GitError::NotARepository { stderr } if *stderr == said),
            "{err:?}"
        );
        assert_eq!(err.to_string(), format!("git rev-parse failed: {said}"));
    }

    #[test]
    fn a_failed_command_carries_git_s_own_words() {
        let repo = repo();
        let err = Git::new(repo.path(), "show")
            .revision("no-such-ref")
            .run()
            .unwrap_err();
        let said = git_stderr(repo.path(), &["show", "--end-of-options", "no-such-ref"]);
        assert!(
            matches!(&err, GitError::Failed { command: "show", stderr } if *stderr == said),
            "{err:?}"
        );
        assert_eq!(err.to_string(), format!("git show failed: {said}"));
    }

    /// A revision the caller wrote is named when git does not know it, and
    /// any other failure of its command stays git's.
    #[test]
    fn an_unknown_revision_is_told_from_any_other_failure() {
        let repo = repo();
        let commit = |message| {
            git(
                repo.path(),
                &["commit", "-q", "--allow-empty", "-m", message],
            );
        };
        commit("one");
        git(repo.path(), &["checkout", "-q", "--orphan", "other"]);
        commit("two");
        let hash = "1".repeat(40);
        for (range, unknown) in [
            ("nosuch", "nosuch"),
            ("nosuch..HEAD", "nosuch"),
            ("..nosuch", "nosuch"),
            ("HEAD...nosuch", "nosuch"),
            ("HEAD~9", "HEAD~9"),
            ("HEAD@{9999}", "HEAD@{9999}"),
            ("HEAD..other@{upstream}", "other@{upstream}"),
            ("HEAD:gone.rs", "HEAD:gone.rs"),
            (hash.as_str(), hash.as_str()),
        ] {
            let err = Git::new(repo.path(), "log").range(range).run().unwrap_err();
            assert!(
                matches!(&err, GitError::UnknownRevision { revision } if revision == unknown),
                "{range}: {err:?}"
            );
        }
        std::fs::write(repo.path().join("there.rs"), "").unwrap();
        git(repo.path(), &["add", "there.rs"]);
        commit("three");
        // It is there, and a diff takes no single file of a revision.
        let one_file = Git::new(repo.path(), "diff").range("HEAD:there.rs").run();
        assert!(
            matches!(&one_file, Err(GitError::OneFile { revision }) if revision == "HEAD:there.rs"),
            "{one_file:?}"
        );
        let unrelated = merge_base(repo.path(), "main", "other").unwrap_err();
        assert!(
            matches!(unrelated, GitError::Failed { .. }),
            "{unrelated:?}"
        );
    }

    #[test]
    fn a_git_that_cannot_start_carries_the_system_s_error() {
        use std::error::Error as _;
        let dir = tempfile::tempdir().expect("create tempdir");
        let err = toplevel(&dir.path().join("gone")).unwrap_err();
        let source = err.source().expect("an I/O error").to_string();
        assert!(matches!(err, GitError::Io { .. }), "{err:?}");
        let words = format!("failed to run git rev-parse: {source}");
        assert_eq!(err.to_string(), words);
    }

    /// Exit code 1 fails unless the command reads it as success.
    #[test]
    fn exit_one_is_success_only_when_asked() {
        let dir = tempfile::tempdir().expect("create tempdir");
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::write(&a, "one\n").unwrap();
        std::fs::write(&b, "two\n").unwrap();
        let differ = || {
            Git::new(dir.path(), "diff")
                .args(&["--no-index"])
                .path(&a)
                .path(&b)
        };
        assert!(matches!(differ().run(), Err(GitError::Failed { .. })));
        assert!(differ().success_on(1).run().is_ok());
    }

    /// Git cannot exit before a deadline that has already passed, so it is
    /// stopped.
    #[test]
    fn a_command_past_its_deadline_is_stopped() {
        let dir = tempfile::tempdir().expect("create tempdir");
        let err = Git::new(dir.path(), "version")
            .deadline(Instant::now())
            .run()
            .unwrap_err();
        assert!(
            matches!(err, GitError::TimedOut { command: "version" }),
            "{err:?}"
        );
        assert_eq!(err.to_string(), "git version did not finish in time");
    }

    /// Before its deadline, a command gives the same result as without one.
    #[test]
    fn a_command_within_its_deadline_returns_its_output() {
        let dir = tempfile::tempdir().expect("create tempdir");
        let bounded = Git::new(dir.path(), "version")
            .deadline(Instant::now() + Duration::from_secs(60))
            .run()
            .unwrap();
        let unbounded = Git::new(dir.path(), "version").run().unwrap();
        assert!(bounded.starts_with("git version "), "{bounded}");
        assert_eq!(bounded, unbounded);
    }

    /// Output larger than a pipe holds is read while git runs, so git can
    /// finish writing it and exit (#356).
    #[test]
    fn output_longer_than_a_pipe_arrives_before_the_deadline() {
        let dir = tempfile::tempdir().expect("create tempdir");
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::write(&a, "").unwrap();
        std::fs::write(&b, "line\n".repeat(32 * 1024)).unwrap();
        let patch = Git::new(dir.path(), "diff")
            .args(&["--no-index"])
            .path(&a)
            .path(&b)
            .success_on(1)
            .deadline(Instant::now() + Duration::from_secs(60))
            .run()
            .unwrap();
        assert!(patch.len() > 128 * 1024, "{} bytes", patch.len());
    }
}
