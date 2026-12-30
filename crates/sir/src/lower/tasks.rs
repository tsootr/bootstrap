//! Tasks: `scope` and `spawn`.
//!
//! An open scope is undone like a `defer`: every way out of its block ends
//! it. A task's body is a closure that runs once, so what it captures are
//! its parameters.
//!
//! When a task fails, the block of its scope stops too, although the
//! function goes on. The calls in the block are therefore *guarded*: they
//! give `none` when that happens, and the function goes to the end of the
//! scope.

use super::closure::Capture;
use super::expr::strip;
use super::*;
use crate::declare::{result_ty, spawner_ty};
use types::Convention;
use types::Scalar;
use types::check::{racers, select_arms, select_call, select_operation, spawn_parts};

/// An open `scope`.
#[derive(Clone, Copy, Debug)]
pub(super) struct ScopeCx {
    /// Its `Spawner`, and the variable that `scope as s` gives it.
    value: ValueId,
    name: Option<LocalId>,
    /// The errors that its tasks give it.
    fails: Ty,
    /// The number of its entry, and of the handlers around it.
    entry: usize,
    handlers: usize,
    /// Where its block goes when a task fails, and whether anything does.
    failed: BlockId,
    used: bool,
    /// It is part of an action of a `defer`.
    in_cleanup: bool,
}

/// A scope that `begin_tasks` opened.
pub(super) struct OpenTasks {
    mark: usize,
    leaves: bool,
}

/// What a task runs.
#[derive(Clone, Copy)]
enum Runs<'t> {
    /// The body of the `spawn` with this node.
    Spawn(Node<'t>, Node<'t>),
    /// The block of the `timeout` with this node.
    Timeout(Node<'t>, Node<'t>),
    /// The body of the `parallel for` with this node.
    Pass(Node<'t>, Node<'t>),
}

impl<'a, 't> Lowerer<'a, 't> {
    pub(super) fn scope_expr(&mut self, n: Node<'t>) -> ValueId {
        let word = op_token(n).map_or("", |t| t.text());
        let (ty, block) = (self.ty(n), child(n, K::BLOCK));
        let Some(block) = block else {
            return self.b.unit();
        };
        match word {
            "timeout" => self.timeout(n, block, ty),
            "race" => self.race(n, block, ty),
            _ => self.scope(n, block, ty),
        }
    }

    /// The set of errors recorded for `n`.
    fn error_set(&self, n: Node<'t>) -> Ty {
        let members = self.facts.caught(n).unwrap_or_default().to_vec();
        self.pool.error_set(members)
    }

    /// Opens a scope whose tasks give it the errors `fails`.
    fn open_scope(&mut self, fails: Ty) -> ValueId {
        let spawner = spawner_ty(self.db);
        let value = self.b.push_value(Op::BeginScope, spawner);
        let failed = self.b.new_block();
        self.scopes.push(ScopeCx {
            value,
            name: None,
            fails,
            entry: self.open(),
            handlers: self.handlers.len(),
            failed,
            used: false,
            in_cleanup: self.in_cleanup,
        });
        self.enter(Entry::Scope(self.scopes.len() - 1), true);
        value
    }

    /// `scope { … }` and `scope as s { … }`, and what a `timeout` runs.
    fn scope(&mut self, n: Node<'t>, block: Node<'t>, ty: Ty) -> ValueId {
        let open = self.begin_tasks(n);
        let named = op_token(n).is_some_and(|t| t.text() == "scope");
        if let Some(name) = ident(n).filter(|_| named) {
            let id = self.declare(name.text(), spawner_ty(self.db), false, name.range().0);
            let cx = self.scopes.last_mut().expect("just added");
            cx.name = Some(id);
            let value = cx.value;
            self.b.store(Store::Any, id, value);
        }
        let v = self.block(block, ty);
        self.end_tasks(n, open);
        v
    }

    /// Opens the scope of `n`, a `scope` or a `parallel for`, whose tasks
    /// can fail with the errors recorded for it.
    pub(super) fn begin_tasks(&mut self, n: Node<'t>) -> OpenTasks {
        let fails = self.error_set(n);
        // Without a `try` or a `catch` around it, its errors leave the
        // function.
        let leaves = self.facts.tried(n).is_some();
        if leaves {
            self.handlers.push(Handler::Leave {
                node: n,
                context: None,
            });
        }
        let mark = self.open();
        self.open_scope(fails);
        OpenTasks { mark, leaves }
    }

