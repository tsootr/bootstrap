//! Programs of `tests/network`, interpreted and compiled.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

/// Tests that run at the same time can use the same program.
fn new_dir(name: &str) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let (id, n) = (std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    std::env::temp_dir().join(format!("tsootr-network-{name}-{id}-{n}"))
}

/// A directory of its own with one program.
pub struct Program {
    pub dir: PathBuf,
    name: &'static str,
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub fn text(out: &Output) -> String {
    let [a, b] = [&out.stdout, &out.stderr].map(|t| String::from_utf8_lossy(t));
    format!("{a}{b}")
}

impl Program {
    pub fn new(name: &'static str) -> Program {
        let dir = new_dir(name);
        std::fs::create_dir_all(&dir).unwrap();
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/network");
        let file = format!("{name}.tsr");
        std::fs::copy(from.join(&file), dir.join(&file)).unwrap();
        let built = Command::new(env!("CARGO_BIN_EXE_tsootr"))
            .args(["build", &file])
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(built.status.success(), "{}", text(&built));
        Program { dir, name }
    }

    /// A package with the program and the code of `std/net` that finds names.
    pub fn package(name: &'static str) -> Program {
        let dir = new_dir(name);
        std::fs::create_dir_all(dir.join("src/names")).unwrap();
        let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/network");
        std::fs::copy(tests.join("names.tsr"), dir.join("src/main.tsr")).unwrap();
        let manifest = "[package]\nname = \"names\"\nversion = \"0.1.0\"\nedition = \"2026\"\n";
        std::fs::write(dir.join("tsootr.toml"), manifest).unwrap();
        let std = base::folders::repo().join("std/net/names.tsr");
        let code = std::fs::read_to_string(std).unwrap();
        let types = "import std/net.{IpAddr, NetError, SocketAddr, TcpStream, UdpSocket};\n";
        let code = code.replacen("import std/io", &format!("{types}import std/io"), 1);
        std::fs::write(dir.join("src/names/names.tsr"), code).unwrap();
        let built = Command::new(env!("CARGO_BIN_EXE_tsootr"))
            .arg("build")
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(built.status.success(), "{}", text(&built));
        Program { dir, name }
    }

    /// Runs it compiled with so many workers, or interpreted, up to its end
    /// with `code`. A compiled program says the same over `epoll` and
    /// `io_uring`.
    fn run(&self, workers: Option<&str>, args: &[&str], code: i32) -> String {
        let says = self.run_over("epoll", workers, args, code);
        if workers.is_some() {
            let other = self.run_over("uring", workers, args, code);
            assert_eq!(other, says, "io_uring, {workers:?} workers");
        }
        says
    }

    fn run_over(&self, io: &str, workers: Option<&str>, args: &[&str], code: i32) -> String {
        let mut c = match workers {
            Some(n) => {
                let mut c = Command::new(self.dir.join("target/debug").join(self.name));
                c.env("TSOOTR_WORKERS", n);
                c
            }
            None => {
                let mut c = Command::new(env!("CARGO_BIN_EXE_tsootr"));
                c.args(["run", &format!("{}.tsr", self.name), "--"]);
                c
            }
        };
        c.env("TSOOTR_IO", io);
        let out = c.args(args).current_dir(&self.dir).output().unwrap();
        let says = text(&out);
        assert_eq!(out.status.code(), Some(code), "{workers:?} workers: {says}");
        says
    }

    pub fn interpreted(&self, args: &[&str]) -> String {
        self.run(None, args, 0)
    }

    pub fn compiled(&self, workers: &str, args: &[&str]) -> String {
        self.run(Some(workers), args, 0)
    }

    /// Runs it up to its end with `code`.
    pub fn ends(&self, workers: Option<&str>, code: i32) -> String {
        self.run(workers, &[], code)
    }
}
