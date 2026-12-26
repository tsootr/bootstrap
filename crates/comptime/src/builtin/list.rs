//! `List<T>`: storage. What looks at the items is written in Tsootr.

use super::{Args, Native, Run};
use crate::run::{Fault, Machine, Stop, panic};
use crate::value::Value;
use types::{Scalar, TyKind};

/// Takes the first or the last value of a range of numbers or characters.
fn step(m: &mut Machine<'_>, n: &Native, a: Args<'_>, first: bool) -> Result<Value, Stop> {
    let char = types::pool(m.db).kind(n.targs[0]) == TyKind::Scalar(Scalar::Char);
    let r = m.many_mut(&a[0])?;
    let [Value::Int(lo), Value::Int(hi), Value::Bool(inclusive)] = &mut r[..] else {
        return Err(Stop::Fault(Fault::Internal("a range of no numbers".into())));
    };
    if *lo > *hi || (*lo == *hi && !*inclusive) {
        return Ok(Value::option(None));
    }
    // There are no characters from D800 to DFFF.
    let next = |x: i128| if char && x == 0xd800 { 0xe000 } else { x };
    let before = |x: i128| if char && x == 0xdfff { 0xd7ff } else { x };
    let x = match (first, *inclusive) {
        (true, _) => *lo,
        (false, true) => *hi,
        (false, false) => before(*hi - 1),
    };
    if *lo == *hi {
        // The last value of `a..=a`, which may have no next one.
        *inclusive = false;
    } else if first {
        *lo = next(x + 1);
    } else {
        *hi = x;
        // `a..=b` without `b` is `a..b`.
        *inclusive = false;
    }
    Ok(Value::option(Some(Value::Int(x))))
}

pub const TABLE: &[(&str, Run)] = &[
    ("Index<Int> for List.index", |m, _, a| {
        // Only generic code gets here, for items that are copied.
        let i = m.int(&a[1])?;
        let list = m.many(&a[0])?;
        match usize::try_from(i).ok().and_then(|i| list.get(i)) {
            Some(v) => Ok(v.clone()),
            None => panic(format!(
                "index {i} is out of bounds for length {}",
                list.len()
            )),
        }
    }),
    ("List.new", |_, _, _| Ok(Value::Many(Vec::new()))),
    ("List.with_capacity", |m, _, a| {
        let n = m.int(&a[0])?.clamp(0, 1 << 20) as usize;
        Ok(Value::Many(Vec::with_capacity(n)))
    }),
    ("List.len", |m, _, a| {
        Ok(Value::Int(m.many(&a[0])?.len() as i128))
    }),
    ("List.push", |m, _, a| {
        let x = std::mem::take(&mut a[1]);
        m.many_mut(&a[0])?.push(x);
        Ok(Value::Unit)
    }),
    ("List.pop", |m, _, a| {
        let x = m.many_mut(&a[0])?.pop();
        Ok(Value::option(x))
    }),
    ("List.insert", |m, _, a| {
        let at = m.int(&a[2])?;
        let len = m.many(&a[0])?.len();
        if at < 0 || at > len as i128 {
            return panic(format!("index {at} is out of bounds for length {len}"));
        }
        let x = std::mem::take(&mut a[1]);
        m.many_mut(&a[0])?.insert(at as usize, x);
        Ok(Value::Unit)
    }),
    ("List.remove", |m, _, a| {
        let at = m.int(&a[1])?;
        let list = m.many_mut(&a[0])?;
        if at < 0 || at >= list.len() as i128 {
            let len = list.len();
            return panic(format!("index {at} is out of bounds for length {len}"));
        }
        Ok(list.remove(at as usize))
    }),
    ("List.swap", |m, _, a| {
        let (i, j) = (m.int(&a[1])?, m.int(&a[2])?);
        let list = m.many_mut(&a[0])?;
        let len = list.len();
        for i in [i, j] {
            if i < 0 || i >= len as i128 {
                return panic(format!("index {i} is out of bounds for length {len}"));
            }
        }
        list.swap(i as usize, j as usize);
        Ok(Value::Unit)
    }),
    // A list and an array have the same form.
    ("array_of", |_, _, a| Ok(std::mem::take(&mut a[0]))),
    ("list_array", |_, _, a| Ok(std::mem::take(&mut a[0]))),
    ("List.reverse", |m, _, a| {
        m.many_mut(&a[0])?.reverse();
        Ok(Value::Unit)
    }),
    // The item at place `i` comes from place `order[i]`.
    ("List.arrange", |m, _, a| {
        let order = m.many(&a[1])?.clone();
        let mut old = std::mem::take(m.many_mut(&a[0])?);
        let mut new = Vec::with_capacity(old.len());
        for i in &order {
            new.push(std::mem::take(&mut old[m.int(i)? as usize]));
        }
        *m.many_mut(&a[0])? = new;
        Ok(Value::Unit)
    }),
    // Moves the items from `at` on into a new list.
    ("List.split_off", |m, _, a| {
        let at = m.int(&a[1])?;
        let list = m.many_mut(&a[0])?;
        let at = (at.max(0) as usize).min(list.len());
        Ok(Value::Many(list.split_off(at)))
    }),
    ("Range.take_first", |m, n, a| step(m, n, a, true)),
    ("Range.take_last", |m, n, a| step(m, n, a, false)),
    // The items in reverse, so that taking the next one is cheap.
    ("List.into_items", |_, _, a| Ok(reversed(&mut a[0]))),
    ("array_items", |_, _, a| Ok(reversed(&mut a[0]))),
    ("Iterator for OwnItems.next", |m, _, a| {
        let x = m.many_mut(&a[0])?.pop();
        Ok(Value::option(x))
    }),
];

/// Takes the items of a list or an array, the last one first.
fn reversed(items: &mut Value) -> Value {
    let mut v = std::mem::take(items);
    if let Value::Many(vs) = &mut v {
        vs.reverse();
    }
    v
}
