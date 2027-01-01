//! Traits, generics, methods of traits, operators, failures and closures
//! (step 2.6 of the development plan).

use base::assert_snapshot;
use base::folders;
use base::source::SourceMap;
use db::Db;
use resolve::{Modules, PackageDiagnostics, Pkg, loader};
use std::path::PathBuf;
use types::{CheckDiagnostics, CheckFile, display};

fn std_dir() -> PathBuf {
    folders::std()
}

fn temp_dir(name: &str, files: &[(&str, &str)]) -> PathBuf {
    // Tests run in parallel: each call gets its own directory.
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("tsootr-traits-{name}-{}-{n}", std::process::id()));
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
    // Bounds that say what an associated type is.
    r#"fn sum<I: Iterator<Item = Int>>(own it: I) -> Int => it.fold(0, fn(a, x) => a + x);
fn bad<I: Iterator>(own it: I) -> Int => sum(it);
fn other<I: Iterator<Item = Str>>(own it: I) -> Int { mut n = 0; for x in own it { n += x; } n }
fn wrong<I: Iterator<Itm = Int>>(own it: I) -> () {}
fn plain(xs: List<Item = Int>) -> () {}
fn boxed(xs: Iterator<Item = Int>) -> () {}
trait Ints: Iterator<Item = Int> {}
fn main() -> () {
    println(sum(["a"].iter()));
    println([1].iter().chain(["a"].iter()).collect());
}
"#,
    // Bounds of generic functions.
    r#"struct Money { cents: Int }

fn biggest<T: Ord>(a: T, b: T) -> T {
    if a.cmp(b) == .Greater { a } else { b }
}

fn main() -> () {
    val x = biggest(1, 2);
    val m = biggest(Money { cents: 1 }, Money { cents: 2 });
}
"#,
    // Methods of traits: in scope, through bounds, ambiguity, paths.
    r#"trait Area {
    fn area(self) -> Float;
}

trait Size {
    fn area(self) -> Float;
}

struct Square { side: Float }

impl Area for Square {
    fn area(self) -> Float => self.side * self.side;
}

impl Size for Square {
    fn area(self) -> Float => self.side;
}

struct Circle { r: Float }

impl Area for Circle {
    fn area(self) -> Float => 3.14 * self.r * self.r;
}

fn total<T: Area>(xs: List<T>) -> Float {
    xs.fold(0.0, fn(acc, x) => acc + x.area())
}

fn main() -> () {
    val c = Circle { r: 1.0 }.area();
    val s = Square { side: 2.0 }.area();
    val a = Area.area(Square { side: 2.0 });
    val t = total([Circle { r: 1.0 }]);
    val n = c.nothing();
}
"#,
    // Implementations: completeness, extra members, overlap, reserved names.
    r#"trait Shape {
    fn area(self) -> Float;
    fn name(self) -> Str => "shape";
}

struct Dot {}

impl Shape for Dot {
    fn perimeter(self) -> Float => 0.0;
}

impl Shape for Dot {
    fn area(self) -> Float => 0.0;
}

@derive(Eq)
struct Point { x: Int }

impl Eq for Point {
    fn eq(self, other: Self) -> Bool => true;
}

impl Point {
    fn copy(self) -> Point => Point { x: self.x };
}
"#,
    // Traits as types: conversion and methods that can't be called.
    r#"trait Shape {
    fn area(self) -> Float;
    fn merge(self, other: Self) -> Self;
}

struct Dot {}

impl Shape for Dot {
    fn area(self) -> Float => 0.0;
    fn merge(self, other: Self) -> Self => self;
}

fn show(s: Shape) -> Float {
    val m = s.merge(s);
    s.area()
}

fn main() -> () {
    val a = show(Dot {});
    val b = show(1);
}
"#,
    // `mut` parameters of a trait type: the variable has that type already.
    r#"trait Shape { fn grow(mut self) -> (); }
trait Other {}
struct Dot(Int);
impl Shape for Dot { fn grow(mut self) -> () { self.0 += 1; } }
impl Other for Dot {}

fn grow(mut s: Shape) -> () { s.grow(); }
fn pass_on(mut s: Shape) -> () { grow(&s); }

fn main() -> () {
    mut a: Shape = Dot(1);
    grow(&a);
    mut b: SinglePtr<Shape> = SinglePtr.new(Dot(1));
    grow(&b);
    mut c = Dot(1);
    grow(&c);
    mut d = 1;
    grow(&d);
    mut e: Other = Dot(1);
    grow(&e);
    mut f = SinglePtr.new(Dot(1));
    grow(&f);
    val g: fn(mut Shape) -> () = grow;
    g(&c);
}
"#,
    // The argument of a `mut` parameter is never converted.
    r#"@derive(Error, Debug) variant Bad { @{ msg: "oops" } Oops }
fn opt(mut o: Option<Int>) -> () { o = none; }
fn swap(mut f: fn() -> Int fails Bad) -> () { f = fn() => { fail Bad.Oops; }; }
fn num(mut n: Int) -> () { n += 1; }

fn right() -> () {
    mut a: Option<Int> = 3;
    opt(&a);
    mut b = none;
    opt(&b);
    mut c: fn() -> Int fails Bad = fn() => 1;
    swap(&c);
    mut d = SinglePtr.new(1);
    num(&d);
}

fn wrong() -> () {
    mut a = 3;
    opt(&a);
    mut b: fn() -> Int = fn() => 1;
    swap(&b);
    mut c: Str = "a";
    num(&c);
}
"#,
    // The associated types of a trait type.
    r#"fn next(mut it: Iterator<Item = Int>) -> Option<Int> => it.next();
fn sum(own it: Iterator<Item = Int>) -> Int { mut n = 0; for x in it { n += x; } n }
fn first<I: Iterator>(own it: I) -> Option<I.Item> { mut i = it; i.next() }
trait Convert { type In; type Out; fn go(self, x: Self.In) -> Self.Out; }
struct Len {}
impl Convert for Len { type In = Str; type Out = Int; fn go(self, x: Str) -> Int => x.len(); }

fn right() -> () {
    mut a: Iterator<Item = Int> = [1].iter();
    val b: Option<Int> = next(&a);
    val c: Option<Int> = first(a);
    val d: Convert<Out = Int, In = Str> = Len {};
    val e: Int = d.go("a");
    val f: Convert<In = Str> = d;
    val g: Iterator = ["a"].iter();
}

fn wrong() -> () {
    val a = sum(["a"].iter());
    mut b: Iterator = [1].iter();
    val c: Str = b.next();
    for x in b {}
    val d: Option<Str> = Iterator.next(&b);
    val e = sum(b);
    val f: Iterator = [1].iter();
    val g: Option<Str> = first(f);
    val h: Iterator<Itm = Int> = [1].iter();
}
"#,
    // `Self` in the methods called on a trait type, also named by the trait.
    r#"trait T: Copy {
    fn many(self) -> List<Self>;
    fn pair(self) -> (Self, Int);
    fn next(self) -> Option<Self>;
    fn eat(self, o: Self) -> Int;
    fn with<U>(self, x: U) -> Int;
    fn len(self) -> List<Int>;
}

