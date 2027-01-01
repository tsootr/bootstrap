//! Small programs run by the interpreter and as machine code: both must end
//! in the same way.

#[path = "../../comptime/tests/programs/tasks.rs"]
mod tasks;

use base::source::SourceMap;
use comptime::builtin::num::{arithmetic, binary, convert_checked, fits, limits};
use comptime::ending::{fault_text, panic_text};
use comptime::run::Started;
use comptime::tasks::Clock;
use comptime::value::Value;
use comptime::{Ending, Fault, Machine};
use db::Db;
use link::Failed;
use resolve::{Pkg, loader};
use sir::{BinOp, FnRef};
use std::ffi::OsStr;
use std::fmt::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};
use types::Scalar;

/// What every program can read from standard input.
const INPUT: &[u8] = b"first\nsecond\r\n\nlast";

/// What the interpreter writes to standard output, and where it is in the
/// input.
#[derive(Default)]
struct Written(Vec<u8>, usize);

impl comptime::Output for Written {
    fn out(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.0.extend(data);
        Ok(())
    }

    fn err(&mut self, _: &[u8]) -> std::io::Result<()> {
        Ok(())
    }

    fn read(&mut self, max: usize) -> std::io::Result<Vec<u8>> {
        let rest = &INPUT[self.1..];
        let data = rest[..max.min(rest.len())].to_vec();
        self.1 += data.len();
        Ok(data)
    }
}

/// How a program ended: its exit code, what it wrote to standard error, and
/// what it wrote to standard output.
type End = (i32, String, String);

/// How much memory a compiled program can use, in KiB.
const MEMORY: u32 = 65536;

/// What a program can do with two numbers of 128 bits.
const WIDE: &str = r#"
fn tried<T: Show>(what: Str, f: fn() -> T) -> () with Stdio {
    match isolate(f) {
        ok(x) => print("{x}; "),
        err(e) => print("{what} {e.message}; "),
    }
}
fn each(a: TYPE, b: TYPE, n: Int, x: Float) -> () with Stdio {
    tried("+", fn() => a + b);
    tried("-", fn() => a - b);
    tried("*", fn() => a * b);
    tried("/", fn() => a / b);
    tried("%", fn() => a % b);
    print("{a < b} {a <= b} {a > b} {a >= b} {a == b} {a != b} {a.cmp(b):?} ");
    print("{a.checked_add(b):?} {a.checked_sub(b):?} {a.checked_mul(b):?} {a.checked_div(b):?} ");
    print("{a.saturating_add(b)} {a.saturating_sub(b)} {a.saturating_mul(b)} ");
    print("{a.wrapping_add(b)} {a.wrapping_sub(b)} {a.wrapping_mul(b)} ");
    print("{a & b} {a | b} {a ^ b} {~a} ");
    tried("shl", fn() => a << n);
    tried("shr", fn() => a >> n);
    print("{a.rotate_left(n)} {a.rotate_right(n)} ");
    print("{a.count_ones()} {a.leading_zeros()} {a.trailing_zeros()} ");
    tried("pow", fn() => a.pow(n / 16));
    print("{a:x} {b:o} {b:b} {TYPE.parse(a.to_str()) catch { _ => 0 }} ");
    tried("Int", fn() => Int(a));
    tried("UInt", fn() => UInt(b));
    tried("Int8", fn() => Int8(b));
    tried("UInt32", fn() => UInt32(b));
    tried("other", fn() => OTHER(a));
    tried("from Int", fn() => TYPE(n));
    print("{Float(a)} {Float32(a)} {Float(b)} ");
    tried("float", fn() => TYPE(x));
    tried("float", fn() => TYPE(Float(a)));
    tried("float", fn() => TYPE(Float32(x)));
    tried("float to UInt", fn() => UInt(x));
    tried("float to Int8", fn() => Int8(x));
    println("");
}
"#;

#[test]
fn random_wide_numbers() {
    std::thread::scope(|threads| {
        for (n, (ty, other)) in [("Int128", "UInt128"), ("UInt128", "Int128")]
            .into_iter()
            .enumerate()
        {
            threads.spawn(move || {
                let mut r = Random(0x1234_5678_9abc_def1 + n as u64);
                let mut text = WIDE.replace("TYPE", ty).replace("OTHER", other);
                text.push_str("fn main() -> () {\n");
                for _ in 0..60 {
                    let (a, b) = (r.wide(n == 0), r.wide(n == 0));
                    let shift = (r.next() % 140) as i64 - 5;
                    let x = match r.next() % 4 {
                        0 => r.float(),
                        1 => r.next() as f64 * 2f64.powi((r.next() % 66) as i32),
                        2 => -(r.next() as f64) * 2f64.powi((r.next() % 66) as i32),
                        _ => 2f64.powi((r.next() % 130) as i32),
                    };
                    _ = writeln!(text, "    each({a}, {b}, {shift}, {x:?});");
                }
                // A `Float` holds the smallest `Int128`, and not the
                // number after the largest.
                for x in [2f64.powi(127), 2f64.powi(128), 2f64.powi(64)] {
                    _ = writeln!(text, "    each(1, 0, 0, {x:?}); each(1, 1, 128, {:?});", -x);
                }
                text.push_str("}\n");
                let (expected, found) = both(&text);
                let found = found.unwrap_or_else(|what| panic!("not supported: {what:?}"));
                same_lines(&expected.2, &found.2, &text);
                assert_eq!((expected.0, expected.1.as_str()), (0, ""));
                assert_eq!(found.0, 0);
                let text_of_run = &expected.2;
                let mut wanted: Vec<String> = ["+", "-", "*", "pow"]
                    .map(|op| format!("the result of `{op}` doesn't fit `{ty}`"))
                    .into();
                wanted.extend(
                    ["Int", "UInt", "Int8", "UInt32", other, ty]
                        .map(|to| format!(" doesn't fit `{to}`; ")),
                );
                wanted.extend(["division by zero", "bits of an `"].map(String::from));
                for w in wanted {
                    let n = text_of_run.matches(&w).count();
                    assert!(n > 2, "{n} times {w}");
                }
            });
        }
    });
}

/// What every program is started with.
const ARGS: [&str; 4] = ["one", "", "two words", "ünï=😀"];

