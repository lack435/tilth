//! The files of a commit, read out of git's object store in place of the
//! working tree. Nothing is fetched, checked out or written.
//!
//! A [`Snapshot`] names the files by the paths they have in the working tree,
//! whether or not they are there now. It never looks at the working tree for
//! one: what the commit does not hold is an error or left out.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use thiserror::Error;
use tilth_core::program::walk::Kept;
use tilth_core::program::{canonical, shown, source::OpenFile};
use tilth_core::{TilthError, WalkConfig};

use crate::exit::Exit;
use crate::git::{self, Git, GitError, Hold, MAX_BLOB, Object, Objects};
use crate::process;
use crate::scope::{Scope, ScopeError};

/// How many links to follow from one to the next before it is a loop.
const MOST_LINKS: usize = 8;

/// A commit, as the caller named it.
#[derive(Debug)]
struct Commit {
    name: String,
    id: String,
    /// The folder of the work tree that git runs in.
    dir: PathBuf,
    /// The top of that work tree.
    top: String,
}

/// Where a path is in a repository, whether or not anything is there. Links on
/// disk play no part: the commit may hold others.
#[derive(Clone)]
struct Place {
    /// A folder of the work tree that is on disk.
    dir: PathBuf,
    top: String,
    /// The path below `top`, as git writes one. Empty for `top` itself.
    path: String,
}

/// The root of a call, and where it is. What is below it is looked for in its
/// repository, not in one that lies inside that.
struct Root {
    path: PathBuf,
    place: Place,
}

/// A line of `git ls-tree`.
struct Listed {
    /// Below the top of the repository.
    path: PathBuf,
    kind: Kind,
    id: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    Link,
    Folder,
    Submodule,
}

/// What a commit has at a path.
enum Found {
    File {
        id: String,
    },
    /// The path of the folder, as the commit has it.
    Folder(PathBuf),
}

/// What stands at a path a [`Snapshot`] was made of.
enum Stands {
    File {
        id: String,
    },
    /// Its entries, sorted by name.
    Folder(Vec<Entry>),
    Absent(Absent),
}

/// An entry of a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub name: PathBuf,
    pub kind: EntryKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EntryKind {
    /// Its size, where the clone holds the file.
    File(Option<u64>),
    Link,
    Folder,
}

/// Files of one commit: those at the paths a read names, or those a search
/// looks through.
pub(crate) struct Snapshot {
    commit: Commit,
    stands: HashMap<PathBuf, Stands>,
    /// What a search looks through, and its files in path order.
    scope: Scope,
    files: Vec<File>,
    /// Reads the files asked for one at a time.
    objects: Mutex<Option<Objects>>,
    /// What the last walk of the files left out.
    left_out: Mutex<LeftOut>,
    /// Whether the call set `gitignore`, which changes nothing here.
    sets_gitignore: bool,
}

/// A file a search looks through.
pub(crate) struct File {
    pub path: PathBuf,
    pub id: String,
}

/// How many files a walk of a snapshot did not look into.
#[derive(Clone, Copy, Default)]
pub(crate) struct LeftOut {
    pub lfs: usize,
    pub missing: usize,
    pub too_large: usize,
}

