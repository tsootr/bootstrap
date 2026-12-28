//! Compares a program run by the interpreter with the same program as
//! machine code (`docs/internals/specs/lir.md`).

use crate::docs::START;
use base::source::SourceMap;
use comptime::run::Contracts;
use comptime::tasks::Clock;
use comptime::{Fault, Machine, Output};
use db::Db;
use link::Failed;
use sir::FnRef;
use std::collections::BTreeSet;
use std::fs::{File, Permissions};
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// How long a program may run.
const LIMIT: Duration = Duration::from_secs(10);

/// What a program wrote, to both outputs, and its exit code.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct End {
    pub wrote: String,
    pub code: i32,
}

impl End {
    /// The same end, with the lines that it wrote in alphabetical order.
    fn in_order(&self) -> End {
        let mut lines: Vec<&str> = self.wrote.lines().collect();
        lines.sort_unstable();
        End {
            wrote: lines.join("\n"),
            ..self.clone()
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Native {
    /// Both ways end alike.
    Same,
    /// What compiled code doesn't support yet.
    Refused(BTreeSet<String>),
    /// What is different, or went wrong.
    Differs(String),
}

pub(crate) struct Nowhere;

impl Output for Nowhere {
    fn out(&mut self, _: &[u8]) -> std::io::Result<()> {
        Ok(())
    }

    fn err(&mut self, _: &[u8]) -> std::io::Result<()> {
        Ok(())
    }
}

/// The start of what [`Native::Differs`] says about a program without an end.
pub const STILL_RUNS: &str = "it still runs";

/// What a program is started with.
#[derive(Clone, Copy, Debug, Default)]
pub struct Given<'a> {
    pub args: &'a [&'a str],
    /// What it can read from standard input.
    pub input: &'a [u8],
    /// It uses the files, the variables and the clocks of the system.
    pub real: bool,
    /// `Env` and `Fs` are those of the examples.
    pub example: bool,
    /// Its time passes, and a task that runs for long gives way to others.
    /// Otherwise a loop that never waits runs alone.
    pub gives_way: bool,
    /// Several workers run its tasks, as those of a real program.
    pub workers: bool,
    /// The lines that it writes can have any order.
    pub any_order: bool,
}

/// Compiles and runs what starts with `start`, without the optimiser and with
/// it. Both keep the contracts that `contracts` says. `expected` is how it ended on
/// the interpreter.
pub fn compare(
    db: &Db,
    sources: &SourceMap,
    contracts: Contracts,
    start: &FnRef,
    given: Given<'_>,
    expected: &End,
) -> Native {
    let mut out = Nowhere;
    let mut m = Machine::new(db, Some(sources), &mut out);
    m.contracts = contracts;
    // Every program of a test suite with `--sys-check`.
    m.sys_check = std::env::var_os("TSOOTR_SYS_CHECK").is_some();
    m.real = given.real;
    m.clock = match given.real || given.gives_way {
        true => Clock::Real(Instant::now()),
        false => Clock::Virtual(START),
    };
    if given.example {
        m.compile_with("Env", "example_env");
        m.compile_with("Fs", "example_fs");
        m.compile_with("Rand", "example_rand");
    }
    let lir = match link::lir_of(&mut m, start) {
        Ok(l) => l,
        Err(Failed::Refused(all)) => {
            return Native::Refused(all.into_iter().map(|r| r.what).collect());
        }
        Err(Failed::Fault(Fault::Unsupported(what, _))) => {
            return Native::Refused([what.to_string()].into());
        }
        Err(e) => return Native::Differs(format!("the compiler stopped: {e:?}")),
    };
    if let Some(wrong) = lir::verify(&lir).first() {
        return Native::Differs(format!("wrong LIR: {wrong}"));
    }
    let mut fast = lir.clone();
    link::optimise(&mut fast);
    if let Some(wrong) = lir::verify(&fast).first() {
        return Native::Differs(format!("wrong LIR of the optimiser: {wrong}"));
    }
    let file = |lir, release| link::executable(&link::compile(lir, release));
    let (debug, release) = (file(lir, false), file(fast, true));
    let judge = |file: &[u8]| match execute(file, given) {
        Ok(found) if found == *expected => Native::Same,
        Ok(found) if given.any_order && found.in_order() == expected.in_order() => Native::Same,
        Ok(found) => Native::Differs(format!("expected {expected:?}, found {found:?}")),
        Err(e) => Native::Differs(e),
    };
    match judge(&debug) {
        // The same file does the same.
        Native::Same if release != debug => match judge(&release) {
            // The text begins with how it ended, as for the other program.
            Native::Differs(how) => Native::Differs(format!("{how} (a release build)")),
            same => same,
        },
        found => found,
    }
}

/// The path for a directory of its own, which is removed at the end.
pub(crate) struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new() -> TempDir {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("tsootr-run-{}-{n}", std::process::id());
        TempDir(std::env::temp_dir().join(name))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Runs an executable file in a directory of its own.
fn execute(file: &[u8], given: Given<'_>) -> Result<End, String> {
    execute_in(&TempDir::new().0, file, given)
}

fn execute_in(dir: &Path, file: &[u8], given: Given<'_>) -> Result<End, String> {
    let io = |e: std::io::Error| format!("cannot run the program: {e}");
    let (program, wrote): (PathBuf, PathBuf) = (dir.join("program"), dir.join("wrote"));
    std::fs::create_dir_all(dir).map_err(io)?;
    std::fs::write(&program, file).map_err(io)?;
    std::fs::set_permissions(&program, Permissions::from_mode(0o755)).map_err(io)?;
    let input = dir.join("input");
    std::fs::write(&input, given.input).map_err(io)?;
    // One file for both outputs keeps their order.
    let out = File::create(&wrote).map_err(io)?;
    let mut command = Command::new(&program);
    command.current_dir(dir).env_clear().args(given.args);
    // The interpreter has one worker too.
    let workers = if given.workers { "4" } else { "1" };
    command.env("TSOOTR_WORKERS", workers);
    command.stdin(File::open(&input).map_err(io)?);
    command.stderr(out.try_clone().map_err(io)?).stdout(out);
    let mut child = spawn(&mut command).map_err(io)?;
    let start = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().map_err(io)? {
            break s;
        }
        if start.elapsed() > LIMIT {
            _ = child.kill();
            _ = child.wait();
            return Err(format!("{STILL_RUNS} after {} s", LIMIT.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    let Some(code) = status.code() else {
        return Err(format!("signal {}", status.signal().unwrap_or(0)));
    };
    let wrote = std::fs::read(&wrote).map_err(io)?;
    let wrote = String::from_utf8_lossy(&wrote).into_owned();
    Ok(End { wrote, code })
}

/// Another thread that starts a program at the same time can hold the new
/// file open for a moment, and then the system refuses to run it.
pub(crate) fn spawn(command: &mut Command) -> std::io::Result<Child> {
    for _ in 0..200 {
        match command.spawn() {
            Err(e) if e.kind() == ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(Duration::from_millis(5));
            }
            r => return r,
        }
    }
    command.spawn()
}
