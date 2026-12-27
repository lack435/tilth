//! The definition a grok is about: its target's text read as a name or as a
//! line of a file, and that resolved to a definition and its file.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tilth_core::program::lang::outline_language;
use tilth_core::program::scope::{Linked, decorated_definition_line, split_qualified};
use tilth_core::program::shown;
use tilth_core::{
    FileType, Lang, LineRange, OutlineEntry, Parsed, UnreadSide, Walk, detect_file_type,
    outline_entries,
};

use super::answer::ResolvedTarget;
use crate::config::Config;
use crate::error::{Error, QueryFault, path_error};
use crate::types::FileMatches;

/// A target and the file it stands in, read and parsed once for the whole
/// grok.
#[derive(Debug)]
pub(super) struct Resolved<'w> {
    pub(super) target: ResolvedTarget,
    pub(super) content: String,
    /// `None` when the file gives no tree.
    pub(super) parsed: Option<Parsed>,
    /// The search that found it. `None` when its line was given.
    pub(super) search: Option<NameSearch<'w>>,
}

/// What a search of every file of a walk said of a name, so that no later
/// question about the same name and walk reads them all again.
#[derive(Debug)]
pub(super) struct NameSearch<'w> {
    /// Without its owner, if the search named one.
    name: String,
    walk: Walk<'w>,
    /// The files that may hold the name.
    pub(super) holding: HashSet<PathBuf>,
    /// `None` when the search named an owner, as it then counted only what
    /// spells that too.
    pub(super) lines: Option<Lines>,
}

/// The lines that hold a name.
#[derive(Debug, Clone)]
pub(super) struct Lines {
    /// How many are no definition of it.
    pub(super) usages: usize,
    /// Where they all are.
    pub(super) places: Arc<[FileMatches]>,
}

impl NameSearch<'_> {
    /// Whether it was a search for `name` in `walk`.
    pub(super) fn is_for(&self, name: &str, walk: Walk<'_>) -> bool {
        self.name == name && self.walk == walk
    }
}

/// Parsed form of the target spec passed to grok.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum TargetSpec {
    Symbol(String),
    PathLine { path: PathBuf, line: u32 },
}

/// Parse a target spec string. `foo` → `Symbol`, `src/foo.rs:7` → `PathLine`.
///
/// Digits after the last `:` are a line, since no name starts with one, and
/// what stands before it is a path, with an ending or without (`Makefile:3`).
pub(super) fn parse_target_spec(s: &str) -> TargetSpec {
    if let Some(idx) = s.rfind(':') {
        let (left, right) = s.split_at(idx);
        let right = &right[1..];
        if !right.is_empty()
            && right.bytes().all(|b| b.is_ascii_digit())
            && let Ok(line) = right.parse::<u32>()
        {
            return TargetSpec::PathLine {
                path: PathBuf::from(left),
                line,
            };
        }
    }
    TargetSpec::Symbol(s.to_string())
}

/// Resolve a target spec: a name among the files `walk` visits, and a relative
/// path from the folder it starts in, or else from `project`, as the answer
/// shows paths.
pub(super) fn resolve<'w>(
    spec: &str,
    walk: Walk<'w>,
    project: &Path,
    config: &Config,
) -> Result<Resolved<'w>, Error> {
    match parse_target_spec(spec) {
        TargetSpec::Symbol(name) => resolve_by_name(&name, walk, config),
        TargetSpec::PathLine { path, line } => {
            let placed = walk.scope.join(&path);
            let from_project = project.join(&path);
            let path = if !placed.exists() && from_project.exists() {
                from_project
            } else {
                placed
            };
            resolve_by_path_line(&path, line, config.full_size_cap)
        }
    }
}

