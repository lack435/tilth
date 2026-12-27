//! What a folder's name says of the files below it, in every language: the
//! one home of those names, for the ranking of a search and the overview.
//! Folders of tests are `tilth_core`'s to tell (`test_dir`), and those no walk
//! enters are in its `SKIP_DIRS`.

use std::ffi::OsStr;

/// What a file holds, the project's own code first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Holds {
    Code,
    /// Code that builds, checks or measures the project.
    Tooling,
    Generated,
    /// Code that shows how to use the project, or stands in for it in a test.
    Example,
    Docs,
    /// Other people's code.
    Vendored,
}

pub(crate) const NAMES: &[(Holds, &[&str])] = &[
    (
        Holds::Tooling,
        &[
            "script",
            "scripts",
            "tools",
            "bench",
            "benchmark",
            "benchmarks",
            ".github",
            ".vscode",
        ],
    ),
    (Holds::Generated, &["generated", "__generated__"]),
    (
        Holds::Example,
        &[
            "example",
            "examples",
            "sample",
            "samples",
            "fixture",
            "fixtures",
            "testdata",
            "mock",
            "mocks",
            "__mocks__",
            "stub",
            "stubs",
            "fake",
            "fakes",
        ],
    ),
    (Holds::Docs, &["doc", "docs", "docs_src", "documentation"]),
    (Holds::Vendored, &["venv"]),
];

impl Holds {
    /// What the files below a folder named `folder` hold. `None` for a name
    /// that says nothing.
    pub(crate) fn below(folder: &OsStr) -> Option<Self> {
        let mut rows = NAMES.iter();
        let row =
            rows.find(|(_, names)| names.iter().any(|name| folder.eq_ignore_ascii_case(name)));
        row.map(|&(holds, _)| holds)
    }
}

/// More names of folders that hold no code of the project's own: what a build
/// writes, and other people's code. The overview alone knows them.
const FOREIGN: &[&str] = &[
    "3rdparty",
    "binaries",
    "deriveddatacache",
    "extern",
    "external",
    "externals",
    "intermediate",
    "obj",
    "third-party",
    "third_party",
    "thirdparty",
];

/// Whether what is below a folder named `folder` is generated or other
/// people's code.
pub(crate) fn is_foreign(folder: &OsStr) -> bool {
    matches!(
        Holds::below(folder),
        Some(Holds::Generated | Holds::Vendored)
    ) || FOREIGN.iter().any(|name| folder.eq_ignore_ascii_case(name))
}
