//! C++ language spec.

use tree_sitter::Node;

use crate::lang::c::{STANDARD_HEADERS, defines_variables, is_prototype, takes_names, variables};
use crate::lang::definitions::{Definitions, Difference, Row, Thing};
use crate::lang::macros::misread;
use crate::lang::spec::{
    Bases, CallForms, EntryRules, LangSpec, NameRule, OutlineWords, OwnObject, SiblingRules,
    StdlibRule, StripFamily, TestRules,
};
use crate::lang::treesitter::{
    PASS_THROUGH_KINDS, declarators, declared_name, declares_function, extract_definition_name,
    first_line, has_child,
};
use crate::types::Lang;

/// Every plain and member name; `callee_is_call` keeps the ones a call calls.
const CALLEE_QUERY: &str = concat!("(identifier) @callee\n", "(field_identifier) @callee\n");

const SIBLING_QUERY: &str = "(field_expression argument: (this) field: (field_identifier) @ref)\n";

/// Keep a name that is what a call's `function` names. C++ wraps that name
/// in a node per way of reaching it: `Ledger::forge()` and `a::b::f()` in
/// `qualified_identifier`s (nested once per scope), `f<int>()` in a
/// `template_function`, `book.settle()` and `p->settle()` in a
/// `field_expression`, `book.template f<int>()` in a `dependent_name` over a
/// `template_method`. Walking up through each wrapper, by the child that
/// holds the name, reaches the call from all of them, at any depth; a name in
/// any other place (the `book` of `book.settle()`, an argument) is not the
/// callee.
fn callee_is_call(node: &Node, _content: &[u8]) -> bool {
    let mut name = *node;
    while let Some(parent) = name.parent() {
        let holds_name = match parent.kind() {
            "call_expression" => return parent.child_by_field_name("function") == Some(name),
            "field_expression" => parent.child_by_field_name("field"),
            "qualified_identifier" | "template_function" | "template_method" => {
                parent.child_by_field_name("name")
            }
            "dependent_name" => parent.named_child(0),
            _ => return false,
        };
        if holds_name != Some(name) {
            return false;
        }
        name = parent;
    }
    false
}

/// The class whose body `node` sits in, through any `template <...>` or
/// preprocessor conditional around it.
fn class_around(node: Node) -> Option<Node> {
    let mut parent = node.parent();
    while let Some(p) = parent.filter(|p| PASS_THROUGH_KINDS.contains(&p.kind())) {
        parent = p.parent();
    }
    parent
        .filter(|p| p.kind() == "field_declaration_list")?
        .parent()
}

fn is_member(node: Node) -> bool {
    class_around(node).is_some()
}

/// The name of a constructor, a destructor or a member template declared in
/// its class. With no type and a plain name it is a constructor if the name
/// is the class's, and else a macro call: `DECLARE_CALL(run, int());`.
fn member_name(node: Node, lines: &[&str]) -> Option<String> {
    let name = extract_definition_name(node, lines)?;
    let is_plain = declared_name(node.child_by_field_name("declarator")?).kind() == "identifier";
    if !is_plain || node.child_by_field_name("type").is_some() {
        return Some(name);
    }
    // Behind a scope (`a::B`) and before template arguments (`B<int>`).
    let mut class = class_around(node)?.child_by_field_name("name")?;
    while let Some(inner) = class.child_by_field_name("name") {
        class = inner;
    }
    (first_line(class, lines) == name).then_some(name)
}

/// Whether prototype `node` may as well define a variable by its constructor,
/// as `FBox lid(low, high);` does. A header says how other files call a
/// function, and seldom defines a variable that is not `const`. One that is
/// `extern` is defined elsewhere, without arguments here.
fn may_be_variable(node: Node, lines: &[&str]) -> bool {
    let declarator = node.child_by_field_name("declarator");
    let takes_any = |declarator: Node| {
        let parameters = declarator.child_by_field_name("parameters");
        parameters.is_some_and(|parameters| parameters.named_child_count() > 0)
    };
    // One of a pointer, or with a `noexcept` behind it, declares a function.
    let is_plain = declarator.is_some_and(|declarator| {
        declarator.kind() == "function_declarator"
            && declarator.named_child_count() == 2
            && takes_any(declarator)
    });
    let returns = node.child_by_field_name("type").map(|node| node.kind());
    let is_template = node
        .parent()
        .is_some_and(|around| around.kind() == "template_declaration");
    is_plain
        && takes_names(node)
        && returns != Some("primitive_type")
        && !is_template
        && !first_line(node, lines).starts_with("extern")
        && (["type_qualifier", "storage_class_specifier"]
            .iter()
            .any(|kind| has_child(node, kind))
            || !is_in_header(node, lines))
}

