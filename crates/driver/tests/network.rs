//! Programs that use the network of the computer. They say the same when they
//! are interpreted, and compiled with any number of workers.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, UdpSocket};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

mod program;
use program::{Program, text};

/// Runs a program in each way, and gives what it says.
fn same(name: &'static str, args: &[&str]) -> String {
    let p = Program::new(name);
    let says = p.interpreted(args);
    for workers in ["1", "2", "8"] {
        assert_eq!(p.compiled(workers, args), says, "{workers} workers");
    }
    says
}

#[test]
fn addresses() {
    base::assert_snapshot!("addresses", same("addresses", &[]));
}

/// Certificates, keys, settings of TLS and the authority for tests.
#[test]
fn certificates() {
    base::assert_snapshot!("certificates", same("certificates", &[]));
}

/// What OpenSSL says about the same chains is in the program. It is compiled
/// only: interpreting so many signatures takes minutes.
#[test]
fn chains() {
    base::assert_snapshot!("chains", Program::new("chains").compiled("1", &[]));
}

/// Encrypted connections in memory, and sides that don't follow the rules.
/// Compiled only, as `chains`.
#[test]
fn encrypted() {
    let p = Program::new("encrypted");
    for workers in ["1", "2", "8"] {
        base::assert_snapshot!("encrypted", p.compiled(workers, &[]));
    }
}

/// HTTPS in memory, with a server that also sends clients to it. Compiled
/// only, as `chains`.
#[test]
fn https() {
    let p = Program::new("https");
    for workers in ["1", "2", "8"] {
        base::assert_snapshot!("https", p.compiled(workers, &[]));
    }
}

/// Every operation with vectors against the same one with single numbers,
/// for all types of lanes.
#[test]
fn vectors() {
    same("vectors", &[]);
}

/// Signing in with an identity provider, and providers and browsers that
/// lie. Compiled only, as `chains`.
#[test]
fn sign_in() {
    let p = Program::new("sign_in");
    for workers in ["1", "2", "8"] {
        base::assert_snapshot!("sign_in", p.compiled(workers, &[]));
    }
}

/// TLS 1.2 with OpenSSL, as a client and as a server: two sides of this
/// library would choose TLS 1.3.
#[test]
fn old_tls() {
    let p = Program::new("old_tls");
    let openssl = |args: &str| {
        let mut c = Command::new("openssl");
        c.args(args.split(' ')).current_dir(&p.dir);
        c.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        c
    };
    let made = openssl(
        "req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 2 -subj /CN=both \
         -addext subjectAltName=DNS:old.test -keyout both.key -out both.crt",
    );
    assert!({ made }.status().expect("needs openssl").success());
    let program = |args: &[&str]| {
        let mut c = Command::new(p.dir.join("target/debug/old_tls"));
        c.args(args).current_dir(&p.dir).stdout(Stdio::piped());
        c
    };
    let same = "-tls1_2 -cert both.crt -key both.key -CAfile both.crt -verify_return_error";
    for suite in [
        "AES128-GCM-SHA256",
        "AES256-GCM-SHA384",
        "CHACHA20-POLY1305",
    ] {
        let cipher = format!("-cipher ECDHE-ECDSA-{suite}");
        let args = format!("s_server -accept 127.0.0.1:0 {same} {cipher} -rev -alpn x -Verify 1");
        let mut server = openssl(&args).spawn().unwrap();
        let mut lines = BufReader::new(server.stdout.take().unwrap()).lines();
        let addr = lines.find_map(|l| Some(l.unwrap().strip_prefix("ACCEPT ")?.to_string()));
        let says = text(&program(&["connect", &addr.unwrap()]).output().unwrap());
        server.kill().unwrap();
        server.wait().unwrap();
        assert_eq!(says, "client: Tls12, some(x), [CN=both], some(olleh)\n");

        let mut server = program(&["listen"]).spawn().unwrap();
        let mut lines = BufReader::new(server.stdout.take().unwrap()).lines();
        let addr = lines.next().unwrap().unwrap();
        let shows = [
            "Tls12, some(x), [], some(one)",
            "Tls12, none, [CN=both], some(two)",
        ];
        for (say, shows) in ["one", "two"].iter().zip(shows) {
            let args = format!("s_client -connect {addr} {same} {cipher} -quiet -alpn x");
            let mut client = openssl(&args).spawn().unwrap();
            let mut to = client.stdin.take().unwrap();
            to.write_all(format!("{say}\n").as_bytes()).unwrap();
            let mut from = BufReader::new(client.stdout.take().unwrap());
            let mut back = String::new();
            from.read_line(&mut back).unwrap();
            assert_eq!(back, format!("{say} back\n"));
            assert_eq!(lines.next().unwrap().unwrap(), format!("server: {shows}"));
            drop(to);
            client.wait().unwrap();
        }
        assert!(server.wait().unwrap().success());
    }
}

