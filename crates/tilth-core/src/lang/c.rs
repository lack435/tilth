//! C language spec, and when a header it claims is C++.

mod includes;

use std::ffi::OsStr;
use std::path::Path;

use tree_sitter::{Node, Point};

use crate::lang::definitions::{Definitions, Difference, Row, Thing};
use crate::lang::entries::{DocMarks, header, header_end, header_start};
use crate::lang::import_rules::{
    Binding, Import, ImportRules, Reference, Resolver, Statements, module_by_stem, text,
};
use crate::lang::macros::{TYPE_WORDS, is_annotated, is_export, is_macro_shaped, misread, work};
use crate::lang::spec::{
    CallForms, EntryRules, LangSpec, NameRule, OutlineWords, StdlibRule, StripFamily, TestRules,
};
use crate::lang::treesitter::{
    PASS_THROUGH_KINDS, declarators, declares_function, extract_definition_name, first_line,
    has_child,
};
use crate::lines::line_of;
use crate::types::{Lang, OutlineKind};

const CALLEE_QUERY: &str = concat!(
    "(call_expression function: (identifier) @callee)\n",
    "(call_expression function: (field_expression field: (field_identifier) @callee))\n",
);

/// Whether `declaration` defines variables. A prototype defines nothing, nor
/// does an `extern` that gives no value: another file defines the variable.
/// One that does not parse is as a rule a macro and the code after it. One in
/// a block is local, also where the grammar reads no function around it, as in
/// `TEST_CASE("Till") { int coins; }`.
pub(super) fn defines_variables(declaration: Node) -> bool {
    let is_extern = |node: &Node| {
        let word = node.child(0).map(|word| word.kind());
        node.kind() == "storage_class_specifier" && word == Some("extern")
    };
    let mut cursor = declaration.walk();
    let parts: Vec<Node> = declaration.children(&mut cursor).collect();
    // C++ writes `extern "C" int bills;` too.
    let is_elsewhere = || {
        let around = declaration.parent().map(|around| around.kind());
        parts.iter().any(is_extern) || around == Some("linkage_specification")
    };
    let is_misread = parts
        .iter()
        .any(|part| part.is_error() || part.is_missing());
    let is_local = || {
        let mut around = std::iter::successors(declaration.parent(), Node::parent);
        let holder = around.find(|node| !PASS_THROUGH_KINDS.contains(&node.kind()));
        // A `compound_statement`, and `for (int coin = 0;;)` with no block.
        holder.is_some_and(|node| {
            node.kind().ends_with("_statement") || node.kind() == "condition_clause"
        })
    };
    !is_misread
        && !declares_function(declaration)
        && (has_child(declaration, "init_declarator") || !is_elsewhere())
        && !is_local()
}

/// The names of the variables that `declaration` defines. `DEFINE_LOCK(till);`
/// reads as a type and a name in parentheses, and calls a macro. C++'s grammar
/// takes the name of a pointer to a member for that of a type.
pub(super) fn variables(declaration: Node) -> Vec<Node> {
    if has_child(declaration, "parenthesized_declarator") {
        return Vec::new();
    }
    let mut names = declarators(declaration);
    names.retain(|name| {
        let holder = name.parent().map(|holder| holder.kind());
        name.kind() == "identifier" || holder == Some("pointer_type_declarator")
    });
    names
}

/// Whether `declaration` is the prototype of a function, outside any class or
/// function. `static DEFINE_LOCK(till);` calls a macro.
pub(super) fn is_prototype(declaration: Node, lines: &[&str]) -> bool {
    let Some(name) = function_name(declaration) else {
        return false;
    };
    let mut around = declaration.parent();
    while let Some(node) = around.filter(|node| {
        let kind = node.kind();
        kind != "ERROR" && PASS_THROUGH_KINDS.contains(&kind)
            || matches!(kind, "declaration_list" | "namespace_definition")
    }) {
        around = node.parent();
    }
    let is_macro = || is_macro_shaped(first_line(name, lines)) && takes_names(declaration);
    around.is_some_and(|node| node.kind() == "translation_unit")
        && declaration.child_by_field_name("type").is_some()
        && !is_macro()
}

/// The function declarator of `declaration`, if it declares a function.
fn function_declarator(declaration: Node) -> Option<Node> {
    let declarator = declaration.child_by_field_name("declarator");
    let mut parts = std::iter::successors(declarator, |part| {
        let inner = part.child_by_field_name("declarator");
        inner.or_else(|| part.named_child(0))
    });
    declares_function(declaration)
        .then(|| parts.find(|part| part.kind() == "function_declarator"))?
}

