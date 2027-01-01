//! One case per rule of `docs/internals/specs/formatter.md`, checked against
//! the snapshot `tests/snapshots/rules.snap`. Each case is formatted as a
//! documentation example.

use base::assert_snapshot;
use syntax::SyntaxKind::COMMA;

const CASES: &str = r#"
fn main()->(){println( "hi" ) ;}
--- spacing
val x=-a+b*c..=d;val y=xs[1..n];val z=&shape;val w=! done&&a||b;val b=~ x&m|a>>2^b<<n;val v=f(.Red,a>=b);
--- spacing in types and attributes
@inline export ( package ) fn f < T : Show > ( x : List < Map < Str , T > > , y : [ Byte ; 32 ] ) -> ( ) { }
--- keywords as names
fn none ( a: Int ) -> ( ) { child.spawn ( 1 ) ; list.in [ 0 ]; return ( a ); }
--- blank lines: kept, at most one, removed at block ends
fn f() -> () {

    a();



    b();

}
--- comments: own-line, trailing (aligned), doc, block
/// Doc comment.
fn f() -> () {
    // own line
    a(); // first
    bb(); // second

    ccc(); /* block */ d();
}
--- comments inside a list break it
val p = Point { x: 1, // the x
    y: 2 };
--- short lists stay flat, long ones break with a trailing comma
val short = f(a, b);
val long = some_function_name(first_argument_value, second_argument_value, third_argument_value, fourth_argument);
--- a blank line between list elements breaks the list
val xs = [
    1,

    2,
];
--- one-tuples keep their comma
val t = (a,); val p = (a);
--- hugging: closure with a block, multi-line string, sole literal or call
items.each(fn(item) -> () { println(item.name); println(item.price); });
db.query(sql"""
    SELECT 1
    """);
send(Message { to: "a-very-long-recipient-name@example.com", subject: "a much longer subject line here" });
--- struct and variant bodies
struct Point { x: Float, y: Float }
struct User { id: Int, email: Str, display_name: Str, created_at: Time, last_seen_at: Option<Time>, x: Int }
struct Args { @cli(flatten) config: AppConfig }
variant Shape { Circle(r: Float), Rect(w: Float, h: Float) }
variant ApiError { @{ status: 404 } NotFound(id: Int) }
--- function bodies always broken; other blocks flat when short
fn f() -> Int { 1 }
fn g() -> () {}
fn h() -> () { if ok { run(); } else { stop(); wait(); } if ok { run(); } else if done { stop(); } else { wait(); } }
--- arms: always broken; commas except after blocks; one-arm catch may be flat
fn f() -> () {
    match x { 1 => a, 2 => { b } _ => c }
    val v = load() catch { _ => 0 };
    val w = load() catch { .A => 1, .B => 2 };
}
--- binary chains break before operators
val ready = configuration_is_loaded && connection_pool.size() > minimum_pool_size && !shutting_down;
--- alternatives of a pattern break before each `|`
val a = match shape { .Circle(_) | .Rectangle(_, _) | .Triangle(_, _, _) | .Polygon(_) | .Ellipse(_, _) | .Line(_) => 1, .A | .B => 2 };
--- comments beside the code they are about
struct A { /* a */ b: Int }
export( // a
package) fn f(a: Int // b
, // c
b: Int) -> () {}
/* a
 b */
