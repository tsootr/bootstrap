//! The numbered rules of the reference, and the tests that belong to them
//! (`docs/internals/specs/doc-tests.md`, tests for the rules).
//!
//! Each page of `https://github.com/tsootr/reference/` that has rules has a page of the same name
//! in `https://github.com/tsootr/tests/tree/main/rules/`, with an entry for every rule:
//!
//! ````text
//! ## Values
//!
//! ### 1. Every variable owns its value. `3fa9c1d2`
//!
//! ```tsootr
//! …
//! ```
//! ````
//!
//! The last word is made from the text of the rule. When the rule changes, the
//! entry doesn't fit any more, and somebody looks at the tests again.

use crate::{Block, Kind, Problem, extract_blocks};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::{fs, io};

/// Where the rules are, and where their tests are.
pub const REFERENCE: &str = "docs/reference";
pub const TESTS: &str = "tests/rules";

/// The kernels of the GPU come with the GPU. The first page only says how to
/// read the others, and the change log has no rules.
const WITHOUT_TESTS: [&str; 3] = ["README.md", "CHANGELOG.md", "kernels.md"];

/// What an entry says that has no test yet.
pub const NOTHING: &str = "No test yet.";

/// A numbered rule. It is named by its page, the heading above it and its
/// number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub section: String,
    pub number: u32,
    /// Its first sentence.
    pub title: String,
    /// Made from the whole text.
    pub mark: String,
    pub line: u32,
}

/// How a rule is tested.
#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub section: String,
    pub number: u32,
    pub mark: String,
    pub line: u32,
    pub blocks: Vec<Block>,
    /// It isn't built yet, for this reason.
    pub planned: Option<String>,
    /// Tests elsewhere: a function and its file, below `src/`.
    pub tested_by: Vec<(String, String)>,
    /// Why no test can show it.
    pub untested: Option<String>,
}

impl Entry {
    pub fn has_tests(&self) -> bool {
        !self.blocks.is_empty() || !self.tested_by.is_empty()
    }
}

/// The rules of a page and their entries.
#[derive(Debug)]
pub struct Rules {
    /// The name of both files.
    pub page: String,
    pub rules: Vec<Rule>,
    pub entries: Vec<Entry>,
}

/// How many rules there are of each kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub rules: usize,
    pub tested: usize,
    pub planned: usize,
    /// No test can show them.
    pub untested: usize,
    /// They have no test yet.
    pub open: usize,
}

/// The rules of a page of the reference.
pub fn rules_of(text: &str) -> Vec<Rule> {
    let mut out: Vec<Rule> = Vec::new();
    let mut section = String::new();
    // The rule that the lines belong to.
    let mut open: Option<(Rule, String)> = None;
    let mut fence = false;
    for (n, line) in text.lines().enumerate() {
        let is_fence = line.trim_start().starts_with("```");
        let indented = line.starts_with(' ') || line.is_empty();
        let number = line.split_once(". ").filter(|_| !fence && !is_fence);
        let number = number.and_then(|(n, rest)| Some((n.parse::<u32>().ok()?, rest)));
        if number.is_some() || !(indented || fence) {
            finish(&mut out, open.take());
        }
        if let Some((number, rest)) = number {
            let rule = Rule {
                section: section.clone(),
                number,
                title: String::new(),
                mark: String::new(),
                line: n as u32 + 1,
            };
            open = Some((rule, rest.to_string()));
        } else if let Some((_, text)) = &mut open {
            *text += "\n";
            *text += line;
        } else if !fence && line.starts_with('#') {
            section = line.trim_start_matches('#').trim().to_string();
        }
        fence ^= is_fence;
    }
    finish(&mut out, open.take());
    out
}

fn finish(out: &mut Vec<Rule>, open: Option<(Rule, String)>) {
    if let Some((mut rule, text)) = open {
        rule.title = title(text.lines().next().unwrap_or_default());
        rule.mark = mark(&text);
        out.push(rule);
    }
}

