//! Capabilities, contracts, attributes and compile-time parameters (step
//! 2.7 of the development plan).

use base::assert_snapshot;
use base::folders;
use base::source::SourceMap;
use db::Db;
use resolve::{PackageDiagnostics, Pkg, loader};
use std::path::PathBuf;
use types::CheckDiagnostics;

fn std_dir() -> PathBuf {
    folders::std()
}

fn temp_dir(name: &str, files: &[(&str, &str)]) -> PathBuf {
    // Tests run in parallel: each call gets its own directory.
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("tsootr-caps-{name}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (path, text) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    dir
}

const MANIFEST: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n";

fn load(files: &[(&str, &str)]) -> (Db, SourceMap) {
    let mut all = vec![("tsootr.toml", MANIFEST)];
    all.extend_from_slice(files);
    let dir = temp_dir("app", &all);
    let mut db = Db::new();
    let mut sources = SourceMap::new();
    loader::load(&mut db, &mut sources, &dir, Some(&std_dir()), &dir).unwrap();
    (db, sources)
}

/// The errors of names and types of the package, rendered.
fn errors(db: &Db, sources: &SourceMap, pkg: Pkg) -> String {
    let mut out = String::new();
    if let Pkg::Local(i) = pkg {
        for d in db.get::<PackageDiagnostics>(&i).iter() {
            out.push_str(&d.render(sources));
            out.push('\n');
        }
    }
    for d in db.get::<CheckDiagnostics>(&pkg).iter() {
        out.push_str(&d.render(sources));
        out.push('\n');
    }
    out
}

/// One program for each rule, with the errors it gives.
const CASES: &[&str] = &[
    // A `subscript` has no `with` clause.
    r#"struct Row { cells: List<Int> }
impl Row {
    subscript (self, i: Int) -> Int {
        println(i);
        yield self.cells[i];
    }
}
"#,
    // Capabilities: `with`, `using`, the aliases, tests and `main`.
    r#"capability trait Db {
    fn load(self, id: Int) -> Str;
}

struct MemDb {}

impl Db for MemDb {
    fn load(self, id: Int) -> Str => "user {id}";
}

fn name(id: Int) -> Str with Db => Db.load(id);

fn greet(id: Int) -> () {
    println(name(id));
}

fn quiet(id: Int) -> Str with Db => name(id);

fn logs() -> () {
    log.info("hello");
    println(fs.exists("a"));
    println(env.nothing());
}

fn provided() -> Str {
    using Db = MemDb {} {
        name(1)
    }
}

fn not_a_db() -> () {
    using Db = 42 {
    }
}

test "tests need `using` too" {
    val n = name(1);
}

fn main() -> () {
    println(quiet(1));
}
"#,
    // `comptime` parameters.
    r#"enum Axis { X, Y }

val LIMIT = 8;

fn tile(comptime n: Int, comptime axis: Axis, x: Int) -> Int => n + x;

fn bad_type(comptime s: Str) -> () {}

fn forward(comptime n: Int) -> Int => tile(n, .X, 0);

fn change(comptime n: Int) -> () {
    n = 3;
}

fn main() -> () {
    val k = 4;
    val a = tile(16, .Y, k);
    val b = tile(LIMIT, axis: .X, x: 1);
    val c = tile(-(2), .X, 1);
    val d = tile(k, .X, 1);
}
"#,
    // Contracts: bodies, clauses, restrictions.
    r#"capability trait Db {
    fn exists(self, id: Int) -> Bool;
}

contract positive(x: Int) = x > 0 else "{x} must be positive";

contract known(id: Int) = Db.exists(id);

contract changes(mut x: Int) = x > 0;

contract ping(n: Int) = pong(n);
contract pong(n: Int) = ping(n - 1);

fn count(s: Str) -> Int fails Utf8Error => s.len();

contract parses(s: Str) = (try count(s)) > 0;

contract wrong(x: Int) = x + 1;

fn halve(x: Int) -> Int
    requires positive(x), x % 2 == 0
    ensures result * 2 == x, result < old(x)
{
    x / 2
}

