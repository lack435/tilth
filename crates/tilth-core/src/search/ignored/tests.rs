//! Which files a walk visits under the ignore files of a small tree.

use std::ops::ControlFlow;
use std::process::{Command, Stdio};

use super::*;
use crate::search::walk::{Flag, Walk, WalkConfig, walker};
use crate::test_paths::relative;

/// A tree of `files`, each a path and its text.
fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let path = tmp.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    tmp
}

/// The `.x` files a walk of `scope` in `root` visits, relative to `root`, and
/// whether it says that it skipped something.
fn visited(root: &Path, scope: &str, respect_gitignore: bool) -> (Vec<String>, bool) {
    let skipped = Flag::default();
    let config = WalkConfig {
        respect_gitignore,
        skipped: Some(&skipped),
        ..WalkConfig::default()
    };
    let scope = root.join(scope);
    let files = walker(Walk::new(&scope, config)).unwrap();
    let files = files.collect(|| |_: &Path| ControlFlow::Continue(Some(())));
    let files = files.iter().map(|(file, ())| relative(file.path(), root));
    let files = files
        .filter(|file| Path::new(file).extension().is_some_and(|ext| ext == "x"))
        .collect();
    (files, skipped.is_set())
}

/// Each case: what it shows, the ignore files and markers of the tree, its
/// `.x` files, the scope of the walk, and which of them it visits.
type Case<'a> = (
    &'a str,
    &'a [(&'a str, &'a str)],
    &'a [&'a str],
    &'a str,
    &'a [&'a str],
);

const HEAD: (&str, &str) = (".git/HEAD", "");

