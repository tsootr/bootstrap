//! Packages that use other packages in directories.

use base::assert_snapshot;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Writes files into a new directory. A line `== path` begins each one.
fn write(name: &str, files: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tsootr-packages-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for part in files.split("== ").skip(1) {
        let (path, text) = part.split_once('\n').unwrap();
        // The fields that every package has.
        let text = text.replace("VERSION", "version = \"1.2.0\"\nedition = \"2026\"");
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir.canonicalize().unwrap()
}

/// What `tsootr` prints, and whether it succeeds.
fn tsootr(dir: &Path, args: &[&str]) -> (bool, String) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_tsootr"));
    c.args(args).current_dir(dir).env_remove("CI");
    let out = c.output().unwrap();
    let text = [out.stdout, out.stderr].concat();
    (out.status.success(), String::from_utf8(text).unwrap())
}

const SHAPES: &str = r#"
== app/tsootr.toml
[package]
name = "app"
VERSION
[dependencies]
"acme/shapes" = { path = "../libs/shapes", version = "1.1" }
"acme/units" = { path = "../libs/units" }
== app/src/main.tsr
import acme/shapes;
import acme/shapes.{Shape, Square};
import acme/shapes/round.{Circle, root};
import acme/units.{Meters};

@derive(Copy)
struct Dot {}
impl Shape for Dot { fn area(self) -> Float => 0.5; }

fn main() -> () {
    println("{shapes.about()}, {Square(Meters(3.0)).area()}, {Circle { radius: Meters(1.0) }.name()}");
    println("{shapes.largest([Dot {}, Dot {}])}, {Meters(2.5)}, {root(Meters(9.0))}");
    println(shapes.at([1], 4));
}
== app/src/main_test.tsr
import acme/units.{Meters};
test "a library in a test" { expect_eq("{Meters(1.0)}", "1.0 m"); }
== libs/units/tsootr.toml
[package]
name = "acme/units"
VERSION
== libs/units/src/units.tsr
@open @derive(Plain, Eq, Debug)
pub struct Meters(Float);
impl Show for Meters { fn show(self) -> Str => "{self.0} m"; }
== libs/shapes/tsootr.toml
[package]
name = "acme/shapes"
VERSION
[dependencies]
"acme/units" = { path = "../units" }
[dev-dependencies]
"acme/fakes" = { path = "../fakes" }
[interop]
c = true
libs = ["libm.so.6"]
== libs/shapes/about.txt
shapes
== libs/shapes/src/shapes.tsr
import acme/units.{Meters};

pub trait Shape {
    fn area(self) -> Float;
    fn name(self) -> Str => "a shape";
}
@open pub struct Square(Meters);
impl Shape for Square { fn area(self) -> Float => self.0.0 * self.0.0; }
pub fn about() -> Str => comptime.embed_file("about.txt").trim();
pub fn largest<T: Shape + Copy>(all: List<T>) -> Float =>
    all.iter().map(fn(s) => s.area()).fold(0.0, fn(a, b) => a.max(b));
pub fn at(xs: List<Int>, n: Int) -> Int => xs[n];
fn few(on: Bool, count: Int, size: Int) -> Int => if on { count } else { size };
pub fn some_lint() -> Int => few(true, 1, 2);
== libs/shapes/src/shapes_test.tsr
import acme/fakes;
import acme/units.{Meters};
test "squares" { expect_eq(Square(Meters(fakes.side())).area(), 4.0); }
== libs/shapes/src/round/round.tsr
import ~.{Shape};
import acme/units.{Meters};

@extern(c, "sqrt") fn c_sqrt(x: Float) -> Float;
@open pub struct Circle { radius: Meters }
impl Shape for Circle {
    fn area(self) -> Float => 3.0 * self.radius.0 * self.radius.0;
    fn name(self) -> Str => "a circle";
}
pub fn root(m: Meters) -> Float => c_sqrt(m.0);
== libs/shapes/examples/show/tsootr.toml
[package]
name = "show"
VERSION
[dependencies]
"acme/shapes" = { path = "../.." }
== libs/shapes/examples/show/src/main.tsr
import acme/shapes;
fn main() -> () { println(shapes.about()); }
== libs/fakes/tsootr.toml
[package]
name = "acme/fakes"
VERSION
[dependencies]
"acme/shapes" = { path = "../shapes" }
== libs/fakes/src/fakes.tsr
import acme/shapes;
pub fn side() -> Float { _ = shapes.about(); 2.0 }
"#;

