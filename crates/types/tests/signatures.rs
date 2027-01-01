//! The standard library's declarations, the intern pool and the errors of
//! written types.

use base::assert_snapshot;
use base::folders::{self, repo};
use base::source::SourceMap;
use db::Db;
use resolve::{FileScopeQuery, ModuleItems, Modules, Pkg, Vis, loader};
use std::path::{Path, PathBuf};
use types::lower::prelude_module;
use types::{ItemRef, Scalar, Ty, TyKind, TypeDiagnostics, builtins, display, pool, signature};

fn std_dir() -> PathBuf {
    folders::std()
}

fn temp_dir(name: &str, files: &[(&str, &str)]) -> PathBuf {
    // Tests run in parallel: each call gets its own directory.
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("tsootr-types-{name}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (path, text) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    dir
}

const MANIFEST: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n";

fn load(root: &Path, std: &Path) -> (Db, SourceMap) {
    load_from(root, std, root)
}

/// Loads with paths shown relative to `shown_from`.
fn load_from(root: &Path, std: &Path, shown_from: &Path) -> (Db, SourceMap) {
    let mut db = Db::new();
    let mut sources = SourceMap::new();
    loader::load(&mut db, &mut sources, root, Some(std), shown_from).unwrap();
    (db, sources)
}

fn render(db: &Db, sources: &SourceMap, pkg: Pkg) -> String {
    db.get::<TypeDiagnostics>(&pkg)
        .iter()
        .map(|d| d.render(sources) + "\n")
        .collect()
}

fn std_package() -> (Db, SourceMap) {
    let dir = temp_dir(
        "empty",
        &[
            ("tsootr.toml", MANIFEST),
            ("src/main.tsr", "fn main() -> () {}\n"),
        ],
    );
    load(&dir, &std_dir())
}

/// Every source file of the standard library parses and is formatted.
#[test]
fn std_sources_are_formatted() {
    let mut files = Vec::new();
    let mut dirs = vec![std_dir()];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                dirs.push(p);
            } else if p.extension().is_some_and(|x| x == "tsr") {
                files.push(p);
            }
        }
    }
    assert!(files.len() >= 10, "{files:?}");
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap();
        match fmt::format(&text) {
            Ok(out) => assert!(out == text, "{} isn't formatted", f.display()),
            Err(e) => panic!("{}: {e:?}", f.display()),
        }
    }
}

/// The standard library has no error of names, imports or types.
#[test]
fn std_checks() {
    let (db, sources) = std_package();
    assert_eq!(render(&db, &sources, Pkg::Std), "");
    let tree = db.get::<Modules>(&Pkg::Std);
    for m in &tree.modules {
        for f in m.files.iter().chain(&m.test_files) {
            let scope = db.get::<FileScopeQuery>(f);
            let shown: Vec<String> = scope
                .diagnostics
                .iter()
                .map(|d| d.render(&sources))
                .collect();
            assert!(shown.is_empty(), "{}", shown.join("\n"));
        }
    }
}

/// Every name the compiler knows is declared in the standard library with
/// `@builtin`, and every public item of `std/prelude` is a prelude name, or
/// a name that only the signatures of methods have.
#[test]
fn std_declares_the_builtins() {
    let (db, _) = std_package();
    let module = prelude_module(&db, "Int").expect("std/prelude");
    let items = db.get::<ModuleItems>(&(Pkg::Std, module));
    let modules = db.get::<Modules>(&Pkg::Std).modules.len() as u32;
    let all: Vec<_> = (0..modules)
        .map(|m| db.get::<ModuleItems>(&(Pkg::Std, m)))
        .collect();
    for name in builtins::all_names() {
        assert!(
            all.iter().any(|m| m.find(name).is_some()),
            "no module of the standard library declares `{name}`"
        );
    }
    for item in items.items.iter().filter(|i| i.decl.vis == Vis::Pub) {
        let name = &*item.decl.name;
        let result = name.ends_with("Iter")
            || [
                "Backtrace",
                "CharIndices",
                "Chars",
                "ChunksExact",
                "Number",
                "Peekable",
                "SystemClock",
                "Timeline",
                "Windows",
            ]
            .contains(&name);
        assert!(
            result || resolve::prelude::contains(name),
            "`{}` is public in std/prelude but not a prelude name",
            item.decl.name
        );
    }
    // Every built-in item carries the attribute; `BuiltinChecks` would
    // report one on an unknown name.
    let checks: usize = db
        .get::<Modules>(&Pkg::Std)
        .modules
        .iter()
        .flat_map(|m| m.files.clone())
        .map(|f| db.get::<types::BuiltinChecks>(&f).len())
        .sum();
    assert_eq!(checks, 0);
}