/// A task that is the only one again after a deadline still hears from its
/// connection. It did not, and the program never ended.
#[test]
fn alone_after_a_deadline() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for conn in server.incoming() {
            let mut conn = conn.unwrap();
            for line in ["one\n", "two\n"] {
                std::thread::sleep(Duration::from_millis(200));
                conn.write_all(line.as_bytes()).unwrap();
            }
        }
    });
    let p = Program::new("alone");
    for workers in ["1", "8"] {
        let says = p.compiled(workers, &[&addr]);
        assert_eq!(says, "some(one)\nsome(two)\n");
    }
}

/// The file with the trusted certificates can be named.
#[test]
fn trusted_certificates() {
    let p = Program::new("roots");
    let says = |file: &str| {
        let mut c = Command::new(p.dir.join("target/debug/roots"));
        text(&c.env("SSL_CERT_FILE", p.dir.join(file)).output().unwrap())
    };
    let one = "a\u{e9}\n-----BEGIN CERTIFICATE-----\nAQID\n-----END CERTIFICATE-----\n";
    std::fs::write(p.dir.join("two.pem"), one.repeat(2)).unwrap();
    std::fs::write(p.dir.join("bad.pem"), "-----BEGIN CERTIFICATE-----\nAQID\n").unwrap();
    assert_eq!(says("two.pem"), "2 [1, 2, 3]\n");
    for (file, error) in [("bad.pem", "bad.pem: "), ("none.pem", "none.pem")] {
        let said = says(file);
        assert!(
            said.starts_with("network error: can't read the trusted certificates"),
            "{said}"
        );
        assert!(said.contains(error), "{said}");
    }
}

#[test]
fn echo() {
    assert_eq!(same("echo", &[]), "850 bytes\n");
}

/// Deadlines, cancelling, datagrams, large texts and ends that are gone.
#[test]
fn waiting_ends() {
    base::assert_snapshot!("waiting_ends", same("stop", &[]));
}

#[test]
fn locks_of_cancelled_tasks() {
    let p = Program::new("locks");
    assert_eq!(p.interpreted(&["50"]), "lost: 0\n");
    // A single worker needs a whole turn of the busy task for each round.
    for (workers, rounds) in [("1", "50"), ("2", "4000"), ("8", "4000")] {
        assert_eq!(p.compiled(workers, &[rounds]), "lost: 0\n");
    }
}

/// The program says which signal it waits for, or got; then the next one is
/// sent. Only compiled programs hear them.
#[test]
fn signals() {
    let p = Program::new("signals");
    let steps = [
        ("starts", Some("USR1")),
        ("one task: User1", None),
        ("waits", Some("USR1")),
        ("User1", Some("HUP")),
        ("a task: Hangup", Some("USR1")),
        ("User1", None),
        ("deadline of 20ms exceeded", None),
        ("Terminate", Some("TERM")),
        ("last: Terminate", None),
    ];
    for workers in ["1", "2", "8"] {
        let mut c = Command::new(p.dir.join("target/debug/signals"));
        let c = c.env("TSOOTR_WORKERS", workers).stdout(Stdio::piped());
        let mut child = c.spawn().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        for (says, next) in steps {
            assert_eq!(lines.next().unwrap().unwrap(), says, "{workers} workers");
            if let Some(signal) = next {
                // Until the task waits, the signal would end the program.
                std::thread::sleep(Duration::from_millis(60));
                let id = child.id().to_string();
                let told = Command::new("kill").args(["-s", signal, &id]).status();
                assert!(told.unwrap().success());
            }
        }
        assert!(child.wait().unwrap().success());
    }
}