/// The name of the function that `declaration` declares. None in `int
/// DECLARE(run)(int a);`, in `int Till::run(int a);`, which names a member
/// declared elsewhere, and in `coin DECL run (IN coin a);`, where the grammar has
/// `run` in an error.
fn function_name(declaration: Node) -> Option<Node> {
    let declarator = function_declarator(declaration)?;
    let name = declarator.child_by_field_name("declarator")?;
    let is_own = !matches!(name.kind(), "function_declarator" | "qualified_identifier");
    (is_own && !has_child(declarator, "ERROR")).then_some(name)
}

/// Whether all that the function of `declaration` takes are names, or nothing:
/// types without a name for the value read as the values of a call do.
pub(super) fn takes_names(declaration: Node) -> bool {
    let parameters =
        function_declarator(declaration).and_then(|d| d.child_by_field_name("parameters"));
    parameters.is_some_and(|parameters| {
        let mut cursor = parameters.walk();
        parameters.named_children(&mut cursor).all(|parameter| {
            let kind = parameter.named_child(0).map(|only| only.kind());
            parameter.named_child_count() == 1
                && matches!(kind, Some("type_identifier" | "qualified_identifier"))
        })
    })
}

/// A `struct point` with no body defines nothing.
const DEFINES: Definitions = Definitions::by_kind(&[
    Row::new("function_definition", Thing::Function),
    Row::new("struct_specifier", Thing::Struct),
    Row::new("union_specifier", Thing::Union),
    Row::new("enum_specifier", Thing::Enum),
    Row::new("type_definition", Thing::Type).binding(declarators, |_, _| true),
    Row::new("preproc_def", Thing::Define),
    Row::new("preproc_function_def", Thing::Macro),
    Row::new("field_declaration", Thing::Field).binding(declarators, |_, _| true),
    Row::new("enumerator", Thing::Field),
    Row::new("declaration", Thing::Signature)
        .when_marked(is_prototype)
        .differs(&[Difference::Prototype]),
    Row::new("declaration", Thing::Variable)
        .when(defines_variables)
        .binding(variables, |_, _| true),
]);

/// The entry rules of C and C++.
pub(crate) const ENTRIES: EntryRules = EntryRules {
    // `struct bill { ... } bills[1];` defines a type as well as a variable.
    groups: &["declaration"],
    // No standard sets them. These are what C's documentation tools read.
    doc_marks: DocMarks {
        next: &["/**", "///", "/*!", "//!"],
        around: &[],
    },
    header_end: macro_or_header_end,
    signature,
    ..EntryRules::COMMON
};

/// The parameters of a macro that takes any.
fn macro_parameters(node: Node) -> Option<Node> {
    let is_macro = node.kind() == "preproc_function_def";
    is_macro.then(|| node.child_by_field_name("parameters"))?
}

/// A macro reads by its parameters: the text it stands for starts on their
/// line.
fn macro_or_header_end(
    node: Node,
    kind: OutlineKind,
    bodies: &[&str],
    lines: &[&str],
) -> Option<Point> {
    macro_parameters(node).map_or_else(
        || header_end(node, kind, bodies, lines),
        |parameters| Some(parameters.end_position()),
    )
}

/// `#define` stands before the name of a macro however the source spaces it.
/// The macro that exports a function stands before its node.
fn signature(node: Node, end: Point, lines: &[&str]) -> String {
    let named = macro_parameters(node).zip(extract_definition_name(node, lines));
    if let Some((parameters, name)) = named {
        return format!("#define {name}{}", header(parameters, end, lines));
    }
    let start = header_start(node, lines);
    let before = lines.get(start.row).and_then(|l| l.get(..start.column));
    let export = before
        .and_then(|before| before.split_whitespace().next_back())
        .filter(|word| is_export(word));
    let header = header(node, end, lines);
    match export {
        Some(export) => format!("{export} {header}"),
        None => header,
    }
}