/// Why a call that names a commit has no answer.
#[derive(Debug, Error)]
pub enum RevisionError {
    #[error(
        "`ref` reads from git, and \"{}\" is in no git work tree. Leave `ref` out to read the files on disk. {}",
        shown::path(dir),
        said
    )]
    NoRepository { dir: PathBuf, said: String },
    #[error("{} is no text, so `ref` cannot ask git for it", shown::path(path))]
    NotText { path: PathBuf },
    #[error("ref '{name}' names no commit. Name a branch, a tag or a commit")]
    NotACommit { name: String },
    #[error(transparent)]
    Absent(#[from] Absent),
    #[error(transparent)]
    Git(#[from] GitError),
    #[error(transparent)]
    Scope(#[from] ScopeError),
    #[error(transparent)]
    Glob(#[from] TilthError),
}

/// Why a commit gives no file at a path.
#[derive(Clone, Debug, Error)]
pub enum Absent {
    #[error("{} is not in {commit}", shown::path(path))]
    NotThere { path: PathBuf, commit: String },
    #[error(
        "{} is in a submodule in {commit}: its files are in a repository of their own. To read a commit of that one, name its folder as `root`",
        shown::path(path)
    )]
    Submodule { path: PathBuf, commit: String },
    #[error(
        "{} is in another repository than the first path: `ref` names a commit of one",
        shown::path(path)
    )]
    OtherRepository { path: PathBuf },
    #[error("{} is a file that Git LFS keeps{}. {commit} holds only a pointer to it, and tilth downloads nothing", shown::path(path), lfs_size(*bytes))]
    Lfs {
        path: PathBuf,
        commit: String,
        bytes: Option<u64>,
    },
    #[error(
        "{} is in {commit}, but this clone does not hold its contents (a partial clone), and tilth downloads nothing",
        shown::path(path)
    )]
    NotHeld { path: PathBuf, commit: String },
    #[error(
        "{} is {bytes} bytes in {commit}, over the {MAX_BLOB} that tilth reads of one file of a commit",
        shown::path(path)
    )]
    TooLarge {
        path: PathBuf,
        commit: String,
        bytes: u64,
    },
}

impl RevisionError {
    #[must_use]
    pub fn exit(&self) -> Exit {
        match self {
            Self::NoRepository { .. } => Exit::Failed,
            Self::NotText { .. } | Self::NotACommit { .. } | Self::Glob(_) => Exit::Refused,
            Self::Absent(absent) => absent.exit(),
            Self::Git(e) => e.exit(),
            Self::Scope(e) => e.exit(),
        }
    }
}

impl Absent {
    fn exit(&self) -> Exit {
        match self {
            Self::NotThere { .. } => Exit::Missing,
            Self::Lfs { .. } | Self::NotHeld { .. } => Exit::Failed,
            Self::Submodule { .. } | Self::OtherRepository { .. } | Self::TooLarge { .. } => {
                Exit::Refused
            }
        }
    }
}

fn lfs_size(bytes: Option<u64>) -> String {
    bytes.map_or_else(String::new, |bytes| format!(" ({bytes} bytes)"))
}

impl Commit {
    /// The commit `name` names in the repository of `place`.
    fn named(name: &str, place: &Place) -> Result<Self, RevisionError> {
        let spec = format!("{name}^{{commit}}");
        let id = Git::new(&place.dir, "rev-parse")
            .args(&["--verify", "--quiet"])
            .revision(&spec)
            .success_on(1)
            .offline()
            .run();
        let refused = match id {
            // A range is a line for each of its ends.
            Ok(id) if id.lines().count() == 1 => {
                return Ok(Self {
                    name: name.to_owned(),
                    id: id.trim().to_owned(),
                    dir: place.dir.clone(),
                    top: place.top.clone(),
                });
            }
            Ok(_) => None,
            Err(e) => Some(e),
        };
        if git::is_unknown(&place.dir, name) {
            let revision = name.to_owned();
            return Err(GitError::UnknownRevision { revision }.into());
        }
        Err(refused.map_or_else(
            || RevisionError::NotACommit {
                name: name.to_owned(),
            },
            RevisionError::from,
        ))
    }

    /// `ref origin/main @ 1a2b3c4d`.
    fn label(&self) -> String {
        format!("ref {} @ {}", self.name, &self.id[..self.id.len().min(8)])
    }

