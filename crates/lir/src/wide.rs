//! Numbers of 128 bits: two halves in memory, the lower one first. The
//! arithmetic is in `std/runtime/wide.tsr`.

use crate::builtin::{operator, to_mem};
use crate::ir::*;
use crate::layout::{Layout, is_wide};
use crate::lower::{Loc, Lower, Stop, func_id};
use crate::numbers::is_signed;
use sir::{BinOp, UnOp, ValueId};
use types::{Scalar, Ty, TyKind, pool};

/// Conversions that no instruction does, and that go through 128 bits.
fn converts_wide(from: Scalar, to: Scalar) -> bool {
    from == Scalar::UInt64 && to.is_float() || from.is_float() && to == Scalar::UInt64
}

impl Lower<'_, '_, '_> {
    /// The scalar type, if it has 128 bits.
    pub(crate) fn wide_ty(&self, ty: Ty) -> Option<Scalar> {
        match pool(self.cx.m.db).kind(ty) {
            TyKind::Scalar(s) if is_wide(s) => Some(s),
            _ => None,
        }
    }

    /// A number of the program in a slot.
    pub(crate) fn wide_at(&mut self, n: i128) -> Addr {
        let (low, high) = (n as u64, (n >> 64) as u64);
        let (low, high) = (self.num(Kind::I64, low), self.num(Kind::I64, high));
        self.halves(low, high)
    }

    pub(crate) fn halves(&mut self, low: Val, high: Val) -> Addr {
        let to = self.slot(&Layout::of(16, 8));
        self.emit(Inst::Store(to, low));
        self.emit(Inst::Store(to.plus(8), high));
        to
    }

    fn half(&mut self, x: Addr, offset: u32) -> Val {
        let v = self.val(Kind::I64);
        self.emit(Inst::Load(v, x.plus(offset)));
        v
    }

    /// The address of a number.
    fn wide(&mut self, x: Loc) -> Result<Val, Stop> {
        match x {
            Loc::Mem(at) => Ok(self.address(at)),
            _ => self.refuse("a number of 128 bits outside of memory"),
        }
    }

    fn flag(&mut self, b: bool) -> Val {
        self.num(Kind::I8, b as u64)
    }

    /// Calls a function of the runtime for the value `r`.
    fn wide_call(
        &mut self,
        sir: &sir::Function,
        name: &'static str,
        args: Vec<Val>,
        r: ValueId,
    ) -> Result<Loc, Stop> {
        let Some(id) = self.cx.p.helpers.get(name).copied() else {
            return self.refuse(format!("the function `{name}` of the runtime"));
        };
        self.call_with(sir, Callee::Func(func_id(id)), args, r)
    }

    pub(crate) fn wide_unary(
        &mut self,
        sir: &sir::Function,
        op: UnOp,
        s: Scalar,
        a: Loc,
        r: ValueId,
    ) -> Result<Loc, Stop> {
        match op {
            UnOp::Neg => {
                let zero = Loc::Mem(self.wide_at(0));
                self.wide_binary(sir, BinOp::Sub, s, zero, a, r)
            }
            UnOp::BitNot => {
                let ones = Loc::Mem(self.wide_at(-1));
                self.wide_bits(Bin::Xor, a, ones)
            }
            UnOp::Not => self.refuse("`!` on a number of 128 bits"),
        }
    }

    /// `&`, `|` and `^`: each half on its own.
    fn wide_bits(&mut self, op: Bin, a: Loc, b: Loc) -> Result<Loc, Stop> {
        let (Loc::Mem(a), Loc::Mem(b)) = (a, b) else {
            return self.refuse("a number of 128 bits outside of memory");
        };
        let [low, high] = [0, 8].map(|offset| {
            let (x, y) = (self.half(a, offset), self.half(b, offset));
            self.bin(op, Kind::I64, x, y)
        });
        Ok(Loc::Mem(self.halves(low, high)))
    }

    pub(crate) fn wide_binary(
        &mut self,
        sir: &sir::Function,
        op: BinOp,
        s: Scalar,
        a: Loc,
        b: Loc,
        r: ValueId,
    ) -> Result<Loc, Stop> {
        match op {
            BinOp::BitAnd => return self.wide_bits(Bin::And, a, b),
            BinOp::BitOr => return self.wide_bits(Bin::Or, a, b),
            BinOp::BitXor => return self.wide_bits(Bin::Xor, a, b),
            BinOp::Shl | BinOp::Shr => {
                let Loc::Val(n) = b else {
                    return self.refuse("the amount of a shift");
                };
                let name = if op == BinOp::Shl {
                    "wide_shl"
                } else {
                    "wide_shr"
                };
                let args = vec![self.wide(a)?, n, self.flag(is_signed(s))];
                return self.wide_call(sir, name, args, r);
            }
            _ => {}
        }
        let (a, b) = (self.wide(a)?, self.wide(b)?);
        let plain = match op {
            BinOp::Eq | BinOp::Ne => {
                let same = self.val(Kind::I8);
                self.helper("wide_same", Some(same), vec![a, b])?;
                return Ok(Loc::Val(self.flipped(same, op == BinOp::Ne)));
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                // `a <= b` is `not (b < a)`.
                let swap = matches!(op, BinOp::Le | BinOp::Gt);
                let (a, b) = if swap { (b, a) } else { (a, b) };
                let less = self.less(s, a, b)?;
                return Ok(Loc::Val(
                    self.flipped(less, matches!(op, BinOp::Le | BinOp::Ge)),
                ));
            }
            BinOp::WrapAdd => "wide_sum",
            BinOp::WrapSub => "wide_difference",
            BinOp::WrapMul => "wide_product",
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => {
                let name = match op {
                    BinOp::Add => "wide_add",
                    BinOp::Sub => "wide_sub",
                    BinOp::Mul => "wide_mul",
                    BinOp::Div => "wide_div",
                    _ => "wide_rem",
                };
                let signed = self.flag(is_signed(s));
                return self.wide_call(sir, name, vec![a, b, signed], r);
            }
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => {
                unreachable!("handled above")
            }
        };
        self.wide_call(sir, plain, vec![a, b], r)
    }

    fn less(&mut self, s: Scalar, a: Val, b: Val) -> Result<Val, Stop> {
        let (less, signed) = (self.val(Kind::I8), self.flag(is_signed(s)));
        self.helper("wide_less", Some(less), vec![a, b, signed])?;
        Ok(less)
    }

    fn flipped(&mut self, x: Val, flip: bool) -> Val {
        if !flip {
            return x;
        }
        let one = self.num(Kind::I8, 1);
        self.bin(Bin::Xor, Kind::I8, x, one)
    }

    /// `T(x)`, between any two number types.
    pub(crate) fn convert_any(
        &mut self,
        sir: &sir::Function,
        from: Scalar,
        to: Scalar,
        a: Loc,
        r: ValueId,
    ) -> Result<Loc, Stop> {
        match a {
            Loc::Val(a) if !is_wide(to) && !converts_wide(from, to) => {
                Ok(Loc::Val(self.convert(from, to, a)?))
            }
            a => self.wide_convert(sir, from, to, a, r),
        }
    }

    /// `number_as`: like `T(x)`, but an integer keeps its lowest bits.
    pub(crate) fn number_as(
        &mut self,
        sir: &sir::Function,
        from: Scalar,
        to: Scalar,
        a: Loc,
        r: ValueId,
    ) -> Result<Loc, Stop> {
        if from == to {
            return Ok(a);
        }
        if from.is_float() || to.is_float() {
            return self.convert_any(sir, from, to, a, r);
        }
        let (low, high) = self.two_halves(from, a)?;
        if is_wide(to) {
            return Ok(Loc::Mem(self.halves(low, high)));
        }
        let k = self.kind(to)?;
        Ok(Loc::Val(self.narrow(k, low)))
    }

    /// The integer `a` in 128 bits.
    fn two_halves(&mut self, s: Scalar, a: Loc) -> Result<(Val, Val), Stop> {
        match a {
            Loc::Mem(at) => Ok((self.half(at, 0), self.half(at, 8))),
            Loc::Val(a) => {
                let k = self.kind(s)?;
                let low = self.widen(s, k, a);
                Ok((low, self.sign_of(s, low)))
            }
            Loc::None => self.refuse("a conversion of a value without bytes"),
        }
    }

    /// The upper half of an integer of type `s` whose lower half is `low`.
    fn sign_of(&mut self, s: Scalar, low: Val) -> Val {
        match is_signed(s) {
            true => {
                let n = self.num(Kind::I64, 63);
                self.bin(Bin::ShrS, Kind::I64, low, n)
            }
            false => self.num(Kind::I64, 0),
        }
    }

    /// `number_fits`: whether `T(x)` doesn't panic.
    pub(crate) fn number_fits(&mut self, from: Scalar, to: Scalar, a: Loc) -> Result<Val, Stop> {
        if from == to || to.is_float() {
            return Ok(self.flag(true));
        }
        if let Loc::Val(a) = a
            && from.is_float()
        {
            let x = self.as_f64(from, a)?;
            // The integer part counts, so everything above `low - 1` fits.
            // For large types, that isn't a float of its own.
            let bits = to.size() * 8;
            let (low, or_equal) = match is_signed(to) {
                false => (-1.0, false),
                true if bits < 64 => (-2f64.powi(bits as i32 - 1) - 1.0, false),
                true => (-2f64.powi(bits as i32 - 1), true),
            };
            let high = 2f64.powi(bits as i32 - i32::from(is_signed(to)));
            let (low, high) = (low.to_bits(), high.to_bits());
            let (low, high) = (self.num(Kind::F64, low), self.num(Kind::F64, high));
            let above = self.cmp(if or_equal { Cmp::Ge } else { Cmp::Gt }, true, x, low);
            let below = self.cmp(Cmp::Lt, true, x, high);
            // Both are false for `NaN`.
            return Ok(self.bin(Bin::And, Kind::I8, above, below));
        }
        let (low, high) = self.two_halves(from, a)?;
        let zero = self.num(Kind::I64, 0);
        if is_wide(to) {
            // Only a number with the other kind of sign can be outside.
            return Ok(
                match is_signed(from) == is_signed(to) || !is_signed(from) && !is_wide(from) {
                    true => self.flag(true),
                    false => self.cmp(Cmp::Ge, true, high, zero),
                },
            );
        }
        // It fits when widening its lowest bits gives the same number.
        let k = self.kind(to)?;
        let part = self.narrow(k, low);
        let again = self.widen(to, k, part);
        let same_low = self.cmp(Cmp::Eq, false, again, low);
        let sign = self.sign_of(to, again);
        let same_high = self.cmp(Cmp::Eq, false, sign, high);
        let same = self.bin(Bin::And, Kind::I8, same_low, same_high);
        Ok(same)
    }

    /// `Int128(x)`, and the conversions from one.
    pub(crate) fn wide_convert(
        &mut self,
        sir: &sir::Function,
        from: Scalar,
        to: Scalar,
        a: Loc,
        r: ValueId,
    ) -> Result<Loc, Stop> {
        if from == to {
            return Ok(a);
        }
        let a = match a {
            Loc::Val(a) if from.is_float() => {
                let single = self.flag(from != Scalar::Float64);
                let x = self.as_f64(from, a)?;
                let name = self.text_at(to.name());
                let args = vec![x, single, self.address(name)];
                if is_wide(to) {
                    return self.wide_call(sir, "float_to_wide", args, r);
                }
                let out = self.slot(&Layout::of(16, 8));
                let mut all = vec![self.address(out)];
                all.extend(args);
                self.helper("float_to_wide", None, all)?;
                return Ok(Loc::Val(self.half(out, 0)));
            }
            Loc::Val(a) => {
                let k = self.kind(from)?;
                let signed = is_signed(from) && from != Scalar::Bool;
                let zero = self.num(Kind::I64, 0);
                if signed && to == Scalar::UInt128 {
                    let x = self.widen(from, k, a);
                    let wrong = self.cmp(Cmp::Lt, true, x, zero);
                    let after = format!(" doesn't fit `{}`", to.name());
                    self.exit_with(wrong, "", from, a, &after);
                }
                let low = match (signed, k) {
                    (_, Kind::I64) => a,
                    (true, _) => self.conv(Conv::ExtendS, Kind::I64, a),
                    (false, _) => self.conv(Conv::ExtendU, Kind::I64, a),
                };
                let high = match signed {
                    true => {
                        let n = self.num(Kind::I64, 63);
                        self.bin(Bin::ShrS, Kind::I64, low, n)
                    }
                    false => zero,
                };
                self.halves(low, high)
            }
            Loc::Mem(at) => at,
            Loc::None => return self.refuse("a conversion of a value without bytes"),
        };
        if is_wide(to) && !is_wide(from) {
            return Ok(Loc::Mem(a));
        }
        let (x, signed) = (self.address(a), self.flag(is_signed(from)));
        if to.is_float() {
            let v = self.val(Kind::F64);
            self.helper("wide_to_float", Some(v), vec![x, signed])?;
            return Ok(Loc::Val(self.round_f64(to, v)?));
        }
        let name = self.text_at(to.name());
        if is_wide(to) {
            let args = vec![x, signed, self.address(name)];
            return self.wide_call(sir, "wide_flip", args, r);
        }
        let (lo, hi) = comptime::builtin::num::limits(to);
        let v = self.val(Kind::I64);
        let args = vec![
            x,
            signed,
            self.num(Kind::I64, lo as u64),
            self.num(Kind::I64, hi as u64),
            self.address(name),
        ];
        self.helper("narrow_wide", Some(v), args)?;
        let k = self.kind(to)?;
        Ok(Loc::Val(self.narrow(k, v)))
    }

    /// Goes to `yes` if the number is `n`.
    pub(crate) fn choose_wide(&mut self, x: Loc, n: i128, yes: BlockId) -> Result<(), Stop> {
        let Loc::Mem(at) = x else {
            return self.refuse("a number of 128 bits outside of memory");
        };
        let mut same = self.num(Kind::I8, 1);
        for (offset, n) in [(0, n as u64), (8, (n >> 64) as u64)] {
            let (half, n) = (self.half(at, offset), self.num(Kind::I64, n));
            let is = self.cmp(Cmp::Eq, false, half, n);
            same = self.bin(Bin::And, Kind::I8, same, is);
        }
        self.choose(Kind::I8, same, 1, yes);
        Ok(())
    }

    /// The methods without a body in the standard library.
    pub(crate) fn wide_method(
        &mut self,
        sir: &sir::Function,
        name: &str,
        s: Scalar,
        given: &[Loc],
        r: ValueId,
    ) -> Result<Option<Loc>, Stop> {
        if let (Some(op), [a, b]) = (operator(name), given) {
            return self.wide_binary(sir, op, s, *a, *b, r).map(Some);
        }
        Ok(Some(match (name, given) {
            ("Copy.copy", [a]) => {
                let ty = sir.values[r].ty;
                self.load(ty, to_mem(*a))?
            }
            ("Neg.neg", [a]) => self.wide_unary(sir, UnOp::Neg, s, *a, r)?,
            ("Default.default", []) => Loc::Mem(self.wide_at(0)),
            ("Ord.cmp", [a, b]) => {
                let (a, b) = (self.wide(*a)?, self.wide(*b)?);
                // 0 for `Less`, 1 for `Equal`, 2 for `Greater`.
                let (less, more) = (self.less(s, a, b)?, self.less(s, b, a)?);
                let one = self.num(Kind::I8, 1);
                let up = self.bin(Bin::Add, Kind::I8, one, more);
                let tag = self.bin(Bin::Sub, Kind::I8, up, less);
                let to = self.place_for(sir, r)?;
                self.store(sir.values[r].ty, to_mem(to), Loc::Val(tag))?;
                to
            }
            ("Hash.hash", [Loc::Mem(x), Loc::Mem(hasher)]) => {
                let (low, high) = (self.half(*x, 0), self.half(*x, 8));
                let hasher = self.address(*hasher);
                self.helper("feed_number", None, vec![hasher, low, high])?;
                Loc::None
            }
            (_, [a]) if matches!(name.split_once('.'), Some((_, "show" | "debug"))) => {
                let args = vec![self.wide(*a)?, self.flag(is_signed(s))];
                self.wide_call(sir, "show_wide", args, r)?
            }
            _ => return Ok(None),
        }))
    }

    /// The other built-in functions that a number of 128 bits is given to.
    pub(crate) fn wide_function(
        &mut self,
        sir: &sir::Function,
        name: &str,
        s: Scalar,
        given: &[Loc],
        r: ValueId,
    ) -> Result<Option<Loc>, Stop> {
        Ok(Some(match (name, given) {
            ("scalar_less", [a, b]) => {
                let (a, b) = (self.wide(*a)?, self.wide(*b)?);
                Loc::Val(self.less(s, a, b)?)
            }
            ("scalar_next", [x, Loc::Val(up)]) => {
                let x = self.wide(*x)?;
                self.wide_call(sir, "wide_next", vec![x, *up], r)?
            }
            ("format_text", [x, Loc::Mem(shown), Loc::Mem(spec)]) => {
                let args = vec![self.wide(*x)?, self.address(*shown), self.address(*spec)];
                self.wide_call(sir, "format_wide", args, r)?
            }
            _ => return Ok(None),
        }))
    }
}
