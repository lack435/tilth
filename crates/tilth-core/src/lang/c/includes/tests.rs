use std::path::Path;

use super::*;
use crate::lang::import_rules::Binding;
use crate::test_imports::write_tree;
use crate::test_paths::relative;

/// What the include `path` in `file` of `root` came to, relative to `root`:
/// the file, or those that are equally near after a `?`. Empty for none.
fn resolved(root: &Path, scope: Option<&Path>, file: &str, path: &str) -> String {
    let within = |scope| Manifests::within(scope, &Flag::default());
    let manifests = scope.map_or_else(Manifests::default, within);
    let import = Import {
        source: format!("\"{path}\""),
        line: 1,
        start_line: 1,
        end_line: 1,
        bindings: vec![Binding::Glob],
    };
    let file = &root.join(file);
    let unclear = may_name(&import, file, &manifests);
    let shown = |files: &[PathBuf]| {
        let files = files.iter().map(|file| relative(file, root));
        files.collect::<Vec<_>>().join(" ")
    };
    match included_file(&Reference::from(import), file, &manifests) {
        Some(Target::Files(files)) => shown(&files),
        Some(_) => panic!("an include names files"),
        None if unclear.is_empty() => String::new(),
        None => format!("? {}", shown(&unclear)),
    }
}

/// Writes `files`, empty, and asserts what each include of `rows`, as the
/// including file, the path and what it names, comes to in a search of them.
fn assert_resolves(files: &[&str], rows: &[(&str, &str, &str)]) {
    let tmp = tempfile::tempdir().unwrap();
    let files: Vec<(&str, &str)> = files.iter().map(|file| (*file, "")).collect();
    write_tree(tmp.path(), &files);
    for (file, path, want) in rows {
        let found = resolved(tmp.path(), Some(tmp.path()), file, path);
        assert_eq!(found, *want, "{path} in {file}");
    }
}

#[test]
fn an_include_is_found_from_a_folder_above_or_an_include_folder_there() {
    assert_resolves(
        &[
            "include/shop/till.h",
            "inc/shop/coin.h",
            "src/db/row.h",
            "src/shop/tax.h",
            "shop/tax.h",
            "till.h",
            "include/common.h",
            "src/inc/shared.h",
        ],
        &[
            // A name alone, in the folders that hold headers.
            ("src/db/row.c", "common.h", "include/common.h"),
            ("src/db/row.c", "shared.h", "src/inc/shared.h"),
            ("src/db/row.c", "shop/till.h", "include/shop/till.h"),
            ("main.c", "shop/till.h", "include/shop/till.h"),
            ("src/db/row.c", "shop/coin.h", "inc/shop/coin.h"),
            ("src/db/row.c", "db/row.h", "src/db/row.h"),
            // The nearer of two.
            ("src/db/row.c", "shop/tax.h", "src/shop/tax.h"),
            // Another folder's file of the same name is likely not it.
            ("src/db/row.c", "till.h", ""),
            ("src/db/row.c", "./till.h", ""),
            // Told from the file's own folder, and from no other.
            ("src/db/row.c", "../../till.h", "till.h"),
            ("src/db/row.c", "../shop/till.h", ""),
        ],
    );
}

#[test]
fn a_header_in_two_include_folders_at_one_level_is_unclear() {
    assert_resolves(
        &["include/shop/till.h", "inc/shop/till.h"],
        &[(
            "src/a.c",
            "shop/till.h",
            "? inc/shop/till.h include/shop/till.h",
        )],
    );
}

