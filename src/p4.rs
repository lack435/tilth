//! The one way tilth runs p4, the Perforce client.
//!
//! Each command only reads: `info`, `clients`, `fstat` and `print`. It has a
//! time limit, and no terminal, so a p4 that wants a password fails. p4 writes
//! its answers as marshalled records (`-G`), which hold any text and carry its
//! errors with a number each, whatever language p4 speaks. A path goes back to
//! p4 as the server spelled it, `@`, `#`, `%` and `*` encoded, and by stdin
//! (`-x -`), so no path is read as an option or outgrows a command line.

use std::collections::HashMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use thiserror::Error;
use tilth_core::program::{canonical, shown};

use crate::exit::Exit;
use crate::process::{self, Running};

/// How long the questions that find a workspace may take. A server that a
/// machine cannot reach often does not refuse, it says nothing.
const FIND_LIMIT: Duration = Duration::from_secs(15);

/// How long one command on a workspace's files may take.
const FILES_LIMIT: Duration = Duration::from_secs(60);

/// How much one command may answer with, but for the texts of files: about a
/// hundred thousand opened ones.
const ANSWER_LIMIT: usize = 32_000_000;

/// How large a file may be for its text to be read.
pub(crate) const FILE_LIMIT: usize = 10_000_000;

/// How much text is held at once, but for the end of the last file.
const TEXTS_LIMIT: usize = 64_000_000;

/// How much the names and numbers of a record may add to a text in it.
const RECORD_ROOM: usize = 64 * 1024;

/// Under test no p4 starts, so no test asks a server that the machine it runs
/// on is set up for. `tests/perforce.rs` starts one of its own.
const PROGRAM: &str = if cfg!(test) {
    "tilth-test-no-such-program"
} else {
    "p4"
};

/// Whether paths that differ in case alone are one path.
pub(crate) const FOLDS_CASE: bool = cfg!(any(windows, target_os = "macos"));

/// p4's number for an error that says nothing was found.
const EMPTY: i64 = 17;
/// Its number for a failure to reach the server.
const COMMUNICATION: i64 = 38;
/// Its number for a password that is wrong or not set, and also for a character
/// set the server does not take and a client it cannot use.
const CONFIGURATION: i64 = 36;
/// Its number for a session that has ended, and also for other things that it
/// does not let anybody do. What a user has no permission for has a number of
/// its own.
const ILLEGAL: i64 = 4;
/// The severity of an error that ended a command. A warning's is lower.
const FAILED: i64 = 3;

/// One answer of p4: fields by name.
type Record = HashMap<String, Vec<u8>>;

/// A Perforce client workspace on this machine.
#[derive(Debug)]
pub(crate) struct Workspace {
    /// The folder its files are in.
    pub root: PathBuf,
    pub client: String,
    charset: &'static str,
}

/// A file opened in a workspace.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Opened {
    /// Its path in the depot, as p4 encodes it.
    pub depot: String,
    /// Its path on this machine.
    pub local: PathBuf,
    /// `edit`, `add`, `delete`, `move/add` and the like.
    pub action: String,
    /// The revision the workspace has of it.
    pub revision: Option<u32>,
    /// The other end of a move, a depot path.
    pub moved: Option<String>,
    pub is_binary: bool,
}

/// What p4 has of a file, or why it gave nothing.
pub(crate) type Printed = Result<Vec<u8>, Withheld>;

/// Why there is no text of a file.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Withheld {
    #[error("{0}")]
    Refused(String),
    /// The text is over [`FILE_LIMIT`].
    #[error("larger than {} MB", FILE_LIMIT / 1_000_000)]
    TooLarge,
}

#[cfg(test)]
impl From<&str> for Withheld {
    fn from(said: &str) -> Self {
        Self::Refused(said.to_owned())
    }
}

