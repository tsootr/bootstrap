//! Volatile accesses, orders of atomics, memory by hand, and `--sys-check`.

mod compiler;

use base::assert_snapshot;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::process::Output;

/// A directory that is removed at the end.
struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const SYSTEM: &str = "[system]\ncode = true\n";

/// A package with these files, and `more` in its manifest.
fn package(name: &str, more: &str, files: &[(&str, &str)]) -> Dir {
    let id = std::process::id();
    let dir = std::env::temp_dir().join(format!("tsootr-memory-{name}-{id}"));
    let _ = std::fs::remove_dir_all(&dir);
    let manifest = "[package]\nname = \"app\"\nversion = \"1.0.0\"\nedition = \"2026\"\n";
    let manifest = format!("{manifest}{more}");
    for (path, text) in files.iter().chain([&("tsootr.toml", manifest.as_str())]) {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    Dir(dir)
}

fn tsootr(dir: &Dir, args: &[&str]) -> Output {
    let mut c = compiler::tsootr();
    c.args(args).current_dir(&dir.0);
    c.env_remove("CI");
    c.output().unwrap()
}

fn text(out: &Output) -> String {
    let all = [&out.stdout[..], &out.stderr].concat();
    String::from_utf8(all).unwrap()
}

fn file(name: &str) -> String {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/memory");
    std::fs::read_to_string(dir.join(name)).unwrap()
}

/// The program does the same with and without the checks.
#[test]
fn accesses() {
    let dir = package("accesses", SYSTEM, &[("src/main.tsr", &file("access.tsr"))]);
    let plain = tsootr(&dir, &["run"]);
    let checked = tsootr(&dir, &["run", "--sys-check"]);
    assert_eq!(text(&plain), text(&checked));
    assert_eq!(checked.status.code(), Some(0));
    assert_snapshot!("memory_accesses", text(&plain));
}

/// The thread that watches the workers looks at no task, because the task may
/// end at any moment. It normally looks every 10 ms. Here it does so all the
/// time: when it read the first timer, most runs of this program failed.
#[test]
fn the_watch_reads_no_task() {
    let main = "fn main() -> () with Clock, Stdio {\n    for n in 0..12000 {\n        scope {\n            \
                for i in 0..6 { spawn { sleep(20us + (i * 7 + n % 5) * 1us); }; }\n        \
                }\n    }\n    println(\"done\");\n}\n";
    let dir = package("watch", "", &[("src/main.tsr", main)]);
    let std = dir.0.join("std");
    copy(&base::folders::std(), &std);
    let workers = std.join("runtime/workers.tsr");
    let text_of = std::fs::read_to_string(&workers).unwrap();
    let often = text_of.replace("SHORT + 1, 10000000)", "SHORT + 1, 1000)");
    assert_ne!(text_of, often);
    std::fs::write(&workers, often).unwrap();
    let mut c = compiler::tsootr();
    c.args(["run", "--sys-check"]).current_dir(&dir.0);
    c.env("TSOOTR_STD", &std).env("TSOOTR_WORKERS", "12");
    assert_eq!(text(&c.output().unwrap()), "done\n");
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let to = to.join(e.file_name());
        match e.file_type().unwrap().is_dir() {
            true if e.file_name() == ".git" => {}
            true => copy(&e.path(), &to),
            false => drop(std::fs::copy(e.path(), to).unwrap()),
        }
    }
}

/// A value that is lent where it is: it is changed in place, stays there after
/// an error and a panic, and is never destroyed.
#[test]
fn lent_in_place() {
    let main = file("lent.tsr");
    let dir = package("lent", SYSTEM, &[("src/main.tsr", &main)]);
    let [without, with] = [&["run"][..], &["run", "--sys-check"]].map(|args| {
        let out = tsootr(&dir, args);
        assert!(out.status.success(), "{}", text(&out));
        text(&out)
    });
    assert_eq!(without, with);
    assert_snapshot!("memory_lent_in_place", without);
}

