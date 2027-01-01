//! From the SIR of concrete types to LIR.

use crate::builtin::small_float;
use crate::context::Context;
use crate::debug::{self, Alive, Types};
use crate::ir::*;
pub(crate) use crate::layout::inner;
use crate::layout::{
    LIST_LEN, LIST_ROOM, Layout, Layouts, STR_LEN, STR_OWNER, inner_value, is_wide, kind,
};
use crate::projection::{self, Part, Rest, is_projection, split};
use base::hash::FastMap;
use base::idx::{Idx, IndexVec};
use base::source::Span;
use comptime::Machine;
use comptime::run::{Code, Contracts, Line};
use comptime::tasks::Clock;
use comptime::unwind::clause_at;
use comptime::value::Value;
use mono::Called;
use resolve::Pkg;
use sir::{Arg, Base, Const, LocalId, Op, Place, Proj, ValueId, ValueKind};
use std::rc::Rc;
use types::{Convention, Scalar, Ty, TyKind, display, pool};

/// A part of the program that compiled code doesn't support yet.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Refused {
    pub what: String,
    pub span: Span,
    /// The function that uses it.
    pub within: Rc<str>,
}

/// Whether it starts with the address of its items, their number and the
/// room, as an `OwnItems` does too: the next item follows, which is the first.
fn is_list(i: &types::ItemRef) -> bool {
    i.pkg == Pkg::Std && matches!(&*i.name, "List" | "OwnItems")
}

/// The items of a list in the order of memory. The interpreter keeps those of
/// an `OwnItems` in reverse.
fn in_memory(i: &types::ItemRef, vs: &[Value]) -> Vec<Value> {
    match &*i.name {
        "OwnItems" => vs.iter().rev().cloned().collect(),
        _ => vs.to_vec(),
    }
}

/// Why a function isn't lowered.
pub(crate) type Stop = (String, Span);

/// The LIR of a program, or everything in it that isn't supported yet.
pub fn lower(m: &mut Machine<'_>, p: &mono::Program) -> Result<Program, Vec<Refused>> {
    let mut out = Program::default();
    let mut refused = Vec::new();
    // The functions keep their numbers. The others come after them.
    let entry = FuncId::from_usize(p.funcs.len());
    // Its own first stack, and what other programs have for each thread.
    let bare = m.bare.as_ref().map(|b| {
        let slot = |size| Slot { size, align: 4096 };
        (slot(b.image.stack as u32), slot(LOCALS))
    });
    let mut cx = Cx {
        m,
        p,
        layouts: Layouts::new(p.provided.clone()),
        types: Types::default(),
        data: IndexVec::default(),
        texts: FastMap::default(),
        tables: FastMap::default(),
        entry,
        statics: match &bare {
            Some(b) => vec![(None, b.0), (None, b.1)],
            None => Vec::new(),
        },
        locals: Vec::new(),
        glue: Vec::new(),
        imports: Vec::new(),
        shares: false,
    };
    let mut add = |out: &mut Program, found: Result<Func, Stop>, within: &Rc<str>| {
        out.funcs.push(found.unwrap_or_else(|(what, span)| {
            refused.push(Refused {
                what,
                span,
                within: within.clone(),
            });
            Func::default()
        }));
    };
    for (id, f) in p.funcs.iter_enumerated() {
        add(&mut out, cx.func(id, Part::First), &f.code.name);
    }
    let main = &p.funcs[p.main].code;
    add(&mut out, cx.without_source(|l| l.entry(main)), &main.name);
    let mut next = 0;
    while let Some(g) = cx.glue.get(next).copied() {
        if let Glue::Rest(id) = g {
            add(&mut out, cx.func(id, Part::Second), &p.funcs[id].code.name);
            next += 1;
            continue;
        }
        let like = match g {
            Glue::Forward(n) => cx.any_method(n).map(|id| {
                let f = &out.funcs[func_id(id)];
                (f.params.iter().map(|p| f.vals[*p]).collect(), f.result)
            }),
            _ => None,
        };
        let f = cx.without_source(|l| match g {
            Glue::Drop(ty) => l.drop_body(ty),
            Glue::Env(id) => l.drop_env(id),
            Glue::Parts(ty) => l.drop_inside(ty),
            Glue::Kept(ty) => l.drop_kept(ty),
            Glue::Spread(ty, whole) => l.spread_body(ty, whole),
            Glue::Provided(listed) => l.drop_provided(listed),
            Glue::LastProvided => l.spread_provided(),
            Glue::Any(ty) => l.any_body(ty),
            Glue::Links(listed) => l.drop_links(listed),
            Glue::Rest(_) => Ok(()),
            Glue::Forward(n) => l.forward(n, like),
            Glue::C(n) => l.around_c(n),
        });
        add(&mut out, f, &"drop".into());
        next += 1;
    }
    if !refused.is_empty() {
        return Err(refused);
    }
    out.data = cx.data;
    out.types = cx.types.all;
    out.statics = cx.statics.into_iter().map(|s| s.1).collect();
    out.imports = cx.imports;
    let shares = cx.shares;
    out.libs = p.libs.clone();
    out.bare = bare.map(|_| Bare {
        stack: StaticId::from_usize(0),
        locals: StaticId::from_usize(1),
    });
    out.entry = Some(entry);
    let helper = |name: &str| p.helpers.get(name).map(|id| func_id(*id));
    out.at_limit = helper("at_limit");
    out.go_on = helper("go_on");
    out.broken_contract = helper("broken_contract");
    out.clause_panicked = helper("clause_panicked");
    let used = leave_out(&mut out);
    let start = p.helpers.get("start_task").map(|id| func_id(*id));
    out.tasks = shares || start.is_some_and(|f| used[f.index()]);
    Ok(out)
}

/// Empties the functions that nothing uses, and says which ones are used.
/// They keep their numbers.
pub fn leave_out(p: &mut Program) -> Vec<bool> {
    let mut used = vec![false; p.funcs.len()];
    let mut seen = vec![false; p.data.len()];
    let roots = p.entry.into_iter().chain(p.at_limit);
    let mut work: Vec<Symbol> = roots.map(Symbol::Func).collect();
    while let Some(s) = work.pop() {
        match s {
            Symbol::Func(f) | Symbol::Interrupt(f, _)
                if !std::mem::replace(&mut used[f.index()], true) =>
            {
                for i in p.funcs[f].blocks.iter().flat_map(|b| &b.insts) {
                    match i {
                        Inst::Symbol(_, s) => work.push(*s),
                        Inst::Call(c) => {
                            if let Callee::Func(f) = c.callee {
                                work.push(Symbol::Func(f));
                            }
                            work.extend(c.line.map(Symbol::Data));
                        }
                        _ => {}
                    }
                }
            }
            Symbol::Data(d) if !std::mem::replace(&mut seen[d.index()], true) => {
                work.extend(p.data[d].refs.iter().map(|r| r.1));
            }
            _ => {}
        }
    }
    for (f, _) in p.funcs.iter_mut().zip(&used).filter(|f| !f.1) {
        *f = Func::default();
    }
    for (d, _) in p.data.iter_mut().zip(seen).filter(|d| !d.1) {
        *d = Data::default();
    }
    used
}

/// A function that no source gives.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Glue {
    /// Destroys a value of a type.
    Drop(Ty),
    /// Adds the steps that destroy a value of a deep type to a list, or only
    /// those for its parts, without its own `drop`.
    Spread(Ty, bool),
    /// Destroys what a closure captured, like `Any`.
    Env(mono::FuncId),
    /// Destroys the parts of a value that also keeps implementations.
    Parts(Ty),
    /// Ends the holds of a value on the implementations that it keeps.
    Kept(Ty),
    /// Ends one hold on an implementation of a capability. With `true`, what
    /// is left to do goes to a list.
    Provided(bool),
    /// Adds the steps that destroy an implementation.
    LastProvided,
    /// Ends the links of a closure, or adds the steps that do.
    Links(bool),
    /// Destroys a value of a deep type: with a list of steps if it gets one.
    Any(Ty),
    /// What a `subscript` does after its `yield`.
    Rest(mono::FuncId),
    /// Calls the method with this number of the `dyn` value that it gets.
    Forward(u32),
    /// Calls the C function with this number.
    C(u32),
}

pub(crate) struct Cx<'m, 'a> {
    pub m: &'m mut Machine<'a>,
    pub p: &'m mono::Program,
    pub layouts: Layouts,
    pub types: Types,
    pub data: IndexVec<DataId, Data>,
    texts: FastMap<Data, DataId>,
    /// The tables of the types that become `dyn` values.
    pub tables: FastMap<Ty, DataId>,
    entry: FuncId,
    /// The memory that exists once, with its type if `static_of` made it.
    statics: Vec<(Option<Ty>, Slot)>,
    /// The memory of each thread: the types, where each one starts, and where
    /// it ends.
    locals: Vec<(Ty, u32, u32)>,
    /// These functions come after the entry.
    glue: Vec<Glue>,
    /// The functions of C libraries that are called.
    imports: Vec<Rc<str>>,
    /// System code outside the standard library uses atomics, maybe with
    /// threads that only it knows.
    pub shares: bool,
}

/// The functions of the program come first.
pub(crate) fn func_id(id: mono::FuncId) -> FuncId {
    FuncId::from_usize(id.index())
}

/// Where a value of SIR is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Loc {
    /// It has no bytes.
    None,
    Val(Val),
    Mem(Addr),
}

