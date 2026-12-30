//! One function on its way through the pass, and what its instructions do
//! to the variables.

use crate::carried::Carried;
use crate::flow::{Effect, Step, Steps};
use crate::kinds::{Kind, Kinds};
use crate::paths::{self, Fixed, Owner, Paths, movable, owner, resolve, ty_of};
use crate::report::Report;
use base::idx::{Idx, IndexVec};
use base::source::Span;
use sir::{
    Arg, Base, BlockId, Callee, Function, Load, LocalId, Op, Place, Proj, Term, Unsupported,
    ValueId,
};
use std::collections::HashMap;

#[derive(Debug)]
pub struct Body<'a> {
    pub kinds: &'a Kinds<'a>,
    pub f: Function,
    pub paths: Paths,
    pub steps: Steps,
    /// The values that are used anywhere.
    pub used: IndexVec<ValueId, bool>,
    /// What holds the closures that borrow.
    pub carried: Carried,
}

impl<'a> Body<'a> {
    pub fn new(kinds: &'a Kinds<'a>, f: Function) -> Result<Body<'a>, Unsupported> {
        let names = paths::names(&f).map_err(|l| Unsupported {
            what: "alternatives that give one name to different parts".into(),
            span: f.locals[l].span,
        })?;
        let used = paths::used_values(&f);
        let mut moved = Vec::new();
        for (p, ..) in moves(kinds, &f, &used) {
            let p = resolve(&names, p);
            let Base::Local(l) = p.base else { continue };
            let lent = owner(&f, l) == Owner::Lent;
            if (lent || !p.proj.is_empty()) && movable(kinds, &f, &p).is_ok() {
                moved.push(p);
            }
        }
        let paths = paths::build(kinds, &f, names, moved);
        let carried = Carried::new(&f);
        let mut body = Body {
            kinds,
            f,
            paths,
            steps: Steps::default(),
            used,
            carried,
        };
        body.steps = body.scan();
        Ok(body)
    }

    /// `p` without the names of patterns and loops.
    pub fn resolve(&self, p: &Place) -> Place {
        resolve(&self.paths.names, p)
    }

    pub fn is_name(&self, l: LocalId) -> bool {
        self.paths.names[l.index()].is_some()
    }

    /// Whether the value of a load isn't used. Then nothing is given away.
    pub fn is_idle(&self, op: &Op, result: Option<ValueId>) -> bool {
        matches!(op, Op::Load(..)) && result.is_some_and(|v| !self.used[v])
    }

    /// Whether the instruction may still panic once the pass has decided what
    /// it does.
    pub fn can_panic(&self, op: &Op) -> bool {
        match op {
            Op::Dead(l) => !self.is_name(*l) && !self.kinds.drops_quietly(self.f.locals[*l].ty),
            Op::Bind { .. } => false,
            Op::Store(_, p, _) => {
                // Whether an old value is destroyed: not where there is none.
                let exact = self.paths.find(&self.resolve(p)).is_some_and(|f| f.exact);
                !exact && op.can_panic()
            }
            op => op.can_panic(),
        }
    }

    fn scan(&self) -> Steps {
        let mut steps = Steps::default();
        if self.paths.nodes.is_empty() {
            steps.blocks = vec![0..0; self.f.blocks.len()];
            return steps;
        }
        let borrows = self.borrows();
        // A panic matters here only when a cleanup reads a variable, in a
        // `defer` action or through a borrow.
        let mut reads = false;
        for (id, block) in self.f.blocks.iter_enumerated() {
            let from = steps.list.len();
            for (i, inst) in block.insts.iter().enumerate() {
                match &inst.op {
                    // `a;` isn't a use of `a`. But in `[a, panic("b")]` it is
                    // one (R0323), although the list is never made.
                    Op::Load(_, p) if self.is_idle(&inst.op, inst.result) => {
                        if inst.result.is_some_and(|v| !self.f.values[v].discarded) {
                            let p = self.resolve(p);
                            self.touch(i as u32, &p, Effect::Read, &mut steps.list);
                        }
                    }
                    op => self.effects(i as u32, op, &mut steps.list),
                }
                if !borrows.is_empty() {
                    self.keep(i as u32, &inst.op, &borrows, &mut steps.list);
                }
                if let Some(c) = inst.cleanup
                    && !block.cleanup
                    && self.can_panic(&inst.op)
                {
                    steps.list.push(Step {
                        inst: i as u32,
                        effect: Effect::Panic,
                        lo: c.as_u32(),
                        hi: 0,
                    });
                }
            }
            if let Some(Term::Yield { place, .. }) = &block.term {
                self.touch(
                    block.insts.len() as u32,
                    place,
                    Effect::Read,
                    &mut steps.list,
                );
            }
            if block.cleanup {
                let mut inside = steps.list[from..].iter();
                reads |=
                    inside.any(|s| matches!(s.effect, Effect::Read | Effect::Take | Effect::Keep));
            }
            debug_assert_eq!(steps.blocks.len(), id.index());
            steps.blocks.push(from..steps.list.len());
        }
        if !reads {
            let mut kept = Vec::with_capacity(steps.list.len());
            for r in &mut steps.blocks {
                let from = kept.len();
                let own = steps.list[r.clone()].iter();
                kept.extend(own.filter(|s| s.effect != Effect::Panic));
                *r = from..kept.len();
            }
            steps.list = kept;
        }
        steps.copied = vec![false; steps.list.len()];
        steps
    }

    fn effects(&self, inst: u32, op: &Op, out: &mut Vec<Step>) {
        let mut push = |effect, r: std::ops::Range<u32>| {
            out.push(Step {
                inst,
                effect,
                lo: r.start,
                hi: r.end,
            })
        };
        match op {
            Op::Live(l) | Op::Dead(l) => {
                if let Some(root) = self.paths.root(*l) {
                    let effect = match op {
                        Op::Live(_) => Effect::Start,
                        _ => Effect::End,
                    };
                    push(effect, self.paths.range(root));
                }
            }
            Op::Bind { .. } => {}
            Op::Load(Load::Use, p) => {
                let p = self.resolve(p);
                let Some(found) = self.paths.find(&p) else {
                    return;
                };
                let kind = self.kinds.kind(ty_of(self.kinds, &self.f, &p));
                if found.exact && kind != Kind::Plain {
                    push(Effect::Take, self.paths.range(found.node));
                } else {
                    self.touch(inst, &p, Effect::Read, out);
                }
            }
            Op::Store(_, p, _) => {
                let p = self.resolve(p);
                match self.paths.find(&p) {
                    Some(found) if found.exact => {
                        // The value around it must be there.
                        if let Some(parent) = self.paths.nodes[found.node as usize].parent {
                            push(Effect::Read, parent..parent + 1);
                        }
                        push(Effect::Assign, self.paths.range(found.node));
                    }
                    _ => self.touch(inst, &p, Effect::Read, out),
                }
            }
            op => op.each_place(&mut |p| self.touch(inst, p, Effect::Read, out)),
        }
    }

    /// What is borrowed for longer than one instruction, by the value that
    /// ends the borrow: an access, a closure, or the scope of a task.
    fn borrows(&self) -> HashMap<ValueId, Vec<Place>> {
        let mut out: HashMap<ValueId, Vec<Place>> = HashMap::new();
        for i in self.f.blocks.iter().flat_map(|b| &b.insts) {
            let (by, args) = match (i.op.inner(), i.result) {
                (Op::BeginAccess { place, .. } | Op::Provide { place, .. }, Some(v)) => {
                    out.entry(v).or_default().push(self.resolve(place));
                    continue;
                }
                (Op::Project { args, .. } | Op::MakeClosure(_, args), Some(v)) => (v, args),
                (Op::Spawn { scope, args, .. }, _) => (*scope, args),
                _ => continue,
            };
            for a in args {
                let mut places: Vec<Place> =
                    a.place().map(|p| self.resolve(p)).into_iter().collect();
                // A closure lends what it borrows.
                if let Arg::Own(v) | Arg::Lend(v) = a {
                    places.extend(out.get(v).into_iter().flatten().cloned());
                }
                if !places.is_empty() {
                    out.entry(by).or_default().extend(places);
                }
            }
        }
        out
    }

    /// The borrows that `op` uses or ends: they needed their value until now.
    fn keep(
        &self,
        inst: u32,
        op: &Op,
        borrows: &HashMap<ValueId, Vec<Place>>,
        out: &mut Vec<Step>,
    ) {
        let mut keep = |v: ValueId| {
            for p in borrows.get(&v).into_iter().flatten() {
                self.touch(inst, p, Effect::Keep, out);
            }
        };
        op.each_use(&mut |v, _| keep(v));
        self.carried.used(op, &mut keep);
    }

    /// The effect of looking at `p`: a read, or the need of a borrow.
    fn touch(&self, inst: u32, p: &Place, effect: Effect, out: &mut Vec<Step>) {
        if let Some(found) = self.paths.find(&self.resolve(p)) {
            let r = match found.exact {
                true => self.paths.range(found.node),
                false => found.node..found.node + 1,
            };
            out.push(Step {
                inst,
                effect,
                lo: r.start,
                hi: r.end,
            });
        }
    }

    /// Reports values moved out of what the function doesn't own (`E0303`),
    /// and closures that change what they captured (`E0305`).
    pub fn check_owners(&self, report: &mut Report) {
        for (p, v, span) in moves(self.kinds, &self.f, &self.used) {
            let place = self.resolve(p);
            if self.looked_at(&place, span) || self.in_guard(p, span) {
                report.not_the_owner(self, p, &Fixed::Borrowed, span);
            } else if let Err(why) = movable(self.kinds, &self.f, &place) {
                match self.for_task(v) {
                    true => report.task_needs(self, p, &why, span),
                    false => report.not_the_owner(self, p, &why, span),
                }
            }
        }
        if self.f.captures == 0 {
            return;
        }
        for i in self.f.blocks.iter().flat_map(|b| &b.insts) {
            let mut changes = |p: &Place| {
                if let Base::Local(l) = self.resolve(p).base
                    && owner(&self.f, l) == Owner::Closure
                    && self.f.locals[l].param == Some(sir::Convention::Own)
                {
                    report.outlives(self, l, i.span);
                }
            };
            match i.op.inner() {
                Op::Store(_, p, _)
                | Op::BeginAccess {
                    mutable: true,
                    place: p,
                } => changes(p),
                Op::Call(_, args)
                | Op::Project { args, .. }
                | Op::MakeClosure(_, args)
                | Op::Spawn { args, .. } => {
                    for a in args {
                        if let Arg::Mut(p) = a {
                            changes(p);
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

impl Body<'_> {
    /// Whether the code at `at` belongs to a clause of a contract, and `p`
    /// to a variable that the clause doesn't declare: it only looks at it.
    pub fn looked_at(&self, p: &Place, at: Span) -> bool {
        let inside =
            |c: &sir::Clause| c.span.file == at.file && c.span.lo <= at.lo && at.hi <= c.span.hi;
        let Base::Local(l) = p.base else { return false };
        let l = &self.f.locals[l];
        let kept = |n: &std::rc::Rc<str>| &**n == "result" || n.starts_with("old ");
        self.f.clauses.iter().any(inside)
            && (l.param.is_some() || l.name.as_ref().is_some_and(kept))
    }

    /// Whether the code at `at` belongs to the guard of an arm, and `p` to a
    /// variable of its pattern: another arm may still need the value.
    fn in_guard(&self, p: &Place, at: Span) -> bool {
        let inside = |s: &Span| s.file == at.file && s.lo <= at.lo && at.hi <= s.hi;
        let mut guards = self.f.guards.iter().filter(|g| inside(&g.0));
        guards.any(|(_, locals)| {
            let mut base = &p.base;
            while let Base::Local(l) = base {
                if locals.contains(l) {
                    return true;
                }
                let Some(whole) = &self.paths.names[l.index()] else {
                    return false;
                };
                base = &whole.base;
            }
            false
        })
    }

    /// Whether the value `v` is captured by a task.
    fn for_task(&self, v: ValueId) -> bool {
        let mut insts = self.f.blocks.iter().flat_map(|b| &b.insts);
        insts.any(|i| match &i.op {
            Op::Spawn { args, .. } => args.iter().any(|a| matches!(a, Arg::Own(x) if *x == v)),
            _ => false,
        })
    }
}

/// The loads that need ownership of what they load, also when what would get
/// the value never runs.
fn moves<'f>(
    kinds: &'f Kinds,
    f: &'f Function,
    used: &'f IndexVec<ValueId, bool>,
) -> impl Iterator<Item = (&'f Place, ValueId, Span)> {
    let insts = f.blocks.iter().flat_map(|b| &b.insts);
    insts.filter_map(move |i| match (&i.op, i.result) {
        (Op::Load(Load::Use, p), Some(v))
            if (used[v] || !f.values[v].discarded)
                && kinds.kind(f.values[v].ty) == Kind::Unique =>
        {
            Some((p, v, i.span))
        }
        _ => None,
    })
}

/// The places an instruction uses at the same time, and whether it changes
/// each.
pub fn places_at_once<'f>(op: &'f Op, out: &mut Vec<(&'f Place, bool)>) {
    let op = op.inner();
    if let Op::Call(callee, args) | Op::Project { callee, args, .. } = op {
        if let Callee::Place(p) = &**callee {
            out.push((p, false));
        }
        args_of(args, out);
    } else if let Op::MakeClosure(_, args) | Op::Spawn { args, .. } = op {
        args_of(args, out);
    }
}

fn args_of<'f>(args: &'f [Arg], out: &mut Vec<(&'f Place, bool)>) {
    for a in args {
        match a {
            Arg::Read(p) | Arg::ReadAs(p, _) => out.push((p, false)),
            Arg::Mut(p) => out.push((p, true)),
            _ => {}
        }
    }
}

/// Whether two places may be the same storage, or one inside the other. Two
/// indices aren't known to be different.
pub fn overlap(a: &Place, b: &Place) -> bool {
    if a.base != b.base {
        return false;
    }
    for steps in a.proj.iter().zip(&b.proj) {
        match steps {
            (Proj::Index(_), Proj::Index(_)) => {}
            // The fields share their place, whatever follows.
            (Proj::Overlay(a), Proj::Overlay(b)) if a != b => return true,
            (a, b) if a != b => return false,
            _ => {}
        }
    }
    true
}

/// The block and position of a step.
pub type At = (BlockId, u32);
