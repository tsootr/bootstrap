//! Loads a program from text and runs it.
#![allow(dead_code)]

use base::source::SourceMap;
use comptime::run::Contracts;
use comptime::{Ending, Fault, Machine, Output, Panic, Why};
use db::Db;
use resolve::{Pkg, loader};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

/// Keeps what a program writes.
#[derive(Default)]
pub struct Recorder {
    pub text: String,
}

impl Output for Recorder {
    fn out(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.text.push_str(&String::from_utf8_lossy(data));
        Ok(())
    }

    fn err(&mut self, data: &[u8]) -> std::io::Result<()> {
        for line in String::from_utf8_lossy(data).lines() {
            self.text.push_str(&format!("stderr: {line}\n"));
        }
        Ok(())
    }
}

pub fn std_dir() -> PathBuf {
    base::folders::repo().join("std")
}

/// The steps that a test may take.
pub const BUDGET: u64 = 20_000_000;

/// How a run ended, as text; nothing for a normal end.
pub fn ending(m: &Machine<'_>, e: &Ending) -> String {
    let panic = |p: &Panic| {
        let what = match p.why {
            Why::Panic => "panic",
            _ => "stopped",
        };
        let mut out = format!("{what}: {}\n", p.message);
        for l in &p.trace {
            out.push_str(&format!("  {}\n", m.line(l)));
        }
        out
    };
    match e {
        Ending::Value(_) => String::new(),
        Ending::Error(text) => text.clone(),
        Ending::Panic(p) => panic(p),
        Ending::Fault(Fault::StackOverflow(t)) => {
            let last = t.last().map(|l| m.line(l)).unwrap_or_default();
            format!("stack overflow, {} deep, last call {last}\n", t.len())
        }
        Ending::Fault(Fault::Aborted(second, first)) => {
            format!("aborted\n{}{}", panic(first), panic(second))
        }
        Ending::Fault(Fault::Unsupported(what, _)) => format!("unsupported: {what}\n"),
        Ending::Fault(Fault::Constant | Fault::Comptime(_)) => {
            "a constant without a value\n".into()
        }
        Ending::Fault(Fault::Deadlock(waiting)) => {
            let mut out = "deadlock\n".to_string();
            for (l, what) in waiting {
                let at = l.as_ref().map(|l| m.line(l)).unwrap_or_default();
                out.push_str(&format!("  {at}: {what}\n"));
            }
            out
        }
        Ending::Fault(Fault::Exit(code)) => format!("exit code {code}\n"),
        Ending::Fault(Fault::Timeout) => "too long\n".into(),
        Ending::Fault(Fault::Budget) => "too long\n".into(),
        Ending::Fault(Fault::Internal(e)) => format!("INTERNAL: {e}\n"),
    }
}

/// What the program writes, and how it ends. A cell that nothing destroyed
/// is a line of its own.
pub fn run(source: &str) -> String {
    run_with(source, Contracts::All)
}

/// Like [`run`], with the clauses checked that `contracts` says.
pub fn run_with(source: &str, contracts: Contracts) -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("tsootr-run-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("test.tsr");
    std::fs::write(&path, source).unwrap();
    let (mut db, mut sources) = (Db::new(), SourceMap::new());
    comptime::install(&db);
    let std = std_dir();
    let from = loader::StdSource::Dir(&std);
    loader::load_file(&mut db, &mut sources, &path, from, &dir).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let found = db.get::<comptime::PackageCheck>(&0);
    let errors: Vec<String> = found
        .iter()
        .filter(|d| d.is_error())
        .map(|d| d.render(&sources))
        .collect();
    if !errors.is_empty() {
        return errors.join("\n");
    }
    let main = comptime::find_main(&db, Pkg::Local(0)).expect("a `main`");
    let mut out = Recorder::default();
    let mut m = Machine::new(&db, Some(&sources), &mut out);
    m.budget = BUDGET;
    m.contracts = contracts;
    let end = m.main(&main);
    let mut last = ending(&m, &end);
    if !m.heap.is_empty() && !matches!(end, Ending::Fault(_)) {
        last.push_str(&format!("LEAK: {} cells\n", m.heap.len()));
    }
    out.text + &last
}
