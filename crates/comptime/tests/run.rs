//! Runs small programs and records what they write. Each run also checks
//! that no shared cell is left at the end.

mod common;

use base::assert_snapshot;
use common::run;

/// `N("a")` writes `drop a` when it is destroyed.
const NOISY: &str = r#"
struct N(Str);
impl Drop for N with Stdio { fn drop(mut self) -> () { println("drop {self.0}"); } }
fn n(s: Str) -> N with Stdio { println("make {s}"); N(s.copy()) }
fn eat(own x: N) -> () with Stdio { println("eat {x.0}"); }
fn boom(s: Str) -> Int { panic("boom {s}") }
"#;

fn all(programs: &[(&str, &str)]) -> String {
    let mut out = String::new();
    for (name, body) in programs {
        let source = match body.contains("fn main(") {
            // Imports come first.
            true => {
                let is_import = |l: &&str| l.starts_with("import ");
                let (imports, rest): (Vec<_>, Vec<_>) = body.lines().partition(is_import);
                format!("{}{NOISY}{}\n", imports.join("\n"), rest.join("\n"))
            }
            false => format!("{NOISY}fn main() -> () {{\n{body}\n}}\n"),
        };
        out.push_str(&format!("== {name}\n{}\n", run(&source)));
    }
    let wrong = ["error[", "INTERNAL", "unsupported"];
    assert!(!wrong.iter().any(|w| out.contains(w)), "{out}");
    out
}

#[test]
fn order() {
    assert_snapshot!(
        "order",
        all(&[
            (
                "arguments go left to right",
                r#"
fn f(a: N, b: N, c: N) -> () with Stdio { println("call"); }
fn main() -> () { f(n("1"), n("2"), n("3")); println("end"); }"#
            ),
            (
                "and, or",
                r#"
fn t(s: Str, b: Bool) -> Bool with Stdio { println(s); b }
fn main() -> () {
    _ = t("a", false) && t("b", true);
    _ = t("c", true) || t("d", true);
    _ = t("e", true) && t("f", true);
}"#
            ),
            (
                "copies are independent",
                r#"
    val a = [1, 2];
    mut b = a.copy();
    b.push(3);
    println("{a} {b}");"#
            ),
            (
                "a moved value is dropped where it ends up",
                r#"
    val a = n("a");
    val b = n("b");
    eat(a);
    println("after");"#
            ),
            (
                "an assignment drops the old value",
                r#"
    mut a = n("a");
    a = n("b");
    println("after");"#
            ),
            (
                "mut parameters",
                r#"
fn add(mut xs: List<Int>, x: Int) -> () { xs.push(x); }
fn main() -> () { mut xs = [1]; add(&xs, 2); println(xs); }"#
            ),
        ])
    );
}

#[test]
fn drops() {
    assert_snapshot!(
        "drops",
        all(&[
            (
                "reverse order of declaration",
                r#"
    val a = n("a");
    val b = n("b");
    { val c = n("c"); println("inner"); }
    println("end");"#
            ),
            (
                "parts in declaration order",
                r#"
struct P { x: N, y: N }
impl Drop for P with Stdio { fn drop(mut self) -> () { println("drop P"); } }
fn main() -> () { val p = P { x: n("x"), y: n("y") }; println("end"); }"#
            ),
            (
                "a partly moved value",
                r#"
struct P { x: N, y: N }
fn main() -> () {
    val p = P { x: n("x"), y: n("y") };
    eat(p.x);
    println("end");
}"#
            ),
            (
                "moved on one path",
                r#"
fn f(b: Bool) -> () with Stdio {
    val a = n("a");
    if b { eat(a); }
    println("end");
}
fn main() -> () { f(true); f(false); }"#
            ),
            (
                "loops, break and continue",
                r#"
    for i in 0..4 {
        val a = n("{i}");
        if i == 1 { continue; }
        if i == 2 { break; }
        println("body {i}");
    }"#
            ),
            (
                "lists, options, boxes and shared values",
                r#"
    val xs = [n("a"), n("b")];
    val o = some(n("c"));
    val b = SinglePtr.new(n("d"));
    val r = SharedPtr.new(n("e"));
    val s = r.copy();
    println("end");"#
            ),
            (
                "an owned loop that stops early",
                r#"
    for x in own [n("a"), n("b"), n("c")] {
        println("see {x.0}");
        break;
    }
    println("end");"#
            ),
        ])
    );
}

#[test]
fn defers() {
    assert_snapshot!(
        "defers",
        all(&[
            (
                "defer and drops, last first",
                r#"
    val a = n("a");
    defer println("one");
    val b = n("b");
    defer println("two");
    println("end");"#
            ),
            (
                "errdefer runs on an error only",
                r#"
@derive(Error, Debug)
variant E { @{ msg: "bad" } Bad }
fn f(b: Bool) -> Int fails E with Stdio {
    errdefer println("undo");
    defer println("always");
    if b { fail .Bad; }
    1
}
fn main() -> () { println(f(false) catch { e => 0 }); println(f(true) catch { e => 0 }); }"#
            ),
            (
                "an error from main",
                r#"
@derive(Error, Debug)
variant E { @{ msg: "no {what}" } Missing(what: Str) }
fn main() -> () fails E with Stdio { val a = n("a"); fail .Missing(what: "file"); }"#
            ),
        ])
    );
}

#[test]
fn panics() {
    assert_snapshot!(
        "panics",
        all(&[
            (
                "drops of every function",
                r#"
fn g() -> () with Stdio { val b = n("b"); defer println("defer g"); _ = boom("x"); }
fn main() -> () { val a = n("a"); g(); }"#
            ),
            (
                "in an argument",
                r#"
fn f(own a: N, i: Int) -> () {}
fn main() -> () { f(n("a"), boom("x")); }"#
            ),
            (
                "in a loop",
                r#"
    for x in own [n("a"), n("b")] { if x.0 == "a" { _ = boom("x"); } }"#
            ),
            (
                "in a defer",
                r#"
    val a = n("a");
    defer { _ = boom("defer"); }
    println("end");"#
            ),
            (
                "in a drop, while leaving normally",
                r#"
struct B(N);
impl Drop for B { fn drop(mut self) -> () { _ = boom("drop"); } }
fn main() -> () { val a = n("a"); val b = B(n("part")); println("end"); }"#
            ),
            (
                "in a drop, during another panic",
                r#"
struct B(Int);
impl Drop for B { fn drop(mut self) -> () { _ = boom("drop"); } }
fn main() -> () { val b = B(1); _ = boom("first"); }"#
            ),
            ("overflow", "    mut x = Int.MAX; x += 1;"),
            ("division by zero", "    val z = 0; println(1 / z);"),
            ("an index", "    val xs = [1]; val i = 3; println(xs[i]);"),
            (
                "endless recursion",
                r#"
fn f(x: Int) -> Int => f(x + 1) + 1;
fn main() -> () { println(f(0)); }"#
            ),
            (
                "implementations inside each other without end",
                r#"
capability trait Say { fn say(self) -> (); }
struct Quiet(Str);
impl Say for Quiet { fn say(self) -> () { using Say = Quiet("in") { Say.say(); } } }
fn main() -> () { using Say = Quiet("out") { Say.say(); } }"#
            ),
        ])
    );
}

#[test]
fn isolation() {
    assert_snapshot!(
        "isolation",
        all(&[
            (
                "a panic becomes an err",
                r#"
    val r = isolate(fn() { val a = n("a"); boom("x") });
    match r {
        ok(x) => println("ok {x}"),
        err(e) => println("{e}"),
    }
    println("after");"#
            ),
            (
                "a value",
                r#"
    val r = isolate(fn() => 3);
    println(r.is_ok());"#
            ),
        ])
    );
}