/// The text without the targets of its links: `[text` for `[text](target)`.
fn without_links(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("](") {
        out += before;
        rest = after.split_once(')').map_or("", |a| a.1);
    }
    out + rest
}

/// The text that a reader sees.
pub(crate) fn without_targets(line: &str) -> String {
    without_links(line).replace(['[', '`'], "")
}

/// The first sentence, without the addresses of links.
fn title(line: &str) -> String {
    let out = without_targets(line);
    let end = out.find(". ").map_or(out.len(), |i| i + 1);
    let mut short: String = out[..end].chars().take(90).collect();
    if short.len() < end {
        short.truncate(short.rfind(' ').unwrap_or(short.len()));
        short += " …";
    }
    short
}

/// FNV-1a of the words, so that a line can be broken elsewhere. The targets of
/// links don't count: a page can move.
fn mark(text: &str) -> String {
    let text = without_links(text);
    let words: Vec<&str> = text.split_whitespace().collect();
    let hash = words.join(" ").bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    format!("{hash:08x}")
}

/// The entries of a page of tests.
pub fn entries_of(text: &str) -> Vec<Entry> {
    let lines: Vec<(u32, &str)> = (1..).zip(text.lines()).collect();
    let mut out: Vec<Entry> = Vec::new();
    let mut section = String::new();
    let mut from = 0;
    let mut fence = false;
    for (i, (n, line)) in lines.iter().enumerate() {
        fence ^= line.starts_with("```");
        if fence {
            continue;
        }
        if line.starts_with("## ") || line.starts_with("### ") {
            close(&mut out, &lines[from..i]);
            from = i + 1;
        }
        if let Some(name) = line.strip_prefix("## ") {
            section = name.trim().to_string();
            // What follows a section before its first rule belongs to none.
            out.push(Entry {
                section: section.clone(),
                ..Entry::default()
            });
        } else if let Some(head) = line.strip_prefix("### ") {
            let number = head.split_once('.').and_then(|h| h.0.parse().ok());
            let mark = head.trim_end().strip_suffix('`');
            let mark = mark.and_then(|h| h.rsplit_once('`')).map_or("", |h| h.1);
            out.push(Entry {
                section: section.clone(),
                number: number.unwrap_or(0),
                mark: mark.to_string(),
                line: *n,
                ..Entry::default()
            });
        }
    }
    close(&mut out, &lines[from..]);
    out.retain(|e| e.line != 0);
    out
}

/// Gives the last entry its lines.
fn close(out: &mut [Entry], lines: &[(u32, &str)]) {
    let Some(e) = out.last_mut() else { return };
    e.blocks = extract_blocks(lines).0;
    let mut fence = false;
    for (_, line) in lines {
        fence ^= line.starts_with("```");
        let after = |word: &str| line.strip_prefix(word).filter(|_| !fence);
        if let Some(why) = after("Planned: ") {
            e.planned = Some(why.to_string());
        } else if let Some(why) = after("Not testable: ") {
            e.untested = Some(why.to_string());
        } else if let Some(rest) = after("Tested by ") {
            let mut names = rest.split('`').skip(1).step_by(2);
            while let (Some(name), Some(file)) = (names.next(), names.next()) {
                e.tested_by.push((name.to_string(), file.to_string()));
            }
        }
    }
}

/// Reads the rules of the reference and their tests.
pub fn load(root: &Path) -> io::Result<Vec<Rules>> {
    let mut names: Vec<String> = fs::read_dir(root.join(REFERENCE))?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(".md") && !WITHOUT_TESTS.contains(&n.as_str()))
        .collect();
    names.sort();
    let mut out = Vec::new();
    for page in names {
        let rules = rules_of(&fs::read_to_string(root.join(REFERENCE).join(&page))?);
        if rules.is_empty() {
            continue;
        }
        let entries = match fs::read_to_string(root.join(TESTS).join(&page)) {
            Ok(text) => entries_of(&text),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e),
        };
        out.push(Rules {
            page,
            rules,
            entries,
        });
    }
    Ok(out)
}