/// A directory of its own for each program.
fn directory() -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("tsootr-native-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Whether every program of the suite runs with `--sys-check`.
fn sys_check() -> bool {
    std::env::var_os("TSOOTR_SYS_CHECK").is_some()
}

/// Whether every program of the suite goes through the optimiser.
fn release() -> bool {
    std::env::var_os("TSOOTR_RELEASE").is_some()
}

/// A checked program in a directory of its own.
struct Loaded {
    dir: PathBuf,
    db: Db,
    sources: SourceMap,
    main: FnRef,
    /// The time stands still while a task runs.
    fixed: bool,
    /// It has many tasks, whose stacks need addresses.
    many_stacks: bool,
}

impl Drop for Loaded {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Loaded {
    fn new(text: &str) -> Loaded {
        let dir = directory();
        let file = dir.join("main.tsr");
        std::fs::write(&file, text).unwrap();
        let std = base::folders::std();
        let (mut db, mut sources) = (Db::new(), SourceMap::new());
        comptime::install(&db);
        let std = loader::StdSource::Dir(&std);
        loader::load_file(&mut db, &mut sources, &file, std, &dir).unwrap();
        for d in db.get::<comptime::PackageCheck>(&0).iter() {
            assert!(!d.is_error(), "{}", d.render(&sources));
        }
        let main = comptime::find_main(&db, Pkg::Local(0)).unwrap();
        Loaded {
            dir,
            db,
            sources,
            main,
            fixed: false,
            many_stacks: false,
        }
    }

    fn clock(&self) -> Clock {
        match self.fixed {
            true => Clock::Virtual(0),
            false => Clock::Real(Instant::now()),
        }
    }

    /// Where the compiled program is.
    fn program(&self) -> PathBuf {
        self.dir.join("program")
    }

    fn interpret(&self) -> End {
        let mut out = Written::default();
        let mut m = Machine::new(&self.db, Some(&self.sources), &mut out);
        m.real = true;
        m.clock = self.clock();
        m.started = Started {
            program: self.program().display().to_string(),
            args: ARGS.map(String::from).into(),
        };
        let (code, message) = match m.main(&self.main) {
            Ending::Value(_) => (0, String::new()),
            Ending::Error(text) => (1, text),
            Ending::Panic(p) => (101, panic_text(&m, &p)),
            Ending::Fault(Fault::Exit(code)) => (code.into(), String::new()),
            // Reports that no panic makes.
            Ending::Fault(
                f @ (Fault::Aborted(..) | Fault::StackOverflow(_) | Fault::Deadlock(_)),
            ) => {
                let (text, code) = fault_text(&m, f);
                (code as i32, text)
            }
            e => panic!("the interpreter stopped: {e:?}"),
        };
        (code, message, String::from_utf8(out.0).unwrap())
    }

    /// Writes the compiled program, or says what isn't supported.
    fn compile(&self) -> Result<(), Vec<String>> {
        let mut out = Written::default();
        let mut m = Machine::new(&self.db, Some(&self.sources), &mut out);
        m.sys_check = sys_check();
        m.real = true;
        m.clock = self.clock();
        let lir = match link::lir_of(&mut m, &self.main) {
            Ok(l) => l,
            Err(Failed::Refused(all)) => return Err(all.into_iter().map(|r| r.what).collect()),
            Err(e) => panic!("{e:?}"),
        };
        assert_eq!(lir::verify(&lir), Vec::<String>::new());
        let program = self.program();
        let optimised = link::compile(lir.clone(), true);
        std::fs::write(self.optimised(), link::executable(&optimised)).unwrap();
        let code = link::compile(lir, release());
        std::fs::write(&program, link::executable(&code)).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let debug = link::debug_sections(&m, &code);
        std::fs::write(self.object(), link::object(&code, &debug)).unwrap();
        Ok(())
    }

    /// The program that the optimiser makes, as a file that can't run yet.
    fn optimised(&self) -> PathBuf {
        self.dir.join("optimised")
    }

    /// Replaces the compiled program by the one of the optimiser. Says whether
    /// it is another one.
    fn use_optimised(&self) -> bool {
        let new = std::fs::read(self.optimised()).unwrap();
        if new == std::fs::read(self.program()).unwrap() {
            return false;
        }
        // A new file: the system can take a moment to see that the old one no
        // longer runs, and until then nobody can write to it.
        std::fs::remove_file(self.program()).unwrap();
        std::fs::write(self.program(), new).unwrap();
        let mode = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(self.program(), mode).unwrap();
        true
    }

    fn object(&self) -> PathBuf {
        self.dir.join("program.o")
    }

    /// Replaces the compiled program by one that `ld` makes of its object
    /// file.
    fn link(&self) {
        let mut ld = Command::new("ld");
        ld.arg("--fatal-warnings").arg("-o").arg(self.program());
        let out = ld.arg(self.object()).output().unwrap();
        assert!(out.status.success(), "{out:?}");
    }

    /// Runs the compiled program, after `change` had its say.
    fn execute(&self, change: impl Fn(&mut Command)) -> End {
        // Each stack of a task reserves 1 MiB, also when it uses little.
        let stacks = if self.many_stacks { 128 } else { 16 };
        let memory = if self.fixed || self.many_stacks {
            stacks * MEMORY
        } else {
            MEMORY
        };
        // The notes of `--sys-check` need more addresses than any limit has.
        // The checks take time, too.
        let (memory, time) = match sys_check() {
            true => ("unlimited".into(), 90),
            false => (memory.to_string(), 20),
        };
        let limited = format!("ulimit -v {memory}; ulimit -t {time}; exec \"$0\" \"$@\"");
        // Another test that starts a program at the same time can hold the
        // new file open for a moment.
        let input = self.dir.join("input");
        std::fs::write(&input, INPUT).unwrap();
        let busy = std::io::ErrorKind::ExecutableFileBusy;
        let done = loop {
            let mut command = Command::new("sh");
            command.args(["-c", &limited]).arg(self.program());
            command.args(ARGS);
            // The interpreter has one too.
            command.env("TSOOTR_WORKERS", "1");
            command.stdin(std::fs::File::open(&input).unwrap());
            change(&mut command);
            match command.output() {
                Err(e) if e.kind() == busy => {}
                // The shell says it in words.
                Ok(r) if r.stderr.ends_with(b": Text file busy\n") => {}
                r => break r.unwrap(),
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let code = done.status.code();
        let code = code.unwrap_or_else(|| panic!("signal {:?}", done.status.signal()));
        let err = String::from_utf8(done.stderr).unwrap();
        (code, err, String::from_utf8(done.stdout).unwrap())
    }
}

/// The same end without the number of calls that a backtrace leaves out. How
/// deep a recursion can go depends on the size of the frames.
fn without_depth((code, err, out): End) -> End {
    let is_number = |l: &&str| l.starts_with("  … and ") && l.ends_with(" more");
    let lines = err.lines().filter(|l| !is_number(l));
    (code, lines.map(|l| format!("{l}\n")).collect(), out)
}

/// Runs `text` in both ways. The second one is what compiled code doesn't
/// support, if that is the case. What the optimiser makes of it, and what `ld`
/// links, must do the same.
fn both(text: &str) -> (End, Result<End, Vec<String>>) {
    let p = Loaded::new(text);
    let expected = p.interpret();
    let found = p.compile().map(|()| {
        let found = p.execute(|_| {});
        if p.use_optimised() {
            let optimised = without_depth(p.execute(|_| {}));
            let found = without_depth(found.clone());
            assert_eq!(optimised, found, "a release build of {text}");
        }
        p.link();
        assert_eq!(p.execute(|_| {}), found, "{text}");
        found
    });
    (expected, found)
}

fn same_lines(expected: &str, found: &str, text: &str) {
    let first = text.lines().next().unwrap_or_default();
    for (n, (a, b)) in expected.lines().zip(found.lines()).enumerate() {
        assert_eq!(a, b, "line {} of the output of `{first}`", n + 1);
    }
    assert_eq!(expected, found, "{text}");
}

/// Both ways must end alike, and a panic with this message.
fn same(text: &str, code: i32, message: Option<&str>) {
    let (expected, found) = both(text);
    let found = found.unwrap_or_else(|what| panic!("not supported: {what:?}\n{text}"));
    assert_eq!((expected.0, found.0), (code, code), "{found:?}\n{text}");
    same_lines(&expected.2, &found.2, text);
    same_lines(&expected.1, &found.1, text);
    if let Some(m) = message {
        let line = found.1.lines().next().unwrap_or_default();
        assert_eq!(line, format!("panic: {m}"), "{text}");
    }
}

#[test]
fn control_flow() {
    same(
        r#"
fn fib(n: Int) -> Int { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }
fn gcd(own a: UInt32, own b: UInt32) -> UInt32 {
    mut x = a;
    mut y = b;
    while y != 0 { val t = x % y; x = y; y = t; }
    x
}
fn many(a: Int, b: Int, c: Int, d: Int, e: Int, f: Int, g: Int, h: Int8, i: Bool) -> Int {
    if i { a - b * c + d - e * f + g * Int(h) } else { 0 }
}
fn bump(mut n: Int, by: Int) -> () { n += by; }
fn swapped(n: Int) -> Int {
    mut a = 1;
    mut b = 2;
    for i in 0..n { val t = a; a = b; b = t + i; }
    a * 100 + b
}
fn kind(n: Int) -> Int { match n { 0 => 10, 1 | 2 => 20, 3..=9 => 30, _ => 40 } }
fn main() -> () {
    mut sum = 0;
    for i in 0..10 { if i == 7 { continue; } sum += i; }
    if sum != 38 { panic("sum"); }
    if fib(20) != 6765 { panic("fib"); }
    if gcd(48, 36) != 12 || gcd(7, 3) != 1 { panic("gcd"); }
    if many(1, 2, 3, 4, 5, 6, 7, -8, true) != -87 { panic("many"); }
    bump(&sum, 4);
    if sum != 42 { panic("bump"); }
    if swapped(5) != 607 { panic("swapped"); }
    if kind(0) + kind(2) + kind(5) + kind(77) != 100 { panic("kind"); }
}
"#,
        0,
        None,
    );
}

#[test]
fn values_in_memory() {
    same(
        r#"
struct Point { near: Bool, x: Int, small: Int16, y: Float }
variant Shape { Circle(Float), SinglePtr(Point, Int8), Nothing }
fn make(n: Int) -> Point { Point { near: n > 2, x: n, small: 7, y: 1.5 } }
fn area(s: Shape) -> Float {
    match s {
        .Circle(r) => r * r * 3.0,
        .SinglePtr(p, k) => Float(p.x) * p.y + Float(k),
        .Nothing => 0.0,
    }
}
fn half(n: Int) -> Option<Int> { if n % 2 == 0 { some(n / 2) } else { none } }
fn move_it(mut p: Point) -> () { p.x += 10; p.near = !p.near; }
fn turn(own t: (Int, (Int8, Int))) -> (Int, (Int8, Int)) { (t.1.1, (t.1.0, t.0)) }
fn main() -> () {
    mut p = make(3);
    if !p.near || p.x != 3 || p.small != 7 || p.y != 1.5 { panic("point"); }
    move_it(&p);
    if p.near || p.x != 13 { panic("moved"); }
    if area(.Circle(2.0)) != 12.0 { panic("circle"); }
    if area(.SinglePtr(make(4), -2)) != 4.0 { panic("box"); }
    if area(.Nothing) != 0.0 { panic("nothing"); }
    if (half(10) ?? 0) != 5 { panic("half"); }
    if half(3) is some(_) { panic("odd"); }
    mut t = (1, (Int8(2), 3));
    for _ in 0..3 { t = turn(t); }
    if t.0 != 3 || t.1.0 != 2 || t.1.1 != 1 { panic("turn"); }
    val xs: [Int; 5] = [3, 1, 4, 1, 5];
    mut sum = 0;
    for i in 0..5 { sum = sum * 10 + xs[i]; }
    if sum != 31415 { panic("array"); }
}
"#,
        0,
        None,
    );
}

#[test]
fn failures_as_values() {
    same(
        r#"
@derive(Error, Debug) variant Bad { @{ msg: "odd" } Odd, @{ msg: "big {0}" } Big(Int) }
fn half(n: Int) -> Int fails Bad {
    if n > 100 { fail .Big(n); }
    if n % 2 == 1 { fail .Odd; }
    n / 2
}
fn quarter(n: Int) -> Int fails Bad { try half(try half(n)) }
fn main() -> () {
    if (quarter(12) catch { _ => -1 }) != 3 { panic("quarter"); }
    val n = quarter(14) catch { .Odd => -1, .Big(b) => b };
    if n != -1 { panic("odd"); }
    val m = quarter(400) catch { .Odd => -1, .Big(b) => b };
    if m != 400 { panic("big"); }
}
"#,
        0,
        None,
    );
}

#[test]
fn texts() {
    same(
        r#"
struct Named { name: Str, n: Int }
variant Kind { Known(Str), Unknown }
struct Both { a: Named, b: Kind, c: (Str, Int) }
fn named(n: Int) -> Named { Named { name: "n{n}", n: n } }
fn longer(own s: Str) -> Str { mut t = s; t += "!"; t }
fn first(b: Both) -> Str { match b.b { .Known(s) => s.copy(), .Unknown => b.a.name.copy() } }
fn main() -> () {
    println("ünï {1} {-9223372036854775807 - 1} {true} {'é'} {'😀'}");
    mut s = "a";
    val old = s.copy();
    for i in 0..5 { s += s; s.push('b'); }
    println("{old} {s} {s.len()} {s == old} {old < s} {s.cmp(old) == .Greater}");
    println(longer(longer(old)));
    mut b = Both { a: named(1), b: .Known("k{s.len()}"), c: ("c{1}", 2) };
    println(first(b));
    b.b = .Unknown;
    b.a = named(300);
    println(first(b));
    println("{b.c.0}{b.c.1}");
    val small: UInt8 = 255;
    val big: UInt = 18446744073709551615;
    println("{small} {big} {Int8(-128)}");
}
"#,
        0,
        None,
    );
}

/// Writes far more than the memory that the program can use, so it has to
/// give the memory back.
#[test]
fn memory_is_given_back() {
    same(
        r#"
fn main() -> () {
    mut kept = "";
    for i in 0..3000 {
        mut s = "0123456789{i}";
        for _ in 0..12 { val t = s.copy(); s += t; }
        kept = if s.len() > 1000 { s } else { "x" };
    }
    println(kept.len());
}
"#,
        0,
        None,
    );
}

#[test]
fn panics() {
    let run = |body: &str, message: Option<&str>| {
        let text = format!("fn id<T: Plain>(x: T) -> T => x;\nfn main() -> () {{\n{body}\n}}\n");
        same(&text, 101, message);
    };
    run("panic(\"enough\");", Some("enough"));
    run("val x = 1 / id(0);", Some("division by zero"));
    run("val x = id(1) % id(0);", Some("division by zero"));
    let message = |op: &str, ty: &str| format!("overflow: the result of `{op}` doesn't fit `{ty}`");
    run(
        "val x = id(Int8(-128)) / id(Int8(-1));",
        Some(&message("/", "Int8")),
    );
    run("val x = -id(Int8(-128));", Some(&message("-", "Int8")));
    run(
        "val x = id(UInt(0)) - id(UInt(1));",
        Some(&message("-", "UInt")),
    );
    run(
        "mut n = 1; while true { n = n * 10; }",
        Some(&message("*", "Int")),
    );
    run("val x = Int8(id(200));", Some("200 doesn't fit `Int8`"));
    for i in [2, -1] {
        let message = format!("index {i} is out of bounds for length 2");
        let array = format!("val x: [Int; 2] = [1, 2]; val y = x[id({i})];");
        run(&array, Some(&message));
        run(
            &format!("val x = [1, 2]; val y = x[id({i})];"),
            Some(&message),
        );
    }
}

/// A panic of an operator is at its right side, also when that is a block or
/// has branches of which one didn't run.
#[test]
fn places_of_panics() {
    let at = |right: &str, column: usize| {
        let line = format!("    val x = id(9223372036854775807) + {right};");
        let text = format!("fn id(n: Int) -> Int => n;\nfn main() -> () {{\n{line}\n}}\n");
        same(
            &text,
            101,
            Some("overflow: the result of `+` doesn't fit `Int`"),
        );
        let (_, found) = both(&text);
        let trace = found.unwrap().1;
        assert!(
            trace.contains(&format!(":3:{column} in")),
            "{right}\n{trace}"
        );
    };
    at("1", 39);
    at("(1 + 1)", 40);
    at("id(1)", 39);
    at("(if id(1) == 1 { 5 } else { 1 })", 40);
    at("{ val a = 1; a }", 39);
}

/// Operators with constants at the limits of each kind, on both sides. In a
/// release build the constant is a part of the instruction if it fits.
#[test]
fn constants_at_the_limits() {
    let unsigned = |bits: u32| (0, (1i128 << bits) - 1);
    let signed = |bits: u32| (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1);
    let kinds = [
        ("Int8", signed(8)),
        ("Int16", signed(16)),
        ("Int32", signed(32)),
        ("Int", signed(64)),
        ("Byte", unsigned(8)),
        ("UInt16", unsigned(16)),
        ("UInt32", unsigned(32)),
        ("UInt", unsigned(64)),
    ];
    std::thread::scope(|threads| {
        for (kind, (lo, hi)) in kinds {
            let mut all = vec![lo, -129, -128, -1, 0, 1, 127, 128, 255, hi];
            all.extend([31, 32].iter().flat_map(|n| [(1 << n) - 1, 1 << n]));
            all.retain(|c| (lo..=hi).contains(c));
            all.sort_unstable();
            all.dedup();
            let name = |c: i128| match c == i64::MIN as i128 {
                true => "Int.MIN".to_string(),
                false => c.to_string(),
            };
            let mut text = format!(
                "fn less(a: {kind}, b: {kind}) -> {kind} => a.wrapping_sub(b);\n\
                 fn of(x: {kind}) -> () with Stdio {{\nmut bits: UInt = 0;\n"
            );
            for c in all.iter().map(|c| name(*c)) {
                for op in ["<", "<=", ">", ">=", "==", "!="] {
                    for test in [format!("x {op} {c}"), format!("{c} {op} x")] {
                        text +=
                            &format!("bits = bits.wrapping_mul(3); if {test} {{ bits += 1; }}\n");
                    }
                }
                text += &format!(
                    "print(\"{{x.wrapping_add({c})}} {{x.wrapping_sub({c})}} {{x.wrapping_mul({c})}} \");\n\
                     print(\"{{x & {c}}} {{x | {c}}} {{{c} ^ x}} {{less({c}, x)}} \");\n"
                );
                for sum in ["x + ", "x - ", "x * "].map(|a| format!("{a}{c}")) {
                    text += &format!(
                        "print(match isolate(fn() => {sum}) {{ ok(n) => \"{{n}} \", err(_) => \"! \" }});\n"
                    );
                }
                text += &format!(
                    "print(match isolate(fn() => {c} - x) {{ ok(n) => \"{{n}} \", err(_) => \"! \" }});\n"
                );
            }
            text += "println(\"{bits}\");\n}\nfn main() -> () with Stdio {\n";
            for c in all.iter().chain([&((lo + hi) / 3)]) {
                text += &format!("of({});\n", name(*c));
            }
            text += "}\n";
            threads.spawn(move || same(&text, 0, None));
        }
    });
}

/// Divisions by constants, which a release build turns into products. The
/// interpreter divides.
#[test]
fn divisions_by_constants() {
    let unsigned = |bits: u32| (0, (1i128 << bits) - 1);
    let signed = |bits: u32| (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1);
    let kinds = [
        ("Int8", signed(8)),
        ("Int16", signed(16)),
        ("Int32", signed(32)),
        ("Int", signed(64)),
        ("Byte", unsigned(8)),
        ("UInt16", unsigned(16)),
        ("UInt32", unsigned(32)),
        ("UInt", unsigned(64)),
    ];
    std::thread::scope(|threads| {
        for (kind, (lo, hi)) in kinds {
            let name = |c: i128| match c == i64::MIN as i128 {
                true => "Int.MIN".to_string(),
                false => c.to_string(),
            };
            let mut by = vec![1, 2, 3, 5, 7, 10, 16, 100, 127, 128, 641, 1000, 65535];
            by.extend([
                1 << 31,
                1_000_000_007,
                1 << 62,
                1 << 63,
                11400714819323198485,
            ]);
            by.extend([hi, hi - 1, hi / 2, hi / 2 + 1]);
            by.extend(by.clone().iter().map(|n| -n));
            by.push(lo);
            by.retain(|c| *c != 0 && (lo..=hi).contains(c));
            by.sort_unstable();
            by.dedup();
            let mut xs = vec![lo, lo + 1, hi - 1, hi, hi / 3, lo / 3];
            for d in &by {
                let last = hi / d * d;
                xs.extend([d - 1, *d, d + 1, -d, last - 1, last, last + 1, -last]);
            }
            xs.retain(|x| (lo..=hi).contains(x));
            xs.sort_unstable();
            xs.dedup();
            let mut text = format!("fn of(x: {kind}) -> () with Stdio {{\n");
            for d in by.iter().copied() {
                let d = name(d);
                // Only the smallest number divided by -1 doesn't fit.
                if d == "-1" {
                    text += "print(match isolate(fn() => x / -1) { ok(n) => \"{n} \", err(_) => \"! \" });\n\
                             print(match isolate(fn() => x % -1) { ok(n) => \"{n} \", err(_) => \"! \" });\n";
                    continue;
                }
                for op in ["/", "%"] {
                    text += &format!("print(\"{{x {op} {d}}} \");\n");
                }
            }
            text += "println(\"\");\n}\nfn main() -> () with Stdio {\n";
            for x in xs {
                text += &format!("of({});\n", name(x));
            }
            text += "}\n";
            threads.spawn(move || same(&text, 0, None));
        }
    });
}

/// The programs of `tests/programs`.
#[test]
fn files() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/programs");
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|f| f.unwrap().path())
        .collect();
    files.sort();
    assert!(files.len() > 5);
    std::thread::scope(|threads| {
        for f in &files {
            let text = std::fs::read_to_string(f).unwrap();
            // The last line says how a program ends that fails.
            let end = text
                .lines()
                .last()
                .and_then(|l| l.strip_prefix("// Exit code: "));
            let code = end.map_or(0, |n| n.parse().unwrap());
            threads.spawn(move || same(&text, code, None));
        }
    });
}

/// The examples that are one file and use only modules that exist.
#[test]
fn examples() {
    let dir = base::folders::repo().join("examples");
    let traits = std::fs::read_dir(dir.join("traits")).unwrap();
    let mut files: Vec<PathBuf> = traits.map(|f| f.unwrap().path()).collect();
    files.retain(|f| !f.ends_with("data.tsr"));
    files.push(dir.join("libs/crc32c.tsr"));
    assert!(files.len() > 16);
    std::thread::scope(|threads| {
        for f in &files {
            let text = std::fs::read_to_string(f).unwrap();
            threads.spawn(move || same(&text, 0, None));
        }
    });
}

/// Variables that aren't text, which the interpreter can't be given here.
#[test]
fn variables() {
    let p = Loaded::new(
        r#"
fn main() -> () {
    for (name, value) in env.vars() {
        if name.starts_with("V") { println("{name} is {value:?}"); }
    }
    for name in ["V1", "V2", "V3", "V4"] { println("{env.var(name):?}"); }
}
"#,
    );
    p.compile().unwrap();
    let (code, err, wrote) = p.execute(|c| {
        c.env_clear().env("V1", "").env("V2", "a=b=ü");
        c.env("V3", OsStr::from_bytes(b"a\xff"));
    });
    assert_eq!((code, &*err), (0, ""));
    // The shell can change their order.
    let mut lines: Vec<&str> = wrote.lines().collect();
    lines[..2].sort();
    let shown = r#"V1 is ""|V2 is "a=b=ü"|some("")|some("a=b=ü")|none|none"#;
    assert_eq!(lines.join("|"), shown);
}

/// `script` runs a program in a terminal.
#[test]
fn terminals() {
    let p = Loaded::new(
        r#"
import std/term;
fn main() -> () {
    val size = term.size().map(fn(s) => (s.columns(), s.rows()));
    println("{term.is_terminal(.Stdin)} {term.is_terminal(.Stdout)} {size:?} {term.colors():?}");
    println("{term.colors(.Stderr):?} {"red".red().show()}");
}
"#,
    );
    assert_eq!(p.compile(), Ok(()));
    let run = |setup: &str, vars: &[(&str, &str)]| {
        let mut command = Command::new("script");
        let inner = format!("{setup} exec {}", p.program().display());
        command.args(["-qec", &inner, "/dev/null"]).env_clear();
        command
            .env("PATH", "/usr/bin:/bin")
            .envs(vars.iter().copied());
        let out = command.stdin(std::process::Stdio::null()).output().unwrap();
        String::from_utf8(out.stdout).unwrap().replace("\r\n", "|")
    };
    let sized = "stty cols 100 rows 30;";
    let seen = run(sized, &[("TERM", "xterm")]);
    assert_eq!(seen, "true true some((100, 30)) Basic|Basic red|");
    let seen = run(
        "stty cols 0 rows 0;",
        &[("TERM", "a-256color"), ("COLORTERM", "x")],
    );
    assert_eq!(seen, "true true some((80, 24)) Ansi256|Ansi256 red|");
    let seen = run(sized, &[("COLORTERM", "24bit")]);
    assert_eq!(seen, "true true some((100, 30)) TrueColor|TrueColor red|");
    let seen = run(sized, &[("TERM", "dumb")]);
    assert_eq!(seen, "true true some((100, 30)) None|None red|");
    let seen = p.execute(|c| {
        c.env_clear().env("CLICOLOR_FORCE", "1");
    });
    assert_eq!(seen.2, "false false none Basic\nBasic red\n");
    let seen = p.execute(|c| {
        c.env_clear().env("CLICOLOR_FORCE", "1").env("NO_COLOR", "");
    });
    assert_eq!(seen.2, "false false none None\nNone red\n");
}

/// How many floats lie between two; all that aren't numbers are the same.
fn distance(a: f64, b: f64) -> u64 {
    if a.is_nan() || b.is_nan() {
        return if a.is_nan() && b.is_nan() {
            0
        } else {
            u64::MAX
        };
    }
    // The numbers in their order, with the two zeros next to each other.
    let place = |x: f64| match x.to_bits() {
        b if b >> 63 == 1 => -((b & (u64::MAX >> 1)) as i64) - 1,
        b => b as i64,
    };
    place(a).abs_diff(place(b))
}

/// No `Float` is nearer to a multiple of a quarter turn. The C library gives
/// another cosine; the exact one starts with -4.68716592425462761e-19.
#[test]
fn hardest_angle() {
    same(
        r#"
fn main() -> () {
    val x = Float.from_bits(8432616859780293119);
    println("{x} {x.sin()} {x.cos()} {x.tan()}");
    if x.cos() != -4.687165924254628e-19 { panic("wrong"); }
}
"#,
        0,
        None,
    );
}

/// The functions of floats, next to those of the C library, whose results are
/// also less than one unit in the last digit away from the exact ones.
#[test]
fn functions_of_floats() {
    let special = [
        0.0,
        -0.0,
        1.0,
        -1.0,
        0.5,
        2.0,
        -2.0,
        3.0,
        -3.0,
        -2.5,
        1e300,
        -1e300,
        1e-300,
        5e-324,
        f64::MAX,
        9007199254740991.0,
        -9007199254740993.0,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        709.782712893384,
        709.7827128933841,
        -745.1332191019411,
        -745.1332191019412,
        1024.0,
        -1074.0,
        -1075.0,
        1.0000000000000002,
        // Next to multiples of a quarter turn.
        std::f64::consts::FRAC_PI_2,
        -std::f64::consts::PI,
        1000000.5,
        1e22,
        0.9999999999999999,
    ];
    let mut pairs = Vec::new();
    for x in special {
        pairs.extend(special.map(|y| (x, y)));
    }
    let mut r = Random(0x2545_f491_4f6c_dd1d);
    let mut unit = || (r.next() >> 11) as f64 / 2f64.powi(53);
    for n in 0..1500 {
        let x = match n % 4 {
            0 => (unit() - 0.5) * 1500.0,
            1 => 0.9 + unit() * 0.2,
            2 => unit() * 10.0,
            _ => 2f64.powf((unit() - 0.5) * 2000.0),
        };
        pairs.push((x, (unit() - 0.5) * 40.0));
    }
    let bits = |f: fn(&(f64, f64)) -> f64| {
        let all: Vec<String> = pairs.iter().map(|p| f(p).to_bits().to_string()).collect();
        all.join(", ")
    };
    let text = format!(
        "val X: List<UInt> = [{}];\nval Y: List<UInt> = [{}];\n{}",
        bits(|p| p.0),
        bits(|p| p.1),
        r#"
fn main() -> () {
    for i in 0..X.len() {
        val (x, y) = (Float.from_bits(X[i]), Float.from_bits(Y[i]));
        val (a, b) = (Float32(x), Float32(y));
        println("{x.pow(y).to_bits()} {x.exp().to_bits()} {x.ln().to_bits()} {x.log2().to_bits()} {x.log10().to_bits()} {x.sin().to_bits()} {x.cos().to_bits()} {x.tan().to_bits()}");
        println("{a.pow(b).to_bits()} {a.exp().to_bits()} {a.ln().to_bits()} {a.log2().to_bits()} {a.log10().to_bits()} {a.sin().to_bits()} {a.cos().to_bits()} {a.tan().to_bits()}");
    }
}
"#
    );
    let (expected, found) = both(&text);
    let found = found.unwrap();
    assert_eq!((expected.0, found.0), (0, 0), "{} {}", expected.1, found.1);
    assert!(expected.2 == found.2, "the two ways differ");
    let mut lines = found.2.lines();
    for (x, y) in pairs {
        let mut next = || lines.next().unwrap().split(' ');
        let right = [
            x.powf(y),
            x.exp(),
            x.ln(),
            x.log2(),
            x.log10(),
            x.sin(),
            x.cos(),
            x.tan(),
        ];
        for (n, (a, b)) in next().zip(right).enumerate() {
            let a = f64::from_bits(a.parse().unwrap());
            assert!(
                distance(a, b) <= 1,
                "function {n} of {x:?} {y:?}: {a:?} {b:?}"
            );
        }
        // Calculated as `Float`, and rounded.
        let (x, y) = (x as f32 as f64, y as f32 as f64);
        let right = [
            x.powf(y),
            x.exp(),
            x.ln(),
            x.log2(),
            x.log10(),
            x.sin(),
            x.cos(),
            x.tan(),
        ];
        for (n, (a, b)) in next().zip(right).enumerate() {
            let a = f32::from_bits(a.parse().unwrap());
            let same = a == b as f32 && a.is_sign_negative() == b.is_sign_negative();
            assert!(
                same || a.is_nan() && b.is_nan(),
                "function {n} of {x:?} {y:?}: {a:?} {b:?}"
            );
        }
    }
}

/// Numbers that look random, the same in each run.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// A number of the type, often close to a limit or to 0.
    fn int(&mut self, s: Scalar) -> i128 {
        let (lo, hi) = limits(s);
        let near = (self.next() % 5) as i128;
        let n = match self.next() % 6 {
            0 => lo + near,
            1 => hi - near,
            2 | 3 => near - 2,
            4 => (self.next() % 200) as i128 - 100,
            _ => self.next() as i64 as i128,
        };
        comptime::builtin::num::wrap(n.clamp(lo, hi), s)
    }

    /// A number of 128 bits: often near a power of two, or 0.
    fn wide(&mut self, signed: bool) -> String {
        let bits = (self.next() as u128) << 64 | self.next() as u128;
        let near = (self.next() % 5) as u128;
        let n = match self.next() % 8 {
            0 | 1 => near.wrapping_sub(2),
            // Close to the limits of `Int128`.
            2 | 3 => (1u128 << 127).wrapping_add(near).wrapping_sub(3),
            4 => (1u128 << (self.next() % 128))
                .wrapping_add(near)
                .wrapping_sub(2),
            _ => bits >> (self.next() % 128),
        };
        match signed && self.next().is_multiple_of(2) {
            true => (n as i128).wrapping_neg().to_string(),
            false if signed => (n as i128).to_string(),
            false => n.to_string(),
        }
    }

    fn float(&mut self) -> f64 {
        match self.next() % 5 {
            0 => 0.0,
            1 => (self.next() % 9) as f64 / 4.0 - 1.0,
            2 => self.next() as i64 as f64,
            _ => (self.next() % 2_000_001) as f64 / 128.0 - 7000.0,
        }
    }
}

const INTS: [Scalar; 8] = [
    Scalar::Int8,
    Scalar::Int16,
    Scalar::Int32,
    Scalar::Int64,
    Scalar::UInt8,
    Scalar::UInt16,
    Scalar::UInt32,
    Scalar::UInt64,
];

const OPS: [(BinOp, &str); 11] = [
    (BinOp::Add, "+"),
    (BinOp::Sub, "-"),
    (BinOp::Mul, "*"),
    (BinOp::Div, "/"),
    (BinOp::Rem, "%"),
    (BinOp::Eq, "=="),
    (BinOp::Ne, "!="),
    (BinOp::Lt, "<"),
    (BinOp::Le, "<="),
    (BinOp::Gt, ">"),
    (BinOp::Ge, ">="),
];

const OP_NAMES: [&str; 11] = [
    "add", "sub", "mul", "div", "rem", "eq", "ne", "lt", "le", "gt", "ge",
];

/// Functions for every operator on `ty`, which hide the operands from the
/// compiler.
fn operators(ty: &str, floats: bool) -> String {
    let mut out = String::new();
    for ((op, sign), name) in OPS.iter().zip(OP_NAMES) {
        if floats && *op == BinOp::Rem {
            continue;
        }
        let to = if op.compares() { "Bool" } else { ty };
        let ty_name = ty.to_lowercase();
        _ = writeln!(
            out,
            "fn {name}_{ty_name}(a: {ty}, b: {ty}) -> {to} => a {sign} b;"
        );
    }
    out
}

fn literal(n: i128) -> String {
    match n {
        n if n < 0 => format!("({n})"),
        n => n.to_string(),
    }
}

#[test]
fn random_whole_numbers() {
    let mut r = Random(0x9e37_79b9_7f4a_7c15);
    std::thread::scope(|threads| {
        for s in INTS {
            let seed = r.next();
            threads.spawn(move || whole_numbers(s, Random(seed)));
        }
    });
}

fn whole_numbers(s: Scalar, mut r: Random) {
    let (ty, low) = (s.name(), s.name().to_lowercase());
    let mut text = operators(ty, false);
    // Conversions to the other types.
    for to in INTS.iter().filter(|t| **t != s) {
        let (to, name) = (to.name(), to.name().to_lowercase());
        _ = writeln!(text, "fn {low}_to_{name}(a: {ty}) -> {to} => {to}(a);");
    }
    let mut checks = Vec::new();
    let mut wrong = Vec::new();
    for n in 0..700 {
        let (a, b) = (r.int(s), r.int(s));
        let (op, name) = (OPS[n % OPS.len()].0, OP_NAMES[n % OPS.len()]);
        let call = format!("{name}_{low}({}, {})", literal(a), literal(b));
        let result = match op.compares() {
            true => match binary(op, &Value::Int(a), &Value::Int(b), Some(s)) {
                Ok(Value::Bool(x)) => Some(x.to_string()),
                x => panic!("{x:?}"),
            },
            false => arithmetic(op, a, b, s).map(literal),
        };
        match result {
            Some(x) => checks.push(format!("if {call} != {x} {{ panic(\"{call}\"); }}")),
            None => wrong.push(format!("val x = {call};")),
        }
        let to = INTS[r.next() as usize % INTS.len()];
        if to == s {
            continue;
        }
        let call = format!("{low}_to_{}({})", to.name().to_lowercase(), literal(a));
        match fits(a, to) {
            true => {
                let x = literal(a);
                checks.push(format!("if {call} != {x} {{ panic(\"{call}\"); }}"));
            }
            false => wrong.push(format!("val x = {call};")),
        }
    }
    // Several functions, because one has a frame for all its values.
    let mut calls = String::new();
    for (n, c) in checks.chunks(100).enumerate() {
        _ = writeln!(text, "fn part{n}() -> () {{\n    {}\n}}", c.join("\n    "));
        _ = writeln!(calls, "    part{n}();");
    }
    same(&format!("{text}fn main() -> () {{\n{calls}}}\n"), 0, None);
    assert!(wrong.len() > 50);
    for w in wrong.iter().step_by(wrong.len() / 6) {
        same(&format!("{text}fn main() -> () {{ {w} }}\n"), 101, None);
    }
}

/// The programs with tasks that the interpreter is tested with.
#[test]
fn programs_with_tasks() {
    // The interpreter counts steps where compiled code goes by the time.
    let by_steps = "a task that never waits gives way";
    let all = tasks::GROUPS.iter().flat_map(|g| g.1);
    let all: Vec<_> = all.filter(|p| p.0 != by_steps).collect();
    std::thread::scope(|threads| {
        for part in all.chunks(all.len().div_ceil(6)) {
            threads.spawn(move || {
                for (name, body) in part {
                    let mut p = Loaded::new(&tasks::source(body));
                    p.fixed = true;
                    p.compile().unwrap();
                    assert_eq!(p.interpret(), p.execute(|_| {}), "{name}");
                }
            });
        }
    });
}

/// Writes random blocks with tasks.
struct Tasks {
    random: Random,
    out: String,
    /// The next number that a statement writes.
    next: u32,
}

impl Tasks {
    fn below(&mut self, n: u64) -> u64 {
        self.random.next() % n
    }

    fn number(&mut self) -> u32 {
        self.next += 1;
        self.next
    }

    fn line(&mut self, text: &str) {
        self.out.push_str(text);
        self.out.push('\n');
    }

    /// `depth` bounds how far blocks are nested, and `inside` says whether a
    /// scope of this function is open.
    fn block(&mut self, depth: u32, inside: bool) {
        for _ in 0..1 + self.below(4) {
            self.statement(depth, inside);
        }
    }

    fn nested(&mut self, start: &str, depth: u32, inside: bool, end: &str) {
        self.line(start);
        self.block(depth, inside);
        self.line(end);
    }

    fn statement(&mut self, depth: u32, inside: bool) {
        let n = self.number();
        let few = self.below(6);
        let deep = if depth == 0 { 0 } else { 9 };
        match self.below(13 + deep) {
            0 => self.line(&format!("println({n});")),
            1 => self.line(&format!("sleep({few}ms);")),
            2 => self.line(&format!("defer println(\"defer {n}\");")),
            3 => self.line(&format!("val v{n} = Loud {{ n: {n} }};")),
            4 => self.line(&format!("_ = try hit({n});")),
            5 => self.line(&format!("boom({n});")),
            6 => self.line("check_cancel();"),
            7 => self.line(&format!(
                "t{}.send({n}) catch {{ e => println(e) }};",
                few % 2
            )),
            8 => self.line(&format!("println(\"{n}: {{r{}.recv():?}}\");", few % 2)),
            9 => self.line(&format!("println(\"{n}: {{r{}.try_recv():?}}\");", few % 2)),
            10 => {
                self.line("select {");
                self.line(&format!(
                    "x{n} = r0.recv() => println(\"{n}: {{x{n}:?}}\"),"
                ));
                match few {
                    0 | 1 => self.line(&format!("_ = t1.send({n}) catch {{}} => println({n}),")),
                    2 => self.line(&format!("default => println(\"none {n}\"),")),
                    _ => self.line(&format!("y{n} = r1.recv() => println(y{n} ?? {n}),")),
                }
                if few != 2 {
                    self.line(&format!("after({few}ms) => println(\"after {n}\"),"));
                }
                self.line("}");
            }
            11 => self.line(&format!(
                "m.lock(fn(mut x) => {{ x += {n}; println(x); }});"
            )),
            12 => self.line("turn();"),
            13..=15 if inside => self.nested("spawn {", depth - 1, false, "};"),
            16 if inside => {
                let start = format!("val s{n} = spawn {{");
                self.nested(&start, depth - 1, false, &format!("try hit({n}) }};"));
                self.block(depth - 1, false);
                match few {
                    0 => self.line(&format!("s{n}.cancel();")),
                    _ => self.line(&format!("println(try s{n}.join());")),
                }
            }
            17 => {
                self.line(&format!("val w{n} = race {{ spawn {{"));
                self.block(depth - 1, false);
                let middle = format!("try hit({n}) }}; spawn {{");
                self.nested(&middle, depth - 1, false, "0 } } catch { _ => -1 };");
                self.line(&format!("println(\"won {{w{n}}}\");"));
            }
            18 => {
                let start = format!("parallel for i{n} in 0..{few} {{ println(i{n});");
                self.nested(&start, depth - 1, false, "}");
            }
            19 => {
                self.line(&format!("val o{n} = timeout({few}ms) {{"));
                self.nested("", depth - 1, false, &format!("{n} }} catch {{ e => {{"));
                self.line(&format!("println(\"{n}: {{e:?}}\"); 0 }} }};"));
                self.line(&format!("println(o{n});"));
            }
            _ => self.nested("scope {", depth - 1, true, "};"),
        }
    }
}

/// The same, but what these blocks write depends on nothing except the order
/// of the lines.
impl Tasks {
    fn steady_block(&mut self, depth: u32) {
        for _ in 0..1 + self.below(4) {
            self.steady(depth);
        }
    }

    fn steady(&mut self, depth: u32) {
        let n = self.number();
        let few = 1 + self.below(4);
        let deep = if depth == 0 { 0 } else { 7 };
        match self.below(7 + deep) {
            0 => self.line(&format!("println(\"{n} {{shared}}\");")),
            1 => self.line(&format!("sleep({few}us);")),
            2 => self.line(&format!("val v{n} = Loud {{ n: {n} }};")),
            3 => self.line(&format!("println(\"{n}: {{hit({n}) catch {{ _ => -1 }}}}\");")),
            4 => self.line(&format!(
                "match isolate(fn() => boom({n})) {{ .ok(_) => println({n}), .err(e) => println(e.message) }}"
            )),
            5 => self.line(&format!(
                "val l{n} = shared.split(\" \").map(fn(w) => \"{{w}}{n}\"); println(\"{{l{n}:?}}\");"
            )),
            6 => self.line(&format!("m.lock(fn(mut x) => {{ x += {n}; }});")),
            // Tasks that nobody joins, and some that are.
            7..=9 => {
                self.line("scope {");
                for _ in 0..few {
                    self.line("spawn {");
                    self.steady_block(depth - 1);
                    self.line("};");
                }
                self.line(&format!("val s{n} = spawn {{"));
                self.steady_block(depth - 1);
                self.line(&format!("\"{{shared}} {n}\" }};"));
                self.steady_block(depth - 1);
                self.line(&format!("println(s{n}.join());\n}}"));
            }
            10 | 11 => {
                self.line(&format!("parallel for i{n} in 0..{} {{ println(\"{n}: {{i{n}}}\");", 3 * few));
                self.steady_block(depth - 1);
                self.line("}");
            }
            // One failure: nobody else is cancelled.
            12 => {
                self.line("scope { spawn {");
                self.steady_block(depth - 1);
                self.line(&format!(
                    "println(try hit({n})); }} }} catch {{ e => println(\"{n}: {{e:?}}\") }};"
                ));
            }
            // Several tasks send, and several receive.
            _ => self.line(&format!(
                r#"{{
    val (tx, rx) = channel<Str>(capacity: {});
    val got = Mutex.new((0, 0));
    scope {{
        spawn {{
            parallel for p in 0..{few} {{
                for i in 0..{} {{ tx.send("{{p * 1000 + i}}") catch {{ _ => panic("closed") }}; }}
            }}
            tx.close();
        }};
        for r in 0..{few} {{
            spawn {{
                for x in rx {{
                    val k = x.parse<Int>() catch {{ _ => 0 }};
                    got.lock(fn(mut g) => {{ g.0 += 1; g.1 += k; }});
                }}
            }};
        }}
    }}
    println("{n} got {{got.lock(fn(mut g) => g)}}");
}}"#,
                self.next % 4,
                n % 50
            )),
        }
    }
}

