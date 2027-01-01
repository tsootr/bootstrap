//! `tsootr run [path] [-- args]`: checks a package and runs its `main` with
//! the interpreter. A program that calls C, or that contains system
//! code, is compiled and started instead.

use crate::check;
use crate::programs::{self, Program};
use base::source::SourceMap;
use comptime::ending::{fault_text, panic_text};
use comptime::run::{Contracts, Started};
use comptime::tasks::Clock;
use comptime::{Ending, Machine, Output};
use db::Db;
use std::io::{IsTerminal, Read, Write};
use std::path::Path;
use std::process::ExitCode;

/// The streams of the process. Standard output is written in blocks, and
/// before anything goes to standard error.
struct Streams {
    out: std::io::BufWriter<std::io::Stdout>,
}

impl Output for Streams {
    fn out(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.out.write_all(data)
    }

    fn err(&mut self, data: &[u8]) -> std::io::Result<()> {
        _ = self.out.flush();
        std::io::stderr().write_all(data)
    }

    fn read(&mut self, max: usize) -> std::io::Result<Vec<u8>> {
        // The program may have asked a question.
        _ = self.out.flush();
        let mut data = vec![0; max];
        let n = std::io::stdin().read(&mut data)?;
        data.truncate(n);
        Ok(data)
    }

    fn is_terminal(&self, stream: i128) -> bool {
        match stream {
            0 => std::io::stdin().is_terminal(),
            1 => std::io::stdout().is_terminal(),
            _ => std::io::stderr().is_terminal(),
        }
    }

    /// Asks the program `stty`, which every Unix system has.
    fn terminal_size(&self) -> (u16, u16) {
        let ask = || {
            let tty = std::fs::File::open("/dev/tty").ok()?;
            let mut stty = std::process::Command::new("stty");
            let out = stty.arg("size").stdin(tty).output().ok()?;
            let text = String::from_utf8(out.stdout).ok()?;
            let (rows, columns) = text.trim().split_once(' ')?;
            Some((columns.parse().ok()?, rows.parse().ok()?))
        };
        // Some terminals, such as a serial line, don't know their size.
        ask()
            .filter(|s: &(u16, u16)| s.0 > 0 && s.1 > 0)
            .unwrap_or((80, 24))
    }

    fn colors(&self, stream: i128) -> u8 {
        let var = |name: &str| std::env::var(name).ok();
        color_level(self.is_terminal(stream), &var)
    }

    fn flush(&mut self) {
        _ = self.out.flush();
    }
}

/// The colours of a stream, by the variables of the environment
/// (`https://github.com/tsootr/lang/blob/main/docs/std/term.md`, terminal detection).
fn color_level(is_terminal: bool, var: &dyn Fn(&str) -> Option<String>) -> u8 {
    let forced = var("CLICOLOR_FORCE").is_some_and(|v| v == "1");
    let term = var("TERM").unwrap_or_default();
    if var("NO_COLOR").is_some() || !forced && (!is_terminal || term == "dumb") {
        return 0;
    }
    match var("COLORTERM").as_deref() {
        Some("truecolor" | "24bit") => 3,
        _ if term.contains("256color") => 2,
        _ => 1,
    }
}

/// The clauses that `--contracts=all|export|none` says to check.
pub fn contracts(flag: &str) -> Result<Contracts, String> {
    match flag.strip_prefix("--contracts=").unwrap_or_default() {
        "all" => Ok(Contracts::All),
        "export" => Ok(Contracts::Pub),
        "none" => Ok(Contracts::None),
        other => Err(format!(
            "unknown mode `{other}` for `--contracts`\n  help: the modes are `all`, `export` and `none`"
        )),
    }
}

/// What comes after `--`.
fn given_args(args: &[String]) -> Vec<String> {
    let given = args.iter().skip_while(|a| *a != "--").skip(1);
    given.cloned().collect()
}

