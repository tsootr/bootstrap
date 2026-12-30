//! Checks that a function follows the rules of SIR
//! (`docs/internals/specs/sir.md`).
//!
//! Every stage that makes or changes SIR is tested with this check. What it
//! finds is a mistake of the compiler, never of the program being compiled,
//! so it returns plain messages and not diagnostics.
//!
//! There are two passes. The first looks at each instruction alone: the
//! things it names exist, the types fit, and it belongs to the stage. The
//! second follows every path through the function, and knows at each point
//! which values are defined, which must still be used up, and which
//! variables hold a value.

use crate::declare::{header, result_ty};
use crate::ir::*;
use crate::print::{blk, local_name, val};
use base::idx::Idx;
use db::Db;
use resolve::Pkg;
use std::collections::BTreeSet;
use types::shape::{fields, is_counted, is_plain, prelude_ty, variants};
use types::{ItemSignature, Scalar, SigKind, Ty, TyKind, TyPool, display, pool};

/// The type of the storage a place starts from.
pub fn base_ty(db: &Db, f: &Function, base: &Base) -> Option<Ty> {
    match base {
        Base::Local(l) => f.locals.get(*l).map(|l| l.ty),
        Base::Access(v) => f.values.get(*v).map(|v| v.ty),
        Base::Item(i) => match &db.get::<ItemSignature>(i).kind {
            SigKind::Const(_) => Some(db.get::<types::ConstTy>(i)),
            _ => None,
        },
    }
}

/// The type of one part of a value of type `ty`.
pub fn project(db: &Db, ty: Ty, step: &Proj) -> Result<Ty, String> {
    if ty == Ty::ERROR {
        return Ok(ty);
    }
    let shown = || display(db, ty);
    match step {
        Proj::Field(n) | Proj::Overlay(n) => fields(db, ty)
            .and_then(|f| f.get(*n as usize).map(|x| x.1))
            .ok_or_else(|| format!("no field {n} in `{}`", shown())),
        Proj::Variant(v, n) => variants(db, ty)
            .and_then(|x| x.get(*v as usize)?.1.get(*n as usize).copied())
            .ok_or_else(|| format!("no field {n} in variant {v} of `{}`", shown())),
        Proj::Deref => types::shape::wrapped(db, ty)
            .ok_or_else(|| format!("`{}` has no value inside", shown())),
        Proj::Index(_) => match pool(db).kind(ty) {
            TyKind::Array(t, _) => Ok(t),
            _ => list_item(db, ty).ok_or_else(|| format!("`{}` has no items", shown())),
        },
    }
}

/// The type of the items of a `List`.
pub fn list_item(db: &Db, ty: Ty) -> Option<Ty> {
    match pool(db).kind(ty) {
        TyKind::Adt(i, args) if i.pkg == resolve::Pkg::Std && &*i.name == "List" => {
            args.first().copied()
        }
        _ => None,
    }
}

/// The type of what a place holds.
pub fn place_ty(db: &Db, f: &Function, place: &Place) -> Result<Ty, String> {
    let mut ty = base_ty(db, f, &place.base).ok_or("the place doesn't exist")?;
    for step in &place.proj {
        ty = project(db, ty, step)?;
    }
    Ok(ty)
}

/// Whether part of `ty` isn't known in a generic function: an associated
/// type, or a length given by a parameter. Such types aren't compared.
fn is_open(pool: &TyPool, ty: Ty) -> bool {
    let any = |ts: &[Ty]| ts.iter().any(|t| is_open(pool, *t));
    match pool.kind(ty) {
        TyKind::Error | TyKind::Assoc(..) | TyKind::Infer(_) => true,
        TyKind::Array(t, len) => pool.length(len).is_none() || is_open(pool, t),
        TyKind::Later(_) => true,
        TyKind::Value(_) => false,
        TyKind::Is(t) | TyKind::Given(_, t) => is_open(pool, t),
        TyKind::Tuple(ts) | TyKind::Dyn(ts) | TyKind::ErrorSet(ts) => any(&ts),
        TyKind::Adt(_, ts) | TyKind::Trait(_, ts) => any(&ts),
        TyKind::Fn(ps, r, e) => {
            ps.iter().any(|p| is_open(pool, p.1)) || is_open(pool, r) || is_open(pool, e)
        }
        TyKind::Never | TyKind::Scalar(_) | TyKind::Param(_) | TyKind::SelfTy => false,
    }
}

/// Whether a place of type `from` can be lent as a `to`, another type: as a
/// `dyn`, as an `Option`, or as an `Option` of what it can be lent as. An array
/// can be lent as a list with the same items.
pub fn lent_as(pool: &TyPool, from: Ty, to: Ty) -> bool {
    let inside = |t: Ty| match pool.kind(t) {
        TyKind::Adt(i, args) if i.pkg == Pkg::Std && &*i.name == "Option" => Some(args[0]),
        _ => None,
    };
    if let TyKind::Array(item, _) = pool.kind(from)
        && let TyKind::Adt(i, args) = pool.kind(to)
        && i.pkg == Pkg::Std
        && &*i.name == "List"
    {
        return args[0] == item;
    }
    match inside(to) {
        Some(t) => inside(from).is_none() && (t == from || lent_as(pool, from, t)),
        None => matches!(pool.kind(to), TyKind::Dyn(_)),
    }
}

/// The mistakes of `f` and its closures, in the order of the code.
pub fn verify(db: &Db, f: &Function) -> Vec<String> {
    let mut v = Verifier {
        db,
        f,
        pool: pool(db),
        at: String::new(),
        errors: Vec::new(),
    };
    if f.stage == Stage::Declared {
        if !f.blocks.is_empty() {
            v.err("a function without a body has blocks");
        }
    } else if v.structure() {
        // Following paths needs a function whose parts all exist.
        for (b, block) in f.blocks.iter_enumerated() {
            v.block(b, block);
        }
        v.paths();
    }
    let mut out = v.errors;
    for (i, c) in f.closures.iter().enumerate() {
        let own = verify(db, c);
        out.extend(own.into_iter().map(|e| format!("closure {i}: {e}")));
    }
    out
}

struct Verifier<'a> {
    db: &'a Db,
    f: &'a Function,
    pool: std::rc::Rc<TyPool>,
    /// Where the instruction being checked is: `bb1[2]`.
    at: String,
    errors: Vec<String>,
}

