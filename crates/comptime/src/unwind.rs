//! Destroying values, and panics.
//!
//! A frame without code destroys a list of values, the last one first. It
//! calls the `drop` of a value, then puts its parts in the list. So a deep
//! value, such as a long chain of boxes, needs no deep recursion.

use crate::instance::Target;
use crate::run::{Code, Ending, Fault, Flow, Frame, Machine, Panic, Stop, To, Why};
use crate::value::*;
use base::source::Span;
use sir::{Blame, BlockId, Clause, Op};
use std::rc::Rc;
use types::shape::{fields, variants};
use types::{Convention, Ty, TyKind, pool};

/// A value to destroy.
#[derive(Debug)]
pub struct Work {
    pub value: Value,
    pub ty: Ty,
    /// Its own `drop` was called.
    pub called: bool,
}

/// The clause of `code` that the code at `at` belongs to.
pub fn clause_at(code: &Code, at: Span) -> Option<&Clause> {
    let mut all = code.f.clauses.iter();
    all.find(|c| c.span.file == at.file && c.span.lo <= at.lo && at.hi <= c.span.hi)
}

impl Machine<'_> {
    /// Destroys a value. The current frame goes on as `to` says.
    pub fn destroy(&mut self, v: Value, ty: Ty, to: To) -> Result<Flow, Stop> {
        let shared = matches!(v, Value::Shared(_));
        if v.is_scalar() || v.is_empty() || !(shared || self.info(ty).works) {
            return Ok(Flow::Next);
        }
        self.destroy_all(vec![(v, ty)], to, None)
    }

    /// Destroys values, the first one first. `panic` goes on afterwards.
    pub fn destroy_all(
        &mut self,
        vs: Vec<(Value, Ty)>,
        to: To,
        panic: Option<Box<Panic>>,
    ) -> Result<Flow, Stop> {
        let work = vs.into_iter().rev().map(|(value, ty)| Work {
            value,
            ty,
            called: false,
        });
        let frame = Frame {
            parent: Some(self.cur),
            to,
            panic,
            work: work.collect(),
            ..Frame::empty()
        };
        self.push(frame)
    }

    /// One step of the current frame, which destroys values.
    pub fn drop_step(&mut self) -> Result<(), Stop> {
        loop {
            self.steps += 1;
            let id = self.cur;
            let f = self.frame_mut();
            let Some(top) = f.work.last_mut() else {
                match f.panic.take() {
                    Some(p) => self.pop_panicking(p)?,
                    None => {
                        self.finish(Value::Unit)?;
                    }
                }
                return Ok(());
            };
            let ty = top.ty;
            let called = std::mem::replace(&mut top.called, true);
            let shared = matches!(top.value, Value::Shared(_));
            let n = f.work.len() as u32 - 1;
            // A value behind a `dyn` has its own type.
            let info = self.info(ty);
            // An implementation of a capability ends with its last keeper.
            if !called
                && !shared
                && let Some(drop) = &info.drop
            {
                let Target::Code(code) = drop else {
                    return Err(Stop::Fault(Fault::Internal("a `drop` without code".into())));
                };
                let this = Value::Ref(Rc::new(Root::Work(id, n).into()));
                self.enter(code.clone(), vec![this], None, To::Same)?;
                return Ok(());
            }
            let Some(w) = self.frame_mut().work.pop() else {
                continue;
            };
            self.take_apart(w.value, ty);
        }
    }

    /// Puts the parts of a value whose `drop` ran in the list of the current
    /// frame, so that the first one is destroyed first.
    fn take_apart(&mut self, v: Value, ty: Ty) {
        let tys = self.part_tys(&v, ty);
        let mut parts: Vec<(Value, Ty)> = Vec::new();
        match v {
            Value::Many(mut vs) | Value::Enum(_, mut vs) => {
                if let Some(Value::Caps(_)) = vs.last()
                    && let Some(Value::Caps(c)) = vs.pop()
                {
                    self.release_caps(&c);
                }
                parts.extend(vs.into_iter().zip(tys));
                if let TyKind::Adt(i, _) = pool(self.db).kind(ty)
                    && &*i.name == "OwnItems"
                {
                    // The next item is its last value.
                    parts.reverse();
                }
            }
            Value::Box(v) => parts.extend(tys.first().map(|t| (*v, *t))),
            Value::Dyn(t, v) => parts.push((*v, t)),
            Value::Handle(id) | Value::Shared(id) => parts.extend(self.heap.release(id)),
            Value::Weak(id) => self.heap.release_weak(id),
            Value::Closure(c) => {
                let locals = c.code.f.param_locals();
                for (v, l) in c.captures.into_iter().zip(locals) {
                    if l.param == Some(Convention::Own) {
                        parts.push((v, l.ty));
                    }
                }
                self.release_caps(&c.caps);
            }
            _ => {}
        }
        parts.append(&mut self.trash);
        for (value, ty) in parts.into_iter().rev() {
            let shared = matches!(value, Value::Shared(_));
            if !value.is_empty() && !value.is_scalar() && (shared || self.info(ty).works) {
                self.frame_mut().work.push(Work {
                    value,
                    ty,
                    called: false,
                });
            }
        }
    }

    /// The types of the parts of `v`, in order.
    pub fn part_tys(&mut self, v: &Value, ty: Ty) -> Vec<Ty> {
        match (v, pool(self.db).kind(ty)) {
            (Value::Many(_), TyKind::Tuple(ts)) => ts.to_vec(),
            (Value::Many(vs), TyKind::Array(t, _)) => vec![t; vs.len()],
            (Value::Many(vs), TyKind::Adt(i, args)) => match fields(self.db, ty) {
                Some(fs) if !fs.is_empty() => fs.into_iter().map(|f| f.1).collect(),
                _ if matches!(&*i.name, "List" | "OwnItems") => vec![args[0]; vs.len()],
                _ => Vec::new(),
            },
            (Value::Enum(n, _), _) => {
                let mut all = variants(self.db, ty).unwrap_or_default();
                match (*n as usize) < all.len() {
                    true => all.swap_remove(*n as usize).1,
                    false => Vec::new(),
                }
            }
            (Value::Box(_), TyKind::Adt(_, args)) => args.to_vec(),
            _ => Vec::new(),
        }
    }

    /// Ends the hold of a value on its implementations. What nothing keeps
    /// any more goes to `trash`.
    pub fn release_caps(&mut self, caps: &Caps) {
        let mut at = caps.as_ref();
        while let Some(c) = at {
            if let Some((_, id)) = c.by {
                let last = self.heap.release(id);
                self.trash.extend(last);
            }
            at = c.next.as_ref();
        }
    }

    /// Ends the hold of the current call on the implementations that its
    /// `self` had. Gives those that nothing keeps any more.
    pub fn end_holds(&mut self) -> Vec<(Value, Ty)> {
        let n = std::mem::take(&mut self.frame_mut().holds);
        let mut at = match n {
            0 => None,
            _ => self.frame().caps.clone(),
        };
        let mut out = Vec::new();
        for _ in 0..n {
            let Some(c) = at else { break };
            out.extend(c.by.and_then(|(_, id)| self.heap.release(id)));
            at = c.next.clone();
        }
        out
    }

    // ---- Panics ---------------------------------------------------------------

    /// Starts to unwind, unless the panic would go through a frame that cleans
    /// up because of another one: that ends the program at once.
    pub fn start_unwind(&mut self, p: Box<Panic>) -> Result<(), Stop> {
        let mut at = (p.why == Why::Panic).then_some(self.cur);
        while let Some(i) = at {
            let f = &mut self.frames[i as usize];
            if let Some(first) = f.panic.take() {
                self.abort(p, first);
                return Ok(());
            }
            at = match f.to {
                To::Catch(_) | To::CatchGuard(_) | To::Top => None,
                _ => f.parent,
            };
        }
        self.unwind(p)
    }

    fn abort(&mut self, second: Box<Panic>, first: Box<Panic>) {
        self.end_frames();
        self.ended = Some(Ending::Fault(Fault::Aborted(second, first)));
    }

    /// Goes from the instruction that panicked to the first code that cleans
    /// up, or to the end.
    pub fn unwind(&mut self, p: Box<Panic>) -> Result<(), Stop> {
        // A loop, because any number of functions can be active.
        let mut p = Some(p);
        while let Some(now) = p {
            p = self.unwind_frame(now)?;
        }
        Ok(())
    }

    /// The panic, when it goes on in the caller, now the current frame.
    fn unwind_frame(&mut self, mut p: Box<Panic>) -> Result<Option<Box<Panic>>, Stop> {
        if let Why::Stopped(s) = p.why
            && self.is_frame_of(s)
        {
            match self.stopped_here(s) {
                Some(of_task) => p = of_task,
                None => return Ok(None),
            }
        }
        let f = self.frame_mut();
        if let Some(first) = f.panic.take() {
            self.abort(p, first);
            return Ok(None);
        }
        let Some(code) = &f.code else {
            // The rest of the values is destroyed first.
            f.panic = Some(p);
            return Ok(None);
        };
        let inst = code.f.blocks[f.block].insts.get(f.at);
        if !code.f.clauses.is_empty()
            && p.why == Why::Panic
            && let Some(i) = inst.filter(|i| !matches!(i.op, Op::Violated(..)))
        {
            // A panic in a clause is a violation of it.
            if let Some(c) = clause_at(code, i.span) {
                let inner = p.message.replace('\n', "\n    ");
                let text = format!("{}\n  panic:    {inner}", c.text);
                let blame = c.blame;
                p.message = self.violation(blame, &text);
            }
        }
        let f = self.frame_mut();
        let Some(code) = &f.code else {
            return Ok(None);
        };
        let inst = code.f.blocks[f.block].insts.get(f.at);
        match inst.and_then(|i| i.cleanup) {
            Some(b) => {
                self.clean_up(b, p);
                Ok(None)
            }
            None => self.pop_frame(p),
        }
    }

    fn clean_up(&mut self, block: BlockId, p: Box<Panic>) {
        let f = self.frame_mut();
        f.panic = Some(p);
        f.block = block;
        f.at = 0;
    }

    /// Ends the current frame because of a panic, which goes on in its
    /// caller.
    pub fn pop_panicking(&mut self, p: Box<Panic>) -> Result<(), Stop> {
        match self.pop_frame(p)? {
            Some(p) => self.unwind(p),
            None => Ok(()),
        }
    }

    fn pop_frame(&mut self, p: Box<Panic>) -> Result<Option<Box<Panic>>, Stop> {
        let trash = self.end_holds();
        if !trash.is_empty() {
            // The panic comes back to this frame afterwards.
            self.destroy_all(trash, To::Same, Some(p))?;
            return Ok(None);
        }
        let f = self.pop();
        match f.to {
            To::Top if self.tasks.is_main() => {
                self.ended = Some(Ending::Panic(p));
                Ok(None)
            }
            To::Top => self.task_ended(Err(p)).map(|()| None),
            // A task that is stopped goes through `isolate`.
            To::Catch(r) | To::CatchGuard(r) if p.why == Why::Panic => {
                let v = self.task_panicked(&p);
                let gives = f.code.as_ref().map(|c| c.f.result);
                let v = self.isolated(f.to, gives, Value::result(Err(v)));
                self.put(f.to, r, v);
                self.frame_mut().at += 1;
                Ok(None)
            }
            _ => Ok(Some(p)),
        }
    }

    /// `TaskPanicked { message, backtrace }`.
    fn task_panicked(&self, p: &Panic) -> Value {
        let lines: Vec<String> = p.trace.iter().map(|l| self.line(l)).collect();
        let trace = Value::Many(vec![Value::str(lines.join("\n"))]);
        Value::Many(vec![Value::str(p.message.clone()), trace])
    }

    /// Where the function was called that the current frame checks: in the
    /// program, or in a clause.
    fn caller(&self) -> Option<Span> {
        let mut at = self.frame().parent;
        while let Some(f) = at.and_then(|i| self.frames.get(i as usize)) {
            if let Some(code) = &f.code
                && let Some(i) = code.f.blocks[f.block].insts.get(f.at)
                && (!code.std || clause_at(code, i.span).is_some())
            {
                return Some(i.span);
            }
            at = f.parent;
        }
        None
    }

    /// The file, the line and the column of `at`.
    pub fn place_of(&self, at: Span) -> Option<String> {
        let at = resolve::generated::origin(self.db, at);
        let file = self.sources?.file(at.file);
        let c = file.line_col(at.lo);
        Some(format!("{}:{}:{}", file.path, c.line, c.col))
    }

    /// The report about a clause of the current function that doesn't hold.
    pub fn violation(&self, blame: Blame, text: &str) -> String {
        let mut out = format!("contract violated: {text}");
        let place = |at: Span| self.place_of(at);
        let f = self.frame().code.as_ref();
        let here = f.and_then(|c| place(c.f.span));
        let caller = self.caller().and_then(place);
        let lines = match blame {
            Blame::Caller => vec![("caller", caller, true), ("callee", here, false)],
            Blame::Function => vec![("function", here, true)],
            Blame::Type => vec![("type", here, true)],
        };
        for (what, place, blamed) in lines {
            let Some(place) = place else { continue };
            let arrow = if blamed { "  <- blamed" } else { "" };
            out.push_str(&format!("\n  {:<9} {place}{arrow}", format!("{what}:")));
        }
        if blame == Blame::Caller
            && let Some(p) = &self.testing.property
            && self.caller().is_some_and(|at| p.test.contains(at))
        {
            *p.refused.borrow_mut() = Some(out.clone());
        }
        out
    }

    /// A line of a backtrace: ``at src/main.tsr:2:5 in `third` ``.
    pub fn line(&self, l: &crate::run::Line) -> String {
        if l.name.is_empty() {
            return "… and more".into();
        }
        let Some(sources) = self.sources else {
            return format!("in `{}`", l.name);
        };
        let file = sources.file(l.span.file);
        let at = file.line_col(l.span.lo);
        format!("at {}:{}:{} in `{}`", file.path, at.line, at.col, l.name)
    }
}
