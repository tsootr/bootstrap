//! Writes the owned form of a function: every copy, move and drop.
//!
//! A variable that holds a value on some ways to a point and not on others
//! gets a *flag*, a `Bool` that follows it. The flags needed are found
//! while the function is written; then it is written once more with them.
//!
//! What a panic has to destroy depends on where it happens. The cleanup
//! blocks of lowering say what is undone in which order, and they are
//! written once for each combination of variables that hold a value.

use crate::body::Body;
use crate::flow::{self, Effect, Held, Holds, State};
use crate::kinds::Kind;
use crate::paths::ty_of;
use base::idx::{Idx, IndexVec};
use base::source::Span;
use sir::{
    Arg, Base, Block, BlockId, Const, Function, Inst, Load, Local, LocalId, Op, Place, Proj, Stage,
    Store, Target, Term, Use, Value, ValueId, ValueKind,
};
use std::collections::{BTreeMap, HashMap};
use types::Ty;
use types::shape::{fields, variants};

/// The owned form of `b.f`, which has no ownership error.
pub fn write(b: &Body, held: &Held) -> Function {
    let values = Values::of(b);
    let mut flags = Vec::new();
    loop {
        let mut w = Writer::new(b, held, &values, &flags);
        w.function();
        if w.missing.is_empty() {
            return w.finish();
        }
        flags.append(&mut w.missing);
        flags.sort_unstable();
        flags.dedup();
    }
}

/// For each access of a `subscript`, the values lent to it.
#[derive(Default)]
struct Lent(HashMap<ValueId, Vec<ValueId>>);

impl Lent {
    /// The values that are lent until `op`.
    fn lent_until(&self, op: &Op) -> &[ValueId] {
        match op {
            Op::EndAccess(v) => self.0.get(v).map_or(&[], |l| l),
            _ => &[],
        }
    }
}

/// Where the values that must be used up go.
struct Values {
    /// Neither plain nor unused: it is used up exactly once on every way.
    counted: Vec<bool>,
    /// The block and the position of the last use in it. Only the last block
    /// looked at is remembered, which is enough while a block is written.
    uses: Vec<Vec<(BlockId, u32)>>,
    /// The values that come into each block from the ones before it.
    into: Vec<Vec<ValueId>>,
    /// How many ways lead to each block, without panics.
    ways: Vec<u32>,
    /// The block before each one that has only one way in.
    before: Vec<Option<BlockId>>,
    /// The values that a `subscript` borrows until its access ends: it may
    /// look at them after its `yield`.
    lent: Lent,
}

impl Values {
    fn of(b: &Body) -> Values {
        let f = &b.f;
        let is_access = |v: &Value| matches!(v.kind, ValueKind::Access { .. });
        let counted: Vec<bool> = f
            .values
            .iter()
            .map(|v| is_access(v) || b.kinds.kind(v.ty) != Kind::Plain)
            .collect();
        let blocks = f.blocks.len();
        let mut lent = Lent::default();
        for i in f.blocks.iter().flat_map(|b| &b.insts) {
            if let (Op::Project { args, .. }, Some(access)) = (i.op.inner(), i.result) {
                let values = args.iter().filter_map(|a| match a {
                    Arg::Lend(v) if !is_access(&f.values[*v]) => Some(*v),
                    _ => None,
                });
                lent.0.insert(access, values.collect());
            }
        }
        let mut out = Values {
            lent,
            uses: vec![Vec::new(); counted.len()],
            into: vec![Vec::new(); blocks],
            ways: vec![0; blocks],
            before: vec![None; blocks],
            counted,
        };
        let mut from: Vec<Option<BlockId>> = vec![None; f.values.len()];
        let mut before: Vec<Vec<BlockId>> = vec![Vec::new(); blocks];
        for (id, block) in f.blocks.iter_enumerated() {
            let results = block.insts.iter().filter_map(|i| i.result);
            for v in block.params.iter().copied().chain(results) {
                from[v.index()] = Some(id);
            }
            let mut add = |v: ValueId, at: u32| {
                if out.counted[v.index()] {
                    match out.uses[v.index()].last_mut() {
                        Some((last, n)) if *last == id => *n = at,
                        _ => out.uses[v.index()].push((id, at)),
                    }
                }
            };
            for (i, inst) in block.insts.iter().enumerate() {
                inst.op.each_use(&mut |v, _| add(v, i as u32));
                for v in out.lent.lent_until(&inst.op) {
                    add(*v, i as u32);
                }
            }
            if let Some(t) = &block.term {
                let end = block.insts.len() as u32;
                t.each_use(&mut |v, _| add(v, end));
                t.each_target(&mut |to, args| {
                    args.iter().for_each(|v| add(*v, end));
                    out.ways[to.index()] += 1;
                    before[to.index()].push(id);
                });
            }
        }
        // A value used in another block comes in through all those between.
        for (v, uses) in out.uses.iter().enumerate() {
            let id = ValueId::from_usize(v);
            let mut work: Vec<BlockId> = uses.iter().map(|u| u.0).collect();
            while let Some(at) = work.pop() {
                if from[v] == Some(at) || out.into[at.index()].contains(&id) {
                    continue;
                }
                out.into[at.index()].push(id);
                work.extend(&before[at.index()]);
            }
        }
        // An access stays open on a way that never ends it, to a panic.
        for (v, made) in from.iter().enumerate() {
            let id = ValueId::from_usize(v);
            let Some(made) = made.filter(|_| is_access(&f.values[id])) else {
                continue;
            };
            let mut seen = vec![false; blocks];
            seen[made.index()] = true;
            let mut work = vec![made];
            while let Some(at) = work.pop() {
                let block = &f.blocks[at];
                let ends = |i: &Inst| matches!(i.op, Op::EndAccess(e) if e == id);
                let (Some(t), false) = (&block.term, block.insts.iter().any(ends)) else {
                    continue;
                };
                flow::successors(t, &mut |to| {
                    if !std::mem::replace(&mut seen[to.index()], true) {
                        if !out.into[to.index()].contains(&id) {
                            out.into[to.index()].push(id);
                        }
                        work.push(to);
                    }
                });
            }
        }
        out.into.iter_mut().for_each(|v| v.sort_unstable());
        for (to, from) in before.iter().enumerate() {
            out.before[to] = from.first().copied().filter(|_| from.len() == 1);
        }
        out
    }

