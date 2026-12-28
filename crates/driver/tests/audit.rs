//! `tsootr audit --system`.

use base::assert_snapshot;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Writes files into a new directory. A line `== path` begins each one.
fn write(name: &str, files: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tsootr-audit-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for part in files.split("\n== ").skip(1) {
        let (path, text) = part.split_once('\n').unwrap();
        let text = text.replace("VERSION", "version = \"1.2.0\"\nedition = \"2026\"");
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("{text}\n")).unwrap();
    }
    dir.canonicalize().unwrap()
}

/// The exit code, and what is written to standard output and standard error.
fn audit(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_tsootr"));
    c.args(["audit", "--system"]).args(args).current_dir(dir);
    let out = c
        .env_remove("CI")
        .env_remove("TSOOTR_STD")
        .output()
        .unwrap();
    let text = |b: Vec<u8>| {
        let text = String::from_utf8(b).unwrap();
        text.replace(&dir.display().to_string(), "…")
    };
    (
        out.status.code().unwrap(),
        text(out.stdout),
        text(out.stderr),
    )
}

/// `app` needs `acme/pages`, which needs `acme/io`. The other packages are
/// only for tests.
const FILES: &str = r#"
== app/tsootr.toml
[package]
name = "app"
VERSION
[dependencies]
"acme/pages" = { path = "../pages" }
[dev-dependencies]
"acme/probe" = { path = "../probe" }
SYSTEM
== app/src/main.tsr
import acme/pages;
fn main() -> () { println(pages.count()); }
== pages/tsootr.toml
[package]
name = "acme/pages"
VERSION
[dependencies]
"acme/io" = { path = "../io" }
[dev-dependencies]
"acme/unseen" = { path = "../unseen" }
[system]
code = true
== pages/src/pages.tsr
//! Pages of memory.

import std/sys;
import std/sys.{Ptr, PtrMut};

/// Pages that one task fills.
pub struct Pages { first: PtrMut<Int>, count: Int }

// Safety: a `Pages` is the only owner of its memory,
// which any thread can give back.
//
// This is another paragraph.
@system
impl Send for Pages {}

impl Pages {
    /// The first number.
    ///
    /// Safety: there is a page, and nothing
    /// uses it any more.
    ///
    /// It isn't checked.
    @must_use
    @system
    pub fn first(self) -> Int {
        // Not about the block.

        // Safety: the caller answers for it.
        val n = @system { self.first.read() };
        n + 1
    }

    fn twice(self) -> Int {
        /* Safety: both reads are
           of the same page. */
        @system {
            // Safety: a block in a block.
            val a = @system { self.first.read() };

            /// Safety: `p` is valid.
            @system
            fn inside(p: PtrMut<Int>) -> Int => p.addr().to_int();
            a + inside(self.first)
        }
    }
}

trait Reads {
    /// Safety: it is valid.
    @system
    fn get_it(self) -> Int;
}

pub fn count() -> Int => @system { sys.read_at<Int>(8) };

/// No text.
@system
fn bare() -> () {}

pub trait SizeOf { fn size(self) -> Int; }
pub derive SizeOf(ty: Type) -> Impl {
    quote {
        impl SizeOf for {ty} {
            fn size(self) -> Int {
                // Safety: 15 isn't the largest `Int`.
                @system { sys.scalar_next<Int>(15, true) }
            }
        }
    }
}

val TEXT: Str = """
    @system \{ a text \}

    """;

test "left out" {
    // Safety: in a test.
    @system { sys.read_at<Int>(8); }
}
== pages/src/pages_test.tsr
import std/sys;
// Safety: only for tests.
fn of_test() -> Int => @system { sys.read_at<Int>(8) };
== pages/tests/more.tsr
import std/sys;
// Safety: only for tests.
fn of_test() -> Int => @system { sys.read_at<Int>(8) };
== pages/src/a/empty.tsr
//! No code.
== io/tsootr.toml
[package]
name = "acme/io"
VERSION
[system]
code = true
== io/src/io.tsr
pub fn speed() -> Int => 9600;
== probe/tsootr.toml
[package]
name = "acme/probe"
VERSION
[system]
code = true
== probe/src/probe.tsr
pub fn probe() -> () {}
== unseen/tsootr.toml
[package]
name = "acme/unseen"
VERSION
[system]
code = true
== unseen/src/unseen.tsr
pub fn unseen() -> () {}
== work/tsootr.toml
[workspace]
members = ["one", "two"]
== work/one/tsootr.toml
[package]
name = "one"
VERSION
[dependencies]
"acme/io" = { path = "../../io" }
[system]
allow = ["acme/io"]
== work/one/src/main.tsr
fn main() -> () {}
== work/two/tsootr.toml
[package]
name = "two"
VERSION
[dependencies]
"acme/io" = { path = "../../io" }
== work/two/src/main.tsr
fn main() -> () {}
"#;

