//! `ref`: a read, a search and a list of a commit, out of git's object store,
//! whatever stands in the working tree.

#![expect(
    clippy::disallowed_methods,
    clippy::unwrap_used,
    reason = "by design: a test runs git and writes files, and a panic is its failure"
)]

use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};
use tempfile::TempDir;

use crate::server::{Server, call, initialize};

/// Two commits, `v1` and `HEAD`, and a working tree that is like neither.
struct Repo(TempDir);

const LFS_POINTER: &str = "version https://git-lfs.github.com/spec/v1\n\
    oid sha256:4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393\n\
    size 12345\n";

impl Repo {
    fn empty() -> Self {
        let repo = Self(tempfile::tempdir().unwrap());
        repo.git(&["init", "-q", "-b", "main"]);
        repo
    }

    fn new() -> Self {
        let repo = Self::empty();
        repo.write("src/shape.rs", "pub fn area() -> u32 {\n    1\n}\n");
        repo.write("src/old_name.rs", "pub fn renamed_later() {}\n");
        repo.write("src/gone.rs", "pub fn only_in_v1() {}\n");
        repo.write("dos.rs", "pub fn dos_ends() {}\r\npub fn second() {}\r\n");
        repo.write("bom.rs", "\u{feff}pub fn after_a_mark() {}\n");
        repo.write("big/model.bin.rs", LFS_POINTER);
        repo.commit("one");
        repo.git(&["tag", "v1"]);
        repo.write("src/shape.rs", "pub fn area() -> u32 {\n    2\n}\n");
        repo.git(&["mv", "src/old_name.rs", "src/new_name.rs"]);
        repo.git(&["rm", "-q", "src/gone.rs"]);
        repo.commit("two");
        repo.write("src/shape.rs", "pub fn area() -> u32 {\n    3\n}\n");
        repo.write("src/untracked.rs", "pub fn untracked() { area(); }\n");
        repo
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn commit(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    /// What `git args` prints.
    fn git(&self, args: &[&str]) -> String {
        let run = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "core.autocrlf=false", "-c", "commit.gpgsign=false"])
            .args(["-c", "protocol.file.allow=always", "-C"])
            .arg(self.path())
            .args(args)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&run.stderr);
        assert!(run.status.success(), "git {args:?}: {said}");
        String::from_utf8_lossy(&run.stdout).trim().to_owned()
    }

    /// The answers to `calls` of a tool each, at this root.
    fn ask<const N: usize>(&self, calls: [(&str, Value); N]) -> [String; N] {
        let mut messages = vec![initialize(false)];
        let ids = 1..;
        for (id, (tool, mut arguments)) in ids.zip(calls) {
            arguments["root"] = json!(self.path());
            messages.push(call(id, tool, &arguments));
        }
        let run = Server::at(self.path()).run(&messages);
        std::array::from_fn(|i| run.text(i as u64 + 1).to_owned())
    }

    /// `ref NAME @ 1a2b3c4d`, for the commit it is.
    fn label(&self, name: &str) -> String {
        let id = self.git(&["rev-parse", &format!("{name}^{{commit}}")]);
        format!("ref {name} @ {}", &id[..8])
    }
}

/// What git has and has not before and after a call.
fn state(repo: &Repo) -> [String; 4] {
    [
        repo.git(&["status", "--porcelain"]),
        repo.git(&["for-each-ref"]),
        repo.git(&["worktree", "list"]),
        repo.git(&["count-objects", "-v"]),
    ]
}

#[test]
fn a_read_gives_the_commits_text_for_each_way_to_name_it() {
    let repo = Repo::new();
    let before = state(&repo);
    let short = repo.git(&["rev-parse", "--short", "v1"]);
    let names = ["v1", "HEAD~1", &short, "main", "HEAD"];
    let read = |name: &str| ("tilth_read", json!({ "path": "src/shape.rs", "ref": name }));
    let answers = repo.ask(names.map(read));
    for (at, (name, answer)) in names.iter().zip(&answers).enumerate() {
        let head = answer.lines().next().unwrap();
        assert!(head.contains(&repo.label(name)), "{answer}");
        let value = if at < 3 { "    1" } else { "    2" };
        assert!(answer.contains(value), "{name}: {answer}");
    }
    assert_eq!(state(&repo), before, "a read changed the repository");
}

