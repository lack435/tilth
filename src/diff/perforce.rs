//! The files opened in a Perforce workspace, each against the revision the
//! workspace has.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rayon::prelude::*;
use similar::{Algorithm, DiffOp, capture_diff_slices_deadline, group_diff_ops};
use tilth_core::program::source::strip_bom;
use tilth_core::program::{canonical, source};

use super::change::FileOverlay;
use super::error::Unread;
use super::overlay::{READ_AT_ONCE, Unlinked, compute_overlay};
use super::parse::{self, DiffLine, DiffLineKind, FileDiff, FileStatus, Hunk};
use super::sides::{Side, Sides, Texts, read_side};
use crate::p4::{self, Opened, P4Error, Printed, Workspace};

/// Unchanged lines around each change, as many as git shows.
const CONTEXT: usize = 3;

/// How long the lines of one file are compared for the shortest patch. After
/// it the rest is still compared, less closely.
const COMPARE_LIMIT: Duration = Duration::from_secs(2);

/// One opened file, or the two that are the ends of one move.
#[derive(Debug, PartialEq, Eq)]
struct Change {
    /// From the root of the workspace, as `old_path` is.
    path: PathBuf,
    old_path: Option<PathBuf>,
    status: FileStatus,
    /// What `p4 print` calls its old side.
    old: Option<String>,
    is_binary: bool,
}

/// The files opened in `workspace` that `keep` picks by their path and their
/// path before a move. p4 is asked for the text of those alone.
pub(super) fn opened(
    workspace: &Workspace,
    keep: impl Fn(&Path, Option<&Path>) -> bool,
) -> Result<Vec<Unlinked>, P4Error> {
    let mut changes = changes(&workspace.opened()?, &workspace.root);
    changes.retain(|change| keep(&change.path, change.old_path.as_deref()));
    let mut overlays = Vec::new();
    for changes in changes.chunks(READ_AT_ONCE) {
        let read = changes.iter().filter(|change| !change.is_binary);
        let specs: Vec<&str> = read.filter_map(|change| change.old.as_deref()).collect();
        let texts = workspace.texts(&specs)?;
        let overlay = |change| overlay(change, &texts, &workspace.root);
        overlays.par_extend(changes.par_iter().map(overlay));
    }
    Ok(overlays)
}

/// What the `opened` files are to a diff, by path. The two ends of a move are
/// one renamed file where both are opened here.
fn changes(opened: &[Opened], root: &Path) -> Vec<Change> {
    let away: HashMap<&str, &Opened> = opened
        .iter()
        .filter(|file| file.action == "move/delete")
        .map(|file| (file.depot.as_str(), file))
        .collect();
    let from = |file: &Opened| {
        let moved = file.moved.as_deref().filter(|_| file.action == "move/add");
        moved.and_then(|moved| away.get(moved)).copied()
    };
    let paired: HashSet<&str> = opened
        .iter()
        .filter_map(from)
        .map(|file| file.depot.as_str())
        .collect();
    let mut changes: Vec<Change> = opened
        .iter()
        .filter(|file| !paired.contains(file.depot.as_str()))
        .filter_map(|file| {
            let old = from(file);
            let status = if old.is_some() {
                FileStatus::Renamed
            } else {
                status(&file.action)?
            };
            Some(Change {
                path: from_root(&file.local, root),
                old_path: old.map(|old| from_root(&old.local, root)),
                status,
                old: (status != FileStatus::Added)
                    .then(|| spec(old.unwrap_or(file)))
                    .flatten(),
                is_binary: file.is_binary,
            })
        })
        .collect();
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    changes
}

/// The revision the workspace has of `file`, as p4 takes it.
fn spec(file: &Opened) -> Option<String> {
    let revision = file.revision?;
    Some(format!("{}#{revision}", file.depot))
}

fn status(action: &str) -> Option<FileStatus> {
    match action {
        "edit" | "integrate" => Some(FileStatus::Modified),
        "add" | "branch" | "move/add" | "import" => Some(FileStatus::Added),
        "delete" | "move/delete" | "purge" => Some(FileStatus::Deleted),
        _ => None,
    }
}

/// `local` from `root`. The depot may spell a folder in another case than the
/// disk has it, which a scope is read from.
fn from_root(local: &Path, root: &Path) -> PathBuf {
    let Some(inside) = p4::inside(local, root) else {
        return local.to_path_buf();
    };
    if !p4::FOLDS_CASE {
        return inside;
    }
    let on_disk = canonical::path(local).ok().zip(canonical::path(root).ok());
    on_disk
        .and_then(|(local, root)| Some(local.strip_prefix(root).ok()?.to_path_buf()))
        // A link leads to another name.
        .filter(|on_disk| {
            p4::inside(on_disk, &inside).is_some_and(|rest| rest.as_os_str().is_empty())
        })
        .unwrap_or(inside)
}

