//! Lowering: small sources and their SIR. Every body is also verified.

use base::assert_snapshot;
use base::source::SourceMap;
use db::Db;
use resolve::{Modules, Pkg, loader};
use sir::{LowerFile, print, verify};

/// Declarations that the sources below share.
const SHARED: &str = r#"
@derive(Error, Debug, Eq)
enum Low { @{ msg: "gone" } Gone, @{ msg: "at {n}" } At(n: Int) }

@derive(Error, Debug)
@{ msg: "closed" }
struct Closed {}

@derive(Error, Debug)
enum High { @{ msg: "low", source: cause } Below(cause: Low), @{ msg: "other" } Other }

capability trait Notes { fn add(self, text: Str) -> Int; }

fn low(n: Int, by: Int = 1) -> Int fails Low { if n > 9 { fail .Gone } n + by }
fn closed() -> () fails Closed {}
fn both() -> Int fails Low, Closed { try closed(); try low(1) }
fn log(s: Str) -> () {}
"#;

/// The SIR of every function of `source`.
fn lower(source: &str) -> String {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("tsootr-lower-{}-{n}", std::process::id()));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let manifest = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n";
    std::fs::write(dir.join("tsootr.toml"), manifest).unwrap();
    std::fs::write(dir.join("src/shared.tsr"), SHARED).unwrap();
    std::fs::write(dir.join("src/test.tsr"), source).unwrap();
    let (mut db, mut sources) = (Db::new(), SourceMap::new());
    let std = base::folders::repo().join("std");
    loader::load(&mut db, &mut sources, &dir, Some(&std), &dir).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let errors = db.get::<types::PackageCheck>(&0);
    let errors: Vec<String> = errors
        .iter()
        .map(|d| d.render(&sources))
        .filter(|d| d.starts_with("error"))
        .collect();
    assert!(errors.is_empty(), "{}", errors.join("\n"));
    let modules = db.get::<Modules>(&Pkg::Local(0));
    let mut out = String::new();
    for f in modules.modules.iter().flat_map(|m| &m.files) {
        let shown = sources.file(*f).path.ends_with("test.tsr");
        for (_, body) in &db.get::<LowerFile>(f).0 {
            match body {
                Ok(f) => {
                    let text = print(&db, f);
                    let errors = verify(&db, f);
                    assert!(errors.is_empty(), "{}\n{text}", errors.join("\n"));
                    if shown {
                        out.push_str(&text);
                        out.push('\n');
                    }
                }
                Err(u) => {
                    let text = &sources.file(*f).text[u.span.lo as usize..u.span.hi as usize];
                    out.push_str(&format!("unsupported: {}: {text}\n\n", u.what));
                }
            }
        }
    }
    out
}

#[test]
fn values_and_places() {
    assert_snapshot!(
        "lower_values",
        lower(
            r#"
struct Point { x: Int, y: Int = 2, tag: Str = "p" }
val ORIGIN = 7;
fn arithmetic(a: Int, b: Int) -> Int => -a * 2 + b +% -3;
fn floats(x: Float) -> Float => x / 2.0 + 0.5;
fn logic(a: Bool, b: Bool) -> Bool => a && !b || b;
fn fields(mut p: Point) -> Int {
    p.x += 1;
    p.y = p.x * ORIGIN;
    val q = Point { x: 1, ..p };
    val r = Point { x: 5 };
    q.y + r.y
}
fn choose(a: Int) -> Option<Int> { if a > 3 { a } else { none } }
fn pair(s: Str) -> (Int, Str) { val (a, b) = (1, s.copy()); mut (c, d) = (a, b); c = 2; (c, d) }
fn compare(a: Str, b: Str) -> Bool => a == b || a < b;
fn wide(a: Int32) -> Int => Int(a);
"#
        )
    );
}