pub(crate) struct Lower<'c, 'm, 'a> {
    pub cx: &'c mut Cx<'m, 'a>,
    pub src: &'c mono::Func,
    pub f: Func,
    pub cur: BlockId,
    vals: Vec<Option<Loc>>,
    pub(crate) locals: Vec<Addr>,
    /// The way to each variable that a closure captured.
    pub(crate) captured: Vec<Vec<Find>>,
    /// The variables that a debugger shows, as [`Func::vars`] has them.
    pub(crate) shown: Vec<LocalId>,
    /// Those that have a value now, by their positions.
    pub(crate) vars: Rc<[u32]>,
    blocks: Vec<BlockId>,
    pub(crate) context: Context,
    /// The address for a result that isn't a scalar.
    result: Option<Val>,
    /// The blocks that report a panic, by their message, the block where it
    /// goes on, and the line.
    traps: FastMap<(String, Option<BlockId>, Option<DataId>), BlockId>,
    /// The blocks where a panic in a clause goes first, by the number of the
    /// clause and the block where the panic goes on.
    in_clauses: FastMap<(usize, Option<BlockId>), BlockId>,
    pub span: Span,
    /// What a panic does at last, in a function that has to end something.
    last: Option<BlockId>,
    /// Where a panic of the next calls goes on.
    pub unwind: Option<BlockId>,
    /// The next calls are guarded: `unwind` is where they land.
    pub guarding: bool,
    /// `unwind` is where the next calls stop a panic.
    pub catching: bool,
    /// The function with the results that guarded calls have themselves.
    pub bare: Option<Rc<sir::Function>>,
    /// The line of the last place that had one.
    line: Option<(Span, DataId)>,
    /// The function isn't in any source.
    in_glue: bool,
    /// The function is a `subscript` that goes on after its `yield`.
    pub(crate) rest: Option<Rest>,
    /// The open accesses to what such a `subscript` lends: its function, and
    /// where the address of its memory is.
    pub(crate) projections: FastMap<ValueId, (mono::FuncId, Addr)>,
    /// The function is a `subscript`.
    lends: bool,
}

impl Cx<'_, '_> {
    /// The memory for the one `ty` of the process, with the largest alignment
    /// that a call asks for.
    pub fn static_of(&mut self, ty: Ty, l: &Layout) -> StaticId {
        let known = self.statics.iter().position(|s| s.0 == Some(ty));
        let at = known.unwrap_or_else(|| {
            let (size, align) = (l.size, l.align);
            self.statics.push((Some(ty), Slot { size, align }));
            self.statics.len() - 1
        });
        let slot = &mut self.statics[at].1;
        slot.align = slot.align.max(l.align);
        StaticId::from_usize(at)
    }

    /// Where the one `ty` of each thread is in its memory.
    pub fn local_of(&mut self, ty: Ty, l: &Layout) -> u32 {
        if let Some(found) = self.locals.iter().find(|s| s.0 == ty) {
            return found.1;
        }
        // The limit of the stack, and the address of this memory. A program
        // without an operating system has two other numbers of the running
        // stack there (`std/runtime/bare.tsr`).
        let end = self.locals.last().map_or(24, |s| s.2);
        let start = end.next_multiple_of(l.align.max(1));
        assert!(start + l.size <= LOCALS, "the threads need more memory");
        self.locals.push((ty, start, start + l.size));
        start
    }

    /// The number of the function `name` of a C library.
    pub fn import(&mut self, name: &str) -> u32 {
        let known = self.imports.iter().position(|i| **i == *name);
        known.unwrap_or_else(|| {
            self.imports.push(name.into());
            self.imports.len() - 1
        }) as u32
    }

    pub fn glue(&mut self, g: Glue) -> FuncId {
        let known = self.glue.iter().position(|t| *t == g);
        let at = known.unwrap_or_else(|| {
            self.glue.push(g);
            self.glue.len() - 1
        });
        FuncId::from_usize(self.entry.index() + 1 + at)
    }

    fn without_source(
        &mut self,
        f: impl FnOnce(&mut Lower<'_, '_, '_>) -> Result<(), Stop>,
    ) -> Result<Func, Stop> {
        // No code of the program is lowered with it.
        let src = &self.p.funcs[self.p.main];
        let span = src.code.f.span;
        let mut l = Lower::new(self, src, String::new(), 0, span);
        l.in_glue = true;
        l.f.checked = true;
        f(&mut l)?;
        Ok(l.done())
    }

    fn constant(&mut self, d: Data) -> DataId {
        if let Some(id) = self.texts.get(&d) {
            return *id;
        }
        let id = self.data.push(d.clone());
        self.texts.insert(d, id);
        id
    }

    fn text(&mut self, bytes: &[u8]) -> DataId {
        self.constant(bytes.to_vec().into())
    }

    fn func(&mut self, id: mono::FuncId, part: Part) -> Result<Func, Stop> {
        let src = &self.p.funcs[id];
        let code = src.code.clone();
        let sir = &code.f;
        let name = code.name.to_string();
        let mut l = Lower::new(self, src, name, sir.values.len(), sir.span);
        l.f.span = Some(sir.span);
        l.cur = l.f.blocks.push(Block::default());
        // The runtime uses the room below the limit.
        l.f.checked = !code.name.starts_with("std/runtime.") && !code.name.starts_with("std/sys.");
        l.lends = is_projection(sir);
        l.start(id, sir)?;
        l.name_variables(sir);
        let order = order(sir, &src.live);
        let rare = sir.rare_blocks();
        let alive = (!l.shown.is_empty()).then(|| Alive::new(sir, &order));
        for id in order {
            let b = &sir.blocks[id];
            l.cur = l.blocks[id.index()];
            l.f.blocks[l.cur].rare = rare[id.index()];
            let first = l.f.blocks.len();
            // Most instructions become one or two.
            l.f.blocks[l.cur].insts.reserve(b.insts.len() * 2);
            let mut set = alive.as_ref().map(|a| a.at(id));
            for (n, i) in b.insts.iter().enumerate() {
                if let Some(set) = &mut set {
                    if n > 0 {
                        debug::step(sir, &b.insts[n - 1].op, set);
                    }
                    l.alive(set);
                }
                l.span = i.span;
                l.unwind = i.cleanup.map(|b| l.blocks[b.index()]).or(l.last);
                if !sir.clauses.is_empty()
                    && i.op.can_panic()
                    && !matches!(i.op, sir::Op::Violated(..))
                    && let Some(n) = clause_at(&code, i.span)
                        .and_then(|c| sir.clauses.iter().position(|o| std::ptr::eq(o, c)))
                {
                    l.unwind = Some(l.in_clause(&sir.clauses[n], n)?);
                }
                l.inst(sir, i)?;
            }
            l.unwind = None;
            if let (Some(set), Some(last)) = (&mut set, b.insts.last()) {
                debug::step(sir, &last.op, set);
                l.alive(set);
            }
            match &b.term {
                Some(sir::Term::Resume) if let Some(last) = l.last => {
                    l.end(Term::Goto(last, Vec::new()));
                }
                Some(t) => l.term(sir, t)?,
                None => return l.refuse("a block without an end"),
            }
            for n in first..l.f.blocks.len() {
                l.f.blocks[BlockId::from_usize(n)].rare = rare[id.index()];
            }
        }
        for b in l.in_clauses.values() {
            l.f.blocks[*b].rare = true;
        }
        l.place_variables(sir);
        let (rest, lends) = (l.rest.take(), l.lends);
        let mut f = l.done();
        match rest {
            Some(rest) => f = split(f, rest, part),
            None if lends => projection::leave_out(&mut f),
            None => {}
        }
        Ok(f)
    }
}

/// The blocks that can run, each after those that every way to it goes
/// through.
fn order(sir: &sir::Function, live: &[bool]) -> Vec<sir::BlockId> {
    let mut seen = vec![false; sir.blocks.len()];
    let mut out = Vec::new();
    // A block comes back, marked, when those after it are done.
    let mut work = vec![(sir::BlockId::from_usize(sir::ENTRY), false)];
    while let Some((b, done)) = work.pop() {
        if done {
            out.push(b);
            continue;
        }
        if !live[b.index()] || std::mem::replace(&mut seen[b.index()], true) {
            continue;
        }
        work.push((b, true));
        if let Some(t) = &sir.blocks[b].term {
            t.each_target(&mut |to, _| work.push((to, false)));
        }
        let insts = sir.blocks[b].insts.iter();
        work.extend(insts.filter_map(|i| i.cleanup).map(|to| (to, false)));
    }
    out.reverse();
    out
}

/// The bits of a scalar.
fn bits(v: &Value, s: Scalar) -> Option<u64> {
    Some(match v {
        Value::Int(i) if s.is_float() => float_bits(*i as f64, s),
        Value::Int(i) => *i as u64 & mask(s),
        Value::Bool(b) => *b as u64,
        Value::Float(x) => float_bits(*x, s),
        _ => return None,
    })
}

/// The bits that a whole number of this type has.
fn mask(s: Scalar) -> u64 {
    match s.size() {
        8.. => u64::MAX,
        n => (1 << (n * 8)) - 1,
    }
}

fn float_bits(x: f64, s: Scalar) -> u64 {
    match s {
        Scalar::Float32 => (x as f32).to_bits() as u64,
        _ => match small_float(s) {
            Some(_) => comptime::builtin::num::small_bits(x, s),
            None => x.to_bits(),
        },
    }
}

impl<'c, 'm, 'a> Lower<'c, 'm, 'a> {
    fn new(
        cx: &'c mut Cx<'m, 'a>,
        src: &'c mono::Func,
        name: String,
        values: usize,
        span: Span,
    ) -> Self {
        Lower {
            cx,
            src,
            f: Func {
                name,
                ..Func::default()
            },
            cur: BlockId::from_usize(0),
            vals: vec![None; values],
            locals: Vec::new(),
            captured: Vec::new(),
            shown: Vec::new(),
            vars: Rc::default(),
            blocks: Vec::new(),
            context: Context::default(),
            result: None,
            traps: FastMap::default(),
            in_clauses: FastMap::default(),
            span,
            last: None,
            unwind: None,
            guarding: false,
            catching: false,
            bare: None,
            line: None,
            in_glue: false,
            rest: None,
            projections: FastMap::default(),
            lends: false,
        }
    }
}

impl Lower<'_, '_, '_> {
    pub fn refuse<T>(&self, what: impl Into<String>) -> Result<T, Stop> {
        Err((what.into(), self.span))
    }

    // ---- Building -----------------------------------------------------------

    pub fn emit(&mut self, i: Inst) {
        let b = &mut self.f.blocks[self.cur];
        match self.in_glue {
            true => b.insts.push(i),
            false => b.push(i, self.span, &self.vars),
        }
    }

    /// The function. Nothing goes to the blocks that have no end.
    fn done(mut self) -> Func {
        for b in self.f.blocks.iter_mut() {
            b.term.get_or_insert(Term::Unreachable);
            b.insts.shrink_to_fit();
            b.places.shrink_to_fit();
        }
        self.f
    }