/// The overlay of `change`, its old side from `texts` and its new one from the
/// disk.
fn overlay(change: &Change, texts: &HashMap<String, Printed>, root: &Path) -> Unlinked {
    let mut file = FileDiff {
        path: change.path.clone(),
        old_path: change.old_path.clone(),
        status: change.status,
        mode: None,
        hunks: Vec::new(),
        is_generated: parse::is_generated(&change.path),
        is_binary: change.is_binary,
    };
    let mut old = String::new();
    if !change.is_binary {
        match both(change, texts, root) {
            Ok((before, after)) => {
                file.hunks = hunks(&before, &after);
                old = before;
            }
            Err(Unread::Binary { .. }) => file.is_binary = true,
            Err(why) => {
                let Change { path, status, .. } = change;
                let old_path = change.old_path.clone();
                return FileOverlay::unread(path.clone(), old_path, *status, why).into();
            }
        }
    }
    let sides = Sides {
        old: Side::Workspace,
        new: Side::WorkingTree,
    };
    let before = file.path_before().map(|path| (path, old));
    compute_overlay(&file, &Texts::with_old(&sides, root, before))
}

/// The text of `change` before and after. A side that is not there is empty.
fn both(
    change: &Change,
    texts: &HashMap<String, Printed>,
    root: &Path,
) -> Result<(String, String), Unread> {
    let path = || change.old_path.as_ref().unwrap_or(&change.path).clone();
    let after = if change.status == FileStatus::Deleted {
        String::new()
    } else {
        read_side(&Side::WorkingTree, &change.path, root)?
    };
    if change.status == FileStatus::Added {
        return Ok((String::new(), after));
    }
    // An empty text in its place would show the whole file as new.
    let printed = change.old.as_ref().and_then(|spec| texts.get(spec));
    let before = match printed {
        None => return Err(Unread::NoRevision { path: path() }),
        Some(Err(why)) => {
            return Err(Unread::Perforce {
                path: path(),
                why: why.clone(),
            });
        }
        Some(Ok(bytes)) => source::into_text(bytes.clone()),
    };
    let before = before.ok_or_else(|| Unread::Binary { path: path() })?;
    Ok((marked_as(before, &after), after))
}

/// `before` with a byte-order mark only if `after` has one: p4 writes one into
/// a file on disk that it does not print.
fn marked_as(before: String, after: &str) -> String {
    let is_marked = |text: &str| strip_bom(text).len() < text.len();
    match (is_marked(&before), is_marked(after)) {
        _ if after.is_empty() => before,
        (false, true) => format!("\u{feff}{before}"),
        (true, false) => strip_bom(&before).to_owned(),
        _ => before,
    }
}

/// The patch between two texts, as git cuts it into hunks. How a line ends is
/// not compared: p4 ends the lines of a file on disk as the client asks.
fn hunks(before: &str, after: &str) -> Vec<Hunk> {
    let lines = |text| strip_bom(text).lines().collect::<Vec<&str>>();
    let (old, new) = (lines(before), lines(after));
    let until = Some(Instant::now() + COMPARE_LIMIT);
    let ops = capture_diff_slices_deadline(Algorithm::Myers, &old, &new, until);
    let groups = group_diff_ops(ops, CONTEXT);
    groups.iter().map(|ops| hunk(ops, &old, &new)).collect()
}

