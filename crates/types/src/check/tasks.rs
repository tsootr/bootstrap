//! Tasks: `scope`, `spawn` and where their errors go
//! (`https://github.com/tsootr/reference/blob/main/concurrency.md`).

use super::facts::Def;
use super::fails::{Raised, Sink};
use super::{Checker, Local, LocalKind, expr};
use crate::infer::VarKind;
use crate::ty::{Ty, TyKind};
use base::diag::{Diagnostic, codes};
use base::source::Span;
use std::rc::Rc;
use syntax::{Element, Node, SyntaxKind as K};

/// An open `scope`.
#[derive(Debug)]
pub(crate) struct ScopeCx {
    /// Where its name is declared, for `scope as s`.
    name: Option<Span>,
    /// The number of scopes of names outside its block.
    pub(crate) outside: usize,
    /// The errors of its tasks that nothing surely joins.
    raised: Vec<Raised>,
    /// The `spawn` expressions that its block surely joins.
    joined: Vec<u32>,
}

/// The word that makes a `SCOPE_EXPR`: `scope`, `race` or `timeout`.
fn word<'t>(node: Node<'t>) -> &'t str {
    let first = node.children().find_map(|c| match c {
        Element::Token(t) if !t.kind().is_trivia() => Some(t.text()),
        _ => None,
    });
    first.unwrap_or("scope")
}

/// The `Spawner` of `s.spawn e`, and the body `e`.
pub fn spawn_parts(node: Node) -> (Option<Node>, Option<Node>) {
    let named = node.children().find_map(|c| match c {
        Element::Token(t) if t.kind() == K::SPAWN_KW => Some(false),
        Element::Node(_) => Some(true),
        _ => None,
    });
    let parts = expr::exprs(node);
    match named {
        Some(true) => (parts.first().copied(), parts.get(1).copied()),
        _ => (None, parts.first().copied()),
    }
}