fn right(d: T) -> () {
    val a: T = d.copy();
    val b: Option<T> = d.next();
    val c: Option<T> = T.next(d);
    val e: List<Int> = T.len(d);
}

fn generic<U: T>(d: U, e: U) -> Int => T.eat(d, e) + T.with(d, 1) + d.many().len();

fn wrong(d: T, e: T) -> () {
    val a = d.many();
    val b = d.pair();
    val c = T.many(d);
    val f = T.eat(d, e);
    val g = T.with(d, 1);
}
"#,
    // A trait type in generic code, which may call every method of a bound.
    r#"trait Num: Eq { fn n(self) -> Int; }
trait Make { fn make() -> Self; }
trait With { fn with<U>(self, x: U) -> Int; }
trait Fine: Show { fn n(self) -> Int; fn add(self, o: Self) -> Int => self.n() + o.n(); }
struct Pair<T: Eq> { a: T }
fn same<T: Eq>(a: T, b: T) -> Bool => a == b;
fn num<T: Num>(a: T) -> Int => a.n();
fn make<T: Make>(a: T) -> T => T.make();
fn use_with<T: With>(a: T) -> Int => a.with(1);
fn fine<T: Fine>(a: T) -> Int => a.add(a);
fn eq(a: Eq) -> () {}

fn right(d: Num, f: Fine) -> () {
    eq(d);
    val a = d.n() + Num.n(d) + fine(f);
    val b = "{f}";
}

fn wrong(d: Num, m: Make, w: With) -> () {
    val a = d == d;
    val b = same(d, d);
    val c = num(d);
    val e = make(m);
    val g = use_with(w);
    val h: Map<Num, Int> = Map.new();
    val i: Make = Make.make();
}

fn lists(xs: List<Num>, d: Num) -> () {
    val a = xs == xs;
    val b = xs.contains(d);
}
"#,
    // Wrappers read as a trait type or an `Option`.
    r#"trait Shape { fn area(self) -> Int; }
struct Sq {}
struct Un {}
impl Shape for Sq { fn area(self) -> Int => 1; }
fn area(s: Shape) -> () {}
fn taken(own s: Shape) -> () {}
fn changed(mut s: Shape) -> () {}
fn opt(s: Option<Int>) -> () {}
fn items(it: Iterator<Item = Int>) -> () {}

fn right() -> () {
    area(SinglePtr.new(Sq {}));
    area(SharedPtr.new(SinglePtr.new(Sq {})));
    opt(SyncSharedPtr.new(1));
    items(SinglePtr.new([1].iter()));
}

fn wrong() -> () {
    taken(SinglePtr.new(Sq {}));
    mut c = SinglePtr.new(Sq {});
    changed(&c);
    area(SinglePtr.new(Un {}));
    opt(SinglePtr.new("a"));
    items(SinglePtr.new(["a"].iter()));
}
"#,
    // A trait type is a type of its own: what converts to it, and what doesn't.
    r#"trait Named { fn name(self) -> Str; }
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
fn grow(mut l: List<Shape>) -> () {}
fn texts(q: Queue<Str>) -> () {}
fn sq() -> Sq => Sq(1);
struct No {}

fn right() -> () {
    val l: List<Shape> = [Sq(1), Re(2, 3)];
    val a = maybe(Sq(4)) + maybe(some(Sq(4))) + maybe(none);
    val b = make(fn() => Sq(5));
    val c = name(pick(0));
    val both: Shape + Other = Sq(6);
    val d = area(both);
    val boxed: SinglePtr<Shape> = SinglePtr.new(Sq(7));
    val e = area(boxed);
}

fn wrong() -> () {
    val a = area(No {});
    val b: No = pick(0);
    mut c = [Sq(3)];
    grow(&c);
    val d = maybe(No {});
    pick(0).nosuch();
    val e: Queue<Int> = Sq(8);
    texts(e);
    val f: Other = Sq(1);
    val g = area(f);
    val h = make(sq);
}
"#,
    // Where the name of a trait is a type, and where it is the trait.
    r#"trait Shape { fn area(self) -> Int; fn made() -> Int => 1; }
trait Named { fn name(self) -> Str; }
struct Sq(Int);
struct Dot {}
impl Shape for Sq { fn area(self) -> Int => self.0; }
impl Named for Sq { fn name(self) -> Str => "sq"; }
impl Shape for Dot { fn area(self) -> Int => 0; }
type AnyShape = Shape;
type Both = Shape + Named;
struct Holder { one: Shape, many: List<Shape>, maybe: Option<Shape + Named> }
fn typed(x: Shape + Named) -> Str => "{x.name()} {x.area()}";
fn bound<T: Shape + Named>(x: T) -> Str => "{x.name()} {x.area()}";
fn each(f: fn(Shape) -> Int, own g: fn() -> Shape + Named) -> Int => f(g());

fn right() -> () {
    val h = Holder { one: Dot {}, many: [Dot {}, Sq(1)], maybe: Sq(2) };
    mut l = List<Shape>.new();
    l.push(Dot {});
    l.push(Sq(1));
    val a: AnyShape = Sq(3);
    val b: Both = Sq(4);
    val c = typed(b) + bound(b) + typed(Sq(5));
    val d = each(fn(s: Shape) => s.area(), fn() => Sq(6));
}

fn wrong() -> () {
    val mixed = [Sq(1), Dot {}];
    val a = typed(Dot {});
    val b: Shape + Int = Sq(1);
    val c: Iterator.Item = 1;
}

fn larger(a: Ord, b: Ord) -> Bool => a > b;
"#,
    // A trait can't be the type of an `impl`.
    r#"trait Shape { fn area(self) -> Int; }
trait Named { fn name(self) -> Str; }
trait Sized { fn size(self) -> Int; }
type AnyShape = Shape;
impl Named for Shape { fn name(self) -> Str => "shape"; }
impl Named for AnyShape { fn name(self) -> Str => "shape"; }
impl Shape { fn twice(self) -> Int => self.area() * 2; }
impl<T: Shape> Sized for T { fn size(self) -> Int => self.area(); }
impl Shape + Named for Int {}
"#,
    // Names declared twice.
    r#"struct Pt { x: Int, y: Int, x: Str }
variant Kind { One, Two(at: Int, at: Str), One(Int) }
struct P { size: Int }
impl P {
    fn a(self) -> Int => 1;
    fn a(self, n: Int) -> Int => n;
    val K: Int = 1;
    val K: Str = "a";
    fn K() -> Int => 1;
}
impl P { fn b(self) -> Int => 1; fn a() -> Int => 3; }
impl Kind { fn Two() -> Int => 1; }
trait T { type I; val I: Int; fn f(self) -> Int; fn f(self) -> Int => 1; fn f(self) -> Str; }
trait U { type J; val L: Int; fn g(self) -> Int; }
impl U for P {
    type J = Int;
    type J = Str;
    val L: Int = 1;
    val L: Int = 2;
    fn g(self) -> Int => 1;
    fn g(self) -> Int => 2;
}
struct Id<T> { of: T }
impl Id<Int> { fn show_it(self) -> Int => 1; }
impl Id<Str> { fn show_it(self) -> Int => 2; }
impl<T> Id<T> { fn show_it(self) -> Int => 3; }

