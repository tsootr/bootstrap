//! The owned form of small programs: every copy, move and drop.

mod common;

use base::assert_snapshot;

fn owned(source: &str) -> String {
    let (found, text) = common::own(source);
    assert!(found.is_empty(), "{}", found.join("\n"));
    text
}

macro_rules! snapshots {
    ($($name:ident, $file:literal, $source:literal;)*) => {$(
        #[test]
        fn $name() {
            assert_snapshot!($file, owned($source));
        }
    )*};
}

snapshots! {
    moves, "own_moves", r#"
fn last_use() -> () { val f = file("a"); log(f.name); keep(f); }
fn again(own s: Str) -> Str { save(s.copy()); s }
fn plain(n: Int) -> Int { val m = n; m + n }
fn new_value(own f: File) -> () { keep(f); f = file("b"); look(f); }
fn in_loop() -> () { mut f = file("a"); for i in 0..3 { keep(f); f = file("b"); } }
"#;
    contracts, "own_contracts", r#"
contract ok_name(f: File) = f.name != "" else "no name";
fn swap(own f: File, mut g: File, n: Int) -> File fails Utf8Error
    requires ok_name(f), n > 0 else "{n}"
    ensures result.name == old(g.name.copy())
{ f }
struct Two { a: Int, b: Int, invariant a < b, }
impl Two { fn next(mut self) -> () { self.b += 1; } }
trait Shape { fn area(self) -> Int ensures result >= 0; }
fn two() -> Two => Two { a: 1, b: 2 };
"#;
    branches, "own_branches", r#"
fn one_way(c: Bool) -> () { val f = file("a"); if c { keep(f); } log("end"); }
fn both_ways(c: Bool) -> () { val f = file("a"); if c { keep(f); } else { keep(f); } }
fn late(c: Bool) -> Int { val f: File; if c { f = file("a"); } else { f = file("b"); } f.name.len() }
fn maybe_replaced(c: Bool) -> () { mut f = file("a"); if c { keep(f); } f = file("b"); }
fn early(c: Bool) -> Int { val f = file("a"); if c { return 1; } keep(f); 2 }
"#;
    parts, "own_parts", r#"
fn one(own p: Pair) -> Int { keep(p.left); p.n }
fn two(own p: Pair) -> () { keep(p.right); log(p.left.name); }
fn refill(own p: Pair) -> Pair { keep(p.left); p.left = file("new"); p }
fn sometimes(own p: Pair, c: Bool) -> () { if c { keep(p.left); } log("end"); }
fn tuple(own t: (File, File)) -> File { t.1 }
"#;
    matches, "own_matches", r#"
variant Node { Leaf(f: File), Two(a: File, b: File), Empty }
fn takes(own n: Node) -> File { match n { .Leaf(f) => f, .Two(_, b) => b, .Empty => file("e") } }
fn borrows(n: Node) -> Int { match n { .Leaf(f) => f.name.len(), .Two(a, b) => { log(a.name); b.name.len() }, .Empty => 0 } }
fn then_used(own n: Node) -> Node { match n { .Leaf(f) => log(f.name), _ => {} } n }
fn guard_borrows(own o: Option<File>) -> () { match o { some(f) if look(f) => keep(f), some(_) | none => {} } }
fn guard_then_mut(own n: Node) -> () { match n { .Leaf(mut f) if look(f) => { f.name = "b"; }, .Leaf(f) => keep(f), _ => {} } }
fn destructured(own p: (File, File)) -> () { val (a, b) = p; log(a.name); keep(b); }
"#;
    drops, "own_drops", r#"
fn order() -> () { val a = guarded(); val b = guarded(); defer log("deferred"); log(a.name); }
fn temporary() -> () { guarded(); log(guarded().name); }
fn replaced() -> () { mut g = guarded(); g = guarded(); }
fn arguments() -> Int fails Low { val p = (guarded(), try low()); p.1 }
fn moved_before_panic() -> () { val f = file("a"); val g = file("b"); keep(f); log("x"); keep(g); }
"#;
    ways_out, "own_ways_out", r#"
fn fails_early() -> File fails Low { val a = file("a"); val n = try low(); a }
fn breaks(names: List<Str>) -> () { for n in names { val f = file(n); if look(f) { break; } keep(f); } }
fn takes_apart(own names: List<Str>) -> () { for n in own names { if n == "" { break; } save(n); } }
fn deferred(c: Bool) -> () { val f = file("a"); defer { if c { log(f.name); } } log("work"); }
fn handled() -> File { val f = open("a") catch { _ => file("b") }; f }
"#;
    lent, "own_lent", r#"
struct Slot { item: Option<File>, n: Int }
fn take(mut s: Slot) -> Option<File> { val old = s.item; s.item = none; old }
fn change(mut f: File) -> () { f.name = "new"; }
fn each(mut fs: List<File>) -> () { for mut f in fs { f.name = "n"; } }
fn through(mut o: Option<File>) -> () { match &o { some(mut f) => { f.name = "n"; }, none => {} } }
"#;
    kept, "own_kept", r#"
struct Temp { path: Str }
impl Drop for Temp with Stdio { fn drop(mut self) -> () { println(self.path); } }
fn create(path: Str) -> Temp with Stdio => Temp { path: path.copy() };
fn destroys(own t: Temp) -> () {}
"#;
    closures, "own_closures", r#"
fn run(f: fn() -> Int) -> Int => f();
fn stays(own f: fn() -> Int) -> fn() -> Int => f;
fn borrows() -> Int { val f = file("a"); val n = run(fn() => f.name.len()); keep(f); n }
fn owns() -> fn() -> Int { val f = file("a"); stays(fn() => f.name.len()) }
fn changes() -> Int { mut n = 0; run(fn() => { n += 1; n }) + n }
fn wrapped(own o: Option<File>) -> Option<Bool> => o.map(look);
"#;
    // When the guard panics, `using` has to end as well.
    provided, "own_provided", r#"
struct Box { n: Int, guard: Guard }
impl Box { fn with(own self, n: Int) -> Box { self.n = n; self } }
capability trait Door { fn open(self) -> Int; }
struct Quiet { name: Str }
impl Door for Quiet { fn open(self) -> Int => 1; }
fn fails_inside() -> () fails Low {
    using Door = Quiet { name: "q" } {
        val b = Box { n: 1, guard: guarded() }.with(try low());
        log("{b.n}");
    }
}
"#;
}
