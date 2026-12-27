//! The macros of C and C++ that their grammars misread: Unreal's annotations,
//! what exports a type or a function, and what declares a name; and beside
//! them the conditionals in the head of a type, and the class of a pointer to
//! a member.
//!
//! A grammar reads the `CORE_API` of `class CORE_API Till : public Box {` as
//! the name of the class, and an error in place of the rest. How far such an
//! error reaches depends on the code after it, so nothing can be repaired in
//! the tree. The parser is given spaces for these macros instead, and a
//! declaration of the name for a macro that declares one.

use std::ops::Range;

/// Unreal's annotations that start a declaration, or stand for one.
const STATEMENTS: &[&str] = &[
    "GENERATED_BODY",
    "GENERATED_IINTERFACE_BODY",
    "GENERATED_UCLASS_BODY",
    "GENERATED_UINTERFACE_BODY",
    "GENERATED_USTRUCT_BODY",
    "UCLASS",
    "UDELEGATE",
    "UENUM",
    "UFUNCTION",
    "UINTERFACE",
    "UPROPERTY",
    "USTRUCT",
];

/// Its annotations that can also stand inside a declaration.
const INSIDE: &[&str] = &[
    "UE_DEPRECATED",
    "UE_DEPRECATED_FORGAME",
    "UE_EXPERIMENTAL",
    "UMETA",
    "UPARAM",
];

/// What the parser is given for the name of a macro that declares a type, one
/// that says what it returns, a class whose members stand elsewhere, and a
/// variable. What a type is called with stays: `typedef void FShut(int32);`.
const TYPE: &str = "typedef void";
const RETURNING: &str = "typedef";
const CLASS: &str = "typedef int";
const VARIABLE: &str = "int";

/// The macros of Unreal that declare a name: what for, and which argument it
/// is. No macro is shorter than what stands for it. Code that defines one of
/// these names itself is taken to mean the same by it.
const NAMING: &[(&str, &str, usize)] = &[
    ("BEGIN_DEFINE_SPEC", CLASS, 0),
    ("DECLARE_STATS_GROUP", VARIABLE, 1),
    ("DECLARE_STATS_GROUP_MAYBE_COMPILED_OUT", VARIABLE, 1),
    ("DECLARE_STATS_GROUP_SORTBYNAME", VARIABLE, 1),
    ("DECLARE_STATS_GROUP_VERBOSE", VARIABLE, 1),
    ("DEFINE_SPEC", CLASS, 0),
    ("DEFINE_STAT", VARIABLE, 0),
    ("IMPLEMENT_BDD_AUTOMATION_TEST", CLASS, 0),
    ("IMPLEMENT_COMPLEX_AUTOMATION_TEST", CLASS, 0),
    ("IMPLEMENT_CUSTOM_COMPLEX_AUTOMATION_TEST", CLASS, 0),
    ("IMPLEMENT_CUSTOM_SIMPLE_AUTOMATION_TEST", CLASS, 0),
    ("IMPLEMENT_NETWORKED_AUTOMATION_TEST", CLASS, 0),
    ("IMPLEMENT_SIMPLE_AUTOMATION_TEST", CLASS, 0),
    ("DECLARE_LOG_CATEGORY_EXTERN", VARIABLE, 0),
    ("DECLARE_LOG_CATEGORY_CLASS", VARIABLE, 0),
    ("DEFINE_GAME_DELEGATE", VARIABLE, 0),
    ("DEFINE_GAME_DELEGATE_TYPED", VARIABLE, 0),
    ("DEFINE_LOG_CATEGORY", VARIABLE, 0),
    ("DEFINE_LOG_CATEGORY_STATIC", VARIABLE, 0),
    ("DEFINE_LOG_CATEGORY_CLASS", VARIABLE, 1),
    ("UE_DECLARE_GAMEPLAY_TAG_EXTERN", VARIABLE, 0),
    ("UE_DEFINE_GAMEPLAY_TAG", VARIABLE, 0),
    ("UE_DEFINE_GAMEPLAY_TAG_COMMENT", VARIABLE, 0),
    ("UE_DEFINE_GAMEPLAY_TAG_STATIC", VARIABLE, 0),
];

/// Those that declare a type, and which argument its name is. What it calls
/// follows: `DECLARE_DELEGATE_RetVal_TwoParams`, and a type returned comes
/// before the name.
const DELEGATES: &[(&str, usize)] = &[
    ("DECLARE_DELEGATE", 0),
    ("DECLARE_DERIVED_EVENT", 2),
    ("DECLARE_DYNAMIC_DELEGATE", 0),
    ("DECLARE_DYNAMIC_MULTICAST_DELEGATE", 0),
    ("DECLARE_DYNAMIC_MULTICAST_SPARSE_DELEGATE", 0),
    ("DECLARE_EVENT", 1),
    ("DECLARE_MULTICAST_DELEGATE", 0),
    ("DECLARE_TS_MULTICAST_DELEGATE", 0),
];

/// Those that declare a stat, as their second argument. Each has a form for a
/// header too, which ends in `_EXTERN`.
const STATS: &[&str] = &[
    "DECLARE_CYCLE_STAT",
    "DECLARE_CYCLE_STAT_WITH_FLAGS",
    "DECLARE_DWORD_ACCUMULATOR_STAT",
    "DECLARE_DWORD_COUNTER_STAT",
    "DECLARE_FLOAT_ACCUMULATOR_STAT",
    "DECLARE_FLOAT_COUNTER_STAT",
    "DECLARE_FNAME_STAT",
    "DECLARE_LLM_MEMORY_STAT",
    "DECLARE_MEMORY_STAT",
    "DECLARE_MEMORY_STAT_POOL",
    "DECLARE_PTR_STAT",
];

/// No look ahead passes one of these, so none reads what the next one from
/// such a word does.
pub(crate) const TYPE_WORDS: &[&str] = &["class", "struct", "union", "enum"];

/// What starts a declaration and cannot follow the type of one. So a macro on
/// the line above is a statement: `END_INCLUDES` above `class Till {`.
const DECLARES: &[&str] = &[
    "bool",
    "char",
    "class",
    "double",
    "enum",
    "extern",
    "float",
    "friend",
    "int",
    "namespace",
    "private",
    "protected",
    "public",
    "static",
    "struct",
    "template",
    "typedef",
    "union",
    "using",
    "virtual",
    "void",
];

/// What can stand before a macro that declares a name, beside what exports it:
/// `static UE_DEFINE_GAMEPLAY_TAG(TAG_Till, "Till");`.
const SPECIFIERS: &[&str] = &["extern", "inline", "static"];

/// How many of them do. No code has more, and each look has an end.
const MOST_SPECIFIERS: usize = 4;

/// What no name goes on from: `int ::Till::*` is no `int::Till`.
const NO_SCOPES: &[&str] = &[
    "auto",
    "bool",
    "char",
    "char16_t",
    "char32_t",
    "char8_t",
    "const",
    "constexpr",
    "double",
    "extern",
    "float",
    "inline",
    "int",
    "long",
    "mutable",
    "short",
    "signed",
    "static",
    "typedef",
    "unsigned",
    "void",
    "volatile",
    "wchar_t",
];

/// What can stand behind the parameters of a function.
const AFTER_PARAMETERS: &[&str] = &[
    "const", "final", "noexcept", "override", "requires", "throw", "try", "volatile",
];

/// What a parenthesis can follow at the start of a declaration, and that names
/// no function.
const NO_FUNCTIONS: &[&str] = &[
    "__attribute__",
    "__declspec",
    "alignas",
    "asm",
    "decltype",
    "explicit",
    "static_assert",
];

/// Whether `word` names what a module of Unreal exports by: `CORE_API`.
pub(crate) fn is_export(word: &str) -> bool {
    word.len() > "_API".len() && word.ends_with("_API") && is_macro_shaped(word)
}

/// Upper case is the one sign of a macro: `struct FVector ALIGN16 at{0, 0};`
/// has the shape of a type behind an export macro.
pub(crate) fn is_macro_shaped(word: &str) -> bool {
    let mut bytes = word.bytes();
    word.contains(|c: char| c.is_ascii_uppercase())
        && bytes.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

/// Whether `word` looks like a macro that stands for a statement. `BOOL` is as
/// a rule a type.
fn is_statement_shaped(word: &str) -> bool {
    is_macro_shaped(word) && word.contains('_')
}

/// Whether `gap`, from the end of a word to the next, has an empty line or a
/// directive.
fn is_apart(gap: &str) -> bool {
    let mut lines = gap.split('\n').skip(1).map(str::trim).peekable();
    std::iter::from_fn(|| lines.next().filter(|_| lines.peek().is_some()))
        .any(|line| line.is_empty() || line.starts_with('#'))
}

/// Whether `word` is an annotation of Unreal: `UPROPERTY`.
fn is_annotation(word: &str) -> bool {
    word.starts_with(['U', 'G']) && (STATEMENTS.contains(&word) || INSIDE.contains(&word))
}

/// Whether an annotation of Unreal stands in `text`, and not a function of the
/// code's own with the name of one.
pub(crate) fn is_annotated(text: &str) -> bool {
    let mut macros = misread(text).into_iter();
    macros.any(|found| {
        let name = text[found.at].split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
        name.into_iter().next().is_some_and(is_annotation)
    })
}

/// What the parser is given for macro `word` if it declares a name, and which
/// argument that is.
fn naming(word: &str) -> Option<(&'static str, usize)> {
    if !word.starts_with(['B', 'D', 'I', 'U']) {
        return None;
    }
    if let Some((_, kind, nth)) = NAMING.iter().find(|(name, ..)| *name == word) {
        return Some((kind, *nth));
    }
    if STATS.contains(&word.strip_suffix("_EXTERN").unwrap_or(word)) {
        return Some((VARIABLE, 1));
    }
    DELEGATES.iter().find_map(|(name, nth)| {
        let calls = word.strip_prefix(name)?;
        let returns = calls.strip_prefix("_RetVal").filter(|_| *nth == 0);
        let calls = returns.unwrap_or(calls);
        let takes = calls.ends_with("Param") || calls.ends_with("Params");
        let reads = if returns.is_some() { RETURNING } else { TYPE };
        (calls.is_empty() || calls.starts_with('_') && takes)
            .then_some((reads, nth + usize::from(returns.is_some())))
    })
}

/// A part of a text that the grammar misreads.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Misread {
    pub at: Range<usize>,
    /// What the parser is given at its start, with spaces for the rest.
    pub reads: &'static str,
}