/// Resolve a symbol target to its top-ranked definition, or to the body of the
/// function that only declares, wherever the body ranks. A qualified target
/// (`Type::method`, `Type.method`) resolves among the definitions its owner
/// holds. When the owner holds none, the error lists the definitions of the
/// name there are, so the next call can name one, and the files that hold
/// the name and were not searched.
pub(super) fn resolve_by_name<'w>(
    name: &str,
    walk: Walk<'w>,
    config: &Config,
) -> Result<Resolved<'w>, Error> {
    let (result, holding) = crate::search::symbol::definitions(name, walk)?;
    let top = result.matches.first().map(|top| {
        let declared = top.linked().filter(|top| !top.has_body());
        let body = declared.and_then(|declared| {
            let linked = || result.matches.iter().filter_map(|m| Some((m.linked()?, m)));
            let bodies =
                linked().filter_map(|(body, m)| Some((body.as_body_of(declared)?, body, m)));
            let mut bodies: Vec<_> = bodies.collect();
            // Those that name the most come first. Bodies of `declared` that
            // name as many name the same, so the first stands for them all.
            bodies.sort_by_key(|(named, ..)| Reverse(*named));
            bodies.dedup_by_key(|(named, ..)| *named);
            let is_sure =
                |body: &Linked| !linked().any(|(other, _)| body.may_be_of_another(declared, other));
            let body = bodies.into_iter().find(|(_, body, _)| is_sure(body));
            body.map(|(.., m)| m)
        });
        body.unwrap_or(top)
    });
    let Some((top, range)) = top.and_then(|top| Some((top, top.range()?))) else {
        let suggestion = (!result.other_owners.is_empty())
            .then(|| crate::search::owner_candidates(name, &result.other_owners, walk.scope));
        return Err(if result.skipped.is_empty() && !result.skipped.ignored {
            Error::NotFound {
                path: PathBuf::from(name),
                suggestion,
            }
        } else {
            Error::NotSearched {
                query: name.to_owned(),
                skipped: Box::new(result.skipped),
                scope: walk.scope.to_path_buf(),
                suggestion,
            }
        });
    };
    let other_def_count = result.candidates.saturating_sub(1);
    let def_name = top.name().unwrap_or(name).to_string();
    let mut resolved = enrich_from_outline(
        top.path.clone(),
        range,
        def_name,
        name,
        other_def_count,
        config.full_size_cap,
    )?;
    resolved.target.unread_sides = result.skipped.unread_sides;
    let (owner, bare) = split_qualified(name);
    resolved.search = Some(NameSearch {
        name: bare.to_owned(),
        walk,
        holding,
        lines: owner.is_none().then_some(Lines {
            usages: result.usages,
            places: result.places,
        }),
    });
    Ok(resolved)
}

pub(super) fn resolve_by_path_line(
    path: &Path,
    line: u32,
    size_cap: u64,
) -> Result<Resolved<'static>, Error> {
    let (content, lang) = read_code_file(path, size_cap)?;
    if outline_language(lang).is_none() {
        return Err(Error::NoGrammar {
            path: path.to_path_buf(),
        });
    }
    let parsed = Parsed::new(content.clone(), lang);
    let unread = parsed
        .as_ref()
        .and_then(|parsed| unread_side_at(path, parsed, line));
    let entries = parsed.as_ref().map_or_else(Vec::new, outline_entries);
    // A decorator or attribute line belongs to the definition it decorates,
    // though that definition's outline entry may start below it.
    let line = parsed
        .as_ref()
        .and_then(|parsed| decorated_definition_line(parsed, line))
        .unwrap_or(line);
    let Some(entry) = find_entry_at_line(&entries, line) else {
        return Err(Error::NoDefinitionAt {
            path: path.to_path_buf(),
            line,
            unread,
        });
    };
    let mut target = target_from_entry(entry, &entry.name, path.to_path_buf(), 0);
    target.unread_sides.extend(unread);
    Ok(Resolved {
        target,
        content,
        parsed,
        search: None,
    })
}

/// The side of a merge conflict that `parsed`, the text of `path`, left out
/// and on which the definition around `line` starts.
fn unread_side_at(path: &Path, parsed: &Parsed, line: u32) -> Option<UnreadSide> {
    let (other, mut sides) = parsed.unread_sides()?;
    let line = decorated_definition_line(&other, line).unwrap_or(line);
    let entries = outline_entries(&other);
    let entry = find_entry_at_line(&entries, line)?;
    let at = sides.iter().position(|side| side.holds(entry.start_line))?;
    Some(UnreadSide {
        path: path.to_path_buf(),
        lines: sides.swap_remove(at),
        name: entry.name.clone(),
    })
}

