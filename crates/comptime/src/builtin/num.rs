//! Numbers: the operators, conversions and methods.

use super::{Native, Run};
use crate::run::{Fault, Stop, panic};
use crate::value::Value;
use db::Db;
use sir::{BinOp, UnOp};
use types::{Scalar, TyKind, pool};

fn internal<T>(what: String) -> Result<T, Stop> {
    Err(Stop::Fault(Fault::Internal(what)))
}

/// The smallest and largest value of an integer type; `UInt128` has its
/// own arithmetic.
pub fn limits(s: Scalar) -> (i128, i128) {
    let bits = s.size() * 8;
    match s {
        Scalar::UInt128 => (0, i128::MAX),
        Scalar::UInt8 | Scalar::UInt16 | Scalar::UInt32 | Scalar::UInt64 => (0, (1 << bits) - 1),
        Scalar::Int128 => (i128::MIN, i128::MAX),
        Scalar::Char => (0, char::MAX as i128),
        _ => (-(1 << (bits - 1)), (1 << (bits - 1)) - 1),
    }
}

pub fn fits(x: i128, s: Scalar) -> bool {
    let (lo, hi) = limits(s);
    (lo..=hi).contains(&x)
}

/// The low bits of `x`, as a value of type `s`.
pub fn wrap(x: i128, s: Scalar) -> i128 {
    let bits = s.size() * 8;
    if bits == 128 {
        return x;
    }
    let low = x & ((1 << bits) - 1);
    match limits(s).0 {
        0 => low,
        _ if low >> (bits - 1) & 1 == 1 => low - (1 << bits),
        _ => low,
    }
}

/// The nearest value of a float type.
pub fn round_to(x: f64, s: Scalar) -> f64 {
    match s {
        Scalar::Float32 => x as f32 as f64,
        Scalar::Float16 => to_format(x, 10, -14, 65504.0, true),
        Scalar::BFloat16 => to_format(x, 7, -126, f32::MAX as f64, true),
        Scalar::F8E4M3 => to_format(x, 3, -6, 448.0, false),
        Scalar::F8E5M2 => to_format(x, 2, -14, 57344.0, true),
        _ => x,
    }
}

/// Rounds to `mant` bits after the point, ties to even. `low` is the
/// smallest exponent, below which precision is lost.
fn to_format(x: f64, mant: i32, low: i32, max: f64, infinite: bool) -> f64 {
    if x.is_infinite() && !infinite {
        return f64::NAN;
    }
    if x == 0.0 || !x.is_finite() {
        return x;
    }
    let e = (x.abs().log2().floor() as i32).max(low);
    let unit = 2f64.powi(e - mant);
    let r = (x / unit).round_ties_even() * unit;
    let max = match mant {
        7 => (2.0 - 2f64.powi(-7)) * 2f64.powi(127),
        _ => max,
    };
    match (r.abs() > max, infinite) {
        (true, true) => f64::INFINITY.copysign(x),
        (true, false) => f64::NAN,
        _ => r,
    }
}

/// The bits of `x` as a float of 8 or 16 bits.
pub fn small_bits(x: f64, s: Scalar) -> u64 {
    let (mant, low, exponents) = match s {
        Scalar::Float16 => (10, -14, 5),
        Scalar::BFloat16 => (7, -126, 8),
        Scalar::F8E4M3 => (3, -6, 4),
        _ => (2, -14, 5),
    };
    let x = round_to(x, s);
    let sign = (x.is_sign_negative() as u64) << (mant + exponents);
    let endless = ((1u64 << exponents) - 1) << mant;
    if x.is_nan() {
        // `F8E4M3` has numbers with the largest exponent, and one pattern
        // for all that isn't a number.
        return match s {
            Scalar::F8E4M3 => endless | 7,
            _ => endless | 1 << (mant - 1),
        };
    }
    if x.is_infinite() {
        return sign | endless;
    }
    let mut e = low;
    while x.abs() >= 2f64.powi(e + 1) {
        e += 1;
    }
    // The bit in front of the point adds one to the exponent.
    let whole = (x.abs() / 2f64.powi(e - mant)) as u64;
    sign | ((((e - low) as u64) << mant) + whole)
}