const CASES: &[Case<'_>] = &[
    (
        "a deeper file decides over one above it",
        &[
            (".gitignore", "*.gen.x\n"),
            ("a/.gitignore", "!keep.gen.x\n"),
        ],
        &["a/keep.gen.x", "a/other.gen.x", "keep.gen.x"],
        "",
        &["a/keep.gen.x"],
    ),
    (
        "every kind of file counts below the scope",
        &[
            ("a/.gitignore", "f.x\n"),
            ("b/.ignore", "f.x\n"),
            ("c/.p4ignore", "f.x\n"),
            ("d/.p4ignore.txt", "f.x\n"),
        ],
        &["a/f.x", "b/f.x", "c/f.x", "d/f.x", "e/f.x"],
        "",
        &["e/f.x"],
    ),
    (
        "and so does `.tilthignore`",
        &[("a/.tilthignore", "f.x\n")],
        &["a/f.x", "b/f.x"],
        "",
        &["b/f.x"],
    ),
    (
        "neither of git and Perforce brings back what the other hides",
        &[
            (".gitignore", "git.x\n!p4.x\n"),
            (".p4ignore", "p4.x\n!git.x\n"),
        ],
        &["git.x", "p4.x", "seen.x"],
        "",
        &["seen.x"],
    ),
    (
        "a Perforce pattern without a leading / matches at any depth",
        &[(".p4ignore.txt", "*/Obj/*\n/top.x\n")],
        &["a/Obj/f.x", "a/b/c/Obj/d/f.x", "a/top.x", "top.x"],
        "",
        &["a/top.x"],
    ),
    (
        "both Perforce files count, the second after the first",
        &[(".p4ignore", "a.x\nb.x\n"), (".p4ignore.txt", "!b.x\n")],
        &["a.x", "b.x"],
        "",
        &["b.x"],
    ),
    (
        "`.ignore` and `.tilthignore` bring back what the others hide",
        &[
            (".gitignore", "*.x\n"),
            (".p4ignore", "*.x\n"),
            (".ignore", "!a.x\n!b.x\nc.x\n"),
            (".tilthignore", "b.x\n!c.x\n"),
        ],
        &["a.x", "b.x", "c.x", "d.x"],
        "",
        &["a.x", "c.x"],
    ),
    (
        "rules above the scope hold up to its repository",
        &[HEAD, (".gitignore", "*.gen.x\n"), ("a/package.json", "")],
        &["a/b/f.gen.x", "a/b/f.x"],
        "a/b",
        &["a/b/f.x"],
    ),
    (
        "rules of a repository do not reach into one inside it",
        &[HEAD, (".gitignore", "*.x\n"), ("in/.git/HEAD", "")],
        &["in/a/f.x", "f.x"],
        "",
        &["in/a/f.x"],
    ),
    (
        "and neither when the walk starts in the inner one",
        &[HEAD, (".gitignore", "*.x\n"), ("in/.git/HEAD", "")],
        &["in/a/f.x"],
        "in/a",
        &["in/a/f.x"],
    ),
    (
        "but those of `.tilthignore` do",
        &[HEAD, (".tilthignore", "f.x\n"), ("in/.git/HEAD", "")],
        &["in/a/f.x", "in/a/g.x"],
        "in/a",
        &["in/a/g.x"],
    ),
    (
        "without a repository, the outermost project bounds the rules",
        &[
            (".gitignore", "above.x\n"),
            ("p/Default.uprojectdirs", ""),
            ("p/.p4ignore", "gen.x\n"),
            ("p/a/package.json", ""),
        ],
        &["p/a/above.x", "p/a/gen.x"],
        "p/a",
        &["p/a/above.x"],
    ),
    (
        "a `.p4config` or an ignore file starts no repository",
        &[
            HEAD,
            (".gitignore", "gen.x\n"),
            ("a/.p4config", ""),
            ("a/.p4ignore", "other.x\n"),
        ],
        &["a/b/f.x", "a/b/gen.x"],
        "a/b",
        &["a/b/f.x"],
    ),
    (
        "a rule that names the scope or a folder above it does not hide it",
        &[HEAD, (".gitignore", "Saved/\n*.gen.x\n")],
        &["Saved/a/f.x", "Saved/a/f.gen.x"],
        "Saved/a",
        &["Saved/a/f.x"],
    ),
    (
        "nor does one that names all it holds",
        &[
            HEAD,
            (".gitignore", "Saved/**\nSaved/*\n"),
            (".p4ignore", "*/Obj/*\n"),
            ("Saved/.gitignore", "*\n"),
        ],
        &["Saved/a/Obj/f.x", "Saved/a/Obj/b/f.x"],
        "Saved/a/Obj",
        &["Saved/a/Obj/b/f.x", "Saved/a/Obj/f.x"],
    ),
    (
        "a list of what to keep still counts above the scope",
        &[HEAD, (".gitignore", "*\n!*/\n!*.keep.x\n")],
        &["a/b/f.keep.x", "a/b/f.x"],
        "a/b",
        &["a/b/f.keep.x"],
    ),
    (
        "the scope's own rules hold",
        &[HEAD, ("a/.gitignore", "*\n!f.x\n")],
        &["a/f.x", "a/g.x"],
        "a",
        &["a/f.x"],
    ),
    (
        "a worktree reads the excludes of its repository",
        &[
            ("main/.git/info/exclude", "gen.x\n"),
            ("main/.git/config", "[core]\n\tignorecase = true\n"),
            ("main/.git/worktrees/w/commondir", "../..\n"),
            ("w/.git", "gitdir: ../main/.git/worktrees/w\n"),
        ],
        &["w/GEN.x", "w/f.x"],
        "w",
        &["w/f.x"],
    ),
];

#[test]
fn a_walk_visits_what_the_ignore_files_leave() {
    for (what, rules, files, scope, want) in CASES {
        let texts = files.iter().map(|file| (*file, "x\n"));
        let tmp = tree(&rules.iter().copied().chain(texts).collect::<Vec<_>>());
        let (seen, skipped) = visited(tmp.path(), scope, true);
        assert_eq!(seen, *want, "{what}");
        // A bypass leaves `.tilthignore` alone, and skips nothing for a rule.
        let (all, none) = visited(tmp.path(), scope, false);
        let always = rules.iter().any(|(name, _)| name.ends_with(".tilthignore"));
        assert_eq!(all.len() < files.len(), always, "{what}: {all:?}");
        assert_eq!((skipped, none), (seen != all, false), "{what}");
    }
}