#[test]
fn a_climb_ends_at_the_repository_or_the_scope_and_after_a_few_folders() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_tree(
        root,
        &[
            ("shop/till.h", ""),
            ("repo/.git/HEAD", ""),
            ("repo/shop/tax.h", ""),
            ("plain/shop/tax.h", ""),
        ],
    );
    let plain = root.join("plain");
    for (scope, file, path, want) in [
        (Some(root), "repo/src/a.c", "shop/till.h", ""),
        (Some(root), "repo/src/a.c", "shop/tax.h", "repo/shop/tax.h"),
        (None, "repo/src/a.c", "shop/tax.h", "repo/shop/tax.h"),
        // A narrow scope hides nothing of the file's repository.
        (
            Some(&*root.join("repo/src")),
            "repo/src/a.c",
            "shop/tax.h",
            "repo/shop/tax.h",
        ),
        (Some(&*plain), "plain/src/a.c", "shop/till.h", ""),
        (
            Some(&*plain),
            "plain/src/a.c",
            "shop/tax.h",
            "plain/shop/tax.h",
        ),
        (
            Some(&*plain),
            "plain/1/2/3/4/a.c",
            "shop/tax.h",
            "plain/shop/tax.h",
        ),
        (Some(&*plain), "plain/1/2/3/4/5/a.c", "shop/tax.h", ""),
        // A scope that does not hold the file says nothing of it.
        (Some(&*root.join("repo")), "plain/src/a.c", "shop/tax.h", ""),
    ] {
        assert_eq!(resolved(root, scope, file, path), want, "{path} in {file}");
    }
}

/// An engine with a game beside it, each with a plugin.
const UNREAL: &[&str] = &[
    "Engine/Source/Runtime/Ui/Ui.Build.cs",
    "Engine/Source/Runtime/Ui/Public/Widgets/Panel.h",
    "Engine/Source/Runtime/Ui/Public/UiMinimal.h",
    "Engine/Source/Runtime/Ui/Private/Widgets/Hidden.h",
    "Engine/Source/Runtime/Ui/Classes/Widgets/Old.h",
    "Engine/Source/Runtime/Ui/Internal/Widgets/Inner.h",
    "Engine/Source/Runtime/Net/Net.Build.cs",
    "Engine/Source/Runtime/Net/Public/Shared/Log.h",
    "Engine/Source/Editor/Tool/Tool.Build.cs",
    "Engine/Source/Editor/Tool/Public/Shared/Log.h",
    "Engine/Plugins/Fx/Sparks/Sparks.uplugin",
    "Engine/Plugins/Fx/Sparks/Source/Sparks/Sparks.Build.cs",
    "Engine/Plugins/Fx/Sparks/Source/Sparks/Public/Spark.h",
    "Game/Game.uproject",
    "Game/Source/Shop/Shop.Build.cs",
    "Game/Source/Shop/Public/Till.h",
    "Game/Source/Shop/Public/Twice.h",
    "Game/Source/Shop/Private/Twice.h",
    "Game/Source/Shop/Private/Rows/Row.h",
    "Game/Source/Shop/Loose.h",
    "Game/Source/Bank/Bank.Build.cs",
    "Game/Source/Bank/Public/Shared/Log.h",
    "Game/Source/Bank/Public/Vault/Door.h",
    "Game/Source/Depot/Depot.Build.cs",
    "Game/Source/Depot/Public/Vault/Door.h",
    "Game/Plugins/Coins/Coins.uplugin",
    "Game/Plugins/Coins/Source/Coins/Coins.Build.cs",
    "Game/Plugins/Coins/Source/Coins/Public/Coin.h",
    "Other/Other.uproject",
    "Other/Source/Other/Other.Build.cs",
    "Other/Source/Other/Public/Foreign.h",
];

#[test]
fn a_module_includes_from_its_own_folders() {
    let cpp = "Game/Source/Shop/Private/Deep/Down/In/The/Tree/A.cpp";
    assert_resolves(
        UNREAL,
        &[
            (cpp, "Till.h", "Game/Source/Shop/Public/Till.h"),
            (cpp, "Rows/Row.h", "Game/Source/Shop/Private/Rows/Row.h"),
            (cpp, "Loose.h", "Game/Source/Shop/Loose.h"),
            (
                cpp,
                "Twice.h",
                "? Game/Source/Shop/Private/Twice.h Game/Source/Shop/Public/Twice.h",
            ),
            // Beside the file comes before all.
            (
                "Game/Source/Shop/Private/A.cpp",
                "Twice.h",
                "Game/Source/Shop/Private/Twice.h",
            ),
        ],
    );
}