    /// A call at the current place of the program.
    pub fn call(&mut self, result: Option<Val>, callee: Callee, args: Vec<Val>) {
        let line = self.line();
        self.emit(Inst::Call(Call {
            result,
            callee,
            args,
            unwind: self.unwind,
            guarded: self.guarding && self.unwind.is_some(),
            catches: self.catching,
            line,
        }));
    }

    /// The line of the current place in a backtrace, which leaves out the
    /// standard library.
    fn line(&mut self) -> Option<DataId> {
        let code = &self.src.code;
        // Only the reports of contracts use a line in the standard library.
        let hidden = code.std;
        if self.in_glue || hidden && clause_at(code, self.span).is_none() {
            return None;
        }
        if let Some((span, id)) = self.line
            && span == self.span
        {
            return Some(id);
        }
        let line = Line {
            span: resolve::generated::origin(self.cx.m.db, self.span),
            name: self.src.code.name.clone(),
        };
        let mut text = self.cx.m.line(&line);
        if self.cx.m.bare.is_some() {
            // As it is in a report, which nothing copies.
            text.insert_str(0, "  ");
        }
        let len = text.len() as u64 | (hidden as u64) << 63;
        let mut bytes = len.to_le_bytes().to_vec();
        bytes.extend(text.bytes());
        let id = self.cx.text(&bytes);
        self.line = Some((self.span, id));
        Some(id)
    }

    /// Calls a function of `std/runtime`.
    pub fn helper(
        &mut self,
        name: &'static str,
        result: Option<Val>,
        args: Vec<Val>,
    ) -> Result<(), Stop> {
        let Some(id) = self.cx.p.helpers.get(name) else {
            return self.refuse(format!("the function `{name}` of the runtime"));
        };
        self.call(result, Callee::Func(func_id(*id)), args);
        Ok(())
    }

    /// The block that makes a panic in this clause a violation of it (R1747).
    /// The panic goes on where it would without it.
    fn in_clause(&mut self, c: &sir::Clause, n: usize) -> Result<BlockId, Stop> {
        let key = (n, self.unwind);
        if let Some(b) = self.in_clauses.get(&key) {
            return Ok(*b);
        }
        let at = self.pad();
        let back = std::mem::replace(&mut self.cur, at);
        self.unwind = None;
        let text = self.text_at(&c.text);
        let args = self.blaming(text, c.blame);
        self.helper("clause_panicked", None, args)?;
        match key.1 {
            Some(b) => self.end(Term::Goto(b, Vec::new())),
            None => self.resume()?,
        }
        (self.cur, self.unwind) = (back, key.1);
        self.in_clauses.insert(key, at);
        Ok(at)
    }

    /// What a report about a clause of this function needs: the text about
    /// the clause, the place of the function, and who is to blame.
    fn blaming(&mut self, text: Addr, blame: sir::Blame) -> Vec<Val> {
        let here = self.cx.m.place_of(self.src.code.f.span);
        let here = self.text_at(&here.unwrap_or_default());
        let blame = match blame {
            sir::Blame::Caller => 0,
            sir::Blame::Function => 1,
            sir::Blame::Type => 2,
        };
        let blame = self.num(Kind::I64, blame);
        vec![self.address(text), self.address(here), blame]
    }

    /// The end of a cleanup block.
    pub fn resume(&mut self) -> Result<(), Stop> {
        self.unwind = None;
        self.helper("go_on", None, Vec::new())?;
        self.end(Term::Unreachable);
        Ok(())
    }

    pub fn symbol(&mut self, s: Symbol) -> Val {
        let v = self.val(Kind::I64);
        self.emit(Inst::Symbol(v, s));
        v
    }

    pub fn val(&mut self, k: Kind) -> Val {
        self.f.vals.push(k)
    }

    pub fn num(&mut self, k: Kind, n: u64) -> Val {
        let v = self.val(k);
        self.emit(Inst::Const(v, n));
        v
    }

    pub fn bin(&mut self, op: Bin, k: Kind, a: Val, b: Val) -> Val {
        let v = self.val(k);
        self.emit(Inst::Bin(op, v, a, b));
        v
    }

    pub fn cmp(&mut self, op: Cmp, signed: bool, a: Val, b: Val) -> Val {
        let to = self.val(Kind::I8);
        self.emit(Inst::Cmp {
            op,
            signed,
            to,
            a,
            b,
        });
        to
    }

    pub fn conv(&mut self, op: Conv, to: Kind, a: Val) -> Val {
        let v = self.val(to);
        self.emit(Inst::Conv(op, v, a));
        v
    }

    pub(crate) fn end(&mut self, t: Term) {
        let b = &mut self.f.blocks[self.cur];
        if !self.in_glue {
            b.mark(self.span, &self.vars);
        }
        b.term = Some(t);
    }

    pub(crate) fn slot(&mut self, l: &Layout) -> Addr {
        let (size, align) = (l.size, l.align);
        Addr::Slot(self.f.slots.push(Slot { size, align }), 0)
    }

    /// The address as a value.
    pub(crate) fn address(&mut self, a: Addr) -> Val {
        if let Addr::Val(v, 0) = a {
            return v;
        }
        let v = self.val(Kind::I64);
        self.emit(Inst::AddrOf(v, a));
        v
    }

    /// The block that panics with `message`.
    pub fn trap(&mut self, message: String) -> BlockId {
        let key = (message, self.unwind, self.line());
        if let Some(b) = self.traps.get(&key) {
            return *b;
        }
        let at = self.pad();
        let back = std::mem::replace(&mut self.cur, at);
        let text = self.text_at(&key.0);
        let text = self.address(text);
        let panic = self.cx.p.helpers["start_panic"];
        self.call(None, Callee::Func(func_id(panic)), vec![text]);
        self.end(Term::Unreachable);
        self.cur = back;
        self.traps.insert(key, at);
        at
    }

    /// The block that panics with a message around the number `n`.
    pub fn trap_with(&mut self, before: &str, s: Scalar, n: Val, after: &str) -> BlockId {
        let at = self.pad();
        let back = std::mem::replace(&mut self.cur, at);
        let k = self.f.vals[n];
        let n = self.widen(s, k, n);
        let (before, after) = (self.text_at(before), self.text_at(after));
        let args = vec![self.address(before), n, self.address(after)];
        let name = match s {
            Scalar::UInt64 => "panic_uint",
            _ => "panic_int",
        };
        let panic = self.cx.p.helpers[name];
        self.call(None, Callee::Func(func_id(panic)), args);
        self.end(Term::Unreachable);
        self.cur = back;
        at
    }

    /// A `Str` with a text of the program.
    pub fn text_at(&mut self, text: &str) -> Addr {
        self.bytes_at(text.as_bytes())
    }

    fn bytes_at(&mut self, text: &[u8]) -> Addr {
        let to = self.slot(&Layout::of(24, 8));
        let id = self.cx.text(text);
        let data = self.symbol(Symbol::Data(id));
        self.emit(Inst::Store(to, data));
        let len = self.num(Kind::I64, text.len() as u64);
        self.emit(Inst::Store(to.plus(STR_LEN), len));
        let owner = self.num(Kind::I64, 0);
        self.emit(Inst::Store(to.plus(STR_OWNER), owner));
        to
    }

    // ---- Types --------------------------------------------------------------

    pub(crate) fn layout(&mut self, ty: Ty) -> Result<Rc<Layout>, Stop> {
        let cx = &mut *self.cx;
        cx.layouts.of(cx.m, ty).map_err(|what| (what, self.span))
    }

    pub(crate) fn kind(&self, s: Scalar) -> Result<Kind, Stop> {
        match kind(s) {
            Some(k) => Ok(k),
            None => self.refuse(format!("the type `{}`", s.name())),
        }
    }

    // ---- The start ------------------------------------------------------------

    fn start(&mut self, id: mono::FuncId, sir: &sir::Function) -> Result<(), Stop> {
        let result = self.layout(sir.result)?;
        match result.scalar {
            // The address of what it lends.
            _ if self.lends => self.f.result = Some(Kind::I64),
            Some(s) => self.f.result = Some(self.kind(s)?),
            None if !result.is_empty() => {
                let v = self.val(Kind::I64);
                self.f.params.push(v);
                self.result = Some(v);
            }
            None => {}
        }
        let captured = self.src.captured.unwrap_or(0) as usize;
        if let Some(n) = self.src.captured {
            let this = self.val(Kind::I64);
            self.f.params.push(this);
            if self.src.context {
                self.start_context(Some(this));
            }
            if n > 0 {
                self.captures(this)?;
            }
        } else if self.src.context {
            self.start_context(None);
        }
        for (n, l) in sir.locals.iter().enumerate().skip(captured) {
            self.span = l.span;
            let layout = self.layout(l.ty)?;
            let at = match l.param {
                Some(how) if n == 0 && self.src.in_table => self.table_self(&layout, how)?,
                Some(_) if layout.is_empty() => self.slot(&layout),
                Some(how) => match layout.scalar {
                    Some(s) if how != Convention::Mut && !self.lends => {
                        let v = self.val(kind(s).unwrap_or(Kind::I64));
                        self.f.params.push(v);
                        let at = self.slot(&layout);
                        self.emit(Inst::Store(at, v));
                        at
                    }
                    _ => {
                        let v = self.val(Kind::I64);
                        self.f.params.push(v);
                        Addr::Val(v, 0)
                    }
                },
                None => self.slot(&layout),
            };
            self.locals.push(at);
        }
        self.span = sir.span;
        for (id, b) in sir.blocks.iter_enumerated() {
            let to = self.f.blocks.push(Block::default());
            self.blocks.push(to);
            if !self.src.live[id.index()] {
                continue;
            }
            for p in &b.params {
                let loc = self.place_for(sir, *p)?;
                if let Loc::Val(v) = loc {
                    self.f.blocks[to].params.push(v);
                }
                self.vals[p.index()] = Some(loc);
            }
        }
        if self.lends {
            self.start_rest(id)?;
        }
        self.open_context(sir)?;
        if self.has_holds() || self.rest.is_some() {
            let last = self.pad();
            let back = std::mem::replace(&mut self.cur, last);
            self.end_holds()?;
            self.end_rest()?;
            self.resume()?;
            self.cur = back;
            self.last = Some(last);
        }
        let first = self.blocks[sir::ENTRY];
        self.end(Term::Goto(first, Vec::new()));
        Ok(())
    }

