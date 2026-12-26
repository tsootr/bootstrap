//! Programs that call a C library, which a C compiler makes for the tests.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The package, a copy in a directory of its own, and the library.
struct Package(PathBuf);

impl Drop for Package {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let to = to.join(e.file_name());
        match e.file_type().unwrap().is_dir() {
            true => copy(&e.path(), &to),
            false => drop(std::fs::copy(e.path(), to).unwrap()),
        }
    }
}

/// Runs a program that has to succeed.
fn run(c: &mut Command) -> Output {
    let out = c.output().unwrap_or_else(|e| panic!("{c:?}: {e}"));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{c:?}: {}\n{err}", out.status);
    out
}

impl Package {
    fn new(name: &str) -> Package {
        let id = std::process::id();
        let dir = std::env::temp_dir().join(format!("tsootr-interop-{name}-{id}"));
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/interop");
        copy(&from, &dir);
        Package(dir)
    }

    /// Without the tasks, and without a library of its own.
    fn empty(name: &str) -> Package {
        let p = Package::new(name);
        std::fs::remove_dir_all(p.0.join("src/tasks")).unwrap();
        let at = p.0.join("tsootr.toml");
        let manifest = std::fs::read_to_string(&at).unwrap();
        let lines = manifest.lines().filter(|l| !l.starts_with("libs"));
        let lines: String = lines.map(|l| format!("{l}\n")).collect();
        std::fs::write(at, lines).unwrap();
        p
    }

    /// Makes the library in the directory `lib`.
    fn library(self) -> Package {
        std::fs::create_dir(self.0.join("lib")).unwrap();
        let mut gcc = Command::new("gcc");
        gcc.args(["-O2", "-Wall", "-Werror", "-shared", "-fPIC", "lib.c"]);
        gcc.args(["-Wl,-soname,libtsootrtest.so.1", "-lm"]);
        gcc.args(["-o", "lib/libtsootrtest.so.1"]);
        run(gcc.current_dir(&self.0));
        self
    }

    fn tsootr(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_tsootr"));
        c.args(args).current_dir(&self.0);
        c
    }

    /// Runs a program of the package, which finds the library.
    fn program(&self, path: &str) -> Command {
        let mut c = Command::new(self.0.join(path));
        c.env("LD_LIBRARY_PATH", self.0.join("lib"));
        c.current_dir(&self.0);
        c
    }
}

const PROGRAM: &str = "target/debug/interop";

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[test]
fn every_type() {
    let p = Package::new("types").library();
    run(&mut p.tsootr(&["build"]));
    let out = run(&mut p.program(PROGRAM));
    base::assert_snapshot!("interop", text(&out.stdout));
    assert_eq!(text(&out.stderr), "");
}

/// Tasks on several threads call C at the same time.
#[test]
fn from_tasks() {
    let p = Package::new("tasks").library();
    run(&mut p.tsootr(&["build"]));
    for workers in ["1", "3", "8"] {
        // Calls of C never go to a ring.
        for io in ["epoll", "uring"] {
            let mut c = p.program(PROGRAM);
            let c = c.arg("tasks").env("TSOOTR_WORKERS", workers);
            let out = run(c.env("TSOOTR_IO", io));
            base::assert_snapshot!("interop_tasks", text(&out.stdout));
        }
    }
}

/// `tsootr run` compiles it, and gives it the arguments and its exit code.
#[test]
fn run_starts_it() {
    let p = Package::new("run").library();
    let mut c = p.tsootr(&["run", ".", "--", "tasks"]);
    let out = run(c.env("LD_LIBRARY_PATH", p.0.join("lib")));
    base::assert_snapshot!("interop_tasks", text(&out.stdout));

    let main = p.0.join("src/main.tsr");
    let stops = "import ~/c;\nfn main() -> () { println(c.work(1) > 0); panic(\"stop\") }\n";
    std::fs::write(main, stops).unwrap();
    let mut c = p.tsootr(&["run"]);
    let out = c.env("LD_LIBRARY_PATH", p.0.join("lib")).output().unwrap();
    assert_eq!(out.status.code(), Some(101));
    assert_eq!(text(&out.stdout), "true\n");
    assert!(text(&out.stderr).starts_with("panic: stop\n  at src/main.tsr:2:"));
}