// Each of these names has one meaning.
trait V { fn size(self) -> Int; fn b(self) -> Int; }
impl V for P { fn size(self) -> Int => self.size; fn b(self) -> Int => 2; }
impl P { fn size(self) -> Int => self.size; }
impl Kind { fn One(self) -> Int => 1; }
"#,
    // Lengths as type arguments.
    r#"struct Grid<T, comptime N: Int> { items: [T; N] }
fn size<comptime N: Int>() -> Int => N;
val W: Int = 2;
val WORD: Str = "a";
val INFERRED = true;
fn swapped(g: Grid<2, Int>) -> () {}
fn no_type(g: List<2>, h: List<W>) -> () {}
fn no_length<T>(g: Grid<Int, T>) -> () {}
fn large(g: Grid<Int, 99999999999999999999>) -> () {}
fn word(g: Grid<Int, WORD>, h: [Int; WORD]) -> () {}
fn inferred(g: Grid<Int, INFERRED>) -> () {}
fn param(comptime b: Bool, g: Grid<Int, b>) -> () {}
fn other(g: Grid<Int, 3>) -> Grid<Int, W> => g;
fn body() -> () {
    val a = size<Int>();
    val b = Grid<2, Int> { items: [1, 2] };
    val c: Grid<Int, 3> = Grid { items: [1, 2] };
}

// All of these are lengths.
fn written(g: Grid<Int, 2>) -> Grid<Int, W> => g;
fn hidden<comptime WORD: Int>(g: Grid<Int, WORD>) -> Int => WORD;
fn value(comptime n: Int, g: Grid<Int, n>) -> Int => n;
"#,
    // A trait implemented twice, with different type arguments.
    r#"trait Conv<T> { val D: Int; fn d() -> Int; fn to(self) -> T; fn n(self) -> Int; fn take(self, x: T) -> Int; }
struct P { x: Int }
impl Conv<Int> for P { val D: Int = 1; fn d() -> Int => 1; fn to(self) -> Int => 1; fn n(self) -> Int => 1; fn take(self, x: Int) -> Int => 1; }
impl Conv<Str> for P { val D: Int = 2; fn d() -> Int => 2; fn to(self) -> Str => "s"; fn n(self) -> Int => 2; fn take(self, x: Str) -> Int => 2; }
fn unclear(p: P) -> () {
    val a = P.D;
    val b = P.d();
    val c = p.n();
    val d = p.to();
    val e = Conv.n(p);
    val f = [1].map(fn(i) => P { x: i }.n());
}
fn bounds<T: Conv<Int> + Conv<Str>>(x: T) -> Int => x.n() + T.D;
fn wrong(p: P) -> () {
    val a = Conv<Int, Int>.n(p);
    val b = Conv<Bool>.n(p);
    val c = Conv<3>.n(p);
    val d = Conv<Nope>.n(p);
    val e = Conv<Int>.d();
}

// The types say which one is meant.
fn clear<T: Conv<Int> + Conv<Str>>(x: T, p: P) -> Int {
    val a: Str = p.to();
    val b = p.to();
    val c: Int = b;
    p.take(1) + p.take("a") + x.take(1) + x.take("a") + Conv<Int>.n(p) + Conv<Str>.n(x) + c
}
"#,
    // Type parameters declared twice.
    r#"fn f<T, U, T>(x: T, y: U) -> () {}
struct S<T, T> { x: T }
variant E<T, comptime T: Int> { A(T) }
type Al<T, T> = List<T>;
fn n<N>(comptime N: Int, x: N) -> Int => N;
struct Id<T> { of: T }
impl<T, T> Id<T> { fn one(self) -> Int => 1; }
impl<T> Id<T> { fn pair<U, T: Show>(self, x: T) -> Str => "{x}"; }
trait G<T> { fn g<T>(self, x: T) -> Int; }
struct Row<comptime N: Int> { of: [Int; N] }
impl<comptime N: Int> Row<N> { fn at(self, comptime N: Int) -> Int => N; }
fn outer() -> () { fn inner<T, T>(x: T) -> () {} }

// Each of these has its own names.
fn first<T: Show>(x: T) -> Str { fn second<T: Show>(y: T) -> Str => "{y}"; second(1) + second(x) }
impl<T> Id<T> { fn a<U>(self, x: U) -> Int => 1; fn b<U>(self, x: U) -> Int => 2; }
fn same<x>(x: Int) -> Int => x;
"#,
    // Default values belong in the trait.
    r#"trait Greet { fn greet(self, times: Int = 1) -> Int; fn part(self, from: Int) -> Int; }
struct P { x: Int }
impl Greet for P {
    fn greet(self, times: Int = 5) -> Int => times;
    fn part(self, from: Int = 0) -> Int => from;
}
struct Q { x: Int }
impl Greet for Q {
    fn greet(self, times: Int) -> Int => times;
    fn part(self, from: Int) -> Int => from;
}
impl Q { fn own(self, n: Int = 5) -> Int => n; }
fn calls(q: Q, g: Greet) -> Int => q.greet() + g.greet() + q.own();
"#,
    // Format specifiers.
    r#"struct P { x: Int }
impl Show for P { fn show(self) -> Str => "P"; }
fn unknown(n: Int, x: Float) -> () with Stdio {
    println("{n:zz} {n:} {n: } {n:+} {n:#x} {n:0} {n:<08} {n:>} {x:.} {n:??} {n:>8?} {n:99999} {x:.99999}");
}
fn wrong(n: Int, x: Float, b: Bool, s: Str, c: Char, p: P, o: Option<Float>) -> () with Stdio {
    println("{n:.2} {n:.2x} {5:.2} {x:x} {b:.2} {b:08} {b:x} {s:08} {s:e} {c:x} {p:.1}");
    println("{[1.5]:.1}");
}
fn generic<T: Show>(x: T) -> () with Stdio { println("{x:.2} {x:>8}"); }
@derive(Error, Debug)
variant E {
    @{ msg: "{at:.2} {0:zz} {part:>8.1}" } One(at: Int, part: Float),
    @{ msg: "{0:x}" } Two(Str),
}

// All of these are right.
fn right(n: Int, u: UInt8, x: Float, b: Bool, s: Str, c: Char, p: P) -> () with Stdio {
    println("{n:>8} {n:*^8} {n:?>8} {n::<8} {n:0>8} {n:8} {n:08} {n:x} {n:08X} {u:b} {n:o} {n:e} {n:?} {n:#?}");
    println("{x:.0} {x:8.2} {x:08.2} {x:>8.2e} {1.5:.1} {255:x} {-1:e}");
    println("{b:>8} {s:.2} {s:<8.2} {c:^3} {p:>8}");
}
"#,
    // An error is `Show` and `Debug`.
    r#"@derive(Error) @{ msg: "a" } struct Derived {}
struct ByHand {}
impl Show for ByHand { fn show(self) -> Str => "b"; }
impl Error for ByHand {}

@derive(Error) @{ msg: "wrong password" } struct Secret { password: Str }
impl Debug for Secret { fn debug(self) -> Str => "Secret"; }

