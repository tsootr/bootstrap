//! `tsootr-corpus`: lists the code blocks of the documentation and checks them.
//!
//! ```text
//! tsootr-corpus            counts and problems; exits with 1 if there is a problem
//! tsootr-corpus --list     one line per block: page:line kind
//! tsootr-corpus --rules    adds an entry for each new rule of the reference, and counts them
//! ```

use corpus::{Corpus, Kind, default_root, rules};
use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let list = std::env::args().skip(1).any(|a| a == "--list");
    let root = default_root();
    if std::env::args().skip(1).any(|a| a == "--rules") {
        return match show_rules(&root) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let corpus = match Corpus::load(&root) {
        Ok(c) => c,
        Err(e) => {
            eprintln!(
                "error: cannot read the corpus under {}: {e}",
                root.display()
            );
            return ExitCode::FAILURE;
        }
    };

    if list {
        for page in &corpus.pages {
            for b in &page.blocks {
                let kind = match &b.kind {
                    Kind::Run => "run".to_string(),
                    Kind::NoRun => "no_run".to_string(),
                    Kind::CompileFail(c) => format!("compile_fail {}", c.join(" ")),
                    Kind::Fragment => "fragment".to_string(),
                    Kind::ProjectFile(f) => format!("file={f}"),
                    Kind::Other => continue,
                };
                println!("{}:{} {kind}", page.path.display(), b.line);
            }
        }
        return ExitCode::SUCCESS;
    }

    let s = match corpus.stats() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("pages            {:>5}", s.pages);
    println!("run              {:>5}", s.run);
    println!("no_run           {:>5}", s.no_run);
    println!("compile_fail     {:>5}", s.compile_fail);
    println!("fragment         {:>5}", s.fragment);
    println!("file=            {:>5}", s.project_file);
    println!("other languages  {:>5}", s.other);
    println!(
        "source files     {:>5} ({} lines)",
        s.sources, s.source_lines
    );
    println!("projects         {:>5}", s.projects);
    println!("fixtures         {:>5}", s.fixtures);

    let mut problems = corpus.check();
    match corpus::links::problems(&root) {
        Ok(found) => problems.extend(found),
        Err(e) => {
            eprintln!("error: cannot read the files: {e}");
            return ExitCode::FAILURE;
        }
    }
    if problems.is_empty() {
        return ExitCode::SUCCESS;
    }
    println!();
    for p in &problems {
        println!("{p}");
    }
    println!("{} problem(s)", problems.len());
    ExitCode::FAILURE
}

/// Adds the missing entries, and says what each page still needs.
fn show_rules(root: &Path) -> std::io::Result<()> {
    for p in rules::add_entries(root)? {
        println!("changed {}", p.display());
    }
    println!("page                      rules  tested  planned  not testable  open");
    let all = rules::load(root)?;
    let mut sum = rules::Counts::default();
    let line = |name: &str, c: rules::Counts| {
        println!(
            "{name:<25} {:>5}  {:>6}  {:>7}  {:>12}  {:>4}",
            c.rules, c.tested, c.planned, c.untested, c.open
        );
    };
    for r in &all {
        let c = r.counts();
        line(&r.page, c);
        sum.rules += c.rules;
        sum.tested += c.tested;
        sum.planned += c.planned;
        sum.untested += c.untested;
        sum.open += c.open;
    }
    line("all", sum);
    for p in all.iter().flat_map(|r| r.problems(root)) {
        println!("{p}");
    }
    Ok(())
}
