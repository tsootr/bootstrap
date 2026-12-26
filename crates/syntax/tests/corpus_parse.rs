//! Every compiled block of the documentation and every source file parses
//! without error, and its tree holds exactly its text.

use corpus::{Corpus, Kind, default_root};

fn failures() -> Vec<String> {
    let root = default_root();
    let corpus = Corpus::load(&root).unwrap();
    let mut failures = Vec::new();
    let mut check = |name: String, text: &str, doc: bool| {
        let parse = if doc {
            syntax::parse_doc_block(text)
        } else {
            syntax::parse(text)
        };
        let rebuilt: String = parse.root().tokens().map(|t| t.text()).collect();
        assert_eq!(rebuilt, text, "tree of {name} doesn't hold its text");
        for e in &parse.errors {
            let line = text[..e.lo as usize].matches('\n').count() + 1;
            let src_line = text.lines().nth(line - 1).unwrap_or("").trim();
            failures.push(format!(
                "{name} (+{line}): {}\n        | {src_line}",
                e.message
            ));
        }
    };
    for page in &corpus.pages {
        for b in page
            .blocks
            .iter()
            .filter(|b| matches!(b.kind, Kind::Run | Kind::NoRun))
        {
            let name = format!("{}:{}", page.path.display(), b.line);
            check(name, &b.source, true);
        }
    }
    for f in corpus.sources.iter().chain(&corpus.fixtures) {
        let text = std::fs::read_to_string(root.join(f)).unwrap();
        check(f.display().to_string(), &text, false);
    }
    failures
}

#[test]
fn corpus_parses() {
    let failures = failures();
    assert!(
        failures.is_empty(),
        "{} parse error(s):\n{}",
        failures.len(),
        failures.join("\n")
    );
}
