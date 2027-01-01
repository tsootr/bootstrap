//! Code that runs during compilation: constants, lengths, `comptime`
//! expressions and parameters.

mod common;

use base::assert_snapshot;
use common::run;

fn all(programs: &[(&str, &str)]) -> String {
    let each = programs.iter();
    let out: String = each
        .map(|(name, source)| format!("== {name}\n{}\n", run(source)))
        .collect();
    let wrong = ["INTERNAL", "unsupported", "a mistake in the compiler"];
    assert!(!wrong.iter().any(|w| out.contains(w)), "{out}");
    out
}

#[test]
fn constants() {
    let out = all(&[
        (
            "constants of each kind",
            r#"
val LIMIT: Int = 10 * 1024;
val NAMES = ["b", "a"].sorted();
val DOUBLE = LIMIT * 2;
val TABLE: [Int; 4] = comptime squares();
val AGES = ["ada": 36];
struct P { x: Int, tag: Option<Str> }
val ORIGIN = P { x: DOUBLE, tag: some("o") };
fn squares() -> [Int; 4] { mut t: [Int; 4] = [0; 4]; for i in 0..4 { t[i] = i * i; } t }
fn main() -> () {
    println("{LIMIT} {DOUBLE} {NAMES} {TABLE[3]} {AGES["ada"]} {ORIGIN.x} {ORIGIN.tag}");
    for n in NAMES { println(n); }
    val copy = NAMES.copy();
    println(copy.len());
}
"#,
        ),
        (
            "lengths and parameters",
            r#"
val SIZE = comptime size();
val N = 2 + 2;
val EMPTY: [Int; SIZE] = [7; SIZE];
val CRC: [UInt32; 256] = comptime table();
@derive(Eq)
variant Mode { Fast, Slow }
struct Ring<comptime K: Int> { items: [Int; K] }
fn size() -> Int => 3;
fn table() -> [UInt32; 256] {
    mut t: [UInt32; 256] = [0; 256];
    for i in 0..256 {
        mut c = UInt32(i);
        for _ in 0..8 { c = if c & 1 == 1 { (c >> 1) ^ 0xEDB88320 } else { c >> 1 }; }
        t[i] = c;
    }
    t
}
fn total<comptime K: Int>(xs: [Int; K]) -> Int {
    mut t = 0;
    for x in xs { t += x; }
    t * 100 + K
}
fn fill(comptime k: Int, v: Int) -> [Int; k] {
    comptime assert(k > 0, "K must be positive");
    val twice = comptime k * 2;
    [v + twice; k]
}
fn pick(comptime m: Mode, comptime dims: [Int; 2]) -> Int {
    if comptime m == .Fast { dims[0] } else { dims[1] }
}
fn main() -> () {
    println("{SIZE} {EMPTY} {CRC[1]} {total([1, 2, 3])} {total(EMPTY)}");
    val a: [Int; N] = fill(N, 1);
    println("{a} {fill(3, 0)} {total(fill(comptime size() + 2, 1))}");
    println("{pick(.Fast, [5, 6])} {pick(Mode.Slow, [5, 6])}");
    val r = Ring { items: [1, 2] };
    println(r.items);
    val k = comptime { mut s = 0; for i in 0..10 { s += i; } s };
    println(k);
}
"#,
        ),
        (
            "if comptime ends a recursion",
            r#"
fn sum(comptime n: Int) -> Int {
    if comptime n == 0 { 0 } else { n + sum(comptime n - 1) }
}
fn half(comptime n: Int) -> Int {
    if comptime n > 0 { comptime assert(n % 2 == 0, "N must be even"); comptime 100 / n } else { 0 }
}
fn main() -> () { println("{sum(4)} {half(4)} {half(0)}"); }
"#,
        ),
        (
            "a pattern for any length",
            r#"
fn ends<comptime N: Int>(xs: [Int; N]) -> Int {
    match xs { [] => 0, [x] => x, [a, .., b] => a * 10 + b }
}
fn main() -> () { println("{ends([4])} {ends([1, 2, 3])}"); }
"#,
        ),
        (
            "inside closures and methods",
            r#"
struct Ring<T, comptime N: Int> { items: [T; N] }
impl<T: Copy, comptime N: Int> Ring<T, N> {
    fn size(self) -> Int => N;
    fn double(self) -> Int { val n = comptime { val f = fn(x: Int) => x * 2; f(N) }; n }
}
fn scaled(comptime k: Int, xs: List<Int>) -> List<Int> => xs.map(fn(x) => x * k);
fn main() -> () {
    val r = Ring { items: ["a", "b", "c"] };
    println("{r.size()} {r.double()} {scaled(3, [1, 2])}");
}
"#,
        ),
        (
            "a constant is not changed",
            r#"
val WORDS = ["b", "a"];
fn main() -> () {
    mut w = WORDS.copy();
    w.push("c");
    println("{w} {WORDS}");
    for x in WORDS { println(x); }
    println(match WORDS { [first, ..] => first.copy(), [] => "" });
}
"#,
        ),
        (
            "lengths that need running code",
            r#"
val SIZE = comptime size();
val GRID: [[Int; SIZE]; 2] = [[1; SIZE]; 2];
struct Row { cells: [Int; SIZE] }
fn size() -> Int => [1, 2].sum() + 1;
fn first(r: Row) -> Int => r.cells[0];
fn main() -> () {
    println("{GRID} {first(Row { cells: [5, 6, 7, 8] })}");
}
"#,
        ),
        (
            "a length from an expression",
            r#"
fn three() -> Int => 3;
fn twice(comptime n: Int) -> Int {
    val xs = [1; comptime n * 2];
    mut t = 0;
    for x in xs { t += x; }
    t
}
fn main() -> () {
    val a = [7; comptime three() + 1];
    println("{a} {twice(4)} {twice(comptime three())}");
    val f = fn() => [0; comptime three()];
    println(f());
}
"#,
        ),
    ]);
    assert!(!out.contains("error["), "{out}");
    assert_snapshot!("constants", out);
}