/// Other programs: their streams, codes, directories and errors.
#[test]
fn programs() {
    // What started the tests can pass on open files of its own, as a CI machine does.
    let files = Command::new("sh")
        .args(["-c", "ls /proc/self/fd | wc -l"])
        .output();
    let files = text(&files.unwrap());
    base::assert_snapshot!("programs", same("programs", &[files.trim()]));
}

/// A `main` that holds only `Programs`: what it starts reads files and writes.
#[test]
fn no_capability_limits_a_program() {
    assert_eq!(same("limits", &[]), "root\n");
}

/// Many programs at once, while other tasks use the memory and signals have a
/// handler.
#[test]
fn many_programs() {
    let says = |n: usize| format!("User1\n{n} started, 0 wrong\n0\n");
    let p = Program::new("many");
    // A mistake in how they start once gave one wrong code in 4,000.
    for (workers, rounds) in [("1", 20), ("8", 250)] {
        assert_eq!(
            p.compiled(workers, &[&rounds.to_string()]),
            says(rounds * 16)
        );
    }
}

/// Programs that were written just before.
#[test]
fn fresh_programs() {
    let p = Program::new("fresh");
    let dir = p.dir.to_str().unwrap();
    for workers in ["1", "8"] {
        assert_eq!(p.compiled(workers, &[dir]), "160 new programs\n");
    }
}

/// What starts this program may ignore the end of its programs. That is
/// inherited, and the system would then forget their codes.
#[test]
fn programs_of_one_that_ignores_ends() {
    let p = Program::new("limits");
    let command = "trap '' CHLD; exec ./target/debug/limits";
    let out = Command::new("bash")
        .args(["-c", command])
        .current_dir(&p.dir)
        .output();
    assert_eq!(text(&out.unwrap()), "root\n");
}

#[test]
fn a_busy_neighbour() {
    assert_eq!(same("busy", &[]), "true\n");
}

#[test]
fn silent_connections() {
    let says =
        |n| format!("1000 answers next to {n} silent connections\neverybody got an answer\n");
    let p = Program::new("idle");
    assert_eq!(p.interpreted(&["20"]), says("20"));
    // Both ends of each connection are open files of the program.
    let limit = Command::new("sh").args(["-c", "ulimit -Hn"]).output();
    let limit = text(&limit.unwrap()).trim().parse().unwrap_or(u64::MAX);
    let many = if limit > 20_100 { "10000" } else { "400" };
    for workers in ["1", "8"] {
        assert_eq!(p.compiled(workers, &[many]), says(many));
    }
}

#[test]
fn in_memory() {
    base::assert_snapshot!("in_memory", same("fake", &[]));
}

/// What the system says about the process, and the stand-in for it.
#[test]
fn this_process() {
    base::assert_snapshot!("this_process", same("process", &[]));
}

/// Locks, semaphores, values that are made once, queues and broadcasts.
#[test]
fn shared_state() {
    base::assert_snapshot!("shared_state", same("sync", &[]));
}

/// Base64 and the other encodings, PEM, and the addresses of `std/net/url`.
#[test]
fn encodings_and_addresses() {
    base::assert_snapshot!("encodings_and_addresses", same("encodings", &[]));
}

/// The hash functions, the keys of maps, and the bits and bytes of integers.
#[test]
fn hashing() {
    base::assert_snapshot!("hashing", same("hashing", &[]));
}

/// Exact numbers, and rounding.
#[test]
fn decimals() {
    base::assert_snapshot!("decimals", same("decimals", &[]));
}

/// Hashes, HMAC, constant-time operations, tokens and UUIDs.
#[test]
fn digests() {
    base::assert_snapshot!("digests", same("digests", &[]));
}