pub fn unary(op: UnOp, v: &Value, s: Option<Scalar>) -> Result<Value, Stop> {
    Ok(match (op, v) {
        (UnOp::Not, Value::Bool(b)) => Value::Bool(!b),
        (UnOp::Neg, Value::Float(x)) => Value::Float(-x),
        (UnOp::Neg, Value::Int(x)) => {
            let r = x.checked_neg().filter(|r| s.is_none_or(|s| fits(*r, s)));
            return r.map_or_else(|| overflow("-", s), |r| Ok(Value::Int(r)));
        }
        (UnOp::BitNot, Value::Int(x)) => Value::Int(wrap(!x, s.unwrap_or(Scalar::Int64))),
        _ => return internal(format!("{op:?} of {v:?}")),
    })
}

fn overflow<T>(op: &str, s: Option<Scalar>) -> Result<T, Stop> {
    let ty = s.map_or("Int", Scalar::name);
    panic(format!("overflow: the result of `{op}` doesn't fit `{ty}`"))
}

fn sign(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::Rem => "%",
        BinOp::Shl => "<<",
        BinOp::Shr => ">>",
        _ => "?",
    }
}

fn compare<T: PartialOrd>(op: BinOp, a: T, b: T) -> bool {
    match op {
        BinOp::Eq => a == b,
        BinOp::Ne => a != b,
        BinOp::Lt => a < b,
        BinOp::Le => a <= b,
        BinOp::Gt => a > b,
        _ => a >= b,
    }
}

#[inline]
pub fn binary(op: BinOp, a: &Value, b: &Value, s: Option<Scalar>) -> Result<Value, Stop> {
    match (a, b) {
        (Value::Int(a), Value::Int(b)) => ints(op, *a, *b, s.unwrap_or(Scalar::Int64)),
        (Value::Float(a), Value::Float(b)) => {
            if op.compares() {
                return Ok(Value::Bool(compare(op, *a, *b)));
            }
            let x = match op {
                BinOp::Add => a + b,
                BinOp::Sub => a - b,
                BinOp::Mul => a * b,
                BinOp::Div => a / b,
                BinOp::Rem => a % b,
                _ => return internal(format!("{op:?} of floats")),
            };
            Ok(Value::Float(s.map_or(x, |s| round_to(x, s))))
        }
        (Value::Bool(a), Value::Bool(b)) => match op {
            _ if op.compares() => Ok(Value::Bool(compare(op, a, b))),
            BinOp::BitAnd => Ok(Value::Bool(a & b)),
            BinOp::BitOr => Ok(Value::Bool(a | b)),
            BinOp::BitXor => Ok(Value::Bool(a ^ b)),
            _ => internal(format!("{op:?} of `Bool`s")),
        },
        (Value::Unit, Value::Unit) if op.compares() => Ok(Value::Bool(compare(op, 0, 0))),
        _ => internal(format!("{op:?} of {a:?} and {b:?}")),
    }
}

fn ints(op: BinOp, a: i128, b: i128, s: Scalar) -> Result<Value, Stop> {
    let wide = s == Scalar::UInt128;
    if op.compares() {
        return Ok(Value::Bool(match wide {
            true => compare(op, a as u128, b as u128),
            false => compare(op, a, b),
        }));
    }
    let r = match op {
        BinOp::WrapAdd => Some(wrap(a.wrapping_add(b), s)),
        BinOp::WrapSub => Some(wrap(a.wrapping_sub(b), s)),
        BinOp::WrapMul => Some(wrap(a.wrapping_mul(b), s)),
        BinOp::BitAnd => Some(a & b),
        BinOp::BitOr => Some(a | b),
        BinOp::BitXor => Some(a ^ b),
        BinOp::Shl | BinOp::Shr => {
            let bits = s.size() as i128 * 8;
            if b < 0 || b >= bits {
                return panic(format!("a shift by {b} bits of an `{}`", s.name()));
            }
            Some(match op {
                BinOp::Shl => wrap(a.wrapping_shl(b as u32), s),
                _ if wide => ((a as u128) >> b) as i128,
                _ => a >> b,
            })
        }
        BinOp::Div | BinOp::Rem if b == 0 => return panic("division by zero"),
        _ => arithmetic(op, a, b, s),
    };
    r.map_or_else(|| overflow(sign(op), Some(s)), |r| Ok(Value::Int(r)))
}

/// `+ - * / %`; `None` when the result doesn't fit, or `b` is 0.
pub fn arithmetic(op: BinOp, a: i128, b: i128, s: Scalar) -> Option<i128> {
    if s == Scalar::UInt128 {
        let (a, b) = (a as u128, b as u128);
        let r = match op {
            BinOp::Add => a.checked_add(b),
            BinOp::Sub => a.checked_sub(b),
            BinOp::Mul => a.checked_mul(b),
            BinOp::Div => a.checked_div(b),
            _ => a.checked_rem(b),
        };
        return r.map(|r| r as i128);
    }
    let r = match op {
        BinOp::Add => a.checked_add(b),
        BinOp::Sub => a.checked_sub(b),
        BinOp::Mul => a.checked_mul(b),
        BinOp::Div => a.checked_div(b),
        _ => a.checked_rem(b),
    };
    // The smallest value `% -1` overflows like the division does.
    let r = r.filter(|_| op != BinOp::Rem || b != -1 || a != limits(s).0);
    r.filter(|r| fits(*r, s))
}