@derive(Error, Debug) @{ msg: "{part}" } struct Failed<T> { part: T }
@derive(Show) variant OnlyShow { One }
@derive(Debug) struct OnlyDebug {}

@derive(Error, Debug)
variant Kept { @{ msg: "kept", source: cause } Other(cause: Error) }

fn any(e: Error) -> Str => "{e} {e:?}";
fn each<E: Error>(e: E) -> Str => "{e} {e:?}";

fn right(own k: Kept) -> () {
    val a = any(k) + each(k) + each(Failed { part: 1 }) + any(Secret { password: "p" });
}

fn wrong() -> () {
    val a = each(Failed { part: OnlyShow.One });
    val b = each(Failed { part: OnlyDebug {} });
}
"#,
    // Failures: `try`, unmarked calls, conversions, `fail .Case`.
    r#"variant ParseError { Empty, Bad(at: Int) }
variant IoError { Closed }
variant AppError { Parse(ParseError), Io(IoError) }

impl From<ParseError> for AppError {
    fn from(own e: ParseError) -> Self => .Parse(e);
}

fn parse(s: Str) -> Int fails ParseError {
    if s.is_empty() { fail .Empty; }
    fail .Missing;
}

fn read() -> Str fails IoError {
    fail .Closed
}

fn run() -> Int fails AppError {
    val n = try parse("1");
    val s = try read();
    parse("2")
}

fn quiet() -> Int {
    try parse("3")
}
"#,
    // `catch` in its three forms.
    r#"variant ParseError { Empty, Bad(at: Int) }
variant IoError { Closed }

fn parse(s: Str) -> Int fails ParseError {
    fail .Empty
}

fn both(s: Str) -> Int fails ParseError, IoError {
    fail .Closed
}

fn main() -> () {
    val a = parse("x") catch 0;
    val b = parse("x") catch e { 1 };
    val c = parse("x") catch {
        .Empty => 0,
        .Bad(at) => at,
    };
    val d = both("x") catch {
        .Empty => 0,
        .Closed => 1,
    };
    val e = both("x") catch {
        .Closed => 1,
    };
    // Alternatives: of one type, of two types, and two that miss a case.
    val f = parse("x") catch { .Empty | .Bad(_) => 0 };
    val g = both("x") catch { .Bad(_) | .Closed | .Empty => 0 };
    val h = both("x") catch { .Empty | .Closed => 0 };
    val i = both("x") catch { .Bad(at) | .Closed => 0, .Empty => 1 };
}
"#,
    // A method of an `impl` whose trait is unknown: one error, not two.
    r#"struct Door {}

impl Opens for Door {
    fn open(self) -> () {}
}

fn main() -> () {
    Door {}.open();
    Door {}.close();
}
"#,
    // Closures: inferred types, error polymorphism, `Result.of`, labels.
    r#"variant ParseError { Empty }

fn parse(s: Str) -> Int fails ParseError {
    fail .Empty
}

fn apply<E>(x: Str, f: fn(Str) -> Int fails E) -> Int fails E {
    try f(x)
}

fn main() -> () {
    val double = fn(x: Int) => x * 2;
    val n = double(4);
    val r = Result.of(fn() => parse("1"));
    val m = apply("x", fn(s) => s.len());
    val k = apply("x", fn(s) => try parse(s)) catch 0;
    val bad = apply("x", fn(s) => parse(s)) catch 0;
    outer: for x in [1, 2] {
        val g = fn() => if x == 1 { break outer; };
    }
}
"#,
    // Operators through traits.
    r#"struct Money { cents: Int }

impl Add for Money {
    fn add(self, other: Money) -> Money => Money { cents: self.cents + other.cents };
}

impl Eq for Money {
    fn eq(self, other: Money) -> Bool => self.cents == other.cents;
}

struct Point { x: Int }

fn main() -> () {
    val a = Money { cents: 1 } + Money { cents: 2 };
    val same = a == Money { cents: 3 };
    val p = Point { x: 1 } + Point { x: 2 };
    val q = Point { x: 1 } == Point { x: 2 };
}
"#,
    // Programs without errors: each feature used as intended.
    r#"struct Countdown { n: Int }

impl Iterator for Countdown {
    type Item = Int;

    fn next(mut self) -> Option<Int> {
        if self.n == 0 { return none; }
        self.n = self.n - 1;
        some(self.n)
    }
}

struct Grid { cells: List<Str> }

impl Index<Int> for Grid {
    type Output = Str;

    fn index(self, key: Int) -> Str => self.cells[key];
}

struct Money { cents: Int }

impl Neg for Money {
    fn neg(self) -> Money => Money { cents: -self.cents };
}

impl Show for Money {
    fn show(self) -> Str => "{self.cents} cents";
}

trait Greet {
    fn name(self) -> Str;
    fn greet(self) -> Str => "hello {self.name()}";
}

impl Greet for Money {
    fn name(self) -> Str => "money";
}

@derive(Error, Debug)
@{ msg: "low level" }
struct LowError {}

@derive(Error, Debug)
variant HighError {
    @{ msg: "low", source: cause } Low(cause: LowError),
}

fn low() -> Int fails LowError {
    fail LowError {}
}

fn high() -> Int fails HighError {
    try low()
}

capability trait Clock {
    fn now(self) -> Int;
}

fn stamp() -> Int with Clock {
    Clock.now()
}

fn main() -> () {
    mut total = 0;
    for i in Countdown { n: 3 } {
        total += i;
    }
    val g = Grid { cells: ["a", "b"] };
    val first: Str = g[0];
    val m = -Money { cents: 5 };
    val s = "{m}";
    val hi = m.greet();
    val n = high() catch 0;
}
"#,
    // What `@derive(Plain)` and `@derive(Show)` require.
    r#"@derive(Plain)
struct Name { id: Int, text: Str }

@derive(Plain)
variant Shape { Dot, Tag(Int, Str), Box { label: Str } }

struct Inner { n: Int }

@derive(Plain, Debug)
struct Outer(Int, Inner);

@derive(Plain)
struct Maybe { note: Option<Str> }

@derive(Plain)
struct Holder<T> { items: List<T> }

struct Hand { n: Int }

impl Plain for Hand {}

@derive(Show)
struct Money { cents: Int }

@derive(Show, Debug)
variant Event { Start, Stop(Int) }

@derive(Plain)
struct Pair<T> { a: T, b: T }

fn twice<T: Plain>(x: T) -> () {}

fn main() -> () {
    twice(Pair { a: "x", b: "y" });
    twice(some("x"));
}
"#,
    // What the other derives require of the fields.
    r#"struct U {}
trait Named { fn name(self) -> Str; }
@derive(Eq, Debug) struct A { id: Int, u: U }
@derive(Copy) struct B(Int, List<U>);
@derive(Eq, Ord, Hash) variant C { None, One(Int, U), Two { u: Option<U> } }
@derive(Ord) struct NoEq { n: Int }
@derive(Hash) struct Keyed<T> { n: T }
@derive(Default) struct D { u: U, v: U = U {} }
@derive(Default) variant NoDefault { One(Int), Two(Int) }
@derive(Eq) struct Dynamic { d: Eq }
@derive(Debug) struct Function { f: fn() -> Int }
@derive(Hash, Eq) struct Real { f: Float }
@derive(Debug) struct Items<I: Iterator> { all: List<I.Item>, it: I }
@derive(Error) @{ msg: "{a} {b:?} {c:#?} {d:>5} {a}" } struct Bad { a: U, b: U, c: U, d: U, e: U }
@derive(Error) @{ msg: "{a} {b:?}" } struct Param<T> { a: T, b: T }
@derive(Error) variant Worse {
    @{ msg: "one {0}" } One(Int),
    @{ msg: "two {1}", source: cause } Two(n: Int, why: U, cause: U),
}