    /// What `git ls-tree` prints of `path`, git's name for one: its entry, or
    /// with a `/` at the end those in it. An empty one is the whole commit.
    fn list(&self, args: &[&'static str], path: &str) -> Result<Vec<Listed>, GitError> {
        let mut git = Git::new(&self.dir, "ls-tree")
            .args(&["-z", "--full-tree"])
            .args(args)
            .revision(&self.id)
            .offline();
        if !path.is_empty() {
            git = git.revision(path);
        }
        let printed = git.run_for_bytes()?;
        let entries = printed.split(|&byte| byte == 0);
        Ok(entries.filter_map(listed).collect())
    }

    /// The entries of `folder`, by its path in the commit.
    fn children(&self, folder: &Path) -> Result<Vec<Listed>, GitError> {
        let path = as_git(folder).unwrap_or_default();
        let inside = if path.is_empty() { "" } else { "/" };
        self.list(&[], &(path + inside))
    }

    /// What the commit has at `path`, git's name for `asked`.
    fn find(&self, asked: &Path, path: &str) -> Result<Found, RevisionError> {
        let mut path = path.to_owned();
        for _ in 0..MOST_LINKS {
            if path.is_empty() {
                return Ok(Found::Folder(PathBuf::new()));
            }
            let (entry, rest) = match self.list(&[], &path)?.pop() {
                Some(entry) => (entry, Vec::new()),
                None => self.step_to(asked, &path)?,
            };
            match entry.kind {
                Kind::Submodule => {
                    return Err(Absent::Submodule {
                        path: asked.to_path_buf(),
                        commit: self.label(),
                    }
                    .into());
                }
                Kind::Link => {
                    let to = self.link_target(&entry)?;
                    let to = to.ok_or_else(|| self.not_there(asked))?;
                    let to = std::iter::once(to.as_str()).chain(rest);
                    let steps: Vec<&str> = to.filter(|step| !step.is_empty()).collect();
                    path = steps.join("/");
                }
                Kind::File if rest.is_empty() => return Ok(Found::File { id: entry.id }),
                Kind::Folder if rest.is_empty() => return Ok(Found::Folder(entry.path)),
                Kind::File | Kind::Folder => break,
            }
        }
        Err(self.not_there(asked).into())
    }

    /// The entry that `path` leads to a step at a time, where it is not one's
    /// own path: the last one, or the first that is no folder, with the steps
    /// after it. On Windows a step in another case than the commit's names the
    /// same entry, as it does on disk.
    fn step_to<'p>(
        &self,
        asked: &Path,
        path: &'p str,
    ) -> Result<(Listed, Vec<&'p str>), RevisionError> {
        let mut steps = path.split('/');
        let mut folder = PathBuf::new();
        while let Some(step) = steps.next() {
            let mut entries = self.children(&folder)?;
            let name = |entry: &Listed| {
                entry
                    .path
                    .file_name()
                    .and_then(OsStr::to_str)
                    .map(str::to_owned)
            };
            let is_same = |entry: &Listed| name(entry).as_deref() == Some(step);
            let is_alike = |entry: &Listed| {
                cfg!(windows)
                    && name(entry).is_some_and(|name| name.to_lowercase() == step.to_lowercase())
            };
            let at = entries.iter().position(is_same);
            let at = at.or_else(|| entries.iter().position(is_alike));
            let entry = entries.swap_remove(at.ok_or_else(|| self.not_there(asked))?);
            let rest: Vec<&str> = steps.clone().collect();
            if entry.kind != Kind::Folder || rest.is_empty() {
                return Ok((entry, rest));
            }
            folder = entry.path;
        }
        Err(self.not_there(asked).into())
    }

    /// Where `link` leads, or `None` out of the repository.
    fn link_target(&self, link: &Listed) -> Result<Option<String>, GitError> {
        let mut objects = Objects::of(&self.dir)?;
        let read = objects
            .ask(std::iter::once(link.id.as_str()))
            .and_then(|()| objects.next(Hold::Any));
        let Ok(Object::Held(target)) = read else {
            return Ok(None);
        };
        let mut steps: Vec<PathBuf> = Vec::new();
        let folder = link.path.parent().unwrap_or(&link.path);
        for part in folder.join(path_of(&target)).components() {
            match part {
                Component::Normal(name) => steps.push(name.into()),
                Component::ParentDir if steps.pop().is_none() => return Ok(None),
                Component::ParentDir | Component::CurDir => {}
                Component::RootDir | Component::Prefix(_) => return Ok(None),
            }
        }
        Ok(as_git(&steps.iter().collect::<PathBuf>()))
    }

