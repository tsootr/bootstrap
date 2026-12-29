//! Contracts: their bodies, the clauses of functions and the invariants of
//! types (`https://github.com/tsootr/reference/blob/main/contracts.md`).

use super::caps::CapOwner;
use super::{Checker, Local, LocalKind, expr};
use crate::signature::{FnSig, ItemSignature, SigKind};
use crate::ty::{ItemRef, Scalar, Ty, TyKind};
use base::diag::{Diagnostic, codes};
use resolve::ItemKind;
use std::rc::Rc;
use syntax::{Element, Node, SyntaxKind as K};

impl Checker<'_> {
    /// Runs `f` under the restrictions of contracts: no capability, no
    /// failure (`E1701`). `what` names the code for messages.
    fn restricted<R>(&mut self, what: &str, f: impl FnOnce(&mut Self) -> R) -> R {
        let caps = std::mem::take(&mut self.caps);
        let owner = std::mem::replace(&mut self.cap_owner, CapOwner::Contract(what.into()));
        let ctx = self.contract_ctx.replace(what.into());
        self.no_return("a contract or a clause");
        let r = f(self);
        self.loops.pop();
        self.caps = caps;
        self.cap_owner = owner;
        self.contract_ctx = ctx;
        r
    }

    /// `E1701` for an effect inside a contract or a clause.
    pub(crate) fn effect_in_contract(&mut self, span: base::source::Span, what: &str) -> bool {
        let Some(ctx) = self.contract_ctx.clone() else {
            return false;
        };
        // Inside an effect already reported, as a call under `try`.
        let inside = self
            .reported_effect
            .is_some_and(|r| r.file == span.file && r.lo <= span.lo && span.hi <= r.hi);
        if !inside {
            self.err(codes::E1701, span, format!("{ctx} {what}"));
            self.reported_effect = Some(span);
        }
        true
    }

    /// The clauses of a node: each a `Bool` condition, with an optional
    /// message.
    fn clauses(&mut self, node: Node) {
        for c in node.child_nodes().filter(|n| n.kind() == K::CLAUSE) {
            let parts = expr::exprs(c);
            if let Some(cond) = parts.first() {
                self.check(*cond, Ty::scalar(Scalar::Bool));
            }
            if let Some(msg) = parts.get(1) {
                let s = self.lang_ty("Str", &[]);
                self.check(*msg, s);
            }
        }
    }

    /// The `requires` and `ensures` clauses of a function, with its
    /// parameters in scope; `result` and `old(…)` in `ensures`.
    pub(crate) fn fn_clauses(&mut self, node: Node, ret: Ty) {
        for list in node
            .child_nodes()
            .filter(|n| n.kind() == K::CONTRACT_CLAUSES)
        {
            let ensures = list
                .children()
                .any(|c| matches!(c, Element::Token(t) if t.text() == "ensures"));
            let what = if ensures {
                "an `ensures` clause"
            } else {
                "a `requires` clause"
            };
            let kinds = self.freeze();
            let params = self.scopes.len();
            self.restricted(what, |c| {
                c.scopes.push(Vec::new());
                if ensures {
                    let first = list.child_nodes().find(|n| n.kind() == K::CLAUSE);
                    let span = c.span(first.unwrap_or(list));
                    c.declare(Local {
                        name: "result".into(),
                        ty: ret,
                        kind: LocalKind::Frozen,
                        span,
                        sig: None,
                        at: 0,
                    });
                }
                c.in_ensures = ensures.then_some(params);
                c.clauses(list);
                c.in_ensures = None;
                c.pop_scope();
            });
            let locals = self.scopes.iter_mut().flatten();
            locals.zip(kinds).for_each(|(l, k)| l.kind = k);
        }
    }

    /// Makes every variable in scope read only. Returns how they were
    /// declared.
    fn freeze(&mut self) -> Vec<LocalKind> {
        let locals = self.scopes.iter_mut().flatten();
        let freeze = |l: &mut Local| {
            let frozen = match l.kind {
                k @ (LocalKind::Fn | LocalKind::Comptime) => k,
                _ => LocalKind::Frozen,
            };
            std::mem::replace(&mut l.kind, frozen)
        };
        locals.map(freeze).collect()
    }

    /// `old(expr)` in an `ensures` clause: the value of `expr` when the
    /// function was entered.
    pub(crate) fn old_call(&mut self, callee: Node, args: Option<Node>) -> Option<Ty> {
        let params = self.in_ensures?;
        if callee.kind() != K::NAME_REF
            || callee.text().trim() != "old"
            || self.lookup_local("old").is_some()
        {
            return None;
        }
        let args: Vec<Node> = args
            .into_iter()
            .flat_map(|a| a.child_nodes())
            .filter(|n| n.kind() == K::ARG)
            .filter_map(|a| expr::exprs(a).first().copied())
            .collect();
        let [arg] = args.as_slice() else {
            let msg = "`old` takes one expression";
            return Some(self.err(codes::E0203, self.span(callee), msg));
        };
        // Neither of them sees a value that was computed before the body.
        let around = match (self.running > params, self.hidden > params) {
            (true, _) => Some("a `comptime` expression"),
            (_, true) => Some("a closure with a capture list"),
            _ => None,
        };
        if let Some(what) = around {
            let msg = format!("`old` can't be used in {what}");
            return Some(self.err(codes::E0124, self.span(callee), msg));
        }
        // The variables of the clause don't exist yet.
        let inside = self.scopes.split_off(params);
        self.in_ensures = None;
        self.in_old = true;
        let ty = self.expr(*arg, None);
        self.in_old = false;
        self.in_ensures = Some(params);
        self.scopes.extend(inside);
        Some(ty)
    }

    /// Checks a contract declaration: its clauses, under the restrictions of
    /// contract bodies, and that it doesn't call itself (`E1703`).
    pub fn check_contract(
        mut self,
        sig: &FnSig,
        node: Node,
        generics: &[Rc<str>],
        self_ty: Option<Ty>,
    ) -> super::BodyResult {
        self.lower.generics.extend(generics.iter().cloned());
        self.lower
            .generics
            .extend(sig.generics.iter().map(|g| g.name.clone()));
        self.lower.self_ty = self_ty;
        let own = Self::bounds_of(&sig.generics, &sig.wheres, &self.infer.pool);
        self.learn(own);
        self.ret = Ty::scalar(Scalar::Bool);
        self.fn_name = sig.name.clone();
        self.sink = super::fails::Sink::Set(Ty::NEVER);
        self.scopes.push(Vec::new());
        if let (Some(_), Some(t)) = (sig.receiver, self_ty) {
            self.declare(Local {
                name: "self".into(),
                ty: t,
                kind: LocalKind::Frozen,
                span: sig.name_span,
                sig: None,
                at: 0,
            });
        }
        let spans = super::param_spans(self.lower.file, node);
        for (i, p) in sig.params.iter().enumerate() {
            self.declare(Local {
                name: p.name.clone(),
                ty: p.ty,
                kind: LocalKind::Frozen,
                span: spans.get(i).copied().unwrap_or(sig.name_span),
                sig: None,
                at: 0,
            });
        }
        let what = format!("the contract `{}`", sig.name);
        self.restricted(&what, |c| c.clauses(node));
        self.pop_scope();
        if self_ty.is_none() {
            self.contract_cycle(sig, node);
        }
        self.finish()
    }

    /// `E1703`: the contract reaches itself through the contracts it calls.
    fn contract_cycle(&mut self, sig: &FnSig, node: Node) {
        let Some(owner) = self.lower.scope.owner else {
            return;
        };
        let me = ItemRef {
            pkg: owner.pkg,
            module: owner.module,
            name: sig.name.clone(),
        };
        // Depth-first, with the path that led to each contract.
        let mut stack: Vec<(ItemRef, Vec<Rc<str>>)> = self
            .called_contracts(self.lower.file, node)
            .into_iter()
            .map(|c| (c, Vec::new()))
            .collect();
        let mut seen: Vec<ItemRef> = Vec::new();
        while let Some((c, path)) = stack.pop() {
            if c == me {
                let msg = match path.as_slice() {
                    [] => format!("the contract `{}` calls itself", sig.name),
                    p => {
                        let via: Vec<String> = p.iter().map(|n| format!("`{n}`")).collect();
                        format!(
                            "the contract `{}` calls itself through {}",
                            sig.name,
                            via.join(", ")
                        )
                    }
                };
                self.push(Diagnostic::error(codes::E1703, sig.name_span, msg));
                return;
            }
            if seen.contains(&c) || seen.len() > 256 {
                continue;
            }
            seen.push(c.clone());
            let callees =
                crate::lower::with_item_node(self.db, &c, |file, n| self.called_contracts(file, n))
                    .unwrap_or_default();
            for d in callees {
                let mut p = path.clone();
                p.push(c.name.clone());
                stack.push((d, p));
            }
        }
    }

    /// The top-level contracts that the clauses of a contract call by name.
    fn called_contracts(&self, file: base::source::FileId, node: Node) -> Vec<ItemRef> {
        let l = crate::lower::Lower::new(self.db, file);
        let mut out = Vec::new();
        let mut todo = vec![node];
        while let Some(n) = todo.pop() {
            if n.kind() == K::CALL_EXPR
                && let Some(callee) = expr::exprs(n).first()
                && callee.kind() == K::NAME_REF
                && let Some(crate::lower::Found::Item(item, ItemKind::Contract)) =
                    l.find(callee.text().trim())
                && !out.contains(&item)
            {
                out.push(item);
            }
            todo.extend(n.child_nodes());
        }
        out
    }

    /// The invariant of a struct: its clauses, with the fields and `self` in
    /// scope.
    pub fn check_invariant(mut self, item: &ItemRef, node: Node) -> super::BodyResult {
        let sig = self.db.get::<ItemSignature>(item);
        let generics: Vec<Rc<str>> = sig.generics.iter().map(|g| g.name.clone()).collect();
        self.lower.generics.extend(generics.iter().cloned());
        let args: Rc<[Ty]> = generics
            .iter()
            .map(|g| self.intern(TyKind::Param(g.clone())))
            .collect();
        let self_ty = self.intern(TyKind::Adt(item.clone(), args));
        let own = Self::bounds_of(&sig.generics, &sig.wheres, &self.infer.pool);
        self.learn(own);
        self.scopes.push(Vec::new());
        let span = self.span(node);
        self.declare(Local {
            name: "self".into(),
            ty: self_ty,
            kind: LocalKind::Frozen,
            span,
            sig: None,
            at: 0,
        });
        if let SigKind::Struct(fields) = &sig.kind {
            for f in fields {
                if let Some(name) = &f.name {
                    self.declare(Local {
                        name: name.clone(),
                        ty: f.ty,
                        kind: LocalKind::Frozen,
                        span,
                        sig: None,
                        at: 0,
                    });
                }
            }
        }
        let what = format!("the invariant of `{}`", item.name);
        for inv in node
            .child_nodes()
            .filter(|n| n.kind() == K::FIELD_LIST)
            .flat_map(|l| l.child_nodes())
            .filter(|n| n.kind() == K::INVARIANT)
        {
            self.restricted(&what, |c| c.clauses(inv));
        }
        self.pop_scope();
        self.finish()
    }
}
