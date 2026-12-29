//! Failures: `fails` clauses, `try`, `catch` and `fail`
//! (`https://github.com/tsootr/reference/blob/main/errors.md`, failing functions).

use super::facts::{Def, TryFact};
use super::pat::Pat;
use super::solve::Answer;
use super::{Checker, LocalKind, expr};
use crate::ItemRef;
use crate::infer::VarKind;
use crate::lower::Found;
use crate::ty::{Ty, TyKind};
use base::diag::{Diagnostic, codes};
use base::source::Span;
use std::rc::Rc;
use syntax::{Element, Node, SyntaxKind as K};

/// A failing call not yet marked with `try` or handled by `catch`.
#[derive(Clone, Debug)]
pub(crate) struct Raised {
    pub set: Ty,
    pub span: Span,
    pub callee: String,
}

/// A failure whose error type depends on a type that isn't known yet, such
/// as `_.Error` for `text.parse()`. What follows may decide it.
#[derive(Clone, Debug)]
pub(crate) enum Waiting {
    Unhandled(Raised),
    /// A call that fails with a type that nothing decides yet. When it stays
    /// open, the call can't fail.
    Open(Ty, Span),
    /// An error that the node sends out of the function `name`, whose error
    /// set is `set`.
    Propagated {
        err: Ty,
        set: Ty,
        name: Rc<str>,
        node: u32,
        span: Span,
    },
}

/// Where the failures of a body go.
#[derive(Clone, Debug)]
pub(crate) enum Sink {
    /// The error set of a function: errors must fit it.
    Set(Ty),
    /// A closure whose error set is inferred: errors are collected.
    Collect(Vec<Ty>),
    /// A default value: no error can leave it.
    Default,
}

