//! Runs small programs with tasks and records what they write. The order is
//! always the same. Each run also checks that no shared cell is left at the
//! end.

mod common;
#[path = "programs/tasks.rs"]
mod programs;

use base::assert_snapshot;
use common::run;
use programs::{GROUPS, source};

/// Runs the programs of a group.
fn all(group: &str) -> String {
    let mut out = String::new();
    let (_, programs) = GROUPS.iter().find(|g| g.0 == group).unwrap();
    for (name, body) in *programs {
        out.push_str(&format!("== {name}\n{}\n", run(&source(body))));
    }
    let wrong = ["error[", "INTERNAL", "unsupported", "LEAK", "too long"];
    assert!(!wrong.iter().any(|w| out.contains(w)), "{out}");
    out
}

#[test]
fn scopes() {
    assert_snapshot!("tasks_scopes", all("scopes"));
}

#[test]
fn failures() {
    assert_snapshot!("tasks_failures", all("failures"));
}

#[test]
fn time() {
    assert_snapshot!("tasks_time", all("time"));
}

#[test]
fn channels() {
    assert_snapshot!("tasks_channels", all("channels"));
}

#[test]
fn select() {
    assert_snapshot!("tasks_select", all("select"));
}

#[test]
fn deadlocks() {
    let program = |body: &str| run(&source(body));
    let out = [
        program(
            r#"
    val (tx, rx) = channel<Int>(capacity: 0);
    val (t2, r2) = channel<Int>(capacity: 0);
    scope {
        spawn { _ = rx.recv(); t2.send(1) catch {}; }
        spawn { _ = r2.recv(); tx.send(1) catch {}; }
    }"#,
        ),
        program("val (tx, rx) = channel<Int>(capacity: 0);\ntx.send(1) catch {};"),
        program("val (tx, rx) = channel<Int>(capacity: 0);\nselect { _ = rx.recv() => {} }"),
    ];
    assert_snapshot!("tasks_deadlock", out.join("\n==\n"));
}

#[test]
fn parallel_for() {
    assert_snapshot!("tasks_parallel", all("parallel_for"));
}

#[test]
fn sync() {
    assert_snapshot!("tasks_sync", all("sync"));
}