#[test]
fn abstractions() {
    assert_snapshot!(
        "abstractions",
        all(&[
            (
                "closures",
                r#"
fn twice(f: fn(Int) -> Int, x: Int) -> Int => f(f(x));
fn main() -> () {
    val k = 10;
    println(twice(fn(x) => x + k, 1));
    mut total = 0;
    [1, 2, 3].iter().for_each(fn(x) { total += x; });
    println(total);
}"#
            ),
            (
                "errors shown with `Debug`",
                r#"
@derive(Error, Debug) @{ msg: "no file {name}" } struct Missing { name: Str }
@derive(Error, Debug)
variant Load { @{ msg: "can't load", source: cause } Other(cause: Error) }
fn load() -> Int fails Load { fail .Other(cause: Missing { name: "a" }); }
fn start() -> Int fails Error { try load() context "at start" }
fn main() -> () {
    val n = load() catch e {
        println("{e:?}");
        if e.source() is some(cause) { println("{cause:?} {cause}"); }
        0
    };
    val m = start() catch e { println("{e:?}"); 0 };
}"#
            ),
            (
                "traits as types",
                r#"
trait Shape { fn area(self) -> Int; fn name(self) -> Str => "shape"; }
struct Sq(Int);
struct Re { a: Int, b: Int }
impl Shape for Sq { fn area(self) -> Int => self.0 * self.0; fn name(self) -> Str => "square"; }
impl Shape for Re { fn area(self) -> Int => self.a * self.b; }
fn main() -> () {
    val all: List<SinglePtr<Shape>> = [SinglePtr.new(Sq(3)), SinglePtr.new(Re { a: 2, b: 5 })];
    for s in all { println("{s.name()} {s.area()}"); }
}"#
            ),
            (
                "a `mut` parameter of a trait type",
                r#"
trait Shape { fn area(self) -> Int; fn grow(mut self) -> (); }
struct Sq(Int);
struct Re(Int, Int);
impl Shape for Sq { fn area(self) -> Int => self.0 * self.0; fn grow(mut self) -> () { self.0 += 1; } }
impl Shape for Re { fn area(self) -> Int => self.0 * self.1; fn grow(mut self) -> () { self.1 += 1; } }
fn grow(mut s: Shape) -> () { s.grow(); }
fn replace(mut s: Shape) -> () { s = Re(2, 5); grow(&s); }
fn main() -> () {
    mut a: Shape = Sq(3);
    grow(&a);
    println(a.area());
    replace(&a);
    println(a.area());
    mut b: SinglePtr<Shape> = SinglePtr.new(Sq(1));
    grow(&b);
    println(b.area());
}"#
            ),
            (
                "conversions to trait types",
                r#"
trait Named { fn name(self) -> Str; }
trait Shape: Named { fn area(self) -> Int; }
trait Queue<T> { fn first(self) -> T; }
trait Other {}
struct Sq(Int);
struct Re(Int, Int);
impl Named for Sq { fn name(self) -> Str => "sq"; }
impl Named for Re { fn name(self) -> Str => "re"; }
impl Shape for Sq { fn area(self) -> Int => self.0 * self.0; }
impl Shape for Re { fn area(self) -> Int => self.0 * self.1; }
impl Other for Sq {}
impl Queue<Int> for Sq { fn first(self) -> Int => self.0; }
fn name(s: Named) -> Str => s.name();
fn area(s: Shape) -> Int => s.area();
fn maybe(own s: Option<Shape>) -> Int => match s { some(x) => x.area(), none => 0 };
fn pick(n: Int) -> Shape => if n == 0 { Sq(2) } else { Re(2, 3) };
fn arm(n: Int) -> Shape { match n { 0 => Sq(3), _ => Re(3, 4) } }
fn make(f: fn() -> Shape) -> Int => f().area();
fn main() -> () {
    val l: List<Shape> = [Sq(1), Re(2, 3)];
    for s in l { println("{s.name()} {s.area()}"); }
    println("{maybe(Sq(4))} {maybe(none)} {maybe(some(Re(1, 2)))}");
    println("{pick(0).area()} {pick(1).area()} {arm(0).area()} {arm(1).area()}");
    println(make(fn() => Sq(5)));
    println(name(pick(1)));
    val both: Shape + Other = Sq(6);
    println(area(both));
    val boxed: SinglePtr<Shape> = SinglePtr.new(Sq(7));
    println("{area(boxed)} {area(boxed)}");
    val q: Queue<Int> = Sq(8);
    println(q.first());
}"#
            ),
            (
                "conversions that borrow",
                r#"
trait Named { fn name(self) -> Str; }
trait Shape: Named { fn area(self) -> Int; }
struct Sq { n: Int, tag: N }
impl Named for Sq { fn name(self) -> Str => self.tag.0.copy(); }
impl Shape for Sq { fn area(self) -> Int => self.n * self.n; }
struct Pair { a: Sq, b: Sq }
fn sq(k: Int, s: Str) -> Sq with Stdio => Sq { n: k, tag: N(s.copy()) };
fn name(s: Named) -> Str => s.name();
fn area(s: Shape) -> Int => s.area();
fn up(s: Shape) -> Str => name(s);
fn maybe(s: Option<Shape>) -> Int => match s { some(x) => area(x), none => 0 };
fn on(s: Sq) -> Int => area(s) + maybe(s);
fn len(s: Option<Str>) -> Int => match s { some(x) => x.len(), none => 0 };
fn keep<T: Copy>(s: Option<T>) -> List<Option<T>> => [s.copy()];
fn generic<T: Copy>(s: T) -> List<Option<T>> => keep(s);
fn bad(s: Shape) -> () { val xs: List<Int> = []; val x = xs[s.area()]; }
fn main() -> () {
    val q = sq(3, "q");
    println("{area(q)} {name(q)} {up(q)} {maybe(q)} {on(q)} {q.n}");
    println(isolate(fn() => bad(q)).is_ok());
    val p = Pair { a: sq(1, "a"), b: sq(2, "b") };
    val l = [sq(4, "l")];
    println("{area(p.b)} {area(l[0])} {area(p.a)} {name(l[0])}");
    val d: Shape = sq(5, "d");
    println("{name(d)} {maybe(d)} {area(d)}");
    val s = "abc".copy();
    println("{len(s)} {len(s)} {s}");
    println("{generic(4)} {generic("x")}");
    println("end");
}"#
            ),
            (
                "methods of trait types that return `Self`",
                r#"
@derive(Error, Debug) variant Bad { @{ msg: "oops" } Oops }
trait Dup: Copy { fn n(self) -> Int; fn next(self) -> Option<Self>; fn half(self) -> Self fails Bad; fn both(self) -> Option<Self> fails Bad; fn twin(self) -> Self => self.copy(); }
struct D { s: Str, d: N }
impl Copy for D with Stdio { fn copy(self) -> Self => D { s: self.s.copy(), d: N("{self.d.0}'") }; }
impl Dup for D with Stdio {
    fn n(self) -> Int => self.s.len();
    fn next(self) -> Option<Self> { if self.s.len() > 3 { return none; } D { s: "{self.s}x", d: N("n") } }
    fn half(self) -> Self fails Bad { if self.s.len() == 3 { fail Bad.Oops; } D { s: "h", d: N("h") } }
    fn both(self) -> Option<Self> fails Bad { val h = try self.half(); h }
}
impl Dup for Str { fn n(self) -> Int => self.len(); fn next(self) -> Option<Self> => "{self}!"; fn half(self) -> Self fails Bad => self.copy(); fn both(self) -> Option<Self> fails Bad => none; }
impl Dup for Int { fn n(self) -> Int => self; fn next(self) -> Option<Self> => self + 1; fn half(self) -> Self fails Bad { fail Bad.Oops; } fn both(self) -> Option<Self> fails Bad => self; }
fn dup(d: Dup) -> Dup => d.copy();
fn gen<T: Copy>(x: T) -> T => x.copy();
fn all(d: Dup) -> () with Stdio {
    val a = d.copy(); val b = a.copy(); val t = d.twin(); val g = gen(d);
    println("{a.n()} {b.n()} {t.n()} {g.n()} {dup(d).n()}");
    match d.next() { some(x) => println("next {x.n()} {x.copy().n()}"), none => println("none") }
    val h = d.half() catch { _ => d.copy() };
    println("half {h.n()}");
    val k = d.both() catch { _ => none };
    match k { some(x) => println("both {x.n()}"), none => println("no") }
}
fn main() -> () {
    all(D { s: "abc", d: N("a") }); println("-"); all(D { s: "abcd", d: N("b") }); println("-"); all("xy"); all(7);
    val xs: List<Dup> = [1, "abc", D { s: "z", d: N("z") }];
    val ys = xs.copy(); mut s = 0; for y in ys { s += y.n(); } println("list {s} {xs[1].n()}");
    val o: Option<Dup> = xs[2].copy(); val p = o.copy();
    match p { some(x) => println("opt {x.n()}"), none => {} }
    match o?.copy() { some(x) => println("guard {x.n()}"), none => {} }
    val bx: SinglePtr<Dup> = SinglePtr.new(o ?? xs[0].copy()); println("box {bx.copy().n()}");
}"#
            ),
            (
                "wrappers read as trait types",
                r#"
trait Named { fn name(self) -> Str; }
trait Shape: Named { fn area(self) -> Int; }
struct Sq { n: Int, t: N }
impl Named for Sq { fn name(self) -> Str => self.t.0.copy(); }
impl Shape for Sq { fn area(self) -> Int => self.n * self.n; }
impl Shape for Int { fn area(self) -> Int => self; }
impl Named for Int { fn name(self) -> Str => "int"; }
struct Hold { b: SinglePtr<Sq> }
@derive(Error, Debug) variant Bad { @{ msg: "oops" } Oops }
fn sq(n: Int, s: Str) -> Sq with Stdio => Sq { n: n, t: N(s.copy()) };
fn area(s: Shape) -> Int => s.area();
fn name(s: Named) -> Str => s.name();
fn maybe(s: Option<Shape>) -> Int => match s { some(x) => x.area(), none => 0 };
fn len(s: Option<Str>) -> Int => match s { some(x) => x.len(), none => 0 };
fn show(s: Show) -> Str => s.show();
fn run(f: fn() -> Int fails Bad) -> Int => f() catch { _ => 0 };
fn next(i: Named) -> Str => name(i);
fn main() -> () {
    val b = SinglePtr.new(sq(2, "b")); val r = SharedPtr.new(sq(3, "r")); val a = SyncSharedPtr.new(sq(4, "a"));
    println("{area(b)} {area(r)} {area(a)} {name(b)} {name(r)} {maybe(b)} {maybe(r)} {b.n}");
    val d: Shape = sq(5, "d"); val bd: SinglePtr<Shape> = SinglePtr.new(d);
    println("{area(bd)} {name(bd)} {maybe(bd)} {next(bd)} {bd.area()}");
    val nn = SinglePtr.new(SharedPtr.new(sq(6, "n"))); println("{area(nn)} {name(nn)} {maybe(nn)}");
    println(area(SinglePtr.new(sq(7, "t"))));
    val s = SinglePtr.new("abc".copy()); println("{len(s)} {show(s)} {s}");
    val h = Hold { b: SinglePtr.new(sq(8, "h")) }; val l = [SinglePtr.new(sq(9, "l"))]; println("{area(h.b)} {area(l[0])} {name(l[0])}");
    val i = SinglePtr.new(3); println("{area(i)} {maybe(i)}");
    val k = 4; val f: SinglePtr<fn() -> Int> = SinglePtr.new(fn() => k); println("{run(f)} {run(f)}");
    println("end");
}"#
            ),
            (
                "function values that are converted and borrowed",
                r#"
@derive(Error, Debug) variant Bad { @{ msg: "oops" } Oops }
struct Btn { on: fn(Int) -> Int }
fn h(f: fn(Int) -> Int fails Bad) -> Int => f(1) catch { _ => 0 };
fn on(f: fn(Int) -> Int) -> Int => h(f) + h(f);
fn give(own f: fn(Int) -> Int fails Bad) -> Int => f(1) catch { _ => 0 };
fn borrow(f: fn(own Str) -> Int) -> Int => f("abc");
fn main() -> () {
    val n = N("n"); val k = 5;
    val f: fn(Int) -> Int = fn(x) => { _ = n.0.len(); x + k };
    println("{h(f)} {h(f)} {f(2)} {on(f)}");
    val b = Btn { on: fn(x) => x * 3 }; println("{h(b.on)} {on(b.on)} {b.on(2)}");
    val l = [fn(x: Int) => x + 9]; println("{h(l[0])} {l[0](1)}");
    val g: fn(Str) -> Int = fn(s) => s.len() + k; println("{borrow(g)} {borrow(g)} {g("x")}");
    println(give(f)); println("end");
}"#
            ),
            (
                "values of trait types in generic code",
                r#"
trait Shape {
    fn n(self) -> Int;
    fn add(self, o: Self) -> Int requires o.n() > 0 => self.n() * 10 + o.n();
    fn zero() -> Int => 5;
    fn over(self) -> Int => 0;
    fn end(own self) -> Int => self.n();
}
struct A { t: N }
impl Shape for A { fn n(self) -> Int => 1; fn over(self) -> Int => 7; }
struct B { t: N, n: Int }
impl Shape for B {
    fn n(self) -> Int => self.n;
    fn add(self, o: Self) -> Int => 99;
    fn zero() -> Int => 98;
    fn end(own self) -> Int => 30;
}
fn all<T: Shape>(own a: T, own b: T) -> Str => "{a.add(b)} {T.zero()} {a.over()} {b.end()} {a.end()}";
fn up<I: Iterator<Item = Int>>(own i: I) -> List<Int> => i.filter(fn(x) => x > 1).map(fn(x) => x * 2).to_list();
fn total<I: Iterator<Item = Int>>(own i: I) -> Int => i.sum();
fn bad(s: Shape) -> () { _ = low(s, s); }
fn low<T: Shape>(a: T, b: T) -> Int => a.add(b);
fn main() -> () {
    val a: Shape = A { t: N("a") };
    val b: Shape = B { t: N("b"), n: 2 };
    println(all(a, b));
    println(all(B { t: N("c"), n: 3 }, B { t: N("d"), n: 4 }));
    val c: Shape = B { t: N("e"), n: 0 };
    println(isolate(fn() => bad(c)).is_ok());
    println(c.end());
    val i: Iterator<Item = Int> = [1, 2, 3].iter();
    println(up(i));
    val j: Iterator<Item = Int> = 0..5;
    println(total(j));
    val k: Iterator<Item = Int> = 0..4;
    println(k.sum());
}"#
            ),
            (
                "type parameters with the names of the trait's",
                r#"
trait T<A> {
    fn k(self, own a: A) -> A;
    fn me(self) -> List<Self>;
    fn two<B: T<A>>(self, b: B, own a: A) -> A => b.k(self.k(a));
}
impl T<Int> for Str { fn k(self, own a: Int) -> Int => a + 1; fn me(self) -> List<Str> => ["{self}"]; }
impl T<Int> for Int { fn k(self, own a: Int) -> Int => a * self; fn me(self) -> List<Int> => [self]; }
trait M { fn m<B>(self, own b: B) -> B; fn n<B: Debug>(self, b: B) -> Str => "{b:?}"; fn s<B>(b: B) -> Str => "s"; }
impl M for Str { fn m<B>(self, own b: B) -> B => b; }
trait P<A, B> { fn a(self) -> A; fn b(self) -> B; }
struct W<B> { b: B }
impl P<Int, Str> for W<Int> { fn a(self) -> Int => self.b; fn b(self) -> Str => "b"; }
impl<B: M> W<B> { fn go(self) -> Int => self.b.m(4); }
fn of_trait<A: T<Int>>(a: A) -> Int => a.k(1) + T.k(a, 1) + a.me().len();
fn of_method<B: M>(b: B) -> Str => "{b.m(1)} {b.m<Int>(2)} {b.n(3)} {B.s(4)}";
fn both<B: T<Int>, A: T<Int>>(a: A, b: B) -> Int => a.two(b, 1);
fn swapped<B, A, C: P<B, A>>(c: C) -> (B, A) => (c.a(), c.b());
fn mapped<U: Iterator<Item = Int>>(own u: U) -> List<Int> => u.map(fn(x) => x + 1).collect();
fn main() -> () {
    println("{of_trait("x")} {of_method("x")} {both("x", 5)} {swapped(W { b: 1 })}");
    println("{mapped([1].iter())} {W { b: "x" }.go()}");
}"#
            ),
            (
                "constants of traits",
                r#"
trait T { val D: Int; val E: Int = Self.D * 2; fn g(self) -> Int => Self.D + Self.E; }
struct P {}
impl T for P { val D: Int = 5; }
impl P { val E: Int = 100; }
@derive(Copy) struct Q {}
impl T for Q { val D: Int = 7; val E: Int = 1; }
struct W<A> { a: A }
impl<A: T> T for W<A> { val D: Int = A.D + 1; }
trait Of<A> { type K; val ONE: Self; val A: A; val V: Self.K; val ALL: List<Int> = [1, 2]; }
impl Of<Int> for Str { type K = Bool; val ONE: Str = "one"; val A: Int = 4; val V: Bool = true; }
trait Open { val D: Int = 3; fn h(self) -> Int; }
impl Open for P { val D: Int = 8; fn h(self) -> Int => Self.E; }
struct Kept { a: Int = Q.D }
val G: Int = Q.D + 1;
fn c(comptime n: Int) -> Int => n;
fn both<X: T>(x: X) -> Int => X.D + X.E.max(6);
fn all<A: Of<Int>>(a: A) -> (A, Int, A.K, Int) => (A.ONE, A.A, A.V, A.ALL.len());
fn items<I: Iterator>(i: I) -> Int where I.Item: T => I.Item.D.abs() + c(comptime I.Item.D);
fn open<X: Open>(x: X) -> Int => X.D + x.h();
fn main() -> () {
    println("{Q.D} {P.E} {both(P {})} {both(Q {})} {P {}.g()} {W<W<Q>>.D}");
    println("{all("x")} {items([Q {}].iter())} {G} {Kept {}.a}");
    val d: T = Q {};
    val o: Open = P {};
    println("{d.g()} {open(o)} {open(P {})}");
    val mut l = Str.ALL;
    l.push(3);
    println("{l} {Str.ALL}");
}"#
            ),
            (
                "methods written in the terms of the `impl`",
                r#"
@derive(Error, Debug) @{ msg: "x" } struct X {}
trait T<A> {
    type K;
    fn pair<B>(self, own a: A, own b: B) -> (A, B);
    fn kind(self) -> Self.K;
    fn may(self, own s: Str) -> Str fails X;
    fn call<U, F>(self, f: fn(own Self) -> U fails F) -> U fails F;
}
struct W<B> { b: B }
impl<B: Copy> T<B> for W<B> {
    type K = List<B>;
    fn pair<A>(self, own first: B, own b: A) -> (B, A) => (first, b);
    fn kind(self) -> List<B> => [self.b.copy()];
    fn may(self, own text: Str) -> Str fails X => "{text}!";
    fn call<A, G>(self, f: fn(own W<B>) -> A fails G) -> A fails G => try f(W { b: self.b.copy() });
}
trait Loud { fn say(self, own s: Str) -> Str fails X; }
impl Loud for Int { fn say(self, own t: Str) -> Str fails X => "{t}{self}"; }
struct D { d: Int }
struct R { n: Int }
impl Sub for R { type Output = D; fn sub(self, other: R) -> Self.Output => D { d: self.n - other.n }; }
impl Sub<D> for R { fn sub(self, other: D) -> R => R { n: self.n - other.d }; }
fn all<Z: T<Int>>(z: Z) -> Str => "{z.pair(1, "x")} {z.may("m") catch { _ => "" }}";
fn main() -> () {
    println("{all(W { b: 4 })} {W { b: 4 }.kind()} {W { b: 4 }.call(fn(w) => w.b + 1)}");
    val d: SinglePtr<Loud> = SinglePtr.new(7);
    println("{d.say("n") catch { _ => "" }} {(R { n: 5 } - R { n: 2 }).d} {(R { n: 5 } - D { d: 1 }).n}");
}"#
            ),
            (
                "associated types that a bound fixes",
                r#"
struct P<I: Iterator> { it: I, d: I.Item }
struct Two<I: Iterator>(I, I.Item);
variant E<I: Iterator> { A(I.Item), B }
fn field<I: Iterator<Item = Int>>(p: P<I>) -> Int => p.d + p.d;
fn build<I: Iterator<Item = Int>>(own it: I) -> P<I> => P { it: it, d: 3 };
impl<J: Iterator<Item = Int>> P<J> { fn plus(self, n: Int) -> Int => self.d + n; }
fn tuple<I: Iterator<Item = Int>>(t: Two<I>) -> Int => t.1 + 1;
fn case<I: Iterator<Item = Int>>(e: E<I>) -> Int => match e { .A(n) => n + 1, .B => 0 };
fn all(e: E<Iter<Bool>>) -> Int => match e { .A(true) => 1, .A(false) => 2, .B => 3 };
fn some_of<I: Iterator>(own it: I, own d: I.Item) -> Option<I.Item> => d;
fn negated<T: Neg>(own a: T) -> T => -(-(-a));
fn main() -> () {
    println("{case(E<Iter<Int>>.B)} {negated(3)}");
    println("{field(P { it: [1].iter(), d: 2 })} {build([1].iter()).plus(4)} {tuple(Two([1].iter(), 5))}");
    println("{case(E<Iter<Int>>.A(6))} {all(.A(false))} {some_of([1].iter(), 8):?}");
    println("{[1, 2].sum()} {[1.5, 2.0].iter().sum()}");
}"#
            ),
            (
                "bounds of associated types",
                r#"
@derive(Eq, Debug, Copy)
struct V { n: Int }
impl Ord for V { fn cmp(self, other: Self) -> Ordering => self.n.cmp(other.n); }
trait Node: Debug { type Next: Node; fn next(self) -> Self.Next; }
impl Node for V { type Next = V; fn next(self) -> V => V { n: self.n + 1 }; }
trait Bag { type Of: Plain + Debug; fn of(self) -> Self.Of; fn text(self) -> Str => "<{self.of():?}>"; }
impl Bag for V { type Of = Int; fn of(self) -> Int => self.n; }
trait Into2<X> { fn into2(self) -> X; }
impl Into2<Str> for V { fn into2(self) -> Str => "v{self.n}"; }
trait Source<X> { type Of: Into2<X>; fn of(self) -> Self.Of; }
struct S {}
impl Source<Str> for S { type Of = V; fn of(self) -> V => V { n: 8 }; }

fn third<N: Node>(n: N) -> Str { val a = n.next().next().next(); "{a:?}" }
fn twice<B: Bag>(b: B) -> Str { val k = b.of(); val both = (k, k); "{both.0:?} {k:?} {b.text()}" }
fn get<X, T: Source<X>>(t: T) -> X => t.of().into2();
fn count<C: Iterable>(c: C) -> Int { mut n = 0; for x in c { n += 1; } n + c.iter().count() }
fn first<C: Iterable>(c: C) -> Str where C.Iter.Item: Debug => "{c.iter().next():?}";
fn main() -> () {
    println("{third(V { n: 1 })} {twice(V { n: 5 })} {get(S {})}");
    println("{count(["a", "b"])} {first([V { n: 3 }])} {V { n: 1 } < V { n: 2 }}");
}"#
            ),
            (
                "derives of recursive and generic types",
                r#"
@derive(Eq, Ord, Hash, Debug, Copy, Default)
struct Node { value: Int, next: Option<SinglePtr<Node>> }
@derive(Eq, Debug, Copy)
variant Tree<T> { Leaf, Branch(T, List<Tree<T>>) }
@derive(Eq, Hash, Debug, Copy)
struct Grid<T, comptime N: Int> { cells: [T; N] }
struct Opaque {}
@derive(Default)
struct Filled { o: Opaque = Opaque {}, n: Int = 4 }
@derive(Ord)
struct Version { n: Int, note: Str }
impl Eq for Version { fn eq(self, other: Self) -> Bool => self.n == other.n; }
@derive(Default, Debug)
variant Mode { Fast(Int), Off }
@derive(Error, Debug)
variant Failure<T: Debug> { @{ msg: "bad {0} {0:?}" } Bad(T), @{ msg: "io", source: cause } Io(cause: Low) }
@derive(Error, Debug)
@{ msg: "low {n:>3}" }
struct Low { n: Int }
fn low() -> Str fails Low { fail Low { n: 2 } }
fn failing() -> Str fails Failure<Int> => try low();
fn main() -> () {
    val a = Node { value: 1, next: some(SinglePtr.new(Node.default())) };
    println("{a == a.copy()} {a < Node.default()} {a:?}");
    val t: Tree<Str> = .Branch("x", [.Leaf, .Branch("y", [])]);
    println("{t == t.copy()} {t:?}");
    mut m = Map.new();
    m.insert(Grid { cells: ["a", "b"] }, 5);
    println("{m[Grid { cells: ["a", "b"] }]} {Filled.default().n} {Mode.default():?}");
    println(Version { n: 1, note: "a" } == Version { n: 1, note: "b" });
    val f: Failure<Str> = .Bad("s");
    val g: Failure<Int> = .Io(Low { n: 7 });
    println(failing() catch { e => "caught {e}" });
    println("{f} {f:?} {g} {g.source().is_some()} {Low { n: 7 }}");
}"#
            ),
            (
                "associated types of trait types",
                r#"
fn next(mut it: Iterator<Item = Int>) -> Option<Int> => it.next();
fn sum(own it: Iterator<Item = Int>) -> Int { mut t = 0; for x in it { t += x; } t }
fn first<I: Iterator>(own it: I) -> Option<I.Item> { mut i = it; i.next() }
fn of<T: Copy>(own xs: List<T>) -> Iterator<Item = T> => xs.iter();
fn main() -> () {
    mut it: Iterator<Item = Int> = [1, 2, 3].iter();
    println("{next(&it)} {it.next()} {sum(it)} {sum([4, 5].iter())}");
    println(first(of(["a", "b"])));
}"#
            ),
            (
                "generic code",
                r#"
trait Named { fn name() -> Str; }
impl Named for Int { fn name() -> Str => "Int"; }
impl Named for Str { fn name() -> Str => "Str"; }
fn show<T: Named>(x: T) -> Str => T.name();
fn largest<T: Ord + Copy>(xs: List<T>) -> Option<T> => xs.iter().max();
fn main() -> () {
    println("{show(1)} {show("a")}");
    println("{largest([3, 9, 4])} {largest(["b", "a"])}");
}"#
            ),
            (
                "a subscript",
                r#"
struct Grid { cells: List<Int>, width: Int }
impl Grid {
    subscript(self, x: Int, y: Int) -> Int { yield self.cells[y * self.width + x]; }
}
fn main() -> () {
    mut g = Grid { cells: [0, 0, 0, 0], width: 2 };
    g[1, 1] = 7;
    g[1, 1] += 1;
    println("{g[1, 1]} {g.cells}");
}"#
            ),
            (
                "a capability",
                r#"
capability trait Clock { fn now(self) -> Int; }
struct Fixed(Int);
impl Clock for Fixed { fn now(self) -> Int => self.0; }
fn stamp() -> Int with Clock => Clock.now();
fn main() -> () {
    using Clock = Fixed(5) {
        val f = fn() => stamp() + 1;
        println("{stamp()} {f()}");
        using Clock = Fixed(8) { println("{stamp()} {f()}"); }
    }
}"#
            ),
            (
                "a tree read through boxes",
                r#"
variant Expr { Num(Int), Add(SinglePtr<Expr>, SinglePtr<Expr>), Mul(SinglePtr<Expr>, SinglePtr<Expr>) }
fn eval(e: Expr) -> Int {
    match e {
        Num(n) => n,
        Add(a, b) => eval(a) + eval(b),
        Mul(a, b) => eval(a) * eval(b),
    }
}
fn num(n: Int) -> SinglePtr<Expr> => SinglePtr.new(Expr.Num(n));
fn main() -> () {
    println(eval(Expr.Add(num(2), SinglePtr.new(Expr.Mul(num(3), num(4))))));
}"#
            ),
        ])
    );
}