/// The program uses the files, the C library and the packages of its
/// dependency, but not its tests and lints.
#[test]
fn a_package_uses_others() {
    let dir = write("others", SHAPES);
    let app = dir.join("app");
    assert_eq!(tsootr(&app, &["check"]), (true, "no errors\n".into()));
    let (fine, text) = tsootr(&app, &["build"]);
    assert!(fine, "{text}");
    let out = Command::new(app.join("target/debug/app")).output().unwrap();
    let mut said = String::from_utf8([out.stdout, out.stderr].concat()).unwrap();
    said.push_str("---- run\n");
    said.push_str(&tsootr(&app, &["run"]).1);
    assert_snapshot!("packages_run", said);
    for (package, count) in [("app", 1), ("libs/shapes", 1)] {
        let (fine, text) = tsootr(&dir.join(package), &["test"]);
        assert!(
            fine && text.contains(&format!("{count} passed")),
            "{package}: {text}"
        );
    }
    let (fine, text) = tsootr(&dir.join("libs/shapes/examples/show"), &["run"]);
    assert!(fine && text == "shapes\n", "{text}");
    std::fs::remove_dir_all(&dir).unwrap();
}

const WRONG: &str = r#"
== app/tsootr.toml
[package]
name = "app"
VERSION
[dependencies]
"acme/nowhere" = { path = "../nowhere" }
"acme/first" = { path = "../second" }
"acme/old" = { path = "../old", version = "1.4" }
"acme/round" = { path = "../round" }
"acme/twin" = { path = "../twin" }
"acme/nothing" = {}
== app/src/main.tsr
import acme/nowhere.{A};
fn main() -> () { discard(A {}); }
== second/tsootr.toml
[package]
name = "acme/second"
VERSION
== old/tsootr.toml
[package]
name = "acme/old"
VERSION
== round/tsootr.toml
[package]
name = "acme/round"
VERSION
[dependencies]
"acme/trip" = { path = "../trip" }
== trip/tsootr.toml
[package]
name = "acme/trip"
VERSION
[dependencies]
"acme/round" = { path = "../round" }
"acme/twin" = { path = "../other/twin" }
== twin/tsootr.toml
[package]
name = "acme/twin"
VERSION
== other/twin/tsootr.toml
[package]
name = "acme/twin"
VERSION
"#;

const HIDDEN: &str = r#"
== app/tsootr.toml
[package]
name = "app"
VERSION
[dependencies]
"acme/lib" = { path = "../lib" }
"acme/far" = "1.4"
[dev-dependencies]
"acme/fakes" = { path = "../fakes" }
== app/src/main.tsr
import acme/lib;
import acme/lib.{Lock, hidden};
import acme/lib/deeper;
import acme/lib/inner.{open};
import acme/far;
import acme/fakes;
import acme/none/at/all;
fn main() -> () {
    open(Lock { n: 1 });
    lib.closed();
    far.away();
    fakes.fake();
}
== app/src/main_test.tsr
import acme/fakes.{fake};
test "fakes" { fake(); }
== fakes/tsootr.toml
[package]
name = "acme/fakes"
VERSION
== fakes/src/fakes.tsr
pub fn fake() -> () {}
== lib/tsootr.toml
[package]
name = "acme/lib"
VERSION
== lib/src/lib.tsr
pub struct Lock { n: Int }
pub(pkg) fn hidden() -> () {}
fn closed() -> () {}
pub fn wrong() -> Int => "text";
== lib/src/lib_test.tsr
test "not part of the application" { nothing(); }
== lib/src/inner/inner.tsr
import ~.{Lock};
pub fn open(lock: Lock) -> () {}
"#;