pub(crate) const SPEC: LangSpec = LangSpec {
    display: "C",
    extensions: &["c", "h"],
    filenames: &[],
    by_content: Some(header_lang),
    macros: Some(misread),
    compile_target: false,
    grammar: Some(tree_sitter_c::LANGUAGE),
    callee_query: Some(CALLEE_QUERY),
    siblings: None,
    stdlib: StdlibRule::Paths(STANDARD_HEADERS),
    manifests: &[],
    defines: DEFINES,
    entries: ENTRIES,
    imports: IMPORTS,
    names: NameRule::PLAIN,
    line_comment: "//",
    strip_family: Some(StripFamily::CppC),
    callee_filter: None,
    calls_into: &[Lang::Cpp],
    call_forms: CallForms {
        dot_follows_value: true,
        ..CallForms::PLAIN
    },
    tests: TestRules::BY_DIRECTORY,
    words: OutlineWords::COMMON,
};

/// The headers of the standard library of C, up to C23, and of C++, up to
/// C++23, as an `#include` spells them.
pub(crate) const STANDARD_HEADERS: &[&str] = &[
    "<assert.h>",
    "<complex.h>",
    "<ctype.h>",
    "<errno.h>",
    "<fenv.h>",
    "<float.h>",
    "<inttypes.h>",
    "<iso646.h>",
    "<limits.h>",
    "<locale.h>",
    "<math.h>",
    "<setjmp.h>",
    "<signal.h>",
    "<stdalign.h>",
    "<stdarg.h>",
    "<stdatomic.h>",
    "<stdbit.h>",
    "<stdbool.h>",
    "<stdckdint.h>",
    "<stddef.h>",
    "<stdint.h>",
    "<stdio.h>",
    "<stdlib.h>",
    "<stdnoreturn.h>",
    "<string.h>",
    "<tgmath.h>",
    "<threads.h>",
    "<time.h>",
    "<uchar.h>",
    "<wchar.h>",
    "<wctype.h>",
    "<algorithm>",
    "<any>",
    "<array>",
    "<atomic>",
    "<barrier>",
    "<bit>",
    "<bitset>",
    "<cassert>",
    "<ccomplex>",
    "<cctype>",
    "<cerrno>",
    "<cfenv>",
    "<cfloat>",
    "<charconv>",
    "<chrono>",
    "<cinttypes>",
    "<ciso646>",
    "<climits>",
    "<clocale>",
    "<cmath>",
    "<codecvt>",
    "<compare>",
    "<complex>",
    "<concepts>",
    "<condition_variable>",
    "<coroutine>",
    "<csetjmp>",
    "<csignal>",
    "<cstdalign>",
    "<cstdarg>",
    "<cstdbool>",
    "<cstddef>",
    "<cstdint>",
    "<cstdio>",
    "<cstdlib>",
    "<cstring>",
    "<ctgmath>",
    "<ctime>",
    "<cuchar>",
    "<cwchar>",
    "<cwctype>",
    "<deque>",
    "<exception>",
    "<execution>",
    "<expected>",
    "<filesystem>",
    "<flat_map>",
    "<flat_set>",
    "<format>",
    "<forward_list>",
    "<fstream>",
    "<functional>",
    "<future>",
    "<generator>",
    "<initializer_list>",
    "<iomanip>",
    "<ios>",
    "<iosfwd>",
    "<iostream>",
    "<istream>",
    "<iterator>",
    "<latch>",
    "<limits>",
    "<list>",
    "<locale>",
    "<map>",
    "<mdspan>",
    "<memory>",
    "<memory_resource>",
    "<mutex>",
    "<new>",
    "<numbers>",
    "<numeric>",
    "<optional>",
    "<ostream>",
    "<print>",
    "<queue>",
    "<random>",
    "<ranges>",
    "<ratio>",
    "<regex>",
    "<scoped_allocator>",
    "<semaphore>",
    "<set>",
    "<shared_mutex>",
    "<source_location>",
    "<span>",
    "<spanstream>",
    "<sstream>",
    "<stack>",
    "<stacktrace>",
    "<stdexcept>",
    "<stdfloat>",
    "<stop_token>",
    "<streambuf>",
    "<string>",
    "<string_view>",
    "<strstream>",
    "<syncstream>",
    "<system_error>",
    "<thread>",
    "<tuple>",
    "<type_traits>",
    "<typeindex>",
    "<typeinfo>",
    "<unordered_map>",
    "<unordered_set>",
    "<utility>",
    "<valarray>",
    "<variant>",
    "<vector>",
    "<version>",
];

