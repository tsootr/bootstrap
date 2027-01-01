//! Expressions that name storage: variables, fields, items; and indexing.

use super::expr::strip;
use super::*;
use crate::verify::lent_as;
use types::shape::is_plain;
use types::{Convention, FnUse, ModuleImpls};

impl<'t> Lowerer<'_, 't> {
    /// Whether `n` names storage, so that lending it needs no temporary.
    pub(super) fn is_place(&mut self, n: Node<'t>) -> bool {
        let n = strip(n);
        self.through(n) > 0 || self.is_own_place(n)
    }

    /// Whether `n` names storage before it is read through a wrapper.
    fn is_own_place(&mut self, n: Node<'t>) -> bool {
        if self.is_given(n).is_some() {
            return true;
        }
        match n.kind() {
            K::NAME_REF | K::FIELD_EXPR => match self.def(n) {
                None => n.kind() == K::NAME_REF,
                Some(Def::Const(u)) => matches!(u.func, FnRef::Const(_)),
                Some(Def::Field(_)) => true,
                _ => false,
            },
            K::PREFIX_EXPR => has_token(n, K::AMP),
            K::INDEX_EXPR => {
                self.facts.call(n).is_some_and(|c| c.recv.is_some())
                    || self.index_kind(n) == Index::Item
            }
            _ => false,
        }
    }

    /// The storage that `n` names; a value that has none gets a temporary.
    /// `mutable` says whether the place will be changed.
    pub(super) fn place(&mut self, n: Node<'t>, mutable: bool) -> Place {
        let n = strip(n);
        let through = self.through(n);
        if through > 0 {
            self.bare.push(n.id());
            let mut p = self.place(n, mutable);
            self.bare.pop();
            for _ in 0..through {
                p = p.project(Proj::Deref);
            }
            return p;
        }
        self.at(n);
        if !self.is_place(n) {
            if mutable && matches!(n.kind(), K::INDEX_EXPR) {
                self.missing(n, "changing a part that `[…]` computes");
            }
            let v = self.value(n);
            return self.temp(v).into();
        }
        if let Some(id) = self.is_given(n) {
            return id.into();
        }
        let first = exprs(n).first().copied();
        match (n.kind(), first) {
            (K::PREFIX_EXPR, Some(e)) => self.place(e, mutable),
            (K::INDEX_EXPR, Some(base)) => self.index_place(n, base, mutable),
            (_, base) => match (self.def(n), base) {
                (Some(Def::Const(FnUse { func, .. })), _) => match func {
                    FnRef::Const(i) => Place {
                        base: Base::Item(Rc::new(i.clone())),
                        proj: Vec::new(),
                    },
                    _ => unreachable!("not a place"),
                },
                (Some(Def::Field(i)), Some(base)) => {
                    let of = self.place(base, mutable);
                    self.b.field(of, *i)
                }
                _ => match self.lookup(n.text().trim(), mutable) {
                    Some(id) => id.into(),
                    None => {
                        let name = n.text().trim();
                        let mut generics = self.b.function().generics.iter();
                        if generics.any(|g| *g.name == *name) {
                            let of = self.pool.intern(TyKind::Param(name.into()));
                            let ty = self.ty(n);
                            let v = self.b.constant(Const::Of(of), ty);
                            return self.temp(v).into();
                        }
                        self.missing(n, "a nested function that uses the variables around it");
                        let v = self.b.unit();
                        self.temp(v).into()
                    }
                },
            },
        }
    }

    /// The length of an array type as an `Int`.
    pub(super) fn array_len(&mut self, len: Ty) -> ValueId {
        let c = match self.pool.length(len) {
            Some(n) => Const::Int(i128::from(n)),
            None => Const::Of(len),
        };
        self.b.constant(c, Ty::INT)
    }

    /// `n` as the argument of a default parameter of type `want`.
    pub(super) fn lend(&mut self, n: Node<'t>, want: Ty) -> Arg {
        let inner = strip(n);
        if inner.kind() == K::CLOSURE {
            // Passed directly: it may borrow the variables it uses.
            let v = self.closure(inner, true);
            let from = self.b.value_ty(v);
            return Arg::Lend(self.convert(v, from, want));
        }
        if self.is_computed(inner) {
            return Arg::Lend(self.expr(inner, want));
        }
        if self.is_place(n) {
            let from = self.ty(n);
            if from == want {
                return Arg::Read(self.place(n, false));
            }
            if self.adapts(from, want) {
                // The function made here borrows the one in the place.
                let f = Arg::Read(self.place(n, false));
                return Arg::Lend(self.adapt(f, from, want));
            }
            // A plain value is copied, and anything else stays where it is.
            let open = matches!(self.pool.kind(from), TyKind::Assoc(..) | TyKind::Never);
            let known = !open || self.pool.of_param(from);
            if known
                && !is_plain(self.db, from, &self.b.function().bounds)
                && lent_as(&self.pool, from, want)
            {
                return Arg::ReadAs(self.place(n, false), want);
            }
        }
        Arg::Lend(self.expr(n, want))
    }

    /// The list as which an array of type `ty` is lent to `f`, a method that
    /// lists declare.
    pub(super) fn list_view(&mut self, ty: Ty, f: &FnRef) -> Option<Ty> {
        let TyKind::Array(item, _) = self.pool.kind(ty) else {
            return None;
        };
        let FnRef::Method { imp, .. } = f else {
            return None;
        };
        let impls = self.db.get::<ModuleImpls>(&(imp.pkg, imp.module));
        let of = impls.impls.get(imp.index as usize)?;
        let theirs = of.trait_.is_none() && self.as_prelude(of.self_ty, "List").is_some();
        theirs.then(|| self.prelude_ty("List", &[item]))
    }

    /// The items of the array `n`, lent as a list.
    pub(super) fn lend_items(&mut self, n: Node<'t>, list: Ty) -> Arg {
        let place = if self.is_place(n) {
            self.place(n, false)
        } else {
            let v = self.value(n);
            self.temp(v).into()
        };
        Arg::ReadAs(place, list)
    }

    /// A copy of the place `n`, before something else runs. The access of a
    /// `subscript` ends with it, and a temporary stays.
    pub(super) fn read_part(&mut self, n: Node<'t>) -> ValueId {
        let mark = self.open();
        let p = self.place(n, false);
        let v = self.b.load(Load::Use, p);
        let only_lent = |e: &Entry| matches!(e, Entry::Access(_));
        if self.entries.len() > mark && self.entries[mark..].iter().all(|e| only_lent(&e.entry)) {
            self.close(mark);
        }
        v
    }

    /// `n`, a part of a variable that the same call changes. What a
    /// `subscript` lends is copied when its type is copied implicitly, and
    /// the access ends before the call.
    pub(super) fn lend_part(&mut self, n: Node<'t>, want: Ty) -> Arg {
        let mark = self.open();
        let arg = self.lend(n, want);
        let (Arg::Read(p) | Arg::ReadAs(p, _)) = &arg else {
            return arg;
        };
        let from = self.b.place_ty(p);
        if self.entries.len() == mark || !self.is_cheap(from) {
            return arg;
        }
        let v = self.b.load(Load::Use, p.clone());
        self.close(mark);
        Arg::Lend(self.convert(v, from, want))
    }

    /// The variable that the place `n` is a part of.
    pub(super) fn variable_of(&mut self, n: Node<'t>) -> Option<LocalId> {
        let n = strip(n);
        match (n.kind(), exprs(n).first()) {
            (K::FIELD_EXPR | K::INDEX_EXPR | K::PREFIX_EXPR, Some(e)) => self.variable_of(*e),
            (K::NAME_REF, _) if self.def(n).is_none() => self.lookup(n.text().trim(), false),
            _ => None,
        }
    }

    /// `n` passed as `conv` says.
    pub(super) fn pass(&mut self, n: Node<'t>, conv: Convention, want: Ty) -> Arg {
        match conv {
            Convention::Read => self.lend(n, want),
            Convention::Own => Arg::Own(self.expr(n, want)),
            Convention::Mut => Arg::Mut(self.place(n, true)),
        }
    }

    // ---- Indexing -----------------------------------------------------------

    /// The expression between the brackets.
    fn index_of(&self, n: Node<'t>) -> Option<Node<'t>> {
        let arg = child(n, K::ARG_LIST).and_then(|a| child(a, K::ARG))?;
        exprs(arg).first().copied()
    }

    fn index_kind(&mut self, n: Node<'t>) -> Index {
        let (Some(base), Some(index)) = (exprs(n).first().copied(), self.index_of(n)) else {
            return Index::Other;
        };
        let ty = self.ty(base);
        let range = index.kind() == K::RANGE_EXPR;
        if matches!(self.pool.kind(ty), TyKind::Array(..)) || self.as_prelude(ty, "List").is_some()
        {
            return if range { Index::Slice } else { Index::Item };
        }
        if self.as_prelude(ty, "Str").is_some() && range {
            return Index::Slice;
        }
        if self.as_prelude(ty, "Map").is_some() {
            return Index::Entry;
        }
        Index::Other
    }

    fn index_place(&mut self, n: Node<'t>, base: Node<'t>, mutable: bool) -> Place {
        if let Some(call) = self.facts.call(n)
            && let Def::Fn(u) = &call.callee
            && let FnRef::Subscript { imp, index, .. } = u.func
        {
            let changes = mutable || call.recv == Some(Convention::Mut);
            let whole = self.place(base, changes);
            let recv = match changes {
                true => Arg::Mut(whole),
                false => Arg::Read(whole),
            };
            let used = FnUse {
                func: FnRef::Subscript {
                    imp,
                    index,
                    mutable,
                },
                ..u.clone()
            };
            let args = self.args(n, call, &used, Some(recv));
            self.at(n);
            let ty = self.known(n, call.ret);
            let access = self.b.project_as(changes, callee(&used), args, ty);
            self.hold(access, true);
            return access.into();
        }
        let whole = self.place(base, mutable);
        let Some(i) = self.index_of(n) else {
            return whole;
        };
        let i = self.expr(i, Ty::INT);
        self.at(n);
        whole.project(Proj::Index(i))
    }

    /// Whether `n` is `map[key]`.
    pub(super) fn is_entry(&mut self, n: Node<'t>) -> bool {
        n.kind() == K::INDEX_EXPR && self.through(n) == 0 && self.index_kind(n) == Index::Entry
    }

    /// The place of `n`, a value that is only looked at. For `map[key]` it is
    /// an `Option` with the number of the entry, and [`found`](Self::found)
    /// gives the places in the map.
    pub(super) fn look_at(&mut self, n: Node<'t>, mutable: bool) -> Place {
        let n = strip(n);
        let entry = self.is_entry(n) && self.is_given(n).is_none();
        let (Some(base), Some(index), true) = (exprs(n).first().copied(), self.index_of(n), entry)
        else {
            return self.place(n, mutable);
        };
        let ty = self.ty(base);
        let kv = self.as_prelude(ty, "Map").expect("checked").to_vec();
        let map = self.place(base, mutable);
        let k = self.lend(index, kv[0]);
        self.at(n);
        let number = self.prelude_ty("Option", &[Ty::INT]);
        let args = vec![Arg::Read(map.clone()), k];
        let found = self.method_call("Map", "find", &kv, args, number);
        let found = self.temp(found);
        let v = self.b.load(Load::Use, found);
        let at = self.method_call("Map", "number", &kv, vec![Arg::Lend(v)], Ty::INT);
        let values = map.project(Proj::Field(MAP_VALUES));
        self.looked_up
            .insert(found, values.project(Proj::Index(at)));
        found.into()
    }

    /// The storage of `p`, a part of what [`look_at`](Self::look_at) gave.
    pub(super) fn found(&self, p: Place) -> Place {
        match (&p.base, p.proj.split_first()) {
            (Base::Local(l), Some((_, rest))) if self.looked_up.contains_key(l) => {
                let mut value = self.looked_up[l].clone();
                value.proj.extend(rest.iter().cloned());
                value
            }
            _ => p,
        }
    }

    pub(super) fn index_value(&mut self, n: Node<'t>) -> ValueId {
        if self.is_place(n) {
            let p = self.place(n, false);
            return self.b.load(Load::Use, p);
        }
        let (Some(base), Some(index)) = (exprs(n).first().copied(), self.index_of(n)) else {
            return self.b.unit();
        };
        let (ty, result) = (self.ty(base), self.ty(n));
        let kind = self.index_kind(n);
        if let (Index::Slice, TyKind::Array(item, _)) = (kind, self.pool.kind(ty)) {
            let list = self.prelude_ty("List", &[item]);
            let whole = self.lend_items(base, list);
            let r = self.slice_range(index, &whole, "List", &[item]);
            self.at(n);
            return self.method_call("List", "slice", &[item], vec![whole, r], result);
        }
        let whole = self.lend(base, ty);
        match kind {
            Index::Slice => {
                let (owner, targs) = match self.pool.kind(ty) {
                    TyKind::Adt(i, args) => (i.name.to_string(), args.to_vec()),
                    _ => {
                        self.missing(n, "a part of an array");
                        return self.b.unit();
                    }
                };
                let r = self.slice_range(index, &whole, &owner, &targs);
                self.at(n);
                self.method_call(&owner, "slice", &targs, vec![whole, r], result)
            }
            Index::Entry => {
                let kv = self.as_prelude(ty, "Map").expect("checked").to_vec();
                let k = self.lend(index, kv[0]);
                self.at(n);
                self.method_call("Map", "get", &kv, vec![whole, k], result)
            }
            Index::Item | Index::Other => {
                let key = self.ty(index);
                let k = self.lend(index, key);
                self.at(n);
                self.trait_call("Index", "index", ty, &[key], vec![whole, k], result)
            }
        }
    }

    /// The range of `whole[range]`, where `whole` is an `owner`. An end that
    /// is left out is its length.
    fn slice_range(&mut self, range: Node<'t>, whole: &Arg, owner: &str, targs: &[Ty]) -> Arg {
        let mut len = |l: &mut Self| {
            l.at(range);
            l.method_call(owner, "len", targs, vec![whole.clone()], Ty::INT)
        };
        Arg::Lend(self.range_in(range, Some(&mut len)))
    }

    /// `map[key] = value`, which adds or replaces an entry. Whether `target`
    /// is one.
    pub(super) fn assign_entry(&mut self, target: Node<'t>, e: Node<'t>) -> bool {
        if target.kind() != K::INDEX_EXPR || self.index_kind(target) != Index::Entry {
            return false;
        }
        let (Some(base), Some(index)) = (exprs(target).first().copied(), self.index_of(target))
        else {
            return false;
        };
        let ty = self.ty(base);
        let kv = self.as_prelude(ty, "Map").expect("checked").to_vec();
        let map = self.place(base, true);
        let k = self.expr(index, kv[0]);
        let v = self.expr(e, kv[1]);
        self.at(target);
        let old = self.prelude_ty("Option", &[kv[1]]);
        let args = vec![Arg::Mut(map), Arg::Own(k), Arg::Own(v)];
        self.method_call("Map", "insert", &kv, args, old);
        true
    }
}

/// The number of the field `values` of `Map`.
const MAP_VALUES: u32 = 1;

/// What `x[i]` does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Index {
    /// An item of a list or an array: a place.
    Item,
    /// `x[a..b]`.
    Slice,
    /// The value of a map's key, as an `Option`.
    Entry,
    /// The trait `Index`.
    Other,
}

pub(super) fn callee(u: &FnUse) -> Callee {
    match &u.func {
        FnRef::TraitMethod { trait_, name } if u.cap => Callee::Cap {
            cap: trait_.clone(),
            name: name.clone(),
        },
        f => Callee::Fn {
            func: f.clone(),
            self_ty: u.self_ty,
            targs: u.targs.clone(),
        },
    }
}
