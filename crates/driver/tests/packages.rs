//! Packages that use other packages in directories.

use base::assert_snapshot;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Writes files into a new directory. A line `== path` begins each one.
fn write(name: &str, files: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tsootr-packages-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let files = format!("\n{}", files.trim_end_matches('\n'));
    for part in files.split("\n== ").skip(1) {
        let (path, text) = part.split_once('\n').unwrap();
        let text = format!("{text}\n");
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
    c.args(args).current_dir(dir);
    c.env_remove("CI").env_remove("TSOOTR_STD");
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
@derive(Plain, Eq, Debug)
export struct Meters(Float);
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

export trait Shape {
    fn area(self) -> Float;
    fn name(self) -> Str => "a shape";
}
export struct Square(Meters);
impl Shape for Square { fn area(self) -> Float => self.0.0 * self.0.0; }
export fn about() -> Str => comptime.embed_file("about.txt").trim();
export fn largest<T: Shape + Copy>(all: List<T>) -> Float =>
    all.iter().map(fn(s) => s.area()).fold(0.0, fn(a, b) => a.max(b));
export fn at(xs: List<Int>, n: Int) -> Int => xs[n];
fn few(on: Bool, count: Int, size: Int) -> Int => if on { count } else { size };
export fn some_lint() -> Int => few(true, 1, 2);
== libs/shapes/src/shapes_test.tsr
import acme/fakes;
import acme/units.{Meters};
test "squares" { expect_eq(Square(Meters(fakes.side())).area(), 4.0); }
== libs/shapes/src/round/round.tsr
import ~.{Shape};
import acme/units.{Meters};

@extern(c, "sqrt") fn c_sqrt(x: Float) -> Float;
export struct Circle { radius: Meters }
impl Shape for Circle {
    fn area(self) -> Float => 3.0 * self.radius.0 * self.radius.0;
    fn name(self) -> Str => "a circle";
}
export fn root(m: Meters) -> Float => c_sqrt(m.0);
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
export fn side() -> Float { _ = shapes.about(); 2.0 }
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
export fn fake() -> () {}
== lib/tsootr.toml
[package]
name = "acme/lib"
VERSION
== lib/src/lib.tsr
export opaque struct Lock { n: Int }
export(package) fn hidden() -> () {}
fn closed() -> () {}
export fn wrong() -> Int => "text";
== lib/src/lib_test.tsr
test "not part of the application" { nothing(); }
== lib/src/inner/inner.tsr
import ~.{Lock};
export fn open(lock: Lock) -> () {}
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

/// A member of a workspace can be beside it, and a dependency of another member.
#[test]
fn a_member_beside_the_workspace() {
    let files = r#"
== app/tsootr.toml
[package]
name = "app"
VERSION
[dependencies]
"acme/lib" = { path = "../lib" }
[workspace]
members = ["../lib"]
== app/src/main.tsr
import acme/lib;
fn main() -> () { println(lib.one()); }
== lib/tsootr.toml
[package]
name = "acme/lib"
VERSION
== lib/src/lib.tsr
export fn one() -> Int => 1;
"#;
    let dir = write("beside", files);
    assert_eq!(
        tsootr(&dir.join("app"), &["check"]),
        (true, "no errors\n".into())
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A member that has no package is an error, also if the workspace is a package itself.
#[test]
fn a_member_that_does_not_exist() {
    let files = r#"
== tsootr.toml
[package]
name = "app"
VERSION
[workspace]
members = ["nowhere", "none/*"]
== src/main.tsr
fn main() -> () {}
"#;
    let dir = write("no-member", files);
    let (right, out) = tsootr(&dir, &["check"]);
    assert!(!right);
    for (member, at) in [("nowhere", "6:12"), ("none/*", "6:23")] {
        let error = format!("error[E1204]: there is no package in the directory `{member}`");
        assert!(out.contains(&error), "{out}");
        assert!(out.contains(&format!("tsootr.toml:{at}")), "{out}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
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
export fn speed() -> Int => io.speed();
== io/tsootr.toml
[package]
name = "acme/io"
VERSION
[system]
code = true
== io/src/io.tsr
export fn speed() -> Int => 9600;
== probe/tsootr.toml
[package]
name = "acme/probe"
VERSION
[system]
code = true
== probe/src/probe.tsr
export fn probe() -> () {}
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

/// A type that hides its address, and functions with and without marks.
const MARKS: &str = r#"
== tsootr.toml
[package]
name = "app"
VERSION
[system]
code = true
== src/main.tsr
import std/sys;

/// One number that is kept at an address.
struct Slot { at: sys.PtrMut<Int> }

impl Slot {
    /// The first slot of the static memory.
    fn first() -> Slot {
        // Safety: an `Int` whose bytes are 0 is valid.
        Slot { at: sys.PtrMut.at(@system { sys.static_of<Int>() }) }
    }

    fn get(self) -> Int {
        // Safety: the memory exists as long as the process.
        @system { self.at.read() }
    }

    fn set(mut self, n: Int) -> () {
        // Safety: as for `get`, and nothing else writes to it.
        if n != 0 { @system { self.at.write(n); } }
    }
}

/// Safety: `p` holds a valid `Int`.
@system
fn twice(p: sys.Ptr<Int>) -> Int {
    // Safety: the caller answers for `p`.
    val n = @system { p.read() };
    n * 2
}

fn main() -> () {
    mut s = Slot.first();
    s.set(21);
    println(s.get());
    // Safety: the slot is valid.
    println(@system { twice(s.at.as_const()) });
    val at = s.at.as_const();
    // Safety: the slot is valid.
    val inner = @system { fn() => twice(at) + 1 };
    println(inner());
    if s.get() == 21 {
        // Safety: the slot is valid.
        @system { println(twice(s.at.as_const())) }
    }
}

test "a slot" {
    mut s = Slot.first();
    s.set(4);
    expect(s.get() == 4);
}
test "ordinary" {
    expect(1 + 1 == 2);
}
"#;

/// Every mistake with the marks.
const WRONG_MARKS: &str = r##"
== tsootr.toml
[package]
name = "app"
VERSION
[system]
code = true
== src/main.tsr
import std/sys;
import std/sys.{Ptr, read_at};

/// Reads it.
@system
fn no_text(p: Ptr<Int>) -> Int => p.read();

/// Safety: `p` is valid.
@system
fn good(p: Ptr<Int>) -> Int => p.read();

/// Safety: `p` is valid.
@system
fn arrow(p: Ptr<Int>) -> Int
// Safety: the caller answers for `p`.
=> @system { p.read() };

export fn shown(p: Ptr<Int>) -> Int => 1;
export fn shown_list() -> List<Ptr<Int>> => [];
export opaque struct Keeper { p: Ptr<Int> }
impl Keeper {
    fn inner(self) -> Option<Ptr<Int>> => some(self.p);
    fn is_null(self) -> Bool => self.p.is_null();
}
export trait Finds { fn find(self) -> Ptr<Int>; }

@system
struct Old { n: Int }

@system
impl Send for Keeper {}

@system
trait Bad {}

trait Shows { fn show_it(self) -> Int; }
impl Shows for Keeper {
    /// Safety: valid.
    @system
    fn show_it(self) -> Int => 1;
}

fn uses(p: Ptr<Int>) -> Int {
    val f = read_at<Int>;
    val g = good;
    @system {
        /// Safety: `p` is valid.
        @system
        fn inside(p: Ptr<Int>) -> Int => p.read();
        inside(p) + good(p)
    }
}

fn arms(n: Int, p: Ptr<Int>) -> Int => match n {
    // Safety: valid.
    1 => @system { p.read() },
    2 => @system { p.read() },
    // Safety:
    3 => @system { p.read() },
    // Safety: valid.
    _ => p.read() + @system { p.read() },
};

fn twoblocks(p: Ptr<Int>) -> Int {
    // Safety: fine.
    val x = @system { p.read() } + @system { p.read() };
    // Safety: fine.
    val y = p.read();
    /* Safety: fine. */
    val z = max(1, @system { p.read() });
    val s = "{p.read()} {good(p)}";
    x + y + z + size_of_it() + s.len()
}

fn size_of_it() -> Int => sys.size_of<Int>() + sys.read_at<Int>(8);

/// Safety: nothing.
@system
fn main() -> () {}
trait Reads {
    /// Safety: it is valid.
    @system
    fn get_it(self) -> Int;
}
impl Reads for Keeper {
    /// Safety: it is valid.
    @system
    fn get_it(self) -> Int {
        // Safety: the caller says so.
        @system { self.p.read() }
    }
}
fn by_trait<T: Reads>(x: T, k: Keeper, d: Reads) -> Int =>
    x.get_it() + k.get_it() + d.get_it() + Reads.get_it(k);
fn mapped(ps: List<Ptr<Int>>) -> List<Int> => ps.iter().map(good).collect();
fn mapped_by_closure(ps: List<Ptr<Int>>) -> List<Int> => ps.iter().map(fn(p) => p.read()).collect();
fn with_default(n: Int = good(Ptr.null())) -> Int => n;
"##;

/// `run` and `test` compile a program that uses addresses, and `fmt` keeps
/// the blocks.
#[test]
fn marks_of_system_code() {
    let dir = write("marks", MARKS);
    assert_eq!(tsootr(&dir, &["run"]), (true, "21\n42\n43\n42\n".into()));
    let (fine, text) = tsootr(&dir, &["test"]);
    assert!(fine && text.contains("2 passed"), "{text}");
    let (fine, text) = tsootr(&dir, &["fmt", "--check", "src"]);
    assert!(fine, "{text}");
    std::fs::remove_dir_all(&dir).unwrap();
    let dir = write("wrong-marks", WRONG_MARKS);
    let (fine, text) = tsootr(&dir, &["check"]);
    assert!(!fine);
    std::fs::remove_dir_all(&dir).unwrap();
    assert_snapshot!("packages_marks", text);
}

/// A `@system` block switches no check off: owners, types, bounds and overflow
/// are checked in it as everywhere.
#[test]
fn checks_in_system_code() {
    let program = |body: &str| {
        format!(
            "== tsootr.toml\n[package]\nname = \"app\"\nVERSION\n[system]\ncode = true\n\
             == src/main.tsr\nfn eat(own v: List<Int>) -> Int => v.len();\n\
             fn main() -> () with Stdio {{\n    val xs = [1, 2];\n    mut n = 9223372036854775807;\n    \
             // Safety: nothing here is dangerous.\n    @system {{ {body} }}\n}}\n"
        )
    };
    for (name, body, message) in [
        ("owner", "println(eat(xs)); println(xs);", "error[E0302]"),
        (
            "borrow",
            "mut ys = xs; for y in ys { ys.push(y); }",
            "error[E0310]",
        ),
        ("type", "val s: Str = n;", "error[E0201]"),
        (
            "bounds",
            "println(xs[n - 9223372036854775800]);",
            "out of bounds",
        ),
        ("overflow", "n += xs[0]; println(n);", "overflow"),
    ] {
        let dir = write(&format!("system-{name}"), &program(body));
        let (fine, text) = tsootr(&dir, &["run"]);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!fine && text.contains(message), "{name}: {text}");
    }
}

/// Types whose authors promise that another task can use their addresses.
const SEND: &str = r#"
== tsootr.toml
[package]
name = "app"
VERSION
[system]
code = true
== src/main.tsr
import std/sys;
import std/sys.{Ptr, PtrMut};

/// A number that one task writes and another one reads.
struct Slot { at: PtrMut<Int> }

// Safety: the memory exists as long as the process, and only a method with
// `mut self` writes to it.
@system
impl Send for Slot {}

impl Slot {
    fn first() -> Slot {
        // Safety: an `Int` whose bytes are 0 is valid.
        Slot { at: PtrMut.at(@system { sys.static_of<Int>() }) }
    }

    fn get(self) -> Int {
        // Safety: see `Send`.
        @system { self.at.read() }
    }

    fn set(mut self, n: Int) -> () {
        // Safety: see `Send`.
        @system { self.at.write(n); }
    }
}

/// Addresses in other types, and a type parameter.
struct Shared<T> { all: List<Option<Ptr<T>>>, pair: (Ptr<T>, Int), slot: Slot }

// Safety: nothing reads the addresses.
@system
impl<T: Send> Send for Shared<T> {}

/// A variant.
variant Place { Nowhere, At(Ptr<Int>) }

// Safety: nothing reads the address.
@system
impl Send for Place {}

fn sent<T: Send>(own x: T) -> T => scope {
    val t = spawn { x };
    t.join()
};

fn main() -> () {
    mut s = Slot.first();
    s.set(7);
    val back = scope {
        val t = spawn {
            mut mine = s;
            mine.set(mine.get() + 1);
            mine
        };
        t.join()
    };
    println(back.get());
    val shared: Shared<Int> = Shared { all: [none], pair: (Ptr.null(), 3), slot: back };
    val other = sent(shared);
    println("{other.pair.1} {other.slot.get()}");
    println(sent(Place.At(Ptr.null())) is .At(p));
    // A number is `Send`.
    val number: Ptr<Int> = Ptr.at(5);
    println(sent(number.addr()));
}
"#;

/// Promises that can't be made, and types without the promise.
const WRONG_SEND: &str = r#"
== tsootr.toml
[package]
name = "app"
VERSION
[system]
code = true
== src/main.tsr
import std/sys.{Ptr, PtrMut};

struct Plain1 { at: PtrMut<Int> }
struct Outer { inner: Plain1 }
struct Shared<T> { at: Ptr<T> }
// Safety: fine.
@system
impl<T: Send> Send for Shared<T> {}

struct NoBound<T> { at: Ptr<T> }
// Safety: fine.
@system
impl<T> Send for NoBound<T> {}

struct Counted { at: Ptr<Int>, r: SharedPtr<Int> }
// Safety: fine.
@system
impl Send for Counted {}

struct Nested { p: Plain1 }
// Safety: fine.
@system
impl Send for Nested {}

struct Only<T> { at: Ptr<T> }
// Safety: fine.
@system
impl Send for Only<Int> {}

struct More<T> { at: Ptr<T> }
// Safety: fine.
@system
impl<T: Send + Show> Send for More<T> {}

struct Silent { at: Ptr<Int> }
@system
impl Send for Silent {}

struct Unmarked { at: Ptr<Int> }
impl Send for Unmarked {}

struct ByNumber<T> { at: UInt }
// Safety: fine.
@system
impl<T: Send> Send for ByNumber<T> {}

struct Methods { at: Ptr<Int> }
// Safety: fine.
@system
impl Send for Methods { fn more(self) -> Int => 1; }

// Safety: fine.
@system
impl Send for List<Ptr<Int>> {}

fn sent<T: Send>(own x: T) -> T => x;

fn main() -> () {
    val p: Ptr<Int> = Ptr.null();
    val o = Outer { inner: Plain1 { at: PtrMut.null() } };
    scope {
        spawn { println(p.is_null()); }
        spawn { println(o.inner.at.is_null()); }
    }
    discard(sent(p));
    discard(sent([p]));
    val s: Shared<SharedPtr<Int>> = Shared { at: Ptr.null() };
    discard(sent(s));
    val n: ByNumber<SharedPtr<Int>> = ByNumber { at: 1 };
    discard(sent(n));
    scope { spawn { discard(n.at); } }
}
"#;

/// Every way into another task.
const ADDRESSES_TO_TASKS: &[&str] = &[
    r#"
== tsootr.toml
[package]
name = "app"
VERSION
[system]
code = true
== src/main.tsr
import std/sys.{Ptr, PtrMut};

struct Bare { at: PtrMut<Int> }
struct Outer { inner: Bare }

fn main() -> () {
    val p: Ptr<Int> = Ptr.null();
    val o = Outer { inner: Bare { at: PtrMut.null() } };
    scope {
        spawn { println(p.is_null()); }
        spawn { println(o.inner.at.is_null()); }
    }
    val made = scope { val t = spawn { Bare { at: PtrMut.null() } }; t.join() };
    println(made.at.is_null());
    val (tx, rx) = channel<Ptr<Int>>(capacity: 1);
    val f: fn() -> Bool = fn() => p.is_null();
    val fs = [f];
    parallel for i in 0..2 { println(p.offset(i).is_null()); }
}
"#,
    r#"
== tsootr.toml
[package]
name = "app"
VERSION
[system]
code = true
== src/main.tsr
import std/sys.{Ptr};
import std/sync.{Mutex};

fn main() -> () {
    val (tx, rx) = channel<Ptr<Int>>(capacity: 1);
    val (tr, rr) = channel<SharedPtr<Int>>(capacity: 1);
    val shared = SyncSharedPtr.new(Ptr<Int>.null());
    val locked = Mutex.new(Ptr<Int>.null());
    scope {
        spawn { _ = tx.send(Ptr.null()) catch {}; }
        spawn { _ = tr.send(SharedPtr.new(1)) catch {}; }
        spawn { println(shared.is_null()); }
        spawn { println(locked.lock(fn(p) => p.is_null())); }
        println(rx.recv() is some(p));
        println(rr.recv() is some(p));
    }
}
"#,
];

/// An address stays in its task, unless its type has a `@system impl Send`.
#[test]
fn addresses_and_tasks() {
    let dir = write("send", SEND);
    let said = "8\n3 8\ntrue\n5\n";
    assert_eq!(tsootr(&dir, &["run"]), (true, said.into()));
    std::fs::remove_dir_all(&dir).unwrap();
    let mut all = String::new();
    for files in [WRONG_SEND].iter().chain(ADDRESSES_TO_TASKS) {
        let dir = write("wrong-send", files);
        let (fine, text) = tsootr(&dir, &["check"]);
        assert!(!fine);
        all.push_str(&text);
        std::fs::remove_dir_all(&dir).unwrap();
    }
    assert_snapshot!("packages_send", all);
}

/// The code that a derive writes needs the marks too, and the permission is
/// that of the package with the derive.
#[test]
fn system_code_from_a_derive() {
    let files = |body: &str| {
        let text = r#"
== app/tsootr.toml
[package]
name = "app"
VERSION
[dependencies]
"acme/zero" = { path = "../zero" }
[system]
allow = ["acme/zero"]
== app/src/main.tsr
import acme/zero.{SizeOf};
@derive(SizeOf)
struct Pair { a: Int, b: Int }
fn main() -> () { println(Pair { a: 1, b: 2 }.size()); }
== zero/tsootr.toml
[package]
name = "acme/zero"
VERSION
[system]
code = true
== zero/src/zero.tsr
import std/sys;
export trait SizeOf { fn size(self) -> Int; }
export derive SizeOf(ty: Type) -> Impl {
    quote {
        impl SizeOf for {ty} {
            fn size(self) -> Int {
                BODY
            }
        }
    }
}
"#;
        write("derive", &text.replace("BODY", body))
    };
    let mut all = String::new();
    for body in [
        "// Safety: 15 isn't the largest `Int`.\n                @system { sys.scalar_next<Int>(15, true) }",
        "@system { sys.scalar_next<Int>(15, true) }",
        "sys.scalar_next<Int>(15, true)",
    ] {
        let dir = files(body);
        let (_, text) = tsootr(&dir.join("app"), &["run"]);
        let (_, own) = tsootr(&dir.join("zero"), &["check"]);
        let text = format!("==== {body}\n{text}---- the derive\n{own}");
        all.push_str(&text.replace(&dir.display().to_string(), "…"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
    assert_snapshot!("packages_system_derive", all);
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