/// `Int32(x)`: panics when the value doesn't fit.
pub fn convert(v: &Value, from: Option<Scalar>, to: Option<Scalar>) -> Result<Value, Stop> {
    let (Some(from), Some(to)) = (from, to) else {
        return internal("a conversion of something else than a number".into());
    };
    let shown = || match v {
        Value::Int(i) if from == Scalar::UInt128 => (*i as u128).to_string(),
        Value::Int(i) => i.to_string(),
        Value::Float(x) => show_float(*x, from),
        v => format!("{v:?}"),
    };
    match convert_checked(v, from, to) {
        Some(v) => Ok(v),
        None => panic(format!("{} doesn't fit `{}`", shown(), to.name())),
    }
}

/// The conversion, or `None` when the value doesn't fit.
pub fn convert_checked(v: &Value, from: Scalar, to: Scalar) -> Option<Value> {
    match v {
        Value::Bool(b) => Some(Value::Int(*b as i128)),
        Value::Int(i) if to.is_float() => {
            let x = match from {
                Scalar::UInt128 => *i as u128 as f64,
                _ => *i as f64,
            };
            Some(Value::Float(round_to(x, to)))
        }
        Value::Int(i) => {
            let big = from == Scalar::UInt128 && *i < 0;
            let fits = match to {
                Scalar::UInt128 => from == Scalar::UInt128 || *i >= 0,
                _ => !big && fits(*i, to),
            };
            fits.then_some(Value::Int(*i))
        }
        Value::Float(x) if to.is_float() => Some(Value::Float(round_to(*x, to))),
        // Towards zero, like `/`.
        Value::Float(x) => {
            let t = x.trunc();
            let top = 2f64.powi(127);
            match to {
                Scalar::UInt128 => {
                    let ok = t >= 0.0 && t < 2.0 * top;
                    ok.then_some(Value::Int(t as u128 as i128))
                }
                _ => {
                    let ok = t >= -top && t < top && fits(t as i128, to);
                    ok.then_some(Value::Int(t as i128))
                }
            }
        }
        _ => None,
    }
}

/// The shortest text that reads back as `x`, with a point or an exponent.
pub fn show_float(x: f64, s: Scalar) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf" } else { "-inf" }.into();
    }
    match s {
        Scalar::Float64 => format!("{x:?}"),
        // A 16-bit or an 8-bit value is exact as a `Float32`.
        _ => format!("{:?}", x as f32),
    }
}

pub fn show_int(x: i128, s: Scalar) -> String {
    match s {
        Scalar::UInt128 => (x as u128).to_string(),
        _ => x.to_string(),
    }
}

/// The type whose method `Int.pow` or `Float.sqrt` is.
fn owner(name: &str) -> Scalar {
    let ty = name.split('.').next().unwrap_or(name);
    let ty = ty.rsplit(' ').next().unwrap_or(ty);
    Scalar::from_name(ty).unwrap_or(Scalar::Int64)
}

pub const TABLE: &[(&str, Run)] = &[
    ("number_fits", |m, n, a| {
        let (from, to) = conversion(m.db, n)?;
        Ok(Value::Bool(convert_checked(&a[0], from, to).is_some()))
    }),
    ("number_as", |m, n, a| {
        let (from, to) = conversion(m.db, n)?;
        match (&a[0], to.is_integer()) {
            (Value::Int(x), true) => Ok(Value::Int(wrap(*x, to))),
            _ => convert(&a[0], Some(from), Some(to)),
        }
    }),
];

/// The two types of `number_fits<S, T>`.
fn conversion(db: &Db, n: &Native) -> Result<(Scalar, Scalar), Stop> {
    let scalar = |i: usize| match n.targs.get(i).map(|t| pool(db).kind(*t)) {
        Some(TyKind::Scalar(s)) => Ok(s),
        _ => internal("a conversion of something else than a number".into()),
    };
    Ok((scalar(0)?, scalar(1)?))
}

