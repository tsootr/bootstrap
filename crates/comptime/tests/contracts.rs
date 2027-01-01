//! Runs small programs with contracts and records what they write: which
//! clauses are checked, when, and what the report says. Each run also checks
//! that no shared cell is left at the end.

mod common;

use base::assert_snapshot;
use common::run_with;
use comptime::run::Contracts;

const SHARED: &str = r#"
struct N(Str);
impl Drop for N with Stdio { fn drop(mut self) -> () { println("drop {self.0}"); } }
fn n(s: Str) -> N with Stdio => N(s.copy());

/// Runs `f` and writes the report of its panic.
fn show(f: fn() -> ()) -> () with Stdio {
    match isolate(f) { ok(_) => println("fine"), err(p) => println(p.message) }
}
contract positive(n: Int) = n > 0;
"#;

fn all_in(mode: Contracts, programs: &[(&str, &str)]) -> String {
    let mut out = String::new();
    for (name, body) in programs {
        let source = match body.contains("fn main(") {
            true => format!("{SHARED}{body}"),
            false => format!("{SHARED}fn main() -> () {{\n{body}\n}}\n"),
        };
        out.push_str(&format!("== {name}\n{}\n", run_with(&source, mode)));
    }
    let wrong = ["error[", "INTERNAL", "unsupported", "LEAK", "too long"];
    assert!(!wrong.iter().any(|w| out.contains(w)), "{out}");
    out
}

fn all(programs: &[(&str, &str)]) -> String {
    all_in(Contracts::All, programs)
}

#[test]
fn functions() {
    assert_snapshot!(
        "contracts_functions",
        all(&[
            (
                "requires blames the caller",
                r#"
fn half(n: Int) -> Int
    requires positive(n)
    requires n % 2 == 0 else "{n} is odd"
    => n / 2;
fn main() -> () {
    println("{half(4)}");
    show(fn() => { _ = half(-2); });
    show(fn() => { _ = half(3); });
    half(0);
}"#
            ),
            (
                "ensures blames the function",
                r#"
@derive(Debug)
struct Box2 { items: List<Int> }
fn push(mut b: Box2, x: Int) -> Int
    ensures result == b.items.len(), b.items.len() == old(b.items.len()) + 1 else "pushed {x}"
{
    defer b.items.push(x);
    if x == 0 { b.items.push(x); }
    if x == 1 { return 7; }
    b.items.len() + 1
}
fn main() -> () {
    mut b = Box2 { items: [] };
    println("{push(&b, 5)}");
    show(fn() => { mut c = Box2 { items: [] }; _ = push(&c, 0); });
    show(fn() => { mut c = Box2 { items: [] }; _ = push(&c, 1); });
}"#
            ),
            (
                "ensures is for success only",
                r#"
@derive(Error, Debug) @{ msg: "no" } struct No {}
fn f(n: Int) -> Int fails No ensures result > 1 {
    if n == 0 { fail No {} }
    if n == 1 { try f(0); }
    n
}
fn main() -> () {
    for i in 0..3 { println("{f(i) catch { _ => -1 }}"); }
    show(fn() => { _ = f(-3) catch { _ => 0 }; });
}"#
            ),
            (
                "values that are given away and values that are kept",
                r#"
fn keep(own a: N, own b: N, swap: Bool) -> N
    requires a.0 != b.0
    ensures result.0 == old(a.0.copy()) else "gave {result.0}"
{ if swap { b } else { a } }
fn main() -> () {
    println(keep(n("a"), n("b"), false).0);
    show(fn() => { _ = keep(n("a"), n("b"), true); });
    show(fn() => { _ = keep(n("a"), n("a"), true); });
    println("end");
}"#
            ),
            (
                "generic functions, function values, recursion and closures in clauses",
                r#"
contract sorted<T: Ord + Copy>(xs: List<T>) = xs.windows(2).all(fn(w) => w[0] <= w[1]);
fn first<T: Ord + Copy>(xs: List<T>) -> T requires sorted(xs), !xs.is_empty()
    ensures xs.all(fn(x) => result <= x)
    => xs[0].copy();
fn plus<T: Ord + Copy + Debug>(xs: List<T>) -> Int requires sorted(xs) => 1;
fn down(n: Int) -> Int requires n >= 0 ensures result == old(n * 2) => if n == 0 { 0 } else { down(n - 1) + 2 };
fn twice(f: fn(Int) -> Int, x: Int) -> Int => f(f(x));
fn main() -> () {
    println("{first(["a", "b"])} {down(5)}");
    show(fn() => { _ = first([2, 1]); });
    show(fn() => { _ = plus([2, 1]); });
    show(fn() => { _ = twice(down, -1); });
    fn inner(k: Int) -> Int requires k != 1 => k;
    show(fn() => { _ = [3, 1].map(fn(x) => inner(x)); });
}"#
            ),
        ])
    );
}