#[test]
fn loops() {
    assert_snapshot!(
        "lower_loops",
        lower(
            r#"
fn count(n: Int) -> Int {
    mut sum = 0;
    for i in 0..n { sum += i; }
    for i in 1..=n { if i == 3 { continue; } sum += i; }
    while sum > 100 { sum /= 2; }
    sum
}
fn over(r: Range<Int>) -> () { for i in r { log("{i}"); } }
fn search(rows: List<List<Int>>) -> Int {
    outer: for row in rows {
        for x in row { if x == 0 { break outer; } }
    }
    val found = loop { break 4; };
    found
}
fn change(mut xs: List<Int>) -> () { for mut x in xs { x *= 2; } }
fn pairs(m: Map<Str, Int>) -> Int { mut n = 0; for (k, v) in m { n += v; } n }
struct Countdown { n: Int }
impl Iterator for Countdown {
    type Item = Int;
    fn next(mut self) -> Option<Int> {
        if self.n == 0 { return none; }
        self.n -= 1;
        self.n
    }
}
fn drain(own c: Countdown) -> () { for n in c { log("{n}"); } }
fn takes_apart(own names: List<Str>) -> () { for n in own names { if n == "" { break; } log(n); } }
"#
        )
    );
}

#[test]
fn patterns() {
    assert_snapshot!(
        "lower_patterns",
        lower(
            r#"
enum Shape { Circle(r: Int), Rect(w: Int, h: Int), Empty }
fn area(s: Shape) -> Int {
    match s { .Circle(r) => r * r, .Rect(w, h) if w > h => w, .Rect(w, _) => w * 2, .Empty => 0 }
}
fn two(a: Option<Int>, b: Option<Int>) -> Int {
    match (a, b) { (some(x), some(y)) => x + y, (some(x), none) | (none, some(x)) => x, _ => 0 }
}
fn number(n: Int) -> Str {
    match n { 0 => "zero", 1 | 2 => "few", -5..0 => "below", 3..=9 => "some", _ => "many" }
}
fn text(s: Str) -> Int { match s { "a" => 1, "b" => 2, _ => 3 } }
fn letter(c: Char) -> Bool => match c { 'a'..='z' | '.' => true, _ => false };
fn list(xs: List<Int>) -> Int {
    match xs { [] => 0, [x] => x, [first, .., last] => first + last }
}
fn grow(mut s: Shape) -> () {
    match &s { .Circle(mut r) => r += 1, .Rect(w: mut w, h: _) => w = 1, .Empty => {} }
}
fn tests(a: Option<Int>, s: Shape) -> Int {
    guard a is some(x) else { return 0 };
    if s is .Circle(r) && r > x { return r; }
    val whole = match a { all @ some(1..=3) => all, _ => none };
    if whole is none { 1 } else { x }
}
"#
        )
    );
}

#[test]
fn failures() {
    assert_snapshot!(
        "lower_failures",
        lower(
            r#"
impl From<Low> for High { fn from(own x: Low) -> High => .Below(x); }
fn same() -> Int fails Low { try low(1) + try low(by: 3, n: 2) }
fn larger() -> Int fails Low, Closed { try low(1) }
fn converted() -> Int fails High { try low(1) }
fn mixed() -> Int fails High, Closed { try both() }
fn any() -> Int fails Error { try both() context "while testing" }
fn stop(n: Int) -> Int fails Low { if n > 1 { fail .At(n) } fail Low.Gone }
fn default() -> Int => low(1) catch 0;
fn named() -> Int { low(1) catch e { log("{e}"); 1 } }
fn several() -> Int { both() catch e { log("{e}"); 1 } }
fn arms() -> Int {
    both() catch { .Gone => 0, .At(n) if n > 3 => n, .At(_) => 1, Closed {} => 2 }
}
fn rest() -> Int fails Low, Closed { both() catch { .Gone => 0, e => { log("{e}"); 5 } } }
fn first(xs: List<Int>) -> Option<Int> { val x = try xs.first(); x + 1 }
struct User { name: Str, boss: Option<Str> }
fn chain(u: Option<User>) -> Int { val b = u?.boss ?? "none"; (u?.name?.len() ?? 0) + b.len() }
"#
        )
    );
}

