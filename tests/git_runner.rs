//! Git starts only in the runner of `src/git.rs`, which `clippy.toml` holds
//! by forbidding `Command::new` everywhere but there and in `src/p4.rs`. Left to check here, on the
//! built binary: a git that cannot be started.

#![expect(
    clippy::disallowed_methods,
    reason = "by design: a test starts the binary and reads what it prints"
)]

use std::process::Command;

/// With no git on `PATH`, `tilth diff` says which git command it could not
/// run, in the words it always has.
#[test]
fn a_missing_git_is_named_in_the_diff_error() {
    let repo = tempfile::tempdir().expect("create tempdir");
    // The file pair exists, so the diff gets as far as git.
    for name in ["a.rs", "b.rs"] {
        std::fs::write(repo.path().join(name), "").expect("write file");
    }
    let no_git = tempfile::tempdir().expect("create tempdir");
    // The platform's words for a program it cannot find: the OS error on
    // Unix, the standard library's own message on Windows. Asked of a name
    // no system has, because Windows looks past a child's PATH for `git`.
    let not_found = Command::new("tilth-test-no-such-program")
        .output()
        .expect_err("no such program");
    let no_p4 = ". Tried Perforce too: p4 is not on the PATH";
    for (args, command, more) in [
        (&["diff"][..], "rev-parse", no_p4),
        (&["diff", "--log", "HEAD~1..HEAD"][..], "rev-parse", no_p4),
        (&["diff", "--a", "a.rs", "--b", "b.rs"][..], "diff", ""),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_tilth"))
            .args(args)
            .current_dir(repo.path())
            .env("PATH", no_git.path())
            .output()
            .expect("run tilth");
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            format!("diff error: failed to run git {command}: {not_found}{more}\n"),
            "{args:?}"
        );
    }
}