impl Rules {
    fn entry(&self, r: &Rule) -> Option<&Entry> {
        let mut all = self.entries.iter();
        all.find(|e| e.section == r.section && e.number == r.number)
    }

    pub fn counts(&self) -> Counts {
        let mut c = Counts {
            rules: self.rules.len(),
            ..Counts::default()
        };
        for r in &self.rules {
            match self.entry(r) {
                Some(e) if e.has_tests() => c.tested += 1,
                Some(e) if e.planned.is_some() => c.planned += 1,
                Some(e) if e.untested.is_some() => c.untested += 1,
                _ => c.open += 1,
            }
        }
        c
    }

    /// Rules without an entry, entries without a rule, and entries for a text
    /// that has changed.
    pub fn problems(&self, root: &Path) -> Vec<Problem> {
        let mut out = Vec::new();
        let tests = Path::new(TESTS).join(&self.page);
        let mut report = |file: &Path, line: u32, message: String| {
            out.push(Problem {
                file: file.to_path_buf(),
                line,
                message,
            });
        };
        let mut seen = BTreeMap::new();
        for r in &self.rules {
            let page = Path::new(REFERENCE).join(&self.page);
            if let Some(line) = seen.insert((&r.section, r.number), r.line) {
                let msg = format!("line {line} has a rule {} in “{}” too", r.number, r.section);
                report(&page, r.line, msg);
            }
            match self.entry(r) {
                None => report(
                    &page,
                    r.line,
                    "the rule has no entry: `tsootr-corpus --rules` adds one".into(),
                ),
                Some(e) if e.mark != r.mark => report(
                    &tests,
                    e.line,
                    format!(
                        "the rule has changed. Check its tests, then write `{}` here",
                        r.mark
                    ),
                ),
                Some(_) => {}
            }
        }
        let mut seen = BTreeMap::new();
        for e in &self.entries {
            if let Some(line) = seen.insert((&e.section, e.number), e.line) {
                report(
                    &tests,
                    e.line,
                    format!("line {line} is about this rule too"),
                );
            }
            let is = |r: &Rule| e.section == r.section && e.number == r.number;
            if !self.rules.iter().any(is) {
                let msg = "the reference has no such rule";
                report(&tests, e.line, msg.into());
            }
            for (name, file) in &e.tested_by {
                // `bootstrap/…` is a file in the repository `bootstrap`.
                let own = file.strip_prefix("bootstrap/").unwrap_or(file);
                let text = fs::read_to_string(root.join(own));
                if !text.is_ok_and(|t| t.contains(&format!("fn {name}("))) {
                    report(&tests, e.line, format!("no `{name}` in `{file}`"));
                }
            }
            for b in &e.blocks {
                for p in &b.problems {
                    report(&tests, b.line, p.clone());
                }
                if matches!(b.kind, Kind::Fragment | Kind::ProjectFile(_)) {
                    report(&tests, b.line, "this block tests nothing".into());
                }
            }
        }
        out
    }