/// The methods that every integer type or every float type has.
pub fn method(key: &str) -> Option<Run> {
    let (ty, name) = key.split_once('.')?;
    if let Some(ty) = ty.strip_prefix("Parse for ") {
        return Some(match Scalar::from_name(ty)? {
            Scalar::Bool => super::text::parse_bool,
            s if s.is_float() => super::text::parse_float,
            _ => super::text::parse_int,
        });
    }
    let s = Scalar::from_name(ty)?;
    let table = match () {
        _ if s.is_integer() => INTS,
        _ if s.is_float() => FLOATS,
        _ => return None,
    };
    table.iter().find(|(n, _)| *n == name).map(|(_, f)| *f)
}

type Op2 = fn(i128, i128, Scalar) -> Option<i128>;

/// A method on two integers of the type.
macro_rules! two {
    ($op:expr, $then:expr) => {
        |m, n, a| {
            let s = owner(&n.name);
            let (x, y) = (m.int(&a[0])?, m.int(&a[1])?);
            let op: Op2 = $op;
            let then: fn(Option<i128>, i128, i128, Scalar) -> Result<Value, Stop> = $then;
            then(op(x, y, s), x, y, s)
        }
    };
}

fn checked(r: Option<i128>, _: i128, _: i128, _: Scalar) -> Result<Value, Stop> {
    Ok(Value::option(r.map(Value::Int)))
}

fn saturate(r: Option<i128>, up: bool, s: Scalar) -> Result<Value, Stop> {
    let top = match s {
        Scalar::UInt128 => u128::MAX as i128,
        _ => limits(s).1,
    };
    let end = if up { top } else { limits(s).0 };
    Ok(Value::Int(r.unwrap_or(end)))
}

const ADD: Op2 = |a, b, s| arithmetic(BinOp::Add, a, b, s);
const SUB: Op2 = |a, b, s| arithmetic(BinOp::Sub, a, b, s);
const MUL: Op2 = |a, b, s| arithmetic(BinOp::Mul, a, b, s);

pub fn pow(a: i128, exp: i128, s: Scalar) -> Option<i128> {
    let mut out = 1i128;
    let (mut base, mut n) = (Some(a), exp);
    while n > 0 {
        if n & 1 == 1 {
            out = arithmetic(BinOp::Mul, out, base?, s)?;
        }
        n >>= 1;
        base = base.and_then(|b| arithmetic(BinOp::Mul, b, b, s));
    }
    Some(out)
}

/// The bits of `x`, without those above its type.
fn bits(x: i128, s: Scalar) -> u128 {
    match s.size() * 8 {
        128 => x as u128,
        n => x as u128 & ((1 << n) - 1),
    }
}

/// `x` with its bits moved up by `n`, in a circle.
fn rotate(x: i128, n: i128, s: Scalar) -> i128 {
    let size = s.size() * 8;
    let x = bits(x, s);
    let n = n.rem_euclid(size as i128) as u32;
    let r = match n {
        0 => x,
        n => x.wrapping_shl(n) | x >> (size - n),
    };
    wrap(r as i128, s)
}

