//! Calls, constructors, functions used as values, collections and strings.

use super::place::callee;
use super::*;
use crate::declare::{has_receiver, result_ty};
use syntax::literal;
use types::embed::Embedded;
use types::shape::fields;
use types::{CallFact, Convention, FnUse, ModuleImpls};

impl<'t> Lowerer<'_, 't> {
    // ---- Names and paths ----------------------------------------------------

    /// A name or a path used as a value.
    pub(super) fn path(&mut self, n: Node<'t>) -> ValueId {
        if self.is_place(n) {
            let p = self.place(n, false);
            self.at(n);
            return self.b.load(Load::Use, p);
        }
        let ty = self.ty(n);
        match self.def(n) {
            Some(Def::Const(u)) => {
                let args = Vec::new();
                self.call_as(callee(u), args, ty)
            }
            Some(Def::Type(t)) => self.b.constant(Const::Of(*t), ty),
            Some(d) => self.constructor(n, d, ty),
            None => {
                // `list.push` without a call, or a path to nothing.
                self.missing(n, "a method used as a value");
                self.b.unit()
            }
        }
    }

    /// A function, a struct or a variant used as a value.
    fn constructor(&mut self, n: Node<'t>, d: &Def, ty: Ty) -> ValueId {
        if let TyKind::Fn(_, ret, _) = self.pool.kind(ty) {
            let d = d.clone();
            return self.synthesize(ty, None, |l, params| match &d {
                Def::Fn(u) if !u.cap => {
                    let args = l.forward(params);
                    let fails = l.fails;
                    let result = result_ty(l.db, ret, fails);
                    l.b.call_as(callee(u), args, result)
                }
                Def::Fn(u) => {
                    let args = l.forward(params);
                    l.b.call(callee(u), args)
                }
                d => {
                    let parts: Vec<ValueId> =
                        params.iter().map(|p| l.b.load(Load::Use, *p)).collect();
                    match d {
                        Def::Variant(v) => l.b.push_value(Op::MakeVariant(*v, parts), ret),
                        _ => l.b.push_value(Op::Make(parts), ret),
                    }
                }
            });
        }
        match d {
            Def::Variant(v) => self.b.push_value(Op::MakeVariant(*v, Vec::new()), ty),
            Def::Struct => self.make(Vec::new(), ty),
            _ => {
                self.missing(n, "a method used as a value");
                self.b.unit()
            }
        }
    }

    /// The parameters of a function that only calls another one.
    pub(super) fn forward(&mut self, params: &[LocalId]) -> Vec<Arg> {
        params
            .iter()
            .map(|p| match self.b.function().locals[*p].param {
                Some(Convention::Own) => Arg::Own(self.b.load(Load::Use, *p)),
                Some(Convention::Mut) => Arg::Mut((*p).into()),
                _ => Arg::Read((*p).into()),
            })
            .collect()
    }

    /// Builds a struct, and checks its invariant.
    fn make(&mut self, parts: Vec<ValueId>, ty: Ty) -> ValueId {
        let v = self.b.push_value(Op::Make(parts), ty);
        if let Some((item, targs)) = crate::declare::invariant(self.db, ty) {
            self.check_invariant(item, targs, Arg::Lend(v));
        }
        v
    }

    pub(super) fn variant_expr(&mut self, n: Node<'t>) -> ValueId {
        if self.facts.call(n).is_some() {
            return self.call(n);
        }
        let ty = self.ty(n);
        match self.def(n) {
            Some(Def::Variant(v)) => self.b.push_value(Op::MakeVariant(*v, Vec::new()), ty),
            None if resolve::embed::embed(n).is_some() => {
                match types::embed::contents(self.db, self.file, n) {
                    Ok(Embedded::Text(s)) => self.b.constant(Const::Str(s), ty),
                    Ok(Embedded::Bytes(b)) => self.b.constant(Const::Bytes(b), ty),
                    // The check has reported it.
                    Err(_) => self.b.unit(),
                }
            }
            _ => {
                self.missing(n, "a variant whose enum isn't known");
                self.b.unit()
            }
        }
    }

    // ---- Calls --------------------------------------------------------------

    pub(super) fn call(&mut self, n: Node<'t>) -> ValueId {
        let first = exprs(n).first().copied();
        // `x?.f(…)` has its own node for the call.
        if let Some(c) = first
            && n.kind() == K::CALL_EXPR
            && c.kind() == K::OPT_FIELD_EXPR
        {
            return self.opt_field(c, n);
        }
        if let Some(members) = self.facts.captured(n)
            && self.capturing != Some(n.id())
        {
            return self.capture_call(n, members);
        }
        if let Some(v) = self.assertion(n, self.facts.call(n)) {
            return v;
        }
        let Some(call) = self.facts.call(n) else {
            self.missing(n, "a call whose function isn't known");
            return self.b.unit();
        };
        self.used_up(n);
        // The implementation of a capability isn't passed.
        let passed = !matches!(&call.callee, Def::Fn(u) if u.cap);
        let recv = call.recv.and(first).filter(|_| passed).and_then(|f| {
            let f = match f.kind() {
                K::GENERIC_EXPR => exprs(f).first().copied()?,
                _ => f,
            };
            exprs(f).first().copied()
        });
        let recv = recv.map(|r| {
            let conv = call.recv.expect("a receiver");
            let ty = self.ty(r);
            match &call.callee {
                Def::Fn(u) => match self.list_view(ty, &u.func) {
                    Some(list) => self.lend_items(r, list),
                    None => self.pass(r, conv, ty),
                },
                _ => self.pass(r, conv, ty),
            }
        });
        self.finish_call(n, n, call, recv)
    }

    /// The call `call`, written at `n`, with its receiver evaluated.
    /// `list` has the arguments.
    pub(super) fn finish_call(
        &mut self,
        n: Node<'t>,
        list: Node<'t>,
        call: &CallFact,
        recv: Option<Arg>,
    ) -> ValueId {
        let ret = self.known(n, call.ret);
        let owned =
            |args: Vec<Arg>| -> Vec<ValueId> { args.iter().filter_map(Arg::value).collect() };
        match &call.callee {
            Def::Convert => {
                let Some(e) = self.arg_nodes(list).first().copied() else {
                    return self.b.unit();
                };
                let v = self.value(e);
                self.at(n);
                if self.b.value_ty(v) == ret {
                    return v;
                }
                self.b.push_value(Op::Convert(v), ret)
            }
            Def::Variant(i) => {
                let parts = owned(self.plain_args(list, call));
                self.at(n);
                self.b.push_value(Op::MakeVariant(*i, parts), ret)
            }
            Def::Struct => {
                let parts = owned(self.plain_args(list, call));
                self.at(n);
                self.make(parts, ret)
            }
            Def::Fn(u) => {
                if let Some(n) = self.offset(u, list) {
                    return self.b.constant(Const::Int(n), ret);
                }
                let args = self.args(list, call, u, recv);
                self.at(n);
                for t in &u.targs {
                    self.known(n, *t);
                }
                if let Some(c) = self.field_default(u, list) {
                    return self.b.call_as(c, Vec::new(), ret);
                }
                if self.why == Some(n.id())
                    && let Callee::Fn {
                        func,
                        self_ty,
                        targs,
                    } = callee(u)
                {
                    let f = Callee::Fn {
                        func: FnRef::Why(Rc::new(func)),
                        self_ty,
                        targs,
                    };
                    let ty = self.prelude_ty("Str", &[]);
                    return self.b.call_as(f, args, ty);
                }
                let result = result_ty(self.db, ret, call.fails);
                let v = self.call_as(callee(u), args, result);
                self.settle(v, ret, call.fails)
            }
            Def::Value => {
                let f = match exprs(n).first() {
                    Some(f) => self.function_value(*f),
                    None => return self.b.unit(),
                };
                let args = self.plain_args(list, call);
                self.at(n);
                let result = result_ty(self.db, ret, call.fails);
                let v = self.call_as(f, args, result);
                self.settle(v, ret, call.fails)
            }
            _ => {
                self.missing(n, "a call whose function isn't known");
                self.b.unit()
            }
        }
    }

    /// The number that `sys.offset_of<T>("field")` stands for.
    fn offset(&self, u: &FnUse, list: Node<'t>) -> Option<i128> {
        let FnRef::Item(i) = &u.func else {
            return None;
        };
        if &*i.name != "offset_of" || !types::system::is_sys(self.db, i.pkg, i.module) {
            return None;
        }
        let args = list.child_nodes().find(|c| c.kind() == K::ARG_LIST)?;
        let name = types::lower::only_text(args)?;
        let what = types::fnref::Measure::Offset(name.into());
        let n = types::layout::measure(self.db, &what, *u.targs.first()?);
        n.ok().map(i128::from)
    }

    /// The function value that a call calls. The call only borrows it.
    fn function_value(&mut self, f: Node<'t>) -> Callee {
        // `x.f(…)`, where `f` is a field: the checker looked for a method
        // first, and has no fact for the field.
        if f.kind() == K::FIELD_EXPR
            && self.facts.def(f).is_none()
            && let Some(base) = exprs(f).first().copied()
        {
            let ty = self.ty(base);
            let name = f.children().filter_map(|c| match c {
                Element::Token(t) if !t.kind().is_trivia() => Some(t.text().to_string()),
                _ => None,
            });
            let name = name.last().unwrap_or_default();
            let all = fields(self.db, ty).unwrap_or_default();
            if let Some(i) = all.iter().position(|x| *x.0 == *name) {
                let p = self.place(base, false).project(Proj::Field(i as u32));
                return Callee::Place(p);
            }
        }
        match self.is_place(f) {
            true => Callee::Place(self.place(f, false)),
            false => Callee::Value(self.value(f)),
        }
    }

    pub(super) fn arg_nodes(&self, list: Node<'t>) -> Vec<Node<'t>> {
        child(list, K::ARG_LIST)
            .into_iter()
            .flat_map(|a| a.child_nodes())
            .filter(|a| a.kind() == K::ARG)
            .filter_map(|a| exprs(a).first().copied())
            .collect()
    }

    /// The arguments in the order of the parameters; they are evaluated in
    /// the order they are written. `None` for one that is left out.
    fn written_args(
        &mut self,
        list: Node<'t>,
        call: &CallFact,
        recv: Option<&Arg>,
    ) -> Vec<Option<Arg>> {
        let nodes = self.arg_nodes(list);
        // The variables that the call changes.
        let mut changed: Vec<Option<LocalId>> = Vec::new();
        if let Some(Arg::Mut(p)) = recv
            && let Base::Local(l) = p.base
        {
            changed.push(Some(l));
        }
        for (e, i) in nodes.iter().zip(&call.args) {
            if call.params[*i as usize].0 == Convention::Mut {
                let l = self.variable_of(*e);
                changed.push(l);
            }
        }
        let mut out: Vec<Option<Arg>> = vec![None; call.params.len()];
        for (e, i) in nodes.into_iter().zip(&call.args) {
            let (conv, ty) = call.params[*i as usize];
            let ty = self.known(e, ty);
            let part = conv == Convention::Read
                && !changed.is_empty()
                && self
                    .variable_of(e)
                    .is_some_and(|l| changed.contains(&Some(l)));
            out[*i as usize] = Some(match part {
                true => self.lend_part(e, ty),
                false => self.pass(e, conv, ty),
            });
        }
        out
    }

    fn plain_args(&mut self, list: Node<'t>, call: &CallFact) -> Vec<Arg> {
        self.written_args(list, call, None)
            .into_iter()
            .flatten()
            .collect()
    }

    /// The arguments of a call of `u`, with the receiver first and the
    /// defaults of those left out.
    pub(super) fn args(
        &mut self,
        list: Node<'t>,
        call: &CallFact,
        u: &FnUse,
        recv: Option<Arg>,
    ) -> Vec<Arg> {
        let written = self.written_args(list, call, recv.as_ref());
        let mut out: Vec<Arg> = recv.into_iter().filter(|_| !u.cap).collect();
        // `Trait.method(x, …)` writes the receiver as the first argument.
        let written_self = (call.recv.is_none() && !u.cap) as u32;
        for (i, a) in written.into_iter().enumerate() {
            let (conv, ty) = call.params[i];
            out.push(a.unwrap_or_else(|| {
                let first = written_self * has_receiver(self.db, &u.func) as u32;
                let index = i as u32 - first;
                let known = crate::declare::comptime_arg(self.db, &u.func, index);
                if let Some(t) = known.and_then(|n| u.targs.get(n)) {
                    return Arg::Lend(self.b.constant(Const::Of(*t), ty));
                }
                // Both forms of a `subscript` have the default values of the first one.
                let of = match u.func.clone() {
                    FnRef::Subscript { imp, index, .. } => FnRef::Subscript {
                        imp,
                        index,
                        mutable: false,
                    },
                    of => of,
                };
                let of = Rc::new(of);
                let default = FnRef::Default { of, index };
                let c = Callee::Fn {
                    func: default,
                    self_ty: u.self_ty,
                    targs: u.targs.clone(),
                };
                let v = self.call_as(c, Vec::new(), ty);
                match conv {
                    Convention::Own => Arg::Own(v),
                    Convention::Read => Arg::Lend(v),
                    Convention::Mut => Arg::Mut(self.temp(v).into()),
                }
            }));
        }
        out
    }

    /// A call of a method of a trait of the prelude, for the type `on`.
    pub(super) fn trait_call(
        &mut self,
        trait_: &str,
        method: &str,
        on: Ty,
        targs: &[Ty],
        args: Vec<Arg>,
        result: Ty,
    ) -> ValueId {
        let Some(item) = self.prelude(trait_) else {
            return self.b.unit();
        };
        let c = Callee::Fn {
            func: FnRef::TraitMethod {
                trait_: item,
                name: method.into(),
            },
            self_ty: Some(on),
            targs: targs.to_vec(),
        };
        self.call_as(c, args, result)
    }

    /// A call of a method that the prelude type `owner` declares itself.
    pub(super) fn method_call(
        &mut self,
        owner: &str,
        method: &str,
        targs: &[Ty],
        args: Vec<Arg>,
        result: Ty,
    ) -> ValueId {
        let Some(item) = self.prelude(owner) else {
            return self.b.unit();
        };
        let impls = self.db.get::<ModuleImpls>(&(item.pkg, item.module));
        let index = impls.impls.iter().position(|i| {
            i.trait_.is_none()
                && matches!(self.pool.kind(i.self_ty), TyKind::Adt(x, _) if x == item)
                && i.methods.iter().any(|m| &*m.name == method)
        });
        let func = FnRef::Method {
            imp: ImplKey {
                pkg: item.pkg,
                module: item.module,
                index: index.unwrap_or(0) as u32,
            },
            name: method.into(),
        };
        let c = Callee::Fn {
            func,
            self_ty: None,
            targs: targs.to_vec(),
        };
        self.call_as(c, args, result)
    }

    /// A call of a function of the prelude.
    pub(super) fn prelude_call(
        &mut self,
        name: &str,
        targs: &[Ty],
        args: Vec<Arg>,
        result: Ty,
    ) -> ValueId {
        match self.prelude(name) {
            Some(item) => self.item_call(item, targs, args, result),
            None => self.b.unit(),
        }
    }

    pub(super) fn item_call(
        &mut self,
        item: types::ItemRef,
        targs: &[Ty],
        args: Vec<Arg>,
        result: Ty,
    ) -> ValueId {
        let c = Callee::Fn {
            func: FnRef::Item(item),
            self_ty: None,
            targs: targs.to_vec(),
        };
        self.call_as(c, args, result)
    }

    // ---- Structs and collections --------------------------------------------

    pub(super) fn struct_lit(&mut self, n: Node<'t>) -> ValueId {
        let ty = self.ty(n);
        let all = fields(self.db, ty).unwrap_or_default();
        let mut parts: Vec<Option<ValueId>> = vec![None; all.len()];
        let mut spread = None;
        for f in n.child_nodes() {
            match f.kind() {
                K::STRUCT_LIT_FIELD => {
                    let Some(name) = ident(f).or_else(|| op_token(f)) else {
                        continue;
                    };
                    let Some(i) = all.iter().position(|x| *x.0 == *name.text()) else {
                        continue;
                    };
                    let want = all[i].1;
                    parts[i] = Some(match exprs(f).first() {
                        Some(e) => self.expr(*e, want),
                        // `T { name }`: the variable `name`.
                        None => match self.lookup(name.text(), false) {
                            Some(id) => {
                                self.at(f);
                                let v = self.b.load(Load::Use, id);
                                let from = self.b.value_ty(v);
                                self.convert(v, from, want)
                            }
                            None => {
                                self.missing(
                                    f,
                                    "a nested function that uses the variables around it",
                                );
                                self.b.unit()
                            }
                        },
                    });
                }
                K::STRUCT_SPREAD => {
                    spread = exprs(f).first().map(|e| self.place(*e, false));
                }
                _ => {}
            }
        }
        self.at(n);
        if types::layout::is_overlay(self.db, ty) {
            let given = parts.iter().position(Option::is_some);
            let Some((i, v)) = given.and_then(|i| Some((i, parts[i]?))) else {
                return self.b.unit();
            };
            return self.b.push_value(Op::MakeVariant(i as u32, vec![v]), ty);
        }
        let (item, targs) = match self.pool.kind(ty) {
            TyKind::Adt(i, a) => (i, a.to_vec()),
            _ => return self.b.unit(),
        };
        let parts = parts.into_iter().enumerate().map(|(i, p)| {
            p.unwrap_or_else(|| match &spread {
                Some(base) => {
                    let p = base.clone().project(Proj::Field(i as u32));
                    self.b.load(Load::Use, p)
                }
                None => {
                    let c = Callee::Fn {
                        func: FnRef::FieldDefault {
                            item: item.clone(),
                            index: i as u32,
                        },
                        self_ty: None,
                        targs: targs.clone(),
                    };
                    self.call_as(c, Vec::new(), all[i].1)
                }
            })
        });
        let parts = parts.collect();
        self.make(parts, ty)
    }

    pub(super) fn list(&mut self, n: Node<'t>) -> ValueId {
        let ty = self.ty(n);
        let items = exprs(n);
        let item_ty = match self.pool.kind(ty) {
            TyKind::Array(t, _) => t,
            _ => match self.as_prelude(ty, "List") {
                Some(a) => a[0],
                None => return self.b.unit(),
            },
        };
        if has_token(n, K::SEMI) {
            let TyKind::Array(_, len) = self.pool.kind(ty) else {
                return self.b.unit();
            };
            let value = match self.is_plain(item_ty) || types::check::is_none(items[0]) {
                true => Arg::Own(self.expr(items[0], item_ty)),
                false => self.lend(items[0], item_ty),
            };
            if matches!(self.pool.kind(len), TyKind::Later(_)) {
                // `[v; comptime e]`: the type needs the code of the length.
                self.expr(items[1], Ty::INT);
            }
            self.at(n);
            return match value {
                Arg::Own(v) => self.b.push_value(Op::Repeat(v), ty),
                value => self.prelude_call("filled_array", &[item_ty, len], vec![value], ty),
            };
        }
        let vs = items.iter().map(|e| self.expr(*e, item_ty)).collect();
        self.at(n);
        self.b.push_value(Op::Make(vs), ty)
    }

    /// `[k: v, …]`: a new map, and an `insert` for each entry.
    pub(super) fn map(&mut self, n: Node<'t>) -> ValueId {
        let ty = self.ty(n);
        let Some(kv) = self.as_prelude(ty, "Map") else {
            return self.b.unit();
        };
        let entries: Vec<Node> = n
            .child_nodes()
            .filter(|e| e.kind() == K::MAP_ENTRY)
            .collect();
        let new = self.method_call("Map", "new", &kv, Vec::new(), ty);
        if entries.is_empty() {
            return new;
        }
        self.scoped(|l| {
            let id = l.temp(new);
            let old = l.prelude_ty("Option", &[kv[1]]);
            for e in entries {
                if let [k, v] = exprs(e).as_slice() {
                    let k = l.expr(*k, kv[0]);
                    let v = l.expr(*v, kv[1]);
                    l.at(e);
                    let args = vec![Arg::Mut(id.into()), Arg::Own(k), Arg::Own(v)];
                    l.method_call("Map", "insert", &kv, args, old);
                }
            }
            l.b.load(Load::Use, id)
        })
    }

    /// `a..b` and `a..=b`: a `Range`, whose fields are the start, the end
    /// and whether the end belongs to it.
    pub(super) fn range(&mut self, n: Node<'t>) -> ValueId {
        self.range_in(n, None)
    }

    /// The same between `[` and `]`, where the start and the end can be left
    /// out: `len` computes the end.
    pub(super) fn range_in(
        &mut self,
        n: Node<'t>,
        len: Option<&mut dyn FnMut(&mut Self) -> ValueId>,
    ) -> ValueId {
        let ty = self.ty(n);
        let Some(item) = self.as_prelude(ty, "Range") else {
            self.missing(n, "a range whose type isn't known");
            return self.b.unit();
        };
        let dots =
            |c: &Element| matches!(c, Element::Token(t) if matches!(t.kind(), K::DOT2 | K::DOT2EQ));
        let is_node = |c: &Element| matches!(c, Element::Node(_));
        let has_start = n.children().take_while(|c| !dots(c)).any(|c| is_node(&c));
        let mut parts = exprs(n).into_iter();
        let start = if has_start { parts.next() } else { None };
        let a = match start {
            Some(a) => self.expr(a, item[0]),
            None => self.b.constant(Const::Int(0), item[0]),
        };
        let b = match (parts.next(), len) {
            (Some(b), _) => self.expr(b, item[0]),
            (None, Some(len)) => len(self),
            (None, None) => {
                self.missing(n, "a range without an end");
                return self.b.unit();
            }
        };
        self.at(n);
        let inclusive = Const::Bool(has_token(n, K::DOT2EQ));
        let inclusive = self.b.constant(inclusive, Ty::BOOL);
        self.b.push_value(Op::Make(vec![a, b, inclusive]), ty)
    }

    // ---- Strings ------------------------------------------------------------

    pub(super) fn string(&mut self, n: Node<'t>) -> ValueId {
        let facts = self.facts;
        if let Some(t) = facts.template(n) {
            return self.template(n, t);
        }
        let ty = self.ty(n);
        let texts = literal::pieces(n);
        let values: Vec<Node> = n.child_nodes().filter(|c| c.kind() == K::INTERP).collect();
        let text = |l: &mut Self, s: &str| l.b.constant(Const::Str(s.into()), ty);
        if values.is_empty() {
            return text(self, texts.first().map_or("", |s| s));
        }
        let mut pieces = Vec::new();
        for (i, s) in texts.iter().enumerate() {
            if !s.is_empty() {
                pieces.push(text(self, s));
            }
            if let Some(v) = values.get(i) {
                pieces.push(self.shown(*v, ty));
            }
        }
        self.at(n);
        match pieces.as_slice() {
            [one] => *one,
            _ => self.b.push_value(Op::Concat(pieces), ty),
        }
    }

    /// `quote { … }`: the code between the insertions, by its place in the
    /// file, and the values inserted, one after the other.
    pub(super) fn quote(&mut self, n: Node<'t>) -> ValueId {
        let ty = self.ty(n);
        let brace = |kind: K| {
            let mut all = n.children().filter_map(|c| match c {
                Element::Token(t) if t.kind() == kind => Some(t.range()),
                _ => None,
            });
            let first = all.next();
            (first, all.last().or(first))
        };
        let (Some(open), Some(close)) = (brace(K::L_BRACE).0, brace(K::R_BRACE).1) else {
            return self.b.unit();
        };
        // The spaces next to the braces aren't part of the code.
        let start = n.range().0;
        let inside = &n.text()[(open.1 - start) as usize..(close.0 - start) as usize];
        let mut from = open.1 + (inside.len() - inside.trim_start().len()) as u32;
        let end = from.max(open.1 + inside.trim_end().len() as u32);
        let mut code = None;
        for i in n.child_nodes().filter(|c| c.kind() == K::QUOTE_INSERT) {
            let (lo, hi) = i.range();
            let text = self.quoted("quote_text", &[], Vec::new(), (from, lo), ty);
            let code_ = self.both(code, text, ty);
            from = hi;
            let Some(e) = exprs(i).first().copied() else {
                code = Some(code_);
                continue;
            };
            let of = self.ty(e);
            let a = self.lend(e, of);
            self.at(e);
            let v = self.quoted("quote_value", &[of], vec![a], (lo, hi), ty);
            code = Some(self.both(Some(code_), v, ty));
        }
        self.at(n);
        let text = self.quoted("quote_text", &[], Vec::new(), (from, end), ty);
        self.both(code, text, ty)
    }

    /// The default value that `__field_default<T, V>(index)` stands for.
    fn field_default(&self, u: &FnUse, list: Node<'t>) -> Option<Callee> {
        let FnRef::Item(f) = &u.func else {
            return None;
        };
        if f.pkg != resolve::Pkg::Std || &*f.name != resolve::generated::FIELD_DEFAULT {
            return None;
        }
        let index = self.arg_nodes(list).first()?.text().trim().parse().ok()?;
        match self.pool.kind(*u.targs.first()?) {
            TyKind::Adt(item, targs) => Some(Callee::Fn {
                func: FnRef::FieldDefault { item, index },
                self_ty: None,
                targs: targs.to_vec(),
            }),
            _ => None,
        }
    }

    fn quoted(
        &mut self,
        name: &str,
        targs: &[Ty],
        mut args: Vec<Arg>,
        (lo, hi): (u32, u32),
        ty: Ty,
    ) -> ValueId {
        for n in [self.file.as_u32(), lo, hi] {
            let v = self.b.constant(Const::Int(n.into()), Ty::INT);
            args.push(Arg::Lend(v));
        }
        self.prelude_call(name, targs, args, ty)
    }

    fn both(&mut self, first: Option<ValueId>, then: ValueId, ty: Ty) -> ValueId {
        match first {
            Some(a) => self.prelude_call("quote_two", &[], vec![Arg::Own(a), Arg::Own(then)], ty),
            None => then,
        }
    }

    /// `{e}` or `{e:spec}` in a string, as text.
    pub(super) fn shown(&mut self, n: Node<'t>, str_ty: Ty) -> ValueId {
        let Some(e) = exprs(n).first().copied() else {
            return self.b.unit();
        };
        let spec = types::format::written(n);
        let ty = self.ty(e);
        let a = self.lend(e, ty);
        self.at(e);
        match spec {
            "" => self.trait_call("Show", "show", ty, &[], vec![a], str_ty),
            "?" => self.trait_call("Debug", "debug", ty, &[], vec![a], str_ty),
            "#?" => self.prelude_call("debug_lines", &[ty], vec![a], str_ty),
            s => {
                let s = self.b.constant(Const::Str(s.into()), str_ty);
                self.prelude_call("format_with", &[ty], vec![a, Arg::Lend(s)], str_ty)
            }
        }
    }
}
