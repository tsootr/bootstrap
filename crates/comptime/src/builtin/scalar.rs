//! The core traits of the scalars, which no source declares.

use super::num::{binary, show_float, show_int, unary};
use super::text::quote_char;
use super::{Args, Native, Run};
use crate::run::{Machine, Stop, panic};
use crate::value::Value;
use sir::{BinOp, UnOp};
use std::cmp::Ordering;
use types::{Scalar, Ty, TyKind, pool};

fn kind(m: &Machine<'_>, n: &Native) -> Option<Scalar> {
    kind_of(m, n.self_ty)
}

pub fn kind_of(m: &Machine<'_>, ty: Ty) -> Option<Scalar> {
    match pool(m.db).kind(ty) {
        TyKind::Scalar(s) => Some(s),
        _ => None,
    }
}

fn operator(op: BinOp, m: &mut Machine<'_>, n: &Native, a: Args<'_>) -> Result<Value, Stop> {
    let s = kind(m, n);
    binary(op, m.follow(&a[0])?, m.follow(&a[1])?, s)
}

pub fn ordering(o: Ordering) -> Value {
    Value::Enum((o as i8 + 1) as u32, Vec::new())
}

/// The total order of a scalar: `NaN` comes after every other float.
fn cmp(a: &Value, b: &Value, s: Option<Scalar>) -> Ordering {
    match (a, b) {
        (Value::Int(a), Value::Int(b)) if s == Some(Scalar::UInt128) => {
            (*a as u128).cmp(&(*b as u128))
        }
        (Value::Int(a), Value::Int(b)) => a.cmp(b),
        (Value::Bool(a), Value::Bool(b)) => a.cmp(b),
        (Value::Float(a), Value::Float(b)) => a
            .partial_cmp(b)
            .unwrap_or_else(|| a.is_nan().cmp(&b.is_nan())),
        _ => Ordering::Equal,
    }
}

pub fn show(v: &Value, s: Option<Scalar>, debug: bool) -> String {
    match (v, s) {
        (Value::Unit, _) => "()".into(),
        (Value::Bool(b), _) => b.to_string(),
        (Value::Int(c), Some(Scalar::Char)) => {
            let c = char::from_u32(*c as u32).unwrap_or('\u{fffd}');
            if debug { quote_char(c) } else { c.to_string() }
        }
        (Value::Int(n), Some(Scalar::Duration)) => duration(*n),
        (Value::Int(i), s) => show_int(*i, s.unwrap_or(Scalar::Int64)),
        (Value::Float(x), s) => show_float(*x, s.unwrap_or(Scalar::Float64)),
        (v, _) => format!("{v:?}"),
    }
}

/// A short form: `1h2m5s`, `1.25s`, `250ms`.
fn duration(n: i128) -> String {
    const SECOND: u128 = 1_000_000_000;
    let mut out = String::from(if n < 0 { "-" } else { "" });
    let n = n.unsigned_abs();
    if n == 0 {
        return "0s".into();
    }
    // `n / unit`, without the zeros at the end.
    let last = |n: u128, unit: u128, name: &str, out: &mut String| {
        out.push_str(&(n / unit).to_string());
        if !n.is_multiple_of(unit) {
            let digits = unit.ilog10() as usize;
            let part = format!("{:0digits$}", n % unit);
            out.push('.');
            out.push_str(part.trim_end_matches('0'));
        }
        out.push_str(name);
    };
    if n < SECOND {
        let small = [(1_000_000, "ms"), (1000, "us"), (1, "ns")];
        let (unit, name) = small.into_iter().find(|u| n >= u.0).unwrap_or((1, "ns"));
        last(n, unit, name, &mut out);
        return out;
    }
    let (minutes, rest) = (n / (60 * SECOND), n % (60 * SECOND));
    for (k, name) in [(minutes / 60, "h"), (minutes % 60, "m")] {
        if k > 0 {
            out.push_str(&format!("{k}{name}"));
        }
    }
    if rest > 0 {
        last(rest, SECOND, "s", &mut out);
    }
    out
}

/// `d * n` and `d / n`.
pub fn scale(d: i128, n: &Value, s: Option<Scalar>, times: bool) -> Result<Value, Stop> {
    let op = if times { BinOp::Mul } else { BinOp::Div };
    let r = match n {
        Value::Int(0) if !times => return panic("division by zero"),
        // A `UInt128` from 2^127 on.
        Value::Int(n) if s == Some(Scalar::UInt128) && *n < 0 => (!times || d == 0).then_some(0),
        Value::Int(n) => super::num::arithmetic(op, d, *n, Scalar::Duration),
        Value::Float(x) => {
            let r = if times { d as f64 * x } else { d as f64 / x };
            // 2^63 itself is a `Float`, and doesn't fit.
            let limit = -(i64::MIN as f64);
            (r.round() >= -limit && r.round() < limit).then_some(r.round() as i128)
        }
        _ => unreachable!("the checker allows only numbers"),
    };
    match r {
        Some(r) => Ok(Value::Int(r)),
        None => panic("a duration that is out of range"),
    }
}

/// Mixes a word into the state of a hasher.
pub fn mix(state: i128, word: u64) -> i128 {
    let x = (state as u64).rotate_left(5) ^ word;
    let x = x.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    (x ^ (x >> 32)) as i128
}

pub fn feed(m: &mut Machine<'_>, h: &Value, words: &[u64]) -> Result<Value, Stop> {
    let state = m.many_mut(h)?;
    if let Some(Value::Int(s)) = state.first_mut() {
        *s = words.iter().fold(*s, |s, w| mix(s, *w));
    }
    Ok(Value::Unit)
}

macro_rules! op {
    ($op:expr) => {
        |m, n, a| operator($op, m, n, a)
    };
}

pub const TABLE: &[(&str, Run)] = &[
    ("Eq.eq", op!(BinOp::Eq)),
    ("Ord.cmp", |m, n, a| {
        let s = kind(m, n);
        Ok(ordering(cmp(m.follow(&a[0])?, m.follow(&a[1])?, s)))
    }),
    ("Hash.hash", |m, _, a| {
        let words = match m.follow(&a[0])? {
            Value::Int(i) => vec![*i as u64, (*i >> 64) as u64],
            Value::Bool(b) => vec![*b as u64],
            // The two zeros are equal.
            Value::Float(x) => vec![if *x == 0.0 { 0 } else { x.to_bits() }],
            _ => Vec::new(),
        };
        feed(m, &a[1], &words)
    }),
    ("Show.show", |m, n, a| {
        Ok(Value::str(show(m.follow(&a[0])?, kind(m, n), false)))
    }),
    ("Debug.debug", |m, n, a| {
        Ok(Value::str(show(m.follow(&a[0])?, kind(m, n), true)))
    }),
    ("Copy.copy", |m, _, a| Ok(m.follow(&a[0])?.clone())),
    ("Default.default", |m, n, _| {
        Ok(match kind(m, n) {
            Some(Scalar::Bool) => Value::Bool(false),
            Some(s) if s.is_float() => Value::Float(0.0),
            Some(_) => Value::Int(0),
            None => Value::Unit,
        })
    }),
    ("Add.add", op!(BinOp::Add)),
    ("Sub.sub", op!(BinOp::Sub)),
    ("Mul.mul", op!(BinOp::Mul)),
    ("Div.div", op!(BinOp::Div)),
    ("Rem.rem", op!(BinOp::Rem)),
    ("Neg.neg", |m, n, a| {
        unary(UnOp::Neg, m.follow(&a[0])?, kind(m, n))
    }),
];
