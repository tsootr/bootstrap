//! The capabilities that a closure or a task requires: it keeps their
//! implementations, and no others (`https://github.com/tsootr/reference/blob/main/capabilities.md`).

use crate::declare::{declare, kept_caps};
use crate::ir::{Callee, Function, Op, ValueId};
use base::idx::Idx;
use base::source::Span;
use db::Db;
use types::ItemRef;

/// The capabilities that the code of `f` needs from where it is created, in
/// the order of the code: those of its calls, of the values it makes and of
/// the closures in it, without those that a `using` in `f` provides.
pub(crate) fn required(db: &Db, f: &Function) -> Vec<ItemRef> {
    required_at(db, f).into_iter().map(|r| r.0).collect()
}

/// The same, with the first place that needs each one.
pub fn required_at(db: &Db, f: &Function) -> Vec<(ItemRef, Span)> {
    let mut out: Vec<(ItemRef, Span)> = Vec::new();
    let Some(first) = f.blocks.indices().next() else {
        return out;
    };
    let mut seen = vec![false; f.blocks.len()];
    seen[first.index()] = true;
    let mut work = vec![(first, Vec::<(ValueId, ItemRef)>::new())];
    while let Some((id, mut open)) = work.pop() {
        let block = &f.blocks[id];
        for i in &block.insts {
            let needs: Vec<ItemRef> = match i.op.inner() {
                Op::Call(callee, _) | Op::Project { callee, .. } => match &**callee {
                    Callee::Fn { func, .. } => declare(db, func).map_or(Vec::new(), |f| f.caps),
                    Callee::Cap { cap, .. } => vec![cap.clone()],
                    Callee::Value(_) | Callee::Place(_) => Vec::new(),
                },
                Op::Make(_) | Op::MakeVariant(..) => match i.result {
                    Some(v) => kept_caps(db, f.values[v].ty).to_vec(),
                    None => Vec::new(),
                },
                Op::MakeClosure(n, _) | Op::Spawn { body: n, .. } => {
                    f.closures[*n as usize].caps.clone()
                }
                _ => Vec::new(),
            };
            for c in needs {
                if out.iter().all(|o| o.0 != c) && open.iter().all(|o| o.1 != c) {
                    out.push((c, i.span));
                }
            }
            match (i.op.inner(), i.result) {
                (Op::Provide { cap, .. }, Some(v)) => open.push((v, (**cap).clone())),
                (Op::EndAccess(v), _) => open.retain(|o| o.0 != *v),
                _ => {}
            }
            if let Some(c) = i.cleanup
                && !std::mem::replace(&mut seen[c.index()], true)
            {
                work.push((c, open.clone()));
            }
        }
        if let Some(t) = &block.term {
            t.each_target(&mut |to, _| {
                if !std::mem::replace(&mut seen[to.index()], true) {
                    work.push((to, open.clone()));
                }
            });
        }
    }
    out
}