/// The packages, the entries and their texts, and the lines.
#[test]
fn lists_system_code() {
    let mut all = String::new();
    for system in ["", "[system]\nallow = [\"acme/pages\", \"nothing\"]"] {
        let dir = write(
            "list",
            &FILES.replace("\nSYSTEM\n", &format!("\n{system}\n")),
        );
        let (code, out, err) = audit(&dir.join("app"), &[]);
        assert_eq!((code, &*err), (0, ""));
        all.push_str(&format!("==== {system}\n{out}"));
        if system.is_empty() {
            let (code, out, err) = audit(&dir.join("app"), &["--format", "json"]);
            assert_eq!((code, &*err), (0, ""));
            all.push_str(&format!("==== as JSON\n{out}"));
            // The package itself, from another directory.
            let (_, out, _) = audit(&dir, &["pages/src"]);
            assert!(out.starts_with("acme/pages 1.2.0\n  pages/src/pages.tsr:13  @system impl"));
            assert!(out.ends_with("2 of 2 packages have system code\n"), "{out}");
            let (_, out, _) = audit(&dir, &["work"]);
            all.push_str(&format!(
                "==== a workspace, where `two` allows nothing\n{out}"
            ));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
    assert_snapshot!("audit_list", all);
}

/// What keeps the command from giving a list.
#[test]
fn refuses_what_it_cant_list() {
    let dir = write("refused", &FILES.replace("\nSYSTEM\n", "\n"));
    std::fs::write(dir.join("alone.tsr"), "fn main() -> () {}\n").unwrap();
    let mut all = String::new();
    let mut note = |args: &[&str]| {
        let (code, out, err) = audit(&dir, args);
        all.push_str(&format!("==== {}: {code}\n{out}{err}", args.join(" ")));
    };
    note(&["alone.tsr"]);
    note(&["."]);
    note(&["app", "io"]);
    note(&["--std", "app"]);
    note(&["--format", "xml"]);
    note(&["--all"]);
    // A wrong type is no obstacle, and neither is a test file.
    std::fs::write(
        dir.join("app/src/main.tsr"),
        "fn main() -> () { 1 + \"\" }\n",
    )
    .unwrap();
    std::fs::write(dir.join("pages/src/pages_test.tsr"), "fn (\n").unwrap();
    assert_eq!(audit(&dir, &["app"]).0, 0);
    std::fs::write(dir.join("io/src/io.tsr"), "pub fn speed( -> Int => 9600;\n").unwrap();
    note(&["app"]);
    note(&["app", "--format", "json"]);
    std::fs::remove_dir_all(dir.join("io")).unwrap();
    note(&["app"]);
    let out = Command::new(env!("CARGO_BIN_EXE_tsootr"))
        .arg("audit")
        .output();
    let out = out.unwrap();
    assert_eq!(out.status.code(), Some(2));
    all.push_str(&String::from_utf8(out.stderr).unwrap());
    std::fs::remove_dir_all(&dir).unwrap();
    assert_snapshot!("audit_refused", all);
}

/// Every mark of the standard library has a text, and `--std` lists nothing
/// else.
#[test]
fn lists_the_standard_library() {
    let dir = std::env::temp_dir();
    let (code, out, err) = audit(&dir, &["--std"]);
    assert_eq!((code, &*err), (0, ""));
    assert!(out.starts_with("std "), "{out}");
    assert!(!out.contains("no `Safety:` text"));
    assert!(out.contains("std/runtime/memory.tsr:"));
    assert_eq!(out.matches("lines are system code").count(), 1);
    assert!(!out.contains("packages"));
}

/// `app` uses `Fs` through `acme/store`, and declares more than it uses.
const RIGHTS: &str = r#"
== app/tsootr.toml
[package]
name = "app"
VERSION
[dependencies]
"acme/store" = { path = "../store" }
[dev-dependencies]
"acme/probe" = { path = "../probe" }
[system]
allow = ["acme/store"]
[[bin]]
name = "first"
main = "src/first/main.tsr"
[[bin]]
name = "second"
main = "src/second/main.tsr"
[[bin]]
name = "quiet"
main = "src/quiet/main.tsr"
== app/src/first/main.tsr
import std/testing.{MapEnv};
import acme/store;
fn main() -> () with Stdio, Fs, Net {
    val later = fn() => store.has("a");
    using Env = MapEnv.new([:]) { println(env.args().len()); }
    println(later());
}
== app/src/second/main.tsr
import std/fs.{SystemFs};
import std/testing.{MemFs};
fn main() -> () {
    sleep(1ms);
    using Fs = MemFs.new() { println(fs.exists("a")); }
    using Fs = SystemFs { _ = fs.exists("a"); }
}
== app/src/quiet/main.tsr
fn main() -> () { _ = 1 + 1; }
== store/tsootr.toml
[package]
name = "acme/store"
VERSION
[dependencies]
"acme/zlib" = { path = "../zlib" }
[system]
code = true
== store/src/store.tsr
import std/fs.{Path};
pub fn has(name: Str) -> Bool with Fs => fs.exists(Path.from(name));
== zlib/tsootr.toml
[package]
name = "acme/zlib"
VERSION
[interop]
c = true
== zlib/src/zlib.tsr
pub fn level() -> Int => 6;
== probe/tsootr.toml
[package]
name = "acme/probe"
VERSION
[interop]
c = true
== probe/src/probe.tsr
pub fn probe() -> Int => 1;
== bare/tsootr.toml
[package]
name = "bare"
VERSION
[system]
code = true
[build]
targets = ["none-x64"]
== bare/src/main.tsr
import std/sys;
/// Safety: it stops for good.
@system
@supplies(panic)
fn stopped(report: sys.PanicReport) -> Never { loop {} }
fn main() -> Never { loop {} }
"#;

fn caps(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_tsootr"));
    c.args(["audit", "--caps"]).args(args).current_dir(dir);
    let out = c.env_remove("TSOOTR_STD").output().unwrap();
    let text = |b| String::from_utf8(b).unwrap();
    (
        out.status.code().unwrap(),
        text(out.stdout),
        text(out.stderr),
    )
}

/// The capabilities of each program, and the clause that would be enough is.
#[test]
fn lists_the_rights_of_a_program() {
    let dir = write("rights", RIGHTS);
    let alone = "fn main() -> () { println(1); }\n";
    std::fs::write(dir.join("alone.tsr"), alone).unwrap();
    let mut all = String::new();
    let mut note = |args: &[&str]| {
        let (code, out, err) = caps(&dir, args);
        all.push_str(&format!("==== {}: {code}\n{out}{err}", args.join(" ")));
    };
    note(&["app"]);
    note(&["app", "--bin", "first", "--format", "json"]);
    note(&["alone.tsr"]);
    note(&["bare"]);
    note(&["app", "--bin", "third"]);
    note(&["app", "--system"]);
    note(&["app", "--std"]);
    note(&["app", "store"]);
    note(&["app", "--format", "xml"]);
    note(&["app", "--target", "arm"]);
    let main = dir.join("app/src/second/main.tsr");
    let text = std::fs::read_to_string(&main).unwrap();
    let enough = text.replace("fn main() -> ()", "fn main() -> () with Clock, Stdio, Fs");
    std::fs::write(&main, &enough).unwrap();
    note(&["app", "--bin", "second"]);
    std::fs::write(&main, enough.replace("Stdio, ", "")).unwrap();
    note(&["app", "--bin", "second"]);
    // The target has no capability.
    let main = dir.join("bare/src/main.tsr");
    let text = std::fs::read_to_string(&main).unwrap();
    let clause = text.replace("main() -> Never", "main() -> Never with Stdio");
    std::fs::write(&main, clause).unwrap();
    note(&["bare"]);
    std::fs::remove_dir_all(&dir).unwrap();
    assert_snapshot!("audit_rights", all);
}