/// The signatures of the prelude, as the compiler sees them.
#[test]
fn std_prelude_signatures() {
    let (db, _) = std_package();
    let module = prelude_module(&db, "Int").unwrap();
    assert_snapshot!(
        "std_prelude",
        signature::render_module(&db, Pkg::Std, module)
    );
}

#[test]
fn pool_stores_each_type_once() {
    let (db, _) = std_package();
    let p = pool(&db);
    assert_eq!(p.kind(Ty::ERROR), TyKind::Error);
    assert_eq!(p.kind(Ty::NEVER), TyKind::Never);
    assert_eq!(p.kind(Ty::UNIT), TyKind::Tuple(std::rc::Rc::new([])));
    for s in Scalar::ALL {
        assert_eq!(p.kind(Ty::scalar(s)), TyKind::Scalar(s));
        assert_eq!(Scalar::from_name(s.name()), Some(s));
    }
    let int = Ty::scalar(Scalar::Int64);
    let pair = p.intern(TyKind::Tuple([int, Ty::scalar(Scalar::Bool)].into()));
    let before = p.len();
    assert_eq!(
        p.intern(TyKind::Tuple([int, Ty::scalar(Scalar::Bool)].into())),
        pair
    );
    assert_eq!(p.len(), before);
    assert_eq!(display(&db, pair), "(Int, Bool)");
    let one = p.intern(TyKind::Tuple([int].into()));
    assert_eq!(display(&db, one), "(Int,)");

    // `Int64` and `Byte` are the same types as `Int` and `UInt8`.
    let module = prelude_module(&db, "Int").unwrap();
    let alias = |name: &str| {
        let sig = db.get::<types::ItemSignature>(&ItemRef {
            pkg: Pkg::Std,
            module,
            name: name.into(),
        });
        match sig.kind {
            types::SigKind::Alias(t) => t,
            ref k => panic!("{name}: {k:?}"),
        }
    };
    assert_eq!(alias("Int64"), int);
    assert_eq!(alias("Byte"), Ty::scalar(Scalar::UInt8));
    assert_eq!(alias("UInt64"), Ty::scalar(Scalar::UInt64));

    // Sizes from the table of the reference.
    let sizes: Vec<u32> = [
        "Int", "Int8", "UInt16", "Float32", "Float", "Bool", "Char", "Duration", "Int128",
    ]
    .iter()
    .map(|n| Scalar::from_name(n).unwrap().size())
    .collect();
    assert_eq!(sizes, [8, 1, 2, 4, 8, 1, 4, 8, 16]);
}

#[test]
fn type_errors() {
    let dir = temp_dir(
        "errors",
        &[
            ("tsootr.toml", MANIFEST),
            (
                "src/main.tsr",
                "import ~/shapes;
import ~/shapes.{Shape};

struct User { id: Int, name: Usr, tags: List<Str, Int>, shape: shapes.Shape, other: shapes.Nope }
fn area(s: Shape, f: fn(Int) -> Bool, d: Show, e: Show) -> Float fails Error { todo() }
fn bad(x: area, m: shapes, n: Int<Str>, o: Option) -> Self { todo() }
fn main() -> () {}
type Loop = Loop2;
type Loop2 = Loop;
type Pair<T> = (T, T);
fn pair(p: Pair<Int>, q: Map<Str, Pair<Bool>>) -> [Byte; 4] { todo() }
fn bound<T: Int, U: Ord>(t: T, u: U) -> T where U: Hash { t }
struct Holder { value: T }
impl<T> Holder2<T> {}
impl Pair2<T> {}
struct Pair2<T> { a: T }
@builtin
struct Mine;
",
            ),
            (
                "src/shapes/shape.tsr",
                "export variant Shape { Circle(r: Float), Square(Float) }\n",
            ),
        ],
    );
    let (db, sources) = load(&dir, &std_dir());
    assert_snapshot!("type_errors", render(&db, &sources, Pkg::Local(0)));
    let module = db.get::<Modules>(&Pkg::Local(0)).find("").unwrap();
    assert_snapshot!(
        "type_signatures",
        signature::render_module(&db, Pkg::Local(0), module)
    );
}

