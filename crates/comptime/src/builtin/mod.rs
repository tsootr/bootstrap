//! The functions that the standard library marks `@builtin`.
//!
//! They work on values and never call back into the program: whatever needs
//! a method of a type parameter, or runs a closure, is written in Tsootr
//! over them.

mod argon2;
pub mod bytes;
pub mod code;
pub mod hash;
pub mod list;
pub mod network;
pub mod num;
mod programs;
pub mod reflect;
pub mod scalar;
pub mod shared;
pub mod system;
pub mod text;

use crate::run::{Fault, Machine, Stop, panic};
use crate::tasks::End;
use crate::value::Value;
use db::Db;
use sir::FnRef;
use std::rc::Rc;
use types::fnref::Measure;
use types::{ItemSignature, ModuleImpls, SigKind, Ty, TyKind, pool};

/// The arguments: values given away, and references to what is lent. The
/// machine destroys what a function leaves in place.
pub type Args<'v> = &'v mut Vec<Value>;
pub type Run = fn(&mut Machine<'_>, &Native, Args<'_>) -> Result<Value, Stop>;

/// A built-in function for concrete types.
#[derive(Debug)]
pub struct Native {
    pub run: Run,
    pub name: String,
    /// Its declaration; `None` for what follows from the structure of a
    /// type.
    pub func: Option<FnRef>,
    pub self_ty: Ty,
    pub targs: Vec<Ty>,
}

/// The name of a [`Native`] that is a function of a C library.
pub const C_FUNCTION: &str = "@extern";

/// The interpreter can't call C.
pub fn c_function(m: &mut Machine<'_>, n: &Native, _: Args<'_>) -> Result<Value, Stop> {
    let name = n.func.as_ref().map(|f| key(m.db, f.undirected()));
    let what = format!("a call of the C function `{}`", name.unwrap_or_default());
    Err(Stop::Fault(Fault::Unsupported(what, None)))
}

/// The name of a declared function in the tables: `panic`, `List.push`,
/// `Eq for Str.eq`.
pub fn key(db: &Db, func: &FnRef) -> String {
    let FnRef::Method { imp, name } = func else {
        return match func {
            FnRef::Item(i) => i.name.to_string(),
            FnRef::TraitMethod { trait_, name } => format!("{}.{name}", trait_.name),
            _ => String::new(),
        };
    };
    let impls = db.get::<ModuleImpls>(&(imp.pkg, imp.module));
    let imp = &impls.impls[imp.index as usize];
    let head = |ty: Ty| match pool(db).kind(ty) {
        TyKind::Adt(i, _) | TyKind::Trait(i, _) => i.name.to_string(),
        TyKind::Scalar(s) => s.name().to_string(),
        _ => types::display(db, ty),
    };
    match imp.trait_ {
        Some(t) => {
            // `Contains<Char>` and `Contains<Str>` for the same type.
            let args = match pool(db).kind(t) {
                TyKind::Trait(_, a) if !a.is_empty() => {
                    let a = a.iter().map(|t| head(*t)).collect::<Vec<_>>();
                    format!("<{}>", a.join(", "))
                }
                _ => String::new(),
            };
            format!("{}{args} for {}.{name}", head(t), head(imp.self_ty))
        }
        None => format!("{}.{name}", head(imp.self_ty)),
    }
}

/// The function named `key`.
pub fn find(key: &str) -> Option<Run> {
    let tables = [
        text::TABLE,
        argon2::TABLE,
        bytes::TABLE,
        system::TABLE,
        network::TABLE,
        programs::TABLE,
        list::TABLE,
        shared::TABLE,
        num::TABLE,
        reflect::TABLE,
        code::TABLE,
        hash::TABLE,
        crate::testing::TABLE,
        TABLE,
    ];
    let mut all = tables.iter().flat_map(|t| t.iter());
    all.find(|(k, _)| *k == key)
        .map(|(_, f)| *f)
        .or_else(|| num::method(key))
        .or_else(|| {
            let system = types::builtins::SYSTEM.contains(&key);
            system.then_some(only_compiled as Run)
        })
}

/// `size_of` and `align_of` of a type with a fixed layout. The back end
/// chooses every other one.
fn measured(m: &mut Machine<'_>, n: &Native, what: Measure) -> Result<Value, Stop> {
    let of = n.targs.first().copied().unwrap_or(Ty::ERROR);
    match types::layout::measure(m.db, &what, of) {
        Ok(n) => Ok(Value::Int(n.into())),
        Err(_) => {
            let shown = types::display(m.db, of);
            let what = format!("the layout of `{shown}`, which the compiler chooses later");
            Err(Stop::Fault(Fault::Unsupported(what, None)))
        }
    }
}

/// A function of `std/sys`: the interpreter has no addresses.
fn only_compiled(_: &mut Machine<'_>, n: &Native, _: Args<'_>) -> Result<Value, Stop> {
    let what = format!(
        "the system function `{}` outside a compiled program",
        n.name
    );
    Err(Stop::Fault(Fault::Unsupported(what, None)))
}