/// Random programs whose tasks write the same lines with any number of
/// workers, only in another order.
#[test]
fn same_results_on_several_workers() {
    let start = r#"
import std/sync.{Mutex};
@derive(Error, Debug, Eq)
variant Bad { @{ msg: "odd {n}" } Odd(n: Int) }
struct Loud { n: Int }
impl Drop for Loud with Stdio { fn drop(mut self) -> () { println("drop {self.n}"); } }
fn hit(n: Int) -> Int fails Bad { if n % 3 == 0 { fail .Odd(n) } n }
fn boom(n: Int) -> () { if n % 2 == 0 { panic("boom {n}"); } }
"#;
    let sorted = |text: &str| {
        let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
        lines.sort();
        lines
    };
    std::thread::scope(|threads| {
        for part in 0..4 {
            threads.spawn(move || {
                let mut t = Tasks {
                    random: Random(0x7777_1234_9876_0001 + part),
                    out: start.into(),
                    next: 0,
                };
                let mut main = String::from("fn main() -> () {\n");
                for case in 0..15 {
                    t.line(&format!(
                        "fn case{case}(shared: Str) -> () with Clock, Stdio {{"
                    ));
                    t.line("val m = Mutex.new(0);");
                    t.steady_block(3);
                    t.steady(3);
                    t.line("println(\"sum {m.lock(fn(mut x) => x)}\");\n}");
                    _ = writeln!(main, "case{case}(\"text of {{{case}}}\");");
                }
                t.line(&main);
                t.line("}");
                let mut p = Loaded::new(&t.out);
                p.compile().unwrap();
                p.many_stacks = true;
                let expected = p.interpret();
                assert_eq!((expected.0, &*expected.1), (0, ""));
                for workers in ["1", "2", "4", "12", "12"] {
                    let found = p.execute(|c| _ = c.env("TSOOTR_WORKERS", workers));
                    assert_eq!((found.0, &*found.1), (0, ""), "{workers} workers");
                    assert_eq!(sorted(&expected.2), sorted(&found.2), "{workers} workers");
                }
            });
        }
    });
}

