//! The layout of the input doesn't matter: re-laying out the corpus at random
//! (spaces turned into line breaks and back) gives the same formatted code.
//!
//! Only whitespace between two significant tokens, with at most one line
//! break, is changed: whitespace next to a comment decides where the comment
//! goes, blank lines are kept on purpose, and the presence of whitespace
//! (`>=`, `}.join()`, `sql"…"`) can change the meaning.

use corpus::{Corpus, Kind, default_root};
use syntax::SyntaxKind::*;

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

fn relayout(text: &str, rng: &mut Rng) -> String {
    let lexed = syntax::lex(text);
    let mut out = String::new();
    let mut in_string = 0;
    for i in 0..lexed.len() {
        let k = lexed.kind(i);
        let t = lexed.text(text, i);
        match k {
            STR_HEAD => in_string += 1,
            STR_TAIL => in_string -= 1,
            _ => {}
        }
        let between =
            |j: usize| j < lexed.len() && !lexed.kind(j).is_trivia() && lexed.kind(j) != EOF;
        if k == WHITESPACE
            && in_string == 0
            && i > 0
            && between(i - 1)
            && between(i + 1)
            && t.matches('\n').count() <= 1
        {
            out.push_str(match rng.below(4) {
                0 => " ",
                1 => "\n",
                2 => "\n            ",
                _ => t,
            });
        } else {
            out.push_str(t);
        }
    }
    out
}

#[test]
fn layout_of_the_input_does_not_matter() {
    let root = default_root();
    let corpus = Corpus::load(&root).unwrap();
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut failures = Vec::new();
    let mut inputs: Vec<(String, String, bool)> = Vec::new();
    for page in &corpus.pages {
        for b in page
            .blocks
            .iter()
            .filter(|b| matches!(b.kind, Kind::Run | Kind::NoRun))
        {
            inputs.push((
                format!("{}:{}", page.path.display(), b.line),
                b.source.clone(),
                true,
            ));
        }
    }
    for f in corpus.sources.iter().chain(&corpus.fixtures) {
        inputs.push((
            f.display().to_string(),
            std::fs::read_to_string(root.join(f)).unwrap(),
            false,
        ));
    }
    for (name, text, doc) in inputs {
        if text.contains("quote") {
            continue; // `quote` bodies are kept as written
        }
        let format = |t: &str| {
            if doc {
                fmt::format_doc_block(t)
            } else {
                fmt::format(t)
            }
        };
        let expected = format(&text).unwrap();
        let windows = format!("\u{feff}{}", text.replace('\n', "\r\n"));
        if format(&windows).as_ref() != Ok(&expected) {
            failures.push(format!("{name}: differs with the line ends of Windows"));
        }
        for _ in 0..3 {
            let moved = relayout(&text, &mut rng);
            match format(&moved) {
                Ok(got) if got == expected => {}
                Ok(got) => {
                    let line = expected
                        .lines()
                        .zip(got.lines())
                        .position(|(a, b)| a != b)
                        .unwrap_or(0);
                    failures.push(format!(
                        "{name}: line {}\n    expected: {:?}\n    got:      {:?}",
                        line + 1,
                        expected.lines().nth(line).unwrap_or(""),
                        got.lines().nth(line).unwrap_or("")
                    ));
                    break;
                }
                Err(e) => {
                    failures.push(format!(
                        "{name}: re-laid-out input doesn't parse: {}",
                        e[0].message
                    ));
                    break;
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} failure(s):\n{}",
        failures.len(),
        failures.join("\n")
    );
}