/// How many calls run at once, in a program and in tests, and where a test
/// runs.
#[test]
fn limits() {
    let p = Package::new("limits").library();
    let main = include_str!("calls_c/limits.tsr");
    std::fs::write(p.0.join("src/main.tsr"), main).unwrap();
    run(&mut p.tsootr(&["build"]));
    let out = run(p.program(PROGRAM).env("TSOOTR_WORKERS", "1"));
    base::assert_snapshot!("interop_limits", text(&out.stdout));

    // Tests find the directory of the package from any other one in it.
    let tests = |workers: Option<&str>| {
        let mut c = p.tsootr(&["test", "--integration", "--json"]);
        c.current_dir(p.0.join("src/c"));
        c.env("LD_LIBRARY_PATH", p.0.join("lib"));
        c.env_remove("TSOOTR_WORKERS");
        workers.map(|w| c.env("TSOOTR_WORKERS", w));
        let out = text(&run(&mut c).stdout);
        let outputs = out.lines().map(|l| l.split_once("\"output\":").unwrap().1);
        outputs.map(String::from).collect::<Vec<_>>()
    };
    let one = tests(None);
    let dir = p.0.canonicalize().unwrap();
    assert!(
        one[0].contains(&format!("{}\\\\0", dir.display())),
        "{one:?}"
    );
    // The library writes a line at the end of each process.
    let met = |a| format!("\"({a}, {a})\\nthe library ends\\n\"}}");
    let (alone, together) = (met(false), met(true));
    assert_eq!(one[1..], [&*alone, &*alone]);
    // Virtual time needs a fixed order, so it has one worker all the same.
    assert_eq!(tests(Some("4"))[1..], [alone, together]);
}

/// A C function has the capabilities of its `with` clause, and doesn't run
/// during compilation.
#[test]
fn wrong_calls() {
    let p = Package::empty("wrong");
    let main = "import std/interop.{CStr};\nimport ~/c;\n\
                fn quiet(s: CStr) -> () { c.say(s); }\nfn main() -> () {}\n";
    std::fs::write(p.0.join("src/main.tsr"), main).unwrap();
    let errors = || text(&p.tsootr(&["check"]).output().unwrap().stderr);
    let found = errors();
    assert!(
        found.starts_with("error[E1001]: `quiet` requires capability `Stdio`"),
        "{found}"
    );
    let main = "import ~/c;\nfn main() -> () { println(comptime c.neg32(1)); }\n";
    std::fs::write(p.0.join("src/main.tsr"), main).unwrap();
    let found = errors();
    assert!(found.starts_with("error[E1302]: "), "{found}");
    assert!(
        found.contains("a call of the C function `neg32`"),
        "{found}"
    );
}

/// The report of `tsootr test` without times, and without the length of the
/// stack that overflows.
fn report(p: &Package) -> String {
    let mut c = p.tsootr(&["test", "--integration", "--update-snapshots"]);
    let out = c.env_remove("CI").output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let mut all = String::new();
    for l in text(&out.stdout).lines() {
        let l = match l.strip_suffix(" ms").or_else(|| l.strip_suffix(" s")) {
            Some(l) => l.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.'),
            None => l.split_once(" failed (").map_or(l, |(l, _)| l),
        };
        if !l.contains("… and ") {
            all.push_str(l.trim_end());
            all.push('\n');
        }
    }
    all
}

/// Compiled tests say the same as interpreted ones.
#[test]
fn tests_report_alike() {
    let c = "@extern(c, \"abs\")\npub fn abs(n: Int32) -> Int32;\n";
    let own = "pub fn abs(n: Int32) -> Int32 => n.abs();\n";
    let [interpreted, compiled] = [("own", own), ("c", c)].map(|(name, abs)| {
        let p = Package::empty(&format!("tests-{name}"));
        let tests = include_str!("calls_c/tests.tsr");
        std::fs::write(p.0.join("src/main.tsr"), tests).unwrap();
        std::fs::write(p.0.join("src/c/c.tsr"), abs).unwrap();
        report(&p)
    });
    base::assert_snapshot!("interop_tests", interpreted);
    assert_eq!(compiled, interpreted);
}