    fn not_there(&self, asked: &Path) -> Absent {
        Absent::NotThere {
            path: asked.to_path_buf(),
            commit: self.label(),
        }
    }
}

impl Place {
    /// Where the absolute path `path` is, by `root` where that is above it.
    fn of(path: &Path, root: Option<&Root>) -> Result<Self, RevisionError> {
        let path = canonical::normalize_path(path);
        if let Some(root) = root
            && let Ok(below) = path.strip_prefix(&root.path)
        {
            return root.place.below(below);
        }
        // A link on disk may lead elsewhere than the commit's, so where one is
        // in a work tree itself, the path is looked for beside it.
        let mut above: Vec<&Path> = path.ancestors().collect();
        above.reverse();
        let links = above.iter().filter(|path| path.is_symlink());
        for dir in links.filter_map(|link| link.parent()) {
            match Self::folder(dir) {
                Err(RevisionError::NoRepository { .. }) => {}
                place => return place?.below(path.strip_prefix(dir).unwrap_or(&path)),
            }
        }
        let nearest = above.iter().rev().find(|dir| dir.is_dir());
        let dir = nearest.copied().unwrap_or(&path);
        Self::folder(dir)?.below(path.strip_prefix(dir).unwrap_or(&path))
    }

    /// Where the folder `dir`, which is on disk, is.
    fn folder(dir: &Path) -> Result<Self, RevisionError> {
        let nowhere = |said: String| RevisionError::NoRepository {
            dir: dir.to_path_buf(),
            said,
        };
        let real = canonical::path(dir).map_err(|e| nowhere(e.to_string()))?;
        let printed = Git::new(&real, "rev-parse")
            .args(&["--show-toplevel", "--show-prefix"])
            .offline()
            .run()
            .map_err(|e| match e {
                GitError::Failed { stderr, .. } => nowhere(format!("Git says: {stderr}")),
                e => e.into(),
            })?;
        let (top, prefix) = printed.split_once('\n').unwrap_or((&printed, ""));
        let prefix = prefix.trim_end_matches(['\n', '\r']);
        Ok(Self {
            top: top.trim_end_matches('\r').to_owned(),
            path: prefix.trim_end_matches('/').to_owned(),
            dir: real,
        })
    }

    /// Where `path`, which is below this place, is.
    fn below(&self, path: &Path) -> Result<Self, RevisionError> {
        let below = as_git(path).ok_or_else(|| RevisionError::NotText {
            path: path.to_path_buf(),
        })?;
        let steps = [self.path.as_str(), &below];
        let steps: Vec<&str> = steps.into_iter().filter(|step| !step.is_empty()).collect();
        Ok(Self {
            path: steps.join("/"),
            ..self.clone()
        })
    }
}

