//! Failures and missing values: `try`, `catch`, `fail`, `??` and `?.`.

use super::expr::strip;
use super::pat::Arm;
use super::*;
use crate::declare::{dyn_error, result_ty};
use types::check::{Binding, Pat};
use types::{Convention, TryFact};

impl<'t> Lowerer<'_, 't> {
    fn members(&self, set: Ty) -> Vec<Ty> {
        self.pool.members(set)
    }

    fn is_dyn(&self, ty: Ty) -> bool {
        matches!(self.pool.kind(ty), TyKind::Dyn(_))
    }

    // ---- Failing calls ------------------------------------------------------

    /// Goes on with the success of a call; its error goes to the handler.
    pub(super) fn settle(&mut self, result: ValueId, ret: Ty, fails: Ty) -> ValueId {
        if fails == Ty::NEVER || self.b.ended() {
            return result;
        }
        let (v, failed, e) = self.split(result, ret, fails);
        let on = self.b.current();
        self.b.switch_to(failed);
        self.handle(e, fails);
        self.b.switch_to(on);
        v
    }

    /// Takes a `Result` apart: goes on with the success, and gives the block
    /// that has the error.
    fn split(&mut self, result: ValueId, ret: Ty, fails: Ty) -> (ValueId, BlockId, ValueId) {
        let ty = result_ty(self.db, ret, fails);
        let (ok, err) = (self.b.new_block(), self.b.new_block());
        let v = self.b.block_param(ok, ret);
        let e = self.b.block_param(err, fails);
        self.b.end(Term::SwitchVariant {
            value: result,
            cases: vec![
                (self.variant_no(ty, "ok"), ok),
                (self.variant_no(ty, "err"), err),
            ],
            default: None,
        });
        self.b.switch_to(ok);
        (v, err, e)
    }

    /// Sends the error `e` to the innermost `try` or `catch`.
    fn handle(&mut self, e: ValueId, from: Ty) {
        match self.handlers.last().cloned() {
            Some(Handler::Leave { node, context }) => {
                let fact = self.facts.tried(node);
                let mut e = self.error(node, e, from, fact);
                if let Some(c) = context {
                    if self.is_dyn(self.fails) {
                        // The text isn't in the `try`: its errors go where those of the
                        // code around it go.
                        let own = self.handlers.pop();
                        let str_ty = self.ty(c);
                        let text = self.scoped(|l| l.expr(c, str_ty));
                        self.handlers.extend(own);
                        let args = vec![Arg::Own(e), Arg::Lend(text)];
                        e = self.prelude_call("add_context", &[], args, self.fails);
                    } else {
                        self.missing(c, "`context` on an error that isn't `Error`");
                    }
                }
                self.return_error(e);
            }
            Some(Handler::Catch { block, ty, outside }) => {
                let e = match from == ty {
                    true => e,
                    false => self.b.push_value(Op::Widen(e), ty),
                };
                self.leave(outside, true);
                self.b.goto(block, vec![e]);
            }
            None => {
                self.unhandled_call();
            }
        }
    }

    fn unhandled_call(&mut self) {
        if self.unsupported.is_none() {
            self.unsupported = Some(Unsupported {
                what: "a failing call that nothing handles".into(),
                span: self.span,
            });
        }
        self.b.end(Term::Unreachable);
    }

    /// The error or set of errors `e` as an error of this function.
    pub(super) fn error(
        &mut self,
        n: Node<'t>,
        e: ValueId,
        from: Ty,
        fact: Option<&TryFact>,
    ) -> ValueId {
        let want = self.fails;
        if from == want {
            return e;
        }
        let (have, target) = (self.members(from), self.members(want));
        if have.iter().all(|m| target.contains(m)) {
            return self.b.push_value(Op::Widen(e), want);
        }
        if let [m] = have.as_slice() {
            return self.one_error(n, e, *m, &target, fact);
        }
        let done = self.join(want);
        self.each_member(e, &have, |l, v, m| {
            let v = l.one_error(n, v, m, &target, fact);
            l.give(done, v);
        });
        self.land(done)
    }

    /// Runs `f` on a path of its own for each type that `e`, a set of
    /// errors, can have.
    fn each_member(
        &mut self,
        e: ValueId,
        members: &[Ty],
        mut f: impl FnMut(&mut Self, ValueId, Ty),
    ) {
        let start = self.b.current();
        let mut cases = Vec::new();
        for (i, m) in members.iter().enumerate() {
            let block = self.b.new_block();
            let v = self.b.block_param(block, *m);
            cases.push((i as u32, block));
            self.b.switch_to(block);
            f(self, v, *m);
        }
        self.b.switch_to(start);
        self.b.end(Term::SwitchVariant {
            value: e,
            cases,
            default: None,
        });
    }

    /// An error of the type `from` as one of `target`, the errors of this
    /// function: itself, through `From`, or as a `dyn Error`.
    fn one_error(
        &mut self,
        n: Node<'t>,
        e: ValueId,
        from: Ty,
        target: &[Ty],
        fact: Option<&TryFact>,
    ) -> ValueId {
        let to = fact.and_then(|f| f.from.iter().find(|c| c.0 == from));
        let (v, ty) = if target.contains(&from) {
            (e, from)
        } else if let Some((_, to)) = to {
            let args = vec![Arg::Own(e)];
            (
                self.trait_call("From", "from", *to, &[from], args, *to),
                *to,
            )
        } else if let Some(d) = target.iter().copied().find(|t| self.is_dyn(*t)) {
            (self.b.push_value(Op::MakeDyn(e), d), d)
        } else {
            self.missing(n, "an error whose conversion isn't known");
            (e, from)
        };
        match target {
            [_] => v,
            _ if ty == self.fails => v,
            _ => self.b.push_value(Op::Widen(v), self.fails),
        }
    }

    // ---- `try` and `fail` ---------------------------------------------------

    pub(super) fn try_expr(&mut self, n: Node<'t>) -> ValueId {
        let parts = exprs(n);
        match parts.first() {
            Some(e) => self.try_value(n, *e, parts.get(1).copied()),
            None => self.b.unit(),
        }
    }

    /// `try e`, where the facts about the `try` belong to `n`.
    pub(super) fn try_value(
        &mut self,
        n: Node<'t>,
        e: Node<'t>,
        context: Option<Node<'t>>,
    ) -> ValueId {
        if self.facts.tried(n).is_some_and(|t| t.option) {
            let ty = self.ty(e);
            let v = self.value(e);
            self.at(n);
            let (v, none) = self.unwrap_some(v, ty);
            let on = self.b.current();
            self.b.switch_to(none);
            let ret = self.ret;
            if self.as_prelude(ret, "Option").is_none() {
                self.missing(n, "`try` on an `Option` in a function without one");
            }
            let no = self.variant_no(ret, "none");
            let r = self.b.push_value(Op::MakeVariant(no, Vec::new()), ret);
            self.leave(0, true);
            let r = self.wrap_result("ok", r);
            self.b.end(Term::Return(r));
            self.b.switch_to(on);
            return v;
        }
        self.handlers.push(Handler::Leave { node: n, context });
        let v = self.value(e);
        self.handlers.pop();
        v
    }

    /// Takes an `Option` apart: goes on with its value, and gives the block
    /// where there is none.
    pub(super) fn unwrap_some(&mut self, v: ValueId, ty: Ty) -> (ValueId, BlockId) {
        let inner = self.as_prelude(ty, "Option").map_or(Ty::ERROR, |a| a[0]);
        let (some, none) = (self.b.new_block(), self.b.new_block());
        let x = self.b.block_param(some, inner);
        self.b.end(Term::SwitchVariant {
            value: v,
            cases: vec![
                (self.variant_no(ty, "some"), some),
                (self.variant_no(ty, "none"), none),
            ],
            default: None,
        });
        self.b.switch_to(some);
        (x, none)
    }

    pub(super) fn fail_expr(&mut self, n: Node<'t>) -> ValueId {
        let Some(e) = exprs(n).first().copied() else {
            return self.b.unit();
        };
        let v = self.value(e);
        let from = self.ty(e);
        self.at(n);
        let v = self.error(n, v, from, self.facts.tried(n));
        self.return_error(v);
        v
    }

    // ---- `catch` ------------------------------------------------------------

    pub(super) fn catch_expr(&mut self, n: Node<'t>) -> ValueId {
        let ty = self.ty(n);
        let Some(e) = exprs(n).first().copied() else {
            return self.b.unit();
        };
        let members = self.facts.caught(n).unwrap_or_default();
        if members.is_empty() {
            return self.expr(e, ty);
        }
        for m in members {
            self.known(n, *m);
        }
        let set = self.pool.error_set(members.to_vec());
        let done = self.join(ty);
        let caught = self.b.new_block();
        let error = self.b.block_param(caught, set);
        let outside = self.open();
        self.handlers.push(Handler::Catch {
            block: caught,
            ty: set,
            outside,
        });
        let v = self.scoped(|l| l.expr(e, ty));
        self.handlers.pop();
        self.give(done, v);

        self.b.switch_to(caught);
        self.at(n);
        let after: Vec<Node> = n
            .children()
            .skip_while(|c| !matches!(c, Element::Token(t) if t.kind() == K::CATCH_KW))
            .filter_map(|c| match c {
                Element::Node(n) => Some(n),
                _ => None,
            })
            .collect();
        match after.as_slice() {
            [arms] if arms.kind() == K::CATCH_ARMS => {
                self.catch_arms(n, *arms, error, members, done);
            }
            [p, block] => {
                let mark = self.open();
                let (error, _) = self.caught(error, members);
                if let Some((_, pat)) = self.facts.pat(*p) {
                    self.bind_value(*p, pat, error);
                }
                let v = self.expr(*block, ty);
                self.close(mark);
                self.give(done, v);
            }
            [default] => {
                let v = self.scoped(|l| l.expr(*default, ty));
                self.give(done, v);
            }
            _ => {}
        }
        self.land(done)
    }

    /// The error as `catch e` names it: a `dyn Error` when it can have
    /// several types.
    fn caught(&mut self, e: ValueId, members: &[Ty]) -> (ValueId, Ty) {
        if let [m] = members {
            return (e, *m);
        }
        let error = dyn_error(self.db);
        (self.members_as_dyn(e, members, error), error)
    }

    /// `v`, of type `from`, as a value of the trait type `want`.
    pub(super) fn as_dyn(&mut self, v: ValueId, from: Ty, want: Ty) -> ValueId {
        if let TyKind::ErrorSet(_) = self.pool.kind(from) {
            let members = self.pool.members(from);
            return self.members_as_dyn(v, &members, want);
        }
        self.b.push_value(Op::MakeDyn(v), want)
    }

    /// `e`, a set of errors, as a `want`. Each type of the set has its own way,
    /// because the trait type names the methods of only one.
    fn members_as_dyn(&mut self, e: ValueId, members: &[Ty], want: Ty) -> ValueId {
        let done = self.join(want);
        self.each_member(e, members, |l, v, m| {
            let v = match m == want {
                true => v,
                false => l.b.push_value(Op::MakeDyn(v), want),
            };
            l.give(done, v);
        });
        self.land(done)
    }

    fn catch_arms(
        &mut self,
        n: Node<'t>,
        list: Node<'t>,
        error: ValueId,
        members: &[Ty],
        done: Join,
    ) {
        // The errors are the variants of the set. The patterns that name one
        // of its types are patterns of that variant.
        let nodes: Vec<Node> = list
            .child_nodes()
            .filter(|a| a.kind() == K::MATCH_ARM)
            .collect();
        if nodes.is_empty() {
            let mark = self.open();
            self.temp(error);
            self.close(mark);
            let unit = self.b.unit();
            self.give(done, unit);
            return;
        }
        let mut found: Vec<(Vec<Pat>, Option<Rc<Binding>>)> = Vec::new();
        for node in &nodes {
            let mut pats = Vec::new();
            let mut whole = None;
            let alts = node.child_nodes().flat_map(|p| match p.kind() {
                K::OR_PAT => p.child_nodes().collect(),
                _ => vec![p],
            });
            for alt in alts {
                let Some((_, pat)) = self.facts.pat(alt) else {
                    continue;
                };
                pats.push(match (self.def(alt), pat) {
                    (_, p) if members.len() == 1 => p.clone(),
                    (Some(Def::Member(i)), p) => {
                        let ctor = types::check::Ctor::Variant(*i as usize);
                        Pat::Ctor(ctor, vec![p.clone()])
                    }
                    (_, Pat::Bind(b, _)) => {
                        whole = Some(b.clone());
                        Pat::Wild
                    }
                    _ => Pat::Wild,
                });
            }
            found.push((pats, whole));
        }
        let arms: Vec<Arm> = nodes
            .iter()
            .zip(&found)
            .map(|(node, (pats, whole))| Arm {
                node: *node,
                pats: pats.iter().collect(),
                whole: whole.clone(),
            })
            .collect();
        let mark = self.open();
        let place = self.temp(error).into();
        self.arms(n, &place, &arms, false, done, mark);
    }

    /// Declares the name of an arm that takes every remaining error.
    pub(super) fn bind_whole(&mut self, set: &Place, b: &Binding) {
        let members = self.members(self.b.place_ty(set));
        let e = self.b.load(Load::Use, set.clone());
        let (v, ty) = self.caught(e, &members);
        let id = self.declare(&b.name, ty, false, b.span.lo);
        self.b.store(Store::Any, id, v);
    }

    // ---- `Option` -----------------------------------------------------------

    /// `a ?? b`.
    pub(super) fn or_else(&mut self, n: Node<'t>, a: Node<'t>, b: Node<'t>) -> ValueId {
        let (from, ty) = (self.ty(a), self.ty(n));
        let v = self.value(a);
        self.at(n);
        let (x, none) = self.unwrap_some(v, from);
        let done = self.join(ty);
        let inner = self.b.value_ty(x);
        let x = self.convert(x, inner, ty);
        self.give(done, x);
        self.b.switch_to(none);
        let v = self.scoped(|l| l.expr(b, ty));
        self.give(done, v);
        self.land(done)
    }

    /// `a?.f`, and `a?.m(…)`, where `n` is the call.
    pub(super) fn opt_field(&mut self, c: Node<'t>, n: Node<'t>) -> ValueId {
        let Some(base) = exprs(c).first().copied() else {
            return self.b.unit();
        };
        let ty = self.ty(n);
        let base = strip(base);
        let opt = self.ty(base);
        let call = self.facts.call(c);
        let recv = call.and_then(|c| c.recv);
        let done = self.join(ty);
        let mark = self.open();
        let gives = match call {
            Some(_) => recv == Some(Convention::Own),
            None => !self.gives_a_copy(c, opt),
        };
        let whole = match gives {
            true => self.place(base, false),
            false => self.look_at(base, recv == Some(Convention::Mut)),
        };
        self.at(c);
        let some = self.variant_no(opt, "some");
        let tag = self.b.tag(whole.clone());
        let c0 = self.b.constant(Const::Int(some as i128), Ty::INT);
        let is_some = self.b.binary(BinOp::Eq, tag, c0);
        let none = self.b.new_block();
        self.go_if(is_some, none);
        let found = self.open();
        let mut inner = self.found(whole.project(Proj::Variant(some, 0)));
        for _ in 0..self.facts.through(c) {
            inner = inner.project(Proj::Deref);
        }
        let v = match (call, self.def(c)) {
            (Some(call), _) => {
                let ty = crate::verify::place_ty(self.db, self.b.function(), &inner);
                let list = match (&call.callee, ty) {
                    (Def::Fn(u), Ok(ty)) => self.list_view(ty, &u.func),
                    _ => None,
                };
                let recv = recv.map(|conv| match conv {
                    Convention::Read if list.is_some() => {
                        Arg::ReadAs(inner, list.expect("checked"))
                    }
                    Convention::Read => Arg::Read(inner),
                    Convention::Mut => Arg::Mut(inner),
                    Convention::Own => Arg::Own(self.b.load(Load::Use, inner)),
                });
                self.finish_call(c, n, call, recv)
            }
            (None, Some(Def::Field(i))) => {
                let field = self.b.field(inner, *i);
                self.b.load(Load::Use, field)
            }
            _ => {
                self.missing(c, "a member whose declaration isn't known");
                self.b.unit()
            }
        };
        let from = self.b.value_ty(v);
        let v = self.convert(v, from, ty);
        self.leave(mark, false);
        self.give(done, v);
        self.b.switch_to(none);
        // What the arguments made exists only on the other path.
        self.entries.truncate(found);
        self.leave(mark, false);
        let no = self.variant_no(ty, "none");
        let v = self.b.push_value(Op::MakeVariant(no, Vec::new()), ty);
        self.give(done, v);
        self.entries.truncate(mark);
        self.set_cleanup();
        self.land(done)
    }

    /// Whether the field in `c`, `a?.f` with an `a` of type `opt`, has a type
    /// that is copied implicitly.
    fn gives_a_copy(&mut self, c: Node<'t>, opt: Ty) -> bool {
        let mut of = self.as_prelude(opt, "Option").map(|a| a[0]);
        for _ in 0..self.facts.through(c) {
            of = of.and_then(|t| types::shape::wrapped(self.db, t));
        }
        let (Some(of), Some(Def::Field(i))) = (of, self.def(c)) else {
            return false;
        };
        let fields = types::shape::fields(self.db, of).unwrap_or_default();
        fields
            .get(*i as usize)
            .is_some_and(|(_, t)| self.is_cheap(*t))
    }

    /// Whether a function value of type `from` needs [`adapt`](Self::adapt)
    /// to be a `want`.
    pub(super) fn adapts(&self, from: Ty, want: Ty) -> bool {
        match (self.pool.kind(from), self.pool.kind(want)) {
            (TyKind::Fn(p, _, a), TyKind::Fn(q, _, b)) => {
                a != b || p.iter().zip(q.iter()).any(|(x, y)| x.0 != y.0)
            }
            _ => false,
        }
    }

    /// `f`, a function value of type `from`, as a value of another function
    /// type: one with more errors, or one that is given what `f` only
    /// borrows. The new value owns `f`, or borrows it from its place.
    pub(super) fn adapt(&mut self, f: Arg, from: Ty, want: Ty) -> ValueId {
        let TyKind::Fn(given, ret, fails) = self.pool.kind(from) else {
            return self.b.unit();
        };
        self.synthesize(want, Some((f, from)), |l, params| {
            let mut args = Vec::new();
            for (p, g) in params[1..].iter().zip(given.iter()) {
                match g.0 {
                    Convention::Read => args.push(Arg::Read((*p).into())),
                    _ => args.extend(l.forward(&[*p])),
                }
            }
            let result = result_ty(l.db, ret, fails);
            let r = l.b.call_as(Callee::Place(params[0].into()), args, result);
            if fails == Ty::NEVER && l.fails == Ty::NEVER {
                return r;
            }
            if fails == Ty::NEVER {
                return l.wrap_result("ok", r);
            }
            let (v, failed, e) = l.split(r, ret, fails);
            let on = l.b.current();
            l.b.switch_to(failed);
            let e = l.plain_error(e, fails);
            let e = l.wrap_result("err", e);
            l.leave(0, true);
            l.b.end(Term::Return(e));
            l.b.switch_to(on);
            l.wrap_result("ok", v)
        })
    }

    /// Like [`error`](Self::error), where the checker allows no `From`.
    fn plain_error(&mut self, e: ValueId, from: Ty) -> ValueId {
        let (have, target) = (self.members(from), self.members(self.fails));
        if from == self.fails {
            return e;
        }
        if have.iter().all(|m| target.contains(m)) {
            return self.b.push_value(Op::Widen(e), self.fails);
        }
        if let [m] = have.as_slice() {
            return self.plain_one(e, *m, &target);
        }
        let done = self.join(self.fails);
        self.each_member(e, &have, |l, v, m| {
            let v = l.plain_one(v, m, &target);
            l.give(done, v);
        });
        self.land(done)
    }

    /// An error of the type `from` as itself or as an `Error`, in the set
    /// `target` of this function.
    fn plain_one(&mut self, e: ValueId, from: Ty, target: &[Ty]) -> ValueId {
        let dynamic = target.iter().copied().find(|t| self.is_dyn(*t));
        let e = match dynamic {
            Some(d) if !target.contains(&from) => self.b.push_value(Op::MakeDyn(e), d),
            _ => e,
        };
        match target {
            [_] => e,
            _ => self.b.push_value(Op::Widen(e), self.fails),
        }
    }
}