#[test]
fn a_module_includes_what_other_modules_show() {
    let cpp = "Game/Source/Shop/Private/A.cpp";
    let ui = "Engine/Source/Runtime/Ui";
    assert_resolves(
        UNREAL,
        &[
            (
                cpp,
                "Widgets/Panel.h",
                &format!("{ui}/Public/Widgets/Panel.h"),
            ),
            (
                cpp,
                r"Widgets\Panel.h",
                &format!("{ui}/Public/Widgets/Panel.h"),
            ),
            (cpp, "UiMinimal.h", &format!("{ui}/Public/UiMinimal.h")),
            (cpp, "Widgets/Old.h", &format!("{ui}/Classes/Widgets/Old.h")),
            (
                cpp,
                "Widgets/Inner.h",
                &format!("{ui}/Internal/Widgets/Inner.h"),
            ),
            (cpp, "Widgets/Hidden.h", ""),
            (
                cpp,
                "Ui/Public/Widgets/Panel.h",
                &format!("{ui}/Public/Widgets/Panel.h"),
            ),
            (
                cpp,
                "Runtime/Ui/Public/Widgets/Panel.h",
                &format!("{ui}/Public/Widgets/Panel.h"),
            ),
            (
                cpp,
                "Spark.h",
                "Engine/Plugins/Fx/Sparks/Source/Sparks/Public/Spark.h",
            ),
            (
                cpp,
                "Coin.h",
                "Game/Plugins/Coins/Source/Coins/Public/Coin.h",
            ),
            (
                "Game/Plugins/Coins/Source/Coins/Private/A.cpp",
                "Vault/Door.h",
                "? Game/Source/Bank/Public/Vault/Door.h Game/Source/Depot/Public/Vault/Door.h",
            ),
            // Another project, and what the build generates.
            (cpp, "Foreign.h", ""),
            (cpp, "Till.generated.h", ""),
            // The engine knows no game.
            (&format!("{ui}/Private/A.cpp"), "Coin.h", ""),
        ],
    );
}

#[test]
fn the_nearest_module_that_shows_a_header_is_the_one() {
    assert_resolves(
        UNREAL,
        &[
            (
                "Game/Source/Shop/Private/A.cpp",
                "Shared/Log.h",
                "Game/Source/Bank/Public/Shared/Log.h",
            ),
            (
                "Engine/Source/Runtime/Ui/Private/A.cpp",
                "Shared/Log.h",
                "Engine/Source/Runtime/Net/Public/Shared/Log.h",
            ),
            (
                "Engine/Plugins/Fx/Sparks/Source/Sparks/Private/A.cpp",
                "Shared/Log.h",
                "? Engine/Source/Editor/Tool/Public/Shared/Log.h \
                 Engine/Source/Runtime/Net/Public/Shared/Log.h",
            ),
        ],
    );
}

/// The build looks in what modules show, and not in the folders above one.
#[test]
fn a_header_another_module_shows_comes_before_one_above_the_module() {
    let above = "Game/Source/include/Widgets/Panel.h";
    let mut files = UNREAL.to_vec();
    files.extend([above, "Game/Source/include/Widgets/Lone.h"]);
    let cpp = "Game/Source/Shop/Private/A.cpp";
    assert_resolves(
        &files,
        &[
            (
                cpp,
                "Widgets/Panel.h",
                "Engine/Source/Runtime/Ui/Public/Widgets/Panel.h",
            ),
            (cpp, "Widgets/Lone.h", "Game/Source/include/Widgets/Lone.h"),
        ],
    );
}

#[test]
fn a_module_is_looked_for_in_up_to_five_folders_of_modules() {
    assert_resolves(
        &[
            "Game/Source/Shop/Shop.Build.cs",
            "Game/Source/1/2/3/4/5/Far/Far.Build.cs",
            "Game/Source/1/2/3/4/5/Far/Public/Far.h",
            "Game/Source/1/2/3/4/5/6/Gone/Gone.Build.cs",
            "Game/Source/1/2/3/4/5/6/Gone/Public/Gone.h",
        ],
        &[
            (
                "Game/Source/Shop/A.cpp",
                "Far.h",
                "Game/Source/1/2/3/4/5/Far/Public/Far.h",
            ),
            ("Game/Source/Shop/A.cpp", "Gone.h", ""),
        ],
    );
}