/// Types that all refer to each other are reached in more ways than anybody
/// can wait for: each of them is looked at once.
#[test]
fn types_that_refer_to_each_other() {
    let program = |last: &str| {
        let mut s = String::from("val NONE: T0 = make();\nfn make() -> T0 => T0 { ");
        s.extend((0..16).map(|k| format!("f{k}: [], ")));
        s += "last: none };\nfn main() -> () { println(\"{NONE.f0.len()}\"); }\n";
        for n in 0..16 {
            s += &format!("struct T{n} {{ ");
            s.extend((0..16).map(|k| format!("f{k}: List<T{k}>, ")));
            let last = if n == 15 { last } else { "Int" };
            s += &format!("last: Option<{last}> }}\n");
        }
        s
    };
    let fine = all(&[("fine", &program("Int"))]);
    assert!(!fine.contains("error"), "{fine}");
    let wrong = all(&[("wrong", &program("CheckedPtr<Int>"))]);
    assert!(
        wrong.contains("a constant can't hold a `CheckedPtr<Int>`"),
        "{wrong}"
    );
}

#[test]
fn constant_errors() {
    assert_snapshot!(
        "constant_errors",
        all(&[
            (
                "values that fail",
                r#"
val A: Int = B + 1;
val B: Int = A + 1;
val C: Int = A;
val D: Int = 1 / zero();
val E1: Int = forever();
val F: CheckedPtr<Int> = CheckedPtr.new(1);
val G: Int = deep(0);
val H = [1, 2][zero() + 5];
val I: Int = parse("x");
fn zero() -> Int => 0;
fn forever() -> Int { mut n = 0; loop { n += 1; if n < 0 { break; } } n }
fn deep(n: Int) -> Int => deep(n + 1) + 1;
fn parse(s: Str) -> Int => s.parse<Int>() catch { e => panic("no number: {e}") };
fn main() -> () {}
"#
            ),
            (
                "not known",
                r#"
val S = f();
fn f() -> [Int; S] { [0; 3] }
val T: Int = comptime g();
fn g() -> Int { val a = [1; T]; a[0] }
fn fill(comptime k: Int) -> Int {
    comptime assert(k > 0, "K must be positive");
    k
}
fn main() -> () {
    val x = 3;
    val y = comptime x + 1;
    val z = [0; x];
    println(fill(x));
}
"#
            ),
            (
                "circles",
                r#"
val S = f();
fn f() -> [Int; S] { [0; 3] }
val T: Int = comptime g();
fn g() -> Int { val a = [1; T]; a[0] }
fn main() -> () {}
"#
            ),
            (
                "lengths",
                r#"
struct Row<T, comptime N: Int> { cells: [T; N] }
fn less(n: Int) -> Int => n - 5;
val NEGATIVE: Int = -1;
val COMPUTED = less(2);
val FAILS: Int = 1 / less(5);
fn written(a: Row<Int, NEGATIVE>, b: [Int; NEGATIVE]) -> () {}
fn computed(a: Row<Int, COMPUTED>) -> () {}
fn fails(a: Row<Int, FAILS>) -> () {}
fn main() -> () { val a: Row<Int, NEGATIVE> = Row { cells: [] }; }
"#
            ),
            (
                "in the function that is called",
                r#"
fn fill(comptime k: Int) -> Int {
    comptime assert(k > 0, "K must be positive");
    k
}
fn outer(comptime j: Int) -> Int => fill(j);
fn main() -> () {
    println(comptime SharedPtr.new(1).copy());
    println(comptime 1 / (2 - 2));
    println(fill(0));
    println(outer(-1));
}
"#
            ),
            (
                "lengths that differ",
                r#"
val SIZE: Int = comptime size();
fn size() -> Int => 3;
struct R { items: [Int; SIZE] }
fn take(xs: [Int; SIZE]) -> Int => xs[0];
fn fill(comptime k: Int) -> [Int; k] => [k; k];
fn main() -> () {
    val a: [Int; SIZE] = [1, 2];
    val r = R { items: [1] };
    take([1, 2]);
    val b: [Int; 4] = fill(3);
    val c: [Int; 4] = fill(comptime 4);
}
"#
            ),
            (
                "a function that a constant needs is wrong",
                r#"
val SIZE = comptime size();
fn size() -> Int => "x";
fn f(xs: [Int; SIZE]) -> Int => xs[0];
fn main() -> () {}
"#
            ),
            (
                "names without a value",
                r#"
val A: [Int; NOPE] = [1; NOPE];
fn f(n: Int) -> [Int; f] { [0; n + 1] }
fn main() -> () {}
"#
            ),
            (
                "no end",
                r#"
fn grow(comptime n: Int) -> Int => grow(comptime n + 1);
fn main() -> () { println(grow(0)); }
"#
            ),
            (
                "types",
                r#"
val A: fn(Int) -> Int = fn(x) => x;
struct Noisy(Int);
impl Drop for Noisy { fn drop(mut self) -> () {} }
val B = [Noisy(1)];
val C: Option<SharedPtr<Int>> = none;
fn main() -> () {}
"#
            ),
            (
                "no capabilities",
                r#"
fn hello() -> Int with Stdio { println("hello"); 1 }
val A: Int = hello();
fn main() -> () { val b = comptime hello(); }
"#
            ),
        ])
    );
}