    pub(super) fn end_tasks(&mut self, n: Node<'t>, open: OpenTasks) {
        self.at(n);
        self.close(open.mark);
        let cx = self.scopes.pop().expect("`begin_tasks` added it");
        if cx.used {
            let on = self.b.current();
            self.b.switch_to(cx.failed);
            self.end_scope(cx);
            // It failed, so it doesn't end well.
            self.b.end(Term::Unreachable);
            self.b.switch_to(on);
        }
        if open.leaves {
            self.handlers.pop();
        }
    }

    /// One pass of a `parallel for`: a task of its scope. `index` is the
    /// variable with the number of the pass.
    pub(super) fn loop_pass(&mut self, n: Node<'t>, body: Node<'t>, index: Option<Rc<str>>) {
        let ty = self.prelude_ty("Task", &[Ty::UNIT, self.error_set(n)]);
        let Some(s) = self.scopes.last().copied() else {
            return;
        };
        self.at(body);
        let how = TaskKind::Each(None);
        self.start_task(Runs::Pass(n, body), ty, (s.value, s.entry + 1), how, index);
    }

    /// Undoes the entry of the scope number `i`.
    pub(super) fn leave_scope(&mut self, i: usize, with_error: bool) {
        let cx = self.scopes[i];
        if with_error || (self.in_cleanup && !cx.in_cleanup) {
            let op = Op::EndScope {
                scope: cx.value,
                cancel: true,
            };
            self.b.push_value(op, Ty::UNIT);
            return;
        }
        let entries = self.entries.split_off(cx.entry);
        let handlers = self.handlers.split_off(cx.handlers);
        let loops = std::mem::take(&mut self.loops);
        self.end_scope(cx);
        self.entries.extend(entries);
        self.handlers.extend(handlers);
        self.loops = loops;
    }

    /// Waits for the tasks of a scope. Its error goes to the handler.
    fn end_scope(&mut self, cx: ScopeCx) {
        let ty = result_ty(self.db, Ty::UNIT, cx.fails);
        let op = Op::EndScope {
            scope: cx.value,
            cancel: false,
        };
        let v = self.guarded(op, ty);
        self.settle(v, Ty::UNIT, cx.fails);
    }

    /// An instruction that may wait, such as a call. In the block of a scope
    /// that can fail, it is guarded.
    fn guarded(&mut self, op: Op, ty: Ty) -> ValueId {
        // The scope isn't open for what runs after its end.
        let open = self.entries.len();
        let can_fail = |s: &ScopeCx| s.entry < open && s.fails != Ty::NEVER;
        let at = self.scopes.iter().rposition(can_fail);
        let Some(i) = at.filter(|_| !self.in_cleanup) else {
            let v = self.b.push_value(op, ty);
            if ty == Ty::NEVER {
                self.b.end(Term::Unreachable);
            }
            return v;
        };
        if self.b.ended() {
            return self.b.unit();
        }
        let option = self.prelude_ty("Option", &[ty]);
        let v = self.b.push_value(Op::Guarded(Box::new(op)), option);
        let (v, none) = self.unwrap_some(v, option);
        let on = self.b.current();
        self.b.switch_to(none);
        self.scopes[i].used = true;
        let ScopeCx { entry, failed, .. } = self.scopes[i];
        self.leave(entry + 1, true);
        self.b.goto(failed, Vec::new());
        self.b.switch_to(on);
        if ty == Ty::NEVER {
            self.b.end(Term::Unreachable);
        }
        v
    }

    /// A call whose result type is known.
    pub(super) fn call_as(&mut self, callee: Callee, mut args: Vec<Arg>, ty: Ty) -> ValueId {
        self.copy_read(&mut args);
        self.guarded(Op::Call(Box::new(callee), args), ty)
    }

