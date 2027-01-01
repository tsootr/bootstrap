//! What the implementations of the standard capabilities ask of the system.

use super::Run;
use crate::run::{Fault, Machine, Stop};
use crate::value::Value;
use std::fs;
use std::io::{Error, ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::time::{SystemTime, UNIX_EPOCH};

/// The `IoError` of `std/io` for an error of the system.
fn io_error(e: &Error) -> Value {
    match e.kind() {
        ErrorKind::UnexpectedEof => Value::Enum(0, Vec::new()),
        ErrorKind::ConnectionReset => Value::Enum(1, Vec::new()),
        ErrorKind::BrokenPipe => Value::Enum(2, Vec::new()),
        _ => Value::Enum(3, vec![Value::str(detail(e))]),
    }
}

/// `Is a directory (os error 21)` as `is a directory`.
fn detail(e: &Error) -> String {
    let text = e.to_string();
    let text = text.split(" (os error").next().unwrap_or_default();
    let mut cs = text.chars();
    let first = cs.next().map(|c| c.to_ascii_lowercase());
    first.into_iter().chain(cs).collect()
}

fn done(r: Result<(), Error>) -> Value {
    Value::result(r.map(|()| Value::Unit).map_err(|e| io_error(&e)))
}

/// The `FsError` of `std/fs` for an error about `path`, which is a `Path`.
fn fs_error(path: &Value, e: &Error) -> Value {
    let (kind, more) = match e.kind() {
        ErrorKind::NotFound => (0, None),
        ErrorKind::PermissionDenied => (1, None),
        ErrorKind::AlreadyExists => (2, None),
        ErrorKind::IsADirectory => (3, None),
        ErrorKind::DirectoryNotEmpty => (4, None),
        _ => (5, Some(Value::str(detail(e)))),
    };
    let fields = [path.clone()].into_iter().chain(more);
    Value::Enum(kind, fields.collect())
}

/// What is done with a path, as the `Result` that a call gives.
fn on_path(
    m: &mut Machine<'_>,
    path: &Value,
    f: impl FnOnce(&mut Machine<'_>, &str) -> Result<Value, Error>,
) -> Result<Value, Stop> {
    m.suspension_point()?;
    let path = m.follow(path)?.clone();
    let text = m
        .many(&path)?
        .first()
        .map(|t| m.text(t).map(str::to_string));
    let text = text.transpose()?.unwrap_or_default();
    // The empty path is the current directory, as `Path` joins it.
    let text = if text.is_empty() { "." } else { &text };
    let out = f(m, text);
    Ok(Value::result(out.map_err(|e| fs_error(&path, &e))))
}

fn time(t: SystemTime) -> Value {
    let nanos = match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i128,
        Err(e) => -(e.duration().as_nanos() as i128),
    };
    Value::Many(vec![Value::Int(nanos)])
}

/// The number of a `FileKind`.
fn kind(t: fs::FileType) -> Value {
    let n = match t {
        t if t.is_dir() => 1,
        t if t.is_symlink() => 2,
        _ => 0,
    };
    Value::Enum(n, Vec::new())
}

fn metadata(d: &fs::Metadata) -> Result<Value, Error> {
    // What a system stores for a directory says nothing about it.
    let size = if d.is_dir() { 0 } else { d.len() };
    Ok(Value::Many(vec![
        Value::Int(size as i128),
        kind(d.file_type()),
        time(d.modified()?),
        Value::option(d.created().ok().map(time)),
        Value::Bool(d.permissions().readonly()),
        Value::Bool(!d.is_dir() && d.permissions().mode() & 0o111 != 0),
    ]))
}

fn open(m: &mut Machine<'_>, path: &str, how: [bool; 6]) -> Result<Value, Error> {
    let [read, write, append, create, create_new, truncate] = how;
    let mut options = fs::OpenOptions::new();
    options.read(read).write(write).append(append);
    options.create(create).create_new(create_new);
    let file = options.truncate(truncate).open(path)?;
    if file.metadata()?.is_dir() {
        return Err(ErrorKind::IsADirectory.into());
    }
    let free = m.open_files.iter().position(Option::is_none);
    let n = free.unwrap_or(m.open_files.len());
    if free.is_none() {
        m.open_files.push(None);
    }
    m.open_files[n] = Some(file);
    Ok(Value::Int(n as i128))
}

/// The open file and the path of a `SystemFile`.
fn opened<'m>(m: &'m mut Machine<'_>, v: &Value) -> Result<(&'m mut fs::File, Value), Stop> {
    m.suspension_point()?;
    let fields = m.many(v)?;
    let (n, path) = (m.int(&fields[0])? as usize, fields[1].clone());
    match m.open_files.get_mut(n) {
        Some(Some(f)) => Ok((f, path)),
        _ => crate::run::panic("the file is closed"),
    }
}

