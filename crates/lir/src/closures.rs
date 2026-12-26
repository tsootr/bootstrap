//! Function values (`docs/internals/specs/lir.md`, function values).

use crate::ir::*;
use crate::layout::Layout;
use crate::lower::{Loc, Lower, Stop, func_id};
use sir::Arg;
use types::{Convention, Ty};

/// What a closure captured, in memory: the address of the function that
/// adds the steps that destroy it, or 0, and then each capture.
#[derive(Clone, Debug, Default)]
pub(crate) struct Env {
    pub size: u32,
    pub align: u32,
    pub parts: Vec<Part>,
    /// It has the context after the first address.
    pub context: bool,
    /// Nothing in it is borrowed, so the closure can leave the function that
    /// made it: what it captured is on the heap.
    pub on_heap: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Part {
    pub at: u32,
    pub ty: Ty,
    pub how: Convention,
    /// The value itself, and not the address of a variable.
    pub inside: bool,
}

impl Lower<'_, '_, '_> {
    /// The captures of the function `id`.
    pub(crate) fn env(&mut self, id: mono::FuncId) -> Result<Env, Stop> {
        let of = &self.cx.p.funcs[id];
        let code = of.code.clone();
        let count = of.captured.unwrap_or(0) as usize;
        let context = of.context;
        let mut env = Env {
            size: if context { 16 } else { 8 },
            align: 8,
            context,
            on_heap: true,
            ..Env::default()
        };
        for l in code.f.param_locals().take(count) {
            let layout = self.layout(l.ty)?;
            let how = l.param.unwrap_or(Convention::Read);
            let inside = match how {
                Convention::Own => true,
                Convention::Read => layout.scalar.is_some(),
                Convention::Mut => false,
            };
            env.on_heap &= how == Convention::Own;
            let (size, align) = if inside {
                (layout.size, layout.align)
            } else {
                (8, 8)
            };
            let at = env.size.next_multiple_of(align);
            env.parts.push(Part {
                at,
                ty: l.ty,
                how,
                inside,
            });
            env.size = at + size;
            env.align = env.align.max(align);
        }
        // A loop can start several tasks before the first one runs.
        env.on_heap |= of.task;
        Ok(env)
    }

    /// The code and the captures of a new closure.
    pub(crate) fn make_closure(
        &mut self,
        sir: &sir::Function,
        id: mono::FuncId,
        args: &[Arg],
        to: Addr,
    ) -> Result<Loc, Stop> {
        let code = self.symbol(Symbol::Func(func_id(id)));
        self.emit(Inst::Store(to, code));
        if args.is_empty() && !self.has_context(id) {
            let none = self.num(Kind::I64, 0);
            self.emit(Inst::Store(to.plus(8), none));
            return Ok(Loc::Mem(to));
        }
        let env = self.env(id)?;
        // A closure that borrows ends before the function does.
        let at = match env.on_heap {
            true => Addr::Val(self.allocate(env.size)?, 0),
            false => self.slot(&Layout::of(env.size, env.align)),
        };
        if env.context {
            // The implementations of what it requires, the first one in front.
            let now = self.context();
            let mut kept = self.num(Kind::I64, 0);
            let code = self.cx.p.funcs[id].code.clone();
            for cap in code.f.caps.iter().rev() {
                let provided = &self.cx.p.provided;
                let Some(n) = provided.iter().position(|p| p == cap) else {
                    continue;
                };
                let (cap, link) = (self.num(Kind::I64, n as u64), self.val(Kind::I64));
                self.helper("keep_link", Some(link), vec![now, cap, kept])?;
                kept = link;
            }
            self.emit(Inst::Store(at.plus(8), kept));
        }
        let mut works = env.on_heap || env.context;
        for p in &env.parts {
            works |= p.how == Convention::Own && self.drop_id(p.ty)?.is_some();
        }
        let end = match works {
            true => {
                let end = self.cx.glue(crate::lower::Glue::Env(id));
                self.symbol(Symbol::Func(end))
            }
            false => self.num(Kind::I64, 0),
        };
        self.emit(Inst::Store(at, end));
        for (p, a) in env.parts.iter().zip(args) {
            let to = at.plus(p.at);
            if p.inside {
                let v = self.given(sir, a)?;
                self.store(p.ty, to, v)?;
            } else {
                let from = match a {
                    Arg::Read(q) | Arg::Mut(q) => self.place(sir, q)?,
                    Arg::Own(v) | Arg::Lend(v) => match self.loc(*v)? {
                        Loc::Mem(at) => at,
                        _ => self.slot(&Layout::of(0, 1)),
                    },
                    Arg::ReadAs(q, to) => {
                        let (ty, at) = (self.place_ty(sir, q)?, self.place(sir, q)?);
                        self.lent_as(ty, *to, at)?
                    }
                };
                let from = self.address(from);
                self.emit(Inst::Store(to, from));
            }
        }
        let at = self.address(at);
        self.emit(Inst::Store(to.plus(8), at));
        Ok(Loc::Mem(to))
    }

