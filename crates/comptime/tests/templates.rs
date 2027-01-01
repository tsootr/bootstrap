//! Template literals whose format is written in the program.

mod common;

use base::assert_snapshot;
use common::run;

const TAGS: &str = r##"
import std/template.{TemplateFormat, Slot, TemplateError};

@derive(Copy, Debug)
export opaque struct Tag { name: Str, at: Int }

/// Text with `<name>` before a value.
export struct tags;

@derive(Copy, Debug)
struct Piece(Str);

impl From<Str> for Piece { fn from(own x: Str) -> Piece => Piece("[{x}]"); }
impl From<Bool> for Piece { fn from(own x: Bool) -> Piece => Piece(if x { "yes" } else { "no" }); }

@derive(Copy, Debug)
struct Plan { texts: List<Str>, types: Str }

impl TemplateFormat for tags {
    type Output = Str;
    type Plan = Plan;
    type Value = Piece;

    comptime fn parse(text: Str, slots: List<Slot>) -> Plan fails TemplateError {
        if text.find("<") is some(at) { fail TemplateError { at, reason: "`<` isn't allowed" }; }
        mut texts: List<Str> = [];
        mut from = 0;
        mut types = "";
        for s in slots {
            texts.push(text[from..s.at]);
            from = s.at;
            types = "{types}{s.ty.name()}{s.spec} ";
        }
        texts.push(text[from..text.len()]);
        Plan { texts, types }
    }

    fn build(plan: Plan, values: List<Piece>) -> Str {
        mut out = plan.types.copy();
        for (i, t) in plan.texts.enumerate() {
            out = out + t;
            if i < values.len() { out = out + values[i].0; }
        }
        out
    }
}

@derive(Copy) struct Cell2(Int);
impl From<Int> for Cell2 { fn from(own x: Int) -> Cell2 => Cell2(x); }
/// The sum of the values and of how many there are.
struct sum;
impl TemplateFormat for sum {
    type Output = Int;
    type Plan = Int;
    type Value = Cell2;
    comptime fn parse(text: Str, slots: List<Slot>) -> Int fails TemplateError => slots.len();
    fn build(plan: Int, values: List<Cell2>) -> Int { mut n = plan; for v in values { n += v.0; } n }
}
"##;

fn all(programs: &[(&str, &str)]) -> String {
    let each = programs.iter();
    let out: String = each
        .map(|(name, source)| format!("== {name}\n{}\n", run(&format!("{TAGS}{source}"))))
        .collect();
    assert!(!out.contains("a mistake in the compiler"), "{out}");
    out
}

#[test]
fn templates() {
    let out = all(&[
        (
            "values, types and specifiers",
            r##"
fn main() -> () {
    val name = "Ana";
    println(tags"hello {name}, {3} {1.25:.1} {true} {Piece("p")}");
    println(tags"nothing \\ {{ \u{41}");
    println(tags"""
        two {name}
          lines
        """);
}
"##,
        ),
        (
            "a generic function has a plan for each type",
            r##"
fn of<T: Show + Copy>(x: T) -> Str => tags"generic {x}";
fn main() -> () { println(of(5)); println(of("s")); println(of(6)); }
"##,
        ),
        (
            "values are computed from left to right, and moved values stay",
            r##"
fn say(x: Int) -> Int with Stdio { println("say {x}"); x }
fn main() -> () {
    val xs = [1, 2, 3];
    println("{sum"{say(xs[0])} {say(xs[1])} {xs.len()}"}");
    val f = fn(n: Int) => sum"{n}{n}";
    println("{f(5)} {xs.len()}");
}
"##,
        ),
        (
            "in a constant and in other compile-time code",
            r##"
val GREETING: Str = tags"hi {1}";
fn main() -> () { println(GREETING); println(comptime tags"in {"it"}"); }
"##,
        ),
    ]);
    assert_snapshot!("templates", out);
}

#[test]
fn template_errors() {
    let out = all(&[
        (
            "the text is wrong",
            r##"
fn main() -> () {
    val name = "Ana";
    println(tags"a\n{name} <b");
    println(tags"""
        two {name}
          li<nes
        """);
}
"##,
        ),
        (
            "the text is wrong in a generic function that is called",
            r##"
fn of<T: Show + Copy>(x: T) -> Str => tags"{x}<";
fn through<T: Show + Copy>(x: T) -> Str => of(x);
trait Page: Show + Copy { fn page(self) -> Str => tags"<{self}"; }
impl Page for Int {}
fn main() -> () { println(through(5)); println(of(true)); println(5.page()); }
"##,
        ),
        (
            "values that the format doesn't take",
            r##"
struct Opaque;
fn main() -> () {
    println(tags"{Opaque}");
    println("{sum"{"text"} {1:.2}"}");
    println(tags"{1:.}");
}
"##,
        ),
        (
            "tags that name no format",
            r##"
struct plain;
val VALUE = 1;
fn main() -> () {
    val a = plain"x";
    val b = nothing"x";
    val c = VALUE"x";
    val d: Int = tags"x";
}
"##,
        ),
        (
            "a plan that can't be a constant",
            r##"
struct cells;
impl TemplateFormat for cells {
    type Output = Int;
    type Plan = CheckedPtr<Int>;
    type Value = Cell2;
    comptime fn parse(text: Str, slots: List<Slot>) -> CheckedPtr<Int> fails TemplateError => CheckedPtr.new(1);
    fn build(plan: CheckedPtr<Int>, values: List<Cell2>) -> Int => 1;
}
fn main() -> () { println("{cells"x"}"); }
"##,
        ),
        (
            "`parse` panics, or is called by the program",
            r##"
struct broken;
impl TemplateFormat for broken {
    type Output = Int;
    type Plan = Int;
    type Value = Cell2;
    comptime fn parse(text: Str, slots: List<Slot>) -> Int fails TemplateError => slots[5].at;
    fn build(plan: Int, values: List<Cell2>) -> Int => plan;
}
fn main() -> () { println("{broken"x"}"); }
"##,
        ),
    ]);
    assert_snapshot!("template_errors", out);
}

/// The tag of `term"…"` is found through the module.
#[test]
fn term_literal_errors() {
    let out = run(r#"import std/term;
fn main() -> () {
    val name = "Ana";
    term.println(term"{name} \u{1B}[2J {"é".bold()}");
    term.println(term"
        {name}: é\u{7}
        ");
}
"#
    .replace("term\"\n", "term\"\"\"\n")
    .replace("        \");", "        \"\"\");")
    .as_str());
    assert_snapshot!("term_literal_errors", out);
}
