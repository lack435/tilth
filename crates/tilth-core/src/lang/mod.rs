//! Languages: what a path, a name or a text says of the language of a
//! file. All that is true of one language alone is in the file of its name
//! here.

pub(crate) mod definitions;
pub(crate) mod detection;
pub(crate) mod entries;
pub(crate) mod import_rules;
pub(crate) mod macros;
pub(crate) mod test_calls;
pub(crate) mod treesitter;

pub(crate) mod spec;
pub(crate) mod table;

pub(crate) mod bash;
pub(crate) mod c;
pub(crate) mod cpp;
pub(crate) mod csharp;
pub(crate) mod dockerfile;
pub(crate) mod elixir;
pub(crate) mod go;
pub(crate) mod java;
pub(crate) mod javascript;
pub(crate) mod kotlin;
pub(crate) mod make;
pub(crate) mod php;
pub(crate) mod python;
pub(crate) mod ruby;
pub(crate) mod rust;
pub(crate) mod scala;
pub(crate) mod swift;
pub(crate) mod tsx;
pub(crate) mod typescript;

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::LazyLock;

use crate::data::DataFormat;
use crate::lang::detection::{
    is_generated_by_content, is_generated_code, is_lockfile, is_minified_by_content,
    is_minified_by_name, read_head,
};
use crate::lang::table::spec;
use crate::source::{MAX_DATA_SIZE, MAX_FILE_SIZE, OpenFile};
use crate::types::{FileType, Lang};

/// Extension → language lookup, built once from every `LangSpec.extensions`.
static EXT_TO_LANG: LazyLock<HashMap<&'static str, Lang>> = LazyLock::new(|| {
    let mut map = HashMap::new();
    for &lang in Lang::ALL {
        for &ext in spec(lang).extensions {
            map.entry(ext).or_insert(lang);
        }
    }
    map
});

/// Detect file type by extension, then by name.
pub fn detect_file_type(path: &Path) -> FileType {
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => {
            if let Some(&lang) = EXT_TO_LANG.get(ext) {
                return FileType::Code(lang);
            }
            // Non-code extensions stay enumerated here.
            match ext {
                "md" | "mdx" | "rst" => FileType::Markdown,
                "xml" | "ini" => FileType::StructuredData,
                "csv" | "tsv" => FileType::Tabular,
                "log" => FileType::Log,
                _ if DataFormat::of(path).is_some() => FileType::StructuredData,
                _ => FileType::Other,
            }
        }
        None => file_type_from_name(path),
    }
}

/// Detect a file's type from its path and content: [`detect_file_type`],
/// but for a name that languages share, which the content settles: a `.h`
/// header that holds C++ is C++. Use this wherever the content is parsed.
#[must_use]
pub fn detect_file_type_with_content(path: &Path, content: &str) -> FileType {
    match detect_file_type(path) {
        FileType::Code(lang) => FileType::Code(refine_lang(lang, path, content)),
        other => other,
    }
}

/// Settle the language the path gave `path` by its content, for a name that
/// languages share (`LangSpec::by_content`). The path decides every other.
#[must_use]
pub fn refine_lang(lang: Lang, path: &Path, content: &str) -> Lang {
    spec(lang)
        .by_content
        .map_or(lang, |by_content| by_content(path, content))
}

fn file_type_from_name(path: &Path) -> FileType {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return FileType::Other;
    };
    // Code filenames come from each language's `spec.filenames`.
    for &lang in Lang::ALL {
        if spec(lang).filenames.contains(&name) {
            return FileType::Code(lang);
        }
    }
    if name.starts_with(".env") {
        return FileType::StructuredData;
    }
    FileType::Other
}

/// Whether the file at `path`, of `len` bytes, is too large to parse or read
/// whole: over [`MAX_FILE_SIZE`], or over [`MAX_DATA_SIZE`] and no code that
/// people wrote. Only a file between the two is opened.
#[must_use]
pub fn is_too_large(path: &Path, len: u64) -> bool {
    let open = || OpenFile::open(path).ok().flatten();
    is_over_limit(path, len, || head_of(&mut open()?))
}

/// [`is_too_large`] for a `file` that is open, named `path`.
#[must_use]
pub fn is_open_too_large(path: &Path, file: &mut OpenFile) -> bool {
    is_over_limit(path, file.len(), || head_of(file))
}

/// The rule of [`is_too_large`]. `head` reads the first bytes of the file.
fn is_over_limit(path: &Path, len: u64, head: impl FnOnce() -> Option<Vec<u8>>) -> bool {
    len > MAX_FILE_SIZE || len > MAX_DATA_SIZE && !is_written_code(path, len, head)
}

fn head_of(file: &mut OpenFile) -> Option<Vec<u8>> {
    read_head(file.reader().ok()?).ok()
}