#[test]
fn reflection() {
    let out = all(&[(
        "what types say",
        r#"
trait Named { fn label(self) -> Str; }
@derive(Copy)
export struct User { id: Int, email: Str, name: Str = "x", tags: List<Str> }
struct Pair<A, B>(A, B);
@derive(Eq, Copy)
@internal
export variant Shape { Dot, Circle(Float), Rect(w: Float, h: Float) }
struct Marker;
type Ids = List<Int>;
impl Named for User { fn label(self) -> Str => "u"; }

comptime fn field_names(ty: Type) -> List<Str> {
    ty.fields().map(fn(f) => f.name.copy())
}
comptime fn describe(ty: Type) -> Str {
    val fs = ty.fields().map(fn(f) => "{f.name}: {f.ty}{if f.is_open { " open" } else { "" }}{if f.has_default { " =" } else { "" }}");
    val vs = ty.cases().map(fn(v) => "{v.name}({v.fields.map(fn(f) => "{f.name}: {f.ty}").join(", ")})");
    "{ty} [{ty.name()}] {ty.kind()} {fs} {vs} {ty.attributes()}"
}
fn width<T>(x: T) -> Int => comptime field_names(T).len();
fn info<T>(x: T) -> Str => comptime describe(T);
val USER = comptime field_names(User);
val SHOWS: Bool = User.implements_all();
impl User { comptime fn implements_all() -> Bool { val t: Type = User; t.implements(Named) && !t.implements(Eq) } }
val INTS: Int = User.sizes([Int, Str, Ids, Marker, Shape]);
impl User { comptime fn sizes(ts: List<Type>) -> Int => ts.count(fn(t) => t == Int || t.implements(Copy)); }
fn main() -> () {
    println(USER);
    println(SHOWS);
    println(INTS);
    println(comptime describe(User));
    println(comptime describe(Pair<Int, Shape>));
    println(comptime describe(Shape));
    println(comptime describe(Ids));
    println(comptime describe(Int));
    println(comptime describe(Named));
    println(comptime describe(Marker));
    println("{width(Pair(1, 2))} {info([1])} {info((1, true))} {info([1; 3])}");
}
"#,
    )]);
    assert!(!out.contains("error["), "{out}");
    assert_snapshot!("reflection", out);
}

