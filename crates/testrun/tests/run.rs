//! `tsootr test` on small packages: what each test gives, and the report.

use base::assert_snapshot;
use base::source::SourceMap;
use db::Db;
use resolve::{Pkg, loader};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use testrun::{Options, Runner, report};

fn std_dir() -> PathBuf {
    base::folders::std()
}

const MANIFEST: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n";

/// A package of these files, in a directory of its own.
struct Package {
    dir: PathBuf,
}

impl Package {
    fn new(files: &[(&str, &str)]) -> Package {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("tsootr-testrun-{}-{n}", std::process::id()));
        for (path, text) in [("tsootr.toml", MANIFEST)].iter().chain(files) {
            let p = dir.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        Package { dir }
    }

    /// The report without times, or the errors of the package.
    fn test(&self, options: &Options) -> String {
        self.report(options, false)
    }

    fn report(&self, options: &Options, json: bool) -> String {
        let (mut db, mut sources) = (Db::new(), SourceMap::new());
        comptime::install(&db);
        loader::load(
            &mut db,
            &mut sources,
            &self.dir,
            Some(&std_dir()),
            &self.dir,
        )
        .unwrap();
        let found = db.get::<comptime::PackageCheck>(&0);
        let errors = found.iter().filter(|d| d.is_error());
        let errors: Vec<String> = errors.map(|d| d.render(&sources)).collect();
        if !errors.is_empty() {
            return errors.join("\n");
        }
        let options = Options {
            root: self.dir.clone(),
            ..options.clone()
        };
        let mut runner = Runner::new(&db, &sources, options);
        let mut all = Vec::new();
        for t in runner.tests(Pkg::Local(0)) {
            all.extend(runner.run(&t));
        }
        all.iter_mut().for_each(|o| o.time = Duration::ZERO);
        let mut out = String::new();
        for o in &all {
            out.push_str(&format!("{}\n", report::line(o, 0)));
        }
        for o in &all {
            out.push_str(&report::details(o, &sources));
        }
        if json {
            let lines = all.iter().map(|o| report::json(o, &sources) + "\n");
            return lines.collect();
        }
        out + &report::summary(&all, Duration::ZERO) + "\n"
    }
}