impl Checker<'_> {
    /// Records a call whose error set is `set`.
    pub(crate) fn raise(&mut self, set: Ty, span: Span, callee: &str) {
        let set = self.infer.resolve(set);
        if matches!(self.kind(set), TyKind::Never) || self.unknown_set(set) {
            self.lost_error |= self.infer.pool.has_error(set);
            return;
        }
        if self.effect_in_contract(span, &format!("calls `{callee}`, which can fail")) {
            return;
        }
        self.raised.push(Raised {
            set,
            span,
            callee: callee.to_string(),
        });
    }

    /// Checks `e`, and gives the calls in it that can fail and that nothing in it handles.
    /// `None` when that isn't known, because of another error.
    pub(crate) fn failing(&mut self, e: Node, expected: Option<Ty>) -> (Ty, Option<Vec<Raised>>) {
        let mark = self.raised.len();
        let outer = std::mem::replace(&mut self.lost_error, false);
        let t = self.expr(e, expected);
        let raised = self.take_raised(mark);
        let is_lost = std::mem::replace(&mut self.lost_error, outer);
        self.lost_error |= is_lost;
        (t, (!is_lost || !raised.is_empty()).then_some(raised))
    }

    /// Whether nothing can be said about an error set.
    fn unknown_set(&self, set: Ty) -> bool {
        match self.kind(set) {
            TyKind::Error => true,
            // The type of a number is one, whichever it will be.
            TyKind::Infer(_) => self.infer.var_kind(set) == Some(VarKind::Any),
            TyKind::ErrorSet(tys) => tys.iter().any(|t| matches!(self.kind(*t), TyKind::Error)),
            _ => false,
        }
    }

    /// The failures recorded since `mark`, taken out.
    pub(crate) fn take_raised(&mut self, mark: usize) -> Vec<Raised> {
        self.raised.split_off(mark.min(self.raised.len()))
    }

    /// `E0701` for every failure recorded since `mark`.
    pub(crate) fn unhandled(&mut self, mark: usize) {
        for r in self.take_raised(mark) {
            let members = self.infer.pool.members(self.infer.resolve(r.set));
            if members.into_iter().any(|m| self.is_waiting(m)) {
                self.waiting.push(Waiting::Unhandled(r));
                continue;
            }
            self.unhandled_call(&r);
        }
    }

    fn unhandled_call(&mut self, r: &Raised) {
        let set = self.normalize(r.set);
        let set = self.show_set(set);
        let d = Diagnostic::error(
            codes::E0701,
            r.span,
            format!("unhandled failure: `{}` fails with {set}", r.callee),
        )
        .help("mark the call with `try`, or handle the error with `catch`");
        self.push(d);
    }

    /// Whether `err` is an associated type of a type that isn't known yet.
    fn is_waiting(&mut self, err: Ty) -> bool {
        let err = self.infer.resolve(err);
        let err = self.normalize(err);
        let mut vars = Vec::new();
        self.infer.pool.variables(err, &mut vars);
        matches!(self.kind(err), TyKind::Assoc(..)) && !vars.is_empty()
    }

    /// Checks the failures that waited for a type, at the end of the body.
    /// One whose type is still open is left to `E0218`.
    pub(crate) fn check_waiting(&mut self) {
        for w in std::mem::take(&mut self.waiting) {
            match w {
                Waiting::Unhandled(r) => {
                    let members = self.infer.pool.members(self.infer.resolve(r.set));
                    if !members.into_iter().any(|m| self.is_waiting(m)) {
                        self.unhandled_call(&r);
                    }
                }
                Waiting::Open(ty, span) => {
                    let ty = self.infer.resolve(ty);
                    if matches!(
                        self.kind(ty),
                        TyKind::Infer(_) | TyKind::Never | TyKind::Error
                    ) {
                        continue;
                    }
                    let shown = self.show_error(ty);
                    let msg = "the type that this call fails with isn't known here".to_string();
                    let d = Diagnostic::error(codes::E0218, span, msg)
                        .note(format!("what follows says that it is `{shown}`"))
                        .help("write the type of the variable that it comes from");
                    self.push(d);
                }
                Waiting::Propagated {
                    err,
                    set,
                    name,
                    node,
                    span,
                } => {
                    if self.is_waiting(err) {
                        continue;
                    }
                    let sink = std::mem::replace(&mut self.sink, Sink::Set(set));
                    let name = std::mem::replace(&mut self.fn_name, name);
                    let to = self.propagate(err, node, span);
                    self.sink = sink;
                    self.fn_name = name;
                    if let Some(to) = to
                        && let Some(f) = &mut self.facts
                        && let Some(t) = f.tries.iter_mut().rfind(|t| t.0 == node)
                    {
                        t.1.from.push((err, to));
                    }
                }
            }
        }
    }

    /// An error type as it is written in a `fails` clause.
    fn show_error(&self, t: Ty) -> String {
        match self.infer.var_kind(t) {
            Some(VarKind::Int) => "Int".into(),
            Some(VarKind::Float) => "Float".into(),
            _ => crate::ty::display(self.db, t),
        }
    }

    pub(crate) fn show_set(&self, set: Ty) -> String {
        let members = self.infer.pool.members(self.infer.resolve(set));
        if members.is_empty() {
            return "nothing".to_string();
        }
        members
            .iter()
            .map(|t| format!("`{}`", self.show_error(*t)))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The types of the current error set; `None` when they are unknown or
    /// still being inferred.
    pub(crate) fn current_set(&self) -> Option<Vec<Ty>> {
        match &self.sink {
            Sink::Set(s) => {
                let s = self.infer.resolve(*s);
                if self.unknown_set(s) {
                    None
                } else {
                    Some(self.infer.pool.members(s))
                }
            }
            Sink::Collect(_) => None,
            Sink::Default => Some(Vec::new()),
        }
    }

    /// The error set of a body whose errors went to `sink`.
    pub(crate) fn set_of(&mut self, sink: Sink) -> Ty {
        match sink {
            Sink::Set(set) => set,
            Sink::Collect(errors) => self.infer.pool.error_set(errors),
            Sink::Default => Ty::NEVER,
        }
    }

    /// Whether `set` is `dyn Error`, which every error converts to.
    fn is_dyn_error(&self, t: Ty) -> bool {
        match self.kind(t) {
            TyKind::Dyn(traits) => traits.iter().any(|tr| {
                matches!(self.kind(*tr), TyKind::Trait(item, _) if &*item.name == "Error" && item.pkg == resolve::Pkg::Std)
            }),
            _ => false,
        }
    }

    /// `E0207` in a `defer`: it also runs while an error or a panic is on its
    /// way, so nothing of its own can leave the function.
    fn stays_in_defer(&mut self, what: &str, span: Span) -> bool {
        let inside = self.loops.iter().any(super::LoopCtx::is_defer);
        let msg = format!("{what} can't leave a `defer`");
        let again =
            |d: &Diagnostic| d.message == msg && d.primary.as_ref().is_some_and(|p| p.span == span);
        if inside && !self.diags.iter().any(again) {
            let d = Diagnostic::error(codes::E0207, span, msg);
            self.push(d.help("handle it inside, with `catch` or `match`"));
        }
        inside
    }

    /// Sends the error `err` of `node` out of the body: it is in the error set, or
    /// converts to exactly one of its types (`E0702`).
    /// Returns the type of the set that `err` converts to through `From`.
    pub(crate) fn propagate(&mut self, err: Ty, node: u32, span: Span) -> Option<Ty> {
        let err = self.infer.resolve(err);
        let err = self.normalize(err);
        if matches!(self.kind(err), TyKind::Never | TyKind::Error) {
            return None;
        }
        if self.stays_in_defer("an error", span) {
            return None;
        }
        if let Sink::Collect(v) = &mut self.sink {
            v.push(err);
            return None;
        }
        if matches!(self.sink, Sink::Default) {
            let msg = format!("{} can't leave a default value", self.show(err));
            let d = Diagnostic::error(codes::E0702, span, msg);
            self.push(d.help("handle the error with `catch`"));
            return None;
        }
        let set = self.current_set()?;
        if set.contains(&err) {
            return None;
        }
        if set.iter().any(|t| self.is_dyn_error(*t)) {
            if let Some(error) = self.lang_trait("Error", &[]) {
                for t in self.infer.pool.members(self.infer.resolve(err)) {
                    if !self.infer.pool.of_param(t) && !self.is_dyn_error(t) {
                        let note = "a function can fail only with errors";
                        self.require(t, error, span, Some(note.into()));
                    }
                }
            }
            return None;
        }
        if self.is_waiting(err)
            && let Sink::Set(set) = self.sink
        {
            self.waiting.push(Waiting::Propagated {
                err,
                set,
                name: self.fn_name.clone(),
                node,
                span,
            });
            return None;
        }
        // A type parameter or a variable that can be the type itself.
        for t in &set {
            let snap = self.infer.snapshot();
            if self.infer.var_kind(err).is_some() && self.infer.unify(err, *t) {
                return None;
            }
            self.infer.rollback(snap);
        }
        // `Bad { value: 3 }`, whose type arguments are still open, is the one
        // type of the set that it fits.
        let mut vars = Vec::new();
        self.infer.pool.variables(err, &mut vars);
        let mut fits = Vec::new();
        if !vars.is_empty() {
            for t in &set {
                let snap = self.infer.snapshot();
                if self.infer.unify(err, *t) {
                    fits.push(*t);
                }
                self.infer.rollback(snap);
            }
        }
        if let [t] = fits[..] {
            self.infer.unify(err, t);
            return None;
        }
        let mut targets = Vec::new();
        for t in &set {
            if let Some(from) = self.lang_trait("From", &[err]) {
                let snap = self.infer.snapshot();
                if self.implements(*t, from) == Answer::Yes {
                    targets.push(*t);
                }
                self.infer.rollback(snap);
            }
        }
        if targets.len() == 1 {
            return Some(targets[0]);
        }
        let shown = self.show(err);
        let name = self.fn_name.clone();
        let mut d = Diagnostic::error(
            codes::E0702,
            span,
            format!("{shown} isn't in the error set of `{name}`"),
        );
        d = if set.is_empty() {
            let error = self.lang_trait("Error", &[]);
            // A type of the package can become an error.
            let own =
                matches!(self.kind(err), TyKind::Adt(item, _) if item.pkg != resolve::Pkg::Std);
            let allowed = own
                || self.infer.pool.of_param(err)
                || error.is_none_or(|e| self.implements(err, e) == Answer::Yes);
            d.note(format!("`{name}` has no `fails` clause, so it can't fail"))
                .help(match allowed {
                    true => format!("add `fails {}` to `{name}`", self.show_error(err)),
                    // No `fails` clause can name this type.
                    false => "handle it with `catch`".into(),
                })
        } else if fits.len() > 1 {
            let list: Vec<String> = fits.iter().map(|t| self.show(*t)).collect();
            d.note(format!("it can be {}", list.join(" or ")))
                .help("write its type arguments")
        } else if targets.len() > 1 {
            let list: Vec<String> = targets.iter().map(|t| self.show(*t)).collect();
            d.note(format!(
                "it converts to {}: the conversion is ambiguous",
                list.join(" and ")
            ))
        } else {
            let set_s: Vec<String> = set.iter().map(|t| self.show(*t)).collect();
            d.note(format!("`{name}` fails with {}", set_s.join(", ")))
                .help("add it to the `fails` clause, or implement `From` for a type of the set")
        };
        self.push(d);
        None
    }

    /// Records what a `try`, a `fail` or a captured closure does.
    fn note_leaving(&mut self, node: Node, option: bool, errors: Vec<Ty>, from: Vec<(Ty, Ty)>) {
        let fact = TryFact {
            option,
            errors,
            from,
        };
        if let Some(f) = &mut self.facts {
            f.tries.push((node.id(), fact));
        }
    }

    /// Sends every type of `sets` out of the body: the conversions needed.
    fn propagate_all(&mut self, sets: &[Raised], node: Node, span: Span) -> Vec<(Ty, Ty)> {
        let mut from = Vec::new();
        for r in sets {
            for m in self.infer.pool.members(r.set) {
                if let Some(to) = self.propagate(m, node.id(), span) {
                    from.push((m, to));
                }
            }
        }
        from
    }

    /// A `try` or a `catch` takes the errors of `e`. A scope without one
    /// sends its errors out of the body by itself.
    fn handles(&mut self, e: Node) {
        let e = expr::strip(e);
        self.handled = (e.kind() == K::SCOPE_EXPR).then(|| e.id());
    }

    /// `try e`: the failures of `e` leave the body.
    pub(crate) fn try_expr(&mut self, node: Node, expected: Option<Ty>) -> Ty {
        let parts = expr::exprs(node);
        let Some(e) = parts.first().copied() else {
            return Ty::ERROR;
        };
        self.effect_in_contract(self.span(node), "uses `try`");
        self.handles(e);
        // An unknown type says nothing about `e`, and `e` would decide it: with
        // the `Option`, and not with the value in it.
        let known = expected.filter(|t| self.infer.var_kind(*t).is_none());
        let known = match self.as_lang(self.ret, "Option") {
            // `e` can be an `Option`, or something that fails.
            Some(_) if self.current_set().is_some() => None,
            Some(_) => known.map(|t| self.lang_ty("Option", &[t])),
            None => known,
        };
        let (t, raised) = self.failing(e, known);
        // `try e context "text"`.
        if let Some(c) = parts.get(1) {
            let is_option = self.as_lang(t, "Option").is_some();
            match &raised {
                Some(r) if r.is_empty() && is_option => {
                    let msg = "`context` adds to an error, and an `Option` has none";
                    self.err(codes::E0201, self.span(*c), msg);
                }
                Some(r) if !r.is_empty() => self.adds_context(r, self.span(*c)),
                _ => {}
            }
            // A call in the text that can fail has a mark of its own.
            let s = self.lang_ty("Str", &[]);
            self.check(*c, s);
        }
        self.tried(node, t, raised)
    }

    /// The type of `try e` at `node`, for an `e` of type `t` in which the calls `raised` can
    /// fail: their errors leave the body.
    pub(crate) fn tried(&mut self, node: Node, t: Ty, raised: Option<Vec<Raised>>) -> Ty {
        match raised {
            Some(raised) if raised.is_empty() => self.try_option(node, t),
            Some(raised) => {
                self.leave_with(&raised, node, self.span(node));
                t
            }
            // Another error hides what can fail.
            None => t,
        }
    }

    /// The errors `raised` leave the body at `node`, which is noted.
    pub(crate) fn leave_with(&mut self, raised: &[Raised], node: Node, span: Span) {
        let from = self.propagate_all(raised, node, span);
        let errors = raised.iter().map(|r| r.set).collect();
        self.note_leaving(node, false, errors, from);
    }

    /// The type of `try e` at `node` for an `e` of type `t` that can't fail: that of the value
    /// of an `Option`, in a function that returns one. Elsewhere, it is an error (`E0201`).
    fn try_option(&mut self, node: Node, t: Ty) -> Ty {
        let inside = self.as_lang(t, "Option").map(|args| args[0]);
        if let Some(value) = inside {
            if self.stays_in_defer("a `none`", self.span(node)) {
                return Ty::ERROR;
            }
            if self.contract_ctx.is_some() {
                // It was reported with its `try`.
                return Ty::ERROR;
            }
            if self.as_lang(self.ret, "Option").is_none() {
                let msg = "`try` on an `Option` needs a function that returns an `Option`";
                let d = Diagnostic::error(codes::E0201, self.span(node), msg);
                return self
                    .push(d.help("use `??` or `match` for the case that there is no value"));
            }
            self.note_leaving(node, true, Vec::new(), Vec::new());
            return value;
        }
        self.note_leaving(node, false, Vec::new(), Vec::new());
        t
    }

    /// `E0702`: only an `Error` has a context, so the function fails with
    /// that alone.
    fn adds_context(&mut self, raised: &[Raised], span: Span) {
        let set = match self.current_set() {
            Some(set) => set,
            // The errors of a closure are the ones that it passes on.
            None if matches!(self.sink, Sink::Collect(_)) => {
                let sets = raised.iter().map(|r| r.set);
                let set = self.infer.pool.error_set(sets);
                self.infer.pool.members(self.infer.resolve(set))
            }
            None => return,
        };
        // Without a `fails` clause, nothing can fail here: `propagate` says it.
        if set.is_empty()
            || set.iter().any(|t| self.infer.pool.has_error(*t))
            || matches!(set[..], [t] if self.is_dyn_error(t))
        {
            return;
        }
        let set: Vec<String> = set.iter().map(|t| self.show(*t)).collect();
        let msg = format!(
            "`context` adds to an `Error`, and this fails with {}",
            set.join(", ")
        );
        let d = Diagnostic::error(codes::E0702, span, msg);
        self.push(d.help("write `fails Error`, or keep the text in a field of your error"));
    }

    /// `fail e` and `fail .Variant(…)`.
    pub(crate) fn fail_expr(&mut self, node: Node) -> Ty {
        let Some(e) = expr::exprs(node).first().copied() else {
            return Ty::NEVER;
        };
        let span = self.span(e);
        if self.effect_in_contract(self.span(node), "uses `fail`") {
            self.expr(e, None);
            return Ty::NEVER;
        }
        if e.kind() == K::VARIANT_EXPR {
            let name = e
                .children()
                .find_map(|c| match c {
                    Element::Token(t) if t.kind() == K::IDENT => Some(t.text().to_string()),
                    _ => None,
                })
                .unwrap_or_default();
            if let Some(set) = self.current_set() {
                let owners: Vec<Ty> = set
                    .iter()
                    .copied()
                    .filter(|t| self.variant_index(*t, &name).is_some())
                    .collect();
                match owners.len() {
                    1 => {
                        self.check(e, owners[0]);
                        self.stays_in_defer("an error", span);
                    }
                    0 => {
                        self.expr(e, Some(Ty::ERROR));
                        let name_fn = self.fn_name.clone();
                        let msg = format!(
                            "no type of the error set of `{name_fn}` has a variant `.{name}`"
                        );
                        self.err(codes::E0703, span, msg);
                    }
                    _ => {
                        self.expr(e, Some(Ty::ERROR));
                        let list: Vec<String> = owners.iter().map(|t| self.show(*t)).collect();
                        let d = Diagnostic::error(
                            codes::E0703,
                            span,
                            format!("`.{name}` is a variant of both {}", list.join(" and ")),
                        )
                        .help(format!(
                            "write `{}.{name}`",
                            crate::ty::display(self.db, owners[0])
                        ));
                        self.push(d);
                    }
                }
                return Ty::NEVER;
            }
        }
        let set = self.expr(e, None);
        if self.is_error(set, span) {
            // Each error of `err(e) => fail e`, where a `Result` has several.
            let raised = Raised {
                set,
                span,
                callee: String::new(),
            };
            self.leave_with(&[raised], node, span);
        }
        Ty::NEVER
    }

    /// Whether `fail` takes a value of type `t`: any error where the function fails with
    /// `Error`, or says nothing. If not, it is reported (`E0604`).
    fn is_error(&mut self, t: Ty, span: Span) -> bool {
        let t = self.normalize(t);
        if self.infer.pool.of_param(self.infer.resolve(t)) || self.is_dyn_error(t) {
            return true;
        }
        // Where not every error can leave, `propagate` reports what isn't in the set.
        let set = self.current_set();
        if set.is_some_and(|s| !s.iter().any(|t| self.is_dyn_error(*t)))
            || matches!(self.kind(t), TyKind::Never | TyKind::Error)
        {
            return true;
        }
        let Some(error) = self.lang_trait("Error", &[]) else {
            return true;
        };
        let note = "a function can fail only with errors";
        self.require(t, error, span, Some(note.into()));
        // The type of a number is one, whichever it will be.
        self.infer.var_kind(t).is_none_or(|k| k == VarKind::Any)
            && self.implements(t, error) != Answer::No
    }

    /// The type of the error bound by `catch e`: the one type of the set,
    /// or `dyn Error` when there are several.
    fn caught_ty(&self, members: &[Ty]) -> Ty {
        match members {
            [] => Ty::NEVER,
            [t] => *t,
            _ => match self.lang_trait("Error", &[]) {
                Some(tr) => self.intern(TyKind::Dyn(Rc::new([tr]))),
                None => Ty::ERROR,
            },
        }
    }

    /// `e catch default`, `e catch err { … }` and `e catch { arms }`.
    pub(crate) fn catch_expr(&mut self, node: Node, expected: Option<Ty>) -> Ty {
        let Some(e) = expr::exprs(node).first().copied() else {
            return Ty::ERROR;
        };
        self.handles(e);
        let (t, raised) = self.failing(e, expected);
        // If there is never a value, the handler says what the type is.
        let t = match self.infer.resolve(t) {
            Ty::NEVER => expected.unwrap_or_else(|| self.infer.fresh(VarKind::Any)),
            _ => t,
        };
        let is_known = raised.is_some();
        let raised = raised.unwrap_or_default();
        let members: Vec<Ty> = {
            let sets: Vec<Ty> = raised.iter().map(|r| r.set).collect();
            let set = self.infer.pool.error_set(sets);
            self.infer.pool.members(set)
        };
        if let Some(f) = self.facts.as_mut().filter(|_| is_known) {
            f.caught.push((node.id(), members.clone()));
        }
        let after: Vec<Node> = node
            .children()
            .skip_while(|c| !matches!(c, Element::Token(t) if t.kind() == K::CATCH_KW))
            .filter_map(|c| match c {
                Element::Node(n) => Some(n),
                _ => None,
            })
            .collect();
        let span = self.span(node);
        match after.as_slice() {
            [arms] if arms.kind() == K::CATCH_ARMS => {
                let is_open = self.infer.var_kind(t) == Some(VarKind::Any);
                if is_open && !arms.child_nodes().any(|n| n.kind() == K::MATCH_ARM) {
                    self.infer.unify(t, Ty::UNIT);
                }
                let noted = |c: &Self| c.facts.as_ref().map_or(0, |f| f.types.len());
                let from = noted(self);
                self.catch_arms(*arms, &members, t, span);
                if members.is_empty() {
                    self.idle.push(from..noted(self));
                }
            }
            [p, block] if super::pat::is_pat(p.kind()) => {
                self.scopes.push(Vec::new());
                let ety = self.caught_ty(&members);
                let (_, locals) = self.pattern(*p, ety, LocalKind::Part(true));
                self.declare_all(locals);
                let bt = self.expr(*block, Some(t));
                self.coerce(bt, t, self.last_span(*block));
                self.pop_scope();
            }
            [default] => {
                self.check(*default, t);
            }
            _ => {}
        }
        // The handler has no value either.
        if self.infer.var_kind(t) == Some(VarKind::Any) {
            self.infer.unify(t, Ty::NEVER);
        }
        t
    }

    /// The arms of `catch { … }`: each matches one type of the error set,
    /// or every remaining error; together they cover the set.
    fn catch_arms(&mut self, arms: Node, members: &[Ty], t: Ty, span: Span) {
        let arms: Vec<Node> = arms
            .child_nodes()
            .filter(|n| n.kind() == K::MATCH_ARM)
            .collect();
        let mut rows: Vec<Vec<(super::pat::Pat, bool)>> = vec![Vec::new(); members.len()];
        let mut catch_all = false;
        let mut sure = !members.is_empty();
        for arm in &arms {
            let Some(p) = arm.child_nodes().find(|n| super::pat::is_pat(n.kind())) else {
                continue;
            };
            // The alternatives of `.A | .B` may belong to different types of
            // the set, so each has its own target.
            let alts: Vec<Node> = if p.kind() == K::OR_PAT {
                p.child_nodes()
                    .filter(|n| super::pat::is_pat(n.kind()))
                    .collect()
            } else {
                vec![p]
            };
            self.scopes.push(Vec::new());
            let mut pats = Vec::new();
            let mut first: Option<Vec<super::Local>> = None;
            let known = self.diags.len();
            self.guessed = false;
            for alt in alts {
                let before = self.diags.len();
                let target = self.arm_target(alt, members);
                if let Some(i) = target {
                    self.note_def(alt, Def::Member(i as u32));
                }
                let rest = target.is_none() && takes_rest(alt);
                // An ambiguous variant has its own message.
                if target.is_none() && !rest && self.diags.len() == before {
                    self.no_such_error(alt, members);
                    catch_all = true;
                }
                let ty = match target {
                    Some(i) => members[i],
                    None if rest => self.caught_ty(members),
                    None => Ty::ERROR,
                };
                // `e @ IoError`: the name is that of the whole error.
                let named = match alt.child_nodes().find(|n| super::pat::is_pat(n.kind())) {
                    Some(inner) if alt.kind() == K::BIND_PAT => inner,
                    _ => alt,
                };
                let (pat, locals) = match self.named_member(named, members) {
                    Some(_) if named.id() == alt.id() => (self.whole_type(alt, ty), Vec::new()),
                    Some(_) => self.name_of_whole(alt, ty),
                    None => self.arm(alt, ty, LocalKind::Part(true)),
                };
                match &first {
                    None => first = Some(locals),
                    Some(f) => self.same_names(f, &locals, self.span(alt)),
                }
                pats.push((target, rest, pat));
            }
            self.declare_all(first.unwrap_or_default());
            sure &= self.known_since(known);
            let guard = arm.child_nodes().find(|n| n.kind() == K::MATCH_GUARD);
            // The name is a `dyn Error`, made of the error itself: the arms
            // after a guard that fails would find nothing.
            let all = pats
                .iter()
                .find(|(_, rest, pat)| *rest && matches!(pat, Pat::Bind(..)));
            if let (Some(g), Some((_, _, Pat::Bind(b, _)))) = (guard, all)
                && members.len() > 1
            {
                let msg = format!(
                    "a guard on `{}`, which names every error, isn't built yet",
                    b.name
                );
                let at = expr::exprs(g).first().copied().unwrap_or(g);
                let d = Diagnostic::error(codes::E0003, self.span(at), msg);
                self.push(d.help("write an arm for each type of error, or an `if` in the arm"));
            }
            if let Some(g) = guard
                && let Some(c) = expr::exprs(g).first()
            {
                let gl = self.cond(*c);
                self.declare_all(gl);
            }
            let can_run = !catch_all
                && pats.iter().any(|(target, _, pat)| match target {
                    Some(i) => self.can_run(&rows[*i], pat, members[*i]),
                    None => {
                        let mut all = rows.iter().zip(members);
                        all.any(|(before, m)| self.can_run(before, &super::pat::Pat::Wild, *m))
                    }
                });
            if sure && !can_run {
                self.dead_arm(p);
                sure = false;
            } else if sure {
                self.dead_error(p, &pats, members);
            }
            for (target, rest, pat) in pats {
                match target {
                    Some(i) => rows[i].push((pat, guard.is_some())),
                    None => catch_all |= rest && guard.is_none(),
                }
            }
            if let Some(body) = expr::body_expr(*arm) {
                let bt = self.expr(body, Some(t));
                self.coerce(bt, t, self.last_span(body));
            }
            self.pop_scope();
        }
        // `catch {}` ignores the errors of a call that gives nothing.
        let ignores = arms.is_empty() && self.infer.shallow(t) == Ty::UNIT;
        if catch_all || ignores || members.is_empty() {
            return;
        }
        for (i, m) in members.iter().enumerate() {
            let missing = if rows[i].is_empty() {
                Some(self.show(*m))
            } else {
                self.missing(&rows[i], *m).map(|p| format!("`{p}`"))
            };
            if let Some(missing) = missing {
                let d = Diagnostic::error(
                    codes::E0202,
                    span,
                    format!("this `catch` doesn't cover {missing}"),
                )
                .help("add an arm for it, or `e => …` for every remaining error");
                self.push(d);
                return;
            }
        }
    }

    /// `E0220`: an alternative of the arm `p` for an error that those before it match.
    fn dead_error(&mut self, p: Node, pats: &[(Option<usize>, bool, Pat)], members: &[Ty]) {
        let dead = (1..pats.len()).find(|n| {
            let (target, rest, pat) = &pats[*n];
            // The rest is an error of any type.
            let all = members.iter().enumerate();
            !all.filter(|(i, _)| *rest || *target == Some(*i))
                .any(|(i, m)| {
                    let before = pats[..*n].iter().filter(|b| b.1 || b.0 == Some(i));
                    let before = before.map(|b| (if b.1 { Pat::Wild } else { b.2.clone() }, false));
                    let before: Vec<_> = before.collect();
                    let pat = if *rest { &Pat::Wild } else { pat };
                    self.can_run(&before, pat, *m)
                })
        });
        let mut parts = p.child_nodes().filter(|n| super::pat::is_pat(n.kind()));
        if let Some(part) = dead.and_then(|n| parts.nth(n)) {
            self.never_matches(part);
        }
    }

    /// The type of the error set that a `catch` arm's pattern matches.
    pub(crate) fn arm_target(&mut self, p: Node, members: &[Ty]) -> Option<usize> {
        match p.kind() {
            // A name alone is a type or a variant before it is a variable.
            K::IDENT_PAT if self.named_member(p, members).is_some() => {
                self.named_member(p, members)
            }
            K::VARIANT_PAT | K::IDENT_PAT if p.child_nodes().all(|n| n.kind() != K::PATH_TYPE) => {
                let name = p.children().find_map(|c| match c {
                    Element::Token(t) if t.kind() == K::IDENT => Some(t.text().to_string()),
                    _ => None,
                })?;
                let owners: Vec<usize> = (0..members.len())
                    .filter(|i| self.variant_index(members[*i], &name).is_some())
                    .collect();
                match owners.as_slice() {
                    [i] => Some(*i),
                    [] => None,
                    [a, b, ..] => {
                        let (a, b) = (self.show(members[*a]), self.show(members[*b]));
                        let msg = format!("`.{name}` is a variant of both {a} and {b}");
                        self.err(codes::E0703, self.span(p), msg);
                        None
                    }
                }
            }
            K::WILDCARD_PAT => None,
            K::BIND_PAT => {
                let inner = p.child_nodes().find(|n| super::pat::is_pat(n.kind()))?;
                self.arm_target(inner, members)
            }
            _ => {
                let written = p.child_nodes().find(|n| super::is_type_child(*n));
                let item = written.and_then(|n| self.lower.item_of_path(n));
                // `IoError { code }`, `DbError.NotFound(id)`: the first name.
                let text = p.text();
                let first: String = text
                    .trim()
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                let mut found = self.errors_of(members, |i| {
                    item.as_ref().is_some_and(|(other, _)| i == other)
                });
                if found.is_empty() {
                    found = self.errors_of(members, |i| *i.name == *first);
                }
                // Of `Bad<Int>` and `Bad<Str>`, the one that is written.
                if let (true, Some(n)) = (found.len() > 1, written) {
                    let written = self.pattern_type(n);
                    let same = found.iter().copied().find(|i| {
                        let snap = self.infer.snapshot();
                        let same = self.infer.unify(written, members[*i]);
                        self.infer.rollback(snap);
                        same
                    });
                    return same.or(found.first().copied());
                }
                found.first().copied()
            }
        }
    }

    /// Reports the pattern `p` of an arm that fits no error of the set.
    pub(crate) fn no_such_error(&mut self, p: Node, members: &[Ty]) {
        if members.is_empty() || members.iter().any(|m| self.infer.pool.has_error(*m)) {
            return;
        }
        let set: Vec<String> = members.iter().map(|m| self.show(*m)).collect();
        let typed = p.children().find_map(|c| match c {
            Element::Node(n) if super::is_type_child(n) => Some(n.text().trim().to_string()),
            _ => None,
        });
        let name = p.children().find_map(|c| match c {
            Element::Token(t) if t.kind() == K::IDENT => Some(t.text().to_string()),
            _ => None,
        });
        let (msg, help) = match (typed, name) {
            (Some(ty), Some(name)) if p.kind() == K::BIND_PAT => (
                "an arm gives a name to an error with `@`, not `:`".to_string(),
                format!("write `{name} @ {ty} => …`"),
            ),
            _ => (
                format!(
                    "`{}` isn't one of the errors here: {}",
                    p.text().trim(),
                    set.join(", ")
                ),
                match members.iter().any(|m| self.is_dyn_error(*m)) {
                    true => "an `Error` doesn't tell which type it holds: write `e => …`".into(),
                    false => "write `e => …` for every remaining error".into(),
                },
            ),
        };
        self.push(Diagnostic::error(codes::E0201, self.span(p), msg).help(help));
    }

    /// The type of the error set that the pattern `p` consists of.
    pub(crate) fn named_member(&mut self, p: Node, members: &[Ty]) -> Option<usize> {
        let (item, name) = match p.kind() {
            K::IDENT_PAT => {
                let name = p.text().trim();
                let item = match self.lower.find(name) {
                    Some(Found::Item(item, kind)) => Some(self.lower.behind_alias(item, kind, p)),
                    _ => None,
                };
                (item, name)
            }
            // `io.Low`, but neither `io.Low.Never` nor `io.Low()`.
            K::VARIANT_PAT if !p.tokens().any(|t| t.kind() == K::L_PAREN) => {
                let path = p.child_nodes().find(|n| super::is_type_child(*n))?;
                match self.lower.item_of_path(path)? {
                    (item, true) => (Some(item), ""),
                    _ => return None,
                }
            }
            _ => return None,
        };
        let meant = item.and_then(|item| self.errors_of(members, |i| *i == item).first().copied());
        meant.or_else(|| {
            self.errors_of(members, |i| *i.name == *name)
                .first()
                .copied()
        })
    }

    /// The positions of the errors whose type is one of these items.
    fn errors_of(&self, members: &[Ty], is_it: impl Fn(&ItemRef) -> bool) -> Vec<usize> {
        let fits = |m: &Ty| matches!(self.kind(*m), TyKind::Adt(item, _) if is_it(&item));
        (0..members.len()).filter(|i| fits(&members[*i])).collect()
    }

    /// The error set of a function type, made concrete for a call: a
    /// variable left free means the call can't fail.
    pub(crate) fn call_fails(&mut self, fails: Ty, span: Span) -> Ty {
        let f = self.infer.resolve(fails);
        let f = self.normalize(f);
        if let TyKind::Infer(_) = self.kind(f)
            && self.infer.var_kind(f) == Some(VarKind::Any)
        {
            self.waiting.push(Waiting::Open(f, span));
            return Ty::ERROR;
        }
        f
    }

    /// Whether `item` is the type `Result` of the prelude.
    pub(crate) fn is_capture_fn(&self, name: &str, ret: Ty) -> bool {
        match name {
            "of" | "Result.of" => self.as_lang(ret, "Result").is_some(),
            _ => false,
        }
    }

    /// Whether the error set of a function type `found` is included in that
    /// of `expected`.
    pub(crate) fn fails_included(&mut self, found: Ty, expected: Ty) -> bool {
        let found = self.infer.resolve(found);
        let expected = self.infer.resolve(expected);
        if self.unknown_set(found) || self.unknown_set(expected) {
            let snap = self.infer.snapshot();
            if self.infer.unify(found, expected) {
                return true;
            }
            self.infer.rollback(snap);
            return true;
        }
        let have = self.infer.pool.members(expected);
        if have.iter().any(|t| self.is_dyn_error(*t)) {
            return true;
        }
        self.infer
            .pool
            .members(found)
            .iter()
            .all(|t| have.contains(t))
    }
}

/// Whether the arm with this pattern takes every remaining error. A name
/// that starts like a type is one that isn't in the set.
pub(crate) fn takes_rest(p: Node) -> bool {
    match p.kind() {
        K::WILDCARD_PAT => true,
        K::IDENT_PAT => !p.text().trim().starts_with(char::is_uppercase),
        _ => false,
    }
}