/// Values that share each other are never destroyed; `WeakPtr` breaks the
/// circle.
#[test]
fn cycles() {
    assert_snapshot!(
        "cycles",
        all(&[
            (
                "a cycle",
                r#"
struct Node { next: CheckedPtr<Option<SharedPtr<Node>>>, name: N }
fn main() -> () {
    val a = SharedPtr.new(Node { next: CheckedPtr.new(none), name: n("a") });
    a.next.replace(some(a.copy()));
    println("end");
}"#
            ),
            (
                "with a weak reference",
                r#"
struct Node { next: CheckedPtr<Option<WeakPtr<Node>>>, name: N }
fn main() -> () {
    val a = SharedPtr.new(Node { next: CheckedPtr.new(none), name: n("a") });
    a.next.replace(some(a.downgrade()));
    println("end");
}"#
            ),
        ])
    );
}

/// The numbers and texts of the standard library, compared by hand once.
#[test]
fn numbers_and_text() {
    assert_snapshot!(
        "numbers_and_text",
        all(&[(
            "methods",
            r#"
fn main() -> () {
    val s: UInt8 = 250;
    println("{s.checked_add(10)} {s.saturating_add(10)} {s.wrapping_add(10)} {UInt8.MAX} {Int8.MIN} {Int128.MIN}");
    val m: Int8 = -128;
    println("{m.checked_div(-1)} {m.saturating_sub(1)} {m.wrapping_sub(1)} {m.rotate_left(1)} {~m}");
    println("{(-7).rem_euclid(3)} {(-7).div_euclid(2)} {10.div_ceil(3)} {12.gcd(18)} {4.lcm(6)}");
    val f: UInt8 = 0b1011_0000;
    println("{f.count_ones()} {f.leading_zeros()} {f.trailing_zeros()} {f.rotate_left(2)} {f >> 4}");
    println("{UInt128.MAX} {UInt.MAX} {UInt32.MAX.saturating_mul(2)}");
    println("{"añb".take(2)} {"añb".skip(2)} {"añb".reverse()} {"añb".get(0..2)} {"ab".pad_start(4, '.')} {"a-b-c".rsplit_once("-")}");
    println("{"a,b,c".splitn(",", 2)} {" x  y ".split_whitespace()} {"aaa".replacen("a", "b", 2)} {"abab".count("ab")}");
    mut t = "hello"; t.insert("XX", 2); println(t); t.truncate(3); println(t);
    println([3, 1, 2].iter().rev().collect());
    println((0..=255).count());
    println([1, 2, 3, 4].iter().partition(fn(x) => x > 2));
    println(["b", "a"].iter().min());
    for c in 'a'..='e' { print(c); }
    println(""); more();
}
@derive(Show, Copy)
variant Color { Red, Green }
struct Lim(Int);
impl Lim { val TOP: Int = 40; fn up() -> Int => Self.TOP.min(7) + Lim.TOP.max(3); }
fn more() -> () with Stdio { println("{Color.Red.show()} {Lim.up()}"); }"#
        )])
    );
}