impl Drop for Package {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn test(source: &str) -> String {
    Package::new(&[("src/main.tsr", source)]).test(&Options::default())
}

const PORTS: &str = r#"
@derive(Error, Debug, Eq)
variant PortError {
    @{ msg: "no digits" }
    Empty,
    @{ msg: "bad digit {char} at {at}" }
    BadDigit(at: Int, char: Char),
}

@derive(Error, Debug)
@{ msg: "can't read the configuration", source: cause }
struct ConfigError { cause: PortError }

fn parse_port(s: Str) -> Int fails PortError {
    if s.is_empty() { fail .Empty }
    mut n = 0;
    for (i, c) in s.chars().enumerate() {
        guard c >= '0' && c <= '9' else { fail .BadDigit(at: i, char: c) };
        n = n * 10 + 1;
    }
    n
}
"#;

#[test]
fn declarations() {
    let source = r#"
val WORDS: List<Str> = ["a", "b"];

test "passes" { assert(1 + 1 == 2); }
test "an error" { _ = try parse_port("8x"); }
test "panics" { assert(1 == 2, "maths"); }
test "waits" { val x: Int = 1; assert(x == 1) }

test group "group" {
    fn fixture() -> List<Int> => [1, 2];
    fn doubled() -> Int => fixture().len() * 2;
    test "calls its functions" { assert(doubled() == 4) }
    test group "inner" {
        test "sees them too" { assert(fixture().len() == 3) }
    }
}

test "rows" for (input, good) in [("1", true), ("", false), ("8x", false), ("11", false)] {
    val n = try parse_port(input);
    assert(good, "{input} isn't good");
    assert(n < 5);
}
test "iterator" for x in [1, 2, 3].iter() where x != 2 { assert(x > 1) }
test "constant" for w in WORDS { assert(w.len() == 1) }
test "map" for (k, v) in ["a": 1] { assert(k.len() == v) }
test "range" for i in 1..=2 { assert(i < 3) }
test "no rows" for i in 1..1 { assert(i < 3) }
test "bad table" for i in [try parse_port("x")] { assert(i < 3) }
"#;
    assert_snapshot!("declarations", test(&format!("{PORTS}{source}")));
}

#[test]
fn filters() {
    let source = r#"
test "port" for (input, want) in [("1", 1), ("2", 2)] { assert(want > 0 && input != "") }
test group "port" { test "closed" {} }
test "other" {}
"#;
    let package = Package::new(&[("src/main.tsr", source)]);
    let mut out = String::new();
    for f in ["port", "port /", "port [input=\"2", "[input=\"1", "nothing"] {
        let options = Options {
            filter: Some(f.into()),
            ..Options::default()
        };
        out.push_str(&format!("filter: {f}\n{}\n", package.test(&options)));
    }
    assert_snapshot!("filters", out);
}

#[test]
fn modules_and_test_files() {
    let files = [
        ("src/main.tsr", "fn main() -> () {}\ntest \"root\" {}\n"),
        (
            "src/shop/cart.tsr",
            "fn secret() -> Int => 1;\ntest \"root\" {}\n",
        ),
        (
            "src/shop/cart_test.tsr",
            "test \"private items\" { assert(secret() == 2) }\n",
        ),
    ];
    let out = Package::new(&files).test(&Options::default());
    assert_snapshot!("modules_and_test_files", out);
}

#[test]
fn errors_in_declarations() {
    let source = r#"
test "twice" {}
test group "g" { test "twice" {} test "twice" {} }
test group "h" { fn one() -> Int => 1; fn one() -> Int => 2; test group "i" { fn one() -> Int => 3; } }
test "twice" {}
test "holds" with Stdio { println("x") }
@integration
test "may hold" with Stdio { println("x") }
test "holds nothing" { println("x") }
test "filter" for x in [1] where x {}
"#;
    assert_snapshot!("errors_in_declarations", test(source));
}

/// The names in the pattern of an assertion are new variables.
#[test]
fn names_in_assertions() {
    let source = r#"
@derive(Error, Debug)
variant P { @msg("a") A(Int), @msg("b") B(Int) }
@derive(Error, Debug)
@msg("q")
struct Q { n: Int }
fn f() -> Int fails P, Q { fail P.A(1) }
test "right" {
    expect_err(f(), .A(n) | .B(n));
    expect_err(f(), .A(n) | Q { n });
    expect_match(some(1), some(n));
}
test "exists" { val n = 1; expect_match(some(2), some(n)); expect_err(f(), .A(n)); }
test "one alternative" { expect_err(f(), .A(n) | Q { .. }); }
"#;
    assert_snapshot!("names_in_assertions", test(source));
}

#[test]
fn assertions() {
    let source = r#"
@derive(Error, Debug, Eq)
@{ msg: "too big" }
struct TooBig { limit: Int }
@derive(Debug, Eq)
struct User { name: Str, tags: List<Str> }

fn small(s: Str) -> Int fails PortError, TooBig {
    val n = try parse_port(s);
    if n > 1 { fail TooBig { limit: 1 } }
    n
}
fn users() -> List<User> => [User { name: "Ada", tags: ["admin", "staff"] }, User { name: "Bob", tags: [] }];

test "expect" {
    val xs = [1, 2, 3];
    val name = "Ada";
    expect(xs.len() == 2);
    expect(xs.len() == 3 && name == "Bob");
    expect(xs.is_empty() || name.contains("z"));
    expect(!name.contains("d"));
    expect(xs[0] + 1 == 3);
    expect((parse_port("1") catch 0) == 5);
    expect(xs.first() is some(5));
    expect(xs.first() is some(x) && x > 1);
    expect(4 in xs);
    expect(false);
    require(name.len() > 5);
    expect(1 == 2);
}
test "equal" {
    expect_eq(1 + 1, 3);
    expect_eq(parse_port("8x"), ok(5));
    expect_eq(parse_port("1"), ok(1));
    expect_eq(parse_port("8x"), err(.BadDigit(at: 1, char: 'x')));
    expect_eq(users(), [User { name: "Ada", tags: ["admin"] }, User { name: "Bob", tags: [] }]);
    expect_eq("one\ntwo\nthree\n", "one\n2\nthree\n");
    expect_ne(name(), "Ada");
}
fn name() -> Str => "Ada";
struct Hidden {}
fn hidden(s: Str) -> Hidden fails PortError { _ = try parse_port(s); Hidden {} }
test "patterns" {
    expect_err(parse_port(""), .Empty);
    expect_err(parse_port("8x"), .Empty);
    expect_err(parse_port("8x"), .BadDigit(at: 1, char: _));
    expect_err(parse_port("8x"), .BadDigit(at: 2, ..));
    expect_err(parse_port("8"), _);
    expect_err(small("11"), TooBig { .. });
    expect_err(small("11"), .Empty);
    expect_err(small("8x"), .Empty | .BadDigit(..));
    expect_err(hidden("1"), .Empty);
    expect_match(users()[0], User { name: "Bob", .. });
    expect_match(parse_port("1"), ok(1));
}
test "ok" { expect_eq(expect_ok(parse_port("1")), 1); expect_ok(parse_port("")); expect(false); }
test "some" { val none_: Option<Int> = none; expect_eq(expect_some(some(2)), 2); _ = expect_some(none_); }
test "others" {
    expect_none(some(3));
    expect_contains([1, 2], 3);
    expect_contains("abc", "z");
    expect_approx(0.1 + 0.2, 0.3);
    expect_approx(1.0, 1.1);
    expect_panics(fn() => assert(1 == 2, "maths"), "maths");
    expect_panics(fn() => assert(1 == 2, "maths"), "other");
    expect_panics(fn() {});
}
test "sets" {
    expect_eq(small("1"), ok(1));
    expect_eq(small("11"), err(TooBig { limit: 1 }));
    expect_eq(small("11"), err(TooBig { limit: 2 }));
    expect_eq(small(""), err(PortError.Empty));
    val r = Result.of(fn() => small("11"));
    expect_err(r, TooBig { .. });
    expect(r.is_ok());
}
"#;
    assert_snapshot!("assertions", test(&format!("{PORTS}{source}")));
}

#[test]
fn assertion_values() {
    let source = r##"
struct Hidden { n: Int }
@derive(Debug, Eq)
struct Boxed { items: List<Int> }
impl Boxed {
    fn put(mut self, own n: Int) -> Int { self.items.push(n); self.items.len() }
    fn has(self, n: Int) -> Bool => self.items.contains(n);
}
fn once(mut calls: Int, v: Int) -> Int { calls += 1; v }

test "each part is evaluated once" {
    mut calls = 0;
    expect(once(&calls, 3) == 4);
    expect(calls == 1);
    mut b = Boxed { items: [] };
    expect(b.put(7) == 2 || b.has(8));
    expect_eq(b, Boxed { items: [7] });
}
test "parts that aren't reached aren't evaluated" {
    val xs: List<Int> = [];
    expect(xs.len() > 0 && xs[0] == 1);
    expect(xs.is_empty() || xs[0] == 1);
    expect(!(xs.is_empty() || xs[0] == 1));
    expect(!(xs.len() == 0 && 1 < 2));
}
test "types without Debug aren't shown" {
    val h = Hidden { n: 1 };
    expect(h.n == 2);
    expect(same(h, 2));
}
fn same(h: Hidden, n: Int) -> Bool => h.n == n;
test "names of a pattern" {
    val x: Option<Int> = some(1);
    expect(x is some(y) && y == 1);
    expect(x is some(y) && y == 2);
    require(x is some(_));
}
test "in closures, loops and tasks" {
    for i in 0..3 { expect(i != 1); }
    val f = fn(n: Int) { expect(n > 1); };
    f(1);
    scope {
        spawn { expect_eq(1, 2); };
    }
}
test group "group" {
    fn check(n: Int) -> () { expect(n > 1); expect_eq(n, 1); }
    test "calls a function that asserts" { check(1); check(2); }
    test "the test ends in the function" { stops(1); expect(false); }
    fn stops(n: Int) -> () { require(n > 1); }
}
test "rows" for (a, b) in [(1, 1), (1, 2), (3, 4)] { expect_eq(a, b) }
test "a value moved into the condition" {
    val s = "text".copy();
    expect(took(s) == 1);
}
fn took(own s: Str) -> Int => s.len();
test "errors after a failure" { expect(1 == 2); _ = try parse_port(""); }
test "a panic after a failure" { expect(1 == 2); assert(false, "no"); }
"##;
    assert_snapshot!("assertion_values", test(&format!("{PORTS}{source}")));
}

#[test]
fn assertion_errors() {
    let source = r#"
fn helper(n: Int) -> () { expect(n > 1); }
fn main() -> () { expect_err(parse_port(""), .Empty); }
fn sum() -> Int => 1;
test "wrong uses" {
    expect_err(sum(), _);
    expect_err(parse_port(""), .Missing);
    expect_err(parse_port(""));
    expect_match(sum(), some(1));
    expect(1);
    expect_eq(1, "a");
    expect_eq(fn() => 1, fn() => 2);
    expect_eqq(1, 1);
}
"#;
    assert_snapshot!("assertion_errors", test(&format!("{PORTS}{source}")));
    let source = r#"
fn expect(n: Int) -> Int => n + 1;
test "a declaration hides an assertion" { assert(expect(1) == 2) }
"#;
    assert_snapshot!("assertion_hidden", test(source));
}

#[test]
fn attributes() {
    let source = r#"
@slow
test "slow" { expect(true); }
@skip("no server yet")
test "skipped" { expect(false); }
@integration
test "outside" with Stdio { println("hello"); expect(false); }
@{ timeout: 50ms }
test "too long" { mut n = 0; loop { n = (n + 1) % 7; } }
@timeout(50ms)
test "rows too long" for n in [1, 0, 1] { while n == 0 {} }
@timeout(60s)
test "in time" {}
@flaky(retries: 1)
test "always fails" for n in [1, 2] { expect(n == 1); }
@deterministic
test "in a fixed order" {}
"#;
    let package = Package::new(&[("src/main.tsr", source)]);
    let mut out = package.test(&Options::default());
    let options = Options {
        filter: Some("outside".into()),
        integration: true,
        ..Options::default()
    };
    out.push_str(&package.test(&options));
    let only = "@only\ntest \"a\" {}\ntest \"b\" {}\n@skip(\"x\")\n@only\ntest \"c\" {}\n";
    out.push_str(&test(only));
    assert_snapshot!("attributes", out);
}

#[test]
fn flaky() {
    let source = "@flaky(retries: 2)\ntest \"text\" { expect_snapshot(\"new\"); }\n";
    let package = Package::new(&[
        ("src/main.tsr", source),
        ("src/__snapshots__/text.snap", "old\n"),
    ]);
    let out = package.test(&Options::default());
    assert!(out.contains("0 passed, 1 failed"), "{out}");
    // In a table, only the rows that failed run again: the first one holds
    // only before a time in the near future, and the second one after it.
    let options = Options {
        integration: true,
        ..Options::default()
    };
    let mut out = String::new();
    for wait in [500, 2000, 8000] {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let until = now.unwrap().as_millis() + wait;
        // Enough to reach that time, with 20 ms for each run.
        let retries = wait / 10;
        let source = format!(
            "@flaky(retries: {retries})\n@integration\ntest \"time\" for early in [true, false] with Clock {{\n    \
             sleep(20ms);\n    \
             expect((Time.now() < Time.from_unix_millis({until})) == early);\n}}\n"
        );
        out = Package::new(&[("src/main.tsr", &source)]).test(&options);
        // On a slow machine, the time had come before the first run.
        if out.contains("flaky") {
            break;
        }
    }
    let lines = "  ✓ time [early=true]  0.0 ms\n  ~ time [early=false]  0.0 ms  flaky\n";
    assert!(out.starts_with(lines), "{out}");
    let details = "── time [early=false] ── src/main.tsr:3 ── passed when it ran again\n  expect(";
    assert!(out.contains(details), "{out}");
}

#[test]
fn reports() {
    let source = r#"
fn load(s: Str) -> Int fails ConfigError => try parse_port(s);
fn inner(n: Int) -> Int { panic("no {n}") }
fn outer(n: Int) -> Int => inner(n + 1);
struct Hidden { n: Int }
fn table() -> List<(Int, Hidden)> with Stdio {
    println("table");
    [(1, Hidden { n: 1 }), (2, Hidden { n: 3 })]
}

test "an error with a cause" { _ = try load("8x"); }
test "active functions" { _ = outer(1); }
test "after the others" { expect(true); }
@integration
test "rows" for (a, hidden) in table() with Stdio { expect(a == hidden.n); }
test "inputs" for (n: Int) in any { expect(n != 0) }
@cases(7)
test "seven inputs" for (n: Int) in any { expect(n != 0) }
"#;
    let package = Package::new(&[("src/main.tsr", &format!("{PORTS}{source}"))]);
    let options = Options {
        integration: true,
        ..Options::default()
    };
    let more = Options {
        filter: Some("inputs".into()),
        cases: Some(9),
        ..Options::default()
    };
    let out = package.test(&options) + "== 9 inputs\n" + &package.test(&more);
    let json = package.report(&options, true);
    assert_eq!(json.matches("\"output\":\"table").count(), 1, "{json}");
    assert_snapshot!("reports", out);
}

#[test]
fn wrong_attributes() {
    let source = r#"
@skip
test "a" {}
@skip("")
test "b" {}
@timeout(5)
test "c" {}
@timeout(0s)
test "d" {}
@flaky(2)
test "e" {}
@only(true)
test "f" {}
@{ skip: "reason", timeout: 5s, flaky: (retries: 2) }
test "good" {}
"#;
    assert_snapshot!("wrong_attributes", test(source));
}

#[test]
fn wrong_groups_and_rows() {
    let source = r#"
capability trait Printer { fn print(self) -> (); }
@slow
test group "g" {
    struct Inside { n: Int }
    fn unknown(x: Nope) -> () {}
    test "a" {}
}
test "rows" for some(n) in [some(1), none] { expect(n == 1); }
@integration
test "own capability" with Printer { Printer.print(); }
"#;
    assert_snapshot!("wrong_groups_and_rows", test(source));
    assert_snapshot!("test_without_a_name", test("test \"\" {}"));
}

#[test]
fn snapshots() {
    let source = |total: i32| {
        format!(
            r#"
@derive(Debug)
struct Invoice {{ lines: List<Str>, total: Int }}
test "invoice renders" {{
    expect_snapshot(Invoice {{ lines: ["a", "b"], total: {total} }});
    expect_snapshot("a text\nof \"two\" lines");
}}
test group "sizes" {{ test "row" for n in [1, 2] {{ expect_snapshot(n) }} }}
"#
        )
    };
    let package = Package::new(&[("src/shop/main.tsr", &source(3))]);
    let options = Options::default();
    let ci = Options {
        ci: true,
        ..Options::default()
    };
    let update = Options {
        update_snapshots: true,
        ..Options::default()
    };
    let first = |o: &Options| {
        let text = package.test(o);
        text.replace(&*package.dir.to_string_lossy(), "…")
    };
    let mut out = format!("on CI:\n{}\nfirst:\n{}", first(&ci), first(&options));
    let dir = package.dir.join("src/shop/__snapshots__");
    let files = || {
        let all = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path());
        let mut all: Vec<PathBuf> = all.collect();
        all.sort();
        let text = |p: &PathBuf| {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            format!("--- {name}\n{}", std::fs::read_to_string(p).unwrap())
        };
        all.iter().map(text).collect::<String>()
    };
    out.push_str(&files());
    std::fs::write(package.dir.join("src/shop/main.tsr"), source(4)).unwrap();
    out.push_str(&format!("\nchanged:\n{}", first(&ci)));
    out.push_str(&format!("\nupdated:\n{}{}", first(&update), files()));
    assert_snapshot!("snapshots", out);