first(); // c
c(); // d
/* a */ g(/* b */ 1,

/* c */ 2);
--- method chains of three calls or more
val names = self.users.iter().filter(fn(u) => u.active && u.verified).map(fn(u) => u.name.copy()).collect();
val r = Router.new().get("/a", a_handler).get("/b", b_handler).post("/c", c_handler).put("/d", d_handler);
val two = text.trim().split_whitespace_and_return_every_token_in_a_new_list(first_option, second_option);
val field = self.last().commands.filter(fn(c) => !c.is_hidden && c.is_wanted).map(fn(c) => c.name.copy());
--- signatures: flat when short; clauses on lines, padded
fn load(path: Str) -> Config fails ConfigError with Fs { a }
fn transfer(mut from: Account, mut to: Account, amount: Money) -> () fails TransferError with Log requires valid(from) ensures from.balance >= 0 { a }
fn long_parameters(first_parameter: Int, second_parameter: Str, third_parameter: Bool) -> Int { a }
fn short(x: Int) -> Int => x * 2;
--- capabilities of an impl
impl Drop for TempFile   with Fs ,Log{ fn drop(mut self)->(){} }
impl<T> Show for Pool<T> with Stdio where T:Show { fn show(self) -> Str => ""; }
--- associated types in bounds
fn sum<K,I:Iterator<Item=(K,Int)>>(own it:I)->Int where K:Show,J:Iterator<Item=I.Item>{ 0 }
--- attributes
@derive(Eq, Debug) struct A { x: Int }
--- imports: grouped and sorted
import ~/web;
import std/sql.{Db, Row};
import mylib/util;
import github.com/tsootr/postgres.{Pool};
import std/sql;
import std/fs.{Path, File};
import ~/links.{SqlLinks, LinkStore};
val x = 1;
--- tables of numbers fill their lines
val short = [1, 2, 3];
val primes = [2, 3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37, 41, 43, 47, 53, 59, 61, 67, 71, 73, 79, 83, 89, 97, 101, 103, 107, 109, 113];
val signs = [-1.5, 2.5, -3.5, 4.5, -5.5, 6.5, -7.5, 8.5, -9.5, 10.5, -11.5, 12.5, -13.5, 14.5, -15.5, 16.5, -17.5];
val font = [0xF0, 0x90, 0x90, 0x90, 0xF0, // 0
0x20, 0x60, 0x20, 0x20, 0x70, // 1
0xF0, 0x10, 0xF0, 0x80, 0xF0 // 2
];
val groups = [1, 2, 3,

4, 5];
val names = [first_long_name, second_long_name, third_long_name, fourth_long_name, fifth_long_name, 6];
--- strings and quote bodies are kept as written
val s = "a {  b  } c";
val q = quote {   fn {name}( ) -> () {}   };
"#;

fn format_cases() -> String {
    let mut out = String::new();
    for case in CASES.split("\n---") {
        let (title, code) = case.split_once('\n').unwrap_or(("", case));
        out.push_str(&format!("=== {}\n", title.trim()));
        match fmt::format_doc_block(code) {
            Ok(f) => {
                out.push_str(&f);
                let again = fmt::format_doc_block(&f).unwrap();
                assert_eq!(again, f, "not stable: {title}");
            }
            Err(e) => out.push_str(&format!("!! {}\n", e[0].message)),
        }
        out.push('\n');
    }
    out
}

/// The words of a case without spaces, comments and commas. The order of the imports
/// changes, so the words are sorted.
fn words(text: &str) -> Vec<&str> {
    let lexed = syntax::lex(text);
    let mut all: Vec<&str> = (0..lexed.len())
        .filter(|&i| !lexed.kind(i).is_trivia() && lexed.kind(i) != COMMA)
        .map(|i| lexed.text(text, i))
        .collect();
    all.sort_unstable();
    all
}

/// The code stays the same, the comment stays there, and a second pass changes
/// nothing.
#[test]
fn a_comment_can_stand_between_any_two_tokens() {
    let comments = [
        " /* c */ ",
        " // c\n",
        "\n// c\n",
        "\n\n// c\n\n",
        "\n/* c\n c */ ",
    ];
    let mut failures = Vec::new();
    for case in CASES.split("\n---") {
        let code = case.split_once('\n').map_or("", |(_, code)| code);
        let written = words(code);
        let lexed = syntax::lex(code);
        let mut end = 0;
        for i in 0..lexed.len() {
            end += lexed.text(code, i).len();
            for comment in comments {
                let text = format!("{}{comment}{}", &code[..end], &code[end..]);
                // In a text, it isn't a comment, and between two characters of an
                // operator, the code is another one.
                if words(&text) != written || fmt::format_doc_block(&text).is_err() {
                    continue;
                }
                let once = fmt::format_doc_block(&text).unwrap();
                let again = fmt::format_doc_block(&once);
                if !once.contains(comment.trim()) || words(&once) != written {
                    failures.push(format!("something is lost: {comment:?}\n{text}"));
                } else if again.as_ref() != Ok(&once) {
                    failures.push(format!("not stable: {comment:?}\n{once}\n{again:?}"));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} failure(s):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn rules() {
    assert_snapshot!("rules", format_cases());
}