impl Checker<'_> {
    /// `scope { … }` and `scope as s { … }`.
    pub(crate) fn scope_expr(&mut self, node: Node, expected: Option<Ty>) -> Ty {
        let handled = self.handled.take() == Some(node.id());
        let Some(block) = node.child_nodes().find(|n| n.kind() == K::BLOCK) else {
            return Ty::ERROR;
        };
        self.saw_task = true;
        match word(node) {
            "timeout" => return self.timeout_expr(node, block),
            "race" => return self.race_expr(node, block, expected),
            _ => {}
        }
        self.scopes.push(Vec::new());
        let name = node.children().find_map(|c| match c {
            Element::Token(t) if t.kind() == K::IDENT => Some(t),
            _ => None,
        });
        if let Some(n) = name {
            let ty = self.lang_ty("Spawner", &[]);
            self.declare(Local {
                name: n.text().into(),
                ty,
                kind: LocalKind::Val,
                span: self.token_span(n),
                sig: None,
                at: 0,
            });
        }
        self.tasks.push(ScopeCx {
            name: name.map(|n| self.token_span(n)),
            outside: self.scopes.len(),
            raised: Vec::new(),
            joined: surely_joined(block),
        });
        let t = self.block(block, expected);
        let raised = self.tasks.pop().map(|s| s.raised).unwrap_or_default();
        self.pop_scope();

        self.tasks_fail(node, &raised, handled, "the scope");
        // The value of a scope that ends with a `spawn` isn't its task.
        if self.as_lang(self.infer.shallow(t), "Task").is_some() {
            return Ty::UNIT;
        }
        if self.as_lang(self.infer.shallow(t), "Spawner").is_some() {
            let span = self.last_span(block);
            self.no_task_in(t, span, "used outside its scope");
            return Ty::ERROR;
        }
        t
    }

    /// Uses the capability `Clock`, as `what` does.
    fn needs_clock(&mut self, span: Span, what: &str) {
        let clock = crate::lower::std_capability(self.db, "Clock");
        self.need_cap(&clock, span, what);
    }

    /// The duration in the arguments of `timeout(d)` and `after(d)`.
    fn duration_arg(&mut self, node: Node, what: &str) {
        let args = node.child_nodes().find(|n| n.kind() == K::ARG_LIST);
        let args: Vec<Node> = args.into_iter().flat_map(|a| a.child_nodes()).collect();
        let duration = Ty::scalar(crate::ty::Scalar::Duration);
        if args.len() != 1 {
            let msg = format!("`{what}` takes one duration");
            self.err(codes::E0203, self.span(node), msg);
        }
        for e in args.iter().filter_map(|a| expr::exprs(*a).last().copied()) {
            self.check(e, duration);
        }
        self.needs_clock(self.span(node), what);
    }

    /// `timeout(d) { … }`: a scope whose block is a body of its own.
    fn timeout_expr(&mut self, node: Node, block: Node) -> Ty {
        self.duration_arg(node, "timeout");
        let ret = self.infer.fresh(VarKind::Any);
        let saved = self.enter_body(ret, Sink::Collect(Vec::new()), "the timeout");
        let mark = self.raised.len();
        self.tasks.push(ScopeCx {
            name: None,
            outside: self.scopes.len(),
            raised: Vec::new(),
            joined: surely_joined(block),
        });
        let t = self.expr(block, Some(ret));
        let of_tasks = self.tasks.pop().map(|s| s.raised).unwrap_or_default();
        let t = match self.as_lang(self.infer.shallow(t), "Task") {
            Some(_) => Ty::UNIT,
            None => t,
        };
        self.coerce(t, ret, self.last_span(block));
        if matches!(self.kind(t), TyKind::Never) && self.infer.var_kind(ret).is_some() {
            self.infer.unify(ret, Ty::NEVER);
        }
        self.unhandled(mark);
        // The errors of the tasks leave the block by themselves.
        let span = self.span(node);
        self.leave_with(&of_tasks, node, span);
        let members = self.members_of(&of_tasks);
        let sink = self.leave_body(saved);
        let fails = self.set_of(sink);
        let own = self.infer.pool.members(fails);
        if let Some(f) = &mut self.facts {
            f.caught.push((node.id(), members));
            f.caught.push((block.id(), own.clone()));
        }
        let mut all = own;
        all.push(self.lang_ty("TimedOut", &[]));
        let all = self.infer.pool.error_set(all);
        self.raise(all, span, "timeout");
        ret
    }

    /// The types of the errors in `raised`.
    fn members_of(&mut self, raised: &[Raised]) -> Vec<Ty> {
        let mut out: Vec<Ty> = Vec::new();
        for r in raised {
            let set = self.infer.resolve(r.set);
            out.extend(self.infer.pool.members(set));
        }
        let set = self.infer.pool.error_set(out);
        self.infer.pool.members(set)
    }

    /// `race { spawn a; spawn b }`.
    fn race_expr(&mut self, node: Node, block: Node, expected: Option<Ty>) -> Ty {
        let racers = racers(block);
        self.tasks.push(ScopeCx {
            name: None,
            outside: self.scopes.len(),
            raised: Vec::new(),
            joined: racers.iter().flatten().map(|n| n.id()).collect(),
        });
        // The tasks belong to the race, also in the body of a task.
        let own_tasks = std::mem::replace(&mut self.own_tasks, self.tasks.len() - 1);
        // Only the value of the whole `race` becomes one of a trait type.
        let whole = |t: &Ty| matches!(self.infer.pool.kind(self.infer.shallow(*t)), TyKind::Dyn(_));
        // A statement throws the value away, whatever it is.
        let thrown_away = |t: &Ty| self.infer.shallow(*t) == Ty::UNIT;
        let mut ty = expected.filter(|t| !whole(t) && !thrown_away(t));
        let mut fails = Vec::new();
        for (n, stmt) in racers.iter().zip(block.child_nodes()) {
            let Some(n) = n else {
                let d = Diagnostic::error(
                    codes::E0904,
                    self.span(stmt),
                    "a `race` holds only `spawn` statements",
                )
                .help("do this work before the `race`, or in one of its tasks");
                self.push(d);
                continue;
            };
            let task = self.expr(*n, None);
            let Some(of) = self.as_lang(self.infer.shallow(task), "Task") else {
                continue;
            };
            match ty {
                Some(want) => _ = self.coerce(of[0], want, self.span(*n)),
                None if matches!(self.kind(of[0]), TyKind::Never) => {}
                None => ty = Some(of[0]),
            }
            fails.extend(self.infer.pool.members(of[1]));
        }
        self.own_tasks = own_tasks;
        self.tasks.pop();
        let span = self.span(node);
        if racers.is_empty() {
            let d = Diagnostic::error(codes::E0904, span, "this `race` has no tasks");
            self.push(d.help("start each task with `spawn`"));
            return Ty::ERROR;
        }
        let set = self.infer.pool.error_set(fails);
        let members = self.infer.pool.members(set);
        if let Some(f) = &mut self.facts {
            f.caught.push((node.id(), members));
        }
        self.raise(set, span, "race");
        ty.unwrap_or(Ty::NEVER)
    }

    /// `select { v = rx.recv() => …, after(d) => …, default => … }`.
    pub(crate) fn select_expr(&mut self, node: Node, expected: Option<Ty>) -> Ty {
        let arms: Vec<Node> = select_arms(node).collect();
        let unit = expected.is_some_and(|e| self.infer.shallow(e) == Ty::UNIT);
        let mut target = expected;
        let mut all_never = !arms.is_empty();
        if arms.is_empty() {
            let d = Diagnostic::error(codes::E0904, self.span(node), "this `select` has no arms");
            self.push(d.help("without an arm, it would wait forever"));
        }
        let mut has_default = false;
        for arm in arms {
            self.scopes.push(Vec::new());
            match word(arm) {
                "after" => self.duration_arg(arm, "after"),
                "default" => {
                    if has_default {
                        let msg = "this `select` has a second `default` arm";
                        let d = Diagnostic::error(codes::E0904, self.span(arm), msg);
                        self.push(d.help("only one of them could ever run: remove the other"));
                    }
                    has_default = true;
                }
                _ => self.select_op(arm),
            }
            if let Some(body) = expr::body_expr(arm) {
                let t = self.expr(body, target);
                all_never &= matches!(self.kind(t), TyKind::Never);
                match target {
                    Some(want) if !unit => _ = self.coerce(t, want, self.last_span(body)),
                    Some(_) => {}
                    None if !matches!(self.kind(t), TyKind::Never) => target = Some(t),
                    None => {}
                }
            }
            self.pop_scope();
        }
        if all_never {
            return Ty::NEVER;
        }
        if unit {
            return Ty::UNIT;
        }
        target.unwrap_or(Ty::NEVER)
    }

    /// `pattern = op` in an arm.
    fn select_op(&mut self, arm: Node) {
        let pat = arm.child_nodes().find(|n| super::pat::is_pat(n.kind()));
        let Some(op) = select_operation(arm) else {
            return;
        };
        let mark = self.raised.len();
        let ty = self.expr(op, None);
        self.unhandled(mark);
        let end = select_call(op).and_then(|(call, recv, name)| {
            let ty = self.facts.as_ref()?.types.iter().rev();
            let ty = ty.clone().find(|t| t.0 == recv.id())?.1;
            let want = if name == "recv" { "Receiver" } else { "Sender" };
            self.as_lang(self.infer.shallow(ty), want).map(|_| call)
        });
        if end.is_none() {
            let d = Diagnostic::error(
                codes::E0904,
                self.span(op),
                "a `select` arm waits for `recv` or `send` of a channel",
            )
            .help("do this work in a task that sends its result through a channel");
            self.push(d);
        }
        if let Some(p) = pat {
            let (pat, locals) = self.pattern(p, ty, LocalKind::Part(true));
            self.irrefutable(&pat, ty, p, "select");
            self.declare_all(locals);
        }
    }

    /// The failures of the tasks of `node`, a scope or a `parallel for`: a
    /// `catch` after it takes them, or they leave the function.
    fn tasks_fail(&mut self, node: Node, raised: &[Raised], handled: bool, what: &str) {
        let span = self.span(node);
        let mut sets: Vec<Ty> = Vec::new();
        for r in raised {
            let set = self.infer.resolve(r.set);
            sets.extend(self.infer.pool.members(set));
        }
        let set = self.infer.pool.error_set(sets);
        let members = self.infer.pool.members(set);
        if let Some(f) = &mut self.facts {
            f.caught.push((node.id(), members.clone()));
        }
        if !members.is_empty() {
            if handled {
                self.raise(set, span, what);
            } else {
                let all = [Raised {
                    set,
                    span,
                    callee: what.into(),
                }];
                self.leave_with(&all, node, span);
            }
        }
    }

    /// The `chunk: n` and `workers: n` of a `parallel for`, which are
    /// computed before the first pass.
    pub(crate) fn pass_options(&mut self, node: Node) {
        let args = node.child_nodes().find(|n| n.kind() == K::ARG_LIST);
        let mut given = Vec::new();
        for a in args.into_iter().flat_map(|a| a.child_nodes()) {
            let name = a.children().find_map(|c| match c {
                Element::Token(t) if t.kind() == K::IDENT => Some(t.text()),
                _ => None,
            });
            if !matches!(name, Some("chunk" | "workers")) {
                let msg = "`parallel` takes only `chunk:` and `workers:`".to_string();
                self.err(codes::E0203, self.span(a), msg);
            } else if given.contains(&name) {
                let msg = format!("`{}` is given twice", name.unwrap_or_default());
                let value = expr::exprs(a).last().copied().unwrap_or(a);
                self.err(codes::E0203, self.span(value), msg);
            }
            given.push(name);
            if let Some(e) = expr::exprs(a).last() {
                self.check(*e, Ty::scalar(crate::ty::Scalar::Int64));
            }
        }
    }

    /// `parallel for … { body }`: each pass is a task.
    pub(crate) fn passes(&mut self, node: Node, body: Node) {
        self.saw_task = true;
        let saved = self.enter_body(Ty::UNIT, Sink::Collect(Vec::new()), "the loop");
        let mark = self.raised.len();
        self.block(body, Some(Ty::UNIT));
        self.unhandled(mark);
        let sink = self.leave_body(saved);
        let fails = self.set_of(sink);
        let raised = Raised {
            set: fails,
            span: self.span(node),
            callee: "the loop".into(),
        };
        self.tasks_fail(node, &[raised], false, "the loop");
    }

    /// `spawn e`, `spawn { … }` and `s.spawn e`.
    pub(crate) fn spawn_expr(&mut self, node: Node) -> Ty {
        self.saw_task = true;
        let (spawner, body) = spawn_parts(node);
        let Some(body) = body else {
            return Ty::ERROR;
        };
        // The scope of this body that the task belongs to, by number.
        let mut scope = None;
        if let Some(s) = spawner {
            let want = self.lang_ty("Spawner", &[]);
            let found = self.expr(s, Some(want));
            self.coerce(found, want, self.span(s));
            if let Some(l) = self.lookup_local(s.text().trim()) {
                let at = l.span;
                scope = self.tasks.iter().rposition(|t| t.name == Some(at));
            }
        } else if self.tasks.len() > self.own_tasks {
            scope = Some(self.tasks.len() - 1);
        } else {
            let span = self.spawn_word(node);
            let mut d = Diagnostic::error(codes::E0903, span, "`spawn` outside a `scope`");
            d = match self.tasks.is_empty() {
                true => d.help("wrap the tasks in `scope { … }`"),
                false => d
                    .note("the body of a task or a closure has no scope of its own")
                    .help("name the scope with `scope as s { … }`, and write `s.spawn …`"),
            };
            self.push(d);
        }

        let ret = self.infer.fresh(VarKind::Any);
        let saved = self.enter_body(ret, Sink::Collect(Vec::new()), "the task");
        let mark = self.raised.len();
        let t = self.expr(body, Some(ret));
        self.coerce(t, ret, self.last_span(body));
        if matches!(self.kind(t), TyKind::Never) && self.infer.var_kind(ret).is_some() {
            // Nothing gives it a value.
            self.infer.unify(ret, Ty::NEVER);
        }
        if body.kind() == K::BLOCK {
            self.unhandled(mark);
        } else {
            // `spawn f()`: the task fails with its call.
            let raised = self.take_raised(mark);
            self.leave_with(&raised, node, self.span(node));
        }
        let sink = self.leave_body(saved);
        let fails = self.set_of(sink);

        let id = node.id();
        let joined = match scope {
            Some(n) => self.tasks[n].joined.contains(&id),
            None => self.joined.contains(&id),
        };
        self.note_def(node, Def::Spawn { joined });
        if !joined && !matches!(self.kind(fails), TyKind::Never) {
            let span = self.span(node);
            let raised = Raised {
                set: fails,
                span,
                callee: "the task".into(),
            };
            match scope {
                Some(n) => self.tasks[n].raised.push(raised),
                None if spawner.is_some() => self.task_errors(fails, span),
                None => {}
            }
        }
        self.lang_ty("Task", &[ret, fails])
    }

    /// The `spawn` of a task, for messages.
    fn spawn_word(&self, node: Node) -> Span {
        let word = node.children().find_map(|c| match c {
            Element::Token(t) if t.kind() == K::SPAWN_KW => Some(t),
            _ => None,
        });
        word.map_or_else(|| self.span(node), |t| self.token_span(t))
    }

    /// `E0701`: a task of a scope in another function can fail.
    fn task_errors(&mut self, set: Ty, span: Span) {
        let set = self.show_set(set);
        let msg = format!("unhandled failure: the task fails with {set}");
        let d = Diagnostic::error(codes::E0701, span, msg)
            .note("its scope is in the function that gave the `Spawner`, which can't see these errors")
            .help("handle them in the task: `s.spawn { … catch e { … } }`");
        self.push(d);
    }

    /// `E0903`: a value of type `ty`, a task or something that holds one,
    /// goes where its scope can't follow. `Spawner` counts too.
    pub(crate) fn no_task_in(&mut self, ty: Ty, span: Span, how: &str) -> bool {
        let ty = self.infer.resolve(ty);
        let Some(what) = holds_task(&self.infer.pool, ty) else {
            return false;
        };
        let d = Diagnostic::error(codes::E0903, span, format!("a `{what}` can't be {how}"))
            .note(format!("a `{what}` is used only inside its scope"));
        self.push(match what {
            "Task" => d.help("join the task in its scope, and use its result"),
            _ => d.help("pass it as an argument to the function that starts the tasks"),
        });
        true
    }

    /// `place = e`, where `e` has type `ty`: a task stays in the block of
    /// its scope.
    pub(crate) fn assigned_task(&mut self, place: Node, ty: Ty, span: Span) {
        if !self.saw_task {
            return;
        }
        let outside = match self.tasks.last() {
            Some(t) => t.outside,
            None => 0,
        };
        let name = expr::strip(place).text().trim();
        let inside = self.scopes[outside.min(self.scopes.len())..].iter();
        if inside.flatten().any(|l| *l.name == *name) {
            return;
        }
        self.no_task_in(ty, span, "stored outside its scope");
    }

    /// Reports the expressions whose values hold a task: `[spawn f()]`.
    pub(crate) fn stored_tasks(&mut self) {
        if !self.saw_task {
            return;
        }
        let Some(types) = self.facts.as_ref().map(|f| f.types.clone()) else {
            return;
        };
        let parsed = self.db.get::<resolve::ParseFile>(&self.lower.file);
        let mut wrong: Vec<(Span, Ty)> = Vec::new();
        for (id, ty) in types {
            let ty = self.infer.resolve(ty);
            let Some(what) = holds_task(&self.infer.pool, ty) else {
                continue;
            };
            let node = parsed.parse.node(id);
            let one = is_task(&self.infer.pool, ty);
            // A task that gives another one, or a loop left with one.
            let gives = match self.kind(ty) {
                TyKind::Adt(_, args) if what == "Task" => args
                    .iter()
                    .any(|t| holds_task(&self.infer.pool, *t).is_some()),
                _ => false,
            };
            if one && !gives && node.kind() != K::LOOP_EXPR {
                continue;
            }
            // Functions may take or give one.
            if matches!(self.kind(ty), TyKind::Fn(..)) {
                continue;
            }
            let span = self.span(node);
            // The innermost expression says it best.
            let around = |s: &Span| s.lo <= span.lo && span.hi <= s.hi;
            if wrong.iter().any(|w| span.lo <= w.0.lo && w.0.hi <= span.hi) {
                continue;
            }
            wrong.retain(|w| !around(&w.0));
            wrong.push((span, ty));
        }
        if let Some((span, ty)) = wrong.into_iter().min_by_key(|w| w.0.lo) {
            self.no_task_in(ty, span, "stored");
        }
    }

    /// Starts a body of its own inside the one being checked.
    fn enter_body(&mut self, ret: Ty, sink: Sink, name: &str) -> Saved {
        let loops = std::mem::take(&mut self.loops);
        let labels = self.outer_labels.len();
        self.outer_labels
            .extend(loops.iter().filter_map(|l| l.label.clone()));
        Saved {
            ret: std::mem::replace(&mut self.ret, ret),
            sink: std::mem::replace(&mut self.sink, sink),
            name: std::mem::replace(&mut self.fn_name, name.into()),
            own_tasks: std::mem::replace(&mut self.own_tasks, self.tasks.len()),
            lends: std::mem::take(&mut self.in_subscript),
            loops,
            labels,
        }
    }

    /// Ends it; returns the errors it collected.
    fn leave_body(&mut self, s: Saved) -> Sink {
        self.ret = s.ret;
        self.fn_name = s.name;
        self.own_tasks = s.own_tasks;
        self.loops = s.loops;
        self.in_subscript = s.lends;
        self.outer_labels.truncate(s.labels);
        std::mem::replace(&mut self.sink, s.sink)
    }
}