/// A file as a search across many reads it.
pub enum Whole {
    /// Its bytes.
    Read(Vec<u8>),
    /// It [`is_too_large`], so it was not read.
    TooLarge,
}

/// The file at `path`, read whole unless it [`is_too_large`], or `None` when
/// it is a pipe, socket or device. It is opened once for its length and its
/// bytes: on Windows an open costs more than the read of most source files.
///
/// # Errors
///
/// Returns the open's or the read's I/O error.
pub(crate) fn read_whole(path: &Path) -> io::Result<Option<Whole>> {
    let file = OpenFile::open(path)?;
    file.map(|mut file| read_open_whole(path, &mut file))
        .transpose()
}

/// `read_whole` for a `file` that is open, named `path`.
///
/// # Errors
///
/// Returns the read's I/O error.
pub fn read_open_whole(path: &Path, file: &mut OpenFile) -> io::Result<Whole> {
    if is_open_too_large(path, file) {
        return Ok(Whole::TooLarge);
    }
    file.read_all().map(Whole::Read)
}

/// Whether the name of the file at `path`, of `len` bytes, says that a tool
/// wrote it: the one rule for reads, searches and diffs. A lockfile is
/// generated at any size. Code named as generators name it, `Foo.gen.cpp`, is
/// what a project's own code calls, so it counts as any other until it is over
/// [`MAX_DATA_SIZE`].
#[must_use]
pub fn is_generated(path: &Path, len: u64) -> bool {
    let name = path.file_name().and_then(|name| name.to_str());
    name.is_some_and(|name| {
        let is_large_code =
            || len > MAX_DATA_SIZE && matches!(detect_file_type(path), FileType::Code(_));
        is_lockfile(name) || is_generated_code(name) && is_large_code()
    })
}

/// Whether the file at `path`, over [`MAX_DATA_SIZE`], is code, and neither its name nor its first
/// bytes say that a machine wrote it.
fn is_written_code(path: &Path, len: u64, head: impl FnOnce() -> Option<Vec<u8>>) -> bool {
    let is_code = matches!(
        detect_file_type(path),
        FileType::Code(lang) if outline_language(lang).is_some()
    );
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if !is_code || is_generated(path, len) || is_minified_by_name(name) {
        return false;
    }
    head().is_some_and(|head| !is_generated_by_content(&head) && !is_minified_by_content(&head))
}

/// Get the tree-sitter Language for a given Lang variant.
pub fn outline_language(lang: Lang) -> Option<tree_sitter::Language> {
    spec(lang).grammar.map(Into::into)
}

/// The test convention `path` follows, or `None` when it is no test file.
/// A file is a test by its language's test-file name (`*_test.go`,
/// `test_*.py`) or by a test directory (`tests/`, `src/test/`) below
/// `scope`, the directory it was found under; a directory above `scope`
/// never counts. The convention comes back as written: `*_test.go`, `tests/`.
///
/// A test inside an application file, such as a Rust `#[cfg(test)]` module,
/// is a fact about its lines, which `TestRules::in_source` answers.
#[must_use]
pub fn test_convention(path: &Path, scope: &Path) -> Option<&'static str> {
    test_name(path).or_else(|| {
        let lang = match detect_file_type(path) {
            FileType::Code(lang) => Some(lang),
            _ => None,
        };
        let dirs = path.strip_prefix(scope).ok()?.parent()?;
        // The outermost that follows one names it.
        dirs.ancestors()
            .filter_map(|dir| test_dir(dir, lang))
            .last()
    })
}

/// Whether `path` is a test file: by its name, as its language's tools find
/// tests (`*_test.go`, `test_*.py`), or by a test directory (`tests/`,
/// `src/test/`) below `scope`, the directory it was found under.
#[must_use]
pub fn is_test_file(path: &Path, scope: &Path) -> bool {
    test_convention(path, scope).is_some()
}

/// The test convention the directory `dir` follows for a file of `lang`, by
/// its own name. In every language, and for a file in none, that is `tests/`
/// (Rust, Python, PHP), `test/` (JavaScript, Ruby, Elixir, and the `src/test/`
/// of Java, Kotlin and Scala), `spec/` (Ruby) or `specs/`, `__tests__/`
/// (JavaScript), `Tests/` (Swift), `Test/` or `*.Tests/` (C#). A language adds
/// its own (`TestRules::directory`): Kotlin's `commonTest/`, and Scala's
/// `src/it/scala/`, which the folders above it tell too.
#[must_use]
pub fn test_dir(dir: &Path, lang: Option<Lang>) -> Option<&'static str> {
    let name = dir.file_name()?.to_str()?;
    match name {
        "tests" => Some("tests/"),
        "test" => Some("test/"),
        "spec" => Some("spec/"),
        "specs" => Some("specs/"),
        "__tests__" => Some("__tests__/"),
        "Tests" => Some("Tests/"),
        "Test" => Some("Test/"),
        _ if name.ends_with(".Tests") => Some("*.Tests/"),
        _ => (spec(lang?).tests.directory)(dir),
    }
}

