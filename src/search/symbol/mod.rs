//! Symbol search: where names are defined and where they are used, in one walk
//! for them all, with exact counts. What defines a name in a file is
//! [`definitions`]'s to say.

mod definitions;
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use grep_regex::RegexMatcher;
use grep_searcher::Searcher;
use grep_searcher::sinks::UTF8;
use tilth_core::program::lang::{Whole, read_open_whole};
use tilth_core::program::scope::split_qualified;
use tilth_core::program::source::OpenFile;
use tilth_core::{FileType, LineRange, UnreadSide, Walk};

use self::definitions::{FileDefs, Wanted, definitions_in};
use super::{file_metadata, match_cap};
use crate::error::{Error, QueryFault};
use crate::files::{Open, Place};
use crate::search::rank::{Best, Near, Ranking};
use crate::types::{FileMatches, Hit, HitKind, OtherOwner, SearchResult, Skip, Skipped, UsagesAre};

/// Symbol search: find definitions via tree-sitter and usages via ripgrep in
/// one walk. The walk always runs to the end, so the totals are exact and the
/// result does not depend on thread timing.
///
/// `full` raises the number of matches returned (see [`match_cap`]). It does
/// not change the totals.
pub(crate) fn search<'a>(
    query: &str,
    place: impl Into<Place<'a>>,
    context: Option<&Path>,
    full: bool,
) -> Result<SearchResult, Error> {
    let max_matches = match_cap(full);
    search_capped(query, place.into(), context, max_matches, max_matches)
}

/// What [`search`] gives for each of `queries`, in their order, from one walk
/// that reads and parses a file once for them all.
pub(crate) fn search_each(
    queries: &[&str],
    place: Place<'_>,
    context: Option<&Path>,
    full: bool,
) -> Result<Vec<SearchResult>, Error> {
    let max_matches = match_cap(full);
    search_each_capped(queries, place, context, max_matches, max_matches)
}

/// All the definitions of `query`, best first, and no usages, and the files
/// of `walk` that may hold its name: any other was read and does not.
pub(crate) fn definitions(
    query: &str,
    walk: Walk<'_>,
) -> Result<(SearchResult, HashSet<PathBuf>), Error> {
    let near = Near::to(None);
    let mut asked = Asked::new(query, walk, &near, SystemTime::now(), usize::MAX)?;
    let holding = Mutex::new(HashSet::new());
    asked.holding = Some(&holding);
    let walked = walk_scope(std::slice::from_ref(&asked), walk.into(), 0)?.swap_remove(0);
    let result = answer(asked, walked, walk)?;
    let holding = holding.into_inner().unwrap_or_else(PoisonError::into_inner);
    Ok((result, holding))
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
    place: Place<'_>,
    context: Option<&Path>,
    max_matches: usize,
    keep: usize,
) -> Result<SearchResult, Error> {
    let mut found = search_each_capped(&[query], place, context, max_matches, keep)?;
    // One query has one answer.
    Ok(found.swap_remove(0))
}

fn search_each_capped(
    queries: &[&str],
    place: Place<'_>,
    context: Option<&Path>,
    max_matches: usize,
    keep: usize,
) -> Result<Vec<SearchResult>, Error> {
    let walk = place.walk;
    let now = SystemTime::now();
    let near = Near::to(context);
    let asked = queries
        .iter()
        .map(|query| Asked::new(query, walk, &near, now, max_matches));
    let asked = asked.collect::<Result<Vec<_>, Error>>()?;
    let walked = walk_scope(&asked, place, keep)?;
    let answers = asked.into_iter().zip(walked);
    answers
        .map(|(asked, walked)| answer(asked, walked, walk))
        .collect()
}

/// One query of a walk that may look for several.
struct Asked<'a> {
    wanted: Wanted<'a>,
    /// The query's text, whose occurrences are its usages.
    usage: RegexMatcher,
    /// The matches its answer lists.
    best: Best<'a>,
    /// Takes in every file that may hold the name, where one asks for them.
    holding: Option<&'a Mutex<HashSet<PathBuf>>>,
}

impl<'a> Asked<'a> {
    fn new(
        query: &'a str,
        walk: Walk<'a>,
        near: &'a Near,
        now: SystemTime,
        max_matches: usize,
    ) -> Result<Self, Error> {
        let (owner, name) = split_qualified(query);
        let ranking = Ranking::new(name, walk.scope, near, now);
        Ok(Self {
            wanted: Wanted { query, name, owner },
            usage: word_matcher(query, query)?,
            best: Best::new(ranking, max_matches),
            holding: None,
        })
    }

    /// The file at `path` holds the name, or was not read for it.
    fn note_holding(&self, path: &Path) {
        if let Some(holding) = self.holding {
            let mut holding = holding.lock().unwrap_or_else(PoisonError::into_inner);
            holding.insert(path.to_path_buf());
        }
    }
}

