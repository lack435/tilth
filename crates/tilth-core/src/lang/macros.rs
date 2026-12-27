//! The macros of C and C++ that their grammars misread: Unreal's annotations,
//! and what exports a type or a function.
//!
//! A grammar reads the `CORE_API` of `class CORE_API Till : public Box {` as
//! the name of the class, and an error in place of the rest. How far such an
//! error reaches depends on the code after it, so nothing can be repaired in
//! the tree. The parser is given spaces for these macros instead.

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

/// Its annotations that can also stand inside a declaration. A macro that
/// declares what it is given, as `SLATE_ARGUMENT_DEPRECATED` does, is none.
const INSIDE: &[&str] = &[
    "UE_DEPRECATED",
    "UE_DEPRECATED_FORGAME",
    "UE_EXPERIMENTAL",
    "UMETA",
    "UPARAM",
];

/// No look ahead passes one of these, so none reads what the next one from
/// such a word does.
pub(crate) const TYPE_WORDS: &[&str] = &["class", "struct", "union", "enum"];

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

/// Whether `word` is an annotation of Unreal: `UPROPERTY`.
fn is_annotation(word: &str) -> bool {
    word.starts_with(['U', 'G']) && (STATEMENTS.contains(&word) || INSIDE.contains(&word))
}

/// Whether an annotation of Unreal stands in `text`, and not a function of the
/// code's own with the name of one.
pub(crate) fn is_annotated(text: &str) -> bool {
    let mut macros = misread(text).into_iter();
    macros.any(|at| {
        let name = text[at].split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
        name.into_iter().next().is_some_and(is_annotation)
    })
}

/// The bytes of each macro in `text` that the grammar misreads, with its
/// arguments, in order. None is in a comment, a string or a directive.
pub(crate) fn misread(text: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut scanner = Scanner { text, at: 0 };
    let mut before: Option<Token> = None;
    while let Some(token) = scanner.next() {
        let mut last = token;
        if let Kind::Word(word) = token.kind {
            if TYPE_WORDS.contains(&word) {
                if let Some(head) = scanner.head_macros(word) {
                    scanner.at = head.last().map_or(scanner.at, |last| last.end);
                    found.extend(head);
                }
            } else if is_annotation(word) {
                if let Some(end) = scanner.annotation_end(before, token, word) {
                    found.push(token.start..end);
                    scanner.at = end;
                    // What stands before the macro stands before what follows.
                    if let Some(before) = before {
                        last = before;
                    }
                }
            } else if is_export(word) && scanner.exports(before) {
                found.push(token.start..token.end);
            }
        }
        before = Some(last);
    }
    found
}

/// `text` with spaces for `macros`. Lines keep their ends, so that every byte
/// after them keeps its offset, its row and its column.
pub(crate) fn blank(text: &str, macros: &[Range<usize>]) -> String {
    let mut out = String::with_capacity(text.len());
    for span in macros {
        out.push_str(&text[out.len()..span.start]);
        let bytes = text[span.clone()].bytes();
        out.extend(bytes.map(|b| match b {
            b'\n' | b'\r' => char::from(b),
            _ => ' ',
        }));
    }
    out.push_str(&text[out.len()..]);
    out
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

    fn peek(&self) -> Option<Kind<'t>> {
        let mut ahead = *self;
        ahead.next().map(|token| token.kind)
    }

    /// Whether the lexer is past the start of a `::`.
    fn scopes(&self) -> bool {
        self.byte(0) == Some(b':')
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
                Kind::Sign(b @ (b'<' | b'=' | b'>' | b'|')) => {
                    let line = &self.text.as_bytes()[token.start..];
                    if line.len() >= 7 && line[..7].iter().all(|other| *other == b) {
                        return None;
                    }
                }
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
            assert!(was == is || (is == b' ' && !b"\r\n".contains(&was)));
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
            let found: Vec<&str> = misread(text).into_iter().map(|at| &text[at]).collect();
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
            "SLATE_ARGUMENT_DEPRECATED(int, Rate)",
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

    /// Any text is read to its end, and each macro is one of its words.
    #[test]
    fn any_text_keeps_its_length() {
        const PARTS: &[&str] = &[
            "class ", "enum ", "A_API ", "Till", "UMETA", "UCLASS", "GONE", "(", ")", "{", "}",
            "[", "]", ":", ";", ",", "<", "=", "\"", "'", "R\"x(", ")x\"", "\\", "\r\n", "\n",
            "\t", "//", "/*", "*/", "#", "1", "ß", "final ",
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
            "((((",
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
                "class Till\n{\n\tCORE_API TArray<int> all();\n\tCORE_API Till();\n};\n",
                &["class Till:1", "function all:3", "function Till:4"],
            ),
        ] {
            for text in [text.to_owned(), text.replace('\n', "\r\n")] {
                let (parsed, mut found) = (parse(&text, Lang::Cpp), Vec::new());
                defined(parsed.root(), &parsed.lines(), &mut found);
                assert_eq!(found, expected, "{text:?}");
            }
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