/// `Self`, constants and cases at the start of a path.
#[test]
fn paths() {
    assert_snapshot!(
        "paths",
        all(&[(
            "paths",
            r#"
trait Bag { type Item: Default; fn none_of(self) -> Self.Item where Self.Item: Default => Self.Item.default(); }
struct Ints(Int);
impl Bag for Ints { type Item = Int; }
struct Lim(Int);
impl Lim { val TOP: Int = 40; fn new() -> Self => Lim(Self.TOP.min(7)); fn two() -> (Self, Self) => (Self.new(), Self.new()); }
fn main() -> () { println(Ints(1).none_of()); println(Lim.two().1.0); println(Celsius.from(W.mk()).0); }
struct W(Int);
impl W { fn mk() -> Self => Self(3); }
struct Celsius(Int);
impl From<W> for Celsius { fn from(own w: W) -> Self => Self(w.0 * 2); }
"#
        )])
    );
}

/// Bounds that say what an associated type is, closures of the standard
/// library that fail, and changes in place inside a map.
#[test]
fn collections() {
    assert_snapshot!(
        "collections",
        all(&[
            (
                "associated types in bounds",
                r#"
fn sum<I: Iterator<Item = Int>>(own it: I) -> Int {
    mut n = 0;
    for x in own it { n += x + 1; }
    n
}
fn total<I>(own it: I) -> Int where I: Iterator<Item = Int> => it.fold(0, fn(a, x) => a + x.max(2));
fn zip_sum<I: Iterator<Item = J.Item>, J: Iterator<Item = Int>>(own a: I, own b: J) -> Int {
    mut n = 0;
    for x in own a { val y: J.Item = b.next() ?? 0; n += x * y; }
    n
}
fn first<I: Iterator>(own it: I) -> Option<I.Item> => it.next();
fn all_of<T, I: Iterator<Item = T>>(own xs: I) -> List<T> {
    mut out: List<T> = [];
    for x in own xs { out.push(x); }
    out
}
struct Totals<I> { it: I }
impl<I: Iterator<Item = Int>> Iterator for Totals<I> {
    type Item = Int;
    fn next(mut self) -> Option<Int> => self.it.next().map(fn(x) => x * 10);
}
struct Firsts<I> { it: I }
impl<A, B, I: Iterator<Item = (A, B)>> Iterator for Firsts<I> {
    type Item = A;
    fn next(mut self) -> Option<A> => match self.it.next() { some((a, _)) => some(a), none => none };
}
struct Bag<T> { items: List<T> }
impl<T> Bag<T> {
    fn add_all<I: Iterator<Item = T>>(mut self, own it: I) -> () { for x in own it { self.items.push(x); } }
}
fn main() -> () {
    println(sum([1, 2, 3].iter()));
    println(total([1, 2, 3].iter().map(fn(x) => x * 2)));
    println(zip_sum([1, 2].iter(), [10, 20].iter().map(fn(x) => x + 1)));
    println(first(["a"].iter()));
    println([1, 2].iter().chain([3].iter().map(fn(x) => x * 5)).chain(7..9).collect());
    println(["a"].iter().chain("b c".split(" ").iter()).collect());
    println(Totals { it: [1, 2].iter() }.collect());
    println(Firsts { it: [(1, "x"), (2, "y")].iter() }.collect());
    mut b = Bag { items: ["z"] };
    b.add_all(["p", "q"].iter().map(fn(s) => s + "!"));
    println(b.items);
    println(all_of([4, 5].iter()));
    println(List.of((1..4).chain(7..9)));
    println(Map.of([("a", 1), ("b", 2), ("a", 3)]));
}
"#
            ),
            (
                "closures that fail",
                r#"
fn odd(s: Str) -> Bool fails ParseIntError => try s.parse<Int>() % 2 == 1;
fn go() -> () fails ParseIntError with Stdio {
    println(try ["1", "2"].map(fn(s) => try s.parse<Int>()));
    println(try ["1", "2"].iter().any(fn(s) => try odd(s)));
    println(try ["3", "2"].iter().fold(0, fn(a, s) => a + try s.parse<Int>()));
    println(try ["10", "9"].sorted_by_key(fn(s) => try s.parse<Int>()));
    println(try some("4").map(fn(s) => try s.parse<Int>()));
    mut xs = ["1", "2", "x"];
    xs.retain(fn(s) => try odd(s)) catch { e => println("{e}") };
    println(xs);
    mut byte = ["a": "7", "b": "?"];
    byte.retain(fn(_, s) => try odd(s)) catch { e => println("{e}") };
    println(byte);
    try ["7", "z", "8"].iter().for_each(fn(s) { println(try s.parse<Int>()); });
}
fn main() -> () { go() catch { e => println("stopped: {e}") }; }
"#
            ),
            (
                "map",
                r#"
fn main() -> () {
    mut m = ["a": 1];
    m.upsert("a", 5, fn(mut n) => n += 1);
    m.upsert("b", 5, fn(mut n) => n += 1);
    m.or_insert("a", 9);
    m.or_insert("c", 9);
    m.or_insert_with("a", fn() { println("not run"); 0 });
    m.or_insert_with("d", fn() => 7);
    println("{m.update("a", fn(mut n) => n *= 10)} {m.update("z", fn(mut n) => n = 0)} {m}");
}
"#
            ),
        ])
    );
}

