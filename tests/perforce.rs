//! `tilth diff` in a Perforce workspace, from the built binary to the p4 it
//! starts. No server is asked: this program, copied under the name `p4`, is
//! that p4. It answers from a file per command and notes how it was called.

#![expect(
    clippy::disallowed_methods,
    clippy::unwrap_used,
    clippy::print_stdout,
    reason = "by design: a test program, which starts the binary, plays p4 and reports itself"
)]

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

/// Names the folder the stand-in answers from.
const ANSWERS: &str = "TILTH_TEST_P4_ANSWERS";

fn main() -> ExitCode {
    if let Some(answers) = std::env::var_os(ANSWERS) {
        return play_p4(Path::new(&answers));
    }
    let checks: [(&str, fn()); 9] = [
        (
            "opened files show what changed",
            opened_files_show_what_changed,
        ),
        (
            "a scope asks for its files alone",
            a_scope_asks_for_its_files_alone,
        ),
        ("nothing opened is no change", nothing_opened_is_no_change),
        ("what needs git says so", what_needs_git_says_so),
        (
            "a checkout is git's though git cannot start",
            a_checkout_is_gits_though_git_cannot_start,
        ),
        ("a failure says what to do", a_failure_says_what_to_do),
        (
            "a file over the limit is named and the rest compared",
            a_file_over_the_limit_is_named_and_the_rest_compared,
        ),
        (
            "part of an answer is not taken for all of it",
            part_of_an_answer_is_not_taken_for_all_of_it,
        ),
        (
            "a server without unicode is asked again",
            a_server_without_unicode_is_asked_again,
        ),
    ];
    for (name, check) in checks {
        check();
        println!("test {name} ... ok");
    }
    ExitCode::SUCCESS
}

/// Answers `p4 <options> <command>` with the file `<command>`, or
/// `<command>.<charset>` where there is one, and notes the call in `calls`. The
/// second `print` of a run has `print.again`, where there is one. It exits with the
/// code in `<command>.exit`, or 0.
fn play_p4(answers: &Path) -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let after = |option: &str| {
        let at = args.iter().position(|arg| arg == option)?;
        args.get(at + 1)
    };
    let mut asked = String::new();
    if after("-x").is_some() {
        std::io::stdin().read_to_string(&mut asked).unwrap();
    }
    let is_again =
        std::fs::read_to_string(answers.join("calls")).is_ok_and(|calls| calls.contains("print\n"));
    let mut calls = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(answers.join("calls"))
        .unwrap();
    writeln!(calls, "{}\n{asked}", args.join(" ")).unwrap();
    let command = ["info", "clients", "fstat", "print"]
        .into_iter()
        .find(|command| args.iter().any(|arg| arg == command))
        .unwrap();
    let by_charset = answers.join(format!("{command}.{}", after("-C").unwrap()));
    let again = answers.join(format!("{command}.again"));
    if is_again && again.exists() {
        std::io::stdout()
            .write_all(&std::fs::read(again).unwrap())
            .unwrap();
        return ExitCode::SUCCESS;
    }
    let answer = std::fs::read(by_charset).or_else(|_| std::fs::read(answers.join(command)));
    std::io::stdout().write_all(&answer.unwrap()).unwrap();
    let exit = std::fs::read_to_string(answers.join(format!("{command}.exit")));
    ExitCode::from(exit.map_or(0, |code| code.parse().unwrap()))
}

/// A workspace on disk, and beside it a `p4` and its answers.
struct Workspace {
    dir: tempfile::TempDir,
}

type Fields<'a> = &'a [(&'a str, &'a str)];

