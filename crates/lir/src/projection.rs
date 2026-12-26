//! `subscript`: a function that lends a part of its parameters, and goes on
//! when the caller doesn't use it any more (`docs/internals/specs/lir.md`,
//! projections).
//!
//! It becomes a function up to `yield`, which returns the address. When
//! something is left to do, its variables are in memory of their own, and a
//! second function does the rest with them.

use crate::ir::*;
use crate::lower::{Cx, Glue, Loc, Lower, Stop, func_id};
use base::hash::FastMap;
use base::idx::Idx;
use mono::{Called, Drop};
use sir::{Arg, Op, ValueId};

/// What a `subscript` with a second part needs while it is lowered.
pub(crate) struct Rest {
    /// The address of its memory. Both parts give this value a meaning.
    memory: Val,
    /// The values for the size of the memory, which is known at the end.
    sizes: Vec<Val>,
    /// The blocks that end with a `yield`, and where they go on.
    yields: Vec<(BlockId, BlockId)>,
}

/// Which part of a `subscript` is wanted.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    First,
    Second,
}

pub(crate) fn is_projection(sir: &sir::Function) -> bool {
    // One that always panics has no `yield` left, and is called like others.
    if matches!(sir.id, types::FnRef::Subscript { .. }) {
        return true;
    }
    let yields = |b: &sir::Block| matches!(b.term, Some(sir::Term::Yield { .. }));
    sir.blocks.iter().any(yields)
}

impl Cx<'_, '_> {
    /// Whether the `subscript` has something to do after its `yield`. In
    /// `within` are those that are being looked at: one that only ends
    /// itself does nothing.
    pub fn goes_on(&self, id: mono::FuncId, within: &mut Vec<mono::FuncId>) -> bool {
        // An implementation that `using` provides can end there.
        if !self.p.provided.is_empty() {
            return true;
        }
        if within.contains(&id) {
            return false;
        }
        within.push(id);
        let f = &self.p.funcs[id];
        let sir = &f.code.f;
        let mut seen = vec![false; sir.blocks.len()];
        let mut work: Vec<sir::BlockId> = Vec::new();
        for (b, live) in sir.blocks.iter().zip(&f.live) {
            if let (Some(sir::Term::Yield { next, .. }), true) = (&b.term, live) {
                work.push(*next);
            }
        }
        while let Some(b) = work.pop() {
            if std::mem::replace(&mut seen[b.index()], true) {
                continue;
            }
            for i in &sir.blocks[b].insts {
                let nothing = match i.op.inner() {
                    Op::Const(_) | Op::Live(_) | Op::Dead(_) => true,
                    Op::DropPlace(p) => sir::verify::place_ty(self.m.db, sir, p)
                        .is_ok_and(|ty| matches!(self.p.drops.get(&ty), Some(Drop::Nothing))),
                    Op::EndAccess(v) => match f.calls.get(v) {
                        Some(Called::Func(inner)) => !self.goes_on(*inner, within),
                        _ => true,
                    },
                    _ => false,
                };
                if !nothing {
                    return true;
                }
            }
            match &sir.blocks[b].term {
                Some(sir::Term::Goto(t)) => work.push(t.block),
                Some(sir::Term::Return(_) | sir::Term::Unreachable) => {}
                _ => return true,
            }
        }
        false
    }
}

