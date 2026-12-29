//! The tests of a package, and the rules for how they are declared
//! (`https://github.com/tsootr/reference/blob/main/testing.md`): `E1210` for two with one name, `E1003`
//! for a capability.

use crate::attrs::{attr_name, attr_nodes, attrs_of};
use crate::check::facts::Facts;
use crate::ty::{TyKind, pool};
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::{Db, Query};
use resolve::{Modules, ParseFile, Pkg};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;
use syntax::{Element, Node, SyntaxKind as K};

/// A `test`, where it is declared.
#[derive(Clone, Copy, Debug)]
pub struct Test<'t> {
    pub node: Node<'t>,
    /// Whether it has a table: each row is a test.
    pub table: bool,
}

/// Goes through the tests in `node`, a file or a group, in the order of the
/// source. `see` gets the full name of each: `cart / total`.
pub fn each_test<'t>(node: Node<'t>, see: &mut impl FnMut(String, Test<'t>)) {
    in_group(node, "", see);
}

fn in_group<'t>(node: Node<'t>, group: &str, see: &mut impl FnMut(String, Test<'t>)) {
    for n in node.child_nodes() {
        if !matches!(n.kind(), K::TEST_DECL | K::TEST_GROUP) {
            continue;
        }
        let Some(name) = name_of(n) else { continue };
        let full = match group {
            "" => name,
            g => format!("{g} / {name}"),
        };
        if n.kind() == K::TEST_GROUP {
            in_group(n, &full, see);
        } else {
            let table = n
                .children()
                .any(|c| matches!(c, Element::Token(t) if t.kind() == K::FOR_KW));
            see(full, Test { node: n, table });
        }
    }
}

/// Whether a test whose inputs come from `source` is a property test: `any`,
/// or a value of the type `Gen`.
pub fn is_property(db: &Db, facts: &Facts, source: Node) -> bool {
    let is_gen =
        |t| matches!(pool(db).kind(t), TyKind::Adt(i, _) if i.pkg == Pkg::Std && &*i.name == "Gen");
    is_any(source) || facts.ty(source).is_some_and(is_gen)
}

/// The pattern for the input of a property test. The parentheses of
/// `(x: Int)` only hold the type: they don't make a tuple.
pub fn input_pattern(p: Node) -> Node {
    let comma = |c| matches!(c, Element::Token(t) if t.kind() == K::COMMA);
    let mut parts = p.child_nodes();
    match (p.kind(), parts.next(), parts.next()) {
        (K::TUPLE_PAT, Some(one), None) if !p.children().any(comma) => one,
        _ => p,
    }
}

/// Whether `source` is the `any` of `for (x: T) in any`.
pub fn is_any(source: Node) -> bool {
    source.kind() == K::NAME_REF && source.text().trim() == "any"
}

/// The name of the test or the group `n`, without the groups around it.
pub fn name_of(n: Node) -> Option<String> {
    name_token(n).map(|t| syntax::literal::text(t.text()))
}

/// The name of a test or a group, as it is written.
fn name_token(n: Node) -> Option<syntax::Token> {
    n.children().find_map(|c| match c {
        Element::Token(t) if t.kind() == K::STRING => Some(t),
        _ => None,
    })
}

/// What the attributes of a test say (`https://github.com/tsootr/reference/blob/main/testing.md`,
/// attributes of tests).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TestAttrs {
    /// Why it isn't run.
    pub skip: Option<String>,
    pub only: bool,
    pub slow: bool,
    pub integration: bool,
    pub timeout: Option<Duration>,
    /// How many times it runs again after a failure.
    pub retries: u32,
    /// For how many inputs a property test runs.
    pub cases: Option<u32>,
}

/// Reads the attributes of `test`. Those with a wrong value are added to
/// `wrong` (`E1301`).
pub fn test_attrs(file: FileId, test: Node, wrong: &mut Vec<Diagnostic>) -> TestAttrs {
    let mut out = TestAttrs::default();
    for a in attr_nodes(test) {
        let Some((name, at)) = attr_name(file, a) else {
            continue;
        };
        let (label, value) = attr_value(a);
        let literal = |k| {
            let tokens = value.into_iter().flat_map(|v| v.children());
            let mut tokens = tokens.filter_map(|c| match c {
                Element::Token(t) => Some(t),
                _ => None,
            });
            tokens.find(|t| t.kind() == k).map(|t| t.text())
        };
        let text = |t: &str| Some(syntax::literal::text(t)).filter(|t| !t.trim().is_empty());
        let plain = value.is_none();
        let (ok, form) = match &*name {
            "skip" => {
                let plain_text = value.filter(|v| v.child_nodes().next().is_none());
                out.skip = plain_text.and_then(|v| text(v.text().trim()));
                (label.is_none() && out.skip.is_some(), "(\"reason\")")
            }
            "only" => {
                out.only = true;
                (plain, "")
            }
            "slow" => {
                out.slow = true;
                (plain, "")
            }
            "integration" => {
                out.integration = true;
                (plain, "")
            }
            "deterministic" => (plain, ""),
            "timeout" => {
                let t = literal(K::DURATION).and_then(syntax::literal::duration);
                let t = t.and_then(|n| u64::try_from(n).ok()).filter(|n| *n > 0);
                out.timeout = t.map(Duration::from_nanos);
                (label.is_none() && t.is_some(), "(5s)")
            }
            "flaky" => {
                let n = literal(K::INT).and_then(syntax::literal::int);
                let n = n.and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0);
                out.retries = n.unwrap_or(0);
                (label == Some("retries") && n.is_some(), "(retries: 2)")
            }
            "cases" => {
                let n = literal(K::INT).and_then(syntax::literal::int);
                out.cases = n.and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0);
                (label.is_none() && out.cases.is_some(), "(1000)")
            }
            _ => continue,
        };
        if !ok {
            let msg = format!("`@{name}` is written `@{name}{form}`");
            wrong.push(Diagnostic::error(codes::E1301, at, msg));
        }
    }
    out
}

