//! Contracts: the functions that check clauses and invariants around a call,
//! and the text that describes a clause that doesn't hold
//! (`docs/internals/specs/sir.md#checked-calls`).

use super::expr::strip;
use super::*;
use crate::declare::{contract_name, invariant_of};
use base::idx::Idx;
use types::Convention;

impl<'t> Lowerer<'_, 't> {
    /// A contract holds when every clause does.
    pub(super) fn contract(&mut self, node: Node<'t>) {
        let clauses: Vec<Node> = clauses(node).filter_map(condition).collect();
        if let [c] = clauses.as_slice() {
            return self.value_body(*c);
        }
        let done = self.join(Ty::BOOL);
        let no = self.b.new_block();
        for c in clauses {
            let v = self.scoped(|l| l.expr(c, Ty::BOOL));
            self.go_if(v, no);
        }
        let v = self.b.constant(Const::Bool(true), Ty::BOOL);
        self.give(done, v);
        self.b.switch_to(no);
        let v = self.b.constant(Const::Bool(false), Ty::BOOL);
        self.give(done, v);
        let v = self.land(done);
        self.return_value(v);
    }

    /// The function around `of`, declared by `node`: the clauses, the call,
    /// and the invariant of `self`.
    pub(super) fn checked(&mut self, node: Node<'t>, of: &FnRef) {
        let f = self.b.function();
        let (span, result) = (f.span, f.result);
        let params: Vec<LocalId> = f.locals.indices().collect();
        let first = params.first().map(|p| (*p, &f.locals[*p]));
        let this = first.filter(|(_, l)| l.param == Some(Convention::Mut));
        let this = this.map(|(id, l)| (id, l.ty));
        let invariant = this.and_then(|(id, ty)| Some((id, invariant_of(self.db, of, ty)?)));
        let name = contract_name(self.db, of);
        let lists = |word: &'static str| {
            let lists = node.child_nodes();
            lists
                .filter(move |n| n.kind() == K::CONTRACT_CLAUSES && starts_with(*n, word))
                .flat_map(clauses)
        };
        for c in lists("requires") {
            self.clause(c, Blame::Caller, &format!("requires `{{}}` of `{name}`"));
        }
        let from = |l: &mut Self| {
            l.span = span;
            l.b.set_span(span);
        };
        from(self);
        let direct = Callee::Fn {
            func: FnRef::Direct(Rc::new(of.clone())),
            self_ty: crate::declare::of_trait(of).then(|| self.pool.intern(TyKind::SelfTy)),
            targs: self.own_targs(),
        };
        let ensures: Vec<Node> = lists("ensures").collect();
        if !ensures.is_empty() || invariant.is_some() {
            let all = self.b.constant(Const::AllChecks, Ty::BOOL);
            let some = self.b.new_block();
            self.go_if(all, some);
            let after = self.b.current();
            self.b.switch_to(some);
            self.call_and_return(direct.clone(), &params, result);
            self.b.switch_to(after);
        } else {
            return self.call_and_return(direct, &params, result);
        }
        for c in &ensures {
            self.keep_old(*c);
        }
        from(self);
        let args = self.forward(&params);
        let v = self.b.call_as(direct, args, result);
        if let Some((id, (item, targs))) = invariant {
            self.check_invariant(item, targs, Arg::Read(id.into()));
        }
        let (ok, err) = match self.fails {
            Ty::NEVER => (v, None),
            _ => {
                let (ok, err) = (self.b.new_block(), self.b.new_block());
                let x = self.b.block_param(ok, self.ret);
                let e = self.b.block_param(err, self.fails);
                let (n, m) = (
                    self.variant_no(result, "ok"),
                    self.variant_no(result, "err"),
                );
                self.b.end(Term::SwitchVariant {
                    value: v,
                    cases: vec![(n, ok), (m, err)],
                    default: None,
                });
                self.b.switch_to(ok);
                (x, Some((err, e)))
            }
        };
        let mark = self.open();
        let id = self.b.local(Some("result"), self.ret, false);
        self.start(id, Some("result".into()), true);
        self.b.store(Store::Any, id, ok);
        for c in ensures {
            self.clause(c, Blame::Function, &format!("ensures `{{}}` of `{name}`"));
        }
        from(self);
        let v = self.b.load(Load::Use, id);
        self.return_value(v);
        self.entries.truncate(mark);
        self.set_cleanup();
        if let Some((block, e)) = err {
            self.b.switch_to(block);
            self.return_error(e);
        }
    }

    fn call_and_return(&mut self, f: Callee, params: &[LocalId], result: Ty) {
        let args = self.forward(params);
        let v = self.b.call_as(f, args, result);
        self.leave(0, false);
        self.b.end(Term::Return(v));
    }

    /// The type parameters of this function as arguments of another one.
    fn own_targs(&self) -> Vec<Ty> {
        let all = self.b.function().generics.iter();
        all.map(|g| self.pool.intern(TyKind::Param(g.name.clone())))
            .collect()
    }

    /// The invariant of the struct `node`, whose value is the parameter.
    pub(super) fn invariant(&mut self, node: Node<'t>, item: &ItemRef) {
        let this = LocalId::from_usize(0);
        let ty = self.b.function().locals[this].ty;
        let list = child(node, K::FIELD_LIST);
        let lists = list.into_iter().flat_map(|l| l.child_nodes());
        let all: Vec<Node> = lists
            .filter(|n| n.kind() == K::INVARIANT)
            .flat_map(clauses)
            .collect();
        let mut used = Vec::new();
        all.iter().for_each(|c| names(*c, false, &mut used));
        let fields = types::shape::fields(self.db, ty).unwrap_or_default();
        for (i, (name, ty)) in fields.into_iter().enumerate() {
            if used.iter().any(|n| **n == *name) {
                let id = self.b.local(Some(&name), ty, false);
                self.start(id, Some(name), false);
                self.b.push(Op::Bind {
                    local: id,
                    mutable: false,
                    place: Place::from(this).project(Proj::Field(i as u32)),
                    apart: Vec::new(),
                });
            }
        }
        for c in all {
            let head = format!("invariant `{{}}` of `{}`", item.name);
            self.clause(c, Blame::Type, &head);
        }
        let v = self.b.unit();
        self.return_value(v);
    }

    /// Calls the function that checks the invariant of `item`.
    pub(super) fn check_invariant(&mut self, item: ItemRef, targs: Vec<Ty>, value: Arg) {
        let f = Callee::Fn {
            func: FnRef::Invariant(item),
            self_ty: None,
            targs,
        };
        self.b.call_as(f, vec![value], Ty::UNIT);
    }

    /// Evaluates a clause. When it doesn't hold, the function panics with a
    /// report that starts with `head`, where `{}` is the clause.
    fn clause(&mut self, c: Node<'t>, blame: Blame, head: &str) {
        let Some(e) = condition(c) else { return };
        self.at(c);
        let text = head.replace("{}", &source(e));
        self.b.add_clause(Clause {
            span: self.span,
            blame,
            text: text.as_str().into(),
        });
        let v = self.scoped(|l| l.expr(e, Ty::BOOL));
        let no = self.b.new_block();
        self.at(c);
        self.go_if(v, no);
        let yes = self.b.current();
        self.b.switch_to(no);
        self.again(|l| {
            let shows = l.b.constant(Const::ShowsValues, Ty::BOOL);
            let short = l.b.new_block();
            l.go_if(shows, short);
            let more = l.b.current();
            l.b.switch_to(short);
            let v = l.text(&text);
            l.b.push(Op::Violated(blame, v));
            l.b.end(Term::Unreachable);
            l.b.switch_to(more);
            let mut pieces = vec![l.text(&text)];
            if let Some(why) = l.why_call(e) {
                pieces.push(why);
            }
            l.message(c, &mut pieces);
            l.values(e, &mut pieces);
            l.at(c);
            let v = l.join_text(pieces);
            l.b.push(Op::Violated(blame, v));
            l.b.end(Term::Unreachable);
        });
        self.b.switch_to(yes);
    }

    /// Lowers code of a clause a second time, with variables of its own.
    pub(super) fn again(&mut self, f: impl FnOnce(&mut Self)) {
        let bound = std::mem::take(&mut self.bound);
        let mark = self.open();
        f(self);
        self.entries.truncate(mark);
        self.set_cleanup();
        self.bound = bound;
    }

    pub(super) fn str_ty(&self) -> Ty {
        self.prelude_ty("Str", &[])
    }

    pub(super) fn text(&mut self, s: &str) -> ValueId {
        let ty = self.str_ty();
        self.b.constant(Const::Str(s.into()), ty)
    }

    pub(super) fn join_text(&mut self, pieces: Vec<ValueId>) -> ValueId {
        let ty = self.str_ty();
        match pieces.as_slice() {
            [one] => *one,
            _ => self.b.push_value(Op::Concat(pieces), ty),
        }
    }

    /// When `e` is a call of a contract: the text about the clause of the
    /// contract that fails.
    fn why_call(&mut self, e: Node<'t>) -> Option<ValueId> {
        let e = strip(e);
        let Some(Def::Fn(u)) = self.facts.call(e).map(|c| &c.callee) else {
            return None;
        };
        let open = |t: Ty| matches!(self.pool.kind(t), TyKind::Dyn(_));
        if u.cap || u.self_ty.is_some_and(open) || !crate::declare::is_contract(self.db, &u.func) {
            return None;
        }
        self.why = Some(e.id());
        let v = self.call(e);
        self.why = None;
        Some(v)
    }

    /// The text after `else`.
    fn message(&mut self, c: Node<'t>, pieces: &mut Vec<ValueId>) {
        if let Some(m) = exprs(c).get(1) {
            pieces.push(self.text("\n  message:  "));
            let ty = self.str_ty();
            pieces.push(self.expr(*m, ty));
        }
    }

    /// The values of the parameters that `e` uses, and of `result`.
    fn values(&mut self, e: Node<'t>, pieces: &mut Vec<ValueId>) {
        let mut used = Vec::new();
        names(e, false, &mut used);
        self.show_vars(&used, ["\n  values:   ", ", "], " = ", pieces);
    }

    /// The values of the variables `names` that have a `Debug` form, each
    /// after its name and `is`. `before` is what comes before the first one,
    /// and before each of the others.
    pub(super) fn show_vars(
        &mut self,
        names: &[&str],
        before: [&str; 2],
        is: &str,
        pieces: &mut Vec<ValueId>,
    ) {
        let [mut before, next] = before;
        for name in names {
            let Some(id) = self.lookup(name, false) else {
                continue;
            };
            let f = self.b.function();
            let ty = f.locals[id].ty;
            if self.pool.is_open(ty)
                || !types::shape::implements(self.db, self.file, &f.bounds, ty, "Debug")
            {
                continue;
            }
            pieces.push(self.text(&format!("{before}{name}{is}")));
            before = next;
            let str_ty = self.str_ty();
            let args = vec![Arg::Read(id.into())];
            pieces.push(self.trait_call("Debug", "debug", ty, &[], args, str_ty));
        }
    }

    /// The contract `node` as a function that gives the text about the first
    /// clause that doesn't hold.
    pub(super) fn why(&mut self, node: Node<'t>, name: &str) {
        for c in clauses(node) {
            let Some(e) = condition(c) else { continue };
            let v = self.scoped(|l| l.expr(e, Ty::BOOL));
            let no = self.b.new_block();
            self.go_if(v, no);
            let yes = self.b.current();
            self.b.switch_to(no);
            self.again(|l| {
                let mut pieces = Vec::new();
                match l.why_call(e) {
                    Some(why) => pieces.push(why),
                    None => {
                        let head = format!("\n  clause:   {} (contract `{name}`, ", source(e));
                        pieces.push(l.text(&head));
                        let ty = l.str_ty();
                        let at = l.span_of(e);
                        pieces.push(l.b.constant(Const::Place(at), ty));
                        pieces.push(l.text(")"));
                    }
                }
                l.message(c, &mut pieces);
                let v = l.join_text(pieces);
                l.return_value(v);
            });
            self.b.switch_to(yes);
        }
        let v = self.text("");
        self.return_value(v);
    }

    // ---- `old(…)` -----------------------------------------------------------

    /// Computes the `old(…)` expressions inside `n`, for the clauses that
    /// run after the call.
    fn keep_old(&mut self, n: Node<'t>) {
        if let Some(e) = self.old_expr(n) {
            let ty = self.ty(e);
            let v = self.expr(e, ty);
            let name: Rc<str> = old_name(n).into();
            let id = self.b.local(Some(&name), ty, false);
            self.start(id, Some(name), true);
            self.b.store(Store::Any, id, v);
            return;
        }
        for c in n.child_nodes() {
            self.keep_old(c);
        }
    }

    /// `expr` of `old(expr)`.
    fn old_expr(&mut self, n: Node<'t>) -> Option<Node<'t>> {
        let e = is_old(n)?;
        self.lookup("old", false).is_none().then_some(e)
    }

    /// The variable that keeps the value of `n`, an `old(…)`.
    pub(super) fn old(&mut self, n: Node<'t>) -> Option<LocalId> {
        is_old(n)?;
        self.lookup(&old_name(n), false)
    }
}

