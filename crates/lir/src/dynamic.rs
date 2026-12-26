//! Values that carry their type: `dyn` values and errors of a set
//! (`docs/internals/specs/lir.md`, trait types).

use crate::ir::*;
use crate::layout::Layout;
use crate::lower::{Cx, Glue, Loc, Lower, Stop, func_id, inner};
use sir::{Arg, ValueId};
use types::{Ty, TyKind, pool};

/// Where the parts of a table are: the size of the value, the function that
/// destroys it, and the methods.
const TABLE_DROP: u32 = 8;
const TABLE_METHODS: u32 = 16;

/// The kinds of the parameters of a function, and the one of its result.
type Kinds = (Vec<Kind>, Option<Kind>);

impl Cx<'_, '_> {
    /// A function that is the method number `n` in some table.
    pub fn any_method(&self, n: u32) -> Option<mono::FuncId> {
        let mut all = self.p.tables.values();
        all.find_map(|t| t.get(n as usize).copied().flatten())
    }
}

impl Lower<'_, '_, '_> {
    /// The body of [`Glue::Forward`]. `like` has the kinds of the
    /// parameters and of the result.
    pub(crate) fn forward(&mut self, n: u32, like: Option<Kinds>) -> Result<(), Stop> {
        self.cur = self.pad();
        let Some((params, result)) = like else {
            self.end(Term::Unreachable);
            return Ok(());
        };
        let params: Vec<Val> = params.iter().map(|k| self.val(*k)).collect();
        self.f.params.clone_from(&params);
        self.f.result = result;
        let mut given = params;
        // The place for a result in memory comes first, and then the context.
        let method = self
            .cx
            .any_method(n)
            .map(|id| self.cx.p.funcs[id].code.clone());
        let to = match method {
            Some(code) => self.layout(code.f.result)?,
            None => self.layout(Ty::UNIT)?,
        };
        let in_memory = to.scalar.is_none() && !to.is_empty();
        let this = in_memory as usize + self.cx.p.with_context[n as usize] as usize;
        let at = given[this];
        let [value, table, to] = [(); 3].map(|()| self.val(Kind::I64));
        self.emit(Inst::Load(value, Addr::Val(at, 0)));
        self.emit(Inst::Load(table, Addr::Val(at, 8)));
        let method = (TABLE_METHODS + 8 * n) as i32;
        self.emit(Inst::Load(to, Addr::Val(table, method)));
        given[this] = value;
        let result = result.map(|k| self.val(k));
        self.call(result, Callee::Addr(to), given);
        self.end(Term::Return(result));
        Ok(())
    }

    /// The address of the table of `ty`.
    pub(crate) fn table(&mut self, ty: Ty) -> Result<Val, Stop> {
        let id = match self.cx.tables.get(&ty) {
            Some(id) => *id,
            None => {
                let size = self.layout(ty)?.size as u64;
                let methods: Vec<Option<FuncId>> = match self.cx.p.tables.get(&ty) {
                    Some(all) => all.iter().map(|m| m.map(func_id)).collect(),
                    None if matches!(pool(self.cx.m.db).kind(ty), TyKind::Dyn(_)) => {
                        let all = 0..self.cx.p.with_context.len() as u32;
                        let known = |n| self.cx.any_method(n).map(|_| n);
                        let all: Vec<Option<u32>> = all.map(known).collect();
                        let mut glue = |n| self.cx.glue(Glue::Forward(n));
                        all.into_iter().map(|n| n.map(&mut glue)).collect()
                    }
                    None => return self.refuse("a type without a table"),
                };
                let mut refs = Vec::new();
                if let Some(id) = self.any_fn(ty)? {
                    refs.push((TABLE_DROP, Symbol::Func(id)));
                }
                for (n, m) in methods.iter().enumerate() {
                    if let Some(id) = m {
                        let at = TABLE_METHODS + 8 * n as u32;
                        refs.push((at, Symbol::Func(*id)));
                    }
                }
                let mut bytes = size.to_le_bytes().to_vec();
                bytes.resize(TABLE_METHODS as usize + 8 * methods.len(), 0);
                let id = self.cx.data.push(Data { bytes, refs });
                self.cx.tables.insert(ty, id);
                id
            }
        };
        Ok(self.symbol(Symbol::Data(id)))
    }

    /// Memory on the heap.
    pub(crate) fn allocate(&mut self, size: u32) -> Result<Val, Stop> {
        let size = self.num(Kind::I64, size as u64);
        let at = self.val(Kind::I64);
        self.helper("allocate", Some(at), vec![size])?;
        Ok(at)
    }

    /// Moves the value of type `from` to the heap, as a `dyn` value.
    pub(crate) fn make_dyn(&mut self, from: Ty, v: Loc) -> Result<Loc, Stop> {
        let to = self.slot(&Layout::of(16, 8));
        let from = inner(self.cx.m.db, from);
        match pool(self.cx.m.db).kind(from) {
            TyKind::Dyn(_) => return Ok(v),
            // The error itself is what the `dyn` value holds.
            TyKind::ErrorSet(all) => {
                let Loc::Mem(at) = v else {
                    return self.refuse("a set of errors without a place");
                };
                self.each_member(from, at, |l, n, payload| {
                    let ty = all[n as usize];
                    let v = l.load(ty, payload)?;
                    let made = l.make_dyn(ty, v)?;
                    l.store_bytes(to, made, 16);
                    Ok(())
                })?;
            }
            _ => {
                let at = {
                    let size = self.layout(from)?.size;
                    self.allocate(size)?
                };
                self.store(from, Addr::Val(at, 0), v)?;
                let table = self.table(from)?;
                self.emit(Inst::Store(to, at));
                self.emit(Inst::Store(to.plus(8), table));
            }
        }
        Ok(Loc::Mem(to))
    }

    fn store_bytes(&mut self, to: Addr, v: Loc, size: u32) {
        if let Loc::Mem(from) = v {
            self.emit(Inst::Copy(to, from, size));
        }
    }

    /// Runs `f` in a block for each member of the error set at `at`, with
    /// its number and the place of the error. Goes on after all of them.
    fn each_member(
        &mut self,
        set: Ty,
        at: Addr,
        mut f: impl FnMut(&mut Self, u32, Addr) -> Result<(), Stop>,
    ) -> Result<(), Stop> {
        let layout = self.layout(set)?;
        let Some((k, all)) = &layout.variants else {
            return self.refuse("a set of errors without variants");
        };
        let tag = self.val(*k);
        self.emit(Inst::Load(tag, at));
        let done = self.f.blocks.push(Block::default());
        for (n, offsets) in all.iter().enumerate() {
            let yes = self.f.blocks.push(Block::default());
            self.choose(*k, tag, n as u64, yes);
            let next = std::mem::replace(&mut self.cur, yes);
            f(self, n as u32, at.plus(offsets[0]))?;
            self.end(Term::Goto(done, Vec::new()));
            self.cur = next;
        }
        self.end(Term::Unreachable);
        self.cur = done;
        Ok(())
    }

    /// The error or the set of errors `v` as one of the larger set `to`, or as
    /// an `Error`.
    pub(crate) fn widen_error(&mut self, from: Ty, to: Ty, v: Loc) -> Result<Loc, Stop> {
        if from == to {
            return Ok(v);
        }
        if from == Ty::NEVER {
            // Generic code for a function that can't fail; it never runs.
            let layout = self.layout(to)?;
            return Ok(match layout.scalar {
                Some(s) => {
                    let k = self.kind(s)?;
                    Loc::Val(self.num(k, 0))
                }
                None if layout.is_empty() => Loc::None,
                None => Loc::Mem(self.slot(&layout)),
            });
        }
        let db = self.cx.m.db;
        match (pool(db).kind(from), pool(db).kind(to)) {
            (TyKind::ErrorSet(all), TyKind::ErrorSet(_)) => {
                let layout = self.layout(to)?;
                let (slot, Loc::Mem(at)) = (self.slot(&layout), v) else {
                    return self.refuse("a set of errors without a place");
                };
                self.each_member(from, at, |l, n, payload| {
                    let ty = all[n as usize];
                    let v = l.load(ty, payload)?;
                    l.put_error(ty, to, v, slot)
                })?;
                Ok(Loc::Mem(slot))
            }
            (_, TyKind::ErrorSet(_)) => {
                let layout = self.layout(to)?;
                let slot = self.slot(&layout);
                self.put_error(from, to, v, slot)?;
                Ok(Loc::Mem(slot))
            }
            (_, TyKind::Dyn(_)) => self.make_dyn(from, v),
            _ => self.refuse("an error that becomes something else than a set"),
        }
    }

    fn put_error(&mut self, ty: Ty, set: Ty, v: Loc, to: Addr) -> Result<(), Stop> {
        let layout = self.layout(set)?;
        let n = mono::member(self.cx.m, set, ty);
        let (Some(n), Some((k, all))) = (n, &layout.variants) else {
            return self.refuse("an error that isn't in its set");
        };
        let tag = self.num(*k, n as u64);
        self.emit(Inst::Store(to, tag));
        self.store(ty, to.plus(all[n as usize][0]), v)
    }

    /// The place of a value of type `from`, lent as a `to`: a `dyn` value, or
    /// an `Option` of one. Nothing owns what this makes.
    pub(crate) fn lent_as(&mut self, from: Ty, to: Ty, at: Addr) -> Result<Addr, Stop> {
        if from == to {
            return Ok(at);
        }
        let db = self.cx.m.db;
        match (pool(db).kind(from), pool(db).kind(to)) {
            (TyKind::Dyn(_), TyKind::Dyn(_)) => Ok(at),
            // The error that the set holds is what is lent.
            (TyKind::ErrorSet(all), TyKind::Dyn(_)) => {
                let slot = self.slot(&Layout::of(16, 8));
                self.each_member(from, at, |l, n, payload| {
                    let one = l.lent_as(all[n as usize], to, payload)?;
                    l.store_bytes(slot, Loc::Mem(one), 16);
                    Ok(())
                })?;
                Ok(slot)
            }
            (_, TyKind::Dyn(_)) => {
                let slot = self.slot(&Layout::of(16, 8));
                let at = self.address(at);
                let table = self.table(from)?;
                self.emit(Inst::Store(slot, at));
                self.emit(Inst::Store(slot.plus(8), table));
                Ok(slot)
            }
            (TyKind::Array(_, len), TyKind::Adt(i, _)) if &*i.name == "List" => {
                let Some(len) = pool(db).length(len) else {
                    return self.refuse("an array whose length isn't known");
                };
                // A list without room of its own: it owns nothing.
                let slot = self.slot(&Layout::of(24, 8));
                let at = self.address(at);
                let (len, room) = (self.num(Kind::I64, len), self.num(Kind::I64, 0));
                self.emit(Inst::Store(slot, at));
                self.emit(Inst::Store(slot.plus(8), len));
                self.emit(Inst::Store(slot.plus(16), room));
                Ok(slot)
            }
            (_, TyKind::Adt(_, args)) if args.len() == 1 => {
                let layout = self.layout(to)?;
                let part = self.lent_as(from, args[0], at)?;
                let (slot, Some((k, all))) = (self.slot(&layout), &layout.variants) else {
                    return self.refuse("a value lent as another type");
                };
                // `some` is the first variant.
                let tag = self.num(*k, 0);
                self.emit(Inst::Store(slot, tag));
                let size = self.layout(args[0])?.size;
                self.emit(Inst::Copy(slot.plus(all[0][0]), part, size));
                Ok(slot)
            }
            _ => self.refuse("a value lent as another type"),
        }
    }

    /// Calls the method number `n` of a `dyn` value, the first argument.
    pub(crate) fn call_dynamic(
        &mut self,
        sir: &sir::Function,
        n: u32,
        args: &[Arg],
        r: ValueId,
    ) -> Result<Loc, Stop> {
        let this = match args.first() {
            Some(Arg::Own(v) | Arg::Lend(v)) => self.loc(*v)?,
            Some(a @ (Arg::Read(p) | Arg::Mut(p))) => {
                _ = a;
                Loc::Mem(self.place(sir, p)?)
            }
            Some(Arg::ReadAs(p, to)) => {
                let from = self.place_ty(sir, p)?;
                let at = self.place(sir, p)?;
                Loc::Mem(self.lent_as(from, *to, at)?)
            }
            None => Loc::None,
        };
        let Loc::Mem(this) = this else {
            return self.refuse("a call of a trait type without a value");
        };
        let mut given = Vec::new();
        for a in &args[1..] {
            given.extend(self.arg(sir, a)?);
        }
        let result = self.place_for(sir, r)?;
        self.call_method(this, n, given, result)?;
        Ok(result)
    }

    /// Calls the method number `n` of the `dyn` value at `this`.
    pub(crate) fn call_method(
        &mut self,
        this: Addr,
        n: u32,
        args: Vec<Val>,
        result: Loc,
    ) -> Result<(), Stop> {
        let (at, table, to) = (
            self.val(Kind::I64),
            self.val(Kind::I64),
            self.val(Kind::I64),
        );
        self.emit(Inst::Load(at, this));
        self.emit(Inst::Load(table, this.plus(8)));
        self.emit(Inst::Load(
            to,
            Addr::Val(table, (TABLE_METHODS + 8 * n) as i32),
        ));
        let mut given = Vec::new();
        if self.cx.p.with_context[n as usize] {
            given.push(self.context());
        }
        given.push(at);
        given.extend(args);
        self.call_into(result, Callee::Addr(to), given);
        Ok(())
    }

    /// Destroys the value behind the `dyn` value at `at`, and gives back its
    /// memory.
    pub(crate) fn drop_dyn(&mut self, at: Addr) -> Result<(), Stop> {
        let (value, table, to) = (
            self.val(Kind::I64),
            self.val(Kind::I64),
            self.val(Kind::I64),
        );
        self.emit(Inst::Load(value, at));
        self.emit(Inst::Load(table, at.plus(8)));
        self.emit(Inst::Load(to, Addr::Val(table, TABLE_DROP as i32)));
        let size = self.val(Kind::I64);
        self.emit(Inst::Load(size, Addr::Val(table, 0)));
        // The memory is given back also when the `drop` panics.
        let pad = self.pad();
        self.if_not_null(to, |l| {
            let direct = l.num(Kind::I64, 0);
            l.unwind = Some(pad);
            l.call(None, Callee::Addr(to), vec![value, direct]);
            l.unwind = None;
            Ok(())
        })?;
        self.helper("free", None, vec![value, size])?;
        let back = std::mem::replace(&mut self.cur, pad);
        self.helper("free", None, vec![value, size])?;
        self.resume()?;
        self.cur = back;
        Ok(())
    }

    /// Adds the steps that destroy the `dyn` value at `at`: what its table
    /// says, and then its memory.
    pub(crate) fn spread_dyn(&mut self, at: Addr, list: Val) -> Result<(), Stop> {
        let [value, table, to, size] = [(); 4].map(|()| self.val(Kind::I64));
        self.emit(Inst::Load(value, at));
        self.emit(Inst::Load(table, at.plus(8)));
        self.emit(Inst::Load(to, Addr::Val(table, TABLE_DROP as i32)));
        self.emit(Inst::Load(size, Addr::Val(table, 0)));
        let frees = self.num(Kind::I64, 0);
        self.push_step(list, frees, value, size, 1)?;
        self.if_not_null(to, |l| l.push_call(list, to, value))
    }

    /// Runs `f` if the address `v` isn't 0.
    pub(crate) fn if_not_null(
        &mut self,
        v: Val,
        f: impl FnOnce(&mut Self) -> Result<(), Stop>,
    ) -> Result<(), Stop> {
        let zero = self.num(Kind::I64, 0);
        let is = self.cmp(Cmp::Ne, false, v, zero);
        let (yes, no) = (self.pad(), self.pad());
        self.end(Term::Branch(is, yes, no));
        self.cur = yes;
        f(self)?;
        self.end(Term::Goto(no, Vec::new()));
        self.cur = no;
        Ok(())
    }

    /// A new block, which isn't the current one.
    pub(crate) fn pad(&mut self) -> BlockId {
        self.f.blocks.push(Block::default())
    }
}