    let same = "test \"a b\" { expect_snapshot(1); }\ntest \"a_b\" { expect_snapshot(1); }\n";
    let out = test(same);
    assert!(
        out.contains("the test \"a b\" uses the same file: a_b.snap"),
        "{out}"
    );
}

#[test]
fn json() {
    let source = r#"
test "good" {}
test "bad" { expect_eq("a\n\"b\"", "c"); assert(false, "stop"); }
@skip("why")
test "skipped" {}
"#;
    let package = Package::new(&[("src/main.tsr", source)]);
    assert_snapshot!("json", package.report(&Options::default(), true));
}

/// Property tests: which inputs they run for, and the smallest one that
/// fails.
const PROPERTIES: &str = r#"
import std/testing.{Arbitrary, Gen};
import std/testing/gen;

fn half(n: Int) -> Int requires n % 2 == 0 else "even" => n / 2;
fn calls_half(n: Int) -> Int => half(n);

@derive(Debug)
struct Pair { low: Int, high: Int }
impl Arbitrary for Pair {
    fn arbitrary() -> Gen<Pair> => Gen.new(fn(mut s) {
        val low = s.draw(gen.range(0..1000));
        Pair { low, high: low + s.up_to(50) }
    });
}
struct Hidden { n: Int }
impl Arbitrary for Hidden {
    fn arbitrary() -> Gen<Hidden> => Int.arbitrary().map(fn(n) => Hidden { n });
}
"#;

