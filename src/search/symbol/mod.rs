//! Symbol search: where names are defined and where they are used, in one walk
//! for them all, with exact counts. What defines a name in a file is
//! [`definitions`]'s to say.

mod definitions;
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::ops::ControlFlow;
use std::path::Path;
use std::time::SystemTime;

use grep_regex::RegexMatcher;
use grep_searcher::Searcher;
use grep_searcher::sinks::UTF8;
use tilth_core::program::scope::split_qualified;
use tilth_core::{FileType, LineRange, UnreadSide, Walk};

use self::definitions::{FileDefs, Wanted, definitions_in};
use super::{file_metadata, match_cap};
use crate::error::{Error, QueryFault};
use crate::search::rank;
use crate::types::{FileMatches, Hit, HitKind, OtherOwner, SearchResult, Skip, Skipped, UsagesAre};

/// Symbol search: find definitions via tree-sitter and usages via ripgrep in
/// one walk. The walk always runs to the end, so the totals are exact and the
/// result does not depend on thread timing.
///
/// `full` raises the number of matches returned (see [`match_cap`]). It does
/// not change the totals.
pub fn search(
    query: &str,
    walk: Walk<'_>,
    context: Option<&Path>,
    full: bool,
) -> Result<SearchResult, Error> {
    let max_matches = match_cap(full);
    search_capped(query, walk, context, max_matches, max_matches)
}

/// What [`search`] gives for each of `queries`, in their order, from one walk
/// that reads and parses a file once for them all.
pub(crate) fn search_each(
    queries: &[&str],
    walk: Walk<'_>,
    context: Option<&Path>,
    full: bool,
) -> Result<Vec<SearchResult>, Error> {
    let max_matches = match_cap(full);
    search_each_capped(queries, walk, context, max_matches, max_matches)
}

/// All the definitions of `query`, best first, and no usages.
pub(crate) fn definitions(query: &str, walk: Walk<'_>) -> Result<SearchResult, Error> {
    search_capped(query, walk, None, usize::MAX, 0)
}

/// The regex for `text` as a whole word. A boundary is asserted only next to
/// a word character: `\b` cannot follow the `!` of Ruby's `save!`.
pub(crate) fn word_pattern(text: &str) -> String {
    let is_word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let start = if is_word(text.chars().next()) {
        r"\b"
    } else {
        ""
    };
    let end = if is_word(text.chars().last()) {
        r"\b"
    } else {
        ""
    };
    format!("{start}{}{end}", regex_syntax::escape(text))
}

/// Match `text` as a whole word (see [`word_pattern`]).
pub(crate) fn word_matcher(query: &str, text: &str) -> Result<RegexMatcher, Error> {
    RegexMatcher::new(&word_pattern(text)).map_err(|e| Error::InvalidQuery {
        query: query.to_string(),
        reason: QueryFault::Syntax(e.to_string()),
    })
}

/// The display cap and the collection bound are the same number in
/// production. They are separate parameters so a test can raise one without
/// the other and show that the bound leaves the result untouched.
fn search_capped(
    query: &str,
    walk: Walk<'_>,
    context: Option<&Path>,
    max_matches: usize,
    keep: usize,
) -> Result<SearchResult, Error> {
    let mut found = search_each_capped(&[query], walk, context, max_matches, keep)?;
    // One query has one answer.
    Ok(found.swap_remove(0))
}

fn search_each_capped(
    queries: &[&str],
    walk: Walk<'_>,
    context: Option<&Path>,
    max_matches: usize,
    keep: usize,
) -> Result<Vec<SearchResult>, Error> {
    let asked = queries.iter().map(|query| Asked::new(query));
    let asked = asked.collect::<Result<Vec<_>, _>>()?;
    // One clock for the per-file bound and the final sort, so both rank by
    // the same scores.
    let now = SystemTime::now();
    let walked = walk_scope(&asked, walk, context, now, keep)?;
    let answers = asked.iter().zip(walked);
    answers
        .map(|(asked, walked)| answer(asked.wanted, walked, walk, context, now, max_matches))
        .collect()
}

