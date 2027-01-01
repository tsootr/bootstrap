//! Programs in `gdb`: what it shows of a program that `tsootr build` made.

mod compiler;

use std::path::PathBuf;
use std::process::Command;

/// A built program in a directory of its own.
struct Built(PathBuf, &'static str);

/// What `gdb` does with the script inside the program.
const WITH_SCRIPT: &str = "add-auto-load-safe-path .";
const WITHOUT_SCRIPT: &str = "set auto-load python-scripts off";

impl Drop for Built {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Built {
    fn new(name: &str, text: &str) -> Built {
        Built::build(name, text, &[], "target/debug/app")
    }

    fn build(name: &str, text: &str, flags: &[&str], program: &'static str) -> Built {
        let id = std::process::id();
        let dir = std::env::temp_dir().join(format!("tsootr-debugger-{name}-{id}"));
        std::fs::create_dir_all(&dir).unwrap();
        // Without links, as the compiler writes it.
        let built = Built(dir.canonicalize().unwrap(), program);
        std::fs::write(built.0.join("app.tsr"), text).unwrap();
        let out = compiler::tsootr()
            .args(["build", "app.tsr"])
            .args(flags)
            .current_dir(&built.0)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        built
    }

    /// What `gdb` writes for these commands, without addresses, the messages
    /// about threads, and what the program writes.
    fn gdb(&self, commands: &[&str]) -> Vec<String> {
        self.gdb_with(WITHOUT_SCRIPT, commands)
    }

    fn gdb_with(&self, script: &str, commands: &[&str]) -> Vec<String> {
        self.gdb_workers("1", script, commands)
    }

    fn gdb_workers(&self, workers: &str, script: &str, commands: &[&str]) -> Vec<String> {
        let mut gdb = Command::new("gdb");
        gdb.args(["-nx", "-q", "-batch", "-iex", "set debuginfod enabled off"]);
        gdb.args(["-iex", script]);
        gdb.args(["-ex", "set width 0", "-ex", "set print thread-events off"]);
        // The program writes to a file.
        gdb.args(["-ex", "set args > output"]);
        for c in commands {
            gdb.args(["-ex", c]);
        }
        gdb.arg(self.1).current_dir(&self.0);
        gdb.env("TSOOTR_WORKERS", workers);
        let out = gdb.output().expect("these tests need `gdb`");
        let text = String::from_utf8(out.stdout).unwrap();
        let err = String::from_utf8(out.stderr).unwrap();
        // Such as a table that it can't read. The source of the standard library
        // is inside the compiler, and one test moves the source.
        let known = |l: &&str| !l.contains("No such file");
        let odd = err.lines().filter(known).find(|l| {
            let l = l.to_lowercase();
            l.contains("warning") || l.contains("dwarf") || l.contains("error")
        });
        assert_eq!(odd, None);
        let dir = format!("{}/", self.0.display());
        let mut lines = Vec::new();
        for l in text.lines() {
            let l = l.replace(&dir, "");
            let quiet = l.is_empty() || l.starts_with("[New LWP") || l.starts_with("[Switching");
            if !quiet {
                lines.push(without_address(&l));
            }
        }
        lines
    }
}

/// Leaves out `0x… in `.
fn without_address(line: &str) -> String {
    if let Some((before, after)) = line.split_once("0x")
        && let Some((address, rest)) = after.split_once(" in ")
        && address.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return format!("{before}{rest}");
    }
    line.to_string()
}

const LINES: &str = "\
fn largest<T: Ord + Copy>(xs: List<T>) -> T {
    mut best = xs[0].copy();
    for x in xs {
        if x > best {
            best = x.copy();
        }
    }
    best
}

fn work(n: Int) -> Int {
    mut sum = 0;
    for i in 0..n {
        sum += i;
    }
    sum
}

fn main() -> () {
    val add = fn(n: Int) =>
        n + 3;
    println(add(4).clamp(0, 9));
    println(largest([3, 9, 2]));
    scope {
        val a = spawn work(2);
        println(a.join());
    }
}
";

