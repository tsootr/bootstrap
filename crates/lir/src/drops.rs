//! What destroying a value runs (`docs/internals/specs/lir.md`, destroying
//! values).

use crate::ir::*;
use crate::lower::{Glue, Loc, Lower, Stop, func_id, inner};
use mono::Drop;
use types::{Ty, TyKind, display, pool};

/// With less than this many bytes of the stack left, values are destroyed with
/// a list of steps. The `drop` of a type still has them.
const LOW: i32 = 256 * 1024;

/// One thing to do when a value is destroyed.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Step {
    /// Destroys the value at an address.
    Value(Ty, Addr),
    /// Calls the `drop` of the type itself.
    User(mono::FuncId, Option<Val>),
    /// Gives back memory of this size.
    Free(Val, u32),
    /// Destroys the parts of a value that also keeps implementations.
    Parts(Ty, Val),
    /// Ends a hold on the implementation whose address is there.
    Provided(Addr),
    /// Ends the links whose first one has its address there.
    Links(Addr),
    FreeLink(Val),
}

/// The longest array whose items are destroyed one by one, without a loop.
const MAX_ITEMS: u64 = 16;

impl Lower<'_, '_, '_> {
    /// The function that destroys a `ty`, which gets its address.
    pub(crate) fn drop_id(&mut self, ty: Ty) -> Result<Option<FuncId>, Stop> {
        let ty = inner(self.cx.m.db, ty);
        Ok(match self.cx.p.drops.get(&ty) {
            None | Some(Drop::Nothing) => None,
            Some(Drop::Unsupported(what)) => {
                let what = what.to_string();
                return self.refuse(what);
            }
            Some(Drop::Runtime(id)) => Some(func_id(*id)),
            Some(Drop::Parts(_) | Drop::Deep(..) | Drop::Dynamic | Drop::Closure) => {
                Some(self.cx.glue(Glue::Drop(ty)))
            }
        })
    }

    /// The function for a step that destroys a `ty`. That of a deep type adds
    /// its own steps to the list.
    pub(crate) fn step_fn(&mut self, ty: Ty) -> Result<Option<FuncId>, Stop> {
        let ty = inner(self.cx.m.db, ty);
        match self.cx.p.drops.get(&ty) {
            Some(Drop::Deep(_, id)) => Ok(Some(func_id(*id))),
            Some(Drop::Parts(_) | Drop::Dynamic | Drop::Closure)
                if self.cx.p.deep.contains(&ty) =>
            {
                Ok(Some(self.cx.glue(Glue::Spread(ty, true))))
            }
            _ => self.drop_id(ty),
        }
    }

    /// Destroys the value at `at` with a list of steps. `start` adds the
    /// first ones.
    pub(crate) fn destroy_from(&mut self, start: Glue, at: Val) -> Result<(), Stop> {
        let start = self.cx.glue(start);
        let start = self.symbol(Symbol::Func(start));
        self.helper("destroy_from", None, vec![start, at])
    }

    pub(crate) fn push_step(
        &mut self,
        list: Val,
        does: Val,
        at: Val,
        size: Val,
        count: u64,
    ) -> Result<(), Stop> {
        let count = self.num(Kind::I64, count);
        self.helper("push_step", None, vec![list, does, at, size, count])
    }

    /// Adds the call of `f` with `at` to the list.
    pub(crate) fn push_call(&mut self, list: Val, f: Val, at: Val) -> Result<(), Stop> {
        let size = self.num(Kind::I64, 0);
        self.push_step(list, f, at, size, 1)
    }

    fn push_glue(&mut self, list: Val, g: Glue, at: Val) -> Result<(), Stop> {
        let f = self.cx.glue(g);
        let f = self.symbol(Symbol::Func(f));
        self.push_call(list, f, at)
    }

    /// Adds steps to the list, so that they are done in order.
    pub(crate) fn push_steps(&mut self, list: Val, all: Vec<Step>) -> Result<(), Stop> {
        for s in all.into_iter().rev() {
            match s {
                Step::Value(ty, at) => {
                    if let Some(f) = self.step_fn(ty)? {
                        let (f, at) = (self.symbol(Symbol::Func(f)), self.address(at));
                        self.push_call(list, f, at)?;
                    }
                }
                // It runs at once: nothing comes before it.
                Step::User(..) => self.step(s)?,
                Step::Free(at, size) => {
                    let (frees, size) = (self.num(Kind::I64, 0), self.num(Kind::I64, size as u64));
                    self.push_step(list, frees, at, size, 1)?;
                }
                Step::Parts(ty, this) => self.push_glue(list, Glue::Spread(ty, false), this)?,
                Step::Provided(at) => {
                    let by = self.val(Kind::I64);
                    self.emit(Inst::Load(by, at));
                    self.if_not_null(by, |l| l.push_glue(list, Glue::Provided(true), by))?;
                }
                Step::Links(at) => {
                    let link = self.val(Kind::I64);
                    self.emit(Inst::Load(link, at));
                    self.if_not_null(link, |l| l.push_glue(list, Glue::Links(true), link))?;
                }
                Step::FreeLink(at) => {
                    let Some(f) = self.cx.p.helpers.get("free_link").copied() else {
                        return self.refuse("the function `free_link` of the runtime");
                    };
                    let f = self.symbol(Symbol::Func(func_id(f)));
                    self.push_call(list, f, at)?;
                }
            }
        }
        Ok(())
    }

    /// Destroys the value of type `ty` at an address.
    pub(crate) fn drop_at(&mut self, ty: Ty, at: Addr) -> Result<(), Stop> {
        if let Some(to) = self.drop_id(ty)? {
            let at = self.address(at);
            self.call(None, Callee::Func(to), vec![at]);
        }
        Ok(())
    }

    pub(crate) fn drop_loc(&mut self, ty: Ty, l: Loc) -> Result<(), Stop> {
        let layout = self.layout(ty)?;
        let at = self.in_memory(&layout, l);
        self.drop_at(ty, at)
    }

    /// Does all steps in order. A panic in one runs the later ones, and then
    /// goes on.
    pub(crate) fn steps(&mut self, all: Vec<Step>) -> Result<(), Stop> {
        let mut todo = Vec::new();
        for s in all {
            if !matches!(s, Step::Value(ty, _) if self.drop_id(ty)?.is_none()) {
                todo.push(s);
            }
        }
        let pads: Vec<BlockId> = todo.iter().skip(1).map(|_| self.pad()).collect();
        for (n, s) in todo.iter().enumerate() {
            self.unwind = pads.get(n).copied();
            self.step(*s)?;
        }
        self.unwind = None;
        let back = self.cur;
        for (n, pad) in pads.iter().enumerate() {
            self.cur = *pad;
            self.step(todo[n + 1])?;
            match pads.get(n + 1) {
                Some(next) => self.end(Term::Goto(*next, Vec::new())),
                None => self.resume()?,
            }
        }
        self.cur = back;
        Ok(())
    }

    fn step(&mut self, s: Step) -> Result<(), Stop> {
        match s {
            Step::Value(ty, at) => self.drop_at(ty, at),
            Step::User(id, this) => {
                let mut args: Vec<Val> = this.into_iter().collect();
                if self.has_context(id) {
                    // It uses the capabilities of the value.
                    args.insert(0, self.num(Kind::I64, 0));
                }
                self.call(None, Callee::Func(func_id(id)), args);
                Ok(())
            }
            Step::Free(at, size) => {
                let size = self.num(Kind::I64, size as u64);
                self.helper("free", None, vec![at, size])
            }
            Step::Parts(ty, this) => {
                let to = self.cx.glue(Glue::Parts(ty));
                self.call(None, Callee::Func(to), vec![this]);
                Ok(())
            }
            Step::Provided(at) => self.end_provided(at),
            Step::Links(at) => self.end_links(at),
            Step::FreeLink(at) => self.helper("free_link", None, vec![at]),
        }
    }

    /// The body of the function that destroys a `ty`, whose address is its
    /// parameter.
    pub(crate) fn drop_body(&mut self, ty: Ty) -> Result<(), Stop> {
        self.cur = self.pad();
        let this = self.val(Kind::I64);
        self.f.params.push(this);
        self.f.name = format!("{{drop {}}}", display(self.cx.m.db, ty));
        let at = Addr::Val(this, 0);
        let start = Glue::Spread(ty, true);
        match self.cx.p.drops.get(&ty).cloned() {
            Some(Drop::Deep(id, spread)) => {
                self.when_low(|l| {
                    let start = l.symbol(Symbol::Func(func_id(spread)));
                    l.helper("destroy_from", None, vec![start, this])
                })?;
                self.call(None, Callee::Func(func_id(id)), vec![this]);
            }
            Some(Drop::Dynamic) => {
                self.when_low(|l| l.destroy_from(start, this))?;
                self.drop_dyn(at)?;
            }
            Some(Drop::Closure) => {
                self.when_low(|l| l.destroy_from(start, this))?;
                self.drop_closure(at)?;
            }
            Some(Drop::Parts(user)) => {
                let kept = self.kept_at(ty, at)?;
                if kept.is_empty() {
                    self.drop_parts(ty, user, this)?;
                } else {
                    let mut all = vec![Step::Parts(ty, this)];
                    all.extend(kept.into_iter().map(Step::Provided));
                    self.steps(all)?;
                }
            }
            _ => {}
        }
        self.end(Term::Return(None));
        Ok(())
    }

    /// The body of the function that destroys the parts of a `ty`, without
    /// the implementations that it keeps.
    pub(crate) fn drop_inside(&mut self, ty: Ty) -> Result<(), Stop> {
        self.cur = self.pad();
        let this = self.val(Kind::I64);
        self.f.params.push(this);
        self.f.name = format!("{{drop parts of {}}}", display(self.cx.m.db, ty));
        if let Some(Drop::Parts(user)) = self.cx.p.drops.get(&ty) {
            self.drop_parts(ty, *user, this)?;
        }
        self.end(Term::Return(None));
        Ok(())
    }

    pub(crate) fn drop_kept(&mut self, ty: Ty) -> Result<(), Stop> {
        self.cur = self.pad();
        let this = self.val(Kind::I64);
        self.f.params.push(this);
        self.f.name = format!("{{let go of {}}}", display(self.cx.m.db, ty));
        let kept = self.kept_at(ty, Addr::Val(this, 0))?;
        self.steps(kept.into_iter().map(Step::Provided).collect())?;
        self.end(Term::Return(None));
        Ok(())
    }

    /// Does `f` and returns when little of the stack is left. Each way that a
    /// value can be nested without a limit goes through such a place.
    pub(crate) fn when_low(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<(), Stop>,
    ) -> Result<(), Stop> {
        let bare = self.cx.m.bare.is_some();
        if !self.cx.m.has_heap() {
            // Without a heap, no value contains others without a limit.
            return Ok(());
        }
        let [frame, limit] = [(); 2].map(|()| self.val(Kind::I64));
        self.emit(Inst::Frame(frame));
        self.emit(Inst::Local(limit, 0));
        let now = self.val(Kind::I64);
        self.emit(Inst::Load(now, Addr::Val(limit, 0)));
        let rest = if bare {
            // `low_part` in `std/runtime/bare.tsr`.
            let part = self.val(Kind::I64);
            self.emit(Inst::Load(part, Addr::Val(limit, 8)));
            self.bin(Bin::Sub, Kind::I64, frame, part)
        } else {
            self.address(Addr::Val(frame, -LOW))
        };
        let low = self.cmp(Cmp::Lt, false, rest, now);
        let (yes, no) = (self.pad(), self.pad());
        self.end(Term::Branch(low, yes, no));
        self.cur = yes;
        f(self)?;
        self.end(Term::Return(None));
        self.cur = no;
        Ok(())
    }

    /// The function that a table or a closure names, which gets a list of
    /// steps or 0.
    pub(crate) fn any_fn(&mut self, ty: Ty) -> Result<Option<FuncId>, Stop> {
        match self.cx.p.deep.contains(&inner(self.cx.m.db, ty)) {
            true if self.drop_id(ty)?.is_some() => Ok(Some(self.cx.glue(Glue::Any(ty)))),
            _ => self.drop_id(ty),
        }
    }

    pub(crate) fn any_body(&mut self, ty: Ty) -> Result<(), Stop> {
        self.cur = self.pad();
        let (this, list) = (self.val(Kind::I64), self.val(Kind::I64));
        self.f.params.extend([this, list]);
        self.f.name = format!("{{drop {}}}", display(self.cx.m.db, ty));
        let (Some(whole), Some(step)) = (self.drop_id(ty)?, self.step_fn(ty)?) else {
            return self.refuse("a value that has nothing to destroy");
        };
        self.if_not_null(list, |l| {
            l.call(None, Callee::Func(step), vec![this, list]);
            l.end(Term::Return(None));
            l.cur = l.pad();
            Ok(())
        })?;
        self.call(None, Callee::Func(whole), vec![this]);
        self.end(Term::Return(None));
        Ok(())
    }

    /// The body of the function that adds the steps for a `ty` of a deep type
    /// to a list. Without `whole`, its own `drop` ran before.
    pub(crate) fn spread_body(&mut self, ty: Ty, whole: bool) -> Result<(), Stop> {
        self.cur = self.pad();
        let (this, list) = (self.val(Kind::I64), self.val(Kind::I64));
        self.f.params.extend([this, list]);
        self.f.name = format!("{{drop {}}}", display(self.cx.m.db, ty));
        let at = Addr::Val(this, 0);
        match self.cx.p.drops.get(&ty).cloned() {
            Some(Drop::Dynamic) => self.spread_dyn(at, list)?,
            Some(Drop::Closure) => self.spread_closure(at, list)?,
            Some(Drop::Parts(user)) if whole => {
                let kept = self.kept_at(ty, at)?;
                self.push_steps(list, kept.into_iter().map(Step::Provided).collect())?;
                match user {
                    // It can change the parts, and they are destroyed also
                    // when it panics.
                    Some(user) => {
                        self.push_steps(list, vec![Step::Parts(ty, this)])?;
                        let given = (!self.layout(ty)?.is_empty()).then_some(this);
                        self.step(Step::User(user, given))?;
                    }
                    None => self.spread_parts(ty, this, list)?,
                }
            }
            Some(Drop::Parts(_)) => self.spread_parts(ty, this, list)?,
            _ => {}
        }
        self.end(Term::Return(None));
        Ok(())
    }

    fn spread_parts(&mut self, ty: Ty, this: Val, list: Val) -> Result<(), Stop> {
        let (layout, at) = (self.layout(ty)?, Addr::Val(this, 0));
        let db = self.cx.m.db;
        if let TyKind::Array(item, n) = pool(db).kind(ty) {
            let count = pool(db).length(n).unwrap_or(0);
            if let (Some(f), true) = (self.step_fn(item)?, count > 0) {
                let size = self.layout(item)?.size;
                let (f, size) = (
                    self.symbol(Symbol::Func(f)),
                    self.num(Kind::I64, size as u64),
                );
                self.push_step(list, f, this, size, count)?;
            }
            return Ok(());
        }
        let steps = |offsets: &[u32], tys: Vec<Ty>| -> Vec<Step> {
            let all = offsets.iter().zip(tys);
            all.map(|(offset, ty)| Step::Value(ty, at.plus(*offset)))
                .collect()
        };
        let Some((k, offsets)) = &layout.variants else {
            let fields = types::shape::fields(db, ty).unwrap_or_default();
            let tys = fields.into_iter().map(|f| f.1).collect();
            return self.push_steps(list, steps(&layout.fields, tys));
        };
        let variants = types::shape::variants(db, ty).unwrap_or_default();
        let tag = self.val(*k);
        self.emit(Inst::Load(tag, at));
        let done = self.pad();
        for (n, (offsets, v)) in offsets.iter().zip(&variants).enumerate() {
            if v.1.iter().all(|t| self.keeps_nothing(*t)) {
                continue;
            }
            let yes = self.pad();
            self.choose(*k, tag, n as u64, yes);
            let next = std::mem::replace(&mut self.cur, yes);
            self.push_steps(list, steps(offsets, v.1.to_vec()))?;
            self.end(Term::Goto(done, Vec::new()));
            self.cur = next;
        }
        self.end(Term::Goto(done, Vec::new()));
        self.cur = done;
        Ok(())
    }

    /// Destroys `count` values with a loop, the first of them at `start`. A
    /// panic in one goes on after the others are destroyed, in a second loop.
    fn drop_items(&mut self, item: Ty, count: u64, start: Val) -> Result<(), Stop> {
        let Some(f) = self.drop_id(item)? else {
            return Ok(());
        };
        let size = self.layout(item)?.size as u64;
        let (one, size) = (self.num(Kind::I64, 1), self.num(Kind::I64, size));
        let (zero, count) = (self.num(Kind::I64, 0), self.num(Kind::I64, count));
        let [head, done, pad, again, rest, end] = [(); 6].map(|()| self.pad());
        // How many are left, with the one at the address.
        let item_of = |l: &mut Self, at: BlockId| {
            let [left, this] = [(); 2].map(|()| l.val(Kind::I64));
            l.f.blocks[at].params.extend([left, this]);
            l.cur = at;
            (left, this)
        };
        self.end(Term::Goto(head, vec![count, start]));
        let (left, this) = item_of(self, head);
        self.unwind = Some(pad);
        self.call(None, Callee::Func(f), vec![this]);
        self.unwind = None;
        let fewer = self.bin(Bin::Sub, Kind::I64, left, one);
        let next = self.bin(Bin::Add, Kind::I64, this, size);
        let more = self.cmp(Cmp::Ne, false, fewer, zero);
        let on = self.pad();
        self.end(Term::Branch(more, on, done));
        self.cur = on;
        self.end(Term::Goto(head, vec![fewer, next]));
        self.cur = pad;
        let fewer = self.bin(Bin::Sub, Kind::I64, left, one);
        let next = self.bin(Bin::Add, Kind::I64, this, size);
        self.end(Term::Goto(again, vec![fewer, next]));
        let (left, this) = item_of(self, again);
        let more = self.cmp(Cmp::Ne, false, left, zero);
        self.end(Term::Branch(more, rest, end));
        self.cur = rest;
        self.call(None, Callee::Func(f), vec![this]);
        let fewer = self.bin(Bin::Sub, Kind::I64, left, one);
        let next = self.bin(Bin::Add, Kind::I64, this, size);
        self.end(Term::Goto(again, vec![fewer, next]));
        self.cur = end;
        self.resume()?;
        self.cur = done;
        Ok(())
    }

    fn drop_parts(&mut self, ty: Ty, user: Option<mono::FuncId>, this: Val) -> Result<(), Stop> {
        let (layout, at) = (self.layout(ty)?, Addr::Val(this, 0));
        // Nothing is passed for a value without bytes.
        let given = (!layout.is_empty()).then_some(this);
        let mut all: Vec<Step> = user.map(|u| Step::User(u, given)).into_iter().collect();
        let db = self.cx.m.db;
        if let TyKind::Array(item, n) = pool(db).kind(ty) {
            let count = pool(db).length(n).unwrap_or(0);
            if count > MAX_ITEMS {
                return self.drop_items(item, count, this);
            }
            let size = self.layout(item)?.size;
            for i in 0..count {
                all.push(Step::Value(item, at.plus(i as u32 * size)));
            }
            return self.steps(all);
        }
        let Some((k, offsets)) = &layout.variants else {
            let fields = types::shape::fields(db, ty).unwrap_or_default();
            for (offset, (_, ty)) in layout.fields.iter().zip(fields) {
                all.push(Step::Value(ty, at.plus(*offset)));
            }
            return self.steps(all);
        };
        // The fields are destroyed also when the `drop` of the variant panics.
        let pad = (!all.is_empty()).then(|| self.pad());
        self.unwind = pad;
        for s in all {
            self.step(s)?;
        }
        self.unwind = None;
        let variants = types::shape::variants(db, ty).unwrap_or_default();
        let ways = [Some(self.cur), pad];
        let mut end = self.cur;
        for (way, start) in ways.into_iter().enumerate() {
            let Some(start) = start else { continue };
            self.cur = start;
            let tag = self.val(*k);
            self.emit(Inst::Load(tag, at));
            let done = self.pad();
            for (n, (offsets, v)) in offsets.iter().zip(&variants).enumerate() {
                let fields = offsets.iter().zip(&v.1);
                let steps: Vec<Step> = fields
                    .map(|(offset, ty)| Step::Value(*ty, at.plus(*offset)))
                    .collect();
                if v.1.iter().all(|t| self.keeps_nothing(*t)) {
                    continue;
                }
                let yes = self.pad();
                self.choose(*k, tag, n as u64, yes);
                let next = std::mem::replace(&mut self.cur, yes);
                self.steps(steps)?;
                self.end(Term::Goto(done, Vec::new()));
                self.cur = next;
            }
            self.end(Term::Goto(done, Vec::new()));
            self.cur = done;
            match way {
                0 => end = done,
                _ => self.resume()?,
            }
        }
        self.cur = end;
        Ok(())
    }

    fn keeps_nothing(&self, ty: Ty) -> bool {
        let ty = inner(self.cx.m.db, ty);
        matches!(self.cx.p.drops.get(&ty), None | Some(Drop::Nothing))
    }
}