/// One query of a walk that may look for several.
struct Asked<'a> {
    wanted: Wanted<'a>,
    /// The query's text, whose occurrences are its usages.
    usage: RegexMatcher,
}

impl<'a> Asked<'a> {
    fn new(query: &'a str) -> Result<Self, Error> {
        let (owner, name) = split_qualified(query);
        Ok(Self {
            wanted: Wanted { query, name, owner },
            usage: word_matcher(query, query)?,
        })
    }
}

/// The answer to one query from what the walk found for it.
fn answer(
    wanted: Wanted<'_>,
    walked: Walked,
    walk: Walk<'_>,
    context: Option<&Path>,
    now: SystemTime,
    max_matches: usize,
) -> Result<SearchResult, Error> {
    let Wanted { query, name, owner } = wanted;
    let definitions: usize = walked.per_file.iter().map(|f| f.definitions).sum();
    let code_definitions: usize = walked
        .per_file
        .iter()
        .filter(|f| f.in_code)
        .map(|f| f.definitions)
        .sum();
    // A type and its constructors are one answer. Without the type, the
    // constructors are what the name can mean.
    let constructors: usize = walked.per_file.iter().map(|f| f.constructors).sum();
    let candidates = match code_definitions.saturating_sub(constructors) {
        0 => constructors,
        others => others,
    };
    let mut merged = walked.kept;
    let mut other_owners = walked.other_owners;
    if definitions > 0 {
        other_owners.clear();
    }
    other_owners.sort();
    rank::sort(&mut merged, name, walk.scope, context, now);

    let (file_facets, places): (Vec<_>, Vec<_>) = walked
        .per_file
        .into_iter()
        .map(|f| (f.facets, f.places))
        .unzip();
    let total = FileMatches::total(&places);
    let facet_totals =
        super::facets::totals(&file_facets, merged.iter().find(|m| m.is_definition()));

    merged.truncate(max_matches);

    Ok(SearchResult {
        query: query.to_string(),
        scope: walk.scope.to_path_buf(),
        searched: walk.searched().to_path_buf(),
        matches: merged,
        places: places.into(),
        total_found: total,
        definitions,
        candidates,
        usages: total - definitions,
        usages_are: if owner.is_some() {
            UsagesAre::QualifiedName
        } else {
            UsagesAre::Name
        },
        facet_totals,
        skipped: Skipped {
            ignored: walk.config.has_skipped(),
            ..walked.skipped
        },
        past_line_bound: Vec::new(),
        held: vec![name.to_string()],
        other_owners,
        // A definition spells the bare name, and a usage spells it too.
        hits: word_matcher(query, name)?,
    })
}

/// What the walk found in one file, beyond the matches it kept.
struct FileCount {
    places: FileMatches,
    definitions: usize,
    /// The file is code, so its definitions are not doc headings.
    in_code: bool,
    /// How many of `definitions` are a type's constructor.
    constructors: usize,
    facets: super::facets::FileFacets,
}

/// What a symbol search found in one file.
struct FileFound {
    /// Its first `keep` matches in display order, and any more definitions.
    kept: Vec<Hit>,
    count: FileCount,
    /// See [`FileDefs`].
    others: Vec<OtherOwner>,
    unread_sides: Vec<LineRange>,
}