#[test]
fn properties() {
    let source = r#"
test "holds" for (xs: List<Int>) in any { expect_eq(xs.reversed().reversed(), xs) }
test "holds for a generator" for n in gen.range(1..100) { expect(n in 1..100) }
test "holds with `where`" for (n: Int) in any where n % 2 == 0 { expect(n % 2 == 0) }
test "a call in the test keeps `requires`" for (n: Int) in any { expect(half(n) * 2 == n) }
test "a broken clause that is expected" for (n: Int) in any { expect_panics(fn() => _ = half(n * 2 % 7 * 2 + 1)); }
"#;
    assert_snapshot!("properties", test(&format!("{PROPERTIES}{source}")));
}

#[test]
fn smallest_inputs() {
    let source = r#"
test group "smallest" {
    test "duplicates" for (xs: List<Int>) in any { expect_eq(xs.unique().sorted().len(), xs.len()) }
    test "limit" for (n: Int) in any { expect(n < 1000) }
    test "limit after map and filter" for n in gen.range(0..1_000_000).map(fn(x) => x * 3).filter(fn(x) => x % 2 == 0) {
        expect(n < 1000)
    }
    test "negative" for (n: Int) in any { expect(n > -77) }
    test "odd" for (n: Int) in any { expect(n % 2 == 0 || n < 100) }
    test "text" for (s: Str) in any { expect(!("é" in s)) }
    test "two variables" for (a: Int, b: Str) in any { expect(a < 5 || b.len() < 3) }
    test "own type" for (p: Pair) in any { expect(p.high < 700) }
    test "map" for (m: Map<Int8, Bool>) in any { expect(m.len() < 3) }
    test "float" for (x: Float) in any { expect(x < 2.5) }
    test "no `Debug`" for (h: Hidden) in any { expect(h.n < 10) }
    test "the same assertion" for (n: Int) in any { expect(n < 1000); expect(n < 2000 || n == 5); }
}
"#;
    assert_snapshot!("smallest_inputs", test(&format!("{PROPERTIES}{source}")));
}