    /// The page of tests, with an empty entry for each rule that had none,
    /// in the order of the reference.
    pub fn with_new_entries(&self, text: &str) -> String {
        let lines: Vec<&str> = text.lines().collect();
        let own = |e: &Entry| {
            let from = e.line as usize - 1;
            let mut to = from + 1;
            let mut fence = false;
            while let Some(l) = lines.get(to) {
                fence ^= l.starts_with("```");
                if !fence && (l.starts_with("## ") || l.starts_with("### ")) {
                    break;
                }
                to += 1;
            }
            lines[from..to].join("\n").trim_end().to_string() + "\n"
        };
        let mut out = format!(
            "# Tests for the rules of [{0}]({1}reference/blob/main/{0})\n",
            self.page,
            crate::links::HOST
        );
        let mut section = None;
        for r in &self.rules {
            if section != Some(&r.section) {
                out += &format!("\n## {}\n", r.section);
                section = Some(&r.section);
            }
            out += "\n";
            out += &match self.entry(r) {
                Some(e) => own(e),
                None => format!("### {}. {} `{}`\n\n{NOTHING}\n", r.number, r.title, r.mark),
            };
        }
        // Entries without a rule stay, for somebody to look at.
        for e in &self.entries {
            let is = |r: &Rule| e.section == r.section && e.number == r.number;
            if !self.rules.iter().any(is) {
                out += &format!("\n## {}\n\n{}", e.section, own(e));
            }
        }
        out
    }
}

/// Adds the missing entries to the pages of tests. Gives the pages that
/// changed.
pub fn add_entries(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut changed = Vec::new();
    fs::create_dir_all(root.join(TESTS))?;
    for r in load(root)? {
        let path = Path::new(TESTS).join(&r.page);
        let before = fs::read_to_string(root.join(&path)).unwrap_or_default();
        let after = r.with_new_entries(&before);
        if after != before {
            fs::write(root.join(&path), after)?;
            changed.push(path);
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "# Page\n\n1. Two [links](a.md) are `code`. More.\n2. It has code:\n\n   ```tsootr\n   1. x\n   ```\n\n   And ends.\n\nText.\n\n## Next\n\n1. Last\n";

    fn page(tests: &str) -> Rules {
        Rules {
            page: "page.md".into(),
            rules: rules_of(PAGE),
            entries: entries_of(tests),
        }
    }

    fn messages(r: &Rules) -> Vec<String> {
        let all = r.problems(Path::new("/nowhere"));
        all.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn rules_are_found() {
        let found = rules_of(PAGE);
        let found: Vec<_> = found
            .iter()
            .map(|r| (r.section.as_str(), r.number, r.title.as_str(), r.line))
            .collect();
        assert_eq!(
            found,
            [
                ("Page", 1, "Two links are code.", 3),
                ("Page", 2, "It has code:", 4),
                ("Next", 1, "Last", 16)
            ]
        );
        // Its code belongs to the rule, but not where its lines end.
        let marks = |text: &str| rules_of(text)[1].mark.clone();
        assert_ne!(marks(PAGE), marks(&PAGE.replace("1. x", "1. y")));
        assert_eq!(
            marks(PAGE),
            marks(&PAGE.replace("And ends", "And\n   ends"))
        );
    }

    #[test]
    fn entries_are_added_and_kept() {
        let first = page("").with_new_entries("");
        assert_eq!(page(&first).counts().open, 3);
        assert_eq!(messages(&page(&first)), [""; 0]);
        let test = "```tsootr\nval x = 1;\n## 7\n```";
        let filled = first.replacen(NOTHING, test, 1);
        let filled = filled.replacen(NOTHING, "Planned: later.", 1);
        let filled = filled.replacen(NOTHING, "Tested by `f` in `a.rs`.", 1);
        let p = page(&filled);
        assert_eq!(p.with_new_entries(&filled), filled);
        let c = p.counts();
        assert_eq!((c.tested, c.planned, c.untested, c.open), (2, 1, 0, 0));
        assert_eq!(messages(&p).len(), 1, "a.rs has no `f`");
    }

    #[test]
    fn changes_are_noticed() {
        let first = page("").with_new_entries("");
        let mut p = page(&first);
        p.rules[0].mark = "other".into();
        p.rules[2].number = 9;
        let found = messages(&p);
        assert!(found[0].contains("write `other` here"), "{found:?}");
        assert!(found[1].contains("has no entry"), "{found:?}");
        assert!(found[2].contains("no such rule"), "{found:?}");
        assert_eq!(found.len(), 3);
    }
}