/// Whether the file of `node` opens as a header does.
fn is_in_header(node: Node, lines: &[&str]) -> bool {
    let root = std::iter::successors(Some(node), Node::parent).last();
    let first = root.and_then(|root| {
        let mut cursor = root.walk();
        root.named_children(&mut cursor)
            .find(|node| node.kind() != "comment")
    });
    first.is_some_and(|first| {
        let line = first_line(first, lines);
        ["#pragma once", "#ifndef", "#if !defined"]
            .iter()
            .any(|opens| line.starts_with(opens))
    })
}

const DEFINES: Definitions = Definitions::by_kind(&[
    Row::new("function_definition", Thing::Constructor).when(is_constructor),
    Row::new("function_definition", Thing::Function),
    Row::new("class_specifier", Thing::Class),
    Row::new("struct_specifier", Thing::Struct),
    Row::new("union_specifier", Thing::Union),
    Row::new("enum_specifier", Thing::Enum),
    Row::new("type_definition", Thing::Type).binding(declarators, |_, _| true),
    Row::new("alias_declaration", Thing::Type),
    Row::new("namespace_definition", Thing::Module),
    Row::new("preproc_def", Thing::Define),
    Row::new("preproc_function_def", Thing::Macro),
    Row::new("field_declaration", Thing::Signature).when(declares_function),
    Row::new("field_declaration", Thing::Field).binding(declarators, |_, _| true),
    Row::new("enumerator", Thing::Field),
    Row::new("declaration", Thing::Signature)
        .when(is_member)
        .named(member_name)
        .differs(&[Difference::FreeAtTop]),
    Row::new("declaration", Thing::Signature)
        .when_marked(|node, lines| is_prototype(node, lines) && !may_be_variable(node, lines))
        .differs(&[Difference::Prototype, Difference::FreeAtTop]),
    // Elsewhere it can also be a `friend` that names a function of another
    // scope.
    Row::new("declaration", Thing::Variable)
        .when(defines_variables)
        .binding(variables, |_, _| true)
        .differs(&[Difference::FreeAtTop]),
]);

/// Whether function `node` is a constructor. A destructor and a conversion
/// have no return type either, and a name of another kind; a macro such as
/// `TEST(a, b) {}` reads as one outside any class.
fn is_constructor(node: Node) -> bool {
    let name = node
        .child_by_field_name("declarator")
        .filter(|declarator| declarator.kind() == "function_declarator")
        .and_then(|declarator| declarator.child_by_field_name("declarator"));
    node.child_by_field_name("type").is_none()
        && name.is_some_and(|name| {
            declared_name(name).kind() == "identifier"
                && (name.kind() == "qualified_identifier" || is_member(node))
        })
}

pub(crate) const SPEC: LangSpec = LangSpec {
    display: "C++",
    // The endings the documentation of GCC ("Options Controlling the Kind of
    // Output"), Clang ("Standard C++ Modules", and the driver's table of
    // types) and MSVC (`/interface`) gives C++.
    extensions: &[
        "cpp", "hpp", "cc", "cxx", "hh", "hxx", "h++", "hp", "tcc", "c++", "cp", "ccm", "cppm",
        "cxxm", "c++m", "ixx", "C", "CC", "CPP", "CXX", "C++", "H", "HPP",
    ],
    filenames: &[],
    by_content: None,
    macros: Some(misread),
    compile_target: false,
    grammar: Some(tree_sitter_cpp::LANGUAGE),
    callee_query: Some(CALLEE_QUERY),
    siblings: Some(SiblingRules {
        query: SIBLING_QUERY,
        own: OwnObject::InQuery,
    }),
    stdlib: StdlibRule::Paths(STANDARD_HEADERS),
    manifests: &[],
    defines: DEFINES,
    entries: EntryRules {
        // A constructor's code starts at its initializers.
        bodies: &["field_initializer_list"],
        ..crate::lang::c::ENTRIES
    },
    imports: crate::lang::c::IMPORTS,
    names: NameRule::PLAIN,
    line_comment: "//",
    strip_family: Some(StripFamily::CppC),
    callee_filter: Some(callee_is_call),
    calls_into: &[Lang::C],
    call_forms: CallForms {
        own: &["this"],
        members_bare: true,
        dot_follows_value: true,
        macros_open_scopes: true,
        bases: Bases::Typed(&["base_class_clause"]),
        ..CallForms::PLAIN
    },
    tests: TestRules::BY_DIRECTORY,
    words: OutlineWords::COMMON,
};

