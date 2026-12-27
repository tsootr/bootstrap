//! Programs without an operating system
//! (`https://github.com/tsootr/reference/blob/main/system-layer.md`, programs without an
//! operating system).
//!
//! Such a program also runs as a process, up to the first instruction that a
//! process can't use: the one that turns interrupts off when the processor
//! stops. `gdb` starts it, sees it stop, and copies its memory.

use base::assert_snapshot;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A package in a directory of its own, for `none-x64`.
struct Package(PathBuf);

impl Drop for Package {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const MANIFEST: &str = r#"
[package]
name = "app"
version = "1.0.0"
edition = "2026"
[system]
code = true
[build]
targets = ["none-x64"]
"#;

/// Lines that the test finds in the memory of the program: a mark, their
/// size, and their bytes.
const SCREEN: &str = r#"
import std/sys;

struct Screen { mark: UInt, len: Int, bytes: [Byte; 60000] }

pub fn show(line: Str) -> () {
    // Safety: only this function uses the memory, and stays inside it.
    @system {
        val at = sys.static_of<Screen>();
        val mark: sys.PtrMut<UInt> = sys.PtrMut.at(at);
        mark.write(0x5ee5_c4ee_5ee5_c4ee);
        val len: sys.PtrMut<Int> = sys.PtrMut.at(at + 8);
        val to: sys.PtrMut<Byte> = sys.PtrMut.at(at + 16);
        val bytes = line.to_bytes();
        for i in 0..bytes.len() {
            if len.read() + i < 59_000 { to.offset(len.read() + i).write(bytes[i]); }
        }
        to.offset(len.read() + bytes.len()).write(10);
        len.write(len.read() + bytes.len() + 1);
    }
}

@supplies(panic)
fn show_panic(report: sys.PanicReport) -> Never {
    show(if report.is_fatal() { "--- fatal" } else { "--- panic" });
    report.lines(fn(line) { show(line); });
    // The only way to stop a processor from here.
    panic("again")
}
"#;

/// The same, with a megabyte of memory for the program.
const PAGES: &str = r#"
import std/sys;

struct Memory { bytes: [Byte; 1048576] }
struct Used { size: Int }

/// Safety: only the runtime calls it.
@system
@supplies(pages)
fn more_pages(size: Int) -> Option<sys.PtrMut<Byte>> {
    // Safety: the memory is only for this, and no part is given twice.
    @system {
        val used: sys.PtrMut<Int> = sys.PtrMut.at(sys.static_of<Used>());
        val start = used.read();
        if size > 1048576 - start { return none; }
        used.write(start + size);
        some(sys.PtrMut.at(sys.static_of<Memory>(align: 4096)).offset(start))
    }
}
"#;

const MARK: [u8; 8] = 0x5ee5_c4ee_5ee5_c4ee_u64.to_le_bytes();

impl Package {
    /// A package whose other files are `files`, each with its path.
    fn new(name: &str, main: &str, files: &[(&str, &str)]) -> Package {
        let id = std::process::id();
        let dir = std::env::temp_dir().join(format!("tsootr-bare-{name}-{id}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let p = Package(dir.canonicalize().unwrap());
        p.write("tsootr.toml", MANIFEST);
        p.write("src/main.tsr", main);
        for (path, text) in files {
            p.write(path, text);
        }
        p
    }

    fn write(&self, path: &str, text: &str) {
        std::fs::write(self.0.join(path), text.trim_start()).unwrap();
    }

    fn file(&self) -> PathBuf {
        self.0.join("target/none-x64/debug/app")
    }

    /// What the compiler prints, and whether it succeeds.
    fn tsootr(&self, args: &[&str]) -> (bool, String) {
        let mut c = Command::new(env!("CARGO_BIN_EXE_tsootr"));
        let out = c.args(args).current_dir(&self.0).output().unwrap();
        let text = String::from_utf8([out.stdout, out.stderr].concat()).unwrap();
        let dir = format!("{}/", self.0.display());
        (out.status.success(), text.replace(&dir, ""))
    }

    fn build(&self) {
        let (ok, text) = self.tsootr(&["build"]);
        assert!(ok, "{text}");
        assert_eq!(text, "built target/none-x64/debug/app\n");
    }

    /// Builds the program and starts it with each of these numbers.
    fn runs(&self, all: &[u64]) -> String {
        self.build();
        std::thread::scope(|s| {
            let runs = all.iter().map(|n| (n, s.spawn(|| self.run(*n))));
            let runs: Vec<_> = runs.collect();
            let shown = runs
                .into_iter()
                .map(|(n, r)| format!("== {n}\n{}", r.join().unwrap()));
            shown.collect()
        })
    }

    /// The lines that the program writes until it stops the processor, when it
    /// starts with this number.
    fn run(&self, start: u64) -> String {
        let segments = segments(&self.file());
        let all = segments.iter().find(|s| s.flags & 2 != 0).unwrap();
        let (from, to) = (all.address, all.address + all.size);
        let dump = format!("dump binary memory memory.{start} {from} {to}");
        let value = format!("set $rdi = {start}");
        let mut gdb = Command::new("gdb");
        gdb.args(["-nx", "-q", "-batch", "-iex", "set debuginfod enabled off"]);
        gdb.args(["-iex", "set auto-load off"]);
        for c in ["starti", &value, "continue", "x/i $pc", &dump] {
            gdb.args(["-ex", c]);
        }
        gdb.arg(self.file()).current_dir(&self.0);
        let out = gdb.output().expect("these tests need `gdb`");
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        let dump = std::fs::read(self.0.join(format!("memory.{start}")));
        let dump = dump.unwrap_or_else(|_| panic!("{text}"));
        // The stack, which comes before, can have the mark too.
        let at = dump.chunks(8).rposition(|w| w == MARK);
        let at = at.unwrap_or_else(|| panic!("it wrote nothing: {text}")) * 8;
        let len = u64::from_le_bytes(dump[at + 8..at + 16].try_into().unwrap());
        let wrote = &dump[at + 16..at + 16 + len as usize];
        let wrote = String::from_utf8_lossy(wrote).to_string();
        assert!(text.contains("<{halt}>:\tcli"), "{text}\n{wrote}");
        wrote
    }
}

/// A part of the file that is loaded.
#[derive(Debug)]
struct Segment {
    flags: u32,
    address: u64,
    load_address: u64,
    size: u64,
}

fn segments(file: &Path) -> Vec<Segment> {
    let bytes = std::fs::read(file).unwrap();
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let all = (0..usize::from(bytes[56])).map(|n| 64 + 56 * n);
    all.filter(|at| u32_at(*at) == 1)
        .map(|at| Segment {
            flags: u32_at(at + 4),
            address: u64_at(at + 16),
            load_address: u64_at(at + 24),
            size: u64_at(at + 40),
        })
        .collect()
}

#[test]
fn panics_without_memory() {
    let main = r#"
import std/sys;

struct Noisy { name: Str }
impl Drop for Noisy { fn drop(mut self) -> () { show(self.name); } }

fn third(xs: [Int; 3], i: Int) -> Int => xs[i];
fn half(n: Int) -> Int
    requires n % 2 == 0
{ n / 2 }

fn main() -> Never {
    val n = Noisy { name: "dropped" };
    defer show("deferred");
    val zero = Int(sys.start_value()) - 100;
    match sys.start_value() {
        0 => { _ = third([1, 2, 3], 7); }
        1 => { _ = half(7); }
        2 => { _ = Int.MAX - zero; }
        100 => { _ = 5 / zero; }
        4 => { _ = Byte(zero); }
        5 => { _ = "é".slice(1..2); }
        6 => { _ = zero.clamp(5, 4); }
        7 => { _ = 1 << zero; }
        8 => { _ = "abc".slice(2..9); }
        10 => assert(zero > 0, "zero is greater"),
        11 => assert(zero > 0),
        12 => todo("later"),
        13 => unreachable("really"),
        14 => assert(zero > 0, LONG),
        _ => {}
    }
    panic("the end\nof two lines")
}

/// 1024 bytes with the words before it, and the last character doesn't fit.
val LONG: Str = "\n{"x".repeat(200)}\n".repeat(4) + "{"y".repeat(197)}é.";
"#;
    let p = Package::new("panics", main, &[("src/screen.tsr", SCREEN)]);
    let shown = p.runs(&[0, 1, 2, 100, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14]);
    assert_snapshot!("bare_panics", shown);
}

#[test]
fn memory_from_the_program() {
    let main = r#"
import std/io.{Stdio, IoError};
import std/sys;

struct Serial {}
impl Stdio for Serial {
    fn write(self, data: Bytes) -> () fails IoError { show((Str.from_utf8(data) catch "?").trim()); }
    fn write_err(self, data: Bytes) -> () fails IoError { show("err"); }
    fn read(self, max: Int) -> Bytes fails IoError => b"";
}

struct Careful { name: Str }
impl Drop for Careful {
    fn drop(mut self) -> () {
        match isolate(fn() -> Int { panic("inside {self.name}") }) {
            ok(_) => {}
            err(p) => { show("caught {p.message}"); }
        }
    }
}

struct Nested { left: Int }
impl Drop for Nested {
    fn drop(mut self) -> () {
        show("level");
        if self.left == 0 { return; }
        _ = isolate(fn() -> Int { nested(self.left - 1) });
    }
}

fn nested(left: Int) -> Int {
    val n = Nested { left };
    panic("nested")
}

enum Chain { End, Link(Box<Chain>) }

fn at(xs: List<Int>, i: Int) -> Int => xs[i];

fn work() -> () with Stdio {
    println("hello {1 + 1}, {2.5}");
    mut counts: Map<Str, Int> = Map.new();
    for w in "a b a c a".split(" ") { counts[w] = (counts.get(w) ?? 0) + 1; }
    println("{counts.len()} {counts["a"]}");
    val xs = [3, 1, 2].map(fn(x) => x * 10).sorted();
    println("{xs}");
}

fn isolated() -> () {
    match isolate(fn() -> Int { val c = Careful { name: "one" }; at([1, 2], 5) }) {
        ok(n) => { show("{n}"); }
        err(p) => { show("{p.message}\n{p.backtrace}"); }
    }
    match isolate(fn() -> Int { at([1, 2], 1) }) {
        ok(n) => { show("{n}"); }
        err(p) => { show("{p.message}"); }
    }
}

fn reuse() -> () {
    mut sum = 0;
    for i in 0..300 {
        val xs = List<Int>.from_fn(1000 + i * 37, fn(n) => n + i);
        sum += xs[i] + xs.len();
    }
    show("{sum}");
}

fn deep() -> () {
    mut c = Chain.End;
    for _ in 0..20_000 { c = Chain.Link(Box.new(c)); }
    show("built");
}

fn main() -> Never {
    val serial = Serial {};
    match sys.start_value() {
        0 => { using Stdio = serial { work(); } }
        1 => { isolated(); }
        2 => { reuse(); }
        3 => { deep(); }
        4 => { mut xs = [1]; loop { xs.push(xs.len()); } }
        5 => {
            val c = Careful { name: "two" };
            panic("outer {1 + 1}")
        }
        6 => { _ = nested(5); }
        7 => { _ = nested(20); }
        _ => {}
    }
    panic("the end")
}
"#;
    let files = [("src/screen.tsr", SCREEN), ("src/pages.tsr", PAGES)];
    let p = Package::new("memory", main, &files);
    assert_snapshot!("bare_memory", p.runs(&[0, 1, 2, 3, 4, 5, 6, 7]));
}

#[test]
fn ends_at_once() {
    let long = "é".repeat(300);
    let main = r#"
import std/sys;

struct Bad {}
impl Drop for Bad { fn drop(mut self) -> () { panic("in drop") } }

fn down(n: Int) -> Int => if n < 0 { 0 } else { down(n + 1) + 1 };

fn main() -> Never {
    match sys.start_value() {
        0 => {
            val b = Bad {};
            panic("first")
        }
        1 => { _ = down(0); }
        _ => {}
    }
    panic("a LONG\nend")
}
"#;
    let main = main.replace("LONG", &long);
    let p = Package::new("fatal", &main, &[("src/screen.tsr", SCREEN)]);
    assert_snapshot!("bare_fatal", p.runs(&[0, 1, 2]));
}

/// What `tsootr build` prints for programs whose `main` is `code`, with a
/// file that needs what the target lacks.
fn refused(all: &[(&str, &str, &str)]) -> String {
    let build = |(name, code, pages): &(&str, &str, &str)| {
        let help = r#"
import std/sync.{Mutex};
import std/sys;

/// Safety: it only returns a number.
@extern(c, "getpid")
@system
fn getpid() -> Int32;

fn deeper(n: Int) -> Str => "{n}";
fn deep(n: Int) -> Str => deeper(n);
// Safety: it returns a number.
fn number() -> Int => @system { sys.syscall(39, []) };
// Safety: it returns a number.
fn from_c() -> Int32 => @system { getpid() };

fn locked() -> Int => Mutex.new(1).lock(fn(mut n) => n + 1);

/// Nothing calls it, so it can use everything.
fn unused() -> () with Clock { scope { spawn deep(1); sleep(1s); } }
"#;
        let main = format!("fn main() -> Never {{\n    {code}\n    panic(\"end\")\n}}\n");
        let files = [
            ("src/screen.tsr", SCREEN),
            ("src/help.tsr", help),
            ("src/pages.tsr", pages),
        ];
        let p = Package::new(&format!("lacks-{name}"), &main, &files);
        p.write("tsootr.toml", &format!("{MANIFEST}[interop]\nc = true\n"));
        format!("== {name}\n{}", p.tsootr(&["build"]).1)
    };
    std::thread::scope(|s| {
        let all: Vec<_> = all.iter().map(|a| s.spawn(move || build(a))).collect();
        all.into_iter().map(|a| a.join().unwrap()).collect()
    })
}

#[test]
fn what_the_target_lacks() {
    let shown = refused(&[
        ("memory", "_ = deep(1);", ""),
        ("list", "_ = [1, 2];", ""),
        ("tasks", "scope { spawn show(\"x\"); }", PAGES),
        ("mutex", "_ = locked();", PAGES),
        ("syscall", "_ = number();", ""),
        ("c", "_ = from_c();", ""),
        ("capability", "println(\"x\");", PAGES),
        ("sleep", "sleep(1s);", PAGES),
        ("fine", "_ = 1 + 2;", ""),
    ]);
    assert_snapshot!("bare_lacks", shown);
}

/// The functions that a program supplies can't allocate, and `main` has its
/// own form.
#[test]
fn what_the_program_supplies() {
    let panics = |body: &str| {
        format!(
            "import std/sys;\n@supplies(panic)\n\
             fn show(report: sys.PanicReport) -> Never {{\n    {body}\n    panic(\"x\")\n}}\n"
        )
    };
    let pages = r#"
import std/sys;

/// Safety: only the runtime calls it.
@system
@supplies(pages)
fn more_pages(size: Int) -> Option<sys.PtrMut<Byte>> {
    _ = log(size);
    none
}
fn log(size: Int) -> Str => "{size}";
"#;
    let main = "fn main() -> Never { panic(\"end\") }";
    let text = panics("mut s = \"\";\n    report.lines(fn(l) { s = \"{s}{l}\"; });");
    let fine = panics("");
    let all = [
        ("pages", main, pages, fine.as_str()),
        ("panic", main, PAGES, &text),
        ("none", main, "", ""),
        ("unit", "fn main() -> () {}", "", &fine),
        (
            "arguments",
            "fn main(args: List<Str>) -> Never { panic(\"end\") }",
            "",
            &fine,
        ),
        (
            "linux",
            "import std/sys;\nfn main() -> () { _ = sys.start_value(); }",
            "",
            &fine,
        ),
    ];
    let mut shown = String::new();
    for (name, main, pages, panics) in all {
        let files = [("src/pages.tsr", pages), ("src/panics.tsr", panics)];
        let p = Package::new(&format!("supplies-{name}"), main, &files);
        let target = if name == "linux" {
            "linux-x64"
        } else {
            "none-x64"
        };
        let (_, text) = p.tsootr(&["build", "--target", target]);
        shown += &format!("== {name}\n{text}");
    }
    assert_snapshot!("bare_supplies", shown);
}

#[test]
fn the_command_line() {
    let main = "fn main() -> Never { panic(\"end\") }";
    let p = Package::new("commands", main, &[("src/screen.tsr", SCREEN)]);
    let mut shown = String::new();
    let mut show = |args: &[&str]| {
        let (ok, text) = p.tsootr(args);
        shown += &format!("$ tsootr {}\n{text}[{ok}]\n", args.join(" "));
    };
    show(&["build"]);
    show(&["build", "--target=none-x64"]);
    show(&["build", "--target", "linux-x64"]);
    show(&["build", "--target", "arm"]);
    show(&["build", "--target"]);
    show(&["build", "--emit=obj"]);
    show(&["run"]);
    p.write(
        "src/main_test.tsr",
        "test \"here\" { scope { spawn expect(1 + 1 == 2); } }",
    );
    p.write(
        "tsootr.toml",
        &MANIFEST.replace("[\"none-x64\"]", "[\"none-x64\", \"linux-x64\"]"),
    );
    show(&["build"]);
    show(&["run"]);
    p.write("tsootr.toml", &MANIFEST.replace("code = true", ""));
    p.write("src/screen.tsr", "");
    show(&["build"]);
    assert_snapshot!("bare_commands", shown);
    // Tests run on this computer, where they can use everything.
    p.write("tsootr.toml", MANIFEST);
    p.write("src/screen.tsr", SCREEN);
    let (ok, text) = p.tsootr(&["test"]);
    assert!(ok && text.contains("1 passed"), "{text}");
}

/// Where the program is in memory, and where a loader puts it.
#[test]
fn the_image() {
    let main = "fn main() -> Never { show(\"high\"); panic(\"end\") }";
    let p = Package::new("image", main, &[("src/screen.tsr", SCREEN)]);
    let image = |text: &str| p.write("tsootr.toml", &format!("{MANIFEST}[image]\n{text}\n"));
    image("address = \"0x40000000\"\nstack = 16384");
    p.build();
    assert_eq!(
        p.run(0),
        "high\n--- panic\npanic: end\n  at src/main.tsr:1:36 in `main`\n"
    );
    let low = segments(&p.file());
    assert_eq!(low[0].address, 0x4000_0000);
    assert!(low.iter().all(|s| s.address == s.load_address));
    image("address = \"0xffffffff80200000\"\nload_address = \"0x200000\"\nstack = 16384");
    p.build();
    let high = segments(&p.file());
    assert_eq!(high[0].address, 0xffff_ffff_8020_0000);
    let moved = |s: &Segment| s.address - s.load_address == 0xffff_ffff_8000_0000;
    assert!(high.iter().all(moved), "{high:?}");
    image("address = \"0x7fff0000\"");
    let (ok, text) = p.tsootr(&["build"]);
    assert!(!ok);
    assert_snapshot!("bare_image", text);
}

/// An interrupt can use the stack at any time. Where a panic enters a cleanup
/// block, two instructions, `mov rsp, rbp` and `add rsp, …`, would leave the
/// variables unprotected between them.
#[test]
fn nothing_below_the_stack() {
    let main = "fn main() -> Never { defer show(\"x\"); panic(\"end\") }";
    let p = Package::new("below", main, &[("src/screen.tsr", SCREEN)]);
    p.build();
    let code = std::fs::read(p.file()).unwrap();
    let has = |part: &[u8]| code.windows(part.len()).any(|w| w == part);
    assert!(!has(&[0x48, 0x89, 0xec, 0x48, 0x81, 0xc4]));
    // `lea rsp, [rbp + …]`.
    assert!(has(&[0x48, 0x8d, 0xa5]));
}

/// Loops over texts and bytes allocate nothing: without memory from the
/// program, an allocation is an error of the build.
#[test]
fn loops_without_memory() {
    let main = r#"
import std/sys;

fn main() -> Never {
    val text = if sys.start_value() == 0 { "aé😀!" } else { "" };
    val sum = sum_of(text);
    // The interpreter works out the same number.
    show(if sum == if text.is_empty() { 0 } else { SUM } { "same" } else { "other" });
    panic("the end")
}

val SUM: Int = sum_of("aé😀!");

fn sum_of(text: Str) -> Int {
    mut sum = 0;
    for b in text.to_bytes() { sum = sum * 3 + Int(b); }
    for b in text.bytes() { sum = sum * 3 + Int(b); }
    for c in text.chars() { sum = sum * 3 + c.to_int(); }
    for (at, c) in text.char_indices() { sum = sum * 3 + at * c.len_utf8(); }
    for w in text.to_bytes().windows(3) { sum = sum * 3 + Int(w[2]); }
    sum + text.chars().count()
}
"#;
    let p = Package::new("loops", main, &[("src/screen.tsr", SCREEN)]);
    assert_snapshot!("bare_loops", p.runs(&[0, 1]));
}

/// `sys.static_of` with an alignment, on both targets.
#[test]
fn aligned_memory() {
    let text = r#"
import std/sys;

struct Small { n: Byte }
struct Table { all: [UInt; 3] }
struct Plain { n: Int }

fn whole() -> Bool {
    // Safety: the memory is only looked at.
    @system {
        val small = sys.static_of<Small>(align: 4096) % 4096;
        val table = sys.static_of<Table>(align: 64) % 64;
        // The largest one counts, wherever it is.
        val again = sys.static_of<Table>() % 64;
        val plain = sys.static_of<Plain>() % 8;
        small + table + again + plain == 0
    }
}
"#;
    let main =
        "fn main() -> Never { show(if whole() { \"whole\" } else { \"not\" }); panic(\"end\") }";
    let p = Package::new(
        "aligned",
        main,
        &[("src/screen.tsr", SCREEN), ("src/whole.tsr", text)],
    );
    p.build();
    assert!(p.run(0).starts_with("whole\n"));
    p.write("src/main.tsr", "fn main() -> () { println(whole()); }");
    p.write("tsootr.toml", &MANIFEST.replace("none-x64", "linux-x64"));
    assert_eq!(p.tsootr(&["run"]), (true, "true\n".to_string()));
    let wrong = "import std/sys;\n// Safety: nothing uses it.\n\
                 fn main() -> () { _ = @system { sys.static_of<Int>(align: 48) }; }";
    p.write("src/main.tsr", wrong);
    p.write("src/whole.tsr", "");
    let (ok, text) = p.tsootr(&["check"]);
    assert!(!ok && text.contains("error[E1302]"), "{text}");
}

#[test]
fn forms_of_supplied_functions() {
    let text = r#"
import std/sys;

/// Safety: only the runtime calls it.
@system
@supplies(pages)
fn first(size: Int) -> Option<sys.PtrMut<Byte>> => none;

@supplies(pages)
fn without_mark(size: Int) -> Option<sys.PtrMut<Byte>> => none;

@supplies(pages)
fn with_type<T>(size: Int) -> Option<sys.PtrMut<Byte>> => none;

@supplies(panic)
fn other_parameter(size: Int) -> Never { loop {} }

@supplies(other)
fn other_name() -> () {}

struct X {}
impl X {
    @supplies(panic)
    fn method(self) -> Never { loop {} }
}
"#;
    let main = "fn main() -> Never { panic(\"end\") }";
    let p = Package::new("forms", main, &[("src/forms.tsr", text)]);
    let mut shown = p.tsootr(&["check"]).1;
    let two = format!(
        "{PAGES}\n{}",
        PAGES
            .replace("import std/sys;", "")
            .replace("more_pages", "others")
    );
    let two = two.replacen(
        "struct Memory { bytes: [Byte; 1048576] }\nstruct Used { size: Int }",
        "",
        1,
    );
    p.write("src/forms.tsr", &two);
    p.write("src/screen.tsr", SCREEN);
    shown += &p.tsootr(&["build"]).1;
    p.write("src/forms.tsr", PAGES);
    p.write("tsootr.toml", &MANIFEST.replace("code = true", ""));
    shown += &p.tsootr(&["check"]).1;
    assert_snapshot!("bare_forms", shown);
}