    /// Copies what a call reads from a variable that it also changes, as in
    /// `self.set(self.n)`, when the type is copied implicitly.
    fn copy_read(&mut self, args: &mut [Arg]) {
        let changed = args.iter().filter_map(|a| match a {
            Arg::Mut(p) => Some(p.clone()),
            _ => None,
        });
        let changed: Vec<Place> = changed.collect();
        // Two items of a list may be the same one.
        let same =
            |a: &Proj, b: &Proj| a == b || matches!((a, b), (Proj::Index(_), Proj::Index(_)));
        let overlap = |a: &Place, b: &Place| {
            a.base == b.base && a.proj.iter().zip(&b.proj).all(|(a, b)| same(a, b))
        };
        for a in args {
            let (Arg::Read(p) | Arg::ReadAs(p, _)) = a else {
                continue;
            };
            let from = self.b.place_ty(p);
            if !self.is_cheap(from) || !changed.iter().any(|c| overlap(c, p)) {
                continue;
            }
            let v = self.b.load(Load::Use, p.clone());
            *a = Arg::Lend(match a {
                Arg::ReadAs(_, want) => self.convert(v, from, *want),
                _ => v,
            });
        }
    }

    /// `timeout(d) { … }`: its block is a task of a scope of its own, and
    /// the function waits for it until the time is over.
    fn timeout(&mut self, n: Node<'t>, block: Node<'t>, ty: Ty) -> ValueId {
        let d = self.duration(n);
        let own = self.error_set(block);
        let task_ty = self.prelude_ty("Task", &[ty, own]);
        let mark = self.open();
        // Errors are about the block, and not about the time.
        self.at(n);
        let value = self.open_scope(Ty::NEVER);
        let outside = self.scopes.last().map_or(0, |s| s.entry + 1);
        let task = self.start_task(
            Runs::Timeout(n, block),
            task_ty,
            (value, outside),
            TaskKind::Inside,
            None,
        );
        let late = self.prelude_ty("TimedOut", &[]);
        let mut fails = self.pool.members(own);
        fails.push(late);
        let fails = self.pool.error_set(fails);
        let args = vec![Arg::Own(task), Arg::Lend(d)];
        let result = result_ty(self.db, ty, fails);
        self.at(n);
        let v = self.method_call("Task", "within", &[ty, own], args, result);
        let v = self.settle(v, ty, fails);
        self.close(mark);
        self.scopes.pop();
        v
    }

    /// The duration of `timeout(d)` or `after(d)`.
    fn duration(&mut self, n: Node<'t>) -> ValueId {
        let args = child(n, K::ARG_LIST).into_iter();
        let mut args = args.flat_map(|a| a.child_nodes());
        match args.find_map(|a| exprs(a).last().copied()) {
            Some(e) => self.expr(e, Ty::scalar(Scalar::Duration)),
            None => self.b.unit(),
        }
    }

    /// `race { spawn a; spawn b }`.
    fn race(&mut self, n: Node<'t>, block: Node<'t>, ty: Ty) -> ValueId {
        let done = self.join(ty);
        let mark = self.open();
        let fails = self.error_set(n);
        let value = self.open_scope(Ty::NEVER);
        let mut tasks = Vec::new();
        for r in racers(block).into_iter().flatten() {
            let v = self.spawn(r);
            tasks.push((r, self.temp(v)));
        }
        self.at(n);
        let first = self.method_call("Spawner", "first", &[], vec![Arg::Lend(value)], Ty::INT);
        for (i, (r, task)) in tasks.into_iter().enumerate() {
            let k = self.b.constant(Const::Int(i as i128), Ty::INT);
            let is = self.b.binary(BinOp::Eq, first, k);
            let next = self.b.new_block();
            self.go_if(is, next);
            let task_ty = self.ty(r);
            if let Some(of) = self.as_prelude(task_ty, "Task") {
                let result = result_ty(self.db, of[0], of[1]);
                let task = Arg::Own(self.b.load(Load::Use, task));
                let v = self.method_call("Task", "join", &of, vec![task], result);
                let v = self.settle(v, of[0], of[1]);
                let v = self.convert(v, of[0], ty);
                let entries = self.entries.clone();
                self.leave(mark, false);
                self.give(done, v);
                self.entries = entries;
                self.set_cleanup();
            }
            self.b.switch_to(next);
        }
        _ = fails;
        self.b.end(Term::Unreachable);
        self.entries.truncate(mark);
        self.set_cleanup();
        self.scopes.pop();
        self.land(done)
    }