impl Misread {
    const fn blank(at: Range<usize>) -> Self {
        Self { at, reads: "" }
    }
}

/// Each macro in `text` that the grammar misreads, with its arguments, and
/// each conditional in the head of a type, in order. None is in a comment or a
/// string. One that declares a name is some parts around the name. The class of
/// a pointer to a member is one too: the grammar reads the `int Till::* coin;`
/// of a class as a bit-field `Till`.
pub(crate) fn misread(text: &str) -> Vec<Misread> {
    let mut found = Vec::new();
    let mut scanner = Scanner { text, at: 0 };
    let mut before: Option<Token> = None;
    let mut scopes = Scopes::default();
    let mut path = Path::default();
    // How far the looks ahead for a statement went that found none.
    let mut looked = 0;
    // Where the head of a type ends of which all parts were found.
    let mut head_end = 0;
    loop {
        let from = scanner.at;
        let Some(token) = scanner.next() else {
            break;
        };
        let mut last = Some(token);
        scopes.pass(before, token);
        let member_class = path.pass(from, text, token);
        if token.start < head_end {
            before = last;
            continue;
        }
        if let Kind::Word(word) = token.kind {
            if scopes.holds_declarations() && scanner.specifies(before, token) {
                found.push(Misread::blank(token.start..token.end));
                // What stands before it stands before the macro.
                last = before;
            } else if TYPE_WORDS.contains(&word) {
                let macros = scanner.head_macros(word);
                // `auto run() -> struct Till requires A<T> {`
                let is_returned = before.is_some_and(|before| {
                    before.kind == Kind::Sign(b'>') && text[..before.start].ends_with('-')
                });
                let conditionals = if is_returned {
                    None
                } else {
                    scanner.head_conditionals()
                };
                if let Some((conditionals, end)) = conditionals {
                    // A side left out goes whole, with its macros.
                    let mut head = macros.unwrap_or_default();
                    head.retain(|at| {
                        let holds =
                            |side: &Range<usize>| side.start <= at.start && at.end <= side.end;
                        !conditionals.iter().any(holds)
                    });
                    head.extend(conditionals);
                    head.sort_unstable_by_key(|at| at.start);
                    found.extend(head.into_iter().map(Misread::blank));
                    head_end = end;
                } else if let Some(head) = macros {
                    scanner.at = head.last().map_or(scanner.at, |last| last.end);
                    found.extend(head.into_iter().map(Misread::blank));
                }
            } else if let Some((parts, end)) = naming(word)
                .filter(|_| scopes.holds_declarations())
                .and_then(|(reads, nth)| scanner.named(before, token, reads, nth))
            {
                found.extend(parts);
                scanner.at = end;
                last = Some(Token {
                    kind: Kind::Sign(b';'),
                    start: end,
                    end,
                });
            } else if is_annotation(word) {
                if let Some(end) = scanner.annotation_end(before, token, word) {
                    found.push(Misread::blank(token.start..end));
                    scanner.at = end;
                    // What stands before the macro stands before what follows.
                    last = before;
                }
            } else if is_export(word) && scanner.exports(before) {
                found.push(Misread::blank(token.start..token.end));
            } else if token.start >= looked && scopes.holds_declarations() && is_macro_shaped(word)
            {
                match scanner.statement_end(before, token, word, scopes.class()) {
                    Ok(end) => {
                        found.push(Misread::blank(token.start..end));
                        scanner.at = end;
                        last = before;
                    }
                    Err(end) => looked = end,
                }
            }
        } else if let Some(class) = member_class {
            // One in the arguments of a template goes with them.
            while found
                .last()
                .is_some_and(|last| last.at.start >= class.start)
            {
                found.pop();
            }
            if found.last().is_none_or(|last| last.at.end <= class.start) {
                found.push(Misread::blank(class));
            }
        }
        before = last;
    }
    found
}

/// `text` with nothing but the classes of the pointers to a member,
/// each a statement at its own offset, which [`blank`] leaves out: `Till;`.
/// `None` where `macros` holds none.
pub(crate) fn member_classes(text: &str, macros: &[Misread]) -> Option<String> {
    let ends = macros.iter().filter_map(|Misread { at, .. }| {
        let class = text[at.clone()].strip_suffix("::")?;
        Some(at.start..at.start + class.len())
    });
    let mut out = String::new();
    for class in ends {
        out.extend(text[out.len()..class.start].bytes().map(spaced));
        out.push_str(&text[class]);
        out.push(';');
    }
    (!out.is_empty()).then_some(out)
}

/// `text` with what each of `macros` reads as, and spaces for the rest of it.
/// Lines keep their ends, so that every byte after them keeps its offset, its
/// row and its column.
pub(crate) fn blank(text: &str, macros: &[Misread]) -> String {
    let mut out = String::with_capacity(text.len());
    for Misread { at, reads } in macros {
        out.push_str(&text[out.len()..at.start]);
        out.push_str(reads);
        let bytes = text[at.start + reads.len()..at.end].bytes();
        out.extend(bytes.map(spaced));
    }
    out.push_str(&text[out.len()..]);
    out
}

/// What stands for byte `b` of what is left out: a space, or its line's end.
fn spaced(b: u8) -> char {
    match b {
        b'\n' | b'\r' => char::from(b),
        _ => ' ',
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind<'t> {
    Word(&'t str),
    /// A number, a string or a character.
    Value,
    /// One byte of anything else.
    Sign(u8),
}

#[derive(Clone, Copy)]
struct Token<'t> {
    kind: Kind<'t>,
    start: usize,
    end: usize,
}

/// A line for the preprocessor: `#define TILL 1`.
struct Directive<'t> {
    word: &'t str,
    at: Range<usize>,
}

/// The name with its scopes that the tokens so far end in: `shop::Till<int>::`.
#[derive(Default)]
struct Path {
    /// Where it starts, and which part of it came last.
    start: usize,
    part: Part,
    /// Whether it has more than the `::` it starts with.
    is_named: bool,
    /// The brackets around it. That of a template's arguments has the start
    /// of the name in front of it.
    open: Vec<Bracket>,
    /// How far the tokens so far go.
    end: usize,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Part {
    #[default]
    None,
    Name,
    /// The `::` behind a name, or in front of the first.
    Scope,
}

#[derive(Clone, Copy)]
enum Bracket {
    /// `<`
    Angle(Option<usize>),
    /// `(` or `[`
    Other,
}

impl Path {
    /// Goes on by `token` of `text`, read from `from`. The bytes of the
    /// class if it is the `*` of a pointer to a member: `shop::Till<int>::`.
    fn pass(&mut self, from: usize, text: &str, token: Token) -> Option<Range<usize>> {
        // What was skipped was a macro.
        if from != self.end {
            self.part = Part::None;
        }
        let class = self.start..std::mem::replace(&mut self.end, token.end);
        let was = std::mem::take(&mut self.part);
        // The bytes beside it.
        let bytes = text.as_bytes();
        let front = bytes[..token.start].last().copied().unwrap_or_default();
        let behind = bytes.get(token.end).copied().unwrap_or_default();
        match token.kind {
            // `Till::template Drawer<int>::*`
            Kind::Word("template") if was == Part::Scope => self.part = was,
            Kind::Word(word) => {
                if was != Part::Scope {
                    self.start = token.start;
                }
                self.is_named = true;
                if !NO_SCOPES.contains(&word) && !is_export(word) {
                    self.part = Part::Name;
                }
            }
            Kind::Sign(b':') => {
                if behind == b':' {
                    // The second one tells.
                    self.part = was;
                } else if front == b':' {
                    if was != Part::Name {
                        self.start = token.start - 1;
                        self.is_named = false;
                    }
                    self.part = Part::Scope;
                }
            }
            // `Till<A << 2>`, `Till<A >= 2>`: an operator is no bracket.
            Kind::Sign(b'<') if front == b'<' || matches!(behind, b'<' | b'=') => {}
            Kind::Sign(b'>') if matches!(front, b'-' | b'=') || behind == b'=' => {}
            Kind::Sign(b'<') => {
                // `Till<A < B>`: spaces tell a comparison in the arguments.
                let is_spaced = front.is_ascii_whitespace() && behind.is_ascii_whitespace();
                if !(is_spaced && matches!(self.open.last(), Some(Bracket::Angle(_)))) {
                    let name = (was == Part::Name).then_some(self.start);
                    self.open.push(Bracket::Angle(name));
                }
            }
            Kind::Sign(b'>') => {
                if let Some(Bracket::Angle(name)) = self.open.last() {
                    if let Some(start) = *name {
                        (self.start, self.part, self.is_named) = (start, Part::Name, true);
                    }
                    self.open.pop();
                }
            }
            Kind::Sign(b'(' | b'[') => self.open.push(Bracket::Other),
            // `(1 < 2)`: no arguments started there.
            Kind::Sign(b')' | b']') => while matches!(self.open.pop(), Some(Bracket::Angle(_))) {},
            Kind::Sign(b';' | b'{' | b'}') => self.open.clear(),
            Kind::Sign(b'*') if was == Part::Scope && self.is_named => return Some(class),
            _ => {}
        }
        None
    }
}

/// The braces around a token.
#[derive(Default)]
struct Scopes<'t> {
    open: Vec<Scope<'t>>,
    /// That of the next brace to open.
    next: Scope<'t>,
    /// Whether the words that come name the class of the next brace.
    names: bool,
}