/// Read `path` and detect its language. Errors if the file isn't a code file —
/// grok requires source-level analysis, not a markdown / config / data file —
/// or is over `cap` bytes.
fn read_code_file(path: &Path, cap: u64) -> Result<(String, Lang), Error> {
    // Stat before judging the extension: a missing path must report
    // file-not-found, not "not a code file", whatever its suffix.
    let meta = fs::metadata(path).map_err(|e| path_error(path, e))?;
    let FileType::Code(lang) = detect_file_type(path) else {
        return Err(Error::InvalidQuery {
            query: shown::path(path).to_string(),
            reason: QueryFault::NotCode,
        });
    };
    // The binary rule of `into_text` below looks only at the first 512B, so a clean head
    // followed by megabytes of garbage would still reach the lossy decode and
    // the outline parser. Refuse on size first, before reading any bytes.
    if meta.len() > cap {
        return Err(Error::InvalidQuery {
            query: shown::path(path).to_string(),
            reason: QueryFault::TooLarge {
                bytes: meta.len(),
                cap,
            },
        });
    }
    let bytes = tilth_core::program::source::read(path).map_err(|e| path_error(path, e))?;
    let Some(mut content) = tilth_core::program::source::into_text(bytes) else {
        return Err(Error::InvalidQuery {
            query: shown::path(path).to_string(),
            reason: QueryFault::Binary,
        });
    };
    let bom = content.len() - tilth_core::program::source::strip_bom(&content).len();
    content.drain(..bom);
    let lang = tilth_core::program::lang::refine_lang(lang, path, &content);
    Ok((content, lang))
}

/// Read the file at `path`, find the outline entry named `name` that starts
/// where the definition's `range` does (or else any entry starting there),
/// and make it the target. A definition the outline lists no entry
/// for (a field, a constant bound by assignment) keeps its own range.
/// `query` is what the user asked for, which a refusal names.
fn enrich_from_outline(
    path: PathBuf,
    range: LineRange,
    name: String,
    query: &str,
    other_def_count: usize,
    size_cap: u64,
) -> Result<Resolved<'static>, Error> {
    // On the symbol route the user asked for `query`, not the path the search
    // resolved it to — a refusal must name their query, not our detour.
    let (content, lang) = read_code_file(&path, size_cap).map_err(|e| match e {
        Error::InvalidQuery { reason, .. } => Error::InvalidQuery {
            query: query.to_string(),
            reason,
        },
        other => other,
    })?;
    let parsed = Parsed::new(content.clone(), lang);
    let entries = parsed.as_ref().map_or_else(Vec::new, outline_entries);
    // A definition's range opens with the decorators beside it, but its
    // outline entry starts on its own first line, below them.
    let start_line = parsed
        .as_ref()
        .and_then(|parsed| decorated_definition_line(parsed, range.first()))
        .unwrap_or_else(|| range.first());
    // A one-line class and its first method start on the same line; the
    // name tells them apart.
    let entry = find_named_at(&entries, start_line, &name)
        .or_else(|| find_by_start_line(&entries, start_line));
    let target = match entry {
        Some(e) => target_from_entry(e, &name, path, other_def_count),
        None => ResolvedTarget {
            name,
            path,
            lines: LineRange::one(start_line).joined(LineRange::one(range.last())),
            signature: None,
            doc: None,
            other_def_count,
            unread_sides: Vec::new(),
        },
    };
    Ok(Resolved {
        target,
        content,
        parsed,
        search: None,
    })
}

/// The target that `entry` is, by `name` where that is one of several names
/// the entry binds, and else by the first of them.
fn target_from_entry(
    entry: &OutlineEntry,
    name: &str,
    path: PathBuf,
    other_def_count: usize,
) -> ResolvedTarget {
    let name = if entry.defines(name) {
        name
    } else {
        entry.names().next().unwrap_or(name)
    };
    ResolvedTarget {
        name: name.to_owned(),
        path,
        lines: entry.lines(),
        signature: entry.signature.clone(),
        doc: entry.doc.clone(),
        other_def_count,
        unread_sides: Vec::new(),
    }
}

/// Walk the outline tree and return the deepest entry whose range contains `line`.
pub(super) fn find_entry_at_line(entries: &[OutlineEntry], line: u32) -> Option<&OutlineEntry> {
    let mut best: Option<&OutlineEntry> = None;
    for e in entries {
        if e.lines().holds(line) {
            if let Some(deeper) = find_entry_at_line(&e.children, line) {
                return Some(deeper);
            }
            best = Some(e);
        }
    }
    best
}

/// Walk the outline tree and return the deepest entry named `name` whose
/// `start_line == line`.
fn find_named_at<'a>(
    entries: &'a [OutlineEntry],
    line: u32,
    name: &str,
) -> Option<&'a OutlineEntry> {
    entries.iter().find_map(|e| {
        find_named_at(&e.children, line, name)
            .or_else(|| (e.start_line == line && e.defines(name)).then_some(e))
    })
}

/// Walk the outline tree and return the first entry whose `start_line == line`.
pub(super) fn find_by_start_line(entries: &[OutlineEntry], line: u32) -> Option<&OutlineEntry> {
    for e in entries {
        if e.start_line == line {
            return Some(e);
        }
        if let Some(child) = find_by_start_line(&e.children, line) {
            return Some(child);
        }
    }
    None
}
