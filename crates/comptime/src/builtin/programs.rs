//! Other programs (`std/process/system.tsr`). As with sockets, none of these calls
//! waits: a task that would have to tries again when others had their turn.

use super::Run;
use super::network::{failed, outcome};
use crate::run::{Machine, Stop};
use crate::value::Value;
use std::fs::File;
use std::io::{Error, ErrorKind, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, Stdio};

/// This side of a pipe, which never waits.
fn quiet(end: impl Into<OwnedFd>) -> Result<File, Error> {
    // Only sockets have a function for this, but it works for every file.
    let end = UnixStream::from(end.into());
    end.set_nonblocking(true)?;
    Ok(File::from(OwnedFd::from(end)))
}

/// Keeps `x` in the first free place of `all`. The numbers start with 1.
fn keep<T>(all: &mut Vec<Option<T>>, x: T) -> Value {
    let free = all.iter().position(Option::is_none);
    let n = free.unwrap_or(all.len());
    if free.is_none() {
        all.push(None);
    }
    all[n] = Some(x);
    Value::Int(n as i128 + 1)
}

/// The place of what a `SystemPipe` or a `SystemChild` names.
fn place(m: &Machine<'_>, v: &Value) -> Result<usize, Stop> {
    let v = m.follow(v)?.clone();
    Ok(m.int(&m.many(&v)?[0])? as usize - 1)
}

fn pipe<'m>(m: &'m mut Machine<'_>, v: &Value) -> Result<&'m mut File, Stop> {
    let n = place(m, v)?;
    match m.pipes.get_mut(n) {
        Some(Some(p)) => Ok(p),
        _ => crate::run::panic("the pipe is closed"),
    }
}

fn child<'m>(m: &'m mut Machine<'_>, v: &Value) -> Result<&'m mut Child, Stop> {
    let n = place(m, v)?;
    match m.children.get_mut(n) {
        Some(Some(c)) => Ok(c),
        _ => crate::run::panic("the program was given up"),
    }
}

/// The code of a program, if it has ended: 128 and the number of the signal when
/// one ended it.
fn code_of(m: &mut Machine<'_>, v: &Value) -> Result<Option<i128>, Stop> {
    match child(m, v)?.try_wait() {
        Ok(s) => Ok(s.map(|s| {
            let code = s.code().or(s.signal().map(|n| 128 + n));
            code.unwrap_or(255).into()
        })),
        Err(e) if e.kind() == ErrorKind::Interrupted => Ok(None),
        Err(e) => crate::run::panic(format!("the end of a program: {e}")),
    }
}

/// The program at `path`, as a `Command` of `std/process` says.
fn command(m: &Machine<'_>, path: &Value, c: &Value) -> Result<Command, Stop> {
    let c = m.follow(c)?.clone();
    let fields = m.many(&c)?.to_vec();
    let mut out = Command::new(m.text(path)?);
    out.arg0(m.text(&fields[0])?);
    for a in m.many(&fields[1])? {
        out.arg(m.text(a)?);
    }
    if matches!(fields[3], Value::Bool(true)) {
        out.env_clear();
    }
    for v in m.many(&fields[2])? {
        let both = m.many(v)?;
        out.env(m.text(&both[0])?, m.text(&both[1])?);
    }
    if let Value::Enum(0, dir) = &fields[4] {
        out.current_dir(m.text(&m.many(&dir[0])?[0])?);
    }
    Ok(out)
}

fn start(m: &mut Machine<'_>, mut c: Command) -> Result<Value, Error> {
    let mut child = c.spawn()?;
    let (input, out, err) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let ends = [
        input.map(quiet).transpose()?,
        out.map(quiet).transpose()?,
        err.map(quiet).transpose()?,
    ];
    let mut all = vec![keep(&mut m.children, child)];
    for end in ends {
        all.push(end.map_or(Value::Int(0), |e| keep(&mut m.pipes, e)));
    }
    Ok(Value::Many(all))
}

pub const TABLE: &[(&str, Run)] = &[
    ("SystemPrograms.launch", |m, _, a| {
        m.suspension_point()?;
        let mut c = command(m, &a[0], &a[1])?;
        let Value::Enum(streams, _) = m.follow(&a[2])?.clone() else {
            return crate::run::panic("no `Streams`");
        };
        let to = |shared| {
            if shared {
                Stdio::inherit()
            } else {
                Stdio::piped()
            }
        };
        c.stdin(to(streams == 1));
        c.stdout(to(streams != 0)).stderr(to(streams != 0));
        // What this program wrote comes first.
        m.output.flush();
        let r = start(m, c);
        Ok(Value::result(r.map_err(|e| failed(&e))))
    }),
    ("SystemPipe.receive", |m, _, a| {
        m.suspension_point()?;
        let max = m.int(&a[1])?.clamp(0, 1 << 24) as usize;
        let mut data = vec![0; max];
        let read = pipe(m, &a[0])?.read(&mut data).map(|n| {
            data.truncate(n);
            Value::Bytes(data.into())
        });
        outcome(m, read)
    }),
    ("SystemPipe.send", |m, _, a| {
        m.suspension_point()?;
        let data = m.bytes(&a[1])?.clone();
        let sent = pipe(m, &a[0])?.write(&data);
        outcome(m, sent.map(|n| Value::Int(n as i128)))
    }),
    ("SystemPipe.close", |m, _, a| {
        let n = place(m, &a[0])?;
        m.pipes[n] = None;
        Ok(Value::Unit)
    }),
    ("SystemChild.await_end", |m, _, a| {
        m.suspension_point()?;
        match code_of(m, &a[0])? {
            None => Err(m.await_socket()),
            Some(code) => {
                m.heard();
                Ok(Value::Int(code))
            }
        }
    }),
    ("SystemChild.ended", |m, _, a| {
        let code = code_of(m, &a[0])?;
        Ok(Value::option(code.map(Value::Int)))
    }),
    ("SystemChild.tell", |m, _, a| {
        let signal = m.int(&a[1])?;
        let id = child(m, &a[0])?.id();
        // Every shell can send a signal, and Rust has no function for it. It
        // fails when the program has ended already.
        let _ = Command::new("sh")
            .args(["-c", &format!("kill -{signal} {id}")])
            .stderr(Stdio::null())
            .status();
        Ok(Value::Unit)
    }),
    ("SystemChild.close", |m, _, a| {
        let n = place(m, &a[0])?;
        m.children[n] = None;
        Ok(Value::Unit)
    }),
];