#[test]
fn lengths() {
    assert_snapshot!(
        "lengths",
        all(&[(
            "lengths as type arguments",
            r#"
@derive(Debug, Eq)
struct Grid<T, comptime N: Int> { items: [T; N] }
impl<T, comptime N: Int> Grid<T, N> { fn size(self) -> Int => N; }
impl Grid<Int, 2> { fn both(self) -> Int => self.items[0] + self.items[1]; }
trait Pair { fn pair(self) -> Grid<Int, 2>; }
impl Pair for Int { fn pair(self) -> Grid<Int, 2> => Grid { items: [self, self] }; }
type Row = Grid<Int, 2>;
type Of<comptime N: Int> = Grid<Str, N>;
fn square(n: Int) -> Int => n * n;
val W: Int = 2;
val RUN = square(W);
val HEX = 0x1_0;
fn size<comptime N: Int>() -> Int => N;
fn literal(g: Grid<Int, 2>) -> Int => g.size();
fn constant(g: Grid<Int, W>) -> Int => g.size();
fn computed(g: Grid<Int, RUN>) -> Int => g.size();
fn main() -> () {
    println("{literal(Grid { items: [1, 2] })} {constant(Grid { items: [1, 2] })}");
    println(computed(Grid { items: [1, 2, 3, 4] }));
    println("{size<3>()} {size<W>()} {size<RUN>()} {size<HEX>()}");
    val g = Grid<Int, 2> { items: [3, 4] };
    val row: Row = Grid { items: [3, 4] };
    println("{g.both()} {g == row} {5.pair():?}");
    val one: Of<1> = Grid { items: ["a"] };
    println(one.size());
}
"#
        )])
    );
}

#[test]
fn format_specifiers() {
    assert_snapshot!(
        "format_specifiers",
        all(&[(
            "format specifiers",
            r#"
fn boxed<T: Show>(x: T) -> Str => "[{x:>6}] [{x:6}]";
@derive(Error, Debug)
@{ msg: "part {part:.1} of {name:*>5}" }
struct Lost { part: Float, name: Str }
fn main() -> () {
    val n = 42;
    val small: Int8 = -1;
    val x = 3.14159;
    val s = "abcdef";
    println("[{n:>5}] [{n:<5}] [{n:^5}] [{n:5}] [{n:*>5}] [{n:0>5}] [{n::>5}] [{n:?<5}]");
    println("[{n:05}] [{-n:05}] [{n:x}] [{n:06X}] [{small:b}] [{n:o}] [{n:e}]");
    println("[{x:.0}] [{x:.2}] [{x:8.2}] [{-x:08.2}] [{x:>10.2e}] [{x:e}]");
    println("[{s:.2}] [{s:>4.2}] [{s:8}] [{true:6}] [{'c':^3}]");
    println("{boxed(n)} {boxed(s.copy())} {boxed(true)}");
    println(Lost { part: 2.25, name: "ab" });
}
"#
        )])
    );
}

#[test]
fn trait_twice() {
    assert_snapshot!(
        "trait_twice",
        all(&[(
            "a trait implemented twice",
            r#"
trait Conv<T> { val D: Int; fn d() -> Int; fn to(self) -> T; fn n(self) -> Int; fn take(self, x: T) -> Int; }
struct P { x: Int }
impl Conv<Int> for P { val D: Int = 1; fn d() -> Int => 1; fn to(self) -> Int => 1; fn n(self) -> Int => 1; fn take(self, x: Int) -> Int => 1; }
impl Conv<Str> for P { val D: Int = 2; fn d() -> Int => 2; fn to(self) -> Str => "s"; fn n(self) -> Int => 2; fn take(self, x: Str) -> Int => 2; }
fn both<T: Conv<Int> + Conv<Str>>(x: T) -> Str {
    val s: Str = x.to();
    val n: Int = x.to();
    "{s} {n} {x.take(1)} {x.take("a")} {Conv<Int>.n(x)} {Conv<Str>.n(x)}"
}
fn text<T: Conv<Str>>(x: T) -> Int => T.D * 10 + T.d();
fn main() -> () {
    val p = P { x: 1 };
    println("{Conv<Int>.n(p)} {Conv<Str>.n(p)} {Conv.take(p, "a")} {Conv<Int>.to(p)}");
    println(p.to() + 1);
    println([1, 2].map(fn(i) => Conv<Str>.n(p) + i));
    println(text(p));
    println(both(p));
}
"#
        )])
    );
}

#[test]
fn failures_decided_later() {
    assert_snapshot!(
        "failures_decided_later",
        all(&[(
            "an error type that later code decides",
            r#"
@derive(Error, Debug)
@{ msg: "wrapped: {of}" }
struct Wrapped { of: ParseIntError }
impl From<ParseIntError> for Wrapped {
    fn from(own of: ParseIntError) -> Self => Wrapped { of: of };
}
fn same(s: Str) -> Int fails ParseIntError {
    val n = try s.parse();
    val m: Int = n;
    m
}
fn converted(s: Str) -> Int fails Wrapped {
    val n = try s.parse();
    val m: Int = n;
    m
}
fn main() -> () {
    println(same("1") catch { _ => 0 });
    println(same("x") catch { _ => 0 });
    println(converted("2") catch { _ => 0 });
    converted("x") catch e { println("{e}"); 0 };
}
"#
        )])
    );
}

#[test]
fn loops_over_maps() {
    assert_snapshot!(
        "loops_over_maps",
        all(&[
            (
                "the entries of a map are borrowed, also when they have no `Copy`",
                r#"
struct V { n: Int }
fn main() -> () {
    mut m: Map<Str, V> = ["x": V { n: 1 }, "y": V { n: 2 }];
    for mut (k, v) in m { v.n += k.len(); }
    for (k, v) in m { println("{k} {v.n}"); if v.n == 2 { continue; } println("more"); }
    for (_, v) in m { println(v.n); }
    for _ in m { println("entry"); }
    val n = ["a": 1];
    for e in n { println(e); }
    for (k, v) in own m { println("{k} {v.n}"); }
    val e: Map<Int, V> = [:];
    for (k, v) in e { println(k); }
    mut deep = ["g": [1, 2], "h": []];
    for mut (k, xs) in deep { xs.push(9); for mut x in xs { x += 1; } }
    println(deep);
}
"#
            ),
            (
                "an element that nothing uses is still looked up",
                "val xs: List<Int> = [];\n_ = xs[3];"
            ),
            (
                "a part of an element that nothing uses is looked up too",
                "val xs: List<(Int, Int)> = [];\nxs[3].1;"
            )
        ])
    );
}

/// An arm that several ways lead to, with names for parts of a list.
#[test]
fn ways_into_an_arm() {
    assert_snapshot!(
        "ways_into_an_arm",
        all(&[(
            "names for items at different positions",
            r#"
fn f(args: List<Str>) -> Str {
    match args {
        ["a", .., x] => "a {x}",
        ["b", x, _] => "b {x}",
        [.., name] => "other {name}",
        [] => "none",
    }
}
fn g(own args: (Str, Str)) -> Str {
    match args { ("a", x) => x, (y, "b") => y, (y, _) => y }
}
fn main() -> () {

    println(h(["a", "b"], true)); println(h(["a", "b"], false)); println(h(["a", "q"], false)); println(h(["r"], true)); println(h([], true));
    println(k([Item { t: "a" }, Item { t: "b" }])); println(k([Item { t: "c" }, Item { t: "b" }])); println(k([Item { t: "a" }, Item { t: "b" }, Item { t: "d" }]));

 println(f(["a", "1", "2"])); println(f(["b"])); println(f(["b", "1", "2"])); println(f(["a"])); println(g(("a", "z")) + g(("q", "b")) + g(("r", "c"))); }
fn h(own a: Option<List<Str>>, b: Bool) -> Str {
    match (b, a) { (true, some([x, _])) => x.copy(), (_, some([.., y])) if y != "q" => y.copy(), (_, some([z, ..])) => "z" + z, _ => "-" }
}
struct Item { t: Str }
fn k(ns: List<Item>) -> Str { match ns { [Item { t: "a" }, x] | [x, _, ..] => x.t.copy(), [x] => x.t.copy(), [] => "" } }
"#
        )])
    );
}

/// The generators of `std/testing`: every value is one that the generator
/// may give, and the same seed gives the same ones.
#[test]
fn generators() {
    assert_snapshot!(
        "generators",
        all(&[
            (
                "`map` and `filter` don't make a value shorter",
                r#"
import std/testing/gen;

fn main() -> () {
    val texts = gen.str(1..24, chars: "0123456789").filter(fn(s) => s != "7").map(fn(s) => s + "!");
    val lengths = texts.samples(100).map(fn(s) => s.len());
    println("{lengths.min()} {lengths.max()} {lengths.count(fn(n) => n > 12)}");
    println("{gen.list(gen.range(0..9), 0..200).samples(50).map(fn(xs) => xs.len()).max()}");
}
"#
            ),
            (
                "types and `gen`",
                r#"
import std/testing.{Arbitrary, Gen};
import std/testing/gen;

struct Point { x: Int, b: Bool }
impl Arbitrary for Point {
    fn arbitrary() -> Gen<Point> => Gen.new(fn(mut s) => Point { x: s.draw(gen.range(3..5)), b: s.any() });
}
@derive(Debug, Eq)
variant Tree { Leaf(Int), Node(List<Tree>) }
impl Arbitrary for Tree {
    fn arbitrary() -> Gen<Tree> => Gen.new(fn(mut s) => match s.one_of(2) { 0 => .Leaf(s.any()), _ => .Node(s.any()) });
}
fn any<T: Arbitrary>() -> Gen<T> => T.arbitrary();
fn show<T: Debug + Eq>(name: Str, g: Gen<T>) -> () with Stdio {
    val some = g.samples(5, seed: 6);
    assert(some == g.samples(5, seed: 6));
    println("{name}: {some.map(fn(x) => x.debug()).join(" | ")}");
}
fn all<T>(g: Gen<T>, holds: fn(T) -> Bool) -> () { assert(g.samples(60).all(holds)); }
fn main() -> () {
    show("Int", any<Int>()); show("UInt", any<UInt>()); show("Int8", any<Int8>());
    show("Int16", any<Int16>()); show("Int32", any<Int32>()); show("UInt8", any<UInt8>());
    show("UInt16", any<UInt16>()); show("UInt32", any<UInt32>());
    show("UInt128", any<UInt128>()); show("Int128", any<Int128>());
    show("Float", any<Float>()); show("Float32", any<Float32>());
    show("Bool", any<Bool>()); show("Char", any<Char>()); show("Str", any<Str>());
    show("Duration", any<Duration>()); show("()", any<()>());
    show("Set", any<Set<UInt8>>()); show("Map", any<Map<Bool, Char>>());
    show("Option", any<Option<Int>>()); show("Result", any<Result<Bool, Char>>());
    show("SharedPtr, SyncSharedPtr, SinglePtr", any<(SharedPtr<Bool>, SyncSharedPtr<Bool>, SinglePtr<Bool>)>());
    show("arrays", any<[UInt8; 3]>()); show("Tree", any<Tree>());
    all(any<Point>(), fn(p) => p.x in 3..5);
    all(any<Float>(), fn(x) => !x.is_nan() && x.abs() < Float.INFINITY);
    show("range", gen.range(1..100));
    all(gen.range(1..100), fn(n) => n in 1..100);
    all(gen.range(-20..=-3), fn(n) => n in -20..=-3);
    all(gen.range(-2..=1), fn(n) => n in -2..=1);
    all(gen.range(Int.MIN..=Int.MAX), fn(_) => true);
    show("float", gen.float(-20.0..20.0));
    all(gen.float(0.5..0.75), fn(x) => x >= 0.5 && x <= 0.75);
    show("str", gen.str(2..5, chars: "ab"));
    all(gen.str(2..5, chars: "ab"), fn(t) => t.len() in 2..5 && t.chars().all(fn(c) => c == 'a' || c == 'b'));
    all(gen.str(4..=4), fn(t) => t.chars().count() == 4);
    show("ascii", gen.ascii(1..20));
    all(gen.ascii(1..20), fn(t) => t.len() in 1..20 && t.chars().all(fn(c) => c.to_int() in 32..127));
    show("one_of", gen.one_of(["x", "y"]));
    show("list", gen.list(gen.range(0..3), 1..=3));
    show("option", gen.option(gen.range(5..9)));
    show("map, filter", gen.range(0..10).map(fn(x) => x * 2).filter(fn(x) => x > 4));
}
"#
            ),
            (
                "a range without values",
                r#"
import std/testing/gen;
fn main() -> () { _ = gen.range(3..3); }
"#
            ),
            (
                "a filter that leaves nothing",
                r#"
import std/testing/gen;
fn main() -> () { _ = gen.range(0..3).filter(fn(n) => n > 5).samples(1); }
"#
            )
        ])
    );
}