/// What a body around another one had.
struct Saved {
    ret: Ty,
    sink: Sink,
    name: Rc<str>,
    own_tasks: usize,
    loops: Vec<super::LoopCtx>,
    labels: usize,
    /// It is a `subscript`.
    lends: Option<Ty>,
}

fn is_task(pool: &crate::ty::TyPool, ty: Ty) -> bool {
    matches!(pool.kind(ty), TyKind::Adt(i, _)
        if i.pkg == resolve::Pkg::Std && matches!(&*i.name, "Task" | "Spawner"))
}

/// The statements of the block of a `race`: its tasks, and `None` for any
/// other one.
pub fn racers<'t>(block: Node<'t>) -> Vec<Option<Node<'t>>> {
    let spawn = |n: Node<'t>| {
        let e = match n.kind() {
            K::EXPR_STMT => expr::exprs(n).first().copied()?,
            _ => n,
        };
        let plain = e.kind() == K::SPAWN_EXPR && spawn_parts(e).0.is_none();
        plain.then_some(e)
    };
    block.child_nodes().map(spawn).collect()
}

/// The arms of a `select`.
pub fn select_arms<'t>(node: Node<'t>) -> impl Iterator<Item = Node<'t>> {
    node.child_nodes().filter(|n| n.kind() == K::SELECT_ARM)
}