/// The import rules of C and C++.
pub(crate) const IMPORTS: ImportRules = ImportRules {
    statements: Statements::Tree {
        outlined: &[],
        // The directive, whatever node holds it: the grammar has a
        // `preproc_include` between statements only. In a struct or an enum an
        // include is a `preproc_call`, and in an expression its token stands
        // in an error.
        query: "[\"#include\" (preproc_directive)] @directive",
        max_depth: None,
        read: read_include,
    },
    is_external,
    resolver: Some(Resolver {
        target: includes::included_file,
        // What uses a source file includes its header, and seldom the file
        // itself. The endings of source files alone start with a `c`, but
        // for the `.ixx` of a module.
        reached_by_import: |file, _| {
            let ending = file.extension().map(OsStr::as_encoded_bytes);
            !ending.is_some_and(|ending| matches!(ending, [b'c' | b'C', ..] | b"ixx"))
        },
        outside: None,
        may_name: Some(includes::may_name),
    }),
    module_name: module_by_stem,
    around: None,
    package: None,
    names_type: None,
    program_wide: None,
    reexports: None,
    private_names: None,
    prototypes: Some(prototypes),
};

/// The name of each prototype at the top level, or in a namespace or an
/// `extern "C"` there.
fn prototypes(root: Node) -> Vec<Node> {
    let mut names = Vec::new();
    let mut nodes = vec![root];
    while let Some(node) = nodes.pop() {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            let kind = child.kind();
            if kind == "declaration" && declares_function(child) {
                names.extend(declarators(child));
            } else if PASS_THROUGH_KINDS.contains(&kind)
                || matches!(kind, "namespace_definition" | "declaration_list")
            {
                nodes.push(child);
            }
        }
    }
    names
}

/// Read the include `directive` opens. The path is the first node after it
/// that is no comment, and makes every name the header declares visible.
fn read_include(directive: Node, src: &str, out: &mut Vec<Reference>) {
    if after_include(text(directive, src)).is_none() {
        return;
    }
    let mut after = std::iter::successors(Some(directive), |node| following(*node)).skip(1);
    if let Some(path) = after.find(|node| node.kind() != "comment") {
        out.push(Reference::from(Import {
            source: header_name(&src[path.start_byte()..]).to_string(),
            line: line_of(path),
            start_line: line_of(directive),
            end_line: line_of(path),
            bindings: vec![Binding::Glob],
        }));
    }
}

/// What follows the directive when `line` opens a C `#include` or `#import`,
/// which includes a file once. `#include_next` is neither: the header it
/// names comes after this file in the build's search path, so it is never the
/// one beside it.
fn after_include(line: &str) -> Option<&str> {
    let directive = line.strip_prefix('#')?.trim_start_matches([' ', '\t']);
    let rest = directive
        .strip_prefix("include")
        .or_else(|| directive.strip_prefix("import"))?;
    let word_goes_on = rest.starts_with(|c: char| c == '_' || c.is_alphanumeric());
    (!word_goes_on).then_some(rest)
}

/// The header a C include names, in its quotes or angle brackets, from the
/// text after the directive. Empty for a macro, which spells none.
fn header_name(text: &str) -> &str {
    let line = text.trim_start().lines().next().unwrap_or_default();
    let close = match line.chars().next() {
        Some('"') => '"',
        Some('<') => '>',
        _ => return "",
    };
    line[1..]
        .find(close)
        .map_or("", |length| &line[..length + 2])
}

/// The node that starts after `node` ends, beside it or beside the nearest
/// node around it that has one.
fn following(node: Node) -> Option<Node> {
    std::iter::successors(Some(node), Node::parent).find_map(|around| around.next_sibling())
}

/// `.h` names C's headers and C++'s: one that holds C++ syntax is C++.
fn header_lang(path: &Path, content: &str) -> Lang {
    if path.extension().is_some_and(|e| e == "h") && has_cpp_syntax(content) {
        Lang::Cpp
    } else {
        Lang::C
    }
}

/// A token of C or C++ source, as far as [`has_cpp_syntax`] needs one.
#[derive(Clone, Copy, PartialEq)]
enum Token<'a> {
    Ident(&'a str),
    /// A string literal, so its words are not read as code.
    Str,
    Punct(u8),
}