/// The workspace that `dir` is in: of the user's clients for this host, the
/// one whose root is nearest above it. `P4CLIENT` is not asked: unset, it names
/// the machine, and set, it may name the client of another folder. A client's
/// further roots (`AltRoots`) count where `p4 clients` lists them. Where it
/// does not, a client whose main root is above `dir` is found in place of one
/// that has `dir` under such a root, so an answer names its client.
pub(crate) fn workspace(dir: &Path) -> Result<Workspace, P4Error> {
    // A Unicode server wants to be told a character set, and any other refuses
    // to be told one.
    match workspace_by(dir, "utf8") {
        Err(first @ (P4Error::Failed { .. } | P4Error::Refused { .. })) => {
            workspace_by(dir, "none").map_err(|second| {
                // The word is the same in every language p4 speaks.
                let is_charset = first.to_string().to_lowercase().contains("unicode");
                let is_known = !matches!(second, P4Error::Failed { .. } | P4Error::Refused { .. });
                if is_charset || is_known {
                    second
                } else {
                    first
                }
            })
        }
        found => found,
    }
}

fn workspace_by(dir: &Path, charset: &'static str) -> Result<Workspace, P4Error> {
    let p4 = P4 {
        dir,
        charset,
        client: None,
        deadline: Instant::now() + FIND_LIMIT,
    };
    let info = p4.run("info", &[])?;
    let of = |field| info.iter().find_map(|record| text(record, field));
    let host = of("clientHost").unwrap_or_default();
    let user = of("userName").unwrap_or_default();
    let clients = p4.run("clients", &["-u", &user])?;
    let (root, client) = nearest(&clients, dir, &host)?.ok_or_else(|| P4Error::NoWorkspace {
        dir: dir.to_path_buf(),
        user,
        host,
    })?;
    Ok(Workspace {
        root,
        client,
        charset,
    })
}

/// The root and the name of the client whose root is nearest above `dir`, of
/// those that `host` may use. A client with no host is for any.
fn nearest(
    clients: &[Record],
    dir: &Path,
    host: &str,
) -> Result<Option<(PathBuf, String)>, P4Error> {
    let usable: Vec<(PathBuf, String)> = clients
        .iter()
        .filter(|client| {
            text(client, "Host").is_none_or(|own| own.is_empty() || own.eq_ignore_ascii_case(host))
        })
        .flat_map(|client| {
            let further = (0..).map_while(|n| text(client, &format!("AltRoots{n}")));
            let roots = text(client, "Root").into_iter().chain(further);
            let name = text(client, "client").unwrap_or_default();
            roots.map(move |root| (root.into(), name.clone()))
        })
        .filter(|(root, _): &(PathBuf, String)| root.is_absolute())
        .collect();
    let above = |is_above: &dyn Fn(&Path) -> bool| -> Vec<(PathBuf, String)> {
        let found = usable.iter().filter(|(root, _)| is_above(root));
        found.cloned().collect()
    };
    let mut found = above(&|root| inside(dir, root).is_some());
    if found.is_empty()
        && let Ok(dir) = canonical::path(dir)
    {
        // A root may be spelled through a link or a substituted drive.
        found = above(&|root| canonical::path(root).is_ok_and(|r| inside(&dir, &r).is_some()));
    }
    let depth = |root: &Path| root.components().count();
    let deepest = found.iter().map(|(root, _)| depth(root)).max();
    found.retain(|(root, _)| Some(depth(root)) == deepest);
    if found.len() > 1 {
        let mut clients: Vec<String> = found.into_iter().map(|(_, client)| client).collect();
        clients.sort_unstable();
        return Err(P4Error::Ambiguous { clients });
    }
    Ok(found.pop())
}

/// `path` from `root`, where it lies inside.
pub(crate) fn inside(path: &Path, root: &Path) -> Option<PathBuf> {
    let mut rest = path.components();
    for want in root.components() {
        let (got, want) = (rest.next()?, want.as_os_str());
        let got = got.as_os_str();
        let is_same = got == want
            || FOLDS_CASE
                && got
                    .to_str()
                    .zip(want.to_str())
                    .is_some_and(|(a, b)| a.to_lowercase() == b.to_lowercase());
        if !is_same {
            return None;
        }
    }
    Some(rest.as_path().to_path_buf())
}

impl Workspace {
    /// The files opened in this workspace, wherever in it they are.
    pub(crate) fn opened(&self) -> Result<Vec<Opened>, P4Error> {
        const FIELDS: &str = "depotFile,clientFile,action,haveRev,workRev,movedFile,type,headType";
        let every = format!("//{}/...", self.client);
        let records = self.p4().run("fstat", &["-Ro", "-T", FIELDS, &every])?;
        Ok(records.iter().filter_map(opened).collect())
    }