/// What a cancelled walk has found is not all there is: a header it missed
/// would leave another as the only one, or the nearest.
#[test]
fn a_cancelled_walk_gives_nothing_and_is_not_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut files: Vec<(&str, &str)> = UNREAL.iter().map(|file| (*file, "")).collect();
    files.push(("Game/Source/include/Widgets/Panel.h", ""));
    write_tree(root, &files);
    let cancel = Flag::default();
    cancel.set();
    assert!(read_roots(&root.join("Engine"), &cancel).is_err());

    let mut manifests = Manifests::within(root, &cancel);
    let file = root.join("Game/Source/Shop/Private/A.cpp");
    let found = |manifests: &Manifests| search("\"Widgets/Panel.h\"", &file, &manifests.headers);
    assert!(found(&manifests).is_none());
    manifests.headers.cancel = Flag::default();
    let Some(Search::Found(panel)) = found(&manifests) else {
        panic!("the cancelled walk was kept");
    };
    let shown = "Engine/Source/Runtime/Ui/Public/Widgets/Panel.h";
    assert_eq!(relative(&panel, root), shown);
}

/// Past a link, `..` is the folder above the link's target.
#[cfg(unix)]
#[test]
fn a_climb_past_a_link_ends_where_the_system_goes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = &canonical::path(tmp.path()).unwrap();
    write_tree(
        root,
        &[
            ("src/a.c", ""),
            ("src/decoy.h", ""),
            ("src/plain/b.h", ""),
            ("lib/deep/b.h", ""),
            ("lib/till.h", ""),
        ],
    );
    std::os::unix::fs::symlink(root.join("lib/deep"), root.join("src/link")).unwrap();
    for (path, want) in [
        ("link/../till.h", "lib/till.h"),
        ("link/../decoy.h", ""),
        ("plain/../decoy.h", "src/decoy.h"),
        ("link/b.h", "src/link/b.h"),
    ] {
        assert_eq!(resolved(root, Some(root), "src/a.c", path), want, "{path}");
    }
}

/// The hint after a read has no scope: it costs no walk of an engine.
#[test]
fn without_a_scope_only_the_file_s_own_module_is_searched() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let files: Vec<(&str, &str)> = UNREAL.iter().map(|file| (*file, "")).collect();
    write_tree(root, &files);
    let manifests = Manifests::default();
    let file = root.join("Game/Source/Shop/Private/Rows/A.cpp");
    for (path, is_found) in [("Till.h", true), ("Widgets/Panel.h", false)] {
        let found = search(&format!("\"{path}\""), &file, &manifests.headers);
        assert_eq!(found.is_some(), is_found, "{path}");
    }
    assert!(manifests.headers.roots.is_empty());
}

/// However many includes ask, each project is walked once, and an include
/// whose first name no module shows asks the disk about no module.
#[test]
fn a_lookup_asks_only_the_modules_that_show_its_first_name() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut files: Vec<(String, &str)> = UNREAL.iter().map(|f| ((*f).to_owned(), "")).collect();
    for i in 0..50 {
        files.push((format!("Game/Source/M{i}/M{i}.Build.cs"), ""));
        files.push((format!("Game/Source/M{i}/Public/Part{i}/P.h"), ""));
    }
    let files: Vec<(&str, &str)> = files.iter().map(|(f, text)| (&**f, *text)).collect();
    write_tree(root, &files);
    let manifests = Manifests::within(root, &Flag::default());
    let file = root.join("Game/Source/Shop/Private/A.cpp");
    let asked = |path: &str| {
        let before = manifests.headers.files.len();
        search(&format!("\"{path}\""), &file, &manifests.headers);
        manifests.headers.files.len() - before
    };
    // Beside the file, in the module's Public, in the module, and in the three
    // folders above it up to the scope. Private is the file's own folder.
    assert_eq!(asked("Gone/P.h"), 6);
    assert_eq!(asked("Part7/P.h"), 4);
    assert_eq!(asked("Part7/P.h"), 0);
    // The game's own home is its project's, and the engine is the other.
    assert_eq!(manifests.headers.roots.len(), 2);
}

/// A file is known by its path, so an include that Windows finds in another
/// case must give the path the disk has.
#[cfg(windows)]
#[test]
fn an_include_in_another_case_gives_the_name_on_disk() {
    assert_resolves(
        UNREAL,
        &[
            (
                "Game/Source/Shop/Private/A.cpp",
                "widgets/PANEL.h",
                "Engine/Source/Runtime/Ui/Public/Widgets/Panel.h",
            ),
            (
                "Game/Source/Shop/Private/A.cpp",
                "../public/till.h",
                "Game/Source/Shop/Public/Till.h",
            ),
        ],
    );
}