/// The operation of the arm `pattern = op => …`.
pub fn select_operation<'t>(arm: Node<'t>) -> Option<Node<'t>> {
    let is_expr = |n: &Node| !super::pat::is_pat(n.kind()) && expr::is_expr(n.kind());
    arm.child_nodes().find(is_expr)
}

/// The call of a channel in the operation of an arm, inside a `try` or
/// before a `catch`: the call, the channel, and the name of the method.
pub fn select_call<'t>(op: Node<'t>) -> Option<(Node<'t>, Node<'t>, &'t str)> {
    let mut e = expr::strip(op);
    while matches!(e.kind(), K::TRY_EXPR | K::CATCH_EXPR) {
        e = expr::strip(expr::exprs(e).first().copied()?);
    }
    let field = expr::exprs(e).first().copied()?;
    if e.kind() != K::CALL_EXPR || field.kind() != K::FIELD_EXPR {
        return None;
    }
    let name = field.children().filter_map(|c| match c {
        Element::Token(t) if t.kind() == K::IDENT => Some(t.text()),
        _ => None,
    });
    let name = name.last().filter(|n| matches!(*n, "recv" | "send"))?;
    Some((e, expr::exprs(field).first().copied()?, name))
}

/// The second-class type that `ty` is or holds.
pub fn holds_task(pool: &crate::ty::TyPool, ty: Ty) -> Option<&'static str> {
    let any = |ts: &[Ty]| ts.iter().find_map(|t| holds_task(pool, *t));
    match pool.kind(ty) {
        TyKind::Adt(i, _) if is_task(pool, ty) => Some(match &*i.name {
            "Task" => "Task",
            _ => "Spawner",
        }),
        TyKind::Adt(_, args) => any(&args),
        TyKind::Tuple(ts) => any(&ts),
        TyKind::Array(t, _) => holds_task(pool, t),
        _ => None,
    }
}

