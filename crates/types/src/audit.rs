//! What `tsootr audit --system` lists: the marks of system code in a file,
//! with their `Safety:` texts, and how many lines are system code
//! (`https://github.com/tsootr/reference/blob/main/cli.md`).

use crate::attrs::{attr_name, attr_nodes};
use crate::builtins::{impl_self_name, item_name};
use crate::system::{doc_lines, explanation, is_safety, marks, trailing_docs};
use base::source::FileId;
use db::Db;
use resolve::ParseFile;
use std::collections::BTreeSet;
use syntax::{Node, SyntaxKind as K, Token};

/// What a mark is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    Function,
    Block,
    Impl,
}

/// One mark.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub kind: EntryKind,
    /// The line of the mark, from 1.
    pub line: u32,
    /// The function, the one around a block, or the text of an `impl`.
    pub name: Option<String>,
    /// The text after `Safety:`, in one line.
    pub safety: Option<String>,
}

/// The marks of a file in their order, without those in tests.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FileAudit {
    pub entries: Vec<Entry>,
    /// The lines with code.
    pub lines: usize,
    /// Those that a part of a `@system` block is on.
    pub system_lines: usize,
}

/// Looks through a file that parses.
pub fn audit(db: &Db, file: FileId) -> FileAudit {
    let parsed = db.get::<ParseFile>(&file);
    let root = parsed.parse.root();
    let nodes: Vec<Node> = root.all_nodes().collect();
    let all: Vec<Token> = root.tokens().collect();
    let tests = nodes
        .iter()
        .filter(|n| matches!(n.kind(), K::TEST_DECL | K::TEST_GROUP));
    let tests: Vec<(u32, u32)> = tests.map(|n| n.range()).collect();
    let in_test = |at: u32| tests.iter().any(|t| t.0 <= at && at < t.1);
    let code = all.iter().filter(|t| !t.kind().is_trivia());
    let code: Vec<Token> = code.filter(|t| !in_test(t.range().0)).copied().collect();

    let text = root.text();
    let starts = text.match_indices('\n').map(|(i, _)| i as u32 + 1);
    let starts: Vec<u32> = std::iter::once(0).chain(starts).collect();
    let line = |at: u32| starts.partition_point(|s| *s <= at) as u32;
    let mut lines = BTreeSet::new();
    for t in &code {
        let first = line(t.range().0);
        for (i, part) in t.text().split('\n').enumerate() {
            // A text can have empty lines.
            if !part.trim().is_empty() {
                lines.insert(first + i as u32);
            }
        }
    }

    let mut found: Vec<(u32, Entry)> = Vec::new();
    let mut system = BTreeSet::new();
    for (i, block) in marks(&code) {
        let at = code[i].range().0;
        let before = &all[..all.partition_point(|t| t.range().0 < at)];
        let (kind, name, safety) = if block {
            let end = match nodes
                .iter()
                .find(|n| n.kind() == K::SYSTEM_EXPR && first_code(**n) == Some(at))
            {
                Some(n) => n.range().1,
                None => end_of_braces(&code[i + 2..]),
            };
            system.extend(line(at)..=line(end - 1));
            let name = around(&nodes, at);
            (EntryKind::Block, name, comment(before))
        } else {
            let Some(j) = marked_word(&code, i + 2) else {
                continue;
            };
            let (lo, hi) = code[j].range();
            if code[j].kind() == K::IMPL_KW {
                let open = code[j..].iter().find(|t| t.kind() == K::L_BRACE);
                let to = open.map_or(hi, |t| t.range().0);
                let name = one_line(&text[lo as usize..to as usize]);
                (EntryKind::Impl, Some(name), comment(before))
            } else {
                let entry = match declared_by(&nodes, lo) {
                    Some(n) => of_function(n),
                    None => {
                        // The code of a `quote` has no nodes.
                        let name = code.get(j + 1).map(|t| t.text().to_string());
                        (name, safety_of(&trailing_docs(before)))
                    }
                };
                (EntryKind::Function, entry.0, entry.1)
            }
        };
        let line = line(at);
        found.push((
            at,
            Entry {
                kind,
                line,
                name,
                safety,
            },
        ));
    }
    // `@{ system, … }`, where the word has no `@` of its own.
    for n in nodes.iter().filter(|n| n.kind() == K::FN_DECL) {
        let mut attrs = attr_nodes(*n);
        let mark = attrs.find(|a| attr_name(file, *a).is_some_and(|(n, _)| n == "system"));
        let Some(at) = mark.and_then(first_code) else {
            continue;
        };
        if !in_test(at) && !found.iter().any(|(f, _)| *f == at) {
            let (name, safety) = of_function(*n);
            let kind = EntryKind::Function;
            let line = line(at);
            found.push((
                at,
                Entry {
                    kind,
                    line,
                    name,
                    safety,
                },
            ));
        }
    }
    found.sort_by_key(|(at, _)| *at);
    FileAudit {
        entries: found.into_iter().map(|(_, e)| e).collect(),
        lines: lines.len(),
        system_lines: lines.intersection(&system).count(),
    }
}

