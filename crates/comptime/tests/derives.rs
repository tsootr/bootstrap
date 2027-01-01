//! Derives written in Tsootr, and `quote`.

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
fn derives() {
    let out = all(&[
        (
            "columns",
            r##"
trait Columns { fn columns() -> List<Str>; }
/// Columns
export derive Columns(ty: Type) -> Impl
    attrs { column: Option<Str> = none, skip: Bool = false }
{
    val names = ty.fields()
        .filter(fn(f) => !f.has_attr("skip"))
        .map(fn(f) => f.attr("column") ?? f.name.copy());
    quote {
        impl Columns for {ty} {
            fn columns() -> List<Str> => {names};
        }
    }
}

@derive(Columns)
struct Customer {
    id: Int,
    @column("email_address") email: Str,
    @skip cache: Option<Str>,
}
fn main() -> () {
    println(Customer.columns().join(", "));
}
"##,
        ),
        (
            "a variant, a generic type and inherent methods",
            r##"
trait Problem { fn status(self) -> Int; fn hidden(self) -> List<Str>; }
export derive Problem(ty: Type) -> Impl
    attrs { status: Int = 500, private: List<Field> = [] }
{
    val arms = ty.cases().map(fn(v) => quote {
        {v.pattern()} => {v.attr("status")},
    });
    val hidden = ty.cases().map(fn(v) => quote {
        {v.pattern()} => {v.attr("private").map(fn(f) => f.name.copy())},
    });
    quote {
        impl Problem for {ty} {
            fn status(self) -> Int { match self { {arms} } }
            fn hidden(self) -> List<Str> { match self { {hidden} } }
        }
    }
}
val NOT_FOUND = 400 + 4;
@derive(Problem, Debug)
variant ApiError {
    @{ status: NOT_FOUND, private: [id] }
    NotFound(id: Int),
    @status(422)
    Invalid(Str),
    Other,
}
trait Describe { fn describe(self) -> Str; }
derive Describe(ty: Type) -> Impl {
    val name = ty.name();
    val lines = ty.fields().map(fn(f) => quote { out.push("{indent()}{self.{ident(f.name)}.describe()}"); });
    val _ = lines;
    quote {
        impl Describe for {ty} {
            fn describe(self) -> Str {
                mut out: List<Str> = [{name}];
                {ty.fields().map(fn(f) => quote { out.push(self.{ident(f.name)}.describe()); })}
                out.join(" ")
            }
        }
        impl {ty} { fn made_by() -> Str => {"derive \"{name}\""}; }
    }
}
fn indent() -> Str => "";
impl Describe for Int { fn describe(self) -> Str => "{self}"; }
impl Describe for Str { fn describe(self) -> Str => self.copy(); }
@derive(Describe)
struct Pair<A, B: Copy> { a: A, b: B }
@derive(Describe)
struct Outer { p: Pair<Int, Str>, n: Int }
fn main() -> () {
    for e in [ApiError.NotFound(3), ApiError.Invalid("x"), ApiError.Other] {
        println("{e:?} {e.status()} {e.hidden()}");
    }
    val o = Outer { p: Pair { a: 1, b: "two" }, n: 3 };
    println(o.describe());
    println(Outer.made_by());
    println(Pair<Int, Int>.made_by());
}
"##,
        ),
        (
            "types and fields as code",
            r##"
trait Build { fn build() -> Self; fn kinds() -> List<Str>; }
derive Build(ty: Type) -> Impl {
    val parts = ty.fields().map(fn(f) => part(f));
    val kinds = ty.fields().map(fn(f) => "{f.ty}");
    quote { impl Build for {ty} {
        fn build() -> Self => Self { {parts} };
        fn kinds() -> List<Str> => {kinds};
    } }
}
comptime fn part(f: Field) -> Code => quote { {ident(f.name)}: {f.ty}.default(), };
@derive(Build, Debug)
struct Deep<T: Default> { a: Int, b: List<Str>, c: Option<T>, d: (Int, Str), e: Map<Str, List<Int>>, f: T }
impl Build for Bool { fn build() -> Self => true; fn kinds() -> List<Str> => []; }
impl Build for Int { fn build() -> Self => 1; fn kinds() -> List<Str> => []; }
fn main() -> () { val d: Deep<Bool> = Deep.build(); println("{d:?} {Deep<Int>.kinds()}"); }
"##,
        ),
        (
            "values as code",
            r##"
variant Level { Low, High(n: Int) }
@derive(Copy) struct Pos { x: Int, y: Int }
struct Name(Str);
trait Shown { fn all() -> List<Str>; }
derive Shown(ty: Type) -> Impl {
    val parts = [
        value(-3), value(2.5), value(true), value('q'), value("a \"b\" {{c}}\n"), value(3s),
        value(()), value((1, "t")), value([1, 2]), value(some(Level.High(2))), value(Pos { x: 1, y: -2 }), value(Name("n")),
    ];
    quote { impl Shown for {ty} { fn all() -> List<Str> => [{parts}]; } }
}
comptime fn value<A>(x: A) -> Code => quote { shown({x}), };
fn shown<A: Debug>(x: A) -> Str => "{x:?}";
impl Debug for Level { fn debug(self) -> Str => match self { .Low => "low", .High(n) => "high {n}" }; }
impl Debug for Pos { fn debug(self) -> Str => "{self.x},{self.y}"; }
impl Debug for Name { fn debug(self) -> Str => self.0.copy(); }
@derive(Shown) struct A {}
fn main() -> () { for s in A.all() { println(s); } }
"##,
        ),
        (
            "attributes that name fields",
            r##"
trait Keyed { fn key() -> Str; fn rest() -> List<Str>; }
derive Keyed(ty: Type) -> Impl attrs { key: Field, other: Option<Field> = none, rest: List<Field> = [] } {
    val rest = ty.attr("rest").map(fn(f) => f.name.copy());
    val other = match ty.attr("other") { some(f) => f.name.copy(), none => "-" };
    quote { impl Keyed for {ty} { fn key() -> Str => {"{ty.attr("key").name} {other}"}; fn rest() -> List<Str> => {rest}; } }
}
@derive(Keyed) @{ key: b, other: a, rest: [c, a] } struct A { a: Int, b: Int, c: Int }
@derive(Keyed) @key(b) struct B { b: Int }
fn main() -> () { println("{A.key()} {A.rest()} {B.key()} {B.rest()}"); }
"##,
        ),
        (
            "several values, doc comments and default values",
            r##"
trait Options { fn options() -> Str; fn made() -> Self; }
struct OptionAttrs { short: Option<Char> = none, env: Option<Str> = none, hidden: Bool = false, of: Option<Field> = none, n: Int = 2 + 1, default: Bool = false }
/// Doc of the derive.
derive Options(ty: Type) -> Impl attrs { option: OptionAttrs = OptionAttrs {} } {
    mut text = "{ty.name()}: {ty.doc():?}\n";
    for f in ty.fields() {
        val a = f.attr("option");
        if a.hidden { continue; }
        text += "--{f.name} {a.short:?} {a.env:?} {a.of:?} {a.n} {a.default} {f.doc()}\n";
    }
    for v in ty.cases() { text += "{v.name} {v.doc()} {v.attr("option").n}\n"; }
    val parts = ty.fields().map(fn(f) => quote { {ident(f.name)}: {if f.has_default { f.default() } else { quote { 0 } }}, });
    quote { impl Options for {ty} { fn options() -> Str => {text}; fn made() -> Self => {if ty.kind() == .Struct { quote { {ty} { {parts} } } } else { quote { .A } }}; } }
}
val BASE = 8000;
fn port() -> Int => BASE + 80;
/// The server.
///   Indented.
///
/// End.
@derive(Options, Debug)
struct Server {
    /// Port to listen on.
    @option(short: 'p', env: "PORT") port: Int = port(),
    @option(hidden) trace: Bool = false,
    @option(of: port, n: 5, default) other: Int,
    hosts: List<Str> = ["a", "b{BASE}"],
}
@derive(Options, Debug)
variant E { /// First.
  A, 
  /// Second.
  @{ option: (n: 9) } B(x: Int) }
fn main() -> () { print(Server.options()); print(E.options()); println("{Server.made():?} {E.made():?}"); }
"##,
        ),
        (
            "a name of the type",
            r##"
trait Methods { fn name(self) -> Str; }
derive Named(ty: Type) -> Impl { val n = ty.name(); quote { impl {ty} { fn type_name() -> Str => {n}; } } }
@derive(Named) struct A {}
fn main() -> () { println(A.type_name()); }
"##,
        ),
        (
            "a panic in generated code",
            r##"
derive Twice(ty: Type) -> Impl { quote { impl {ty} {
    fn boom(self) -> Int { fall(self.{ident("i")}) }
} } }
fn fall(n: Int) -> Int { panic("generated {n}") }
@derive(Twice) struct A { i: Int, s: Str }
fn main() -> () { println(A { i: 4, s: "" }.boom()); }
"##,
        ),
    ]);
    assert_snapshot!("derives", out);
}