    /// The last use of `v` in the block `id`.
    fn last_in(&self, v: ValueId, id: BlockId) -> Option<u32> {
        let mut uses = self.uses[v.index()].iter();
        uses.find(|u| u.0 == id).map(|u| u.1)
    }
}

/// A cleanup block of lowering, and what the variables it ends hold.
type Cleanup = (BlockId, State);

struct Writer<'a> {
    b: &'a Body<'a>,
    held: &'a Held,
    values: &'a Values,
    f: Function,
    /// The block being written.
    at: BlockId,
    span: Span,
    flags: BTreeMap<u32, LocalId>,
    /// The paths that turned out to need a flag.
    missing: Vec<u32>,
    cleanups: HashMap<Cleanup, Option<BlockId>>,
    drops: HashMap<Left, BlockId>,
    /// What is still to be done for the values that are being destroyed in
    /// parts, about what isn't followed. The next one is the last.
    rest: Vec<Rest>,
    /// For each cleanup block, the paths that matter from it on.
    matters: Vec<Option<Vec<u64>>>,
    /// The blocks of lowering that were written once. The values of another
    /// copy get new names.
    written: Vec<bool>,
    renamed: HashMap<ValueId, ValueId>,
    /// The blocks that lead to an end without a branch.
    straight: Vec<bool>,
    /// Set while a cleanup block is written: nothing cleans up after it.
    in_cleanup: bool,
    /// The variables that a `using` names.
    provided: Vec<LocalId>,
}

/// What a panic has to destroy before the cleanup block of lowering: values,
/// and parts of the values that were being destroyed.
type Left = (Vec<ValueId>, Vec<Rest>, Option<BlockId>);

#[derive(Clone, PartialEq, Eq, Hash)]
enum Rest {
    Part(Place),
    /// A followed path, with what it and the paths in it hold.
    Path(u32, State),
    /// The implementations that the value here keeps.
    Kept(Place),
}

/// What is known while a block is written.
#[derive(Clone)]
struct Point {
    state: State,
    /// The values still to be used up, in the order they were made.
    held: Vec<ValueId>,
    /// The cleanup block of lowering for a panic here.
    scope: Option<BlockId>,
}

