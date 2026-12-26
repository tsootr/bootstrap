//! Mutation fuzzing of the TOML reader and the manifest checks: no input may
//! make them panic, and every error must point inside the text.
//!
//! Inputs are made from valid manifests by cutting, repeating and inserting
//! pieces. A normal test run does a few thousand cases; set
//! `TSOOTR_FUZZ_SECS=600` for a long run.

use base::idx::Idx;
use base::source::FileId;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

const SEEDS: &[&str] = &[
    "[package]\nname = \"myapp\"\nversion = \"0.3.0\"\nedition = \"2026\"\nlicense = \"MIT\"\n\n[dependencies]\n\"github.com/acme/stripe\" = \"1.4\"\n\"github.com/tsootr/postgres\" = { version = \"2.1\", features = [\"tls\"] }\n\n[[bin]]\nname = \"server\"\nmain = \"src/main.tsr\"\n\n[build]\nrelease.lto = true\ntargets = [\"linux-x64\", \"linux-arm64\"]\n",
    "[workspace]\nmembers = [\"services/*\", \"libs/*\"]\n",
    "a = \"\"\"\nmulti \\\n  line\"\"\"\nb = '''raw\\n'''\nc = 0x1f\nd = -1.5e3\ne = [ 1, [2, 3], { x = 1 } ]\n[t.u.\"v w\"]\nk = 'x'\n[[arr]]\n[[arr]]\nx = +inf\n",
];

const PIECES: &[&str] = &[
    "[",
    "]",
    "[[",
    "]]",
    "{",
    "}",
    "=",
    ",",
    ".",
    "\"",
    "'",
    "\"\"\"",
    "'''",
    "\\",
    "\\u",
    "\\U0001",
    "#",
    "\n",
    "\r\n",
    " ",
    "\t",
    "0x",
    "0o",
    "0b",
    "_",
    "-",
    "+",
    "1979-05-27",
    "12:00",
    "inf",
    "nan",
    "true",
    "false",
    "é",
    "\u{1F600}",
    "e5",
    "1.",
    ".5",
];

fn mutate(rng: &mut Rng, text: &str) -> String {
    let mut s = text.to_string();
    for _ in 0..1 + rng.below(4) {
        let mut at = rng.below(s.len() + 1);
        while !s.is_char_boundary(at) {
            at -= 1;
        }
        match rng.below(4) {
            0 => s.insert_str(at, PIECES[rng.below(PIECES.len())]),
            1 => {
                let mut end = (at + rng.below(12)).min(s.len());
                while !s.is_char_boundary(end) {
                    end -= 1;
                }
                s.replace_range(at..end, "");
            }
            2 => {
                let mut end = (at + rng.below(20)).min(s.len());
                while !s.is_char_boundary(end) {
                    end -= 1;
                }
                let piece = s[at..end].to_string();
                s.insert_str(at, &piece);
            }
            _ => s.truncate(at),
        }
    }
    s
}

#[test]
fn fuzz_manifest() {
    let secs: u64 = std::env::var("TSOOTR_FUZZ_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    // The cases run on another thread, so that a hang is reported with its
    // input instead of stalling the test run.
    let current = Arc::new(Mutex::new(String::new()));
    let done = Arc::new(AtomicU64::new(0));
    let worker = {
        let (current, done) = (current.clone(), done.clone());
        std::thread::spawn(move || run(secs, &current, &done))
    };
    let mut last = (0, Instant::now());
    while !worker.is_finished() {
        std::thread::sleep(Duration::from_millis(50));
        let n = done.load(Ordering::Relaxed);
        if n != last.0 {
            last = (n, Instant::now());
        } else if last.1.elapsed() > Duration::from_secs(5) {
            panic!("hang on input {:?}", current.lock().unwrap());
        }
    }
    let cases = worker.join().expect("no case panicked");
    if secs > 0 {
        println!("fuzz: {cases} cases");
    }
}

fn run(secs: u64, current: &Mutex<String>, done: &AtomicU64) -> u64 {
    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let file = FileId::from_usize(0);
    let mut cases = 0u64;
    loop {
        let seed = SEEDS[rng.below(SEEDS.len())];
        let text = mutate(&mut rng, seed);
        current.lock().unwrap().clone_from(&text);
        let (_, diags) = resolve::manifest::parse(&text, file);
        for d in &diags {
            if let Some(l) = &d.primary {
                assert!(
                    l.span.lo <= l.span.hi && l.span.hi as usize <= text.len(),
                    "span outside the text for {text:?}: {d:?}"
                );
                assert!(
                    text.is_char_boundary(l.span.lo as usize)
                        && text.is_char_boundary(l.span.hi as usize),
                    "span inside a character for {text:?}: {d:?}"
                );
            }
        }
        cases += 1;
        done.store(cases, Ordering::Relaxed);
        if cases >= 3000 && Instant::now() >= deadline {
            return cases;
        }
    }
}
