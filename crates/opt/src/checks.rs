//! Checks whose answer is known.
//!
//! A division asks first whether the divisor is 0, and whether the result fits.
//! When the divisor is a constant, both questions have an answer.

use crate::retain;
use base::idx::Idx;
use lir::{Bin, Cmp, Func, Inst, Kind, Val};

/// The number that the bits of `n` stand for in a value of this kind.
fn number(k: Kind, signed: bool, n: u64) -> i128 {
    let unused = 64 - 8 * k.size();
    match signed {
        true => ((n << unused) as i64 >> unused) as i128,
        false => (n << unused >> unused) as i128,
    }
}

/// Removes them. Whether it removed one.
pub(crate) fn known(f: &mut Func) -> bool {
    let mut consts: Vec<Option<u64>> = vec![None; f.vals.len()];
    let mut removed = false;
    let vals = &f.vals;
    for b in f.blocks.iter_mut() {
        let mut gone = false;
        for i in &mut b.insts {
            let of = |v: &Val| consts[v.index()].filter(|_| !vals[*v].is_float());
            let answer = match &*i {
                Inst::Const(v, n) => {
                    consts[v.index()] = Some(*n);
                    continue;
                }
                Inst::Cmp {
                    op,
                    signed,
                    to,
                    a,
                    b,
                } => match (of(a), of(b)) {
                    (Some(x), Some(y)) => {
                        let (x, y) = (number(vals[*a], *signed, x), number(vals[*b], *signed, y));
                        let holds = match op {
                            Cmp::Eq => x == y,
                            Cmp::Ne => x != y,
                            Cmp::Lt => x < y,
                            Cmp::Le => x <= y,
                            Cmp::Gt => x > y,
                            Cmp::Ge => x >= y,
                        };
                        Some((*to, holds as u64))
                    }
                    _ => None,
                },
                // Both checks of a division with a sign.
                Inst::Bin(Bin::And, to, a, b) if of(a) == Some(0) || of(b) == Some(0) => {
                    Some((*to, 0))
                }
                Inst::Exit(v, _) => {
                    gone |= of(v) == Some(0);
                    None
                }
                _ => None,
            };
            if let Some((to, n)) = answer {
                consts[to.index()] = Some(n);
                *i = Inst::Const(to, n);
            }
        }
        if gone {
            retain(
                b,
                |_, i| !matches!(i, Inst::Exit(v, _) if consts[v.index()] == Some(0)),
            );
            removed = true;
        }
    }
    removed
}