    /// The text of each of `specs`, `<depot path>#<revision>`, by its spec. One
    /// p4 prints them all, unless they are too much to hold at once: then some
    /// have no entry, and are to be asked for again. At least one has.
    pub(crate) fn texts(&self, specs: &[&str]) -> Result<HashMap<String, Printed>, P4Error> {
        if specs.is_empty() {
            return Ok(HashMap::new());
        }
        let command = "print";
        let input = specs.iter().flat_map(|spec| [*spec, "\n"]).collect();
        let mut p4 = self.p4().start(command, &[], Some(input))?;
        let read = read_texts(&mut p4, specs, FILE_LIMIT, TEXTS_LIMIT);
        let mut read = read.map_err(|broken| broken.of(command))?;
        // One that is stopped here exits as it must.
        if !read.is_cut
            && let Some(failure) = ended(command, p4, read.has_error)?
        {
            // Its end may be missing.
            if let Some(last) = &read.last {
                read.by_spec.remove(last);
            }
            read.failure.get_or_insert(failure);
        }
        read.settled(specs)
    }

    fn p4(&self) -> P4<'_> {
        P4 {
            dir: &self.root,
            charset: self.charset,
            client: Some(&self.client),
            deadline: Instant::now() + FILES_LIMIT,
        }
    }
}

/// The opened file that a `record` of `p4 fstat` tells of.
fn opened(record: &Record) -> Option<Opened> {
    let revision = |field| text(record, field)?.parse().ok();
    let kind = text(record, "type").or_else(|| text(record, "headType"));
    Some(Opened {
        depot: text(record, "depotFile")?,
        local: text(record, "clientFile")?.into(),
        action: text(record, "action")?,
        // A file that was moved away may no longer count as had.
        revision: revision("haveRev").or_else(|| revision("workRev")),
        moved: text(record, "movedFile"),
        is_binary: kind.is_some_and(|kind| {
            let not_text = ["binary", "tempobj", "apple", "resource"];
            not_text.iter().any(|name| kind.contains(name))
        }),
    })
}

/// What was read of an answer of `p4 print`.
#[derive(Default)]
struct Texts {
    by_spec: HashMap<String, Printed>,
    /// The file whose text came last.
    last: Option<String>,
    /// What ended the command.
    failure: Option<P4Error>,
    /// Whether p4 told of an error, of a file or of the command.
    has_error: bool,
    /// The answer was not read to its end, because of its size.
    is_cut: bool,
}

/// Read the answer of `p4 print` for `specs`: up to the first text of more than
/// `file` bytes, or to the file after which the texts have `all` bytes.
fn read_texts(
    from: &mut impl Read,
    specs: &[&str],
    file: usize,
    all: usize,
) -> Result<Texts, Broken> {
    let mut read = Texts::default();
    // The file whose text is being read, and the bytes of those before it.
    let mut current: Option<String> = None;
    let mut held = 0;
    loop {
        let mut room = file + RECORD_ROOM;
        let mut record = match next_record(from, &mut room) {
            Ok(Some(record)) => record,
            Ok(None) => {
                read.last = current;
                return Ok(read);
            }
            Err(Broken::TooLong) => {
                let spec = current.ok_or(Broken::TooLong)?;
                read.by_spec.insert(spec, Err(Withheld::TooLarge));
                read.is_cut = true;
                return Ok(read);
            }
            Err(broken) => return Err(broken),
        };
        match text(&record, "code").as_deref() {
            Some("stat") => {
                let before = current.and_then(|spec| read.by_spec.get(&spec));
                held += before.map_or(0, |text| text.as_ref().map_or(0, Vec::len));
                if held >= all {
                    read.is_cut = true;
                    return Ok(read);
                }
                let spec = text(&record, "depotFile").zip(text(&record, "rev"));
                current = spec.map(|(depot, rev)| format!("{depot}#{rev}"));
                if let Some(spec) = &current {
                    read.by_spec.insert(spec.clone(), Ok(Vec::new()));
                }
            }
            Some("error") => {
                read.has_error = true;
                let said = said(&record);
                let of = specs.iter().find(|spec| {
                    let rest = said.strip_prefix(&one_line(spec));
                    rest.is_some_and(|rest| rest.starts_with([' ', ':']))
                });
                if let Some(spec) = of {
                    let why = Withheld::Refused(said);
                    read.by_spec.insert((*spec).to_owned(), Err(why));
                } else if let Some(failure) = failed("print", &record) {
                    read.failure = Some(failure);
                    // The end of the text before it may be missing.
                    if let Some(spec) = current.take() {
                        read.by_spec.remove(&spec);
                    }
                }
            }
            _ => {
                let into = current.as_ref().and_then(|spec| read.by_spec.get_mut(spec));
                if let (Some(entry), Some(data)) = (into, record.remove("data"))
                    && let Ok(text) = entry
                {
                    if text.len() + data.len() > file {
                        *entry = Err(Withheld::TooLarge);
                        read.is_cut = true;
                        return Ok(read);
                    }
                    text.extend(data);
                }
            }
        }
    }
}