/// A program with one statement of system code, in which `p` has 16 bytes.
fn statement(name: &str, code: &str) -> Dir {
    let main = format!(
        "import std/sys;\n\n@repr(C)\n@derive(Plain)\nstruct Pair {{ a: UInt16, b: UInt16 }}\n\n\
         /// Safety: `p` has 16 bytes.\n@system\nfn use_it(p: sys.PtrMut<Byte>) -> () with Stdio {{\n    \
         // Safety: this is a test.\n    @system {{ {code}; }}\n}}\n\n\
         fn main() -> () with Stdio {{\n    defer println(\"the end\");\n    \
         // Safety: it has 16 bytes.\n    @system {{ use_it(sys.allocate(16)); }}\n}}\n"
    );
    package(name, SYSTEM, &[("src/main.tsr", &main)])
}

/// The instructions of a function, without the names of values.
fn memory_of(lir: &str, function: &str) -> Vec<String> {
    let start = lir
        .lines()
        .skip_while(|l| !(l.contains(function) && l.ends_with('{')));
    let body = start.skip(1).take_while(|l| *l != "}");
    // Other lines are about the variables of the function.
    body.filter(|l| ["fence", "atomic", "xchg"].iter().any(|w| l.contains(w)) || at_address(l))
        .map(|l| {
            let l = l.trim();
            l.split_once(" = ").map_or(l, |(_, r)| r).to_string()
        })
        .collect()
}

/// Whether an instruction uses memory whose address is a value.
fn at_address(line: &str) -> bool {
    line.contains("[v")
}

/// Each volatile access is one instruction, also when its result isn't used.
#[test]
fn one_access_each() {
    let code = "val r = p.cast<UInt32>(); r.volatile_write(1); r.volatile_write(1); _ = r.volatile_read(); \
                p.cast<Pair>().volatile_write(Pair { a: 1, b: 2 }); _ = p.cast<Pair>().volatile_read(); \
                sys.atomic_store<UInt>(p.addr(), 1, .Relaxed); sys.atomic_store<UInt>(p.addr(), 2, .Release); \
                sys.atomic_store<UInt>(p.addr(), 3); _ = sys.atomic_load<UInt>(p.addr(), .Acquire); \
                sys.fence(.Acquire); sys.fence(.Sequential); sys.compiler_fence(.Sequential)";
    let dir = statement("one", code);
    let lir = text(&tsootr(&dir, &["dump", "lir"]));
    let mut all = String::new();
    for f in ["volatile_write", "volatile_read", "use_it"] {
        writeln!(all, "==== {f}\n{}", memory_of(&lir, f).join("\n")).unwrap();
    }
    assert_snapshot!("memory_one_access", all);
}

#[test]
fn refused() {
    let wrong = file("wrong.tsr");
    let mut all = String::new();
    for (i, code) in [
        "_ = sys.fence()",
        "read<Three>()",
        "read<Loose>()",
        "read<Int128>()",
        "_ = sys.Ptr<Str>.at(8).volatile_read()",
        "_ = sys.atomic_load<Int>(8, .Release)",
        "_ = sys.atomic_load<Int>(8, .AcquireRelease)",
        "sys.atomic_store<Int>(8, 1, .Acquire)",
        "sys.atomic_store<Int>(8, 1, .AcquireRelease)",
        "sys.fence(.Relaxed)",
        "sys.compiler_fence(.Relaxed)",
        "mut o: sys.Order = .Acquire; _ = sys.atomic_load<Int>(8, o)",
    ]
    .iter()
    .enumerate()
    {
        let main = wrong.replace("WRONG", code);
        let dir = package(&format!("refused-{i}"), SYSTEM, &[("src/main.tsr", &main)]);
        let out = tsootr(&dir, &["run"]);
        assert_eq!(out.status.code(), Some(1), "{code}: {}", text(&out));
        let out = text(&out);
        assert!(out.contains("--> src/main.tsr:"), "{code}: {out}");
        let shown = |l: &&str| l.starts_with("error") || l.contains("= note");
        let lines: Vec<&str> = out.lines().filter(shown).collect();
        writeln!(all, "{code}\n  {}", lines.join("\n  ")).unwrap();
    }
    assert_snapshot!("memory_refused", all);
}