/// Split C/C++ source into tokens, skipping comments and the insides of
/// character literals. Each token carries whether it starts its line.
fn tokens(src: &str) -> Vec<(Token<'_>, bool)> {
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let mut line_start = true;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' {
            line_start = true;
            i += 1;
        } else if b.is_ascii_whitespace() {
            i += 1;
        } else if bytes[i..].starts_with(b"//") {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if bytes[i..].starts_with(b"/*") {
            i += 2;
            while i < bytes.len() && !bytes[i..].starts_with(b"*/") {
                i += 1;
            }
            i += 2;
        } else if b == b'"' || b == b'\'' {
            i += 1;
            while i < bytes.len() && bytes[i] != b && bytes[i] != b'\n' {
                i += if bytes[i] == b'\\' { 2 } else { 1 };
            }
            if b == b'"' {
                out.push((Token::Str, line_start));
            }
            line_start = false;
            i += 1;
        } else if b.is_ascii_alphanumeric() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            out.push((Token::Ident(&src[start..i]), line_start));
            line_start = false;
        } else {
            if b.is_ascii() {
                out.push((Token::Punct(b), line_start));
            }
            line_start = false;
            i += 1;
        }
    }
    out
}

/// Whether C/C++ source holds syntax only C++ has: a class, a struct with a
/// base, a namespace, a template, an access specifier, a reference, a member
/// that is `virtual` or `const`, an annotation of Unreal, or a `::` scope
/// outside a C23 attribute list (`[[gnu::cold, gnu::unused]]`). C++ keywords
/// used as C identifiers (`struct list *new`) and words in comments or
/// strings do not count. Neither does `extern "C" { ... }`: a portable C
/// header wraps itself in one for C++ includers, and the code inside is C.
fn has_cpp_syntax(src: &str) -> bool {
    use Token::{Ident, Punct};
    let toks = tokens(src);
    let at = |i: usize| toks.get(i).map(|t| t.0);
    let before = |i: usize| i.checked_sub(1).and_then(at);
    // How deep the walk is inside `[[ ... ]]`, by bracket.
    let mut attribute_depth = 0usize;
    for (i, &(tok, line_start)) in toks.iter().enumerate() {
        match tok {
            Punct(b'[') if attribute_depth > 0 => attribute_depth += 1,
            Punct(b'[') if at(i + 1) == Some(Punct(b'[')) => attribute_depth = 1,
            Punct(b']') if attribute_depth > 0 => attribute_depth -= 1,
            _ => {}
        }
        let Ident(word) = tok else { continue };
        let cpp = match word {
            "class" => {
                matches!(at(i + 1), Some(Ident(_)))
                    && head_after(&toks[i + 1..])
                        .find(|t| {
                            matches!(t, Punct(b'{' | b':' | b';' | b'(' | b')' | b'=' | b'}'))
                        })
                        .is_some_and(|t| matches!(t, Punct(b'{' | b':')))
            }
            "namespace" => {
                at(i + 1) == Some(Punct(b'{'))
                    || (matches!(at(i + 1), Some(Ident(_))) && at(i + 2) == Some(Punct(b'{')))
            }
            "template" => at(i + 1) == Some(Punct(b'<')),
            "public" | "private" | "protected" => {
                line_start && at(i + 1) == Some(Punct(b':')) && at(i + 2) != Some(Punct(b':'))
            }
            // `struct till : box {`. A bit-field, `struct till t : BITS;`,
            // ends before a brace. C23 has `enum side : int {` too, but C's
            // grammar reads few of the types it can name.
            "struct" | "enum" => {
                let mut head = head_after(&toks[i + 1..]);
                let mut after_name = head.by_ref().skip_while(|t| matches!(t, Ident(_)));
                after_name.next() == Some(Punct(b':'))
                    && matches!(at(i + 1), Some(Ident(_)))
                    && matches!(after_name.next(), Some(Ident(_)))
                    && after_name.find(|t| matches!(t, Punct(b'{' | b';'))) == Some(Punct(b'{'))
            }
            "virtual" | "explicit" | "friend" => line_start && matches!(at(i + 1), Some(Ident(_))),
            "using" => {
                line_start
                    && matches!(at(i + 1), Some(Ident(_)))
                    && (at(i + 1) == Some(Ident("namespace")) || at(i + 2) == Some(Punct(b'=')))
            }
            // `const box &b`, and `int count() const;`
            "const" => {
                (matches!(at(i + 1), Some(Ident(_))) && at(i + 2) == Some(Punct(b'&')))
                    || (before(i) == Some(Punct(b')'))
                        && matches!(at(i + 1), Some(Punct(b';' | b'{'))))
            }
            "override" => {
                matches!(before(i), Some(Punct(b')') | Ident("const")))
                    && matches!(at(i + 1), Some(Punct(b';' | b'{')))
            }
            "bool" | "char" | "double" | "float" | "int" => at(i + 1) == Some(Punct(b'&')),
            // `bool operator==(`, but not C's `int operator = 1;`.
            "operator" => {
                let is_sign = |sign| !b"([,:;)".contains(&sign);
                matches!(before(i), Some(Ident(word)) if word != "return")
                    && matches!(at(i + 1), Some(Punct(sign)) if is_sign(sign))
                    && (at(i + 1) != Some(Punct(b'=')) || at(i + 2) == Some(Punct(b'=')))
            }
            // `a::b`, but not a C23 attribute `[[gnu::unused]]`.
            _ => {
                attribute_depth == 0
                    && at(i + 1) == Some(Punct(b':'))
                    && at(i + 2) == Some(Punct(b':'))
                    && matches!(at(i + 3), Some(Ident(_) | Punct(b'~')))
            }
        };
        if cpp {
            return true;
        }
    }
    is_annotated(src)
}