#[test]
fn builtin_misuse_in_std() {
    let dir = temp_dir(
        "bad-std",
        &[
            ("app/tsootr.toml", MANIFEST),
            ("app/src/main.tsr", "fn main() -> () {}\n"),
            (
                "std/prelude/p.tsr",
                "@builtin\nexport struct Int;\n@builtin\nexport struct Gizmo;\n@builtin\nexport fn panic(msg: Str) -> Never { loop {} }\n@builtin\nexport val X: Int = 1;\nexport struct Plain2 {}\nimpl Plain2 {\n    @builtin\n    fn f(self) -> Int;\n}\nimpl Int {\n    @builtin\n    fn g(self) -> Int { 1 }\n}\n",
            ),
            (
                "std/sys/sys.tsr",
                "export opaque struct Ptr<T> { at: UInt }\n@system\nexport fn far() -> Int => 1;\n",
            ),
            (
                "std/heap/heap.tsr",
                "import std/sys.{far, Ptr};\npub fn leak(p: Ptr<Int>) -> Int => 1;\nfn bare() -> () { @system { } }\n",
            ),
        ],
    );
    let (db, sources) = load_from(&dir.join("app"), &dir.join("std"), &dir);
    assert_snapshot!("builtin_misuse", render(&db, &sources, Pkg::Std));
}

/// Programs can't reach the system layer.
#[test]
fn system_layer_outside_std() {
    let text = "import std/sys;\nimport std/runtime.{allocate};\n@system\nfn f() -> () {}\nstruct S {}\nimpl S {\n    @system\n    fn g() -> () {}\n}\n";
    let dir = temp_dir(
        "system",
        &[("tsootr.toml", MANIFEST), ("src/main.tsr", text)],
    );
    let (db, sources) = load(&dir, &std_dir());
    assert_snapshot!("system_layer", render(&db, &sources, Pkg::Local(0)));
}

/// The example projects have no error in the types of their declarations.
/// Types of standard modules that don't exist yet are skipped silently.
#[test]
fn example_projects() {
    for name in ["logstat", "shorty", "tinygen"] {
        let root = repo().join("examples/projects").join(name);
        let (db, sources) = load(&root, &std_dir());
        assert_eq!(render(&db, &sources, Pkg::Local(0)), "", "{name}");
    }
}

/// Editing a function body doesn't recompute any signature.
#[test]
fn bodies_dont_rerun_signatures() {
    let dir = temp_dir(
        "incremental",
        &[
            ("tsootr.toml", MANIFEST),
            (
                "src/main.tsr",
                "struct P { x: Int }\nfn main() -> () {}\nfn f(p: P) -> Int { p.x }\n",
            ),
        ],
    );
    let (mut db, sources) = load(&dir, &std_dir());
    assert_eq!(render(&db, &sources, Pkg::Local(0)), "");
    db.set_logging(true);
    db.take_log();
    let main = sources
        .files()
        .find(|(_, f)| f.path.ends_with("main.tsr") && !f.path.contains("std"))
        .map(|(id, _)| id)
        .unwrap();
    db.set::<resolve::FileText>(
        main,
        "struct P { x: Int }\nfn main() -> () {}\nfn f(p: P) -> Int { p.x + 1 }\n".into(),
    );
    assert_eq!(render(&db, &sources, Pkg::Local(0)), "");
    let log = db.take_log();
    let reran: Vec<&String> = log
        .iter()
        .filter(|l| l.starts_with("item_signature"))
        .collect();
    // The signatures of the file read its syntax tree, which changed, so they
    // run again; their values are unchanged, so nothing after them does.
    assert!(
        !log.iter().any(|l| l.starts_with("type_diagnostics")),
        "{log:?}"
    );
    assert!(reran.len() <= 3, "{reran:?}");
}