/// The functions that take a secret do the same whatever it is, and so do the
/// building blocks of `std/crypto/raw`, with and without the instructions of
/// the processor. Both ways have the same results, and so has the interpreter.
/// It takes about a minute to follow the curves, so they run beside the others.
/// On the computers of GitHub it takes ten, so only a local run does it.
#[test]
#[cfg(target_arch = "x86_64")]
fn constant_time() {
    let library = base::folders::std();
    let tool = library.join("../tools/constant-time");
    let dir = std::env::temp_dir().join(format!("tsootr-constant-time-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // Only the library can use the module, so this copy has it open.
    let open = dir.join("std");
    let mut copy = Command::new("cp");
    assert!(
        copy.arg("-r")
            .arg(&library)
            .arg(&open)
            .status()
            .unwrap()
            .success()
    );
    for file in std::fs::read_dir(open.join("crypto/raw")).unwrap() {
        let path = file.unwrap().path();
        let code = std::fs::read_to_string(&path).unwrap();
        std::fs::write(path, code.replace("\nexport(package)", "\nexport")).unwrap();
    }
    let done = |c: &mut Command| {
        let out = c.current_dir(&dir).output().unwrap();
        assert!(out.status.success(), "{}", text(&out));
        String::from_utf8(out.stdout).unwrap()
    };
    let tsootr = |args: &[&str], library: &Path| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_tsootr"));
        done(c.args(args).env("TSOOTR_STD", library))
    };
    let trace = |program: &str, cpu: &str, secrets: &str| {
        let mut c = Command::new("python3");
        let program = dir.join("target/release").join(program);
        done(
            c.arg(tool.join("trace.py"))
                .arg(program)
                .arg(secrets)
                .env("TSOOTR_CPU", cpu),
        );
    };
    for file in [
        "secrets.tsr",
        "raw.tsr",
        "curves.tsr",
        "nist.tsr",
        "nist.txt",
    ] {
        std::fs::copy(tool.join(file), dir.join(file)).unwrap();
    }
    tsootr(&["build", "--release", "secrets.tsr"], &library);
    tsootr(&["build", "--release", "raw.tsr"], &open);
    tsootr(&["build", "--release", "curves.tsr"], &open);
    tsootr(&["build", "--release", "nist.tsr"], &open);
    let nist = done(&mut Command::new(dir.join("target/release/nist")));
    let says = tsootr(&["run", "raw.tsr"], &open);
    std::thread::scope(|s| {
        if std::env::var_os("CI").is_none() {
            s.spawn(|| trace("curves", "all", "10"));
            s.spawn(|| trace("nist", "all", "4"));
        }
        trace("secrets", "all", "10");
        for cpu in ["all", "baseline"] {
            let mut c = Command::new(dir.join("target/release/raw"));
            assert_eq!(done(c.env("TSOOTR_CPU", cpu)), says, "{cpu}");
            trace("raw", cpu, "10");
        }
    });
    std::fs::remove_dir_all(&dir).unwrap();
    base::assert_snapshot!("raw", says);
    base::assert_snapshot!("nist", nist);
}

/// Hashes of passwords.
#[test]
fn passwords() {
    base::assert_snapshot!("passwords", same("passwords", &[]));
}

/// Both halves of products.
#[test]
fn products() {
    base::assert_snapshot!("products", same("products", &[]));
}

/// JSON Web Tokens and one-time codes.
#[test]
fn tokens() {
    base::assert_snapshot!("tokens", same("tokens", &[]));
}

/// Signatures, and the files of their keys.
#[test]
fn signatures() {
    base::assert_snapshot!("signatures", same("signatures", &[]));
}

/// Keys and encryption.
#[test]
fn sealing() {
    base::assert_snapshot!("sealing", same("sealing", &[]));
}

/// Rotations by known and unknown numbers of bits.
#[test]
fn rotations() {
    base::assert_snapshot!("rotations", same("rotations", &[]));
}

/// Secrets on a command line, and the completion scripts. Bash runs its own.
#[test]
fn completions() {
    base::assert_snapshot!("completions", same("completions", &[]));
}

/// Dates, time zones, patterns and texts of times.
#[test]
fn dates() {
    let says = same("dates", &[]);
    assert!(says.contains("2299-12-31 0 wrong"));
    base::assert_snapshot!("dates", says);
}

/// The fakes of `std/testing` for the time and for random numbers.
#[test]
fn fakes() {
    base::assert_snapshot!("fakes", same("fakes", &[]));
}

/// A fake clock gives the network a moment before it moves on.
#[test]
fn clock_and_sockets() {
    let says = "true\ndeadline of 1h exceeded\ntrue\n3600\n";
    assert_eq!(same("clock", &[]), says);
}

/// The client of `std/net/http`, against a real server and against broken ones.
#[test]
fn http_client() {
    base::assert_snapshot!("http_client", same("client", &[]));
}

/// A named pipe that somebody could write to, so opening it doesn't wait.
fn quiet_pipe(p: &Program) -> std::fs::File {
    let at = p.dir.join("pipe");
    let made = Command::new("mkfifo").arg(&at).status();
    assert!(made.unwrap().success());
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).open(at).unwrap()
}