#[test]
fn a_section_and_a_file_of_one_side_come_from_the_commit() {
    let repo = Repo::new();
    let [section, gone, untracked, renamed, missing] = repo.ask([
        (
            "tilth_read",
            json!({ "path": "src/shape.rs", "section": "2-2", "ref": "v1" }),
        ),
        ("tilth_read", json!({ "path": "src/gone.rs", "ref": "v1" })),
        (
            "tilth_read",
            json!({ "path": "src/untracked.rs", "ref": "v1" }),
        ),
        (
            "tilth_read",
            json!({ "path": "src/old_name.rs", "ref": "HEAD~1" }),
        ),
        ("tilth_read", json!({ "path": "gone.rs", "ref": "v1" })),
    ]);
    let v1 = repo.label("v1");
    assert!(
        section.contains(&v1) && section.contains("2      1"),
        "{section}"
    );
    assert!(gone.contains("only_in_v1"), "{gone}");
    assert!(
        untracked.ends_with(&format!("is not in {v1}")),
        "{untracked}"
    );
    assert!(renamed.contains("renamed_later"), "{renamed}");
    assert!(missing.ends_with(&format!("is not in {v1}")), "{missing}");
}

#[test]
fn line_ends_and_a_byte_order_mark_read_as_they_do_on_disk() {
    let repo = Repo::new();
    for name in ["dos.rs", "bom.rs"] {
        let [disk, commit] = repo.ask([
            ("tilth_read", json!({ "path": name })),
            ("tilth_read", json!({ "path": name, "ref": "HEAD" })),
        ]);
        let below = |answer: &str| answer.split_once('\n').unwrap().1.to_owned();
        assert_eq!(below(&disk), below(&commit), "{name}");
    }
    let [marked] = repo.ask([(
        "tilth_search",
        json!({ "query": "after_a_mark", "ref": "HEAD" }),
    )]);
    assert!(marked.contains("bom.rs:1"), "{marked}");
    assert!(marked.contains("1 definition"), "{marked}");
}

#[test]
fn a_search_finds_what_the_commit_holds_and_nothing_else() {
    let repo = Repo::new();
    let [symbol, regex, untracked, renamed, file] = repo.ask([
        ("tilth_search", json!({ "query": "area", "ref": "v1" })),
        (
            "tilth_search",
            json!({ "query": r"fn only_\w+", "kind": "regex", "glob": "*.rs", "ref": "v1" }),
        ),
        (
            "tilth_search",
            json!({ "query": "untracked", "ref": "HEAD" }),
        ),
        (
            "tilth_search",
            json!({ "query": "renamed_later", "scope": "src", "ref": "v1" }),
        ),
        (
            "tilth_search",
            json!({ "query": "area", "scope": "src/shape.rs", "ref": "v1" }),
        ),
    ]);
    for answer in [&symbol, &regex, &renamed, &file] {
        assert!(answer.starts_with(&repo.label("v1")), "{answer}");
    }
    assert!(symbol.contains("1 definition"), "{symbol}");
    assert!(
        symbol.contains("2 |     1"),
        "expanded from the disk: {symbol}"
    );
    assert!(regex.contains("src/gone.rs"), "{regex}");
    assert!(untracked.contains("0 matches"), "{untracked}");
    assert!(renamed.contains("old_name.rs"), "{renamed}");
    assert!(!renamed.contains("new_name.rs"), "{renamed}");
    assert!(file.contains("shape.rs:1"), "{file}");
}

#[test]
fn a_list_names_the_commits_files() {
    let repo = Repo::new();
    let [all, shallow, folder] = repo.ask([
        (
            "tilth_list",
            json!({ "patterns": ["*.rs"], "ref": "v1", "gitignore": false }),
        ),
        (
            "tilth_list",
            json!({ "patterns": ["*"], "depth": 1, "ref": "v1" }),
        ),
        ("tilth_read", json!({ "path": "src", "ref": "v1" })),
    ]);
    assert!(all.starts_with(&repo.label("v1")), "{all}");
    assert!(all.contains("> gitignore has no effect with ref"), "{all}");
    for name in ["old_name.rs", "gone.rs", "dos.rs"] {
        assert!(all.contains(name), "{all}");
    }
    assert!(
        !all.contains("untracked.rs") && !all.contains("new_name.rs"),
        "{all}"
    );
    assert!(
        shallow.contains("dos.rs") && !shallow.contains("gone.rs"),
        "{shallow}"
    );
    assert!(shallow.contains("Not looked into: 2 folders"), "{shallow}");
    assert!(
        folder.contains("gone.rs") && !folder.contains("untracked.rs"),
        "{folder}"
    );
}