const INTS: &[(&str, Run)] = &[
    ("mul_high", |m, _, a| {
        let (x, y) = (m.int(&a[0])?, m.int(&a[1])?);
        Ok(Value::Int(((x as u128 * y as u128) >> 64) as i128))
    }),
    ("rotate_left", |m, n, a| {
        let (x, by) = (m.int(&a[0])?, m.int(&a[1])?);
        Ok(Value::Int(rotate(x, by, owner(&n.name))))
    }),
    ("rotate_right", |m, n, a| {
        let (x, by) = (m.int(&a[0])?, m.int(&a[1])?);
        Ok(Value::Int(rotate(x, -by, owner(&n.name))))
    }),
    ("pow", |m, n, a| {
        let s = owner(&n.name);
        let exp = m.int(&a[1])?;
        if exp < 0 {
            return panic(format!("a negative exponent, {exp}"));
        }
        let r = pow(m.int(&a[0])?, exp, s);
        r.map_or_else(|| overflow("pow", Some(s)), |r| Ok(Value::Int(r)))
    }),
    ("checked_pow", |m, n, a| {
        let r = pow(m.int(&a[0])?, m.int(&a[1])?, owner(&n.name));
        Ok(Value::option(r.map(Value::Int)))
    }),
    ("checked_add", two!(ADD, checked)),
    ("checked_sub", two!(SUB, checked)),
    ("checked_mul", two!(MUL, checked)),
    (
        "checked_div",
        two!(|a, b, s| arithmetic(BinOp::Div, a, b, s), checked),
    ),
    (
        "saturating_add",
        two!(ADD, |r, _, b, s| saturate(
            r,
            b > 0 || s == Scalar::UInt128,
            s
        )),
    ),
    (
        "saturating_sub",
        two!(SUB, |r, _, b, s| saturate(
            r,
            b < 0 && s != Scalar::UInt128,
            s
        )),
    ),
    (
        "saturating_mul",
        two!(MUL, |r, a, b, s| saturate(
            r,
            (a < 0) == (b < 0) || s == Scalar::UInt128,
            s
        )),
    ),
    (
        "wrapping_add",
        two!(|a, b, s| Some(wrap(a.wrapping_add(b), s)), |r, _, _, _| Ok(
            Value::Int(r.unwrap_or(0))
        )),
    ),
    (
        "wrapping_sub",
        two!(|a, b, s| Some(wrap(a.wrapping_sub(b), s)), |r, _, _, _| Ok(
            Value::Int(r.unwrap_or(0))
        )),
    ),
    (
        "wrapping_mul",
        two!(|a, b, s| Some(wrap(a.wrapping_mul(b), s)), |r, _, _, _| Ok(
            Value::Int(r.unwrap_or(0))
        )),
    ),
    ("count_ones", |m, n, a| {
        let x = bits(m.int(&a[0])?, owner(&n.name));
        Ok(Value::Int(x.count_ones() as i128))
    }),
    ("leading_zeros", |m, n, a| {
        let s = owner(&n.name);
        let x = bits(m.int(&a[0])?, s);
        Ok(Value::Int(
            x.leading_zeros() as i128 - (128 - s.size() as i128 * 8),
        ))
    }),
    ("trailing_zeros", |m, n, a| {
        let s = owner(&n.name);
        let x = bits(m.int(&a[0])?, s);
        Ok(Value::Int((x.trailing_zeros()).min(s.size() * 8) as i128))
    }),
    ("swap_bytes", |m, n, a| {
        let s = owner(&n.name);
        let x = bits(m.int(&a[0])?, s).swap_bytes() >> (128 - s.size() * 8);
        Ok(Value::Int(wrap(x as i128, s)))
    }),
    ("reverse_bits", |m, n, a| {
        let s = owner(&n.name);
        let x = bits(m.int(&a[0])?, s).reverse_bits() >> (128 - s.size() * 8);
        Ok(Value::Int(wrap(x as i128, s)))
    }),
    ("to_le_bytes", |m, n, a| {
        let size = owner(&n.name).size() as usize;
        let all = m.int(&a[0])?.to_le_bytes();
        let list = all[..size].iter().map(|b| Value::Int(*b as i128));
        Ok(Value::Many(list.collect()))
    }),
    ("from_le_bytes", |m, n, a| {
        let mut all = [0; 16];
        for (to, from) in all.iter_mut().zip(m.many(&a[0])?) {
            if let Value::Int(b) = from {
                *to = *b as u8;
            }
        }
        Ok(Value::Int(wrap(i128::from_le_bytes(all), owner(&n.name))))
    }),
    ("to_str", |m, n, a| {
        Ok(Value::str(show_int(m.int(&a[0])?, owner(&n.name))))
    }),
];

/// A method from a float to a float.
macro_rules! float {
    ($f:expr) => {
        |m, n, a| {
            let f: fn(f64) -> f64 = $f;
            let x = f(m.float(&a[0])?);
            Ok(Value::Float(round_to(x, owner(&n.name))))
        }
    };
}

const FLOATS: &[(&str, Run)] = &[
    ("floor", float!(f64::floor)),
    ("ceil", float!(f64::ceil)),
    ("round", float!(f64::round)),
    ("trunc", float!(f64::trunc)),
    ("sqrt", float!(f64::sqrt)),
    ("raw_bits", |m, n, a| {
        let x = m.float(&a[0])?;
        Ok(Value::Int(match owner(&n.name) {
            Scalar::Float32 => (x as f32).to_bits() as i128,
            _ => x.to_bits() as i128,
        }))
    }),
    ("from_bits", |m, n, a| {
        let bits = m.int(&a[0])?;
        Ok(Value::Float(match owner(&n.name) {
            Scalar::Float32 => f32::from_bits(bits as u32) as f64,
            _ => f64::from_bits(bits as u64),
        }))
    }),
    ("to_int", |m, n, a| {
        let v = Value::Float(m.float(&a[0])?);
        let s = owner(&n.name);
        Ok(Value::option(convert_checked(&v, s, Scalar::Int64)))
    }),
    ("to_str", |m, n, a| {
        Ok(Value::str(show_float(m.float(&a[0])?, owner(&n.name))))
    }),
];