#[derive(Clone, Copy, Default)]
struct Scope<'t> {
    /// Whether the brace holds declarations: that of a class or a namespace
    /// does, and that of an enum or a function does not.
    declares: bool,
    class: Option<&'t str>,
}

impl<'t> Scopes<'t> {
    fn pass(&mut self, before: Option<Token>, token: Token<'t>) {
        let follows = |kind| before.is_some_and(|before| before.kind == kind);
        match token.kind {
            Kind::Word(word @ ("class" | "struct" | "union" | "namespace")) => {
                self.names = word != "namespace" && !follows(Kind::Word("enum"));
                self.next = Scope {
                    declares: !follows(Kind::Word("enum")),
                    class: None,
                };
            }
            // `extern "C" {`
            Kind::Word("extern") => self.next.declares = true,
            Kind::Word("final" | "sealed" | "abstract") => {}
            Kind::Word("enum") | Kind::Sign(b';' | b'(' | b'=') => self.end(),
            Kind::Word(word) if self.names => self.next.class = Some(word),
            // The name goes on behind the second sign of `Till::Drawer`.
            Kind::Sign(b':') => {
                let is_second = before.is_some_and(|before| before.end == token.start);
                self.names = self.next.class.is_some() && is_second && follows(Kind::Sign(b':'));
            }
            Kind::Sign(b'<') => self.names = false,
            Kind::Sign(b'{') => {
                self.open.push(self.next);
                self.end();
            }
            Kind::Sign(b'}') => {
                self.open.pop();
                self.end();
            }
            _ => {}
        }
    }

    fn end(&mut self) {
        self.next = Scope::default();
        self.names = false;
    }

    fn holds_declarations(&self) -> bool {
        self.open.last().is_none_or(|scope| scope.declares)
    }

    /// The name of the class whose members come.
    fn class(&self) -> Option<&'t str> {
        self.open.last().and_then(|scope| scope.class)
    }
}

/// The tokens of `text` from `at`, without comments and directives.
#[derive(Clone, Copy)]
struct Scanner<'t> {
    text: &'t str,
    at: usize,
}

const fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || !b.is_ascii()
}