    /// The variables that a closure captured, at the address `env`.
    fn captures(&mut self, env: Val) -> Result<(), Stop> {
        let id = self.cx.p.funcs.iter_enumerated();
        let id = id
            .map(|f| f.0)
            .find(|n| std::ptr::eq(&self.cx.p.funcs[*n], self.src));
        let Some(id) = id else {
            return self.refuse("a closure of another program");
        };
        for p in self.env(id)?.parts {
            let at = Addr::Val(env, p.at as i32);
            let mut way = debug::way(at);
            if !p.inside {
                way.push(Find::Load);
            }
            self.captured.push(way);
            let at = match p.inside {
                true => at,
                false => {
                    let v = self.val(Kind::I64);
                    self.emit(Inst::Load(v, at));
                    Addr::Val(v, 0)
                }
            };
            self.locals.push(at);
        }
        Ok(())
    }

    /// The `self` of a method in a table, which gets an address. An `own
    /// self` leaves the memory that the `dyn` value had.
    fn table_self(&mut self, layout: &Layout, how: Convention) -> Result<Addr, Stop> {
        let this = self.val(Kind::I64);
        self.f.params.push(this);
        if how != Convention::Own {
            return Ok(Addr::Val(this, 0));
        }
        let at = self.slot(layout);
        self.emit(Inst::Copy(at, Addr::Val(this, 0), layout.size));
        let size = self.num(Kind::I64, layout.size as u64);
        self.helper("free", None, vec![this, size])?;
        Ok(at)
    }

    /// New storage for a value.
    pub(crate) fn place_for(&mut self, sir: &sir::Function, v: ValueId) -> Result<Loc, Stop> {
        let of = &sir.values[v];
        if of.kind != ValueKind::Owned {
            return Ok(Loc::Val(self.val(Kind::I64)));
        }
        let layout = self.layout(of.ty)?;
        Ok(match layout.scalar {
            Some(s) => {
                let k = self.kind(s)?;
                Loc::Val(self.val(k))
            }
            None if layout.is_empty() => Loc::None,
            None => Loc::Mem(self.slot(&layout)),
        })
    }

    /// The start of the program: runs `main` and ends the program.
    fn entry(&mut self, main: &Code) -> Result<(), Stop> {
        self.cur = self.pad();
        let ty = inner(self.cx.m.db, main.f.result);
        let ret = inner(self.cx.m.db, main.f.ret);
        if ret != Ty::UNIT && ret != Ty::NEVER {
            return self.refuse("a `main` with a result");
        }
        let frame = self.val(Kind::I64);
        self.emit(Inst::Frame(frame));
        let at_end = self.val(Kind::I64);
        self.f.params.push(at_end);
        if self.cx.m.sys_check {
            self.helper("checked_start", None, Vec::new())?;
        }
        self.helper("start_program", None, vec![frame, at_end])?;
        if self.cx.m.reports {
            self.helper("start_test", None, Vec::new())?;
        }
        if let Clock::Virtual(now) = self.cx.m.clock {
            let now = self.num(Kind::I64, now as u64);
            self.helper("fix_time", None, vec![now])?;
        }
        let mut args = Vec::new();
        if main.f.params > 0 {
            let list = self.slot(&Layout::of(24, 8));
            let list = self.address(list);
            self.helper("arguments", None, vec![list])?;
            args.push(list);
        }
        self.start_given()?;
        args = self.with_context(self.cx.p.main, args);
        let to = Callee::Func(func_id(self.cx.p.main));
        let layout = self.layout(ty)?;
        if layout.is_empty() {
            self.call(None, to, args);
        } else {
            let (slot, Some((k, all))) = (self.slot(&layout), &layout.variants) else {
                return self.refuse("the result of `main`");
            };
            let at = self.address(slot);
            args.insert(0, at);
            self.call(None, to, args);
            let tag = self.val(*k);
            self.emit(Inst::Load(tag, slot));
            let failed = self.pad();
            self.choose(*k, tag, 1, failed);
            let fine = std::mem::replace(&mut self.cur, failed);
            let Some(report) = self.cx.p.report else {
                return self.refuse("the error of `main`");
            };
            let text = self.slot(&Layout::of(24, 8));
            let text = self.address(text);
            let mut args = vec![text];
            if !self.layout(main.f.fails)?.is_empty() {
                args.push(self.address(slot.plus(all[1][0])));
            }
            if self.has_context(report) {
                args.insert(1, self.context());
            }
            self.call(None, Callee::Func(func_id(report)), args);
            self.helper("write_report", None, vec![text])?;
            self.exit_program(1)?;
            self.cur = fine;
        }
        if self.cx.m.reports {
            self.helper("end_test", None, Vec::new())?;
        }
        match self.cx.m.bare {
            // `main` never comes back.
            Some(_) => self.end(Term::Unreachable),
            None => self.exit_program(0)?,
        }
        self.f.name = "{entry}".into();
        self.f.checked = false;
        Ok(())
    }

    fn exit_program(&mut self, code: u64) -> Result<(), Stop> {
        let code = self.num(Kind::I64, code);
        if !self.cx.p.c_fns.is_empty() {
            self.helper("end_process", None, vec![code])?;
            self.end(Term::Unreachable);
            return Ok(());
        }
        let v = self.val(Kind::I64);
        self.emit(Inst::Syscall(v, 231, vec![code]));
        self.end(Term::Unreachable);
        Ok(())
    }

    // ---- Places -----------------------------------------------------------------

    pub(crate) fn place_ty(&self, sir: &sir::Function, p: &Place) -> Result<Ty, Stop> {
        match sir::verify::place_ty(self.cx.m.db, sir, p) {
            Ok(t) => Ok(t),
            Err(e) => self.refuse(e),
        }
    }

    pub(crate) fn place(&mut self, sir: &sir::Function, p: &Place) -> Result<Addr, Stop> {
        let mut at = match &p.base {
            Base::Local(l) => self.place_of(*l),
            Base::Access(v) => match self.loc(*v)? {
                Loc::Val(v) => Addr::Val(v, 0),
                _ => return self.refuse("an access without an address"),
            },
            Base::Item(i) => {
                let ty = self.place_ty(
                    sir,
                    &Place {
                        base: p.base.clone(),
                        proj: Vec::new(),
                    },
                )?;
                let Some(v) = self.cx.p.consts.get(i).cloned() else {
                    return self.refuse(format!("the constant `{}`", i.name));
                };
                let layout = self.layout(ty)?;
                let mut data = Data::from(vec![0; layout.size as usize]);
                self.encode(&v, ty, &mut data, 0)?;
                let id = self.cx.constant(data);
                Addr::Val(self.symbol(Symbol::Data(id)), 0)
            }
        };
        let mut so_far = Place {
            base: p.base.clone(),
            proj: Vec::new(),
        };
        for step in &p.proj {
            let ty = self.place_ty(sir, &so_far)?;
            so_far.proj.push(*step);
            let layout = self.layout(ty)?;
            at = match step {
                Proj::Field(n) | Proj::Overlay(n) => at.plus(layout.fields[*n as usize]),
                // The value itself: a `Result` that can't be an error.
                Proj::Variant(..) if inner(self.cx.m.db, ty) != ty => at,
                Proj::Variant(v, n) => {
                    let Some((_, vs)) = &layout.variants else {
                        return self.refuse("a variant of something else than an enum");
                    };
                    at.plus(vs[*v as usize][*n as usize])
                }
                Proj::Index(i) => self.element(ty, at, *i)?,
                Proj::Deref => {
                    let v = self.val(Kind::I64);
                    self.emit(Inst::Load(v, at));
                    Addr::Val(v, 0)
                }
            };
        }
        Ok(at)
    }

    /// Counts one more owner of what a value shares, after its bytes were
    /// copied. Only these types are copied without a call.
    fn keep(&mut self, ty: Ty, at: Addr) -> Result<(), Stop> {
        if !self.cx.p.drops.contains_key(&inner(self.cx.m.db, ty)) {
            return self.refuse("the copy of a value that nobody counted");
        }
        if self.drop_id(ty)?.is_none() {
            return Ok(());
        }
        let db = self.cx.m.db;
        let ty = inner(db, ty);
        if let TyKind::Adt(item, _) = pool(db).kind(ty)
            && item.pkg == Pkg::Std
        {
            let name = match &*item.name {
                "Str" | "Bytes" => Some("keep_text"),
                "SharedPtr" | "SyncSharedPtr" => Some("keep_handle"),
                "WeakPtr" => Some("keep_weak"),
                _ => None,
            };
            if let Some(name) = name {
                let at = self.address(at);
                return self.helper(name, None, vec![at]);
            }
        }
        if !self.kept(ty).is_empty() {
            return self.refuse("the copy of a value that keeps a capability");
        }
        let layout = self.layout(ty)?;
        let Some((k, all)) = &layout.variants else {
            let fields = types::shape::fields(db, ty).unwrap_or_default();
            if fields.is_empty() {
                return self.refuse("the copy of a value without a call");
            }
            for (offset, (_, ty)) in layout.fields.iter().zip(fields) {
                self.keep(ty, at.plus(*offset))?;
            }
            return Ok(());
        };
        let tag = self.val(*k);
        self.emit(Inst::Load(tag, at));
        let done = self.pad();
        let variants = types::shape::variants(db, ty).unwrap_or_default();
        for (n, (offsets, v)) in all.iter().zip(variants).enumerate() {
            let yes = self.pad();
            self.choose(*k, tag, n as u64, yes);
            let next = std::mem::replace(&mut self.cur, yes);
            for (offset, ty) in offsets.iter().zip(v.1) {
                self.keep(ty, at.plus(*offset))?;
            }
            self.end(Term::Goto(done, Vec::new()));
            self.cur = next;
        }
        self.end(Term::Goto(done, Vec::new()));
        self.cur = done;
        Ok(())
    }