/// Whether `ty` is a `Task` or a `Spawner` that has no other one in it.
pub(crate) fn is_one_task(pool: &crate::ty::TyPool, ty: Ty) -> bool {
    let inside = match pool.kind(ty) {
        TyKind::Adt(_, args) => args.iter().any(|t| holds_task(pool, *t).is_some()),
        _ => false,
    };
    is_task(pool, ty) && !inside
}

/// `E0903` for a declaration that returns or stores a task: `node` is the
/// type written.
pub(crate) fn second_class(l: &mut crate::lower::Lower, ty: Ty, node: Node, how: &str) {
    if let Some(what) = holds_task(&l.pool, ty) {
        let msg = format!("a `{what}` can't be {how}");
        let d = Diagnostic::error(codes::E0903, l.span(node), msg)
            .note(format!("a `{what}` is used only inside its scope"));
        l.diagnostics.push(d);
    }
}

/// The `spawn` expressions that `block` surely joins: in a statement of its
/// own, with nothing before it that leaves the block
/// (`https://github.com/tsootr/reference/blob/main/concurrency.md`, failure and cancellation).
pub(crate) fn surely_joined(block: Node) -> Vec<u32> {
    let mut w = Walk::default();
    w.block(block);
    w.joined
}

/// Follows the expressions that always run, in the order they do.
#[derive(Default)]
struct Walk<'t> {
    /// The variables, the innermost last, and the `spawn` each one holds.
    names: Vec<(&'t str, Option<u32>)>,
    joined: Vec<u32>,
    /// Something before this point may have left the block.
    left: bool,
}

