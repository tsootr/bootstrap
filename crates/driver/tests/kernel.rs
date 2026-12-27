//! The package `examples/projects/kernel`: building blocks for a kernel
//! (`docs/internals/plans/kernel-building-blocks.md`).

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