impl Texts {
    /// The texts of `specs`, with the reason for each that has none, unless it
    /// is to be asked for again. A failure that gave nothing is the answer.
    fn settled(mut self, specs: &[&str]) -> Result<HashMap<String, Printed>, P4Error> {
        let has_some = specs.iter().any(|spec| self.by_spec.contains_key(*spec));
        if self.is_cut && has_some {
            return Ok(self.by_spec);
        }
        let why = match self.failure {
            Some(failure) if !has_some => return Err(failure),
            Some(failure) => failure.to_string(),
            None => "p4 print did not name it".to_owned(),
        };
        for spec in specs {
            if !self.by_spec.contains_key(*spec) {
                let why = Withheld::Refused(why.clone());
                self.by_spec.insert((*spec).to_owned(), Err(why));
            }
        }
        Ok(self.by_spec)
    }
}

/// How p4 is run: where, as which client, and until when.
struct P4<'a> {
    dir: &'a Path,
    charset: &'static str,
    client: Option<&'a str>,
    deadline: Instant,
}

impl P4<'_> {
    /// The records `p4 <command> <args>` answers with. That it found nothing
    /// is an answer, of none.
    fn run(&self, command: &'static str, args: &[&str]) -> Result<Vec<Record>, P4Error> {
        let mut p4 = self.start(command, args, None)?;
        let mut room = ANSWER_LIMIT;
        let mut records = Vec::new();
        let mut has_error = false;
        while let Some(record) =
            next_record(&mut p4, &mut room).map_err(|broken| broken.of(command))?
        {
            if let Some(failure) = failed(command, &record) {
                return Err(failure);
            }
            match text(&record, "code").as_deref() {
                Some("stat") => records.push(record),
                Some("error") => has_error = true,
                _ => {}
            }
        }
        ended(command, p4, has_error)?.map_or(Ok(records), Err)
    }

    /// Start `p4 <command> <args>`. `names` are further arguments, a line each.
    fn start(
        &self,
        command: &'static str,
        args: &[&str],
        names: Option<String>,
    ) -> Result<Running, P4Error> {
        // As in `Git::run`: no time left is no time to start.
        if Instant::now() >= self.deadline {
            return Err(P4Error::TimedOut { command });
        }
        let program = self.to_command(command, args, names.is_some());
        process::start(program, names, self.deadline).map_err(|source| match source.kind() {
            io::ErrorKind::NotFound => P4Error::Missing,
            _ => P4Error::Io { command, source },
        })
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "by design: the one place tilth starts p4"
    )]
    fn to_command(&self, command: &str, args: &[&str], has_names: bool) -> Command {
        let mut cmd = Command::new(PROGRAM);
        cmd.current_dir(self.dir)
            // p4 believes it over the folder it is started in, and looks for
            // the file `P4CONFIG` names from there up.
            .env("PWD", self.dir)
            .args(["-G", "-C", self.charset]);
        if let Some(client) = self.client {
            cmd.args(["-c", client]);
        }
        if has_names {
            cmd.args(["-x", "-"]);
        }
        cmd.arg(command).args(args);
        cmd
    }
}

