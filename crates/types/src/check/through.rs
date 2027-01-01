//! Reading through `SinglePtr`, `SharedPtr` and `SyncSharedPtr`: where a `T` is only read, one of
//! them is accepted (`https://github.com/tsootr/reference/blob/main/memory.md`, reading through).

use super::expr::{exprs, strip};
use super::{Answer, Checker};
use crate::infer::VarKind;
use crate::ty::{Ty, TyKind};
use base::diag::{Diagnostic, codes};
use resolve::Pkg;
use syntax::{Node, SyntaxKind as K};

impl Checker<'_> {
    /// The type inside `ty` when it is `SinglePtr`, `SharedPtr` or `SyncSharedPtr`.
    pub(crate) fn wrapped(&self, ty: Ty) -> Option<Ty> {
        match self.kind(self.infer.shallow(ty)) {
            TyKind::Adt(i, args)
                if i.pkg == Pkg::Std
                    && matches!(&*i.name, "SinglePtr" | "SharedPtr" | "SyncSharedPtr") =>
            {
                Some(self.infer.shallow(args[0]))
            }
            _ => None,
        }
    }

    pub(crate) fn unwrap_all(&self, mut ty: Ty) -> Ty {
        while let Some(t) = self.wrapped(ty) {
            ty = t;
        }
        ty
    }

    /// Reads `node`, of type `ty`, through one wrapper, if it is one.
    pub(crate) fn step_through(&mut self, node: Node, ty: Ty) -> Option<Ty> {
        let inside = self.wrapped(ty)?;
        let shared = self.as_lang(ty, "SinglePtr").is_none().then_some(ty);
        let id = strip(node).id();
        match self.through.iter_mut().rev().find(|t| t.0 == id) {
            Some(t) => {
                t.1 += 1;
                t.2 = t.2.or(shared);
            }
            None => self.through.push((id, 1, shared)),
        }
        Some(inside)
    }

    /// Reads `node`, of type `ty`, through every wrapper.
    pub(crate) fn peel(&mut self, node: Node, mut ty: Ty) -> Ty {
        while let Some(t) = self.step_through(node, ty) {
            ty = t;
        }
        ty
    }

    /// The type of `node`, whose value is only read, without wrappers.
    pub(crate) fn read(&mut self, node: Node, expected: Option<Ty>) -> Ty {
        let ty = self.expr(node, expected);
        self.peel(node, ty)
    }

    /// How many wrappers `found` is read through until its value converts to
    /// `expected`: none when no value inside does.
    fn converts_after(&mut self, found: Ty, expected: Ty) -> u32 {
        let (mut at, mut steps) = (found, 0);
        loop {
            let snap = self.infer.snapshot();
            let fits = self.converts(at, expected);
            self.infer.rollback(snap);
            if fits {
                return steps;
            }
            match self.wrapped(at) {
                Some(t) => (at, steps) = (t, steps + 1),
                None => return 0,
            }
        }
    }

    /// Whether `found` converts to `expected`, another type, or may do so
    /// once more types are known. It may bind variables.
    fn converts(&mut self, found: Ty, expected: Ty) -> bool {
        if let TyKind::Dyn(traits) = self.kind(self.infer.shallow(expected)) {
            let needs = self.dyn_needs(found, &traits);
            return needs
                .into_iter()
                .all(|(ty, trait_)| self.has_behind(ty, trait_) != Answer::No);
        }
        if let Some(args) = self.as_lang(expected, "Option") {
            return self.as_lang(found, "Option").is_none()
                && (self.infer.unify(found, args[0]) || self.converts(found, args[0]));
        }
        self.convert_fn(found, expected)
    }

    /// Checks `node`, whose value is only read or changed in place, against
    /// `expected`.
    pub(crate) fn check_read(&mut self, node: Node, expected: Ty) -> Ty {
        let mut found = self.expr(node, Some(expected));
        let mut steps = 0;
        let mut inside = found;
        // The parameter may want the wrapper itself.
        if self.infer.var_kind(self.infer.shallow(expected)) != Some(VarKind::Any) {
            loop {
                let snap = self.infer.snapshot();
                let fits = self.infer.unify(inside, expected);
                self.infer.rollback(snap);
                if fits {
                    break;
                }
                match self.wrapped(inside) {
                    Some(t) => (inside, steps) = (t, steps + 1),
                    None => {
                        steps = self.converts_after(found, expected);
                        break;
                    }
                }
            }
        }
        for _ in 0..steps {
            found = self.step_through(node, found).expect("found above");
        }
        self.coerce(found, expected, self.span(node))
    }

    /// Checks `node`, the argument of a `mut` parameter of type `expected`.
    /// A conversion makes a new value, and the parameter may be given any
    /// value of its type, so the variable must have that type already
    /// (`https://github.com/tsootr/reference/blob/main/memory.md`, parameter conventions).
    pub(crate) fn check_mut(&mut self, node: Node, expected: Ty) -> Ty {
        let mut found = self.expr(node, Some(expected));
        if matches!(self.kind(self.infer.shallow(found)), TyKind::Never) {
            return expected;
        }
        let (whole, mut steps) = (found, 0);
        loop {
            let snap = self.infer.snapshot();
            if self.infer.unify(found, expected) {
                break;
            }
            self.infer.rollback(snap);
            match self.wrapped(found) {
                Some(t) => (found, steps) = (t, steps + 1),
                None => return self.not_converted(node, whole, expected),
            }
        }
        let mut at = whole;
        for _ in 0..steps {
            at = self.step_through(node, at).expect("found above");
        }
        expected
    }

    /// `E0201`: the argument `node` of a `mut` parameter has another type.
    fn not_converted(&mut self, node: Node, found: Ty, expected: Ty) -> Ty {
        let kind = self.kind(self.infer.shallow(expected));
        let converts = matches!(kind, TyKind::Dyn(_) | TyKind::Fn(..))
            || self.as_lang(expected, "Option").is_some();
        let (want, found) = (self.show(expected), self.show(found));
        let msg = format!("expected {want}, found {found}");
        let mut d = Diagnostic::error(codes::E0201, self.span(node), msg);
        if converts {
            d = d
                .note("a `mut` argument is changed in place, so it isn't converted")
                .help(format!("declare the variable with the type {want}"));
        }
        self.push(d)
    }

    /// Whether a part of the place `node` was read through `SharedPtr` or `SyncSharedPtr`,
    /// so that it can't change (`E0120`). Reports it.
    pub(crate) fn check_not_shared(&mut self, node: Node) -> bool {
        if self.through.is_empty() {
            return false;
        }
        let mut at = Some(strip(node));
        while let Some(n) = at {
            let shared = self.through.iter().find(|t| t.0 == n.id());
            if let Some(ty) = shared.and_then(|t| t.2) {
                self.shared(n, ty);
                return true;
            }
            at = match n.kind() {
                K::FIELD_EXPR | K::INDEX_EXPR | K::PREFIX_EXPR => {
                    exprs(n).first().map(|e| strip(*e))
                }
                _ => None,
            };
        }
        false
    }

    /// `E0120`: the value of `node`, a wrapper of type `ty`, is shared.
    pub(crate) fn shared(&mut self, node: Node, ty: Ty) {
        let name = if self.as_lang(ty, "SharedPtr").is_some() {
            "SharedPtr"
        } else {
            "SyncSharedPtr"
        };
        let text = node.text().trim();
        let msg =
            format!("the value in `{text}` is shared, so it can't be changed through `{name}`");
        let cell = if name == "SharedPtr" {
            "CheckedPtr"
        } else {
            "Mutex"
        };
        let d = Diagnostic::error(codes::E0120, self.span(node), msg).help(format!(
            "change it in `make_mut(…)`, or keep it in a `{cell}`: `{name}<{cell}<T>>`"
        ));
        self.push(d);
    }
}
