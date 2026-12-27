//! Closures, and what they capture.
//!
//! A closure finds out what it captures while its body is lowered: a name
//! that it doesn't declare itself is looked up in the function around it.
//! The captures become its first parameters.

use super::pat::last_expr;
use super::*;
use base::idx::{Idx, IndexVec};
use types::Convention;

/// A variable of the function around a closure that the closure uses.
#[derive(Clone, Debug)]
pub(super) struct Capture {
    pub name: Rc<str>,
    pub id: LocalId,
    /// The closure changes it.
    pub mutable: bool,
}

impl<'a, 't> Lowerer<'a, 't> {
    /// The variable `name`. `mutable` says whether it will be changed.
    pub(super) fn lookup(&mut self, name: &str, mutable: bool) -> Option<LocalId> {
        let own = self.entries.iter().rev().find_map(|e| match &e.entry {
            Entry::Local {
                name: Some(n), id, ..
            } if **n == *name => Some(*id),
            _ => None,
        });
        if own.is_some() {
            return own;
        }
        if let Some(c) = self.captured.iter_mut().find(|c| *c.name == *name) {
            c.mutable |= mutable;
            return Some(c.id);
        }
        let (name, ty) = self.outer.iter().rev().find(|o| *o.0 == *name)?.clone();
        let id = self.b.local(Some(&name), ty, true);
        self.captured.push(Capture { name, id, mutable });
        if ty == Ty::NEVER && !self.b.ended() {
            // The variable never gets a value, so the closure never runs.
            self.b.end(Term::Unreachable);
        }
        Some(id)
    }

    /// The names a closure written here can capture, the innermost last.
    pub(super) fn visible(&self) -> Vec<(Rc<str>, Ty)> {
        let locals = &self.b.function().locals;
        let mut out = self.outer.clone();
        for c in &self.captured {
            out.push((c.name.clone(), locals[c.id].ty));
        }
        for e in &self.entries {
            if let Entry::Local {
                name: Some(n), id, ..
            } = &e.entry
            {
                out.push((n.clone(), locals[*id].ty));
            }
        }
        out
    }

    /// The header of the next closure of this function, of type `ty`.
    pub(super) fn closure_fn(&mut self, ty: Ty, names: Vec<Option<Rc<str>>>) -> Option<Function> {
        let TyKind::Fn(params, ret, fails) = self.pool.kind(ty) else {
            return None;
        };
        let outer = self.b.function();
        let names = names.into_iter().chain(std::iter::repeat(None));
        let locals = params.iter().zip(names).map(|((conv, ty), name)| Local {
            name,
            ty: *ty,
            param: Some(*conv),
            mutable: *conv != Convention::Read,
            span: self.span,
        });
        Some(Function {
            id: FnRef::Closure {
                parent: Rc::new(outer.id.clone()),
                index: outer.closures.len() as u32,
            },
            stage: Stage::Declared,
            generics: outer.generics.clone(),
            bounds: outer.bounds.clone(),
            params: params.len() as u32,
            captures: 0,
            result: crate::declare::result_ty(self.db, ret, fails),
            ret,
            fails,
            // Replaced by those it requires when its code is there.
            caps: outer.caps.iter().chain(&outer.self_caps).cloned().collect(),
            self_caps: Vec::new(),
            builtin: false,
            tailrec: None,
            locals: locals.collect(),
            names: Vec::new(),
            values: IndexVec::new(),
            blocks: IndexVec::new(),
            chained: false,
            closures: Vec::new(),
            clauses: Vec::new(),
            guards: Vec::new(),
            span: self.span,
        })
    }