/// Whether the built-in function `func` can run: it is in a table, or the
/// implementation follows from the structure of a variant or a struct.
pub fn has_code(db: &Db, func: &FnRef) -> bool {
    let key = key(db, func);
    // Lowering replaces the call of the last one.
    let special = ["isolate", "Task.join", resolve::generated::FIELD_DEFAULT];
    if special.contains(&&*key) || find(&key).is_some() {
        return true;
    }
    let FnRef::Method { imp, name } = func else {
        return false;
    };
    let imp = types::traits::impl_at(db, &imp.to_ref());
    imp.is_some_and(|imp| {
        let trait_ = types::traits::impl_trait(db, &imp);
        trait_.is_some_and(|(t, _)| sir::glue::structural(db, &t, name, imp.self_ty).is_some())
    })
}

/// The method `Trait.name` of a type that has it by its structure.
pub fn scalar(key: &str) -> Option<Run> {
    let found = scalar::TABLE.iter().find(|(k, _)| *k == key);
    found.map(|(_, f)| *f)
}

const TABLE: &[(&str, Run)] = &[
    ("size_of", |m, n, _| measured(m, n, Measure::Size)),
    ("align_of", |m, n, _| measured(m, n, Measure::Align)),
    ("Task.cancel", |m, _, a| {
        m.cancel_task(&a[0])?;
        Ok(Value::Unit)
    }),
    ("Task.is_done", |m, _, a| {
        let task = m.follow(&a[0])?.clone();
        Ok(Value::Bool(m.is_done(&task)?))
    }),
    ("Task.ends_within", |m, _, a| {
        let (task, d) = (m.follow(&a[0])?.clone(), m.int(&a[1])?);
        let line = m.int(&a[2])?;
        Ok(Value::Bool(m.ends_within(&task, d, line)?))
    }),
    ("Spawner.first", |m, _, a| {
        let scope = m.follow(&a[0])?.clone();
        Ok(Value::Int(m.first_of(&scope)?))
    }),
    ("sleep_on", |m, _, a| {
        let (d, line) = (m.int(&a[0])?, m.int(&a[1])?);
        m.sleep(d, line)?;
        Ok(Value::Unit)
    }),
    ("check_cancel", |m, _, _| {
        m.suspension_point()?;
        Ok(Value::Unit)
    }),
    ("Duration.as_nanos", |m, _, a| Ok(Value::Int(m.int(&a[0])?))),
    ("duration_times", |m, n, a| {
        let (d, by) = (m.int(&a[0])?, m.follow(&a[1])?.clone());
        let s = scalar::kind_of(m, n.targs[0]);
        scalar::scale(d, &by, s, true)
    }),
    ("duration_over", |m, n, a| {
        let (d, by) = (m.int(&a[0])?, m.follow(&a[1])?.clone());
        let s = scalar::kind_of(m, n.targs[0]);
        scalar::scale(d, &by, s, false)
    }),
    ("duration_ratio", |m, _, a| {
        Ok(Value::Float(m.int(&a[0])? as f64 / m.int(&a[1])? as f64))
    }),
    ("clock_unix", |m, _, _| Ok(Value::Int(m.clock.unix()))),
    ("clock_steady", |m, _, a| {
        let line = m.int(&a[0])?;
        Ok(Value::Int(m.time_on(line)))
    }),
    ("clock_new", |m, _, _| Ok(Value::Int(m.new_line()))),
    ("clock_advance", |m, _, a| {
        let (line, d) = (m.int(&a[0])?, m.int(&a[1])?);
        m.advance_line(line, d);
        Ok(Value::Unit)
    }),
    ("open_queue", |m, _, a| {
        let capacity = m.int(&a[1])?;
        m.open_channel(&a[0], capacity)
    }),
    ("select_wait", |m, _, a| {
        let mut arms = Vec::new();
        for v in m.many(&a[0])? {
            let n = m.int(v)?;
            arms.push(((n / 2) as u32, n % 2 == 1));
        }
        let timers = m.many(&a[1])?.iter().map(|v| m.int(v));
        let timers = timers.collect::<Result<Vec<_>, _>>()?;
        let poll = matches!(m.follow(&a[2])?, Value::Bool(true));
        let line = m.int(&a[3])?;
        Ok(Value::Int(m.select(&arms, &timers, poll, line)?))
    }),
    ("Queue.push", |m, _, a| {
        let [queue, x] = &mut a[..] else {
            unreachable!("two arguments")
        };
        Ok(Value::Bool(m.send(queue, x, true)? == Some(true)))
    }),
    ("Queue.put_back", |m, _, a| {
        let [queue, x] = &mut a[..] else {
            unreachable!("two arguments")
        };
        m.put_back(queue, x)?;
        Ok(Value::Unit)
    }),
    ("Queue.push_now", |m, _, a| {
        let [queue, x] = &mut a[..] else {
            unreachable!("two arguments")
        };
        Ok(Value::Int(match m.send(queue, x, false)? {
            Some(true) => 0,
            None => 1,
            Some(false) => 2,
        }))
    }),
    ("Queue.pull", |m, _, a| m.recv(&a[0], true)),
    ("Queue.pull_now", |m, _, a| m.recv(&a[0], false)),
    ("Queue.add_sender", |m, _, a| {
        m.add_sender(&a[0])?;
        Ok(Value::Unit)
    }),
    ("Queue.remove_sender", |m, _, a| {
        m.leave_channel(&a[0], End::Sender)?;
        Ok(Value::Unit)
    }),
    ("Queue.remove_receiver", |m, _, a| {
        m.leave_channel(&a[0], End::Receiver)?;
        Ok(Value::Unit)
    }),
    // Only compiled code has to know about them.
    ("Queue.add_iterator", |_, _, _| Ok(Value::Unit)),
    ("Queue.remove_iterator", |_, _, _| Ok(Value::Unit)),
    ("Queue.close", |m, _, a| {
        m.leave_channel(&a[0], End::Close)?;
        Ok(Value::Unit)
    }),
    ("panic", |m, _, a| panic(m.text(&a[0])?.to_string())),
    ("panic_after", |m, _, a| {
        let before = m.text(&a[0])?.to_string();
        panic(before + m.text(&a[1])?)
    }),
    ("bad_clamp", |_, _, a| bad_clamp(a)),
    ("bad_clamp_uint", |_, _, a| bad_clamp(a)),
    ("type_name", |m, n, _| {
        Ok(Value::str(type_name(m.db, n.targs[0])))
    }),
];

