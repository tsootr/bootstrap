//! Closures that travel: a chain of iterators keeps the closures of its
//! adapters, and with them what they borrow, until it is used up
//! (`https://github.com/tsootr/reference/blob/main/functions.md`, closures in a chain).

use sir::{ADAPTERS, Arg, Base, Callee, Function, Load, LocalId, Op, ValueId, iterator_method};
use std::collections::HashMap;

/// The values and variables that hold a closure that borrows.
#[derive(Debug, Default)]
pub struct Carried {
    /// The closures in each value. A closure is in itself.
    values: HashMap<ValueId, Vec<ValueId>>,
    locals: HashMap<LocalId, Vec<ValueId>>,
    /// The variables whose value is moved out again.
    left: Vec<LocalId>,
}

impl Carried {
    pub fn new(f: &Function) -> Carried {
        let mut out = Carried::default();
        let insts = || f.blocks.iter().flat_map(|b| &b.insts);
        for i in insts() {
            if let (Op::MakeClosure(_, args), Some(v)) = (i.op.inner(), i.result)
                && args.iter().any(|a| a.place().is_some())
            {
                out.values.insert(v, vec![v]);
            }
        }
        if out.values.is_empty() {
            return out;
        }
        // A block can come before the one that makes what it uses.
        let mut changed = true;
        while std::mem::take(&mut changed) {
            for i in insts() {
                let op = i.op.inner();
                let mut found = Vec::new();
                if let Op::Load(Load::Use, p) = op
                    && let Base::Local(l) = p.base
                    && p.proj.is_empty()
                    && let Some(all) = out.locals.get(&l)
                {
                    found.extend(all);
                    if !out.left.contains(&l) {
                        out.left.push(l);
                    }
                }
                for v in passed_on(op) {
                    found.extend(out.values.get(&v).into_iter().flatten());
                }
                if found.is_empty() {
                    continue;
                }
                let to = match (op, i.result) {
                    (Op::Store(_, p, _), _) => match p.base {
                        Base::Local(l) => out.locals.entry(l).or_default(),
                        _ => continue,
                    },
                    (_, Some(v)) => out.values.entry(v).or_default(),
                    _ => continue,
                };
                for v in found {
                    if !to.contains(&v) {
                        to.push(v);
                        changed = true;
                    }
                }
            }
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// The closures that `op` uses, itself or in what holds them.
    pub fn used(&self, op: &Op, f: &mut impl FnMut(ValueId)) {
        op.each_use(&mut |v, _| {
            self.values
                .get(&v)
                .into_iter()
                .flatten()
                .for_each(|c| f(*c))
        });
        if !self.locals.is_empty() {
            op.each_place(&mut |p| {
                if let Base::Local(l) = p.base {
                    self.locals
                        .get(&l)
                        .into_iter()
                        .flatten()
                        .for_each(|c| f(*c));
                }
            });
        }
    }

    /// Whether nothing holds the closure `c` after `op`.
    pub fn ends(&self, op: &Op, c: ValueId) -> bool {
        let holds = |all: Option<&Vec<ValueId>>| all.is_some_and(|all| all.contains(&c));
        if let Op::Dead(l) = op {
            return holds(self.locals.get(l)) && !self.left.contains(l);
        }
        let mut used = false;
        op.each_use(&mut |v, _| used |= holds(self.values.get(&v)));
        used && !passed_on(op.inner()).any(|v| holds(self.values.get(&v)))
    }
}

/// The values that are still there after `op`, in its result or in the
/// variable that it stores to.
fn passed_on(op: &Op) -> impl Iterator<Item = ValueId> {
    let (args, value) = match op {
        Op::Store(_, _, v) => (&[][..], Some(*v)),
        Op::MakeClosure(_, args) => (&args[..], None),
        Op::Call(callee, args) => match &**callee {
            Callee::Fn { func, .. }
                if iterator_method(func).is_some_and(|m| ADAPTERS.contains(&&**m)) =>
            {
                (&args[..], None)
            }
            _ => (&[][..], None),
        },
        _ => (&[][..], None),
    };
    let args = args.iter().filter_map(|a| match a {
        Arg::Own(v) | Arg::Lend(v) => Some(*v),
        _ => None,
    });
    args.chain(value)
}