fn early(x: Int) -> Int
    requires result > 0
{
    x
}

struct Range2 {
    lo: Int,
    hi: Int,
    invariant lo <= hi else "empty range",
    invariant width(),
}

trait Shape {
    fn area(self) -> Float requires true;
}

struct Square { side: Float }

impl Shape for Square {
    fn area(self) -> Float requires self.side >= 0.0 => self.side * self.side;
}
"#,
    // Attributes.
    r#"@derive(Error, Debug)
enum LoadError {
    @{ msg: "file {path} not found" }
    Missing(path: Str),
    Corrupt,
    @{ msg: "bad", colour: "red" }
    Other,
}

@derive(Eq)
struct Point {
    @data(rename: "px") x: Int,
    y: Int,
}

@derive(Columns)
struct Customer {
    @column("email_address") email: Str,
}

@inline @inline
fn twice() -> () {}

@open
fn not_a_struct() -> () {}

@skip("later")
test "skipped" {}

@inlin
fn typo() -> () {}
"#,
    // `with` on an `impl`: what its methods may use, and what creating a
    // value needs. Functions named `ok…` give no error.
    r#"import std/io.{IoError};
struct Temp { path: Str }
impl Drop for Temp with Stdio {
    fn drop(mut self) -> () { println(self.path); }
}

struct Plug(Int);
impl Show for Plug with Stdio, Clock {
    fn show(self) -> Str { println("show"); "plug" }
}

struct Mark;
impl Show for Mark with Stdio { fn show(self) -> Str { println("m"); "mark" } }

enum Way { Left, Right(n: Int) }
impl Show for Way with Stdio { fn show(self) -> Str { println("w"); "way" } }

fn literal() -> Temp => Temp { path: "a" };
fn tuple() -> Plug with Clock => Plug(1);
fn marker() -> Mark => Mark;
fn variant() -> Way => Way.Left;
fn short_variant() -> Way => .Right(1);
fn apply(f: fn(own Int) -> Way) -> Way => f(1);
fn as_function() -> Way => apply(Way.Right);

fn ok_declared() -> Temp with Stdio => Temp { path: "a" };
fn ok_function() -> Way with Stdio => apply(Way.Right);
fn ok_destroyed(own t: Temp) -> () {}
fn ok_called(p: Plug, w: Way) -> Str => p.show() + w.show();
fn ok_matched(w: Way) -> Int => match w { .Left => 0, .Right(n) => n };

struct Screen {}
impl Stdio for Screen {
    fn read(self, max: Int) -> Bytes fails IoError => b"";
    fn write(self, data: Bytes) -> () fails IoError {}
    fn write_err(self, data: Bytes) -> () fails IoError {}
}
fn ok_provided() -> () {
    using Stdio = Screen {} { val t = Temp { path: "b" }; }
}

test "a test holds nothing" {
    val t = Temp { path: "a" };
}

fn main() -> () { val t = Temp { path: "main" }; }
"#,
    r#"capability trait Db {
    fn load(self) -> Int;
}

struct Missing { n: Int }
impl Drop for Missing {
    fn drop(mut self) -> () { println("gone"); }
}

struct OnMethod { n: Int }
impl Drop for OnMethod {
    fn drop(mut self) -> () with Stdio { println("gone"); }
}

struct Alone { n: Int }
impl Alone with Stdio {
    fn say(self) -> () with Stdio { println("hi"); }
}

trait Says { fn says(self) -> (); }
impl Says for Int with Stdio { fn says(self) -> () { println("int"); } }
impl Says for Str { fn says(self) -> () { println("str"); } }

@derive(Plain)
struct Dot { x: Int }
impl Says for Dot with Stdio { fn says(self) -> () { println("dot"); } }

struct Name { s: Str }
impl From<Int> for Name with Stdio {
    fn from(own n: Int) -> Name { println("from"); Name { s: "" } }
}

struct Logged { n: Int }
impl Db for Logged with Stdio {
    fn load(self) -> Int { println("load"); self.n }
}
fn uses() -> Int with Db => Db.load();
fn main() -> () { using Db = Logged { n: 1 } { println(uses()); } }
"#,
    // What a capability can't have, and what can't be written twice.
    r#"capability trait Many<T> { fn all(self) -> Int; }