#[test]
fn properties_that_end() {
    let source = r#"
test "panics" for (xs: List<Int>) in any { _ = xs[2]; }
test "returns an error" for (s: Str) in any { _ = try s.parse<Int>(); }
test "a function breaks `requires`" for (n: Int) in any { expect(calls_half(n) * 2 == n) }
test "too few fit" for (n: Int) in any where n == 12345 { expect(false) }
test "the filter gives nothing" for n in gen.range(0..9).filter(fn(n) => n > 9) { expect(n == 0) }
test "a generator panics" for n in Int.arbitrary().map(fn(n) => [1, 2][n]) { expect(n > 0) }
test "snapshot" for (n: Int) in any { expect_snapshot(n) }
"#;
    assert_snapshot!(
        "properties_that_end",
        test(&format!("{PROPERTIES}{source}"))
    );
}

/// The inputs follow from the name of the test and the seed.
#[test]
fn seeds() {
    let source = r#"
@cases(5)
test "inputs" for (n: Int8, b: Bool) in any with Stdio {
    println("{n} {b}");
}
@integration @cases(4)
test "a" for (n: Int) in any with Stdio { expect(n == 0) }
@integration
test "b" for (n: Int) in any with Stdio { expect(n == 0) }
"#;
    let source = source.replacen("test \"inputs\"", "@integration\ntest \"inputs\"", 1);
    let source = format!("{PROPERTIES}{source}");
    let package = Package::new(&[("src/main.tsr", &format!("{source}\nfn main() -> () {{}}\n"))]);
    let run = |seed, cases| {
        let options = Options {
            integration: true,
            seed,
            cases,
            ..Options::default()
        };
        package.report(&options, true)
    };
    let (usual, other) = (run(0, None), run(9, Some(20)));
    assert_eq!(usual, run(0, None));
    assert_eq!(other, run(9, Some(20)));
    let out = format!("{usual}== seed 9, 20 inputs\n{other}");
    assert_snapshot!("seeds", out);
}