impl Lower<'_, '_, '_> {
    /// Puts the variables of a `subscript` with a second part in memory of
    /// their own, which ends with it, also after a panic.
    pub(crate) fn start_rest(&mut self, id: mono::FuncId) -> Result<(), Stop> {
        if !self.cx.goes_on(id, &mut Vec::new()) {
            return Ok(());
        }
        let size = self.num(Kind::I64, 0);
        let memory = self.val(Kind::I64);
        self.helper("allocate", Some(memory), vec![size])?;
        self.rest = Some(Rest {
            memory,
            sizes: vec![size],
            yields: Vec::new(),
        });
        // Where the caller finds it.
        let to = self.val(Kind::I64);
        self.f.params.push(to);
        self.emit(Inst::Store(Addr::Val(to, 0), memory));
        Ok(())
    }

    /// Gives the memory of the variables back, if there is any.
    pub(crate) fn end_rest(&mut self) -> Result<(), Stop> {
        let Some(memory) = self.rest.as_ref().map(|r| r.memory) else {
            return Ok(());
        };
        let size = self.num(Kind::I64, 0);
        if let Some(r) = &mut self.rest {
            r.sizes.push(size);
        }
        self.helper("free", None, vec![memory, size])
    }

    /// `yield`: the first part ends with the address.
    pub(crate) fn lend(&mut self, at: Addr, next: BlockId) {
        let at = self.address(at);
        if let Some(r) = &mut self.rest {
            r.yields.push((self.cur, next));
        }
        self.end(Term::Return(Some(at)));
    }

    /// `project`: an access to what a `subscript` lends.
    pub(crate) fn project(
        &mut self,
        sir: &sir::Function,
        args: &[Arg],
        r: ValueId,
    ) -> Result<Loc, Stop> {
        let Some(Called::Func(id)) = self.src.calls.get(&r) else {
            return self.refuse("a `subscript` without a body");
        };
        let id = *id;
        let mut given = Vec::new();
        for a in args {
            given.extend(self.lent_arg(sir, a)?);
        }
        given = self.with_context(id, given);
        if self.cx.goes_on(id, &mut Vec::new()) {
            let memory = self.slot(&crate::layout::Layout::of(8, 8));
            given.push(self.address(memory));
            self.projections.insert(r, (id, memory));
        }
        let at = self.val(Kind::I64);
        self.call(Some(at), Callee::Func(func_id(id)), given);
        Ok(Loc::Val(at))
    }

    /// An argument for a `subscript`: always an address, because what it
    /// lends can be a part of it.
    fn lent_arg(&mut self, sir: &sir::Function, a: &Arg) -> Result<Option<Val>, Stop> {
        let ty = match a {
            Arg::Own(v) | Arg::Lend(v) => sir.values[*v].ty,
            Arg::Mut(_) => return self.arg(sir, a),
            Arg::ReadAs(_, to) => *to,
            Arg::Read(p) => self.place_ty(sir, p)?,
        };
        let layout = self.layout(ty)?;
        let Some(v) = self.arg(sir, a)? else {
            return Ok(None);
        };
        if layout.scalar.is_none() || matches!(a, Arg::ReadAs(..)) {
            return Ok(Some(v));
        }
        let at = self.slot(&layout);
        self.emit(Inst::Store(at, v));
        Ok(Some(self.address(at)))
    }

    /// The end of an access that `project` opened. Says whether it was one.
    pub(crate) fn end_projection(&mut self, access: ValueId) -> Result<bool, Stop> {
        let Some((id, memory)) = self.projections.get(&access).copied() else {
            return Ok(false);
        };
        let v = self.val(Kind::I64);
        self.emit(Inst::Load(v, memory));
        let rest = self.cx.glue(Glue::Rest(id));
        self.call(None, Callee::Func(rest), vec![v]);
        Ok(true)
    }
}