/// Addresses are different in each run. They have 9 to 12 digits.
fn without_addresses(text: &str) -> String {
    let mut parts = text.split("0x");
    let mut out = parts.next().unwrap().to_string();
    for p in parts {
        let rest = p.trim_start_matches(|c: char| c.is_ascii_hexdigit());
        let is_address = (9..=12).contains(&(p.len() - rest.len()));
        out += if is_address { "0x…" } else { "0x" };
        out += if is_address { rest } else { p };
    }
    out
}

/// `allocate` panics without a size.
#[test]
fn allocate_nothing() {
    let out = tsootr(&statement("nothing", "_ = sys.allocate(0)"), &["run"]);
    assert_eq!(out.status.code(), Some(101), "{}", text(&out));
}

/// Every kind of mistake.
#[test]
fn mistakes() {
    let wrong = [
        "_ = p.offset(16).read()",
        "p.offset(-1).write(1)",
        "p.offset(20).write(1)",
        "p.offset(14).cast<UInt32>().write(1)",
        "sys.free(p, 16); _ = p.read()",
        "sys.free(p, 16); sys.free(p, 16)",
        "sys.free(p, 8)",
        "sys.free(p.offset(8), 8)",
        "_ = sys.Ptr<Int>.null().read()",
        "_ = sys.Ptr<Int>.at(1 << 60).read()",
        "_ = sys.atomic_load<Int>(p.addr() + 1)",
        "p.offset(2).cast<Int>().volatile_write(1)",
        "_ = p.offset(16).volatile_read()",
        "_ = sys.atomic_add<Int>(p.addr() + 16, 1)",
        "sys.copy_bytes(p.addr(), p.addr() + 8, 9)",
        "sys.copy_bytes(p.addr() + 8, p.addr(), 9)",
        "mut x = 4; val q = sys.with_ptr(&x, fn(a) => a); println(x); _ = q.read()",
        "sys.mark_free(p.offset(8), 8); p.write(1); _ = p.offset(8).read()",
        "sys.lend_at(p.offset(8).cast<[Int; 2]>(), fn(mut a) { a[0] = 1; })",
        "sys.free(p, 16); sys.lend_at(p, fn(mut a) { a = 1; })",
        "val s = sys.static_of<[Byte; 12]>(); _ = sys.read_at<Byte>(s + 12)",
        "val l = [1, 2]; val b = sys.bits_of<List<Int>, UInt>(l); sys.free(sys.PtrMut<Byte>.at(b + 8), 8)",
    ];
    let mut all = String::new();
    for (i, code) in wrong.iter().enumerate() {
        let out = tsootr(
            &statement(&format!("wrong-{i}"), code),
            &["run", "--sys-check"],
        );
        assert_eq!(out.status.code(), Some(134), "{code}: {}", text(&out));
        let out = without_addresses(&text(&out));
        // `defer` didn't run.
        assert!(!out.contains("the end"), "{code}: {out}");
        let found: Vec<&str> = out.lines().filter(|l| !l.contains(" in `main`")).collect();
        writeln!(all, "{code}\n  {}", found.join("\n  ")).unwrap();
    }
    assert_snapshot!("memory_mistakes", all);
}

/// Uses right beside a mistake that are allowed.
#[test]
fn no_mistakes() {
    let right = [
        "_ = p.offset(15).read(); _ = p.read()",
        "_ = p.offset(1).cast<Int>().read()",
        "sys.lend_at(p.cast<[Int; 2]>(), fn(mut a) { a = [1, 2]; }); assert(p.offset(8).cast<Int>().read() == 2)",
        "_ = p.offset(12).cast<UInt32>().volatile_read()",
        "sys.copy_bytes(p.addr(), p.addr() + 8, 8)",
        "sys.mark_free(p, 16); sys.mark_used(p, 16); _ = p.read()",
        "sys.mark_used(p, 4); _ = p.offset(4).read()",
        "sys.mark_free(p, 16); sys.mark_used(p.offset(8), 3); _ = p.offset(10).read()",
        "val s = sys.static_of<[Byte; 12]>(); _ = sys.read_at<Byte>(s + 11)",
        // Memory of the system, which is given back and used again.
        "val m = sys.syscall(9, [0, 4096, 3, 34, 18446744073709551615, 0]); _ = sys.read_at<Int>(UInt(m) + 4088)",
        "for i in 0..40 { val b = sys.allocate(2000000); b.offset(1999999).write(1); sys.free(b, 2000000); }",
    ];
    for (i, code) in right.iter().enumerate() {
        let out = tsootr(
            &statement(&format!("right-{i}"), code),
            &["run", "--sys-check"],
        );
        assert_eq!(out.status.code(), Some(0), "{code}: {}", text(&out));
    }
}