    /// Writes a value again and again, until `bytes` bytes are written.
    fn fill(&mut self, of: Ty, to: Addr, bytes: u32, from: Loc) -> Result<(), Stop> {
        let size = self.layout(of)?.size;
        let (start, end) = (self.address(to), self.num(Kind::I64, bytes as u64));
        let first = self.num(Kind::I64, 0);
        let (head, body, done) = (self.pad(), self.pad(), self.pad());
        self.end(Term::Goto(head, vec![first]));
        let i = self.val(Kind::I64);
        self.f.blocks[head].params.push(i);
        self.cur = head;
        let more = self.cmp(Cmp::Lt, false, i, end);
        self.end(Term::Branch(more, body, done));
        self.cur = body;
        let at = self.bin(Bin::Add, Kind::I64, start, i);
        self.store(of, Addr::Val(at, 0), from)?;
        let size = self.num(Kind::I64, size as u64);
        let next = self.bin(Bin::Add, Kind::I64, i, size);
        self.end(Term::Goto(head, vec![next]));
        self.cur = done;
        Ok(())
    }

    /// A list of these items.
    fn make_list(&mut self, to: Addr, of: Ty, vs: &[ValueId]) -> Result<(), Stop> {
        let size = self.layout(of)?.size;
        let n = vs.len() as u32;
        let data = match n {
            0 => self.num(Kind::I64, 0),
            _ => self.allocate(size * n)?,
        };
        for (i, v) in vs.iter().enumerate() {
            let from = self.loc(*v)?;
            self.store(of, Addr::Val(data, (i as u32 * size) as i32), from)?;
        }
        self.emit(Inst::Store(to, data));
        let n = self.num(Kind::I64, n as u64);
        self.emit(Inst::Store(to.plus(LIST_LEN), n));
        self.emit(Inst::Store(to.plus(LIST_ROOM), n));
        Ok(())
    }

    fn element(&mut self, ty: Ty, at: Addr, i: ValueId) -> Result<Addr, Stop> {
        let pool = pool(self.cx.m.db);
        if let (TyKind::Adt(item, args), Loc::Val(i)) = (pool.kind(ty), self.loc(i)?)
            && item.pkg == Pkg::Std
            && &*item.name == "List"
        {
            let (data, len) = (self.val(Kind::I64), self.val(Kind::I64));
            self.emit(Inst::Load(len, at.plus(LIST_LEN)));
            self.emit(Inst::Load(data, at));
            let out = self.cmp(Cmp::Ge, false, i, len);
            let trap = self.pad();
            let back = std::mem::replace(&mut self.cur, trap);
            self.helper("bad_index", None, vec![i, len])?;
            self.end(Term::Unreachable);
            self.cur = back;
            self.emit(Inst::Exit(out, trap));
            let size = self.layout(args[0])?.size;
            let size = self.num(Kind::I64, size as u64);
            let offset = self.bin(Bin::Mul, Kind::I64, i, size);
            return Ok(Addr::Val(self.bin(Bin::Add, Kind::I64, data, offset), 0));
        }
        let (TyKind::Array(item, n), Loc::Val(i)) = (pool.kind(ty), self.loc(i)?) else {
            return self.refuse("an element of something else than an array");
        };
        let Some(n) = pool.length(n) else {
            return self.refuse("an array whose length isn't known");
        };
        let size = self.layout(item)?.size;
        let len = self.num(Kind::I64, n);
        // An index below 0 is a large number without its sign.
        let out = self.cmp(Cmp::Ge, false, i, len);
        let after = format!(" is out of bounds for length {n}");
        let trap = self.trap_with("index ", Scalar::Int64, i, &after);
        self.emit(Inst::Exit(out, trap));
        let size = self.num(Kind::I64, size as u64);
        let offset = self.bin(Bin::Mul, Kind::I64, i, size);
        let base = self.address(at);
        Ok(Addr::Val(self.bin(Bin::Add, Kind::I64, base, offset), 0))
    }

    /// Writes a constant at `start` of `out`, the way that memory holds it.
    fn encode(&mut self, v: &Value, ty: Ty, out: &mut Data, start: u32) -> Result<(), Stop> {
        let db = self.cx.m.db;
        let (v, ty) = inner_value(db, v, ty);
        let layout = self.layout(ty)?;
        let shown = || format!("a constant of type `{}`", display(db, ty));
        let mut put = |at: u32, n: u64, size: u32| {
            let at = (start + at) as usize;
            out.bytes[at..at + size as usize].copy_from_slice(&n.to_le_bytes()[..size as usize]);
        };
        if let Some(s) = layout.scalar {
            let Some(b) = bits(v, s) else {
                return self.refuse(shown());
            };
            put(0, b, layout.size);
            return Ok(());
        }
        if let (Value::Int(n), TyKind::Scalar(s)) = (v, pool(db).kind(ty))
            && is_wide(s)
        {
            put(0, *n as u64, 8);
            put(8, (*n >> 64) as u64, 8);
            return Ok(());
        }
        let text = match v {
            Value::Str(s) => Some(s.as_bytes()),
            Value::Bytes(b) => Some(&b[..]),
            _ => None,
        };
        if let Some(text) = text {
            put(STR_LEN, text.len() as u64, 8);
            let id = self.cx.text(text);
            out.refs.push((start, Symbol::Data(id)));
            return Ok(());
        }
        let (at, tys, vs) = match (v, &layout.variants) {
            (Value::Unit, _) => return Ok(()),
            (Value::Box(v), _) => {
                let TyKind::Adt(_, args) = pool(db).kind(ty) else {
                    return self.refuse(shown());
                };
                let of = self.data_of(std::slice::from_ref(&**v), args[0])?;
                out.refs.push((start, Symbol::Data(of)));
                return Ok(());
            }
            // An error in a set has its type with it.
            (Value::Dyn(of, v), Some((k, all))) => {
                let set = match pool(db).kind(ty) {
                    TyKind::ErrorSet(set) => set,
                    _ => return self.refuse(shown()),
                };
                let Some(n) = set.iter().position(|t| t == of) else {
                    return self.refuse(shown());
                };
                put(0, n as u64, k.size());
                return self.encode(v, *of, out, start + all[n][0]);
            }
            // The one field that was written of those that share their place.
            (Value::Enum(n, vs), None) if types::layout::is_overlay(db, ty) => {
                let field = types::shape::fields(db, ty).unwrap_or_default();
                let ty = field.into_iter().nth(*n as usize).map(|f| f.1);
                (vec![0], ty.into_iter().collect(), vs)
            }
            (Value::Enum(n, vs), Some((k, all))) => {
                put(0, *n as u64, k.size());
                let variants = types::shape::variants(db, ty).unwrap_or_default();
                let tys = variants.into_iter().nth(*n as usize).unwrap_or_default().1;
                (all[*n as usize].clone(), tys, vs)
            }
            (Value::Many(vs), None) => match pool(db).kind(ty) {
                TyKind::Array(item, _) => {
                    let size = self.layout(item)?.size;
                    let at = (0..vs.len() as u32).map(|i| i * size).collect();
                    (at, vec![item; vs.len()], vs)
                }
                TyKind::Adt(i, args) if is_list(&i) => {
                    // Without room, so nobody gives back its memory.
                    put(LIST_LEN, vs.len() as u64, 8);
                    let id = self.data_of(&in_memory(&i, vs), args[0])?;
                    out.refs.push((start, Symbol::Data(id)));
                    return Ok(());
                }
                _ => {
                    let fields = types::shape::fields(db, ty).unwrap_or_default();
                    let tys = fields.into_iter().map(|f| f.1).collect();
                    (layout.fields.clone(), tys, vs)
                }
            },
            _ => return self.refuse(shown()),
        };
        if tys.len() != vs.len() {
            return self.refuse(shown());
        }
        for ((at, ty), v) in at.iter().zip(tys).zip(vs) {
            self.encode(v, ty, out, start + at)?;
        }
        Ok(())
    }

    /// The values one after the other, as a part of the program.
    fn data_of(&mut self, vs: &[Value], ty: Ty) -> Result<DataId, Stop> {
        let size = self.layout(ty)?.size;
        let mut all = Data::from(vec![0; vs.len() * size as usize]);
        for (i, v) in vs.iter().enumerate() {
            self.encode(v, ty, &mut all, i as u32 * size)?;
        }
        Ok(self.cx.constant(all))
    }

    /// Moves the values, which are a part of the program at the address in
    /// `at`, to memory of their own.
    fn own_memory(&mut self, vs: &[Value], ty: Ty, at: Addr) -> Result<(), Stop> {
        let size = self.layout(ty)?.size;
        let old = self.val(Kind::I64);
        self.emit(Inst::Load(old, at));
        let new = self.allocate(size * vs.len() as u32)?;
        let all = Addr::Val(new, 0);
        let bytes = size * vs.len() as u32;
        self.emit(Inst::Copy(all, Addr::Val(old, 0), bytes));
        self.emit(Inst::Store(at, new));
        for (i, v) in vs.iter().enumerate() {
            self.own_heap(v, ty, all.plus(i as u32 * size))?;
        }
        Ok(())
    }

