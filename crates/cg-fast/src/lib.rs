//! The fast code generator: LIR to x86-64 machine code, reading each
//! function once from start to end (`docs/internals/specs/lir.md`, calling
//! convention).
//!
//! - [`asm`]: the encoding of instructions.
//! - `divide`: divisions by a constant.
//! - `func`: one function, with its registers.
//! - `regs`: the registers for a whole function, in a release build.

pub mod asm;
mod divide;
mod func;
mod regs;

use base::idx::{Idx, IndexVec};
use base::source::Span;
pub use func::Find;
use lir::{DataId, FuncId, Origin, Program, StaticId, Symbol, Type, TypeId, Var};
use std::rc::Rc;

/// The machine code of a program, before it has an address.
#[derive(Clone, Debug, Default)]
pub struct Code {
    pub text: Vec<u8>,
    pub data: Vec<u8>,
    /// Where execution starts, in `text`.
    pub entry: usize,
    /// The size of the memory that starts with zeros.
    pub zeros: usize,
    /// Places in `text` that need the distance from their end to another
    /// place: four bytes each.
    pub text_uses: Vec<(usize, Place)>,
    /// Places in `data` that need an address: eight bytes each.
    pub data_uses: Vec<(usize, Place)>,
    /// Like `data_uses`, with four bytes each, and added to what is there:
    /// programs are below 2 GB.
    pub short_uses: Vec<(usize, Place)>,
    pub symbols: Vec<Function>,
    /// Where the code comes from: from this offset in `text` on, this place in
    /// the source. `None` for code that belongs to no place.
    pub places: Vec<(usize, Option<Origin>)>,
    /// The types of the variables.
    pub types: IndexVec<TypeId, Type>,
    /// The functions of C libraries that it calls, and the libraries without
    /// that of the system itself.
    pub imports: Vec<Rc<str>>,
    pub libs: Vec<String>,
    /// Where the number of imports is in `data`, before their names.
    pub names: Option<usize>,
}

/// What a debugger knows about a function. It starts with `push rbp` and
/// `mov rbp, rsp`, except for the first one of a program.
#[derive(Clone, Debug, Default)]
pub struct Function {
    pub name: String,
    pub start: usize,
    pub size: usize,
    /// Where it is declared, if a debugger shows its source.
    pub span: Option<Span>,
    /// Its variables, and how to find the address of each one.
    pub vars: Vec<(Var, Option<Vec<Find>>)>,
    /// Where its parameters are in their places, from `start` on.
    pub body: usize,
    /// Where it gives up its frame and returns, from `start` on.
    pub leaves: Vec<usize>,
}

/// An offset in one of the parts.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    Text(usize),
    Data(usize),
    Zeros(usize),
    /// The eight bytes with the address of the import with this number.
    Import(usize),
}