/// 40 random blocks with tasks, which fail, panic, are cancelled and wait for
/// each other. Each one has a deadline, so none waits for ever.
fn random_blocks(seed: u64) -> String {
    let start = r#"
import std/sync.{Mutex};
@derive(Error, Debug, Eq)
variant Bad { @{ msg: "odd {n}" } Odd(n: Int) }
struct Loud { n: Int }
impl Drop for Loud with Stdio { fn drop(mut self) -> () { println("drop {self.n}"); } }
fn hit(n: Int) -> Int fails Bad { if n % 3 == 0 { fail .Odd(n) } n }
fn boom(n: Int) -> () { if n % 7 == 0 { panic("boom {n}"); } }
fn turn() -> () { scope { spawn {} } }
"#;
    let mut t = Tasks {
        random: Random(0x5555_1234_9876_0001 + seed),
        out: start.into(),
        next: 0,
    };
    let mut main = String::from("fn main() -> () {\n");
    for case in 0..40 {
        t.line(&format!(
            "fn case{case}() -> () fails Bad with Clock, Stdio {{"
        ));
        t.line("val (t0, r0) = channel<Int>(capacity: 0);");
        t.line("val (t1, r1) = channel<Int>(capacity: 2);");
        t.line("val m = Mutex.new(0);");
        t.nested("scope {", 3, true, "}\n}");
        _ = writeln!(
            main,
            r#"println("== {case}");
match isolate(fn() => {{ timeout(100ms) {{ try case{case}(); }} catch {{ e => println("{{e:?}}") }}; }}) {{
    ok(_) => println("ended"),
    err(e) => println("{{e}}\n{{e.backtrace}}"),
}}"#
        );
    }
    t.line(&main);
    t.line("}");
    t.out
}

