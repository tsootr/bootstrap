//! Every compiled block of the documentation and every source file lexes
//! without error.

use corpus::{Corpus, default_root};

#[test]
fn corpus_lexes() {
    let root = default_root();
    let corpus = Corpus::load(&root).unwrap();
    let mut failures = Vec::new();
    let mut check = |name: String, text: &str| {
        let lexed = syntax::lex(text);
        for e in &lexed.errors {
            let line = text[..e.lo as usize].lines().count().max(1);
            failures.push(format!("{name} (+{line}): {}", e.message));
        }
    };
    for page in &corpus.pages {
        for b in page.blocks.iter().filter(|b| b.kind.is_compiled()) {
            check(format!("{}:{}", page.path.display(), b.line), &b.source);
        }
    }
    for f in corpus.sources.iter().chain(&corpus.fixtures) {
        let text = std::fs::read_to_string(root.join(f)).unwrap();
        check(f.display().to_string(), &text);
    }
    assert!(
        failures.is_empty(),
        "{} lexer error(s):\n{}",
        failures.len(),
        failures.join("\n")
    );
}