/// The answer to one query from what the walk found for it.
fn answer(asked: Asked<'_>, walked: Walked, walk: Walk<'_>) -> Result<SearchResult, Error> {
    let Wanted { query, name, owner } = asked.wanted;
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
    let matches = asked.best.into_hits();
    let mut other_owners = walked.other_owners;
    if definitions > 0 {
        other_owners.clear();
    }
    other_owners.sort();

    let (file_facets, places): (Vec<_>, Vec<_>) = walked
        .per_file
        .into_iter()
        .map(|f| (f.facets, f.places))
        .unzip();
    let total = FileMatches::total(&places);
    let facet_totals =
        super::facets::totals(&file_facets, matches.iter().find(|m| m.is_definition()));

    Ok(SearchResult {
        query: query.to_string(),
        scope: walk.scope.to_path_buf(),
        searched: walk.searched().to_path_buf(),
        matches,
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

/// What a symbol search found in one file, beside its matches.
struct FileFound {
    count: FileCount,
    /// See [`FileDefs`].
    others: Vec<OtherOwner>,
    unread_sides: Vec<LineRange>,
}

impl FileFound {
    /// What `found` in the file at `path`, in display order, adds to a search
    /// under `scope`: its definitions and its first `keep` matches, and what
    /// is counted of them all.
    fn of(found: FileDefs, path: &Path, scope: &Path, keep: usize) -> (Vec<Hit>, Self) {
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
        let found = Self {
            count,
            others: found.others,
            unread_sides: found.unread_sides,
        };
        (matches, found)
    }
}

/// What a symbol search found in every file, beside its matches, in path order.
#[derive(Default)]
struct Walked {
    per_file: Vec<FileCount>,
    skipped: Skipped,
    /// Definitions of a qualified query's name that other owners hold.
    other_owners: Vec<OtherOwner>,
}

/// Walk once and collect the definitions and usages of each query of `asked`.
/// Every file is visited and counted, so the totals are exact. A file offers
/// the query's [`Best`] its definitions and its first `keep` matches in display
/// order. That loses none of the first `keep` of all: the order is total across
/// files, since it ends on path and line.
fn walk_scope(asked: &[Asked<'_>], place: Place<'_>, keep: usize) -> Result<Vec<Walked>, Error> {
    let scope = place.walk.scope;
    let files = place.visit(|| {
        |path: &Path, open: Open<'_>| {
            let scans = matches_in_file(path, open, asked)
                .into_iter()
                .map(|(place, scan)| {
                    let scan = scan.map(|mut found| {
                        let best = &asked[place].best;
                        best.ranking().sort(&mut found.matches);
                        let (matches, found) = FileFound::of(found, path, scope, keep);
                        best.offer(matches);
                        found
                    });
                    (place, scan)
                });
            let scans: Vec<_> = scans.collect();
            (!scans.is_empty()).then_some(scans)
        }
    })?;

    let mut walked: Vec<Walked> = asked.iter().map(|_| Walked::default()).collect();
    for (path, scans) in files {
        for (place, scan) in scans {
            walked[place].add(&path, scan, asked[place].wanted.name);
        }
    }
    Ok(walked)
}

impl Walked {
    /// Takes in what the file at `path` holds of `name`.
    fn add(&mut self, path: &Path, scan: Result<FileFound, Skip>, name: &str) {
        match scan {
            Ok(found) => {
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
fn matches_in_file(
    path: &Path,
    open: Open<'_>,
    asked: &[Asked<'_>],
) -> Vec<(usize, Result<FileDefs, Skip>)> {
    let unread = || {
        for asked in asked {
            asked.note_holding(path);
        }
        Vec::new()
    };
    let mut file = match open() {
        Ok(Some(file)) => file,
        Ok(None) => return Vec::new(),
        Err(_) => return unread(),
    };
    // A file may define `name` without spelling the qualified text, so a
    // file skipped is named when it holds the bare name.
    let skipped = |file: &mut OpenFile, why| {
        for asked in asked {
            asked.note_holding(path);
        }
        let mut holds = |names: &[&str]| file.mentions(names);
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
        return skipped(&mut file, Skip::Minified);
    }

    // Skip oversized files — avoid tree-sitter parsing multi-MB minified
    // bundles.
    let bytes = match read_open_whole(path, &mut file) {
        Ok(Whole::Read(bytes)) => bytes,
        Ok(Whole::TooLarge) => return skipped(&mut file, Skip::TooLarge),
        Err(_) => return unread(),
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
    for (_, asked) in &held {
        asked.note_holding(path);
    }

    // A binary file has no definitions and no usages, by the rule every
    // read uses.
    let Some(text) = tilth_core::program::source::into_text(bytes) else {
        return Vec::new();
    };
    let content = tilth_core::program::source::strip_bom(&text);

    // Catch unmarked minified bundles that slipped past the filename check.
    if file.len() >= tilth_core::program::detection::MINIFIED_CHECK_THRESHOLD
        && tilth_core::program::detection::is_minified_by_content(content.as_bytes())
    {
        return skipped(&mut file, Skip::Minified);
    }

    let (file_lines, mtime) = file_metadata(&file);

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