fn hunk(ops: &[DiffOp], old: &[&str], new: &[&str]) -> Hunk {
    let mut lines = Vec::new();
    let mut push = |kind, text: &[&str], range: std::ops::Range<usize>| {
        lines.extend(range.map(|at| DiffLine {
            kind,
            line: at as u32 + 1,
            content: text[at].to_owned(),
        }));
    };
    for op in ops {
        if let DiffOp::Equal { .. } = op {
            push(DiffLineKind::Context, new, op.new_range());
        } else {
            push(DiffLineKind::Removed, old, op.old_range());
            push(DiffLineKind::Added, new, op.new_range());
        }
    }
    // A side with no line in the hunk is named by the line before it.
    let span = |range: fn(&DiffOp) -> std::ops::Range<usize>| {
        let start = ops.first().map_or(0, |op| range(op).start);
        let end = ops.last().map_or(0, |op| range(op).end);
        let first = if start == end { start } else { start + 1 };
        (first as u32, (end - start) as u32)
    };
    let (old_start, old_count) = span(DiffOp::old_range);
    let (new_start, new_count) = span(DiffOp::new_range);
    Hunk {
        old_start,
        old_count,
        new_start,
        new_count,
        lines,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        PathBuf::from(if cfg!(windows) { "C:\\ws" } else { "/ws" })
    }

    fn file(name: &str, action: &str) -> Opened {
        Opened {
            depot: format!("//depot/{name}"),
            local: root().join(name),
            action: action.to_owned(),
            revision: Some(4),
            ..Opened::default()
        }
    }

    #[test]
    fn an_opened_file_is_compared_with_the_revision_it_was_opened_at() {
        let rows = [
            (
                "edit",
                Some((FileStatus::Modified, Some("//depot/a.cpp#4"))),
            ),
            (
                "integrate",
                Some((FileStatus::Modified, Some("//depot/a.cpp#4"))),
            ),
            (
                "delete",
                Some((FileStatus::Deleted, Some("//depot/a.cpp#4"))),
            ),
            (
                "move/delete",
                Some((FileStatus::Deleted, Some("//depot/a.cpp#4"))),
            ),
            ("add", Some((FileStatus::Added, None))),
            ("branch", Some((FileStatus::Added, None))),
            ("move/add", Some((FileStatus::Added, None))),
            ("no such action", None),
        ];
        for (action, expected) in rows {
            let changes = changes(&[file("a.cpp", action)], &root());
            let got = changes.first().map(|c| (c.status, c.old.as_deref()));
            assert_eq!(got, expected, "{action}");
        }
    }

    #[test]
    fn both_ends_of_a_move_are_one_renamed_file() {
        let mut to = file("new/b.cpp", "move/add");
        to.moved = Some("//depot/old/a.cpp".to_owned());
        let from = file("old/a.cpp", "move/delete");
        let expected = Change {
            path: "new/b.cpp".into(),
            old_path: Some("old/a.cpp".into()),
            status: FileStatus::Renamed,
            old: Some("//depot/old/a.cpp#4".to_owned()),
            is_binary: false,
        };
        assert_eq!(changes(&[to, from], &root()), [expected]);
    }

    /// With no revision to ask for, the file is not shown as all new.
    #[test]
    fn a_side_perforce_does_not_give_is_said_not_guessed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.cpp"), "int a;\n").unwrap();
        let mut change = Change {
            path: "a.cpp".into(),
            old_path: None,
            status: FileStatus::Modified,
            old: None,
            is_binary: false,
        };
        let why = |change: &Change, texts: HashMap<_, _>| {
            let file = overlay(change, &texts, dir.path()).overlay;
            assert!(file.symbol_changes.is_empty() && file.lines.is_none());
            file.read_error.map(|why| why.to_string()).unwrap()
        };
        assert_eq!(
            why(&change, HashMap::new()),
            "the workspace has no revision of a.cpp"
        );
        change.old = Some("//d/a.cpp#1".to_owned());
        let refused = [("//d/a.cpp#1".to_owned(), Err("access denied.".into()))];
        assert_eq!(
            why(&change, refused.into()),
            "Perforce gave no text of a.cpp: access denied."
        );
    }

    #[test]
    fn hunks_are_cut_as_git_cuts_them() {
        let old: Vec<String> = (1..=20).map(|n| format!("line {n}\n")).collect();
        let mut new = old.clone();
        new[1] = "two\r\n".to_owned();
        new.insert(15, "more\n".to_owned());
        let hunks = hunks(&old.concat(), &format!("\u{feff}{}", new.concat()));
        let spans: Vec<[u32; 4]> = hunks
            .iter()
            .map(|h| [h.old_start, h.old_count, h.new_start, h.new_count])
            .collect();
        assert_eq!(spans, [[1, 5, 1, 5], [13, 6, 13, 7]]);
        let shown: Vec<(DiffLineKind, u32, &str)> = hunks[0].lines[1..3]
            .iter()
            .map(|line| (line.kind, line.line, line.content.as_str()))
            .collect();
        let removed = (DiffLineKind::Removed, 2, "line 2");
        assert_eq!(shown, [removed, (DiffLineKind::Added, 2, "two")]);
    }

    #[test]
    fn line_ends_and_a_mark_p4_wrote_are_no_change() {
        assert!(hunks("a\nb\n", "\u{feff}a\r\nb\r\n").is_empty());
        assert_eq!(marked_as("a".into(), "\u{feff}a"), "\u{feff}a");
        assert_eq!(marked_as("\u{feff}a".into(), "a"), "a");
        let added = hunks("", "a\nb\n");
        let [hunk] = added.as_slice() else {
            panic!("{added:?}");
        };
        let span = [
            hunk.old_start,
            hunk.old_count,
            hunk.new_start,
            hunk.new_count,
        ];
        assert_eq!(span, [0, 0, 1, 2]);
    }
}