fn start_dir() -> Value {
    let dir = std::env::current_dir();
    Value::str(dir.map_or(".".into(), |d| d.to_string_lossy().into_owned()))
}

/// The cores that the process may use. `available_parallelism` also counts a
/// limit of its CPU time, which `std/os` doesn't.
fn cpus() -> i64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let allowed = status.lines().find_map(|l| l.strip_prefix("Cpus_allowed:"));
    let bits = |l: &str| {
        l.chars()
            .filter_map(|c| c.to_digit(16))
            .map(u32::count_ones)
            .sum::<u32>()
    };
    allowed.map_or(0, bits).max(1).into()
}

pub const TABLE: &[(&str, Run)] = &[
    ("Env for SystemEnv.hostname", |_, _, _| {
        let name = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
        Ok(Value::str(name.trim_end_matches('\n')))
    }),
    ("Process for SystemProcess.pid", |_, _, _| {
        Ok(Value::Int(std::process::id().into()))
    }),
    ("Process for SystemProcess.cpus", |_, _, _| {
        Ok(Value::Int(cpus().into()))
    }),
    ("Env for SystemEnv.var", |m, _, a| {
        let name = m.text(&a[1])?;
        // The system has no variable with such a name, and panics.
        let wrong = name.is_empty() || name.contains(['=', '\0']);
        let value = (!wrong).then(|| std::env::var(name).ok()).flatten();
        Ok(Value::option(value.map(Value::str)))
    }),
    ("SystemEnv.all_vars", |_, _, _| {
        let all = std::env::vars_os();
        let all = all.filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)));
        let all = all.map(|(k, v)| Value::Many(vec![Value::str(k), Value::str(v)]));
        Ok(Value::Many(all.collect()))
    }),
    ("Env for SystemEnv.args", |m, _, _| Ok(m.args_list())),
    ("Env for SystemEnv.program", |m, _, _| {
        Ok(Value::str(&*m.started.program))
    }),
    ("SystemEnv.start_dir", |_, _, _| Ok(start_dir())),
    ("SystemFs.start_dir", |_, _, _| Ok(start_dir())),
    ("SystemFs.temp_root", |_, _, _| {
        Ok(Value::str(std::env::var("TMPDIR").unwrap_or_default()))
    }),
    ("Process for SystemProcess.exit", |m, _, a| {
        // The system keeps the lowest eight bits.
        let code = m.int(&a[1])? as u8;
        Err(Stop::Fault(Fault::Exit(code)))
    }),
    // The interpreter doesn't hear signals: they end it.
    ("SystemProcess.await_any", |m, _, _| {
        m.suspension_point()?;
        Err(m.await_socket())
    }),
    ("Stdio for SystemStdio.read", |m, _, a| {
        m.suspension_point()?;
        let max = m.int(&a[1])?.clamp(0, 1 << 24) as usize;
        let read = m.output.read(max);
        Ok(Value::result(match read {
            Ok(b) => Ok(Value::Bytes(b.into())),
            Err(e) => Err(io_error(&e)),
        }))
    }),
    ("Stdio for SystemStdio.write", |m, _, a| {
        m.suspension_point()?;
        let data = m.bytes(&a[1])?.clone();
        Ok(done(m.output.out(&data)))
    }),
    ("Stdio for SystemStdio.write_err", |m, _, a| {
        m.suspension_point()?;
        let data = m.bytes(&a[1])?.clone();
        Ok(done(m.output.err(&data)))
    }),
    ("SystemStdio.is_tty", |m, _, a| {
        let stream = m.int(&a[0])?;
        Ok(Value::Bool(m.output.is_terminal(stream)))
    }),
    ("SystemStdio.tty_size", |m, _, _| {
        let (columns, rows) = m.output.terminal_size();
        let both = [columns, rows].map(|n| Value::Int(n.into()));
        Ok(Value::Many(both.to_vec()))
    }),
    ("SystemStdio.color_level", |m, _, a| {
        let stream = m.int(&a[0])?;
        Ok(Value::Int(m.output.colors(stream).into()))
    }),
    ("SystemFs.open_file", |m, _, a| {
        let mut how = [false; 6];
        for (flag, v) in how.iter_mut().zip(m.many(&a[2])?) {
            *flag = matches!(v, Value::Bool(true));
        }
        on_path(m, &a[1], |m, p| open(m, p, how))
    }),
    ("Fs for SystemFs.metadata", |m, _, a| {
        on_path(m, &a[1], |_, p| metadata(&fs::metadata(p)?))
    }),
    ("Fs for SystemFs.read_dir", |m, _, a| {
        let dir = m.follow(&a[1])?.clone();
        let dir = m.text(&m.many(&dir)?[0])?.to_string();
        on_path(m, &a[1], |_, p| {
            let mut found = Vec::new();
            for e in fs::read_dir(p)? {
                let e = e?;
                let name = e.file_name().into_string();
                let name = name
                    .map_err(|n| Error::other(format!("{:?} isn't UTF-8", n.to_string_lossy())))?;
                found.push((name, kind(e.file_type()?)));
            }
            found.sort_by(|a, b| a.0.cmp(&b.0));
            let entries = found.into_iter().map(|(name, kind)| {
                let sep = if dir.is_empty() || dir.ends_with('/') {
                    ""
                } else {
                    "/"
                };
                let path = Value::Many(vec![Value::str(format!("{dir}{sep}{name}"))]);
                Value::Many(vec![path, kind])
            });
            Ok(Value::Many(entries.collect()))
        })
    }),
    ("Fs for SystemFs.rename", |m, _, a| {
        let to = m.follow(&a[2])?.clone();
        let to = m.text(&m.many(&to)?[0])?.to_string();
        // The error is about `to` when there is something to move.
        let from = m.follow(&a[1])?.clone();
        let old = m.text(&m.many(&from)?[0])?.to_string();
        let about = if fs::symlink_metadata(&old).is_ok() {
            2
        } else {
            1
        };
        on_path(m, &a[about], |_, _| {
            fs::rename(old, to).map(|()| Value::Unit)
        })
    }),
    ("Fs for SystemFs.remove", |m, _, a| {
        on_path(m, &a[1], |_, p| {
            match fs::symlink_metadata(p)?.is_dir() {
                true => fs::remove_dir(p)?,
                false => fs::remove_file(p)?,
            }
            Ok(Value::Unit)
        })
    }),
    ("Fs for SystemFs.set_executable", |m, _, a| {
        let on = matches!(a[2], Value::Bool(true));
        on_path(m, &a[1], |_, p| {
            let found = fs::metadata(p)?;
            if found.is_dir() {
                return Err(ErrorKind::IsADirectory.into());
            }
            let mode = found.permissions().mode() & 0o7777;
            // For everybody who may read it, or for nobody.
            let mode = if on {
                mode | (mode & 0o444) >> 2
            } else {
                mode & !0o111
            };
            fs::set_permissions(p, fs::Permissions::from_mode(mode))?;
            Ok(Value::Unit)
        })
    }),
    ("Fs for SystemFs.create_dir", |m, _, a| {
        on_path(m, &a[1], |_, p| fs::create_dir(p).map(|()| Value::Unit))
    }),
    ("SystemFs.create_private_dir", |m, _, a| {
        on_path(m, &a[1], |_, p| {
            let made = fs::DirBuilder::new().mode(0o700).create(p);
            made.map(|()| Value::Unit)
        })
    }),
    ("Fs for SystemFs.create_link", |m, _, a| {
        let target = m.follow(&a[1])?.clone();
        let target = m.text(&m.many(&target)?[0])?.to_string();
        on_path(m, &a[2], |_, p| {
            std::os::unix::fs::symlink(target, p).map(|()| Value::Unit)
        })
    }),
    ("Fs for SystemFs.read_link", |m, _, a| {
        on_path(m, &a[1], |_, p| {
            let target = fs::read_link(p).map_err(|e| match e.kind() {
                ErrorKind::InvalidInput => Error::other("not a link"),
                _ => e,
            })?;
            let text = target.into_os_string().into_string();
            let text =
                text.map_err(|t| Error::other(format!("{:?} isn't UTF-8", t.to_string_lossy())))?;
            // As `Path.new` writes it.
            let parts: Vec<&str> = text.split('/').filter(|p| !p.is_empty()).collect();
            let root = if text.starts_with('/') { "/" } else { "" };
            let text = format!("{root}{}", parts.join("/"));
            Ok(Value::Many(vec![Value::str(text)]))
        })
    }),
    ("Fs for SystemFs.link_metadata", |m, _, a| {
        on_path(m, &a[1], |_, p| metadata(&fs::symlink_metadata(p)?))
    }),
    ("SystemFile.move_to", |m, _, a| {
        let (n, from) = (m.int(&a[1])? as i64, m.int(&a[2])?);
        let moved = match (from, u64::try_from(n)) {
            (0, Ok(n)) => opened(m, &a[0])?.0.seek(SeekFrom::Start(n)),
            (0, Err(_)) => Err(Error::from_raw_os_error(22)),
            (1, _) => opened(m, &a[0])?.0.seek(SeekFrom::Current(n)),
            _ => opened(m, &a[0])?.0.seek(SeekFrom::End(n)),
        };
        Ok(Value::result(match moved {
            Ok(at) => Ok(Value::Int(at.into())),
            Err(e) => Err(io_error(&e)),
        }))
    }),
    ("FileHandle for SystemFile.set_len", |m, _, a| {
        let n = u64::try_from(m.int(&a[1])?);
        let (file, path) = opened(m, &a[0])?;
        let out = match n {
            Ok(n) => file.set_len(n).map(|()| Value::Unit),
            Err(_) => Err(Error::from_raw_os_error(22)),
        };
        Ok(Value::result(out.map_err(|e| fs_error(&path, &e))))
    }),
    ("FileHandle for SystemFile.read", |m, _, a| {
        let max = m.int(&a[1])?.clamp(0, 1 << 24) as usize;
        let mut data = vec![0; max];
        let read = opened(m, &a[0])?.0.read(&mut data);
        Ok(Value::result(match read {
            Ok(n) => {
                data.truncate(n);
                Ok(Value::Bytes(data.into()))
            }
            Err(e) => Err(io_error(&e)),
        }))
    }),
    ("FileHandle for SystemFile.write", |m, _, a| {
        let data = m.bytes(&a[1])?.clone();
        Ok(done(opened(m, &a[0])?.0.write_all(&data)))
    }),
    ("FileHandle for SystemFile.sync", |m, _, a| {
        let (file, path) = opened(m, &a[0])?;
        let out = file.sync_all().map(|()| Value::Unit);
        Ok(Value::result(out.map_err(|e| fs_error(&path, &e))))
    }),
    ("FileHandle for SystemFile.metadata", |m, _, a| {
        let (file, path) = opened(m, &a[0])?;
        let out = file.metadata().and_then(|d| metadata(&d));
        Ok(Value::result(out.map_err(|e| fs_error(&path, &e))))
    }),
    ("SystemFile.close", |m, _, a| {
        let n = m.int(&m.many(&a[0])?[0])? as usize;
        m.open_files[n] = None;
        Ok(Value::Unit)
    }),
];