impl Verifier<'_> {
    fn err(&mut self, message: impl std::fmt::Display) {
        let at = if self.at.is_empty() {
            "function"
        } else {
            &self.at
        };
        self.errors.push(format!("{at}: {message}"));
    }

    fn show(&self, ty: Ty) -> String {
        format!("`{}`", display(self.db, ty))
    }

    // ---- Everything named exists --------------------------------------------

    /// Whether every block, value and local that the code names exists, each
    /// value is defined once, and each block has an end.
    fn structure(&mut self) -> bool {
        let f = self.f;
        if f.blocks.is_empty() {
            self.err("a body has no block");
            return false;
        }
        let before = self.errors.len();
        let mut defined = vec![false; f.values.len()];
        for (b, block) in f.blocks.iter_enumerated() {
            self.at = blk(b);
            if b.index() == ENTRY && (!block.params.is_empty() || block.cleanup) {
                self.err("the first block has parameters or is a cleanup block");
            }
            for v in &block.params {
                self.define(*v, &mut defined);
            }
            for (i, inst) in block.insts.iter().enumerate() {
                self.at = format!("{}[{i}]", blk(b));
                self.names(&inst.op);
                if let Some(v) = inst.result {
                    self.define(v, &mut defined);
                }
                if let Some(c) = inst.cleanup {
                    match f.blocks.get(c) {
                        Some(x) if x.cleanup && x.params.is_empty() => {}
                        Some(x) if x.cleanup => {
                            self.err(format!("{} needs values that a panic doesn't give", blk(c)));
                        }
                        Some(_) => self.err(format!("{} isn't a cleanup block", blk(c))),
                        None => self.err(format!("{} doesn't exist", blk(c))),
                    }
                }
            }
            self.at = format!("{}[end]", blk(b));
            let Some(term) = &block.term else {
                self.err("the block has no end");
                continue;
            };
            let mut used = Vec::new();
            term.each_use(&mut |v, _| used.push(v));
            let mut targets = Vec::new();
            term.each_target(&mut |b, args| {
                targets.push(b);
                used.extend(args);
            });
            used.into_iter().for_each(|v| self.value_exists(v));
            if let Term::Yield { place, .. } = term {
                self.place_exists(place);
            }
            for t in targets {
                match f.blocks.get(t) {
                    None => self.err(format!("{} doesn't exist", blk(t))),
                    Some(_) if t.index() == ENTRY => self.err("a jump to the first block"),
                    Some(x) if x.cleanup != block.cleanup => {
                        self.err(format!("a jump into or out of cleanup, to {}", blk(t)));
                    }
                    Some(_) => {}
                }
            }
        }
        self.at.clear();
        for (i, d) in defined.iter().enumerate() {
            if !d && self.is_used(ValueId::from_usize(i)) {
                self.err(format!("v{i} is used but never defined"));
            }
        }
        self.errors.len() == before
    }

    fn is_used(&self, v: ValueId) -> bool {
        let mut found = false;
        for b in self.f.blocks.iter() {
            for i in &b.insts {
                i.op.each_use(&mut |u, _| found |= u == v);
            }
            if let Some(t) = &b.term {
                t.each_use(&mut |u, _| found |= u == v);
                t.each_target(&mut |_, args| found |= args.contains(&v));
            }
        }
        found
    }

    fn define(&mut self, v: ValueId, defined: &mut [bool]) {
        match defined.get_mut(v.index()) {
            None => self.err(format!("{} doesn't exist", val(v))),
            Some(d) if *d => self.err(format!("{} is defined twice", val(v))),
            Some(d) => *d = true,
        }
    }

    fn value_exists(&mut self, v: ValueId) {
        if self.f.values.get(v).is_none() {
            self.err(format!("{} doesn't exist", val(v)));
        }
    }

    fn local_exists(&mut self, l: LocalId) {
        if self.f.locals.get(l).is_none() {
            self.err(format!("local {} doesn't exist", l.index()));
        }
    }

    fn place_exists(&mut self, p: &Place) {
        if let Base::Local(l) = p.base {
            self.local_exists(l);
        }
    }

    fn names(&mut self, op: &Op) {
        let mut used = Vec::new();
        op.each_use(&mut |v, _| used.push(v));
        used.into_iter().for_each(|v| self.value_exists(v));
        match op {
            Op::Live(l) | Op::Dead(l) | Op::Bind { local: l, .. } => self.local_exists(*l),
            Op::Guarded(op) => return self.names(op),
            Op::MakeClosure(n, _) | Op::Comptime(n) | Op::Spawn { body: n, .. }
                if self.f.closures.get(*n as usize).is_none() =>
            {
                self.err(format!("closure {n} doesn't exist"));
            }
            _ => {}
        }
        for p in places(op) {
            self.place_exists(p);
        }
    }

    // ---- Each instruction alone ---------------------------------------------

    fn same(&self, a: Ty, b: Ty) -> bool {
        a == b || is_open(&self.pool, a) || is_open(&self.pool, b)
    }

    fn expect(&mut self, what: &str, found: Ty, expected: Ty) {
        if !self.same(found, expected) {
            let (found, expected) = (self.show(found), self.show(expected));
            self.err(format!("{what} is {found}, expected {expected}"));
        }
    }

    fn vty(&self, v: ValueId) -> Ty {
        self.f.values[v].ty
    }

    /// The type of a place, after checking the steps to it.
    fn place(&mut self, p: &Place) -> Ty {
        if let Base::Access(v) = p.base
            && self.f.values[v].kind == ValueKind::Owned
        {
            self.err(format!("{} isn't an access", val(v)));
        }
        for step in &p.proj {
            if let Proj::Index(v) = step {
                let ty = self.vty(*v);
                self.expect("the index", ty, Ty::scalar(Scalar::Int64));
            }
        }
        match place_ty(self.db, self.f, p) {
            Ok(t) => t,
            Err(e) => {
                self.err(e);
                Ty::ERROR
            }
        }
    }

    /// A place that is written, moved out of, or borrowed `mut`.
    fn writable(&mut self, p: &Place) {
        let ok = match &p.base {
            Base::Local(l) => self.f.locals[*l].param != Some(Convention::Read),
            Base::Access(v) => self.f.values[*v].kind != ValueKind::Access { mutable: false },
            Base::Item(_) => false,
        };
        if !ok {
            self.err("the place is read only");
        }
    }

    fn block(&mut self, b: BlockId, block: &Block) {
        for (i, inst) in block.insts.iter().enumerate() {
            self.at = format!("{}[{i}]", blk(b));
            self.inst(inst);
        }
        self.at = format!("{}[end]", blk(b));
        self.term(block.term.as_ref().expect("checked by `structure`"), block);
    }

    fn inst(&mut self, inst: &Inst) {
        // A value is owned and an access isn't, except where a place starts.
        let mut owned = Vec::new();
        match &inst.op {
            Op::EndAccess(v) => {
                if self.f.values[*v].kind == ValueKind::Owned {
                    self.err(format!("{} isn't an access", val(*v)));
                }
            }
            op => op.each_use(&mut |v, _| owned.push(v)),
        }
        let bases: Vec<ValueId> = places(&inst.op)
            .iter()
            .filter_map(|p| match p.base {
                Base::Access(v) => Some(v),
                _ => None,
            })
            .collect();
        for v in owned {
            if !bases.contains(&v) {
                self.owned_value(v);
            }
        }
        // Moving a variable panics while something keeps it as the
        // implementation of a capability.
        let moves = matches!(inst.op, Op::Load(Load::Move, _));
        if inst.cleanup.is_some() && !moves && !inst.op.can_panic() {
            self.err("the instruction can't panic but has a cleanup block");
        }
        let kind = inst.result.map(|r| self.f.values[r].kind);
        let expected_kind = match &inst.op {
            Op::BeginAccess { mutable, .. } | Op::Project { mutable, .. } => {
                Some(ValueKind::Access { mutable: *mutable })
            }
            Op::Provide { .. } => Some(ValueKind::Access { mutable: false }),
            Op::Live(_)
            | Op::Dead(_)
            | Op::Bind { .. }
            | Op::Store(..)
            | Op::DropPlace(_)
            | Op::LetGo(_)
            | Op::DropValue(_)
            | Op::Violated(..)
            | Op::CleansUp(_)
            | Op::EndAccess(_) => None,
            _ => Some(ValueKind::Owned),
        };
        if kind != expected_kind {
            self.err("the instruction has a wrong kind of result");
            return;
        }
        let result = inst.result.map_or(Ty::ERROR, |r| self.vty(r));
        self.op(&inst.op, result);
    }

    fn owned_value(&mut self, v: ValueId) {
        if self.f.values[v].kind != ValueKind::Owned {
            self.err(format!("the access {} is used as a value", val(v)));
        }
    }

    fn scalar(&self, ty: Ty) -> Option<Scalar> {
        match self.pool.kind(ty) {
            TyKind::Scalar(s) => Some(s),
            _ => None,
        }
    }

    fn op(&mut self, op: &Op, result: Ty) {
        let raw = self.f.stage == Stage::Raw;
        match op {
            Op::Const(c) => {
                if !is_open(&self.pool, result) && !self.const_fits(c, result) {
                    let ty = self.show(result);
                    self.err(format!("the constant isn't a value of {ty}"));
                }
            }
            Op::Unary(o, v) => {
                let ty = self.vty(*v);
                self.expect("the result", result, ty);
                let s = self.scalar(ty);
                let ok = match o {
                    UnOp::Neg => {
                        s.is_some_and(|s| s.is_integer() || s.is_float() || s == Scalar::Duration)
                    }
                    UnOp::Not => s == Some(Scalar::Bool),
                    UnOp::BitNot => s.is_some_and(Scalar::is_integer),
                };
                if !ok && !is_open(&self.pool, ty) {
                    let ty = self.show(ty);
                    self.err(format!("the operator doesn't apply to {ty}"));
                }
            }
            Op::Binary(o, a, b) => {
                let (ta, tb) = (self.vty(*a), self.vty(*b));
                let second = match o {
                    BinOp::Shl | BinOp::Shr => Ty::scalar(Scalar::Int64),
                    _ => ta,
                };
                self.expect("the second operand", tb, second);
                let want = if o.compares() {
                    Ty::scalar(Scalar::Bool)
                } else {
                    ta
                };
                self.expect("the result", result, want);
                let s = self.scalar(ta);
                let ok = if o.compares() {
                    s.is_some()
                } else if o.is_bitwise() || o.wraps() {
                    s.is_some_and(Scalar::is_integer)
                } else {
                    s.is_some_and(|s| {
                        s.is_integer()
                            || s.is_float()
                            || s == Scalar::Duration
                                && matches!(o, BinOp::Add | BinOp::Sub | BinOp::Rem)
                    })
                };
                if !ok && !is_open(&self.pool, ta) {
                    let ty = self.show(ta);
                    self.err(format!("the operator doesn't apply to {ty}"));
                }
            }
            Op::Convert(v) => {
                for ty in [self.vty(*v), result] {
                    let number = |s: Scalar| s.is_integer() || s.is_float();
                    if ty != Ty::ERROR && !self.scalar(ty).is_some_and(number) {
                        let ty = self.show(ty);
                        self.err(format!("{ty} isn't a number type"));
                    }
                }
            }
            Op::Live(l) | Op::Dead(l) => {
                // In the raw stage, the end of an owned parameter is where
                // its value may have to be dropped.
                let param = self.f.locals[*l].param;
                let ends = raw && matches!(op, Op::Dead(_)) && param == Some(Convention::Own);
                if param.is_some() && !ends {
                    self.err("a parameter exists for the whole function");
                }
            }
            Op::Bind {
                local,
                mutable,
                place,
                ..
            } => {
                let ty = self.place(place);
                let named = self.f.locals[*local].ty;
                self.expect("the place", ty, named);
                if !raw {
                    self.err("`bind` after the ownership pass");
                }
                if *mutable {
                    self.writable(place);
                }
            }
            Op::Load(how, p) => {
                let ty = self.place(p);
                self.expect("the result", result, ty);
                match how {
                    Load::Use if !raw => self.err("`load.use` after the ownership pass"),
                    Load::Copy | Load::Move if raw => {
                        self.err("the ownership pass decides between copy and move");
                    }
                    Load::Copy if !self.copies(ty) => {
                        let ty = self.show(ty);
                        self.err(format!("{ty} isn't copied implicitly"));
                    }
                    Load::Move => self.writable(p),
                    _ => {}
                }
            }
            Op::Store(how, p, v) => {
                let ty = self.place(p);
                let found = self.vty(*v);
                self.expect("the stored value", found, ty);
                self.writable(p);
                if raw != (*how == Store::Any) {
                    self.err("the store doesn't belong to this stage");
                }
            }
            Op::DropPlace(p) | Op::LetGo(p) => {
                self.place(p);
                self.writable(p);
                if raw {
                    self.err("a drop before the ownership pass");
                }
            }
            Op::DropValue(_) => {
                if raw {
                    self.err("a drop before the ownership pass");
                }
            }
            Op::Tag(p) => {
                let ty = self.place(p);
                if ty != Ty::ERROR && variants(self.db, ty).is_none() {
                    let ty = self.show(ty);
                    self.err(format!("{ty} has no variants"));
                }
                self.expect("the result", result, Ty::scalar(Scalar::Int64));
            }
            Op::Make(vs) => {
                let parts = match self.pool.kind(result) {
                    TyKind::Array(t, n) if self.pool.length(n) == Some(vs.len() as u64) => {
                        Some(vec![t; vs.len()])
                    }
                    TyKind::Array(..) => None,
                    _ if list_item(self.db, result).is_some() => {
                        list_item(self.db, result).map(|t| vec![t; vs.len()])
                    }
                    _ => fields(self.db, result).map(|f| f.into_iter().map(|x| x.1).collect()),
                };
                self.parts(result, parts, vs);
            }
            Op::Repeat(v) => match self.pool.kind(result) {
                TyKind::Array(t, _) => {
                    let found = self.vty(*v);
                    self.expect("the item", found, t);
                }
                TyKind::Error => {}
                _ => {
                    let ty = self.show(result);
                    self.err(format!("{ty} isn't an array"));
                }
            },
            Op::Concat(vs) => {
                for v in vs {
                    let found = self.vty(*v);
                    self.expect("a piece", found, result);
                }
            }
            Op::MakeVariant(n, vs) => {
                let n = *n as usize;
                let parts = match types::layout::is_overlay(self.db, result) {
                    true => fields(self.db, result)
                        .and_then(|f| f.into_iter().nth(n))
                        .map(|f| vec![f.1]),
                    false => variants(self.db, result)
                        .and_then(|v| v.into_iter().nth(n))
                        .map(|v| v.1),
                };
                self.parts(result, parts, vs);
            }
            Op::Widen(v) => {
                let from = self.pool.members(self.vty(*v));
                let to = self.pool.members(result);
                let open = is_open(&self.pool, self.vty(*v)) || is_open(&self.pool, result);
                if !open && !from.iter().all(|t| to.contains(t)) {
                    let (a, b) = (self.show(self.vty(*v)), self.show(result));
                    self.err(format!("{a} isn't part of the error set {b}"));
                }
            }
            Op::MakeDyn(v) => {
                // Each error of a set goes into a `dyn` on its own.
                if let TyKind::ErrorSet(_) = self.pool.kind(self.vty(*v)) {
                    self.err("a `dyn` can't hold a set of errors");
                }
                if !matches!(self.pool.kind(result), TyKind::Dyn(_) | TyKind::Error) {
                    let ty = self.show(result);
                    self.err(format!("{ty} isn't a `dyn` type"));
                }
            }
            Op::Comptime(n) => {
                let ty = self.f.closures[*n as usize].result;
                self.expect("the value", result, ty);
            }
            Op::MakeClosure(n, args) => {
                let c = &self.f.closures[*n as usize];
                let captured = args.len();
                let params: Vec<(Convention, Ty)> = c
                    .param_locals()
                    .map(|l| (l.param.unwrap_or(Convention::Read), l.ty))
                    .collect();
                if captured > params.len() {
                    return self.err("more captures than the closure has parameters");
                }
                self.args(&params[..captured], args);
                let ty = self
                    .pool
                    .intern(TyKind::Fn(params[captured..].into(), c.ret, c.fails));
                self.expect("the closure", result, ty);
            }
            Op::Call(callee, args) => self.call(callee, args, result),
            Op::Project {
                mutable,
                callee,
                args,
            } => {
                self.call(callee, args, result);
                if *mutable && !args.iter().any(|a| matches!(a, Arg::Mut(_))) {
                    self.err("a mutable projection of nothing mutable");
                }
            }
            Op::BeginAccess { mutable, place } => {
                let ty = self.place(place);
                self.expect("the access", result, ty);
                if *mutable {
                    self.writable(place);
                }
            }
            Op::Provide { place, .. } => {
                let ty = self.place(place);
                self.expect("the access", result, ty);
            }
            Op::EndAccess(_) | Op::CleansUp(_) => {}
            Op::BeginScope => {
                let spawner = crate::declare::spawner_ty(self.db);
                self.expect("the scope", result, spawner);
            }
            Op::Spawn {
                scope, body, args, ..
            } => {
                self.a_scope(*scope);
                let c = &self.f.closures[*body as usize];
                let params: Vec<(Convention, Ty)> = c
                    .param_locals()
                    .map(|l| (l.param.unwrap_or(Convention::Read), l.ty))
                    .collect();
                if c.captures != 0 || params.len() != args.len() {
                    return self.err("the body of a task has other parameters than captures");
                }
                self.args(&params, args);
                let ty = prelude_ty(self.db, "Task", &[c.ret, c.fails]);
                self.expect("the task", result, ty.unwrap_or(Ty::ERROR));
            }
            Op::Violated(_, v) => {
                let str_ty = types::shape::prelude_ty(self.db, "Str", &[]);
                self.expect(
                    "the text",
                    str_ty.unwrap_or(Ty::ERROR),
                    self.f.values[*v].ty,
                );
            }
            Op::EndScope { scope, cancel } => {
                self.a_scope(*scope);
                let ok = match crate::declare::result_parts(self.db, result) {
                    Some((ok, _)) => !*cancel && ok == Ty::UNIT,
                    None => result == Ty::UNIT,
                };
                if !ok {
                    let ty = self.show(result);
                    self.err(format!("a scope doesn't end with {ty}"));
                }
            }
            Op::Guarded(op) => {
                let inner = match self.pool.kind(result) {
                    TyKind::Adt(i, a) if &*i.name == "Option" => a[0],
                    _ => return self.err("a guarded instruction gives an `Option`"),
                };
                if !matches!(**op, Op::Call(..) | Op::EndScope { .. }) {
                    self.err("only a call or the end of a scope is guarded");
                }
                self.op(op, inner);
            }
        }
    }

    fn a_scope(&mut self, v: ValueId) {
        let (found, spawner) = (self.vty(v), crate::declare::spawner_ty(self.db));
        self.expect("the scope", found, spawner);
    }

    /// Whether a load leaves the value in its place.
    fn copies(&self, ty: Ty) -> bool {
        is_plain(self.db, ty, &self.f.bounds) || is_counted(self.db, ty, &self.f.bounds)
    }

    fn const_fits(&self, c: &Const, ty: Ty) -> bool {
        let s = self.scalar(ty);
        match c {
            Const::Unit => ty == Ty::UNIT,
            Const::Bool(_) => s == Some(Scalar::Bool),
            Const::Int(n) => s.is_some_and(|s| s.is_integer() && int_fits(*n, s)),
            Const::BigInt(n) => s == Some(Scalar::UInt128) && *n > i128::MAX as u128,
            Const::Float(_) => s.is_some_and(Scalar::is_float),
            Const::Char(_) => s == Some(Scalar::Char),
            Const::Str(_) => {
                matches!(self.pool.kind(ty), TyKind::Adt(i, _) if i.pkg == resolve::Pkg::Std && &*i.name == "Str")
            }
            Const::Bytes(_) => Some(ty) == types::shape::prelude_ty(self.db, "Bytes", &[]),
            Const::Duration(_) => s == Some(Scalar::Duration),
            Const::Of(_) => true,
            Const::AllChecks | Const::ShowsValues => ty == Ty::BOOL,
            Const::Place(_) => {
                ty == types::shape::prelude_ty(self.db, "Str", &[]).unwrap_or(Ty::ERROR)
            }
        }
    }

    fn parts(&mut self, whole: Ty, parts: Option<Vec<Ty>>, given: &[ValueId]) {
        if is_open(&self.pool, whole) && parts.is_none() {
            return;
        }
        let whole = self.show(whole);
        let Some(parts) = parts else {
            return self.err(format!("{whole} isn't built this way"));
        };
        if parts.len() != given.len() {
            let (n, m) = (given.len(), parts.len());
            return self.err(format!("{n} parts given for {whole}, which has {m}"));
        }
        for (i, (v, t)) in given.iter().zip(parts).enumerate() {
            let found = self.vty(*v);
            self.expect(&format!("part {i}"), found, t);
        }
    }

    fn call(&mut self, callee: &Callee, args: &[Arg], result: Ty) {
        let h = match callee {
            Callee::Fn {
                func,
                self_ty,
                targs,
            } => {
                if crate::declare::of_trait(func) != self_ty.is_some() {
                    self.err("only a trait's method is called for a type");
                }
                header(self.db, func, *self_ty, targs).map(|h| (h.params, h.result))
            }
            Callee::Cap { cap, name } => {
                let func = FnRef::TraitMethod {
                    trait_: cap.clone(),
                    name: name.clone(),
                };
                // The implementation isn't an argument.
                header(self.db, &func, None, &[]).map(|mut h| {
                    if !h.params.is_empty() {
                        h.params.remove(0);
                    }
                    (h.params, h.result)
                })
            }
            Callee::Value(_) | Callee::Place(_) => {
                let ty = match callee {
                    Callee::Place(p) => self.place(p),
                    Callee::Value(v) => self.vty(*v),
                    _ => unreachable!("matched above"),
                };
                match self.pool.kind(ty) {
                    TyKind::Fn(params, ret, fails) => {
                        Some((params.to_vec(), result_ty(self.db, ret, fails)))
                    }
                    TyKind::Error => return,
                    _ => {
                        let ty = self.show(ty);
                        return self.err(format!("{ty} can't be called"));
                    }
                }
            }
        };
        let Some((params, want)) = h else {
            return self.err("the function called doesn't exist");
        };
        self.args(&params, args);
        self.expect("the result", result, want);
    }

    fn args(&mut self, params: &[(Convention, Ty)], args: &[Arg]) {
        if params.len() != args.len() {
            let (n, m) = (args.len(), params.len());
            return self.err(format!("{n} arguments given, expected {m}"));
        }
        for (i, ((conv, ty), a)) in params.iter().zip(args).enumerate() {
            let (given, found) = match a {
                Arg::Own(v) => (Convention::Own, self.vty(*v)),
                Arg::Lend(v) => (Convention::Read, self.vty(*v)),
                Arg::Read(p) => (Convention::Read, self.place(p)),
                Arg::ReadAs(p, to) => {
                    let from = self.place(p);
                    let open = is_open(&self.pool, from) || is_open(&self.pool, *to);
                    if !open && !lent_as(&self.pool, from, *to) {
                        let (from, to) = (self.show(from), self.show(*to));
                        self.err(format!(
                            "argument {i} is {from}, which can't be lent as {to}"
                        ));
                    }
                    (Convention::Read, *to)
                }
                Arg::Mut(p) => {
                    self.writable(p);
                    (Convention::Mut, self.place(p))
                }
            };
            if given != *conv {
                self.err(format!("argument {i} is passed as {given:?}, not {conv:?}"));
            }
            self.expect(&format!("argument {i}"), found, *ty);
        }
    }

    fn term(&mut self, term: &Term, block: &Block) {
        let mut used = Vec::new();
        term.each_target(&mut |b, args| used.push((b, args.to_vec())));
        if !matches!(term, Term::SwitchVariant { .. }) {
            for (b, args) in used {
                let params = &self.f.blocks[b].params;
                if params.len() != args.len() {
                    let (n, m) = (args.len(), params.len());
                    self.err(format!("{n} values given to {}, expected {m}", blk(b)));
                    continue;
                }
                for (p, a) in params.iter().zip(args) {
                    self.owned_value(a);
                    let (found, want) = (self.vty(a), self.vty(*p));
                    self.expect(&format!("the value for {}", val(*p)), found, want);
                }
            }
        }
        match term {
            Term::Branch(v, ..) => {
                let ty = self.vty(*v);
                self.expect("the condition", ty, Ty::scalar(Scalar::Bool));
            }
            Term::Switch { value, cases, .. } => {
                let ty = self.vty(*value);
                let s = self.scalar(ty);
                if ty != Ty::ERROR && !s.is_some_and(|s| s.is_integer() || s == Scalar::Char) {
                    let ty = self.show(ty);
                    self.err(format!("a switch on {ty}"));
                }
                self.once(cases.iter().map(|c| c.0));
            }
            Term::SwitchVariant {
                value,
                cases,
                default,
            } => self.switch_variant(*value, cases, *default),
            Term::Return(v) => {
                self.owned_value(*v);
                let ty = self.vty(*v);
                // A `subscript` has yielded its result already.
                let want = match self.f.id {
                    FnRef::Subscript { .. } => Ty::UNIT,
                    _ => self.f.result,
                };
                self.expect("the result", ty, want);
                if block.cleanup {
                    self.err("a return from a cleanup block");
                }
            }
            Term::Yield { mutable, place, .. } => {
                let ty = self.place(place);
                self.expect("what is yielded", ty, self.f.result);
                if *mutable {
                    self.writable(place);
                }
                if block.cleanup {
                    self.err("a yield in a cleanup block");
                }
            }
            Term::Resume if !block.cleanup => self.err("`resume` outside a cleanup block"),
            Term::Resume | Term::Goto(_) | Term::Unreachable => {}
        }
    }

    fn once(&mut self, cases: impl Iterator<Item = i128>) {
        let mut seen = BTreeSet::new();
        for c in cases {
            if !seen.insert(c) {
                self.err(format!("two cases for {c}"));
            }
        }
    }

    fn switch_variant(&mut self, value: ValueId, cases: &[(u32, BlockId)], rest: Option<BlockId>) {
        self.owned_value(value);
        self.once(cases.iter().map(|c| c.0 as i128));
        let ty = self.vty(value);
        let Some(all) = variants(self.db, ty) else {
            if !is_open(&self.pool, ty) {
                let ty = self.show(ty);
                self.err(format!("{ty} has no variants"));
            }
            return;
        };
        if rest.is_none() && cases.len() < all.len() {
            self.err("a variant has no case");
        }
        let mut targets: Vec<(BlockId, Vec<Ty>)> = Vec::new();
        for (n, b) in cases {
            match all.get(*n as usize) {
                Some(v) => targets.push((*b, v.1.clone())),
                None => self.err(format!("no variant {n}")),
            }
        }
        targets.extend(rest.map(|b| (b, vec![ty])));
        for (b, want) in targets {
            let params = self.f.blocks[b].params.clone();
            if params.len() != want.len() {
                let (n, m) = (want.len(), params.len());
                self.err(format!("the case gives {n} values, {} takes {m}", blk(b)));
                continue;
            }
            for (p, t) in params.into_iter().zip(want) {
                let found = self.vty(p);
                self.expect(&format!("the parameter {}", val(p)), found, t);
            }
        }
    }

    // ---- Every path ---------------------------------------------------------

    fn paths(&mut self) {
        let f = self.f;
        let owned = f.stage == Stage::Owned;
        let must_use = f
            .values
            .iter()
            .map(|v| match v.kind {
                ValueKind::Access { .. } => true,
                ValueKind::Owned => owned && !is_plain(self.db, v.ty, &f.bounds),
            })
            .collect();
        // A plain variable has nothing to drop.
        let followed: Vec<bool> = f
            .locals
            .iter()
            .map(|l| owned && !is_plain(self.db, l.ty, &f.bounds))
            .collect();
        let flow = Flow {
            must_use,
            followed,
            owned,
        };
        let mut start = State {
            defined: Bits::new(f.values.len()),
            live: Bits::new(f.values.len()),
            locals: Vec::new(),
            holes: Vec::new(),
        };
        for l in f.locals.iter() {
            start.locals.push(match l.param {
                Some(_) => Held::Full,
                None => Held::Gone,
            });
        }
        let mut states: Vec<Option<State>> = vec![None; f.blocks.len()];
        states[ENTRY] = Some(start);
        // First to a fixed point, silently; then once more for the messages.
        let mut work = vec![BlockId::from_usize(ENTRY)];
        while let Some(b) = work.pop() {
            let state = states[b.index()].clone().expect("only reached blocks");
            let mut edges = Vec::new();
            self.follow(&flow, b, state, None, &mut edges);
            for (to, s) in edges {
                let old = &mut states[to.index()];
                let changed = match old {
                    None => {
                        *old = Some(s);
                        true
                    }
                    Some(o) => o.join(&s),
                };
                if changed && !work.contains(&to) {
                    work.push(to);
                }
            }
        }
        for (b, _) in f.blocks.iter_enumerated() {
            let Some(state) = states[b.index()].clone() else {
                continue;
            };
            let mut edges = Vec::new();
            let mut found = Vec::new();
            self.follow(&flow, b, state, Some(&mut found), &mut edges);
            for (to, s) in edges {
                let there = states[to.index()].as_ref().expect("reached above");
                for v in there.live.minus(&s.live) {
                    found.push(format!(
                        "{}: {} reaches {} on some paths only",
                        blk(b),
                        name(v),
                        blk(to)
                    ));
                }
            }
            self.errors.append(&mut found);
        }
    }

    /// Follows one block from `s`; adds the state at the start of each block
    /// it leads to. `found` gets the messages, when they are wanted.
    fn follow(
        &self,
        flow: &Flow,
        b: BlockId,
        mut s: State,
        mut found: Option<&mut Vec<String>>,
        edges: &mut Vec<(BlockId, State)>,
    ) {
        let f = self.f;
        let block = &f.blocks[b];
        for v in &block.params {
            s.define(flow, *v);
        }
        let mut say = |at: &str, message: String| {
            if let Some(found) = &mut found {
                found.push(format!("{}[{at}]: {message}", blk(b)));
            }
        };
        for (i, inst) in block.insts.iter().enumerate() {
            let at = i.to_string();
            inst.op.each_use(&mut |v, how| {
                if let Some(m) = s.take(flow, v, how) {
                    say(&at, m);
                }
            });
            if let Some(m) = self.locals(flow, &inst.op, &mut s) {
                say(&at, m);
            }
            // A value whose destruction panics counts as destroyed, and a
            // place keeps the value it was given.
            if let Some(c) = inst.cleanup {
                edges.push((c, s.clone()));
            }
            if let Some(v) = inst.result {
                s.define(flow, v);
            }
        }
        let term = block.term.as_ref().expect("checked by `structure`");
        term.each_use(&mut |v, how| {
            if let Some(m) = s.take(flow, v, how) {
                say("end", m);
            }
        });
        if matches!(term, Term::Return(_) | Term::Resume) {
            for v in s.live.iter() {
                say("end", format!("{} is never used up", name(v)));
            }
            for (l, x) in f.locals.iter_enumerated() {
                let held = s.locals[l.index()];
                // A closure keeps what it captured for its next call.
                let lent = l.index() < f.captures as usize
                    || matches!(x.param, Some(Convention::Read | Convention::Mut));
                let wrong = flow.followed[l.index()]
                    && if lent {
                        held == Held::Empty || s.holes.iter().any(|h| h.local == l && h.sure)
                    } else {
                        held == Held::Full && !self.emptied(&s, l)
                    };
                if wrong {
                    let l = local_name(f, l);
                    say(
                        "end",
                        if lent {
                            format!("`{l}` is given back without a value")
                        } else {
                            format!("`{l}` still holds a value")
                        },
                    );
                }
            }
        }
        term.each_target(&mut |to, args| {
            let mut s = s.clone();
            for v in args {
                if let Some(m) = s.take(flow, *v, Use::Take) {
                    say("end", m);
                }
            }
            edges.push((to, s));
        });
    }

    /// What an instruction does to the variables; a message if one isn't in
    /// the state the instruction needs.
    fn locals(&self, flow: &Flow, op: &Op, s: &mut State) -> Option<String> {
        let name = |l: LocalId| local_name(self.f, l);
        match op {
            Op::Live(l) => {
                s.holes.retain(|h| h.local != *l);
                let held = std::mem::replace(&mut s.locals[l.index()], Held::Empty);
                return matches!(held, Held::Empty | Held::Full)
                    .then(|| format!("`{}` exists already", name(*l)));
            }
            Op::Bind { local, .. } => s.locals[local.index()] = Held::Full,
            Op::Dead(l) => {
                let emptied = self.emptied(s, *l);
                s.holes.retain(|h| h.local != *l);
                let held = std::mem::replace(&mut s.locals[l.index()], Held::Gone);
                return match held {
                    Held::Gone => Some(format!("`{}` doesn't exist here", name(*l))),
                    Held::Full if flow.followed[l.index()] && !emptied => Some(format!(
                        "`{}` ends with a value that isn't dropped",
                        name(*l)
                    )),
                    _ => None,
                };
            }
            _ => {}
        }
        for p in places(op) {
            let Base::Local(l) = p.base else { continue };
            let (i, whole) = (l.index(), p.proj.is_empty());
            let held = s.locals[i];
            if held == Held::Gone {
                return Some(format!("`{}` doesn't exist here", name(l)));
            }
            if let Op::Store(how, ..) = op
                && whole
            {
                let emptied = self.emptied(s, l);
                let partly = s.holes.iter().any(|h| h.local == l && h.sure);
                s.holes.retain(|h| h.local != l);
                s.locals[i] = Held::Full;
                if flow.owned && flow.followed[i] {
                    if *how == Store::Replace && partly {
                        return Some(format!("`{}` was moved out of in part", name(l)));
                    }
                    if *how == Store::Init && held == Held::Full && !emptied {
                        return Some(format!("`{}` holds a value already", name(l)));
                    }
                    if *how == Store::Replace && held == Held::Empty {
                        return Some(format!("`{}` holds no value to replace", name(l)));
                    }
                }
                continue;
            }
            if held == Held::Empty && flow.followed[i] {
                return Some(format!("`{}` holds no value here", name(l)));
            }
            if flow.owned && flow.followed[i] && !self.move_parts(op, p, l, s) {
                return Some(format!("a part of `{}` isn't as this needs it", name(l)));
            }
            if whole && matches!(op, Op::Load(Load::Move, _) | Op::DropPlace(_)) {
                s.locals[i] = Held::Empty;
                s.holes.retain(|h| h.local != l);
            }
        }
        None
    }

    /// What an instruction does to the parts of `l` that were moved out;
    /// false if the part `p` isn't in the state the instruction needs.
    fn move_parts(&self, op: &Op, p: &Place, l: LocalId, s: &mut State) -> bool {
        // These look at the outside of a value only.
        if matches!(op, Op::Tag(_) | Op::Bind { .. } | Op::LetGo(_)) {
            return true;
        }
        let within = |h: &Hole| h.local == l && h.path.starts_with(&p.proj);
        let around = |h: &Hole| h.local == l && p.proj.starts_with(&h.path);
        let gone = s.holes.iter().any(|h| h.sure && (within(h) || around(h)));
        match op {
            Op::Store(Store::Init, ..) => {
                let plain = place_ty(self.db, self.f, p)
                    .is_ok_and(|ty| is_plain(self.db, ty, &self.f.bounds));
                let known = s.holes.iter().any(|h| within(h) || around(h));
                let full = s.locals[l.index()] == Held::Full;
                s.holes.retain(|h| !within(h));
                // The rest of a larger part is still missing.
                for h in s.holes.iter_mut().filter(|h| around(h)) {
                    h.sure = false;
                }
                plain || known || !full
            }
            Op::Load(Load::Move, _) | Op::DropPlace(_) if !p.proj.is_empty() => {
                s.holes.retain(|h| !within(h));
                s.holes.push(Hole {
                    local: l,
                    path: p.proj.clone(),
                    sure: true,
                });
                !gone
            }
            _ => !gone,
        }
    }

    /// Whether every part of `l` that needs a drop was moved out or dropped,
    /// or may have been.
    fn emptied(&self, s: &State, l: LocalId) -> bool {
        self.empty_at(s, l, &mut Vec::new(), self.f.locals[l].ty)
    }

    fn empty_at(&self, s: &State, l: LocalId, path: &mut Vec<Proj>, ty: Ty) -> bool {
        if is_plain(self.db, ty, &self.f.bounds) {
            return true;
        }
        let mut below = s.holes.iter().filter(|h| h.local == l);
        if below.clone().any(|h| h.path == *path) {
            return true;
        }
        if !below.any(|h| h.path.starts_with(path)) {
            return false;
        }
        let mut all = |parts: Vec<(Proj, Ty)>| {
            parts.into_iter().all(|(step, ty)| {
                path.push(step);
                let empty = self.empty_at(s, l, path, ty);
                path.pop();
                empty
            })
        };
        if let Some(parts) = fields(self.db, ty) {
            let steps = parts.into_iter().enumerate();
            return all(steps.map(|(i, f)| (Proj::Field(i as u32), f.1)).collect());
        }
        // The variant is the one whose parts were moved.
        let variants = variants(self.db, ty).unwrap_or_default();
        let mut variants = variants.into_iter().enumerate();
        variants.any(|(v, (_, tys))| {
            let steps = tys.into_iter().enumerate();
            let parts: Vec<(Proj, Ty)> = steps
                .map(|(i, ty)| (Proj::Variant(v as u32, i as u32), ty))
                .collect();
            let plain = |ty: Ty| is_plain(self.db, ty, &self.f.bounds);
            !parts.iter().all(|p| plain(p.1)) && all(parts)
        })
    }
}

