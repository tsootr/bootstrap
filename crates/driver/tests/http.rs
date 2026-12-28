//! The server of `std/http` and clients that send it anything.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

mod program;
use program::Program;

/// What a client sends, after a name for the snapshot. A `~` is a short
/// pause, `~^` waits for the first answer, and `$` at the end closes the
/// sending side.
const CASES: &[(&str, &str)] = &[
    (
        "get",
        "GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    ),
    ("old", "GET / HTTP/1.0\r\n\r\n"),
    (
        "old, stays",
        "GET / HTTP/1.0\r\nConnection: Keep-Alive\r\n\r\nGET / HTTP/1.0\r\n\r\n",
    ),
    (
        "in pieces",
        "GE~T / HTT~P/1.1\r~\nHost: x\r\nConnection: close\r\n~\r\n",
    ),
    (
        "one after the other",
        "GET /items/1 HTTP/1.1\r\nHost: x\r\n\r\n\r\nPOST /upload HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\n\r\nhelloHEAD / HTTP/1.1\r\nHost: x\r\n\r\nGET /items/2 HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    ),
    (
        "a body that nobody reads",
        "POST /ignores HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\n\r\nhe~lloGET /items/2 HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    ),
    (
        "a large body that nobody reads",
        "POST /ignores HTTP/1.1\r\nHost: x\r\nContent-Length: 500000\r\n\r\nhello",
    ),
    (
        "chunks",
        "POST /upload HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: Chunked\r\n\r\n5\r\nhello\r\n~A;x=\"y\"\r\n01234~56789\r\n0\r\nMore: x\r\n\r\nGET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    ),
    (
        "chunks as a stream",
        "POST /count HTTP/1.1\r\nHost: x\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n",
    ),
    (
        "a chunk without a size",
        "POST /upload HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\nx\r\nhello\r\n0\r\n\r\n",
    ),
    (
        "a chunk with a sign",
        "POST /upload HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n+5\r\nhello\r\n0\r\n\r\n",
    ),
    (
        "a chunk that is too long",
        "POST /upload HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nhello\r\n0\r\n\r\n",
    ),
    (
        "chunks that are too much",
        "POST /upload HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\nfffffff\r\nhello",
    ),
    (
        "half a body",
        "POST /upload HTTP/1.1\r\nHost: x\r\nContent-Length: 10\r\n\r\nhello$",
    ),
    ("no host", "GET / HTTP/1.1\r\n\r\n"),
    ("two hosts", "GET / HTTP/1.1\r\nHost: x\r\nHost: x\r\n\r\n"),
    ("a wrong host", "GET / HTTP/1.1\r\nHost: x/y\r\n\r\n"),
    (
        "a space before the colon",
        "GET / HTTP/1.1\r\nHost : x\r\n\r\n",
    ),
    (
        "a header in two lines",
        "GET / HTTP/1.1\r\nHost: x\r\nA: b\r\n c\r\n\r\n",
    ),
    (
        "a header without a colon",
        "GET / HTTP/1.1\r\nHost: x\r\nhello\r\n\r\n",
    ),
    (
        "a line feed alone",
        "GET / HTTP/1.1\r\nHost: x\nA: b\r\n\r\n",
    ),
    ("a zero", "GET / HTTP/1.1\r\nHost: x\r\nA: \0\r\n\r\n"),
    (
        "two lengths",
        "POST /upload HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\nhello",
    ),
    (
        "one length twice",
        "POST /upload HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: 5, 5\r\n\r\nhello",
    ),
    (
        "a length with a sign",
        "POST /upload HTTP/1.1\r\nHost: x\r\nContent-Length: +5\r\n\r\nhello",
    ),
    (
        "a length and chunks",
        "POST /upload HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\nGET / HTTP/1.1\r\nHost: x\r\n\r\n",
    ),
    (
        "another coding",
        "POST /upload HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: gzip, chunked\r\n\r\n0\r\n\r\n",
    ),
    (
        "old chunks",
        "POST /upload HTTP/1.0\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
    ),
    ("a new version", "GET / HTTP/2.0\r\nHost: x\r\n\r\n"),
    ("a wrong version", "GET / HTTX/1.1\r\nHost: x\r\n\r\n"),
    ("another method", "BREW / HTTP/1.1\r\nHost: x\r\n\r\n"),
    ("two spaces", "GET  / HTTP/1.1\r\nHost: x\r\n\r\n"),
    ("a wrong path", "GET items HTTP/1.1\r\nHost: x\r\n\r\n"),
    ("a wrong code", "GET /items/%zz HTTP/1.1\r\nHost: x\r\n\r\n"),
    (
        "a whole address",
        "GET http://x/items/a%20b?c HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    ),
    (
        "not allowed",
        "DELETE /upload HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    ),
    ("no HTTP", "\x16\x03\x01 hello$"),
    ("nothing", "$"),
    ("a stream for an old client", "GET /stream HTTP/1.0\r\n\r\n"),
    (
        "a panic",
        "GET /panic HTTP/1.1\r\nHost: x\r\nX-Request-Id: r-1\r\nConnection: close\r\n\r\n",
    ),
    (
        "a panic without an id",
        "GET /panic HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    ),
    ("too slow", "GET / HTTP/1.1\r\nHost: x\r\n"),
    ("silence", ""),
    (
        "a handler that waits",
        "GET /waits HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    ),
];

struct Server {
    child: Child,
    addr: String,
}

/// A test that fails doesn't leave its server behind.
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    fn start(c: &mut Command) -> Server {
        let mut child = c
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        // One byte after the other: the rest is for the end.
        let out = child.stdout.as_mut().unwrap();
        let mut b = [0];
        while out.read(&mut b).unwrap() == 1 && b[0] != b'\n' {
            line.push(b[0] as char);
        }
        Server { child, addr: line }
    }

    /// Sends the text of a case, and gives everything that comes back.
    fn ask(&self, text: &str) -> String {
        let mut conn = TcpStream::connect(&self.addr).unwrap();
        conn.set_nodelay(true).unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let ends = text.ends_with('$');
        let mut out = Vec::new();
        for (i, piece) in text.trim_end_matches('$').split('~').enumerate() {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(20));
            }
            let piece = match piece.strip_prefix('^') {
                Some(rest) => {
                    while !out.ends_with(b"\r\n\r\n") {
                        let mut b = [0];
                        conn.read_exact(&mut b).unwrap();
                        out.extend(b);
                    }
                    rest
                }
                None => piece,
            };
            conn.write_all(piece.as_bytes()).unwrap();
        }
        if ends {
            conn.shutdown(Shutdown::Write).unwrap();
        }
        let end = conn.read_to_end(&mut out);
        let mut all = String::from_utf8_lossy(&out).replace('\r', "");
        while let Some(at) = all.find("Date: ") {
            let end = at + all[at..].find('\n').unwrap() + 1;
            all.replace_range(at..end, "");
        }
        if let Err(e) = end {
            all.push_str(&format!("{e}\n"));
        }
        all
    }

    /// Asks the program to end, and gives what it said.
    fn end(mut self) -> String {
        let id = self.child.id().to_string();
        let told = Command::new("kill").args(["-TERM", &id]).status().unwrap();
        assert!(told.success());
        let mut says = String::new();
        let out = self.child.stdout.take().unwrap();
        let mut lines: Vec<String> = BufReader::new(out).lines().map(Result::unwrap).collect();
        let err = self.child.stderr.take().unwrap();
        lines.extend(BufReader::new(err).lines().map(Result::unwrap));
        for l in lines {
            says.push_str(&l);
            says.push('\n');
        }
        says.push_str(&format!("{}\n", self.child.wait().unwrap()));
        says
    }
}

/// Cases that are too long to write them out.
fn long_cases() -> Vec<(&'static str, String)> {
    let get = |path: &str, more: &str| format!("GET {path} HTTP/1.1\r\nHost: x\r\n{more}\r\n");
    let headers = |n: usize| "A: b\r\n".repeat(n);
    let close = "Connection: close\r\n";
    vec![
        ("a long path", get(&"/x".repeat(20_000), "")),
        ("a long header", get("/", &format!("A: {}\r\n", "b".repeat(40_000)))),
        ("a long header without an end", "x: ".to_string() + &"b".repeat(40_000)),
        ("100 headers", get("/", &(headers(98) + close))),
        ("101 headers", get("/", &headers(100))),
        (
            "a client that asks first",
            "POST /ignores HTTP/1.1\r\nHost: x\r\nExpect: 100-continue\r\nContent-Length: 5\r\n\r\n".to_string(),
        ),
        (
            "a client that gets a word",
            format!("POST /upload HTTP/1.1\r\nHost: x\r\nExpect: 100-continue\r\nContent-Length: 5\r\n{close}\r\n~^hello"),
        ),
    ]
}

/// All cases at the same time, as many clients.
fn conversations(s: &Server) -> String {
    let long = long_cases();
    let long = long.iter().map(|(name, text)| (name, &**text));
    std::thread::scope(|scope| {
        let all = CASES.iter().map(|(name, text)| (name, *text)).chain(long);
        let all = all.map(|(name, text)| {
            let t = scope.spawn(move || s.ask(text));
            (name, t)
        });
        let all: Vec<_> = all.collect();
        let shown = all.into_iter().map(|(name, t)| {
            let said = t.join().unwrap();
            format!("## {name}\n{}\n", said.trim_end())
        });
        shown.collect()
    })
}

#[test]
fn requests_of_any_kind() {
    let p = Program::new("web");
    let mut c = Command::new(env!("CARGO_BIN_EXE_tsootr"));
    let mut first = Server::start(c.args(["run", "web.tsr"]).current_dir(&p.dir));
    let says = conversations(&first);
    // The interpreter doesn't hear signals.
    first.child.kill().unwrap();
    first.child.wait().unwrap();
    base::assert_snapshot!("requests_of_any_kind", says);
    std::thread::scope(|scope| {
        for workers in ["1", "2", "8"] {
            let (p, says) = (&p, &says);
            scope.spawn(move || {
                let mut c = Command::new(p.dir.join("target/debug/web"));
                let s = Server::start(c.env("TSOOTR_WORKERS", workers));
                assert_eq!(&conversations(&s), says, "{workers} workers");
                // The requests run at the same time, so the order of their
                // errors can be any.
                let said = s.end();
                let (mut errors, rest): (Vec<_>, Vec<_>) =
                    said.lines().partition(|l| l.starts_with("error: "));
                errors.sort_unstable();
                let ended = ["waiting", "the handler ends", "bye", "exit status: 0"];
                assert_eq!(rest, ended, "{workers} workers");
                let why = "the task panicked: index 6 is out of bounds for length 1";
                let ids = ["d70d3259e4e1cb631c663cf4d73c4c04", "r-1"];
                let wanted = ids.map(|id| format!("error: GET /panic (request {id}): {why}"));
                assert_eq!(errors, wanted, "{workers} workers");
            });
        }
    });
}

/// A server whose network fails: it goes on after errors that can pass, and
/// ends after another one, once the running request has its answer.
#[test]
fn a_broken_door() {
    let p = Program::new("door");
    let says = "no more: network error: the door is broken\nslow\n";
    assert_eq!(p.interpreted(&[]), says);
    for workers in ["1", "2", "8"] {
        assert_eq!(p.compiled(workers, &[]), says, "{workers} workers");
    }
}

/// A client that goes away cancels its request, and a request that runs can
/// finish after the signal.
#[test]
fn ends() {
    let p = Program::new("web");
    for workers in ["1", "4"] {
        let mut c = Command::new(p.dir.join("target/debug/web"));
        let s = Server::start(c.env("TSOOTR_WORKERS", workers));
        let mut gone = TcpStream::connect(&s.addr).unwrap();
        gone.write_all(b"GET /waits HTTP/1.1\r\nHost: x\r\n\r\n")
            .unwrap();
        let mut out = BufReader::new(TcpStream::connect(&s.addr).unwrap());
        out.get_mut()
            .write_all(b"GET /slow HTTP/1.1\r\nHost: x\r\n\r\n")
            .unwrap();
        // This one waits for nothing, and doesn't hold up the end.
        let mut idle = TcpStream::connect(&s.addr).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        drop(gone);
        std::thread::sleep(Duration::from_millis(50));
        let addr = s.addr.clone();
        let end = std::thread::spawn(move || s.end());
        let mut answer = String::new();
        out.read_to_string(&mut answer).unwrap();
        assert!(answer.ends_with("\r\n\r\nslow"), "{answer}");
        assert!(answer.contains("Connection: close"), "{answer}");
        assert_eq!(idle.read(&mut [0]).unwrap(), 0);
        let says = end.join().unwrap();
        assert_eq!(says, "waiting\nthe handler ends\nbye\nexit status: 0\n");
        assert!(TcpStream::connect(addr).is_err());
    }
}

/// Copies a directory, without what was built in it.
fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let to = to.join(e.file_name());
        match e.file_type().unwrap().is_dir() {
            true if e.file_name() == "target" => {}
            true => copy(&e.path(), &to),
            false => drop(std::fs::copy(e.path(), to).unwrap()),
        }
    }
}

/// The example `notes`: its tests, then the service with its own client and
/// with `curl`.
#[test]
fn example_with_curl() {
    let dir = std::env::temp_dir().join(format!("tsootr-notes-{}", std::process::id()));
    copy(&base::folders::repo().join("examples/projects/notes"), &dir);
    let run = |c: &mut Command| {
        let out = c.current_dir(&dir).output().unwrap();
        assert!(out.status.success(), "{c:?}: {}", program::text(&out));
        String::from_utf8(out.stdout).unwrap()
    };
    let tsootr = || Command::new(env!("CARGO_BIN_EXE_tsootr"));
    assert!(run(tsootr().arg("test")).contains("8 passed"));
    run(tsootr().arg("build"));
    let notes = dir.join("target/debug/notes");
    let service = Server::start(Command::new(&notes).args(["serve", "--listen", "127.0.0.1:0"]));
    let url = service.addr.strip_prefix("listening on ").unwrap();
    let own = |args: &[&str]| run(Command::new(&notes).args(args).args(["--url", url]));
    let curl = |args: &[&str], path: &str| {
        run(Command::new("curl")
            .arg("-s")
            .args(args)
            .arg(format!("{url}{path}")))
    };
    assert_eq!(own(&["add", "Buy milk"]), "1  Buy milk\n");
    let json = [
        "-H",
        "Content-Type: application/json",
        "-d",
        r#"{"text": "a & ü"}"#,
    ];
    assert_eq!(curl(&json, "/notes"), r#"{"id":2,"text":"a & ü"}"#);
    assert_eq!(
        curl(&[], "/notes?q=milk"),
        r#"[{"id":1,"text":"Buy milk"}]"#
    );
    assert_eq!(
        curl(&["-X", "DELETE", "-w", "%{http_code}"], "/notes/1"),
        "204"
    );
    assert_eq!(own(&["list", "-q", "& ü"]), "2  a & ü\n");
    let interpreted = ["run", ".", "--", "list", "--url", url];
    assert_eq!(run(tsootr().args(interpreted)), "2  a & ü\n");
    assert_eq!(service.end(), "stopped\nexit status: 0\n");
    std::fs::remove_dir_all(&dir).unwrap();
}
