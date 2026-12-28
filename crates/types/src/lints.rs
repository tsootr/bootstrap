//! The lints that look at declarations and syntax
//! (`https://github.com/tsootr/reference/blob/main/cli.md`, lints). Those about variables are in `sir`.

use crate::exposed::{declared, less};
use crate::shape::{fields, variants};
use crate::signature::{FnSig, ItemSignature, ModuleImpls, SigKind};
use crate::ty::{ItemRef, Ty, TyKind, pool};
use base::diag::Diagnostic;
use base::source::{FileId, Span};
use db::{Db, Query};
use resolve::items::Vis;
use resolve::lints::{COMMITTED_ONLY, LARGE_PLAIN, PUB_ERROR_TYPE, UNCHECKED_BLOCK, UNUSED_LABEL};
use resolve::{ModuleItems, Modules, PackageManifest, ParseFile, Pkg};
use std::rc::Rc;
use syntax::{Node, SyntaxKind as K};

/// The largest size of a type with `@derive(Plain)`, in bytes.
const PLAIN_LIMIT: u64 = 64;

/// Query: what the lints of this module find in a package.
#[derive(Debug)]
pub struct LintChecks;
impl Query for LintChecks {
    type Key = Pkg;
    type Value = Rc<Vec<Diagnostic>>;
    const NAME: &'static str = "lint_checks";

    fn execute(db: &Db, pkg: &Pkg) -> Self::Value {
        let mut out = Vec::new();
        for module in &db.get::<Modules>(pkg).modules {
            for &file in module.files.iter().chain(&module.test_files) {
                let parsed = db.get::<ParseFile>(&file);
                walk(db, file, parsed.parse.root(), &mut out);
            }
        }
        if is_library(db, *pkg) {
            for (i, module) in db.get::<Modules>(pkg).modules.iter().enumerate() {
                if !module.is_outside() {
                    public_errors(db, *pkg, i as u32, &mut out);
                }
            }
        }
        Rc::new(out)
    }
}

/// Whether other packages use this one: it has a `tsootr.toml`, and no
/// program.
fn is_library(db: &Db, pkg: Pkg) -> bool {
    let Pkg::Local(n) = pkg else {
        return true;
    };
    let manifest = db.get::<PackageManifest>(&n);
    let modules = 0..db.get::<Modules>(&pkg).modules.len() as u32;
    let has_main = |m| {
        let items = db.get::<ModuleItems>(&(pkg, m));
        items.find("main").is_some()
    };
    manifest.file.is_some()
        && manifest.manifest.bins.is_empty()
        && !modules.into_iter().any(has_main)
}

/// The public functions of a module that fail with any error. A method that
/// implements a trait fails as the trait says.
fn public_errors(db: &Db, pkg: Pkg, module: u32, out: &mut Vec<Diagnostic>) {
    let mut look = |f: &FnSig, vis: Vis| {
        if vis != Vis::Pub || !is_any_error(db, f.fails) {
            return;
        }
        let msg = format!("`{}` is public, and its error can be anything", f.name);
        let d = Diagnostic::warning(PUB_ERROR_TYPE, f.name_span, msg);
        out.push(d.help("name the error types after `fails`, so that callers can tell them apart"));
    };
    for i in &db.get::<ModuleItems>(&(pkg, module)).items {
        let name = i.decl.name.clone();
        match &db.get::<ItemSignature>(&ItemRef { pkg, module, name }).kind {
            SigKind::Fn(f) => look(f, i.decl.vis),
            SigKind::Trait { methods, .. } => methods.iter().for_each(|f| look(f, i.decl.vis)),
            _ => {}
        }
    }
    for imp in &db.get::<ModuleImpls>(&(pkg, module)).impls {
        if let TyKind::Adt(owner, _) = pool(db).kind(imp.self_ty)
            && imp.trait_.is_none()
        {
            let owner = declared(db, &owner).map_or(Vis::Module, |d| d.vis);
            imp.methods.iter().for_each(|f| look(f, less(owner, f.vis)));
        }
    }
}

/// Whether `fails` is the type `Error`, alone or beside others.
fn is_any_error(db: &Db, fails: Ty) -> bool {
    let is_error = |t: &Ty| match pool(db).kind(*t) {
        TyKind::Trait(item, _) => item.pkg == Pkg::Std && &*item.name == "Error",
        _ => false,
    };
    match pool(db).kind(fails) {
        TyKind::Dyn(all) => all.iter().any(is_error),
        TyKind::ErrorSet(all) => all.iter().any(|t| is_any_error(db, *t)),
        _ => false,
    }
}

fn walk(db: &Db, file: FileId, node: Node, out: &mut Vec<Diagnostic>) {
    for n in node.child_nodes() {
        match n.kind() {
            K::LABEL => unused_label(file, node, n, out),
            K::STRUCT_DECL | K::ENUM_DECL => large_plain(db, file, n, out),
            K::ATTRIBUTE => only(file, n, out),
            K::BENCH_DECL => unchecked(file, n, "bench", out),
            K::FUZZ_DECL => unchecked(file, n, "fuzz", out),
            _ => {}
        }
        walk(db, file, n, out);
    }
}

