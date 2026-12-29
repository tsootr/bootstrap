//! The assertions of tests (`https://github.com/tsootr/reference/blob/main/testing.md`, assertions). They
//! are functions of the prelude that only tests see. Two of them take a
//! pattern, and have rules of their own.

use super::pat::{Ctor, Pat, is_pat};
use super::{Checker, Local, LocalKind};
use crate::lower::{Found, item_in, prelude_module};
use crate::ty::{Ty, TyKind};
use base::diag::{Diagnostic, codes};
use syntax::{Element, Node, SyntaxKind as K};

/// Every assertion.
pub const NAMES: &[&str] = &[
    "expect",
    "expect_approx",
    "expect_contains",
    "expect_eq",
    "expect_err",
    "expect_match",
    "expect_ne",
    "expect_none",
    "expect_ok",
    "expect_panics",
    "expect_snapshot",
    "expect_some",
    "require",
];

/// Those whose arguments can be failing calls, without `try`.
pub(crate) const CAPTURES: &[&str] = &["expect_eq", "expect_ne", "expect_ok"];

impl Checker<'_> {
    /// The assertion `name`, in the code of a test.
    pub(crate) fn assertion(&self, name: &str) -> Option<Found> {
        if !self.asserts || !NAMES.contains(&name) {
            return None;
        }
        let module = prelude_module(self.db, name)?;
        let (item, kind) = item_in(self.db, resolve::Pkg::Std, module, name)?;
        Some(Found::Item(item, kind))
    }

    /// The type of `e`, an argument of an assertion: a `Result` for a call
    /// that can fail.
    pub(crate) fn captured(&mut self, e: Node, want: Option<Ty>) -> Ty {
        let callee = e.child_nodes().next().map_or("", |c| c.text().trim());
        // `ok(5)` is a value, not a call that can fail.
        if e.kind() != K::CALL_EXPR || matches!(callee, "ok" | "err" | "some") {
            return self.expr(e, want);
        }
        let mark = self.raised.len();
        // The call gives what is inside the `Result`.
        let inner = want.map(|w| self.infer.shallow(w));
        let inner = inner.and_then(|w| match self.as_lang(w, "Result") {
            Some(args) => Some(args[0]),
            None => (self.infer.var_kind(w).is_none()).then_some(w),
        });
        let lost = std::mem::replace(&mut self.lost_error, false);
        let ok = self.expr(e, inner);
        let lost = std::mem::replace(&mut self.lost_error, lost);
        let raised = self.take_raised(mark);
        if lost {
            return Ty::ERROR;
        }
        if raised.is_empty() {
            return ok;
        }
        let set: Vec<Ty> = raised.iter().map(|r| r.set).collect();
        let set = self.infer.pool.error_set(set);
        let ty = self.lang_ty("Result", &[ok, set]);
        self.note_ty(e, ty);
        if let Some(f) = &mut self.facts {
            f.captured.push((e.id(), self.infer.pool.members(set)));
        }
        ty
    }

    /// Whether `callee` is an assertion whose second argument is a pattern.
    pub(crate) fn takes_pattern(&self, callee: Node) -> bool {
        let name = callee.text().trim();
        callee.kind() == K::NAME_REF
            && self.asserts
            && matches!(name, "expect_err" | "expect_match")
            && self.lookup_local(name).is_none()
            && self.lower.find(name).is_none()
    }

    /// `expect_err(call, pattern)` and `expect_match(value, pattern)`.
    pub(crate) fn pattern_assertion(&mut self, callee: Node, args: Option<Node>) -> Ty {
        let name = callee.text().trim();
        let list = args.into_iter().flat_map(|a| a.child_nodes());
        let is_named = |a: &Node| {
            let is_colon = |c| matches!(c, Element::Token(t) if t.kind() == K::COLON);
            a.children().any(is_colon)
        };
        let list = list.filter(|a| a.kind() == K::ARG && !is_named(a));
        let list: Vec<Node> = list.filter_map(|a| a.child_nodes().last()).collect();
        let [e, p] = list[..] else {
            let msg = format!("`{name}` takes a value and a pattern");
            return self.err(codes::E0203, self.span(callee), msg);
        };
        if !is_pat(p.kind()) {
            return Ty::ERROR;
        }
        let ty = self.captured(e, None);
        let ty = self.infer.shallow(ty);
        let mut names = Vec::new();
        if name == "expect_match" {
            names = self.test(p, ty, LocalKind::Val).1;
        } else if let Some(args) = self.as_lang(ty, "Result") {
            let error = self.error_pattern(p, args[1], &mut names);
            // `err` is the second variant of `Result`.
            let whole = Pat::Ctor(Ctor::Variant(1), vec![error]);
            self.note_pat(p, ty, &whole);
        } else if !matches!(self.kind(ty), TyKind::Error) {
            let msg = format!("this can't fail: it is {}", self.show(ty));
            let d = Diagnostic::error(codes::E0201, self.span(e), msg);
            self.push(d.help("`expect_err` takes a call that can fail, or a `Result`"));
        }
        // They are new variables, as in every pattern, but no code can use them. So a later use
        // is an unknown name, and not one that has ended.
        self.scopes.push(Vec::new());
        for l in names {
            self.declare(l);
        }
        self.scopes.pop();
        Ty::UNIT
    }

    /// The pattern `p` for an error of the set `set`: like the arm of a
    /// `catch`, it can name one of its types. Its names go to `out`.
    fn error_pattern(&mut self, p: Node, set: Ty, out: &mut Vec<Local>) -> Pat {
        let set = self.infer.resolve(set);
        let members = self.infer.pool.members(set);
        let [_, _, ..] = members[..] else {
            if self.named_member(p, &members).is_some() {
                return Pat::Wild;
            }
            let is_name = matches!(p.kind(), K::IDENT_PAT | K::VARIANT_PAT);
            if is_name && self.arm_target(p, &members).is_none() && !super::fails::takes_rest(p) {
                self.no_such_error(p, &members);
                return Pat::Wild;
            }
            let (pat, names) = self.test(p, set, LocalKind::Val);
            out.extend(names);
            return pat;
        };
        if p.kind() == K::OR_PAT {
            let mut alts = Vec::new();
            let mut first: Option<Vec<Local>> = None;
            for a in p.child_nodes().filter(|n| is_pat(n.kind())) {
                let mut names = Vec::new();
                alts.push(self.error_pattern(a, set, &mut names));
                match &first {
                    None => first = Some(names),
                    Some(f) => self.same_names(f, &names, self.span(a)),
                }
            }
            out.extend(first.unwrap_or_default());
            return Pat::Or(alts);
        }
        match self.arm_target(p, &members) {
            Some(i) => {
                let inside = match self.named_member(p, &members) {
                    Some(_) => Pat::Wild,
                    None => {
                        let (pat, names) = self.test(p, members[i], LocalKind::Val);
                        out.extend(names);
                        pat
                    }
                };
                Pat::Ctor(Ctor::Variant(i), vec![inside])
            }
            None if super::fails::takes_rest(p) => Pat::Wild,
            None => {
                self.no_such_error(p, &members);
                Pat::Wild
            }
        }
    }
}