    // ---- `select` -----------------------------------------------------------

    /// The variable that has the value of `n`, evaluated before.
    pub(super) fn is_given(&mut self, n: Node<'t>) -> Option<LocalId> {
        let found = self.given.iter().rev().find(|g| g.0 == n.id());
        found.map(|g| g.1).or_else(|| self.old(n))
    }

    /// Evaluates `n` now, for the code that uses it later.
    pub(super) fn give_now(&mut self, n: Node<'t>) {
        let v = match n.kind() {
            K::CLOSURE => self.closure(n, false),
            _ => self.value(n),
        };
        let id = self.temp(v);
        self.given.push((n.id(), id));
    }

    /// `select { v = rx.recv() => …, … }`: waits until an arm is ready, and
    /// then runs its operation, which no other task comes before.
    pub(super) fn select(&mut self, n: Node<'t>) -> ValueId {
        let ty = self.ty(n);
        let done = self.join(ty);
        let mark = self.open();
        let given = self.given.len();
        let (mut ops, mut timers, mut order) = (Vec::new(), Vec::new(), Vec::new());
        let mut default = None;
        for arm in select_arms(n) {
            match op_token(arm).map_or("", |t| t.text()) {
                "after" => {
                    timers.push(self.duration(arm));
                    order.push((arm, None, timers.len() - 1));
                }
                "default" => default = Some(arm),
                _ => {
                    let Some(op) = select_operation(arm) else {
                        continue;
                    };
                    let Some((call, channel, name)) = select_call(op) else {
                        continue;
                    };
                    let channel = strip(channel);
                    if !self.is_place(channel) {
                        self.give_now(channel);
                    }
                    let owner = if name == "recv" { "Receiver" } else { "Sender" };
                    let ty = self.ty(channel);
                    let of = self.as_prelude(ty, owner).unwrap_or_else(|| [].into());
                    let place = self.place(channel, false);
                    self.at(call);
                    let v = self.method_call(owner, "arm", &of, vec![Arg::Read(place)], Ty::INT);
                    ops.push(v);
                    order.push((arm, Some(op), ops.len() - 1));
                    let args = child(call, K::ARG_LIST).into_iter();
                    for a in args.flat_map(|a| a.child_nodes()) {
                        if let Some(e) = exprs(a).last() {
                            self.give_now(strip(*e));
                        }
                    }
                }
            }
        }
        self.at(n);
        let (first_timer, has_timers) = (ops.len(), !timers.is_empty());
        let list = |l: &mut Self, vs: Vec<ValueId>, of: Ty| {
            let ty = l.prelude_ty("List", &[of]);
            let v = l.b.push_value(Op::Make(vs), ty);
            Arg::Read(l.temp(v).into())
        };
        let ops = list(self, ops, Ty::INT);
        let timers = list(self, timers, Ty::scalar(Scalar::Duration));
        let bool_ty = Ty::scalar(Scalar::Bool);
        let poll = self.b.constant(Const::Bool(default.is_some()), bool_ty);
        let line = match has_timers {
            true => self.prelude_call("clock_line", &[], Vec::new(), Ty::INT),
            false => self.b.constant(Const::Int(0), Ty::INT),
        };
        let args = vec![ops, timers, Arg::Lend(poll), Arg::Lend(line)];
        let ready = self.prelude_call("select_wait", &[], args, Ty::INT);
        for (arm, op, i) in order {
            let i = if op.is_some() { i } else { first_timer + i };
            let k = self.b.constant(Const::Int(i as i128), Ty::INT);
            let is = self.b.binary(BinOp::Eq, ready, k);
            let next = self.b.new_block();
            self.go_if(is, next);
            let entries = self.entries.clone();
            if let Some(op) = op {
                let v = self.value(op);
                let pat = arm
                    .child_nodes()
                    .find_map(|p| Some((p, self.facts.pat(p)?)));
                if let Some((p, (_, pat))) = pat {
                    self.bind_value(p, pat, v);
                }
            }
            self.arm_body(arm, done, mark);
            self.entries = entries;
            self.set_cleanup();
            self.b.switch_to(next);
        }
        match default {
            Some(arm) => self.arm_body(arm, done, mark),
            None => self.b.end(Term::Unreachable),
        }
        self.entries.truncate(mark);
        self.set_cleanup();
        self.given.truncate(given);
        self.land(done)
    }