    /// Calls the function value at `f`.
    pub(crate) fn call_value(&mut self, f: Addr, result: Loc, args: Vec<Val>) -> Result<(), Stop> {
        let (code, env) = (self.val(Kind::I64), self.val(Kind::I64));
        self.emit(Inst::Load(code, f));
        self.emit(Inst::Load(env, f.plus(8)));
        let mut given = vec![env];
        given.extend(args);
        self.call_into(result, Callee::Addr(code), given);
        Ok(())
    }

    /// The body of the function that destroys what the closure `id`
    /// captured, whose address is its parameter.
    pub(crate) fn drop_env(&mut self, id: mono::FuncId) -> Result<(), Stop> {
        let env = self.env(id)?;
        let task = self.cx.p.funcs[id].task;
        self.cur = self.pad();
        let this = self.val(Kind::I64);
        let list = self.val(Kind::I64);
        self.f.params.extend([this, list]);
        let mut all = Vec::new();
        for p in &env.parts {
            // The body of a task destroys what is its own, as `sir` says.
            if p.how == Convention::Own && !task {
                all.push(crate::drops::Step::Value(
                    p.ty,
                    Addr::Val(this, p.at as i32),
                ));
            }
        }
        if env.context {
            let at = Addr::Val(this, 8);
            all.push(crate::drops::Step::Links(at));
        }
        if env.on_heap {
            all.push(crate::drops::Step::Free(this, env.size));
        }
        self.if_not_null(list, |l| {
            l.push_steps(list, all.clone())?;
            l.end(Term::Return(None));
            l.cur = l.pad();
            Ok(())
        })?;
        self.steps(all)?;
        self.end(Term::Return(None));
        self.f.name = format!("{{drop {}}}", self.cx.p.funcs[id].code.name);
        Ok(())
    }

    /// Destroys the function value at `at`.
    pub(crate) fn drop_closure(&mut self, at: Addr) -> Result<(), Stop> {
        let env = self.val(Kind::I64);
        self.emit(Inst::Load(env, at.plus(8)));
        self.if_not_null(env, |l| {
            let end = l.val(Kind::I64);
            l.emit(Inst::Load(end, Addr::Val(env, 0)));
            l.if_not_null(end, |l| {
                let direct = l.num(Kind::I64, 0);
                l.call(None, Callee::Addr(end), vec![env, direct]);
                Ok(())
            })
        })
    }
    /// Adds the step that destroys the function value at `at`.
    pub(crate) fn spread_closure(&mut self, at: Addr, list: Val) -> Result<(), Stop> {
        let env = self.val(Kind::I64);
        self.emit(Inst::Load(env, at.plus(8)));
        self.if_not_null(env, |l| {
            let end = l.val(Kind::I64);
            l.emit(Inst::Load(end, Addr::Val(env, 0)));
            l.if_not_null(end, |l| l.push_call(list, end, env))
        })
    }
}