/// Methods of traits on number literals, whose type is still open.
#[test]
fn derived_generators() {
    assert_snapshot!(
        "derived_generators",
        all(&[
            (
                "structs and variants",
                r#"
import std/testing.{Arbitrary, Gen};

@derive(Arbitrary, Debug)
struct Named { x: Int8, fine: Bool }
@derive(Arbitrary, Debug)
struct Unit {}
@derive(Arbitrary, Debug)
struct Pair(Bool, Int8);
@derive(Arbitrary, Debug)
variant Color { Red, Green, Blue }
@derive(Arbitrary, Debug)
struct Both<A, B: Copy> { a: A, b: Option<B> }
@derive(Arbitrary, Debug)
variant Tree { Node(left: SinglePtr<Tree>, right: SinglePtr<Tree>), Many(List<Tree>), Leaf(Bool) }
@derive(Arbitrary, Debug)
variant Expr { Block(SinglePtr<Stmt>), Num(Int8), Two(SinglePtr<Expr>, SinglePtr<Expr>) }
@derive(Arbitrary, Debug)
variant Stmt { Expr(Expr), Seq(List<Stmt>) }
@derive(Arbitrary, Debug)
struct Chain { x: Bool, next: Option<SinglePtr<Chain>> }

fn show<T: Debug>(g: Gen<T>) -> () with Stdio {
    println(g.samples(4).map(fn(x) => "{x:?}").join(" | "));
}
fn longest<T: Debug>(g: Gen<T>) -> Int => g.samples(40).map(fn(x) => "{x:?}".len()).max() ?? 0;

fn main() -> () {
    show(Named.arbitrary());
    show(Unit.arbitrary());
    show(Pair.arbitrary());
    show(Color.arbitrary());
    show(Both<Int8, Bool>.arbitrary());
    show(Chain.arbitrary());
    // Values that hold others of their type end.
    println("{longest(Tree.arbitrary()) < 20_000} {longest(Stmt.arbitrary()) < 20_000}");
}
"#
            ),
            (
                "two types that always hold each other",
                r#"
import std/testing.{Arbitrary};
@derive(Arbitrary, Debug)
struct A { b: SinglePtr<B> }
@derive(Arbitrary, Debug)
struct B { a: SinglePtr<A> }
fn main() -> () { println("{A.arbitrary().samples(1):?}"); }
"#
            ),
        ])
    );
}

#[test]
fn methods_of_literals() {
    assert_snapshot!(
        "methods_of_literals",
        all(&[(
            "`max` is a method of `Ord` and of `Iterator`",
            r#"
fn main() -> () {
    val (small, n) = (Float32(1.5), Int8(3));
    println("{2.5.max(1.0)} {2.5.min(1.0).trunc()} {0.0.max(small)} {5.max(n)} {5.min(2)} {2.5.cmp(1.0)}");
}
"#
        )])
    );
}

/// `map[key]` that a pattern or `?.` looks at stays in the map.
#[test]
fn entries_in_place() {
    assert_snapshot!(
        "entries_in_place",
        all(&[
            (
                "values without `Copy`, read and changed",
                r#"
struct Page { title: Str, links: List<Str>, hits: Int }
impl Page {
    fn size(self) -> Int => self.links.len();
    fn add(mut self, own l: Str) -> () { self.links.push(l); }
}
variant Answer { Page(Page), Moved(Str), Gone }
struct Site { pages: Map<Str, Answer>, by: Map<Int, Page> }
fn show(s: Site, k: Str) -> Str {
    match s.pages[k] {
        some(.Page(p)) => "{p.title} {p.links}",
        some(.Moved(to)) => "-> {to}",
        some(.Gone) => "gone",
        none => "?",
    }
}
fn edit(mut s: Site, k: Str) -> () {
    match &s.pages[k] {
        some(.Page(mut p)) => p.links.push("new"),
        some(.Moved(mut to)) => to += "!",
        _ => {}
    }
}
fn change(mut s: Site, id: Int) -> Bool {
    guard &s.by[id] is some(mut p) else { return false; }
    p.hits += 1;
    p.title = "{p.title}*";
    true
}
fn main() -> () {
    mut s = Site { pages: ["a": .Page(Page { title: "A", links: ["x"], hits: 0 }), "b": .Moved("a"), "c": .Gone],
        by: [1: Page { title: "one", links: [], hits: 1 }, 2: Page { title: "two", links: ["q"], hits: 2 }] };
    for k in ["a", "b", "c", "d"] { edit(&s, k); println(show(s, k)); }
    println("{change(&s, 2)} {change(&s, 9)} {s.by[2]?.title ?? "-"} {s.by[2]?.hits ?? 0} {s.by[9]?.hits ?? 0} {s.by[2]?.size() ?? 0}");
    s.by[2]?.add("w"); println(s.by[2]?.size() ?? 0);
    if s.by[1] is some(p) && p.hits == 1 { println(p.title); }
    val m = ["k": [1, 2, 3]];
    match m["k"] { some([a, .., b]) => println("{a} {b}"), some([x] | [x, _]) => println(x), some(_) => println("many"), none => {} }
    match m["z"] { some([a1, .., b1]) => println("{a1} {b1}"), some(_) => println("other"), none => println("none") }
    val whole = m["k"]; println(whole ?? []);
    match m["k"] { o => println(o ?? []) }
    mut n = ["a": 1]; if n["a"] is some(mut v) { v += 1; println(v); } if &n["a"] is some(mut w) { w += 5; } println(n);
    while &n["a"] is some(mut u) && u > 0 { u -= 3; } println(n);
    val copy = n.copy(); if &n["a"] is some(mut t) { t = 100; } println("{copy} {n}");
    mut mm = ["o": ["i": 1]]; if &mm["o"] is some(mut inner) && &inner["i"] is some(mut deep) { deep = 7; } println(mm);
}
"#
            ),
            (
                "keys and values of any type, through `CheckedPtr` and `SharedPtr`",
                r#"
fn first<K: Hash, V>(m: Map<K, V>, k: K) -> Bool => m[k] is some(_);
fn bump<K: Hash>(mut m: Map<K, List<Int>>, k: K) -> () { if &m[k] is some(mut v) { v.push(1); } }
struct S { m: Map<Str, Int> }
fn main() -> () {
    mut m = [1: [2]]; bump(&m, 1); println("{m} {first(m, 1)} {first(m, 2)}");
    val c = SharedPtr.new(CheckedPtr.new(S { m: ["a": 1] }));
    c.update(fn(mut s) => { if &s.m["a"] is some(mut v) { v += 1; } });
    println(c.read(fn(s) => s.m["a"] ?? 0));
    val r = SharedPtr.new(S { m: ["a": 5] }); if r.m["a"] is some(x) { println(x); }
    for k in ["a", "b"] { match r.m[k] { some(y) if y > 9 => println("big"), some(y) => println(y), none => println("no {k}") } }
}
"#
            )
        ])
    );
}

/// `&place is …` changes the place.
#[test]
fn matched_in_place() {
    assert_snapshot!(
        "matched_in_place",
        all(&[(
            "in `if`, `while` and `guard`",
            r#"
struct Open { payee: Str, drafts: List<Int> }
struct P { open: Option<Open>, n: Int }
impl P {
    fn add(mut self, d: Int) -> Bool {
        guard &self.open is some(mut open) else { return false; }
        open.drafts.push(d);
        open.payee += "!";
        self.n += 1;
        true
    }
}
variant Tree { Leaf(Int), Node(List<Int>) }
fn main() -> () {
    mut p = P { open: none, n: 0 };
    println(p.add(1));
    p.open = Open { payee: "ada", drafts: [] };
    println(p.add(1)); println(p.add(2));
    if p.open is some(o) { println("{o.payee} {o.drafts} {p.n}"); }
    if &p.open is some(mut o2) && o2.drafts.len() == 2 { o2.drafts.clear(); }
    println((p.open?.drafts ?? [7]).len());
    mut n = some(3);
    while &n is some(mut k) { print("{k} "); if k == 0 { n = none; } else { k -= 1; } }
    println(n.is_none());
    mut t = [Tree.Leaf(1), Tree.Node([1])];
    if &t[1] is .Node(mut xs) { xs.push(5); }
    if &t[0] is .Leaf(mut i) { i = 9; }
    if t[1] is .Node(ys) && t[0] is .Leaf(j) { println("{ys} {j}"); }
    val both = &n is some(mut q) || n is none;
    println(both);
}
"#
        )])
    );
}