@derive(Eq, Hash, Copy, Debug) struct Pair<T> { a: T, b: T }
@derive(Eq) struct Id<T> { n: Int, of: Option<T> }
fn same<T: Eq>(a: T, b: T) -> Bool => a == b;
fn open<T>(p: Pair<T>) -> Bool => p == p;

fn main() -> () {
    val p = Pair { a: U {}, b: U {} };
    val a = p == p;
    val b = same(p, p);
    val c: Map<Pair<U>, Int> = Map.new();
    val d = p.copy();
    val e = "{p:?}";
    val f: Id<U> = Id { n: 1, of: none };
    val g = f == f;
}
"#,
    r#"@derive(Eq, Ord, Hash, Debug, Copy, Default)
struct Node { value: Int, next: Option<SinglePtr<Node>> }
@derive(Eq, Debug, Copy)
variant Tree<T> { Leaf, Branch(T, List<Tree<T>>) }
@derive(Eq, Debug, Copy, Default)
struct Grid<T, comptime N: Int> { cells: [T; N], name: Str }
struct Opaque {}
@derive(Default)
struct Filled { o: Opaque = Opaque {}, n: Int }
@derive(Ord)
struct Version { n: Int }
impl Eq for Version { fn eq(self, other: Self) -> Bool => self.n == other.n; }
@derive(Hash, Eq)
struct Ordered<T: Ord> { x: T }
@derive(Debug)
struct Items<I: Iterator> where I.Item: Debug { all: List<I.Item>, it: I }
trait Holds { type Of: Debug; }
@derive(Debug)
struct Held<H: Holds> { of: H.Of, h: H }
@derive(Default)
variant Mode { Fast(Int), Off }
@derive(Error, Debug)
variant Failure<T> { @{ msg: "bad {0}" } Bad(T), @{ msg: "io", source: cause } Io(cause: Low) }
@derive(Error, Debug)
@{ msg: "low {n:?} {n:>5}" }
struct Low { n: Int }

fn twice<comptime N: Int>(t: Tree<Str>, g: Grid<Str, N>) -> Bool => t == t.copy() && g == g.copy();
fn main() -> () {
    val f: Failure<Int> = .Bad(1);
    val s = "{f} {f:?} {Filled.default().n}";
}
"#,
    // What an `impl` requires of its type and of its associated types.
    r#"struct A { n: Int }
impl Ord for A { fn cmp(self, other: Self) -> Ordering => self.n.cmp(other.n); }
struct B { n: Int }
impl Hash for B { fn hash(self, mut h: Hasher) -> () => self.n.hash(&h); }
struct C {}
impl Error for C {}
trait Named { fn name(self) -> Str; }
trait Shape: Named + Debug {}
impl Shape for C {}
struct W<T> { t: T }
impl<T: Eq> Eq for W<T> { fn eq(self, other: Self) -> Bool => self.t == other.t; }
trait Same: Eq {}
impl<T> Same for W<T> {}
trait Bag<X> { type Of: Debug + From<X>; type Me: Copy = Self; }
impl Bag<Str> for C { type Of = C; }

fn most<T: Ord>(a: T) -> () {}
fn main() -> () { most(A { n: 1 }); }
"#,
    // Associated types without the bounds that their use needs.
    r#"fn needs<T: Ord>(a: T) -> () {}
fn uses<I: Iterator>(own it: I, d: I.Item) -> () with Stdio {
    val a = "{d:?}";
    val b = d == d;
    val c = d + d;
    needs(d);
    val e = d.copy();
    val f = d.name;
    for x in it { println(x); }
}
fn deep<C: Iterable>(c: C) -> () with Stdio where C.Iter.Item: Debug {
    for x in c { println("{x:?} {x}"); }
}
fn sum<T: Add>(own a: T, own b: T, own c: T, own d: T) -> T.Output => a + b + c + d;
struct Pair<I: Iterator> { it: I, d: I.Item }
impl<I: Iterator> Pair<I> { fn text(self) -> Str => "{self.d:?}"; }
trait Holds { type Of; fn of(self) -> Self.Of; fn text(self) -> Str => "{self.of():?}"; }
"#,
    r#"@derive(Eq, Debug)
struct V { n: Int }
impl Ord for V { fn cmp(self, other: Self) -> Ordering => self.n.cmp(other.n); }
struct W<T> { t: T }
impl<T> Eq for W<T> where T: Eq { fn eq(self, other: Self) -> Bool => self.t == other.t; }
impl<T: Ord> Ord for W<T> { fn cmp(self, other: Self) -> Ordering => self.t.cmp(other.t); }
trait Node: Debug { type Next: Node; fn next(self) -> Self.Next; }
impl Node for V { type Next = V; fn next(self) -> V => V { n: self.n + 1 }; }
trait Bag { type Of: Plain + Send; fn of(self) -> Self.Of; }
impl Bag for V { type Of = Int; fn of(self) -> Int => self.n; }

fn third<N: Node>(n: N) -> Str { val a = n.next().next().next(); "{a:?}" }
fn twice<B: Bag>(b: B) -> (B.Of, B.Of) { val k = b.of(); (k, k) }
fn send<T: Send>(own t: T) -> () {}
fn sent<B: Bag>(b: B) -> () => send(b.of());
fn texts<I: Iterator>(own it: I) -> Str where I.Item: Debug + Ord + Copy {
    mut out = "";
    for x in it { out = "{out}{x:?}{x.copy() < x}"; }
    out
}
fn count<C: Iterable>(c: C) -> Int => c.iter().count();
fn first<C: Iterable>(c: C) -> Str where C.Iter.Item: Debug => "{c.iter().next():?}";
fn total<I: Iterator<Item = Int>>(own it: I) -> Int { mut n = 0; for x in it { n += x; } n }
fn sum<T: Add<Output = T>>(own a: T, own b: T, own c: T) -> T => a + b + c;
"#,
    // An associated type is a type of its own.
    r#"struct P<I: Iterator> { it: I, d: I.Item }
struct Two<I: Iterator>(I, I.Item);
variant E<I: Iterator> { A(I.Item), B }
trait Source { type Of; fn of(self) -> Self.Of; fn text(self) -> Str => self.of(); }
fn number(a: Int) -> () {}
fn give<I: Iterator>(own it: I, own d: I.Item) -> Int => d;
fn pass<I: Iterator>(own it: I, d: I.Item) -> () => number(d);
fn other<I: Iterator, J: Iterator>(own i: I, own j: J, own d: I.Item) -> J.Item => d;
fn list<I: Iterator>(own it: I) -> List<Int> => it.collect();
fn first<I: Iterator>(own it: I) -> Option<Str> => it.first();
fn param<I: Iterator, T>(own it: I, own d: I.Item) -> T => d;
fn add<T: Add>(own a: T, own b: T) -> T => a + b;
fn field<I: Iterator>(own p: P<I>) -> Int => p.d;
fn case<I: Iterator>(own e: E<I>) -> Int => match e { .A(n) => n, .B => 0 };