/// C++ definitions of every shape the outline and symbol search must see:
/// a reference return type, in-class methods (destructor, operator), out-of-class
/// `Type::name` definitions, nested namespaces, templates, an `extern "C"`
/// block, a type alias and a scoped enum, the in-class declarations (lines 4
/// and 8) and a prototype in a namespace (line 14). The forward `class
/// Forward;` (line 12) must not count as a definition. Shared by the
/// C++ tests in `outline`, `search::symbol` and `search::scope`.
#[cfg(any(test, feature = "test-fixtures"))]
pub const CPP_DEFINITIONS_FIXTURE: &str = "int &ref(int &x) { return x; }
class Shape {
 public:
  Shape();
  ~Shape() {}
  int area() const { return 0; }
  bool operator==(const Shape &) const { return true; }
  int sides();
};
Shape::Shape() {}
int Shape::sides() { return 4; }
class Forward;
namespace geo {
namespace detail { int helper(); }
int detail::helper() { return 1; }
template <typename T> T biggest(T a, T b) { return a; }
struct Box {
  int volume() { return 1; }
};
}
template <> int geo::biggest<int>(int a, int b) { return a; }
extern \"C\" { int c_entry(void) { return 0; } }
using Size = unsigned long;
enum class Mode { On, Off };
";

#[cfg(test)]
mod tests {
    use crate::lang::definitions::{Definition, Reader};
    use crate::lang::table::spec;
    use crate::lang::treesitter::nodes;
    use crate::outline::entries_of;
    use crate::parsed::parse;
    use crate::types::Lang;

    /// The names of the prototypes in `text`.
    fn prototypes(text: &str, lang: Lang) -> Vec<String> {
        let parsed = parse(text, lang);
        let lines = parsed.lines();
        let read = |node| spec(lang).defines.read(node, &lines, Reader::Search);
        let found = nodes(parsed.root()).filter_map(read);
        let found = found.filter(Definition::is_prototype);
        found.map(|found| found.name().to_owned()).collect()
    }

    fn assert_prototypes(cases: &[(&str, &[&str])], lang: Lang) {
        for (text, expected) in cases {
            for text in [(*text).to_owned(), text.replace('\n', "\r\n")] {
                assert_eq!(prototypes(&text, lang), *expected, "{lang:?}: {text:?}");
            }
        }
    }

    #[test]
    fn a_prototype_is_a_definition_and_a_variable_or_a_call_is_none() {
        assert_prototypes(
            &[
                (
                    "CORE_API FQuat QuatFrom(const FVector& In,\n\tEOrder Order = EOrder::XYZ);\n",
                    &["QuatFrom"],
                ),
                ("template <typename T>\nT Clamp01(T Value);\n", &["Clamp01"]),
                ("template <typename T> T Clamp01(T);\n", &["Clamp01"]),
                (
                    "namespace shop {\nnamespace { int run(); }\nint* find(Coin);\n}\n",
                    &["run", "find"],
                ),
                (
                    "#ifdef A\nextern \"C\" {\nint run(void);\n}\n#endif\n",
                    &["run"],
                ),
                (
                    "auto run(int a) -> int;\nBox make(Box) noexcept;\n",
                    &["run", "make"],
                ),
                (
                    "bool operator==(const Box& a, const Box& b);\n",
                    &["operator=="],
                ),
                // A header has few variables, and a source file many.
                (
                    "#pragma once\nBox make(Coin);\nBox top();\nextern Box lid(Coin);\n",
                    &["make", "top", "lid"],
                ),
                (
                    "#pragma once\nstatic Box lid(low, high);\nconst Box lid(low, high);\n",
                    &[],
                ),
                (
                    "Box lid(low, high);\nBox lid(1, 2);\nBox lid(a.b, &c);\n",
                    &[],
                ),
                (
                    "void run()\n{\n\tBox lid(low, high);\n\tint other(int a);\n}\n",
                    &[],
                ),
                (
                    "DECLARE_IT(A, B);\nDECLARE_IT(A)\nstatic DEFINE_LOCK(till);\n",
                    &[],
                ),
                ("int DECLARE(run)(int a);\nint Till::run(int a);\n", &[]),
                ("int (*run)(int a);\ntypedef int run_fn(int a);\n", &[]),
                (
                    "class Till\n{\n\tint run(int a);\n\tfriend int pal(Till& a);\n};\n",
                    &[],
                ),
            ],
            Lang::Cpp,
        );
        assert_prototypes(
            &[
                (
                    "int run(void);\nextern struct till *find(struct till *);\n",
                    &["run", "find"],
                ),
                (
                    "static DEFINE_LOCK(till);\ncoin DECL run (IN coin a);\n",
                    &[],
                ),
                (
                    "int DECL run(int a);\ncoin DECL run(int a);\n",
                    &["run", "run"],
                ),
                ("void run(void) { int other(int a); }\n", &[]),
            ],
            Lang::C,
        );
    }

    #[test]
    fn a_prototype_is_listed_where_its_body_is_not_beside_it() {
        let text = "int run(int a);\nint open(int a);\nint run(int a) { return a; }\n";
        for lang in [Lang::C, Lang::Cpp] {
            let entries = entries_of(text, lang).into_iter();
            let listed: Vec<_> = entries
                .map(|e| (e.name, e.start_line, e.bodiless))
                .collect();
            let expected = [("open", 2, true), ("run", 3, false)];
            assert_eq!(
                listed,
                expected.map(|(name, line, bodiless)| (name.to_owned(), line, bodiless))
            );
        }
    }
}
