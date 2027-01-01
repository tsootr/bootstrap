//! Module items, file scopes and the checks of imports.

use base::assert_snapshot;
use base::folders::repo;
use base::source::SourceMap;
use db::Db;
use resolve::loader;
use resolve::{Binding, FileScopeQuery, FileText, ModuleItems, Modules, PackageDiagnostics, Pkg};
use std::path::{Path, PathBuf};

fn temp_package(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tsootr-scopes-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (path, text) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    dir
}

const MANIFEST: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n";

fn load(root: &Path, std: Option<&Path>) -> (Db, SourceMap) {
    let mut db = Db::new();
    let mut sources = SourceMap::new();
    loader::load(&mut db, &mut sources, root, std, root).unwrap();
    (db, sources)
}

fn rendered(db: &Db, sources: &SourceMap) -> String {
    db.get::<PackageDiagnostics>(&0)
        .iter()
        .map(|d| d.render(sources) + "\n")
        .collect()
}

fn file_id(sources: &SourceMap, suffix: &str) -> base::source::FileId {
    sources
        .files()
        .find(|(_, f)| f.path.ends_with(suffix))
        .map(|(id, _)| id)
        .unwrap_or_else(|| panic!("no file {suffix}"))
}

/// The example projects have no errors of names and imports, except that
/// the standard library isn't loaded yet.
#[test]
fn example_projects_are_clean() {
    for name in ["logstat", "shorty", "tinygen"] {
        let (db, sources) = load(&repo().join("examples/projects").join(name), None);
        let unexpected: Vec<String> = db
            .get::<PackageDiagnostics>(&0)
            .iter()
            .filter(|d| !d.message.contains("standard library"))
            .map(|d| d.render(&sources))
            .collect();
        assert!(unexpected.is_empty(), "{name}:\n{}", unexpected.join("\n"));
    }
}

#[test]
fn import_errors() {
    let dir = temp_package(
        "errors",
        &[
            (
                "tsootr.toml",
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n[dependencies]\n\"github.com/acme/zstd-sys\" = \"1.0\"\n",
            ),
            (
                "src/main.tsr",
                "import ~/users.{Usr, User, secret, Admin as A};
import ~/users;
import ~/billing.{Invoice};
import ~/billing.{Invoice};
import std/json;
import ~/nope;
import github.com/acme/zstd-sys;
import ~;

fn main() -> () { val u = User.new(); val i: Invoice = todo(); val x: A = todo(); users.find(); }
",
            ),
            (
                "src/users/user.tsr",
                "export opaque struct User { id: Int }\nfn secret() -> () {}\nexport(package) struct Admin {}\n",
            ),
            ("src/users/more.tsr", "export fn find() -> () {}\n"),
            ("src/users/twice.tsr", "export fn find() -> () {}\n"),
            (
                "src/billing/invoice.tsr",
                "import ~/users.{User};\nimport ~/billing.{Invoice};\npub struct Invoice { user: User }\nfn main() -> () {}\n",
            ),
        ],
    );
    let std_dir = temp_package(
        "errors-std",
        &[("json/json.tsr", "export fn parse() -> () {}\n")],
    );
    let (db, sources) = load(&dir, Some(&std_dir));
    assert_snapshot!("import_errors", rendered(&db, &sources));
}