/// The test-file name of `path`'s language that its name follows. Languages
/// whose tooling finds tests by directory alone have none.
fn test_name(path: &Path) -> Option<&'static str> {
    let FileType::Code(lang) = detect_file_type(path) else {
        return None;
    };
    let stem = path.file_stem()?.to_str()?;
    let extension = path.extension()?.to_str()?;
    (spec(lang).tests.file_name)(stem, extension)
}

/// Find the nearest package root by looking for manifest files.
///
/// The manifest list is aggregated from every language's `spec.manifests`. A
/// directory is a package root if it contains *any* manifest; order is
/// irrelevant because the matched directory is returned regardless of which
/// manifest hit.
#[must_use]
pub fn package_root(path: &Path) -> Option<&Path> {
    manifest_root(path, Lang::ALL)
}

/// The nearest directory at or above `path` that holds a manifest of one of
/// `langs`: `Cargo.toml` alone finds a file's Cargo package.
pub(crate) fn manifest_root<'a>(path: &'a Path, langs: &[Lang]) -> Option<&'a Path> {
    path.ancestors().find(|dir| {
        langs
            .iter()
            .flat_map(|&lang| spec(lang).manifests)
            .any(|manifest| dir.join(manifest).exists())
    })
}

#[cfg(test)]
mod tests {
    use super::{detect_file_type, is_test_file, test_name};
    use crate::outline::outline_entries;
    use crate::parsed::parse;
    use crate::types::{FileType, Lang};
    use std::path::{MAIN_SEPARATOR_STR, Path, PathBuf};

    /// The names a language gives its files beside its usual ending, and what
    /// the outline of one says it defines.
    #[test]
    fn a_file_named_as_its_language_names_files_is_outlined() {
        let function = "export function run() {}\n";
        for (name, lang, text, defined) in [
            ("a.mjs", Lang::JavaScript, function, "run"),
            ("a.cjs", Lang::JavaScript, "function run() {}\n", "run"),
            ("a.mts", Lang::TypeScript, function, "run"),
            ("a.cts", Lang::TypeScript, function, "run"),
            (
                "a.d.mts",
                Lang::TypeScript,
                "export interface Opts {}\n",
                "Opts",
            ),
            ("a.es6", Lang::JavaScript, function, "run"),
            ("a.pyw", Lang::Python, "def run(): pass\n", "run"),
            ("a.rake", Lang::Ruby, "def run\nend\n", "run"),
            ("rakefile", Lang::Ruby, "def run\nend\n", "run"),
            ("a.gemspec", Lang::Ruby, "def run\nend\n", "run"),
            ("Gemfile", Lang::Ruby, "def run\nend\n", "run"),
            ("config.ru", Lang::Ruby, "class App\nend\n", "App"),
            ("a.podspec", Lang::Ruby, "def run\nend\n", "run"),
            ("Podfile", Lang::Ruby, "def run\nend\n", "run"),
            ("a.sbt", Lang::Scala, "lazy val core = project\n", "core"),
            (
                "a.mill",
                Lang::Scala,
                "object core extends Module\n",
                "core",
            ),
            ("a.ixx", Lang::Cpp, "void run() {}\n", "run"),
            (
                "a.phpt",
                Lang::Php,
                "--FILE--\n<?php\nfunction run() {}\n?>\n",
                "run",
            ),
            ("a.ksh", Lang::Bash, "function run {\n  :\n}\n", "run"),
            (".bash_login", Lang::Bash, "run() { :; }\n", "run"),
            (".bash_logout", Lang::Bash, "run() { :; }\n", "run"),
        ] {
            assert_eq!(
                detect_file_type(Path::new(name)),
                FileType::Code(lang),
                "{name}"
            );
            let entries = outline_entries(&parse(text, lang));
            let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
            assert_eq!(names, [defined], "{name}");
        }
    }

    #[test]
    fn a_makefile_or_a_dockerfile_is_known_by_each_of_its_names() {
        for (name, lang) in [
            ("GNUmakefile", Lang::Make),
            ("makefile", Lang::Make),
            ("Makefile", Lang::Make),
            ("rules.mk", Lang::Make),
            ("Dockerfile", Lang::Dockerfile),
            ("web.Dockerfile", Lang::Dockerfile),
        ] {
            assert_eq!(
                detect_file_type(Path::new(name)),
                FileType::Code(lang),
                "{name}"
            );
        }
    }

