//! The imports whose word stands in a file, but only as the name of something
//! else, such as a field or a variable (`E1208`).

use crate::body::BodyFacts;
use crate::check::facts::Facts;
use base::diag::Diagnostic;
use base::source::FileId;
use db::Db;
use resolve::items::{NameSet, add_words};
use resolve::{Modules, ParseFile, Pkg};
use syntax::{Node, SyntaxKind as K, Token};

/// The imports of a package that nothing uses. It has no other errors: what one
/// leaves out could be the only use.
pub(crate) fn without_use(db: &Db, pkg: Pkg) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for module in &db.get::<Modules>(&pkg).modules {
        for &file in module.files.iter().chain(&module.test_files) {
            out.extend(in_file(db, file));
        }
    }
    out
}

fn in_file(db: &Db, file: FileId) -> Vec<Diagnostic> {
    let parsed = db.get::<ParseFile>(&file);
    let facts = db.get::<BodyFacts>(&file);
    let mut names = Vec::new();
    let mut methods = Vec::new();
    let root = parsed.parse.root();
    // The label of a loop looks like a name there, but it has no type.
    let leaving = |n: &Node| matches!(n.kind(), K::BREAK_EXPR | K::CONTINUE_EXPR);
    let labels: Vec<u32> = (root.all_nodes().filter(leaving))
        .filter_map(|n| n.child_nodes().next())
        .filter(|n| n.kind() == K::NAME_REF && facts.ty(*n).is_none())
        .map(|n| n.id())
        .collect();
    for item in root.child_nodes().filter(|n| n.kind() != K::IMPORT) {
        for n in item.all_nodes().filter(|n| !labels.contains(&n.id())) {
            add_uses(n, &facts, &mut names, &mut methods);
        }
    }
    resolve::unused_imports(db, file, &NameSet::of(names), &NameSet::of(methods))
}

/// Adds the name that a node looks up, or the one of a method that it calls.
fn add_uses<'t>(n: Node<'t>, facts: &Facts, names: &mut Vec<&'t str>, methods: &mut Vec<&'t str>) {
    match n.kind() {
        // Nothing looks these up by themselves: attributes, the code that a
        // derive writes, and the texts of template formats.
        K::ATTRIBUTE | K::QUOTE_EXPR => add_words(n, names),
        K::STRING_EXPR if own_names(n).next().is_some() => add_words(n, names),
        // The other names of a path are those of members.
        K::PATH => names.extend(own_names(n).next().map(Token::text)),
        // A name without a definition is a local variable.
        K::NAME_REF if facts.def(n).is_some() || facts.ty(n).is_none() => {
            names.extend(own_names(n).map(Token::text));
        }
        // A variable begins small, so a large name is a type or a constant.
        K::IDENT_PAT => names.extend(own_names(n).map(Token::text).filter(|t| begins_large(t))),
        K::FIELD_EXPR | K::OPT_FIELD_EXPR => methods.extend(own_names(n).last().map(Token::text)),
        _ => {}
    }
}

/// The names directly in a node.
fn own_names(n: Node) -> impl Iterator<Item = Token> {
    n.children().filter_map(|c| match c {
        syntax::Element::Token(t) if t.kind() == K::IDENT => Some(t),
        _ => None,
    })
}

fn begins_large(name: &str) -> bool {
    let mut letters = name.chars().filter(|c| *c != '_');
    letters.next().is_some_and(char::is_uppercase)
}
