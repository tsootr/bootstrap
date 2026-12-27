//! Programs without an operating system: what the target lacks (`E1906`),
//! the functions that the program supplies (`E1907`), and the capabilities that
//! nothing provides (`E1001`)
//! (`https://github.com/tsootr/reference/blob/main/system-layer.md`, programs without an
//! operating system).
//!
//! Only code that the program can reach counts, so this looks at its LIR.

use base::diag::{Diagnostic, codes};
use base::idx::Idx;
use base::source::Span;
use comptime::Machine;
use db::Db;
use lir::{Callee, FuncId, Inst, Program, Special, Symbol};
use resolve::manifest::Image;
use resolve::{PackageManifest, Pkg};
use sir::FnRef;
use std::collections::VecDeque;
use types::supplies::{Supplied, What};
use types::{ItemRef, Ty};

/// The name of the target.
pub const NONE_X64: &str = "none-x64";

/// What a program can't do on the target, by the function that does it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Lacks {
    Tasks,
    /// A system call.
    System,
    C,
    /// Memory, which nothing supplies.
    Memory,
}

/// `E0125` and `E1901`: whether the program that starts with `main` can be
/// one without an operating system, and what it supplies.
pub fn program(db: &Db, main: &FnRef) -> Result<(Image, Supplied), Vec<Diagnostic>> {
    let Some(f) = sir::declare(db, main) else {
        return Err(Vec::new());
    };
    let pkg = match main {
        FnRef::Item(ItemRef {
            pkg: Pkg::Local(n), ..
        }) => *n,
        _ => 0,
    };
    let manifest = &db.get::<PackageManifest>(&pkg).manifest;
    if !manifest.system_code {
        let msg = format!("a program for `{NONE_X64}` needs a package with system code");
        let help = "add `code = true` to the section `[system]` of `tsootr.toml`";
        return Err(vec![
            Diagnostic::error(codes::E1901, f.span, msg).help(help),
        ]);
    }
    if f.params > 0 || f.ret != Ty::NEVER || f.fails != Ty::NEVER {
        let msg = format!("the `main` of a program for `{NONE_X64}` takes nothing and never ends");
        return Err(vec![
            Diagnostic::error(codes::E0125, f.span, msg).help("write `fn main() -> Never`"),
        ]);
    }
    let supplied = types::supplies::of_program(db, pkg, f.span)?;
    Ok((manifest.image, supplied))
}

/// How a function was reached: from which one, and the place there.
type From = Option<(FuncId, Option<Span>)>;

struct Reached {
    from: Vec<Option<From>>,
    /// In the order they were found, the nearest first.
    all: Vec<FuncId>,
}

impl Reached {
    /// Every function that code beginning with `roots` can reach, without
    /// going into `end`.
    fn new(p: &Program, roots: impl IntoIterator<Item = FuncId>, end: Option<FuncId>) -> Reached {
        let mut r = Reached {
            from: vec![None; p.funcs.len()],
            all: Vec::new(),
        };
        let mut seen = vec![false; p.data.len()];
        let mut work: VecDeque<(FuncId, From)> = roots.into_iter().map(|f| (f, None)).collect();
        while let Some((id, from)) = work.pop_front() {
            if r.from[id.index()].is_some() || Some(id) == end {
                continue;
            }
            r.from[id.index()] = Some(from);
            r.all.push(id);
            for (i, span) in insts(&p.funcs[id]) {
                let mut symbols: Vec<Symbol> = match i {
                    Inst::Symbol(_, s) => vec![*s],
                    Inst::Call(c) => match c.callee {
                        Callee::Func(f) => vec![Symbol::Func(f)],
                        _ => Vec::new(),
                    },
                    _ => Vec::new(),
                };
                while let Some(s) = symbols.pop() {
                    match s {
                        Symbol::Func(f) if is_list(p, id, f) => {}
                        Symbol::Func(f) | Symbol::Interrupt(f, _) => {
                            work.push_back((f, Some((id, span))));
                        }
                        Symbol::Data(d) if !std::mem::replace(&mut seen[d.index()], true) => {
                            symbols.extend(p.data[d].refs.iter().map(|r| r.1));
                        }
                        _ => {}
                    }
                }
            }
        }
        r
    }

    /// The functions from the first one to `id`, each with the place where it
    /// calls the next one.
    fn path(&self, id: FuncId) -> Vec<(FuncId, Option<Span>)> {
        let mut out = vec![(id, None)];
        let mut at = id;
        while let Some(Some((from, span))) = self.from[at.index()] {
            out.push((from, span));
            at = from;
        }
        out.reverse();
        out
    }
}