/// A test with a mistake fails, and the others still run. The options, and the
/// permission of the package, say whether there are checks.
#[test]
fn in_tests() {
    let lib = "import std/sys;\n\n\
        /// Reads byte `i` of 16.\nexport fn byte(i: Int) -> Int {\n    val p = sys.allocate(16);\n    \
        // Safety: it is wrong for 16 and more.\n    @system {\n        p.offset(8).cast<Int>().write(0);\n        \
        val x = Int(p.offset(i).read());\n        sys.free(p, 16);\n        x\n    }\n}\n";
    let tests = "\ntest \"inside\" { expect_eq(byte(8), 0); }\n\
        test \"behind\" { _ = byte(16); }\n\
        test \"also inside\" { expect_eq(byte(15), 0); }\n";
    let own = package(
        "tests",
        SYSTEM,
        &[("src/lib.tsr", &format!("{lib}{tests}"))],
    );
    let on = tsootr(&own, &["test"]);
    assert_eq!(on.status.code(), Some(1), "{}", text(&on));
    let off = tsootr(&own, &["test", "--no-sys-check"]);
    assert_eq!(off.status.code(), Some(0), "{}", text(&off));

    // The mistake is in a dependency.
    let part = package("part", SYSTEM, &[("src/lib.tsr", lib)]);
    let manifest = std::fs::read_to_string(part.0.join("tsootr.toml")).unwrap();
    std::fs::write(part.0.join("tsootr.toml"), manifest.replace("app", "part")).unwrap();
    let more = format!(
        "[dependencies]\npart = {{ path = \"{}\" }}\n[system]\nallow = [\"part\"]\n",
        part.0.display()
    );
    let main = "import part;\n\ntest \"behind\" { _ = part.byte(16); }\n";
    let user = package("user", &more, &[("src/lib.tsr", main)]);
    let quiet = tsootr(&user, &["test"]);
    assert_eq!(quiet.status.code(), Some(0), "{}", text(&quiet));
    let asked = tsootr(&user, &["test", "--sys-check"]);
    assert_eq!(asked.status.code(), Some(1), "{}", text(&asked));

    let mut all = String::new();
    for (name, out) in [("on", &on), ("a dependency", &asked)] {
        // Without the times.
        let id = format!("-{}", std::process::id());
        let out = text(out).replace(&id, "");
        let lines = out.lines().filter(|l| !l.contains(" ms"));
        writeln!(all, "==== {name}\n{}", lines.collect::<Vec<_>>().join("\n")).unwrap();
    }
    assert_snapshot!("memory_tests", all);
}

/// A finished program has no checks, and `build` doesn't take the option.
#[test]
fn not_in_a_finished_program() {
    let dir = statement("build", "_ = p.read()");
    let out = tsootr(&dir, &["build", "--sys-check"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    let lir = text(&tsootr(&dir, &["dump", "lir"]));
    assert!(lir.contains("use_it") && !lir.contains("checked_"));
}

/// Without the checks, the pages of a large list move. With them, the list is
/// copied, because the old block has to wait.
#[test]
fn lists_that_grow() {
    let programs = base::folders::repo().join("crates/link/tests/programs");
    let main = std::fs::read_to_string(programs.join("large_lists.tsr")).unwrap();
    let dir = package("large", "", &[("src/main.tsr", &main)]);
    let checked = tsootr(&dir, &["run", "--sys-check"]);
    assert_eq!(checked.status.code(), Some(0), "{}", text(&checked));
    assert_eq!(text(&tsootr(&dir, &["run"])), text(&checked));
}
