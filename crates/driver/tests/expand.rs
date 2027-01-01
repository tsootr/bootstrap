//! `tsootr expand`, and derives in a package.

use base::assert_snapshot;
use std::path::{Path, PathBuf};
use std::process::Command;

fn files(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tsootr-expand-{name}-{}", std::process::id()));
    for (path, text) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    dir
}

fn tsootr(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_tsootr"))
        .args(args)
        .current_dir(dir)
        .env_remove("TSOOTR_STD")
        .output()
        .unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

const BUILT_IN: &str = r##"
@derive(Eq, Ord, Hash, Debug, Copy, Default)
struct Point<T> { x: T, y: T }
@derive(Eq, Ord, Hash, Debug, Copy)
struct Id(Int, Str);
@derive(Eq, Ord, Hash, Debug, Copy, Default)
variant Shape { Circle(r: Int), Rect(Int, Int), Dot, Line }
@derive(Default, Debug, Eq)
struct Settings { port: Int = 8080, name: Str, tags: List<Str>, shape: Shape, limit: Option<Int> }
@derive(Copy, Debug, Default)
struct Empty {}
@derive(Error, Debug)
variant Failure {
    @{ msg: "cannot parse: {cause}", source: cause }
    Bad(cause: ParseIntError),
    @{ msg: "code {0}", code: "numbered" }
    Numbered(Int),
    @msg("gone")
    GoneAway,
}
@derive(Error, Debug)
@{ msg: "no {what}: {count:>3}" }
struct Missing { what: Str, count: Int }
"##;

const MAIN: &str = r##"
fn main() -> () {
    val a = Point { x: 1, y: 2 };
    val b = Point { x: 1, y: 3 };
    println("{a:?} {a == b} {a == a.copy()} {a.cmp(b)} {b.cmp(a)}");
    val p: Point<Int> = Point.default();
    println("{p:?}");
    val ids = [Id(2, "b"), Id(1, "z"), Id(2, "a")];
    println("{ids.sorted():?}");
    val shapes = [Shape.Line, Shape.Rect(1, 2), Shape.Circle(r: 5), Shape.Dot, Shape.Rect(1, 1), Shape.Circle(r: 4)];
    println("{shapes.sorted():?} {Shape.default():?}");
    mut seen: Map<Shape, Int> = Map.new();
    for s in shapes { seen[s.copy()] = 1; }
    println("{seen.len()} {seen[Shape.Rect(1, 2)]}");
    println("{Settings.default():?} {Settings.default() == Settings.default()}");
    println("{Empty {}.copy():?} {Empty.default():?}");
    val e: Failure = Failure.Numbered(4);
    println("{e} {e.code()} {Failure.GoneAway} {Failure.GoneAway.code()}");
    val m = Missing { what: "disk", count: 7 };
    println("{m} {m.code()}");
    match Result.of(fn() => "x".parse<Int>()) { .ok(_) => {}, .err(why) => println(Failure.from(why)), }
}
"##;

/// What `tsootr expand` prints for the derives of the compiler does the same
/// as those derives.
#[test]
fn built_in_derives() {
    let source = format!("{BUILT_IN}{MAIN}");
    let dir = files("built-in", &[("a.tsr", &source)]);
    let (code, code_text, err) = tsootr(&dir, &["expand", "a.tsr"]);
    assert_eq!((code, err.as_str()), (0, ""));
    let with = tsootr(&dir, &["run", "a.tsr"]);
    assert_eq!((with.0, with.2.as_str()), (0, ""));

    // The same types without attributes, and with the printed code.
    let types = BUILT_IN.lines().filter(|l| !l.trim().starts_with('@'));
    let types: String = types.map(|l| format!("{l}\n")).collect();
    std::fs::write(dir.join("b.tsr"), format!("{types}{code_text}{MAIN}")).unwrap();
    assert_eq!(tsootr(&dir, &["run", "b.tsr"]), with);
    std::fs::remove_dir_all(&dir).unwrap();
    assert_snapshot!("built_in", format!("{code_text}\n{}", with.1));
}

/// A derive of another module: its names mean what they mean there.
#[test]
fn package() {
    let dir = files(
        "package",
        &[
            (
                "tsootr.toml",
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
            ),
            (
                "src/meta/meta.tsr",
                r#"export trait Table { fn table() -> Str; fn columns(self) -> List<Str>; }
export struct Row { text: Str }
fn quoted(s: Str) -> Str => "<{s}>";
export derive Table(ty: Type) -> Impl attrs { table: Str, sql: Option<Str> = none } {
    val cols = ty.fields().map(fn(f) => quote { quoted({f.attr("sql") ?? f.name.copy()}), });
    quote {
        impl Table for {ty} {
            fn table() -> Str => Row { text: {ty.attr("table")} }.text;
            fn columns(self) -> List<Str> => [{cols}];
        }
    }
}
"#,
            ),
            (
                "src/model/model.tsr",
                r#"import ~/meta.{Table};
/// Another `Row` than the one of `meta`.
export struct Row { n: Int }
@derive(Table) @table("users")
export struct User { id: Int, @sql("e_mail") email: Str, row: Option<Row> }
impl User { fn new() -> User => User { id: 1, email: "a", row: none }; }
"#,
            ),
            (
                "src/main.tsr",
                r#"import ~/model.{User};
import ~/meta.{Table};
fn main() -> () { println("{User.table()} {User.new().columns()}"); }
"#,
            ),
        ],
    );
    let (code, text, err) = tsootr(&dir, &["expand", "src/model/model.tsr"]);
    assert_eq!((code, err.as_str()), (0, ""));
    let ran = tsootr(&dir, &["run", "."]);
    assert_eq!((ran.0, ran.2.as_str()), (0, ""));
    assert_snapshot!("package", format!("{text}\n{}", ran.1));

    std::fs::remove_dir_all(&dir).unwrap();
}

/// Code that can't be used is printed too.
#[test]
fn wrong_code() {
    let wrong = "derive Bad(ty: Type) -> Impl { quote { fn x() -> Int => 1; } }\n@derive(Bad) struct A {}\nfn main() -> () {}\n";
    let dir = files("wrong", &[("wrong.tsr", wrong)]);
    let (code, text, err) = tsootr(&dir, &["expand", "wrong.tsr"]);
    assert_eq!(code, 1);
    assert_eq!(text, "// @derive(Bad) on `A`\nfn x() -> Int => 1;\n");
    assert!(err.contains("error[E1306]"), "{err}");
    let (code, _, err) = tsootr(&dir, &["expand", "none.tsr"]);
    assert_eq!(code, 2);
    assert!(err.contains("`none.tsr` isn't a file"), "{err}");
    std::fs::remove_dir_all(&dir).unwrap();
}
