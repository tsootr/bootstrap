//! The trees of representative code, checked against snapshots in
//! `tests/snapshots/`. Review a changed snapshot like code.

use base::assert_snapshot;

/// Parses each `---`-separated case as a documentation block and prints its
/// tree, then its errors.
fn trees(cases: &str) -> String {
    let mut out = String::new();
    for case in cases.split("\n---\n") {
        let case = case.trim();
        let parse = syntax::parse_doc_block(case);
        out.push_str("== ");
        out.push_str(&case.replace('\n', "\n   "));
        out.push('\n');
        out.push_str(&parse.sexp());
        for e in &parse.errors {
            out.push_str(&format!("!! {}..{}: {}\n", e.lo, e.hi, e.message));
            if let Some(help) = &e.instead {
                out.push_str(&format!("   instead: {help}\n"));
            }
        }
        out.push('\n');
    }
    out
}

/// The words of other languages: one error for each, and what follows is
/// parsed as usual.
#[test]
fn other_languages() {
    assert_snapshot!(
        "other_languages",
        trees(
            r#"
fn main() -> () { let x = 1; var y: Int = 2; let mut z = 3; let (a, b) = (1, 2); }
---
fn main() -> () { let some(x) = o else { return; }; if let some(y) = o { f(y); } }
---
static mut COUNT: Int = 1;
---
struct A {}
const MAX: Int = 1;
fn f() -> () { const n = 2; val const = 3; }
---
export class Foo<T>(a: Int) extends Bar { let x: Int; }
fn next() -> () {}
---
actor A { }
effect E { }
macro m() { }
---
enum Shape { Dot, Circle(r: Int) }
export enum List<T> { Empty, Full(T) }
fn f(enum: Int) -> Int { enum A { B } val c = A { variant: enum }; c.variant }
---
struct A extends B { x: Int }
trait C extends D, E { fn f(self) -> (); }
---
export async fn f() -> () {}
unsafe impl Send for A {}
impl A { static async fn new() -> A {} }
---
fn f(inout x: Int, sink s: Str, y: inout Int, z: dyn Show) -> () {}
---
fn main() -> () { f().await; val x = await g(1) + 2; }
---
fn main() -> () { unsafe { f(); } async { g(); } val h = async fn(x) => x; }
---
fn main() -> () { val x = a and b == 1 or not c; }
"#
        )
    );
}

/// They are names wherever a name can stand.
#[test]
fn words_of_other_languages_as_names() {
    let source = r#"
import std/testing/gen;
struct S { class: Int, await: Int }
fn var(let: Int, sink: Int) -> Int => let + sink;
fn main() -> () {
    mut class = var(1, 2);
    class += 1;
    val async = S { class, await: 2 };
    println(async.await);
    if class == 1 { gen.range(0..1); }
    match class { 1 => static, _ => unsafe }
    val or = and(not, or: 1) + first.or(second);
    _ = not(or) && not == or;
}
fn not(and: Bool) -> Bool => !and;
"#;
    let parse = syntax::parse(source);
    assert!(parse.errors.is_empty(), "{:?}", parse.errors);
}

#[test]
fn items() {
    assert_snapshot!(
        "items",
        trees(
            r#"
import std/fs.{File, Path as P};
---
import ~/users as u;
---
import github.com/my-org/postgres.{Pool};
---
import a. b;
---
/// Adds.
@inline
export fn add<T: Add + Copy>(a: T, mut b: T = 0) -> T fails E with Clock where T: Show requires a > 0 else "pos" { a + b }
---
fn sum<K, I: Iterator<K, Item = List<Int>>>(own it: I) -> K where J: Iterator<Item = I.Item> {}
---
fn short(x: Int) -> Int => x * 2;
---
@derive(Eq, Debug) export(package) struct User { id: Int, name: Str = "x", invariant id > 0 }
---
struct UserId(Int);
---
variant Shape { Circle(r: Float), Rect(Float, Float), @msg("e") Empty = 3 }
---
capability trait Store: Show { fn get(self, id: Int) -> Str; type Item: Eq; fn d(self) -> Int => 1; }
---
impl<T> Show for List<T> where T: Show { fn show(self) -> Str { "" } }
impl<T> Drop for Pool<T> with Fs, Log where T: Show { fn drop(mut self) -> () {} }
---
contract positive(x: Int) = x > 0;
---
test "adds" for (a: Int, b: Int) in gen.ints() where a < b with Clock { expect(a < b); }
---
test group "g" { test "t" {} }
---
derive Columns(ty: Type) -> Impl attrs { table: Str = "" } { quote { impl Columns for {ty} {} } }
---
export trait Add<R = Self> { type Output = Self; fn add(self, other: R) -> Self.Output; }
---
impl Opt { fn or(own self, other: Opt) -> Opt; helper fn match(self) -> Int => 1; }
---
struct Token { type: Int, invariant: Bool, x: Int, invariant x > 0 }
---
variant Option<T> { some(T), none }
---
variant E { V(type: Int), match }
"#
        )
    );
}

