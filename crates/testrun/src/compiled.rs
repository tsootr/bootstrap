//! Tests that call C functions or contain system code. The interpreter can't do that, so they are
//! compiled, and each runs as a process of its own
//! (`docs/internals/specs/lir.md`, compiled tests).
//!
//! The functions of the tests, such as `check_fails`, run here: the process
//! sends their names and arguments through a socket, and reads the answers.

use crate::native::{Nowhere, TempDir, spawn};
use base::source::{SourceMap, Span};
use comptime::Machine;
use comptime::ending::fault_text;
use comptime::run::Fault;
use comptime::tasks::Clock;
use comptime::testing::End;
use db::Db;
use link::{Emit, Failed, Options};
use resolve::ParseFile;
use sir::FnRef;
use std::fs::{File, Permissions};
use std::io::{ErrorKind, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};
use syntax::{Node, SyntaxKind as K};

/// The executable file of the test, if it needs one, or `always`. `m` says how
/// it should run.
pub fn compile(
    db: &Db,
    sources: &SourceMap,
    m: &Machine<'_>,
    main: &FnRef,
    always: bool,
) -> Option<Result<Vec<u8>, String>> {
    let mut out = Nowhere;
    let mut c = Machine::new(db, Some(sources), &mut out);
    c.contracts = m.contracts;
    c.real = m.real;
    c.clock = match m.clock {
        Clock::Virtual(n) => Clock::Virtual(n),
        Clock::Real(_) => Clock::Real(Instant::now()),
    };
    c.reports = true;
    c.sys_check = m.sys_check;
    let lir = match always {
        true => link::lir_of(&mut c, main),
        false => link::lir_if_needed(&mut c, main)?,
    };
    let file = match lir {
        Ok(lir) => {
            let options = Options {
                emit: Emit::Executable,
                strip: true,
                release: false,
            };
            link::file_of(&mut c, lir, options)
        }
        Err(e) => Err(e),
    };
    Some(match file {
        Ok(file) => Ok(file),
        Err(Failed::Fault(f)) => Err(fault_text(&c, f).0),
        Err(Failed::Errors(all)) => {
            let place = |d| resolve::generated::place(db, d).render(sources);
            let all: Vec<String> = all.into_iter().map(place).collect();
            Err(all.join("\n").trim_end().to_string())
        }
        Err(Failed::Refused(all)) => {
            let what = all.iter().map(|r| format!("\n  {}", r.what));
            let what: String = what.collect();
            Err(format!("compiled code doesn't support this yet:{what}"))
        }
    })
}

/// Runs the test, and gives what it wrote.
pub fn run(m: &mut Machine<'_>, file: &[u8]) -> (End, String) {
    let dir = TempDir::new();
    let failed = |e: std::io::Error| (End::Error(format!("cannot run it: {e}")), String::new());
    let mut process = match Process::start(&dir, file) {
        Ok(p) => p,
        Err(e) => return failed(e),
    };
    let end = process.talk(m);
    // A process that didn't end by itself.
    _ = process.child.kill();
    _ = process.child.wait();
    match std::fs::read(dir.0.join("wrote")) {
        Ok(all) => {
            let own = all.get(process.from..).unwrap_or_default();
            (end, String::from_utf8_lossy(own).into_owned())
        }
        Err(e) => failed(e),
    }
}

struct Process {
    child: Child,
    socket: UnixStream,
    wrote: File,
    /// Where the output starts that belongs to the last input of a property
    /// test.
    from: usize,
}

/// Why no message comes any more.
enum Silent {
    /// The process has closed its end.
    Closed,
    TooLate,
}

impl Process {
    fn start(dir: &TempDir, file: &[u8]) -> std::io::Result<Process> {
        std::fs::create_dir_all(&dir.0)?;
        let program = dir.0.join("test");
        std::fs::write(&program, file)?;
        std::fs::set_permissions(&program, Permissions::from_mode(0o755))?;
        // One file for both outputs keeps their order.
        let out = File::create(dir.0.join("wrote"))?;
        let (socket, theirs) = UnixStream::pair()?;
        let mut command = Command::new(&program);
        command.stdin(OwnedFd::from(theirs));
        command.stderr(out.try_clone()?).stdout(out.try_clone()?);
        // The interpreter has one worker too.
        if std::env::var_os("TSOOTR_WORKERS").is_none() {
            command.env("TSOOTR_WORKERS", "1");
        }
        Ok(Process {
            child: spawn(&mut command)?,
            socket,
            wrote: out,
            from: 0,
        })
    }