fn name(v: usize) -> String {
    format!("v{v}")
}

fn int_fits(n: i128, s: Scalar) -> bool {
    let bits = s.size() * 8;
    if s.name().starts_with('U') {
        n >= 0 && (bits >= 127 || n < 1i128 << bits)
    } else {
        bits == 128 || (n >= -(1i128 << (bits - 1)) && n < 1i128 << (bits - 1))
    }
}

/// The places an instruction names.
fn places(op: &Op) -> Vec<&Place> {
    match op {
        Op::Load(_, p) | Op::Store(_, p, _) | Op::DropPlace(p) | Op::LetGo(p) | Op::Tag(p) => {
            vec![p]
        }
        Op::BeginAccess { place, .. } | Op::Provide { place, .. } | Op::Bind { place, .. } => {
            vec![place]
        }
        Op::MakeClosure(_, args) | Op::Spawn { args, .. } => {
            args.iter().filter_map(Arg::place).collect()
        }
        Op::Guarded(op) => places(op),
        Op::Call(callee, args) | Op::Project { callee, args, .. } => {
            let called = match &**callee {
                Callee::Place(p) => Some(p),
                _ => None,
            };
            called
                .into_iter()
                .chain(args.iter().filter_map(Arg::place))
                .collect()
        }
        _ => Vec::new(),
    }
}