/// A C function that stops the process fails only its own test.
#[test]
fn crashes_in_tests() {
    let p = Package::empty("crashes");
    let c = "@extern(c, \"abort\")\npub fn abort() -> ();\n\
             @extern(c, \"strlen\")\npub fn strlen(at: UInt) -> UInt;\n\
             @extern(c, \"exit\")\npub fn exit(code: Int32) -> ();\n";
    let main = "import ~/c;\nfn main() -> () {}\ntest \"a\" { c.abort(); }\n\
                test \"b\" { _ = c.strlen(8); }\ntest \"c\" { c.exit(0); }\n\
                test \"d\" { expect(true); }\n";
    std::fs::write(p.0.join("src/c/c.tsr"), c).unwrap();
    std::fs::write(p.0.join("src/main.tsr"), main).unwrap();
    base::assert_snapshot!("interop_crashes", report(&p));
}

/// The example that wraps zlib, with files that the program `gzip` reads too.
#[test]
fn example_with_zlib() {
    let p = Package::new("zlib");
    std::fs::remove_dir_all(&p.0).unwrap();
    let from = base::folders::repo().join("examples/projects/gzip");
    copy(&from, &p.0);
    let out = run(&mut p.tsootr(&["test", "--integration"]));
    assert!(text(&out.stdout).contains("5 passed"), "{out:?}");
    std::fs::write(p.0.join("a.txt"), "one\ntwo\n").unwrap();
    run(&mut p.tsootr(&["run", ".", "--", "--pack", "a.txt"]));
    let out = run(Command::new("gzip").arg("-cd").arg(p.0.join("a.txt.gz")));
    assert_eq!(text(&out.stdout), "one\ntwo\n");
    let out = run(&mut p.tsootr(&["run", ".", "--", "a.txt.gz"]));
    assert_eq!(text(&out.stdout), "one\ntwo\n");
}

/// Another linker finds the functions.
#[test]
fn object_file() {
    let p = Package::new("object").library();
    run(&mut p.tsootr(&["build", "--emit=obj"]));
    let mut gcc = Command::new("gcc");
    gcc.args(["-nostartfiles", "-no-pie", "target/debug/interop.o"]);
    gcc.args(["lib/libtsootrtest.so.1", "-o", "linked"]);
    run(gcc.current_dir(&p.0));
    let out = run(&mut p.program("linked"));
    base::assert_snapshot!("interop", text(&out.stdout));

    // A static library, which the program then doesn't look for.
    let steps = [
        "gcc -O2 -c lib.c -o lib.o",
        "ar rcs lib.a lib.o",
        "gcc -nostartfiles -no-pie target/debug/interop.o lib.a -lm -o alone",
    ];
    for step in steps {
        let mut words = step.split(' ');
        let mut c = Command::new(words.next().unwrap());
        run(c.args(words).current_dir(&p.0));
    }
    std::fs::remove_dir_all(p.0.join("lib")).unwrap();
    let out = run(&mut p.program("alone"));
    base::assert_snapshot!("interop", text(&out.stdout));
}

/// The library isn't needed for a build, but the program doesn't start without
/// it, or without one of its functions.
#[test]
fn missing_library() {
    let p = Package::new("missing");
    run(&mut p.tsootr(&["build"]));
    let out = p.program(PROGRAM).output().unwrap();
    assert_eq!(out.status.code(), Some(127));
    assert_eq!(text(&out.stdout), "");
    assert!(text(&out.stderr).contains("libtsootrtest.so.1"), "{out:?}");

    let p = Package(p.0.clone());
    let c = std::fs::read_to_string(p.0.join("lib.c")).unwrap();
    std::fs::write(p.0.join("lib.c"), c.replace("deep(", "other(")).unwrap();
    let p = p.library();
    let out = p.program(PROGRAM).output().unwrap();
    assert_eq!(out.status.code(), Some(127));
    assert!(
        text(&out.stderr).contains("undefined symbol: deep"),
        "{out:?}"
    );
}

/// Only a program that calls C depends on anything.
#[test]
fn static_without_calls() {
    let p = Package::new("static");
    std::fs::write(
        p.0.join("src/main.tsr"),
        "fn main() -> () { println(1); }\n",
    )
    .unwrap();
    run(&mut p.tsootr(&["build"]));
    let file = std::fs::read(p.0.join(PROGRAM)).unwrap();
    assert!(!file.windows(9).any(|w| w == b"ld-linux-"));
}