impl FileFound {
    /// What `found` in the file at `path`, in display order, adds to a search
    /// under `scope`: its counts, its definitions, and its first `keep` matches.
    fn of(found: FileDefs, path: &Path, scope: &Path, keep: usize) -> Self {
        let mut matches = found.matches;
        // Two grammar nodes can name one definition, as a C `typedef
        // struct` does: the first in display order is its one hit.
        let mut defined = HashSet::new();
        matches.retain(|m| {
            !m.is_definition() || defined.insert((m.line, m.range(), m.name().map(str::to_owned)))
        });
        let mut lines: Vec<u32> = matches.iter().map(|m| m.line).collect();
        lines.sort_unstable();
        let count = FileCount {
            places: FileMatches {
                path: path.to_path_buf(),
                lines,
            },
            definitions: matches.iter().filter(|m| m.is_definition()).count(),
            in_code: matches!(tilth_core::detect_file_type(path), FileType::Code(_)),
            constructors: found.constructors,
            facets: super::facets::count_file(path, scope, &matches),
        };
        // Usages rank last.
        matches.truncate(keep.max(count.definitions));
        Self {
            kept: matches,
            count,
            others: found.others,
            unread_sides: found.unread_sides,
        }
    }
}

/// What a symbol search found in every file, in path order.
#[derive(Default)]
struct Walked {
    /// The first `keep` matches of each file, and any more definitions.
    kept: Vec<Hit>,
    per_file: Vec<FileCount>,
    skipped: Skipped,
    /// Definitions of a qualified query's name that other owners hold.
    other_owners: Vec<OtherOwner>,
}