/// 800 reads that end at any moment. Nobody may write to their memory later.
#[test]
fn cancelled() {
    let p = Program::new("cancelled");
    let _writer = quiet_pipe(&p);
    for workers in ["1", "6"] {
        assert_eq!(p.compiled(workers, &["pipe"]), "right\n");
    }
}

/// Calls for files in several tasks, and reads of a pipe that are cancelled.
#[test]
fn files() {
    let p = Program::new("files");
    let _writer = quiet_pipe(&p);
    let says = p.compiled("1", &["pipe"]);
    for workers in ["2", "8"] {
        assert_eq!(p.compiled(workers, &["pipe"]), says, "{workers} workers");
    }
    base::assert_snapshot!("files", says);
}

/// Places in files, links, patterns and temporary directories: the same on the
/// disk and in a `MemFs`.
#[test]
fn places_and_links() {
    let says = same("links", &[]);
    let (disk, memory) = says.split_once("== memory\n").unwrap();
    assert_eq!(disk, format!("== disk\n{memory}"));
    base::assert_snapshot!("places_and_links", says);
}

/// The same calls by many tasks at once.
#[test]
fn many_links() {
    assert_eq!(same("many_links", &[]), "0 wrong, 800 files\n");
}

/// `FakeNet.respond`, up to a request that it has no response for.
#[test]
fn scripted_responses() {
    let p = Program::new("scripted");
    let says = p.ends(None, 101);
    for workers in ["1", "2", "8"] {
        assert_eq!(p.ends(Some(workers), 101), says, "{workers} workers");
    }
    base::assert_snapshot!("scripted_responses", says);
}

/// What `std/net/dns` makes of the entries of a network, also of damaged ones.
#[test]
fn entries_of_dns() {
    base::assert_snapshot!("entries_of_dns", same("entries", &[]));
}

/// The answer of a DNS server to `question`, with these records: a kind and
/// its data.
fn answer(question: &[u8], code: u8, records: &[(u8, Vec<u8>)]) -> Vec<u8> {
    let mut out = question.to_vec();
    out[2] |= 128;
    out[3] = 128 | code;
    out[6..8].copy_from_slice(&(records.len() as u16).to_be_bytes());
    for (kind, data) in records {
        // The name of the question, the class, and how long it is true.
        out.extend([192, 12, 0, *kind, 0, 1, 0, 0, 0, 60]);
        out.extend((data.len() as u16).to_be_bytes());
        out.extend(data);
    }
    out
}

/// The name and the kind that a question asks for.
fn asked(q: &[u8]) -> (String, u8) {
    let (mut at, mut parts) = (12, Vec::new());
    while q[at] != 0 {
        let end = at + 1 + q[at] as usize;
        parts.push(String::from_utf8_lossy(&q[at + 1..end]).into_owned());
        at = end;
    }
    (parts.join("."), q[at + 2])
}

/// Two DNS servers that aren't always helpful. Gives their addresses.
fn dns() -> [String; 2] {
    [1, 2].map(|n: u8| {
        // The same port for both kinds of transport.
        let (udp, tcp) = loop {
            let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
            if let Ok(udp) = UdpSocket::bind(tcp.local_addr().unwrap()) {
                break (udp, tcp);
            }
        };
        let at = udp.local_addr().unwrap().to_string();
        std::thread::spawn(move || serve_datagrams(&udp, n));
        std::thread::spawn(move || {
            for conn in tcp.incoming() {
                let mut conn = conn.unwrap();
                let mut size = [0; 2];
                conn.read_exact(&mut size).unwrap();
                let mut q = vec![0; u16::from_be_bytes(size) as usize];
                conn.read_exact(&mut q).unwrap();
                let many = (0..100).map(|i| (1, vec![10, 9, 8, i])).collect::<Vec<_>>();
                let a = answer(&q, 0, if asked(&q).1 == 1 { &many } else { &[] });
                conn.write_all(&(a.len() as u16).to_be_bytes()).unwrap();
                conn.write_all(&a).unwrap();
            }
        });
        at
    })
}