/// Whether `f` is called for a list of values to destroy
/// (`std/runtime/steps.tsr`), which is on the heap. The functions that the
/// program supplies never use one, and a program without a heap neither: only
/// a long array always has one.
fn is_list(p: &Program, caller: FuncId, f: FuncId) -> bool {
    match p.funcs[f].name.as_str() {
        "std/runtime.push_step" => true,
        "std/runtime.destroy_from" => !p.funcs[caller].name.starts_with("{drop ["),
        _ => false,
    }
}

/// The instructions of a function, each with its place in the source.
fn insts(f: &lir::Func) -> impl Iterator<Item = (&Inst, Option<Span>)> {
    f.blocks.iter().flat_map(|b| {
        b.insts.iter().enumerate().map(|(n, i)| {
            let before = b.places.partition_point(|p| p.0 as usize <= n);
            let at = before.checked_sub(1).map(|p| b.places[p].1.span);
            (i, at)
        })
    })
}

/// What a function does that the target lacks.
fn lacks(p: &Program, id: FuncId, has_pages: bool) -> Option<(Lacks, Option<Span>)> {
    let f = &p.funcs[id];
    match f.name.strip_prefix("std/runtime.") {
        // Every task has a scope.
        Some("open_scope") => return Some((Lacks::Tasks, None)),
        Some("allocate") if !has_pages => return Some((Lacks::Memory, None)),
        _ => {}
    }
    insts(f).find_map(|(i, at)| match i {
        Inst::Symbol(_, Symbol::Import(_)) => Some((Lacks::C, at)),
        // The runtime also has code that calls the functions of C.
        Inst::Syscall(..) | Inst::Symbol(_, Symbol::CallC | Symbol::CallHere) => {
            Some((Lacks::System, at))
        }
        _ => None,
    })
}

/// The errors of a program without an operating system.
pub fn check(m: &Machine<'_>, mono: &mono::Program, p: &Program) -> Vec<Diagnostic> {
    let Some(bare) = m.bare.clone() else {
        return Vec::new();
    };
    let main = &mono.funcs[mono.main].code.f;
    let mut out: Vec<Diagnostic> = sir::required_at(m.db, main)
        .into_iter()
        .map(|(cap, at)| {
            let msg = format!(
                "nothing provides `{}` here: `{NONE_X64}` has no system",
                cap.name
            );
            let help = format!(
                "call it inside a `using {} = …` with an implementation of the program",
                cap.name
            );
            Diagnostic::error(codes::E1001, at, msg).help(help)
        })
        .collect();
    // Code of the program itself, with a place in its source.
    let is_own = |id: FuncId| {
        let known = id.index() < mono.funcs.len();
        known && !mono.funcs[mono::FuncId::from_usize(id.index())].code.std
    };
    let name = |id: FuncId| {
        let name = p.funcs[id].name.as_str();
        // `std/prelude.sleep`, and the types of a copy.
        name.rsplit_once('/')
            .map_or(name, |(_, n)| n.split_once('.').map_or(n, |n| n.1))
    };
    // The last call out of the program's own code, and how it got there.
    let explain = |r: &Reached, id: FuncId| {
        let path = r.path(id);
        let last = path.iter().rposition(|(f, _)| is_own(*f));
        let last = last.unwrap_or(0);
        let own: Vec<String> = path[..=last]
            .iter()
            .filter(|(f, _)| is_own(*f))
            .map(|(f, _)| format!("`{}`", name(*f)))
            .collect();
        let calls = match own.len() {
            0 | 1 => None,
            _ => Some(format!("the calls: {}", own.join(", "))),
        };
        let called = path.get(last + 1).map(|(f, _)| name(*f).to_string());
        (path[last].1.unwrap_or(main.span), called, calls)
    };
    let roots = || p.entry.into_iter().chain(p.at_limit);
    let has_pages = bare.supplied.pages.is_some();
    let all = Reached::new(p, roots(), None);
    let mut known: Vec<Span> = Vec::new();
    let mut scopes: Vec<Span> = Vec::new();
    for id in all.all.iter().copied() {
        let Some((what, place)) = lacks(p, id, has_pages) else {
            continue;
        };
        let (mut at, called, calls) = explain(&all, id);
        if let Some(place) = place.filter(|_| called.is_none() && is_own(id)) {
            at = place;
        }
        // One cause has many functions of the runtime behind it, and a scope
        // has those of its tasks.
        let within = |s: &Span| s.file == at.file && s.lo <= at.lo && at.hi <= s.hi;
        if known.contains(&at) || scopes.iter().any(within) {
            continue;
        }
        if what == Lacks::Tasks {
            scopes.push(at);
        }
        known.push(at);
        let msg = match (what, called) {
            (Lacks::Tasks, _) => format!("`{NONE_X64}` has no tasks"),
            (Lacks::C, _) => format!("`{NONE_X64}` has no C functions"),
            (Lacks::Memory, _) => "this allocates memory, and the program supplies none".into(),
            (Lacks::System, Some(f)) if !is_own(id) => {
                format!("`{f}` needs an operating system, and `{NONE_X64}` has none")
            }
            (Lacks::System, _) => format!("`{NONE_X64}` has no system calls"),
        };
        let mut d = Diagnostic::error(codes::E1906, at, msg);
        if let Some(calls) = calls {
            d = d.note(calls);
        }
        if what == Lacks::Memory {
            d = d.help("supply pages with a function that has `@supplies(pages)`");
        }
        out.push(d);
    }
    let supplied = [
        (What::Pages, bare.supplied.pages.as_ref()),
        (What::Panic, Some(&bare.supplied.panic)),
    ];
    let of = |f: &FnRef| {
        let mut all = mono.funcs.iter_enumerated();
        let found = all.find(|g| g.1.code.f.id == *f && g.1.captured.is_none());
        found.map(|(id, f)| (FuncId::from_usize(id.index()), f))
    };
    let shows = of(&bare.supplied.panic).map(|f| f.0);
    for (what, f) in supplied {
        let Some((id, f)) = f.and_then(of) else {
            continue;
        };
        // What the other function does has its own errors.
        let end = shows.filter(|_| what == What::Pages);
        let r = Reached::new(p, [id], end);
        let allocates = |f: &&FuncId| p.funcs[**f].name == "std/runtime.allocate";
        let Some(found) = r.all.iter().find(allocates) else {
            continue;
        };
        let (at, _, calls) = explain(&r, *found);
        let why = match what {
            What::Pages => "supplies the memory, so it can't allocate any",
            What::Panic => "reports panics, so it can't allocate memory: there may be none left",
        };
        let msg = format!("`{}` {why}", f.code.name);
        let mut d = Diagnostic::error(codes::E1907, at, msg);
        if let Some(calls) = calls {
            d = d.note(calls);
        }
        out.push(d);
    }
    // Without memory, an allocation is an error everywhere.
    let mut entered: Vec<FuncId> = Vec::new();
    for id in all.all.iter().filter(|_| has_pages) {
        for (i, _) in insts(&p.funcs[*id]) {
            if let Inst::Symbol(_, Symbol::Interrupt(f, _)) = i
                && !entered.contains(f)
            {
                entered.push(*f);
            }
        }
    }
    for f in entered {
        let r = Reached::new(p, [f], shows);
        let allocates = |f: &&FuncId| p.funcs[**f].name == "std/runtime.allocate";
        let Some(found) = r.all.iter().find(allocates) else {
            continue;
        };
        let (at, _, calls) = explain(&r, *found);
        let msg = format!(
            "`{}` can't allocate, because an interrupt enters it",
            name(f)
        );
        let mut d = Diagnostic::error(codes::E1908, at, msg);
        if let Some(calls) = calls {
            d = d.note(calls);
        }
        out.push(d);
    }
    out
}