#[test]
fn what_names_no_commit_is_refused_by_name() {
    let repo = Repo::new();
    let names = ["nope", "--all", "v1..main", "HEAD:src"];
    for tool in ["tilth_read", "tilth_search", "tilth_list"] {
        let ask = |name: &str| {
            let mut arguments = json!({ "ref": name });
            match tool {
                "tilth_read" => arguments["path"] = json!("src/shape.rs"),
                "tilth_search" => arguments["query"] = json!("area"),
                _ => arguments["patterns"] = json!(["*"]),
            }
            (tool, arguments)
        };
        for (name, answer) in names.iter().zip(repo.ask(names.map(ask))) {
            assert!(answer.contains(&format!("'{name}'")), "{tool}: {answer}");
            assert!(!answer.contains("shape.rs"), "{tool}: {answer}");
        }
    }
    let [callers] = repo.ask([(
        "tilth_search",
        json!({ "query": "area", "kind": "callers", "ref": "v1" }),
    )]);
    assert!(
        callers.starts_with("`ref` cannot be combined with kind=callers"),
        "{callers}"
    );
}

#[test]
fn a_folder_outside_git_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.rs"), "fn a() {}\n").unwrap();
    let read = json!({ "root": dir.path(), "path": "a.rs", "ref": "HEAD" });
    let list = json!({ "root": dir.path(), "patterns": ["*"], "ref": "HEAD" });
    let run = Server::at(dir.path()).run(&[
        initialize(false),
        call(1, "tilth_read", &read),
        call(2, "tilth_list", &list),
    ]);
    for id in [1, 2] {
        let answer = run.text(id);
        assert!(answer.contains("is in no git work tree"), "{answer}");
    }
}

#[test]
fn a_file_that_lfs_keeps_is_named_and_not_shown() {
    let repo = Repo::new();
    let [read, search] = repo.ask([
        (
            "tilth_read",
            json!({ "path": "big/model.bin.rs", "ref": "HEAD" }),
        ),
        ("tilth_search", json!({ "query": "sha256", "ref": "HEAD" })),
    ]);
    assert!(
        read.contains("is a file that Git LFS keeps (12345 bytes)"),
        "{read}"
    );
    assert!(
        search.contains("> Not searched: 1 file that Git LFS keeps"),
        "{search}"
    );
    assert!(search.contains("0 matches"), "{search}");
}

#[test]
fn a_partial_clone_says_what_it_does_not_hold_and_fetches_nothing() {
    let origin = Repo::new();
    origin.git(&["config", "uploadpack.allowFilter", "true"]);
    let clone = Repo(tempfile::tempdir().unwrap());
    // A `file://` URL, since git copies a plain path whole.
    let from = origin.path().to_string_lossy().replace('\\', "/");
    let from = format!("file:///{}", from.trim_start_matches('/'));
    clone.git(&["clone", "-q", "--filter=blob:none", &from, "."]);
    let before = state(&clone);
    let [read, held, search, list] = clone.ask([
        ("tilth_read", json!({ "path": "src/gone.rs", "ref": "v1" })),
        (
            "tilth_read",
            json!({ "path": "src/shape.rs", "ref": "origin/main" }),
        ),
        ("tilth_search", json!({ "query": "area", "ref": "v1" })),
        ("tilth_list", json!({ "patterns": ["*.rs"], "ref": "v1" })),
    ]);
    assert!(
        read.contains("this clone does not hold its contents"),
        "{read}"
    );
    assert!(held.contains("    2"), "{held}");
    // `shape.rs` and `gone.rs` are of v1 alone.
    for answer in [&search, &list] {
        assert!(answer.contains("> Not read: 2 files"), "{answer}");
    }
    assert!(list.contains("gone.rs"), "{list}");
    assert_eq!(state(&clone), before, "a call fetched");
}