#[test]
fn random_tasks() {
    std::thread::scope(|threads| {
        for part in 0..6 {
            threads.spawn(move || {
                let text = random_blocks(part);
                let mut p = Loaded::new(&text);
                p.fixed = true;
                p.compile().unwrap();
                let (expected, found) = (p.interpret(), p.execute(|_| {}));
                same_lines(&expected.2, &found.2, &text);
                assert_eq!((expected.0, expected.1), (found.0, found.1));
                assert_eq!(found.0, 0, "{}", found.2);
            });
        }
    });
}

/// The same kind of programs with several workers and the real clock. What
/// they print depends on who is faster, but each block ends.
#[test]
fn random_tasks_on_several_workers() {
    std::thread::scope(|threads| {
        for part in 0..4 {
            threads.spawn(move || {
                let mut p = Loaded::new(&random_blocks(100 + part));
                p.compile().unwrap();
                p.many_stacks = true;
                for workers in ["2", "4", "12"] {
                    let (code, error, out) = p.execute(|c| _ = c.env("TSOOTR_WORKERS", workers));
                    assert_eq!((code, &*error), (0, ""), "{workers} workers: {out}");
                    let ended = |l: &&str| *l == "ended" || l.starts_with("the task panicked");
                    assert_eq!(out.lines().filter(ended).count(), 40, "{out}");
                }
            });
        }
    });
}

