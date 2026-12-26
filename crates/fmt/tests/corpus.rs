//! The checks of `docs/internals/specs/formatter.md` on every source file and
//! every compiled documentation example: formatting is stable, keeps the syntax
//! tree and keeps every comment.

use corpus::{Corpus, Kind, default_root};

/// The tree of `text` as lines of significant tokens, one per top-level
/// element, without list commas; imports are compared as sets of tokens.
fn shape(text: &str, doc: bool) -> Vec<String> {
    let parse = if doc {
        syntax::parse_doc_block(text)
    } else {
        syntax::parse(text)
    };
    let mut lines: Vec<String> = parse.sexp().lines().map(|l| l.replace(" ,", "")).collect();
    for l in &mut lines {
        if l.starts_with("(IMPORT ") {
            let mut words: Vec<&str> = l.split(' ').collect();
            words.sort();
            *l = words.join(" ");
        }
    }
    let (mut imports, rest): (Vec<String>, Vec<String>) =
        lines.into_iter().partition(|l| l.contains("(IMPORT "));
    imports.sort();
    imports.extend(rest);
    imports
}

fn comments(text: &str) -> Vec<String> {
    let lexed = syntax::lex(text);
    let mut out: Vec<String> = (0..lexed.len())
        .filter(|&i| {
            use syntax::SyntaxKind::*;
            matches!(
                lexed.kind(i),
                COMMENT | BLOCK_COMMENT | DOC_COMMENT | INNER_DOC_COMMENT
            )
        })
        .map(|i| lexed.text(text, i).trim_end().to_string())
        .collect();
    out.sort();
    out
}

fn check(name: &str, text: &str, doc: bool, failures: &mut Vec<String>, unchanged: &mut usize) {
    let format = |t: &str| {
        if doc {
            fmt::format_doc_block(t)
        } else {
            fmt::format(t)
        }
    };
    let once = match format(text) {
        Ok(o) => o,
        Err(e) => return failures.push(format!("{name}: doesn't parse: {}", e[0].message)),
    };
    if once == text {
        *unchanged += 1;
    }
    match format(&once) {
        Ok(twice) if twice == once => {}
        Ok(twice) => {
            let line = once
                .lines()
                .zip(twice.lines())
                .position(|(a, b)| a != b)
                .unwrap_or(0);
            failures.push(format!(
                "{name}: not stable at line {}:\n    once:  {:?}\n    twice: {:?}",
                line + 1,
                once.lines().nth(line).unwrap_or(""),
                twice.lines().nth(line).unwrap_or("")
            ));
        }
        Err(e) => {
            return failures.push(format!(
                "{name}: the formatted code doesn't parse: {}\n{once}",
                e[0].message
            ));
        }
    }
    if shape(text, doc) != shape(&once, doc) {
        let (a, b) = (shape(text, doc), shape(&once, doc));
        let i = a.iter().zip(&b).position(|(x, y)| x != y).unwrap_or(0);
        failures.push(format!(
            "{name}: the tree changed:\n    before: {}\n    after:  {}",
            a.get(i).map_or("", |s| s),
            b.get(i).map_or("", |s| s)
        ));
    }
    if comments(text) != comments(&once) {
        failures.push(format!("{name}: comments changed"));
    }
}

#[test]
fn corpus_formats() {
    let root = default_root();
    let corpus = Corpus::load(&root).unwrap();
    let mut failures = Vec::new();
    let (mut total, mut unchanged) = (0, 0);
    for page in &corpus.pages {
        for b in page
            .blocks
            .iter()
            .filter(|b| matches!(b.kind, Kind::Run | Kind::NoRun))
        {
            let name = format!("{}:{}", page.path.display(), b.line);
            check(&name, &b.source, true, &mut failures, &mut unchanged);
            total += 1;
        }
    }
    for f in corpus.sources.iter().chain(&corpus.fixtures) {
        let text = std::fs::read_to_string(root.join(f)).unwrap();
        check(
            &f.display().to_string(),
            &text,
            false,
            &mut failures,
            &mut unchanged,
        );
        total += 1;
    }
    eprintln!("fmt: {unchanged} of {total} files and blocks are already formatted");
    assert!(
        failures.is_empty(),
        "{} failure(s):\n{}",
        failures.len(),
        failures.join("\n")
    );
}