impl<'t> Scanner<'t> {
    fn next(&mut self) -> Option<Token<'t>> {
        let from = self.at;
        let token = self.read();
        work::add(self.at - from);
        token
    }

    fn read(&mut self) -> Option<Token<'t>> {
        let bytes = self.text.as_bytes();
        loop {
            let start = self.at;
            let kind = match *bytes.get(start)? {
                b'/' if self.skip_comment() => continue,
                b'#' => {
                    self.skip_directive();
                    continue;
                }
                // A backslash here joins two lines.
                b'\\' => {
                    self.at += 1;
                    continue;
                }
                b if b.is_ascii_whitespace() => {
                    self.at += 1;
                    continue;
                }
                quote @ (b'"' | b'\'') => {
                    self.skip_quoted(quote);
                    Kind::Value
                }
                b if b.is_ascii_digit() => {
                    self.skip_number();
                    Kind::Value
                }
                b if is_word_byte(b) => {
                    self.skip_word();
                    let word = &self.text[start..self.at];
                    let is_raw = matches!(word, "R" | "LR" | "uR" | "UR" | "u8R");
                    if is_raw && bytes.get(self.at) == Some(&b'"') {
                        self.skip_raw_string();
                        Kind::Value
                    } else {
                        Kind::Word(word)
                    }
                }
                sign => {
                    self.at += 1;
                    Kind::Sign(sign)
                }
            };
            let end = self.at;
            return Some(Token { kind, start, end });
        }
    }

    fn byte(&self, ahead: usize) -> Option<u8> {
        self.text.as_bytes().get(self.at + ahead).copied()
    }

    fn skip_word(&mut self) {
        while self.byte(0).is_some_and(is_word_byte) {
            self.at += 1;
        }
    }

    /// The `'` of `1'000` opens no character.
    fn skip_number(&mut self) {
        while self.byte(0).is_some_and(is_word_byte)
            || (self.byte(0) == Some(b'\'') && self.byte(1).is_some_and(is_word_byte))
        {
            self.at += 1;
        }
    }

    /// Skips the byte after a backslash with it, or the whole of a line's end.
    fn skip_escaped(&mut self) {
        let is_crlf = self.byte(1) == Some(b'\r') && self.byte(2) == Some(b'\n');
        self.at = self.text.len().min(self.at + if is_crlf { 3 } else { 2 });
    }

    /// Skips to the quote that closes the one here, or to the end of the line.
    fn skip_quoted(&mut self, quote: u8) {
        self.at += 1;
        while let Some(b) = self.byte(0) {
            match b {
                b'\\' => self.skip_escaped(),
                b'\n' => return,
                _ => {
                    self.at += 1;
                    if b == quote {
                        return;
                    }
                }
            }
        }
    }

    /// Skips `"mark(...)mark"`, from its quote.
    fn skip_raw_string(&mut self) {
        let rest = &self.text[self.at + 1..];
        // The longest mark the language takes has 16 bytes.
        let bracket = rest.bytes().take(17).position(|b| b == b'(');
        let Some(mark) = bracket.map(|bracket| &rest[..bracket]) else {
            return self.skip_quoted(b'"');
        };
        let close = format!("){mark}\"");
        let end = rest.find(&close).map(|end| end + close.len());
        self.at = end.map_or(self.text.len(), |end| self.at + 1 + end);
    }

    /// Skips the comment here, if there is one.
    fn skip_comment(&mut self) -> bool {
        match self.byte(1) {
            Some(b'*') => {
                let end = self.text[self.at + 2..].find("*/");
                self.at = end.map_or(self.text.len(), |end| self.at + 2 + end + 2);
            }
            Some(b'/') => {
                while let Some(b) = self.byte(0).filter(|b| *b != b'\n') {
                    if b == b'\\' {
                        self.skip_escaped();
                    } else {
                        self.at += 1;
                    }
                }
            }
            _ => return false,
        }
        true
    }

    /// Skips the lines of the directive here.
    fn skip_directive(&mut self) {
        while let Some(b) = self.byte(0).filter(|b| *b != b'\n') {
            match b {
                b'\\' => self.skip_escaped(),
                b'"' | b'\'' => self.skip_quoted(b),
                b'/' if self.skip_comment() => {}
                _ => self.at += 1,
            }
        }
    }

    /// The directives before `end`, where the next token starts.
    fn directives(mut self, end: usize) -> impl Iterator<Item = Directive<'t>> {
        work::add(end - self.at);
        std::iter::from_fn(move || {
            while self.at < end {
                let start = self.at;
                match self.byte(0)? {
                    b'/' if self.skip_comment() => {}
                    b'#' => {
                        self.skip_directive();
                        let line = self.text[start + 1..self.at].trim_start();
                        let end = line.find(|c: char| !c.is_ascii_alphabetic());
                        return Some(Directive {
                            word: &line[..end.unwrap_or(line.len())],
                            at: start..self.at,
                        });
                    }
                    _ => self.at += 1,
                }
            }
            None
        })
    }

    fn peek(&self) -> Option<Kind<'t>> {
        let mut ahead = *self;
        ahead.next().map(|token| token.kind)
    }

    /// Whether the lexer is past the start of a `::`.
    fn scopes(&self) -> bool {
        self.byte(0) == Some(b':')
    }

    /// Whether `token` starts the marker of a merge conflict.
    fn is_marker(&self, token: Token) -> bool {
        let line = &self.text.as_bytes()[token.start..];
        matches!(token.kind, Kind::Sign(b @ (b'<' | b'=' | b'>' | b'|'))
            if line.len() >= 7 && line[..7].iter().all(|other| *other == b))
    }

    /// Skips the parentheses that open next, with what is in them. `None`
    /// where none do, and where they do not close: a macro's arguments hold no
    /// `;` and no brace, and neither a type nor another of these macros. The
    /// marker of a merge conflict stays.
    fn skip_arguments(&mut self) -> Option<()> {
        let mut depth = 0_usize;
        while let Some(token) = self.next() {
            match token.kind {
                Kind::Sign(b'(') => depth += 1,
                _ if depth == 0 => return None,
                Kind::Sign(b')') if depth == 1 => return Some(()),
                Kind::Sign(b')') => depth -= 1,
                Kind::Sign(b';' | b'{' | b'}') => return None,
                Kind::Sign(_) if self.is_marker(token) => return None,
                Kind::Word(word) if TYPE_WORDS.contains(&word) || is_annotation(word) => {
                    return None;
                }
                _ => {}
            }
        }
        None
    }

    /// Skips to the end of the `[[...]]` whose first bracket was just read.
    fn skip_attributes(&mut self) -> Option<()> {
        let mut depth = 1_usize;
        while depth > 0 {
            match self.next()?.kind {
                Kind::Sign(b'[') => depth += 1,
                Kind::Sign(b']') => depth -= 1,
                Kind::Word(word) if TYPE_WORDS.contains(&word) => return None,
                _ => {}
            }
        }
        Some(())
    }

    /// Where the annotation `token`, which is `word`, ends: after its
    /// arguments. `None` where it is no annotation but a name of the code's
    /// own, defined or called.
    fn annotation_end(self, before: Option<Token>, token: Token, word: &str) -> Option<usize> {
        let mut after = self;
        after.skip_arguments()?;
        // `int UE_DEPRECATED(int a);` declares a function, and
        // `int old UE_DEPRECATED(5.1, "x");` a variable.
        let declares = || {
            let mut inside = self;
            inside.next();
            INSIDE.contains(&word)
                && after.peek() == Some(Kind::Sign(b';'))
                && inside.peek() != Some(Kind::Value)
        };
        let stands = before.is_none_or(|before| match before.kind {
            // `int UCLASS(int a);`. A macro without arguments may stand on
            // the line above.
            Kind::Word(_) => {
                INSIDE.contains(&word) || self.text[before.end..token.start].contains('\n')
            }
            Kind::Value => INSIDE.contains(&word),
            Kind::Sign(b'(') => word == "UPARAM",
            Kind::Sign(sign) => {
                matches!(sign, b';' | b'{' | b'}' | b':' | b')' | b'>' | b',' | b']')
            }
        });
        (stands && after.peek() != Some(Kind::Sign(b'{')) && !declares()).then_some(after.at)
    }

    /// Whether `token`, behind `before`, is a specifier of a macro that declares
    /// a name: the `static` or `CORE_API` in front of one.
    fn specifies(self, before: Option<Token>, token: Token) -> bool {
        let is_specifier = |word| SPECIFIERS.contains(&word) || is_export(word);
        let starts = before.is_none_or(|before| matches!(before.kind, Kind::Sign(_)));
        if !starts || !matches!(token.kind, Kind::Word(word) if is_specifier(word)) {
            return false;
        }
        let mut ahead = self;
        for _ in 0..MOST_SPECIFIERS {
            let Some(next) = ahead.next() else {
                return false;
            };
            let Kind::Word(word) = next.kind else {
                return false;
            };
            if let Some((reads, nth)) = naming(word) {
                return ahead.named(before, next, reads, nth).is_some();
            }
            if !is_specifier(word) {
                return false;
            }
        }
        false
    }

    /// The parts around the name that macro `token` declares as its argument
    /// `nth`, and where its statement ends. The parser reads `reads`, the name
    /// and a semicolon.
    fn named(
        mut self,
        before: Option<Token>,
        token: Token,
        reads: &'static str,
        nth: usize,
    ) -> Option<(Vec<Misread>, usize)> {
        let starts = before.is_none_or(|before| {
            matches!(before.kind, Kind::Sign(b';' | b'{' | b'}' | b':' | b')'))
        });
        if !starts || self.next()?.kind != Kind::Sign(b'(') {
            return None;
        }
        let open = self.at;
        // The one word that is argument `nth`, and the commas around it. The
        // types of the others are written as in a declaration: `class Till*`.
        // The preprocessor parts `TMap<int, int>` at its comma too.
        let (mut name, mut words) = (None, 0_usize);
        let (mut comma_before, mut comma_after) = (None, None);
        // A dynamic one is called with a type, a name, a type, a name: no comma
        // stands between the two in a declaration.
        let is_dynamic = self.text[token.start..token.end].contains("_DYNAMIC_");
        let mut commas_within = Vec::new();
        let (mut depth, mut argument) = (0_usize, 0_usize);
        loop {
            let token = self.next()?;
            match token.kind {
                Kind::Sign(b')') if depth == 0 => break,
                Kind::Sign(b',') if depth == 0 => {
                    argument += 1;
                    if argument == nth {
                        comma_before = Some(token);
                    } else if argument == nth + 1 {
                        comma_after = Some(token);
                    } else if is_dynamic && argument > nth && (argument - nth).is_multiple_of(2) {
                        commas_within.push(Misread::blank(token.start..token.end));
                    }
                    continue;
                }
                Kind::Sign(b'(') => depth += 1,
                Kind::Sign(b')') => depth -= 1,
                Kind::Sign(b';' | b'{' | b'}') => return None,
                Kind::Sign(_) if self.is_marker(token) => return None,
                Kind::Word(word) if is_annotation(word) || naming(word).is_some() => return None,
                _ => {}
            }
            if argument == nth {
                words += 1;
                name = Some(token);
            }
        }
        let end = self.at;
        let name = name.filter(|name| words == 1 && matches!(name.kind, Kind::Word(_)))?;
        let mut parts = Vec::new();
        let head = |end| Misread {
            at: token.start..end,
            reads,
        };
        match comma_before {
            // The type returned stands before the name as it does in code.
            Some(comma) if reads == RETURNING => {
                parts.push(head(open));
                parts.push(Misread::blank(comma.start..name.start));
            }
            _ => parts.push(head(name.start)),
        }
        let is_ended = self.peek() == Some(Kind::Sign(b';'));
        match comma_after {
            Some(comma) if is_ended && matches!(reads, TYPE | RETURNING) => {
                if name.end < comma.start {
                    parts.push(Misread::blank(name.end..comma.start));
                }
                parts.push(Misread {
                    at: comma.start..comma.end,
                    reads: "(",
                });
                parts.extend(commas_within);
            }
            _ if is_ended => parts.push(Misread::blank(name.end..end)),
            _ => {
                if name.end < end - 1 {
                    parts.push(Misread::blank(name.end..end - 1));
                }
                parts.push(Misread {
                    at: end - 1..end,
                    reads: ";",
                });
            }
        }
        Some((parts, end))
    }

    /// Where the statement ends that macro `token`, which is `word`, is without
    /// a semicolon, on lines of its own among declarations: `FIELD(int, a)`,
    /// `END_INCLUDES`. The grammar runs it into what follows. For any
    /// other word, how far this looked.
    fn statement_end(
        self,
        before: Option<Token>,
        token: Token,
        word: &str,
        class: Option<&str>,
    ) -> Result<usize, usize> {
        let starts = before.is_none_or(|before| {
            matches!(before.kind, Kind::Sign(b';' | b'{' | b'}' | b':'))
                && self.text[before.end..token.start].contains('\n')
        });
        if !starts {
            return Err(self.at);
        }
        let mut after = self;
        let takes_arguments = after.peek() == Some(Kind::Sign(b'('));
        if takes_arguments && after.skip_arguments().is_none() {
            return Err(after.at);
        }
        let end = after.at;
        let next = after.next();
        let gap = &self.text[end..next.map_or(self.text.len(), |next| next.start)];
        let is_statement = match next.map(|next| next.kind) {
            None | Some(Kind::Sign(b'}')) => true,
            Some(_) if !gap.contains('\n') => false,
            Some(Kind::Word(next)) if naming(next).is_some() => true,
            // `RESULT(int)` above `run();` is the type of what it returns.
            Some(Kind::Word(next)) if after.names_function(next, class) => false,
            // `OPEN(int a)` above `const {` is the head of a function.
            Some(Kind::Word(next)) if takes_arguments => !AFTER_PARAMETERS.contains(&next),
            // `COIN_TYPE` above `total;` is its type, unless it stands apart.
            Some(Kind::Word(next)) => {
                DECLARES.contains(&next) || is_statement_shaped(next) || is_apart(gap)
            }
            Some(Kind::Sign(b'~')) => true,
            Some(Kind::Sign(b'[')) => after.byte(0) == Some(b'['),
            Some(_) => false,
        };
        if is_statement && (takes_arguments || is_statement_shaped(word)) {
            Ok(end)
        } else {
            Err(after.at)
        }
    }

    /// Whether `name`, just read, is that of a function whose type stands
    /// before it, in `class` if any. A constructor and a conversion have none,
    /// and `ITEM(` is as a rule another macro.
    fn names_function<'a>(mut self, mut name: &'a str, mut class: Option<&'a str>) -> bool
    where
        't: 'a,
    {
        loop {
            let next = self.next().map(|token| token.kind);
            if name == "operator" {
                return matches!(
                    next,
                    Some(Kind::Sign(_) | Kind::Word("new" | "delete" | "co_await"))
                );
            }
            match next {
                Some(Kind::Sign(b'(')) => {
                    return class != Some(name)
                        && !is_macro_shaped(name)
                        && !NO_FUNCTIONS.contains(&name);
                }
                // `Till::run(`
                Some(Kind::Sign(b':')) if self.scopes() => {
                    self.at += 1;
                    let Some(Kind::Word(member)) = self.next().map(|token| token.kind) else {
                        return false;
                    };
                    class = Some(name);
                    name = member;
                }
                _ => return false,
            }
        }
    }

    /// Whether the export macro just read stands before a declaration, or in
    /// one. In `CORE_API till;` it is the type of `till`, and in `CORE_API
    /// open();` it may stand for one: the grammar reads that well.
    fn exports(mut self, before: Option<Token>) -> bool {
        let is_after_word = match before.map(|before| before.kind) {
            Some(Kind::Word(word)) if TYPE_WORDS.contains(&word) => return false,
            before => matches!(before, Some(Kind::Word(_))),
        };
        match self.next().map(|token| token.kind) {
            Some(Kind::Sign(b'~')) => true,
            Some(Kind::Sign(b'[')) => self.byte(0) == Some(b'['),
            Some(Kind::Word(_)) => match self.next().map(|token| token.kind) {
                Some(Kind::Sign(b':')) => self.scopes(),
                Some(Kind::Sign(b'(')) => is_after_word,
                Some(Kind::Sign(sign)) => !matches!(sign, b';' | b',' | b'=' | b'[' | b')' | b'{'),
                Some(Kind::Word(_)) => true,
                _ => false,
            },
            _ => false,
        }
    }

    /// The macros between `keyword`, just read, and the name of the type it
    /// declares. All of them look like macros, or none is one: `struct RECT
    /// bounds() {` and `struct RECT r{0, 0};` name a type to use it.
    fn head_macros(mut self, keyword: &str) -> Option<Vec<Range<usize>>> {
        let mut macros = Vec::new();
        let mut only_exports = true;
        let mut is_class = keyword == "class";
        if keyword == "enum" && matches!(self.peek(), Some(Kind::Word("class" | "struct"))) {
            is_class = self.next()?.kind == Kind::Word("class");
        }
        // The last word, which is a macro if another follows.
        let mut name: Option<Token> = None;
        let end = loop {
            let token = self.next()?;
            match token.kind {
                Kind::Word("final" | "sealed" | "abstract") if name.is_some() => break b'f',
                Kind::Word(word) if TYPE_WORDS.contains(&word) => return None,
                Kind::Word("alignas" | "__declspec" | "__attribute__") => self.skip_arguments()?,
                Kind::Word(_) => {
                    if let Some(Token { kind, start, end }) = name.replace(token) {
                        let Kind::Word(word) = kind else { return None };
                        if !is_macro_shaped(word) {
                            return None;
                        }
                        only_exports &= is_export(word) || is_annotation(word);
                        macros.push(start..end);
                    }
                    if self.peek() == Some(Kind::Sign(b'(')) {
                        self.skip_arguments()?;
                        name = Some(Token {
                            end: self.at,
                            ..token
                        });
                        // The name of a type takes none.
                        if !matches!(self.peek(), Some(Kind::Word(_) | Kind::Sign(b'['))) {
                            return None;
                        }
                    }
                }
                Kind::Sign(b'[') if self.byte(0) == Some(b'[') => {
                    self.skip_attributes()?;
                }
                // `struct CORE_API Till::Drawer {`
                Kind::Sign(b':') if self.scopes() => {
                    self.at += 1;
                    let Kind::Word(_) = self.next()?.kind else {
                        return None;
                    };
                }
                Kind::Sign(sign) => break sign,
                Kind::Value => return None,
            }
        };
        let Kind::Word(name) = name?.kind else {
            return None;
        };
        let defines = match end {
            _ if macros.is_empty() => false,
            b';' | b'<' | b':' | b'{' if only_exports => true,
            // `struct FOO PACKED {`
            _ if is_macro_shaped(name) => false,
            b'f' => true,
            b':' => self.has_body(),
            b'{' => self.is_body(is_class, keyword == "enum"),
            _ => false,
        };
        defines.then_some(macros)
    }

    /// The conditionals between the keyword just read and the brace of the
    /// type it defines, each `#if` with its first side left standing, and
    /// where that brace is. `None` where there are none, and where one also
    /// holds the brace.
    fn head_conditionals(mut self) -> Option<(Vec<Range<usize>>, usize)> {
        let mut found = Vec::new();
        // Of each open conditional, where the sides left out start.
        let mut open: Vec<Option<usize>> = Vec::new();
        let mut depth = 0_usize;
        let mut before = None;
        loop {
            let from = self.at;
            let token = self.next()?;
            let gap = Self { at: from, ..self };
            for Directive { word, at } in gap.directives(token.start) {
                let is_shown = open.iter().all(Option::is_none);
                match word {
                    "if" | "ifdef" | "ifndef" => {
                        open.push(None);
                        if is_shown {
                            found.push(at);
                        }
                    }
                    "elif" | "elifdef" | "elifndef" | "else" => {
                        open.last_mut()?.get_or_insert(at.start);
                    }
                    "endif" => {
                        let side = open.pop()?;
                        if open.iter().all(Option::is_none) {
                            found.push(side.unwrap_or(at.start)..at.end);
                        }
                    }
                    _ => {}
                }
            }
            match token.kind {
                Kind::Sign(b'{') => {
                    return (open.is_empty() && !found.is_empty()).then_some((found, token.start));
                }
                // `struct Till run() {`
                Kind::Sign(b'(')
                    if depth == 0
                        && !matches!(before, Some(Kind::Word(word))
                            if is_macro_shaped(word) || NO_FUNCTIONS.contains(&word)) =>
                {
                    return None;
                }
                Kind::Sign(b'(' | b'<') => depth += 1,
                // `template <class T>`, and the type of a parameter.
                Kind::Sign(b')' | b'>') => depth = depth.checked_sub(1)?,
                Kind::Sign(b';' | b'=' | b'}') => return None,
                Kind::Word(word) if TYPE_WORDS.contains(&word) => return None,
                _ => {}
            }
            before = Some(token.kind);
        }
    }

    /// Whether a `{` comes before the end of a declaration: `struct RECT r :
    /// 3;` is a bit-field.
    fn has_body(mut self) -> bool {
        while let Some(token) = self.next() {
            match token.kind {
                Kind::Sign(b'{') => return true,
                Kind::Sign(b';') => return false,
                Kind::Word(word) if TYPE_WORDS.contains(&word) => return false,
                _ => {}
            }
        }
        false
    }

    /// Whether the brace just read opens a type, and not the value of a
    /// variable.
    fn is_body(mut self, is_class: bool, is_enum: bool) -> bool {
        match self.next().map(|token| token.kind) {
            Some(Kind::Sign(b'}')) => is_class,
            Some(Kind::Sign(sign)) => matches!(sign, b'~' | b'[' | b':' | b';'),
            Some(Kind::Word(_)) => {
                is_enum || !matches!(self.peek(), Some(Kind::Sign(b',' | b'}' | b'.')))
            }
            _ => false,
        }
    }
}