/// Many tasks on several workers count every value that they make, send,
/// receive and destroy. No number depends on who is faster.
#[test]
fn stress() {
    let mut p = Loaded::new(include_str!("workers/stress.tsr"));
    p.compile().unwrap();
    p.many_stacks = true;
    let expected = "\
0: 1279200 1279200 0
1: 2558400 2558400 0
3: 3837600 3837600 0
50: 5116800 5116800 0
storms: 0
storms at once: 0
ends: 359400 0
lock: 16000
";
    for workers in ["3", "4", "12", "12"] {
        let found = p.execute(|c| _ = c.env("TSOOTR_WORKERS", workers));
        assert_eq!(
            found,
            (0, String::new(), expected.into()),
            "{workers} workers"
        );
    }
}

/// Runs a program whose input stays open. `later` comes when the output has
/// `mark`, however long the program takes to get there.
fn with_open_input(p: &Loaded, workers: &str, mark: &str, later: &[u8]) -> (Option<i32>, String) {
    use std::io::{Read, Write};
    let mut command = Command::new("timeout");
    command.args(["-s", "KILL", "20"]).arg(p.program());
    command.arg(&p.dir).env("TSOOTR_WORKERS", workers);
    let (input, output) = (std::process::Stdio::piped(), std::process::Stdio::piped());
    let mut child = command.stdin(input).stdout(output).spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = child.stdout.take().unwrap();
    let mut out = Vec::new();
    let mut part = [0; 256];
    while !String::from_utf8_lossy(&out).contains(mark) {
        match output.read(&mut part).unwrap() {
            0 => break,
            n => out.extend(&part[..n]),
        }
    }
    // The program may have ended.
    _ = input.write_all(later);
    output.read_to_end(&mut out).unwrap();
    drop(input);
    let out = String::from_utf8(out).unwrap();
    (child.wait().unwrap().code(), out)
}

/// Only the task that reads waits for input, and it can be stopped.
#[test]
fn waits_for_input() {
    let mut p = Loaded::new(
        r#"
struct N(Str);
impl Drop for N with Stdio { fn drop(mut self) -> () { println("drop {self.0}"); } }
fn read(n: Int) -> Bytes with Stdio => Stdio.read(n) catch { _ => panic("no input") };
fn main() -> () {
    val got = timeout(100ms) {
        scope {
            spawn { for i in 0..3 { sleep(5ms); println("tick {i}"); } };
            val x = N("reader");
            println("{read(10):?} {x.0}");
        }
        1
    } catch { _ => 0 };
    println("{got}");
    // Nobody took what comes now.
    scope {
        spawn { println("{read(100):?}"); };
        spawn { for i in 3..6 { sleep(5ms); println("tick {i}"); } };
    }
    println("{read(0):?}");
}
"#,
    );
    p.compile().unwrap();
    p.many_stacks = true;
    let expected = "\
tick 0
tick 1
tick 2
drop reader
0
tick 3
tick 4
tick 5
b\"later\"
b\"\"
";
    for workers in ["1", "4"] {
        let found = with_open_input(&p, workers, "tick 5\n", b"later");
        assert_eq!(found, (Some(0), expected.into()), "{workers} workers");
    }
}

/// Output that nobody takes holds up only the task that writes it.
#[test]
fn waits_for_output() {
    use std::io::{BufRead, BufReader, Read};
    let p = Loaded::new(
        r#"
fn main() -> () {
    scope {
        spawn { for i in 0..20000 { println("line {i}"); } eprintln("all written"); };
        spawn { for i in 0..4 { sleep(5ms); eprintln("tick {i}"); } };
    }
}
"#,
    );
    p.compile().unwrap();
    for workers in ["1", "4"] {
        let mut command = Command::new("timeout");
        command.args(["-s", "KILL", "20"]).arg(p.program());
        command.env("TSOOTR_WORKERS", workers);
        let (output, error) = (std::process::Stdio::piped(), std::process::Stdio::piped());
        let mut child = command.stdout(output).stderr(error).spawn().unwrap();
        // The pipe has no room for all lines, so the ticks come first.
        let mut errors = BufReader::new(child.stderr.take().unwrap()).lines();
        for i in 0..4 {
            assert_eq!(errors.next().unwrap().unwrap(), format!("tick {i}"));
        }
        let mut out = String::new();
        let mut output = child.stdout.take().unwrap();
        output.read_to_string(&mut out).unwrap();
        let wanted: String = (0..20000).map(|i| format!("line {i}\n")).collect();
        assert!(out == wanted, "{workers} workers");
        assert_eq!(errors.next().unwrap().unwrap(), "all written");
        assert_eq!(child.wait().unwrap().code(), Some(0));
    }
}

/// Many tasks read files and input at the same time, and are stopped at any
/// moment. Each one destroys its values.
#[test]
fn cancelled_calls() {
    let mut p = Loaded::new(include_str!("workers/calls.tsr"));
    p.compile().unwrap();
    p.many_stacks = true;
    let expected = "blocked: 0 true\ngiven up: 0\nfiles: 0\nall files: 0\n";
    for workers in ["1", "3", "12"] {
        let found = with_open_input(&p, workers, "", b"");
        assert_eq!(found, (Some(0), expected.into()), "{workers} workers");
    }
}

/// Programs that end while several workers run or sleep.
#[test]
fn ends_on_several_workers() {
    let cases = [
        (
            "scope { for i in 0..6 { spawn { val (tx, rx) = channel<Int>(capacity: 0); _ = rx.recv(); }; } }",
            1,
            "error: deadlock: every task waits for another one\n",
        ),
        (
            "scope { for i in 0..6 { spawn { sleep(1ms * i); if i == 5 { panic(\"five\"); } sleep(1h); }; } }",
            101,
            "panic: five\n",
        ),
        (
            "scope { for i in 0..6 { spawn { println(deep(if i == 5 { 100000000 } else { i })); }; } }",
            134,
            "error: stack overflow\n",
        ),
        (
            "scope { for i in 0..6 { spawn { loop { if i == 9 { break; } } }; } sleep(5ms); Process.exit(7); }",
            7,
            "",
        ),
    ];
    for (body, code, error) in cases {
        let deep = "fn deep(n: Int) -> Int => if n == 0 { 0 } else { 1 + deep(n - 1) };";
        let mut p = Loaded::new(&format!("{deep}\nfn main() -> () {{ {body} }}"));
        p.compile().unwrap();
        p.many_stacks = true;
        for workers in ["2", "4", "12"] {
            let found = p.execute(|c| _ = c.env("TSOOTR_WORKERS", workers));
            assert_eq!(found.0, code, "{body}: {}", found.1);
            assert!(found.1.starts_with(error), "{body}: {}", found.1);
        }
    }
}