impl Workspace {
    fn new() -> Self {
        let workspace = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        for folder in ["ws", "bin", "answers"] {
            std::fs::create_dir(workspace.dir.path().join(folder)).unwrap();
        }
        let p4 = format!("p4{}", std::env::consts::EXE_SUFFIX);
        let p4 = workspace.dir.path().join("bin").join(p4);
        std::fs::copy(std::env::current_exe().unwrap(), p4).unwrap();
        let root = workspace.root();
        workspace.answer("info", &[&[("clientHost", "box"), ("userName", "ann")]]);
        workspace.answer(
            "clients",
            &[&[
                ("client", "ann_box"),
                ("Host", "BOX"),
                ("Root", root.to_str().unwrap()),
            ]],
        );
        workspace
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("ws")
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.root().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// Has `command` answer with `records`, each of the code `stat` unless it
    /// has one.
    fn answer(&self, command: &str, records: &[Fields]) {
        let mut bytes = Vec::new();
        let string = |text: &str, bytes: &mut Vec<u8>| {
            bytes.push(b's');
            bytes.extend((text.len() as u32).to_le_bytes());
            bytes.extend(text.as_bytes());
        };
        for record in records {
            bytes.push(b'{');
            if record.iter().all(|(key, _)| *key != "code") {
                string("code", &mut bytes);
                string("stat", &mut bytes);
            }
            for (key, value) in *record {
                string(key, &mut bytes);
                string(value, &mut bytes);
            }
            bytes.push(b'0');
        }
        std::fs::write(self.dir.path().join("answers").join(command), bytes).unwrap();
    }

    /// Has `fstat` say that these files are opened: the depot's name of each,
    /// its name on disk, the action, and further fields.
    fn open(&self, files: &[(&str, &str, &str, Fields)]) {
        let locals: Vec<String> = files
            .iter()
            .map(|(_, local, ..)| self.root().join(local).to_str().unwrap().to_owned())
            .collect();
        let records: Vec<Vec<(&str, &str)>> = files
            .iter()
            .zip(&locals)
            .map(|((depot, _, action, more), local)| {
                let mut record = vec![
                    ("depotFile", *depot),
                    ("clientFile", local),
                    ("action", *action),
                ];
                record.extend(*more);
                record
            })
            .collect();
        let records: Vec<Fields> = records.iter().map(Vec::as_slice).collect();
        self.answer("fstat", &records);
    }

    /// What `tilth diff <args>` prints, on stdout or, when it fails, on
    /// stderr. No git and no other p4 is on its `PATH`.
    fn diff(&self, args: &[&str]) -> Result<String, String> {
        let _ = std::fs::remove_file(self.dir.path().join("answers/calls"));
        let out = Command::new(env!("CARGO_BIN_EXE_tilth"))
            .arg("diff")
            .args(args)
            .current_dir(self.root())
            .env("PATH", self.dir.path().join("bin"))
            .env(ANSWERS, self.dir.path().join("answers"))
            .output()
            .unwrap();
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        if out.status.success() {
            Ok(text(&out.stdout))
        } else {
            Err(text(&out.stderr))
        }
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("answers/calls")).unwrap()
    }
}

const OLD: &str = "int Run() {\n    return 1;\n}\n\nint Stop() {\n    return 0;\n}\n";

/// Four opened files, one of which moved, and a binary.
fn workspace_with_opened_files() -> Workspace {
    let ws = Workspace::new();
    // Windows writes the ends of lines as it likes them.
    let edited = OLD.replace("return 1", "return 2").replace('\n', "\r\n");
    ws.write("src/a b@1#2%.cpp", &edited);
    ws.write("src/new.cpp", "int Fresh() {\n    return 3;\n}\n");
    ws.write("lib/moved.cpp", &OLD.replace("Stop()", "Stop(int code)"));
    ws.write("art/rock.uasset", "\0");
    let have = |revision| ("haveRev", revision);
    ws.open(&[
        (
            "//depot/art/rock.uasset",
            "art/rock.uasset",
            "edit",
            &[have("2"), ("type", "binary+l")],
        ),
        (
            "//depot/lib/moved.cpp",
            "lib/moved.cpp",
            "move/add",
            &[("movedFile", "//depot/lib/start.cpp")],
        ),
        (
            "//depot/lib/start.cpp",
            "lib/start.cpp",
            "move/delete",
            &[have("7")],
        ),
        (
            "//depot/src/a b%401%232%25.cpp",
            "src/a b@1#2%.cpp",
            "edit",
            &[have("3")],
        ),
        ("//depot/src/new.cpp", "src/new.cpp", "add", &[]),
    ]);
    let text = [("code", "text"), ("data", OLD)];
    ws.answer(
        "print",
        &[
            &[("depotFile", "//depot/lib/start.cpp"), ("rev", "7")],
            &text,
            &[
                ("depotFile", "//depot/src/a b%401%232%25.cpp"),
                ("rev", "3"),
            ],
            &text,
        ],
    );
    ws
}

fn opened_files_show_what_changed() {
    let ws = workspace_with_opened_files();
    let out = ws.diff(&[]).unwrap();
    for line in [
        "# Diff: uncommitted (p4 client ann_box) — 4 files; symbols: 2 changed and 1 new",
        "## art/rock.uasset (binary, changed)",
        "## lib/moved.cpp (+1/−1, renamed from lib/start.cpp, 1 symbol)",
        "  [~:sig]  Stop",
        "## src/a b@1#2%.cpp (+1/−1, 1 symbol)",
        "  [~]      Run",
        "## src/new.cpp (+3/−0, new, 1 symbol)",
        "  [+]      Fresh",
    ] {
        assert!(out.contains(line), "{line:?} is not in:\n{out}");
    }
    let fields = "depotFile,clientFile,action,haveRev,workRev,movedFile,type,headType";
    assert_eq!(
        ws.calls(),
        format!(
            "-G -C utf8 info\n\n\
             -G -C utf8 clients -u ann\n\n\
             -G -C utf8 -c ann_box fstat -Ro -T {fields} //ann_box/...\n\n\
             -G -C utf8 -c ann_box -x - print\n\
             //depot/lib/start.cpp#7\n//depot/src/a b%401%232%25.cpp#3\n\n"
        )
    );
}

