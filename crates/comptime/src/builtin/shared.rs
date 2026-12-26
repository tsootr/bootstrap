//! `Box`, `Rc`, `Arc`, `Weak` and `Cell`.

use super::{Args, Native, Run, num};
use crate::memory::Cell;
use crate::run::{Fault, Machine, Stop, panic};
use crate::value::{CellId, Value};
use sir::BinOp;
use types::{TyKind, pool};

fn handle(m: &Machine<'_>, v: &Value) -> Result<CellId, Stop> {
    match m.follow(v)? {
        Value::Handle(id) | Value::Weak(id) => Ok(*id),
        v => m.wrong(v, "a handle"),
    }
}

fn cell<'m>(m: &'m mut Machine<'_>, v: &Value) -> Result<&'m mut Cell, Stop> {
    let id = handle(m, v)?;
    let gone = || Stop::Fault(Fault::Internal("a handle to a cell that is gone".into()));
    m.heap.get_mut(id).ok_or_else(gone)
}

fn new(m: &mut Machine<'_>, n: &Native, a: Args<'_>) -> Result<Value, Stop> {
    let x = std::mem::take(&mut a[0]);
    Ok(Value::Handle(m.heap.add(x, n.targs[0])))
}

fn copy(m: &mut Machine<'_>, _: &Native, a: Args<'_>) -> Result<Value, Stop> {
    let v = m.follow(&a[0])?.clone();
    Ok(m.duplicate(&v))
}

fn count(m: &mut Machine<'_>, _: &Native, a: Args<'_>) -> Result<Value, Stop> {
    Ok(Value::Int(cell(m, &a[0])?.strong as i128))
}

fn ptr_eq(m: &mut Machine<'_>, _: &Native, a: Args<'_>) -> Result<Value, Stop> {
    Ok(Value::Bool(handle(m, &a[0])? == handle(m, &a[1])?))
}

fn is_only(m: &mut Machine<'_>, _: &Native, a: Args<'_>) -> Result<Value, Stop> {
    let c = cell(m, &a[0])?;
    Ok(Value::Bool(c.strong == 1 && c.weak == 0))
}

/// The value of an `Atomic`.
fn shared_value<'m>(m: &'m mut Machine<'_>, atomic: &Value) -> Result<&'m mut Value, Stop> {
    let value = match m.follow(atomic)? {
        Value::Many(parts) if parts.len() == 1 => parts[0].clone(),
        v => return m.wrong(v, "an `Atomic`"),
    };
    Ok(&mut cell(m, &value)?.value)
}

/// `Atomic.add` and `Atomic.sub`.
fn step(m: &mut Machine<'_>, n: &Native, a: Args<'_>, op: BinOp) -> Result<Value, Stop> {
    let scalar = match pool(m.db).kind(n.targs[0]) {
        TyKind::Scalar(s) => Some(s),
        _ => None,
    };
    let by = m.follow(&a[1])?.clone();
    let value = shared_value(m, &a[0])?;
    let new = num::binary(op, value, &by, scalar)?;
    Ok(std::mem::replace(value, new))
}

/// Takes the value of a cell out, when nothing looks at it.
fn take(m: &mut Machine<'_>, _: &Native, a: Args<'_>) -> Result<Value, Stop> {
    let c = cell(m, &a[0])?;
    if c.value.is_empty() || c.readers > 0 {
        return panic("the cell is already in use");
    }
    Ok(std::mem::take(&mut c.value))
}

fn put(m: &mut Machine<'_>, _: &Native, a: Args<'_>) -> Result<Value, Stop> {
    let x = std::mem::take(&mut a[1]);
    cell(m, &a[0])?.value = x;
    Ok(Value::Unit)
}

pub const TABLE: &[(&str, Run)] = &[
    ("Box.new", |_, _, a| {
        Ok(Value::Box(Box::new(std::mem::take(&mut a[0]))))
    }),
    ("Box.into_inner", |m, _, a| {
        match std::mem::take(&mut a[0]) {
            Value::Box(v) => Ok(*v),
            v => m.wrong(&v, "a `Box`"),
        }
    }),
    ("Rc.new", new),
    ("Rc.count", count),
    ("Rc.ptr_eq", ptr_eq),
    ("Rc.is_only", is_only),
    ("Rc.take", take),
    ("Rc.put", put),
    ("Copy for Rc.copy", copy),
    ("Rc.downgrade", |m, _, a| {
        let id = handle(m, &a[0])?;
        cell(m, &a[0])?.weak += 1;
        Ok(Value::Weak(id))
    }),
    ("Arc.new", new),
    ("Arc.count", count),
    ("Arc.ptr_eq", ptr_eq),
    ("Arc.is_only", is_only),
    ("Arc.take", take),
    ("Arc.put", put),
    ("Copy for Arc.copy", copy),
    ("Weak.get", |m, _, a| {
        let id = handle(m, &a[0])?;
        let c = cell(m, &a[0])?;
        if c.strong == 0 {
            return Ok(Value::option(None));
        }
        c.strong += 1;
        Ok(Value::option(Some(Value::Handle(id))))
    }),
    ("Copy for Weak.copy", copy),
    ("Atomic.load", |m, _, a| Ok(shared_value(m, &a[0])?.clone())),
    ("Atomic.swap", |m, _, a| {
        let x = m.follow(&a[1])?.clone();
        Ok(std::mem::replace(shared_value(m, &a[0])?, x))
    }),
    ("Atomic.compare_swap", |m, _, a| {
        let (expected, new) = (m.follow(&a[1])?.clone(), m.follow(&a[2])?.clone());
        let value = shared_value(m, &a[0])?;
        let is = match (&*value, &expected) {
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            _ => false,
        };
        let old = value.clone();
        if is {
            *value = new;
        }
        Ok(Value::Enum(u32::from(!is), vec![old]))
    }),
    ("Atomic.add", |m, n, a| step(m, n, a, BinOp::Add)),
    ("Atomic.sub", |m, n, a| step(m, n, a, BinOp::Sub)),
    ("Cell.new", new),
    ("Cell.take", take),
    ("Cell.put", put),
    ("Cell.look", |m, _, a| {
        let id = handle(m, &a[0])?;
        let c = cell(m, &a[0])?;
        if c.value.is_empty() {
            return panic("the cell is already in use");
        }
        c.readers += 1;
        c.strong += 1;
        Ok(Value::Handle(id))
    }),
    ("Cell.looked", |m, _, a| {
        cell(m, &a[0])?.readers -= 1;
        Ok(Value::Unit)
    }),
];
