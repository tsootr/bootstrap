//! The speed of the query engine itself, on a graph shaped like a compiler's:
//! one input per file, a "summary" per file (the interface), a "check" per
//! file that reads its own summary and those of the files it imports, and
//! one query over every check.
//!
//! Three measurements:
//!
//! - **cold**: every query runs once;
//! - **hit**: asking for the top query again in the same revision;
//! - **revalidate**: one file's text changes but its summary doesn't, so
//!   every other check is reused after checking its dependencies. This is the
//!   common case of an edit inside a function body.

use db::{Db, Input, Query};
use std::time::{Duration, Instant};

const FILES: u32 = 20_000;
const IMPORTS: u32 = 8;

struct Text;
impl Input for Text {
    type Key = u32;
    type Value = String;
    const NAME: &'static str = "text";
}

/// The interface of a file: its first line.
struct Summary;
impl Query for Summary {
    type Key = u32;
    type Value = String;
    const NAME: &'static str = "summary";
    fn execute(db: &Db, f: &u32) -> String {
        db.input::<Text>(f).lines().next().unwrap_or("").to_string()
    }
}

/// Checking a file: its whole text and the interfaces it imports.
struct Check;
impl Query for Check {
    type Key = u32;
    type Value = u64;
    const NAME: &'static str = "check";
    fn execute(db: &Db, f: &u32) -> u64 {
        let mut n = db.input::<Text>(f).len() as u64;
        for i in 1..=IMPORTS {
            n += db.get::<Summary>(&((f + i * 977) % FILES)).len() as u64;
        }
        n
    }
}

/// Everything: whether every file checks with a small enough number.
struct All;
impl Query for All {
    type Key = ();
    type Value = u64;
    const NAME: &'static str = "all";
    fn execute(db: &Db, _: &()) -> u64 {
        (0..FILES).map(|f| db.get::<Check>(&f) % 2).sum()
    }
}

fn text(f: u32, body: u32) -> String {
    format!("interface {f}\nbody {body}\n")
}

/// Runs the three measurements and prints them.
pub fn run() {
    let mut cold = Duration::MAX;
    let mut hit = Duration::MAX;
    let mut revalidate = Duration::MAX;
    let mut nodes = 0;
    for round in 0..super::RUNS as u32 {
        let mut db = Db::new();
        for f in 0..FILES {
            db.set::<Text>(f, text(f, 0));
        }
        let t = Instant::now();
        std::hint::black_box(db.get::<All>(&()));
        cold = cold.min(t.elapsed());
        nodes = db.stats().executed + FILES as u64;

        let t = Instant::now();
        std::hint::black_box(db.get::<All>(&()));
        hit = hit.min(t.elapsed());

        db.set::<Text>(FILES / 2, text(FILES / 2, round + 1));
        let before = db.stats();
        let t = Instant::now();
        std::hint::black_box(db.get::<All>(&()));
        revalidate = revalidate.min(t.elapsed());
        let after = db.stats();
        assert_eq!(
            after.executed - before.executed,
            2,
            "summary and check rerun"
        );
    }
    let rate = |d: Duration| nodes as f64 / d.as_secs_f64().max(1e-9);
    println!("{FILES} files, {IMPORTS} imports each: {nodes} nodes");
    println!("{:<12} {:>11} {:>14}", "case", "time", "nodes/s");
    for (name, d) in [("cold", cold), ("revalidate", revalidate)] {
        println!(
            "{name:<12} {:>9.2}ms {:>14.0}",
            d.as_secs_f64() * 1e3,
            rate(d)
        );
    }
    println!("{:<12} {:>9.2}µs", "hit", hit.as_secs_f64() * 1e6);
}
