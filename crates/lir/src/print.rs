//! LIR as text.

use crate::ir::*;
use base::idx::Idx;
use std::fmt::Write;

fn vals(vs: &[Val]) -> String {
    let all: Vec<String> = vs.iter().map(|v| format!("v{}", v.index())).collect();
    all.join(", ")
}

fn kind(k: Kind) -> &'static str {
    match k {
        Kind::I8 => "i8",
        Kind::I16 => "i16",
        Kind::I32 => "i32",
        Kind::I64 => "i64",
        Kind::F32 => "f32",
        Kind::F64 => "f64",
        Kind::V128 => "v128",
    }
}

fn addr(a: Addr) -> String {
    let (base, n) = match a {
        Addr::Slot(s, n) => (format!("s{}", s.index()), n),
        Addr::Val(v, n) => (format!("v{}", v.index()), n),
    };
    match n {
        0 => format!("[{base}]"),
        n => format!("[{base} + {n}]"),
    }
}

fn name(op: impl std::fmt::Debug) -> String {
    let s = format!("{op:?}");
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        match c.is_ascii_uppercase() {
            true if i > 0 => out.push('.'),
            _ => {}
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

fn sign(signed: bool) -> &'static str {
    if signed { "s" } else { "u" }
}

fn symbol(p: &Program, s: Symbol) -> String {
    match s {
        Symbol::Data(d) => format!("data {}", d.index()),
        Symbol::Static(s) => format!("static {}", s.index()),
        Symbol::Func(f) => format!("func {}", p.funcs[f].name),
        Symbol::Calls => "calls".into(),
        Symbol::Switch => "switch".into(),
        Symbol::Thread => "thread".into(),
        Symbol::CallC => "call_c".into(),
        Symbol::CallHere => "call_here".into(),
        Symbol::CThread => "c_thread".into(),
        Symbol::Signal => "signal".into(),
        Symbol::Halt => "halt".into(),
        Symbol::Interrupt(f, _) => format!("interrupt {}", p.funcs[f].name),
        Symbol::Names => "names".into(),
        Symbol::Import(n) => format!("import {}", p.imports[n as usize]),
    }
}

fn inst(p: &Program, f: &Func, i: &Inst) -> String {
    let v = |v: &Val| format!("v{}", v.index());
    let text = match i {
        Inst::Const(_, n) => format!("const {}", *n as i64),
        Inst::AddrOf(_, a) => format!("address {}", addr(*a)),
        Inst::Symbol(_, s) => symbol(p, *s),
        Inst::Move(to, from, n) => format!("move [{}], [{}], {}", v(to), v(from), v(n)),
        Inst::Bin(op, _, a, b) => format!("{} {}, {}", name(op), v(a), v(b)),
        Inst::Checked {
            op,
            signed,
            a,
            b,
            fail,
            ..
        } => {
            let (op, s) = (name(op), sign(*signed));
            format!("{op}.{s} {}, {} else b{}", v(a), v(b), fail.index())
        }
        Inst::Cmp {
            op, signed, a, b, ..
        } => match op {
            Cmp::Eq | Cmp::Ne => format!("{} {}, {}", name(op), v(a), v(b)),
            _ => format!("{}.{} {}, {}", name(op), sign(*signed), v(a), v(b)),
        },
        Inst::Conv(op, _, a) => format!("{} {}", name(op), v(a)),
        Inst::Load(_, a) => format!("load {}", addr(*a)),
        Inst::LoadNow(_, a) => format!("load now {}", addr(*a)),
        Inst::Store(a, x) => format!("store {}, {}", addr(*a), v(x)),
        Inst::Copy(to, from, n) => format!("copy {}, {}, {n}", addr(*to), addr(*from)),
        Inst::Exit(x, b) => format!("exit {} to b{}", v(x), b.index()),
        Inst::Call(c) => {
            let to = match &c.callee {
                Callee::Func(id) => p.funcs[*id].name.clone(),
                Callee::Addr(a) => v(a),
            };
            let mut out = format!("call {to}({})", vals(&c.args));
            if let Some(b) = c.unwind {
                _ = write!(out, " unwind b{}", b.index());
            }
            if c.guarded {
                out.push_str(" guarded");
            }
            if c.catches {
                out.push_str(" catches");
            }
            if let Some(d) = c.line {
                _ = write!(out, " line {}", d.index());
            }
            out
        }
        Inst::Local(_, n) => format!("local {n}"),
        Inst::Swap(_, a, x) => format!("swap {}, {}", addr(*a), v(x)),
        Inst::Fetch(_, a, x) => format!("fetch.add {}, {}", addr(*a), v(x)),
        Inst::Compare {
            at, expected, new, ..
        } => format!("compare.swap {}, {}, {}", addr(*at), v(expected), v(new)),
        Inst::CompareWide(at, a, b) => {
            format!("compare.swap {}, {}, {}", addr(*at), addr(*a), addr(*b))
        }
        Inst::Fence => "fence".into(),
        Inst::Special(what, _, args) => {
            let what = format!("{what:?}").to_lowercase();
            format!("special {what}({})", vals(args))
        }
        Inst::Vector(what, _, args) => {
            let part = what.part.map_or(String::new(), |n| format!(".{n}"));
            format!("vector {:x}{part}({})", what.code, vals(args))
        }
        Inst::ToVector(_, x) => format!("vector {}", v(x)),
        Inst::Frame(_) => "frame".into(),
        Inst::Syscall(_, n, args) => format!("syscall {n}({})", vals(args)),
    };
    match i.result() {
        Some(r) => format!("{}: {} = {text}", v(&r), kind(f.vals[r])),
        None => text,
    }
}

/// One function.
pub fn func(p: &Program, f: &Func) -> String {
    let params = |vs: &[Val]| {
        let one = |v: &Val| format!("v{}: {}", v.index(), kind(f.vals[*v]));
        vs.iter().map(one).collect::<Vec<_>>().join(", ")
    };
    let mut out = format!("fn {}({})", f.name, params(&f.params));
    if let Some(k) = f.result {
        _ = write!(out, " -> {}", kind(k));
    }
    out.push_str(" {\n");
    for (id, s) in f.slots.iter_enumerated() {
        _ = writeln!(out, "    s{}: {} align {}", id.index(), s.size, s.align);
    }
    for (id, b) in f.blocks.iter_enumerated() {
        let ps = match b.params.is_empty() {
            true => String::new(),
            false => format!("({})", params(&b.params)),
        };
        _ = writeln!(out, "b{}{ps}:", id.index());
        for i in &b.insts {
            _ = writeln!(out, "    {}", inst(p, f, i));
        }
        let term = match &b.term {
            Some(Term::Goto(b, args)) if args.is_empty() => format!("goto b{}", b.index()),
            Some(Term::Goto(b, args)) => format!("goto b{}({})", b.index(), vals(args)),
            Some(Term::Branch(v, a, b)) => {
                let (a, b) = (a.index(), b.index());
                format!("branch v{} ? b{a} : b{b}", v.index())
            }
            Some(Term::Return(Some(v))) => format!("return v{}", v.index()),
            Some(Term::Return(None)) => "return".into(),
            Some(Term::Land(a, b)) => format!("land v{}, v{}", a.index(), b.index()),
            Some(Term::Unreachable) => "unreachable".into(),
            None => "?".into(),
        };
        _ = writeln!(out, "    {term}");
    }
    out.push_str("}\n");
    out
}

/// The whole program.
pub fn print(p: &Program) -> String {
    let mut out = String::new();
    for f in p.funcs.iter().filter(|f| !f.blocks.is_empty()) {
        out.push_str(&func(p, f));
        out.push('\n');
    }
    for (id, d) in p.data.iter_enumerated().filter(|d| !d.1.bytes.is_empty()) {
        _ = write!(out, "data {} = \"{}\"", id.index(), d.bytes.escape_ascii());
        for (at, s) in &d.refs {
            _ = write!(out, ", at {at}: {}", symbol(p, *s));
        }
        out.push('\n');
    }
    for (id, s) in p.statics.iter_enumerated() {
        _ = writeln!(out, "static {}: {} align {}", id.index(), s.size, s.align);
    }
    out
}
