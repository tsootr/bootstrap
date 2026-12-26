//! What a `fails` clause names has to be an error (`https://github.com/tsootr/reference/blob/main/errors.md`,
//! error types).

use crate::check::{Answer, Checker};
use crate::lower::{Expect, Lower, generic_names, is_type_node, subst, written_args};
use crate::ty::{Ty, TyKind, display, pool};
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::{Db, Query};
use resolve::{Modules, ParseFile, Pkg};
use std::rc::Rc;
use syntax::{Node, SyntaxKind as K};

/// Query: the types in the `fails` clauses of a package, and in the error sets
/// of its `Result<T, A, B>`, that don't implement `Error` (`E0604`). One that depends on a type parameter is left out.
#[derive(Debug)]
pub struct FailsChecks;
impl Query for FailsChecks {
    type Key = Pkg;
    type Value = Rc<Vec<Diagnostic>>;
    const NAME: &'static str = "fails_checks";

    fn execute(db: &Db, pkg: &Pkg) -> Self::Value {
        let mut out = Vec::new();
        for m in &db.get::<Modules>(pkg).modules {
            for &file in m.files.iter().chain(&m.test_files) {
                let parsed = db.get::<ParseFile>(&file);
                walk(db, file, parsed.parse.root(), &mut Vec::new(), &mut out);
            }
        }
        Rc::new(out)
    }
}

fn walk(db: &Db, file: FileId, n: Node, generics: &mut Vec<Rc<str>>, out: &mut Vec<Diagnostic>) {
    let outer = generics.len();
    generics.extend(generic_names(n).into_iter().map(|(name, _)| name));
    let errors: Vec<Node> = match n.kind() {
        K::FAILS_CLAUSE => n.child_nodes().filter(|t| is_type_node(t.kind())).collect(),
        k if is_type_node(k) => set_of_result(db, file, n, generics),
        _ => Vec::new(),
    };
    for t in errors {
        let mut l = Lower::new(db, file);
        l.generics = generics.clone();
        // Its own errors are reported with the declaration.
        let ty = l.lower(t, Expect::Fails);
        let p = pool(db);
        let known: Vec<_> = generics.iter().map(|g| (g.clone(), Ty::UNIT)).collect();
        if p.of_param(ty) || subst(&p, ty, &known) != ty {
            continue;
        }
        check(db, file, ty, t, out);
    }
    for c in n.child_nodes() {
        walk(db, file, c, generics, out);
    }
    generics.truncate(outer);
}

/// The errors `A` and `B` of a type `Result<T, A, B>`.
fn set_of_result<'t>(db: &Db, file: FileId, n: Node<'t>, generics: &[Rc<str>]) -> Vec<Node<'t>> {
    let args = n.child_nodes().find(|c| c.kind() == K::TYPE_ARGS);
    let args: Vec<Node> = args.into_iter().flat_map(written_args).collect();
    if args.len() < 3 {
        return Vec::new();
    }
    let mut l = Lower::new(db, file);
    l.generics = generics.to_vec();
    let ty = l.lower(n, Expect::Type);
    match pool(db).kind(ty) {
        TyKind::Adt(item, _) if item.pkg == Pkg::Std && &*item.name == "Result" => {
            args[1..].to_vec()
        }
        _ => Vec::new(),
    }
}

fn check(db: &Db, file: FileId, ty: Ty, node: Node, out: &mut Vec<Diagnostic>) {
    let p = pool(db);
    if let TyKind::ErrorSet(all) = p.kind(ty) {
        return all.iter().for_each(|t| check(db, file, *t, node, out));
    }
    if ty == Ty::ERROR || ty == Ty::NEVER {
        return;
    }
    let mut c = Checker::new(db, file);
    let ty = c.normalize(ty);
    let error = c.lang_trait("Error", &[]);
    if error.is_none_or(|e| c.implements(ty, e) != Answer::No) {
        return;
    }
    let (lo, hi) = node.range();
    let name = display(db, ty);
    let msg = format!("`{name}` doesn't implement `Error`");
    let help = "use a type of your own with `@derive(Error, Debug)` and a message";
    out.push(
        Diagnostic::error(codes::E0604, Span::new(file, lo, hi), msg)
            .note("a function can fail only with errors")
            .help(help),
    );
}