#[test]
fn links_and_submodules_are_told_from_files() {
    let repo = Repo::new();
    // Written to the index, since Windows seldom lets a test make a link.
    let link_to = |target: &str| {
        let file = repo.path().join("target");
        std::fs::write(&file, target).unwrap();
        let id = repo.git(&["hash-object", "-w", "target"]);
        std::fs::remove_file(file).unwrap();
        id
    };
    let head = repo.git(&["rev-parse", "HEAD"]);
    let link = format!("120000,{},link.rs", link_to("src/shape.rs"));
    let folder_link = format!("120000,{},big/up", link_to("../src"));
    let module = format!("160000,{head},vendored");
    for entry in [&link, &folder_link, &module] {
        repo.git(&["update-index", "--add", "--cacheinfo", entry]);
    }
    repo.git(&["commit", "-q", "-m", "links"]);
    let [read, through, module, search, folder] = repo.ask([
        ("tilth_read", json!({ "path": "link.rs", "ref": "HEAD" })),
        (
            "tilth_read",
            json!({ "path": "big/up/new_name.rs", "ref": "HEAD" }),
        ),
        ("tilth_read", json!({ "path": "vendored", "ref": "HEAD" })),
        ("tilth_search", json!({ "query": "area", "ref": "HEAD" })),
        ("tilth_read", json!({ "path": ".", "ref": "HEAD" })),
    ]);
    assert!(read.contains("pub fn area"), "{read}");
    assert!(
        module.contains("is in a submodule in ref HEAD @"),
        "{module}"
    );
    assert!(!search.contains("link.rs"), "{search}");
    assert!(through.contains("renamed_later"), "{through}");
    assert!(folder.contains("link.rs →"), "{folder}");
    assert!(folder.contains("vendored/"), "{folder}");
}

#[test]
fn a_batch_reads_each_file_and_tells_which_it_cannot() {
    let repo = Repo::new();
    let other = Repo::new();
    let elsewhere = other.path().join("src/shape.rs");
    let [batch] = repo.ask([(
        "tilth_read",
        json!({ "paths": ["src/gone.rs", "nope.rs", elsewhere, "src/shape.rs"], "ref": "v1" }),
    )]);
    assert!(batch.contains("only_in_v1"), "{batch}");
    assert!(batch.contains("nope.rs is not in ref v1 @"), "{batch}");
    assert!(
        batch.contains("is in another repository than the first path"),
        "{batch}"
    );
    assert!(batch.contains("    1"), "{batch}");
}

/// An anchor is for a write, which changes the file on disk.
#[test]
fn a_read_of_a_commit_shows_no_anchors_in_edit_mode() {
    let repo = Repo::new();
    let read = |more: Value| {
        let mut arguments = json!({ "root": repo.path(), "path": "src/shape.rs", "ref": "v1" });
        for (name, value) in more.as_object().unwrap() {
            arguments[name] = value.clone();
        }
        arguments
    };
    let run = Server::at(repo.path()).args(&["--edit"]).run(&[
        initialize(false),
        call(1, "tilth_read", &read(json!({ "section": "1-3" }))),
        call(2, "tilth_read", &read(json!({ "mode": "signature" }))),
        call(3, "tilth_read", &read(json!({ "mode": "full" }))),
    ]);
    for id in [1, 2, 3] {
        let answer = run.text(id);
        assert!(answer.contains("pub fn area"), "{answer}");
        let is_anchor = |line: &str| line.starts_with("1:");
        assert!(!answer.lines().any(is_anchor), "{answer}");
    }
    assert!(run.text(1).contains("1  pub fn area"), "{}", run.text(1));
}

/// The lines that name the commit count against the budget.
#[test]
fn an_answer_with_its_commit_stays_within_the_budget() {
    let repo = Repo::empty();
    for n in 0..40 {
        repo.write(
            &format!("m{n}.rs"),
            &format!("pub fn f{n}() {{ shared(); }}\n"),
        );
    }
    repo.commit("many");
    for budget in [120, 200, 400] {
        let answers = repo.ask([
            (
                "tilth_search",
                json!({ "query": "shared", "ref": "HEAD", "budget": budget }),
            ),
            (
                "tilth_list",
                json!({ "patterns": ["*"], "ref": "HEAD", "budget": budget }),
            ),
        ]);
        for answer in answers {
            assert!(answer.starts_with(&repo.label("HEAD")), "{answer}");
            assert!(
                answer.len() <= budget * 4,
                "{} bytes: {answer}",
                answer.len()
            );
        }
    }
}

