//! Builds the body of a function, one instruction at a time.
//!
//! A builder has a current block, where instructions go, a current span, and
//! a current cleanup block, which every instruction that may panic gets.
//! Mistakes in the program were reported by the checker, so a builder
//! doesn't report any: what it is given wrongly shows in
//! [`verify`](mod@crate::verify).

use crate::declare::header;
use crate::ir::*;
use crate::verify::place_ty;
use base::idx::Idx;
use base::source::Span;
use db::Db;
use std::rc::Rc;
use types::{Scalar, Ty, TyKind, pool};

#[derive(Debug)]
pub struct Builder<'a> {
    db: &'a Db,
    f: Function,
    block: BlockId,
    span: Span,
    cleanup: Option<BlockId>,
    /// Set while a cleanup block is built: new blocks are cleanup blocks.
    in_cleanup: bool,
}

impl<'a> Builder<'a> {
    /// Starts the body of `f`, a function that is only declared.
    pub fn new(db: &'a Db, mut f: Function) -> Builder<'a> {
        assert_eq!(f.stage, Stage::Declared, "the function has a body already");
        f.stage = Stage::Raw;
        let block = f.blocks.push(Block::default());
        let span = f.span;
        Builder {
            db,
            f,
            block,
            span,
            cleanup: None,
            in_cleanup: false,
        }
    }

    /// Removes the blocks that nothing leads to.
    pub fn prune(&mut self) {
        prune(&mut self.f);
    }

    /// The function, at `stage`.
    pub fn finish(mut self, stage: Stage) -> Function {
        self.f.stage = stage;
        self.f
    }

    pub fn function(&self) -> &Function {
        &self.f
    }

    /// The source of the instructions that follow.
    pub fn set_span(&mut self, span: Span) {
        self.span = span;
    }

    /// The cleanup block of the instructions that follow; returns the one
    /// before.
    pub fn set_cleanup(&mut self, block: Option<BlockId>) -> Option<BlockId> {
        std::mem::replace(&mut self.cleanup, block)
    }

    // ---- Blocks -----------------------------------------------------------

    /// A new block, not yet the current one.
    pub fn new_block(&mut self) -> BlockId {
        self.f.blocks.push(Block {
            cleanup: self.in_cleanup,
            ..Block::default()
        })
    }

    /// Whether the blocks made from now on are cleanup blocks; returns what
    /// it was.
    pub fn set_in_cleanup(&mut self, on: bool) -> bool {
        std::mem::replace(&mut self.in_cleanup, on)
    }

    /// A new block reached only by a panic.
    pub fn new_cleanup(&mut self) -> BlockId {
        self.f.blocks.push(Block {
            cleanup: true,
            ..Block::default()
        })
    }

    /// Adds a parameter to a block.
    pub fn block_param(&mut self, block: BlockId, ty: Ty) -> ValueId {
        let v = self.value(ty, ValueKind::Owned);
        self.f.blocks[block].params.push(v);
        v
    }

    /// Makes `block` the current one.
    pub fn switch_to(&mut self, block: BlockId) {
        self.block = block;
    }

    pub fn current(&self) -> BlockId {
        self.block
    }

    /// Whether the current block has ended, for example with `return`: what
    /// follows in the source can't be reached.
    pub fn ended(&self) -> bool {
        self.f.blocks[self.block].term.is_some()
    }

    /// Ends the current block. A block that has ended keeps its first end.
    pub fn end(&mut self, term: Term) {
        let block = &mut self.f.blocks[self.block];
        if block.term.is_none() {
            block.scope = self.cleanup;
            block.term = Some(term);
        }
    }

    pub fn goto(&mut self, block: BlockId, args: Vec<ValueId>) {
        self.end(Term::Goto(Target { block, args }));
    }

    // ---- Instructions -----------------------------------------------------

    /// A variable, or a temporary when `name` is `None`.
    pub fn local(&mut self, name: Option<&str>, ty: Ty, mutable: bool) -> LocalId {
        self.f.locals.push(Local {
            name: name.map(Rc::from),
            ty,
            param: None,
            mutable,
            span: self.span,
        })
    }

    /// Adds a closure to the function; returns its number.
    pub fn add_closure(&mut self, f: Function) -> u32 {
        self.f.closures.push(Rc::new(f));
        self.f.closures.len() as u32 - 1
    }

    pub fn add_clause(&mut self, c: Clause) {
        self.f.clauses.push(c);
    }

    /// The guard at `span`, of an arm whose pattern declares `locals`.
    pub fn add_guard(&mut self, span: Span, locals: Vec<LocalId>) {
        self.f.guards.push((span, locals));
    }

    fn value(&mut self, ty: Ty, kind: ValueKind) -> ValueId {
        self.f.values.push(Value {
            ty,
            kind,
            discarded: false,
        })
    }

    /// Adds an instruction without a result. After the end of a block it is
    /// left out: it can't be reached.
    pub fn push(&mut self, op: Op) {
        self.push_inst(op, None);
    }

    /// Adds an instruction whose result is an owned value of type `ty`.
    pub fn push_value(&mut self, op: Op, ty: Ty) -> ValueId {
        let v = self.value(ty, ValueKind::Owned);
        self.push_inst(op, Some(v));
        v
    }

    fn push_access(&mut self, op: Op, ty: Ty, mutable: bool) -> ValueId {
        let v = self.value(ty, ValueKind::Access { mutable });
        self.push_inst(op, Some(v));
        v
    }

    fn push_inst(&mut self, op: Op, result: Option<ValueId>) {
        if self.ended() {
            return;
        }
        let cleanup = self.cleanup.filter(|_| op.can_panic());
        self.f.blocks[self.block].insts.push(Inst {
            op,
            result,
            cleanup,
            scope: self.cleanup,
            span: self.span,
        });
    }

    /// The type of a place; the error type for a place that doesn't exist.
    pub fn place_ty(&self, place: &Place) -> Ty {
        place_ty(self.db, &self.f, place).unwrap_or(Ty::ERROR)
    }

    /// Field number `i` of the struct or tuple at `place`.
    pub fn field(&self, place: Place, i: u32) -> Place {
        let step = field_step(self.db, self.place_ty(&place), i);
        place.project(step)
    }

    pub fn value_ty(&self, v: ValueId) -> Ty {
        self.f.values[v].ty
    }

    pub fn constant(&mut self, c: Const, ty: Ty) -> ValueId {
        self.push_value(Op::Const(c), ty)
    }

    pub fn unit(&mut self) -> ValueId {
        self.constant(Const::Unit, Ty::UNIT)
    }

    pub fn unary(&mut self, op: UnOp, v: ValueId) -> ValueId {
        let ty = self.value_ty(v);
        self.push_value(Op::Unary(op, v), ty)
    }

    pub fn binary(&mut self, op: BinOp, a: ValueId, b: ValueId) -> ValueId {
        let ty = if op.compares() {
            Ty::scalar(Scalar::Bool)
        } else {
            self.value_ty(a)
        };
        self.push_value(Op::Binary(op, a, b), ty)
    }

    pub fn load(&mut self, how: Load, place: impl Into<Place>) -> ValueId {
        let place = place.into();
        let ty = self.place_ty(&place);
        self.push_value(Op::Load(how, place), ty)
    }

    /// The program computes `v` and uses it for nothing, as in `a;`.
    pub fn discard(&mut self, v: ValueId) {
        self.f.values[v].discarded = true;
    }

    pub fn store(&mut self, how: Store, place: impl Into<Place>, v: ValueId) {
        self.push(Op::Store(how, place.into(), v));
    }

    pub fn tag(&mut self, place: impl Into<Place>) -> ValueId {
        self.push_value(Op::Tag(place.into()), Ty::scalar(Scalar::Int64))
    }

    /// The type a call returns: the result of the function's header.
    fn callee_result(&self, callee: &Callee) -> Ty {
        let h = match callee {
            Callee::Fn {
                func,
                self_ty,
                targs,
            } => header(self.db, func, *self_ty, targs),
            Callee::Cap { cap, name } => {
                let func = FnRef::TraitMethod {
                    trait_: cap.clone(),
                    name: name.clone(),
                };
                header(self.db, &func, None, &[])
            }
            Callee::Value(_) | Callee::Place(_) => {
                let ty = match callee {
                    Callee::Place(p) => self.place_ty(p),
                    Callee::Value(v) => self.value_ty(*v),
                    _ => unreachable!("matched above"),
                };
                return match pool(self.db).kind(ty) {
                    TyKind::Fn(_, ret, fails) => crate::declare::result_ty(self.db, ret, fails),
                    _ => Ty::ERROR,
                };
            }
        };
        h.map_or(Ty::ERROR, |h| h.result)
    }

    /// A call. When the function never returns, the block ends.
    pub fn call(&mut self, callee: Callee, args: Vec<Arg>) -> ValueId {
        let ty = self.callee_result(&callee);
        self.call_as(callee, args, ty)
    }

    /// A call whose result type is known better than from the header, which
    /// may name associated types.
    pub fn call_as(&mut self, callee: Callee, args: Vec<Arg>, ty: Ty) -> ValueId {
        let v = self.push_value(Op::Call(Box::new(callee), args), ty);
        if ty == Ty::NEVER {
            self.end(Term::Unreachable);
        }
        v
    }

    pub fn begin_access(&mut self, mutable: bool, place: impl Into<Place>) -> ValueId {
        let place = place.into();
        let ty = self.place_ty(&place);
        self.push_access(Op::BeginAccess { mutable, place }, ty, mutable)
    }

    pub fn project(&mut self, mutable: bool, callee: Callee, args: Vec<Arg>) -> ValueId {
        let ty = self.callee_result(&callee);
        self.project_as(mutable, callee, args, ty)
    }

    /// Like [`call_as`](Builder::call_as), for a `subscript`.
    pub fn project_as(&mut self, mutable: bool, callee: Callee, args: Vec<Arg>, ty: Ty) -> ValueId {
        let op = Op::Project {
            mutable,
            callee: Box::new(callee),
            args,
        };
        self.push_access(op, ty, mutable)
    }

    pub fn provide(&mut self, cap: types::ItemRef, place: impl Into<Place>) -> ValueId {
        let place = place.into();
        let ty = self.place_ty(&place);
        self.push_access(
            Op::Provide {
                cap: Rc::new(cap),
                place,
            },
            ty,
            false,
        )
    }

    pub fn end_access(&mut self, access: ValueId) {
        self.push(Op::EndAccess(access));
    }
}

/// Puts a block that is reached only by one plain jump at the end of the
/// block that jumps.
fn join_blocks(f: &mut Function) {
    let mut ways = vec![0u32; f.blocks.len()];
    for b in f.blocks.iter() {
        let cleanups = b.insts.iter().flat_map(|i| [i.cleanup, i.scope]);
        cleanups
            .chain([b.scope])
            .flatten()
            .for_each(|c| ways[c.index()] += 1);
        if let Some(t) = &b.term {
            t.each_target(&mut |to, _| ways[to.index()] += 1);
        }
    }
    for i in 0..f.blocks.len() {
        let from = BlockId::from_usize(i);
        while let Some(Term::Goto(t)) = &f.blocks[from].term {
            let to = t.block;
            let once = ways[to.index()] == 1 && to != from && to.index() != ENTRY;
            if !once || !f.blocks[to].params.is_empty() {
                break;
            }
            let next = std::mem::take(&mut f.blocks[to]);
            let block = &mut f.blocks[from];
            block.insts.extend(next.insts);
            block.term = next.term;
            block.scope = next.scope;
        }
    }
}

/// Removes the blocks that nothing leads to, and numbers the others
/// again.
pub fn prune(f: &mut Function) {
    join_blocks(f);
    let n = f.blocks.len();
    let mut reached = vec![false; n];
    let mut work = vec![BlockId::from_usize(ENTRY)];
    reached[ENTRY] = true;
    while let Some(b) = work.pop() {
        let mut to = |b: BlockId| {
            if !std::mem::replace(&mut reached[b.index()], true) {
                work.push(b);
            }
        };
        let block = &f.blocks[b];
        for i in &block.insts {
            i.cleanup.into_iter().chain(i.scope).for_each(&mut to);
        }
        block.scope.into_iter().for_each(&mut to);
        if let Some(t) = &block.term {
            t.each_target(&mut |b, _| to(b));
        }
    }
    let mut next = 0;
    let new: Vec<BlockId> = reached
        .iter()
        .map(|r| {
            next += *r as usize;
            BlockId::from_usize(next.max(1) - 1)
        })
        .collect();
    let mut old = std::mem::take(&mut f.blocks);
    for b in old.indices().filter(|b| reached[b.index()]) {
        let mut block = std::mem::take(&mut old[b]);
        for i in &mut block.insts {
            for c in [&mut i.cleanup, &mut i.scope].into_iter().flatten() {
                *c = new[c.index()];
            }
        }
        if let Some(c) = &mut block.scope {
            *c = new[c.index()];
        }
        if let Some(t) = &mut block.term {
            t.each_block(&mut |b| *b = new[b.index()]);
        }
        f.blocks.push(block);
    }
}

/// The step to field number `i` of a value of type `ty`.
pub(crate) fn field_step(db: &Db, ty: Ty, i: u32) -> Proj {
    match types::layout::is_overlay(db, ty) {
        true => Proj::Overlay(i),
        false => Proj::Field(i),
    }
}