#[test]
fn cleanup() {
    assert_snapshot!(
        "lower_cleanup",
        lower(
            r#"
fn order() -> Int { defer log("1"); val a = 2; defer { log("2"); } a }
fn leaves(n: Int) -> Int fails Low {
    defer log("always");
    errdefer log("error");
    for i in 0..n {
        defer log("pass");
        if i == 2 { break; }
        if i == 3 { return i; }
        val x = try low(i);
        if x == 7 { fail .Gone }
    }
    n
}
"#
        )
    );
}

#[test]
fn closures() {
    assert_snapshot!(
        "lower_closures",
        lower(
            r#"
fn apply(f: fn(Int) -> Int) -> Int => f(1);
fn run(f: fn() -> ()) -> () { f(); f(); }
fn keep(own f: fn(Int) -> Int) -> fn(Int) -> Int => f;
fn twice(n: Int) -> Int => n * 2;
fn borrows(k: Int) -> Int { mut sum = 0; run(fn() => sum += k); sum + apply(fn(x) => x + k) }
fn keeps(k: Int) -> fn(Int) -> Int { val f = fn(x: Int) => x + k; keep(fn(x) => f(x)) }
fn nested(a: Int) -> Int => apply(fn(x) => apply(fn(y) => x + y + a));
fn listed(s: Str) -> fn() -> Int => fn[n = s.len(), s]() => n + s.len();
fn named() -> Int => apply(twice);
struct Id(Int);
fn made(xs: List<Int>) -> List<Id> => xs.map(fn(x) => Id(x));
fn wrapped() -> List<Option<Int>> { val f: fn(own Int) -> Id = Id; val id = f(3); [id.0] }
fn fallible(f: fn(Int) -> Int fails Low, Closed) -> Int => f(1) catch 0;
fn more() -> Int => fallible(fn(x) => try low(x)) + fallible(twice);
fn caught() -> Result<Int, Low> => Result.of(fn() => low(1));
struct Handler { f: fn(Int) -> Int }
fn field(h: Handler) -> Int => (h.f)(3);
fn len_of(s: Str) -> Int => s.len();
fn first(names: List<Str>) -> Option<Int> => names.first().map(len_of);
"#
        )
    );
}

#[test]
fn collections_and_strings() {
    assert_snapshot!(
        "lower_collections",
        lower(
            r#"
struct Grid { cells: List<Int>, w: Int }
impl Grid { subscript(self, x: Int, y: Int) -> Int { yield self.cells[y * self.w + x] } }
fn grid(mut g: Grid) -> Int { g[1, 2] = 3; g[0, 0] += 1; g[1, 1] }
fn lists(xs: List<Int>) -> Int {
    val ys = [1, xs[0], 3];
    val zeros: [Int; 4] = [0; 4];
    val part = ys[1..3];
    part.len() + zeros[2]
}
fn maps(mut m: Map<Str, Int>) -> Int { m["a"] = 1; val n = ["x": 1, "y": 2]; (n["x"] ?? 0) + m.len() }
fn show(name: Str, x: Float) -> Str => "hi {name}: {x:.2} {name:?} {{ok}}\n";
fn within(x: Int, r: Range<Int>) -> Bool => x in r && x in 0..=9;
"#
        )
    );
}

#[test]
fn capabilities() {
    assert_snapshot!(
        "lower_capabilities",
        lower(
            r#"
struct Fake { n: Int }
impl Notes for Fake { fn add(self, text: Str) -> Int => self.n; }
fn write() -> Int with Notes => Notes.add("a");
fn provide() -> Int { val f = Fake { n: 1 }; using Notes = f { write() + using Notes = Fake { n: 2 } { write() } } }
"#
        )
    );
}

#[test]
fn cleanup_with_control_flow() {
    assert_snapshot!(
        "lower_cleanup_control",
        lower(
            r#"
fn branches(n: Int) -> Int {
    defer { val m = n + 1; if m > 2 { log("{m}"); } }
    for i in 0..n { defer log("next"); if i == 1 { continue; } if i == 5 { return i; } }
    n
}
fn handles() -> () {
    defer { val x = low(1) catch 0; log("{x}"); }
    log("body");
}
fn nested(xs: List<Int>) -> () {
    for x in xs { defer log("x"); run(fn() => log("{x}")); }
}
fn run(f: fn() -> ()) -> () { f(); }
"#
        )
    );
}

