//! Closures (`https://github.com/tsootr/reference/blob/main/functions.md`, closures).

use super::fails::Sink;
use super::{Checker, Local, LocalKind, expr, is_type_child};
use crate::infer::VarKind;
use crate::lower::subst;
use crate::signature::{FnSig, Generic};
use crate::traits::{TraitImpls, impl_at};
use crate::ty::{Convention, Ty, TyKind};
use base::diag::{Diagnostic, codes};
use std::rc::Rc;
use syntax::{Element, Node, SyntaxKind as K};

impl Checker<'_> {
    /// The names of a capture list, `fn[name = expr, other](…)`: each is a
    /// variable of the closure.
    fn captures(&mut self, node: Node) {
        let list = node.child_nodes().find(|n| n.kind() == K::CAPTURE_LIST);
        let mut locals = Vec::new();
        for c in list.into_iter().flat_map(|l| l.child_nodes()) {
            let name = c.children().find_map(|e| match e {
                Element::Token(t) if t.kind() == K::IDENT => Some(t),
                _ => None,
            });
            let Some(name) = name else { continue };
            let span = self.token_span(name);
            let ty = match expr::exprs(c).first() {
                Some(e) => self.expr(*e, None),
                // A function that is declared around it needs no capture.
                None => match self.lookup_local(name.text()).cloned() {
                    Some(l) if l.sig.is_some() => {
                        let msg = format!("`{}` is a function, not a variable", name.text());
                        self.err(codes::E0124, span, msg)
                    }
                    Some(l) if self.only_running(&l, span) => Ty::ERROR,
                    Some(l) => l.ty,
                    None => {
                        let msg = format!("no variable `{}` in scope", name.text());
                        self.err(codes::E0124, span, msg)
                    }
                },
            };
            locals.push(Local {
                name: name.text().into(),
                ty,
                kind: LocalKind::Val,
                span,
                sig: None,
                at: 0,
            });
        }
        // The captures have the names of the variables outside.
        for (i, l) in locals.iter().enumerate() {
            if let Some(first) = locals[..i].iter().find(|o| o.name == l.name) {
                let msg = format!("`{}` is captured twice", l.name);
                let d = Diagnostic::error(codes::E0123, l.span, msg);
                let d = d.secondary(first.span, "captured here");
                self.push(d.help("remove one of them, or give it another name"));
            }
        }
        for l in locals {
            self.declare_raw(l);
        }
    }

    /// Notes the type parameters of a called function that have a default, and
    /// the bounds that name one of them.
    pub(crate) fn expect_defaults(&mut self, sig: &FnSig, map: &[(Rc<str>, Ty)]) {
        let pool = self.infer.pool.clone();
        let param = |g: &Generic| pool.intern(TyKind::Param(g.name.clone()));
        let with_default: Vec<Ty> = sig
            .generics
            .iter()
            .filter(|g| g.default.is_some() && !g.param)
            .map(param)
            .collect();
        if with_default.is_empty() {
            return;
        }
        for g in &sig.generics {
            let of = subst(&pool, param(g), map);
            if let Some(d) = g.default.filter(|_| !g.param) {
                self.defaults.push((of, subst(&pool, d, map)));
            }
            for b in &g.bounds {
                if with_default.iter().any(|p| self.mentions(*b, *p)) {
                    self.hints.push((of, subst(&pool, *b, map)));
                }
            }
        }
        for (t, bs) in &sig.wheres {
            for b in bs {
                if with_default.iter().any(|p| self.mentions(*b, *p)) {
                    self.hints
                        .push((subst(&pool, *t, map), subst(&pool, *b, map)));
                }
            }
        }
    }

    /// The parameters of a closure with `n` of them that is given for the type
    /// parameter `ty`: those of the implementation for functions, once the type
    /// arguments with a default have it.
    fn params_by_default(&mut self, ty: Ty, n: usize) -> Option<Rc<[(Convention, Ty)]>> {
        let of = self.hints.iter().rev().find(|(t, _)| {
            matches!(self.kind(self.infer.shallow(*t)), TyKind::Infer(_))
                && self.infer.shallow(*t) == ty
        });
        let trait_ = of?.1;
        let snap = self.infer.snapshot();
        for (t, default) in self.defaults.clone() {
            if self.infer.var_kind(t) == Some(VarKind::Any) && self.mentions_open(trait_, t) {
                self.infer.unify(t, default);
            }
        }
        let found = self.fn_impl(trait_, n);
        if found.is_none() {
            self.infer.rollback(snap);
        }
        found
    }

    /// Whether the open type `var` is a part of `ty`.
    fn mentions_open(&self, ty: Ty, var: Ty) -> bool {
        let mut vars = Vec::new();
        let ty = self.infer.resolve(ty);
        self.infer.pool.variables(ty, &mut vars);
        vars.contains(&self.infer.shallow(var))
    }

    /// The parameters of the functions with `n` parameters that implement
    /// `trait_`, when a single implementation is for them.
    fn fn_impl(&mut self, trait_: Ty, n: usize) -> Option<Rc<[(Convention, Ty)]>> {
        let TyKind::Trait(item, _) = self.kind(trait_) else {
            return None;
        };
        let index = self.db.get::<TraitImpls>(&());
        let mut found = None;
        for r in index.of(&item) {
            let Some(imp) = impl_at(self.db, r) else {
                continue;
            };
            let TyKind::Fn(params, ..) = self.kind(imp.self_ty) else {
                continue;
            };
            if params.len() != n {
                continue;
            }
            let snap = self.infer.snapshot();
            let f = self.infer.fresh(VarKind::Any);
            if self.bind_impl(f, trait_, r).is_none() {
                self.infer.rollback(snap);
                continue;
            }
            if found.is_some() {
                return None;
            }
            if let TyKind::Fn(params, ..) = self.kind(self.infer.shallow(f)) {
                found = Some(params);
            }
        }
        found
    }

    /// `fn(params) => expr` and `fn(params) -> R fails E { … }`. The
    /// expected function type gives the types left out.
    pub(crate) fn closure(&mut self, node: Node, expected: Option<Ty>) -> Ty {
        let capture = std::mem::take(&mut self.capturing);
        let hint = expected
            .map(|e| self.infer.shallow(e))
            .and_then(|e| match self.kind(e) {
                TyKind::Fn(p, r, f) => Some((p, r, f)),
                _ => None,
            });
        let params: Vec<Node> = node
            .child_nodes()
            .filter(|n| n.kind() == K::CLOSURE_PARAMS)
            .flat_map(|p| p.child_nodes())
            .filter(|n| n.kind() == K::CLOSURE_PARAM)
            .collect();
        let typed = |p: &Node| p.child_nodes().any(is_type_child);
        let by_default = match expected {
            Some(e) if hint.is_none() && !params.iter().all(typed) => {
                let e = self.infer.shallow(e);
                self.params_by_default(e, params.len())
            }
            _ => None,
        };
        self.scopes.push(Vec::new());
        self.captures(node);
        let hidden = self.hidden;
        if node.child_nodes().any(|n| n.kind() == K::CAPTURE_LIST) {
            self.hidden = self.scopes.len() - 1;
        }
        let mut tys = Vec::new();
        for (i, p) in params.iter().enumerate() {
            let expected_params = hint.as_ref().map(|h| &h.0).or(by_default.as_ref());
            let from_hint = expected_params.and_then(|ps| ps.get(i).copied());
            let expected_conv = from_hint.map(|h| h.0);
            let from_hint = from_hint.map(|h| h.1);
            let written = p
                .child_nodes()
                .find(|n| is_type_child(*n))
                .map(|t| self.written(t));
            let ty = match (written, from_hint) {
                (Some(w), Some(h)) => {
                    let snap = self.infer.snapshot();
                    if !self.infer.unify(w, h) {
                        self.infer.rollback(snap);
                    }
                    w
                }
                (Some(w), None) => w,
                (None, Some(h)) => h,
                // It is given to a function that isn't known.
                (None, None) if expected == Some(Ty::ERROR) => Ty::ERROR,
                (None, None) => self.infer.fresh(VarKind::Any),
            };
            let mut name = None;
            let mut word = None;
            for c in p.children() {
                if let Element::Token(t) = c {
                    match t.kind() {
                        K::IDENT if name.is_none() => name = Some(t),
                        K::MUT_KW | K::OWN_KW => word = Some(t.text()),
                        _ => {}
                    }
                }
            }
            // `own` may be left out. So may `mut`: the closure only reads
            // then.
            let conv = match (word, expected_conv) {
                (None, Some(c)) => c,
                _ => Convention::from_word(word),
            };
            let changes = match conv {
                Convention::Mut => word.is_some(),
                Convention::Own => true,
                Convention::Read => false,
            };
            tys.push((conv, ty));
            if self.only_in_compiler(ty) {
                let msg = "a closure that runs in the program can't take a type";
                let d = Diagnostic::error(codes::E1307, self.span(*p), msg);
                self.push(d.help("only code that runs during compilation has types as values"));
            }
            if let Some(n) = name {
                self.open_param(n.text(), self.token_span(n), ty);
                self.declare(Local {
                    name: n.text().into(),
                    ty,
                    kind: LocalKind::Param(changes),
                    span: self.token_span(n),
                    sig: None,
                    at: 0,
                });
            }
            if let Some(p) = p.child_nodes().find(|n| super::pat::is_pat(n.kind())) {
                let kind = match word {
                    Some("mut") => LocalKind::Mut,
                    _ => LocalKind::Param(false),
                };
                let (pat, locals) = self.pattern(p, ty, kind);
                self.irrefutable(&pat, ty, p, "fn");
                self.declare_all(locals);
            }
        }
        // The return type and the error set: written, or inferred.
        let after_arrow: Vec<Node> = node
            .child_nodes()
            .filter(|n| n.kind() != K::CLOSURE_PARAMS)
            .collect();
        let full = node.child_nodes().any(|n| n.kind() == K::BLOCK)
            && node
                .children()
                .any(|c| matches!(c, Element::Token(t) if t.kind() == K::ARROW));
        let written_ret = if full {
            after_arrow
                .iter()
                .find(|n| is_type_child(**n))
                .map(|t| self.written(*t))
        } else {
            None
        };
        let written_fails = after_arrow
            .iter()
            .find(|n| n.kind() == K::FAILS_CLAUSE)
            .map(|c| self.lower.error_set(*c));
        let ret = written_ret
            .or(hint.as_ref().map(|h| h.1))
            .unwrap_or_else(|| self.infer.fresh(VarKind::Any));
        let hint_fails = hint.as_ref().map(|h| self.infer.resolve(h.2));
        let sink = match (written_fails, hint_fails) {
            (Some(f), _) => Sink::Set(f),
            (None, _) if full => Sink::Set(Ty::NEVER),
            (None, Some(f)) if !matches!(self.kind(f), TyKind::Infer(_) | TyKind::Error) => {
                Sink::Set(f)
            }
            _ => Sink::Collect(Vec::new()),
        };
        // The body is a function of its own.
        let saved_ret = std::mem::replace(&mut self.ret, ret);
        let saved_sink = std::mem::replace(&mut self.sink, sink);
        let saved_loops = std::mem::take(&mut self.loops);
        let lends = std::mem::take(&mut self.in_subscript);
        let own_tasks = std::mem::replace(&mut self.own_tasks, self.tasks.len());
        let outer_labels: Vec<Rc<str>> =
            saved_loops.iter().filter_map(|l| l.label.clone()).collect();
        let n_labels = self.outer_labels.len();
        self.outer_labels.extend(outer_labels);
        let saved_name = std::mem::replace(&mut self.fn_name, "the closure".into());
        let mark = self.raised.len();
        if let Some(b) = expr::body_expr(node) {
            let t = self.expr(b, Some(ret));
            self.coerce(t, ret, self.last_span(b));
        }
        if capture {
            // `Result.of(fn() => f())`: the closure fails with its calls.
            let raised = self.take_raised(mark);
            let body = expr::body_expr(node).unwrap_or(node);
            let span = self.span(body);
            self.leave_with(&raised, node, span);
        } else {
            self.unhandled(mark);
        }
        let sink = std::mem::replace(&mut self.sink, saved_sink);
        self.ret = saved_ret;
        self.loops = saved_loops;
        self.in_subscript = lends;
        self.own_tasks = own_tasks;
        self.outer_labels.truncate(n_labels);
        self.fn_name = saved_name;
        self.hidden = hidden;
        self.pop_scope();
        let fails = self.set_of(sink);
        self.intern(TyKind::Fn(tys.into(), ret, fails))
    }
}
