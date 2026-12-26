//! `tsootr-bench io`: what a request to a server and a call for a file cost in
//! compiled programs. The speed of a program changes from run to run, so the
//! compilers take turns, and the CPU time of the program is what counts.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const SERVER: &str = include_str!("../io/server.tsr");
const FILES: &str = include_str!("../io/files.tsr");
const ROUNDS: usize = 3;

/// What one run gave, for each request or call.
struct Cost {
    per_second: f64,
    user: f64,
    system: f64,
    /// The middle, and what one in a hundred takes longer than.
    waits: Option<[Duration; 2]>,
}

/// A way to run a program: with the compiler that built it, and the value of
/// `TSOOTR_IO`.
struct Way {
    name: String,
    server: std::path::PathBuf,
    files: std::path::PathBuf,
    io: Option<&'static str>,
}

/// Measures the programs of each compiler in `compilers`, and with `both` over
/// `epoll` and `io_uring`.
/// Only the programs whose name has `only` in it.
pub fn run(dir: &Path, compilers: &[&String], both: bool, only: &str) -> Result<(), String> {
    let say = |e: std::io::Error| format!("{}: {e}", dir.display());
    std::fs::create_dir_all(dir.join("files")).map_err(say)?;
    let mut ways = Vec::new();
    for (n, c) in compilers.iter().enumerate() {
        let at = dir.join(n.to_string());
        std::fs::create_dir_all(&at).map_err(say)?;
        for (name, text) in [("server", SERVER), ("files", FILES)] {
            std::fs::write(at.join(format!("{name}.tsr")), text).map_err(say)?;
            let mut build = Command::new(c);
            let build = build.args(["build", &format!("{name}.tsr")]);
            let out = build.current_dir(&at).output().map_err(say)?;
            if !out.status.success() {
                return Err(String::from_utf8_lossy(&out.stderr).into_owned());
            }
        }
        let kinds: &[Option<&str>] = match both {
            true => &[Some("epoll"), Some("uring")],
            false => &[None],
        };
        for io in kinds {
            ways.push(Way {
                name: format!("{n} {}", io.unwrap_or("")),
                server: at.join("target/debug/server"),
                files: at.join("target/debug/files"),
                io: *io,
            });
        }
    }
    println!("CPU time for each request or call; the middle one of {ROUNDS} runs");
    for (path, workers, idle) in [("/", 1, 0), ("/", 6, 0), ("/big", 1, 0), ("/", 1, 5000)] {
        let what = match idle {
            0 => format!("GET {path}"),
            n => format!("GET {path}, {n} idle"),
        };
        if !what.contains(only) {
            continue;
        }
        table(&what, workers, &ways, |w| serve(w, path, workers, idle))?;
    }
    // The last one has its files in memory: a disk hides what the calls cost.
    let memory = std::env::temp_dir().join(format!("tsootr-bench-{}", std::process::id()));
    std::fs::create_dir_all(&memory).map_err(say)?;
    for i in 0..300 {
        for d in [&dir.join("files"), &memory] {
            std::fs::write(d.join(i.to_string()), vec![b'x'; 4096]).map_err(say)?;
        }
    }
    for (case, workers, count) in [
        ("read", 1, 40_000),
        ("read", 6, 40_000),
        ("stat", 1, 40_000),
        ("stat", 6, 40_000),
        ("cold", 6, 300),
        ("write", 1, 20_000),
        ("write", 6, 20_000),
    ] {
        if !"files".contains(only) {
            continue;
        }
        let at = if case == "write" {
            memory.clone()
        } else {
            dir.join("files")
        };
        table(&format!("file: {case}"), workers, &ways, |w| {
            files(w, &at, case, workers, count)
        })?;
    }
    std::fs::remove_dir_all(&memory).map_err(say)?;
    Ok(())
}

/// Runs each way in turn, and prints the middle results.
fn table(
    what: &str,
    workers: usize,
    ways: &[Way],
    run: impl Fn(&Way) -> std::io::Result<Cost>,
) -> Result<(), String> {
    let mut all: Vec<Vec<Cost>> = ways.iter().map(|_| Vec::new()).collect();
    for _ in 0..ROUNDS {
        for (w, all) in ways.iter().zip(&mut all) {
            all.push(run(w).map_err(|e| format!("{what}: {e}"))?);
        }
    }
    for (w, costs) in ways.iter().zip(&mut all) {
        costs.sort_by(|a, b| (a.user + a.system).total_cmp(&(b.user + b.system)));
        let c = &costs[ROUNDS / 2];
        let waits = c.waits.map_or(String::new(), |[a, b]| {
            format!("  p50 {:.2} ms, p99 {:.2} ms", ms(a), ms(b))
        });
        println!(
            "{what:<20} {workers} workers  {:<8} {:>6.1} us (system {:>5.1})  {:>7.0}/s{waits}",
            w.name,
            c.user + c.system,
            c.system,
            c.per_second,
        );
    }
    Ok(())
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// A program that is stopped at the end, whatever happens.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Running {
    fn start(c: &mut Command, w: &Way, workers: usize) -> std::io::Result<Running> {
        c.env("TSOOTR_WORKERS", workers.to_string());
        if let Some(io) = w.io {
            c.env("TSOOTR_IO", io);
        }
        let c = c.stdin(Stdio::piped()).stdout(Stdio::piped());
        Ok(Running(c.spawn()?))
    }

    fn line(&mut self) -> std::io::Result<String> {
        let mut line = String::new();
        BufReader::new(self.0.stdout.as_mut().unwrap()).read_line(&mut line)?;
        Ok(line.trim().to_string())
    }

    /// The seconds that it has used so far, itself and in the system. The sum
    /// is exact, and the part of the system has steps of 10 ms.
    fn cpu(&self) -> std::io::Result<[f64; 2]> {
        let dir = format!("/proc/{}", self.0.id());
        let mut all = 0.0;
        for t in std::fs::read_dir(format!("{dir}/task"))? {
            let text = std::fs::read_to_string(t?.path().join("schedstat")).unwrap_or_default();
            let nanos = text.split_whitespace().next().and_then(|n| n.parse().ok());
            all += nanos.unwrap_or(0.0) / 1e9;
        }
        let text = std::fs::read_to_string(format!("{dir}/stat"))?;
        // The name of the program is in brackets, and can have spaces.
        let rest = text.rsplit(')').next().unwrap_or("");
        let ticks = rest.split_whitespace().nth(12);
        let system = ticks.and_then(|t| t.parse::<f64>().ok()).unwrap_or(0.0) / 100.0;
        Ok([(all - system).max(0.0), system])
    }
}

