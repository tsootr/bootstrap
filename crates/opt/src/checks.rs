//! Checks whose answer is known.
//!
//! A division asks first whether the divisor is 0, and whether the result fits.
//! When the divisor is a constant, both questions have an answer.

use crate::retain;
use base::idx::{Idx, IndexVec};
use lir::{Bin, Cmp, Conv, Func, Inst, Kind, Val};

/// The number that the bits of `n` stand for in a value of this kind.
pub(crate) fn number(k: Kind, signed: bool, n: u64) -> i128 {
    let unused = 64 - 8 * k.size();
    match signed {
        true => ((n << unused) as i64 >> unused) as i128,
        false => (n << unused >> unused) as i128,
    }
}

/// The result of an instruction whose operands are known. `of` gives the number
/// of a value.
pub(crate) fn answer(
    i: &Inst,
    vals: &IndexVec<Val, Kind>,
    of: impl Fn(Val) -> Option<u64>,
) -> Option<(Val, u64)> {
    match i {
        Inst::Cmp {
            op,
            signed,
            to,
            a,
            b,
        } if !vals[*a].is_float() => {
            let (x, y) = (of(*a)?, of(*b)?);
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
        // One side is enough.
        Inst::Bin(Bin::And, to, a, b) if of(*a) == Some(0) || of(*b) == Some(0) => Some((*to, 0)),
        Inst::Bin(op @ (Bin::And | Bin::Or | Bin::Xor), to, a, b) => {
            let (x, y) = (of(*a)?, of(*b)?);
            let n = match op {
                Bin::And => x & y,
                Bin::Or => x | y,
                _ => x ^ y,
            };
            Some((*to, n))
        }
        // The number of bits of a shift is an `Int` at first.
        Inst::Conv(op @ (Conv::ExtendS | Conv::ExtendU | Conv::Truncate), to, v) => {
            let n = number(vals[*v], *op == Conv::ExtendS, of(*v)?) as u64;
            Some((*to, number(vals[*to], false, n) as u64))
        }
        _ => None,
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
            match &*i {
                Inst::Const(v, n) => consts[v.index()] = Some(*n),
                Inst::Exit(v, _) => gone |= consts[v.index()] == Some(0),
                other => {
                    if let Some((to, n)) = answer(other, vals, |v| consts[v.index()]) {
                        consts[to.index()] = Some(n);
                        *i = Inst::Const(to, n);
                    }
                }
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