capability trait Typed { type Out; fn out(self) -> Int; }
capability trait Db {
    fn load(self) -> Int;
    fn save<T>(self, x: T) -> ();
    fn same(o: Self) -> Bool;
    fn open() -> Int;
}
struct Fake {}
impl Db for Fake {
    fn load(self) -> Int => 1;
    fn save<T>(self, x: T) -> () {}
    fn same(o: Fake) -> Bool => true;
    fn open() -> Int => 2;
}
fn uses(d: Db) -> Int with Db { Db.save(1); _ = Db.same(d); Db.load() + Db.open() }
fn twice() -> Int with Db, Db => Db.load();
fn given() -> Int { using Db = Fake {}, Db = Fake {} { Db.load() } }
fn takes(f: fn() -> Int with Db) -> Int => f();
@derive(Default)
struct Made { n: Int }
trait Says { fn says(self) -> Int; }
impl Says for Made with Db { fn says(self) -> Int => Db.load(); }
type Load = fn() -> Int;
fn gives() -> Load with Db => fn() => Db.load();
fn main() -> () with Std, Stdio {}
"#,
];

#[test]
fn capability_contract_attribute_errors() {
    let mut out = String::new();
    for case in CASES {
        out.push_str("=====\n");
        out.push_str(case);
        out.push_str("-----\n");
        let (db, sources) = load(&[("src/main.tsr", case)]);
        out.push_str(&errors(&db, &sources, Pkg::Local(0)));
    }
    assert_snapshot!("capability_errors", out);
}

/// Only the module of a type can write `with` on its `impl` blocks, and a
/// creation in another module needs the capability too.
#[test]
fn impl_with_in_other_modules() {
    let (db, sources) = load(&[
        (
            "src/files/files.tsr",
            "@open\npub struct Temp { path: Str }\nimpl Drop for Temp with Stdio {\n    fn drop(mut self) -> () { println(self.path); }\n}\n",
        ),
        (
            "src/main.tsr",
            "import ~/files.{Temp};\n\ntrait Says { fn says(self) -> (); }\nimpl Says for Temp with Clock { fn says(self) -> () {} }\nimpl Says for Str { fn says(self) -> () {} }\n\nfn make() -> Temp => Temp { path: \"a\" };\nfn main() -> () { val t = make(); }\n",
        ),
    ]);
    assert_snapshot!("impl_with_modules", errors(&db, &sources, Pkg::Local(0)));
}

/// Who can name the implementations of the system.
#[test]
fn names_the_system() {
    let main = r#"
import std/fs.{SystemFs};
import std/io.{SystemStdio};
import std/prelude.{SystemClock};

struct Keeps { to: SystemFs }
val ALWAYS: SystemFs = SystemFs;

fn helper() -> SystemFs with Fs => SystemFs;
fn clock() -> SystemClock with Clock => SystemClock;
fn main() -> () with Fs {
    _ = Keeps { to: SystemFs };
    val f = fn() => SystemFs;
    _ = f();
    fn inner() -> SystemFs with Fs => SystemFs;
    using Stdio = SystemStdio { println(1); }
}
fn again() -> () with Stdio { main(); }
fn value() -> fn() -> () => main;
test "a unit" { _ = SystemClock; _ = SystemFs; }
@integration
test "real" with Fs { _ = SystemFs; _ = SystemStdio; }
"#;
    let beside = r#"
import std/prelude.{SystemClock};
import std/io.{SystemStdio};
fn time() -> SystemClock => SystemClock;
fn out() -> SystemStdio => SystemStdio;
"#;
    let (db, sources) = load(&[
        ("src/main.tsr", main),
        ("src/main_test.tsr", beside),
        ("tests/all.tsr", beside),
    ]);
    assert_snapshot!("names_the_system", errors(&db, &sources, Pkg::Local(0)));
}