/// Walk once and collect the definitions and usages of each query of `asked`.
/// Every file is visited and counted, so the totals are exact. Only the
/// definitions and the first `keep` matches of each file in display order are
/// held. That loses
/// none of the first `keep` of all: the order is total across files, since
/// it ends on path and line.
fn walk_scope(
    asked: &[Asked<'_>],
    walk: Walk<'_>,
    context: Option<&Path>,
    now: SystemTime,
    keep: usize,
) -> Result<Vec<Walked>, Error> {
    let files = tilth_core::program::walk::walker(walk)?.collect(|| {
        |path: &Path| {
            let scans = matches_in_file(path, asked)
                .into_iter()
                .map(|(place, scan)| {
                    let scan = scan.map(|mut found| {
                        let name = asked[place].wanted.name;
                        rank::sort(&mut found.matches, name, walk.scope, context, now);
                        FileFound::of(found, path, walk.scope, keep)
                    });
                    (place, scan)
                });
            let scans: Vec<_> = scans.collect();
            ControlFlow::Continue((!scans.is_empty()).then_some(scans))
        }
    });

    let mut walked: Vec<Walked> = asked.iter().map(|_| Walked::default()).collect();
    for (file, scans) in files {
        for (place, scan) in scans {
            walked[place].add(file.path(), scan, asked[place].wanted.name);
        }
    }
    Ok(walked)
}

impl Walked {
    /// Takes in what the file at `path` holds of `name`.
    fn add(&mut self, path: &Path, scan: Result<FileFound, Skip>, name: &str) {
        match scan {
            Ok(found) => {
                self.kept.extend(found.kept);
                self.per_file.push(found.count);
                self.other_owners.extend(found.others);
                let unread_sides = found.unread_sides.into_iter().map(|lines| UnreadSide {
                    path: path.to_path_buf(),
                    lines,
                    name: name.to_owned(),
                });
                self.skipped.unread_sides.extend(unread_sides);
            }
            Err(Skip::TooLarge) => self.skipped.too_large.push(path.to_path_buf()),
            Err(Skip::Minified) => self.skipped.minified.push(path.to_path_buf()),
        }
    }
}

/// The definitions and usages in one file of each of `asked` that it holds, by
/// its place there, with a usage on a definition's line dropped in favour of
/// the definition.
///
/// Single-read design: reads the file once, checks for the symbols via
/// `memchr::memmem` (SIMD), then decodes and parses it once by the text rule of
/// `tilth_core::program::source::into_text` for both the tree-sitter
/// definition pass and the word-boundary usage pass.
///
/// It leaves out a query the file adds nothing to, and gives [`Skip`] for one
/// whose name occurs in a file that was not searched.
fn matches_in_file(path: &Path, asked: &[Asked<'_>]) -> Vec<(usize, Result<FileDefs, Skip>)> {
    // A file may define `name` without spelling the qualified text, so a
    // file skipped is named when it holds the bare name.
    let skipped = |why| {
        let holds = |names: &[&str]| tilth_core::program::source::file_mentions(path, names);
        let names: Vec<&str> = asked.iter().map(|asked| asked.wanted.name).collect();
        // Most hold none, which one read says of all.
        if names.len() > 1 && !holds(&names) {
            return Vec::new();
        }
        let named = names.iter().enumerate().filter(|(_, name)| holds(&[name]));
        named.map(|(place, _)| (place, Err(why))).collect()
    };
    // Skip files that look minified by filename — `.min.js`, `app-min.css`.
    if path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(tilth_core::program::detection::is_minified_by_name)
    {
        return skipped(Skip::Minified);
    }

    // Skip oversized files — avoid tree-sitter parsing multi-MB minified
    // bundles.
    let file_size = match std::fs::metadata(path) {
        Ok(meta) => {
            if meta.len() > tilth_core::program::source::MAX_FILE_SIZE {
                return skipped(Skip::TooLarge);
            }
            meta.len()
        }
        Err(_) => 0,
    };

    let Ok(bytes) = tilth_core::program::source::read(path) else {
        return Vec::new();
    };

    // Fast byte check — a word-boundary usage or a definition both need the
    // name's bytes somewhere in the file.
    let is_held =
        |asked: &Asked| memchr::memmem::find(&bytes, asked.wanted.name.as_bytes()).is_some();
    let held = asked.iter().enumerate().filter(|(_, asked)| is_held(asked));
    let held: Vec<(usize, &Asked)> = held.collect();
    if held.is_empty() {
        return Vec::new();
    }

    // A binary file has no definitions and no usages, by the rule every
    // read uses.
    let Some(text) = tilth_core::program::source::into_text(bytes) else {
        return Vec::new();
    };
    let content = tilth_core::program::source::strip_bom(&text);

    // Catch unmarked minified bundles that slipped past the filename check.
    if file_size >= tilth_core::program::detection::MINIFIED_CHECK_THRESHOLD
        && tilth_core::program::detection::is_minified_by_content(content.as_bytes())
    {
        return skipped(Skip::Minified);
    }

    let (file_lines, mtime) = file_metadata(path);

    let wanted: Vec<Wanted> = held.iter().map(|(_, asked)| asked.wanted).collect();
    let found = definitions_in(path, &wanted, content, file_lines, mtime);
    let mut searcher = Searcher::new();
    let found = held
        .into_iter()
        .zip(found)
        .map(|((place, asked), mut found)| {
            let usage = &asked.usage;
            add_usages(
                &mut found,
                &mut searcher,
                usage,
                path,
                content,
                (file_lines, mtime),
            );
            (place, found)
        });
    found
        .filter(|(_, found)| !found.is_empty())
        .map(|(place, found)| (place, Ok(found)))
        .collect()
}

/// Adds the lines of `content` that hold `usage` and no definition `found`
/// already.
fn add_usages(
    found: &mut FileDefs,
    searcher: &mut Searcher,
    usage: &RegexMatcher,
    path: &Path,
    content: &str,
    (file_lines, mtime): (u32, SystemTime),
) {
    let def_count = found.matches.len();
    // The sink fails only on a line that is not UTF-8, and the text holds
    // none, so the scan cannot fail.
    let _ = searcher.search_slice(
        usage,
        content.as_bytes(),
        UTF8(|line_num, line| {
            let line_num = line_num as u32;
            let on_definition = found.matches[..def_count]
                .iter()
                .any(|d| d.line == line_num);
            if !on_definition {
                found.matches.push(Hit::new(
                    path,
                    line_num,
                    line,
                    file_lines,
                    mtime,
                    HitKind::Usage,
                ));
            }
            Ok(true)
        }),
    );
}