/// Sends requests over 64 connections for a while.
fn serve(w: &Way, path: &str, workers: usize, idle: usize) -> std::io::Result<Cost> {
    let mut p = Running::start(&mut Command::new(&w.server), w, workers)?;
    let addr = p.line()?;
    let silent: Vec<_> = (0..idle).map(|_| TcpStream::connect(&addr)).collect();
    let _silent = silent.into_iter().collect::<std::io::Result<Vec<_>>>()?;
    let request = format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n");
    let (counts, over) = (AtomicBool::new(false), AtomicBool::new(false));
    std::thread::scope(|s| {
        let clients: Vec<_> = (0..4)
            .map(|_| s.spawn(|| client(&addr, &request, &counts, &over)))
            .collect();
        // Not the start.
        std::thread::sleep(Duration::from_millis(200));
        counts.store(true, Ordering::Relaxed);
        let (before, start) = (p.cpu()?, Instant::now());
        std::thread::sleep(Duration::from_millis(700));
        counts.store(false, Ordering::Relaxed);
        let (after, time) = (p.cpu()?, start.elapsed());
        over.store(true, Ordering::Relaxed);
        let mut waits = Vec::new();
        for c in clients {
            waits.extend(c.join().unwrap()?);
        }
        waits.sort();
        let n = waits.len().max(1) as f64;
        let place = |part: f64| waits.get((n * part) as usize).copied().unwrap_or_default();
        Ok(Cost {
            per_second: n / time.as_secs_f64(),
            user: (after[0] - before[0]) * 1e6 / n,
            system: (after[1] - before[1]) * 1e6 / n,
            waits: Some([place(0.5), place(0.99)]),
        })
    })
}

/// Sends one request on each of 16 connections, and then reads the answers.
/// Gives the time that each one took while they counted.
fn client(
    addr: &str,
    request: &str,
    counts: &AtomicBool,
    over: &AtomicBool,
) -> std::io::Result<Vec<Duration>> {
    let mut conns = Vec::new();
    for _ in 0..16 {
        let c = TcpStream::connect(addr)?;
        c.set_nodelay(true)?;
        c.set_read_timeout(Some(Duration::from_secs(10)))?;
        conns.push((c, Instant::now()));
    }
    let (mut waits, mut buf) = (Vec::new(), vec![0; 1 << 17]);
    while !over.load(Ordering::Relaxed) {
        for (c, start) in &mut conns {
            *start = Instant::now();
            c.write_all(request.as_bytes())?;
        }
        for (c, start) in &mut conns {
            let (mut len, mut whole) = (0, usize::MAX);
            while len < whole {
                let n = c.read(&mut buf[len..])?;
                if n == 0 {
                    return Err(std::io::ErrorKind::UnexpectedEof.into());
                }
                len += n;
                if whole == usize::MAX {
                    whole = length(&buf[..len]).unwrap_or(whole);
                }
            }
            if counts.load(Ordering::Relaxed) {
                waits.push(start.elapsed());
            }
        }
    }
    Ok(waits)
}

/// How long the answer is that starts here, when its head is complete.
fn length(answer: &[u8]) -> Option<usize> {
    let head = answer.windows(4).position(|w| w == b"\r\n\r\n")? + 4;
    let text = std::str::from_utf8(&answer[..head]).ok()?;
    let line = text
        .lines()
        .find_map(|l| l.strip_prefix("Content-Length: "))?;
    Some(head + line.parse::<usize>().ok()?)
}

/// Makes `count` calls for files in 16 tasks.
fn files(w: &Way, dir: &Path, case: &str, workers: usize, count: usize) -> std::io::Result<Cost> {
    if case == "cold" {
        // `dd` tells the system to forget what it has in memory of the files.
        let forget = "for i in $(seq 0 299); do dd of=$i oflag=nocache conv=notrunc,fdatasync \
                      count=0 2>/dev/null; done";
        Command::new("sh")
            .args(["-c", forget])
            .current_dir(dir)
            .status()?;
    }
    let mut c = Command::new(std::fs::canonicalize(&w.files)?);
    let c = c.args([case, "16", &count.to_string()]).current_dir(dir);
    let mut p = Running::start(c, w, workers)?;
    let nanos: f64 = p.line()?.parse().map_err(std::io::Error::other)?;
    let [user, system] = p.cpu()?;
    let n = count as f64;
    Ok(Cost {
        per_second: n * 1e9 / nanos,
        user: user * 1e6 / n,
        system: system * 1e6 / n,
        waits: None,
    })
}