/// What the paths need to know about the whole function.
struct Flow {
    /// The values that are used up exactly once on every path.
    must_use: Vec<bool>,
    /// The variables whose value is followed.
    followed: Vec<bool>,
    owned: bool,
}

/// Whether a variable holds a value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Held {
    /// It doesn't exist here.
    Gone,
    Empty,
    Full,
    /// It depends on the path; a flag of the program tells.
    Mixed,
}

#[derive(Clone, Debug)]
struct State {
    /// The values defined on every path to here.
    defined: Bits,
    /// The values still to be used up on some path to here.
    live: Bits,
    locals: Vec<Held>,
    /// The parts moved out of variables that still hold the rest.
    holes: Vec<Hole>,
}

/// A part of a variable that was moved out or dropped by itself.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Hole {
    local: LocalId,
    path: Vec<Proj>,
    /// On every path to here; a flag of the program tells otherwise.
    sure: bool,
}

impl State {
    fn define(&mut self, flow: &Flow, v: ValueId) {
        self.defined.set(v.index(), true);
        self.live.set(v.index(), flow.must_use[v.index()]);
    }

    fn take(&mut self, flow: &Flow, v: ValueId, how: Use) -> Option<String> {
        let i = v.index();
        if !self.defined.get(i) {
            return Some(format!("{} isn't defined on every path to here", val(v)));
        }
        if !flow.must_use[i] {
            return None;
        }
        if !self.live.get(i) {
            return Some(format!("{} was used up before", val(v)));
        }
        if how == Use::Take {
            self.live.set(i, false);
        }
        None
    }