impl<'t> Walk<'t> {
    fn block(&mut self, node: Node<'t>) {
        let mark = self.names.len();
        for n in node.child_nodes() {
            self.go(n);
        }
        self.names.truncate(mark);
    }

    fn go(&mut self, node: Node<'t>) {
        if self.left {
            return;
        }
        match node.kind() {
            // Bodies of their own.
            K::CLOSURE | K::SPAWN_EXPR | K::FN_DECL | K::ITEM_STMT => {}
            K::BLOCK => self.block(node),
            K::SCOPE_EXPR if word(node) != "scope" => {}
            K::LET_STMT => {
                let init = expr::exprs(node).first().copied();
                if let Some(e) = init {
                    self.go(e);
                }
                let task = init.map(expr::strip);
                let task = task.filter(|e| e.kind() == K::SPAWN_EXPR);
                let pat = node.child_nodes().find(|n| super::pat::is_pat(n.kind()));
                let whole = pat.is_some_and(|p| p.kind() == K::IDENT_PAT);
                let names = pat.into_iter().flat_map(|p| p.tokens());
                for t in names.filter(|t| t.kind() == K::IDENT) {
                    let held = task.filter(|_| whole).map(|e| e.id());
                    self.names.push((t.text(), held));
                }
            }
            K::ASSIGN_STMT => {
                let parts = expr::exprs(node);
                parts.iter().skip(1).for_each(|e| self.go(*e));
                let name = parts.first().map_or("", |p| p.text().trim());
                if let Some(n) = self.names.iter_mut().rev().find(|n| n.0 == name) {
                    n.1 = None;
                }
            }
            K::CALL_EXPR => {
                node.child_nodes().for_each(|n| self.go(n));
                if !self.left
                    && let Some(of) = joined_by(node)
                {
                    self.joined.extend(match of.kind() {
                        K::SPAWN_EXPR => Some(of.id()),
                        _ => {
                            let name = of.text().trim();
                            let held = self.names.iter().rev().find(|n| n.0 == name);
                            held.and_then(|n| n.1)
                        }
                    });
                }
            }
            // The first part always runs, the others may not.
            K::IF_EXPR | K::MATCH_EXPR | K::CATCH_EXPR | K::GUARD_STMT => self.first_of(node),
            K::FOR_EXPR => self.first_of(node),
            K::BIN_EXPR if may_stop(node) => self.first_of(node),
            K::LOOP_EXPR | K::WHILE_EXPR | K::SELECT_EXPR | K::DEFER_STMT => {
                self.left |= leaves(node, false);
            }
            K::RETURN_EXPR | K::BREAK_EXPR | K::CONTINUE_EXPR => {
                node.child_nodes().for_each(|n| self.go(n));
                self.left = true;
            }
            _ => {
                for n in node.child_nodes() {
                    self.go(n);
                }
            }
        }
    }