pub fn run(args: &[String]) -> ExitCode {
    let mut args = args.to_vec();
    let bin = match programs::take_bin(&mut args) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let args = &args[..];
    let own = args.split(|a| a == "--").next().unwrap_or_default();
    let (mut own, mut mode, mut sys_check) = (own, Contracts::All, false);
    while let [flag, rest @ ..] = own {
        match flag.as_str() {
            "--sys-check" => sys_check = true,
            f if f.starts_with("--contracts=") => match contracts(f) {
                Ok(m) => mode = m,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            },
            _ => break,
        }
        own = rest;
    }
    let path = match own {
        [] => ".",
        [path] if !path.starts_with('-') => path,
        _ => {
            eprintln!(
                "error: expected `tsootr run [--bin name] [--contracts=all|export|none] [--sys-check] [path] [-- args]`"
            );
            return ExitCode::from(2);
        }
    };
    let mut db = Db::new();
    comptime::install(&db);
    let mut sources = SourceMap::new();
    let loaded = match check::load(&mut db, &mut sources, Path::new(path)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    if !check::quiet(&db, &sources, &loaded, false) {
        return ExitCode::FAILURE;
    }
    let Program { name, main } = match programs::one(&db, Path::new(path), bin.as_deref()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    if crate::native::only_bare(&db) {
        eprintln!(
            "error: this package is for `{}`, where no operating system starts it\n  \
             help: build it with `tsootr build`, and start it in an emulator or on a computer",
            link::bare::NONE_X64
        );
        return ExitCode::from(2);
    }
    let mut streams = Streams {
        out: std::io::BufWriter::new(std::io::stdout()),
    };
    let mut m = Machine::new(&db, Some(&sources), &mut streams);
    m.contracts = mode;
    m.sys_check = sys_check;
    m.real = true;
    m.started = Started {
        program: name.clone(),
        args: given_args(args),
    };
    m.clock = Clock::Real(std::time::Instant::now());
    // Only a compiled program has addresses that can be checked.
    let compiled = match sys_check {
        true => Some(link::lir_of(&mut m, &main)),
        false => link::lir_if_needed(&mut m, &main),
    };
    if let Some(lir) = compiled {
        return match lir {
            Ok(lir) => crate::native::run_now(&mut m, lir, path, &name, given_args(args)),
            Err(e) => {
                crate::native::explain(&db, &sources, &m, e);
                ExitCode::FAILURE
            }
        };
    }
    let ending = m.main(&main);
    let code = match ending {
        Ending::Value(_) => 0,
        Ending::Panic(p) => {
            let text = panic_text(&m, &p);
            _ = m.output.err(text.as_bytes());
            101
        }
        Ending::Fault(f) => {
            let (text, code) = fault_text(&m, f);
            _ = m.output.err(text.as_bytes());
            code
        }
        Ending::Error(text) => {
            _ = m.output.err(text.as_bytes());
            1
        }
    };
    _ = streams.out.flush();
    ExitCode::from(code)
}

#[cfg(test)]
mod tests {
    use super::color_level;

    #[test]
    fn color_levels() {
        let level = |tty, vars: &[(&str, &str)]| {
            let var = |name: &str| {
                let found = vars.iter().find(|v| v.0 == name);
                found.map(|v| v.1.to_string())
            };
            color_level(tty, &var)
        };
        let xterm = ("TERM", "xterm-256color");
        assert_eq!(level(true, &[("TERM", "xterm")]), 1);
        assert_eq!(level(true, &[xterm]), 2);
        assert_eq!(level(true, &[xterm, ("COLORTERM", "truecolor")]), 3);
        assert_eq!(level(true, &[("TERM", "dumb")]), 0);
        assert_eq!(level(true, &[xterm, ("NO_COLOR", "")]), 0);
        assert_eq!(level(false, &[xterm]), 0);
        assert_eq!(level(false, &[xterm, ("CLICOLOR_FORCE", "1")]), 2);
        assert_eq!(level(false, &[xterm, ("CLICOLOR_FORCE", "0")]), 0);
        let both = [("NO_COLOR", "1"), ("CLICOLOR_FORCE", "1")];
        assert_eq!(level(true, &both), 0);
    }
}
