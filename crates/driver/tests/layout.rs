//! Structs with a fixed layout, `size_of`, `align_of` and `offset_of`.

use base::assert_snapshot;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A directory that is removed at the end.
struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A package with the program `main`.
fn package(name: &str, main: &str, system: bool) -> Dir {
    let id = std::process::id();
    let dir = std::env::temp_dir().join(format!("tsootr-layout-{name}-{id}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let mut manifest =
        "[package]\nname = \"app\"\nversion = \"1.0.0\"\nedition = \"2026\"\n".to_string();
    if system {
        manifest += "[system]\ncode = true\n";
    }
    std::fs::write(dir.join("tsootr.toml"), manifest).unwrap();
    std::fs::write(dir.join("src/main.tsr"), main).unwrap();
    Dir(dir)
}

fn tsootr(dir: &Dir, command: &str) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_tsootr"));
    c.arg(command).current_dir(&dir.0);
    c.env_remove("CI").env_remove("TSOOTR_STD");
    c.output().unwrap()
}

fn text(out: &Output) -> String {
    let all = [&out.stdout[..], &out.stderr].concat();
    String::from_utf8(all).unwrap()
}

fn file(name: &str) -> String {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/layout");
    std::fs::read_to_string(dir.join(name)).unwrap()
}

#[test]
fn programs() {
    let structs = text(&tsootr(
        &package("structs", &file("structs.tsr"), true),
        "run",
    ));
    let places = package("places", &file("places.tsr"), true);
    let ran = text(&tsootr(&places, "run"));
    let tested = tsootr(&places, "test");
    assert!(tested.status.success(), "{}", text(&tested));
    assert_snapshot!("layout_programs", format!("{structs}==== places\n{ran}"));
}

#[test]
fn wrong_uses() {
    let mut all = text(&tsootr(
        &package("wrong", &file("wrong.tsr"), true),
        "check",
    ));
    // Each of these is found only when the declarations are right.
    let overlay =
        "@repr(C, overlay)\n@derive(Plain)\nstruct Word { whole: UInt32, bytes: [Byte; 4] }\n";
    let programs = [
        (
            "two places",
            true,
            format!(
                "{overlay}fn put(mut a: UInt32, mut b: Byte) -> () {{ a = 1; b = 2; }}\n\
                 fn main() -> () {{\n    mut w = Word {{ whole: 1 }};\n    // Safety: these are numbers.\n    \
                 @system {{ put(&w.whole, &w.bytes[0]); }}\n}}"
            ),
        ),
        (
            "a constant that needs itself",
            true,
            "import std/sys;\n@repr(C)\nstruct A { x: [Byte; N] }\nval N: Int = sys.size_of<A>();\n\
             fn main() -> () { println(N); }"
                .into(),
        ),
        (
            "a layout that the compiler chooses",
            true,
            "import std/sys;\nval N: Int = sys.size_of<List<Int>>();\nfn main() -> () { println(N); }".into(),
        ),
        ("no permission", false, format!("{overlay}fn main() -> () {{}}")),
        (
            "without permission",
            false,
            "@repr(C)\nstruct A { x: Int }\nfn main() -> () { println(A { x: 1 }.x); }".into(),
        ),
    ];
    for (name, system, main) in programs {
        let dir = package(&name.replace(' ', "-"), &main, system);
        write!(all, "==== {name}\n{}", text(&tsootr(&dir, "run"))).unwrap();
    }
    assert_snapshot!("layout_wrong", all);
}

/// Numbers that look random, the same in every run.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % n
    }
}

/// The types of numbers, in Tsootr and in C.
const TYPES: [(&str, &str); 16] = [
    ("Int8", "int8_t"),
    ("Byte", "uint8_t"),
    ("Bool", "_Bool"),
    ("Int16", "int16_t"),
    ("UInt16", "uint16_t"),
    ("Float16", "_Float16"),
    ("Int32", "int32_t"),
    ("UInt32", "uint32_t"),
    ("Float32", "float"),
    ("Char", "uint32_t"),
    ("Int", "int64_t"),
    ("UInt", "uint64_t"),
    ("Float", "double"),
    ("Int128", "__int128"),
    ("UInt128", "unsigned __int128"),
    ("Ptr", "void *"),
];

/// The value number `n` of a type, in both languages.
fn value(ty: &str, n: usize) -> (String, String) {
    let same = |s: String| (s.clone(), s);
    match ty {
        "Bool" => same((n % 2 == 1).to_string()),
        "Char" => {
            let c = char::from(b'a' + (n % 26) as u8);
            (format!("'{c}'"), format!("'{c}'"))
        }
        "Ptr" => (format!("sys.Ptr.at({n})"), format!("(void *){n}")),
        "Float" | "Float16" | "Float32" => same(format!("{n}.5")),
        _ => same(n.to_string()),
    }
}