    /// Joins another path into this one; whether anything changed.
    fn join(&mut self, o: &State) -> bool {
        let mut changed = self.defined.combine(&o.defined, |a, b| a & b);
        changed |= self.live.combine(&o.live, |a, b| a | b);
        for (a, b) in self.locals.iter_mut().zip(&o.locals) {
            if a != b && *a != Held::Mixed {
                *a = Held::Mixed;
                changed = true;
            }
        }
        for h in &mut self.holes {
            if h.sure && !o.holes.contains(h) {
                h.sure = false;
                changed = true;
            }
        }
        for h in &o.holes {
            let same = |x: &&Hole| x.local == h.local && x.path == h.path;
            if self.holes.iter().find(same).is_none() {
                self.holes.push(Hole {
                    sure: false,
                    ..h.clone()
                });
                changed = true;
            }
        }
        changed
    }
}

/// A set of small numbers.
#[derive(Clone, Debug)]
struct Bits(Vec<u64>);

impl Bits {
    fn new(n: usize) -> Bits {
        Bits(vec![0; n.div_ceil(64)])
    }

    fn get(&self, i: usize) -> bool {
        self.0[i / 64] >> (i % 64) & 1 == 1
    }

    fn set(&mut self, i: usize, on: bool) {
        let bit = 1 << (i % 64);
        if on {
            self.0[i / 64] |= bit;
        } else {
            self.0[i / 64] &= !bit;
        }
    }

    fn combine(&mut self, o: &Bits, f: impl Fn(u64, u64) -> u64) -> bool {
        let mut changed = false;
        for (a, b) in self.0.iter_mut().zip(&o.0) {
            let new = f(*a, *b);
            changed |= new != *a;
            *a = new;
        }
        changed
    }

    fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.0.len() * 64).filter(|i| self.get(*i))
    }

    /// The numbers in `self` and not in `o`.
    fn minus(&self, o: &Bits) -> Vec<usize> {
        self.iter().filter(|i| !o.get(*i)).collect()
    }
}