    // ---- `spawn` ------------------------------------------------------------

    pub(super) fn spawn(&mut self, n: Node<'t>) -> ValueId {
        let ty = self.ty(n);
        let (spawner, body) = spawn_parts(n);
        let Some(body) = body else {
            return self.b.unit();
        };
        // The variables with a home below `outside` outlive the scope.
        let (scope, outside) = match spawner {
            None => match self.scopes.last() {
                Some(s) => (s.value, s.entry + 1),
                None => {
                    self.missing(n, "`spawn` outside a `scope`");
                    return self.b.unit();
                }
            },
            Some(s) => {
                let v = self.expr(s, spawner_ty(self.db));
                let id = match strip(s).kind() {
                    K::NAME_REF => self.lookup(strip(s).text().trim(), false),
                    _ => None,
                };
                let mut known = self.scopes.iter().rev();
                match known.find(|s| s.name.is_some() && s.name == id) {
                    Some(s) => (s.value, s.entry + 1),
                    None => (v, 0),
                }
            }
        };
        self.at(n);
        let how = match self.def(n) {
            Some(Def::Spawn { joined: true }) => TaskKind::Joined,
            _ => TaskKind::Plain,
        };
        self.start_task(Runs::Spawn(n, body), ty, (scope, outside), how, None)
    }

    /// Starts a task of type `ty` in `scope`. The variables with a home
    /// below `outside` outlive that scope. `index` is the variable that is
    /// another number in each task.
    fn start_task(
        &mut self,
        runs: Runs<'t>,
        ty: Ty,
        (scope, outside): (ValueId, usize),
        how: TaskKind,
        index: Option<Rc<str>>,
    ) -> ValueId {
        let (Runs::Spawn(n, _) | Runs::Timeout(n, _) | Runs::Pass(n, _)) = runs;
        let Some(of) = self.as_prelude(ty, "Task") else {
            self.missing(n, "a task whose type isn't known");
            return self.b.unit();
        };
        // Once to find out what it captures, and once with that as its
        // parameters.
        let seen = self.task(runs, (of[0], of[1]), &[]);
        let used = seen.captured.clone();
        let gives = gives_away(&seen, &used);
        if let Some(u) = seen.unsupported {
            self.unsupported.get_or_insert(u);
            return self.b.unit();
        }
        let mut params = Vec::new();
        let mut args = Vec::new();
        for (c, gives) in used.iter().zip(gives) {
            let ty = seen.b.function().locals[c.id].ty;
            let id = self.lookup(&c.name, c.mutable).expect("it was visible");
            let borrows = self.home(id) < outside && gives.is_none();
            let (conv, arg) = match (borrows, c.mutable) {
                (false, _) => {
                    // A mistake is shown where the task gives the variable away.
                    self.b.set_span(gives.unwrap_or(self.span));
                    let v = self.b.load(Load::Use, id);
                    self.b.set_span(self.span);
                    (Convention::Own, Arg::Own(v))
                }
                (_, true) => (Convention::Mut, Arg::Mut(id.into())),
                (_, false) => (Convention::Read, Arg::Read(id.into())),
            };
            params.push((c.name.clone(), ty, conv));
            args.push(arg);
        }
        let task = self.task(runs, (of[0], of[1]), &params);
        match task.finish() {
            Ok(mut f) => {
                for (l, c) in f.locals.iter_mut().zip(&used) {
                    l.mutable = c.mutable;
                }
                f.caps = crate::required::required(self.db, &f);
                let body = self.b.add_closure(f);
                let is_index = |c: &Capture| Some(&c.name) == index.as_ref() && !c.mutable;
                let how = match how {
                    TaskKind::Each(_) => {
                        let at = used.iter().position(is_index);
                        TaskKind::Each(at.map(|i| i as u32))
                    }
                    how => how,
                };
                let op = Op::Spawn {
                    scope,
                    how,
                    body,
                    args,
                };
                self.b.push_value(op, ty)
            }
            Err(u) => {
                self.unsupported.get_or_insert(u);
                self.b.unit()
            }
        }
    }

