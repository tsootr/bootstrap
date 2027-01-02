//! The checker: what it reports is a mistake in the compiler.

use crate::ir::*;
use base::idx::Idx;

/// The mistakes of a program.
pub fn verify(p: &Program) -> Vec<String> {
    let mut out = Vec::new();
    for f in p.funcs.iter().filter(|f| !f.blocks.is_empty()) {
        let mut v = Verifier {
            p,
            f,
            at: String::new(),
            errors: Vec::new(),
        };
        v.kinds();
        v.defined();
        out.extend(v.errors);
    }
    out
}

struct Verifier<'a> {
    p: &'a Program,
    f: &'a Func,
    at: String,
    errors: Vec<String>,
}

impl Verifier<'_> {
    fn check(&mut self, ok: bool, what: &str) {
        if !ok {
            let (f, at) = (&self.f.name, &self.at);
            self.errors.push(format!("{f}, {at}: {what}"));
        }
    }

    fn kinds(&mut self) {
        let f = self.f;
        let k = |v: Val| f.vals[v];
        for (id, b) in f.blocks.iter_enumerated() {
            for (n, i) in b.insts.iter().enumerate() {
                self.at = format!("b{}[{n}]", id.index());
                let ok = match i {
                    Inst::Const(..)
                    | Inst::Load(..)
                    | Inst::LoadNow(..)
                    | Inst::Store(..)
                    | Inst::Copy(..)
                    | Inst::CompareWide(..)
                    | Inst::Fence => true,
                    Inst::Swap(r, _, x) | Inst::Fetch(r, _, x) => {
                        k(*r) == k(*x) && !k(*r).is_float()
                    }
                    Inst::Compare {
                        to, expected, new, ..
                    } => k(*to) == k(*expected) && k(*to) == k(*new) && !k(*to).is_float(),
                    Inst::AddrOf(r, _)
                    | Inst::Symbol(r, _)
                    | Inst::Frame(r)
                    | Inst::Local(r, _) => k(*r) == Kind::I64,
                    Inst::Move(a, b, c) => [a, b, c].into_iter().all(|v| k(*v) == Kind::I64),
                    Inst::Bin(op, r, a, b) => {
                        let float = match op {
                            Bin::Add | Bin::Sub | Bin::Mul => k(*a).is_float(),
                            Bin::DivF => true,
                            _ => false,
                        };
                        k(*a) == k(*b) && k(*r) == k(*a) && k(*a).is_float() == float
                    }
                    Inst::Checked { to, a, b, .. } => {
                        k(*a) == k(*b) && k(*to) == k(*a) && !k(*a).is_float()
                    }
                    Inst::Cmp { to, a, b, .. } => k(*a) == k(*b) && k(*to) == Kind::I8,
                    Inst::Conv(op, r, a) => {
                        let (to, from) = (k(*r), k(*a));
                        let ints = !to.is_float() && !from.is_float();
                        match op {
                            Conv::ExtendS | Conv::ExtendU => ints && to.size() > from.size(),
                            Conv::Truncate => ints && to.size() < from.size(),
                            Conv::IntToFloat => from == Kind::I64 && to.is_float(),
                            Conv::FloatToInt => to == Kind::I64 && from.is_float(),
                            Conv::Float => to.is_float() && from.is_float() && to != from,
                            Conv::Root => to.is_float() && from == to,
                        }
                    }
                    Inst::Exit(v, _) => k(*v) == Kind::I8,
                    Inst::Call(c) => match &c.callee {
                        Callee::Func(id) => {
                            let to = &self.p.funcs[*id];
                            let params = to.params.iter().map(|p| to.vals[*p]);
                            to.result == c.result.map(k) && params.eq(c.args.iter().map(|a| k(*a)))
                        }
                        Callee::Addr(v) => k(*v) == Kind::I64,
                    },
                    Inst::Special(what, r, args) => {
                        r.is_some() == what.has_result()
                            && args.len() == what.args()
                            && !r.iter().chain(args).any(|v| k(*v).is_float())
                    }
                    Inst::Vector(_, r, args) => {
                        let to = k(*r) == Kind::V128 || k(*r) == Kind::I64 && args.len() == 1;
                        to && matches!(args.len(), 1 | 2)
                            && args.iter().all(|a| k(*a) == Kind::V128)
                    }
                    Inst::ToVector(r, x) => k(*r) == Kind::V128 && k(*x) == Kind::I64,
                    Inst::Syscall(r, _, args) => {
                        k(*r) == Kind::I64
                            && args.len() <= 6
                            && args.iter().all(|a| k(*a) == Kind::I64)
                    }
                };
                self.check(ok, "the kinds don't fit");
                if let Some(to) = i.exit() {
                    self.check(
                        f.blocks[to].params.is_empty(),
                        "an exit to a block with parameters",
                    );
                }
            }
            self.at = format!("the end of b{}", id.index());
            let given = |b: &BlockId| f.blocks[*b].params.iter().map(|p| k(*p));
            let ok = match &b.term {
                Some(Term::Goto(b, args)) => given(b).eq(args.iter().map(|a| k(*a))),
                Some(Term::Branch(v, a, b)) => {
                    k(*v) == Kind::I8 && given(a).len() + given(b).len() == 0
                }
                Some(Term::Return(v)) => v.map(k) == f.result,
                Some(Term::Land(a, b)) => k(*a) == Kind::I64 && k(*b) == Kind::I64,
                Some(Term::Unreachable) => true,
                None => false,
            };
            self.check(ok, "the end doesn't fit");
        }
    }

    /// Every value is defined once, and before its uses on every path.
    fn defined(&mut self) {
        let f = self.f;
        let n = f.blocks.len();
        // What is defined at the start of each block; `None` before the
        // first way to it is known.
        let mut start: Vec<Option<Vec<bool>>> = vec![None; n];
        let mut first = vec![false; f.vals.len()];
        f.params.iter().for_each(|p| first[p.index()] = true);
        start[0] = Some(first);
        let mut work = vec![0usize];
        while let Some(b) = work.pop() {
            let Some(mut now) = start[b].clone() else {
                continue;
            };
            let mut meet = |to: BlockId, now: &[bool]| {
                let old = &mut start[to.index()];
                let new: Vec<bool> = match old {
                    Some(o) => o.iter().zip(now).map(|(a, b)| *a && *b).collect(),
                    None => now.to_vec(),
                };
                if old.as_ref() != Some(&new) {
                    *old = Some(new);
                    work.push(to.index());
                }
            };
            let block = &f.blocks[BlockId::from_usize(b)];
            block.params.iter().for_each(|p| now[p.index()] = true);
            for i in &block.insts {
                if let Some(to) = i.exit() {
                    meet(to, &now);
                }
                if let Some(r) = i.result() {
                    now[r.index()] = true;
                }
            }
            if let Some(t) = &block.term {
                t.each_target(&mut |to| meet(to, &now));
            }
        }
        let mut seen = vec![false; f.vals.len()];
        for (id, block) in f.blocks.iter_enumerated() {
            let Some(mut now) = start[id.index()].clone() else {
                continue;
            };
            block.params.iter().for_each(|p| now[p.index()] = true);
            for (n, i) in block.insts.iter().enumerate() {
                self.at = format!("b{}[{n}]", id.index());
                let mut ok = true;
                i.each_use(&mut |v| ok &= now[v.index()]);
                self.check(ok, "a value is used before it is defined");
                if let Some(r) = i.result() {
                    self.check(!seen[r.index()], "a value is defined twice");
                    seen[r.index()] = true;
                    now[r.index()] = true;
                }
            }
            self.at = format!("the end of b{}", id.index());
            let mut ok = true;
            if let Some(t) = &block.term {
                t.each_use(&mut |v| ok &= now[v.index()]);
            }
            self.check(ok, "a value is used before it is defined");
        }
    }
}