impl Root {
    /// `root`, where it is in a repository. One that is in none may still
    /// hold some.
    fn of(root: Option<&Path>) -> Result<Option<Self>, RevisionError> {
        let Some(root) = root else { return Ok(None) };
        match Place::of(root, None) {
            Ok(place) => Ok(Some(Self {
                path: canonical::normalize_path(root),
                place,
            })),
            Err(RevisionError::NoRepository { .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

impl Snapshot {
    /// The files that `paths`, absolute, name in the commit `name`, of the
    /// repository that `root` is in, or else the first of them. What is wrong
    /// with one of several is told when it is read.
    pub(crate) fn of_paths(
        name: &str,
        root: Option<&Path>,
        paths: &[PathBuf],
    ) -> Result<Self, RevisionError> {
        let root = Root::of(root)?;
        let first = paths
            .first()
            .map_or_else(|| Path::new("."), PathBuf::as_path);
        let place = Place::of(first, root.as_ref())?;
        let commit = Commit::named(name, &place)?;
        let mut stands = HashMap::new();
        let mut place = Some(place);
        for path in paths {
            if stands.contains_key(path) {
                continue;
            }
            // The first one's is known.
            let place = place
                .take()
                .map_or_else(|| Place::of(path, root.as_ref()), Ok);
            stands.insert(path.clone(), commit.stands(path, place)?);
        }
        Ok(Self::new(commit, Scope::File(first.to_path_buf()), stands))
    }

    /// What a search of `scope`, an absolute path, looks through in the commit
    /// `name`, by the policy of a walk with this `glob`.
    pub(crate) fn under(
        name: &str,
        root: Option<&Path>,
        scope: &Path,
        glob: Option<&str>,
        config: WalkConfig<'_>,
    ) -> Result<Self, RevisionError> {
        let scope = &canonical::normalize_path(scope);
        let place = Place::of(scope, Root::of(root)?.as_ref())?;
        let commit = Commit::named(name, &place)?;
        let (scope, mut files) = match commit.find(scope, &place.path)? {
            Found::File { id } => {
                let path = scope.clone();
                (Scope::File(path.clone()), vec![File { path, id }])
            }
            Found::Folder(real) => {
                let files = commit
                    .list(&["-r"], &as_git(&real).unwrap_or_default())?
                    .into_iter()
                    .filter(|listed| listed.kind == Kind::File);
                let files = files.filter_map(|listed| {
                    let path = scope.join(listed.path.strip_prefix(&real).ok()?);
                    Some(File {
                        path,
                        id: listed.id,
                    })
                });
                (Scope::Dir(scope.clone()), files.collect())
            }
        };
        let mut kept = Kept::new(scope.walk(glob, config)?)?;
        files.retain(|file| kept.keeps(&file.path));
        // As a walk gives them: git sorts `a.b/c` before `a/c`.
        files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        Ok(Self {
            files,
            ..Self::new(commit, scope, HashMap::new())
        })
    }

    fn new(commit: Commit, scope: Scope, stands: HashMap<PathBuf, Stands>) -> Self {
        Self {
            commit,
            stands,
            scope,
            files: Vec::new(),
            objects: Mutex::new(None),
            left_out: Mutex::default(),
            sets_gitignore: false,
        }
    }

    /// The commit, as an answer names it: `ref origin/main @ 1a2b3c4d`.
    pub(crate) fn label(&self) -> String {
        self.commit.label()
    }

    /// Says in the answer that `gitignore` changes nothing here, where the
    /// call `sets` it.
    pub(crate) fn told_gitignore(mut self, sets: bool) -> Self {
        self.sets_gitignore = sets;
        self
    }

    pub(crate) fn scope(&self) -> &Scope {
        &self.scope
    }

    /// The files a search looks through, in path order.
    pub(crate) fn files(&self) -> &[File] {
        &self.files
    }

    /// The lines an answer opens with: the commit, and what of it was left
    /// out.
    pub(crate) fn head(&self) -> String {
        let mut head = self.commit.label();
        let LeftOut {
            lfs,
            missing,
            too_large,
        } = *self.left_out.lock().unwrap_or_else(PoisonError::into_inner);
        let files = |n: usize| if n == 1 { "file" } else { "files" };
        if lfs > 0 {
            let _ = write!(
                head,
                "\n> Not searched: {lfs} {} that Git LFS keeps, of which git holds only a pointer.",
                files(lfs)
            );
        }
        if missing > 0 {
            let _ = write!(
                head,
                "\n> Not read: {missing} {} that this clone does not hold (a partial clone).",
                files(missing)
            );
        }
        if too_large > 0 {
            let _ = write!(
                head,
                "\n> Not searched: {too_large} {} over {} MB.",
                files(too_large),
                MAX_BLOB / 1_000_000
            );
        }
        if self.sets_gitignore {
            head.push_str(
                "\n> gitignore has no effect with ref: a commit holds no ignored or untracked files.",
            );
        }
        head.push_str("\n\n");
        head
    }

    /// Takes what a walk left out, in place of what the one before did: every
    /// walk of a snapshot is of the same files.
    pub(crate) fn set_left_out(&self, left_out: LeftOut) {
        *self.left_out.lock().unwrap_or_else(PoisonError::into_inner) = left_out;
    }

    /// Reads objects of the repository, for a thread of its own.
    pub(crate) fn reader(&self) -> Result<Objects, GitError> {
        Objects::of(&self.commit.dir)
    }

    /// How many bytes each of `files` has. One this clone does not hold is
    /// left out, and counted in [`head`](Self::head).
    pub(crate) fn sizes(&self, files: &[&File]) -> Result<HashMap<String, u64>, RevisionError> {
        let ids = files.iter().map(|file| file.id.as_str());
        let sizes = git::sizes(&self.commit.dir, ids)?;
        let is_missing = |file: &&&File| !sizes.contains_key(&file.id);
        self.set_left_out(LeftOut {
            missing: files.iter().filter(is_missing).count(),
            ..LeftOut::default()
        });
        Ok(sizes)
    }

    /// The entries of the folder at `path`; `None` where a file is there.
    pub(crate) fn folder(&self, path: &Path) -> Result<Option<&[Entry]>, Absent> {
        match self.stands.get(path) {
            Some(Stands::Folder(entries)) => Ok(Some(entries)),
            Some(Stands::Absent(absent)) => Err(absent.clone()),
            Some(Stands::File { .. }) | None => Ok(None),
        }
    }

    /// The file at `path`, one this snapshot was made of.
    pub(crate) fn open(&self, path: &Path) -> Result<OpenFile, RevisionError> {
        let id = match self.stands.get(path) {
            Some(Stands::File { id }) => id,
            Some(Stands::Absent(absent)) => return Err(absent.clone().into()),
            Some(Stands::Folder(_)) | None => {
                let at = self
                    .files
                    .binary_search_by(|file| file.path.as_path().cmp(path));
                match at {
                    Ok(at) => &self.files[at].id,
                    Err(_) => return Err(self.commit.not_there(path).into()),
                }
            }
        };
        let object = self.read(id).map_err(|source| GitError::Io {
            command: "cat-file",
            source,
        })?;
        let (path, commit) = (path.to_path_buf(), self.commit.label());
        Err(match object {
            Object::Held(bytes) => match lfs_pointer(&bytes) {
                None => return Ok(OpenFile::holding(bytes)),
                Some(LfsPointer { bytes }) => Absent::Lfs {
                    path,
                    commit,
                    bytes,
                },
            },
            Object::TooLarge(bytes) => Absent::TooLarge {
                path,
                commit,
                bytes,
            },
            Object::Missing | Object::Binary => Absent::NotHeld { path, commit },
        }
        .into())
    }

    /// The object `id`, by one git that runs as long as the snapshot is kept.
    fn read(&self, id: &str) -> io::Result<Object> {
        let mut kept = self.objects.lock().unwrap_or_else(PoisonError::into_inner);
        let mut objects = match kept.take() {
            Some(objects) => objects,
            None => self.reader().map_err(io::Error::other)?,
        };
        objects.ask(std::iter::once(id))?;
        let object = objects.next(Hold::Any)?;
        *kept = Some(objects);
        Ok(object)
    }
}

impl Commit {
    /// What stands at `path`, which is at `place`. Only a failure of git
    /// itself is an error.
    fn stands(
        &self,
        path: &Path,
        place: Result<Place, RevisionError>,
    ) -> Result<Stands, RevisionError> {
        let absent = match place {
            Ok(place) if place.top == self.top => match self.find(path, &place.path) {
                Ok(Found::File { id }) => return Ok(Stands::File { id }),
                Ok(Found::Folder(folder)) => return self.entries(&folder).map(Stands::Folder),
                Err(RevisionError::Absent(absent)) => absent,
                Err(e) => return Err(e),
            },
            Ok(_) | Err(RevisionError::NoRepository { .. }) => Absent::OtherRepository {
                path: path.to_path_buf(),
            },
            Err(e) => return Err(e),
        };
        Ok(Stands::Absent(absent))
    }

    /// The entries of `folder`, by its path in the commit, sorted by name.
    fn entries(&self, folder: &Path) -> Result<Vec<Entry>, RevisionError> {
        let mut listed = self.children(folder)?;
        listed.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        let files = listed.iter().filter(|listed| listed.kind == Kind::File);
        let sizes = git::sizes(&self.dir, files.map(|file| file.id.as_str()))?;
        let entries = listed.iter().map(|listed| Entry {
            name: listed.path.file_name().unwrap_or_default().into(),
            kind: match listed.kind {
                Kind::Folder | Kind::Submodule => EntryKind::Folder,
                Kind::Link => EntryKind::Link,
                Kind::File => EntryKind::File(sizes.get(&listed.id).copied()),
            },
        });
        Ok(entries.collect())
    }
}

/// The folders at `depth` levels below `scope` that hold one of `files`
/// deeper down, and the files above that.
pub(crate) fn within<'f>(
    files: &'f [File],
    scope: &Path,
    depth: Option<usize>,
) -> (Vec<&'f File>, usize) {
    let mut unopened = HashSet::new();
    let shallow = files.iter().filter(|file| {
        let Some(depth) = depth else { return true };
        let below = file.path.strip_prefix(scope).unwrap_or(&file.path);
        if below.iter().count() <= depth {
            return true;
        }
        unopened.insert(below.iter().take(depth).collect::<PathBuf>());
        false
    });
    let shallow = shallow.collect();
    (shallow, unopened.len())
}

/// What Git LFS has git hold in place of a file.
pub(crate) struct LfsPointer {
    /// The size of the file it stands for.
    bytes: Option<u64>,
}

/// The LFS pointer that `bytes` are.
pub(crate) fn lfs_pointer(bytes: &[u8]) -> Option<LfsPointer> {
    /// The most a pointer takes, by the specification of LFS.
    const LONGEST: usize = 1024;
    if bytes.len() >= LONGEST || !bytes.starts_with(b"version https://git-lfs.github.com/spec/") {
        return None;
    }
    let text = process::text(bytes);
    let mut lines = text.lines();
    lines.find(|line| line.starts_with("oid "))?;
    let bytes = lines.find_map(|line| line.strip_prefix("size ")?.trim().parse().ok());
    Some(LfsPointer { bytes })
}

/// One entry of `git ls-tree -z`: `<mode> <type> <id>`, a tab and the path.
fn listed(entry: &[u8]) -> Option<Listed> {
    let tab = memchr::memchr(b'\t', entry)?;
    let about = process::text(&entry[..tab]);
    let mut fields = about.split(' ');
    let (mode, _, id) = (fields.next()?, fields.next()?, fields.next()?);
    Some(Listed {
        path: path_of(&entry[tab + 1..]),
        kind: match mode {
            "120000" => Kind::Link,
            "160000" => Kind::Submodule,
            "040000" => Kind::Folder,
            _ => Kind::File,
        },
        id: id.to_owned(),
    })
}

/// The path that git writes as `bytes`.
#[cfg(unix)]
fn path_of(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(OsStr::from_bytes(bytes))
}

/// The path that git writes as `bytes`, with the system's separators.
#[cfg(not(unix))]
fn path_of(bytes: &[u8]) -> PathBuf {
    native(&process::text(bytes))
}

/// `path`, as git writes one, with the system's separators.
fn native(path: &str) -> PathBuf {
    Path::new(path).components().collect()
}

/// `path` as git writes one, or `None` for a name that is no text.
fn as_git(path: &Path) -> Option<String> {
    let parts: Option<Vec<&str>> = path.iter().map(OsStr::to_str).collect();
    parts.map(|parts| parts.join("/"))
}