    /// The body of a task as a function with the parameters `params`.
    fn task(
        &mut self,
        runs: Runs<'t>,
        (ret, fails): (Ty, Ty),
        params: &[(Rc<str>, Ty, Convention)],
    ) -> Lowerer<'a, 't> {
        let tys = params.iter().map(|p| (p.2, p.1)).collect();
        let ty = self.pool.intern(TyKind::Fn(tys, ret, fails));
        let names = params.iter().map(|p| Some(p.0.clone())).collect();
        let f = self.closure_fn(ty, names).expect("a function type");
        let mut l = Lowerer::new(self.db, self.file, self.facts, f, HashMap::new());
        l.outer = self.visible();
        let (Runs::Spawn(n, body) | Runs::Timeout(n, body) | Runs::Pass(n, body)) = runs;
        l.at(n);
        if let Runs::Timeout(..) = runs {
            let v = l.scoped(|l| l.scope(n, body, ret));
            l.return_value(v);
            return l;
        }
        if matches!(runs, Runs::Spawn(..)) && self.facts.tried(n).is_some() {
            // `spawn f()`: the failures of the call.
            l.handlers.push(Handler::Leave {
                node: n,
                context: None,
            });
        }
        let v = l.scoped(|l| l.body_value(body, ret));
        l.return_value(v);
        l
    }

    // ---- How long variables live ---------------------------------------------

    /// One more than the entry that owns the storage of a variable: a name
    /// that a loop or a pattern gives to a part of a value lives as long as
    /// that value. 0 for what is captured.
    pub(super) fn home(&self, id: LocalId) -> usize {
        if let Some(h) = self.homes.get(&Base::Local(id)) {
            return *h;
        }
        let at = self
            .entries
            .iter()
            .position(|e| matches!(e.entry, Entry::Local { id: x, .. } if x == id));
        at.map_or(0, |i| i + 1)
    }

    /// The home of the storage that `p` is a part of.
    fn home_of(&self, p: &Place) -> usize {
        match &p.base {
            Base::Local(l) => self.home(*l),
            Base::Access(_) => self.homes.get(&p.base).copied().unwrap_or(usize::MAX),
            Base::Item(_) => 0,
        }
    }

    /// `base` gives access to a part of `p`, or names it.
    pub(super) fn part_of(&mut self, base: Base, p: &Place) {
        let home = self.home_of(p);
        self.homes.insert(base, home);
    }
}

/// For each capture of the body `l`, where the body gives it away first.
fn gives_away(l: &Lowerer, captures: &[Capture]) -> Vec<Option<Span>> {
    let f = l.b.function();
    let mut used = vec![false; f.values.len()];
    for b in f.blocks.iter() {
        let mut see = |v: ValueId, _| used[base::idx::Idx::index(v)] = true;
        b.insts.iter().for_each(|i| i.op.each_use(&mut see));
        if let Some(t) = &b.term {
            t.each_use(&mut see);
            t.each_target(&mut |_, args| args.iter().for_each(|v| see(*v, Use::Take)));
        }
    }
    let insts = || f.blocks.iter().flat_map(|b| &b.insts);
    let gives = |c: &Capture| {
        // The names for parts of it.
        let mut names = vec![c.id];
        // An element can't be moved, so it isn't a reason to give away the variable.
        let is = |names: &[LocalId], p: &Place| {
            matches!(p.base, Base::Local(l) if names.contains(&l))
                && !p.proj.iter().any(|x| matches!(x, Proj::Index(_)))
        };
        for i in insts() {
            if let Op::Bind { local, place, .. } = &i.op
                && is(&names, place)
            {
                names.push(*local);
            }
        }
        let is_gift = |i: &&Inst| match (&i.op, i.result) {
            (Op::Load(Load::Use, p), Some(v)) => {
                let ty = f.values[v].ty;
                let copied = l.is_plain(ty) || types::shape::is_counted(l.db, ty, &f.bounds);
                used[base::idx::Idx::index(v)] && !copied && is(&names, p)
            }
            _ => false,
        };
        insts().filter(is_gift).map(|i| i.span).min_by_key(|s| s.lo)
    };
    captures.iter().map(gives).collect()
}