#[test]
fn reports() {
    assert_snapshot!(
        "contracts_reports",
        all(&[
            (
                "clauses of a contract, and contracts in it",
                r#"
@derive(Debug) struct Money { cents: Int, currency: Str }
@derive(Debug) struct Secret(Int);
struct Hidden(Int);
contract valid(from: Money, to: Money) {
    positive(from.cents);
    from.currency == to.currency else "currency mismatch: {from.currency} vs {to.currency}";
}
contract both(a: Money, b: Money) = valid(a, b) else "for both";
fn pay(a: Money, b: Money) -> () requires (both(a, b)) else "can't pay" {}
fn quiet(h: Hidden, n: Int) -> () requires h.0 == n && n != 0 {}
fn eur(cents: Int) -> Money => Money { cents, currency: "EUR" };
fn main() -> () {
    pay(eur(1), eur(2));
    show(fn() => pay(eur(0), eur(2)));
    show(fn() => pay(eur(1), Money { cents: 1, currency: "USD" }));
    show(fn() => quiet(Hidden(1), 0));
    println("{valid(eur(0), eur(1))}");
}"#
            ),
            (
                "a panic in a clause, in a contract and in a message",
                r#"
contract near(xs: List<Int>, i: Int) = xs[i] == xs[i + 1];
fn a(xs: List<Int>) -> () requires xs[2] == 1 {}
fn b(xs: List<Int>) -> () requires near(xs, 0) {}
fn c(n: Int) -> () requires n > 0 else "{10 / n}" {}
fn d(n: Int) -> () requires e(n) == 1 {}
fn e(n: Int) -> Int requires n > 5 => 1;
fn main() -> () {
    show(fn() => a([1]));
    show(fn() => b([1]));
    show(fn() => c(0));
    show(fn() => d(1));
}"#
            ),
            (
                "the caller behind the standard library",
                r#"
fn root(n: Int) -> Int requires n >= 0 => n;
fn main() -> () {
    val xs = [1, -4];
    _ = xs.map(root);
}"#
            ),
        ])
    );
}

#[test]
fn invariants() {
    assert_snapshot!(
        "contracts_invariants",
        all(&[
            (
                "building a value",
                r#"
@derive(Debug, Copy)
struct Percent { value: Float, invariant 0.0 <= value && value <= 100.0 else "out of range: {value}", }
@derive(Default, Debug)
struct Port { n: Int, invariant n > 0, }
fn main() -> () {
    val p = Percent { value: 5.0 };
    println("{p:?} {p.copy():?}");
    show(fn() => { _ = Percent { value: 120.0 }; });
    show(fn() => { _ = Percent { value: -1.0, ..p }; });
    show(fn() => { _ = Port.default(); });
}"#
            ),
            (
                "after methods that change it, also when they fail or call each other",
                r#"
@derive(Error, Debug) @{ msg: "no" } struct No {}
@derive(Debug)
struct Range2<T: Ord + Copy> { lo: T, hi: T, invariant self.ordered(), }
impl<T: Ord + Copy> Range2<T> {
    contract ordered(self) = self.lo <= self.hi;
    fn set_lo(mut self, x: T) -> () { self.lo = x.copy(); }
    fn set(mut self, a: T, b: T) -> () { self.set_lo(a); self.hi = b.copy(); }
    fn try_set(mut self, x: T) -> () fails No { self.lo = x.copy(); fail No {} }
    fn look(self) -> Bool => self.ordered();
}
fn main() -> () {
    mut r = Range2 { lo: 1, hi: 5 };
    r.set(2, 9);
    r.try_set(3) catch { _ => println("failed") };
    println("{r.lo} {r.hi}");
    r.lo = 20;
    println("{r.look()}");
    show(fn() => { mut s = Range2 { lo: 1, hi: 5 }; s.set(7, 9); });
    show(fn() => { mut s = Range2 { lo: 1, hi: 5 }; s.try_set(8) catch {}; });
}"#
            ),
            (
                "not after drop",
                r#"
struct Open { left: Int, name: N, invariant left > 0, }
impl Drop for Open with Stdio { fn drop(mut self) -> () { self.left = 0; println("closed"); } }
fn main() -> () {
    val o = Open { left: 1, name: n("x") };
    println("open {o.left}");
    show(fn() => { _ = Open { left: 0, name: n("y") }; });
}"#
            ),
        ])
    );
}