fn main() -> () {
    val p = P { it: [1].iter(), d: "a" };
    val q = P { d: "a", it: [1].iter() };
    val t = Two([1].iter(), "a");
    val e: E<Iter<Int>> = .A("a");
    val f: E<Iter<Int>> = E<Iter<Str>>.B;
}
"#,
    r#"struct P<I: Iterator> { it: I, d: I.Item }
struct Two<I: Iterator>(I, I.Item);
variant E<I: Iterator> { A(I.Item), B }
trait Source { type Of; fn of(self) -> Self.Of; }
@derive(Plain)
struct Q<A: Source> where A.Of: Plain { of: A.Of, n: Int }
fn add<T: Add<Output = T>>(own a: T, own b: T) -> T => a + b;
fn out<T: Add>(own a: T, own b: T) -> T.Output => a + b;
fn negated<T: Neg>(own a: T) -> T => -a;
fn field<I: Iterator<Item = Int>>(p: P<I>) -> Int => p.d + 1;
fn build<I: Iterator<Item = Int>>(own it: I) -> P<I> => P { it: it, d: 3 };
fn tuple<I: Iterator<Item = Int>>(t: Two<I>) -> Int => t.1 + 1;
fn case<I: Iterator<Item = Int>>(e: E<I>) -> Int => match e { .A(n) => n + 1, .B => 0 };
fn all(e: E<Iter<Bool>>) -> Int => match e { .A(true) => 1, .A(false) => 2, .B => 3 };
fn both<I: Iterator, J: Iterator<Item = I.Item>>(own i: I, own j: J) -> List<I.Item> {
    mut l = i.collect();
    for x in j { l.push(x); }
    l
}
fn some_of<I: Iterator>(own it: I, own d: I.Item) -> Option<I.Item> => d;
fn main() -> () {
    val p = P { d: 1, it: [1].iter() };
    val n: Int = p.d;
}
"#,
    // Type parameters with the names of the trait's.
    r#"trait T<A> { fn k(self, own a: A) -> A; fn n<B: Debug>(self, b: B) -> Str; }
fn result<A: T<Int>>(a: A) -> Str => a.k(1);
fn arg<A: T<Int>>(a: A) -> Int => a.k("s");
fn bound<B: T<Int>>(b: B) -> Str => b.n(b);
"#,
    // The attributes of a derived error.
    r#"@derive(Error, Debug)
struct NoMessage {}
@derive(Error, Debug) @{ msg: "low" }
struct Lower {}
@derive(Error, Debug) @{ msg: "{pth} {zz:?} {size + 1} {self.size} {path}", code: "a{size}", source: caus }
struct Bad { path: Str, size: Int, cause: Lower }
@derive(Error, Debug)
variant Each {
    @{ msg: "{n}" } A(n: Int),
    @{ msg: "{n} {count}" } B(count: Int),
    @{ msg: "{0} {1}", source: 1 } C(Lower),
    @{ msg: "{x}" } D,
    @{ msg: 3, code: 4 } E,
    @msg F,
}
@derive(Error, Debug)
variant Right {
    @{ msg: "{n} {n:?} {n:>4} {{x}}", code: "a_b" } A(n: Int),
    @{ msg: r"raw {x}" } B,
    @{ msg: "{0} {1}", source: 0 } C(Lower, Int),
    @msg("{cause}") @source(cause) D(cause: Lower),
}
"#,
    // Constants of traits.
    r#"trait T { type K; val D: Int; val E: Self.K; val F: Int = 1; val G: Int = "g"; }
struct Missing {}
impl T for Missing { type K = Int; }
struct Wrong {}
impl T for Wrong { type K = Int; val D: Str = "d"; val E: Bool = true; val F: Int = "f"; val H: Int = 1; }
struct Right {}
impl T for Right { type K = Str; val D: Int = 1; val E: Str = "e"; }
trait Other { val D: Int; }
impl Other for Right { val D: Int = 2; }
struct Box2<A> { a: A }
impl<A> Other for Box2<A> { val D: Int = A.D; }
fn bound<X: T>(x: X) -> Int => X.D;
fn uses<X>(x: X, d: T) -> () {
    val a = Right.D;
    val b: Int = Right.E;
    val c = X.D;
    val e = T.D;
    val f = bound(d);
    val g: Str = Right.F;
}
"#,
    // Methods that don't have the signature of the trait.
    r#"@derive(Error, Debug) @{ msg: "x" } struct X {}
@derive(Error, Debug) @{ msg: "y" } struct Y {}
struct R { n: Int }
trait T<A> {
    type K;
    fn direct(self) -> Int;
    fn assoc(self) -> Self.K;
    fn whole(self) -> List<Self>;
    fn arg(self, x: A) -> ();
    fn lent(self, x: Str) -> ();
    fn given(self, own x: Str) -> ();
    fn changed(self, mut x: Int) -> ();
    fn reads(self) -> ();
    fn changes(mut self) -> ();
    fn takes(own self) -> ();
    fn fails_x(self) -> Int fails X;
    fn fails_y(self) -> Int fails X;
    fn safe(self) -> Int;
    fn plain(self) -> Int;
    fn two<B, C>(self, own b: B, own c: C) -> B;
    fn free<B>(self, b: B) -> ();
    fn items<I: Iterator>(self, own i: I) -> ();
}
impl T<Int> for R {
    type K = Int;
    fn direct(self) -> Str => "";
    fn assoc(self) -> Str => "";
    fn whole(self) -> List<Int> => [];
    fn arg(self, x: Str) -> () {}
    fn lent(self, own x: Str) -> () {}
    fn given(self, x: Str) -> () {}
    fn changed(self, x: Int) -> () {}
    fn reads(mut self) -> () {}
    fn changes(self) -> () {}
    fn takes(self) -> () {}
    fn fails_x(self) -> Int => 1;
    fn fails_y(self) -> Int fails X, Y => 1;
    fn safe(self) -> Int fails X => 1;
    fn plain<B>(self) -> Int => 1;
    fn two<B, C>(self, own b: C, own c: B) -> C => b;
    fn free<B: Debug>(self, b: B) -> () {}
    fn items<I: Iterator<Item = Int>>(self, own i: I) -> () {}
}
"#,
    r#"@derive(Error, Debug) @{ msg: "x" } struct X {}