/// Compiles every function. With `release`, it looks at each one as a whole
/// first, to keep values in registers.
pub fn compile(p: &Program, release: bool) -> Code {
    let mut out = Code {
        types: p.types.clone(),
        imports: p.imports.clone(),
        libs: p.libs.clone(),
        ..Code::default()
    };
    let mut at: IndexVec<DataId, usize> = IndexVec::default();
    for d in p.data.iter() {
        out.data.resize(out.data.len().next_multiple_of(16), 0);
        at.push(out.data.len());
        out.data.extend(&d.bytes);
    }
    let mut zeros: IndexVec<StaticId, usize> = IndexVec::default();
    for s in p.statics.iter() {
        let start = out.zeros.next_multiple_of(s.align.max(1) as usize);
        zeros.push(start);
        out.zeros = start + s.size as usize;
    }
    let mut uses = Vec::new();
    let mut starts: IndexVec<FuncId, usize> = IndexVec::default();
    let mut calls = Vec::new();
    let mut limits = Vec::new();
    // Where each call that a panic can pass through ends, its cleanup block
    // and its line.
    let mut sites: Vec<func::Site> = Vec::new();
    for f in p.funcs.iter() {
        if f.blocks.is_empty() {
            // Nothing uses it.
            starts.push(0);
            continue;
        }
        out.text.resize(out.text.len().next_multiple_of(16), 0xcc);
        let start = out.text.len();
        starts.push(start);
        let done = func::compile(f, p.tasks, p.bare.map(|b| b.locals), release);
        calls.extend(done.calls.iter().map(|(n, to)| (start + n, *to)));
        limits.extend(done.limits.iter().map(|n| start + n));
        let site = |s: &func::Site| func::Site {
            after: start + s.after,
            unwind: s.unwind.map(|n| start + n),
            ..*s
        };
        sites.extend(done.sites.iter().map(site));
        uses.extend(done.symbols.iter().map(|(n, s)| (start + n, *s)));
        out.symbols.push(Function {
            name: f.name.clone(),
            start,
            size: done.code.len(),
            span: lir::shown(f),
            vars: f.vars.iter().cloned().zip(done.vars).collect(),
            body: done.body,
            leaves: done.leaves,
        });
        out.places
            .extend(done.places.into_iter().map(|(n, s)| (start + n, s)));
        out.text.extend(done.code);
        out.places.push((out.text.len(), None));
    }
    let mut interrupts: Vec<(Symbol, usize)> = Vec::new();
    if let Some(b) = p.bare {
        let entries: Vec<Symbol> = uses.iter().map(|u| u.1).collect();
        for s in entries {
            let Symbol::Interrupt(f, has_code) = s else {
                continue;
            };
            if interrupts.iter().any(|i| i.0 == s) {
                continue;
            }
            out.text.resize(out.text.len().next_multiple_of(16), 0xcc);
            let start = out.text.len();
            let e = func::interrupt(has_code, release);
            interrupts.push((s, start));
            calls.push((start + e.call, f));
            uses.extend(e.limits.map(|n| (start + n, Symbol::Static(b.locals))));
            // A guarded call without a cleanup block: a panic ends here
            // (`std/runtime/bare.tsr`).
            sites.push(func::Site {
                after: start + e.call + 4,
                unwind: None,
                guarded: true,
                catches: false,
                line: None,
            });
            out.symbols.push(Function {
                name: format!("{{interrupt {}}}", p.funcs[f].name),
                start,
                size: e.code.len(),
                ..Function::default()
            });
            out.text.extend(e.code);
        }
    }
    out.data.resize(out.data.len().next_multiple_of(16), 0);
    let table = out.data.len();
    if uses.iter().any(|u| u.1 == Symbol::Calls) {
        out.data.extend((sites.len() as u64).to_le_bytes());
        for s in sites {
            let parts = [
                (Some(Place::Text(s.after)), 0),
                // The highest bit marks a guarded call.
                (s.unwind.map(Place::Text), (s.guarded as u32) << 31),
                // And here one that stops a panic.
                (s.line.map(|d| Place::Data(at[d])), (s.catches as u32) << 31),
            ];
            for (p, more) in parts {
                if let Some(p) = p {
                    out.short_uses.push((out.data.len(), p));
                }
                out.data.extend(more.to_le_bytes());
            }
        }
    }
    let names = out.data.len();
    if uses.iter().any(|u| u.1 == Symbol::Names) {
        out.names = Some(names);
        let count = out.imports.len();
        let texts = names + 8 + count * 8;
        out.data.extend((count as u64).to_le_bytes());
        out.data.resize(texts, 0);
        for (n, name) in out.imports.iter().enumerate() {
            let at = Place::Data(out.data.len());
            out.data_uses.push((names + 8 + n * 8, at));
            out.data.extend(name.bytes().chain([0]));
        }
    }
    let made = |name: &str, start, size, leaves| Function {
        name: name.into(),
        start,
        size,
        leaves,
        ..Function::default()
    };
    let mut fixed = |s: Symbol, name: &str, (code, leaves): (Vec<u8>, _)| {
        let start = out.text.len().next_multiple_of(16);
        if uses.iter().any(|u| u.1 == s) {
            out.text.resize(start, 0xcc);
            out.symbols.push(made(name, start, code.len(), leaves));
            out.text.extend(code);
        }
        start
    };
    let switch = fixed(Symbol::Switch, "{switch}", func::switch());
    let thread = fixed(Symbol::Thread, "{thread}", func::thread());
    let call_c = fixed(Symbol::CallC, "{call_c}", func::call_c());
    let call_here = fixed(Symbol::CallHere, "{call_here}", func::call_here());
    let c_thread = fixed(Symbol::CThread, "{c_thread}", func::c_thread());
    let signal = fixed(Symbol::Signal, "{signal}", func::signal());
    let halt = fixed(Symbol::Halt, "{halt}", func::halt());
    let place = |s: Symbol| match s {
        Symbol::Data(d) => Place::Data(at[d]),
        Symbol::Static(s) => Place::Zeros(zeros[s]),
        Symbol::Func(f) => Place::Text(starts[f]),
        Symbol::Calls => Place::Data(table),
        Symbol::Names => Place::Data(names),
        Symbol::Switch => Place::Text(switch),
        Symbol::Thread => Place::Text(thread),
        Symbol::CallC => Place::Text(call_c),
        Symbol::CallHere => Place::Text(call_here),
        Symbol::CThread => Place::Text(c_thread),
        Symbol::Signal => Place::Text(signal),
        Symbol::Halt => Place::Text(halt),
        Symbol::Interrupt(..) => {
            let known = interrupts.iter().find(|i| i.0 == s);
            Place::Text(known.map_or(0, |i| i.1))
        }
        Symbol::Import(n) => Place::Import(n as usize),
    };
    out.text_uses = uses.into_iter().map(|(n, s)| (n, place(s))).collect();
    for (id, d) in p.data.iter_enumerated() {
        let refs = d
            .refs
            .iter()
            .map(|(n, s)| (at[id] + *n as usize, place(*s)));
        out.data_uses.extend(refs);
    }
    if let Some(entry) = p.entry {
        // The system jumps here with a stack that is a multiple of 16.
        out.entry = out.text.len();
        if let Some(b) = p.bare {
            // The loader leaves a number in `rdi`. The stack is the program's.
            out.text.extend([0x48, 0x8d, 0x25]); // lea rsp, [rip + …]
            let end = zeros[b.stack] + p.statics[b.stack].size as usize;
            out.text_uses.push((out.text.len(), Place::Zeros(end)));
            out.text.extend([0, 0, 0, 0, 0x31, 0xed, 0xe8]); // xor ebp, ebp; call
        } else {
            // The system leaves a function for the end in `rdx`, or 0.
            out.text.extend([0x31, 0xed]); // xor ebp, ebp
            out.text.extend([0x48, 0x89, 0xd7, 0xe8]); // mov rdi, rdx; call
        }
        calls.push((out.text.len(), entry));
        out.text.extend([0, 0, 0, 0, 0x0f, 0x0b]); // ud2
        let size = out.text.len() - out.entry;
        let start = made("_start", out.entry, size, Vec::new());
        out.symbols.push(start);
    }
    if let Some(f) = p.at_limit {
        let start = out.text.len();
        let (code, call, leaves) = func::limit_reached();
        calls.push((start + call, f));
        out.symbols.push(made("{limit}", start, code.len(), leaves));
        out.text.extend(code);
        for n in limits {
            let distance = start as i64 - (n as i64 + 4);
            out.text[n..n + 4].copy_from_slice(&(distance as i32).to_le_bytes());
        }
    }
    for (n, to) in calls {
        let distance = starts[to] as i64 - (n as i64 + 4);
        out.text[n..n + 4].copy_from_slice(&(distance as i32).to_le_bytes());
    }
    debug_assert!(starts.len() == p.funcs.next_index().index());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use base::source::FileId;
    use lir::{Block, Func, Inst, Kind, Term};

    fn span(lo: u32) -> Span {
        Span::new(FileId::from_usize(0), lo, lo + 1)
    }

    /// Two numbers from two places, and a return from a third one.
    fn program(places: bool) -> Program {
        let mut f = Func {
            name: "f".into(),
            span: places.then(|| span(0)),
            ..Func::default()
        };
        let mut b = Block::default();
        for n in 0..2 {
            let v = f.vals.push(Kind::I64);
            let i = Inst::Const(v, n as u64);
            match places {
                true => b.push(i, span(10 * (n + 1)), &Default::default()),
                false => b.insts.push(i),
            }
        }
        if places {
            b.mark(span(30), &Default::default());
        }
        b.term = Some(Term::Return(None));
        f.blocks.push(b);
        let mut p = Program::default();
        p.entry = Some(p.funcs.push(f));
        p
    }

    #[test]
    fn places_of_the_code() {
        let code = compile(&program(true), false);
        let known = code.places.iter().filter_map(|p| p.1.as_ref());
        let known: Vec<_> = known.map(|p| p.span).collect();
        assert_eq!(known, [0, 10, 20, 30].map(span));
        assert!(code.places.is_sorted_by_key(|p| p.0));
        // The code after the function belongs to nothing.
        assert_eq!(code.places.last().map(|p| p.1.is_none()), Some(true));
    }

    #[test]
    fn places_change_no_code() {
        for release in [false, true] {
            let text = |places| compile(&program(places), release).text;
            assert_eq!(text(true), text(false));
        }
    }
}