#[test]
fn reflection_errors() {
    assert_snapshot!(
        "reflection_errors",
        all(&[
            (
                "types in code that runs",
                r#"
struct User { id: Int }
comptime fn names(ty: Type) -> List<Str> => ty.fields().map(fn(f) => f.name);
comptime fn five() -> Int => 5;
fn plain(ty: Type) -> Str => ty.name();
val T: Type = User;
fn main() -> () {
    println(names(User));
    println(five());
    println(plain(User));
    println(comptime plain(User));
    val t = comptime { val t: Type = User; t };
    val f = five;
    println(comptime { val u: Type = User; u.implements(Int) });
}
"#
            ),
            (
                "a type isn't a constant",
                r#"
struct User { id: Int }
val T: Type = User;
fn main() -> () {
    val t = comptime { val u: Type = User; u };
    println(comptime { val u: Type = User; u.implements(Int) });
}
"#
            ),
            (
                "type arguments",
                r#"
struct Pair<A, B>(A, B);
comptime fn show_type(ty: Type) -> Str => "{ty}";
fn main() -> () {
    val p = Pair<Int, Str>(1, 2);
    val q = Pair<Int>(1, 2);
    println(comptime show_type(Pair));
    println(comptime show_type(Pair<Int, List<Str>>));
}
"#
            ),
        ])
    );
}

#[test]
fn constants_of_types() {
    assert_snapshot!(
        "constants_of_types",
        all(&[(
            "constants of types as comptime arguments",
            r#"
trait Has { val D: Int; val E: Int = 7; }
struct P { x: Int }
impl Has for P { val D: Int = 3; }
impl P { val K: Int = -4; }
struct W<T> { t: T }
impl<T> W<T> { val L: Int = 9; }
val PP = P { x: 5 };
variant M { A, B }
impl P { val MODE: M = .B; }
fn c(comptime n: Int) -> Int => n;
fn s(comptime d: [Int; 2]) -> Int => d[0] * 10 + d[1];
fn e(comptime m: M) -> Int => match m { .A => 1, .B => 2 };
fn fill(comptime k: Int) -> [Int; k] { [0; k] }
fn two(comptime a: Int, b: Int, comptime d: Int) -> Int => a * 100 + b * 10 + d;
fn g<T: Has>(x: T) -> Int => c(T.D) + c(T.E);
fn up(comptime n: Int) -> Int => s([n, P.D]);
impl P { fn m(self) -> Int => c(Self.D) + c(Self.K) + self.at(Self.E); fn at(self, comptime n: Int) -> Int => n; }
fn main() -> () {
    println("{c(P.D)} {c(P.E)} {c((P.K))} {c(-P.K)} {c(PP.x)} {c(W<Int>.L)} {c(Int.MAX)}");
    println("{s([P.D, 1])} {s([comptime 1 + 1, P.E])} {e(P.MODE)} {two(P.D, b: 2, d: P.E)} {up(8)}");
    println(fill(P.D));
    println("{g(P { x: 1 })} {P { x: 1 }.m()} {P { x: 1 }.at(P.D)}");
    val f = fn() => c(P.D);
    println(f());
}
"#
        )])
    );
}

