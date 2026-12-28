//! `@repr(Int)`: an enum whose variants are integers
//! (`https://github.com/tsootr/reference/blob/main/types.md`, enums rule 3). Its functions `from_int` and
//! `to_int` are generated, like what derives give.

use crate::attrs::{attr_name, attr_nodes};
use crate::tests::attr_value;
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::{Db, Query};
use resolve::generated::Part;
use resolve::{Modules, ParseFile, Pkg};
use std::rc::Rc;
use syntax::{Node, SyntaxKind as K, Token};

/// The attribute `@repr(Int)` of an enum.
pub(crate) fn repr_int(file: FileId, node: Node) -> Option<Span> {
    let mut all = attr_nodes(node).filter_map(|a| Some((a, attr_name(file, a)?)));
    let (a, (_, at)) = all.find(|(_, (name, _))| name == "repr")?;
    let value = attr_value(a).1?;
    (value.text().trim() == "Int").then_some(at)
}

fn variants(node: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    let lists = node.child_nodes().filter(|n| n.kind() == K::VARIANT_LIST);
    let all = lists.flat_map(|l| l.child_nodes());
    all.filter(|n| n.kind() == K::VARIANT)
}

/// The number written after `=`, and whether a minus stands before it.
fn written(v: Node<'_>) -> Option<(Token<'_>, bool)> {
    let mut after = v.tokens().skip_while(|t| t.kind() != K::EQ);
    let mut minus = false;
    let number = after.find(|t| {
        minus |= t.kind() == K::MINUS;
        t.kind() == K::INT
    })?;
    Some((number, minus))
}

/// The value of a written number, when it fits `Int`.
fn value((number, minus): (Token, bool)) -> Option<i64> {
    let n = i128::try_from(syntax::literal::int(number.text())?).ok()?;
    i64::try_from(if minus { -n } else { n }).ok()
}

/// The number of each variant: the one written, or one more than that of the
/// variant before it. The first is 0.
fn numbers<'t>(file: FileId, node: Node<'t>, out: &mut Vec<Diagnostic>) -> Vec<(&'t str, i64)> {
    let mut found: Vec<(&str, i64)> = Vec::new();
    let mut next = Some(0_i64);
    for v in variants(node) {
        let Some(name) = crate::builtins::item_name(v) else {
            continue;
        };
        let number = written(v);
        let at = number.map_or(name, |n| n.0).range();
        let at = Span::new(file, at.0, at.1);
        let n = match number {
            Some(n) => value(n),
            None => next,
        };
        let Some(n) = n else {
            let msg = format!("the number of `{}` doesn't fit `Int`", name.text());
            out.push(Diagnostic::error(codes::E0202, at, msg));
            next = Some(0);
            continue;
        };
        if let Some((other, _)) = found.iter().find(|f| f.1 == n) {
            let msg = format!("`{}` and `{other}` both have the number {n}", name.text());
            out.push(Diagnostic::error(codes::E1210, at, msg));
        }
        found.push((name.text(), n));
        next = n.checked_add(1);
    }
    found
}

/// The errors of the numbers of an enum.
pub(crate) fn check(file: FileId, node: Node, out: &mut Vec<Diagnostic>) {
    let Some(at) = repr_int(file, node) else {
        if let Some((t, _)) = variants(node).find_map(written) {
            let at = Span::new(file, t.range().0, t.range().1);
            let msg = "a variant has a number only in an enum with `@repr(Int)`";
            let help = "write `@repr(Int)` on the line above the enum";
            out.push(Diagnostic::error(codes::E1301, at, msg).help(help));
        }
        return;
    };
    let has = |n: Node, k| n.child_nodes().any(|c| c.kind() == k);
    if variants(node).any(|v| has(v, K::VARIANT_FIELDS)) || has(node, K::GENERIC_PARAMS) {
        let msg = "`@repr(Int)` is for an enum whose variants carry no data";
        out.push(Diagnostic::error(codes::E1301, at, msg));
        return;
    }
    numbers(file, node, out);
}

/// Query: whether a file has an enum with `@repr(Int)`.
#[derive(Debug)]
pub struct HasNumbers;
impl Query for HasNumbers {
    type Key = FileId;
    type Value = bool;
    const NAME: &'static str = "has_numbers";
    const VIEWS: bool = false;

    fn execute(db: &Db, file: &FileId) -> Self::Value {
        let parsed = db.get::<ParseFile>(file);
        let mut items = parsed.parse.root().child_nodes();
        items.any(|n| n.kind() == K::ENUM_DECL && repr_int(*file, n).is_some())
    }
}

/// The functions of each enum with `@repr(Int)` in a file.
pub fn generated(db: &Db, file: FileId) -> Vec<Part> {
    let tree = db.get::<Modules>(&Pkg::Std);
    // The names in the code are those of the prelude.
    let home = tree.find("prelude");
    let home = home.and_then(|m| tree.modules[m as usize].files.first().copied());
    let owner = db.get::<resolve::FileScopeQuery>(&file).owner;
    let (Some(home), Some(owner)) = (home, owner) else {
        return Vec::new();
    };
    let parsed = db.get::<ParseFile>(&file);
    let mut out = Vec::new();
    let enums = parsed.parse.root().child_nodes();
    for node in enums.filter(|n| n.kind() == K::ENUM_DECL) {
        let mut wrong = Vec::new();
        check(file, node, &mut wrong);
        let found = repr_int(file, node).zip(crate::builtins::item_name(node));
        let Some((used, name)) = found.filter(|_| wrong.is_empty()) else {
            continue;
        };
        let item = crate::ItemRef {
            pkg: owner.pkg,
            module: owner.module,
            name: name.text().into(),
        };
        let ty = crate::derives::subject(db, &item).number();
        let mut part = Part {
            derive: resolve::generated::REPR.into(),
            on: item.name.clone(),
            home,
            used,
            text: "".into(),
            origins: Vec::new(),
            types: Vec::new(),
        };
        let mut text = String::new();
        let mut this = |text: &mut String| {
            let lo = text.len() as u32;
            *text += name.text();
            part.types.push((lo, text.len() as u32, ty));
        };
        let numbers = numbers(file, node, &mut wrong);
        text += "impl ";
        this(&mut text);
        text += " {\n    pub fn from_int(n: Int) -> Option<";
        this(&mut text);
        text += "> => match n {\n";
        for (v, n) in &numbers {
            text += &format!("        {n} => some(.{v}),\n");
        }
        text += "        _ => none,\n    };\n    pub fn to_int(self) -> Int => match self {\n";
        for (v, n) in &numbers {
            text += &format!("        .{v} => {n},\n");
        }
        text += "    };\n}\n";
        part.origins.push((0, text.len() as u32, used));
        part.text = Rc::from(text);
        out.push(part);
    }
    out
}