fn a_scope_asks_for_its_files_alone() {
    let ws = workspace_with_opened_files();
    let out = ws.diff(&["--scope", "src/a b@1#2%.cpp:Run"]).unwrap();
    assert!(
        out.contains("return 1;") && out.contains("return 2;"),
        "{out}"
    );
    assert!(
        ws.calls()
            .ends_with("print\n//depot/src/a b%401%232%25.cpp#3\n\n")
    );
    // Named by where it was, too.
    let out = ws.diff(&["--scope", "lib/start.cpp"]).unwrap();
    assert!(out.contains("# Diff: lib/moved.cpp"), "{out}");
    let out = ws.diff(&["--scope", "art"]).unwrap();
    assert!(
        out.contains("1 file") && !ws.calls().contains("print"),
        "{out}"
    );
    let error = ws.diff(&["--scope", "src/none.cpp"]).unwrap_err();
    assert_eq!(error, "diff error: 'src/none.cpp' not found in diff\n");
}

fn nothing_opened_is_no_change() {
    let ws = Workspace::new();
    ws.answer(
        "fstat",
        &[&[
            ("code", "error"),
            (
                "data",
                "//ann_box/... - file(s) not opened on this client.\n",
            ),
            ("severity", "2"),
            ("generic", "17"),
        ]],
    );
    let said = ws.diff(&[]).unwrap();
    assert_eq!(
        said.trim(),
        "No files opened in the Perforce client ann_box."
    );
    ws.write("src/a.cpp", OLD);
    let said = ws.diff(&["--scope", "src"]).unwrap();
    assert_eq!(
        said.trim(),
        "No files opened under src in the Perforce client ann_box."
    );
}

fn what_needs_git_says_so() {
    let ws = workspace_with_opened_files();
    for (args, asked) in [
        (&["staged"][..], "staged"),
        (&["HEAD~1"], "HEAD~1"),
        (&["--log", "HEAD~2..HEAD"], "the log HEAD~2..HEAD"),
    ] {
        let error = ws.diff(args).unwrap_err();
        let end = format!("(source uncommitted): {asked} needs git\n");
        assert!(error.ends_with(&end), "{error}");
        assert!(!ws.calls().contains("fstat"));
    }
}

fn a_checkout_is_gits_though_git_cannot_start() {
    let ws = workspace_with_opened_files();
    std::fs::create_dir(ws.root().join("lib/.git")).unwrap();
    assert!(ws.diff(&[]).is_ok());
    let error = ws.diff(&["--scope", "lib"]).unwrap_err();
    assert!(
        error.contains("git") && !error.contains("Perforce"),
        "{error}"
    );
    assert!(!ws.dir.path().join("answers/calls").exists());
}

fn a_failure_says_what_to_do() {
    let ws = workspace_with_opened_files();
    let error = |data, generic| {
        let fields: Fields = &[
            ("code", "error"),
            ("data", data),
            ("severity", "3"),
            ("generic", generic),
        ];
        ws.answer("clients", &[fields]);
        ws.diff(&[]).unwrap_err()
    };
    let logged_out = error("Your session has expired, please login again.\n", "36");
    assert!(logged_out.contains("Tried Perforce too: not logged in to Perforce, run `p4 login`"));
    // A file opened for delete is not on disk, and is no typo.
    let of_a_gone_file = ws.diff(&["--scope", "src/gone.cpp"]).unwrap_err();
    assert!(
        of_a_gone_file.contains("run `p4 login`"),
        "{of_a_gone_file}"
    );
    let in_another_language = error("Sitzung abgelaufen.\n", "4");
    assert!(in_another_language.contains("if you are not logged in to Perforce, run `p4 login`"));
    let unreachable = error("Connect to server failed; check $P4PORT.\n", "38");
    assert!(unreachable.contains("cannot reach the Perforce server: Connect"));
    ws.answer("clients", &[]);
    let no_client = ws.diff(&[]).unwrap_err();
    assert!(no_client.contains("no Perforce client of user 'ann' on host 'box' has"));
}

