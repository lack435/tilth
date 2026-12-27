//! A text with its language and its tree: the one door to a parse of code.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::OnceLock;

use crate::lang::macros::{Misread, blank, member_classes};
use crate::lang::outline_language;
use crate::lang::table::spec;
use crate::lines::LineRange;
use crate::parser::{tree, tree_as_written, unread_sides};
use crate::types::Lang;

/// A text and its syntax tree. The tree is always of this text: the fields
/// are private and [`Parsed::new`] is the way to make one.
#[derive(Debug)]
pub struct Parsed {
    text: String,
    lang: Lang,
    tree: tree_sitter::Tree,
    misread: Vec<Misread>,
    macros: Vec<Range<usize>>,
    member_classes: OnceLock<Option<tree_sitter::Tree>>,
}

impl Parsed {
    /// `text` parsed with `lang`'s grammar. `None` for a language with no
    /// grammar, for a text whose parse passes its bound of work, and for one
    /// nested more than 1,000 levels deep. Where merge conflicts keep the
    /// grammar from reading the text as it stands, it is parsed without their
    /// markers. The grammar is given spaces for the macros of C and C++ that
    /// it misreads, so no node holds their names, and a declaration for one
    /// that declares a name.
    #[must_use]
    pub fn new(text: String, lang: Lang) -> Option<Self> {
        Self::read(text, lang, tree)
    }

    /// As [`Self::new`], but with the markers of merge conflicts in the text,
    /// for a check of what the grammar cannot read.
    #[doc(hidden)]
    #[must_use]
    pub fn as_written(text: String, lang: Lang) -> Option<Self> {
        Self::read(text, lang, tree_as_written)
    }

    fn read(
        text: String,
        lang: Lang,
        parse: fn(&tree_sitter::Language, &str) -> Option<tree_sitter::Tree>,
    ) -> Option<Self> {
        let grammar = outline_language(lang)?;
        let misread = spec(lang).macros.map_or_else(Vec::new, |find| find(&text));
        let tree = parse(&grammar, &without(&text, &misread))?;
        #[cfg(any(test, feature = "test-fixtures"))]
        parses::count(&text);
        Some(Self {
            text,
            lang,
            tree,
            macros: misread.iter().map(|found| found.at.clone()).collect(),
            misread,
            member_classes: OnceLock::new(),
        })
    }

    /// The text the tree was parsed from.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The language whose grammar parsed the text.
    #[must_use]
    pub fn lang(&self) -> Lang {
        self.lang
    }

    /// The bytes of the macros that the tree does not hold as they are
    /// written, in order.
    #[doc(hidden)]
    #[must_use]
    pub fn macros(&self) -> &[Range<usize>] {
        &self.macros
    }

    /// The text parsed with the side of each merge conflict that this parse
    /// left out in place of the one it read, and the lines of those sides.
    /// `None` where it left no side out.
    #[must_use]
    pub fn unread_sides(&self) -> Option<(Self, Vec<LineRange>)> {
        let grammar = outline_language(self.lang)?;
        let (tree, lines) =
            unread_sides(&grammar, &without(&self.text, &self.misread), &self.tree)?;
        let other = Self {
            text: self.text.clone(),
            lang: self.lang,
            tree,
            misread: self.misread.clone(),
            macros: self.macros.clone(),
            member_classes: OnceLock::new(),
        };
        Some((other, lines))
    }

    /// The lines of the text, by the rows of the tree. A line the parse left
    /// out, as [`tree`] does a conflict's markers, is empty.
    pub(crate) fn lines(&self) -> Vec<&str> {
        let ranges = self.tree.included_ranges();
        let is_read = |row| {
            let at = ranges.partition_point(|range| range.end_point.row <= row);
            ranges.get(at).is_some_and(|r| r.start_point.row <= row)
        };
        let lines = self.text.lines().enumerate();
        lines
            .map(|(row, line)| if is_read(row) { line } else { "" })
            .collect()
    }

    /// The root of the tree, for the walks of this crate and the program.
    #[doc(hidden)]
    #[must_use]
    pub fn root(&self) -> tree_sitter::Node<'_> {
        self.tree.root_node()
    }

    /// The root of a tree of the class names that the other leaves out: `Till`
    /// in the `int Till::* coin;` of a class. Its nodes stand where the text
    /// has the names.
    pub(crate) fn member_classes(&self) -> Option<tree_sitter::Node<'_>> {
        let read = || {
            let classes = member_classes(&self.text, &self.misread)?;
            tree(&outline_language(self.lang)?, &classes)
        };
        let classes = self.member_classes.get_or_init(read).as_ref();
        classes.map(tree_sitter::Tree::root_node)
    }

    /// The node of `part`, a slice of its text.
    pub(crate) fn node_of(&self, part: &str) -> Option<tree_sitter::Node<'_>> {
        let start = part.as_ptr() as usize - self.text.as_ptr() as usize;
        let end = start + part.len();
        self.root().descendant_for_byte_range(start, end)
    }
}

/// `text` as the parser is given it.
fn without<'t>(text: &'t str, macros: &[Misread]) -> Cow<'t, str> {
    if macros.is_empty() {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(blank(text, macros))
    }
}

/// How many times [`Parsed::new`] parsed each text, for tests that hold an
/// answer to one parse of a file. Tests run in parallel and a search walks
/// on several threads, so the count is kept per text: each test's text is
/// its own.
#[cfg(any(test, feature = "test-fixtures"))]
pub(crate) mod parses {
    use std::collections::BTreeMap;
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    use std::sync::{Mutex, PoisonError};

    static COUNTS: Mutex<BTreeMap<u64, usize>> = Mutex::new(BTreeMap::new());

    fn key(text: &str) -> u64 {
        BuildHasherDefault::<DefaultHasher>::default().hash_one(text)
    }

    pub(super) fn count(text: &str) {
        let mut counts = COUNTS.lock().unwrap_or_else(PoisonError::into_inner);
        *counts.entry(key(text)).or_default() += 1;
    }

    /// The parses of `text` so far in this process.
    #[must_use]
    pub fn of(text: &str) -> usize {
        let counts = COUNTS.lock().unwrap_or_else(PoisonError::into_inner);
        counts.get(&key(text)).copied().unwrap_or(0)
    }
}

/// `text` parsed with `lang`'s grammar, for tests.
#[cfg(test)]
pub(crate) fn parse(text: &str, lang: Lang) -> Parsed {
    Parsed::new(text.to_owned(), lang).expect("the language has a grammar")
}