/// Texts, `SharedPtr` and what is made of them are copied without a word, and each
/// copy is counted.
#[test]
fn implicit_copies() {
    assert_snapshot!(
        "implicit_copies",
        all(&[(
            "borrowed, captured and shared texts",
            r#"
struct P { name: Str, n: Int }
fn longest(a: Str, b: Str) -> Str { if a.len() > b.len() { a } else { b } }
fn name(p: P) -> Str => p.name;
fn size_of_it(own s: Str) -> Int { s.len() }
val TITLE: Str = "title";
struct Team { lead: Str, tags: (Str, Int) }
impl Drop for Team with Stdio { fn drop(mut self) -> () { println("drop {self.lead}"); } }
fn lead(own t: Team) -> Str => t.lead;
fn title() -> Str => TITLE;
fn change(own t: Team) -> Str with Stdio { mut l = t.lead; l += "?"; println("{l} {t.lead}"); l }
fn main() -> () {
    println(lead(Team { lead: "bo", tags: ("x", 1) }));
    println(change(Team { lead: "cy", tags: ("x", 1) }));
    val shared = SharedPtr.new(Team { lead: "di", tags: ("y", 2) }); val tags = shared.tags;
    println("{shared.lead} {tags} {title()}{title()}");
    println(longest("ab", "c"));
    val p = P { name: "ada", n: 1 };
    val q = p.name; mut r = p.name; r += "!"; println("{p.name} {q} {r} {name(p)}");
    println(size_of_it(q) + size_of_it(q));
    val o: Option<Str> = some("x"); val o2 = o; println("{o ?? "-"} {o2 ?? "-"}");
    val c = SharedPtr.new([1]); val t = (c, "t", 5); val t2 = t; println("{c.count()} {t2.1}{t.1}");
    val oc = some(c); val oc2 = oc; println(c.count()); println("{oc.is_some()} {oc2.is_some()}");
    val xs = ["a", "b"]; val ys = xs.map(fn(x) => x); println("{xs} {ys}");
    mut l = []; for x in xs { l.push(x); } l.push(xs[0]); println(l);
    val f = fn[p2 = q]() => p2; println(f() + f());
    val g = fn() => q; println(g() + g() + q);
}
"#
        )])
    );
}

/// `e @ …` in the arms of `catch`.
#[test]
fn names_of_caught_errors() {
    assert_snapshot!(
        "names_of_caught_errors",
        all(&[(
            "a name for the whole error",
            r#"
@derive(Error, Debug)
variant A { @{ msg: "a1" } A1, @{ msg: "a2 {n}" } A2(n: Int) }
@derive(Error, Debug)
variant B { @{ msg: "b1" } B1, @{ msg: "b2 {s}" } B2(s: Str) }
fn f(i: Int) -> Int fails A, B {
    match i { 0 => fail A.A1, 1 => fail A.A2(n: 7), 2 => fail B.B1, 3 => fail B.B2(s: "x"), _ => 9 }
}
fn again(i: Int) -> Int fails B {
    f(i) catch { A.A1 => 1, .A2(n) => n, .B2(s) => fail .B2(s: s), e @ B => fail e }
}
fn one(i: Int) -> Int fails A { if i == 0 { fail A.A1; } fail A.A2(n: i); }
fn g(i: Int) -> Str {
    val n = f(i) catch {
        e @ A => return match e { .A1 => "first {e}", .A2(n) => "second {n}" },
        e @ .B1 => return "third {e}",
        e @ B => return "fourth {e}",
    };
    "{n}"
}
fn main() -> () {
    for i in 0..5 { println(g(i)); }
    for i in 0..5 { println(again(i) catch { e => "{e}".len() }); }
    for i in 0..2 { println(one(i) catch { e @ A => "{e}".len() }); }
}
"#
        )])
    );
}

/// Closures whose parameters are patterns, and those that only read what
/// they may change.
#[test]
fn closure_parameters() {
    assert_snapshot!(
        "closure_parameters",
        all(&[(
            "patterns, and parameters without `mut`",
            r#"
struct P { x: Int, name: Str }
struct Id(Int);
fn look(n: Int) -> () {}
fn main() -> () {
    val m = ["b": 2, "a": 1];
    println(m.to_list().sorted_by_key(fn((k, _)) => k.copy()));
    println([(1, 2), (3, 4)].map(fn((a, b)) => a + b));
    println([P { x: 1, name: "n" }].map(fn(P { x, name }) => "{x}{name}"));
    val f = fn((a, b): (Int, Str)) => "{a}{b}";
    println(f((1, "z")));
    mut t = (1, "a");
    val g: fn(mut (Int, Str)) -> () = fn(mut (n, s)) => { n += 1; s += "!"; };
    g(&t); println(t);
    mut c = ["k": 5];
    c.update("k", look);
    val z = 10;
    println([(1, "own")].map(fn((n, s)) => (s.copy(), n + z)));
    val total = SharedPtr.new(CheckedPtr.new((1, 2)));
    total.update(fn((a, b)) => println(a + b));
}
"#
        )])
    );
}

/// A literal takes the type that is expected, through `From`.
#[test]
fn converted_literals() {
    assert_snapshot!(
        "converted_literals",
        all(&[(
            "strings, numbers, lists and maps",
            r#"
@derive(Eq, Debug)
struct Path { s: Str }
impl From<Str> for Path { fn from(own s: Str) -> Path => Path { s }; }
impl Div<Str> for Path { type Output = Path; fn div(self, r: Str) -> Path => Path { s: "{self.s}/{r}" }; }
@derive(Debug)
variant Json { Null, Bool(Bool), Num(Float), Str(Str), Array(List<Json>), Object(Map<Str, Json>) }
impl From<Str> for Json { fn from(own s: Str) -> Json => .Str(s); }
impl From<Int> for Json { fn from(own n: Int) -> Json => .Num(Float(n)); }
impl From<Float> for Json { fn from(own n: Float) -> Json => .Num(n); }
impl From<Bool> for Json { fn from(own n: Bool) -> Json => .Bool(n); }
impl From<List<Json>> for Json { fn from(own n: List<Json>) -> Json => .Array(n); }
impl From<Map<Str, Json>> for Json { fn from(own n: Map<Str, Json>) -> Json => .Object(n); }
struct Wide { n: Int32 }
impl From<Int32> for Wide { fn from(own n: Int32) -> Wide => Wide { n }; }
struct Opts { file: Path = "default.txt", other: Option<Path> = none }
val HOME: Path = "/home";
fn one(p: Path) -> Str => p.s.copy();
fn many(own ps: List<Path>) -> Int => ps.len();
fn tail(b: Bool) -> Path { if b { "yes" } else { "no" } }
fn arm(n: Int) -> Path => match n { 0 => "zero", _ => "n{n}" };
fn opt() -> Option<Path> => "o";
fn main() -> () {
    println(one("a")); println("{many(["a", "b"])}");
    println("{tail(true):?} {arm(0):?} {arm(4):?} {opt():?} {HOME:?}");
    val j: Json = ["id": 7, "neg": -2, "x": 1.5, "items": [true, [], [:], ("p")], "n": Json.Null];
    println("{j:?}");
    val w: Wide = 5; println("{w.n}");
    val o = Opts { other: "x" }; println("{o.file:?} {o.other:?}");
    val p = Path { s: "d" } / "f"; println("{p:?} {p == "d/f"}");
}
"#
        )])
    );
}

/// `Bytes`, `BytesBuilder`, and text as UTF-8.
#[test]
fn bytes() {
    assert_snapshot!(
        "bytes",
        all(&[(
            "literals, numbers, slices and text",
            r##"
val MAGIC: Bytes = b"PNG";
struct Packet { body: Bytes }
fn take(own b: Bytes) -> Int => b.len();
fn show(b: Bytes) -> () with Stdio { println("{b:?} {b.len()}"); }
fn kind(b: Bytes) -> Str => match b { b"GET" => "get", b"" => "empty", _ => "other" };
fn main() -> () fails Error {
    mut out = BytesBuilder.with_capacity(16);
    out.write(MAGIC); out.put_u32_be(16); out.put_i16_le(-2); out.put_f64_be(1.5); out.put_f32_le(-0.5); out.write_byte(b'!');
    val b = out.finish();
    println("{b.len()} {b.u32_be(3)} {b.i16_le(7)} {b.f64_be(9)} {b.f32_le(17)} {b[21]} {b.try_u32_le(19):?} {b.try_i64_be(-1):?}");
    println(b.slice(0..3).to_hex());
    show("literal"); show(b"a\n\"\0"); show(b.slice(5..9));
    val shared = b;
    mut c = b"ab" + b"cd"; println("{c:?} {shared.len()} {take(shared)} {take(shared)}");
    println("{try Str.from_utf8(b"ok")} {Result.of(fn() => try Str.from_utf8(b.slice(6..9))):?} {Str.from_utf8_lossy(b.slice(6..9)).len()}");
    println("{"hé".to_bytes():?} {Bytes.from([1, 2])==Bytes.from([1, 2])} {b"a" < b"b"} {kind("GET")} {kind(b"")} {kind("x")}");
    mut it = b"abcdefg".chunks_exact(3);
    println("{it.remainder():?}"); for x in it { println("{x:?}"); }
    println(b"abcd".windows(2).map(fn(w) => w.to_hex()).collect().join(" "));
    for x in b"az" { print("{x} "); }
    val a: [Byte; 2] = b"xyz".array(1); println("{a:?} {b"xyz".get(3):?} {b"xyz".starts_with("xy")}");
    val m = [b"k": 1]; println("{m["k"]:?}");
    val p = Packet { body: "txt" }; println("{p.body:?}");
    println(b"abc".u32_le(0));
}
"##
        )])
    );
}

/// `std/io`: streams over memory, and `println` through another `Stdio`.
#[test]
fn assigned_entries() {
    assert_snapshot!(
        "assigned_entries",
        all(&[(
            "the expected type is that of the values",
            r#"
fn same<T>(own x: T) -> T => x;
fn empty<T>() -> List<T> => [];
fn main() -> () {
    mut m: Map<Str, List<Int>> = [:];
    m["a"] = same([1]); m["b"] = []; m["c"] = empty();
    mut o: Map<Str, Option<Int>> = [:];
    o["x"] = none; o["y"] = same(some(3)); o["z"] = 4;
    println("{m:?} {o:?}");
}
"#
        )])
    );
}

#[test]
fn unit_struct_patterns() {
    assert_snapshot!(
        "unit_struct_patterns",
        all(&[(
            "a struct without fields, through its module",
            r#"
import std/math/stats;
import std/math/stats.{EmptyInput};
fn main() -> () {
    val r: Result<Float, EmptyInput> = Result.of(fn() => try stats.mean([]));
    match r { ok(x) => println("{x}"), err(stats.EmptyInput) => println("empty") }
    if r is err(stats.EmptyInput) { println("empty"); }
    match EmptyInput { stats.EmptyInput => println("the only value") }
}
"#
        )])
    );
}