fn a_file_over_the_limit_is_named_and_the_rest_compared() {
    let ws = Workspace::new();
    let large = "x".repeat(10_000_001);
    for name in ["a.cpp", "c.cpp"] {
        ws.write(name, &OLD.replace("return 1", "return 2"));
    }
    ws.write("b.cpp", &large);
    let have: Fields = &[("haveRev", "1")];
    ws.open(&[
        ("//depot/a.cpp", "a.cpp", "edit", have),
        ("//depot/b.cpp", "b.cpp", "edit", have),
        ("//depot/c.cpp", "c.cpp", "edit", have),
    ]);
    let stat = |name| [("depotFile", name), ("rev", "1")];
    let (half, text) = large.split_at(large.len() / 2);
    // What p4 has of `a.cpp` is over the limit, and of `b.cpp` what is on disk.
    ws.answer(
        "print",
        &[
            &stat("//depot/a.cpp"),
            &[("code", "text"), ("data", half)],
            &[("code", "text"), ("data", text)],
            &stat("//depot/c.cpp"),
        ],
    );
    ws.answer(
        "print.again",
        &[&stat("//depot/c.cpp"), &[("code", "text"), ("data", OLD)]],
    );
    let out = ws.diff(&[]).unwrap();
    let limit = "symbols unavailable: larger than the 10 MB a Perforce diff reads";
    for line in [
        &format!("## a.cpp ({limit})"),
        &format!("## b.cpp ({limit})"),
        "## c.cpp (+1/−1, 1 symbol)",
    ] {
        assert!(out.contains(line), "{line:?} is not in:\n{out}");
    }
    let calls = ws.calls();
    assert!(
        calls.contains("print\n//depot/a.cpp#1\n//depot/c.cpp#1\n\n"),
        "{calls}"
    );
    assert!(calls.ends_with("print\n//depot/c.cpp#1\n\n"), "{calls}");
}

/// p4 can die between two records, so how it exits counts too.
fn part_of_an_answer_is_not_taken_for_all_of_it() {
    let ws = workspace_with_opened_files();
    let exits = |command: &str, code: &str| {
        let exit = ws
            .dir
            .path()
            .join("answers")
            .join(format!("{command}.exit"));
        std::fs::write(exit, code).unwrap();
    };
    for command in ["info", "clients", "fstat"] {
        for code in ["1", "3"] {
            exits(command, code);
            let error = ws.diff(&[]).unwrap_err();
            let says = format!("p4 {command} failed: exit ");
            assert!(error.contains(&says) && error.contains(code), "{error}");
        }
        exits(command, "0");
    }
    // The text before the last is whole.
    exits("print", "3");
    let out = ws.diff(&[]).unwrap();
    assert!(out.contains("## lib/moved.cpp (+1/−1,"), "{out}");
    let cut = "Perforce gave no text of src/a b@1#2%.cpp: p4 print failed: exit ";
    assert!(out.contains(cut), "{out}");
    // Alone, it is the whole answer.
    let text = [("code", "text"), ("data", OLD)];
    let stat = [
        ("depotFile", "//depot/src/a b%401%232%25.cpp"),
        ("rev", "3"),
    ];
    ws.answer("print", &[&stat, &text]);
    let error = ws.diff(&["--scope", "src"]).unwrap_err();
    assert!(error.contains("p4 print failed: exit "), "{error}");
    // A warning of one file explains a 1, and no other end.
    let warning = [
        ("code", "error"),
        ("data", "//depot/lib/start.cpp#7 - no such file(s).\n"),
        ("severity", "2"),
        ("generic", "17"),
    ];
    ws.answer("print", &[&warning, &stat, &text]);
    for (code, is_whole) in [("1", true), ("3", false)] {
        exits("print", code);
        let out = ws.diff(&[]).unwrap();
        assert!(out.contains("start.cpp#7 - no such file(s)."), "{out}");
        assert_eq!(out.contains("%.cpp (+1/−1, 1 symbol)"), is_whole, "{out}");
    }
}

fn a_server_without_unicode_is_asked_again() {
    let ws = workspace_with_opened_files();
    let refusal = "Unicode clients require a unicode enabled server.\n";
    ws.answer(
        "info.utf8",
        &[&[
            ("code", "error"),
            ("data", refusal),
            ("severity", "3"),
            ("generic", "36"),
        ]],
    );
    let out = ws.diff(&["--scope", "src"]).unwrap();
    assert!(out.contains("2 files"), "{out}");
    let calls = ws.calls();
    assert!(
        calls.contains("-G -C none -c ann_box -x - print"),
        "{calls}"
    );
}