@derive(Error, Debug) @{ msg: "y" } struct Y {}
struct R { n: Int }
type Num = Int;
trait T<A = Self> {
    type K;
    type E;
    type D = List<A>;
    fn names<B: Debug>(self, own x: B, o: Self) -> (B, Self.K);
    fn same<B>(self, own a: A, own b: B) -> (A, B);
    fn both(self) -> Int fails X, Y;
    fn one(self) -> Int fails Self.E;
    fn default_ty(self) -> Self.D;
    fn from<I: Iterator<Item = Self.K>>(self, own i: I) -> List<Self.K>;
    fn call<U, F>(self, f: fn(own Self) -> U fails F) -> U fails F;
}
impl T for R {
    type K = Num;
    type E = X;
    fn names<C: Debug>(self, own y: C, other: R) -> (C, Int) => (y, other.n);
    fn same<A>(self, own a: R, own b: A) -> (R, A) => (a, b);
    fn both(self) -> Int fails Y, X => 1;
    fn one(self) -> Int fails X => 1;
    fn default_ty(self) -> List<R> => [];
    fn from<J: Iterator<Item = Int>>(self, own i: J) -> List<Self.K> => i.collect();
    fn call<A, G>(self, f: fn(own R) -> A fails G) -> A fails G => try f(R { n: 5 });
}
struct D { d: Int }
impl Sub for R { type Output = D; fn sub(self, other: R) -> Self.Output => D { d: self.n - other.n }; }
impl Sub<D> for R { fn sub(self, other: D) -> R => R { n: self.n - other.d }; }
struct It<T> { t: T }
impl<T> Iterator for It<T> {
    type Item = T;
    fn next(mut self) -> Option<T> => none;
}
trait Best { type Item; fn best(own self) -> Option<Self.Item> where Self.Item: Ord; }
impl<T> Best for It<T> {
    type Item = T;
    fn best(own self) -> Option<T> where T: Ord => none;
}
"#,
    // No errors.
    r#"@derive(Plain, Eq)
variant Color { Red, Mix(UInt8, UInt8, UInt8) }

@derive(Plain)
struct Reading { at: (Int, Float), color: Color, limit: Option<Duration>, cells: [Bool; 4] }

@derive(Plain)
struct Pair<T> { a: T, b: T }

@derive(Plain)
struct Node { value: Int, next: Option<Node> }

@derive(Plain)
struct Marker;

@derive(Show)
variant Level { Low, High }

@derive(Error, Debug)
@{ msg: "closed after {seconds}" }
struct Closed { seconds: Int }

fn twice<T: Plain>(x: T) -> () {}

fn wrap<T: Plain>(x: T) -> () {
    twice(some(x));
    twice(Pair { a: x, b: x });
}

fn main() -> () {
    twice(Pair { a: 1, b: 2 });
    twice(some(1));
    twice(Marker);
}
"#,
    // A trait of the program with the same name has no such rule.
    r#"trait Plain {
    fn plain(self) -> Str;
}

struct Text(Str);

impl Plain for Text {
    fn plain(self) -> Str => self.0;
}

fn main() -> () {}
"#,
    // What a function fails with is an error.
    r#"@derive(Error, Debug) @{ msg: "mine {n}" } struct Mine { n: Int }
@derive(Debug) struct Pair<T> { a: T, b: T }
struct Plain {}
type Both = Plain;

fn one() -> () fails Mine, Str {}
fn alias() -> () fails Both {}
fn generic() -> () fails Pair<Int> {}
fn given(f: fn() -> Int fails Int) -> () {}
fn open<E>(f: fn() -> () fails E) -> () fails E { try f(); }
fn bounded<E: Error>(f: fn() -> () fails E) -> () fails Error { try f(); }
fn any(n: Int) -> () fails Error {
    if n == 0 { fail Mine { n }; }
    if n == 1 { fail "text"; }
    val r: Result<Int, Plain> = ok(1);
    _ = try r.get();
}
fn main() -> () fails Error { val f = fn() -> () fails Str { fail "x"; }; }
"#,
    // A struct without fields is a value, and other types aren't.
    r#"struct Unit;
struct Pair { a: Int }
variant Side { Left, Right }
trait Named { fn name(self) -> Str; fn all() -> Int; }
impl Named for Unit { fn name(self) -> Str => "unit"; fn all() -> Int => 1; }
impl Named for Pair { fn name(self) -> Str => "pair"; fn all() -> Int => 2; }
impl Unit { fn one(self) -> Int => 1; fn make() -> Unit => Unit; }
impl Pair { fn sum(self) -> Int => self.a; }
impl Side { fn flip(self) -> Side => .Left; }

fn fine() -> Int => Unit.one() + Unit.make().one() + Unit.all() + Pair.all() + Unit.name().len();
fn a() -> Int => Pair.sum();
fn b() -> Int => Pair.sum(Pair { a: 1 });
fn c() -> Str => Pair.name();
fn d() -> Side => Side.flip();
fn e() -> Side => Side.Left.flip();
fn f() -> Int => Int.abs();
fn g<T: Named>() -> Str => T.name();
fn main() -> () {}
"#,
];

/// A generic type that holds itself with larger arguments ends the search.
#[test]
fn growing_type_ends() {
    let main = "@derive(Plain)\nstruct Grow<T> { x: T, next: Option<Grow<(T, T)>> }\n\nfn twice<T: Plain>(x: T) -> () {}\n\nfn f(g: Grow<Int>) -> () { twice(g); }\n\nfn main() -> () {}\n";
    let (db, sources) = load(&[("src/main.tsr", main)]);
    assert!(errors(&db, &sources, Pkg::Local(0)).contains("E0609"));
}

#[test]
fn trait_and_failure_errors() {
    let mut out = String::new();
    for case in CASES {
        out.push_str("=====\n");
        out.push_str(case);
        out.push_str("-----\n");
        let (db, sources) = load(&[("src/main.tsr", case)]);
        out.push_str(&errors(&db, &sources, Pkg::Local(0)));
    }
    assert_snapshot!("trait_errors", out);
}

/// The types inferred for closures, associated types, `for` over an
/// `Iterator`, and errors caught by `catch`.
#[test]
fn inferred_types() {
    let main = r#"struct Countdown { n: Int }

impl Iterator for Countdown {
    type Item = Int;

    fn next(mut self) -> Option<Int> => none;
}

struct Money { cents: Int }

impl Add for Money {
    fn add(self, other: Money) -> Money => Money { cents: self.cents + other.cents };
}

variant ParseError { Empty }
variant IoError { Closed }

fn both() -> Int fails ParseError, IoError {
    fail .Closed
}

fn apply<E>(x: Int, f: fn(Int) -> Int fails E) -> Int fails E {
    try f(x)
}

fn main() -> () {
    for i in Countdown { n: 3 } {
        val j = i;
    }
    val sum = Money { cents: 1 } + Money { cents: 2 };
    val double = fn(x) => x * 2;
    val n = double(3);
    val k = apply(1, fn(x) => x + 1);
    val c = both() catch e { 0 };
    val r = Result.of(fn() => both());
}
"#;
    let (db, _) = load(&[("src/main.tsr", main)]);
    let tree = db.get::<Modules>(&Pkg::Local(0));
    let file = tree.modules[0].files[0];
    let r = db.get::<CheckFile>(&file);
    let mut out = String::new();
    for d in &r.diagnostics {
        out.push_str(&format!("error: {}\n", d.message));
    }
    for (name, _, ty) in &r.bindings {
        out.push_str(&format!("{name}: {}\n", display(&db, *ty)));
    }
    assert_snapshot!("trait_inferred_types", out);
}