/// The value of an attribute, `@name(value)` or `name: value` in a block,
/// and the label it has in `@name(label: value)`.
pub(crate) fn attr_value<'t>(a: Node<'t>) -> (Option<&'t str>, Option<Node<'t>>) {
    let Some(arg) = a.child_nodes().next() else {
        return (None, None);
    };
    if arg.kind() != K::ATTR_ARG {
        return (None, Some(arg));
    }
    let label = arg.children().find_map(|c| match c {
        Element::Token(t) if t.kind() == K::IDENT => Some(t.text()),
        _ => None,
    });
    (label, arg.child_nodes().last())
}

/// Query: the errors of the declarations of the tests of a package.
#[derive(Debug)]
pub struct TestChecks;
impl Query for TestChecks {
    type Key = Pkg;
    type Value = Rc<Vec<Diagnostic>>;
    const NAME: &'static str = "test_checks";

    fn execute(db: &Db, pkg: &Pkg) -> Self::Value {
        let mut out = Vec::new();
        let tree = db.get::<Modules>(pkg);
        for module in &tree.modules {
            let mut seen: HashMap<String, Span> = HashMap::new();
            for &file in module.files.iter().chain(&module.test_files) {
                let parsed = db.get::<ParseFile>(&file);
                each_test(parsed.parse.root(), &mut |name, t| {
                    let at = name_token(t.node).map_or(t.node.range(), |t| t.range());
                    let at = Span::new(file, at.0, at.1);
                    if let Some(first) = seen.get(&name) {
                        let msg = format!("two tests of this module are named \"{name}\"");
                        out.push(
                            Diagnostic::error(codes::E1210, at, msg)
                                .secondary(*first, "the other test")
                                .help("give one of them another name"),
                        );
                    } else {
                        seen.insert(name, at);
                    }
                    test_attrs(file, t.node, &mut out);
                    needs_integration(file, t.node, &mut out);
                    unknown_capabilities(db, file, t.node, &mut out);
                });
                others_in_groups(file, parsed.parse.root(), &mut out);
            }
        }
        Rc::new(out)
    }
}

/// `E0002`: a group has only tests, functions and other groups.
fn others_in_groups(file: FileId, node: Node, out: &mut Vec<Diagnostic>) {
    for g in node.child_nodes().filter(|n| n.kind() == K::TEST_GROUP) {
        for n in g.child_nodes() {
            if !matches!(
                n.kind(),
                K::TEST_DECL | K::TEST_GROUP | K::FN_DECL | K::ATTRIBUTE | K::ERROR
            ) {
                let (lo, hi) = n.range();
                let msg = "a `test group` has only tests, functions and other groups";
                let d = Diagnostic::error(codes::E0002, Span::new(file, lo, hi), msg);
                out.push(d.help("declare it outside of the group"));
            }
        }
        others_in_groups(file, g, out);
    }
}

/// `E0125`: an integration test holds the real implementations, which only the
/// standard capabilities have.
fn unknown_capabilities(db: &Db, file: FileId, test: Node, out: &mut Vec<Diagnostic>) {
    let clause = test.child_nodes().find(|n| n.kind() == K::WITH_CLAUSE);
    let Some(with) = clause else { return };
    let known = crate::lower::std_capabilities(db);
    // Its other mistakes are reported with the body.
    let named = crate::lower::Lower::in_body(db, file).capabilities(with);
    let at = name_token(test).map_or(test.range(), |t| t.range());
    for cap in named.iter().filter(|c| !known.contains(c)) {
        let msg = format!("the system has no `{}` that a test could hold", cap.name);
        let help = format!("provide it with `using {} = … {{ … }}`", cap.name);
        let d = Diagnostic::error(codes::E0125, Span::new(file, at.0, at.1), msg);
        out.push(d.help(help));
    }
}

/// `E1003`: a test holds a capability only when it is an integration test.
fn needs_integration(file: FileId, test: Node, out: &mut Vec<Diagnostic>) {
    let clause = test.child_nodes().find(|n| n.kind() == K::WITH_CLAUSE);
    let Some(with) = clause else { return };
    if attrs_of(file, test).iter().any(|a| a.name == "integration") {
        return;
    }
    let (lo, hi) = with.range();
    out.push(
        Diagnostic::error(
            codes::E1003,
            Span::new(file, lo, hi),
            "only an `@integration` test can hold a capability",
        )
        .help("provide a fake with `using`, or mark the test with `@integration`"),
    );
}