    /// Gives the lists and boxes in the value `v` at an address memory of
    /// their own, which can be changed and given back.
    fn own_heap(&mut self, v: &Value, ty: Ty, at: Addr) -> Result<(), Stop> {
        let db = self.cx.m.db;
        let (v, ty) = inner_value(db, v, ty);
        let layout = self.layout(ty)?;
        match (v, pool(db).kind(ty)) {
            (Value::Enum(n, vs), _) => {
                let Some((_, all)) = &layout.variants else {
                    return Ok(());
                };
                let variants = types::shape::variants(db, ty).unwrap_or_default();
                let parts = all[*n as usize].iter().zip(&variants[*n as usize].1);
                for (v, (offset, ty)) in vs.iter().zip(parts) {
                    self.own_heap(v, *ty, at.plus(*offset))?;
                }
            }
            (Value::Many(vs), TyKind::Array(item, _)) => {
                let size = self.layout(item)?.size;
                for (i, v) in vs.iter().enumerate() {
                    self.own_heap(v, item, at.plus(i as u32 * size))?;
                }
            }
            (Value::Many(vs), TyKind::Adt(i, args)) if is_list(&i) => {
                if !vs.is_empty() {
                    self.own_memory(&in_memory(&i, vs), args[0], at)?;
                    let room = self.num(Kind::I64, vs.len() as u64);
                    self.emit(Inst::Store(at.plus(LIST_ROOM), room));
                }
            }
            (Value::Box(v), TyKind::Adt(_, args)) => {
                self.own_memory(std::slice::from_ref(&**v), args[0], at)?;
            }
            (Value::Dyn(of, v), TyKind::ErrorSet(set)) => {
                let n = set.iter().position(|t| t == of);
                if let (Some(n), Some((_, all))) = (n, &layout.variants) {
                    self.own_heap(v, *of, at.plus(all[n][0]))?;
                }
            }
            (Value::Many(vs), _) => {
                let fields = types::shape::fields(db, ty).unwrap_or_default();
                for ((v, offset), (_, ty)) in vs.iter().zip(&layout.fields).zip(fields) {
                    self.own_heap(v, ty, at.plus(*offset))?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(crate) fn local(&self, l: LocalId) -> Addr {
        self.locals[l.index()]
    }

    pub fn loc(&self, v: ValueId) -> Result<Loc, Stop> {
        match self.vals[v.index()] {
            Some(l) => Ok(l),
            None => self.refuse("a value that isn't defined"),
        }
    }

    pub fn scalar(&self, v: ValueId) -> Result<Val, Stop> {
        match self.loc(v)? {
            Loc::Val(v) => Ok(v),
            _ => self.refuse("an operator on something else than a number"),
        }
    }

    /// Reads a value of the type out of memory into storage of its own.
    pub(crate) fn load(&mut self, ty: Ty, from: Addr) -> Result<Loc, Stop> {
        let layout = self.layout(ty)?;
        Ok(match layout.scalar {
            Some(s) => {
                let k = self.kind(s)?;
                let v = self.val(k);
                self.emit(Inst::Load(v, from));
                Loc::Val(v)
            }
            None if layout.is_empty() => Loc::None,
            None => {
                let to = self.slot(&layout);
                self.emit(Inst::Copy(to, from, layout.size));
                Loc::Mem(to)
            }
        })
    }

    /// Reads a number that another thread or a device can change.
    pub(crate) fn load_now(&mut self, ty: Ty, at: Val) -> Result<Loc, Stop> {
        let Some(s) = self.layout(ty)?.scalar else {
            return self.load(ty, Addr::Val(at, 0));
        };
        let k = self.kind(s)?;
        let v = self.val(k);
        self.emit(Inst::LoadNow(v, Addr::Val(at, 0)));
        Ok(Loc::Val(v))
    }

    pub(crate) fn store(&mut self, ty: Ty, to: Addr, v: Loc) -> Result<(), Stop> {
        match v {
            Loc::None => {}
            Loc::Val(v) => self.emit(Inst::Store(to, v)),
            Loc::Mem(from) => {
                let size = self.layout(ty)?.size;
                self.emit(Inst::Copy(to, from, size));
            }
        }
        Ok(())
    }

    // ---- Instructions -------------------------------------------------------------

    fn inst(&mut self, sir: &sir::Function, i: &sir::Inst) -> Result<(), Stop> {
        let ty = |v: ValueId| sir.values[v].ty;
        let loc = match &i.op {
            Op::Const(c) => self.constant(sir, c, i.result)?,
            Op::Comptime(_) => self.known(sir, i.result)?,
            Op::Unary(op, a) if self.wide_ty(ty(*a)).is_some() => {
                let (Some(s), Some(r)) = (self.wide_ty(ty(*a)), i.result) else {
                    return Ok(());
                };
                let a = self.loc(*a)?;
                self.wide_unary(sir, *op, s, a, r)?
            }
            Op::Unary(op, a) => {
                let (s, a) = (self.scalar_ty(ty(*a))?, self.scalar(*a)?);
                Loc::Val(self.unary(*op, s, a)?)
            }
            Op::Binary(op, a, b) if self.layout(ty(*a))?.is_empty() => {
                // `()` is equal to itself.
                use sir::BinOp::{Eq, Ge, Le};
                _ = b;
                Loc::Val(self.num(Kind::I8, matches!(op, Eq | Le | Ge) as u64))
            }
            Op::Binary(op, a, b) if self.wide_ty(ty(*a)).is_some() => {
                let (Some(s), Some(r)) = (self.wide_ty(ty(*a)), i.result) else {
                    return Ok(());
                };
                let (a, b) = (self.loc(*a)?, self.loc(*b)?);
                self.wide_binary(sir, *op, s, a, b, r)?
            }
            Op::Binary(op, a, b) => {
                let s = self.scalar_ty(ty(*a))?;
                let (a, b) = (self.scalar(*a)?, self.scalar(*b)?);
                Loc::Val(self.binary(*op, s, a, b)?)
            }
            Op::Convert(a) => {
                let Some(r) = i.result else { return Ok(()) };
                let (from, to) = (self.scalar_ty(ty(*a))?, self.scalar_ty(ty(r))?);
                let a = self.loc(*a)?;
                self.convert_any(sir, from, to, a, r)?
            }
            Op::Live(_) | Op::Dead(_) => return Ok(()),
            Op::EndAccess(a) => {
                return match self.end_projection(*a)? {
                    true => Ok(()),
                    false => self.end_using(*a),
                };
            }
            Op::Load(how, p) => {
                let of = self.place_ty(sir, p)?;
                if *how == sir::Load::Move {
                    self.before_move(p)?;
                }
                let from = self.place(sir, p)?;
                let v = self.load(of, from)?;
                if let (sir::Load::Copy, Loc::Mem(at)) = (how, v) {
                    self.keep(of, at)?;
                }
                v
            }
            Op::Store(how, p, v) => {
                let to = self.place(sir, p)?;
                let (ty, v) = (ty(*v), self.loc(*v)?);
                // The old value is destroyed after the new one is there.
                let old = match how {
                    sir::Store::Replace => Some(self.load(ty, to)?),
                    _ => None,
                };
                self.store(ty, to, v)?;
                return match old {
                    Some(old) => self.drop_loc(ty, old),
                    None => Ok(()),
                };
            }
            Op::LetGo(p) => {
                let of = self.place_ty(sir, p)?;
                let of = inner(self.cx.m.db, of);
                if !self.kept(of).is_empty() {
                    let at = self.place(sir, p)?;
                    let (at, end) = (self.address(at), self.cx.glue(Glue::Kept(of)));
                    self.call(None, Callee::Func(end), vec![at]);
                }
                return Ok(());
            }
            Op::DropPlace(p) => {
                let of = self.place_ty(sir, p)?;
                let at = self.place(sir, p)?;
                return self.drop_variable(p, of, at);
            }
            Op::DropValue(v) => {
                let l = self.loc(*v)?;
                return self.drop_loc(ty(*v), l);
            }
            Op::Tag(p) => {
                let of = self.place_ty(sir, p)?;
                let set = i.result.map(|r| r.index() as u32);
                if let Some(set) = set.and_then(|r| self.src.code.sets.get(&r))
                    && pool(self.cx.m.db).members(of) != *set
                {
                    return self.refuse("a look at a set of generic errors");
                }
                let from = self.place(sir, p)?;
                Loc::Val(self.tag(of, from)?)
            }
            Op::Make(vs) => {
                let Some(r) = i.result else { return Ok(()) };
                let layout = self.layout(ty(r))?;
                if let TyKind::Adt(item, args) = pool(self.cx.m.db).kind(ty(r))
                    && item.pkg == Pkg::Std
                    && &*item.name == "List"
                {
                    let (Loc::Mem(to), of) = (self.place_for(sir, r)?, args[0]) else {
                        return self.refuse("a list without a place");
                    };
                    self.make_list(to, of, vs)?;
                    self.vals[r.index()] = Some(Loc::Mem(to));
                    return Ok(());
                }
                let item = match pool(self.cx.m.db).kind(ty(r)) {
                    TyKind::Array(item, _) => self.layout(item)?.size,
                    _ => 0,
                };
                let to = self.place_for(sir, r)?;
                if let Loc::Mem(to) = to {
                    for (n, v) in vs.iter().enumerate() {
                        let at = layout.fields.get(n).copied();
                        let at = at.unwrap_or(n as u32 * item);
                        let from = self.loc(*v)?;
                        self.store(ty(*v), to.plus(at), from)?;
                    }
                    self.keep_current(ty(r), to)?;
                }
                to
            }
            Op::MakeVariant(n, vs) => {
                let Some(r) = i.result else { return Ok(()) };
                if inner(self.cx.m.db, ty(r)) != ty(r) {
                    let v = vs.first().map_or(Ok(Loc::None), |v| self.loc(*v))?;
                    self.vals[r.index()] = Some(v);
                    return Ok(());
                }
                let to = self.place_for(sir, r)?;
                let layout = self.layout(ty(r))?;
                if let (None, [v]) = (&layout.variants, &vs[..]) {
                    // One of the fields that share their place.
                    if let Loc::Mem(at) = to {
                        let zero = Loc::Val(self.num(Kind::I8, 0));
                        self.fill(Ty::scalar(Scalar::UInt8), at, layout.size, zero)?;
                        let from = self.loc(*v)?;
                        self.store(ty(*v), at, from)?;
                    }
                    self.vals[r.index()] = Some(to);
                    return Ok(());
                }
                let (Loc::Mem(at), Some((k, all))) = (to, &layout.variants) else {
                    return self.refuse("a variant of something else than an enum");
                };
                let tag = self.num(*k, *n as u64);
                self.emit(Inst::Store(at, tag));
                for (v, offset) in vs.iter().zip(&all[*n as usize]) {
                    let from = self.loc(*v)?;
                    self.store(ty(*v), at.plus(*offset), from)?;
                }
                self.keep_current(ty(r), at)?;
                to
            }
            Op::BeginAccess { place, .. } => {
                let at = self.place(sir, place)?;
                Loc::Val(self.address(at))
            }
            Op::Call(_, args) => self.call_of(sir, i, args)?,
            Op::Repeat(v) => {
                let Some(r) = i.result else { return Ok(()) };
                let layout = self.layout(ty(r))?;
                let of = ty(*v);
                if self.drop_id(of)?.is_some() && !sir.is_bare_variant(*v) {
                    return self.refuse("`[value; count]` of a value with an owner");
                }
                let (Loc::Mem(to), from) = (self.place_for(sir, r)?, self.loc(*v)?) else {
                    self.vals[r.index()] = Some(Loc::None);
                    return Ok(());
                };
                self.fill(of, to, layout.size, from)?;
                Loc::Mem(to)
            }
            Op::Concat(vs) => {
                let (Some(r), Some(join)) = (i.result, self.cx.p.helpers.get("join")) else {
                    return Ok(());
                };
                let join = Callee::Func(func_id(*join));
                let layout = self.layout(ty(r))?;
                let all = Layout::of(layout.size * vs.len() as u32, layout.align);
                let at = self.slot(&all);
                for (n, v) in vs.iter().enumerate() {
                    let from = self.loc(*v)?;
                    self.store(ty(r), at.plus(n as u32 * layout.size), from)?;
                }
                let (at, n) = (self.address(at), self.num(Kind::I64, vs.len() as u64));
                self.call_with(sir, join, vec![at, n], r)?
            }
            Op::Widen(v) => {
                let Some(r) = i.result else { return Ok(()) };
                let from = self.loc(*v)?;
                self.widen_error(ty(*v), ty(r), from)?
            }
            Op::MakeDyn(v) => {
                let from = self.loc(*v)?;
                self.make_dyn(ty(*v), from)?
            }
            Op::MakeClosure(_, args) => {
                let Some(r) = i.result else { return Ok(()) };
                let Some(Called::Func(id)) = self.src.calls.get(&r) else {
                    return self.refuse("a closure");
                };
                let Loc::Mem(to) = self.place_for(sir, r)? else {
                    return self.refuse("a closure without a place");
                };
                self.make_closure(sir, *id, args, to)?
            }
            Op::Project { args, .. } => {
                let Some(r) = i.result else { return Ok(()) };
                self.project(sir, args, r)?
            }
            Op::Provide { cap, place } => {
                let Some(r) = i.result else { return Ok(()) };
                self.provide(sir, cap, place, r)?
            }
            Op::Violated(blame, text) => {
                let Loc::Mem(text) = self.loc(*text)? else {
                    return self.refuse("a report that isn't text");
                };
                let args = self.blaming(text, *blame);
                self.helper("broken_contract", None, args)?;
                return Ok(());
            }
            Op::CleansUp(begins) => {
                let name = if *begins {
                    "begin_cleanup"
                } else {
                    "end_cleanup"
                };
                self.helper(name, None, Vec::new())?;
                return Ok(());
            }
            Op::BeginScope => self.open_scope()?,
            Op::Spawn {
                scope, how, args, ..
            } => {
                let Some(r) = i.result else { return Ok(()) };
                self.spawn(sir, *scope, *how, args, r)?
            }
            Op::EndScope { scope, cancel } => self.end_scope(sir, *scope, *cancel, i)?,
            Op::Guarded(_) => self.guarded(sir, i)?,
            Op::Bind { .. } => return self.refuse("a `bind` in owned code"),
        };
        if let Some(r) = i.result {
            self.vals[r.index()] = Some(loc);
        }
        Ok(())
    }

    pub(crate) fn scalar_ty(&self, ty: Ty) -> Result<Scalar, Stop> {
        match pool(self.cx.m.db).kind(ty) {
            TyKind::Scalar(s) => Ok(s),
            _ => self.refuse("an operator on something else than a number"),
        }
    }

    /// The number of the variant at `from`, as an `Int`.
    fn tag(&mut self, ty: Ty, from: Addr) -> Result<Val, Stop> {
        if inner(self.cx.m.db, ty) != ty {
            return Ok(self.num(Kind::I64, 0));
        }
        let layout = self.layout(ty)?;
        let Some((k, _)) = &layout.variants else {
            return self.refuse("the variant of something else than an enum");
        };
        let v = self.val(*k);
        self.emit(Inst::Load(v, from));
        Ok(self.conv(Conv::ExtendU, Kind::I64, v))
    }

    fn constant(
        &mut self,
        sir: &sir::Function,
        c: &Const,
        r: Option<ValueId>,
    ) -> Result<Loc, Stop> {
        let Some(r) = r else { return Ok(Loc::None) };
        let v = match c {
            Const::Unit => return Ok(Loc::None),
            Const::Str(s) => {
                return Ok(Loc::Mem(self.text_at(s)));
            }
            Const::Of(_) => return self.known(sir, Some(r)),
            Const::Bytes(b) => {
                return Ok(Loc::Mem(self.bytes_at(b)));
            }
            Const::Place(at) => {
                let text = self.cx.m.line_of(*at);
                return Ok(Loc::Mem(self.text_at(&text)));
            }
            Const::AllChecks => Value::Bool(self.cx.m.contracts == Contracts::All),
            // An interrupt can't allocate the text. Its entry took the limit of
            // the stack away.
            Const::ShowsValues if self.cx.m.bare.is_some() && self.cx.m.has_heap() => {
                let [limit, now] = [(); 2].map(|()| self.val(Kind::I64));
                self.emit(Inst::Local(limit, 0));
                self.emit(Inst::Load(now, Addr::Val(limit, 0)));
                let none = self.num(Kind::I64, 0);
                return Ok(Loc::Val(self.cmp(Cmp::Ne, false, now, none)));
            }
            Const::ShowsValues => Value::Bool(self.cx.m.has_heap()),
            Const::Bool(b) => Value::Bool(*b),
            Const::Int(i) => Value::Int(*i),
            Const::BigInt(i) => Value::Int(*i as i128),
            Const::Float(b) => Value::Float(f64::from_bits(*b)),
            Const::Char(c) => Value::Int(*c as i128),
            Const::Duration(n) => Value::Int(*n as i128),
        };
        let s = self.scalar_ty(sir.values[r].ty)?;
        if let (true, Value::Int(n)) = (is_wide(s), &v) {
            return Ok(Loc::Mem(self.wide_at(*n)));
        }
        let k = self.kind(s)?;
        match bits(&v, s) {
            Some(b) => Ok(Loc::Val(self.num(k, b))),
            None => self.refuse("a constant"),
        }
    }

    /// A value that was computed during compilation.
    fn known(&mut self, sir: &sir::Function, r: Option<ValueId>) -> Result<Loc, Stop> {
        let Some(r) = r else { return Ok(Loc::None) };
        let (ty, v) = (sir.values[r].ty, self.src.known.get(&r).cloned());
        let Some(v) = v else {
            return self.refuse("a value of the compilation");
        };
        let layout = self.layout(ty)?;
        let mut data = Data::from(vec![0; layout.size as usize]);
        self.encode(&v, ty, &mut data, 0)?;
        if let Some(s) = layout.scalar {
            let k = self.kind(s)?;
            data.bytes.resize(8, 0);
            let bits = data.bytes.iter().rev().fold(0, |n, b| n << 8 | *b as u64);
            return Ok(Loc::Val(self.num(k, bits)));
        }
        let id = self.cx.constant(data);
        let from = self.symbol(Symbol::Data(id));
        let to = self.load(ty, Addr::Val(from, 0))?;
        if let Loc::Mem(at) = to {
            self.own_heap(&v, ty, at)?;
        }
        Ok(to)
    }

    // ---- Calls ------------------------------------------------------------------------

    pub(crate) fn call_of(
        &mut self,
        sir: &sir::Function,
        i: &sir::Inst,
        args: &[Arg],
    ) -> Result<Loc, Stop> {
        let Some(r) = i.result else {
            return self.refuse("a call without a result");
        };
        let id = match self.src.calls.get(&r) {
            Some(Called::Func(id)) => *id,
            Some(Called::Current {
                cap,
                method,
                system,
            }) => {
                return self.call_current(sir, (*cap, *method, system), args, r);
            }
            Some(Called::Builtin(b)) if &*b.name == "panic" => return self.call_panic(sir, args),
            Some(Called::Builtin(b)) => return self.builtin(sir, b, args, r),
            Some(Called::C(n)) => {
                let to = self.cx.glue(Glue::C(*n));
                let mut given = Vec::new();
                for a in args {
                    given.extend(self.arg(sir, a)?);
                }
                return self.call_with(sir, Callee::Func(to), given, r);
            }
            Some(Called::Dynamic(n)) => return self.call_dynamic(sir, *n, args, r),
            Some(Called::Value) => {
                let f = match i.op.inner() {
                    Op::Call(callee, _) => match &**callee {
                        sir::Callee::Value(v) => self.loc(*v)?,
                        sir::Callee::Place(p) => Loc::Mem(self.place(sir, p)?),
                        _ => Loc::None,
                    },
                    _ => Loc::None,
                };
                let Loc::Mem(f) = f else {
                    return self.refuse("a call of nothing");
                };
                let mut given = Vec::new();
                for a in args {
                    given.extend(self.arg(sir, a)?);
                }
                let result = self.place_for(sir, r)?;
                self.call_value(f, result, given)?;
                return Ok(result);
            }
            Some(Called::Unsupported(what)) => return self.refuse(&**what),
            Some(Called::Spawn { .. }) | None => return self.refuse("a call of nothing"),
        };
        let mut given = Vec::new();
        for a in args {
            given.extend(self.arg(sir, a)?);
        }
        let given = self.with_context(id, given);
        self.call_with(sir, Callee::Func(func_id(id)), given, r)
    }

    /// What is passed for an argument; nothing for a value without bytes.
    pub(crate) fn arg(&mut self, sir: &sir::Function, a: &Arg) -> Result<Option<Val>, Stop> {
        let p = match a {
            Arg::Own(v) | Arg::Lend(v) => {
                return Ok(match self.loc(*v)? {
                    Loc::None => None,
                    Loc::Val(v) => Some(v),
                    Loc::Mem(at) => Some(self.address(at)),
                });
            }
            Arg::ReadAs(p, to) => {
                let (from, at) = (self.place_ty(sir, p)?, self.place(sir, p)?);
                let at = self.lent_as(from, *to, at)?;
                return Ok(Some(self.address(at)));
            }
            Arg::Read(p) | Arg::Mut(p) => p,
        };
        let layout = {
            let ty = self.place_ty(sir, p)?;
            self.layout(ty)?
        };
        let at = self.place(sir, p)?;
        if layout.is_empty() {
            return Ok(None);
        }
        Ok(Some(match (a, layout.scalar) {
            (Arg::Read(_), Some(s)) => {
                let k = self.kind(s)?;
                let v = self.val(k);
                self.emit(Inst::Load(v, at));
                v
            }
            _ => self.address(at),
        }))
    }

    fn call_panic(&mut self, sir: &sir::Function, args: &[Arg]) -> Result<Loc, Stop> {
        let text = match args.first() {
            Some(a) => self.arg(sir, a)?,
            None => None,
        };
        let Some(text) = text else {
            return self.refuse("the message of a panic");
        };
        self.helper("start_panic", None, vec![text])?;
        Ok(Loc::None)
    }

    // ---- Ends of blocks -----------------------------------------------------------------

    /// Goes from the current block to `block`, with these values.
    fn jump(&mut self, sir: &sir::Function, block: sir::BlockId, args: &[Loc]) -> Result<(), Stop> {
        let params = &sir.blocks[block].params;
        let mut vals = Vec::new();
        let mut copies = Vec::new();
        for (p, a) in params.iter().zip(args) {
            match (self.loc(*p)?, *a) {
                (Loc::Val(_), Loc::Val(a)) => vals.push(a),
                (Loc::Mem(to), Loc::Mem(from)) if to != from => {
                    let layout = self.layout(sir.values[*p].ty)?;
                    copies.push((to, from, layout));
                }
                _ => {}
            }
        }
        // A copy must not write over what a later one reads.
        let clash = |n: usize| copies[n + 1..].iter().any(|c| c.1 == copies[n].0);
        if (0..copies.len()).any(clash) {
            for c in &mut copies {
                let between = self.slot(&c.2);
                self.emit(Inst::Copy(between, c.1, c.2.size));
                c.1 = between;
            }
        }
        for (to, from, l) in copies {
            self.emit(Inst::Copy(to, from, l.size));
        }
        let to = self.blocks[block.index()];
        self.end(Term::Goto(to, vals));
        Ok(())
    }

    /// The block for a jump out of a choice: a new one if it gives values.
    fn edge(&mut self, sir: &sir::Function, t: &sir::Target) -> Result<BlockId, Stop> {
        if t.args.is_empty() {
            return Ok(self.blocks[t.block.index()]);
        }
        let back = self.cur;
        self.cur = self.f.blocks.push(Block::default());
        let at = self.cur;
        let args: Result<Vec<Loc>, Stop> = t.args.iter().map(|v| self.loc(*v)).collect();
        self.jump(sir, t.block, &args?)?;
        self.cur = back;
        Ok(at)
    }

    /// `v == n`, and the block for each answer; goes on in the second.
    pub(crate) fn choose(&mut self, k: Kind, v: Val, n: u64, yes: BlockId) {
        let n = self.num(k, n);
        let same = self.cmp(Cmp::Eq, false, v, n);
        let no = self.f.blocks.push(Block::default());
        self.end(Term::Branch(same, yes, no));
        self.cur = no;
    }

    fn term(&mut self, sir: &sir::Function, t: &sir::Term) -> Result<(), Stop> {
        match t {
            sir::Term::Goto(t) => {
                let args: Result<Vec<Loc>, Stop> = t.args.iter().map(|v| self.loc(*v)).collect();
                self.jump(sir, t.block, &args?)?;
            }
            sir::Term::Branch(v, a, b) => {
                let v = self.scalar(*v)?;
                // `if comptime` leaves out the branch that isn't selected.
                let live = |t: &sir::Target| self.src.live[t.block.index()];
                match (live(a), live(b)) {
                    (true, true) => {
                        let (a, b) = (self.edge(sir, a)?, self.edge(sir, b)?);
                        self.end(Term::Branch(v, a, b));
                    }
                    (yes, _) => {
                        let t = if yes { a } else { b };
                        let to = self.edge(sir, t)?;
                        self.end(Term::Goto(to, Vec::new()));
                    }
                }
            }
            sir::Term::Switch {
                value,
                cases,
                default,
            } => {
                let s = self.scalar_ty(sir.values[*value].ty)?;
                if is_wide(s) {
                    let v = self.loc(*value)?;
                    for (n, t) in cases {
                        let yes = self.edge(sir, t)?;
                        self.choose_wide(v, *n, yes)?;
                    }
                    let to = self.edge(sir, default)?;
                    self.end(Term::Goto(to, Vec::new()));
                    return Ok(());
                }
                let (k, v) = (self.kind(s)?, self.scalar(*value)?);
                for (n, t) in cases {
                    let yes = self.edge(sir, t)?;
                    self.choose(k, v, *n as u64 & mask(s), yes);
                }
                let to = self.edge(sir, default)?;
                self.end(Term::Goto(to, Vec::new()));
            }
            sir::Term::SwitchVariant {
                value,
                cases,
                default,
            } => self.switch_variant(sir, *value, cases, *default)?,
            sir::Term::Return(v) => {
                self.return_holds()?;
                if self.lends {
                    self.end_rest()?;
                    self.end(Term::Return(None));
                    return Ok(());
                }
                let ty = sir.values[*v].ty;
                match (self.loc(*v)?, self.result) {
                    (Loc::Mem(from), Some(to)) => {
                        self.store(ty, Addr::Val(to, 0), Loc::Mem(from))?;
                        self.end(Term::Return(None));
                    }
                    (Loc::Val(v), _) => self.end(Term::Return(Some(v))),
                    // An error of the type `Never`, which nobody has.
                    _ if self.f.result.is_some() => self.end(Term::Unreachable),
                    _ => self.end(Term::Return(None)),
                }
            }
            sir::Term::Unreachable => self.end(Term::Unreachable),
            sir::Term::Yield { place, next, .. } => {
                let at = self.place(sir, place)?;
                self.lend(at, self.blocks[next.index()]);
            }
            sir::Term::Resume => self.resume()?,
        }
        Ok(())
    }

    /// Takes a set of errors apart. The cases are numbers in `set`, whose
    /// types can be sets again after the types of generic code are known.
    fn switch_error(
        &mut self,
        sir: &sir::Function,
        value: ValueId,
        set: &[Ty],
        cases: &[(u32, sir::BlockId)],
        default: Option<sir::BlockId>,
    ) -> Result<(), Stop> {
        let db = self.cx.m.db;
        let (whole, v) = (sir.values[value].ty, self.loc(value)?);
        // The case for an error of the type: the first one that has it.
        let case = |ty: Ty| {
            let n = set.iter().position(|t| pool(db).members(*t).contains(&ty));
            let block = n.and_then(|n| cases.iter().find(|c| c.0 as usize == n));
            n.zip(block).map(|(n, c)| (set[n], c.1))
        };
        let members = pool(db).members(whole);
        let layout = self.layout(whole)?;
        let (Loc::Mem(at), Some((k, all)), true) = (v, &layout.variants, members.len() > 1) else {
            // The set became one type.
            return match (case(whole), default) {
                (Some((_, b)), _) => self.jump(sir, b, &[v]),
                (None, Some(b)) if sir.blocks[b].params.is_empty() => self.jump(sir, b, &[]),
                (None, Some(b)) => self.jump(sir, b, &[v]),
                (None, None) => {
                    self.end(Term::Unreachable);
                    Ok(())
                }
            };
        };
        let tag = self.val(*k);
        self.emit(Inst::Load(tag, at));
        for (n, ty) in members.iter().enumerate() {
            let Some((to, block)) = case(*ty) else {
                continue;
            };
            let yes = self.pad();
            let back = std::mem::replace(&mut self.cur, yes);
            let v = self.load(*ty, at.plus(all[n][0]))?;
            let v = self.widen_error(*ty, to, v)?;
            self.jump(sir, block, &[v])?;
            self.cur = back;
            self.choose(*k, tag, n as u64, yes);
        }
        match default {
            Some(b) if sir.blocks[b].params.is_empty() => self.jump(sir, b, &[]),
            Some(b) => self.jump(sir, b, &[Loc::Mem(at)]),
            None => {
                self.end(Term::Unreachable);
                Ok(())
            }
        }
    }

    fn switch_variant(
        &mut self,
        sir: &sir::Function,
        value: ValueId,
        cases: &[(u32, sir::BlockId)],
        default: Option<sir::BlockId>,
    ) -> Result<(), Stop> {
        let ty = sir.values[value].ty;
        let db = self.cx.m.db;
        if let Some(set) = self.src.code.sets.get(&(value.index() as u32)).cloned() {
            return self.switch_error(sir, value, &set, cases, default);
        }
        if inner(db, ty) != ty {
            // It can only be `ok`.
            let v = self.loc(value)?;
            return match (cases.iter().find(|c| c.0 == 0), default) {
                (Some(c), _) => self.jump(sir, c.1, &[v]),
                (None, Some(b)) => match sir.blocks[b].params.is_empty() {
                    true => self.jump(sir, b, &[]),
                    false => self.jump(sir, b, &[v]),
                },
                (None, None) => {
                    self.end(Term::Unreachable);
                    Ok(())
                }
            };
        }
        let layout = self.layout(ty)?;
        let (Loc::Mem(at), Some((k, all))) = (self.loc(value)?, &layout.variants) else {
            return self.refuse("the variant of something else than an enum");
        };
        let tag = self.val(*k);
        self.emit(Inst::Load(tag, at));
        let variants = types::shape::variants(self.cx.m.db, ty).unwrap_or_default();
        for (n, b) in cases {
            let back = self.cur;
            self.cur = self.f.blocks.push(Block::default());
            let yes = self.cur;
            let mut fields = Vec::new();
            for (ty, offset) in variants[*n as usize].1.iter().zip(&all[*n as usize]) {
                fields.push(self.load(*ty, at.plus(*offset))?);
            }
            // What the value kept ends with it.
            for by in self.kept_at(ty, at)? {
                self.end_provided(by)?;
            }
            self.jump(sir, *b, &fields)?;
            self.cur = back;
            self.choose(*k, tag, *n as u64, yes);
        }
        match default {
            Some(b) => {
                let args: &[Loc] = match sir.blocks[b].params.is_empty() {
                    true => &[],
                    false => &[Loc::Mem(at)],
                };
                self.jump(sir, b, args)?;
            }
            None => self.end(Term::Unreachable),
        }
        Ok(())
    }
}