fn serve_datagrams(udp: &UdpSocket, n: u8) {
    let mut seen = Vec::new();
    let mut room = [0; 1000];
    loop {
        let (len, from) = udp.recv_from(&mut room).unwrap();
        let q = &room[..len];
        let (name, kind) = asked(q);
        let first = !seen.contains(&(name.clone(), kind));
        seen.push((name.clone(), kind));
        let v4 = |last| {
            if kind == 1 {
                vec![(1, vec![10, 0, n, last])]
            } else {
                vec![]
            }
        };
        let send = |data: &[u8]| {
            udp.send_to(data, from).unwrap();
        };
        match &*name {
            "both.test" if kind == 28 => {
                let ip = [32, 1, 13, 184, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
                send(&answer(q, 0, &[(28, ip.to_vec())]));
            }
            "both.test" | "found.search.test" => send(&answer(q, 0, &v4(1))),
            // Another name first, and then its address.
            "alias.test" => {
                let mut all = vec![(5, vec![1, b'x', 192, 17])];
                all.extend(v4(2));
                send(&answer(q, 0, &all));
            }
            "big.test" => {
                let mut a = answer(q, 0, &[]);
                a[2] |= 2;
                send(&a);
            }
            "slow.test" if first => {}
            "slow.test" => send(&answer(q, 0, &v4(3))),
            // Answers to other questions, and none at all.
            "liar.test" => {
                let mut a = answer(q, 0, &v4(66));
                a[1] ^= 1;
                send(&a);
                let mut a = answer(q, 0, &v4(66));
                a[13] = b'x';
                send(&a);
                send(&q[..5]);
                send(q);
                send(&answer(q, 0, &v4(4)));
            }
            "fail.test" if n == 1 => send(&answer(q, 2, &[])),
            "fail.test" => send(&answer(q, 0, &v4(5))),
            "short.test" if n == 1 => {
                let a = answer(q, 0, &[(1, vec![1; 4])]);
                send(&a[..a.len() - 3]);
            }
            "short.test" => send(&answer(q, 0, &v4(6))),
            "silent.test" => {}
            // The names end with the name of the question.
            "mail.test" => {
                let near = vec![0, 5, 2, b'm', b'x', 192, 12];
                let whole = vec![0, 9, 1, b'a', 1, b'b', 0];
                send(&answer(q, 0, &[(15, near), (1, vec![1; 4]), (15, whole)]));
            }
            // Names that lead to themselves, ahead, or nowhere.
            "loops.test" => {
                // Where the first name begins: after the record's twelve bytes and the priority.
                let own = (q.len() + 14) as u8;
                let all = [
                    (15, vec![0, 1, 192, own]),
                    (15, vec![0, 2, 1, b'x', 192, own + 18]),
                    (15, vec![0, 3, 255, 255]),
                    (15, vec![0, 4, 192]),
                    (15, vec![0, 5, 100, b'x']),
                    (15, vec![0]),
                    (15, vec![0, 6, 2, b'o', b'k', 0]),
                ];
                send(&answer(q, 0, &all));
            }
            // The first server's answer is too short.
            "cut.test" if n == 1 => {
                let a = answer(q, 0, &[(15, vec![0, 5, 1, b'x', 0])]);
                send(&a[..a.len() - 1]);
            }
            "cut.test" => send(&answer(q, 0, &[(15, vec![0, 7, 1, b'y', 0])])),
            "service.test" => {
                send(&answer(
                    q,
                    0,
                    &[(33, vec![0, 1, 0, 2, 20, 102, 1, b's', 192, 12])],
                ));
            }
            "other.test" => send(&answer(q, 0, &[(5, vec![192, 12])])),
            "text.test" => send(&answer(q, 0, &[(16, vec![2, b'h', b'i'])])),
            _ => send(&answer(q, 3, &[])),
        }
    }
}

/// The code that finds names is ordinary Tsootr. Here it gets the texts of the
/// system's files and the servers from the test.
#[test]
fn names() {
    let p = Program::package("names");
    let run = |c: &mut Command| {
        let out = c.args(dns()).current_dir(&p.dir).output().unwrap();
        assert!(out.status.success(), "{}", text(&out));
        text(&out)
    };
    let says = run(Command::new(env!("CARGO_BIN_EXE_tsootr")).args(["run", ".", "--"]));
    base::assert_snapshot!("names", says.clone());
    for workers in ["1", "8"] {
        let mut c = Command::new(p.dir.join("target/debug/names"));
        assert_eq!(
            run(c.env("TSOOTR_WORKERS", workers)),
            says,
            "{workers} workers"
        );
    }
}