/// Where the first token begins that isn't a space or a comment.
fn first_code(n: Node) -> Option<u32> {
    let mut code = n.tokens().filter(|t| !t.kind().is_trivia());
    code.next().map(|t| t.range().0)
}

/// Where the braces end that the first token opens.
fn end_of_braces(code: &[Token]) -> u32 {
    let mut depth = 0;
    for t in code {
        match t.kind() {
            K::L_BRACE => depth += 1,
            K::R_BRACE => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return t.range().1;
        }
    }
    code.last().map_or(0, |t| t.range().1)
}

/// The `fn` or `impl` that a mark before `from` is on, behind other
/// attributes and `export`.
fn marked_word(code: &[Token], from: usize) -> Option<usize> {
    let word = |k: K| matches!(k, K::FN_KW | K::IMPL_KW);
    let ends = |k: K| matches!(k, K::STRUCT_KW | K::ENUM_KW | K::TRAIT_KW | K::SEMI);
    let mut rest = code.iter().enumerate().skip(from);
    let found = rest.find(|(_, t)| word(t.kind()) || ends(t.kind()))?;
    word(found.1.kind()).then_some(found.0)
}

/// The function whose word `fn` is at `at`.
fn declared_by<'t>(nodes: &[Node<'t>], at: u32) -> Option<Node<'t>> {
    let is_fn = |n: &&Node| n.kind() == K::FN_DECL;
    let mut around = nodes.iter().filter(is_fn).rev();
    around
        .find(|n| {
            n.children().any(|c| match c {
                syntax::Element::Token(t) => t.kind() == K::FN_KW && t.range().0 == at,
                _ => false,
            })
        })
        .copied()
}

/// The name and the `Safety:` text of a function.
fn of_function(n: Node) -> (Option<String>, Option<String>) {
    (Some(full_name(n)), safety_of(&doc_lines(n)))
}

/// The innermost function or derive around a place.
fn around(nodes: &[Node], at: u32) -> Option<String> {
    let holds = |n: &&Node| {
        let (lo, hi) = n.range();
        matches!(n.kind(), K::FN_DECL | K::DERIVE_DECL) && lo <= at && at < hi
    };
    nodes
        .iter()
        .filter(holds)
        .min_by_key(|n| n.range().1 - n.range().0)
        .map(|n| full_name(*n))
}

/// `Slot.get` for a method, and otherwise the name alone.
fn full_name(n: Node) -> String {
    let name = item_name(n).map_or("?", |t| t.text());
    let of = n.around().into_iter().rev().find(|a| {
        matches!(
            a.kind(),
            K::IMPL_DECL | K::TRAIT_DECL | K::FN_DECL | K::DERIVE_DECL
        )
    });
    let of = of.and_then(|a| match a.kind() {
        K::IMPL_DECL => impl_self_name(a),
        K::TRAIT_DECL => item_name(a).map(|t| t.text().to_string()),
        _ => None,
    });
    match of {
        Some(of) => format!("{of}.{name}"),
        None => name.to_string(),
    }
}

/// The `Safety:` text in the comment before a block or an `impl`.
fn comment(before: &[Token]) -> Option<String> {
    let mut lines = Vec::new();
    for t in &before[explanation(before)?..] {
        match t.kind() {
            K::COMMENT => lines.push(t.text().trim_start_matches('/').to_string()),
            K::BLOCK_COMMENT => {
                let inner = t.text().trim_start_matches(['/', '*']);
                let inner = inner.trim_end_matches(['/', '*']);
                lines.extend(inner.lines().map(|l| {
                    let l = l.trim_start();
                    l.strip_prefix('*').unwrap_or(l).to_string()
                }));
            }
            K::WHITESPACE if t.text().matches('\n').count() < 2 => {}
            _ => break,
        }
    }
    safety_of(&lines)
}

/// The text from `Safety:` on, up to an empty line.
fn safety_of(lines: &[String]) -> Option<String> {
    let first = lines.iter().position(|l| is_safety(l))?;
    let rest = lines[first..].iter().take_while(|l| !l.trim().is_empty());
    let text = one_line(&rest.cloned().collect::<Vec<_>>().join(" "));
    Some(text.trim_start_matches("Safety:").trim().to_string())
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
