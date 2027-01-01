//! The bodies of functions: the types of expressions, local names,
//! patterns and the exhaustiveness of `match`.

use base::assert_snapshot;
use base::folders;
use base::source::SourceMap;
use db::Db;
use resolve::{Modules, PackageDiagnostics, Pkg, loader};
use std::path::PathBuf;
use types::check::Pat;
use types::{CheckDiagnostics, CheckFile, Def, FnRef, display};

fn std_dir() -> PathBuf {
    folders::std()
}

fn temp_dir(name: &str, files: &[(&str, &str)]) -> PathBuf {
    // Tests run in parallel: each call gets its own directory.
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("tsootr-bodies-{name}-{}-{n}", std::process::id()));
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
    } else {
        // Names that are declared twice, and the like.
        let found = resolve::module_errors(db, pkg);
        for d in found.iter().filter(|d| d.is_error()) {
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

fn check(main: &str) -> String {
    let (db, sources) = load(&[("src/main.tsr", main)]);
    errors(&db, &sources, Pkg::Local(0))
}

/// The bindings of `src/main.tsr` with their types, one per line.
fn bindings(main: &str) -> String {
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
    out
}

/// The bodies of the standard library check without an error.
#[test]
fn std_bodies_check() {
    let (db, sources) = load(&[("src/main.tsr", "fn main() -> () {}\n")]);
    // Derives don't run here, and `BadRequest` gets its answer from one.
    // `std_is_complete` in `comptime` checks the same with derives.
    let shown = errors(&db, &sources, Pkg::Std);
    let known = "error[E0604]: `BadRequest` doesn't implement `IntoResponse`";
    let others = shown.split("\n\n");
    let others = others.filter(|d| !d.trim().is_empty() && !d.starts_with(known));
    assert_eq!(others.collect::<Vec<_>>().join("\n\n"), "");
    assert_eq!(errors(&db, &sources, Pkg::Local(0)), "");
}

#[test]
fn inference() {
    let out = bindings(
        "fn main() -> () {\n    val a = 1\n    val b = 2.5\n    val c = a + 3\n    val s = \"x\"\n    val xs = [1, 2, 3]\n    val first = xs[0]\n    val m = [\"a\": 1]\n    val v = m[\"a\"]\n    val w = v ?? 0\n    val t = (a, s)\n    val (p, q) = t\n    mut n: UInt8 = 0\n    n += 1\n    val o: Option<Int> = 5\n    val e = []\n    val r = 1..10\n    for i in r {\n        val j = i\n    }\n}\n",
    );
    assert_snapshot!("body_inference", out);
}

/// One program per error, each rendered after its source.
const ERROR_CASES: &[&str] = &[
    // E0120
    "fn main() -> () {\n    val xs = [1, 2, 3]\n    xs.push(4)\n    val n = 1\n    n = 2\n}\n",
    r#"variant Color { Red }
struct Conf { limit: Int }
trait Lim { val D: Int; val M: Int = 1; }
struct P { n: Int }
impl P { val L: List<Int> = [1]; val C: Conf = Conf { limit: 1 }; }
impl Lim for P { val D: Int = 1; }
impl P { fn own(self) -> () { Self.D = 2; } }
val G: Int = 1;
val XS: List<Int> = [1];
fn mk() -> Int => 1;
fn many() -> List<Int> => [1];
fn bump(mut n: Int) -> () { n += 1; }
fn of<T: Lim>(x: T) -> () { T.D = 2; }

fn right(own ys: List<Int>) -> () {
    mut l = P.L.copy();
    l.push(P.D);
    mut xs = [G];
    xs[G - 1] = P.C.limit;
    for mut x in xs { x += G; }
    for mut y in ys { y += 1; }
    val taken = [1];
    for mut x in own taken { x += 1; }
    val range = 0..2;
    for mut i in range { i += 1; }
    for mut x in many() { x += 1; }
    many().push(2);
    _ = mk();
    val once: Int;
    once = 1;
}

fn wrong(ys: List<Int>) -> () {
    G = 2;
    G += 1;
    (G) = 2;
    XS[0] = 2;
    XS.push(2);
    P.D = 2;
    P.M = 2;
    P.L.push(2);
    P.L[0] = 2;
    P.C.limit = 2;
    bump(&G);
    bump(&P.C.limit);
    for mut x in XS { x += 1; }
    val zs = [1];
    for mut z in zs { z += 1; }
    for mut y in ys { y += 1; }
    mk() = 2;
    many()[0] = 2;
    mk() += 1;
    Color.Red = .Red;
    mk = mk;
    1 = 2;
}
"#,
    // E0121
    "fn f(ok: Bool) -> Str {\n    if ok {\n        val msg = \"yes\"\n    } else {\n        val msg = \"no\"\n    }\n    msg\n}\n",
    // E0122
    "fn main() -> () {\n    total = 0\n}\n",
    // E0123
    "fn main() -> () {\n    val x = 1\n    val x = 2\n}\n",
    // E0124
    "fn main() -> () {\n    val count = 1\n    val y = coutn + 1\n}\n",
    // E0125
    "fn main() -> Int { 3 }\n",
    "fn main(n: Int) -> () {}\n",
    "fn main(a: List<Str>, b: Int) -> () {}\n",
    "fn main<T>() -> () {}\n",
    "comptime fn main() -> () {}\n",
    // Right ones.
    "fn main(args: List<Str>) -> () fails ParseIntError {}\n",
    // E0201
    "fn main() -> () {\n    val a: Int = \"text\"\n    val b: Float = max<Float>(1.0, 2)\n    val c: Str = 1\n}\n",
    "fn f() -> Int {\n    \"no\"\n}\n",
    "fn f(x: Int) -> Int {\n    if x > 0 { 1 } else { \"two\" }\n}\n",
    // E0202
    "variant Shape {\n    Circle(Float),\n    Square(Float),\n}\n\nfn area(s: Shape) -> Float {\n    match s {\n        .Circle(r) => r * r,\n    }\n}\n",
    "fn f(o: Option<Bool>) -> Int {\n    match o {\n        some(true) => 1,\n        none => 0,\n    }\n}\n",
    "fn f(xs: List<Int>) -> Int {\n    match xs {\n        [] => 0,\n        [a] => a,\n    }\n}\n",
    "fn f(n: Int) -> Int {\n    match n {\n        0 => 1,\n        x if x > 0 => 2,\n    }\n}\n",
    // E0203
    "fn add(a: Int, b: Int) -> Int {\n    a + b\n}\n\nfn main() -> () {\n    add(1)\n    add(1, 2, 3)\n    add(a: 1, c: 2)\n}\n",
    // An array has the methods that only read a list.
    "fn main() -> () {\n    mut a: [Int; 2] = [2, 1]\n    val n: Int = a.len() + a.sum()\n    a.sort()\n    a.push(3)\n}\n",
    // E0204
    "struct User {\n    name: Str,\n}\n\nfn f(u: User) -> Str {\n    u.nmae\n}\n",
    "variant Color {\n    Red,\n    Green,\n}\n\nfn f() -> Color {\n    Color.Gren\n}\n",
    // E0205
    "fn main() -> () {\n    val n = 1\n    n(2)\n}\n",
    // E0206
    "fn f(o: Option<Int>) -> Int {\n    guard o is some(x) else {\n        val y = 1\n    }\n    x\n}\n",
    // E0207
    "fn main() -> () {\n    break\n    for i in 0..3 {\n        break i\n    }\n}\n",
    // E0208
    "fn main() -> () {\n    val o: Option<Int> = none\n    val some(x) = o\n}\n",
    // E0209
    "variant E {\n    A(Int),\n    B(Int),\n    C,\n}\n\nfn f(e: E) -> Int {\n    match e {\n        .A(x) | .C => 0,\n        _ => 1,\n    }\n}\n",
    // E1203
    "export struct Point {\n    x: Float,\n    invariant x > 0.0,\n}\n\nopaque struct Hidden {\n    a: Int,\n}\n\nimpl Hidden {\n    helper fn f() -> () {}\n}\n",
    // A derive may share the name of a trait.
    "trait Columns {\n    fn columns() -> List<Str>;\n}\n\npub derive Columns(ty: Type) -> Impl {\n    quote {}\n}\n",
    // E0210
    "struct P {\n    x: Int,\n    y: Int,\n}\n\nfn main() -> () {\n    val p = P { x: 1, x: 2 }\n    val q = P { x: 1 }\n    val P { x } = q\n}\n",
    // E0221
    "val LOW: Int = 1;\nval HIGH: Int = 2;\n\nfn f(n: Int) -> Int {\n    match n {\n        LOW => 10,\n        HIGH => 20,\n        _ => 30,\n    }\n}\n",
    "val LOW: Int = 1;\nval HIGH: Int = 2;\n\nstruct P { LOW: Int }\n\nfn f(n: Int, o: Option<Int>, p: P) -> Int {\n    if o is some(HIGH) { return 1; }\n    for HIGH in 0..LOW { assert(HIGH >= 0); }\n    match (n, p) {\n        (1, P { LOW }) => LOW,\n        (LOW | HIGH, _) => 2,\n        (x @ 3, _) => x,\n        (y, _) if y == LOW => 3,\n        (HIGH, _) => 4,\n    }\n}\n",
    // E0220
    "fn f(v: Bool) -> Int {\n    match v {\n        true => 1,\n        false => 2,\n        _ => 3,\n    }\n}\n",
    "fn f(v: Int) -> Int {\n    match v {\n        1 | 2 => 1,\n        2 => 2,\n        _ => 3,\n    }\n}\n",
    "fn f(v: Option<Int>) -> Int {\n    match v {\n        some(x) => x,\n        some(0) => 2,\n        none => 3,\n    }\n}\n",
    "fn f(v: (Bool, Bool)) -> Int {\n    match v {\n        (true, _) => 1,\n        (_, true) => 2,\n        (true, false) => 3,\n        _ => 4,\n    }\n}\n",
    "fn f(v: List<Int>) -> Int {\n    match v {\n        [a, ..] => a,\n        [_, b] => b,\n        [] => 0,\n    }\n}\n",
    "@derive(Error, Debug)\n@{ msg: \"a\" }\nstruct A { n: Int }\n\n@derive(Error, Debug)\n@{ msg: \"b\" }\nstruct B {}\n\nfn g() -> Int fails A, B => 1;\n\nfn f() -> Int => g() catch {\n    A { n: 1 } => 1,\n    A => 2,\n    B => 3,\n    _ => 4,\n};\n\nfn h() -> Int => g() catch {\n    e => 1,\n    B => 2,\n};\n",
    // Each of these arms can run.
    "variant E { A(Int), B(x: Bool), C }\n\nfn f(e: E, n: Int, xs: List<Int>, o: Option<(Bool, Int)>) -> Int {\n    val a = match e { .A(0) => 0, .A(_) => 1, .B(x: true) => 2, .B(..) | .C => 3 };\n    val b = match n { x if x > 3 => 0, 0..=9 => 1, 3 => 2, -1 | 1 => 3, _ => 4 };\n    val c = match xs { [1, ..] => 1, [.., 1] => 2, [_] => 3, [] => 4, [..] => 5 };\n    val d = match o { some((true, 1)) => 1, some((_, 1)) => 2, some((true, _)) => 3, some(_) => 4, none => 5 };\n    a + b + c + d\n}\n",
    // `Self` as the type of a literal.
    "struct P {\n    x: Int,\n    y: Str,\n}\n\nimpl P {\n    fn new() -> Self => Self { x: \"1\", z: 2 }\n}\n",
];

/// Every form that declares names refuses the same name twice.
#[test]
fn a_name_twice() {
    let forms = [
        "fn f(a: Int, a: Int) -> Int => a;",
        "fn f(p: (Int, Int)) -> Int { val (a, a) = p; a }",
        "fn f(p: (Int, Int)) -> Int => match p { (a, a) => a };",
        "fn f(p: (Int, Int)) -> Int => match p { a @ (a, _) => 1 };",
        "fn f(q: Q) -> Int { val Q { a: n, b: n } = q; n }",
        "fn f(e: E) -> Int => match e { .A(n, n) => n, _ => 0 };",
        "fn f() -> Int => g() catch { .X(n, n) => n };",
        "fn f(ps: List<(Int, Int)>) -> () { for (a, a) in ps { } }",
        "fn f() -> Int { val g = fn(a: Int, a: Int) => a; g(1, 2) }",
        "fn f(ps: List<(Int, Int)>) -> List<Int> => ps.map(fn((a, a)) => a);",
        "fn f(p: (Int, Int)) -> Int { if p is (a, a) { 1 } else { 2 } }",
        "fn f(p: (Int, Int)) -> () { while p is (a, a) { } }",
        "fn f(p: (Int, Int)) -> Int => match 1 { 1 if p is (a, a) => 1, _ => 2 };",
        "fn f(p: (Int, Int)) -> Bool => p is (a, a);",
        "fn f(p: (Int, Int)) -> Bool => !(p is (a, a));",
        "fn f(p: (Int, Int)) -> Bool => p is (a, a) || true;",
        "fn f(p: (Int, Int)) -> Bool => p is (a, _) && p is (a, _);",
        "fn f(p: (Int, Int)) -> () { h(p is (a, a)); }",
        "test \"t\" { assert((1, 2) is (a, a)); }",
    ];
    for form in forms {
        let found = check(&format!(
            "struct Q {{ a: Int, b: Int }}\nvariant E {{ A(x: Int, y: Int), B }}\n\
             @derive(Error, Debug) variant Bad {{ @{{ msg: \"x\" }} X(a: Int, b: Int) }}\n\
             fn g() -> Int fails Bad => 1;\nfn h(b: Bool) -> () {{}}\n{form}\n"
        ));
        let errors = found.matches("error[").count();
        assert!(errors == 1 && found.contains("E0123"), "{form}\n{found}");
    }
}

#[test]
fn body_errors() {
    let mut out = String::new();
    for case in ERROR_CASES {
        out.push_str("=====\n");
        out.push_str(case);
        out.push_str("-----\n");
        out.push_str(&check(case));
    }
    assert_snapshot!("body_errors", out);
}

#[test]
fn options_methods_and_loops() {
    let out = bindings(
        r#"struct Address {
    city: Str,
    zip: Option<Str>,
}

struct User {
    name: Str,
    address: Option<Address>,
}

@derive(Copy)
variant Shape {
    Circle(Float),
    Rect(w: Float, h: Float),
}

fn find(id: Int) -> Option<User> {
    none
}

fn zip_of(id: Int) -> Option<Str> {
    val u = try find(id);
    u.address?.zip
}

fn main() -> () {
    val u = find(1);
    val city = u?.address?.city;
    val zip = u?.address?.zip;
    val name = u?.name ?? "anonymous";
    val n = u?.name?.len();
    val shapes: List<Shape> = [.Circle(1.0), Shape.Rect(w: 2.0, h: 3.0)];
    val s = Shape.Circle(2.0);
    val t = match s {
        .Rect(w, ..) => w,
        .Circle(_) => 0.0,
    };
    val area = match s {
        .Circle(r) => r * r,
        .Rect(w: a, h: b) => a * b,
    };
    val first = shapes.first();
    val count = shapes.len();
    val big = max(1, 2);
    val f = max<Float>(1.0, 2.5);
    val found = loop {
        break 42;
    };
    val m: Map<Str, List<Int>> = [:];
    val got = m["a"] ?? [];
    if s is .Circle(radius) && radius > 1.0 {
        val twice = radius * 2.0;
    }
    guard u is some(user) else {
        return;
    }
    val who = user.name;
    for (k, v) in m {
        val total = v.len();
    }
}
"#,
    );
    assert_snapshot!("body_options", out);
}

/// A field of an `opaque` struct of another package (`E1202`), which the files in
/// `tests/` count as.
#[test]
fn private_fields() {
    let (db, sources) = load(&[
        (
            "src/users/user.tsr",
            "export opaque struct User {\n    name: Str,\n    password_hash: Str,\n}\n\nexport fn make() -> User => User { name: \"a\", password_hash: \"b\" };\n",
        ),
        (
            "tests/outside.tsr",
            "import ~/users.{User, make};\n\nfn f() -> () {\n    val u = make();\n    val n = u.name;\n    val h = u.password_hash;\n    val v = User { name: \"x\", password_hash: \"y\" };\n}\n",
        ),
    ]);
    assert_snapshot!("body_private_fields", errors(&db, &sources, Pkg::Local(0)));
}

/// Outside its package, a `readonly` or `opaque` struct can't be built, not
/// even when the field is left out or comes from `..base`.
#[test]
fn private_construction() {
    let (db, sources) = load(&[
        (
            "src/users/user.tsr",
            r#"export opaque struct Email(Str);

impl Email {
    helper fn raw(s: Str) -> Email => Email(s);
    fn parse(s: Str) -> Option<Email> => some(Email.raw(s));
}

export struct Label(Str);

export opaque struct Even(Int);

export readonly struct Options {
    size: Int = 1,
    secret: Int = 2,
}

export readonly struct Range2 {
    lo: Int,
    hi: Int,
    invariant self.lo <= self.hi;
}

export fn options() -> Options => Options {};
"#,
        ),
        (
            "tests/outside.tsr",
            r#"import ~/users.{Email, Label, Even, Options, Range2, options};

fn apply(f: fn(own Int) -> Even) -> () {}

fn f() -> () {
    val a = Email("junk");
    val b = Email.parse("a@b.c");
    val c = Label("fine");
    apply(Even);
    val d = Options { size: 3 };
    val e = Options { size: 3, ..options() };
    val f = Range2 { lo: 1 };
}
"#,
        ),
    ]);
    assert_snapshot!(
        "body_private_construction",
        errors(&db, &sources, Pkg::Local(0))
    );
}

/// Changing the body of a function checks again only its file.
#[test]
fn incremental() {
    let (mut db, _) = load(&[
        ("src/a.tsr", "export fn one() -> Int {\n    1\n}\n"),
        ("src/b.tsr", "fn two() -> Int {\n    one() + 1\n}\n"),
    ]);
    let tree = db.get::<Modules>(&Pkg::Local(0));
    let (a, b) = (tree.modules[0].files[0], tree.modules[0].files[1]);
    assert!(db.get::<CheckDiagnostics>(&Pkg::Local(0)).is_empty());
    db.set::<resolve::FileText>(a, "export fn one() -> Int {\n    2 + 3\n}\n".into());
    db.set_logging(true);
    assert!(db.get::<CheckDiagnostics>(&Pkg::Local(0)).is_empty());
    let log = db.take_log();
    assert!(
        log.iter().any(|e| e == &format!("check_file({a:?})")),
        "{log:?}"
    );
    assert!(
        !log.iter().any(|e| e == &format!("check_file({b:?})")),
        "{log:?}"
    );
    // A change of a signature checks the files that use it again.
    db.set::<resolve::FileText>(a, "export fn one() -> Str {\n    \"x\"\n}\n".into());
    assert!(!db.get::<CheckDiagnostics>(&Pkg::Local(0)).is_empty());
    let log = db.take_log();
    assert!(
        log.iter().any(|e| e == &format!("check_file({b:?})")),
        "{log:?}"
    );
}

/// How arguments are passed: conventions of function types, and `&`
/// (`https://github.com/tsootr/reference/blob/main/functions.md`, arguments, closures, function types).
const PASSING: &str = r#"struct Bag { items: List<Int>, total: Int }
struct Id(Int);
variant Shape { Circle(Int), Empty }

fn reads(f: fn(Int) -> ()) -> () { f(1); }
fn changes(f: fn(mut Int) -> ()) -> () { mut n = 1; f(&n); }
fn takes(f: fn(own Int) -> ()) -> () { f(1); }
fn builds<T>(f: fn(own Int) -> T) -> T => f(1);
fn each<T>(mut xs: T, f: fn(mut T) -> ()) -> () { f(&xs); }

fn look(n: Int) -> () {}
fn bump(mut n: Int) -> () { n += 1; }
fn eat(own n: Int) -> () {}

impl Bag {
    fn grow(mut self) -> () { bump(&self.total); }
    fn peek(self) -> () { bump(&self.total); } // error: `self` is read only
    fn add_to(self, mut n: Int) -> () { n += self.total; }
}

fn accepted(own mine: Int, mut theirs: Int) -> () {
    reads(fn(n) => look(n));
    changes(fn(mut n) => n += 1);
    takes(fn(n) => n += 1);
    takes(fn(own n) => n += 1);
    reads(look);
    changes(bump);
    takes(eat);
    val a: Id = builds(Id);
    val b: Shape = builds(Shape.Circle);
    mut bag = Bag { items: [1], total: 0 };
    bump(&bag.total);
    bump(&bag.items[0]);
    bump(&mine);
    bump(&theirs);
    bump(n: &theirs);
    bag.add_to(&theirs);
    each(&bag, fn(mut it) => it.total = 2);
}

fn closures() -> () {
    changes(fn(n) => look(n)); // it only reads, which is accepted
    changes(fn(n) => n += 1); // error: write `mut n`
    changes(fn(own n) => n += 1); // error
    reads(fn(mut n) => n += 1); // error
    reads(fn(own n) => n += 1); // error
    reads(fn(n) => n += 1); // error: `n` can't change
    takes(fn(mut n) => n += 1); // error
}

fn functions() -> () {
    changes(look); // it only borrows, which is accepted
    takes(look); // it only borrows, which is accepted
    reads(bump); // error
    reads(eat); // error
    val f: fn(Int) -> Id = Id; // error
}

fn calls(n: Int, bag: Bag, f: fn(mut Int) -> (), g: fn(Int) -> ()) -> () {
    val fixed = 1;
    mut free = 1;
    bump(free); // error: write `&free`
    look(&free); // error: no `&`
    eat(&free); // error: no `&`
    bump(1); // error: not a place
    bump(&(free + 1)); // error: not a place
    bump(&fixed); // error: a `val`
    bump(&n); // error: a parameter
    bump(&bag.total); // error: a parameter
    f(free); // error: write `&free`
    g(&free); // error: no `&`
    bag.add_to(free); // error: write `&free`
    val id = Id(&free); // error: no `&`
    val s = Shape.Circle(&free); // error: no `&`
    for i in 0..2 { bump(&i); } // error: a loop variable
    match free {
        0 => free = 2,
        1 => fixed = 2, // error: a `val`
        _ => free += "x", // error: a type
    }
}
"#;

#[test]
fn passing() {
    let out = check(PASSING);
    // Each marked line has one error, and no other line has any.
    let marked = PASSING.lines().filter(|l| l.contains("// error")).count();
    assert_snapshot!("body_passing", out);
    assert_eq!(out.matches("error[").count(), marked, "{out}");
}

#[test]
fn function_types_show_conventions() {
    let out = bindings(
        "fn f(a: fn(mut List<Int>, own Str, Bool) -> ()) -> () { val g = a; }\nfn main() -> () {}\n",
    );
    assert!(
        out.ends_with("g: fn(mut List<Int>, own Str, Bool) -> ()\n"),
        "{out}"
    );
}

/// Every fact recorded for `src/main.tsr`, under the text of its node.
fn facts(main: &str) -> String {
    let (db, _) = load(&[("src/main.tsr", main)]);
    let file = db.get::<Modules>(&Pkg::Local(0)).modules[0].files[0];
    assert_eq!(db.get::<CheckFile>(&file).diagnostics, []);
    let facts = db.get::<types::BodyFacts>(&file);
    let parsed = db.get::<resolve::ParseFile>(&file);
    let show = |t: types::Ty| display(&db, t);
    let used = |u: &types::FnUse| {
        let func = match &u.func {
            FnRef::Item(i) | FnRef::Const(i) => i.name.to_string(),
            FnRef::Method { name, .. } => format!("method {name}"),
            FnRef::TraitMethod { trait_, name } => format!("{}.{name}", trait_.name),
            FnRef::Subscript { index, .. } => format!("subscript {index}"),
            FnRef::At { .. } => "nested".to_string(),
            f => format!("{f:?}"),
        };
        let targs: Vec<String> = u.targs.iter().map(|t| show(*t)).collect();
        let on = u
            .self_ty
            .map_or(String::new(), |t| format!(" on {}", show(t)));
        let cap = if u.cap { " (capability)" } else { "" };
        format!("{func}[{}]{on}{cap}", targs.join(", "))
    };
    let def = |d: &Def| match d {
        Def::Fn(u) | Def::Const(u) => used(u),
        Def::Iterable(t) => format!("Iterable({})", show(*t)),
        Def::Capability(c) => format!("Capability({:?})", c.as_ref().map(|c| &c.name)),
        d => format!("{d:?}"),
    };
    let mut out = String::new();
    let mut stack = vec![parsed.parse.root()];
    while let Some(n) = stack.pop() {
        let mut all = Vec::new();
        if let Some(t) = facts.ty(n) {
            all.push(show(t));
        }
        if let Some(d) = facts.def(n) {
            all.push(format!("is {}", def(d)));
        }
        if let Some(c) = facts.call(n) {
            let params: Vec<String> = c
                .params
                .iter()
                .map(|(c, t)| format!("{}{}", c.prefix(), show(*t)))
                .collect();
            all.push(format!(
                "calls {} recv {:?} ({}) args {:?} -> {} fails {}",
                def(&c.callee),
                c.recv,
                params.join(", "),
                c.args,
                show(c.ret),
                show(c.fails)
            ));
        }
        if let Some((t, p)) = facts.pat(n) {
            all.push(format!("matches {} with {}", show(*t), pat(p)));
        }
        if let Some(t) = facts.tried(n) {
            let from = t.from.iter();
            let from: Vec<String> = from
                .map(|(a, b)| format!("{} to {}", show(*a), show(*b)))
                .collect();
            all.push(format!("tries option {} from {from:?}", t.option));
        }
        if let Some(c) = facts.caught(n) {
            let tys: Vec<String> = c.iter().map(|t| show(*t)).collect();
            all.push(format!("catches {}", tys.join(", ")));
        }
        if !all.is_empty() {
            let text = n.text().split_whitespace().collect::<Vec<_>>().join(" ");
            out.push_str(&format!("{text}\n    {}\n", all.join("\n    ")));
        }
        let children: Vec<_> = n.child_nodes().collect();
        stack.extend(children.into_iter().rev());
    }
    out
}

fn pat(p: &Pat) -> String {
    let list = |ps: &[Pat], sep: &str| ps.iter().map(pat).collect::<Vec<_>>().join(sep);
    match p {
        Pat::Wild => "_".into(),
        Pat::Bind(b, p) if b.mutable => format!("mut {}@{}", b.name, pat(p)),
        Pat::Bind(b, p) => format!("{}@{}", b.name, pat(p)),
        Pat::Ctor(c, ps) => format!("{c:?}({})", list(ps, ", ")),
        Pat::Or(ps) => list(ps, " | "),
    }
}

#[test]
fn recorded_facts() {
    let main = r#"
@derive(Show, Debug)
variant Low { Empty, Gone }
variant High { Lost(Low), Other }
impl Error for Low {}
impl From<Low> for High { fn from(own x: Low) -> High => .Lost(x) }

struct Pair<T> { a: T, b: Option<Int> = none }

impl<T> Pair<T> {
    val SIZE: Int = 2;
    fn first(self) -> T => self.a;
    subscript(self, i: Int) -> T { yield self.a }
}

val LIMIT: Int = 3;

fn low(n: Int, by: Int = 1) -> Int fails Low {
    if n > LIMIT { fail .Gone }
    n + by
}

fn high(p: Pair<Int>) -> Int fails High {
    val x = try low(by: 2, n: p[0]);
    val y = low(x) catch { .Gone => 0, e => Pair<Int>.SIZE };
    match p.b {
        some(n @ 1) | some(n) if n > y => p.first(),
        _ => x,
    }
}

fn show(xs: List<Int>) -> () with Stdio {
    for (i, x) in xs.enumerate() { println("{i} {x}"); }
    fn twice(n: Int) -> Int => n * 2;
    val ys = xs.map(twice);
    val t = Result.of(fn() => low(1));
}
"#;
    assert_snapshot!("recorded_facts", facts(main));
}

#[test]
fn subscripts_and_defaults() {
    let main = r#"
val ZERO: Int = 0;
struct Grid { cells: List<Int>, cols: Int = "three" }

impl Grid {
    subscript(self, row: Int, col: Int) -> Int { yield self.cells[row * self.cols + col] }
    subscript(self, name: Str) -> Int { yield self.cells.len() }
    subscript(self, all: Bool) -> Str { yield self.cols }
    subscript(self, c: Char) -> Int { yield ZERO }
    fn wrong(self) -> () { yield self.cols; }
}

fn pad(text: Str, width: Int = "8", fill: Str = missing) -> Str => text;
fn fine<T>(xs: List<T> = [], n: Option<Int> = 3) -> () {}
"#;
    assert_snapshot!("subscripts_and_defaults", check(main));
}

/// `[value; count]` holds copies.
#[test]
fn repeated_values() {
    let main = r#"
struct Once { n: Int }
struct Often { n: Int }
impl Copy for Often { fn copy(self) -> Often { Often { n: self.n } } }
fn all<T>(x: T) -> [T; 2] => [x; 2];
fn main() -> () {
    val a = [Often { n: 1 }; 3];
    val b = [[1]; 3];
    val c = [Once { n: 1 }; 3];
    val d = [fn() => 1; 3];
    val e: [Option<Once>; 3] = [none; 3];
    val f: Option<Once> = none;
    val g = [f; 3];
    val h: [Option<Once>; 1] = [some(Once { n: 1 }); 1];
    val i: [Option<Option<Once>>; 2] = [some(none); 2];
    val j: [Option<Once>; 2] = [(none); 2];
    val k: [Int; 2] = [none; 2];
}
fn places<T, comptime N: Int>() -> [Option<T>; N] => [none; N];
"#;
    assert_snapshot!("repeated_values", check(main));
}

/// `yield` lends a part of a parameter, and belongs to the `subscript` itself;
/// `self` belongs to methods.
#[test]
fn lent_places() {
    let main = r#"
struct M { d: Int, e: Option<Int>, l: List<Int>, u: () }
impl M {
    subscript(self, i: Int) -> Int { yield self.l[i] }
    subscript(self, i: Int, or: Int) -> Int { if i < 3 { yield self.l[i] } else { yield or } }
    subscript(self, i: Int8) -> Int { val x = 2; yield x }
    subscript(self, i: Str) -> Int { for x in self.l { yield x } }
    subscript(self, i: Bool) -> Int { match self.e { some(x) => yield x, none => yield self.d } }
    subscript(self, i: Char) -> () { val f = fn(a: ()) -> () { yield a; }; f(()); yield self.u }
    subscript(self, i: UInt) -> Int { fn g(a: Int) -> () { yield a; } g(3); yield self.d }
    subscript(self, i: Float) -> Int { defer { yield self.d }; yield self.d }
    fn new() -> Int { self.d }
}
fn main() -> () { val a = self; println("{self.d}"); }
"#;
    assert_snapshot!("lent_places", check(main));
}

/// `SinglePtr`, `SharedPtr` and `SyncSharedPtr` are read through, also in patterns; what is shared
/// can't change.
#[test]
fn reading_through() {
    let good = r#"
struct User { name: Str, age: Int, tags: List<Str> }
impl User { fn older(mut self) -> () { self.age += 1; } }
variant Expr { Num(Int), Add(SinglePtr<Expr>, SharedPtr<Expr>) }
fn eval(e: Expr) -> Int {
    match e { .Num(n) => n, .Add(.Num(a), .Num(b)) => a + b, .Add(a, b) => eval(a) + eval(b) }
}
fn grow(mut u: User) -> () { u.age += 1; }
fn go(own b: SinglePtr<User>, r: SharedPtr<User>, n: SyncSharedPtr<Int>, xs: SinglePtr<List<Int>>, deep: SharedPtr<SinglePtr<User>>) -> () {
    mut u = b;
    u.older();
    u.age += n;
    grow(&u);
    val name = r.name.len() + deep.name.len();
    val sum = n + 1;
    val more = n > 2 && 3 in xs && r.tags[0] == "a";
    val first = xs[0];
    for x in xs { val y = x + n; }
    val same = r.copy();
    val count = r.count();
    val back = u.into_inner();
    val opt: Option<SinglePtr<User>> = none;
    val age = opt?.age;
    val tags = opt?.tags;
}
"#;
    assert_snapshot!("reading_through", bindings(good));
    let bad = r#"
struct User { age: Int }
impl User { fn older(mut self) -> () { self.age += 1; } }
variant Tree { Leaf(Int), Node(SharedPtr<Tree>) }
fn grow(mut u: User) -> () { u.age += 1; }
fn keep(own u: User) -> () {}
fn change(own x: SharedPtr<User>, own list: SyncSharedPtr<List<Int>>, own tree: SinglePtr<Tree>) -> () {
    mut r = x;
    r.older();
    r.age = 3;
    r.age += 1;
    grow(&r);
    mut xs = list;
    for mut n in xs { n += 1; }
    mut t = tree;
    match &t { .Node(.Leaf(mut n)) => n = 1, _ => {} }
    keep(r);
    match t { .Node(.Leaf(n)) => {} }
}
"#;
    assert_snapshot!("reading_through_errors", check(bad));
}

#[test]
fn tasks() {
    let good = r#"
@derive(Error, Debug) variant Bad { @{ msg: "odd" } Odd }
fn even(n: Int) -> Int fails Bad { if n % 2 == 1 { fail Bad.Odd } n }
fn all(s: Spawner) -> () { s.spawn even(1) catch 0; }
fn joined(s: Spawner) -> Int fails Bad { val t = s.spawn even(1); try t.join() }
fn main() -> () {
    val a = scope { val t = spawn even(2); t.join() catch 0 };
    val b = scope { spawn even(1); "text" } catch "failed";
    val c = scope { spawn 1 };
    scope as s { all(s); val t = s.spawn { 1.5 }; val d = t.join(); };
}
"#;
    assert_snapshot!("body_tasks", bindings(good));
    let bad = r#"
@derive(Error, Debug) variant Bad { @{ msg: "odd" } Odd }
struct Keep { task: Task<Int, Never>, n: Int }
variant Kept { One(Spawner) }
fn give(own t: Task<Int, Never>) -> Task<Int, Never> { t }
fn even(n: Int) -> Int fails Bad { if n % 2 == 1 { fail Bad.Odd } n }
fn received(s: Spawner) -> () { s.spawn even(1); }
fn not_sure(s: Spawner, c: Bool) -> () fails Bad {
    val t = s.spawn even(1);
    if c { _ = try t.join(); }
}
fn no_fails() -> () { scope { spawn even(1); } }
fn joined_too() -> () fails Bad { scope { val t = spawn even(1); t.join(); } }
fn main() -> () {
    spawn 1;
    scope { spawn { spawn 2; } }
    scope { val f = fn() => { spawn 3; 0 }; }
    mut out = none;
    scope { out = some(spawn 4); }
    val s = scope as s { s };
}
fn in_a_list() -> () { scope { val ts = [spawn 5]; } }
fn in_a_task() -> () { scope as s { val t = spawn { s.spawn { 6 } }; } }
fn from_a_loop() -> () { val t = loop { scope { break spawn 7; } }; }
trait Shown {}
impl Shown for Spawner {}
fn as_a_trait() -> () { scope as s { val x: Shown = s; } }
fn in_a_list_of(ts: List<Task<Int, Never>>, own t: Task<Int, Never>, s: Spawner) -> () {}
fn thrown_away() -> () { scope { _ = spawn 8; } }
fn leaving() -> () with Clock {
    o: loop { scope { spawn { break o; }; spawn { continue; }; } timeout(1s) { break; } catch {}; }
}
fn sure() -> () with Clock {
    scope {
        val t = spawn even(1);
        parallel for i in 0..2 { return; }
        if true { timeout(1s) { return; } catch {}; }
        t.join() catch 0;
    }
}
fn any_type() -> () { val x: Show = race { spawn { 1 }; spawn { "a" } }; }
"#;
    assert_snapshot!("body_tasks_errors", check(bad));
}

#[test]
fn trait_arguments() {
    let source = r#"
struct M { n: Int }
impl Sub for M { type Output = Int; fn sub(self, other: M) -> Int => self.n - other.n; }
impl Sub<Int> for M { fn sub(self, other: Int) -> M => M { n: self.n - other }; }
impl Sub<M> for M { type Output = Int; fn sub(self, other: M) -> Int => 0; }
fn use_both(a: M, b: M) -> Int => (a - 1) - b;
fn wrong(a: M) -> M => a - "x";
"#;
    assert_snapshot!("body_trait_arguments", check(source));
}

#[test]
fn parallel_loops() {
    let source = r#"
@derive(Error, Debug) variant Bad { @{ msg: "odd" } Odd }
fn even(n: Int) -> Int fails Bad { if n % 2 == 1 { fail Bad.Odd } n }
fn fails_too() -> () fails Bad { parallel for i in 0..2 { _ = try even(i); } }
fn no_fails() -> () { parallel for i in 0..2 { _ = try even(i); } }
fn unhandled() -> () fails Bad { parallel for i in 0..2 { even(i); } }
fn leaving() -> Int {
    parallel for i in 0..2 { break; }
    outer: for k in 0..2 { parallel for i in 0..2 { if i == 0 { return; } continue outer; } }
    parallel for i in 0..2 { return 1; }
    parallel for i in 0..2 { for k in 0..2 { break; } }
    0
}
fn options() -> () {
    parallel(chunk: "x") for i in 0..2 {}
    parallel(jobs: 2, 3) for i in 0..2 {}
    parallel(chunk: 1, workers: 2, chunk: 2) for i in 0..2 {}
    parallel for i in 0..2 { spawn 1; }
}
"#;
    assert_snapshot!("body_parallel", check(source));
}

#[test]
fn clauses() {
    let source = r#"
struct Acc { n: Int, items: List<Int> }
impl Acc { fn add(mut self) -> Bool { self.n += 1; true } }
fn bump(mut n: Int) -> Bool { n += 1; true }
fn right(mut n: Int, xs: List<Int>) -> Int requires xs.all(fn(x) => { mut y = x; y += 1; y > 0 })
    ensures old(n) < n, old(xs.len()) == result { n += 1; 1 }
fn changes(mut n: Int, mut a: Acc) -> () requires bump(&n) ensures a.add() { n += 1; a.n = 1; }
fn wrong_old(n: Int) -> Int requires old(n) == 1
    ensures old(result) == 1, old() == 1, old(n, n) == 1, [1].all(fn(k) => old(k) == 1), old(old(n)) == 1 { n }
contract writes(a: Acc) = a.add();
struct Inv { n: Int, invariant bump(&n), }
trait T { fn f(self, n: Int) -> Int requires n > "a" ensures missing; }
"#;
    assert_snapshot!("body_clauses", check(source));
}

#[test]
fn waiting() {
    let good = r#"
@derive(Error, Debug) variant Bad { @{ msg: "odd" } Odd }
fn even(n: Int) -> Int fails Bad { if n % 2 == 1 { fail Bad.Odd } n }
fn text() -> Str => "text";
fn deadline() -> Int fails Bad, TimedOut with Clock {
    val a = try timeout(1s) { try even(2) };
    val b = timeout(1s) { sleep(2s); "slow" } catch { TimedOut { after } => "after {after}" };
    val c = timeout(1ms * a) { return 1.5; } catch { _ => 0.5 };
    timeout(1s) { spawn even(1); spawn text(); } catch {
        Bad.Odd => println("odd"),
        TimedOut => println("late"),
    };
    a
}
fn racing() -> Int fails Bad {
    val a = race { spawn text(); spawn { "x" } };
    val b = race { spawn even(1); spawn 2 } catch 0;
    race { spawn text(); spawn { "x" } };
    try race { spawn even(1); spawn even(2) }
}
fn selecting() -> () fails Closed with Clock {
    val (tx, rx) = channel<(Int, Str)>(capacity: 3);
    val x = select {
        m = rx.recv() => m,
        _ = try tx.send((1, "one")) => none,
        _ = tx.send((1, "one")) catch {} => none,
        after(1s) => return,
        default => none,
    };
    for (n, s) in rx { println("{n} {s}"); }
}
"#;
    assert_snapshot!("body_waiting", bindings(good));
    let bad = r#"
@derive(Error, Debug) variant Bad { @{ msg: "odd" } Odd }
fn even(n: Int) -> Int fails Bad { if n % 2 == 1 { fail Bad.Odd } n }
fn no_clock(rx: Receiver<Int>) -> () {
    _ = timeout(1s) { 1 } catch 0;
    select { after(1s) => {}, _ = rx.recv() => {} }
}
fn not_durations(rx: Receiver<Int>) -> () with Clock {
    _ = timeout(5) { 1 } catch 0;
    _ = timeout() { 1 } catch 0;
    select { after("x") => {} }
}
fn unhandled() -> () with Clock {
    val a = timeout(1s) { even(1) };
    val b = timeout(1s) { try even(1) };
    val c = timeout(1s) { try even(1) } catch { TimedOut => 0 };
    val d = race { spawn even(1); spawn 2 };
}
fn races(c: Bool) -> () {
    race { println("no task"); spawn 1; }
    race { val t = spawn 1; }
    race { if c { spawn 1; } }
    race {}
    val x = race { spawn 1; spawn "text" };
    scope as s { race { s.spawn { 1 } }; }
}
fn selects(tx: Sender<Int>, rx: Receiver<Int>, xs: List<Int>) -> () with Clock {
    select { _ = sleep(1s) => {} }
    select { x = xs.len() => {}, default => {} }
    select { _ = rx.try_recv() => {}, default => {} }
    select { _ = tx.send(1) => {}, default => {} }
    select { _ = tx.send("x") catch {} => {}, default => {} }
    select { some(x) = rx.recv() => {}, default => {} }
    val y = select { _ = rx.recv() => 1, default => "text" };
    select {}
    select { default => {}, _ = rx.recv() => {}, default => {} }
}
fn ignored(f: fn() -> Int fails Bad) -> () {
    val n = f() catch {};
}
@derive(Error, Debug) variant Worse { @{ msg: "even" } Even(n: Int), @{ msg: "odder" } Odder }
fn worse() -> () fails Bad, Worse, Closed {}
fn braces(b: Worse) -> () {
    match b { Worse.Even { n } => {}, _ => {} }
    match 5 { Closed { x } => {} }
    worse() catch { Odd => {}, Even => {}, Odder => {}, Closed => {} };
    worse() catch { Bad => {}, Worse.Even(n) => println("{n}"), Closed => {} };
}
fn keep(own t: Time) -> Str => "{t - Time.from_unix(0)}";
"#;
    assert_snapshot!("body_waiting_errors", check(bad));
}

#[test]
fn undecided_types() {
    let bad = r#"variant Color { Red, Green }
variant Tree<T> { Leaf, Node(T) }
fn size<T>() -> Int => 1;
fn make<T: Default>() -> T => T.default();
fn all<T>(xs: List<T>) -> Int => 1;
fn bad() -> () with Stdio {
    val xs = [];
    val o = none;
    val m = [:];
    val t = Tree.Leaf;
    val f = fn(x) => x;
    val d = make();
    val r = ok(3);
    val e = [1].map(fn(i) => none);
    val (a, b) = (1, []);
    println(size());
    println(all([]));
    val s = size;
    for x in [] { println("{x}"); }
    match none { some(x) => println("some"), none => println("none") }
    println([] == []);
}
fn names() -> () {
    val c = .Red;
}
fn variants() -> () with Stdio {
    val c = .Red;
    match .Green { _ => println("") }
}
fn unmarked() -> () {
    val n = "1".parse();
}
fn tried() -> () {
    val n = try "1".parse();
}
fn wrong_set() -> () fails ParseFloatError {
    val n = try "1".parse();
}
// The error is known once `m` says what `n` is.
fn later() -> () {
    val n = try "1".parse();
    val m: Int = n;
    val o = "1".parse();
    val p: Int = o;
}
// One error is enough: `xs` could be a list of what `nope` gives.
fn other() -> () {
    val xs = [];
    val n = nope(xs);
}
val TEXT = comptime.embed_str("a.txt");
"#;
    assert_snapshot!("undecided_types", check(bad));
    // What follows decides the type.
    let good = r#"variant Color { Red, Green }
fn make<T: Default>() -> T => T.default();
fn first<T>(xs: List<T>, or: T) -> T => or;
fn good() -> List<Str> {
    mut xs = [];
    xs.push(1);
    mut o = none;
    o = some(2);
    mut m = [:];
    m["a"] = 1;
    val f = fn(x) => x * 2;
    val n: Int = f(3);
    val g = fn(x: Int) => x + 1;
    val c: Color = .Red;
    val d: Float = make();
    val k = first([], 1);
    val e = none == some(1);
    val p = panic("never");
    val out = [];
    out
}
"#;
    assert_eq!(check(good), "");
}

#[test]
fn borrows_and_copies() {
    let source = r#"struct V { n: Int }
fn f(mut a: Int) -> () {}
fn g(xs: List<Int>) -> List<Int> { &xs }
fn main() -> () {
    mut m: Map<Str, V> = ["x": V { n: 1 }];
    for mut (k, v) in m { k = "z"; }
    for mut e in m { }
    for e in m { }
    for (k, v) in m { v.n = 3; m.clear(); }
    if m["x"] is some(v) { println(v.n); }
    m["x"] = V { n: 3 };
    mut n = 1;
    mut o = &n;
    f(&n);
    match &n { _ => {} }
}
"#;
    assert_snapshot!("borrows_and_copies", check(source));
}

/// An arm of `catch` that names something outside the error set. It isn't a
/// name for every error.
#[test]
fn arms_outside_the_error_set() {
    let source = r#"@derive(Error, Debug)
variant A { @{ msg: "a" } A1, @{ msg: "b" } A2 }
@derive(Error, Debug)
variant D { @{ msg: "d" } D1 }
fn f() -> () fails A {}
fn g() -> () fails Error {}
fn main() -> () {
    f() catch { D => {}, e => {} }
    f() catch { D.D1 | .A1 => {}, e => {} }
    f() catch { .Nope => {}, _ => {} }
    f() catch { e: A => {} }
    f() catch { e @ D => {} }
    g() catch { A.A1 => {}, e => {} }
}
test "t" { expect_err(f(), D); }
"#;
    assert_snapshot!("arms_outside_the_error_set", check(source));
}

/// `x.name` without `(…)` on every kind of type.
#[test]
fn fields_that_do_not_exist() {
    let source = r#"variant W { Slow(Duration), No }
struct P { name: Str }
impl P { fn hi(self) -> () {} }
fn g<T: Show>(x: T) -> () { x.name; }
fn main() -> () {
    val a = 10.s;
    val b = 2.5.x;
    val c = "a".len;
    val n: Int = 5;
    val d = n.nope;
    val e = W.No.x;
    val f = main.x;
    val h = [1].first;
    val i = P { name: "a" }.hi;
    val j = SharedPtr.new(P { name: "a" }).name;
    val k = ["a": 1].keys;
}
"#;
    assert_snapshot!("fields_that_do_not_exist", check(source));
    let unknown = "fn main() -> () { val f = fn(x) => x.name; }\n";
    let method = "fn main() -> () { val f = fn(x) => x.hi(); }\n";
    let maybe = "fn main() -> () { val f = fn(x) => x?.name; }\n";
    let maybe_method = "fn main() -> () { val f = fn(x) => x?.hi(); }\n";
    let all = [unknown, method, maybe, maybe_method].map(check).concat();
    assert_snapshot!("members_of_unknown_types", all);
}

/// The variables of a property test have types that can be generated.
#[test]
fn property_tests() {
    let source = r#"import std/testing/gen;
struct File { name: Str }
test "fine" for (n: Int, (a, b): (Str, List<Bool>)) in any where n > 0 { expect(a.len() + n > 0 || b.is_empty()) }
test "one" for (n: Int) in any { expect(n == n) }
test "generator" for (a, b) in gen.range(0..3).map(fn(n) => (n, "x")) { expect(b.len() > a) }
test "no type" for n in any { expect(n == 1) }
test "no type of one" for (n: Int, m) in any { expect(n == 1) }
test "not generated" for (f: File, n: Int) in any { expect(f.name.len() == n) }
test "part" for (fs: List<File>) in any { expect(fs.is_empty()) }
@cases(10)
test "not a property" { }
@cases(10)
test "table" for n in [1, 2] { expect(n > 0) }
@cases(0)
test "no cases" for (n: Int) in any { expect(n == n) }
test "wrong type" for (n: Str) in gen.range(0..3) { expect(n == "") }
"#;
    assert_snapshot!("property_tests", check(source));
}

/// Where `map[key]` is a copy, its type has to have `Copy`.
#[test]
fn map_entries() {
    let source = r#"struct P { xs: List<Int>, n: Int, name: Str }
impl P {
    fn give(own self) -> Int => self.n;
    fn see(self) -> Int => self.n;
    fn grow(mut self) -> () { self.n += 1; }
}
fn fine(mut m: Map<Str, P>) -> Bool {
    match m["a"] { some(P { n: 1, .. }) => {}, some(_) | none => {} }
    if &m["a"] is some(mut p) { p.n = 1; }
    m["a"]?.grow();
    (m["a"]?.see() ?? 0) == (m["a"]?.n ?? 0) && (m["a"]?.name ?? "") == "" && (m["a"]) is none
}
fn copies(m: Map<Str, P>) -> () {
    val x = m["a"];
    match m["a"] { o => {} }
    match m["a"] { some(_) => {}, o => {} }
    _ = m["a"]?.xs;
    _ = m["a"]?.give();
    match (m["a"] ?? return) { p => {} }
    m["a"]?.grow();
}
fn places(mut m: Map<Str, Int>, n: Map<Str, Int>) -> () {
    match &m["a"] { mut o => {} }
    if &n["a"] is some(mut v) { v += 1; }
}
"#;
    assert_snapshot!("map_entries", check(source));
}

/// `&` before a value that is matched: its place has to be able to change.
#[test]
fn matched_places() {
    let source = r#"fn f() -> Option<Int> => some(1);
fn g(o: Option<Int>) -> () { match &o { some(mut v) => v += 1, none => {} } }
fn main() -> () { val x = some(1); match &x { some(mut v) => v += 1, none => {} }
  match &f() { some(mut w) => w += 1, none => {} } if &f() is some(mut z) { z += 1; } if &x is some(mut y) { y += 1; }
  mut o = some(1); if o is some(a) { a += 1; } if &o is some(b) { b += 1; }
  val r = SharedPtr.new(some(1)); if &r is some(mut c) { c += 1; }
}
"#;
    assert_snapshot!("matched_places", check(source));
}

#[test]
fn closure_patterns() {
    let source = r#"fn main() -> () {
    val xs = [(1, some("a"))];
    _ = xs.map(fn((a, b, c)) => a);
    _ = xs.map(fn((a, some(b))) => a);
    _ = xs.map(fn((a, _)) => { a += 1; a });
    _ = xs.fold(0, fn(sum, (a, _)) => sum + a);
    val f = fn((a, b)) => 1;
}
"#;
    assert_snapshot!("closure_patterns", check(source));
}