#[test]
fn computed_lengths() {
    assert_snapshot!(
        "computed_lengths",
        all(&[
            (
                "computed lengths and written ones",
                r#"
struct P { x: Int }
trait Has { val E: Int = 2; }
impl Has for P {}
impl P {
    val D: Int = 3;
    fn by_name(self) -> [Int; 3] => fill(P.D);
    fn by_self(self) -> [Int; 3] => fill(Self.D);
}
val W: Int = 3;
val PP = P { x: 2 };
struct Row<comptime N: Int> { of: [Int; N] }
fn dbl(n: Int) -> Int => n * 2;
fn fill(comptime k: Int) -> [Int; k] { [0; k] }
fn len<comptime N: Int>(a: [Int; N]) -> Int => N;
fn take(r: Row<4>) -> Int => len(r.of);
fn generic<T: Show>(x: T) -> [Int; 3] => fill(P.D);
@derive(Debug) struct Held { a: [Int; 3] }
fn main() -> () {
    val a: [Int; 3] = fill(P.D);
    val b: [Int; 4] = fill(comptime W + 1);
    val c: [Int; 4] = [0; comptime W + 1];
    println("{len(a)} {len(b)} {len(c)}");
    mut d = fill(P.D);
    d = fill(P.D);
    d = [1, 2, 3];
    println(d);
    d = fill(W);
    println("{d} {P { x: 1 }.by_name()} {P { x: 1 }.by_self()}");
    val e: [Int; 6] = fill(comptime dbl(P.D));
    val f: [Int; 2] = fill(P.E);
    val g: [Int; 2] = fill(PP.x);
    println("{len(e)} {len(f)} {len(g)} {take(Row { of: fill(comptime dbl(2)) })}");
    println("{if W > 2 { fill(P.D) } else { [1, 2, 3] }} {generic(1)} {generic("a")}");
    println("{Held { a: fill(P.D) }:?}");
}
"#
            ),
            (
                "other lengths",
                r#"
val W: Int = 3;
struct P { x: Int }
impl P { val D: Int = 3; }
fn fill(comptime k: Int) -> [Int; k] { [0; k] }
fn param(comptime n: Int) -> [Int; 2] => fill(comptime n + 0);
fn hidden(comptime w: Int) -> [Int; 3] => fill(comptime w + 0);
val Y: Int = circle();
fn circle() -> Int { val a: [Int; 3] = fill(comptime Y + 0); a[0] }
fn main() -> () {
    val a: [Int; 5] = fill(P.D);
    val b: [Int; 5] = [0; comptime W + 1];
    mut c = fill(P.D);
    c = fill(comptime W + 1);
}
"#
            ),
            (
                "a length that panics",
                r#"
val W: Int = 3;
fn fill(comptime k: Int) -> [Int; k] { [0; k] }
fn main() -> () { val a: [Int; 5] = fill(comptime 1 / (W - 3)); println(a); }
"#
            ),
        ])
    );
}

/// What needs too much memory ends before the computer has none left.
#[test]
fn large_values() {
    let mut out = String::new();
    for value in [
        r#""ab".repeat(100000000000)"#,
        r#""a".pad_start(100000000000)"#,
        r#""a".repeat(10000000).replace("a", "b".repeat(100000))"#,
        "{ val a: [Int; 400000000] = [0; 400000000]; a.len().to_str() }",
        r#"{ val a = "a".repeat(2000000); [a; 1000].join("") }"#,
        r#"{ mut s = "ab"; loop { s += "{s}"; if s.len() < 0 { break; } } s }"#,
        r#"{ mut s = "ab"; loop { s = s.repeat(2); if s.len() < 0 { break; } } s }"#,
        // Copies of a text share it.
        r#"{ val a = "a".repeat(2000000); for _ in 0..1000 { _ = a.copy(); } "small" }"#,
    ] {
        out += &all(&[(
            "large",
            &format!("val X: Str = {value};\nfn main() -> () {{}}\n"),
        )]);
    }
    assert_snapshot!("large_values", out);
}
