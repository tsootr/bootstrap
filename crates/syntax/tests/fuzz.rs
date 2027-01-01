//! Mutation fuzzing of the lexer and parser: no input may make them panic,
//! hang, or lose text.
//!
//! Inputs are made from the corpus by cutting, repeating, swapping and
//! inserting pieces, so most of them are almost valid code, which reaches
//! deep into the grammar. A normal test run does a few thousand cases; set
//! `TSOOTR_FUZZ_SECS=3600` for a long run. A failing case is written to
//! `target/fuzz-failure.tsr`.

use corpus::{Corpus, Kind, default_root};
use std::panic;
use std::time::{Duration, Instant};

/// A small deterministic random number generator (xorshift64*).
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

/// Pieces of text inserted into inputs: every kind of bracket, operator and
/// keyword, and the starts of strings and comments.
const PIECES: &[&str] = &[
    "{",
    "}",
    "(",
    ")",
    "[",
    "]",
    "<",
    ">",
    ">>",
    ">=",
    "\"",
    "\"\"\"",
    "'",
    "\"{",
    "}\"",
    "{{",
    "/*",
    "*/",
    "//",
    "///",
    ",",
    ";",
    ":",
    ".",
    "..",
    "..=",
    "?.",
    "??",
    "=>",
    "->",
    "=",
    "@",
    "|",
    "&",
    "-",
    "!",
    "~",
    "^",
    "&&",
    "||",
    "<<",
    ">",
    "not",
    "fn",
    "val",
    "mut",
    "if",
    "else",
    "match",
    "for",
    "in",
    "while",
    "loop",
    "scope",
    "spawn",
    "select",
    "using",
    "quote",
    "try",
    "catch",
    "fail",
    "return",
    "break",
    "struct",
    "variant",
    "impl",
    "trait",
    "test",
    "derive",
    "comptime",
    "timeout(1s)",
    "race",
    "measure",
    "1",
    "1.5",
    "2s",
    "0x",
    "_",
    "x",
    "Self",
    "self",
    "b'",
    "b\"",
    "re\"",
    "sql\"",
    "\n",
    " ",
    "\t",
    "é",
    "\u{0}",
];

fn seeds() -> Vec<String> {
    let root = default_root();
    let corpus = Corpus::load(&root).unwrap();
    let mut seeds: Vec<String> = corpus
        .pages
        .iter()
        .flat_map(|p| &p.blocks)
        .filter(|b| {
            matches!(
                b.kind,
                Kind::Run | Kind::NoRun | Kind::CompileFail(_) | Kind::Fragment
            )
        })
        .map(|b| b.source.clone())
        .collect();
    for f in &corpus.sources {
        seeds.push(std::fs::read_to_string(root.join(f)).unwrap());
    }
    seeds
}

/// The byte offsets of `text` that are character boundaries.
fn cut(text: &str, rng: &mut Rng) -> usize {
    let mut i = rng.below(text.len() + 1);
    while !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn mutate(seeds: &[String], rng: &mut Rng) -> String {
    let mut text = seeds[rng.below(seeds.len())].clone();
    for _ in 0..1 + rng.below(4) {
        let (a, b) = {
            let a = cut(&text, rng);
            let b = cut(&text, rng);
            (a.min(b), a.max(b))
        };
        match rng.below(6) {
            0 => text.replace_range(a..b, ""),
            1 => text.insert_str(a, PIECES[rng.below(PIECES.len())]),
            2 => {
                let piece = text[a..b].to_string();
                text.insert_str(b, &piece);
            }
            3 => {
                let other = &seeds[rng.below(seeds.len())];
                let (c, d) = (cut(other, rng), cut(other, rng));
                text.insert_str(a, &other[c.min(d)..c.max(d)]);
            }
            4 => text.truncate(a),
            _ => {
                for _ in 0..rng.below(8) {
                    let at = cut(&text, rng);
                    text.insert_str(at, PIECES[rng.below(PIECES.len())]);
                }
            }
        }
    }
    text
}

fn check(text: &str) {
    for parse in [syntax::parse(text), syntax::parse_doc_block(text)] {
        let rebuilt: String = parse.root().tokens().map(|t| t.text()).collect();
        assert_eq!(rebuilt, text, "the tree lost text");
        for e in &parse.errors {
            assert!(
                e.lo <= e.hi && e.hi as usize <= text.len(),
                "error range out of the text"
            );
        }
    }
}

#[test]
fn fuzz_parser() {
    let secs: u64 = std::env::var("TSOOTR_FUZZ_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let deadline = Instant::now() + Duration::from_secs(secs);
    let min_cases = if secs == 0 { 3_000 } else { 0 };
    let seeds = seeds();
    let mut rng = Rng(0x5eed_c51a_9000_0001);
    let mut cases = 0u64;
    while cases < min_cases || Instant::now() < deadline {
        let text = mutate(&seeds, &mut rng);
        if panic::catch_unwind(|| check(&text)).is_err() {
            let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/fuzz-failure.tsr");
            std::fs::write(path, &text).unwrap();
            panic!("case {cases} failed; input written to {path}");
        }
        cases += 1;
    }
    eprintln!("fuzz: {cases} cases");
}

#[test]
fn deep_nesting_is_an_error_not_a_crash() {
    for open in [
        "(", "[", "{", "-", "!", "~", "not ", "fn() => ", "if x { ", "[(", "Vec<",
    ] {
        let text = format!("fn f() -> () {{ val x = {} }}", open.repeat(100_000));
        check(&text);
        let parse = syntax::parse(&text);
        assert!(!parse.errors.is_empty(), "{open}");
    }
}