#[test]
fn streams() {
    assert_snapshot!(
        "streams",
        all(&[(
            "buffered, limited and provided streams",
            r##"
import std/io;
import std/io.{Read, Write, Reader, Writer, IoError, Stdio};
import std/sync.{Mutex};
struct Rec { out: SyncSharedPtr<Mutex<Str>> }
impl Stdio for Rec {
    fn read(self, max: Int) -> Bytes fails IoError => "in";
    fn write(self, data: Bytes) -> () fails IoError {
        val t = "<{Str.from_utf8_lossy(data).trim_end()}>"; self.out.lock(fn(mut s) => { s += t; });
    }
    fn write_err(self, data: Bytes) -> () fails IoError { fail .BrokenPipe; }
}
struct Slow { left: Int }
impl Read for Slow {
    fn read(mut self, mut buf: BytesBuilder, max: Int) -> Int fails IoError {
        if self.left == 0 { return 0; }
        self.left -= 1; buf.write("ab\r\ncd\n"); 7
    }
}
fn count<R: Read>(mut r: R) -> Int fails IoError => (try r.read_all()).len();
fn main() -> () fails Error {
    mut r = io.from_bytes(b"HEAD:rest of the data");
    println(try Str.from_utf8(try r.read_exact(5)));
    mut limited = r.take(7); println(try limited.read_to_str());
    mut input = Reader.new(io.from_bytes(b"name=ada\nrole=admin"));
    while try input.read_line() is some(line) { println(line.split_once("=") ?? (line, "")); }
    mut s = Reader.new(Slow { left: 2 });
    while try s.read_line() is some(line) { print("[{line}]"); }
    println("");
    mut out = Writer.new(io.to_bytes());
    try out.write_str("a,b\n");
    println((try out.finish()).finish().len());
    mut from = Slow { left: 3 }; mut to = io.to_bytes();
    println("{try io.copy(&from, &to)} {to.finish().len()} {count(&from) catch { _ => -1 }}");
    val seen = SyncSharedPtr.new(Mutex.new(""));
    using Stdio = Rec { out: seen } {
        println("hi"); print(3); eprintln("lost");
        mut w = io.stdout(); try w.writeln("buffered"); try w.write("!");
        discard(w);
        println(try io.stdin().read_exact(1)[0]);
    }
    seen.lock(fn(mut t) => println(t));
    mut w = io.stderr(); try w.writeln("to stderr");
    mut e = io.empty(); println(try e.read_line());
    mut abc = io.from_bytes("abc"); println("{Result.of(fn() => try abc.read_exact(9)):?}");
    mut stdin = io.stdin();
    while try stdin.read_line() is some(l) { println("stdin: {l}"); }
}
"##
        )])
    );
}

#[test]
fn json() {
    assert_snapshot!(
        "json",
        all(&[(
            "every shape of `Data`, and the errors",
            r##"
import std/data.{Data};
import std/json;
import std/json.{Json};
@derive(Data, Debug, Eq)
struct Item { sku: Str, qty: Int }
@derive(Data, Debug)
struct Order {
    id: Int,
    @data(rename: "customerId") customer_id: Int,
    items: List<Item>,
    note: Option<Str>,
    @data(skip) internal: Int = 0,
}
@derive(Data, Debug) variant Plan { Free, Pro, @data(rename: "enterprise") Big }
@derive(Data, Debug) variant Pay { Cash, Card(last4: Str, brand: Plan), Pair(Int, Str), One(Item) }
@derive(Data, Debug) @data(untagged) variant Any { No, N(Int), S(Str), P(Int, Int), I(item: Item), L(List<Any>) }
@derive(Data, Debug) @data(tag: "kind", rename_all: "snake_case") variant Ev { SignUp(user: Str), LogOut }
@derive(Data, Debug) @data(rename_all: "camelCase", deny_unknown) struct Cfg { user_name: Str, @data(default) max_age: Int = 30 + 1, retry_count_max: Option<Int> }
@derive(Data, Debug) struct Id(Int);
@derive(Data, Debug) struct Two(Int, Str);
@derive(Data, Debug) struct Unit {}
@derive(Data, Debug) struct Outer { a: Int, @data(flatten) item: Item, z: Id, two: Two, u: Unit, m: Map<Str, Float>, k: Map<Int, Bool>, s: Set<Int>, next: Option<SinglePtr<Id>> }
@derive(Data, Debug) struct Page<T> { items: List<T>, to: Int, from: Int }
fn back<T: Data + Debug>(x: T) -> () with Stdio {
    val text = json.encode(x);
    print("{text}\n  "); tryit<T>(text);
}
fn tryit<T: Data + Debug>(text: Str) -> () with Stdio { match Result.of(fn() => try json.decode<T>(text)) { ok(v) => println("{v:?}"), err(e) => println("{text}  ->  {e}") } }
fn main() -> () fails Error {
    val order = Order { id: 7, customer_id: 42, items: [Item { sku: "A\"\n\u{1}é😀", qty: 2 }], note: none, internal: 99 };
    back(order); println(json.encode(order, pretty: true));
    val wrong: Json = ["id": 7, "customerId": "x", "items": []];
    println(wrong); tryit<Order>(json.encode(wrong));
    back([Plan.Free, .Pro, .Big]); back([Pay.Cash, .Card(last4: "42", brand: .Big), .Pair(1, "x"), .One(Item { sku: "s", qty: 1 })]);
    back([Any.No, .N(1), .S("s"), .P(3, 4), .I(item: Item { sku: "s", qty: 1 }), .L([.N(1), .No])]);
    back([Ev.SignUp(user: "ann"), .LogOut]);
    back(Cfg { user_name: "a", max_age: 2, retry_count_max: some(3) }); tryit<Cfg>(r"""{"userName": "b"}"""); tryit<Cfg>(r"""{"userName": "b", "x": 1}""");
    back(Outer { a: 1, item: Item { sku: "i", qty: 3 }, z: Id(9), two: Two(1, "b"), u: Unit {}, m: ["x": 1.5, "y": 2.0], k: [1: true, 2: false], s: Set.of([3, 1]), next: some(SinglePtr.new(Id(4))) });
    back(Page { items: [1, 2], to: 1, from: 2 });
    println(json.encode(Outer { a: 1, item: Item { sku: "i", qty: 3 }, z: Id(9), two: Two(1, "b"), u: Unit {}, m: [:], k: [:], s: Set.new(), next: none }, pretty: true));
    for t in [r"""{"id":1}""", r"""{"id":1.5}""", "[1]", "", "\{", r"""{"id" 1}""", r"""{id: 1}""", r"""{"id": 1,}""", r"""{"id": 01}""", r"""{"id": nul}""", "\{\"id\": 1\n  \"x\"\}", r"""{"id": 1, "customerId": 2, "items": [{"sku": "a", "qty": 1}, {"sku": "b", "qty": true}]}""", r"""{"id": 1, "customerId": 2, "items": [], "x": [1, {"a": null}]} x""", r"""{"id": 99999999999999999999}"""] { tryit<Order>(t); }
    tryit<Plan>(r""""Nope" """); tryit<List<Pay>>(r"""[{"type": "Nope"}]"""); tryit<Pay>("\{\}"); tryit<Any>("\{\}"); tryit<Pay>(r"""{"last4": "x", "brand": "Free", "type": "Card"}""");
    tryit<Str>(r""""\u00e9 \ud83d\ude00 \/ \n" """); tryit<Str>(r""""\ud83d" """); tryit<Str>(r""""\q" """); tryit<Str>("\"a\nb\""); tryit<Str>("\"abc"); tryit<Str>("\"é\" é"); tryit<Int8>("300"); tryit<Json>("[".repeat(200));
    val any = try json.parse(r"""{"items": [{"qty": 2}], "next": null}""");
    println("{any["items"][0]["qty"].as_int() ?? 0} {any["items"][5]["qty"].is_null()} {any["next"].is_null()} {any}");
    println("{Json.of(order)["items"][0]} {try any["items"][0].decode<Map<Str, Int>>():?}");
    val five = "\{ // c\n a: 0x1F90, 'b': +.5, \"c\": 5., /* x */ $d: [Infinity, -Infinity, 1e3,], e: 'it\\'s \\\n ok' , \}";
    match Result.of(fn() => try json.parse(five, dialect: .Json5)) { ok(v) => println("{v:?}"), err(e) => println("{e}") }
    tryit<Json>(five);
}
"##
        )])
    );
}

#[test]
fn command_lines() {
    assert_snapshot!(
        "command_lines",
        all(&[(
            "options, commands, help texts and errors",
            r##"
import std/cli;
import std/testing.{MapEnv};

/// Shop: the web shop.
/// With admin commands.
@derive(Cli, Debug)
@cli(version: "1.4.0", name: "shop")
struct Args { @cli(flatten) global: Global, @cli(flatten) command: Command }

@derive(Cli, Debug)
struct Global {
    /// More output.
    @cli(short: 'v') verbose: Bool = false,
    /// No output.
    @cli(short: 'q') quiet: Bool,
    /// Coloured output.
    color: Bool = true,
    /// Where the database is.
    @cli(env: "DATABASE_URL") database_url: Str = "local",
    @cli(hidden) trace: Bool = false,
}

@derive(Cli, Debug)
variant Command {
    /// Run the HTTP server.
    Serve(Serve),
    Migrate,
    /// Manage user accounts.
    User(User),
    /// Copies files.
    CopyFiles(@cli(positional) from: Path, @cli(positional) to: List<Path>, max_size: Option<Int>, @cli(short: 'l') level: Option<Level>),
    @cli(hidden) Secret,
}
@derive(Debug) variant Level { Low, VeryHigh }
@derive(Cli, Debug)
struct Serve {
    /// Port to listen on.
    @cli(short: 'p', env: "PORT") port: Int = 8080,
    @cli(short: 't') tag: List<Str> = [],
    host: Str,
    ratio: Option<Float> = some(0.5),
    @cli(flag: "log") log_file: Option<Path>,
}
/// Accounts.
@derive(Cli, Debug)
variant User { Create(@cli(positional) email: Str, admin: Bool), Disable(@cli(positional) email: Str) }

fn go(args: List<Str>) -> () with Stdio { match Result.of(fn() => try cli.parse_from<Args>(args)) { ok(v) => println("{v:?}"), err(.Help(t)) => println("HELP\n{t}|"), err(e) => println("{args}: {e:?}: {e}") } }
fn main() -> () fails Error {
    println(cli.help<Args>()); println("--"); println(cli.help<Args>(["serve"])); println("--"); println(cli.help<Args>(["user", "create"])); println("--"); println(cli.help<Args>(["copy-files"]));
    for line in ["serve --host h", "-vq serve --host=h -p90 -t a --tag b -tc --ratio -1.5 --log /x/y/ --no-color", "migrate -v", "user create a@b --admin", "user create -- --admin", "copy-files a b c --max-size 3 -l very-high --trace",
        "copy-files a", "copy-files", "copy-files a - -5", "user", "", "usr", "sumary", "serve --hots x", "serve --host", "serve --host -p 1", "serve -p x --host a", "serve -x", "serve --host a b", "migrate x", "copy-files a b -l low1", "--help", "user --help", "user create -h", "--version", "serve --version",
        "serve --host a --tag=", "serve --host a --verbose=maybe", "secret", "secrt", "serve", "serve --host a --host b"] {
        go(line.split(" ").filter(fn(w) => !w.is_empty()));
    }
    using Env = MapEnv.new(vars: ["PORT": "99", "DATABASE_URL": "db"], args: ["serve", "--host", "h"]) { println("{try cli.parse<Args>():?}"); }
    using Env = MapEnv.new(vars: ["PORT": "99x"], args: ["serve", "--host", "h"]) { println("{Result.of(fn() => try cli.parse<Args>()):?}"); }
}
"##
        )])
    );
}