/// The failure a `record` tells of, if it is one that ended the command.
fn failed(command: &'static str, record: &Record) -> Option<P4Error> {
    let generic = number(record, "generic");
    let is_failure = text(record, "code").as_deref() == Some("error")
        && number(record, "severity").is_none_or(|severity| severity >= FAILED)
        && generic != Some(EMPTY);
    is_failure.then(|| failure(command, said(record), generic))
}

/// Why a p4 whose answer has ended failed, if it did, so that part of an answer
/// is not taken for all of it. After an error that its answer `has_error` for,
/// be it a warning of one file, p4 may exit with 1, and that says nothing more.
/// What goes wrong before it speaks to a server it says on stderr.
fn ended(command: &'static str, p4: Running, has_error: bool) -> Result<Option<P4Error>, P4Error> {
    let (status, stderr) = p4.finish().map_err(|e| Broken::Io(e).of(command))?;
    if status.success() || (has_error && status.code() == Some(1)) {
        return Ok(None);
    }
    let said = one_line(&process::text(&stderr));
    let said = if said.is_empty() {
        status.to_string()
    } else {
        said
    };
    Ok(Some(failure(command, said, None)))
}

/// What `said` means, by p4's `generic` number for it where there is one.
fn failure(command: &'static str, said: String, generic: Option<i64>) -> P4Error {
    let has = |words: &[&str]| words.iter().any(|word| said.contains(word));
    if generic == Some(COMMUNICATION) || has(&["Connect to server failed", "P4PORT"]) {
        P4Error::Unreachable { said }
    } else if has(&["P4PASSWD", "login again", "p4 login"]) {
        P4Error::LoggedOut { said }
    } else if matches!(generic, Some(CONFIGURATION | ILLEGAL)) {
        P4Error::Refused { command, said }
    } else {
        P4Error::Failed { command, said }
    }
}

/// The text of a record's `field`.
fn text(record: &Record, field: &str) -> Option<String> {
    record.get(field).map(|bytes| process::text(bytes))
}

fn number(record: &Record, field: &str) -> Option<i64> {
    text(record, field)?.parse().ok()
}

