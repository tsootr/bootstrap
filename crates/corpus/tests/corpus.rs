//! The whole documentation corpus passes every check that needs no compiler.

use corpus::{Corpus, default_root};

#[test]
fn corpus_has_no_problems() {
    let corpus = Corpus::load(&default_root()).unwrap();
    let problems = corpus.check();
    let list: Vec<String> = problems.iter().map(|p| p.to_string()).collect();
    assert!(
        problems.is_empty(),
        "{} problem(s):\n{}",
        list.len(),
        list.join("\n")
    );
}

/// Links stay in their repository or have a full address, and what they name
/// exists.
#[test]
fn links_lead_somewhere() {
    let problems = corpus::links::problems(&default_root()).unwrap();
    let list: Vec<String> = problems.iter().map(|p| p.to_string()).collect();
    assert!(
        problems.is_empty(),
        "{} problem(s):\n{}",
        list.len(),
        list.join("\n")
    );
}

#[test]
fn corpus_is_not_empty() {
    let s = Corpus::load(&default_root()).unwrap().stats().unwrap();
    assert!(
        s.run > 300 && s.compile_fail > 10 && s.project_file > 30,
        "{s:?}"
    );
    assert_eq!(s.projects, 10, "{s:?}");
}
