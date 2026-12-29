//! The tests for the numbered rules of the reference: one page for each page
//! of `https://github.com/tsootr/reference/`, in `https://github.com/tsootr/tests/tree/main/rules/`. Each entry is a page of its own,
//! so that no rule needs what another one declares.
//!
//! The snapshot `rules` counts what each page still needs, and names the
//! blocks that compiled code doesn't support.

use base::assert_snapshot;
use base::folders::repo;
use comptime::run::Contracts;
use corpus::rules::{self, Counts, TESTS};
use corpus::{Corpus, Origin, Page};
use resolve::loader::StdSource;
use std::path::Path;
use testrun::docs::{self, DocOptions};
use testrun::native::Native;
use testrun::report;

#[test]
fn every_rule_has_an_entry() {
    let root = repo();
    let all = rules::load(&root).unwrap();
    let found = all.iter().flat_map(|r| r.problems(&root));
    let found: Vec<String> = found.map(|p| p.to_string()).collect();
    assert!(found.is_empty(), "\n{}", found.join("\n"));
}

#[test]
fn rules_hold() {
    let root = repo();
    let all = rules::load(&root).unwrap();
    let mut corpus = Corpus {
        root: root.clone(),
        pages: Vec::new(),
        sources: Vec::new(),
        projects: Vec::new(),
        fixtures: Vec::new(),
    };
    let mut out = String::from("page: tested + planned + not testable, open\n\n");
    let mut sum = Counts::default();
    for r in &all {
        let c = r.counts();
        out += &format!(
            "{}: {} + {} + {} of {}, {} open\n",
            r.page, c.tested, c.planned, c.untested, c.rules, c.open
        );
        sum.rules += c.rules;
        sum.open += c.open;
        let entries = r.entries.iter().filter(|e| !e.blocks.is_empty());
        corpus.pages.extend(entries.map(|e| Page {
            path: Path::new(TESTS).join(&r.page),
            origin: Origin::Markdown,
            project: None,
            fixture: None,
            blocks: e.blocks.clone(),
        }));
    }
    out += &format!("all: {} rules, {} open\n", sum.rules, sum.open);

    let std = base::folders::std();
    let options = DocOptions {
        root: &root,
        std: StdSource::Dir(&std),
        contracts: Contracts::All,
        threads: 6,
        native: true,
    };
    let mut wrong = String::new();
    out += "\nonly on the interpreter:\n";
    for b in docs::check(&corpus, &options, &|_| {}) {
        if !b.failures.is_empty() {
            wrong += &report::block_details(&b);
        }
        let page = b.path.trim_start_matches(TESTS).trim_start_matches('/');
        match &b.native {
            Some(Native::Differs(how)) => {
                wrong += &format!("{}:{}: compiled, {how}\n", b.path, b.line);
            }
            Some(Native::Refused(why)) => {
                let why: Vec<&str> = why.iter().map(|w| &**w).collect();
                out += &format!("{page}: {}\n", why.join(", "));
            }
            Some(Native::Same) | None => {}
        }
    }
    assert!(wrong.is_empty(), "\n{wrong}");
    assert_snapshot!("rules", out);
}
