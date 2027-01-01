//! Packages, manifests, module trees and import paths, on the example
//! projects and on small packages written to a temporary directory.

use base::assert_snapshot;
use base::folders::repo;
use base::source::SourceMap;
use db::Db;
use resolve::loader;
use resolve::{
    Dir, DirListing, FileEntry, FileText, ModuleRef, Modules, PackageManifest, PathError, Pkg,
    ResolvePath, VPath, Workspace, WorkspaceInput,
};
use std::path::{Path, PathBuf};
use std::rc::Rc;

fn load(root: &Path, std: Option<&Path>) -> (Db, SourceMap) {
    let mut db = Db::new();
    let mut sources = SourceMap::new();
    loader::load(&mut db, &mut sources, root, std, root).expect("package loads");
    (db, sources)
}

fn resolve(db: &Db, path: &str) -> Result<ModuleRef, PathError> {
    db.get::<ResolvePath>(&(Pkg::Local(0), path.into()))
}

/// A package written to a fresh temporary directory, from `(path, text)`.
fn temp_package(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tsootr-resolve-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (path, text) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    dir
}

#[test]
fn example_projects() {
    let mut out = String::new();
    for name in ["logstat", "shorty", "tinygen"] {
        let (db, sources) = load(&repo().join("examples/projects").join(name), None);
        let m = db.get::<PackageManifest>(&0);
        assert!(m.diagnostics.is_empty(), "{name}: {:?}", m.diagnostics);
        let p = m.manifest.package.as_ref().unwrap();
        out.push_str(&format!(
            "== {} {} (edition {})\n",
            p.name, p.version, p.edition
        ));
        for bin in &m.manifest.bins {
            out.push_str(&format!("bin {} = {}\n", bin.name, bin.main));
        }
        let tree = db.get::<Modules>(&Pkg::Local(0));
        for module in &tree.modules {
            let names = |ids: &[base::source::FileId]| {
                ids.iter()
                    .map(|&f| {
                        let path = &sources.file(f).path;
                        path.rsplit('/').next().unwrap().to_string()
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            let shown = if module.path.is_empty() {
                "~".to_string()
            } else {
                format!("~/{}", module.path)
            };
            out.push_str(&format!(
                "{shown:<10} {}  | tests: {}\n",
                names(&module.files),
                names(&module.test_files)
            ));
        }
    }
    assert_snapshot!("example_projects", out);
}

/// Every `~` import of the example projects names an existing module, and
/// every `std/` import reports that the standard library isn't loaded yet.
#[test]
fn example_imports_resolve() {
    for name in ["logstat", "shorty", "tinygen"] {
        let (db, sources) = load(&repo().join("examples/projects").join(name), None);
        for (_, file) in sources.files() {
            for line in file.text.lines().filter(|l| l.starts_with("import ")) {
                let path = line["import ".len()..]
                    .split(['.', ';', ' '])
                    .next()
                    .unwrap();
                let r = resolve(&db, path);
                if path.starts_with('~') {
                    assert!(
                        matches!(r, Ok(ModuleRef::Module { .. })),
                        "{}: {path}: {r:?}",
                        file.path
                    );
                } else {
                    assert_eq!(r, Err(PathError::NoStd), "{}: {path}", file.path);
                }
            }
        }
    }
}

#[test]
fn path_errors() {
    let dir = temp_package(
        "paths",
        &[
            (
                "tsootr.toml",
                r#"
[package]
name = "github.com/acme/app"
version = "0.1.0"
edition = "2026"

[dependencies]
"github.com/acme/stripe" = "1.4"
"github.com/acme/stripe/v2" = "2.0"

[dev-dependencies]
"github.com/tsootr/testcontainers" = "0.9"
"#,
            ),
            ("src/main.tsr", "fn main() -> () {}\n"),
            ("src/users/users.tsr", ""),
            ("src/users/admin/admin.tsr", ""),
            ("src/empty/README.md", ""),
            ("src/.hidden/x.tsr", ""),
        ],
    );
    let std_dir = temp_package(
        "paths-std",
        &[("fs/fs.tsr", ""), ("sql/sqlite/sqlite.tsr", "")],
    );
    let (db, _) = load(&dir, Some(&std_dir));
    let shown = |path: &str| match resolve(&db, path) {
        Ok(ModuleRef::Module { pkg, module }) => {
            let tree = db.get::<Modules>(&pkg);
            format!("{pkg:?} module {:?}", tree.modules[module as usize].path)
        }
        other => format!("{other:?}"),
    };
    let cases = [
        "~",
        "~/users",
        "~/users/admin",
        "~/user",
        "~/empty",
        "~/.hidden",
        "std/fs",
        "std/sql/sqlite",
        "std/sql",
        "std/fss",
        "github.com/acme/app/users",
        "github.com/acme/app",
        "github.com/acme/stripe",
        "github.com/acme/stripe/charges",
        "github.com/acme/stripe/v2/charges",
        "github.com/tsootr/testcontainers",
        "stripe",
    ];
    let out: String = cases
        .iter()
        .map(|c| format!("{c:<38} {}\n", shown(c)))
        .collect();
    assert_snapshot!("path_errors", out);
}

#[test]
fn manifest_errors() {
    let dir = temp_package(
        "manifest",
        &[
            (
                "tsootr.toml",
                r#"[package]
name = "My App"
version = "1.0"
editon = "2026"

[dependencies]
stripe = 14
"github.com/acme/billing" = { version = "1.x", feature = ["a"] }

[[bin]]
name = "app"
main = "src/missing.tsr"

[[bin]]
main = "src/main.tsr"

[lints]
prefer-val = "loud"

[build]
comptime_steps = 0
release.lto = "yes"

[interop]
libs = ["libz.so.1"]

[tests]
"#,
            ),
            ("src/main.tsr", ""),
        ],
    );
    let (db, sources) = load(&dir, None);
    let m = db.get::<PackageManifest>(&0);
    let out: String = m
        .diagnostics
        .iter()
        .map(|d| d.render(&sources) + "\n")
        .collect();
    assert_snapshot!("manifest_errors", out);
}

/// The errors in a `tsootr.toml` with a `[package]` if `package`, and `more`.
fn errors_with(package: bool, more: &str) -> Vec<String> {
    static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let head = match package {
        true => "[package]\nname = \"x\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
        false => "",
    };
    let manifest = format!("{head}{more}");
    let files = [("tsootr.toml", &*manifest), ("src/main.tsr", "")];
    let dir = temp_package(&format!("errors{n}"), &files);
    let (mut db, mut sources) = (Db::new(), SourceMap::new());
    let loaded = loader::load(&mut db, &mut sources, &dir, None, &dir).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let mut found = loaded.diagnostics;
    for n in 0..loaded.packages.len() as u32 {
        found.extend(db.get::<PackageManifest>(&n).diagnostics.iter().cloned());
    }
    found.into_iter().map(|d| d.message).collect()
}

#[test]
fn version_requirements() {
    let errors = |v: &str| errors_with(true, &format!("[dependencies]\n\"a.b/c\" = \"{v}\"\n"));
    for good in ["1", "1.4", "1.4.2", "0.0.1"] {
        assert_eq!(errors(good), [""; 0]);
    }
    for bad in ["", "1.", "1.4.2.1", "^1.4", "1.x", "v1"] {
        let expected = format!("`{bad}` isn't a version requirement such as `1.4`");
        assert_eq!(errors(bad), [expected]);
    }
}

#[test]
fn package_section() {
    let missing = "`tsootr.toml` has no `[package]` section";
    assert_eq!(errors_with(false, "[build]\n"), [missing]);
    assert_eq!(errors_with(false, "[workspace]\nmembers = []\n"), [""; 0]);
    assert_eq!(errors_with(true, "[workspace]\nmembers = []\n"), [""; 0]);
}

/// Every field accepts a value of its type, and no other.
#[test]
fn field_types() {
    let fields = [
        ("[package]", "license", "\"MIT\"", "1"),
        ("[package]", "description", "\"d\"", "true"),
        ("[build]", "targets", "[\"linux-x64\"]", "\"linux-x64\""),
        ("[build]", "std_features", "[\"http3\"]", "[3]"),
        ("[build]", "release.lto", "true", "1"),
        ("[build]", "comptime_steps", "5", "\"5\""),
        ("[image]", "address", "\"0x200000\"", "2097152"),
        ("[image]", "load_address", "\"0x200000\"", "true"),
        ("[image]", "stack", "16384", "\"16384\""),
        ("[gpu]", "targets", "[\"cuda\"]", "1"),
        ("[interop]", "c", "true", "\"yes\""),
        ("[system]", "code", "true", "\"yes\""),
        ("[system]", "allow", "[]", "\"acme/virtio\""),
        ("[lints]", "prefer-val", "\"deny\"", "2"),
        ("[workspace]", "members", "[]", "\"a\""),
    ];
    for (section, field, good, bad) in fields {
        let with = |value: &str| match section {
            "[package]" => errors_with(true, &format!("{field} = {value}\n")),
            _ => errors_with(true, &format!("{section}\n{field} = {value}\n")),
        };
        assert_eq!(with(good), [""; 0], "{section} {field}");
        assert_eq!(with(bad).len(), 1, "{section} {field}");
        let unknown = with(&format!("{good}\nwrong = \"warn\""));
        assert_eq!(unknown.len(), 1, "{section}: {unknown:?}");
    }
}

/// Where a program without an operating system is in memory.
#[test]
fn image_values() {
    let errors = |line: &str| errors_with(true, &format!("[image]\n{line}\n"));
    for good in [
        "address = \"0x0\"",
        "address = \"0x7ffff000\"",
        "address = \"0xffffffff80000000\"",
        "load_address = \"0x100000000\"",
        "stack = 1048576",
    ] {
        assert_eq!(errors(good), [""; 0]);
    }
    let two = "the program has to be below 2 GiB or in the highest 2 GiB";
    let page = "must be a multiple of 4096 (`0x1000`)";
    let stack = "`stack` must be a multiple of 4096, and at least 16384, not";
    for (bad, expected) in [
        ("address = \"0x80000000\"", two.to_string()),
        ("address = \"0xffffffff7ffff000\"", two.to_string()),
        ("address = \"0x100010\"", format!("`address` {page}")),
        ("load_address = \"0x1\"", format!("`load_address` {page}")),
        ("stack = 20000", format!("{stack} 20000")),
        ("stack = 4096", format!("{stack} 4096")),
        ("stack = -4096", format!("{stack} -4096")),
    ] {
        assert_eq!(errors(bad), [expected]);
    }
    for bad in [
        "",
        "0x",
        "100000",
        "0x+1000",
        "0x1_000",
        "0x10000000000000000",
    ] {
        let expected = format!("`{bad}` isn't an address such as `0x100000`");
        assert_eq!(errors(&format!("address = \"{bad}\"")), [expected]);
    }
}

/// The name of a C library has no directory in it.
#[test]
fn library_names() {
    let errors = |libs: &str| {
        let manifest = format!(
            "[package]\nname = \"x\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n\
             [interop]\nc = true\nlibs = [{libs}]\n"
        );
        let dir = temp_package("libs", &[("tsootr.toml", &manifest), ("src/main.tsr", "")]);
        let (db, sources) = load(&dir, None);
        let m = db.get::<PackageManifest>(&0);
        let all = m.diagnostics.iter().map(|d| d.render(&sources));
        all.collect::<String>()
    };
    assert_eq!(errors("\"libz.so.1\", \"libm.so.6\""), "");
    for name in ["lib/libz.so.1", "./libz.so.1", "/lib/libz.so.1", ""] {
        let found = errors(&format!("\"{name}\""));
        let start = format!("error[E1204]: `{name}` isn't the name of a library file");
        assert!(found.starts_with(&start), "{found}");
    }
}

#[test]
fn toml_syntax_error() {
    let dir = temp_package(
        "toml",
        &[("tsootr.toml", "[package]\nname = \"x\nversion = 1\n")],
    );
    let (db, sources) = load(&dir, None);
    let m = db.get::<PackageManifest>(&0);
    assert_eq!(m.diagnostics.len(), 1);
    assert_snapshot!("toml_syntax_error", m.diagnostics[0].render(&sources));
}

#[test]
fn path_error_diagnostics() {
    let mut map = SourceMap::new();
    let f = map.add(
        "src/main.tsr",
        "import ~/user;\nimport app/users;\nimport stripe;\n",
    );
    let span = |lo, hi| base::source::Span::new(f, lo, hi);
    let errors = [
        (
            PathError::NoModule {
                shown: "~/user".into(),
                suggestion: Some("~/users".into()),
            },
            span(7, 13),
        ),
        (
            PathError::OwnName {
                suggestion: "~/users".into(),
            },
            span(22, 31),
        ),
        (
            PathError::UnknownPackage {
                name: "stripe".into(),
            },
            span(40, 46),
        ),
    ];
    let out: String = errors
        .iter()
        .map(|(e, s)| e.diagnostic(*s).render(&map) + "\n")
        .collect();
    assert_snapshot!("path_error_diagnostics", out);
}

#[test]
fn workspace_members() {
    let pkg = |name: &str| {
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n")
    };
    let dir = temp_package(
        "workspace",
        &[
            (
                "tsootr.toml",
                "[workspace]\nmembers = [\"services/*\", \"libs/core\"]\n",
            ),
            ("services/api/tsootr.toml", &pkg("api")),
            ("services/api/src/main.tsr", ""),
            ("services/worker/tsootr.toml", &pkg("worker")),
            ("services/notes/README.md", ""),
            ("libs/core/tsootr.toml", &pkg("core")),
            ("libs/core/src/core.tsr", ""),
        ],
    );
    let mut db = Db::new();
    let mut sources = SourceMap::new();
    let loaded = loader::load(&mut db, &mut sources, &dir, None, &dir).unwrap();
    let names: Vec<String> = (0..loaded.packages.len() as u32)
        .map(|i| {
            db.get::<PackageManifest>(&i)
                .manifest
                .package
                .as_ref()
                .unwrap()
                .name
                .clone()
        })
        .collect();
    assert_eq!(names, ["api", "worker", "core"]);
    assert_eq!(db.get::<Modules>(&Pkg::Local(1)).modules.len(), 0);
    assert_eq!(
        loader::find_package_root(&dir.join("services/api/src")),
        Some(dir.join("services/api"))
    );
}

// ----- incremental behaviour, with inputs set by hand -----

fn listing(dirs: &[&str], files: &[(&str, u32)]) -> Option<Rc<DirListing>> {
    Some(Rc::new(DirListing {
        dirs: dirs.iter().map(|d| (*d).into()).collect(),
        files: files
            .iter()
            .map(|(n, id)| FileEntry {
                name: (*n).into(),
                file: Some(<base::source::FileId as base::idx::Idx>::from_usize(
                    *id as usize,
                )),
            })
            .collect(),
    }))
}

fn file(id: u32) -> base::source::FileId {
    <base::source::FileId as base::idx::Idx>::from_usize(id as usize)
}

#[test]
fn module_tree_is_incremental() {
    let mut db = Db::new();
    let root = VPath::new("/p");
    db.set::<WorkspaceInput>(
        (),
        Rc::new(Workspace {
            packages: vec![root.clone()],
            std: None,
            ..Default::default()
        }),
    );
    db.set::<Dir>(root.clone(), listing(&["src"], &[("tsootr.toml", 0)]));
    db.set::<FileText>(
        file(0),
        "[package]\nname = \"p\"\nversion = \"0.1.0\"\nedition = \"2026\"\n".into(),
    );
    db.set::<Dir>(root.join("src"), listing(&["a"], &[("main.tsr", 1)]));
    db.set::<Dir>(root.join("src/a"), listing(&[], &[("a.tsr", 2)]));
    db.set::<FileText>(file(1), "fn main() -> () {}".into());
    db.set::<FileText>(file(2), "".into());
    db.set_logging(true);

    assert!(resolve(&db, "~/a").is_ok());
    assert!(resolve(&db, "~/b").is_err());
    db.take_log();

    // Editing a source file runs nothing.
    db.set::<FileText>(file(2), "fn f() -> () {}".into());
    assert!(resolve(&db, "~/a").is_ok());
    assert!(db.take_log().is_empty());

    // A file that isn't a source file reruns the tree, which doesn't change.
    db.set::<Dir>(root.join("src/a"), {
        let mut l = (*listing(&[], &[("a.tsr", 2)]).unwrap()).clone();
        l.files.push(FileEntry {
            name: "notes.txt".into(),
            file: None,
        });
        Some(Rc::new(l))
    });
    assert!(resolve(&db, "~/a").is_ok());
    assert_eq!(db.take_log(), ["modules(Local(0))"]);

    // A new module changes the tree and the answers that depend on it.
    db.set::<Dir>(root.join("src"), listing(&["a", "b"], &[("main.tsr", 1)]));
    db.set::<Dir>(root.join("src/b"), listing(&[], &[("b.tsr", 3)]));
    assert!(resolve(&db, "~/b").is_ok());
    let log = db.take_log();
    assert!(log.contains(&"modules(Local(0))".to_string()), "{log:?}");
    assert!(
        log.contains(&"resolve_path((Local(0), \"~/b\"))".to_string()),
        "{log:?}"
    );
    // `~/a` reads the changed tree, so it runs again, with the same answer.
    assert!(resolve(&db, "~/a").is_ok());
    assert_eq!(db.take_log(), ["resolve_path((Local(0), \"~/a\"))"]);
}

#[test]
fn missing_src_is_an_empty_tree() {
    let dir = temp_package(
        "nosrc",
        &[(
            "tsootr.toml",
            "[package]\nname = \"p\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
        )],
    );
    let (db, _) = load(&dir, None);
    assert!(db.get::<Modules>(&Pkg::Local(0)).modules.is_empty());
}

/// The standard library from memory gives the same modules as from disk.
#[test]
fn std_from_memory() {
    let dir = temp_package(
        "memory-std",
        &[
            (
                "app/tsootr.toml",
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
            ),
            ("app/src/main.tsr", ""),
            ("std/prelude/list.tsr", ""),
            ("std/sql/db.tsr", ""),
            ("std/gpu/ops/basic.tsr", ""),
        ],
    );
    let app = dir.join("app");
    let files = [
        ("sql/db.tsr", b"".as_slice()),
        ("prelude/list.tsr", b""),
        ("gpu/ops/basic.tsr", b""),
    ];
    let paths = |db: &Db| -> Vec<String> {
        let tree = db.get::<Modules>(&Pkg::Std);
        tree.modules.iter().map(|m| m.path.to_string()).collect()
    };
    let (from_disk, _) = load(&app, Some(&dir.join("std")));
    let mut db = Db::new();
    let mut sources = SourceMap::new();
    let std = loader::StdSource::Files(&files);
    loader::load_with(&mut db, &mut sources, &app, std, &app).unwrap();
    assert_eq!(paths(&db), ["gpu/ops", "prelude", "sql"]);
    assert_eq!(paths(&db), paths(&from_disk));
    assert!(sources.files().any(|(_, f)| f.path == "std/sql/db.tsr"));
    std::fs::remove_dir_all(&dir).unwrap();
}