/// Git's names are of one case, and Windows takes any.
#[cfg(windows)]
#[test]
fn a_path_in_another_case_names_the_file_on_windows() {
    let repo = Repo::new();
    let [read, search] = repo.ask([
        ("tilth_read", json!({ "path": "SRC/Gone.rs", "ref": "v1" })),
        (
            "tilth_search",
            json!({ "query": "only_in_v1", "scope": "SRC", "ref": "v1" }),
        ),
    ]);
    assert!(read.contains("only_in_v1"), "{read}");
    assert!(search.contains("1 definition"), "{search}");
}

/// A commit is searched by the policy of a walk: what is always skipped, what
/// `.tilthignore` names, and the glob.
#[test]
fn a_search_of_a_commit_skips_what_a_walk_skips() {
    let repo = Repo::empty();
    for name in ["src/a.rs", "node_modules/b.rs", "made/c.rs", "src/d.py"] {
        repo.write(name, "same_name = 1;\n");
    }
    repo.commit("one");
    repo.write(".tilthignore", "made/\n");
    let search = |glob: &str| {
        let arguments =
            json!({ "query": "same_name", "kind": "content", "glob": glob, "ref": "HEAD" });
        ("tilth_search", arguments)
    };
    let [all, rust, not_python] = repo.ask([search("*"), search("*.rs"), search("!*.py")]);
    assert!(all.contains("a.rs") && all.contains("d.py"), "{all}");
    for answer in [&rust, &not_python] {
        assert!(
            answer.contains("a.rs") && !answer.contains("d.py"),
            "{answer}"
        );
    }
    for answer in [&all, &rust, &not_python] {
        assert!(
            !answer.contains("b.rs") && !answer.contains("c.rs"),
            "{answer}"
        );
    }
}

/// Files of a submodule that is checked out are of its own repository, and
/// `HEAD` there is another commit.
#[test]
fn a_file_of_a_checked_out_submodule_is_not_read_from_its_own_commits() {
    let module = Repo::new();
    let repo = Repo::new();
    let from = module.path().to_str().unwrap();
    repo.git(&["submodule", "--quiet", "add", from, "vendored"]);
    repo.git(&["commit", "-q", "-m", "module"]);
    let read = |root: &Path, path: &str| {
        let arguments = json!({ "root": root, "path": path, "ref": "HEAD" });
        let run =
            Server::at(repo.path()).run(&[initialize(false), call(1, "tilth_read", &arguments)]);
        run.text(1).to_owned()
    };
    let outer = read(repo.path(), "vendored/src/shape.rs");
    assert!(outer.contains("is in a submodule in ref HEAD @"), "{outer}");
    let own = read(&repo.path().join("vendored"), "src/shape.rs");
    assert!(own.contains("pub fn area"), "{own}");
}

/// The commit's link counts, not the one on disk, and a path may lead through
/// a link of the commit.
#[test]
#[cfg(unix)]
fn a_link_on_disk_does_not_lead_a_ref_astray() {
    use std::os::unix::fs::symlink;
    let repo = Repo::empty();
    repo.write("one/a.rs", "pub fn in_one() {}\n");
    repo.write("two/a.rs", "pub fn in_two() {}\n");
    let link = repo.path().join("link");
    symlink("one", &link).unwrap();
    repo.commit("one");
    std::fs::remove_file(&link).unwrap();
    symlink("two", &link).unwrap();
    let [search, list, read] = repo.ask([
        (
            "tilth_search",
            json!({ "query": "in_one", "scope": "link", "ref": "HEAD" }),
        ),
        (
            "tilth_list",
            json!({ "patterns": ["*"], "scope": "link", "ref": "HEAD" }),
        ),
        ("tilth_read", json!({ "path": "link/a.rs", "ref": "HEAD" })),
    ]);
    assert!(search.contains("1 definition"), "{search}");
    assert!(list.contains("a.rs"), "{list}");
    assert!(read.contains("in_one"), "{read}");
    // Without a root the path alone says where to look.
    let path = link.join("a.rs");
    let arguments = json!({ "path": path, "ref": "HEAD" });
    let run = Server::at(repo.path()).run(&[initialize(false), call(1, "tilth_read", &arguments)]);
    assert!(run.text(1).contains("in_one"), "{}", run.text(1));
}

/// What is named like a missing file is looked for in the commit alone.
#[test]
fn a_search_for_a_missing_path_names_no_file_on_disk() {
    let repo = Repo::new();
    let [search] = repo.ask([(
        "tilth_search",
        json!({ "query": "src/untrackd.rs", "ref": "HEAD" }),
    )]);
    assert!(!search.contains("untracked.rs"), "{search}");
}