/// What doesn't convert, though the type implements `From` for something.
#[test]
fn literals_that_do_not_convert() {
    let source = r#"@derive(Eq, Debug)
struct Path { s: Str }
impl From<Str> for Path { fn from(own s: Str) -> Path => Path { s }; }
struct Num { n: Int }
impl From<Int8> for Num { fn from(own n: Int8) -> Num => Num { n: 1 }; }
impl From<Int16> for Num { fn from(own n: Int16) -> Num => Num { n: 2 }; }
struct Many { n: Int }
impl From<List<Str>> for Many { fn from(own n: List<Str>) -> Many => Many { n: 1 }; }
impl From<List<Int>> for Many { fn from(own n: List<Int>) -> Many => Many { n: 2 }; }
fn take(p: Path) -> () {}
fn change(mut p: Path) -> () {}
fn same<T: Eq>(a: T, b: T) -> Bool => a == b;
fn main() -> () {
    val name = "a";
    take(name);
    take(5);
    change("a");
    val n: Num = 5;
    val m: Many = ["a"];
    println("{same(Path { s: "a" }, "a")} {same("a", Path { s: "a" })}");
    match Path { s: "x" } { "x" => {}, _ => {} }
    take(if true { name } else { "b" });
    val many: List<Path> = [name, "b"];
    val r: SharedPtr<Path> = "x";
}
"#;
    assert_snapshot!("literals_that_do_not_convert", check(source));
}