/// A function inside another one has its own capabilities and errors, and the
/// one around it keeps its own.
#[test]
fn a_nested_function_leaves_no_trace() {
    let main = r#"
@derive(Error, Debug)
@{ msg: "bad" }
struct Bad {}
fn outer() -> () {
    fn inner() -> () fails Bad with Stdio { println("a"); }
    println("b");
    fail Bad {};
}
fn main() -> () { outer(); }
"#;
    let (db, sources) = load(&[("src/main.tsr", main)]);
    assert_snapshot!("nested_function", errors(&db, &sources, Pkg::Local(0)));
}

/// A function inside another one sees neither the type parameters nor the
/// functions around it, knows its own bounds, and is there from its declaration
/// to the end of its block.
#[test]
fn what_a_nested_function_sees() {
    let main = r#"
struct S { n: Int }
impl S { fn f(self) -> Int { fn g(s: Self) -> Int => s.n; g(self) } }
fn outer<T: Show>(own x: T) -> Str {
    fn same(own y: T) -> T => y;
    fn shown<U: Show>(own y: U, end: Str = "!") -> Str => "{y}{end}";
    fn wrong(a: Int, b: Int = a) -> Int => shown(a);
    val early = late();
    fn late() -> Int => 1;
    val f = fn[late]() => 1;
    { fn inner() -> Int => 1; }
    inner();
    shown(x)
}
fn later() -> () {
    val s: S;
    s.n = 1;
}
fn main() -> () { outer(1); later(); }
"#;
    let (db, sources) = load(&[("src/main.tsr", main)]);
    assert_snapshot!("nested_scope", errors(&db, &sources, Pkg::Local(0)));
}

/// Tasks share the implementation of a capability.
#[test]
fn shared_implementations() {
    let main = r#"
capability trait Num { fn get(self) -> Int; fn next(mut self) -> Int; }
capability trait One { fn one(self) -> Int; }
struct Counted { n: SharedPtr<Int> }
impl One for Counted { fn one(self) -> Int => self.n.count(); }
struct Held<T> { n: T }
impl<T> One for Held<T> { fn one(self) -> Int => 1; }
struct Sent<T> { n: T }
impl<T: Send> One for Sent<T> { fn one(self) -> Int => 1; }
fn in_a_task(own x: One) -> Int => scope { spawn { x.one() }.join() };
"#;
    let (db, sources) = load(&[("src/main.tsr", main)]);
    assert_snapshot!(
        "shared_implementations",
        errors(&db, &sources, Pkg::Local(0))
    );
}

/// The type of a `catch` on a value that never comes.
#[test]
fn a_catch_without_a_value() {
    let main = r#"
@derive(Error, Debug)
@{ msg: "bad" }
struct Bad {}
fn never() -> Never fails Bad { fail Bad {}; }
fn main() -> () {
    val a = never() catch 1;
    val b: Str = never() catch "b";
    val c = never() catch {};
    val d: Option<Int> = never() catch 1;
    timeout(1s) { loop {} } catch { TimedOut => 5 };
    val e: Str = never() catch 1;
    val f: (Int, Str, (), Option<Int>) = (a, b, c, 1);
    val g: Int = never() catch {};
}
"#;
    let (db, sources) = load(&[("src/main.tsr", main)]);
    assert_snapshot!(
        "catch_without_a_value",
        errors(&db, &sources, Pkg::Local(0))
    );
}

/// The `with` behind a function type that is the result of a function.
#[test]
fn a_clause_behind_a_function_type() {
    let main = r#"
trait Made { fn make(self) -> fn() -> () with Stdio; }
fn one() -> fn() -> () with Stdio { println("a"); fn() => () }
fn two() -> fn() -> fn() -> () with Stdio { println("a"); fn() => fn() => () }
fn inside() -> List<fn() -> () with Stdio> => [];
fn param(f: fn() -> fn() -> () with Stdio) -> () {}
fn none_of_it() -> () { one()(); }
"#;
    let (db, sources) = load(&[("src/main.tsr", main)]);
    assert_snapshot!("clause_behind_a_type", errors(&db, &sources, Pkg::Local(0)));
}