/// `E1906`: `sys.start_value()` in a program with an operating system.
pub fn start_value(db: &Db, p: &mono::Program) -> Vec<Diagnostic> {
    let is_it = |id: &FnRef| {
        matches!(id, FnRef::Item(i) if &*i.name == "start_value"
            && types::system::is_sys(db, i.pkg, i.module))
    };
    let mut out = Vec::new();
    for f in p.funcs.iter().filter(|f| !f.code.std) {
        for i in f.code.f.blocks.iter().flat_map(|b| &b.insts) {
            if let Some(mono::Called::Func(id)) = i.result.and_then(|r| f.calls.get(&r))
                && is_it(&p.funcs[*id].code.f.id)
            {
                let msg = "only a program without an operating system has a start value";
                let help = format!("build it with `--target {NONE_X64}`");
                out.push(Diagnostic::error(codes::E1906, i.span, msg).help(help));
            }
        }
    }
    out
}

/// `E1906`: the instructions that a system refuses, in a program that has one.
pub fn instructions(mono: &mono::Program, p: &Program) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let main = mono.funcs[mono.main].code.f.span;
    for f in p.funcs.iter() {
        for (i, at) in insts(f) {
            let refused = match i {
                Inst::Special(what, ..) => *what != Special::Cpuid,
                Inst::Symbol(_, s) => matches!(s, Symbol::Halt | Symbol::Interrupt(..)),
                _ => false,
            };
            if refused {
                let msg = match i {
                    Inst::Symbol(_, Symbol::Interrupt(..)) => {
                        "in a program with an operating system, no interrupt enters a function"
                    }
                    _ => {
                        "a program with an operating system can't use this instruction of the \
                         processor"
                    }
                };
                let help = format!("build it with `--target {NONE_X64}`");
                let at = at.or(f.span).unwrap_or(main);
                out.push(Diagnostic::error(codes::E1906, at, msg).help(help));
            }
        }
    }
    out
}