/// A release build has the same lines. `work` became part of the closure that
/// calls it, so it has no frame of its own. Whether `largest` has one is up to
/// the compiler. A variable that became a
/// value isn't found, and one in memory is.
#[test]
fn a_release_build() {
    let app = Built::build("release", LINES, &["--release"], "target/release/app");
    let at = |line: usize| format!("{line}\t{}", LINES.lines().nth(line - 1).unwrap());
    let found = app.gdb(&["tbreak app.tsr:14", "run", "bt"]);
    assert!(found.contains(&at(14)), "{found:#?}");
    let caller = "#0  main.{closure 1} () at app.tsr:14";
    assert!(found.contains(&caller.to_string()), "{found:#?}");
    let found = app.gdb(&[
        "tbreak app.tsr:5",
        "run",
        "print best",
        "tbreak app.tsr:24",
        "continue",
        "print add",
        "bt",
    ]);
    let values: Vec<&str> = found
        .iter()
        .filter_map(|l| Some(l.strip_prefix('$')?.split_once(" = ")?.1))
        .collect();
    let gone = "<optimized out>";
    if found.iter().any(|l| l.contains("largest (")) {
        assert_eq!(values.first(), Some(&gone), "{found:#?}");
    }
    // Whether this one is in memory is up to the compiler as well.
    let add = values.last().copied().unwrap_or_default();
    let is_right = add.starts_with("{code = ") && add.ends_with("captured = 0x0}");
    assert!(add == gone || is_right, "{found:#?}");
    assert!(found.contains(&at(5)), "{found:#?}");
    let last = found.last().map(String::as_str);
    assert_eq!(last, Some("#0  main () at app.tsr:24"), "{found:#?}");
}

#[test]
fn stops_at_lines_and_steps() {
    let app = Built::new("lines", LINES);
    let at = |line: usize| format!("{line}\t{}", LINES.lines().nth(line - 1).unwrap());
    let found = app.gdb(&["break app.tsr:12", "run", "next", "next", "next", "next"]);
    let mut lines = found.iter().filter(|l| l.contains('\t'));
    for expected in [12, 13, 14, 13, 14] {
        assert_eq!(lines.next(), Some(&at(expected)), "{found:#?}");
    }
    // A copy of a generic function has the lines of the source.
    let found = app.gdb(&["tbreak app.tsr:5", "run", "print best", "bt"]);
    assert!(found.contains(&at(5)), "{found:#?}");
    assert!(found.contains(&"$1 = 3".to_string()), "{found:#?}");
    let last = found.last().map(String::as_str);
    assert_eq!(last, Some("#1  main () at app.tsr:23"), "{found:#?}");
    // `step` goes into functions of the program, and over those of the runtime.
    let found = app.gdb(&["tbreak app.tsr:20", "run", "step", "step", "step", "bt"]);
    let lines = found.iter().filter(|l| l.contains('\t'));
    let lines: Vec<_> = lines.cloned().collect();
    assert_eq!(lines, [20, 22, 21].map(at), "{found:#?}");
    // The standard library has lines too.
    let last = found.last().unwrap();
    assert!(
        last.ends_with("in main () at app.tsr:22") || last.starts_with("#1  main () at app.tsr:22"),
        "{found:#?}"
    );
    assert!(
        found
            .iter()
            .any(|l| l.contains("std/prelude.Int.clamp (self=7, ")),
        "{found:#?}"
    );
}

/// `finish` leaves a function of the standard library.
#[test]
fn finish_leaves_the_library() {
    let app = Built::new("finish", LINES);
    let found = app.gdb(&["tbreak app.tsr:22", "run", "step", "step", "bt 1", "finish"]);
    let inside = |l: &String| l.starts_with("#0") && l.contains("std/prelude.Int.clamp");
    assert!(found.iter().any(inside), "{found:#?}");
    let back = found.last().unwrap();
    assert!(back.starts_with("22\t"), "{found:#?}");
}

/// `gdb` finds the source in its current directory, in one that `directory`
/// names, or with the script, which knows where the package is.
#[test]
fn source_files_are_named_from_the_package() {
    let app = Built::new("source", LINES);
    let line = format!("12\t{}", LINES.lines().nth(11).unwrap());
    let elsewhere = format!("cd {}", std::env::temp_dir().display());
    let stops = ["tbreak app.tsr:12", "run"];
    let there = [&*elsewhere, stops[0], stops[1]];
    assert!(app.gdb(&stops).contains(&line));
    assert!(!app.gdb(&there).contains(&line));
    let named = format!("directory {}", app.0.display());
    assert!(
        app.gdb(&[&*elsewhere, &*named, stops[0], stops[1]])
            .contains(&line)
    );
    assert!(!app.gdb_with(WITH_SCRIPT, &there).contains(&line));
    std::fs::write(app.0.join("tsootr.toml"), "").unwrap();
    assert!(app.gdb_with(WITH_SCRIPT, &there).contains(&line));
}

const TASKS: &str = "\
import std/sync.{Atomic};

fn busy(on: Atomic<Int>, off: Atomic<Int>) -> () {
    on.store(1);
    while off.load() == 0 {}
}