#[test]
fn mixed() {
    assert_snapshot!(
        "lower_mixed",
        lower(
            r#"
trait Named { fn name(self) -> Str; fn shout(self, by: Int = 2) -> Str => "{self.name()}!"; }
struct Dog { age: Int }
impl Named for Dog { fn name(self) -> Str => "dog"; }
fn dynamic(d: Dog) -> Str { val n: Named = Dog { age: 1 }; n.name() + d.shout() + Named.shout(d) }
fn generic<T: Named + Default>(x: T) -> Str { val y = T.default(); x.name() + y.name() }
fn later(c: Bool) -> Int { mut x: Int; if c { x = 1; } else { x = 2; } x }
fn waits(mut xs: List<Int>) -> Int {
    mut n = 0;
    while xs.pop() is some(x) { if x < 0 { continue; } n += x; }
    n
}
fn labels() -> Int {
    outer: loop {
        for i in 0..9 { if i == 4 { break outer i; } if i == 9 { continue outer; } }
    }
}
fn missing(a: Option<Int>) -> Int { val x = a ?? return 0; x + (a ?? panic("no")) }
fn exits(a: Option<Int>) -> Option<Str> { val n = try a; if n is 3 { return none; } "{n}" }
fn sums(xs: [Int; 3]) -> Int { mut t = 0; for x in xs { t += x; } match xs { [a, .., c] => a + c + t } }
fn deep(k: Int) -> Int {
    mut hits = 0;
    each(fn(x) => each(fn(y) => { if x == y { hits += k; } }));
    hits
}
fn each(f: fn(Int) -> ()) -> () { f(1); }
fn extremes() -> (Int, UInt128, Duration, Char) =>
    (-9223372036854775808, 340282366920938463463374607431768211455, 1.5ms, '\n');
fn quiet() -> () { _ = low(1) catch 0; val _ = 3; }
contract small(n: Int) { n > 0; n < 10 else "too big: {n}"; }
fn swap(mut a: Int, mut b: Int) -> () { val t = a; a = b; b = t; }
fn swapped() -> Int { mut x = 1; mut y = 2; swap(&x, &y); x - y }
test "table" for (a, b) in [(1, 2), (3, 4)] { assert(a < b); }
test "fails" { val x = try low(1); assert(x == 2); }
"#
        )
    );
}

/// The values of a type whose `impl` has a `with` clause keep capabilities.
#[test]
fn kept_capabilities() {
    assert_snapshot!(
        "lower_kept",
        lower(
            r#"
struct Temp { path: Str }
impl Drop for Temp with Stdio, Clock { fn drop(mut self) -> () { println(self.path); } }
impl Show for Temp with Stdio { fn show(self) -> Str { each(fn() => println("shown")); "t" } }
enum Way { Left, Right(n: Int) }
impl Show for Way with Stdio { fn show(self) -> Str { println("w"); "way" } }
fn create() -> Temp with Stdio, Clock => Temp { path: "a" };
fn ways() -> (Way, Way) with Stdio => (.Left, .Right(1));
fn text(t: Temp) -> Str => t.show();
fn each(f: fn() -> ()) -> () { f(); }
"#
        )
    );
}

#[test]
fn every_adapter_is_known() {
    // What a chain of iterators borrows ends with the first other method.
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/../../std/prelude/traits.tsr");
    let text = std::fs::read_to_string(file).unwrap();
    let from = text.find("pub trait Iterator {").unwrap();
    let body = &text[from..from + text[from..].find("\n}").unwrap()];
    let mut found = Vec::new();
    for part in body.split("\n    fn ").skip(1) {
        let name = part.split(['<', '(']).next().unwrap();
        let head = part.split(['{', ';']).next().unwrap();
        let result = head.split(") -> ").last().unwrap();
        let result = result.split(['<', ' ']).next().unwrap();
        if result.ends_with("Iter") || result == "Peekable" {
            found.push(name);
        }
    }
    assert_eq!(found, sir::ADAPTERS);
}