#[test]
fn derive_errors() {
    let out = all(&[
        (
            "`Arbitrary`: values that never end",
            r#"
@derive(Arbitrary)
struct Endless { next: SinglePtr<Endless> }
@derive(Arbitrary)
variant Forever { A(SinglePtr<Forever>), B(SinglePtr<Forever>, Int) }
@derive(Arbitrary)
variant Empty {}
fn main() -> () {}
"#,
        ),
        (
            "`Arbitrary`: a field without it",
            r#"
struct Plain { x: Int }
@derive(Arbitrary)
struct Bad { p: Plain }
fn main() -> () {}
"#,
        ),
        (
            "wrong derives",
            r##"
trait Tag { fn tag() -> Str; }
derive Tag(ty: Type) -> Impl attrs { tag: Str, order: Int = 0 } {
    val tag = ty.attr("tag");
    quote { impl Tag for {ty} { fn tag() -> Str => {tag}; } }
}
derive Bad(ty: Type) -> Impl { quote { fn x() -> Int => 1; } }
derive Broken(ty: Type) -> Impl { quote { impl {ty} { fn () } } }
derive Wrong(ty: Type) -> Impl { quote { impl {ty} { fn x() -> Int => "a"; fn y() -> Str => {ty.name().len()}; } } }
derive Loop(ty: Type) -> Impl { mut n = 0; loop { n += 1; } }
derive Boom(ty: Type) -> Impl { if ty.fields().is_empty() { panic("no fields") } quote {} }
derive Misspelt(ty: Type) -> Impl attrs { column: Str = "" } { val x = ty.attr("colum"); quote {} }
derive Ill(ty: Type) -> Impl { val x: Int = "a"; quote {} }
derive Uses(ty: Type) -> Impl { val t = A.tag(); quote {} }
@derive(Tag) @tag("a") struct A { x: Int }
@derive(Tag) struct B {}
@derive(Tag) @tag(1) struct C {}
@derive(Bad) struct E1 {}
@derive(Broken) struct E2 {}
@derive(Wrong) struct E3 {}
@derive(Loop) struct E4 {}
@derive(Boom) struct E5 {}
@derive(Misspelt) struct E6 {}
@derive(Ill) struct E7 {}
@derive(Uses) struct E8 {}
fn main() -> () { println(A.tag()); println(E3.x()); }
"##,
        ),
        (
            "generated code with a type error",
            r##"
trait Tag { fn tag() -> Str; }
derive Tag(ty: Type) -> Impl attrs { tag: Str, order: Int = 0 } {
    val tag = ty.attr("tag");
    quote { impl Tag for {ty} { fn tag() -> Str => {tag}; } }
}
derive Wrong(ty: Type) -> Impl { quote { impl {ty} { fn x() -> Int => "a"; fn y() -> Str => {ty.name().len()}; } } }
@derive(Tag) @tag("a") struct A { x: Int }
@derive(Wrong) struct E3 {}
fn main() -> () { println(A.tag()); println(E3.x()); }
"##,
        ),
        (
            "generated code that moves a value twice",
            r##"
derive Twice(ty: Type) -> Impl { quote { impl {ty} {
    fn twice(own self) -> ({ty}, {ty}) => (self, self);
} } }
@derive(Twice) struct A { i: Int, s: Str }
fn main() -> () { val _ = A { i: 4, s: "" }.twice(); }
"##,
        ),
        (
            "declarations",
            r##"
derive NoType() -> Impl { quote {} }
derive NoReturn(ty: Type) { quote {} }
derive Name(ty: Type) -> Str { "x" }
derive Again(ty: Type) -> Impl attrs { x: Int, x: Str } { quote {} }
fn helper(f: Field) -> Int => f.attr("n");
fn quoted() -> () { val q = quote { 1 }; }
fn main() -> () {}
"##,
        ),
        (
            "attributes",
            r##"
trait Tag { fn tag() -> Str; }
derive Tag(ty: Type) -> Impl attrs { tag: Str = "", key: Option<Field> = none, on: Bool = false, n: Int = 1 } { quote {} }
@derive(Tag) @tag("a") @tag("b") struct A { @key(z) a: Int, @on(3) b: Int, @other c: Int, @n("x" + 1) d: Int }
@derive(Tag) @key(q) struct B { @tag p: Int, @n(1, 2) q: Int }
@n(4) struct G {}
fn main() -> () {}
"##,
        ),
        (
            "names",
            r##"
trait Tag { fn tag() -> Str; }
derive Tag(ty: Type) -> Impl attrs { tag: Str = "", key: Option<Field> = none, on: Bool = false, n: Int = 1 } { quote {} }
@derive(Missing, Tagg, Iterator, Eqq) struct C {}
@derive(Eq) trait X {}
fn main() -> () {}
"##,
        ),
        (
            "a value that has no code",
            r##"
derive Closure(ty: Type) -> Impl { val f = fn(x: Int) => x; quote { impl {ty} { fn f() -> Int => {f}; } } }
@derive(Closure) struct E {}
fn main() -> () {}
"##,
        ),
        (
            "attributes with several values",
            r##"
struct Attrs { short: Option<Char> = none, env: Str, on: Bool = false, of: Option<Field> = none }
trait Tag {}
derive Tag(ty: Type) -> Impl attrs { tag: Attrs = Attrs { env: "" }, one: Int = 1 } { quote { impl Tag for {ty} {} } }
@derive(Tag) @tag struct A {}
@derive(Tag) @tag("x") struct B {}
@derive(Tag) @tag(short: "x", env: "a") struct C {}
@derive(Tag) @tag(shor: 'x', env: "a", on: 3, env: "b", of: z) struct D {}
@derive(Tag) @tag(on, zzz, env) struct E {}
@derive(Tag) @one(on) struct F {}
@derive(Tag) @one(x: 1) struct G { @tag(env: "a", of: b) a: Int, b: Int }
fn main() -> () {}
"##,
        ),
        (
            "the code of other derives",
            r##"
trait Tag { fn tag() -> Str; }
derive Tag(ty: Type) -> Impl attrs { tag: Str } { val t = ty.attr("tag"); quote { impl Tag for {ty} { fn tag() -> Str => {t}; } } }
derive Uses(ty: Type) -> Impl { val t = A.tag(); quote {} }
@derive(Tag) @tag("a") struct A { x: Int }
@derive(Uses) struct B {}
fn main() -> () { println(A.tag()); }
"##,
        ),
        (
            "an unused import, which doesn't stop the values of attributes",
            r##"
import std/io;
trait Tag { fn tag() -> Str; }
derive Tag(ty: Type) -> Impl attrs { tag: Str } { val t = ty.attr("tag"); quote { impl Tag for {ty} { fn tag() -> Str => {t}; } } }
@derive(Tag) @tag("a") struct A {}
fn main() -> () { println(A.tag()); }
"##,
        ),
        (
            "an error elsewhere in the file",
            r##"
import std/nope;
trait Tag { fn tag() -> Str; }
derive Tag(ty: Type) -> Impl attrs { tag: Str } { val t = ty.attr("tag"); quote { impl Tag for {ty} { fn tag() -> Str => {t}; } } }
comptime fn f() -> Str => "a";
comptime fn g() -> Str => nope.f();
@derive(Tag) @tag(f()) struct A {}
@derive(Tag) @tag(g()) struct B {}
fn main() -> () { println(A.tag()); missing(); }
"##,
        ),
        (
            "`Data`",
            r##"
@derive(Data) @data(rename_all: "Camel") struct B { x: Int }
@derive(Data) struct C { @data(skip) x: Int }
@derive(Data) struct D { @data(default) x: Int }
@derive(Data) @data(deny_unknown) struct E { @data(flatten) x: D2 }
@derive(Data) struct D2 { y: Int }
@derive(Data) @data(tag: "t", untagged) variant F { A(Int), B }
@derive(Data) @data(untagged) struct G { x: Int }
@derive(Data) variant H { @data(flatten) A, B(x: Int) }
@derive(Data) struct I { @data(rename: "y") x: Int, y: Int }
@derive(Data) struct J { @data(ren: "y") x: Int }
@derive(Data) variant K { A(@data(rename: "type") x: Int) }
fn main() -> () { }
"##,
        ),
        (
            "a field without `Data`",
            r##"
struct NoData { x: Int }
@derive(Data) struct A { x: NoData }
fn main() -> () {}
"##,
        ),
        (
            "`Cli`",
            r##"
@derive(Cli) variant C { Two(Int, Str) }
@derive(Cli) struct D { @cli(positional) on: Bool }
@derive(Cli) struct E { @cli(positional, short: 'x') x: Int }
@derive(Cli) @cli(hidden) struct F { x: Int }
@derive(Cli) struct G { @cli(short: "xy") x: Int }
@derive(Cli) struct H { @cli(version: "1") x: Int }
fn main() -> () { }
"##,
        ),
        (
            "fields without `Cli` or `Parse`",
            r##"
struct NoCli { x: Int }
struct NoParse { x: Int }
@derive(Cli) struct A { @cli(flatten) x: NoCli }
@derive(Cli) struct B { x: NoParse }
fn main() -> () {}
"##,
        ),
    ]);
    assert_snapshot!("derive_errors", out);
}