fn waiting(from: Receiver<Int>) -> () with Stdio {
    println(from.recv() ?? 0);
}

fn main() -> () fails Error {
    val (on, off) = (Atomic.new(0), Atomic.new(0));
    val (to, from) = channel<Int>(1);
    scope {
        spawn busy(on, off);
        spawn waiting(from);
        while on.load() == 0 { sleep(1ms); }
        sleep(50ms);
        println(\"stop\");
        off.store(1);
        try to.send(1);
    }
}
";

/// A worker is a thread. A task that waits is in none.
#[test]
fn workers_are_threads() {
    let app = Built::new("tasks", TASKS);
    let commands = [
        "tbreak app.tsr:20",
        "run",
        "info threads",
        "thread apply all bt",
    ];
    let found = app.gdb_workers("3", WITHOUT_SCRIPT, &commands);
    let all = found.join("\n");
    let head = |l: &&String| l.starts_with("Thread ") && l.ends_with(":");
    let threads = found.iter().filter(head).count();
    assert!(threads >= 3, "{all}");
    assert!(all.contains(" busy ("), "{all}");
    assert!(all.contains("main"), "{all}");
    assert!(!all.contains(" waiting ("), "{all}");
}

const VALUES: &str = "\
struct Point { x: Int, y: Float }
variant Shape { Circle(Int), Named(Str, Bool), Empty }
@derive(Show)
variant Color { Red, Green }
struct Node { value: Int, next: Option<SinglePtr<Node>> }

fn show(own s: Shape, p: Point, mut n: Int) -> Int with Stdio {
    match s {
        .Circle(r) => println(r),
        .Named(t, b) => {
            println(b);
            println(t);
        }
        .Empty => {}
    }
    val xs = [\"a\", \"bc\"];
    for x in xs {
        println(x);
    }
    for x in 5..6 {
        println(x);
    }
    n += p.x;
    n
}

fn main() -> () {
    mut n = 1;
    val color = Color.Green;
    val c = 'x';
    val ok = n == 1;
    val small: Float32 = 1.5;
    val wide: UInt128 = 7;
    val pair = (1, \"two\");
    val maybe: Option<Int> = some(7);
    val arr: [Int16; 3] = [1, 2, 3];
    val node = Node { value: 1, next: some(SinglePtr.new(Node { value: 2, next: none })) };
    val old = \"text\";
    val new = old;
    println(show(.Named(\"abc\", true), Point { x: 3, y: 4.5 }, &n));
    val add = fn(k: Int) => {
        k + n
    };
    println(add(2));
    println(\"{color} {c} {ok} {small} {wide} {pair} {maybe} {arr} {node.value} {new}\");
}
";

/// The values that `print` shows for `names` at each stop.
fn printed(app: &Built, script: &str, stops: &[(&str, &[(&str, &str)])]) {
    let mut commands: Vec<String> = stops.iter().map(|s| format!("tbreak {}", s.0)).collect();
    for (n, (_, values)) in stops.iter().enumerate() {
        commands.push(if n == 0 { "run" } else { "continue" }.into());
        commands.extend(values.iter().map(|v| format!("print {}", v.0)));
    }
    let commands: Vec<&str> = commands.iter().map(String::as_str).collect();
    let found = app.gdb_with(script, &commands);
    let mut lines = found.iter().filter(|l| l.starts_with('$'));
    for (stop, values) in stops {
        for (name, value) in *values {
            let line = lines.next().and_then(|l| l.split_once(" = "));
            let shown = line.map_or("nothing", |l| l.1);
            assert_eq!(shown, *value, "`{name}` at {stop}: {found:#?}");
        }
    }
}

#[test]
fn variables() {
    let app = Built::new("variables", VALUES);
    let empty = "{<No data fields>}";
    let none = format!("{{value = 2, next = {{tag = none, none = {empty}}}}}");
    printed(
        &app,
        WITHOUT_SCRIPT,
        &[
            (
                "app.tsr:40",
                &[
                    ("n", "1"),
                    ("color", "Green"),
                    ("c == 120", "1"),
                    ("ok", "true"),
                    ("small", "1.5"),
                    ("wide", "7"),
                    ("pair._0", "1"),
                    ("pair._1.len", "3"),
                    ("maybe", "{tag = some, some = {_0 = 7}}"),
                    ("arr", "{1, 2, 3}"),
                    ("node.value", "1"),
                    ("*node.next.some._0.value", &none),
                    // It was moved to `new`.
                    ("old", "<optimized out>"),
                    ("new.len", "4"),
                ],
            ),
            (
                "app.tsr:11",
                &[
                    ("s.tag", "Named"),
                    ("b", "true"),
                    ("t.len", "3"),
                    ("p", "{x = 3, y = 4.5}"),
                ],
            ),
            (
                "app.tsr:18",
                &[("x.len", "1"), ("xs.len", "2"), ("xs.at[1].len", "2")],
            ),
            ("app.tsr:21", &[("x", "5")]),
            ("app.tsr:24", &[("n", "4")]),
            ("app.tsr:42", &[("k", "2"), ("n", "4")]),
        ],
    );
}

/// In a release build, a variable is right or isn't found, but never wrong.
#[test]
fn variables_of_a_release_build() {
    let app = Built::build("values", VALUES, &["--release"], "target/release/app");
    let values = [
        ("n", "1"),
        ("color", "Green"),
        ("ok", "true"),
        ("small", "1.5"),
        ("wide", "7"),
        ("pair._0", "1"),
        ("pair._1.len", "3"),
        ("maybe", "{tag = some, some = {_0 = 7}}"),
        ("arr", "{1, 2, 3}"),
        ("node.value", "1"),
        ("node.next.some._0.value.value", "2"),
        ("new.len", "4"),
    ];
    let prints: Vec<String> = values.iter().map(|v| format!("print {}", v.0)).collect();
    let mut commands = vec!["tbreak app.tsr:40", "run"];
    commands.extend(prints.iter().map(String::as_str));
    let found = app.gdb(&commands);
    let lines = found.iter().filter_map(|l| l.strip_prefix('$'));
    let shown: Vec<&str> = lines.filter_map(|l| Some(l.split_once(" = ")?.1)).collect();
    assert_eq!(shown.len(), values.len(), "{found:#?}");
    for ((name, value), shown) in values.iter().zip(&shown) {
        let gone = *shown == "<optimized out>";
        assert!(gone || shown == value, "`{name}`: {found:#?}");
    }
    // Some of them are in memory.
    assert!(shown.iter().any(|s| *s != "<optimized out>"), "{found:#?}");
}

const LENT: &str = "\
struct Grid { cells: List<Int>, reads: Int }

impl Grid {
    subscript (mut self, i: Int) -> Int {
        val at = i + 1;
        val twice = at * 2;
        yield self.cells[at];
        self.reads += at;
        self.reads += twice;
    }
}

fn main() -> () {
    mut g = Grid { cells: [1, 2, 3], reads: 0 };
    g[1] += 5;
    println(g.reads);
}
";

/// The variables of a `subscript` stay, although another function goes on after
/// the `yield`.
#[test]
fn variables_of_a_subscript() {
    let app = Built::new("subscript", LENT);
    let before = [("at", "2"), ("twice", "4"), ("i", "1"), ("self.reads", "0")];
    let after = [("at", "2"), ("twice", "4"), ("self.reads", "2")];
    let stops: [(&str, &[(&str, &str)]); 2] = [("app.tsr:7", &before), ("app.tsr:9", &after)];
    printed(&app, WITHOUT_SCRIPT, &stops);
}

const SHOWN: &str = "\
struct Point { x: Int, y: Float }
variant Shape { Circle(Int), Named(Str, Bool), Empty }
struct Tree { name: Str, kids: List<Tree> }
struct Ring { next: CheckedPtr<Option<SharedPtr<Ring>>> }

fn main() -> () {
    val c = 'x';
    val small: Int8 = -5;
    val text = \"a \\\"b\\\" é\\n\";
    val pair = (1, \"two\");
    val some_list = [some(1.5), none];
    val shape: Shape = .Named(\"n\", true);
    val empty: Shape = .Empty;
    val failed: Result<Int, Str> = .err(\"no\");
    val tree = Tree { name: \"root\", kids: [Tree { name: \"kid\", kids: [] }] };
    val shared = SharedPtr.new(Point { x: 3, y: 4.5 });
    val boxed = SinglePtr.new([1, 2]);
    val add = fn(k: Int) => k + 1;
    val ring = SharedPtr.new(Ring { next: CheckedPtr.new(none) });
    ring.next.replace(some(ring.copy()));
    println(add(Int(small)));
    println(\"{c}{text}{pair.1}{some_list.len()}{tree.name}{shared.x}{boxed.len()}\");
    println(\"{failed.is_ok()}\");
}
";

/// With the script inside the program, `gdb` writes values as Tsootr does.
#[test]
fn values_as_tsootr_writes_them() {
    let app = Built::new("shown", SHOWN);
    let values = [
        ("c", "'x'"),
        ("small", "-5"),
        ("text", r#""a \"b\" é\n""#),
        ("pair", r#"(1, "two")"#),
        ("some_list", "[some(1.5), none]"),
        ("shape", r#"Named("n", true)"#),
        ("empty", "Empty"),
        ("failed", r#"err("no")"#),
        (
            "tree",
            r#"{name = "root", kids = [{name = "kid", kids = []}]}"#,
        ),
        ("shared", "SharedPtr({x = 3, y = 4.5})"),
        ("shared.value.x", "3"),
        ("boxed", "SinglePtr([1, 2])"),
        ("add", "fn main.{closure 0}"),
        // A circle ends somewhere.
        (
            "ring",
            "SharedPtr({next = CheckedPtr(some(SharedPtr({next = CheckedPtr(some(SharedPtr({next = CheckedPtr(...)})))})))})",
        ),
    ];
    printed(&app, WITH_SCRIPT, &[("app.tsr:21", &values)]);
    let found = app.gdb_with(
        WITH_SCRIPT,
        &["set print elements 1", "break 21", "run", "print tree"],
    );
    let last = found.last().map(String::as_str);
    assert_eq!(
        last,
        Some(r#"$1 = {name = "r"..., kids = [{name = "k"..., kids = []}]}"#)
    );
}

const CALLS: &str = "\
struct Loud { name: Str }

impl Drop for Loud with Stdio {
    fn drop(mut self) -> () {
        println(\"end {self.name}\");
    }
}

fn deep(n: Int) -> Int with Stdio {
    val _l = Loud { name: \"{n}\" };
    if n == 0 { panic(\"no\"); }
    deep(n - 1)
}

fn main() -> () {
    val r = isolate(fn() => scope {
        val a = spawn deep(1);
        a.join()
    });
    println(r.is_err());
}
";

/// The list of active calls, without what is passed.
fn calls(app: &Built, stops: &[&str]) -> Vec<Vec<String>> {
    let mut commands: Vec<String> = stops.iter().map(|s| format!("tbreak {s}")).collect();
    for n in 0..stops.len() {
        commands.push(if n == 0 { "run" } else { "continue" }.into());
        commands.extend(["echo calls\\n".into(), "bt".into()]);
    }
    let commands: Vec<&str> = commands.iter().map(String::as_str).collect();
    let found = app.gdb(&commands);
    let lists = found.split(|l| l == "calls").skip(1);
    let name = |l: &String| {
        let call = l.strip_prefix('#')?.split_once("  ")?.1;
        Some(call.split_once(" (").map_or(call, |c| c.0).to_string())
    };
    lists.map(|l| l.iter().filter_map(name).collect()).collect()
}

#[test]
fn calls_of_tasks_and_cleanup_code() {
    let app = Built::new("calls", CALLS);
    let start = [
        "main.{closure 0}.{closure 0}",
        "std/runtime.run_body",
        "std/runtime.run_task.{closure 0}",
        "std/runtime.run_task",
    ];
    let all = calls(&app, &["app.tsr:11", "app.tsr:5"]);
    let with = |own: &[&'static str]| [own, &start].concat();
    assert_eq!(all[0], with(&["deep"]));
    // The panic destroys the variables, one call after the other.
    let own = ["<Drop for Loud>.drop", "{drop Loud}", "deep", "deep"];
    assert_eq!(all[1], with(&own));
}

/// From one instruction to the next, the callers stay the same, or a call
/// comes or goes. Checked where it is hard: from a panic on, and from the
/// first change to another task on.
#[test]
fn callers_at_every_instruction() {
    const CHECK: &str = "\
import gdb
def callers():
    f, out = gdb.newest_frame(), []
    while f is not None:
        out.append(f.pc())
        f = f.older()
    return out[1:], gdb.newest_frame().name()
gdb.execute('set scheduler-locking step')
old, name = callers()
wrong = []
for n in range(1500):
    gdb.execute('stepi', to_string=True)
    new, now = callers()
    # The start of a new task has no caller, and no place before it.
    fine = new == old or new[1:] == old or old[1:] == new
    if not fine and name != '{switch}' and now != '{switch}':
        wrong.append((name, now))
    old, name = new, now
print('wrong:', wrong)
";
    let app = Built::new("instructions", CALLS);
    std::fs::write(app.0.join("check.py"), CHECK).unwrap();
    for stop in ["tbreak 'std/runtime.start_panic'", "tbreak '{switch}'"] {
        let found = app.gdb(&[stop, "run", "source check.py"]);
        let last = found.iter().rfind(|l| l.starts_with("wrong"));
        assert_eq!(last.map(String::as_str), Some("wrong: []"), "{found:#?}");
    }
}
