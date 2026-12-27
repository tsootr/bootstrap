//! The package `examples/projects/kernel`: building blocks for a kernel
//! (`docs/internals/plans/kernel-building-blocks.md`).

use base::assert_snapshot;
use std::process::Command;

/// Its own tests pass, also with `--sys-check`. They are compiled, because
/// functions of the package can't allocate.
#[test]
fn tests_of_the_package() {
    let dir = base::folders::repo().join("examples/projects/kernel");
    for args in [&["test"][..], &["test", "--sys-check"]] {
        let mut c = Command::new(env!("CARGO_BIN_EXE_tsootr"));
        let out = c.args(args).current_dir(&dir).output().unwrap();
        let text = String::from_utf8([out.stdout, out.stderr].concat()).unwrap();
        assert!(
            out.status.success() && text.contains(" passed ("),
            "{args:?}\n{text}"
        );
    }
}

/// What another package can't do with the lock.
#[test]
fn only_the_package_makes_a_lock() {
    let id = std::process::id();
    let dir = std::env::temp_dir().join(format!("tsootr-kernel-{id}"));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let kernel = base::folders::repo().join("examples/projects/kernel");
    let manifest = format!(
        "[package]\nname = \"app\"\nversion = \"1.0.0\"\nedition = \"2026\"\n\
         [system]\nallow = [\"kernel\"]\n[dependencies]\nkernel = {{ path = \"{}\" }}\n",
        kernel.display()
    );
    std::fs::write(dir.join("tsootr.toml"), manifest).unwrap();
    let mut shown = String::new();
    for part in [
        "struct Counted { n: Rc<Int> }\nimpl Single for Counted {}\n\
         fn forged() -> Held<Queue> => Held<Queue> { taken: () };\n\
         fn lend() -> () { Once<Queue>.lend(fn(mut q) { q.n += 1; }); }\n",
        "fn twice(own h: Held<Queue>) -> (Held<Queue>, Held<Queue>) => (h, h);\n\
         fn kept(mut all: List<Queue>) -> () { Once<Queue>.lend(fn(mut q) { all.push(q); }); }\n",
    ] {
        let main = format!(
            "import kernel/once.{{Held, Once, Single}};\nstruct Queue {{ n: Int }}\n\
             impl Single for Queue {{}}\n{part}fn main() -> () {{}}\n"
        );
        std::fs::write(dir.join("src/main.tsr"), main).unwrap();
        let mut c = Command::new(env!("CARGO_BIN_EXE_tsootr"));
        let out = c.arg("check").current_dir(&dir).output().unwrap();
        shown += &String::from_utf8([out.stdout, out.stderr].concat()).unwrap();
    }
    std::fs::remove_dir_all(&dir).unwrap();
    assert_snapshot!("kernel_locks", shown);
}