    /// Each language's test-file forms, one row per form, relative to a
    /// scope that itself sits under a `tests` folder.
    #[test]
    fn test_files_follow_each_languages_tooling() {
        let scope = Path::new(MAIN_SEPARATOR_STR)
            .join("work")
            .join("tests")
            .join("proj");
        let under = |rel: &str| scope.join(rel.split('/').collect::<PathBuf>());
        for (rel, is_test) in [
            ("pkg/server_test.go", true),
            ("tests/cli.rs", true),
            ("crates/core/tests/api.rs", true),
            ("test_app.py", true),
            ("app_test.py", true),
            ("conftest.py", true),
            ("tests/helpers.py", true),
            ("src/greet.test.ts", true),
            ("src/greet.spec.js", true),
            ("src/greet_test.ts", true),
            ("src/greet_spec.jsx", true),
            ("src/greet.test.mjs", true),
            ("src/greet.spec.cts", true),
            ("test.js", true),
            ("spec.js", true),
            ("src/greet-test.js", true),
            ("src/test-greet.mjs", true),
            ("src/__tests__/greet.tsx", true),
            ("test/greet.mjs", true),
            ("src/test/java/acme/AppTest.java", true),
            ("src/test/kotlin/AppTest.kt", true),
            ("src/test/scala/AppSpec.scala", true),
            ("spec/models/user_spec.rb", true),
            ("lib/user_spec.rb", true),
            ("test/models/user_test.rb", true),
            ("lib/user_test.rb", true),
            ("PrimeService.Tests/PrimeService_IsPrimeShould.cs", true),
            ("tests/Unit/UserTest.php", true),
            ("test/greeter_test.exs", true),
            ("lib/greeter_test.exs", true),
            ("Tests/AppTests/AppTests.swift", true),
            ("cli.bats", true),
            ("Zend/closure_001.phpt", true),
            ("src/commonTest/kotlin/AppTest.kt", true),
            ("src/androidTestDebug/kotlin/AppTest.kt", true),
            ("src/integrationTest/java/acme/AppIT.java", true),
            ("integrationTests/java/acme/AppIT.java", true),
            ("src/testFixtures/java/acme/Orders.java", true),
            ("core/testSlow/src/Slow.scala", true),
            ("core/src/it/scala/acme/Db.scala", true),
            ("specs/greet.cs", true),
            ("Test/Greet.cs", true),
            ("NewTypesTests/PetTests.cs", true),
            ("AppUITests/LaunchCase.swift", true),
            ("main.py", false),
            ("src/main.rs", false),
            ("src/tests.rs", false),
            ("src/test_utils.rs", false),
            ("src/parser_test.rs", false),
            ("benches/parse.rs", false),
            ("src/latest/a.py", false),
            ("src/contest.py", false),
            ("src/attest.ts", false),
            ("src/greet.test.d/index.ts", false),
            ("src/main/java/acme/TestUtils.java", false),
            ("lib/greeter_test.ex", false),
            ("lib/greeter.exs", false),
            ("app/models/user.rb", false),
            ("spec.md", false),
            ("src/latest/kotlin/App.kt", false),
            ("src/commonMain/kotlin/App.kt", false),
            ("orders-test/src/main/kotlin/App.kt", false),
            ("src/main/java/acme/test_utils/App.java", false),
            ("src/abTest/index.ts", false),
            ("src/contest-page.ts", false),
            ("src/it/unibo/App.scala", false),
            ("src/main/scala/it/scala/App.scala", false),
            ("Contests/Contest.cs", false),
            ("testdata/proto/a.pb.go", false),
        ] {
            assert_eq!(is_test_file(&under(rel), &scope), is_test, "{rel}");
        }
        let elsewhere = Path::new(MAIN_SEPARATOR_STR)
            .join("elsewhere")
            .join("tests");
        assert!(!is_test_file(&elsewhere.join("a.py"), &scope));
        assert!(is_test_file(&elsewhere.join("test_a.py"), &scope));
    }

    /// The convention the overview prints for a project's tests.
    #[test]
    fn a_test_file_shows_the_convention_its_name_follows() {
        for (name, convention) in [
            ("a_test.go", "*_test.go"),
            ("test_a.py", "test_*.py"),
            ("a_test.py", "*_test.py"),
            ("conftest.py", "conftest.py"),
            ("test.js", "test.*"),
            ("spec.ts", "spec.*"),
            ("a.test.tsx", "*.test.*"),
            ("a.spec.js", "*.spec.*"),
            ("a_test.ts", "*_test.*"),
            ("a_spec.js", "*_spec.*"),
            ("a-test.js", "*-test.*"),
            ("test-a.js", "test-*.*"),
            ("a_spec.rb", "*_spec.rb"),
            ("a_test.rb", "*_test.rb"),
            ("a_test.exs", "*_test.exs"),
            ("a.bats", "*.bats"),
            ("a.phpt", "*.phpt"),
        ] {
            assert_eq!(test_name(Path::new(name)), Some(convention), "{name}");
        }
    }
}