/// One part of the lowered `subscript` `f`.
pub(crate) fn split(mut f: Func, rest: Rest, part: Part) -> Func {
    let Rest {
        memory,
        sizes,
        yields,
    } = rest;
    // What each `yield` leaves for the second part.
    let saved: Vec<Vec<Val>> = yields
        .iter()
        .map(|(_, next)| {
            let region = reached(&f, *next);
            let mut defined = vec![false; f.vals.len()];
            defined[memory.index()] = true;
            let mut used = Vec::new();
            for (b, _) in f.blocks.iter().zip(&region).filter(|b| *b.1) {
                b.params.iter().for_each(|p| defined[p.index()] = true);
                for i in &b.insts {
                    i.each_use(&mut |v| used.push(v));
                    if let Some(v) = i.result() {
                        defined[v.index()] = true;
                    }
                }
                if let Some(t) = &b.term {
                    t.each_use(&mut |v| used.push(v));
                }
            }
            used.retain(|v| !defined[v.index()]);
            used.sort_by_key(|v| v.index());
            used.dedup();
            used
        })
        .collect();
    // The memory has the number of the `yield`, the variables, and the values.
    let mut size = 8u32;
    let mut slots = Vec::new();
    for s in f.slots.iter() {
        size = size.next_multiple_of(s.align.max(1));
        slots.push(size);
        size += s.size;
    }
    size = size.next_multiple_of(8);
    let mut places: FastMap<Val, u32> = FastMap::default();
    let mut all: Vec<Val> = Vec::new();
    for v in saved.iter().flatten() {
        places.entry(*v).or_insert_with(|| {
            all.push(*v);
            size += 8;
            size - 8
        });
    }
    let at = |n: u32| Addr::Val(memory, n as i32);
    for b in f.blocks.iter_mut() {
        for i in &mut b.insts {
            if let Inst::Const(v, n) = i
                && sizes.contains(v)
            {
                *n = size as u64;
            }
            i.each_addr_mut(&mut |a| {
                if let Addr::Slot(s, o) = *a {
                    *a = at(slots[s.index()]).plus(o as u32);
                }
            });
        }
    }
    crate::debug::moved(&mut f.vars, memory, &slots);
    f.slots = Default::default();
    match part {
        Part::First => {
            for (n, ((b, _), saved)) in yields.iter().zip(&saved).enumerate() {
                let number = f.vals.push(Kind::I64);
                let b = &mut f.blocks[*b];
                b.insts.push(Inst::Const(number, n as u64));
                b.insts.push(Inst::Store(at(0), number));
                for v in saved {
                    b.insts.push(Inst::Store(at(places[v]), *v));
                }
            }
        }
        Part::Second => {
            f.params = vec![memory];
            f.result = None;
            f.name = format!("{{end {}}}", f.name);
            let mut insts: Vec<Inst> = all.iter().map(|v| Inst::Load(*v, at(places[v]))).collect();
            let number = f.vals.push(Kind::I64);
            insts.push(Inst::Load(number, at(0)));
            let mut cur = BlockId::from_usize(0);
            f.blocks[cur] = Block {
                insts,
                ..Block::default()
            };
            // The last one needs no question.
            for (n, (_, next)) in yields.iter().enumerate().skip(1) {
                let (k, same) = (f.vals.push(Kind::I64), f.vals.push(Kind::I8));
                let no = f.blocks.push(Block::default());
                let b = &mut f.blocks[cur];
                b.insts.push(Inst::Const(k, n as u64));
                b.insts.push(Inst::Cmp {
                    op: Cmp::Eq,
                    signed: false,
                    to: same,
                    a: number,
                    b: k,
                });
                b.term = Some(Term::Branch(same, *next, no));
                cur = no;
            }
            f.blocks[cur].term = Some(match yields.first() {
                Some((_, next)) => Term::Goto(*next, Vec::new()),
                None => Term::Unreachable,
            });
        }
    }
    leave_out(&mut f);
    f
}

/// Empties the blocks of the other part.
pub(crate) fn leave_out(f: &mut Func) {
    let used = reached(f, BlockId::from_usize(0));
    for (b, _) in f.blocks.iter_mut().zip(used).filter(|b| !b.1) {
        *b = Block {
            term: Some(Term::Unreachable),
            ..Block::default()
        };
    }
}

/// The blocks that can run after `start`, with itself.
fn reached(f: &Func, start: BlockId) -> Vec<bool> {
    let mut seen = vec![false; f.blocks.len()];
    let mut work = vec![start];
    while let Some(b) = work.pop() {
        if std::mem::replace(&mut seen[b.index()], true) {
            continue;
        }
        work.extend(f.blocks[b].insts.iter().filter_map(Inst::exit));
        if let Some(t) = &f.blocks[b].term {
            t.each_target(&mut |to| work.push(to));
        }
    }
    seen
}