#[test]
fn expressions() {
    assert_snapshot!(
        "expressions",
        trees(
            r#"
val a = 1 + 2 * 3 - -x;
---
val b = x ?? y ?? return none;
---
val c = a && b || !c;
---
val d = xs[1..n] + xs[..2] + xs[3..];
---
val e = try fetch(url: u) context "loading";
---
val f = json.decode<User>(text).name?.len();
---
val g = a < b;
---
val h = f(a < b, c > d);
---
val i = x is some(v) && v >= 3;
---
val j = a & MASK != 0 || x ^ y | ~z << 2 + n;
---
val k = f(&x) & a >> 2;
---
val l = x is 1 | 2 || a < b >> (c);
---
val m = List<List<Int>>.new() ?? a >= b;
---
val j = Point { x: 1, y }.dist(Point { ..origin });
---
val k = fn(a, mut b: Int) => a + b;
---
val l = fn[n = 1](x: Int) -> Int fails E { x + n };
---
val m = [1, 2, 3] + [k: v, "a": 1] + [:] + [0; 4] + ();
---
val n = "a {b:>4} c {d.e()}" + sql"select {id}" + b"x" + b'y';
---
val o = .Created(id: 1);
---
val p = load() catch { .NotFound => 0, e: IoError => fail e };
---
val q = load() catch e { log(e); 0 };
---
val r = t.0.1 + list.len();
---
val s = List<List<Int>>.new();
"#
        )
    );
}

#[test]
fn statements_and_control_flow() {
    assert_snapshot!(
        "statements",
        trees(
            r#"
fn f() -> () { mut x = 0; x += 1; _ = g(); defer close(f); guard ok else { return; } x }
---
if p == (Point { x: 0, y: 0 }) { a } else if q { b } else { c }
---
match &shape { Circle(mut r) => r *= k, .Rect(w, h) if w > h => { w } Shape.Empty | none => {} }
.Next(1);
---
outer: for i, name in names.enumerate() { if i > 3 { continue outer; } break; }
---
parallel(workers: 4) for mut x in own xs { x += 1 }
---
while n > 0 { n -= 1 }
---
loop { break 5 }
outer: loop { break outer 5 }
outer: loop { break outer x + 1 }
outer: loop { break outer - 1 }
loop { break x(1) }
loop { break b"x" }
---
scope as s { spawn { a() } spawn b(); }
---
scope as s { s.spawn a(1); val t = self.s.spawn { b() }; t.join() }
---
cmd.spawn();
---
val v = scope { spawn { 1 }.join() };
---
val t = timeout(2s) { slow() } catch { .TimedOut => 0 };
---
val w = race { spawn a(); spawn b() };
---
select { msg = rx.recv() => handle(msg), after(1s) => tick(), default => {} }
---
using Clock = FakeClock.new(), Payments = Accepting {} { run() }
@system { p.read() }
@system { p.read() }.show();
1 + @system { p.read() };
if @system { ready() } { 1 } else { 2 }
---
bench "b" { val u = setup(); measure { _ = encode(u) } }
---
val x: Int;
---
if comptime gpu.target().has(.F16) { a } else { b }
"#
        )
    );
}

/// Between `<` and `>`, brackets have to match for them to hold type arguments.
#[test]
fn type_arguments_or_comparisons() {
    let is_generic = |text: &str| {
        let parse = syntax::parse(&format!("fn main() -> () {{ {text} }}"));
        assert!(parse.errors.is_empty(), "{text}: {:?}", parse.errors);
        parse.sexp().contains("TYPE_ARGS")
    };
    for text in [
        "f(a < b, c > (d));",
        "f<[Int; 3]>(x);",
        "f<(Int, List<Str>)>(x);",
        "f<fn(Int) -> Int>(x);",
        "List<Int>.new();",
    ] {
        assert!(is_generic(text), "{text}");
    }
    for text in [
        "f((a < b), c > (d));",
        "f([a < b], c > (d));",
        "x = a < b; c > (d);",
        "x = a < b >> (c);",
        "x = a < b && c > (d);",
        "f(a < b, c >= (d));",
    ] {
        assert!(!is_generic(text), "{text}");
    }
}

#[test]
fn patterns_and_types() {
    assert_snapshot!(
        "patterns_types",
        trees(
            r#"
val (a, [first, .., last], Point { x, y: 0, .. }) = v;
---
match n { 0 | 1 => a, 2..=9 => b, -1 => c, x @ 10..20 => d, 'a' => e, "s" => f, _ => g, }
---
fn last(
    f: fn() -> () fails E, F,
) -> () {}
fn h(f: fn(Int, mut Str) -> Bool fails E, d: Show + Eq, t: (Int, Str), a: [Byte; 32], s: Simd<UInt8, 32>) -> Self.Msg {}
---
fn g(x: Map<Str, List<SyncSharedPtr<Mutex<Store>>>>) -> () {}
"#
        )
    );
}

#[test]
fn errors_and_recovery() {
    assert_snapshot!(
        "errors",
        trees(
            r#"
fn f( { }
---
fn f(a: dyn Shape, b: List<dyn A + B>) -> dyn C { a }
---
val x = ;
---
val a = match n { 1.. => 2, _ => 3 };
---
val b = n is 1..=;
val c = 1;
---
variant E { A = 1 + 2, B = LIMIT, C = -x, D = , F = -3 }
---
struct S { a: Int b: Int }
---
fn g() -> () { val y = 1 val z = 2; }
---
impl T { 42 fn ok() -> () {} }
---
class Foo {}
---
val s = a < b < c;
---
fn h() -> () { if P { a: 1 }.a == 1 {} while x { outer: for i in y {} } }
fn j() -> () { match 1 { 1 => , _ => } val z = 1 catch ; }
---
val a = 0x_F;
"#
        )
    );
}