    /// The closure `n`. One passed `direct`ly to a function that only
    /// borrows it borrows the variables it uses, and so does one in a chain
    /// that is used up in place, which can't change them. Any other takes them.
    pub(super) fn closure(&mut self, n: Node<'t>, direct: bool) -> ValueId {
        let ty = self.ty(n);
        self.at(n);
        let params = child(n, K::CLOSURE_PARAMS).into_iter();
        let params: Vec<Node> = params.flat_map(|p| p.child_nodes()).collect();
        let names = params.iter().map(|p| ident(*p).map(|t| t.text().into()));
        let Some(mut f) = self.closure_fn(ty, names.collect()) else {
            self.missing(n, "a closure whose type isn't known");
            return self.b.unit();
        };
        f.chained = self.chained.contains(&n.id());
        // The entries of a capture list are evaluated here.
        let list = child(n, K::CAPTURE_LIST);
        let mut given = Vec::new();
        for c in list.into_iter().flat_map(|l| l.child_nodes()) {
            let Some(name) = ident(c) else { continue };
            let v = match exprs(c).first() {
                Some(e) => {
                    let ty = self.ty(*e);
                    self.expr(*e, ty)
                }
                None => match self.lookup(name.text(), false) {
                    Some(id) => self.b.load(Load::Use, id),
                    None => self.b.unit(),
                },
            };
            given.push((Rc::<str>::from(name.text()), v));
        }
        self.at(n);

        let mut l = Lowerer::new(self.db, self.file, self.facts, f, HashMap::new());
        l.at(n);
        for (name, v) in &given {
            let id = l.b.local(Some(name), self.b.value_ty(*v), true);
            l.captured.push(Capture {
                name: name.clone(),
                id,
                mutable: false,
            });
        }
        if list.is_none() {
            l.outer = self.visible();
        }
        if self.facts.tried(n).is_some() {
            // `Result.of(fn() => f())`: the failures of the closure.
            l.handlers.push(Handler::Leave {
                node: n,
                context: None,
            });
        }
        let ret = l.ret;
        let v = l.scoped(|l| {
            for (i, p) in params.iter().enumerate() {
                let Some((_, pat)) = p.child_nodes().find_map(|p| l.facts.pat(p)) else {
                    continue;
                };
                let id = LocalId::from_usize(i);
                let view = l.b.function().locals[id].param == Some(Convention::Mut);
                l.bind_all(*p, pat, id.into(), view);
                l.at(n);
            }
            match last_expr(n) {
                Some(e) => l.body_value(e, ret),
                None => l.b.unit(),
            }
        });
        l.return_value(v);
        let given: Vec<ValueId> = given.into_iter().map(|g| g.1).collect();
        self.capture(l, &given, direct, ty)
    }

    /// The block `body` as a closure of type `ty` that borrows the variables
    /// it uses.
    pub(super) fn block_closure(&mut self, body: Node<'t>, ty: Ty) -> ValueId {
        let Some(f) = self.closure_fn(ty, Vec::new()) else {
            return self.b.unit();
        };
        let mut l = Lowerer::new(self.db, self.file, self.facts, f, HashMap::new());
        l.at(body);
        l.outer = self.visible();
        let ret = l.ret;
        let v = l.scoped(|l| l.body_value(body, ret));
        l.return_value(v);
        self.capture(l, &[], true, ty)
    }

    /// Finishes the closure `l` of type `ty`. Its first captures are the
    /// values `given`; the others are borrowed when it is passed `direct`ly.
    fn capture(
        &mut self,
        mut l: Lowerer<'a, 't>,
        given: &[ValueId],
        direct: bool,
        ty: Ty,
    ) -> ValueId {
        let captured = std::mem::take(&mut l.captured);
        let chained = l.b.function().chained;
        let mut args = Vec::new();
        let mut modes = Vec::new();
        for (i, c) in captured.iter().enumerate() {
            let (mode, arg) = if let Some(v) = given.get(i) {
                (Convention::Own, Arg::Own(*v))
            } else {
                // One in a chain can't change a variable: that is an error,
                // as for a closure that takes the variable.
                let direct = direct || chained && !c.mutable;
                let mutable = direct && c.mutable;
                let id = self.lookup(&c.name, mutable).expect("it was visible");
                match (direct, mutable) {
                    (false, _) => (Convention::Own, Arg::Own(self.b.load(Load::Use, id))),
                    (_, true) => (Convention::Mut, Arg::Mut(id.into())),
                    (_, false) => (Convention::Read, Arg::Read(id.into())),
                }
            };
            args.push(arg);
            modes.push((c.id, mode));
        }
        self.add_closure(l, &modes, args, ty)
    }

    /// `comptime e`: a body of its own, which sees no variable.
    pub(super) fn comptime(&mut self, n: Node<'t>) -> ValueId {
        match last_expr(n) {
            Some(e) => self.compute(n, e),
            None => self.b.unit(),
        }
    }

    /// Whether `n` is an argument that is computed like `comptime n`.
    pub(super) fn is_computed(&self, n: Node<'t>) -> bool {
        self.computing != Some(n.id()) && self.facts.is_computed(n)
    }

    /// The value of `e`, computed during compilation for the node `n`.
    pub(super) fn compute(&mut self, n: Node<'t>, e: Node<'t>) -> ValueId {
        let ty = self.ty(n);
        let is_same = n.id() == e.id();
        self.compute_with(n, ty, is_same, |l| l.body_value(e, ty))
    }

