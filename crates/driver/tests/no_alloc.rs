//! `@no_alloc` (`E0312`): what the compiler refuses, and that the programs it
//! accepts run.

use base::assert_snapshot;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Package(PathBuf);

impl Drop for Package {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const MANIFEST: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n\
                        [interop]\nc = true\n";

impl Package {
    fn new(name: &str, main: &str) -> Package {
        let id = std::process::id();
        let dir = std::env::temp_dir().join(format!("tsootr-no-alloc-{name}-{id}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let p = Package(dir.canonicalize().unwrap());
        p.write("tsootr.toml", MANIFEST);
        p.write("src/main.tsr", main);
        p
    }

    fn write(&self, path: impl AsRef<Path>, text: &str) {
        std::fs::write(self.0.join(path), text).unwrap();
    }

    /// The exit code, and what the compiler and the program write.
    fn tsootr(&self, args: &[&str]) -> String {
        let mut c = Command::new(env!("CARGO_BIN_EXE_tsootr"));
        let out = c.args(args).current_dir(&self.0).output().unwrap();
        let text = String::from_utf8([out.stdout, out.stderr].concat()).unwrap();
        let code = out.status.code().unwrap();
        format!("== {args:?}: {code}\n{text}").replace(&format!("{}/", self.0.display()), "")
    }
}

/// Every way to reach an allocation, or a call that isn't known.
#[test]
fn refused() {
    let p = Package::new("refused", BAD);
    let shown = p.tsootr(&["build"]);
    assert_eq!(
        shown.replacen("[\"build\"]", "", 1),
        p.tsootr(&["run"]).replacen("[\"run\"]", "", 1)
    );
    // The memory that the check needs for itself doesn't count.
    assert_eq!(
        shown.replacen("[\"build\"]", "", 1),
        p.tsootr(&["run", "--sys-check"])
            .replacen("[\"run\", \"--sys-check\"]", "", 1)
    );
    assert_snapshot!("no_alloc_refused", shown);
}

/// The attribute where it doesn't belong.
#[test]
fn wrong_places() {
    let p = Package::new("places", WRONG);
    assert_snapshot!("no_alloc_wrong_places", p.tsootr(&["check"]));
}

/// What doesn't count, in a program and in tests.
#[test]
fn accepted() {
    let p = Package::new("accepted", GOOD);
    let mut shown = p.tsootr(&["run"]);
    p.write("src/a_test.tsr", TESTS);
    // Without the times.
    for l in p.tsootr(&["test"]).lines() {
        let l = match l.strip_suffix(" ms").and_then(|l| l.rsplit_once("  ")) {
            Some((l, _)) => l.trim_end(),
            None => l.split(" (").next().unwrap(),
        };
        shown.push_str(&format!("{l}\n"));
    }
    assert_snapshot!("no_alloc_accepted", shown);
}

const BAD: &str = r##"
struct Ring { slots: [Int; 4], first: Int, used: Int }

/// Fine: indexes and additions can panic.
@no_alloc
fn next_slot(mut ring: Ring) -> Option<Int> {
    if ring.used == ring.slots.len() { return none; }
    val at = (ring.first + ring.used) % ring.slots.len();
    ring.used += 1;
    ring.slots[at] = at;
    some(at)
}

@no_alloc
fn half(n: Int) -> Int
    requires n % 2 == 0
{ n / 2 }

fn describe(n: Int) -> Str => "slot {n}";
fn deeper(n: Int) -> Int => describe(n).len();

@no_alloc
fn text(n: Int) -> Int => deeper(n);

@no_alloc
fn two(mut all: List<Int>) -> () {
    all.push(1);
    val b = [all.len(), 2, 3].iter().map(fn(x) => x + 1).sum();
    val c = SinglePtr.new(b);
    _ = c;
}

@no_alloc
fn stops(n: Int) -> () { if n < 0 { panic("negative"); } }
@no_alloc
fn stops_with(n: Int) -> () { if n < 0 { panic("negative: {n}"); } }
@no_alloc
fn asserts(n: Int) -> () { assert(n > 0, "not positive"); assert(n > 0); }

@no_alloc
fn gives_back(own s: List<Int>, t: Str) -> Str { _ = s.len(); t.copy() }

@no_alloc
fn applied(f: fn(Int) -> Int) -> Int => f(2);
@no_alloc
fn with_own(n: Int) -> Int => applied(fn(x) => describe(x).len() + n);

trait Shape {
    @no_alloc
    fn area(self) -> Int;
    fn name(self) -> Str;
    fn sides(self) -> Int;
}
struct Square { side: Int }
struct Poly { sides: List<Int> }
impl Shape for Square { fn area(self) -> Int => self.side * self.side; fn name(self) -> Str => "s{self.side}"; fn sides(self) -> Int => 4; }
impl Shape for Poly { fn area(self) -> Int => self.sides.copy().len(); fn name(self) -> Str => "p"; fn sides(self) -> Int => 5; }

@no_alloc
fn total(s: Shape) -> Int => s.area();
@no_alloc
fn sides(s: Shape) -> Int => s.sides();
@no_alloc
fn lends(q: Square) -> Int => total(q);

@no_alloc
fn first<T: Show>(x: T) -> Int => "{x}".len();
@no_alloc
fn prints() -> () with Stdio { println("fixed"); }
@no_alloc
fn off(n: Int) -> Int { if false { describe(n).len() } else { n } }
@no_alloc
fn off_comptime(n: Int) -> Int { if comptime false { describe(n).len() } else { n } }

@extern(c, "abs")
fn abs_c(n: Int32) -> Int32;
@no_alloc
fn calls_c(n: Int32) -> Int32 {
    // Safety: it only reads its argument.
    abs_c(n)
}

@no_alloc
fn unused(n: Int) -> Str => "{n}";

capability trait Store {
    @no_alloc
    fn size(self) -> Int;
    fn room(self) -> Int;
}
struct Two {}
impl Store for Two { fn size(self) -> Int => 2; fn room(self) -> Int => 3; }
@no_alloc
fn size() -> Int with Store => Store.size();
@no_alloc
fn room() -> Int with Store => Store.room();

fn main() -> () {
    mut r = Ring { slots: [0; 4], first: 0, used: 0 };
    println("{next_slot(&r)} {half(4)} {text(1)}");
    mut l = [1]; two(&l);
    stops(1); stops_with(1); asserts(1);
    println(gives_back([1], "x"));
    println("{with_own(1)} {total(Square { side: 2 })} {sides(Poly { sides: [1] })} {lends(Square { side: 3 })}");
    println("{first(1)} {first(true)} {off(1)} {off_comptime(1)} {calls_c(3)}");
    println(Square { side: 1 }.name());
    prints();
    println("{using Store = Two {} { size() + room() }}");
}
"##;

const GOOD: &str = r##"
struct Ring { slots: [Int; 4], first: Int, used: Int }

/// Fine: indexes and additions can panic.
@no_alloc
fn next_slot(mut ring: Ring) -> Option<Int> {
    if ring.used == ring.slots.len() { return none; }
    val at = (ring.first + ring.used) % ring.slots.len();
    ring.used += 1;
    ring.slots[at] = at;
    some(at)
}

@no_alloc
fn half(n: Int) -> Int
    requires n % 2 == 0
{ n / 2 }

fn describe(n: Int) -> Str => "slot {n}";
fn deeper(n: Int) -> Int => describe(n).len();

fn text(n: Int) -> Int => deeper(n);

fn two(mut all: List<Int>) -> () {
    all.push(1);
    val b = [all.len(), 2, 3].iter().map(fn(x) => x + 1).sum();
    val c = SinglePtr.new(b);
    _ = c;
}

@no_alloc
fn stops(n: Int) -> () { if n < 0 { panic("negative"); } }
fn stops_with(n: Int) -> () { if n < 0 { panic("negative: {n}"); } }
@no_alloc
fn asserts(n: Int) -> () { assert(n > 0, "not positive"); assert(n > 0); }

@no_alloc
fn gives_back(own s: List<Int>, t: Str) -> Str { _ = s.len(); t.copy() }

@no_alloc
fn applied(f: fn(Int) -> Int) -> Int => f(2);
fn with_own(n: Int) -> Int => applied(fn(x) => describe(x).len() + n);

trait Shape {
    @no_alloc
    fn area(self) -> Int;
    fn name(self) -> Str;
    fn sides(self) -> Int;
}
struct Square { side: Int }
struct Poly { sides: List<Int> }
impl Shape for Square { fn area(self) -> Int => self.side * self.side; fn name(self) -> Str => "s{self.side}"; fn sides(self) -> Int => 4; }
impl Shape for Poly { fn area(self) -> Int => self.sides.len(); fn name(self) -> Str => "p"; fn sides(self) -> Int => 5; }

@no_alloc
fn total(s: Shape) -> Int => s.area();
fn sides(s: Shape) -> Int => s.sides();
@no_alloc
fn lends(q: Square) -> Int => total(q);

fn first<T: Show>(x: T) -> Int => "{x}".len();
fn prints() -> () with Stdio { println("fixed"); }
fn off(n: Int) -> Int { if false { describe(n).len() } else { n } }
@no_alloc
fn off_comptime(n: Int) -> Int { if comptime false { describe(n).len() } else { n } }

@extern(c, "abs")
fn abs_c(n: Int32) -> Int32;
fn calls_c(n: Int32) -> Int32 {
    // Safety: it only reads its argument.
    abs_c(n)
}

fn unused(n: Int) -> Str => "{n}";

capability trait Store {
    @no_alloc
    fn size(self) -> Int;
    fn room(self) -> Int;
}
struct Two {}
impl Store for Two { fn size(self) -> Int => 2; fn room(self) -> Int => 3; }
@no_alloc
fn size() -> Int with Store => Store.size();

fn main() -> () {
    mut r = Ring { slots: [0; 4], first: 0, used: 0 };
    println("{next_slot(&r)} {half(4)} {text(1)}");
    mut l = [1]; two(&l);
    stops(1); stops_with(1); asserts(1);
    println(gives_back([1], "x"));
    println("{with_own(1)} {total(Square { side: 2 })} {sides(Poly { sides: [1] })} {lends(Square { side: 3 })}");
    println("{first(1)} {first(true)} {off(1)} {off_comptime(1)} {calls_c(3)}");
    println(Square { side: 1 }.name());
    prints();
    println("{using Store = Two {} { size() }}");
}
"##;

const WRONG: &str = r##"
trait Named { @no_alloc fn name(self) -> Int; }
@no_alloc
@extern(c, "labs")
fn labs(n: Int) -> Int;
@no_alloc
comptime fn table() -> Int => 1;
@no_alloc(true)
fn value() -> Int => 1;
@no_alloc
struct S {}
@no_aloc
fn wrong_name() -> Int => 1;
@{ no_alloc, must_use }
fn both() -> Str => "{value()}";
@no_alloc
fn main() -> () { _ = (both(), table()); }
"##;

const TESTS: &str = r##"
test "fine" { assert(half(4) == 2); }
test "a contract shows its values" { _ = half(3); }

@no_alloc
fn makes(n: Int) -> Int => "{n}".len();

test "not compiled" { assert(makes(3) == 1); }
"##;