/// What an error record says, on one line.
fn said(record: &Record) -> String {
    one_line(&text(record, "data").unwrap_or_default())
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Why no record could be read.
#[derive(Debug)]
enum Broken {
    /// It is no record, or half of one.
    Unreadable,
    /// It has more bytes than there was room for.
    TooLong,
    Io(io::Error),
}

impl Broken {
    fn of(self, command: &'static str) -> P4Error {
        match self {
            Self::Unreadable => P4Error::Unreadable { command },
            Self::TooLong => P4Error::TooMuch { command },
            Self::Io(e) if e.kind() == io::ErrorKind::TimedOut => P4Error::TimedOut { command },
            Self::Io(source) => P4Error::Io { command, source },
        }
    }
}

/// The next record of `p4 -G`, or `None` at the end: a Python dictionary of
/// strings and numbers, in Python's marshal format. Its bytes are taken from
/// `room`, and none is read that has no room.
fn next_record(from: &mut impl Read, room: &mut usize) -> Result<Option<Record>, Broken> {
    match take(from, 1, room)?.as_slice() {
        [] => return Ok(None),
        b"{" => {}
        _ => return Err(Broken::Unreadable),
    }
    let mut record = Record::new();
    // `0` ends a dictionary, where a key would start.
    while let Some(key) = value(from, room)? {
        let value = value(from, room)?.ok_or(Broken::Unreadable)?;
        record.insert(process::text(&key), value);
    }
    Ok(Some(record))
}

/// The next key or value, a number as its digits, or `None` for a `0`.
fn value(from: &mut impl Read, room: &mut usize) -> Result<Option<Vec<u8>>, Broken> {
    let kind = take(from, 1, room)?;
    if kind == b"0" {
        return Ok(None);
    }
    let number = take(from, 4, room)?;
    let number = number.try_into().map_err(|_| Broken::Unreadable)?;
    match kind.as_slice() {
        b"s" => {
            let count = u32::from_le_bytes(number) as usize;
            let bytes = take(from, count, room)?;
            let is_whole = bytes.len() == count;
            is_whole.then_some(Some(bytes)).ok_or(Broken::Unreadable)
        }
        b"i" => Ok(Some(i32::from_le_bytes(number).to_string().into_bytes())),
        _ => Err(Broken::Unreadable),
    }
}

/// The next `count` bytes, or fewer at the end.
fn take(from: &mut impl Read, count: usize, room: &mut usize) -> Result<Vec<u8>, Broken> {
    *room = room.checked_sub(count).ok_or(Broken::TooLong)?;
    let mut bytes = Vec::new();
    let read = from.take(count as u64).read_to_end(&mut bytes);
    read.map(|_| bytes).map_err(Broken::Io)
}

/// Why p4 gave no answer.
#[derive(Debug, Error)]
pub enum P4Error {
    #[error("p4 is not on the PATH")]
    Missing,
    #[error("failed to run p4 {command}: {source}")]
    Io {
        command: &'static str,
        source: io::Error,
    },
    /// It had not exited by its deadline and was stopped.
    #[error("p4 {command} did not finish in time; can this machine reach the Perforce server?")]
    TimedOut { command: &'static str },
    #[error("cannot reach the Perforce server: {said}")]
    Unreachable { said: String },
    #[error("not logged in to Perforce, run `p4 login`: {said}")]
    LoggedOut { said: String },
    /// p4 gives this one number to an ended session and to other refusals.
    #[error(
        "p4 {command} was refused; if you are not logged in to Perforce, run `p4 login`: {said}"
    )]
    Refused { command: &'static str, said: String },
    #[error("p4 {command} answered with more than {} MB", ANSWER_LIMIT / 1_000_000)]
    TooMuch { command: &'static str },
    /// `said` is what p4 said of any other failure.
    #[error("p4 {command} failed: {said}")]
    Failed { command: &'static str, said: String },
    #[error("p4 {command} answered in a form tilth cannot read")]
    Unreadable { command: &'static str },
    /// None of the clients of `user` for `host` has a root above `dir`.
    #[error(
        "no Perforce client of user '{user}' on host '{host}' has {} under its Root. \
         AltRoots may not be seen, and P4CLIENT is not used: make this folder's root the \
         client's Root",
        shown::path(dir)
    )]
    NoWorkspace {
        dir: PathBuf,
        user: String,
        host: String,
    },
    #[error("several Perforce clients share the nearest root: {}", clients.join(", "))]
    Ambiguous { clients: Vec<String> },
}

impl P4Error {
    #[must_use]
    pub fn exit(&self) -> Exit {
        match self {
            Self::Missing
            | Self::Io { .. }
            | Self::TimedOut { .. }
            | Self::Unreachable { .. }
            | Self::LoggedOut { .. }
            | Self::Refused { .. }
            | Self::TooMuch { .. }
            | Self::Failed { .. }
            | Self::Unreadable { .. }
            | Self::NoWorkspace { .. }
            | Self::Ambiguous { .. } => Exit::Failed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(fields: &[(&str, &str)]) -> Record {
        let field = |(key, value): &(&str, &str)| ((*key).to_owned(), value.as_bytes().to_vec());
        fields.iter().map(field).collect()
    }

    /// The folder `path` names on the system the test runs on.
    fn folder(path: &str) -> PathBuf {
        Path::new(if cfg!(windows) { "C:\\" } else { "/" }).join(path)
    }

    fn client(name: &str, host: &str, root: &str) -> Record {
        let root = folder(root);
        record(&[
            ("client", name),
            ("Host", host),
            ("Root", root.to_str().unwrap()),
        ])
    }

    /// Every record of `bytes`.
    fn records(mut bytes: &[u8]) -> Result<Vec<Record>, Broken> {
        let mut room = ANSWER_LIMIT;
        std::iter::from_fn(|| next_record(&mut bytes, &mut room).transpose()).collect()
    }

    /// `records` as `p4 -G` writes them.
    fn marshalled(records: &[Record]) -> Vec<u8> {
        let string = |bytes: &[u8]| [b"s", &(bytes.len() as u32).to_le_bytes()[..], bytes].concat();
        let field = |(key, value): (&String, &Vec<u8>)| [string(key.as_bytes()), string(value)];
        let record = |record: &Record| {
            let fields: Vec<u8> = record.iter().flat_map(field).flatten().collect();
            [b"{", fields.as_slice(), b"0"].concat()
        };
        records.iter().flat_map(record).collect()
    }

    fn stat(depot: &str) -> Record {
        record(&[("code", "stat"), ("depotFile", depot), ("rev", "3")])
    }

    fn data(data: &str) -> Record {
        record(&[("code", "text"), ("data", data)])
    }

    #[test]
    fn marshalled_records_hold_any_bytes() {
        let bytes = b"{s\x04\0\0\0codes\x04\0\0\0texts\x04\0\0\0datas\x04\0\0\0a\n{00{s\x01\0\0\0ni\xfe\xff\xff\xff0";
        let read = records(bytes).unwrap();
        assert_eq!(read[0], record(&[("code", "text"), ("data", "a\n{0")]));
        assert_eq!(read[1], record(&[("n", "-2")]));
        assert_eq!(records(b"").unwrap().len(), 0);
        for broken in [&bytes[..20], b"Perforce client error:", b"{s\xff\0\0\0a"] {
            assert!(matches!(records(broken), Err(Broken::Unreadable)));
        }
    }

    #[test]
    fn the_nearest_client_of_this_host_is_the_workspace() {
        let clients = [
            client("outer", "box", "ws"),
            client("inner", "BOX", "ws/game"),
            client("sibling", "box", "ws/ga"),
            client("elsewhere", "other", "ws/game/src"),
            client("any_host", "", "free"),
            Record::from_iter(
                client("two_roots", "box", "main")
                    .into_iter()
                    .chain(record(&[("AltRoots0", folder("alt").to_str().unwrap())])),
            ),
            record(&[("client", "no_root"), ("Host", ""), ("Root", "null")]),
        ];
        let found = |dir: &str| {
            let nearest = nearest(&clients, &folder(dir), "box").unwrap();
            nearest.map(|(_, client)| client)
        };
        assert_eq!(found("ws/game/src").as_deref(), Some("inner"));
        assert_eq!(found("ws/game").as_deref(), Some("inner"));
        assert_eq!(found("ws/other").as_deref(), Some("outer"));
        assert_eq!(found("free/x").as_deref(), Some("any_host"));
        assert_eq!(found("alt/x").as_deref(), Some("two_roots"));
        assert_eq!(found("nowhere"), None);
    }

    #[test]
    fn clients_that_share_a_root_are_named() {
        let clients = [client("b", "", "ws"), client("a", "box", "ws")];
        let error = nearest(&clients, &folder("ws/x"), "box").unwrap_err();
        assert_eq!(
            error.to_string(),
            "several Perforce clients share the nearest root: a, b"
        );
    }

    /// Lowercasing changes the length of some letters, so a path is compared
    /// by its parts and never cut by length.
    #[test]
    fn a_path_is_placed_by_its_parts() {
        let root = folder("dev/\u{130}/proj");
        assert_eq!(
            inside(&root.join("src/Foo.cpp"), &root),
            Some("src/Foo.cpp".into())
        );
        assert_eq!(inside(&folder("dev/project"), &folder("dev/proj")), None);
        let other_case = inside(&folder("DEV/x"), &folder("dev"));
        assert_eq!(other_case.is_some(), FOLDS_CASE);
    }

    #[test]
    fn a_failure_says_what_to_do() {
        let words = |said: &str, generic| failure("clients", said.into(), generic).to_string();
        assert!(
            words("Verbindung fehlgeschlagen", Some(COMMUNICATION)).starts_with("cannot reach")
        );
        assert!(
            words("Connect to server failed; check $P4PORT.", None).starts_with("cannot reach")
        );
        for said in [
            "Perforce password (P4PASSWD) invalid or unset.",
            "Your session has expired, please login again.",
        ] {
            assert!(words(said, None).contains("run `p4 login`"), "{said}");
        }
        // In another language only the number tells, and not for certain.
        for generic in [CONFIGURATION, ILLEGAL] {
            assert_eq!(
                words("Sitzung abgelaufen.", Some(generic)),
                "p4 clients was refused; if you are not logged in to Perforce, run `p4 login`: \
                 Sitzung abgelaufen."
            );
        }
        // No permission, which logging in does not give.
        let denied = "You don't have permission for this operation.";
        assert_eq!(
            words(denied, Some(6)),
            format!("p4 clients failed: {denied}")
        );
    }

    /// A p4 that is missing, or has no time left, says so before anything else.
    #[test]
    fn a_p4_that_does_not_start_is_named() {
        let mut p4 = P4 {
            dir: Path::new("."),
            charset: "utf8",
            client: None,
            deadline: Instant::now() + FIND_LIMIT,
        };
        assert!(matches!(p4.run("info", &[]), Err(P4Error::Missing)));
        p4.deadline = Instant::now();
        let late = p4.run("info", &[]);
        assert!(matches!(late, Err(P4Error::TimedOut { command: "info" })));
    }

    #[test]
    fn each_file_has_its_own_text_or_reason() {
        let refused = "//d/b.cpp#3 - protected namespace - access denied.\n";
        let error = record(&[("code", "error"), ("data", refused), ("severity", "3")]);
        let specs = [
            "//d/a%40x.cpp#3",
            "//d/b.cpp#3",
            "//d/c.cpp#3",
            "//d/d.cpp#3",
        ];
        let records = vec![
            stat("//d/a%40x.cpp"),
            data("one\n"),
            data("two\n"),
            error.clone(),
            stat("//d/c.cpp"),
        ];
        let read = |specs: &[&str], records: &[Record]| {
            let bytes = marshalled(records);
            let read = read_texts(&mut bytes.as_slice(), specs, 100, 1000);
            read.unwrap().settled(specs)
        };
        let ended = record(&[("code", "error"), ("data", "Gone."), ("severity", "3")]);
        let given = read(&specs, &[records, vec![ended.clone()]].concat()).unwrap();
        assert_eq!(given[specs[0]].as_deref(), Ok(&b"one\ntwo\n"[..]));
        assert_eq!(given[specs[1]], Err(refused.trim().into()));
        // The file before the failure may lack its end.
        assert_eq!(given[specs[2]], Err("p4 print failed: Gone.".into()));
        assert_eq!(given[specs[3]], Err("p4 print failed: Gone.".into()));
        // A file's own refusal is no failure of the command, even alone.
        assert_eq!(read(&specs[1..2], &[error]).unwrap().len(), 1);
        assert!(read(&specs[1..2], &[ended]).is_err());
    }

    /// Reading stops at a text over the limit, and before a file once enough
    /// is held. What was not read is left to ask for again.
    #[test]
    fn no_more_text_is_held_than_the_limits_allow() {
        let specs = ["//d/a#3", "//d/b#3", "//d/c#3"];
        let read = |a: &[&str], b: &str| {
            let mut records = vec![stat("//d/a")];
            records.extend(a.iter().map(|text| data(text)));
            records.extend([stat("//d/b"), data(b), stat("//d/c"), data("c")]);
            let bytes = marshalled(&records);
            let read = read_texts(&mut bytes.as_slice(), &specs, 10, 12).unwrap();
            let texts = read.settled(&specs).unwrap();
            specs.map(|spec| texts.get(spec).cloned())
        };
        let text = |text: &str| Some(Ok(text.as_bytes().to_vec()));
        let too_large = Some(Err(Withheld::TooLarge));
        assert_eq!(read(&["aa"], "b"), [text("aa"), text("b"), text("c")]);
        assert_eq!(
            read(&["aaaaaa", "aaaaa"], "b"),
            [too_large.clone(), None, None]
        );
        let one_record = "a".repeat(RECORD_ROOM + 20);
        assert_eq!(read(&[&one_record], "b"), [too_large.clone(), None, None]);
        assert_eq!(read(&["aa"], "bbbbbbbbbbb"), [text("aa"), too_large, None]);
        assert_eq!(
            read(&["aaaaaa"], "bbbbbb"),
            [text("aaaaaa"), text("bbbbbb"), None]
        );
        // A length that nothing follows is not made room for.
        let mut lie = &b"{s\xff\xff\xff\xff"[..];
        assert!(matches!(
            next_record(&mut lie, &mut 100),
            Err(Broken::TooLong)
        ));
    }
}
