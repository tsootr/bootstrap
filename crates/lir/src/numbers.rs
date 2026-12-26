//! Operators and conversions, with the panics that the language asks for.
//! They do what `comptime::builtin::num` does.

use crate::builtin::small_float;
use crate::ir::*;
use crate::layout::kind;
use crate::lower::{Lower, Stop};
use sir::{BinOp, UnOp};
use types::Scalar;

/// The smallest and largest value of a whole number type of 64 bits or
/// less.
fn limits(s: Scalar) -> (i128, i128) {
    comptime::builtin::num::limits(s)
}

pub(crate) fn is_signed(s: Scalar) -> bool {
    limits(s).0 < 0
}

fn overflow(op: &str, s: Scalar) -> String {
    format!("overflow: the result of `{op}` doesn't fit `{}`", s.name())
}

impl Lower<'_, '_, '_> {
    fn kind_of(&self, s: Scalar) -> Result<Kind, Stop> {
        match kind(s) {
            Some(k) => Ok(k),
            None => self.refuse(format!("the type `{}`", s.name())),
        }
    }

    fn exit(&mut self, wrong: Val, message: String) {
        let to = self.trap(message);
        self.emit(Inst::Exit(wrong, to));
    }

    /// Panics with a message around the number `n`, of the type `s`.
    pub(crate) fn exit_with(&mut self, wrong: Val, before: &str, s: Scalar, n: Val, after: &str) {
        let to = self.trap_with(before, s, n, after);
        self.emit(Inst::Exit(wrong, to));
    }

    /// Goes to a call of a function that panics if `wrong` is 1.
    fn exit_call(
        &mut self,
        wrong: Val,
        name: &'static str,
        args: impl FnOnce(&mut Self) -> Vec<Val>,
    ) -> Result<(), Stop> {
        let at = self.pad();
        let back = std::mem::replace(&mut self.cur, at);
        let args = args(self);
        self.helper(name, None, args)?;
        self.end(Term::Unreachable);
        self.cur = back;
        self.emit(Inst::Exit(wrong, at));
        Ok(())
    }

    fn checked(&mut self, op: Checked, sign: &str, s: Scalar, a: Val, b: Val) -> Result<Val, Stop> {
        let to = self.kind_of(s)?;
        let to = self.val(to);
        let fail = self.trap(overflow(sign, s));
        self.emit(Inst::Checked {
            op,
            signed: is_signed(s),
            to,
            a,
            b,
            fail,
        });
        Ok(to)
    }

    pub fn unary(&mut self, op: UnOp, s: Scalar, a: Val) -> Result<Val, Stop> {
        let k = self.kind_of(s)?;
        if op == UnOp::Neg && small_float(s).is_some() {
            let sign = self.num(k, 1 << (k.size() * 8 - 1));
            return Ok(self.bin(Bin::Xor, k, a, sign));
        }
        Ok(match op {
            UnOp::Not => {
                let one = self.num(k, 1);
                self.bin(Bin::Xor, k, a, one)
            }
            UnOp::BitNot => {
                let all = self.num(k, u64::MAX);
                self.bin(Bin::Xor, k, a, all)
            }
            UnOp::Neg if k.is_float() => {
                // `-0.0 - a` keeps the sign of a zero.
                let zero = match k {
                    Kind::F32 => (-0f32).to_bits() as u64,
                    _ => (-0f64).to_bits(),
                };
                let zero = self.num(k, zero);
                self.bin(Bin::Sub, k, zero, a)
            }
            UnOp::Neg => {
                let zero = self.num(k, 0);
                self.checked(Checked::Sub, "-", s, zero, a)?
            }
        })
    }

    pub fn binary(&mut self, op: BinOp, s: Scalar, a: Val, b: Val) -> Result<Val, Stop> {
        if small_float(s).is_some() {
            let (a, b) = (self.as_f64(s, a)?, self.as_f64(s, b)?);
            let v = self.binary(op, Scalar::Float64, a, b)?;
            return match op.compares() {
                true => Ok(v),
                false => self.round_f64(s, v),
            };
        }
        let k = self.kind_of(s)?;
        let signed = is_signed(s) && s != Scalar::Bool;
        let compare = match op {
            BinOp::Eq => Some(Cmp::Eq),
            BinOp::Ne => Some(Cmp::Ne),
            BinOp::Lt => Some(Cmp::Lt),
            BinOp::Le => Some(Cmp::Le),
            BinOp::Gt => Some(Cmp::Gt),
            BinOp::Ge => Some(Cmp::Ge),
            _ => None,
        };
        if let Some(c) = compare {
            return Ok(self.cmp(c, signed, a, b));
        }
        if k.is_float() {
            let op = match op {
                BinOp::Add => Bin::Add,
                BinOp::Sub => Bin::Sub,
                BinOp::Mul => Bin::Mul,
                BinOp::Div => Bin::DivF,
                _ => {
                    // The result of two `Float32` fits a `Float32`.
                    let (a, b) = (self.as_f64(s, a)?, self.as_f64(s, b)?);
                    let v = self.val(Kind::F64);
                    self.helper("float_rest", Some(v), vec![a, b])?;
                    return self.round_f64(s, v);
                }
            };
            return Ok(self.bin(op, k, a, b));
        }
        let plain = match op {
            BinOp::Add => return self.checked(Checked::Add, "+", s, a, b),
            BinOp::Sub => return self.checked(Checked::Sub, "-", s, a, b),
            BinOp::Mul => return self.checked(Checked::Mul, "*", s, a, b),
            BinOp::WrapAdd => Bin::Add,
            BinOp::WrapSub => Bin::Sub,
            BinOp::WrapMul => Bin::Mul,
            BinOp::BitAnd => Bin::And,
            BinOp::BitOr => Bin::Or,
            BinOp::BitXor => Bin::Xor,
            BinOp::Shl | BinOp::Shr => return self.shift(op == BinOp::Shl, s, a, b),
            _ => return self.division(op, s, k, a, b),
        };
        Ok(self.bin(plain, k, a, b))
    }

    /// A shift by the `Int` `n`.
    fn shift(&mut self, left: bool, s: Scalar, a: Val, n: Val) -> Result<Val, Stop> {
        let k = self.kind_of(s)?;
        // An amount below 0 is a large number without its sign.
        let bits = self.num(Kind::I64, k.size() as u64 * 8);
        let wrong = self.cmp(Cmp::Ge, false, n, bits);
        let after = format!(" bits of an `{}`", s.name());
        self.exit_with(wrong, "a shift by ", Scalar::Int64, n, &after);
        let n = self.narrow(k, n);
        let op = match (left, is_signed(s)) {
            (true, _) => Bin::Shl,
            (_, true) => Bin::ShrS,
            (_, false) => Bin::ShrU,
        };
        Ok(self.bin(op, k, a, n))
    }

    fn division(&mut self, op: BinOp, s: Scalar, k: Kind, a: Val, b: Val) -> Result<Val, Stop> {
        let zero = self.num(k, 0);
        let wrong = self.cmp(Cmp::Eq, false, b, zero);
        self.exit(wrong, "division by zero".into());
        let signed = is_signed(s);
        if signed {
            // The smallest number divided by -1 doesn't fit.
            let (least, minus) = (self.num(k, limits(s).0 as u64), self.num(k, u64::MAX));
            let x = self.cmp(Cmp::Eq, false, a, least);
            let y = self.cmp(Cmp::Eq, false, b, minus);
            let wrong = self.bin(Bin::And, Kind::I8, x, y);
            let sign = if op == BinOp::Div { "/" } else { "%" };
            self.exit(wrong, overflow(sign, s));
        }
        let op = match (op, signed) {
            (BinOp::Div, true) => Bin::DivS,
            (BinOp::Div, false) => Bin::DivU,
            (_, true) => Bin::RemS,
            (_, false) => Bin::RemU,
        };
        Ok(self.bin(op, k, a, b))
    }

    /// `Int32(x)`.
    pub fn convert(&mut self, from: Scalar, to: Scalar, a: Val) -> Result<Val, Stop> {
        let (kf, kt) = (self.kind_of(from)?, self.kind_of(to)?);
        let after = format!(" doesn't fit `{}`", to.name());
        match (from.is_float(), to.is_float()) {
            (true, true) if from == to => Ok(a),
            (true, true) => {
                let x = self.as_f64(from, a)?;
                self.round_f64(to, x)
            }
            (false, true) => {
                let wide = self.widen(from, kf, a);
                // Through a `Float`, as the interpreter rounds.
                let x = self.conv(Conv::IntToFloat, Kind::F64, wide);
                self.round_f64(to, x)
            }
            (true, false) => {
                let x = self.as_f64(from, a)?;
                let (lo, hi) = limits(to);
                // `hi + 1` is exact as a float, and `lo - 1` is for the
                // types smaller than 64 bits.
                let wide = kt == Kind::I64;
                let low = if wide { lo as f64 } else { (lo - 1) as f64 };
                let low = self.num(Kind::F64, low.to_bits());
                let high = self.num(Kind::F64, ((hi + 1) as f64).to_bits());
                let above = self.cmp(if wide { Cmp::Ge } else { Cmp::Gt }, true, x, low);
                let below = self.cmp(Cmp::Lt, true, x, high);
                // Both are false for NaN.
                let fits = self.bin(Bin::And, Kind::I8, above, below);
                let one = self.num(Kind::I8, 1);
                let wrong = self.bin(Bin::Xor, Kind::I8, fits, one);
                let single = self.num(Kind::I8, (from != Scalar::Float64) as u64);
                self.exit_call(wrong, "bad_float", |l| {
                    let after = l.text_at(&after);
                    vec![x, single, l.address(after)]
                })?;
                let n = self.conv(Conv::FloatToInt, Kind::I64, x);
                Ok(self.narrow(kt, n))
            }
            (false, false) => {
                if from == Scalar::Bool {
                    return Ok(match kt {
                        Kind::I8 => a,
                        _ => self.conv(Conv::ExtendU, kt, a),
                    });
                }
                let wide = self.widen(from, kf, a);
                let (f, t) = (limits(from), limits(to));
                if f.0 < t.0 {
                    let low = self.num(Kind::I64, t.0 as u64);
                    let wrong = self.cmp(Cmp::Lt, true, wide, low);
                    self.exit_with(wrong, "", from, a, &after);
                }
                if f.1 > t.1 {
                    let high = self.num(Kind::I64, t.1 as u64);
                    let wrong = self.cmp(Cmp::Gt, is_signed(from), wide, high);
                    self.exit_with(wrong, "", from, a, &after);
                }
                Ok(self.narrow(kt, wide))
            }
        }
    }

    pub(crate) fn widen(&mut self, s: Scalar, k: Kind, a: Val) -> Val {
        let op = match is_signed(s) {
            true => Conv::ExtendS,
            false => Conv::ExtendU,
        };
        match k {
            Kind::I64 => a,
            _ => self.conv(op, Kind::I64, a),
        }
    }

    pub(crate) fn narrow(&mut self, k: Kind, a: Val) -> Val {
        match k {
            Kind::I64 => a,
            _ => self.conv(Conv::Truncate, k, a),
        }
    }
}