/// `m[key] = value` takes a value of the map, not the `Option` that `m[key]`
/// is when it is read.
#[test]
fn assigned_entries() {
    let source = "fn main() -> () {
    mut m: Map<Str, Int> = [:];
    m[\"a\"] = 1;
    m[\"b\"] = none;
    m[\"c\"] = some(2);
    m[\"d\"] = \"x\";
}
";
    assert_snapshot!("assigned_entries", check(source));
}

#[test]
fn numbers_that_do_not_fit() {
    let source = r#"
struct Pair { small: UInt8, big: Int }
fn take(a: Int16) -> () {}
val LIMIT: UInt8 = 0x100;
fn fits() -> () {
    val a: Int8 = -128;
    val b: Int = -9223372036854775808;
    val c: UInt = 18446744073709551615;
    val d: UInt = -0;
    val e: UInt128 = 340282366920938463463374607431768211455;
    val f: Int128 = -170141183460469231731687303715884105728;
    mut later = 200;
    later = c;
    if a is -128..=127 { take(0x7fff); }
}
fn wrong() -> () {
    val a: Int8 = 128;
    val b: UInt = -1;
    val c = 9223372036854775808;
    val d = [1, 2, -9223372036854775809];
    val e = Pair { small: 256, big: 1 };
    val f = UInt(18446744073709551615);
    val g: UInt128 = 340282366920938463463374607431768211456;
    take(-32769);
    take(1_000_000);
    if a > 300 {}
    match a { 200 => {}, -129..=5 => {}, _ => {} }
    val h = fn(x: UInt8) => x + 256;
    val large = 1e400;
    val small: Float32 = -1e60;
    val long = -106752d;
    if small is 0.0..=1e60 {}
}
fn fractions() -> () {
    val a: Float32 = 3.4e38;
    val b = 1.7976931348623157e308;
    val c = -106751d;
}
"#;
    assert_snapshot!("numbers_that_do_not_fit", check(source));
}

/// `@must_use`, `@deprecated`, and attributes with wrong arguments, on the
/// wrong item or not built yet.
#[test]
fn attributes_of_the_compiler() {
    let source = r#"@must_use
fn begin(n: Int) -> Int => n;
@must_use
fn risky(n: Int) -> Int fails Error => n;
struct Tx { id: Int }
impl Tx {
    @{ must_use }
    fn commit(own self) -> Bool => true;
}
@deprecated("use `begin`")
fn old(n: Int) -> Int => n;
@deprecated("use `Tx`")
struct OldTx { id: Int }
@deprecated("gone")
fn older(t: OldTx) -> Int => old(t.id);
variant Color { Red, @deprecated("use Red") Crimson }
struct P { x: Int, @deprecated("use x") y: Int }
fn take(t: OldTx) -> Int => t.id;
fn uses() -> () fails Error {
    begin(1);
    (begin(2));
    _ = begin(3);
    try risky(1);
    risky(1) catch { _ => 2 };
    if true { begin(1); }
    val t = Tx { id: 1 };
    t.commit();
    old(1);
    val f = old;
    _ = f(2);
    val c = Color.Crimson;
    match c { .Red => {}, .Crimson => {} }
    val p = P { x: 1, y: 2 };
    val y = p.y;
}
@inline(sometimes)
fn a() -> () {}
@cold(1)
fn b() -> () {}
@deprecated
fn c() -> () {}
@internal
fn d() -> () {}
@tailrec(yes)
fn e() -> () {}
@{ inline: never, deprecated: "x y" }
fn ok() -> () {}
@repr(nonsense)
variant E1 { A }
@repr(C)
struct E2 { a: Int }
@repr(Int)
struct E3 { a: Int }
@repr(Int)
variant E4 { A = 3, B = 2, C }
@repr(Int)
variant E5 { A(Int) }
variant E6 { A = 1 }
@repr(Int)
variant E8 { A = -2, B, C = -1 }
@repr(Int)
variant E9 { A = -9223372036854775808, B = 9223372036854775807 }
@repr(Int)
variant E10 { A = -9223372036854775809 }
@secret
struct E7 { a: Int }
@extern_callback(c)
fn on_event() -> () {}
@derive(Debug, Copy, Debug)
struct E11 {}
"#;
    assert_snapshot!("attributes_of_the_compiler", check(source));
}

/// The operators on bits take whole numbers, and `&&`, `||` and `!` take
/// `Bool`s.
#[test]
fn operators_on_bits() {
    let source = r#"
fn main() -> () {
    val (a, b, x, s) = (true, 1.5, 7, "s");
    val small: UInt8 = 1;
    val fine: UInt8 = small | 2 & ~small << x;
    val f = fn(n) => n ^ 1;
    val g: Int = f(3);
    val e1 = a & a;
    val e2 = ~a;
    val e3 = b | 2.0;
    val e4 = s ^ s;
    val e5 = small & x;
    val e6 = small >> small;
    val e7: Float = 1 << 2;
    val e8 = x && a;
    val e9 = !x;
    mut m = 1.5;
    m &= 1.0;
    m <<= 1;
}
"#;
    assert_snapshot!("operators_on_bits", check(source));
}

/// `-x` asks for `Neg`, which numbers without a sign don't have. A literal
/// with its minus is one number instead.
#[test]
fn minus_without_a_sign() {
    let source = r#"
fn main() -> () {
    val small: UInt8 = 1;
    val e1 = -small;
    val late = 3;
    val e2: UInt8 = -late;
    val e3: UInt8 = -(1);
    val e4: UInt8 = -1;
    val f = fn(n) => -n;
    val e5: UInt = f(3);
    val fine: Int8 = -128;
    val g = fn(n) => -n;
    val h: Int = g(3);
    val i = -(1 + 2);
    val j = - -2.5;
}
"#;
    assert_snapshot!("minus_without_a_sign", check(source));
}

/// `Never` decides an open type only when nothing else does.
#[test]
fn never_in_a_branch() {
    let source = r#"
fn show<T: Show>(x: T) -> T => x;
fn main() -> () {
    val c = true;
    val a = show(if c { 1 } else { panic("no") });
    val b = show(if c { panic("no") } else { "text" });
    val d = show(match c { false => panic("no"), true => 2.5 });
    val e = [if c { 'a' } else { unreachable() }];
    val f = [panic("no"), 1];
    val g = some(if c { panic("no") } else { 1 });
    val h = show(panic("only"));
}
"#;
    assert_snapshot!("never_in_a_branch", check(source));
    assert_snapshot!("never_in_a_branch_types", bindings(source));
}

/// The type expected of a call isn't that of the function that it calls.
#[test]
fn call_of_a_result() {
    let source = r#"
fn show<T: Show>(x: T) -> T => x;
fn make(n: Int) -> fn() -> Int => fn() => n;
fn twice(n: Int) -> fn() -> fn() -> Int => fn() => make(n);
fn main() -> () {
    val a = show(make(1)());
    val b = show(twice(1)()());
    val c = [make(1)(), 2];
    val d: Option<Int> = make(1)();
    val e = show((make(1))());
    val wrong: Str = make(1)();
}
"#;
    assert_snapshot!("call_of_a_result", check(source));
    assert_snapshot!("call_of_a_result_types", bindings(source));
}

/// Programs that random changes made, and that were accepted.
#[test]
fn found_at_random() {
    let source = r#"
trait T { fn a(self) -> Int; }
struct No(Int);
derive Mark(ty: Type) -> Impl { quote { impl T for {ty} { fn a(self) -> Int => 1; } } }
val A = B;
val B = println;
fn main() -> () {
    val f = fn() => fail "text";
    val g = fn() => fail No(1);
    val n = 3;
    if n is some(_) {}
    val (a, b) = 10;
    match 2 { 1 => {} }
    match 2 { .One(x) => {}, _ => {} }
    val c = "{Int()} {UInt8(1, 2)}";
    mut (d, e);
    val h;
    val j = Spawner;
    val k = println +% 1;
    scope { comptime spawn {}; }
    val l = Mark;
    val m = Self { a: 1 };
    using (Stdio, Stdio) = 3 {}
    val o = "{Int {}:?} {No {}} {Str { a: 1 }}";
}
"#;
    assert_snapshot!("found_at_random", check(source));
}

/// Only the name of a derive can stand in `@derive(…)`.
#[test]
fn no_derives() {
    let source = r#"
@derive(List<Int>, Debug) struct A {}
@derive(5) struct B {}
@derive(Debug<Int>, a.B) variant C { D }
"#;
    assert_snapshot!("no_derives", check(source));
}

/// The arguments of a type are checked wherever the type stands: in an alias
/// that has it further inside, around an alias, and only once.
#[test]
fn bounds_and_aliases() {
    let source = r#"
struct No {}
struct Shown<T: Show> { value: T }
type Many<T> = List<Option<Shown<T>>>;
type All<T> = List<T>;
type Only<T: Show> = (T, Int);
fn behind(a: Many<No>, b: Many<Int>) -> () {}
fn around(a: Shown<All<No>>) -> () {}
fn once(a: List<Only<No>>, b: (Only<No>, Int)) -> () {}
"#;
    assert_snapshot!("bounds_and_aliases", check(source));
}

/// The program has no types as values when it runs.
#[test]
fn types_at_run_time() {
    let source = r#"
struct User { id: Int }
fn count(t: Type) -> Int => t.fields().len() + more([t]);
fn more(ts: List<Type>) -> Int => ts.map(fn(t) => t.fields().len()).sum();
val AT_FIRST: Int = count(User);
fn main() -> () {
    val good = comptime count(User);
    count;
    val n = count(User);
    val m = more([]);
}
fn closure() -> () { val g = fn(t: Type) => 1; }
fn value() -> () { val f: fn(Type) -> Int = count; }
"#;
    assert_snapshot!("types_at_run_time", check(source));
}

/// A type isn't a length, and a module that doesn't exist yet is neither a
/// type nor a length. Both were accepted.
#[test]
fn what_is_no_length() {
    let source = r#"
struct Grid<T, comptime N: Int> { cells: [T; T], fine: [T; N] }
impl<T, comptime N: Int> Grid<T, N> { fn row(self) -> [Int; T] => self.row(); }
fn same<T, comptime N: Int>(own x: [T; N]) -> [T; N] => x;
struct Missing(List<log>, [Int; log], List<log.Level>);
fn main() -> () { }
"#;
    assert_snapshot!("what_is_no_length", check(source));
}

/// The arms of the `catch` say nothing about the variant of `.B`. It was
/// accepted, because the name `n` has no type here.
#[test]
fn variant_before_a_catch() {
    let source = r#"
variant Bad { A(n: Int), B }
fn main() -> () { println("{.B catch { .A(n) => n, .B => 0 }}"); }
"#;
    assert_snapshot!("variant_before_a_catch", check(source));
}

/// A default that never gives a value says nothing about the variant of `.B`.
/// Both were accepted.
#[test]
fn unknown_before_a_default() {
    let source = r#"
@derive(Error, Debug) variant Bad { @{ msg: "a" } A(n: Int), @{ msg: "b" } B }
fn failing() -> Int fails Bad { fail .B ?? return 3; }
fn never() -> Int { val x = .B ?? return 3; 4 }
"#;
    assert_snapshot!("unknown_before_a_default", check(source));
}

/// `x[…]` is chosen by the number of parameters. The second one of two alike
/// was ignored without a word.
#[test]
fn subscripts_alike() {
    let source = r#"
struct A { n: Int }
impl A {
    subscript (self, i: Int) -> Int { yield self.n; }
    subscript (self, i: Int, j: Int) -> Int { yield self.n; }
    subscript (self, s: Str) -> Int { yield self.n; }
}
impl A { subscript (self, a: Bool, b: Bool) -> Int { yield self.n; } }
struct Id<T> { x: T }
impl Id<Int> { subscript (self, i: Int) -> Int { yield self.x; } }
impl Id<Str> { subscript (self, i: Int) -> Str { yield self.x; } }
impl<T> Id<T> { subscript (self, a: Int, b: Int) -> T { yield self.x; } }
"#;
    assert_snapshot!("subscripts_alike", check(source));
}

/// A `subscript` returns nothing, whatever it yields. `return` was checked
/// against the type of what it yields.
#[test]
fn returns_in_a_subscript() {
    let source = r#"
struct A { n: Int, o: Option<Int> }
struct B(A);
struct C(A);
struct D(A);
struct E(A);
struct F(A);
impl A { subscript (self, i: Int) -> Int { yield self.n; if i == 1 { return; } discard(i); } }
impl B { subscript (self, i: Int) -> Int { yield self.0.n; return (); } }
impl C { subscript (self, i: Int) -> Int { yield self.0.n; return 5; } }
impl D { subscript (self, i: Int) -> Int { yield self.0.n; val f = fn() -> Int { return 5; }; discard(f()); } }
impl E { subscript (self, i: Int) -> Option<Int> { yield self.0.o; return self.0.o; } }
impl F { subscript (self, i: Int) -> Str { yield self.0.n; } }
"#;
    assert_snapshot!("returns_in_a_subscript", check(source));
}

/// A type parameter, an associated type and a function type have values, so
/// a `match` without an arm doesn't cover them.
#[test]
fn matches_without_an_arm() {
    let source = r#"
variant Void {}
trait Makes { type Out; }
fn a<T>(own x: T) -> T => match x { };
fn b<T: Makes>(own x: T.Out) -> Int => match x { };
fn c(x: fn() -> Int) -> Int => match x { };
fn d<T>(own x: Option<T>) -> Int => match x { some(y) => match y { }, none => 3 };
fn e<T>(own x: T) -> Int => match x { y if true => 1 };
fn fine(own x: Void, own y: Never) -> Int { if true { match x { } } else { match y { } } }
fn main() -> () {}
"#;
    assert_snapshot!("matches_without_an_arm", check(source));
}

/// Patterns, alternatives and ranges that never match, and fields that a
/// pattern names in a wrong way.
#[test]
fn patterns_without_a_meaning() {
    let source = r#"
variant Pay { Cash, Two(Int, Int), Card(name: Str, cents: Int) }
variant Coin { Cash, Paper }
struct P { x: Int, y: Int }
fn alternatives(n: Int, s: Str, own o: Option<Int>) -> Bool =>
    n is 1 | 1 || n is 1..=9 | 4 || s is "a" | "\u{61}" || o is some(2 | _ | 3) || n is _ | _;
fn both(n: Int) -> Int => match n { 1 | 1 => 1, 1 => 2, _ => 3 };
fn ranges(n: Int, c: Char) -> Bool =>
    n is 5..1 || n is 5..5 || n is 5..=5 || c is 'b'..='a' || n is -1..=-2;
fn texts(s: Str) -> Int => match s { "a" => 1, "\u{61}" => 2, _ => 3 };
fn parentheses(own p: Pay) -> Bool => p is .Cash() || p is Cash() || p is Pay.Cash();
fn other(own p: Pay) -> Bool => p is Coin.Cash || p is Coin.Paper || p is Pay.Cash;
fn twice(own p: Pay, q: P) -> Int {
    if q is P { x: a, x: b, .. } { return a; }
    if p is .Card(name: _, name: _, ..) { return 1; }
    if p is .Card(_, name: _, ..) { 2 } else { 3 }
}
fn main() -> () {}
"#;
    assert_snapshot!("patterns_without_a_meaning", check(source));
}

/// The patterns of a `match` that cover every value together.
#[test]
fn patterns_that_cover_all() {
    let source = r#"
fn bytes(b: UInt8) -> Int => match b { 0..=99 => 1, 100..=255 => 2 };
fn one_missing(b: UInt8) -> Int => match b { 0..=99 => 1, 101..=255 => 2 };
fn signed(b: Int8) -> Int => match b { -128..0 => 1, 0..=127 => 2 };
fn chars(c: Char) -> Int => match c { '\0'..='\u{D7FF}' => 1, '\u{E000}'..='\u{10FFFF}' => 2 };
fn pairs(p: (UInt8, Bool)) -> Int => match p { (0..=99, _) => 1, (100..=255, true) => 2 };
fn lists(xs: List<Bool>) -> Int =>
    match xs { [] | [_] | [true, false] | [_, true, ..] | [.., false, _] => 1 };
fn both_ends(xs: List<Bool>) -> Int =>
    match xs { [] | [_] => 0, [true, ..] => 1, [.., false] => 2, [false, .., true] => 3 };
fn main() -> () {}
"#;
    assert_snapshot!("patterns_that_cover_all", check(source));
}

/// Messages that were hard to understand in the trial of the memory model.
#[test]
fn clearer_messages() {
    let source = r#"
struct P { a: Int }
fn main() -> () {
    val row = ["a", "b"];
    for i, cell in row { println("{i} {cell}"); }
    mut m: Option<Option<Str>> = none;
    m = "x";
    BytesBuilder.new().write_u8(1);
    if '1'.is_digit() || "a".to_uppercase() == "A" || row.length() > row.lenn() {}
    val c = row.nothing_like_it();
}
"#;
    assert_snapshot!("clearer_messages", check(source));
    // Only without another error, which could be the reason.
    let source = r#"
fn use_it<A>(f: fn(A) -> Int, a: A) -> Int => f(a);
fn main() -> () {
    val i = use_it(fn(x) => match x { [y, ..] => y, _ => 0 }, 3);
}
"#;
    assert_snapshot!("pattern_on_an_open_type", check(source));
}

/// A type that implements a trait twice: which `Out` it is.
#[test]
fn implemented_twice() {
    let source = r#"
trait Join<R = Self> { type Out = Self; fn join(self, other: R) -> Self.Out; }
struct M { n: Int }
impl Join for M { fn join(self, other: M) -> M => M { n: 1 }; }
impl Join<Int> for M { type Out = Int; fn join(self, other: Int) -> Self.Out => 1; }
fn f<T: Join<Int>>(t: T) -> T.Out => t.join(4);
fn g<T: Join + Join<Int>>(t: T) -> () { val a = t.join(4); }
fn main() -> () {
    val a: M = M { n: 1 }.join(2);
    val b: Int = M { n: 1 }.join(M { n: 2 });
    val c: M = f(M { n: 1 });
    val d: Option<Int> = f(M { n: 1 });
}
"#;
    assert_snapshot!("implemented_twice", check(source));
}

/// What stands where a trait or a value belongs.
#[test]
fn not_a_trait_or_a_value() {
    let source = r#"
trait A {}
impl (A, A) for Str {}
impl [A; 2] for Int {}
fn f<E>() -> () { val a = E(1); E; }
trait Put { type Item; }
struct H<T>(T);
impl<T: Put> T.Item for H<T> {}
fn g<T: Put, U: T.Item>(u: U) -> () {}
trait Own: Self.Item { type Item; }
trait Same { fn same<T: Self>(self, x: T) -> (); }
fn main() -> () {
    val a = panic("x").len();
    val b = panic("x")[0];
    for x in panic("x") {}
}
"#;
    assert_snapshot!("not_a_trait_or_a_value", check(source));
}

/// A literal that several traits have a method for, with none for `Int`.
#[test]
fn literal_with_several_traits() {
    let source = r#"
trait A { fn go(self) -> Int; }
trait B { fn go(self) -> Int; }
struct L<T> { v: List<T> }
impl A for Str { fn go(self) -> Int => 1; }
impl B for Int32 { fn go(self) -> Int => 2; }
impl A for L<Int> { fn go(self) -> Int => 1; }
impl B for L<Str> { fn go(self) -> Int => 2; }
fn main() -> () {
    val a = 1.go();
    mut l = L { v: [] };
    val b = l.go();
    l.v.push("a");
}
"#;
    assert_snapshot!("literal_with_several_traits", check(source));
}

/// What was accepted, and then stopped a later stage.
#[test]
fn stopped_later() {
    let source = r#"
struct D { n: Int }
fn total<I: Iterator<Item = Int>>(own it: I) -> Int => 1;
fn main() -> () {
    val v = total;
    println(v(["a"].iter()));
    val a = [Int.try_from][0]("1");
    mut sum = 0;
    comptime [1, 2].iter().for_each(fn(x) { sum += x; });
    val m: Map<Str, D> = Map.new();
    println("{try m["b"] is none}");
    val n = 1;
    val d = comptime D { n };
    val f = comptime { val g = fn[n]() => 1; g() };
}
"#;
    assert_snapshot!("stopped_later", check(source));
    let source = "fn main() -> () { println(.Many([.Leaf(1), .Leaf])); }";
    assert_snapshot!("nested_variants", check(source));
}

/// The parameters of a contract, and what a condition can't do.
#[test]
fn conditions() {
    let source = r#"
contract twice(n: Int, n: Int) = n > 0;
contract above(n: Int, least: Int = "a") = n > least;
contract tried(o: Option<Bool>) = try o;
struct S { n: Int }
impl S { contract has(self, least: Int = "a") = self.n > least; }
trait T { fn f(self, n: Int) -> Int; }
impl T for S { fn f(self, n: Int) -> Int requires n > 0 => n; }
fn g(result: Int) -> Int ensures result > 0 => 1;
fn main() -> () {}
"#;
    assert_snapshot!("conditions", check(source));
}

/// Errors that can't leave, stand twice or never match, and a `try` after another error.
#[test]
fn errors_that_do_not_fit() {
    let source = r#"
@derive(Error, Debug) @{ msg: "a" } struct A { n: Int }
@derive(Error, Debug) @{ msg: "load", source: cause } struct Load { cause: A, n: Int }
@derive(Error, Debug) @{ msg: "fetch", source: 0 } struct Fetch(A);
@derive(Error, Debug) @{ msg: "whole" } variant Whole { @{ msg: "x" } X }
fn a() -> Int fails A => 1;
fn twice() -> () fails A, A {}
fn default(n: Int = try a()) -> Int fails A => n;
fn no_from() -> Int fails Load => try a();
fn positional() -> Int fails Fetch => try a();
fn dead() -> Int => a() catch { A { n: 1 } | A { n: 1 } => 1, _ => 2 };
fn in_text() -> Int fails Error => try a() context "x {a()}";
fn no_error() -> Int fails Error => fail 1;
fn not_listed() -> Int fails A => fail 1;
fn unknown() -> Int fails Missing => 1;
fn after_unknown() -> Int => (try unknown()) + (unknown() catch 1);
fn needless() -> Int fails A => try 1;
fn both(own r: Result<Int, A, Fetch>) -> Int fails A, Fetch => match r { ok(n) => n, err(e) => fail e };
fn main() -> () { val o = some(1); val f = fn() => try o; }
"#;
    assert_snapshot!("errors_that_do_not_fit", check(source));
}

/// Names of associated types that a type doesn't have.
#[test]
fn no_such_associated_type() {
    let source = r#"
trait Make { type Out; fn make(self) -> Self.Out; fn other(self) -> Self.Oof; }
struct A { n: Int }
impl Make for A { type Out = Int; fn make(self) -> Self.n => self.n; }
trait Join<R = Self> { type Out = Self; fn join(self, r: R) -> Self.Out; }
impl Join for A { fn join(self, r: A) -> A => A { n: 1 }; }
impl Join<Int> for A { type Out = Str; fn join(self, r: Int) -> Self.Out => ""; }
impl Missing for A { type Msg = Int; fn go(self) -> Self.Msg => 1; }
struct B { a: A.Zz, b: List<A.Out> }
fn f<T: Make>(a: T.Out, b: T.Item, c: T.Out.Part) -> () {}
type Of<T> = T.Item;
fn g<T: Iterator>(a: Of<T>, b: Of<A>) -> () { val x: List<T.Out> = []; }
"#;
    assert_snapshot!("no_such_associated_type", check(source));
    let source = r#"
trait M { type Out; fn m(self) -> Self.Out; }
trait N { type Out; fn n(self) -> Self.Out; }
struct A;
impl N for A { type Out = Str; fn n(self) -> Str => "n"; }
impl M for A { type Out = Int; fn m(self) -> Int => 1; }
struct V;
impl Add for V { fn add(self, o: V) -> V => V; }
impl Sub for V { fn sub(self, o: V) -> V => V; }
fn same(v: V.Output) -> V => v;
fn one(a: A.Out) -> () {}
fn both<T: M + N>(t: T, u: T.Out) -> () { println("{t.m()}"); }
"#;
    assert_snapshot!("declared_by_two_traits", check(source));
}

/// Code that was accepted, with a part whose type wasn't known.
#[test]
fn accepted_by_mistake() {
    let source = r#"
struct D { n: Int }
impl D {
    fn m() -> () { val a = Self; val b = [Self; 2]; println(Self); }
}
fn pick(loud: log) -> Int => 1;
fn main() -> () {
    val t = true;
    val a = loop { break if t { 1 } else { break "a" }; };
    val b = out: loop { break out if t { 1 } else { break out false }; };
    mut c = [0; 20];
    parallel(chunk: i) for i in 0..20 { c[i] = i; }
    val e = Str {};
    val f = List<Int> {};
    match "a" { Str {} => {} }
    _ = 1;
    _ *= 10;
    val (_, g) = (1, 2);
    println(_ + g);
}
"#;
    assert_snapshot!("accepted_by_mistake", check(source));
    // Which type the block is for would depend on the block.
    let source = r#"
trait Put { type Item; fn put(self) -> Int; }
trait Show { fn show(self) -> Str; }
struct A { n: Int }
struct B { n: Int }
impl Put for A.Item { type Item = Int; fn put(self) -> Int => 1; }
impl Put for B { type Item = Int; fn put(self) -> Int => 1; }
impl Show for B.Item { fn show(self) -> Str => "b"; }
impl<T: Put> Show for T.Item { fn show(self) -> Str => "t"; }
impl Show for List<B.Item> { fn show(self) -> Str => "list"; }
fn main() -> () { println([1].show()); }
"#;
    assert_snapshot!("impl_for_an_associated_type", check(source));
}

/// What is done with a value whose type a later call decides.
#[test]
fn operators_on_an_open_type() {
    let program = |body: &str| {
        check(&format!(
            "struct N {{ n: Int }}\nfn main() -> () {{\n    {body}\n}}\n"
        ))
    };
    let mut out = String::new();
    for body in [
        // The type is needed at once.
        r#"val f = fn(x) => x + "a"; println(f("b"));"#,
        "val f = fn(x) => x[0]; println(f([1]));",
        "val f = fn(x) { for y in x {} }; f([1]);",
        "val f = fn(x) => x(); println(f(fn() => 1));",
        // Only the requirement waits.
        "val f = fn(x, y) => x < y; f(N { n: 1 }, N { n: 2 });",
        "val f = fn(x) => 1 in x; f(5);",
        r#"val f = fn(x) => -x; f("a");"#,
        r#"val f = fn(x) => "{x}"; f(N { n: 1 });"#,
        r#"val f = fn(x, y) => x < y && "{x}" == "a"; f("a", "b"); val g = fn(x) => -x; g(1);"#,
    ] {
        out += &program(body);
        out += "----\n";
    }
    assert_snapshot!("operators_on_an_open_type", out);
}

/// A call whose error type is the type of one of its arguments.
#[test]
fn open_error_types() {
    let head = "fn g<E>(own e: E) -> () fails E { fail e; }\n";
    let bad = r#"fn number() -> () { g(1.5); }
fn sent() -> () { try g(1); }
fn later() -> () {
    mut xs = [];
    if xs.pop() is some(x) { g(x) catch e {}; }
    xs.push(1);
}
"#;
    assert_snapshot!("open_error_types", check(&format!("{head}{bad}")));
    let good = r#"fn number() -> () with Stdio {
    g(1.5) catch e { println("{e}"); };
    g(1) catch e { val b: Byte = e; println("{b}"); };
}
"#;
    assert_eq!(check(&format!("{head}{good}")), "");
}

#[test]
fn tuple_struct_patterns() {
    let bad = r#"struct Rgb(Int, Int, Int);
struct Point { x: Int, y: Int }
fn count(c: Rgb) -> Int => match c { Rgb(1, _) => 1, Rgb(1, 2, 3, 4) => 2, _ => 3 };
fn cover(c: Rgb) -> Int => match c { Rgb(1, ..) => 1 };
fn part(c: Rgb) -> Int => match c { Rgb(1, 2, _) => 1, Rgb(1, _, _) => 2, Rgb(_, _, 3) => 3 };
fn braces(p: Point) -> Int { val Point(x, y) = p; x + y }
fn other(c: Rgb) -> Int => match c { Point(x, _) => x, _ => 0 };
fn named(c: Rgb) -> Int { val Rgb(red: r, ..) = c; r }
"#;
    assert_snapshot!("tuple_struct_patterns", check(bad));
}

/// `try e` for an `Option` is the value in it, also where nothing else says
/// which type is wanted.
#[test]
fn try_without_a_known_type() {
    let source = r#"
fn number() -> Option<Int> => some(1);
fn same<T>(own t: T) -> T => t;
fn first() -> Option<Int> {
    val a = [try number()];
    val b = same(try number());
    val c = same([try number(), try same(number())]);
    val wrong: List<Str> = [try number()];
    some(a[0] + b + c[1])
}
fn second() -> Int fails Error => 1;
fn third() -> Int fails Error {
    val a = [try second()];
    a[0] + same(try second())
}
fn both(c: Bool) -> Option<Int> fails Error {
    val a: Int = if c { try same(number()) } else { try same(second()) };
    some(a)
}
"#;
    assert_snapshot!("try_without_a_known_type", check(source));
    assert_snapshot!("try_without_a_known_type_types", bindings(source));
}

/// An operator whose left side leaves says nothing about its right side, and
/// what is expected of the result says nothing about the left side.
#[test]
fn operands_and_what_is_expected() {
    let good = r#"struct Money { cents: Int }
impl Add for Money {
    type Output = Str;
    fn add(self, other: Money) -> Str => "{self.cents + other.cents}";
}
fn leaves() -> () { val a = { return; } == 1; }
fn less() -> () { val a = { return; } < "a"; }
fn plus() -> () { val a = { return; } + 1; }
fn bits() -> () { val a = { return; } & 1; }
fn inside() -> () { val a = { return; } in [1]; }
fn unused(c: Bool) -> () { (if c { 10 } else { 1 }) + 2; ({ 1 }) * 2; -(if c { 7 } else { 1 }); }
fn other(c: Bool) -> () { (if c { some(1) } else { none }) ?? 2; }
fn negative(c: Bool) -> Int8 => -(if c { 7 } else { 1 });
fn sum(c: Bool, a: Money, b: Money) -> Str => (if c { a.copy() } else { b.copy() }) + b;
fn small(c: Bool) -> Int8 => (if c { 10 } else { 1 }) + 2;
fn half(c: Bool) -> Float => (if c { 10.5 } else { 1.0 }) / 2.0;
"#;
    let good = good.replace("struct Money", "@derive(Copy)\nstruct Money");
    assert_eq!(check(&good), "");
    let bad = r#"fn into() -> () { mut a = { return; }; a = 1; }
fn wide(c: Bool) -> Int8 => (if c { 1000 } else { 1 }) + 2;
fn mixed(c: Bool) -> () { (if c { 10 } else { 1 }) + "a"; }
"#;
    assert_snapshot!("operands_and_what_is_expected", check(bad));
}