/// The same structs in Tsootr and in C. Each prints its size, its alignment,
/// where its fields are, and its bytes after its fields were set.
#[test]
fn compares_with_a_c_compiler() {
    let mut r = Random(0x9e37_79b9_7f4a_7c15);
    let mut ours = "import std/sys;\n".to_string();
    let mut theirs =
        "#include <stdint.h>\n#include <stddef.h>\n#include <stdio.h>\n#include <string.h>\n\
                      #define true 1\n#define false 0\n"
            .to_string();
    let (mut our_main, mut their_main) = (String::new(), String::new());
    const STRUCTS: usize = 60;
    for s in 0..STRUCTS {
        let form = ["C", "packed", "C, overlay"][r.below(5) % 3];
        let (kind, tail) = match form {
            "C" => ("struct", ""),
            "packed" => ("struct", "__attribute__((packed))"),
            _ => ("union", ""),
        };
        let (mut a, mut b) = (String::new(), String::new());
        let (mut set_a, mut set_b, mut at_a, mut at_b) =
            <(String, String, String, String)>::default();
        for f in 0..1 + r.below(6) {
            // An earlier struct, whose fields are set where it is printed.
            if s > 0 && r.below(4) == 0 {
                let of = r.below(s);
                writeln!(a, "    f{f}: S{of},").unwrap();
                writeln!(b, "    S{of} f{f};").unwrap();
            } else {
                let (ty, c) = TYPES[r.below(TYPES.len())];
                let shown = if ty == "Ptr" { "sys.Ptr<Int>" } else { ty };
                let (x, y) = value(ty, 1 + r.below(100));
                if r.below(3) == 0 {
                    let n = 1 + r.below(5);
                    writeln!(a, "    f{f}: [{shown}; {n}],").unwrap();
                    writeln!(b, "    {c} f{f}[{n}];").unwrap();
                    write!(set_a, " v.s.f{f}[{0}] = {x};", n - 1).unwrap();
                    write!(set_b, " s.f{f}[{0}] = {y};", n - 1).unwrap();
                } else {
                    writeln!(a, "    f{f}: {shown},").unwrap();
                    writeln!(b, "    {c} f{f};").unwrap();
                    write!(set_a, " v.s.f{f} = {x};").unwrap();
                    write!(set_b, " s.f{f} = {y};").unwrap();
                }
            }
            write!(at_a, " {{sys.offset_of<S{s}>(\"f{f}\")}}").unwrap();
            write!(at_b, " printf(\" %zu\", offsetof(S{s}, f{f}));").unwrap();
        }
        // A struct without a field that is set doesn't change.
        let word = if set_a.is_empty() { "val" } else { "mut" };
        write!(
            ours,
            "@repr({form})\nstruct S{s} {{\n{a}}}\n\
             @repr(C, overlay)\nstruct V{s} {{ s: S{s}, bytes: [Byte; sys.size_of<S{s}>()] }}\n\
             fn show{s}() -> () with Stdio {{\n    {word} v = V{s} {{ bytes: [0; sys.size_of<S{s}>()] }};\n   \
             {set_a}\n    print(\"{s}: {{sys.size_of<S{s}>()}} {{sys.align_of<S{s}>()}}{at_a} \");\n    \
             // Safety: any bytes are right for numbers.\n    \
             @system {{ show(v.bytes); }}\n}}\n"
        )
        .unwrap();
        write!(
            theirs,
            "typedef {kind} {tail} {{\n{b}}} S{s};\n\
             static void show{s}(void) {{ S{s} s; memset(&s, 0, sizeof s);{set_b}\n  \
             printf(\"{s}: %zu %zu\", sizeof(S{s}), _Alignof(S{s}));{at_b} printf(\" \");\n  \
             for (size_t i = 0; i < sizeof s; i++) printf(\"%02x\", ((unsigned char *)&s)[i]);\n  \
             printf(\"\\n\"); }}\n"
        )
        .unwrap();
        writeln!(our_main, "    show{s}();").unwrap();
        write!(their_main, "show{s}(); ").unwrap();
    }
    ours += "fn show<comptime N: Int>(bytes: [Byte; N]) -> () with Stdio {\n    \
             for b in bytes { print(\"{b:02x}\"); }\n    println(\"\");\n}\n";
    ours += &format!("fn main() -> () with Stdio {{\n{our_main}}}\n");
    theirs += &format!("int main(void) {{ {their_main} return 0; }}\n");
    let dir = package("compare", &ours, true);
    std::fs::write(dir.0.join("all.c"), theirs).unwrap();
    let mut gcc = Command::new("gcc");
    let made = gcc.args(["-w", "all.c", "-o", "all"]).current_dir(&dir.0);
    let made = made.output().unwrap();
    assert!(made.status.success(), "{}", text(&made));
    let c = Command::new(dir.0.join("all")).output().unwrap();
    let (c, t) = (text(&c), text(&tsootr(&dir, "run")));
    assert_eq!(c.lines().count(), STRUCTS);
    for (c, t) in c.lines().zip(t.lines()) {
        assert_eq!(c, t);
    }
    assert_eq!(c, t);
}