impl<'a> Writer<'a> {
    fn new(b: &'a Body<'a>, held: &'a Held, values: &'a Values, flags: &[u32]) -> Writer<'a> {
        let f = &b.f;
        let names = f.locals.indices().filter(|l| b.is_name(*l));
        let names = names.map(|l| (l, b.resolve(&l.into())));
        let mut out = Function {
            stage: Stage::Owned,
            blocks: IndexVec::new(),
            chained: false,
            closures: Vec::new(),
            clauses: f.clauses.clone(),
            guards: Vec::new(),
            locals: f.locals.clone(),
            names: names.collect(),
            values: f.values.clone(),
            id: f.id.clone(),
            generics: f.generics.clone(),
            bounds: f.bounds.clone(),
            fails: f.fails,
            caps: f.caps.clone(),
            self_caps: f.self_caps.clone(),
            ..*f
        };
        let flags = flags.iter().map(|n| {
            let flag = out.locals.push(Local {
                name: None,
                ty: Ty::BOOL,
                param: None,
                mutable: true,
                span: f.span,
            });
            (*n, flag)
        });
        let flags = flags.collect();
        let provided = f.blocks.iter().flat_map(|b| &b.insts);
        let provided = provided.filter_map(|i| match &i.op {
            Op::Provide { place, .. } => match b.resolve(place).base {
                Base::Local(l) => Some(l),
                _ => None,
            },
            _ => None,
        });
        Writer {
            b,
            held,
            values,
            f: out,
            at: flow::first(),
            span: f.span,
            flags,
            missing: Vec::new(),
            cleanups: HashMap::new(),
            drops: HashMap::new(),
            rest: Vec::new(),
            matters: vec![None; f.blocks.len()],
            written: vec![false; f.blocks.len()],
            renamed: HashMap::new(),
            straight: flow::straight(f),
            in_cleanup: false,
            provided: provided.collect(),
        }
    }

    fn finish(mut self) -> Function {
        sir::builder::prune(&mut self.f);
        self.f
    }

    // ---- Writing ------------------------------------------------------------

    fn block(&mut self) -> BlockId {
        self.f.blocks.push(Block {
            cleanup: self.in_cleanup,
            ..Block::default()
        })
    }

    fn end(&mut self, t: Term) {
        self.f.blocks[self.at].term = Some(t);
    }

    fn goto(&mut self, to: BlockId) {
        self.end(Term::Goto(to.into()));
    }

    fn push(&mut self, op: Op, result: Option<ValueId>, cleanup: Option<BlockId>) {
        self.f.blocks[self.at].insts.push(Inst {
            op,
            result,
            cleanup,
            scope: None,
            span: self.span,
        });
    }

    fn value(&mut self, op: Op, ty: Ty) -> ValueId {
        let kind = ValueKind::Owned;
        let v = self.f.values.push(Value {
            ty,
            kind,
            discarded: false,
        });
        self.push(op, Some(v), None);
        v
    }

    // ---- Flags --------------------------------------------------------------

    fn set_flag(&mut self, flag: LocalId, on: bool) {
        let v = self.value(Op::Const(Const::Bool(on)), Ty::BOOL);
        self.push(Op::Store(Store::Init, flag.into(), v), None, None);
    }

    /// The paths in `r` hold a value, or don't, from here on.
    fn set_flags(&mut self, r: std::ops::Range<u32>, on: bool) {
        if self.flags.is_empty() {
            return;
        }
        let flags: Vec<LocalId> = self.flags.range(r).map(|(_, l)| *l).collect();
        flags.into_iter().for_each(|l| self.set_flag(l, on));
    }

    /// Goes to one block when the path `n` holds a value, and to another
    /// when it doesn't.
    fn if_full(&mut self, n: u32) -> (BlockId, BlockId) {
        let (yes, no) = (self.block(), self.block());
        match self.flags.get(&n) {
            Some(flag) => {
                let v = self.value(Op::Load(Load::Copy, (*flag).into()), Ty::BOOL);
                self.end(Term::Branch(v, yes.into(), no.into()));
            }
            None => {
                self.missing.push(n);
                self.goto(yes);
            }
        }
        (yes, no)
    }

    // ---- Drops --------------------------------------------------------------

    /// Destroys what the place `p` holds.
    fn drop_place(&mut self, p: Place, ty: Ty, after: &Point) {
        if self.b.kinds.kind(ty) == Kind::Plain {
            return;
        }
        let cleanup = match self.b.kinds.drops_quietly(ty) {
            true => None,
            false => self.cleanup(after),
        };
        self.push(Op::DropPlace(p), None, cleanup);
    }

    /// Destroys whatever the path `n` still holds.
    fn drop_path(&mut self, n: u32, at: &mut Point) {
        let r = self.b.paths.range(n);
        let node = &self.b.paths.nodes[n as usize];
        match at.state.holds(&r) {
            Holds::Empty => {}
            Holds::Full => {
                at.state.assign(&r, false);
                self.drop_place(node.place.clone(), node.ty, at);
            }
            Holds::Mixed => self.drop_parts(n, at),
        }
        at.state.assign(&r, false);
    }

    /// Destroys what is left of `n` when some of it may be gone.
    fn drop_parts(&mut self, n: u32, at: &mut Point) {
        let one = |n: u32| n..n + 1;
        let paths = &self.b.paths;
        match at.state.holds(&one(n)) {
            // Moving the whole value moves its parts.
            Holds::Empty => return,
            Holds::Mixed => {
                let (yes, no) = self.if_full(n);
                let done = self.block();
                self.at = yes;
                let mut full = at.clone();
                full.state.assign(&one(n), true);
                self.drop_path(n, &mut full);
                self.goto(done);
                self.at = no;
                self.goto(done);
                self.at = done;
                return;
            }
            Holds::Full => {}
        }
        let node = &paths.nodes[n as usize];
        let step = |c: u32| paths.nodes[c as usize].place.proj[node.place.proj.len()];
        let children: Vec<u32> = paths.children(n).collect();
        let is_enum = children
            .iter()
            .any(|c| matches!(step(*c), Proj::Variant(..)));
        let mut parts: Vec<(Proj, Ty)> = Vec::new();
        if is_enum {
            // A part that is gone says which case the value holds.
            let inside = n + 1..paths.range(n).end;
            if let Some(c) = inside
                .clone()
                .find(|c| at.state.holds(&one(*c)) == Holds::Mixed)
            {
                let (yes, no) = self.if_full(c);
                let done = self.block();
                for (block, full) in [(yes, true), (no, false)] {
                    self.at = block;
                    let mut here = at.clone();
                    let r = if full { one(c) } else { paths.range(c) };
                    here.state.assign(&r, full);
                    self.drop_path(n, &mut here);
                    self.goto(done);
                }
                self.at = done;
                return;
            }
            let gone = inside
                .clone()
                .find(|c| at.state.holds(&one(*c)) == Holds::Empty);
            let gone = gone.expect("some of it is gone");
            let holder = children.iter().find(|c| paths.range(**c).contains(&gone));
            let Proj::Variant(v, _) = step(*holder.expect("it is inside a part")) else {
                unreachable!("the parts of a variant are fields of its cases")
            };
            let all = variants(self.b.kinds.db, node.ty).unwrap_or_default();
            let types = all.get(v as usize).map_or(&[][..], |x| &x.1);
            parts.extend(
                types
                    .iter()
                    .enumerate()
                    .map(|(i, t)| (Proj::Variant(v, i as u32), *t)),
            );
        } else {
            let all = fields(self.b.kinds.db, node.ty).unwrap_or_default();
            parts.extend(
                all.iter()
                    .enumerate()
                    .map(|(i, t)| (Proj::Field(i as u32), t.1)),
            );
        }
        // If destroying one part panics, the parts that follow are still
        // destroyed.
        at.state.assign(&one(n), false);
        let child = |proj: Proj| children.iter().copied().find(|c| step(*c) == proj);
        let before = self.rest.len();
        let keeps = !sir::declare::kept_caps(self.b.kinds.db, node.ty).is_empty();
        if keeps {
            self.rest.push(Rest::Kept(node.place.clone()));
        }
        for (proj, ty) in parts.iter().rev() {
            if let Some(c) = child(*proj) {
                let r = paths.range(c);
                if at.state.holds(&r) != Holds::Empty {
                    self.rest.push(Rest::Path(c, at.state.only(&r)));
                }
            } else if self.b.kinds.kind(*ty) != Kind::Plain {
                let part = node.place.clone().project(*proj);
                self.rest.push(Rest::Part(part));
            }
        }
        for (proj, ty) in parts {
            match child(proj) {
                Some(c) if at.state.holds(&paths.range(c)) == Holds::Empty => {}
                Some(c) => {
                    self.rest.pop().expect("pushed above");
                    self.drop_path(c, at);
                }
                None if self.b.kinds.kind(ty) == Kind::Plain => {}
                None => {
                    self.rest.pop().expect("pushed above");
                    self.drop_place(node.place.clone().project(proj), ty, at);
                }
            }
        }
        if keeps {
            self.rest.pop();
            let cleanup = self.cleanup(at);
            self.push(Op::LetGo(node.place.clone()), None, cleanup);
        }
        debug_assert_eq!(self.rest.len(), before);
    }

    /// Destroys the values in `gone`, the last one first.
    fn drop_values(&mut self, gone: &[ValueId], at: &mut Point) {
        for v in gone.iter().rev() {
            at.held.retain(|h| h != v);
            let quiet = self.b.kinds.drops_quietly(self.b.f.values[*v].ty);
            let cleanup = if quiet { None } else { self.cleanup(at) };
            let v = self.renamed.get(v).copied().unwrap_or(*v);
            self.push(Op::DropValue(v), None, cleanup);
        }
    }

    fn is_access(&self, v: ValueId) -> bool {
        matches!(self.b.f.values[v].kind, ValueKind::Access { .. })
    }

    // ---- Panics -------------------------------------------------------------

    /// The block that cleans up after a panic at `at`.
    fn cleanup(&mut self, at: &Point) -> Option<BlockId> {
        if self.in_cleanup {
            return None;
        }
        let base = at.scope.and_then(|c| self.cleanup_from(c, &at.state));
        // The blocks of lowering close the accesses, if there are any.
        let held = at.held.iter().copied();
        let held: Vec<ValueId> = held
            .filter(|v| match at.scope {
                // They also destroy what was lent to one, afterwards.
                Some(c) => !self.is_access(*v) && !self.values.into[c.index()].contains(v),
                None => true,
            })
            .collect();
        if held.is_empty() && self.rest.is_empty() {
            return base;
        }
        let key = (held.clone(), self.rest.clone(), base);
        if let Some(b) = self.drops.get(&key) {
            return Some(*b);
        }
        let before = (self.at, std::mem::replace(&mut self.in_cleanup, true));
        let block = self.block();
        self.at = block;
        // The value that is being destroyed comes first, as if it were whole.
        for r in key.1.iter().rev() {
            let op = match r.clone() {
                Rest::Part(p) => Op::DropPlace(p),
                Rest::Path(n, state) => {
                    let mut at = Point {
                        state,
                        held: Vec::new(),
                        scope: None,
                    };
                    self.drop_path(n, &mut at);
                    continue;
                }
                Rest::Kept(p) => Op::LetGo(p),
            };
            self.push(op, None, None);
        }
        for v in held.iter().rev() {
            let op = match self.is_access(*v) {
                true => Op::EndAccess(*v),
                false => Op::DropValue(*v),
            };
            self.push(op, None, None);
        }
        self.end(base.map_or(Term::Resume, |b| Term::Goto(b.into())));
        (self.at, self.in_cleanup) = before;
        self.drops.insert(key, block);
        Some(block)
    }

    /// The cleanup block `c` of lowering, written for what the variables
    /// hold in `state`. `None` when it has nothing to do.
    fn cleanup_from(&mut self, c: BlockId, state: &State) -> Option<BlockId> {
        let mut state = state.clone();
        let matters = self.matters(c);
        for (w, m) in matters.iter().enumerate() {
            state.full[w] &= m;
            state.empty[w] &= m;
        }
        let key = (c, state);
        if let Some(b) = self.cleanups.get(&key) {
            return *b;
        }
        let before = (
            self.at,
            self.span,
            std::mem::replace(&mut self.in_cleanup, true),
        );
        let renamed = std::mem::take(&mut self.renamed);
        let block = match self.straight[c.index()] {
            true => self.simple_cleanup(c, &key.1),
            false => self.region(c, &key.1),
        };
        self.renamed = renamed;
        (self.at, self.span, self.in_cleanup) = before;
        self.cleanups.insert(key, block);
        block
    }

    fn simple_cleanup(&mut self, c: BlockId, state: &State) -> Option<BlockId> {
        let start = self.block();
        self.at = start;
        let mut at = Point {
            state: state.clone(),
            held: self.values.into[c.index()].clone(),
            scope: None,
        };
        self.insts(c, &mut at);
        let b = self.b;
        let next = match &b.f.blocks[c].term {
            Some(Term::Goto(t)) => {
                let here = self.at;
                let next = self.cleanup_from(t.block, &at.state);
                self.at = here;
                next
            }
            _ => None,
        };
        if self.at == start && self.f.blocks[start].insts.is_empty() {
            return next;
        }
        self.end(match (&b.f.blocks[c].term, next) {
            // A `defer` that panics again ends the program.
            (Some(Term::Unreachable), _) => Term::Unreachable,
            (_, Some(n)) => Term::Goto(n.into()),
            _ => Term::Resume,
        });
        Some(start)
    }

    /// Writes every block that the cleanup block `c` leads to: the actions
    /// of a `defer` have branches or loops of their own.
    fn region(&mut self, c: BlockId, state: &State) -> Option<BlockId> {
        let held = flow::held(self.b, c, state);
        let map = self.blocks(&held);
        for id in self.b.f.blocks.indices() {
            if held.reached[id.index()] {
                self.whole(id, &held, &map);
            }
        }
        map[c.index()]
    }

    /// The paths that the blocks from `c` on do something with.
    fn matters(&mut self, c: BlockId) -> Vec<u64> {
        if let Some(m) = &self.matters[c.index()] {
            return m.clone();
        }
        let mut all = vec![0; self.b.paths.nodes.len().div_ceil(64)];
        let mut seen = vec![false; self.b.f.blocks.len()];
        let mut work = vec![c];
        while let Some(id) = work.pop() {
            if std::mem::replace(&mut seen[id.index()], true) {
                continue;
            }
            for s in self
                .b
                .steps
                .of(id)
                .iter()
                .filter(|s| s.effect != Effect::Panic)
            {
                flow::set(&mut all, &s.range(), true);
            }
            if let Some(t) = &self.b.f.blocks[id].term {
                flow::successors(t, &mut |to| work.push(to));
            }
        }
        self.matters[c.index()] = Some(all.clone());
        all
    }

    // ---- Blocks -------------------------------------------------------------

    /// An empty block for each one reached.
    fn blocks(&mut self, held: &Held) -> Vec<Option<BlockId>> {
        let reached = held.reached.iter();
        reached.map(|r| r.then(|| self.block())).collect()
    }

    fn function(&mut self) {
        let map = self.blocks(self.held);
        self.at = map[flow::first().index()].expect("the first block is reached");
        for (n, flag) in self.flags.clone() {
            self.push(Op::Live(flag), None, None);
            let param = self.b.f.locals[self.b.paths.local(n)].param;
            self.set_flag(flag, param.is_some());
        }
        for id in self.b.f.blocks.indices() {
            if self.held.reached[id.index()] {
                self.whole(id, self.held, &map);
            }
        }
    }

    /// Writes the block `id` and the jumps out of it.
    fn whole(&mut self, id: BlockId, held: &Held, map: &[Option<BlockId>]) {
        let block = &self.b.f.blocks[id];
        self.at = map[id.index()].expect("a reached block");
        self.span = block.insts.first().map_or(self.span, |i| i.span);
        let into = &self.values.into[id.index()];
        // The first instruction can already close an access. What ends before it
        // still belongs to the block that leads here.
        let from = self.values.before[id.index()].filter(|_| self.values.ways[id.index()] == 1);
        let scope = match from {
            Some(from) => self.b.f.blocks[from].scope,
            None => block.insts.first().map_or(block.scope, |i| i.scope),
        };
        let mut at = Point {
            state: held.at(id),
            held: into.clone(),
            scope,
        };
        let params: Vec<ValueId> = block.params.iter().map(|v| self.define(id, *v)).collect();
        self.f.blocks[self.at].params = params;
        let counted = block
            .params
            .iter()
            .filter(|v| self.values.counted[v.index()]);
        at.held.extend(counted);
        // Only one way leads here: what it doesn't need any more ends here.
        if self.values.ways[id.index()] == 1 {
            let gone = self.gone_on_the_way(id);
            at.held.extend(&gone);
            at.held.sort_unstable();
            self.drop_values(&gone, &mut at);
        }
        let unused = block.params.iter().copied();
        let unused: Vec<ValueId> = unused
            .filter(|v| self.values.counted[v.index()] && !self.b.used[*v])
            .collect();
        self.drop_values(&unused, &mut at);
        self.insts(id, &mut at);
        at.scope = block.scope;
        self.jumps(id, &mut at, map);
    }

    /// The values that the only block before `id` still has at its end, and
    /// that neither `id` nor a block after it uses.
    fn gone_on_the_way(&self, id: BlockId) -> Vec<ValueId> {
        let from = self.values.before[id.index()].expect("one way leads here");
        let mut args = Vec::new();
        if let Some(t) = &self.b.f.blocks[from].term {
            t.each_target(&mut |to, given| {
                if to == id {
                    args = given.to_vec();
                }
            });
        }
        let into = &self.values.into[id.index()];
        let mut out = self.left_at_end(from, &args);
        out.retain(|v| !self.is_access(*v) && !into.contains(v));
        out
    }

    /// The values still to be used up after the end of `id`, on the way that
    /// takes `args`.
    fn left_at_end(&self, id: BlockId, args: &[ValueId]) -> Vec<ValueId> {
        let block = &self.b.f.blocks[id];
        let results = block.insts.iter().filter_map(|i| i.result);
        let own = block.params.iter().copied().chain(results);
        let into = self.values.into[id.index()].iter().copied();
        let mut left: Vec<ValueId> = into
            .chain(own)
            .filter(|v| self.values.counted[v.index()] && self.b.used[*v])
            .collect();
        let mut take = |v: ValueId, how: Use| {
            if how == Use::Take {
                left.retain(|l| *l != v);
            }
        };
        for i in &block.insts {
            i.op.each_use(&mut take);
        }
        if let Some(t) = &block.term {
            t.each_use(&mut take);
        }
        left.retain(|v| !args.contains(v) && !self.ends_here(*v, id));
        left
    }

    /// Whether `v` is looked at for the last time before the end of `id`.
    fn ends_here(&self, v: ValueId, id: BlockId) -> bool {
        let end = self.b.f.blocks[id].insts.len() as u32;
        self.values.last_in(v, id).is_some_and(|n| n < end) && !self.goes_on(v, id)
    }

    /// Whether a block after `id` uses `v`.
    fn goes_on(&self, v: ValueId, id: BlockId) -> bool {
        let mut found = false;
        if let Some(t) = &self.b.f.blocks[id].term {
            flow::successors(t, &mut |to| {
                found |= self.values.into[to.index()].contains(&v)
            });
        }
        found
    }

    /// A value that the block `id` defines: itself, or a new one when the
    /// block was written before.
    fn define(&mut self, id: BlockId, v: ValueId) -> ValueId {
        if !self.written[id.index()] {
            return v;
        }
        let copy = self.b.f.values[v].clone();
        let new = self.f.values.push(copy);
        self.renamed.insert(v, new);
        new
    }

    /// Writes the instructions of `id`.
    fn insts(&mut self, id: BlockId, at: &mut Point) {
        let b = self.b;
        let block = &b.f.blocks[id];
        let mut steps = b.steps.blocks[id.index()].clone().peekable();
        for (i, inst) in block.insts.iter().enumerate() {
            self.span = inst.span;
            at.scope = inst.scope;
            let mut own = Vec::new();
            while let Some(n) = steps.next_if(|n| b.steps.list[*n].inst as usize == i) {
                own.push(n);
            }
            self.inst(id, i as u32, inst, &own, at);
        }
        self.written[id.index()] = true;
    }

    fn inst(&mut self, id: BlockId, i: u32, inst: &Inst, steps: &[usize], at: &mut Point) {
        let b = self.b;
        if b.is_idle(&inst.op, inst.result) {
            return;
        }
        let takes = steps
            .iter()
            .any(|n| b.steps.list[*n].effect == Effect::Take && !b.steps.copied[*n]);
        let mut assigned = steps.iter().map(|n| &b.steps.list[*n]);
        let assigned = assigned.rfind(|s| s.effect == Effect::Assign);
        let mut op = match &inst.op {
            Op::Bind { .. } => return,
            // Only a debugger needs to know where it has a meaning.
            Op::Live(l) if b.is_name(*l) => {
                self.push(Op::Live(*l), None, None);
                return;
            }
            Op::Live(l) => {
                self.push(Op::Live(*l), None, None);
                if let Some(root) = b.paths.root(*l) {
                    at.state.assign(&b.paths.range(root), false);
                    self.set_flags(b.paths.range(root), false);
                }
                return;
            }
            Op::Dead(l) => {
                if let Some(root) = b.paths.root(*l) {
                    self.drop_path(root, at);
                }
                // A panic ends every variable at once.
                let ends = self.in_cleanup && self.straight[id.index()];
                if b.f.locals[*l].param.is_none() && !ends {
                    self.push(Op::Dead(*l), None, None);
                }
                return;
            }
            Op::Load(_, p) => Op::Load(if takes { Load::Move } else { Load::Copy }, p.clone()),
            Op::Store(_, p, v) => {
                let real = b.resolve(p);
                let how = if b.kinds.kind(ty_of(b.kinds, &b.f, &real)) == Kind::Plain {
                    Store::Init
                } else if let Some(s) = assigned {
                    match at.state.holds(&s.range()) {
                        Holds::Full => Store::Replace,
                        Holds::Empty => Store::Init,
                        Holds::Mixed => {
                            self.drop_path(s.lo, at);
                            Store::Init
                        }
                    }
                } else {
                    Store::Replace
                };
                Op::Store(how, p.clone(), *v)
            }
            op => op.clone(),
        };
        if b.paths.names.iter().any(Option::is_some) {
            op.each_place_mut(&mut |p| *p = b.resolve(p));
        }
        // When this move panics, the variable still has its value.
        let unmoved = match &op {
            Op::Load(Load::Move, p) if self.is_provided(p) => self.cleanup(at),
            _ => None,
        };
        for n in steps {
            at.state.step(&b.steps.list[*n], b.steps.copied[*n]);
        }
        // What the instruction uses up is gone, even when it panics.
        let mut looked = Vec::new();
        inst.op.each_use(&mut |v, how| {
            if !self.values.counted[v.index()] {
            } else if how == Use::Take {
                at.held.retain(|h| *h != v);
            } else if self.values.last_in(v, id) == Some(i) && !looked.contains(&v) {
                looked.push(v);
            }
        });
        for v in self.values.lent.lent_until(&inst.op) {
            let last = self.values.last_in(*v, id) == Some(i);
            if self.values.counted[v.index()] && last && !looked.contains(v) {
                looked.push(*v);
            }
        }
        let cleanup = match self.panics(&op) {
            true => self.cleanup(at),
            false => unmoved,
        };
        if !self.renamed.is_empty() {
            op.each_value_mut(&mut |v| *v = self.renamed.get(v).copied().unwrap_or(*v));
        }
        let result = inst.result.map(|v| self.define(id, v));
        self.push(op, result, cleanup);
        for n in steps {
            let s = &b.steps.list[*n];
            match s.effect {
                Effect::Take if !b.steps.copied[*n] => self.set_flags(s.range(), false),
                Effect::Assign => self.set_flags(s.range(), true),
                _ => {}
            }
        }
        looked.retain(|v| !self.is_access(*v) && !self.goes_on(*v, id));
        looked.sort_unstable();
        if let Some(v) = inst.result
            && self.values.counted[v.index()]
        {
            at.held.push(v);
            if !b.used[v] && !self.is_access(v) {
                looked.push(v);
            }
        }
        self.drop_values(&looked, at);
    }

    /// Whether a `using` of the function names the variable that `p` is in.
    fn is_provided(&self, p: &Place) -> bool {
        matches!(p.base, Base::Local(l) if self.provided.contains(&l))
    }

    /// Whether an instruction may panic, now that it is decided.
    fn panics(&self, op: &Op) -> bool {
        let quiet = |ty| self.b.kinds.drops_quietly(ty);
        match op {
            Op::Store(Store::Replace, p, _) => {
                let indexed = p.proj.iter().any(|s| matches!(s, Proj::Index(_)));
                indexed || !quiet(ty_of(self.b.kinds, &self.b.f, p))
            }
            op => op.can_panic(),
        }
    }

    /// Writes the end of `id`. A value that one way needs and another
    /// doesn't is destroyed on the way that doesn't.
    fn jumps(&mut self, id: BlockId, at: &mut Point, map: &[Option<BlockId>]) {
        let b = self.b;
        let term = b.f.blocks[id].term.as_ref().expect("a finished block");
        let mut new = term.clone();
        if let Term::Yield { place, .. } = &mut new {
            *place = b.resolve(place);
        }
        if !self.renamed.is_empty() {
            new.each_value_mut(&mut |v| *v = self.renamed.get(v).copied().unwrap_or(*v));
        }
        term.each_use(&mut |v, how| {
            if how == Use::Take {
                at.held.retain(|h| *h != v);
            }
        });
        let here = self.at;
        let mut ways: Vec<(BlockId, Vec<ValueId>)> = Vec::new();
        term.each_target(&mut |to, args| ways.push((to, args.to_vec())));
        let mut targets = Vec::new();
        for (to, args) in &ways {
            let there = map[to.index()].expect("a block after a reached one is reached");
            if self.values.ways[to.index()] == 1 {
                targets.push(there);
                continue;
            }
            let into = &self.values.into[to.index()];
            let gone = at.held.iter().copied();
            let gone: Vec<ValueId> = gone
                .filter(|v| !self.is_access(*v) && !args.contains(v) && !into.contains(v))
                .collect();
            if gone.is_empty() {
                targets.push(there);
                continue;
            }
            // A block of its own for this way, which passes on what `to`
            // gets.
            let between = self.block();
            self.at = between;
            let params: Vec<ValueId> = b.f.blocks[*to].params.clone();
            let params = params.iter().map(|v| {
                let copy = b.f.values[*v].clone();
                self.f.values.push(copy)
            });
            let params: Vec<ValueId> = params.collect();
            self.f.blocks[between].params = params.clone();
            let mut on_the_way = at.clone();
            on_the_way.held.retain(|v| !args.contains(v));
            self.drop_values(&gone, &mut on_the_way);
            self.end(Term::Goto(Target {
                block: there,
                args: params,
            }));
            targets.push(between);
        }
        let mut targets = targets.into_iter();
        new.each_block(&mut |t| *t = targets.next().expect("one for each way"));
        self.at = here;
        self.end(new);
    }
}