/// Mistakes in `tsootr.toml`, and what one package can't use of another.
#[test]
fn mistakes_with_packages() {
    let mut all = String::new();
    for (name, files) in [("wrong", WRONG), ("hidden", HIDDEN)] {
        let dir = write(name, files);
        let (fine, text) = tsootr(&dir.join("app"), &["check"]);
        assert!(!fine);
        all.push_str(&text.replace(&dir.display().to_string(), "…"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
    assert_snapshot!("packages_mistakes", all);
}

/// `app` needs `acme/port`, whose dependency `acme/io` contains system code.
const SYSTEM: &str = r#"
== app/tsootr.toml
[package]
name = "app"
VERSION
[dependencies]
"acme/port" = { path = "../port" }
[dev-dependencies]
"acme/probe" = { path = "../probe" }
SYSTEM
== app/src/main.tsr
import acme/port;
fn main() -> () { println(port.speed()); }
== port/tsootr.toml
[package]
name = "acme/port"
VERSION
[dependencies]
"acme/io" = { path = "../io" }
[dev-dependencies]
"acme/unseen" = { path = "../unseen" }
== port/src/port.tsr
import acme/io;
pub fn speed() -> Int => io.speed();
== io/tsootr.toml
[package]
name = "acme/io"
VERSION
[system]
code = true
== io/src/io.tsr
pub fn speed() -> Int => 9600;
== probe/tsootr.toml
[package]
name = "acme/probe"
VERSION
[system]
code = true
== probe/src/probe.tsr
pub fn probe() -> () {}
== unseen/tsootr.toml
[package]
name = "acme/unseen"
VERSION
[system]
code = true
"#;

/// Only the package that is built says which packages with system code it
/// uses. What a dependency needs for its own tests doesn't count.
#[test]
fn permission_for_system_code() {
    let code = "import std/sys;\n@system\nfn main() -> () {}\n";
    let mut all = String::new();
    for (system, main) in [
        ("", None),
        ("[system]\nallow = [\"acme/io\"]", None),
        ("[system]\nallow = [\"acme/io\", \"acme/probe\"]", None),
        (
            "[system]\nallow = [\"acme/io\", \"acme/probe\", \"acme/unseen\"]",
            None,
        ),
        (
            "[system]\ncode = false\nallow = [\"acme/io\", \"acme/probe\"]",
            Some(code),
        ),
        (
            "[system]\ncode = true\nallow = [\"acme/io\", \"acme/probe\"]",
            Some(code),
        ),
    ] {
        let dir = write(
            "system",
            &SYSTEM.replace("\nSYSTEM\n", &format!("\n{system}\n")),
        );
        if let Some(main) = main {
            std::fs::write(dir.join("app/src/main.tsr"), main).unwrap();
        }
        let (_, text) = tsootr(&dir.join("app"), &["check"]);
        let text = text.replace(&dir.display().to_string(), "…");
        all.push_str(&format!("==== {system}\n{text}"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
    // A file outside a package.
    let dir = write("system-file", &format!("== alone.tsr\n{code}"));
    let (_, text) = tsootr(&dir, &["check", "alone.tsr"]);
    let text = text.replace(&dir.display().to_string(), "…");
    all.push_str(&format!("==== a single file\n{text}"));
    std::fs::remove_dir_all(&dir).unwrap();
    assert_snapshot!("packages_system", all);
}

/// The program doesn't say where the package is, nor where `tsootr` ran.
#[test]
fn the_same_source_gives_the_same_program() {
    let build = |dir: &Path, from: &Path, args: &[&str]| {
        let app = dir.join("app");
        let path = app.to_str().unwrap();
        let (fine, text) = tsootr(from, &[&["build", path], args].concat());
        assert!(fine, "{text}");
        std::fs::read(app.join("target/debug/app")).unwrap()
    };
    let one = write("same", SHAPES);
    let two = write("same-in-a-folder-with-another-name", SHAPES);
    // Not the library of the program.
    std::fs::create_dir_all(two.join("std/prelude")).unwrap();
    std::fs::write(two.join("std/prelude/list.tsr"), "").unwrap();
    for args in [&[][..], &["--strip"]] {
        let first = build(&one, &one.join("app"), args);
        for from in [
            two.join("app"),
            two.join("app/src"),
            two.clone(),
            one.clone(),
        ] {
            assert!(build(&two, &from, args) == first, "{args:?} from {from:?}");
        }
    }
    for dir in [one, two] {
        std::fs::remove_dir_all(dir).unwrap();
    }
}