/// The panic of `clamp` with these limits.
fn bad_clamp(limits: &[Value]) -> Result<Value, Stop> {
    match limits {
        [Value::Int(lo), Value::Int(hi)] => panic(format!("clamp from {lo} to {hi}")),
        _ => Err(Stop::Fault(Fault::Internal(
            "limits that aren't integers".into(),
        ))),
    }
}

/// The name of a struct or a variant without its arguments.
fn type_name(db: &Db, ty: Ty) -> String {
    match pool(db).kind(ty) {
        TyKind::Adt(i, _) => i.name.to_string(),
        _ => types::display(db, ty),
    }
}

/// Every `@builtin` function that `sig` declares; for the test that each has
/// code.
pub fn is_builtin(db: &Db, func: &FnRef) -> bool {
    match func {
        FnRef::Item(i) => match &db.get::<ItemSignature>(i).kind {
            SigKind::Fn(f) => f.builtin,
            _ => false,
        },
        f => sir::declare(db, f).is_some_and(|f| f.builtin),
    }
}

impl Machine<'_> {
    pub fn wrong<T>(&self, v: &Value, want: &str) -> Result<T, Stop> {
        let what = format!("{v:?} where {want} was expected");
        Err(Stop::Fault(Fault::Internal(what)))
    }

    pub fn text<'v>(&'v self, v: &'v Value) -> Result<&'v str, Stop> {
        match self.follow(v)? {
            Value::Str(s) => Ok(s),
            v => self.wrong(v, "text"),
        }
    }

    pub fn text_rc(&self, v: &Value) -> Result<Rc<String>, Stop> {
        match self.follow(v)? {
            Value::Str(s) => Ok(s.clone()),
            v => self.wrong(v, "text"),
        }
    }

    pub fn int(&self, v: &Value) -> Result<i128, Stop> {
        match self.follow(v)? {
            Value::Int(i) => Ok(*i),
            v => self.wrong(v, "a number"),
        }
    }

    pub fn float(&self, v: &Value) -> Result<f64, Stop> {
        match self.follow(v)? {
            Value::Float(x) => Ok(*x),
            v => self.wrong(v, "a float"),
        }
    }

    pub fn many<'v>(&'v self, v: &'v Value) -> Result<&'v Vec<Value>, Stop> {
        match self.follow(v)? {
            Value::Many(vs) => Ok(vs),
            v => self.wrong(v, "a list"),
        }
    }

    pub fn many_mut(&mut self, v: &Value) -> Result<&mut Vec<Value>, Stop> {
        let p = self.path_of(v)?;
        match self.at_mut(&p)? {
            Value::Many(vs) => Ok(vs),
            v => {
                let what = format!("{v:?} where a list was expected");
                Err(Stop::Fault(Fault::Internal(what)))
            }
        }
    }

    /// The bounds `lo..hi` of a range of indices, within `len`.
    pub fn bounds(&self, v: &Value, len: usize) -> Result<(usize, usize), Stop> {
        let r = self.many(v)?;
        let (lo, mut hi) = (self.int(&r[0])?, self.int(&r[1])?);
        let shown = format!(
            "{lo}..{}{hi}",
            if matches!(r[2], Value::Bool(true)) {
                "="
            } else {
                ""
            }
        );
        hi += matches!(r[2], Value::Bool(true)) as i128;
        if lo < 0 || lo > hi || hi > len as i128 {
            return panic(format!("range {shown} is out of bounds for length {len}"));
        }
        Ok((lo as usize, hi as usize))
    }
}