/// The clock of the system: tasks sleep at the same time, and not longer than
/// they have to.
#[test]
fn sleeping() {
    let text = r#"
fn main() -> () {
    val start = Instant.now();
    scope {
        for i in 0..50 { spawn { sleep(20ms * (5 - i % 5)); print("{5 - i % 5}"); }; }
    }
    println("");
    val slow = timeout(20ms) { sleep(1h); 1 } catch { e => { println(e); 2 } };
    val d = start.elapsed();
    println("{slow} {d >= 120ms} {d < 1s}");
}
"#;
    let p = Loaded::new(text);
    p.compile().unwrap();
    let (code, err, out) = p.execute(|_| {});
    let order: String = (1..6).map(|n| n.to_string().repeat(10)).collect();
    let expected = format!("{order}\ndeadline of 20ms exceeded\n2 true true\n");
    assert_eq!((code, &*err, out), (0, "", expected));
}

/// Growing and shrinking a value doesn't copy what it has each time. Any of
/// these would take more than ten seconds with such copies.
#[test]
fn growing() {
    let text = r#"
struct Page { text: Str }
fn main() -> () {
    val start = Instant.now();
    val n = 400000;
    mut a = "";
    mut b = BytesBuilder.new();
    mut c = b"";
    mut d = Page { text: "" };
    for _ in 0..n { a += "ab"; b.write(b"ab"); c += b"ab"; d.text.push_str("ab"); }
    println("{a.len()} {b.len()} {c.len()} {d.text.len()}");
    mut m: Map<Int, Int> = [:];
    for i in 0..10000 { m[i] = i; }
    for i in 0..5000 { _ = m.remove(i * 2); }
    for i in 0..5000 { _ = m.remove(i); }
    println("{m.len()}");
    println("{start.elapsed() < LIMIT}");
}
"#;
    // With the checks of system code it takes longer, with copies too.
    let limit = if sys_check() { "20s" } else { "5s" };
    let p = Loaded::new(&text.replace("LIMIT", limit));
    p.compile().unwrap();
    let expected = "800000 800000 800000 800000\n2500\ntrue\n";
    assert_eq!(p.execute(|_| {}), (0, String::new(), expected.into()));
}

/// Tasks that never wait give way to the others, and to those whose time has
/// come. What a list or a channel looks like in between can't be seen.
#[test]
fn giving_way() {
    let text = r#"
fn fib(n: Int) -> Int => if n < 2 { n } else { fib(n - 1) + fib(n - 2) };
fn main() -> () {
    val order = SyncSharedPtr.new(Atomic<Int>.new(0));
    val (tx, rx) = channel<Str>(capacity: 3);
    val (a, from_a) = channel<Int>(capacity: 0);
    val (b, from_b) = channel<Int>(capacity: 0);
    b.close();
    val total = scope {
        val loops = spawn { while order.load() < 5 {} 1 };
        val calls = spawn { mut n = 0; while order.load() < 5 { n = fib(15); } n };
        spawn { for _ in 0..5 { sleep(2ms); order.add(1); } };
        for t in 0..4 {
            val mine = tx.copy();
            spawn { mut kept: List<Int> = []; for i in 0..20000 { kept.push(i); mine.send("{i % 10}") catch {}; } }
        }
        spawn { for i in 0..3 { a.send(i) catch {}; } };
        val sum = spawn { mut sum = 0; for _ in 0..80000 { sum += (rx.recv() ?? "").len(); } sum };
        mut got = 0;
        // One of the channels is always ready.
        while got < 3 {
            select { x = from_a.recv() => { got += 1; }, x = from_b.recv() => {} }
        }
        loops.join() + calls.join() + sum.join()
    };
    println("{total} {order.load()}");
}
"#;
    let p = Loaded::new(&format!("import std/sync.{{Atomic}};\n{text}"));
    p.compile().unwrap();
    for _ in 0..3 {
        let end = p.execute(|_| {});
        assert_eq!(end, (0, String::new(), "80611 5\n".into()));
    }
}

/// Stacks are used again, and what belongs to a task is given back: the
/// program can't use the memory of all its tasks at once.
#[test]
fn many_tasks() {
    let text = r#"
fn work(n: Int) -> Str { "{n}".repeat(100) }
fn main() -> () {
    mut sum = 0;
    for i in 0..20000 {
        sum += scope {
            val a = spawn work(i);
            val b = spawn { check_cancel(); i };
            spawn work(i + 1);
            a.join().len() + b.join()
        };
    }
    println(sum);
}
"#;
    same(text, 0, None);
}

/// Recursion that doesn't end. The last line of the report counts the other
/// calls, whose number differs.
#[test]
fn stack_overflow() {
    let text = "fn down(n: Int) -> Int => down(n + 1) + 1;\n\
        fn main() -> () { println(\"start\"); println(down(0)); }";
    let (expected, found) = both(text);
    let found = found.unwrap();
    assert_eq!((expected.0, found.0), (134, 134), "{found:?}");
    assert_eq!(expected.2, found.2);
    let lines = |s: &str| s.lines().map(String::from).collect::<Vec<_>>();
    let (a, b) = (lines(&expected.1), lines(&found.1));
    assert_eq!((a.len(), b.len()), (22, 22));
    assert_eq!(a[..21], b[..21]);
    assert!(b[21].starts_with("  … and "), "{}", b[21]);
}

/// A function with a large frame. The interpreter doesn't run it: it would
/// need too much memory.
#[test]
fn stack_overflow_compiled() {
    let text = "fn wide(xs: [Int; 2000]) -> Int { mut ys = xs; ys[7] = 1; wide(ys) + 1 }\n\
        fn main() -> () { println(\"made\"); println(wide([0; 2000])); }";
    let p = Loaded::new(text);
    p.compile().unwrap();
    let (code, err, wrote) = p.execute(|_| {});
    assert_eq!((code, &*wrote), (134, "made\n"), "{err}");
    assert!(err.starts_with("error: stack overflow\n  at "), "{err}");
}

/// Something keeps a borrowed implementation after its `using` block.
#[test]
fn borrowed_implementation() {
    let start = "capability trait Voice { fn say(self) -> (); }\n\
        struct Loud { name: Str }\n\
        impl Voice for Loud with Stdio { fn say(self) -> () { println(self.name); } }\n\
        impl Drop for Loud with Stdio { fn drop(mut self) -> () { println(\"end\"); } }\n";
    let main = "fn main() -> () { val v = Loud { name: \"a\".copy() }; val f = keep(v); f(); }\n";
    let message = "a borrowed value is still kept as the implementation of a capability \
        after its `using` block";
    let ends = [
        (
            "fn keep(v: Loud) -> fn() -> () { using Voice = v { fn() => Voice.say() } }",
            Some(message),
        ),
        // Nothing keeps it.
        (
            "fn keep(v: Loud) -> fn() -> () with Stdio { using Voice = v { using Voice = v { Voice.say(); } } fn() => () }",
            None,
        ),
    ];
    for (keep, message) in ends {
        let code = if message.is_some() { 101 } else { 0 };
        same(&format!("{start}{keep}\n{main}"), code, message);
    }
    let own = "fn keep(own v: Loud) -> fn() -> () { using Voice = v { fn() => Voice.say() } }";
    same(&format!("{start}{own}\n{main}"), 0, None);
}

/// While another task runs, that ends the program, also inside `isolate`.
#[test]
fn borrowed_implementation_with_tasks() {
    let start = "capability trait Voice { fn say(self) -> (); }\n\
        struct Loud { name: Str }\n\
        impl Voice for Loud with Stdio { fn say(self) -> () { println(self.name); } }\n\
        fn keep(v: Loud) -> fn() -> () { using Voice = v { fn() => Voice.say() } }\n\
        fn stopped() -> () with Stdio {\n\
            println(isolate(fn() { _ = keep(Loud { name: \"a\".copy() }); }).is_err());\n\
        }\n";
    let message = "a borrowed value is still kept as the implementation of a capability \
        after its `using` block";
    let ends = [
        // The task has ended.
        ("scope as s { s.spawn { println(1); }; } stopped();", None),
        (
            "scope as s { s.spawn { sleep(50ms); }; stopped(); }",
            Some(message),
        ),
        ("scope as s { s.spawn { stopped(); }; }", Some(message)),
    ];
    for (main, message) in ends {
        let code = if message.is_some() { 101 } else { 0 };
        let text = format!("{start}fn main() -> () {{ {main} println(\"end\"); }}\n");
        same(&text, code, message);
    }
}

/// Texts of floats with few and with many digits, read in both ways.
#[test]
fn random_decimals() {
    let mut r = Random(0x0bad_cafe_1234_5677);
    let mut text = String::from(
        "fn read(s: Str) -> () with Stdio {\n    val x = Float.parse(s) catch { e => { println(\"{e}\"); return; } };\n    val y = Float32.parse(s) catch { _ => 0.0 };\n    println(\"{x} {y}\");\n}\nfn main() -> () {\n",
    );
    for n in 0..500 {
        let digits = 1 + r.next() % if n % 3 == 0 { 40 } else { 19 };
        let mut s: String = (0..digits)
            .map(|_| char::from(b'0' + (r.next() % 10) as u8))
            .collect();
        if n % 5 != 0 {
            let at = r.next() as usize % (s.len() + 1);
            s.insert(at, '.');
        }
        match r.next() % 4 {
            0 => _ = write!(s, "e{}", r.next() as i64 % 30),
            1 if n % 7 == 0 => _ = write!(s, "E{}", r.next() as i64 % 330),
            2 => s.insert(0, '-'),
            _ => {}
        }
        _ = writeln!(text, "    read(\"{s}\");");
    }
    for s in [
        "9007199254740992",
        "9007199254740993",
        "9007199254740993e-3",
        "1e22",
        "1e23",
        "3e-22",
        "0.000000000000000000000000000001",
        "-0",
        "-0.0e5",
        "000000000000000000000000012.5",
        "999999999999999999",
        "9999999999999999999",
        "0.1",
        "1.",
        ".5",
        ".",
        "1e",
        "",
    ] {
        _ = writeln!(text, "    read(\"{s}\");");
    }
    text.push_str("}\n");
    same(&text, 0, None);
}