/// The caller hears of it also when the walk had nothing else.
#[test]
fn a_walk_that_visits_nothing_says_it_skipped_something() {
    let tmp = tree(&[(".gitignore", "*\n"), ("f.x", "")]);
    assert_eq!(visited(tmp.path(), "", true), (Vec::new(), true));
}

#[test]
fn rules_after_a_byte_that_is_not_utf_8_count() {
    for name in [".gitignore", ".p4ignore"] {
        let tmp = tree(&[("gen.x", ""), ("f.x", "")]);
        std::fs::write(tmp.path().join(name), b"caf\xe9\ngen.x\n").unwrap();
        assert_eq!(visited(tmp.path(), "", true).0, ["f.x"], "{name}");
    }
}

/// Perforce compares names as the server does, which on Windows is without
/// regard to case.
#[test]
fn perforce_rules_match_any_case_on_windows() {
    let tmp = tree(&[(".p4ignore", "GEN.x\n"), ("gen.x", "")]);
    assert_eq!(visited(tmp.path(), "", true).1, cfg!(windows));
}

/// Pattern shapes `p4 ignores -i` was asked about: over 36 paths it agreed
/// with every translation here.
#[test]
fn a_perforce_line_translates() {
    let cases = [
        ("", None),
        ("  # note", None),
        ("!", None),
        ("/*.sln", Some("/*.sln")),
        ("/Engine/Cache/*", Some("/Engine/Cache/*")),
        ("*.suo", Some("**/*.suo")),
        (".idea/", Some("**/.idea/")),
        ("*/Saved/*", Some("**/*/Saved/*")),
        ("Games.*/bin/*", Some("**/Games.*/bin/*")),
        ("**/Cache/Boot.ddc", Some("**/*/**/Cache/Boot.ddc")),
        ("**/Cache/**/*.udd", Some("**/*/**/Cache/*/**/*.udd")),
        ("Content/Actors/**", Some("**/Content/Actors/**")),
        ("!**/Lib/**", Some("!**/*/**/Lib/**")),
        ("!/build.log", Some("!/build.log")),
    ];
    for (line, want) in cases {
        assert_eq!(from_p4(line).as_deref(), want, "{line:?}");
    }
}

#[test]
fn ignorecase_is_read_as_git_reads_it() {
    let cases = [
        ("[core]\n\tbare = false\n", false),
        ("[core]\n\tignorecase = true\n", true),
        ("[Core]\n\tignoreCase\n", true),
        ("[core] ignorecase = yes ; note\n", true),
        (
            "[core]\nignorecase = true\n[core]\nignorecase = \"off\"\n",
            false,
        ),
        ("[other]\nignorecase = true\n", false),
    ];
    for (config, want) in cases {
        let lines: Vec<_> = config.lines().map(str::to_owned).collect();
        assert_eq!(ignores_case(&lines), want, "{config:?}");
    }
}