#[test]
fn unused_imports() {
    let dir = temp_package(
        "unused",
        &[
            ("tsootr.toml", MANIFEST),
            (
                "src/main.tsr",
                "import std/json;
import std/log;
import std/fs.{Path, File};
import std/fs.{FsError};
import ~/page;

fn main() -> () { val p: Path = todo(); val t = html\"<.Card/>\"; }
",
            ),
            ("src/page/card.tsr", "export struct Card {}\n"),
            ("src/page/use.tsr", "import ~.{main};\nfn f() -> () {}\n"),
        ],
    );
    let std_dir = temp_package(
        "unused-std",
        &[
            ("json/json.tsr", ""),
            ("log/log.tsr", ""),
            (
                "fs/fs.tsr",
                "export struct Path {}\nexport struct File {}\nexport variant FsError {}\n",
            ),
        ],
    );
    let (db, sources) = load(&dir, Some(&std_dir));
    assert_snapshot!("unused_imports", rendered(&db, &sources));
}

#[test]
fn import_cycles() {
    let dir = temp_package(
        "cycles",
        &[
            ("tsootr.toml", MANIFEST),
            ("src/main.tsr", "import ~/a;\nfn main() -> () { a.f(); }\n"),
            ("src/a/a.tsr", "import ~/b;\npub fn f() -> () { b.g(); }\n"),
            ("src/b/b.tsr", "import ~/c;\npub fn g() -> () { c.h(); }\n"),
            ("src/c/c.tsr", "import ~/a;\npub fn h() -> () { a.f(); }\n"),
            // A test file may import a module that imports its own.
            ("src/d/d.tsr", "export fn k() -> () {}\n"),
            ("src/d/d_test.tsr", "import ~/e;\ntest \"t\" { e.m(); }\n"),
            ("src/e/e.tsr", "import ~/d;\npub fn m() -> () { d.k(); }\n"),
            (
                "src/s/s.tsr",
                "import ~/s.{n};\npub fn n() -> () { n(); }\n",
            ),
        ],
    );
    let (db, sources) = load(&dir, None);
    let cycles: String = db
        .get::<PackageDiagnostics>(&0)
        .iter()
        .filter(|d| d.id.map(|i| i.as_str()) == Some("E1209"))
        .map(|d| d.render(&sources) + "\n")
        .collect();
    assert_snapshot!("import_cycles", cycles);
}

#[test]
fn prelude_names_are_hidden() {
    let dir = temp_package(
        "prelude",
        &[
            ("tsootr.toml", MANIFEST),
            (
                "src/main.tsr",
                "import ~/paths.{Path};\nfn max(a: Int) -> Int => a;\nfn main() -> () { val p: Path = todo(); max(1); }\n",
            ),
            ("src/paths/paths.tsr", "export struct Path {}\n"),
        ],
    );
    let (db, sources) = load(&dir, None);
    assert!(db.get::<PackageDiagnostics>(&0).is_empty());
    let scope = db.get::<FileScopeQuery>(&file_id(&sources, "main.tsr"));
    assert!(matches!(scope.lookup("max"), Some(Binding::Item { .. })));
    assert!(matches!(
        scope.lookup("Path"),
        Some(Binding::Imported { .. })
    ));
    assert_eq!(scope.lookup("min"), Some(Binding::Prelude));
    assert_eq!(scope.lookup("List"), Some(Binding::Prelude));
    assert_eq!(scope.lookup("nothing"), None);
}

#[test]
fn test_items_only_in_tests() {
    let dir = temp_package(
        "testitems",
        &[
            ("tsootr.toml", MANIFEST),
            ("src/main.tsr", "fn main() -> () {}\n"),
            (
                "src/main_test.tsr",
                "fn helper() -> () {}\ntest \"t\" { helper(); }\n",
            ),
        ],
    );
    let (db, sources) = load(&dir, None);
    let main = db.get::<FileScopeQuery>(&file_id(&sources, "main.tsr"));
    let test = db.get::<FileScopeQuery>(&file_id(&sources, "main_test.tsr"));
    assert_eq!(main.lookup("helper"), None);
    assert!(matches!(test.lookup("helper"), Some(Binding::Item { .. })));
    assert!(matches!(test.lookup("main"), Some(Binding::Item { .. })));
}

#[test]
fn bodies_dont_rerun_scopes() {
    let dir = temp_package(
        "incremental",
        &[
            ("tsootr.toml", MANIFEST),
            ("src/main.tsr", "import ~/a;\nfn main() -> () { a.f(); }\n"),
            ("src/a/a.tsr", "export fn f() -> () {}\n"),
        ],
    );
    let (mut db, sources) = load(&dir, None);
    assert!(db.get::<PackageDiagnostics>(&0).is_empty());
    db.set_logging(true);
    db.take_log();

    // A body edit reruns the parse and the names used, nothing about scopes.
    let a = file_id(&sources, "a.tsr");
    db.set::<FileText>(a, "export fn f() -> () { println(\"x\"); }\n".into());
    assert!(db.get::<PackageDiagnostics>(&0).is_empty());
    let log = db.take_log();
    assert_eq!(
        log,
        [
            "parse_file(FileId(2))",
            "file_items(FileId(2))",
            "names_used(FileId(2))",
            "unused_imports(FileId(2))"
        ]
    );

    // Removing the only use makes the import unused.
    let main = file_id(&sources, "main.tsr");
    db.set::<FileText>(main, "import ~/a;\nfn main() -> () {}\n".into());
    let diags = db.get::<PackageDiagnostics>(&0);
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].message, "unused import `a`");

    // Making `f` private changes the module's items.
    db.set::<FileText>(a, "fn f() -> () {}\n".into());
    let tree = db.get::<Modules>(&Pkg::Local(0));
    let module = tree.find("a").unwrap();
    let items = db.get::<ModuleItems>(&(Pkg::Local(0), module));
    assert_eq!(items.items[0].decl.vis, resolve::Vis::Module);
}