/// Importing a module puts its traits in scope, for their methods: those that
/// the file can see.
#[test]
fn traits_of_imported_modules() {
    let paint = "export trait Paint { fn red(self) -> Str; }\nimpl Paint for Str { fn red(self) -> Str => self.copy(); }\nexport(package) trait Pale { fn pale(self) -> Str; }\nimpl Pale for Str { fn pale(self) -> Str => self.copy(); }\ntrait Hidden { fn hidden(self) -> Str; }\nimpl Hidden for Str { fn hidden(self) -> Str => self.copy(); }\n";
    let other = "export trait Other { fn pale(self) -> Str; }\nimpl Other for Str { fn pale(self) -> Str => self.copy(); }\n";
    let main = "import ~/paint;\nimport ~/plain;\n\nfn main() -> () {\n    println(\"x\".red().pale());\n    println(\"x\".hidden());\n    val p: Paint = \"x\";\n}\n";
    let both = "import ~/paint;\nimport ~/other;\n\nfn both() -> () { println(\"x\".pale()); }\nfn one() -> () { println(\"x\".red()); }\n";
    let (db, sources) = load(&[
        ("src/paint/paint.tsr", paint),
        ("src/other/other.tsr", other),
        (
            "src/plain/plain.tsr",
            "trait Red { fn red(self) -> Str; }\n",
        ),
        ("src/main.tsr", main),
        ("src/both/both.tsr", both),
    ]);
    assert_snapshot!("imported_traits", errors(&db, &sources, Pkg::Local(0)));
}

/// Which traits a set of errors implements when each of its types does.
#[test]
fn traits_of_error_sets() {
    let main = "\
@derive(Error, Debug) @{ msg: \"\" } struct A {}
@derive(Error, Debug) @{ msg: \"\" } struct B {}
trait Code { fn code(self) -> Int; }
impl Code for A { fn code(self) -> Int => 1; }
impl Code for B { fn code(self) -> Int => 2; }
trait Half { fn half(self) -> Int; }
impl Half for A { fn half(self) -> Int => 1; }
trait Made { fn made() -> Int; }
impl Made for A { fn made() -> Int => 1; }
impl Made for B { fn made() -> Int => 2; }
trait Again { fn again(self) -> Self; }
impl Again for A { fn again(self) -> A => A {}; }
impl Again for B { fn again(self) -> B => B {}; }
trait More: Half { fn more(self) -> Int; }
impl More for A { fn more(self) -> Int => 1; }
trait Kind { type Out; fn kind(self) -> Int; }
impl Kind for A { type Out = Int; fn kind(self) -> Int => 1; }
impl Kind for B { type Out = Str; fn kind(self) -> Int => 1; }

fn code<E: Code>(f: fn() -> () fails E) -> () {}
fn half<E: Half>(f: fn() -> () fails E) -> () {}
fn made<E: Made>(f: fn() -> () fails E) -> () {}
fn again<E: Again>(f: fn() -> () fails E) -> () {}
fn more<E: More>(f: fn() -> () fails E) -> () {}
fn kind<E: Kind>(f: fn() -> () fails E) -> () {}
fn both() -> () fails A, B { fail A {}; }

fn main() -> () {
    code(fn() => try both());
    half(fn() => try both());
    made(fn() => try both());
    again(fn() => try both());
    more(fn() => try both());
    kind(fn() => try both());
}
";
    let (db, sources) = load(&[("src/main.tsr", main)]);
    assert_snapshot!("traits_of_error_sets", errors(&db, &sources, Pkg::Local(0)));
}

/// Defaults for the type parameters of functions, and where none can be.
#[test]
fn defaults_of_type_parameters() {
    let main = "\
struct A<T = Int> { x: T }
variant B<T = Int> { X(x: T) }
type C<T = Int> = List<T>;
impl<T = Int> A<T> {}
trait Step<Args> { fn step(self) -> Int; }
impl Step<(Int,)> for fn(Int) -> Int { fn step(self) -> Int => self(1); }
impl Step<(Str,)> for fn(Str) -> Int { fn step(self) -> Int => self(\"\"); }
impl Step<(Int, Int)> for fn(Int, Int) -> Int { fn step(self) -> Int => self(1, 2); }
trait Made { fn made<T: Default = Int>(self) -> T; }
impl Made for Int { fn made<T: Default = Str>(self) -> T => T.default(); }

fn run<Args = (Int,), H: Step<Args>>(h: H) -> Int => h.step();
fn plain<Args, H: Step<Args>>(h: H) -> Int => h.step();
fn list<T = Int>() -> List<T> => [];
fn both<T = Int, U = Str>(t: T) -> Int => 1;

fn main() -> () {
    run(fn(n) => n + 1);
    run(fn(s: Str) => s.len());
    run(fn(n) => n.len());
    run(fn(a, b) => a + b);
    run(fn(a, b, c) => a);
    plain(fn(n) => n + 1);
    val a: Int = list();
    mut b = list();
    b.push(\"x\");
    both<Int>(1);
    both(true);
    val c: Str = 1.made();
}
";
    let (db, sources) = load(&[("src/main.tsr", main)]);
    assert_snapshot!(
        "defaults_of_type_parameters",
        errors(&db, &sources, Pkg::Local(0))
    );
}

/// Implementations for every type with a bound, beside those for one type.
#[test]
fn bounds_and_overlap() {
    let main = "\
trait Text { fn text(self) -> Str; }
struct Plain {}
@derive(Eq) struct Same {}
impl<T: Eq> Text for T { fn text(self) -> Str => \"eq\"; }
impl Text for Plain { fn text(self) -> Str => \"plain\"; }
impl Text for Same { fn text(self) -> Str => \"same\"; }
impl Text for List<Plain> { fn text(self) -> Str => \"plains\"; }
impl Text for List<Same> { fn text(self) -> Str => \"sames\"; }
impl<T> Text for Set<T> where T: Show { fn text(self) -> Str => \"set\"; }
trait Count<A> { fn count(self) -> Int; }
impl<A: Eq, T> Count<A> for List<T> { fn count(self) -> Int => 1; }
impl<T> Count<Plain> for List<T> { fn count(self) -> Int => 2; }
impl<T> Count<Same> for List<T> { fn count(self) -> Int => 3; }

fn main() -> () { println(Plain {}.text() + 1.text() + [Plain {}].text() + [1].text()); }
";
    let (db, sources) = load(&[("src/main.tsr", main)]);
    assert_snapshot!("bounds_and_overlap", errors(&db, &sources, Pkg::Local(0)));
}

/// A function that two traits have gives one error, not also one that says
/// there is none.
#[test]
fn a_function_of_two_traits() {
    let main = "\
trait Screen { fn open(self, size: Int) -> Int; }
trait Speaker { fn open(self, rate: Int) -> Int; }
struct Sdl;
impl Screen for Sdl { fn open(self, size: Int) -> Int => size; }
impl Speaker for Sdl { fn open(self, rate: Int) -> Int => rate; }
fn main() -> () { println(Sdl.open(1)); }
";
    let (db, sources) = load(&[("src/main.tsr", main)]);
    assert_snapshot!(
        "a_function_of_two_traits",
        errors(&db, &sources, Pkg::Local(0))
    );
}