/// Each: a value for `core.ignorecase`, ignore files, and paths to ask about.
type Scenario<'a> = (&'a str, &'a [(&'a str, &'a str)], &'a [&'a str]);

const SCENARIOS: &[Scenario<'_>] = &[
    (
        "",
        &[(".gitignore", "*.log\r\ngen/\r\nexact.x\r\n")],
        &[
            "a.log",
            "s/b.log",
            "exact.x",
            "s/exact.x",
            "k.x",
            "gen/x.x",
            "s/gen/y.x",
        ],
    ),
    (
        "",
        &[(".gitignore", "/top.x\nany.x\n/dir/\na/mid.x\n")],
        &[
            "top.x",
            "s/top.x",
            "any.x",
            "s/any.x",
            "dir/f.x",
            "s/dir/f.x",
            "a/mid.x",
            "s/a/mid.x",
        ],
    ),
    (
        "",
        &[(".gitignore", "**/gen/**\na/**/b.x\n**/deep.x\n")],
        &[
            "gen/x.x",
            "a/b/gen/x.x",
            "a/b.x",
            "a/x/y/b.x",
            "deep.x",
            "p/q/deep.x",
            "k.x",
        ],
    ),
    (
        "",
        &[
            (".gitignore", "*.j\n!keep.j\n*.tmp\n!/root.tmp\nex/\n"),
            ("c/.gitignore", "!set.j\n"),
            ("ex/.gitignore", "!f.x\n"),
        ],
        &[
            "a.j",
            "keep.j",
            "s/keep.j",
            "root.tmp",
            "s/root.tmp",
            "c/set.j",
            "c/o.j",
            "s/set.j",
            "ex/f.x",
        ],
    ),
    (
        "",
        &[
            (".gitignore", "*.t\n"),
            ("a/.gitignore", "!*.t\n"),
            ("a/b/.gitignore", "*.t\n"),
        ],
        &["t.t", "a/t.t", "a/b/t.t", "a/b/c/t.t", "a/c/t.t"],
    ),
    (
        "",
        &[(".gitignore", "*\n!*/\n!*.c\n!*.h\n")],
        &["E/S/a.c", "E/S/a.h", "E/S/n.txt", "top.c", "top.txt"],
    ),
    (
        "",
        &[(
            ".gitignore",
            "f?le.x\n[ab]s.x\n*.o[12]\n   lead.x\nwith\\ space.x\ntrail   \n#note\n\\#hash.x\n",
        )],
        &[
            "file.x",
            "fle.x",
            "as.x",
            "ds.x",
            "x.o1",
            "x.o3",
            "lead.x",
            "with space.x",
            "trail",
            "#note",
            "#hash.x",
        ],
    ),
    (
        "",
        &[(".gitignore", "\u{feff}*.log\ngen/\n")],
        &["a.log", "s/b.log", "gen/x.x", "k.x"],
    ),
    (
        "",
        &[
            (".git/info/exclude", "secret.x\nback.x\n"),
            (".gitignore", "!back.x\n"),
        ],
        &["secret.x", "s/secret.x", "back.x"],
    ),
    (
        "true",
        &[(".gitignore", "*.LOG\nGen/\n")],
        &["a.log", "gen/x.x", "k.x"],
    ),
    (
        "false",
        &[(".gitignore", "*.LOG\nGen/\nown.x\n")],
        &["a.log", "gen/x.x", "own.x"],
    ),
];

/// `git` with `args` in `root`: what it printed; `None` where there is no git.
fn git(root: &Path, args: &[&str]) -> Option<String> {
    #[expect(
        clippy::disallowed_methods,
        reason = "by design: the test asks git what the rules mean"
    )]
    let mut git = Command::new("git");
    let output = git.args(args).current_dir(root).stderr(Stdio::null());
    crate::source::into_text(output.output().ok()?.stdout)
}

/// The walk leaves out what `git check-ignore` says is ignored.
#[test]
fn a_walk_agrees_with_git() {
    for (ignore_case, rules, paths) in SCENARIOS {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        if git(root, &["init", "-q"]).is_none() {
            return;
        }
        if !ignore_case.is_empty() {
            git(root, &["config", "core.ignorecase", ignore_case]);
        }
        let texts = paths.iter().map(|path| (*path, "x\n"));
        for (path, text) in rules.iter().copied().chain(texts) {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let args = [
            "-c",
            "core.quotepath=off",
            "check-ignore",
            "--no-index",
            "--",
        ];
        let ignored = git(root, &[&args[..], paths].concat()).unwrap();
        // A call that failed would read as nothing ignored.
        assert_ne!(ignored, "", "{rules:?}");
        let kept = |path: &&&str| !ignored.lines().any(|line| line == **path);
        let mut want: Vec<&str> = paths.iter().filter(kept).copied().collect();
        want.sort_unstable();
        let rules_of = Rules::new(root, true);
        let hidden = |path: &str| {
            let whole = root.join(path);
            let parts: Vec<_> = whole.ancestors().take_while(|dir| *dir != root).collect();
            parts
                .iter()
                .rev()
                .any(|part| rules_of.hides(part, part.is_dir()).is_some())
        };
        let mut seen: Vec<&str> = paths.iter().copied().filter(|path| !hidden(path)).collect();
        seen.sort_unstable();
        assert_eq!(seen, want, "{rules:?}");
    }
}