const INTEROP: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[interop]\nc = true\nlibs = [\"libz.so.1\"]\n";

/// The errors of a package with this code and this manifest.
fn interop(name: &str, manifest: &str, text: &str) -> String {
    let dir = temp_dir(name, &[("tsootr.toml", manifest), ("src/main.tsr", text)]);
    let (db, sources) = load(&dir, &std_dir());
    let found = db.get::<types::interop::InteropChecks>(&Pkg::Local(0));
    found.iter().map(|d| d.render(&sources) + "\n").collect()
}

/// Every type that C can take or give.
#[test]
fn c_functions() {
    let text = r#"
import std/interop.{CStr, Handle};
struct Thing {}
@extern(c, "a") fn a(x: Int8, y: Int16, z: Int32, u: Int, v: Byte, w: UInt16) -> UInt32;
@extern(c, "b") @blocking fn b(x: Float, y: Float32, z: Bool, mut n: Int32) -> Float with Fs;
@extern(c, "c") export fn c(x: Str, y: Bytes, mut z: BytesBuilder) -> ();
@extern(c, "d") fn d(x: CStr, y: Option<CStr>) -> Option<CStr>;
@{ extern: (c, "e_1"), blocking }
fn e(x: Handle<Thing>, y: Option<Handle<Thing>>, mut z: Option<Handle<Thing>>) -> Option<Handle<Thing>>;
"#;
    assert_eq!(interop("c_functions", INTEROP, text), "");
}

/// The functions of a test group have bodies, and aren't those of C.
#[test]
fn functions_of_a_group() {
    let text = "test group \"a\" {\n    fn f() -> ();\n    @extern(c, \"g\")\n    fn g() -> ();\n    fn h() -> () {}\n}\n";
    assert_snapshot!("c_groups", interop("c_groups", INTEROP, text));
}

/// What the marks of system code were wrong about: attributes in a block, addresses in the
/// bounds of a function, and a promise for one length.
#[test]
fn marks_of_system_code() {
    let text = "import std/sys.{Ptr};\n/// Safety: a.\n@{ system }\nfn f() -> () {}\npub fn g<T: From<Ptr<Int>>>(x: T) -> () {}\nstruct A<comptime N: Int> { p: Ptr<[Int; N]> }\n// Safety: a.\n@system\nimpl Send for A<3> {}\n";
    let manifest = format!("{MANIFEST}\n[system]\ncode = true\n");
    let dir = temp_dir(
        "marks",
        &[("tsootr.toml", &manifest), ("src/main.tsr", text)],
    );
    let (db, sources) = load(&dir, &std_dir());
    let marks = db.get::<types::system::SystemChecks>(&Pkg::Local(0));
    let promises = db.get::<types::traits::ImplChecks>(&Pkg::Local(0));
    let all = marks.iter().chain(promises.iter());
    let found: String = all.map(|d| d.render(&sources) + "\n").collect();
    assert_snapshot!("system_marks", found);
}

#[test]
fn c_functions_outside_interop() {
    let text = "@extern(c, \"abs\")\nfn abs(x: Int32) -> Int32;\n";
    assert_snapshot!("c_outside", interop("c_outside", MANIFEST, text));
}

#[test]
fn c_declarations() {
    let text = r#"
@extern(c, "a") fn a() -> Int { 1 }
@extern(c, "b c") fn b() -> ();
@extern("c") fn c() -> ();
@extern(c, "d") fn d<T>(x: Int) -> ();
@extern(c, "e") fn e() -> Int fails Utf8Error;
@blocking fn f() -> () {}
fn g() -> Int;
struct S {}
impl S {
    @extern(c, "h") fn h(self) -> Int;
    fn i(self) -> Int;
}
trait T {
    fn j(self) -> Int;
    @extern(c, "l") fn l(self) -> Int;
}
@extern(c, "k") comptime fn k() -> Int;
"#;
    assert_snapshot!("c_declarations", interop("c_declarations", INTEROP, text));
}

#[test]
fn c_types() {
    let text = r#"
import std/interop.{CStr, Handle};
struct Thing {}
@extern(c, "a") fn a(x: List<Int>, y: Int128, z: Char, u: (Int, Int), v: Thing) -> Str;
@extern(c, "b") fn b(own x: Bytes, mut y: Bytes, z: BytesBuilder, mut u: Handle<Thing>) -> CStr;
@extern(c, "c") fn c(f: fn(Int) -> Int, x: Option<Int>, y: Option<Str>) -> Handle<Thing>;
@extern(c, "d") fn d(x: Missing) -> Option<Int>;
"#;
    assert_snapshot!("c_types", interop("c_types", INTEROP, text));
}