#[test]
fn traits() {
    assert_snapshot!(
        "contracts_traits",
        all(&[
            (
                "the clauses of a trait, however the method is called",
                r#"
trait Queue<T> {
    fn len(self) -> Int;
    fn capacity(self) -> Int;
    contract fits(self) = self.len() <= self.capacity();
    fn push(mut self, own x: T) -> ()
        requires self.len() < self.capacity() else "full"
        ensures self.fits();
    fn twice(mut self, own x: T, own y: T) -> () requires self.len() == 0 { self.push(x); self.push(y); }
}
@derive(Debug)
struct Ring { xs: List<Int>, max: Int, invariant xs.len() < 5, }
impl Queue<Int> for Ring {
    fn len(self) -> Int => self.xs.len();
    fn capacity(self) -> Int => self.max;
    fn push(mut self, own item: Int) -> () ensures self.xs.contains(old(item)) {
        if item > 0 { self.xs.push(item); }
        if item > 10 { self.xs.push(item); self.xs.push(item); }
    }
}
fn any<Q: Queue<Int>>(mut q: Q, x: Int) -> () { q.push(x); }
fn ring(max: Int) -> Ring => Ring { xs: [], max };
fn main() -> () {
    mut r = ring(1);
    r.push(1);
    println("{r.xs}");
    show(fn() => { mut q = ring(0); q.push(1); });
    show(fn() => { mut q = ring(0); any(&q, 1); });
    show(fn() => { mut q: Queue<Int> = ring(0); q.push(1); });
    show(fn() => { mut q = ring(1); q.push(-1); });
    show(fn() => { mut q = ring(1); q.push(11); });
    show(fn() => { mut q = ring(9); q.push(12); q.push(13); });
    show(fn() => { mut q = ring(1); q.twice(1, 2); });
    show(fn() => { mut q = ring(1); q.push(1); q.twice(1, 2); });
}"#
            ),
            (
                "a capability",
                r#"
capability trait Users {
    fn find(self, id: Int) -> Str requires positive(id) ensures !result.is_empty();
}
struct Fake {}
impl Users for Fake { fn find(self, id: Int) -> Str => if id == 1 { "ann" } else { "" }; }
fn greet(id: Int) -> Str with Users => Users.find(id);
fn main() -> () {
    using Users = Fake {} {
        println(greet(1));
        show(fn() => { _ = greet(0); });
        show(fn() => { _ = greet(2); });
    }
}"#
            ),
        ])
    );
}

#[test]
fn tasks_and_constants() {
    assert_snapshot!(
        "contracts_tasks",
        all(&[
            (
                "in a task",
                r#"
fn work(k: Int) -> Int requires positive(k) => k;
fn main() -> () {
    scope {
        defer println("leaves");
        spawn { val x = n("task"); sleep(1h); };
        spawn work(0);
    }
    println("never");
}"#
            ),
            (
                "during compilation",
                r#"
struct Even { n: Int, invariant n % 2 == 0, }
fn half(k: Int) -> Int requires k > 1 ensures result * 2 == k => k / 2;
val H = half(8);
val E = Even { n: 4 };
fn main() -> () { println("{H} {E.n}"); }"#
            ),
        ])
    );
    let wrong = r#"
fn half(k: Int) -> Int requires k > 1 ensures result * 2 == k => k / 2;
struct Even { n: Int, invariant n % 2 == 0, }
val A = half(0);
val B = half(7);
val C = Even { n: 3 };
fn main() -> () { println("{A} {B} {C.n}"); }
"#;
    assert_snapshot!("contracts_constants", run_with(wrong, Contracts::All));
}

#[test]
fn modes() {
    let program = r#"
export fn api(n: Int) -> Int requires n > 0 ensures result == 1 => n;
fn inside(n: Int) -> Int requires n > 0 => n;
export trait Shape { fn area(self, k: Int) -> Int requires k > 0; }
trait Small { fn size(self, k: Int) -> Int requires k > 0; }
struct Sq { side: Int, invariant side > 0, }
impl Shape for Sq { fn area(self, k: Int) -> Int => k; }
impl Small for Sq { fn size(self, k: Int) -> Int => k; }
fn main() -> () {
    show(fn() => { _ = api(0); });
    show(fn() => { _ = api(2); });
    show(fn() => { _ = inside(0); });
    show(fn() => { _ = Sq { side: 1 }.area(0); });
    show(fn() => { _ = Sq { side: 1 }.size(0); });
    show(fn() => { _ = Sq { side: 0 }; });
    println("{positive(0)}");
}"#;
    let mut out = String::new();
    for (name, mode) in [
        ("all", Contracts::All),
        ("export", Contracts::Pub),
        ("none", Contracts::None),
    ] {
        out.push_str(&all_in(mode, &[(name, program)]));
    }
    assert_snapshot!("contracts_modes", out);
}