    /// The value that `body` gives, computed during compilation for the node
    /// `n`. `is_same` when `body` lowers `n` itself.
    pub(super) fn compute_with(
        &mut self,
        n: Node<'t>,
        ty: Ty,
        is_same: bool,
        body: impl FnOnce(&mut Self) -> ValueId,
    ) -> ValueId {
        self.at(n);
        let kind = TyKind::Fn(Rc::new([]), ty, Ty::NEVER);
        let f = self.closure_fn(self.pool.intern(kind), Vec::new());
        let Some(mut f) = f else {
            return self.b.unit();
        };
        f.id = FnRef::At {
            file: self.file,
            node: n.id(),
        };
        f.caps.clear();
        let mut l = Lowerer::new(self.db, self.file, self.facts, f, HashMap::new());
        l.computing = is_same.then(|| n.id());
        l.constant = true;
        l.fails = crate::declare::dyn_error(self.db);
        l.at(n);
        let v = l.scoped(body);
        l.return_value(v);
        match l.finish() {
            Ok(f) => {
                let i = self.b.add_closure(f);
                self.b.push_value(Op::Comptime(i), ty)
            }
            Err(u) => {
                self.unsupported.get_or_insert(u);
                self.b.unit()
            }
        }
    }

    /// Finishes the closure `l`, whose captures are passed as `modes` say,
    /// and makes a value of it.
    fn add_closure(
        &mut self,
        l: Lowerer<'a, 't>,
        modes: &[(LocalId, Convention)],
        args: Vec<Arg>,
        ty: Ty,
    ) -> ValueId {
        match l.finish() {
            Ok(mut f) => {
                captures_first(&mut f, modes);
                f.caps = crate::required::required(self.db, &f);
                let i = self.b.add_closure(f);
                self.b.push_value(Op::MakeClosure(i, args), ty)
            }
            Err(u) => {
                self.unsupported.get_or_insert(u);
                self.b.unit()
            }
        }
    }

    /// A closure of type `ty` that isn't in the source, such as the one for
    /// a function used as a value. `body` gets its parameters, after the
    /// captured value, and gives what it returns: for a type that can fail,
    /// a `Result`.
    pub(super) fn synthesize(
        &mut self,
        ty: Ty,
        captured: Option<(Arg, Ty)>,
        body: impl FnOnce(&mut Self, &[LocalId]) -> ValueId,
    ) -> ValueId {
        let Some(f) = self.closure_fn(ty, Vec::new()) else {
            return self.b.unit();
        };
        let mut l = Lowerer::new(self.db, self.file, self.facts, f, HashMap::new());
        l.span = self.span;
        l.b.set_span(self.span);
        let own = l.b.function().locals.indices().collect::<Vec<LocalId>>();
        let mut params = Vec::new();
        let mut modes = Vec::new();
        if let Some((arg, ty)) = &captured {
            let (mode, own) = match arg {
                Arg::Own(_) => (Convention::Own, true),
                _ => (Convention::Read, false),
            };
            let id = l.b.local(None, *ty, own);
            params.push(id);
            modes.push((id, mode));
        }
        params.extend(own);
        let v = body(&mut l, &params);
        l.leave(0, false);
        l.b.end(Term::Return(v));
        let args = captured.into_iter().map(|c| c.0).collect();
        self.add_closure(l, &modes, args, ty)
    }
}

/// Makes the captured variables the first parameters of `f`.
fn captures_first(f: &mut Function, modes: &[(LocalId, Convention)]) {
    f.captures = modes.len() as u32;
    f.params += f.captures;
    if modes.is_empty() {
        return;
    }
    let first = modes.iter().map(|m| m.0);
    let rest: Vec<LocalId> = f.locals.indices().collect();
    let rest = rest.into_iter().filter(|l| modes.iter().all(|m| m.0 != *l));
    let order: Vec<LocalId> = first.chain(rest).collect();
    let mut new = vec![LocalId::from_usize(0); order.len()];
    for (i, l) in order.iter().enumerate() {
        new[l.index()] = LocalId::from_usize(i);
    }
    let old = std::mem::take(&mut f.locals);
    f.locals = order.iter().map(|l| old[*l].clone()).collect();
    for (i, (_, mode)) in modes.iter().enumerate() {
        let l = &mut f.locals[LocalId::from_usize(i)];
        l.param = Some(*mode);
        l.mutable = *mode == Convention::Mut;
    }
    f.map_locals(&|l| new[l.index()]);
}