/// How much the scans of a text read, which a test holds to its length.
pub(crate) mod work {
    #[cfg(test)]
    thread_local! {
        static DONE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[cfg(not(test))]
    pub(crate) const fn add(_: usize) {}

    #[cfg(test)]
    pub(crate) fn add(read: usize) {
        DONE.set(DONE.get() + read);
    }

    /// What `scan` reads.
    #[cfg(test)]
    pub(crate) fn of<T>(scan: impl FnOnce() -> T) -> usize {
        let before = DONE.get();
        scan();
        DONE.get() - before
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tree_sitter::Node;

    use crate::lang::definitions::Reader;
    use crate::lang::table::spec;
    use crate::outline::entries_of;
    use crate::parsed::parse;
    use crate::types::Lang;

    /// `text` as the parser is given it, which has every line where it was.
    fn masked(text: &str) -> String {
        let masked = blank(text, &misread(text));
        assert_eq!(masked.len(), text.len(), "{text:?}");
        for (was, is) in text.bytes().zip(masked.bytes()) {
            assert!(was == is || (is >= b' ' && !b"\r\n".contains(&was)));
        }
        masked
    }

    /// Each text, and the macros that are masked in it.
    #[test]
    fn a_macro_is_masked_with_its_arguments() {
        for (text, macros) in [
            // What exports a type.
            ("class CORE_API Till { };", &["CORE_API"][..]),
            ("class CORE_API Till;", &["CORE_API"]),
            ("friend class CORE_API Till;", &["CORE_API"]),
            ("struct CORE_API Till::Drawer { };", &["CORE_API"]),
            ("template <> struct CORE_API Till<Coin> { };", &["CORE_API"]),
            ("enum class CORE_API Side : uint8 { L };", &["CORE_API"]),
            ("class alignas(16) CORE_API Till { };", &["CORE_API"]),
            ("class [[nodiscard]] CORE_API Till { };", &["CORE_API"]),
            ("class DLLEXPORT Till : public Box { };", &["DLLEXPORT"]),
            ("class Q_EXPORT Till final { };", &["Q_EXPORT"]),
            ("struct EXPORT Till { int a; };", &["EXPORT"]),
            ("enum EXPORT Side { L, R };", &["EXPORT"]),
            (
                "class ALIGNAS(16) GONE(5, \")\") Till { };",
                &["ALIGNAS(16)", "GONE(5, \")\")"],
            ),
            (
                "class UE_DEPRECATED(5.0, \"x\") CORE_API Till;",
                &["UE_DEPRECATED(5.0, \"x\")", "CORE_API"],
            ),
            // And what exports a function or a variable.
            ("CORE_API void run(int a);", &["CORE_API"]),
            (
                "explicit CORE_API Till(int a); CORE_API ~Till();",
                &["CORE_API"; 2],
            ),
            ("CORE_API TArray<int> all();", &["CORE_API"]),
            ("CORE_API Till::Coin top();", &["CORE_API"]),
            ("UE_API [[nodiscard]] bool ok();", &["UE_API"]),
            ("extern CORE_API int count;", &["CORE_API"]),
            // Unreal's annotations, with a semicolon and without.
            (
                "UCLASS(meta = (Name = \"a ) b\"))\nclass Till { GENERATED_BODY(); };",
                &["UCLASS(meta = (Name = \"a ) b\"))", "GENERATED_BODY()"],
            ),
            (
                "struct S { UPROPERTY (A,\r\n  /* ) */ B)\r\n int a; };",
                &["UPROPERTY (A,\r\n  /* ) */ B)"],
            ),
            ("PUSH_WARNINGS\nUPROPERTY()\nint a;", &["UPROPERTY()"]),
            (
                "enum E { A UMETA(X), B = 1 UMETA(Y), C = (1) UMETA(Z) };",
                &["UMETA(X)", "UMETA(Y)", "UMETA(Z)"],
            ),
            (
                "void run(UPARAM(ref) int& a, UPARAM(ref) int& b);",
                &["UPARAM(ref)"; 2],
            ),
            (
                "struct S { int old UE_DEPRECATED(5.1, \"x\"); int a; };",
                &["UE_DEPRECATED(5.1, \"x\")"],
            ),
            ("static UPARAM(ref) const int& f();", &["UPARAM(ref)"]),
            (
                "using A UE_DEPRECATED(5, \"\") = B;",
                &["UE_DEPRECATED(5, \"\")"],
            ),
            ("template <class T> UFUNCTION() void f();", &["UFUNCTION()"]),
            // After what a scanner can lose its place in.
            ("int k = 1'000; CORE_API int f();", &["CORE_API"]),
            ("auto q = '\"'; CORE_API int f();", &["CORE_API"]),
            (
                "auto r = R\"x(\" )\" )x\"; CORE_API int f();",
                &["CORE_API"],
            ),
            ("#define A \"/*\"\nCORE_API int f();", &["CORE_API"]),
            ("#error don't\r\nCORE_API int f();", &["CORE_API"]),
            ("// größe\nCORE_API Größe f();", &["CORE_API"]),
        ] {
            let found: Vec<&str> = misread(text).into_iter().map(|m| &text[m.at]).collect();
            assert_eq!(found, macros, "{text:?}");
            let mut rest = masked(text);
            rest.retain(|c| !c.is_whitespace());
            let mut expected = text.to_owned();
            for one in macros {
                expected = expected.replacen(one, "", 1);
            }
            expected.retain(|c| !c.is_whitespace());
            assert_eq!(rest, expected, "{text:?}");
        }
    }

    /// A macro on lines of its own, without a semicolon, runs into what follows.
    #[test]
    fn a_macro_that_stands_for_a_statement_is_masked() {
        for (text, macros) in [
            (
                "class Till\n{\n\tDECLARE_TILL(Till, \"a)\", b::c<int>)\n\tint a;\n};",
                &["DECLARE_TILL(Till, \"a)\", b::c<int>)"][..],
            ),
            (
                "struct Till {\npublic:\n\tFIELD(int,\n\t\ta) // why\n\n\tFIELD(int, b)\n};",
                &["FIELD(int,\n\t\ta)", "FIELD(int, b)"],
            ),
            (
                "BEGIN_LIST(Till)\n\tITEM(int, a)\nEND_LIST()\nint b;",
                &["BEGIN_LIST(Till)", "ITEM(int, a)", "END_LIST()"],
            ),
            ("namespace shop {\nFIELD(a)\n~Till();\n}", &["FIELD(a)"]),
            (
                "extern \"C\" {\nFIELD(a)\n[[nodiscard]] int b();\n}",
                &["FIELD(a)"],
            ),
            (
                "OPEN_INCLUDES\n#include <a.h>\nSHUT_INCLUDES\n\nTill a;",
                &["OPEN_INCLUDES", "SHUT_INCLUDES"],
            ),
            (
                "class Till {\n\tBEGIN_MAP\n\t\tMAP_ITEM(\"a\", a);\n\tEND_MAP\n};",
                &["BEGIN_MAP", "END_MAP"],
            ),
            (
                "class Till {\n\tTILL_BODY\npublic:\n\tint a;\n};",
                &["TILL_BODY"],
            ),
            // No type stands before a constructor, a conversion and what is
            // no function.
            (
                "class Box::Till final : public Box {\n\tFIELD(a)\n\tTill();\n\tFIELD(b)\n\tTill(int c) { }\n\tFIELD(c)\n\t~Till();\n};",
                &["FIELD(a)", "FIELD(b)", "FIELD(c)"],
            ),
            (
                "template <> struct Till<int> : Box<Coin> {\n\tFIELD(a)\n\tTill();\n};",
                &["FIELD(a)"],
            ),
            (
                "class Till { class Coin { }; class Lid; Coin a;\n\tFIELD(a)\n\tTill(int b);\n};",
                &["FIELD(a)"],
            ),
            ("FIELD(a)\nTill::Till()\n{\n}", &["FIELD(a)"]),
            (
                "struct Till {\n\tFIELD(a)\n\toperator int();\n\tFIELD(b)\n\texplicit(true) Till(int a);\n};",
                &["FIELD(a)", "FIELD(b)"],
            ),
            // Code after a type is not in it.
            (
                "enum Side { L };\nvoid f() { }\nFIELD(a)\nint b;",
                &["FIELD(a)"],
            ),
        ] {
            for text in [text.to_owned(), text.replace('\n', "\r\n")] {
                let found: Vec<String> = misread(&text)
                    .into_iter()
                    .map(|found| text[found.at].replace('\r', ""))
                    .collect();
                assert_eq!(found, macros, "{text:?}");
                masked(&text);
            }
        }
    }

    #[test]
    fn a_macro_that_is_part_of_a_declaration_stays() {
        for text in [
            // It heads a function, or is its constructor.
            "TEST(Till, Open)\n{\n}",
            "struct TILL {\n\tTILL(int a)\n\t\t: b(a) { }\n\tTILL()\n\t\tnoexcept;\n};",
            "class Till {\n\tARGS(Till)\n\t\t: a(1)\n\t{ }\n};",
            // It is the type of what follows, or may be.
            "class Till : public Box {\n\tRESULT(int)\n\trun();\n\tRESULT(int)\n\tadd(int a) const;\n};",
            "class Till {\n\tRESULT(int)\n\trun() {\n\t}\n\tRESULT(bool)\n\toperator==(int a);\n};",
            "class Till {\n\tRESULT(int)\n\toperator co_await() const;\n};",
            "RESULT(int)\nrun(int a);\nRESULT(int)\nTill::run(int a)\n{\n}",
            "class Till { struct Coin { }; RESULT(int)\nCoin(int a); };",
            "END_ITEMS\n\nrun(int a);",
            "COIN_TYPE\nrun(int a) { }",
            "COIN_TYPE\n// why\nTill::run() { }",
            "BOOL\n\nrun();",
            "class Till {\n\tCOIN_TYPE\n\trun();\n};",
            // With a semicolon, or more on its line, the grammar reads it.
            "FIELD(a);\nint b;",
            "FIELD(a) int b;",
            "int a FIELD(b)\nint c;",
            // An enumerator, a value and a call.
            "enum class Side : int {\n\tFAR_LEFT\n};",
            "enum Side {\n\tSIDE(LEFT)\n\tFAR_RIGHT\n};",
            "int a[] = {\n\tFIELD(a)\n};",
            "void f() {\n\tCHECK(a)\n\tg();\n}",
            "struct Till make() {\n\tCHECK(a)\n\tg();\n}",
            "namespace shop {\nvoid f() {\n\tif (a) {\n\t\tCHECK(a)\n\t}\n\tCHECK(b)\n}\n}",
            // It does not close.
            "FIELD(a\nint b;",
        ] {
            assert_eq!(masked(text), text);
        }
    }

    #[test]
    fn what_is_no_macro_of_these_stays() {
        for text in [
            // Names of the code's own.
            "int CORE_API(int a) { return CORE_API(1); }",
            "int CORE_API = 1; int b = CORE_API;",
            "enum { CORE_API, OTHER_API };",
            "class CORE_API { }; class OTHER_API; class LAST_API : Box { };",
            "class CORE_API final { };",
            "CORE_API a; CORE_API b = 1; void f(CORE_API c, CORE_API d);",
            "CORE_API *a; _API b(); CORE_API open(); IMPORT\nCORE_API* shut();",
            "void UCLASS() { }",
            "int UFUNCTION(int a); int b = UFUNCTION(1); g(UFUNCTION(1));",
            "int UMETA; int UPROPERTY[2];",
            "int UE_DEPRECATED(int value); int UMETA(); Box<int> UPARAM(int a);",
            "int UE_DEPRECATED(int value) { return UMETA(value); }",
            // A type that is only used, however it is spelled.
            "struct RECT bounds() { return r; }",
            "struct RECT r{0, 0}; struct RECT s{}; struct RECT t{a, b};",
            "struct { struct RECT r : 3; };",
            "struct CORE_API bounds() { }",
            "struct RECT r; struct RECT *p = 0; struct FVector ALIGN16 v{0, 0};",
            "struct FOO PACKED { int a; };",
            "template <class T, class U> struct Till { };",
            // Comments, strings and directives.
            "// class CORE_API Till { }; \\\r\nclass CORE_API Till { };",
            "/* UPROPERTY() */ int a;",
            "auto a = \"UPROPERTY()\"; auto b = \"\\\" CORE_API int f();\";",
            "auto a = R\"(\" UPROPERTY() CORE_API int f();)\";",
            "auto a = u8R\"x()\" UPROPERTY() )x\";",
            "#define OPEN(n) class CORE_API n { \\\r\n  UPROPERTY() CORE_API int f(); \\\n CORE_API int g();",
            "#define A /* \nUPROPERTY() */ 1\n",
            "#if CORE_API\n#endif",
            // Parentheses that do not close.
            "UPROPERTY(A\nint a;\nvoid f();\nint b);",
            "UPROPERTY(A\nvoid f() { })",
            "UFUNCTION(\n<<<<<<< ours\nA)\nint a;",
            "class ALIGN(16 Till { };",
            "UCLASS(\"a)\n",
            "auto a = R\"x( CORE_API int f();",
        ] {
            assert_eq!(masked(text), text);
        }
        let nested = "UPROPERTY(A\nUPROPERTY(B)\nint a;";
        assert_eq!(masked(nested), "UPROPERTY(A\n            \nint a;");
    }

    /// What stands for a macro fits in its name, on one line.
    #[test]
    fn no_macro_is_shorter_than_what_stands_for_it() {
        let delegates = DELEGATES.iter().map(|(name, _)| (*name, TYPE));
        let stats = STATS.iter().map(|name| (*name, VARIABLE));
        for (name, reads) in NAMING
            .iter()
            .map(|(n, reads, _)| (*n, *reads))
            .chain(delegates)
            .chain(stats)
        {
            assert!(reads.len() <= name.len(), "{name}");
        }
    }

    /// Any text is read to its end, and each macro is one of its words.
    #[test]
    fn any_text_keeps_its_length() {
        const PARTS: &[&str] = &[
            "class ",
            "enum ",
            "A_API ",
            "Till",
            "UMETA",
            "UCLASS",
            "GONE",
            "(",
            ")",
            "{",
            "}",
            "[",
            "]",
            ":",
            ";",
            ",",
            "<",
            "=",
            "\"",
            "'",
            "R\"x(",
            ")x\"",
            "\\",
            "\r\n",
            "\n",
            "\t",
            "//",
            "/*",
            "*/",
            "#",
            "1",
            "ß",
            "final ",
            "#if A\n",
            "#else\n",
            "#endif\n",
            "DECLARE_EVENT",
            "DECLARE_DELEGATE(",
            "DEFINE_LOG_CATEGORY",
            "DEFINE_SPEC(",
            "DECLARE_PTR_STAT",
            "static ",
            "::",
            "<",
            ">",
            "*",
        ];
        let mut state = 0x2545_F491_4F6C_DD1D_u64;
        let mut next = |below: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            usize::try_from(state % below as u64).unwrap()
        };
        for _ in 0..20_000 {
            let length = next(40);
            let text: String = (0..length).map(|_| PARTS[next(PARTS.len())]).collect();
            masked(&text);
        }
    }

    /// However a text is broken off or repeats itself, no part of it is read
    /// again for each macro or type before it.
    #[test]
    fn a_malformed_text_is_read_a_few_times() {
        for part in [
            "class A_API ",
            "class A_API B_API ",
            "enum class A_API ",
            "enum ",
            "enum class ",
            "struct A_API B : ",
            "struct A_API B : C, ",
            "class [[a ",
            "class [[",
            "class alignas(",
            "class ALIGN(16 ",
            "class A(1) ",
            "UMETA(",
            "UMETA(a ",
            "UPROPERTY((",
            "A_API ",
            "A_API /* a */ ",
            "a UE_DEPRECATED(5) ",
            "class /* ",
            "class A_API R\"x( ",
            "R\"",
            "UMETA(\"",
            "UMETA(R\"x(",
            "class A_API\n#define B \\\n",
            ":\nA_B(",
            ":\nA_B\n\n",
            ";\nA_B(a)\n",
            ":\nA_B(a)\nx::",
            "\nA_B\n\nx::A_B::",
            ";\nA_B\n",
            "{\nA_B(",
            "namespace a {\nA_B(:\n",
            "((((",
            ";DECLARE_EVENT(",
            ";DECLARE_EVENT(a, b)",
            ";DECLARE_EVENT(class a, ",
            "static ",
            ";static DECLARE_EVENT(",
            ";static inline extern A_API DECLARE_EVENT(a, b)",
            "a::*",
            "a<b::*>",
            "struct A { int a<(b<c)>::* ",
            "class A\n#if A\n",
            "class A\n#if A\n: B\n#endif\n",
            "\n#if A\n",
        ] {
            let text = part.repeat(100_000 / part.len());
            for text in [
                text.clone(),
                format!("class A_API {text}"),
                format!("UMETA({text}"),
            ] {
                let read = work::of(|| misread(&text));
                assert!(read <= 8 * text.len(), "{part:?}: {read} of {}", text.len());
            }
        }
    }

    /// What symbol search finds defined under `node`, each as `kind name:line`.
    fn defined(node: Node, lines: &[&str], out: &mut Vec<String>) {
        if let Some(found) = spec(Lang::Cpp).defines.read(node, lines, Reader::Search) {
            let kind = found.thing().label();
            out.extend(
                found
                    .names()
                    .map(|name| format!("{kind} {}:{}", name.text, name.line)),
            );
        }
        for child in node.children(&mut node.walk()) {
            defined(child, lines, out);
        }
    }

    /// Without the masking, each of these loses a definition or makes one up.
    #[test]
    fn what_the_macros_hid_is_defined() {
        for (text, expected) in [
            ("class CORE_API Till;\nint a;\n", &["variable a:2"][..]),
            (
                "class CORE_API Till : public Box, public Lid\n{\npublic:\n\tvoid run();\n};\n",
                &["class Till:1", "function run:4"],
            ),
            (
                "class DLLEXPORT Till : public Box\n{\n\tvoid run();\n};\n",
                &["class Till:1", "function run:3"],
            ),
            (
                "UENUM(BlueprintType)\nenum class Side : uint8\n{\n\tL UMETA(Name = \"l\",\n\t\tTip = \"(\"),\n\tR UMETA(Hidden)\n};\nstruct Till { };\n",
                &["enum Side:2", "field L:4", "field R:6", "struct Till:8"],
            ),
            (
                "UINTERFACE(MinimalAPI)\nclass UTill : public UInterface\n{\n\tGENERATED_BODY()\n};\nclass CORE_API ITill\n{\n\tGENERATED_BODY()\npublic:\n\tvirtual int count() const = 0;\n};\n",
                &["class UTill:2", "class ITill:6", "function count:10"],
            ),
            (
                "USTRUCT()\nstruct CORE_API Till\n{\n\tGENERATED_BODY()\n\n\tUPROPERTY(EditAnywhere, meta = (Min = \"0\"))\n\tfloat rate = 1.f;\n\n\tUFUNCTION()\n\tvoid run(UPARAM(ref) int& a);\n};\n",
                &["struct Till:2", "field rate:7", "function run:10"],
            ),
            (
                "namespace shop\n{\nstruct Till\n{\n\tUE_DEPRECATED(5.2, \"Gone\")\n\tTill(int a) { b = a; }\n\tint b;\n};\n}\n",
                &[
                    "module shop:1",
                    "struct Till:3",
                    "function Till:6",
                    "field b:7",
                ],
            ),
            (
                "struct Coin : public Metal\n{\n\tDECLARE_COIN(Coin, \"Coin\", \"a|b\", \"\")\n\tCOIN_KIND(\"Gold\", a::b(), \"c\")\nprivate:\n\tint grams;\npublic:\n\tCoin(int a);\n};\nenum class Side : int { L };\n",
                &[
                    "struct Coin:1",
                    "field grams:6",
                    "function Coin:8",
                    "enum Side:10",
                    "field L:10",
                ],
            ),
            (
                "class Till : public Box\n{\n\tRESULT(int)\n\trun(int a) const;\n\tFIELD(int, b)\n\tTill(int c);\n\tint d;\n};\n",
                &[
                    "class Till:1",
                    "function run:4",
                    "function Till:6",
                    "field d:7",
                ],
            ),
            (
                "OPEN_INCLUDES\n#include <a.h>\n#include <b.h>\nSHUT_INCLUDES\n\nclass Till : public Box<A, B>\n{\n\tint a;\n};\n",
                &["class Till:6", "field a:8"],
            ),
            (
                "class Till : public Box\n{\n\tBEGIN_ITEMS(Items, )\n\t\tITEM(int, a)\n\t\tITEM(Box<int>, b)\n\tEND_ITEMS()\n};\n\nvoid Till::run()\n{\n}\n",
                &["class Till:1", "function run:9"],
            ),
            (
                "namespace a::b\n{\nstruct Till : public Box\n{\n\tint c;\n\tBEGIN_MAP\n\t\tMAP_ITEM(c);\n\tEND_MAP\n};\nstruct Lid { };\n}\n",
                &[
                    "module a::b:1",
                    "struct Till:3",
                    "field c:5",
                    "struct Lid:10",
                ],
            ),
            (
                "class Till\n{\n\tCORE_API TArray<int> all();\n\tCORE_API Till();\n};\n",
                &["class Till:1", "function all:3", "function Till:4"],
            ),
        ] {
            assert_defined(text, expected);
        }
    }

    /// Holds what `text` defines to `expected`, with either end of a line.
    fn assert_defined(text: &str, expected: &[&str]) {
        for text in [text.to_owned(), text.replace('\n', "\r\n")] {
            let (parsed, mut found) = (parse(&text, Lang::Cpp), Vec::new());
            defined(parsed.root(), &parsed.lines(), &mut found);
            assert_eq!(found, expected, "{text:?}");
        }
    }

    #[test]
    fn a_type_with_a_conditional_in_its_head_is_defined() {
        for (text, expected) in [
            // A base, or the export macro, inside a conditional.
            (
                "class Till\n#if A\n\t: public Box\n#endif\n{\n\tint a;\n\tvoid run() { go(); }\n};\nint b;\n",
                &[
                    "class Till:1",
                    "field a:6",
                    "function run:7",
                    "variable b:9",
                ][..],
            ),
            (
                "class CORE_API Till : public Box\n#if A // one\n\t, public Lid\n#elif B\n\t, public Jar\n#else\n\t, public Pot<int>\n#endif\n{\n\tint a;\n};\n",
                &["class Till:1", "field a:10"],
            ),
            (
                "struct\n#if !A\nCORE_API\n#endif\nTill\n#if A\n#if B\n\t: Box\n#endif\n#endif\n{\n\tint a;\n};\n",
                &["struct Till:5", "field a:12"],
            ),
        ] {
            assert_defined(text, expected);
        }
    }

    /// Both sides of a conditional stay where the brace is that of a function.
    #[test]
    fn a_conditional_in_the_head_of_a_function_stays() {
        for text in [
            "struct Till\n#if A\n*\n#else\n&\n#endif\nrun()\n{\n}\n",
            "auto run(T a) -> struct Till\n#if A\nrequires B<T>\n#else\nrequires C<T>\n#endif\n{\n}\n",
        ] {
            assert_eq!(misread(text), [], "{text:?}");
        }
    }

    #[test]
    fn a_name_that_a_macro_declares_is_defined() {
        for (text, expected) in [
            // The names that macros declare.
            (
                "DECLARE_DELEGATE(FShut);\nDECLARE_DELEGATE_RetVal_OneParam(TArray<int>, FCount, const class Till& /*a*/);\nUDELEGATE()\nDECLARE_DYNAMIC_MULTICAST_DELEGATE_TwoParams(FMoved, int32, From,\n\tint32, To);\nDECLARE_LOG_CATEGORY_EXTERN(LogTill, Log, All);\nint a;\n",
                &[
                    "type FShut:1",
                    "type FCount:2",
                    "type FMoved:4",
                    "variable LogTill:6",
                    "variable a:7",
                ][..],
            ),
            (
                "class Till\n{\npublic:\n\tDECLARE_EVENT_OneParam(Till, FOpened, int32)\n\tDECLARE_DERIVED_EVENT(Till, Box::FShut, FShut);\n\tFOpened& opened();\n\tint a;\n};\n",
                &[
                    "class Till:1",
                    "type FOpened:4",
                    "type FShut:5",
                    "function opened:6",
                    "field a:7",
                ],
            ),
            (
                "namespace shop\n{\nUE_DEFINE_GAMEPLAY_TAG_COMMENT(TAG_Open, \"Till.Open\", \"(a, b)\")\nDEFINE_LOG_CATEGORY_CLASS(Till, LogTill);\n}\n",
                &["module shop:1", "variable TAG_Open:3", "variable LogTill:4"],
            ),
            (
                "DECLARE_DELEGATE_OneParam(\n\tFShut\n\t,\n\tint32\n);\nDECLARE_DELEGATE_RetVal(\n\tbool\n,\nFCount\n);\nint a;\n",
                &["type FShut:2", "type FCount:9", "variable a:11"],
            ),
            // A test, whose macro often ends in no semicolon, and a stat.
            (
                "IMPLEMENT_SIMPLE_AUTOMATION_TEST(FShutTest, \"Till.Shut\", A | B)\nbool FShutTest::RunTest(const FString& Parameters)\n{\n}\nIMPLEMENT_CUSTOM_COMPLEX_AUTOMATION_TEST(FOpenTest, FBase, \"Till.Open\", A);\nBEGIN_DEFINE_SPEC(FTillSpec, \"Till\", A)\n\tint a;\nEND_DEFINE_SPEC(FTillSpec)\nDEFINE_SPEC(FBoxSpec, \"Box\", A)\nvoid FBoxSpec::Define()\n{\n}\n",
                &[
                    "type FShutTest:1",
                    "function RunTest:2",
                    "type FOpenTest:5",
                    "type FTillSpec:6",
                    "variable a:7",
                    "type FBoxSpec:9",
                    "function Define:10",
                ],
            ),
            (
                "DECLARE_STATS_GROUP(TEXT(\"Till\"), STATGROUP_Till, STATCAT_Advanced);\nDECLARE_CYCLE_STAT(TEXT(\"Shut, all\"), STAT_Shut, STATGROUP_Till);\nDECLARE_MEMORY_STAT_POOL_EXTERN(TEXT(\"Box\"), STAT_Box, STATGROUP_Till, A::B, TILL_API);\nDEFINE_STAT(STAT_Box);\nDECLARE_OTHER_STAT(TEXT(\"Lid\"), STAT_Lid, STATGROUP_Till);\nvoid run()\n{\n\tDECLARE_CYCLE_STAT(TEXT(\"Run\"), STAT_Run, STATGROUP_Till);\n}\n",
                &[
                    "variable STATGROUP_Till:1",
                    "variable STAT_Shut:2",
                    "variable STAT_Box:3",
                    "variable STAT_Box:4",
                    "function run:6",
                ],
            ),
            // Behind a specifier, or a macro on the line above.
            (
                "static UE_DEFINE_GAMEPLAY_TAG(TAG_Open, \"Till.Open\");\nUE_DEFINE_GAMEPLAY_TAG_COMMENT(TAG_Shut, \"Till.Shut\", \"Shut.\");\nCORE_API DECLARE_LOG_CATEGORY_EXTERN(LogTill, Log, All);\nextern CORE_API\nDECLARE_LOG_CATEGORY_EXTERN(LogBox, Log, All);\nstatic int a;\nstatic void run();\n",
                &[
                    "variable TAG_Open:1",
                    "variable TAG_Shut:2",
                    "variable LogTill:3",
                    "variable LogBox:5",
                    "variable a:6",
                    "function run:7",
                ],
            ),
            (
                "PRAGMA_DISABLE_WARNINGS\n\nDECLARE_DELEGATE_OneParam(FShut, int32);\nPRAGMA_ENABLE_WARNINGS\nclass Till\n{\n\tDEFINE_GAME_DELEGATE(OpenDelegate);\n\tDEFINE_GAME_DELEGATE_TYPED(ShutDelegate, FShut);\n};\n",
                &[
                    "type FShut:3",
                    "class Till:5",
                    "field OpenDelegate:7",
                    "field ShutDelegate:8",
                ],
            ),
            // No such macro, and one that is only used or defined.
            (
                "#define DECLARE_DELEGATE(Name) typedef int Name\nDECLARE_DELEGATE_Other(FShut);\nvoid run()\n{\n\tDECLARE_DELEGATE(FShut);\n}\n",
                &["macro DECLARE_DELEGATE:1", "function run:3"],
            ),
        ] {
            assert_defined(text, expected);
        }
    }

    #[test]
    fn a_pointer_to_a_member_is_defined_and_its_class_is_not() {
        for (text, expected) in [
            (
                "struct Row\n{\n\tint32 Till::* coin;\n\tfloat shop::Till::*rate = nullptr;\n\tint ::shop::Till<int, Box<(1 < 2)>>::* const box;\n\tvoid (Till::*shut)(int) const;\n\tint Till::*find() const;\n\tint size;\n};\nint Till::* total;\nvoid (Till::*open)(int) = nullptr;\nint Till::*find()\n{\n}\n",
                &[
                    "struct Row:1",
                    "field coin:3",
                    "field rate:4",
                    "field box:5",
                    "field shut:6",
                    "function find:7",
                    "field size:8",
                    "variable total:10",
                    "variable open:11",
                    "function find:12",
                ][..],
            ),
            (
                "using Rate = float Till::*;\nusing Shut = void (Till::*)(int) const;\ntypedef int Till::*Coin;\ntypedef void (Till::*Open)(int);\nint a;\n",
                &[
                    "type Rate:1",
                    "type Shut:2",
                    "type Coin:3",
                    "type Open:4",
                    "variable a:5",
                ],
            ),
            (
                "struct Row\n{\n\tint Till<A < B>::* a;\n\tint Till < int >::* b;\n\tint Till<A << B>::* c;\n\tint Till<A<<B>::* d;\n\tint Till<A <= B>::* e;\n\tint Till<A >= B>::* f;\n\tint Till<(A <=> B) == 0>::* g;\n\tint Till<Lid<A>>::* h;\n\tint i;\n};\n",
                &[
                    "struct Row:1",
                    "field a:3",
                    "field b:4",
                    "field c:5",
                    "field d:6",
                    "field e:7",
                    "field f:8",
                    "field g:9",
                    "field h:10",
                    "field i:11",
                ],
            ),
            // Comments, quotes and lines in it.
            (
                "struct Row\n{\n\tint shop /* a */ ::Till::* a;\n\tint shop:: // <\n\t\tTill</* < */ '<'>::/* b */* b;\n\tint\n\tTill::template Lid<int>::* c;\n\tint d;\n};\n",
                &[
                    "struct Row:1",
                    "field a:3",
                    "field b:5",
                    "field c:7",
                    "field d:8",
                ],
            ),
            (
                "template <int Till::* M, class R, class C>\nstruct Row<R (C::*)(int) const>\n{\n\tint a;\n};\nint b;\n",
                &[
                    "struct Row<R (C::*)(int) const>:2",
                    "field a:4",
                    "variable b:6",
                ],
            ),
        ] {
            assert_defined(text, expected);
        }
        for text in [
            "a = b ? c::d : *e;",
            "int a = shop::b * c;",
            "a = b ? c : ::*d;",
            "::*",
            "a>::*b",
            "a->::*b",
            "a: :*b",
        ] {
            assert_eq!(misread(text), [], "{text:?}");
        }
    }

    /// Each class stands at its own bytes, however many stand before it.
    #[test]
    fn the_classes_of_pointers_to_members_keep_their_offsets() {
        let text =
            "int Till::*a; int Ü::Lid<Box>::*b;\r\nint shop\n::Jar::*c; int D::*d; int E::*e;\n";
        let classes = member_classes(text, &misread(text)).unwrap();
        for class in ["Till", "Ü::Lid<Box>", "shop\n::Jar", "D", "E"] {
            assert_eq!(classes.find(class), text.find(class), "{class}");
        }
        for (at, _) in text.match_indices('\n').take(2) {
            assert_eq!(classes.as_bytes()[at], b'\n');
        }
    }

    #[test]
    fn each_side_of_a_conflict_is_read_without_its_macros() {
        let text = "<<<<<<< a\nclass CORE_API Till : public Box {\n=======\nclass CORE_API Till : public Lid {\n>>>>>>> b\n\tUPROPERTY()\n\tint a;\n};\n";
        let parsed = parse(text, Lang::Cpp);
        let (other, _) = parsed.unread_sides().expect("a side left out");
        for (side, class) in [(parsed, "class Till:2"), (other, "class Till:4")] {
            let mut found = Vec::new();
            defined(side.root(), &side.lines(), &mut found);
            assert_eq!(found, [class, "field a:7"]);
        }
    }

    #[test]
    fn a_signature_keeps_its_macros() {
        for lang in [Lang::C, Lang::Cpp] {
            for header in [
                "CORE_API int run(UPARAM(ref) int a)",
                "int CORE_API run(void)",
            ] {
                let entries = entries_of(&format!("{header} {{ }}\n"), lang);
                assert_eq!(entries[0].signature.as_deref(), Some(header), "{lang:?}");
            }
        }
    }
}