/// Whether a `break` or a `continue` in `node` names `label`: `break name`,
/// `break name value` or `continue name`.
fn jumps_to(node: Node, label: &str) -> bool {
    node.child_nodes().any(|n| {
        let named = |e: Node| e.kind() == K::NAME_REF && e.text().trim() == label;
        let jump = matches!(n.kind(), K::BREAK_EXPR | K::CONTINUE_EXPR);
        let word = || n.tokens().any(|t| t.text() == label);
        jump && (n.child_nodes().next().is_some_and(named) || word()) || jumps_to(n, label)
    })
}

/// A block that only the parser reads until its command is built.
fn unchecked(file: FileId, node: Node, word: &str, out: &mut Vec<Diagnostic>) {
    let first = node.tokens().find(|t| t.text() == word);
    let Some(at) = first.map(|t| t.range()) else {
        return;
    };
    let msg = format!("this `{word}` block isn't checked or run yet");
    let d = Diagnostic::warning(UNCHECKED_BLOCK, Span::new(file, at.0, at.1), msg);
    out.push(d.help(format!("`tsootr {word}` is planned")));
}

/// A label that nothing in its loop `whole` names.
fn unused_label(file: FileId, whole: Node, label: Node, out: &mut Vec<Diagnostic>) {
    let Some(name) = label.tokens().find(|t| t.kind() == K::IDENT) else {
        return;
    };
    if jumps_to(whole, name.text()) {
        return;
    }
    let (lo, hi) = name.range();
    let msg = format!("no `break` or `continue` uses the label `{}`", name.text());
    let d = Diagnostic::warning(UNUSED_LABEL, Span::new(file, lo, hi), msg);
    out.push(d.help("remove the label"));
}

/// `@only` on a test, which stays in the code by mistake.
fn only(file: FileId, attr: Node, out: &mut Vec<Diagnostic>) {
    if let Some((_, at)) = crate::attrs::attr_name(file, attr).filter(|(n, _)| n == "only") {
        let msg = "with `@only`, the other tests of the package don't run";
        out.push(Diagnostic::warning(COMMITTED_ONLY, at, msg).help("remove `@only`"));
    }
}

/// A type with `@derive(Plain)` that is large, although it is copied
/// without a word.
fn large_plain(db: &Db, file: FileId, node: Node, out: &mut Vec<Diagnostic>) {
    let derives = crate::traits::derive_names(file, node);
    let Some((_, at)) = derives.iter().find(|(n, _)| n == "Plain") else {
        return;
    };
    let Some(name) = crate::builtins::item_name(node) else {
        return;
    };
    // The size of a generic type isn't known.
    let generic = node.child_nodes().any(|c| c.kind() == K::GENERIC_PARAMS);
    let owner = crate::lower::Lower::new(db, file).scope.owner;
    let Some(owner) = owner.filter(|_| !generic) else {
        return;
    };
    let item = ItemRef {
        pkg: owner.pkg,
        module: owner.module,
        name: name.text().into(),
    };
    let ty = pool(db).intern(TyKind::Adt(item, [].into()));
    let Some((size, _)) = plain_size(db, ty, 0) else {
        return;
    };
    if size > PLAIN_LIMIT {
        let msg = format!(
            "`{}` has {size} bytes, and a type with `@derive(Plain)` has at most {PLAIN_LIMIT}",
            name.text()
        );
        let d = Diagnostic::warning(LARGE_PLAIN, *at, msg);
        out.push(d.help("use `@derive(Copy)`, so that each copy is written with `.copy()`"));
    }
}

/// The size and the alignment of a plain type, by the rules of
/// `docs/internals/specs/lir.md` (layout of values). `None` when it isn't plain
/// or its size isn't known.
fn plain_size(db: &Db, ty: Ty, depth: usize) -> Option<(u64, u64)> {
    if depth > 32 {
        return None;
    }
    let up = |n: u64, align: u64| n.next_multiple_of(align);
    // Fields are ordered by alignment, so that nothing is between them.
    let product = |tys: &[Ty]| {
        tys.iter().try_fold((0, 1), |(size, align), t| {
            let (s, a) = plain_size(db, *t, depth + 1)?;
            Some((u64::checked_add(size, s)?, u64::max(align, a)))
        })
    };
    match pool(db).kind(ty) {
        TyKind::Never => return Some((0, 1)),
        TyKind::Scalar(s) => {
            let size = u64::from(s.size());
            return Some((size, size.clamp(1, 8)));
        }
        TyKind::Array(item, n) => {
            let n = pool(db).length(n)?;
            let (size, align) = plain_size(db, item, depth + 1)?;
            return Some((size.checked_mul(n)?, align));
        }
        TyKind::Tuple(_) | TyKind::Adt(..) => {}
        _ => return None,
    }
    if let Some(fs) = fields(db, ty) {
        let tys: Vec<Ty> = fs.iter().map(|f| f.1).collect();
        let (size, align) = product(&tys)?;
        return Some((up(size, align), align));
    }
    let vs = variants(db, ty)?;
    let tag = match vs.len() {
        0..=0x100 => 1,
        0x101..=0x10000 => 2,
        _ => 4,
    };
    let (mut most, mut align) = (0, tag);
    for (_, tys) in &vs {
        let (s, a) = product(tys)?;
        (most, align) = (most.max(s), align.max(a));
    }
    Some((up(up(tag, align) + most, align), align))
}
