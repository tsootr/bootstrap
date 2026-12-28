//! `tsootr build` on the generated package.

use crate::{Nowhere, RUNS, std_dir};
use base::source::SourceMap;
use comptime::Machine;
use db::Db;
use resolve::Pkg;
use std::fmt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

type Times = Vec<(&'static str, Duration)>;

/// Builds the package at `dir`: the program, and the time of each stage.
fn build(dir: &Path) -> Result<(Vec<u8>, Times), String> {
    let whole = Instant::now();
    let (mut db, mut sources) = (Db::new(), SourceMap::new());
    comptime::install(&db);
    resolve::loader::load(&mut db, &mut sources, dir, Some(&std_dir()), dir)
        .map_err(|e| format!("cannot load {}: {e}", dir.display()))?;
    let found = db.get::<comptime::PackageCheck>(&0);
    if found.iter().any(|d| d.is_error()) {
        return Err("the package has errors: write it again with `tsootr-bench gen`".into());
    }
    let mut times = vec![("load + check", whole.elapsed())];
    let main = comptime::find_main(&db, Pkg::Local(0)).ok_or("no `main`")?;
    let mut out = Nowhere;
    let mut m = Machine::new(&db, Some(&sources), &mut out);
    m.real = true;

    let mut start = Instant::now();
    let mut done = |stage| {
        times.push((stage, start.elapsed()));
        start = Instant::now();
    };
    let p = mono::collect(&mut m, &main).map_err(|e| format!("{e:?}"))?;
    done("collect");
    let lir = lir::lower(&mut m, &p).map_err(|e| format!("{e:?}"))?;
    drop(p);
    m.forget_bodies();
    done("lir");
    let code = cg_fast::compile(&lir, false);
    drop(lir);
    done("machine code");
    let debug = link::debug_sections(&m, &code);
    done("debug info");
    let file = link::with_debug(&code, &debug);
    done("write elf");
    drop((code, debug));
    drop(m);
    drop(db);
    times.push(("build (total)", whole.elapsed()));
    Ok((file, times))
}

/// The best time of each stage.
pub fn stages(dir: &Path) -> Result<Times, String> {
    let mut best = build(dir)?.1;
    for _ in 1..RUNS {
        for (best, (_, time)) in best.iter_mut().zip(build(dir)?.1) {
            best.1 = best.1.min(time);
        }
    }
    Ok(best)
}

/// One build of a program that works.
pub struct Built {
    pub seconds: f64,
    /// The most memory that the process had.
    pub megabytes: u64,
    size: usize,
}

impl fmt::Display for Built {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "built in {:.2} s with {} MB of memory; the program has {} kB and runs well",
            self.seconds,
            self.megabytes,
            self.size / 1000
        )
    }
}

/// Builds the package once, and runs it. One build in a process of its own is
/// the only way to see how much memory it needs.
pub fn once(dir: &Path) -> Result<Built, String> {
    let (file, times) = build(dir)?;
    let megabytes = memory().ok_or("the system doesn't tell the memory of a process")?;
    let program = dir.join("target/debug/benchtree");
    let write = || {
        std::fs::create_dir_all(dir.join("target/debug"))?;
        std::fs::write(&program, &file)?;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))
    };
    write().map_err(|e| format!("cannot write {}: {e}", program.display()))?;
    let out = Command::new(&program).output().map_err(|e| e.to_string())?;
    // It writes how many of its files work.
    let mut files = Vec::new();
    crate::collect_tsr(&dir.join("src"), &mut files).map_err(|e| e.to_string())?;
    let expected = format!("{}\n", files.len() - 1);
    if out.stdout != expected.as_bytes() {
        return Err(format!("the program must write {expected}: {out:?}"));
    }
    Ok(Built {
        seconds: times.last().map_or(0.0, |t| t.1.as_secs_f64()),
        megabytes,
        size: file.len(),
    })
}

/// The most memory that this process had, in MB.
fn memory() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = text.lines().find_map(|l| l.strip_prefix("VmHWM:"))?;
    let kib: u64 = line.trim().trim_end_matches(" kB").parse().ok()?;
    Some(kib * 1024 / 1_000_000)
}
