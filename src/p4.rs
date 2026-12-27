//! The one way tilth runs p4, the Perforce client.
//!
//! Each command only reads: `info`, `clients`, `fstat` and `print`. It has a
//! time limit, and no terminal, so a p4 that wants a password fails. p4 writes
//! its answers as marshalled records (`-G`), which hold any text and carry its
//! errors with a number each, whatever language p4 speaks. A path goes back to
//! p4 as the server spelled it, `@`, `#`, `%` and `*` encoded, and by stdin
//! (`-x -`), so no path is read as an option or outgrows a command line.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use thiserror::Error;
use tilth_core::program::{canonical, shown};

use crate::exit::Exit;
use crate::process;

/// How long the questions that find a workspace may take. A server that a
/// machine cannot reach often does not refuse, it says nothing.
const FIND_LIMIT: Duration = Duration::from_secs(15);

/// How long one command on a workspace's files may take.
const FILES_LIMIT: Duration = Duration::from_secs(60);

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
/// The severity of an error that ended a command. A warning's is lower.
const FAILED: i64 = 3;

/// One answer of p4: fields by name.
type Record = HashMap<String, Vec<u8>>;

/// A Perforce client workspace on this machine.
#[derive(Debug)]
pub(crate) struct Workspace {
    /// The folder its files are in.
    pub root: PathBuf,
    client: String,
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

/// Why p4 gave no text of a file, in its words.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct Withheld(String);

#[cfg(test)]
impl From<&str> for Withheld {
    fn from(said: &str) -> Self {
        Self(said.to_owned())
    }
}

/// The workspace that `dir` is in: of the user's clients for this host, the
/// one whose root is nearest above it. `P4CLIENT` is not asked: unset, it names
/// the machine, and set, it may name the client of another folder.
pub(crate) fn workspace(dir: &Path) -> Result<Workspace, P4Error> {
    // A Unicode server wants to be told a character set, and any other refuses
    // to be told one.
    match workspace_by(dir, "utf8") {
        Err(P4Error::Failed { command, said }) => {
            workspace_by(dir, "none").map_err(|other| match other {
                P4Error::Failed { .. } => P4Error::Failed { command, said },
                other => other,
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
    let info = p4.run("info", &[], None)?;
    let of = |field| info.iter().find_map(|record| text(record, field));
    let host = of("clientHost").unwrap_or_default();
    let user = of("userName").unwrap_or_default();
    let clients = p4.run("clients", &["-u", &user], None)?;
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
        .filter_map(|client| Some((text(client, "Root")?.into(), text(client, "client")?)))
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
        let records = self
            .p4()
            .run("fstat", &["-Ro", "-T", FIELDS, &every], None)?;
        Ok(records.iter().filter_map(opened).collect())
    }

    /// The text of each of `specs`, `<depot path>#<revision>`, by its spec. One
    /// p4 prints them all.
    pub(crate) fn texts(&self, specs: &[&str]) -> Result<HashMap<String, Printed>, P4Error> {
        if specs.is_empty() {
            return Ok(HashMap::new());
        }
        let input = specs.iter().flat_map(|spec| [*spec, "\n"]).collect();
        let (records, failure) = self.p4().ask("print", &[], Some(input))?;
        texts(specs, records, failure)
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

/// What the `records` of `p4 print` hold of each of `specs`. `failure` is what
/// ended the command: alone it is the answer, and else that of the files after
/// it.
fn texts(
    specs: &[&str],
    records: Vec<Record>,
    failure: Option<P4Error>,
) -> Result<HashMap<String, Printed>, P4Error> {
    let mut texts: HashMap<String, Printed> = HashMap::new();
    let mut current = None;
    for mut record in records {
        match text(&record, "code").as_deref() {
            Some("stat") => {
                let spec = text(&record, "depotFile").zip(text(&record, "rev"));
                current = spec.map(|(depot, rev)| format!("{depot}#{rev}"));
                if let Some(spec) = &current {
                    texts.insert(spec.clone(), Ok(Vec::new()));
                }
            }
            Some("error") => {
                let said = said(&record);
                let of = specs.iter().find(|spec| {
                    let rest = said.strip_prefix(**spec);
                    rest.is_some_and(|rest| rest.starts_with([' ', ':']))
                });
                if let Some(spec) = of {
                    texts.insert((*spec).to_owned(), Err(Withheld(said)));
                }
            }
            _ => {
                let into = current.as_ref().and_then(|spec| texts.get_mut(spec));
                if let (Some(Ok(text)), Some(data)) = (into, record.remove("data")) {
                    text.extend(data);
                }
            }
        }
    }
    let why = match failure {
        Some(failure) if texts.values().all(Result::is_err) => return Err(failure),
        Some(failure) => failure.to_string(),
        None => "p4 print did not name it".to_owned(),
    };
    for spec in specs {
        if !texts.contains_key(*spec) {
            texts.insert((*spec).to_owned(), Err(Withheld(why.clone())));
        }
    }
    Ok(texts)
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
    fn run(
        &self,
        command: &'static str,
        args: &[&str],
        names: Option<String>,
    ) -> Result<Vec<Record>, P4Error> {
        let (mut records, failure) = self.ask(command, args, names)?;
        if let Some(failure) = failure {
            return Err(failure);
        }
        records.retain(|record| text(record, "code").as_deref() == Some("stat"));
        Ok(records)
    }

    /// Every record of an answer, and why the command failed if it did.
    /// `names` are further arguments, a line each.
    fn ask(
        &self,
        command: &'static str,
        args: &[&str],
        names: Option<String>,
    ) -> Result<(Vec<Record>, Option<P4Error>), P4Error> {
        // As in `Git::run`: no time left is no time to start.
        if Instant::now() >= self.deadline {
            return Err(P4Error::TimedOut { command });
        }
        let program = self.to_command(command, args, names.is_some());
        let output = process::run(program, names, Some(self.deadline))
            .map_err(|source| match source.kind() {
                io::ErrorKind::NotFound => P4Error::Missing,
                _ => P4Error::Io { command, source },
            })?
            .ok_or(P4Error::TimedOut { command })?;
        let records = records(&output.stdout).ok_or(P4Error::Unreadable { command })?;
        let failed = records.iter().find(|record| {
            text(record, "code").as_deref() == Some("error")
                && number(record, "severity").is_none_or(|severity| severity >= FAILED)
                && number(record, "generic") != Some(EMPTY)
        });
        let failure = if let Some(record) = failed {
            Some(failure(command, said(record), number(record, "generic")))
        } else if !output.status.success() && records.is_empty() {
            // What p4 says before it speaks to a server.
            let said = one_line(&process::text(&output.stderr));
            let said = if said.is_empty() {
                output.status.to_string()
            } else {
                said
            };
            Some(failure(command, said, None))
        } else {
            None
        };
        Ok((records, failure))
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

/// What `said` means, by p4's `generic` number for it where there is one.
fn failure(command: &'static str, said: String, generic: Option<i64>) -> P4Error {
    let has = |words: &[&str]| words.iter().any(|word| said.contains(word));
    if generic == Some(COMMUNICATION) || has(&["Connect to server failed", "P4PORT"]) {
        P4Error::Unreachable { said }
    } else if has(&["P4PASSWD", "login again", "p4 login"]) {
        P4Error::LoggedOut { said }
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

/// The records of `p4 -G`: Python dictionaries of strings and numbers, in
/// Python's marshal format. `None` when `bytes` are anything else.
fn records(mut bytes: &[u8]) -> Option<Vec<Record>> {
    let mut records = Vec::new();
    while !bytes.is_empty() {
        let mut record = Record::new();
        take(&mut bytes, 1).filter(|start| start == b"{")?;
        // `0` ends a dictionary, where a key would start.
        while !bytes.starts_with(b"0") {
            let key = value(&mut bytes)?;
            record.insert(process::text(&key), value(&mut bytes)?);
        }
        take(&mut bytes, 1)?;
        records.push(record);
    }
    Some(records)
}

/// The next key or value, a number as its digits.
fn value(bytes: &mut &[u8]) -> Option<Vec<u8>> {
    let kind = take(bytes, 1)?;
    let number = take(bytes, 4)?.try_into().ok()?;
    match kind {
        b"s" => take(bytes, u32::from_le_bytes(number) as usize).map(<[u8]>::to_vec),
        b"i" => Some(i32::from_le_bytes(number).to_string().into_bytes()),
        _ => None,
    }
}

fn take<'a>(bytes: &mut &'a [u8], count: usize) -> Option<&'a [u8]> {
    let (taken, rest) = bytes.split_at_checked(count)?;
    *bytes = rest;
    Some(taken)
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
    /// `said` is what p4 said of any other failure.
    #[error("p4 {command} failed: {said}")]
    Failed { command: &'static str, said: String },
    #[error("p4 {command} answered in a form tilth cannot read")]
    Unreadable { command: &'static str },
    /// None of the clients of `user` for `host` has a root above `dir`.
    #[error(
        "no Perforce client of user '{user}' on host '{host}' has {} under its root",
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

    #[test]
    fn marshalled_records_hold_any_bytes() {
        let bytes = b"{s\x04\0\0\0codes\x04\0\0\0texts\x04\0\0\0datas\x04\0\0\0a\n{00{s\x01\0\0\0ni\xfe\xff\xff\xff0";
        let read = records(bytes).unwrap();
        assert_eq!(read[0], record(&[("code", "text"), ("data", "a\n{0")]));
        assert_eq!(read[1], record(&[("n", "-2")]));
        assert_eq!(records(b""), Some(Vec::new()));
        for broken in [
            &bytes[..20],
            b"Perforce client error:",
            b"{s\xff\xff\xff\xff",
        ] {
            assert_eq!(records(broken), None);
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
        assert_eq!(words("Oops.", None), "p4 clients failed: Oops.");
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
        assert!(matches!(p4.run("info", &[], None), Err(P4Error::Missing)));
        p4.deadline = Instant::now();
        let late = p4.run("info", &[], None);
        assert!(matches!(late, Err(P4Error::TimedOut { command: "info" })));
    }

    #[test]
    fn each_file_has_its_own_text_or_reason() {
        let stat = |depot| record(&[("code", "stat"), ("depotFile", depot), ("rev", "3")]);
        let data = |data| record(&[("code", "text"), ("data", data)]);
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
        let failed = || Some(failure("print", said(&error), None));
        let given = texts(&specs, records, failed()).unwrap();
        assert_eq!(given[specs[0]].as_deref(), Ok(&b"one\ntwo\n"[..]));
        assert_eq!(given[specs[1]], Err(refused.trim().into()));
        assert_eq!(given[specs[2]].as_deref(), Ok(&b""[..]));
        assert!(given[specs[3]].is_err());
        assert!(texts(&specs[1..2], vec![error.clone()], failed()).is_err());
    }
}