    fn first_of(&mut self, node: Node<'t>) {
        let first = expr::exprs(node).first().copied();
        if let Some(e) = first {
            self.go(e);
        }
        if is_parallel(node) {
            return;
        }
        let in_loop = node.kind() == K::FOR_EXPR;
        let rest = node
            .child_nodes()
            .filter(|n| Some(n.id()) != first.map(|f| f.id()));
        for n in rest {
            self.left |= leaves(n, in_loop);
        }
    }
}

/// `e` in `e.join()`: a `spawn` or a name.
fn joined_by(call: Node) -> Option<Node> {
    let callee = expr::exprs(call).first().copied()?;
    let join = callee
        .children()
        .filter_map(|c| match c {
            Element::Token(t) if !t.kind().is_trivia() => Some(t),
            _ => None,
        })
        .last();
    if callee.kind() != K::FIELD_EXPR || join.is_none_or(|t| t.text() != "join") {
        return None;
    }
    let of = expr::strip(expr::exprs(callee).first().copied()?);
    matches!(of.kind(), K::SPAWN_EXPR | K::NAME_REF).then_some(of)
}

/// Whether each pass of a `for` is a task.
fn is_parallel(node: Node) -> bool {
    node.children()
        .any(|c| matches!(c, Element::Token(t) if t.kind() == K::PARALLEL_KW))
}

/// Whether the right side of a binary expression may not run.
fn may_stop(node: Node) -> bool {
    node.children()
        .any(|c| matches!(c, Element::Token(t) if matches!(t.text(), "&&" | "||" | "??")))
}

/// Whether the code in `node` can leave the block around it. A `break` in a
/// loop inside `node` leaves only that loop, unless it names another one.
fn leaves(node: Node, in_loop: bool) -> bool {
    let labelled = || node.tokens().any(|t| t.kind() == K::IDENT);
    match node.kind() {
        K::CLOSURE | K::SPAWN_EXPR | K::FN_DECL | K::ITEM_STMT => false,
        // Bodies of their own, which `return` ends.
        K::SCOPE_EXPR if word(node) != "scope" => false,
        K::FOR_EXPR if is_parallel(node) => false,
        K::RETURN_EXPR => true,
        K::BREAK_EXPR | K::CONTINUE_EXPR => !in_loop || labelled(),
        k => {
            let in_loop = in_loop || matches!(k, K::LOOP_EXPR | K::FOR_EXPR | K::WHILE_EXPR);
            node.child_nodes().any(|n| leaves(n, in_loop))
        }
    }
}