#[test]
fn random_floats() {
    let mut r = Random(0x2545_f491_4f6c_dd1d);
    let mut text = operators("Float", true) + &operators("Float32", true);
    text.push_str("fn nan() -> Float { val zero = sub_float(1.0, 1.0); zero / zero }\n");
    for to in [Scalar::Int8, Scalar::UInt32, Scalar::Int64] {
        let (to, name) = (to.name(), to.name().to_lowercase());
        _ = writeln!(text, "fn to_{name}(a: Float) -> {to} => {to}(a);");
        _ = writeln!(text, "fn from_{name}(a: {to}) -> Float32 => Float32(a);");
    }
    let mut checks = Vec::new();
    let show = |x: f64, s: Scalar| {
        let x = match s {
            Scalar::Float32 => format!("{:?}", x as f32),
            _ => format!("{x:?}"),
        };
        if x.starts_with('-') {
            format!("({x})")
        } else {
            x
        }
    };
    for n in 0..600 {
        let s = [Scalar::Float64, Scalar::Float32][n % 2];
        let mut a = r.float();
        let mut b = if n % 7 == 0 { a } else { r.float() };
        if s == Scalar::Float32 {
            (a, b) = (a as f32 as f64, b as f32 as f64);
        }
        let (op, name) = (OPS[n % OPS.len()].0, OP_NAMES[n % OPS.len()]);
        if op == BinOp::Rem {
            continue;
        }
        let low = s.name().to_lowercase();
        let call = format!("{name}_{low}({}, {})", show(a, s), show(b, s));
        let result = match binary(op, &Value::Float(a), &Value::Float(b), Some(s)) {
            Ok(Value::Bool(x)) => x.to_string(),
            Ok(Value::Float(x)) if x.is_finite() => show(x, s),
            _ => continue,
        };
        checks.push(format!("if {call} != {result} {{ panic(\"{call}\"); }}"));
    }
    for _ in 0..200 {
        let to = [Scalar::Int8, Scalar::UInt32, Scalar::Int64][r.next() as usize % 3];
        let (x, name) = (r.float(), to.name().to_lowercase());
        if let Some(Value::Int(n)) = convert_checked(&Value::Float(x), Scalar::Float64, to) {
            let call = format!("to_{name}({})", show(x, Scalar::Float64));
            let n = literal(n);
            checks.push(format!("if {call} != {n} {{ panic(\"{call}\"); }}"));
        }
        let n = r.int(to);
        if let Some(Value::Float(x)) = convert_checked(&Value::Int(n), to, Scalar::Float32) {
            let call = format!("from_{name}({})", literal(n));
            let x = show(x, Scalar::Float32);
            checks.push(format!("if {call} != {x} {{ panic(\"{call}\"); }}"));
        }
    }
    // Only `!=` holds for NaN.
    for name in ["eq", "lt", "le", "gt", "ge"] {
        checks.push(format!(
            "if {name}_float(nan(), 1.0) || {name}_float(1.0, nan()) {{ panic(\"{name} NaN\"); }}"
        ));
    }
    checks.push("if !ne_float(nan(), nan()) { panic(\"ne NaN\"); }".into());
    checks.push("if 1.0 / -(sub_float(1.0, 1.0)) > 0.0 { panic(\"-0\"); }".into());
    let mut calls = String::new();
    for (n, c) in checks.chunks(100).enumerate() {
        _ = writeln!(text, "fn part{n}() -> () {{\n    {}\n}}", c.join("\n    "));
        _ = writeln!(calls, "    part{n}();");
    }
    same(&format!("{text}fn main() -> () {{\n{calls}}}\n"), 0, None);
}

const FLOATS: [&str; 6] = [
    "Float", "Float32", "Float16", "BFloat16", "F8E4M3", "F8E5M2",
];

/// Writes functions that calculate with floats of the type `ty`, and change
/// them through a `subscript` that goes through another one.
struct Sums {
    random: Random,
    out: String,
    ty: &'static str,
    /// How many `v0`, `v1`, … can be used here.
    seen: u32,
}

impl Sums {
    fn below(&mut self, n: u64) -> u64 {
        self.random.next() % n
    }

    /// A place in the grid; few of them don't exist.
    fn cell(&mut self) -> String {
        let mut side = || match self.below(40) {
            39 => 3,
            n => n % 3,
        };
        format!("g[{}, {}]", side(), side())
    }

    fn number(&mut self, depth: u32) -> String {
        let ty = self.ty;
        if depth == 0 {
            return match self.below(6) {
                0 => format!("{ty}({}.{})", self.below(40), self.below(1000)),
                1 => format!("{ty}({}e{})", self.below(90), self.below(12) as i32 - 6),
                2 => self.cell(),
                _ => format!("v{}", self.below(self.seen as u64)),
            };
        }
        let a = self.number(depth - 1);
        let whole = self.below(3) as u32;
        match self.below(16) {
            n @ 0..=8 => {
                let b = self.number(whole.min(depth - 1));
                let sign = ["+", "-", "*", "/", "%", "+", "-", "*", "*"][n as usize];
                format!("({a} {sign} {b})")
            }
            9 => format!("(-{a})"),
            10 | 11 => {
                let other = FLOATS[self.below(6) as usize];
                format!("{ty}({other}({a}))")
            }
            12 | 13 => {
                let f = ["sin", "cos", "tan", "exp", "ln", "log2", "log10", "sqrt"];
                let f = f[self.below(8) as usize];
                let of = ["Float", "Float32"][self.below(2) as usize];
                format!("{ty}({of}({a}).{f}())")
            }
            14 => {
                let b = self.number(0);
                format!("{ty}(Float({a}).pow(Float({b})))")
            }
            // It panics if the number is too large.
            _ => format!("{ty}(Int({a}))"),
        }
    }

    fn block(&mut self, depth: u32) {
        let seen = self.seen;
        for _ in 0..2 + self.below(3) {
            self.statement(depth);
        }
        self.seen = seen;
    }

    fn statement(&mut self, depth: u32) {
        let value = self.number(3);
        let sign = ["=", "+=", "-=", "*=", "/="][self.below(5) as usize];
        let text = match self.below(if depth == 0 { 8 } else { 12 }) {
            0..=2 => {
                self.seen += 1;
                format!("mut v{} = {value};", self.seen - 1)
            }
            3 => format!("v{} {sign} {value};", self.below(self.seen as u64)),
            // What the value reads from the grid is lent until the statement ends.
            4 | 5 => format!("{{ val x = {value}; {} {sign} x; }}", self.cell()),
            6 => format!("{{ val x = {value}; change(&{}, x); }}", self.cell()),
            7 => format!("println({value});"),
            n => {
                let sign = ["<", "<=", "==", "!=", ">", ">="][self.below(6) as usize];
                let start = match n {
                    8 | 9 => format!("for _ in 0..{} {{", 1 + self.below(3)),
                    _ => format!("if {value} {sign} {} {{", self.number(1)),
                };
                _ = writeln!(self.out, "{start}");
                self.block(depth - 1);
                if n == 11 {
                    self.out.push_str("} else {\n");
                    self.block(depth - 1);
                }
                "}".into()
            }
        };
        _ = writeln!(self.out, "{text}");
    }
}

/// 24 random functions, each called with four pairs of numbers.
fn random_sums(seed: u64) -> String {
    let start = r#"
import std/sync.{Atomic};
/// Notes when it goes away, and in which order.
struct Note { n: Int, seen: SyncSharedPtr<Atomic<Int>> }
impl Drop for Note { fn drop(mut self) -> () { self.seen.store(self.seen.load().wrapping_mul(31).wrapping_add(self.n)); } }
struct Grid<T> { cells: List<T>, seen: SyncSharedPtr<Atomic<Int>> }
impl<T> Grid<T> {
    subscript (self, row: Int, column: Int) -> T {
        val first = Note { n: row * 3 + column, seen: self.seen };
        if column > 2 { panic("no column {column}"); }
        yield self.cells[row * 3 + column];
        val last = Note { n: first.n + 10, seen: self.seen };
    }
}
struct Turned<T> { grid: Grid<T>, turn: Bool }
impl<T> Turned<T> {
    subscript (self, a: Int, b: Int) -> T {
        val text = "{a} {b}";
        if self.turn { yield self.grid[b, a]; } else { yield self.grid[a, b]; }
        val last = Note { n: text.len(), seen: self.grid.seen };
    }
}
fn change<T: Copy>(mut at: T, to: T) -> () { at = to.copy(); }
"#;
    let mut s = Sums {
        random: Random(0x7777_1234_9876_0001 + seed),
        out: start.into(),
        ty: "",
        seen: 0,
    };
    let mut main =
        String::from("fn main() -> () {\nval seen = SyncSharedPtr.new(Atomic<Int>.new(7));\n");
    for case in 0..24 {
        s.ty = FLOATS[case % 6];
        s.seen = 2;
        let ty = s.ty;
        _ = writeln!(
            s.out,
            "fn case{case}(mut g: Turned<{ty}>, a: {ty}, b: {ty}) -> {ty} with Stdio {{\nmut v0 = a; mut v1 = b;"
        );
        for _ in 0..5 {
            s.statement(2);
        }
        let last = s.number(3);
        _ = writeln!(s.out, "{last}\n}}");
        for call in 0..4 {
            let mut number = || match s.below(8) {
                0 => "0.0".into(),
                1 => "(1.0 / 0.0)".into(),
                2 => format!("(-{}e{})", s.below(1000), s.below(80) as i32 - 40),
                _ => format!("{}.{}", s.below(30), s.below(10000)),
            };
            let (a, b) = (number(), number());
            _ = writeln!(
                main,
                r#"{{
    println("== {case} {call}");
    mut g = Turned {{ grid: Grid {{ cells: [], seen }}, turn: {} }};
    for i in 0..9 {{ g.grid.cells.push({ty}(Float(i) * 0.75)); }}
    match isolate(fn() => case{case}(&g, {ty}({a}), {ty}({b}))) {{
        ok(x) => println(x),
        err(e) => println("{{e}}\n{{e.backtrace}}"),
    }}
    println("{{g.grid.cells}} {{seen.load()}}");
}}"#,
                call % 2 == 1
            );
        }
    }
    s.out + &main + "}\n"
}

#[test]
fn random_sums_of_floats() {
    std::thread::scope(|threads| {
        for part in 0..6 {
            threads.spawn(move || {
                let text = random_sums(part);
                let p = Loaded::new(&text);
                p.compile().unwrap();
                let (expected, found) = (p.interpret(), p.execute(|_| {}));
                same_lines(&expected.2, &found.2, &text);
                assert_eq!((expected.0, expected.1), (found.0, found.1));
                assert_eq!(found.0, 0, "{}", found.2);
            });
        }
    });
}