/// `expr` when `n` is written `old(expr)`.
fn is_old(n: Node) -> Option<Node> {
    if n.kind() != K::CALL_EXPR {
        return None;
    }
    let f = exprs(n).first().copied()?;
    if f.kind() != K::NAME_REF || f.text().trim() != "old" {
        return None;
    }
    let arg = child(n, K::ARG_LIST)?;
    let arg = child(arg, K::ARG)?;
    exprs(arg).first().copied()
}

/// No variable of a program has such a name.
fn old_name(n: Node) -> String {
    format!("old {}", n.id())
}

fn clauses<'t>(n: Node<'t>) -> impl Iterator<Item = Node<'t>> {
    n.child_nodes().filter(|c| c.kind() == K::CLAUSE)
}

fn condition(clause: Node) -> Option<Node> {
    exprs(clause).first().copied()
}

fn starts_with(n: Node, word: &str) -> bool {
    n.children()
        .any(|c| matches!(c, Element::Token(t) if t.text() == word))
}

/// The source of an expression on one line.
pub(super) fn source(n: Node) -> String {
    n.text().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The names used in `n`, outside `old(…)`, each once. `callee` says that
/// `n` is what a call calls.
fn names<'t>(n: Node<'t>, callee: bool, out: &mut Vec<&'t str>) {
    if is_old(n).is_some() {
        return;
    }
    if n.kind() == K::NAME_REF && !callee {
        let name = n.text().trim();
        if !out.contains(&name) {
            out.push(name);
        }
    }
    let call = n.kind() == K::CALL_EXPR;
    for (i, c) in n.child_nodes().enumerate() {
        names(c, call && i == 0, out);
    }
}