/// The tokens of `toks`, which follow the `struct` or the like of a type, up
/// to the next such word. So `struct a : box<struct b> {` alone does not show
/// C++; following it would read a malformed text again and again.
fn head_after<'s>(toks: &[(Token<'s>, bool)]) -> impl Iterator<Item = Token<'s>> {
    let toks = toks.iter().map(|t| t.0);
    let read = toks.inspect(|_| work::add(1));
    read.take_while(|t| !matches!(t, Token::Ident(word) if TYPE_WORDS.contains(word)))
}

fn is_external(source: &str) -> bool {
    !source.starts_with('"')
}

/// C definitions of every shape the outline, symbol search and grok must see,
/// next to the declarations that must not count as definitions: a forward
/// `struct point;` (line 3) and a bodiless `struct point` used as a return type
/// (line 17). The prototype (line 9) is one to a search, and the outline leaves
/// it to the body beside it. The include guard wraps the type definitions, as it
/// does in a header. Shared by the C tests in `outline`, `search::symbol` and
/// `search::scope`.
#[cfg(any(test, feature = "test-fixtures"))]
pub const C_DEFINITIONS_FIXTURE: &str = "#ifndef SHAPES_H
#define SHAPES_H
struct point;
struct point { int x; int y; };
union number { int i; float f; };
enum color { RED, GREEN };
typedef struct point point_t;
typedef int (*compare_fn)(const void *, const void *);
int add(int a, int b);
#endif
int add(int a, int b) {
  return a + b;
}
int *make(void) { return 0; }
static inline const char *label(int x) { return 0; }
int (*pick(void))(int) { return 0; }
struct point *origin(void) { return 0; }
int main(void) { return add(1, 2); }
";

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::imports::{extract_imports, reached_by_import};
    use crate::lang::detect_file_type_with_content;
    use crate::manifests::Manifests;
    use crate::parsed::parse;
    use crate::test_imports::{related, sources, write_tree};
    use crate::types::FileType;

    fn header(content: &str) -> FileType {
        detect_file_type_with_content(Path::new("x.h"), content)
    }

    /// Without what the macros stand for, the first two lines read as a
    /// variable `PURE` of the type `INLINE_IT`.
    #[test]
    fn a_macro_that_does_not_parse_is_no_variable() {
        let code = "INLINE_IT PURE\nint tail(void) { return 1; }\nint total;\n";
        let parsed = parse(code, Lang::C);
        let mut cursor = parsed.root().walk();
        let declarations = parsed.root().named_children(&mut cursor);
        let kept =
            declarations.filter(|node| node.kind() == "declaration" && defines_variables(*node));
        let lines: Vec<u32> = kept.map(line_of).collect();
        assert_eq!(lines, [3]);
    }

    #[test]
    fn a_header_holding_cpp_syntax_is_cpp() {
        for src in [
            "class Widget {\n};\n",
            "class EXPORT Widget : public Base {\n};\n",
            "namespace geo {\nint area();\n}\n",
            "namespace {\nint hidden;\n}\n",
            "template <typename T> T id(T x);\n",
            "struct S {\n public:\n  int x;\n};\n",
            "int geo::area() { return 1; }\n",
            "struct crate : public box {\n  int count;\n};\n",
            "struct crate : box { };\n",
            "struct crate final\n  : public box\n{\n};\n",
            "struct CORE_API crate : ns::box<int> { };\n",
            "enum class side { L, R };\n",
            "enum side : uint8 { L, R };\n",
            "struct crate {\n  virtual void open();\n};\n",
            "struct crate {\n  int count() const;\n};\n",
            "struct crate {\n  void open() override;\n};\n",
            "struct crate {\n  explicit crate(int count);\n};\n",
            "struct crate {\n  friend struct box;\n};\n",
            "void open(const crate &a);\n",
            "void open(int& a);\n",
            "bool operator==(crate a, crate b);\n",
            "crate operator+(crate a, crate b);\n",
            "using coin = int;\n",
            "using namespace std;\n",
            "USTRUCT()\nstruct crate { };\n",
        ] {
            for src in [src.to_owned(), src.replace('\n', "\r\n")] {
                assert_eq!(header(&src), FileType::Code(Lang::Cpp), "{src:?}");
            }
        }
    }

    #[test]
    fn a_header_without_cpp_syntax_stays_c() {
        for src in [
            C_DEFINITIONS_FIXTURE,
            // C++ words in comments, strings and as plain C identifiers.
            "/* class Widget { namespace x { template <T> */\nint f(void);\n",
            "// std::vector<int> and class Foo {\nint g(void);\n",
            "const char *s = \"namespace x { a::b }\";\n",
            "struct list *new, *class;\nint private;\n",
            "extern int count;\n",
            // A portable C header guards `extern "C"` for C++ includers; the
            // rest of it is C, and C identifiers such as `new` must stay C.
            "#ifdef __cplusplus\nextern \"C\" {\n#endif\nint f(void);\nstruct node *new;\n",
            "extern \"C\" {\nint f(void);\n}\n",
            // Each attribute in a C23 attribute list.
            "[[gnu::unused, gnu::cold]] int g(void);\n",
            "[[deprecated, gnu::cold]] int h(void);\n",
            // Bit-fields, and what only looks like a member or a reference.
            "struct a {\n  struct b c : BITS;\n  enum d e : ONE << 2;\n  enum d f : ONE < TWO;\n  int f;\n};\nstruct g { int h; };\n",
            "struct a {\n  int class : 1;\n  int operator : 2;\n  int virtual, explicit, friend, final;\n};\n",
            "int f(int operator, int override, int using);\n#define G(a, b) (operator == (a) & (b))\n",
            "int f(char *const);\nint operator[4];\nstatic int using = 1;\n",
            "#define MASK(x) (sizeof(int) & (x))\nint a = x & y;\n",
            "int UFUNCTION(int x);\nint UMETA(int x);\nint y = UPROPERTY(1);\n",
            "/* struct a : b { */\nconst char *s = \"struct a : b {\";\n",
        ] {
            for src in [src.to_owned(), src.replace('\n', "\r\n")] {
                assert_eq!(header(&src), FileType::Code(Lang::C), "{src:?}");
            }
        }
    }

    /// However a header is broken off or repeats itself, no part of it is
    /// read again for each type before it.
    #[test]
    fn a_malformed_header_is_read_a_few_times() {
        for part in [
            "struct a : b ",
            "enum a : b, ",
            "struct ",
            "enum a ",
            "class a ",
            "class a b ",
        ] {
            let text = part.repeat(100_000 / part.len());
            let read = work::of(|| has_cpp_syntax(&text));
            assert!(read <= 8 * text.len(), "{part:?}: {read} of {}", text.len());
        }
    }

    #[test]
    fn only_headers_are_judged_by_content() {
        let cpp = "class Widget {\n};\n";
        assert_eq!(
            detect_file_type_with_content(Path::new("x.c"), cpp),
            FileType::Code(Lang::C)
        );
        assert_eq!(
            detect_file_type_with_content(Path::new("x.hpp"), "int f(void);\n"),
            FileType::Code(Lang::Cpp)
        );
        assert_eq!(
            detect_file_type_with_content(Path::new("x.rs"), cpp),
            FileType::Code(Lang::Rust)
        );
    }

    /// The endings the documentation of GCC, Clang and MSVC gives C++, but
    /// those of a compiler's output (`.ii`), and whether they are a header's.
    #[test]
    fn a_file_the_compilers_take_for_cpp_is_cpp() {
        let sources = "cc cp cxx cpp CPP c++ C CC C++ CXX ccm cppm cxxm c++m ixx";
        let headers = "hh H hp hxx hpp HPP h++ tcc";
        for (endings, is_header) in [(sources, false), (headers, true)] {
            for ending in endings.split(' ') {
                let path = PathBuf::from(format!("a.{ending}"));
                assert_eq!(
                    detect_file_type_with_content(&path, "int f(void);\n"),
                    FileType::Code(Lang::Cpp),
                    "{ending}"
                );
                let manifests = Manifests::default();
                assert_eq!(
                    reached_by_import(&path, Lang::Cpp, &manifests),
                    is_header,
                    "{ending}"
                );
            }
        }
    }

    #[test]
    fn an_include_is_read_as_the_preprocessor_reads_its_line() {
        for (content, named) in [
            ("#include \"a.h\" // why\n", &["\"a.h\""][..]),
            ("#include <a.h> /* why */\n", &["<a.h>"]),
            ("#include /* why */ \"a.h\"\n", &["\"a.h\""]),
            ("#include\"a.h\"\n", &["\"a.h\""]),
            ("  #  include \"a.h\"\n", &["\"a.h\""]),
            ("#\tinclude\t<a.h>\r\n", &["<a.h>"]),
            ("#include \\\n  \"a.h\"\n", &["\"a.h\""]),
            ("#include \"a.h\"", &["\"a.h\""]),
            ("#include \"a.h\";\n", &["\"a.h\""]),
            ("#include \"a//b.h\"\n", &["\"a//b.h\""]),
            ("#import \"a.h\"\n", &["\"a.h\""]),
            // No path spelled out, and a path only the build's search finds.
            ("#include CONFIG_H\n#include AT(\"a.h\")\n", &[]),
            ("#include_next \"a.h\"\n#include_next <a.h>\n", &[]),
            ("/*\n#include \"a.h\"\n*/\n// #include \"b.h\"\n", &[]),
            ("#define X \\\n#include \"a.h\"\n", &[]),
        ] {
            for lang in [Lang::C, Lang::Cpp] {
                assert_eq!(sources(content, lang), named, "{lang:?} {content:?}");
            }
        }
        let raw = "auto s = R\"(\n#include \"a.h\"\n)\";\n";
        assert_eq!(sources(raw, Lang::Cpp), [""; 0]);
    }

    /// The preprocessor takes an include on any line, where the grammar has
    /// one only between statements.
    #[test]
    fn an_include_is_read_wherever_it_stands() {
        for content in [
            "#ifdef A\n@\n#endif\n",
            "#if A\n#else\n@\n#endif\n",
            "extern \"C\" {\n@\n}\n",
            "void f(void) {\n  if (x) {\n@\n  }\n}\n",
            "struct s {\n  int a;\n@\n};\n",
            "enum e {\n@\n};\n",
            "int t[] = {\n@\n};\n",
            "int t[] = {\n  1,\n@\n  2,\n};\n",
            "int x =\n@\n;\n",
            "int x = f(1,\n@\n);\n",
            "void f(int a,\n@\n);\n",
            "int f( { @@ )) }\n@\nstruct {{{\n",
        ] {
            for include in ["#include \"a.h\"", "# include \"a.h\" // why"] {
                let content = content.replace("\n@\n", &format!("\n{include}\n"));
                for lang in [Lang::C, Lang::Cpp] {
                    assert_eq!(sources(&content, lang), ["\"a.h\""], "{lang:?} {content:?}");
                }
            }
        }
    }

    #[test]
    fn an_include_on_two_lines_names_its_header_on_the_second() {
        let import = extract_imports(&parse("\n#include \\\n  \"a.h\"\n", Lang::C)).remove(0);
        assert_eq!((import.line, import.start_line, import.end_line), (3, 2, 3));
    }

    #[test]
    fn an_include_with_a_comment_finds_its_header() {
        let tmp = tempfile::tempdir().unwrap();
        write_tree(
            tmp.path(),
            &[
                ("util.h", ""),
                ("b.h", ""),
                (
                    "a.c",
                    "#include \"util.h\" // helpers\n#  include \"b.h\"\n#include <util.h>\n",
                ),
            ],
        );
        assert_eq!(related(tmp.path(), "a.c"), ["util.h", "b.h"]);
    }
}
