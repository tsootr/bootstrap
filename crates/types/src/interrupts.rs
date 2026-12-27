//! `@interrupt`: the functions that an interrupt enters
//! (`https://github.com/tsootr/reference/blob/main/system-layer.md`, interrupts;
//! `E1908`).

use crate::attrs::{attr_name, attr_nodes};
use crate::fnref::FnRef;
use crate::signature::FnSig;
use crate::system::is_sys;
use crate::{Convention, Scalar, Ty, TyKind, pool};
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::Db;
use syntax::{Node, SyntaxKind as K};

const NAME: &str = "interrupt";

/// Where the attribute is on a declaration.
pub(crate) fn marked(file: FileId, node: Node) -> Option<Span> {
    let a = attr_nodes(node).find(|a| attr_name(file, *a).is_some_and(|(n, _)| n == NAME))?;
    let (lo, hi) = a.range();
    Some(Span::new(file, lo, hi))
}

/// `E1908`: what is wrong with a function that has the attribute.
pub(crate) fn check(db: &Db, sig: &FnSig, out: &mut Vec<Diagnostic>) {
    let never_fails = sig.fails == Ty::NEVER || sig.fails == Ty::ERROR;
    let why = if sig.comptime {
        "is a `comptime fn`"
    } else if !sig.generics.is_empty() {
        "has type parameters"
    } else if !sig.caps.is_empty() {
        "has a `with` clause"
    } else if !never_fails {
        "has a `fails` clause"
    } else if !fits(db, sig) {
        "has other parameters or another result"
    } else {
        return;
    };
    let msg = format!("no interrupt can enter `{}`: it {why}", sig.name);
    let help = "write `@interrupt fn on_event(at: sys.Interrupted) -> ()`, with `code: UInt` as \
                a second parameter when the processor gives an error code";
    out.push(Diagnostic::error(codes::E1908, sig.name_span, msg).help(help));
}

fn fits(db: &Db, sig: &FnSig) -> bool {
    let plain = |p: &crate::signature::Param| p.passing() == Convention::Read && !p.has_default;
    if sig.receiver.is_some() || !sig.params.iter().all(plain) {
        return false;
    }
    let kind = |t: Ty| pool(db).kind(t);
    // Another error says what is wrong with an unknown type.
    let is_at = |t: Ty| match kind(t) {
        TyKind::Adt(i, _) => &*i.name == "Interrupted" && is_sys(db, i.pkg, i.module),
        _ => t == Ty::ERROR,
    };
    let is_code = |t: Ty| t == Ty::ERROR || matches!(kind(t), TyKind::Scalar(Scalar::UInt64));
    let params = match &sig.params[..] {
        [at] => is_at(at.ty),
        [at, code] => is_at(at.ty) && is_code(code.ty),
        _ => false,
    };
    params && [Ty::UNIT, Ty::NEVER, Ty::ERROR].contains(&sig.ret)
}

/// `E1908`: the attribute on something else than a function of a module.
pub(crate) fn misplaced(file: FileId, node: Node, out: &mut Vec<Diagnostic>) {
    if node.kind() != K::FN_DECL || node.around().len() == 1 {
        return;
    }
    if let Some(at) = marked(file, node) {
        let msg = "an interrupt can only enter a function of a module";
        out.push(
            Diagnostic::error(codes::E1908, at, msg).help("declare it outside of other blocks"),
        );
    }
}

/// Whether this is `interrupt_entry` of `std/sys`.
pub(crate) fn is_entry(db: &Db, f: &FnRef) -> bool {
    matches!(f, FnRef::Item(i) if &*i.name == "interrupt_entry" && is_sys(db, i.pkg, i.module))
}

/// Whether an interrupt can enter `f`.
pub(crate) fn has_mark(db: &Db, f: &FnRef) -> bool {
    matches!(f, FnRef::Item(i) if crate::attrs::names(db, i).iter().any(|n| n == NAME))
}