    /// Answers what the test asks, until it ends.
    fn talk(&mut self, m: &mut Machine<'_>) -> End {
        let late = |m: &Machine<'_>| End::Error(fault_text(m, Fault::Timeout).0);
        let mut end = None;
        loop {
            let texts = match self.message(m.deadline) {
                Ok(t) => t,
                Err(Silent::TooLate) => return late(m),
                Err(Silent::Closed) => break,
            };
            let Some((name, texts)) = texts.split_first() else {
                break;
            };
            match (&**name, texts) {
                ("done", _) => end = Some(End::Done),
                ("panic", [message, trace]) => {
                    let mut trace = trace.clone();
                    if !trace.is_empty() {
                        trace.push('\n');
                    }
                    let message = message.clone();
                    end = Some(End::Panic { message, trace });
                }
                ("stopped", [text]) => end = Some(End::Error(text.clone())),
                ("check_fails" | "check_snapshot", [line, texts @ ..]) => {
                    let at = place(m, line);
                    self.answer(m.answer(name, texts, at));
                }
                _ => {
                    if name == "row_starts" && m.testing.property.is_some() {
                        self.from = self.wrote.metadata().map_or(0, |f| f.len() as usize);
                    }
                    self.answer(m.answer(name, texts, None));
                }
            }
        }
        // What C does at the end of the process is a part of the test.
        let status = loop {
            match self.child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) if m.deadline.is_some_and(|d| Instant::now() >= d) => return late(m),
                Ok(None) => std::thread::sleep(Duration::from_millis(1)),
                Err(e) => return End::Error(e.to_string()),
            }
        };
        match end {
            Some(End::Done) if !status.success() => End::Error(ended(status)),
            Some(end) => end,
            None => End::Error(ended(status)),
        }
    }

    fn answer(&mut self, n: Option<i64>) {
        // A process that has ended is noticed at the next message.
        if let Some(n) = n {
            _ = self.socket.write_all(&n.to_le_bytes());
        } else {
            _ = self.socket.shutdown(std::net::Shutdown::Both);
        }
    }

    fn message(&mut self, deadline: Option<Instant>) -> Result<Vec<String>, Silent> {
        let count = self.number(deadline)?;
        let mut out = Vec::new();
        for _ in 0..count {
            let mut text = vec![0; self.number(deadline)?];
            self.read(&mut text, deadline)?;
            out.push(String::from_utf8_lossy(&text).into_owned());
        }
        Ok(out)
    }

    fn number(&mut self, deadline: Option<Instant>) -> Result<usize, Silent> {
        let mut n = [0; 8];
        self.read(&mut n, deadline)?;
        Ok(u64::from_le_bytes(n) as usize)
    }

    fn read(&mut self, mut to: &mut [u8], deadline: Option<Instant>) -> Result<(), Silent> {
        while !to.is_empty() {
            let left = deadline.map(|d| d.saturating_duration_since(Instant::now()));
            if left == Some(Duration::ZERO) {
                return Err(Silent::TooLate);
            }
            _ = self.socket.set_read_timeout(left);
            match self.socket.read(to) {
                Ok(0) => return Err(Silent::Closed),
                Ok(n) => to = &mut to[n..],
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                // The loop looks at the time.
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(_) => return Err(Silent::Closed),
            }
        }
        Ok(())
    }
}

/// How a process ended that didn't say why.
fn ended(status: ExitStatus) -> String {
    match (status.code(), status.signal()) {
        (Some(n), _) => format!("the process ended with exit code {n}"),
        (_, Some(11)) => "the process used memory that isn't its own (SIGSEGV)".into(),
        (_, Some(6)) => "a C library stopped the process (SIGABRT)".into(),
        (_, n) => format!("signal {} ended the process", n.unwrap_or(0)),
    }
}

/// The assertion that the line ``at src/main.tsr:2:5 in `f` `` of a backtrace
/// is about.
fn place(m: &Machine<'_>, line: &str) -> Option<Span> {
    let at = line.strip_prefix("at ")?.split(" in `").next()?;
    let at = m.span_at(at)?;
    let parsed = m.db.get::<ParseFile>(&at.file);
    let (lo, hi) = smallest_call(parsed.parse.root(), at.lo)?;
    Some(Span::new(at.file, lo, hi))
}

/// The smallest call that starts at `lo`.
fn smallest_call(n: Node<'_>, lo: u32) -> Option<(u32, u32)> {
    let within = n.child_nodes().find_map(|c| {
        let (from, to) = c.range();
        (from <= lo && lo < to).then(|| smallest_call(c, lo))?
    });
    let own = || (n.kind() == K::CALL_EXPR && n.range().0 == lo).then(|| n.range());
    within.or_else(own)
}
