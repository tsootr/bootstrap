//! Tasks (`https://github.com/tsootr/reference/blob/main/concurrency.md`).
//!
//! The frames of all tasks are in one list, so that a path to storage means
//! the same in each of them. One task runs at a time. It gives way when it
//! waits, and after a fixed number of steps; the next one is the task that
//! has been ready the longest. So a program always runs in the same order.
//!
//! An instruction that has to wait changes nothing: it stops with
//! [`Stop::Wait`], and runs again when its task wakes up.

use crate::instance::error_as;
use crate::run::{Code, Fault, Line, Machine, Panic, Stop, To, Why};
use crate::value::*;
use sir::{Arg, Op, ValueId};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use types::{Ty, TyKind, pool};

pub type TaskId = u32;
pub type ScopeId = u32;
pub type ChannelId = u32;

/// The steps that a task takes before another one gets its turn.
const SLICE: u64 = 10_000;

/// How long the interpreter sleeps before it looks at the sockets again, and
/// how often in a row it does before a clock that stands still moves on.
const MOMENT: Duration = Duration::from_micros(200);
const SILENCE: u32 = 100;

/// Something that a task waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Event {
    /// The end of a task.
    Task(TaskId),
    /// The end of every task of a scope.
    Scope(ScopeId),
    /// The end of any task of a scope.
    Any(ScopeId),
    /// A value to receive, or the end of the channel.
    Recv(ChannelId),
    /// Room to send, or the end of the channel.
    Send(ChannelId),
    /// News from the network.
    Socket,
}

/// What a task waits for: the first of several events, or a time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wait {
    on: Vec<Event>,
    until: Option<Nanos>,
    /// The fake clock of that time, or 0 for the one of the system.
    line: usize,
    /// How many tasks waited for a time before it.
    before: u64,
    /// It only lets the others go first, so that one of them can hand over
    /// a value.
    turn: bool,
    /// For the report of a deadlock.
    what: &'static str,
}

impl Wait {
    fn new(on: Vec<Event>, what: &'static str) -> Box<Wait> {
        Box::new(Wait {
            on,
            until: None,
            line: 0,
            before: 0,
            turn: false,
            what,
        })
    }
}

/// Nanoseconds.
pub type Nanos = i128;

/// The tasks that wait for a time, and how many waited before each.
type Timers = BTreeSet<(Nanos, u64, TaskId)>;

/// The time that a program sees.
#[derive(Clone, Copy, Debug)]
pub enum Clock {
    /// It stands still while a task runs, and moves on to the next timer
    /// when every task waits.
    Virtual(Nanos),
    /// The one of the system, since this moment.
    Real(Instant),
}

impl Default for Clock {
    fn default() -> Clock {
        Clock::Virtual(0)
    }
}

impl Clock {
    /// Since some moment before the program.
    pub fn steady(&self) -> Nanos {
        match self {
            Clock::Virtual(n) => *n,
            Clock::Real(start) => start.elapsed().as_nanos() as Nanos,
        }
    }

    /// Since 1970.
    pub fn unix(&self) -> Nanos {
        match self {
            Clock::Virtual(n) => *n,
            Clock::Real(_) => match SystemTime::now().duration_since(UNIX_EPOCH) {
                Ok(d) => d.as_nanos() as Nanos,
                Err(e) => -(e.duration().as_nanos() as Nanos),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum State {
    /// Running, or in the list of those that can.
    Ready,
    Waiting(Box<Wait>),
    Done,
}

#[derive(Debug)]
struct Task {
    state: State,
    /// Its innermost frame and the number of its frames, while another task
    /// runs.
    cur: FrameId,
    depth: usize,
    /// How many tasks started before it.
    age: u64,
    /// The scope it belongs to; `main` has none.
    scope: Option<ScopeId>,
    /// Its errors go to a `join` that surely runs.
    joined: bool,
    /// The type its body returns, and its errors.
    ty: Ty,
    fails: Ty,
    result: Value,
    /// Its body has ended. What it kept may still be destroyed.
    ended: bool,
    /// Its error, which its scope fails with once that is done.
    error: Option<Value>,
    caps: Caps,
    /// When the current instruction began to wait. It runs again after each
    /// wait.
    began: Option<Nanos>,
    /// The current instruction gave the others a turn already.
    asked: bool,
    /// It was asked to stop, and it does.
    cancelled: bool,
    stopping: bool,
    /// The scopes it opened, the innermost last.
    scopes: Vec<ScopeId>,
}

/// Why a scope fails.
#[derive(Debug)]
enum Failure {
    Error(Value, Ty),
    Panic(Box<Panic>),
}

#[derive(Debug)]
struct Scope {
    /// The frame whose block it is, and its [`Frame::cleans`] at the start.
    frame: FrameId,
    cleans: u32,
    /// The task that runs the block.
    owner: TaskId,
    tasks: Vec<TaskId>,
    /// Those that have ended, in that order.
    ended: Vec<TaskId>,
    running: usize,
    failure: Option<Failure>,
    /// Its tasks were cancelled.
    cancelled: bool,
    /// Its block was stopped because it failed.
    stopped: bool,
    /// Errors after the first one.
    dropped: Vec<(Value, Ty)>,
}

/// What the scheduler knows about a channel. Its values are in a list that
/// both ends share.
#[derive(Debug)]
struct Channel {
    /// With 0, a value goes only to a task that waits for it.
    capacity: usize,
    senders: usize,
    receiver: bool,
    closed: bool,
    /// The cell with its values. A `Queue` keeps it alive.
    items: CellId,
}

/// The tasks of a run.
#[derive(Debug, Default)]
pub struct Tasks {
    all: Vec<Option<Task>>,
    free: Vec<TaskId>,
    scopes: Vec<Option<Scope>>,
    free_scopes: Vec<ScopeId>,
    current: TaskId,
    ready: VecDeque<TaskId>,
    /// The number of steps at which another task gets its turn.
    turn: u64,
    /// A `select` chose an operation, which runs before any other task does.
    chose: bool,
    /// The tasks that wait, by what they wait for and by time.
    waiting: BTreeMap<Event, Vec<TaskId>>,
    timers: Timers,
    /// The times of the fake clocks, and the tasks that wait for each.
    lines: Vec<(Nanos, Timers)>,
    waited: u64,
    /// The number of steps when the tasks last tried their sockets again.
    looked: u64,
    started: u64,
    channels: Vec<Option<Channel>>,
    /// For the choice between several arms of a `select`.
    random: u64,
}

impl Task {
    fn main() -> Task {
        Task {
            state: State::Ready,
            cur: 0,
            depth: 0,
            age: 0,
            scope: None,
            joined: false,
            ty: Ty::ERROR,
            fails: Ty::NEVER,
            result: Value::Empty,
            ended: false,
            error: None,
            caps: None,
            began: None,
            asked: false,
            cancelled: false,
            stopping: false,
            scopes: Vec::new(),
        }
    }
}

impl Tasks {
    /// Only the task that runs `main`.
    pub fn reset(&mut self) {
        *self = Tasks {
            all: vec![Some(Task::main())],
            // A value that lives longer than a run may hold an end of one.
            channels: std::mem::take(&mut self.channels),
            // So may a fake clock. No task waits for it any more.
            lines: self.lines.iter().map(|l| (l.0, Timers::new())).collect(),
            ..Tasks::default()
        };
    }

    fn task(&mut self, id: TaskId) -> &mut Task {
        self.all[id as usize].as_mut().expect("a task that exists")
    }

    /// Whether a task besides the current one hasn't ended.
    pub fn has_others(&self) -> bool {
        let mut all = self.all.iter().zip(0..);
        all.any(|(t, id)| id != self.current && t.as_ref().is_some_and(|t| !t.ended))
    }

    fn me(&mut self) -> &mut Task {
        self.task(self.current)
    }

    fn scope(&mut self, id: ScopeId) -> &mut Scope {
        self.scopes[id as usize]
            .as_mut()
            .expect("a scope that is open")
    }

    /// Lets the tasks that wait for `what` go on.
    fn wake(&mut self, what: Event) {
        for id in self.waiting.remove(&what).unwrap_or_default() {
            self.rouse(id);
        }
    }

    /// Lets the task go on, if it waits.
    fn rouse(&mut self, id: TaskId) {
        let State::Waiting(w) = self.task(id).state.clone() else {
            return;
        };
        self.task(id).state = State::Ready;
        for e in &w.on {
            if let Some(ids) = self.waiting.get_mut(e) {
                ids.retain(|t| *t != id);
                if ids.is_empty() {
                    self.waiting.remove(e);
                }
            }
        }
        if let Some(until) = w.until {
            self.timers_of(w.line).remove(&(until, w.before, id));
        }
        // One that only waits for its turn is in the list already.
        if !w.turn {
            self.ready.push_back(id);
        }
    }

    fn timers_of(&mut self, line: usize) -> &mut Timers {
        match line {
            0 => &mut self.timers,
            n => &mut self.lines[n - 1].1,
        }
    }

    /// Moves a fake clock, and wakes the tasks whose time has come.
    fn move_line(&mut self, line: usize, now: Nanos) {
        self.lines[line - 1].0 = now;
        while let Some((until, _, id)) = self.timers_of(line).first().copied() {
            if until > now {
                break;
            }
            self.rouse(id);
        }
    }

    /// The fake clock whose next task is due soonest, and when.
    fn next_line(&self) -> Option<(usize, Nanos)> {
        let all = self.lines.iter().enumerate();
        let next = all.filter_map(|(i, (now, tasks))| {
            let until = tasks.first()?.0;
            Some((until - now, i + 1, until))
        });
        next.min().map(|(_, line, until)| (line, until))
    }

    /// Puts the current task aside.
    fn park(&mut self, mut w: Box<Wait>) {
        let id = self.current;
        for e in &w.on {
            self.waiting.entry(*e).or_default().push(id);
        }
        if let Some(until) = w.until {
            w.before = self.waited;
            self.waited += 1;
            self.timers_of(w.line).insert((until, w.before, id));
        }
        let turn = w.turn;
        // With no capacity, a sender goes on once somebody receives.
        let hands_over: Vec<ChannelId> =
            w.on.iter()
                .filter_map(|e| match e {
                    Event::Recv(c) if self.channel(*c).capacity == 0 => Some(*c),
                    _ => None,
                })
                .collect();
        self.me().state = State::Waiting(w);
        for c in hands_over {
            self.wake(Event::Send(c));
        }
        // Behind the tasks that were just woken.
        if turn {
            self.ready.push_back(id);
        }
    }

    /// Whether a task waits for `what`.
    fn awaited(&self, what: Event) -> bool {
        self.waiting.contains_key(&what)
    }

    fn channel(&mut self, id: ChannelId) -> &mut Channel {
        self.channels[id as usize]
            .as_mut()
            .expect("a channel with an end left")
    }

    /// A number below `n`; the same ones in every run.
    fn pick(&mut self, n: usize) -> usize {
        // SplitMix64.
        self.random = self.random.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.random;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % n as u64) as usize
    }

    fn cancel(&mut self, id: TaskId) {
        if self.task(id).state != State::Done {
            self.task(id).cancelled = true;
            self.rouse(id);
        }
    }

    fn cancel_scope(&mut self, id: ScopeId) {
        if std::mem::replace(&mut self.scope(id).cancelled, true) {
            return;
        }
        for t in self.scope(id).tasks.clone() {
            self.cancel(t);
        }
    }

    pub fn is_main(&self) -> bool {
        self.current == 0
    }

    /// Whether another task is waiting for its turn.
    fn others(&self) -> bool {
        !self.ready.is_empty()
    }
}

fn internal<T>(what: &str) -> Result<T, Stop> {
    Err(Stop::Fault(Fault::Internal(what.into())))
}

fn number(v: &Value) -> Result<u32, Stop> {
    match v {
        Value::Int(n) => Ok(*n as u32),
        _ => internal("the handle of a task or a scope"),
    }
}

impl Machine<'_> {
    // ---- Taking turns -------------------------------------------------------

    /// The step at which the loop has to look up: the budget is used up, or
    /// another task gets its turn.
    pub fn set_limit(&mut self) {
        self.tasks.turn = self.steps + SLICE;
        self.limit = self.budget.min(self.tasks.turn);
    }

    /// The limit is reached. Whether another task runs now.
    pub fn at_limit(&mut self) -> Result<bool, Stop> {
        if self.steps > self.budget {
            return Err(Stop::Fault(Fault::Budget));
        }
        self.in_time()?;
        if self.tasks.chose {
            self.tasks.turn = self.steps + 1;
            self.limit = self.budget.min(self.tasks.turn);
            return Ok(false);
        }
        let me = self.tasks.current;
        // A clock that stands still can't make a timer due meanwhile.
        let moves = matches!(self.clock, Clock::Real(_));
        let others = self.tasks.others()
            || self.tasks.awaited(Event::Socket)
            || moves && !self.tasks.timers.is_empty();
        if others {
            self.tasks.ready.push_back(me);
            self.next_task()?;
        }
        self.set_limit();
        Ok(others)
    }

    fn in_time(&self) -> Result<(), Stop> {
        match self.deadline {
            Some(d) if std::time::Instant::now() >= d => Err(Stop::Fault(Fault::Timeout)),
            _ => Ok(()),
        }
    }

    /// The current instruction waits: another task runs.
    pub fn wait(&mut self, what: Box<Wait>) -> Result<(), Stop> {
        self.tasks.park(what);
        self.next_task()
    }

    /// Wakes the tasks whose time has come. When no task can run, it waits
    /// for the next one.
    fn timers(&mut self) -> Result<(), Stop> {
        self.sockets()?;
        if self.tasks.ready.is_empty()
            && let Some((line, until)) = self.tasks.next_line()
        {
            self.tasks.move_line(line, until);
        }
        while let Some((until, _, id)) = self.tasks.timers.first().copied() {
            let now = self.clock.steady();
            if until <= now {
                self.tasks.rouse(id);
            } else if !self.tasks.ready.is_empty() {
                break;
            } else if let Clock::Virtual(n) = &mut self.clock {
                *n = until;
            } else {
                self.output.flush();
                let wait = Duration::from_nanos((until - now) as u64);
                let left = self.deadline.map(|d| d - std::time::Instant::now());
                std::thread::sleep(left.map_or(wait, |l| l.min(wait)));
                self.in_time()?;
            }
        }
        Ok(())
    }

    /// Lets the tasks that wait for the network try again. When no other task
    /// can run, it gives the network a moment first.
    fn sockets(&mut self) -> Result<(), Stop> {
        if !self.tasks.awaited(Event::Socket) {
            return Ok(());
        }
        if !self.tasks.ready.is_empty() {
            // Not after each short turn.
            if self.steps < self.tasks.looked + SLICE {
                return Ok(());
            }
        } else {
            self.output.flush();
            // A clock that stands still moves on when the network is silent.
            let stands = matches!(self.clock, Clock::Virtual(_)) && !self.tasks.timers.is_empty();
            self.silent += 1;
            if self.silent > SILENCE && (stands || self.tasks.next_line().is_some()) {
                self.silent = 0;
                return Ok(());
            }
            if self.silent > 3 {
                std::thread::sleep(MOMENT);
            }
            self.in_time()?;
        }
        self.tasks.looked = self.steps;
        self.tasks.wake(Event::Socket);
        Ok(())
    }

    /// The network did something.
    pub fn heard(&mut self) {
        self.silent = 0;
    }

    /// The current instruction waits for the network.
    pub fn await_socket(&self) -> Stop {
        Stop::Wait(Wait::new(vec![Event::Socket], "waits for the network"))
    }

    /// Goes on with the task that has been ready the longest.
    fn next_task(&mut self) -> Result<(), Stop> {
        let (cur, depth) = (self.cur, self.depth);
        let me = self.tasks.me();
        (me.cur, me.depth) = (cur, depth);
        self.timers()?;
        let Some(next) = self.tasks.ready.pop_front() else {
            return Err(Stop::Fault(Fault::Deadlock(self.waiting())));
        };
        self.tasks.current = next;
        self.tasks.rouse(next);
        let t = self.tasks.me();
        let (cur, depth) = (t.cur, t.depth);
        (self.cur, self.depth) = (cur, depth);
        self.set_limit();
        Ok(())
    }

    /// Where each task waits, and for what.
    fn waiting(&mut self) -> Vec<(Option<Line>, &'static str)> {
        let mut out = Vec::new();
        let all = &self.tasks.all;
        let mut order: Vec<TaskId> = (0..all.len() as TaskId).collect();
        order.sort_by_key(|i| all[*i as usize].as_ref().map(|t| t.age));
        for i in order {
            let Some(t) = &self.tasks.all[i as usize] else {
                continue;
            };
            if let State::Waiting(w) = &t.state {
                let line = self.trace_of(t.cur, 1).into_iter().next();
                out.push((line, w.what));
            }
        }
        out
    }

    // ---- Stopping -----------------------------------------------------------

    /// Whether the current task has to stop here: it was cancelled, or a
    /// task of a scope whose block it runs has failed. `but` is a scope that
    /// doesn't count.
    fn must_stop(&mut self, but: Option<ScopeId>) -> Option<Why> {
        let me = self.tasks.me();
        let cancelled = me.cancelled && !me.stopping;
        let open = me.scopes.clone();
        // Code that cleans up isn't stopped: it waits as usual. But a scope
        // that it opened can stop its own block.
        if cancelled && !self.cleans_up(None) {
            return Some(Why::Cancelled);
        }
        let s = open.into_iter().rev().find(|id| {
            let s = self.tasks.scope(*id);
            s.failure.is_some() && !s.stopped && Some(*id) != but
        })?;
        let frame = self.tasks.scope(s).frame;
        let stops = self.guard(frame).is_some() || self.panicked(s);
        (stops && !self.cleans_up(Some(s))).then_some(Why::Stopped(s))
    }

    /// Whether the current task runs a `drop` or an action of a `defer`, or
    /// unwinds. With a scope, only what began in its block counts.
    fn cleans_up(&mut self, since: Option<ScopeId>) -> bool {
        let since = since
            .map(|s| self.tasks.scope(s))
            .map(|s| (s.frame, s.cleans));
        let mut at = Some(self.cur);
        while let Some(id) = at {
            let f = &self.frames[id as usize];
            let before = since.filter(|s| s.0 == id).map(|s| s.1);
            if f.panic.is_some() || f.cleans > before.unwrap_or(0) {
                return true;
            }
            if before.is_some() {
                return false;
            }
            at = f.parent;
        }
        false
    }

    fn panicked(&self, s: ScopeId) -> bool {
        let scope = self.tasks.scopes[s as usize].as_ref();
        scope.is_some_and(|s| matches!(s.failure, Some(Failure::Panic(_))))
    }

    /// The result of the instruction that the frame is at, if it is guarded.
    pub fn guard(&self, frame: FrameId) -> Option<u32> {
        let f = &self.frames[frame as usize];
        let code = f.code.as_ref()?;
        let i = code.f.blocks[f.block].insts.get(f.at)?;
        match i.op {
            Op::Guarded(_) => i.result.map(|r| base::idx::Idx::index(r) as u32),
            _ => None,
        }
    }

    /// A point where a task may be stopped.
    pub fn suspension_point(&mut self) -> Result<(), Stop> {
        match self.must_stop(None) {
            None => Ok(()),
            Some(why) => Err(self.stop(why)),
        }
    }

    fn stop(&mut self, why: Why) -> Stop {
        self.arrived();
        let message = match why {
            Why::Stopped(s) => {
                self.tasks.scope(s).stopped = true;
                "another task of the scope failed"
            }
            _ => {
                self.tasks.me().stopping = true;
                "the task was cancelled"
            }
        };
        Stop::Raised(Box::new(Panic {
            message: message.into(),
            trace: Vec::new(),
            why,
        }))
    }

    /// The block of a scope is stopped, and unwinding has come to its frame.
    /// When a task panicked, that panic goes on from here. After an error,
    /// the function goes on at the end of the scope.
    pub fn stopped_here(&mut self, s: ScopeId) -> Option<Box<Panic>> {
        let scope = self.tasks.scope(s);
        match scope.failure.take() {
            Some(Failure::Panic(p)) => return Some(p),
            other => scope.failure = other,
        }
        let cleans = scope.cleans;
        if let Some(r) = self.guard(self.cur) {
            self.set(r, Value::option(None));
        }
        let f = self.frame_mut();
        f.cleans = cleans;
        f.at += 1;
        None
    }

    /// Whether the frame that is unwound is the one of the scope `s`.
    pub fn is_frame_of(&mut self, s: ScopeId) -> bool {
        self.tasks.scope(s).frame == self.cur
    }

    // ---- Scopes -------------------------------------------------------------

    pub fn begin_scope(&mut self) -> Value {
        let scope = Some(Scope {
            frame: self.cur,
            cleans: self.frame().cleans,
            owner: self.tasks.current,
            tasks: Vec::new(),
            ended: Vec::new(),
            running: 0,
            failure: None,
            cancelled: false,
            stopped: false,
            dropped: Vec::new(),
        });
        let t = &mut self.tasks;
        let id = match t.free_scopes.pop() {
            Some(id) => {
                t.scopes[id as usize] = scope;
                id
            }
            None => {
                t.scopes.push(scope);
                t.scopes.len() as ScopeId - 1
            }
        };
        t.me().scopes.push(id);
        Value::Int(i128::from(id))
    }

    /// The end of a scope. The value it gives has type `want`, inside an
    /// `Option` when the instruction is guarded.
    pub fn end_scope(&mut self, scope: ValueId, cancel: bool, want: Ty) -> Result<Ended, Stop> {
        let id = number(&self.frame().regs[base::idx::Idx::index(scope)])?;
        // A scope around this one in the same function whose block stopped.
        let mine = self.tasks.me().scopes.clone();
        let around = mine.iter().take_while(|s| **s != id);
        let around: Vec<ScopeId> = around.copied().collect();
        let frame = self.cur;
        let leaving = around.iter().any(|s| {
            let s = self.tasks.scope(*s);
            s.stopped && s.frame == frame
        });
        if self.tasks.scope(id).running > 0 {
            if cancel || leaving || self.must_stop(Some(id)).is_some() {
                self.tasks.cancel_scope(id);
            }
            return Err(Stop::Wait(Wait::new(
                vec![Event::Scope(id)],
                "waits for the tasks of its scope",
            )));
        }
        // What nobody asked for is destroyed first.
        let mut trash = std::mem::take(&mut self.tasks.scope(id).dropped);
        for t in std::mem::take(&mut self.tasks.scope(id).tasks) {
            if let Some(t) = self.tasks.all[t as usize].take()
                && !t.result.is_empty()
            {
                trash.push((t.result, t.ty));
            }
            self.tasks.free.push(t);
        }
        let stop = (!cancel).then(|| self.must_stop(Some(id))).flatten();
        let failure = self.tasks.scope(id).failure.take();
        let failure = match failure {
            Some(Failure::Error(v, ty)) if cancel || stop.is_some() => {
                trash.push((v, ty));
                None
            }
            f => f,
        };
        if !trash.is_empty() {
            // The instruction runs again afterwards.
            self.tasks.scope(id).failure = failure;
            self.destroy_all(trash, To::Same, None)?;
            return Ok(Ended::Switched);
        }
        self.tasks.scopes[id as usize] = None;
        self.tasks.free_scopes.push(id);
        self.tasks.me().scopes.retain(|s| *s != id);
        if cancel {
            return Ok(Ended::With(Value::Unit));
        }
        match failure {
            Some(Failure::Panic(p)) => return Err(Stop::Raised(p)),
            Some(Failure::Error(v, from)) => {
                let set = match pool(self.db).kind(want) {
                    TyKind::Adt(_, args) if args.len() == 2 => args[1],
                    _ => return internal("an error of a scope that can't fail"),
                };
                let v = error_as(self, from, set, v);
                return Ok(Ended::With(Value::result(Err(v))));
            }
            None => {}
        }
        if let Some(why) = stop {
            return Err(self.stop(why));
        }
        if leaving {
            return Ok(Ended::Stopped);
        }
        Ok(Ended::With(match want == Ty::UNIT {
            true => Value::Unit,
            false => Value::result(Ok(Value::Unit)),
        }))
    }

    /// The first failure of a scope: its other tasks and its block stop.
    fn fail_scope(&mut self, id: ScopeId, f: Failure) {
        let s = self.tasks.scope(id);
        if s.failure.is_some() || s.stopped {
            if let Failure::Error(v, ty) = f {
                s.dropped.push((v, ty));
            }
            return;
        }
        s.failure = Some(f);
        let owner = s.owner;
        self.tasks.cancel_scope(id);
        self.tasks.rouse(owner);
    }

    // ---- Tasks --------------------------------------------------------------

    pub fn spawn(
        &mut self,
        code: &Rc<Code>,
        (scope, joined, body): (ValueId, bool, u32),
        args: &[Arg],
    ) -> Result<Value, Stop> {
        let scope = number(&self.frame().regs[base::idx::Idx::index(scope)])?;
        let args = self.args(code, args)?;
        let body = code.closures[body as usize].clone();
        let caps = self.kept_by(&body);
        self.steps += self.heap.retain_caps(&caps);
        let (ty, fails) = (body.f.result, body.f.fails);
        // Its first frame, without leaving this one.
        let (cur, depth) = (self.cur, std::mem::take(&mut self.depth));
        let entered = self.enter(body, args, caps.clone(), To::Top);
        self.tasks.started += 1;
        let task = Some(Task {
            cur: self.cur,
            depth: self.depth,
            age: self.tasks.started,
            scope: Some(scope),
            joined,
            ty,
            fails,
            caps,
            ..Task::main()
        });
        (self.cur, self.depth) = (cur, depth);
        entered?;
        let t = &mut self.tasks;
        let id = match t.free.pop() {
            Some(id) => {
                t.all[id as usize] = task;
                id
            }
            None => {
                t.all.push(task);
                t.all.len() as TaskId - 1
            }
        };
        t.ready.push_back(id);
        let s = t.scope(scope);
        s.tasks.push(id);
        s.running += 1;
        let cancelled = s.cancelled;
        if cancelled {
            // Its scope has failed already.
            t.cancel(id);
        }
        Ok(Value::Int(i128::from(id)))
    }

    /// The first frame of the current task has ended, with a value or a
    /// panic.
    pub fn task_ended(&mut self, end: Result<Value, Box<Panic>>) -> Result<(), Stop> {
        let id = self.tasks.current;
        let Some(scope) = self.tasks.me().scope else {
            return internal("`main` is no task");
        };
        let t = self.tasks.me();
        // Nothing stops it any more: what is left is to clean up.
        t.stopping = true;
        let mut panic = None;
        match end {
            // What it kept was destroyed.
            Ok(_) if t.ended => {}
            Ok(Value::Enum(1, mut e)) if t.fails != Ty::NEVER && !t.joined => {
                t.error = Some(e.pop().unwrap_or_default());
            }
            Ok(v) => t.result = v,
            Err(p) => panic = Some(p),
        }
        t.ended = true;
        // The implementations it was given are destroyed before its scope
        // fails.
        let caps = t.caps.take();
        if caps.is_some() {
            self.release_caps(&caps);
            let trash = std::mem::take(&mut self.trash);
            if !trash.is_empty() {
                self.depth = 0;
                self.destroy_all(trash, To::Top, panic)?;
                self.frame_mut().parent = None;
                return Ok(());
            }
        }
        let t = self.tasks.me();
        let (error, fails) = (t.error.take(), t.fails);
        if let Some(p) = panic.filter(|p| p.why == Why::Panic) {
            self.fail_scope(scope, Failure::Panic(p));
        }
        if let Some(e) = error {
            self.fail_scope(scope, Failure::Error(e, fails));
        }
        let t = self.tasks.me();
        t.state = State::Done;
        let s = self.tasks.scope(scope);
        s.running -= 1;
        s.ended.push(id);
        let last = s.running == 0;
        self.tasks.wake(Event::Task(id));
        self.tasks.wake(Event::Any(scope));
        if last {
            self.tasks.wake(Event::Scope(scope));
        }
        self.next_task()
    }

    /// `task.join()`: its result, of the type given with it.
    pub fn join(&mut self, task: &Value) -> Result<(Value, Ty), Stop> {
        self.suspension_point()?;
        let id = number(task)?;
        let t = self.tasks.task(id);
        if t.state != State::Done {
            return Err(Stop::Wait(Wait::new(
                vec![Event::Task(id)],
                "waits in `join` for a task",
            )));
        }
        if t.result.is_empty() {
            // Only code that cleans up gets here.
            return crate::run::panic("the task was cancelled, so it has no result");
        }
        Ok((std::mem::take(&mut t.result), t.ty))
    }

    pub fn cancel_task(&mut self, task: &Value) -> Result<(), Stop> {
        self.tasks.cancel(number(task)?);
        Ok(())
    }

    pub fn is_done(&mut self, task: &Value) -> Result<bool, Stop> {
        Ok(self.tasks.task(number(task)?).state == State::Done)
    }
}

// ---- Time ---------------------------------------------------------------

impl Machine<'_> {
    /// The time on a fake clock, or on the one of the system, with the
    /// number 0.
    pub fn time_on(&self, line: i128) -> Nanos {
        match line {
            0 => self.clock.steady(),
            n => self.tasks.lines[n as usize - 1].0,
        }
    }

    /// The number of a new fake clock.
    pub fn new_line(&mut self) -> i128 {
        self.tasks.lines.push(Default::default());
        self.tasks.lines.len() as i128
    }

    pub fn advance_line(&mut self, line: i128, d: Nanos) {
        let now = self.time_on(line) + d.max(0);
        self.tasks.move_line(line as usize, now);
        // Those that it woke get their turns.
        self.set_limit();
    }

    /// When the current instruction has waited for `d` on the clock `line`.
    fn deadline(&mut self, d: Nanos, line: i128) -> Nanos {
        let now = self.time_on(line);
        *self.tasks.me().began.get_or_insert(now) + d.max(0)
    }

    /// The current instruction doesn't wait any more.
    fn arrived(&mut self) {
        let me = self.tasks.me();
        (me.began, me.asked) = (None, false);
    }

    pub fn sleep(&mut self, d: Nanos, line: i128) -> Result<(), Stop> {
        self.suspension_point()?;
        let until = self.deadline(d, line);
        if self.time_on(line) >= until {
            self.arrived();
            return Ok(());
        }
        let mut w = Wait::new(Vec::new(), "waits in `sleep`");
        (w.until, w.line) = (Some(until), line as usize);
        Err(Stop::Wait(w))
    }

    /// Whether the task ends before `d` is over.
    pub fn ends_within(&mut self, task: &Value, d: Nanos, line: i128) -> Result<bool, Stop> {
        self.suspension_point()?;
        let id = number(task)?;
        let until = self.deadline(d, line);
        let ended = self.tasks.task(id).state == State::Done;
        if ended || self.time_on(line) >= until {
            self.arrived();
            return Ok(ended);
        }
        let mut w = Wait::new(vec![Event::Task(id)], "waits for a `timeout`");
        (w.until, w.line) = (Some(until), line as usize);
        Err(Stop::Wait(w))
    }

    /// The number of the task that wins a `race`; the others are cancelled.
    pub fn first_of(&mut self, scope: &Value) -> Result<i128, Stop> {
        self.suspension_point()?;
        let id = number(scope)?;
        let ended = self.tasks.scope(id).ended.clone();
        let mut won = None;
        for id in &ended {
            let t = self.tasks.task(*id);
            let failed = t.fails != Ty::NEVER && matches!(t.result, Value::Enum(1, _));
            if !failed && !t.result.is_empty() {
                won = Some(*id);
                break;
            }
        }
        if won.is_none() && self.tasks.scope(id).running > 0 {
            let w = Wait::new(vec![Event::Any(id)], "waits for a `race`");
            return Err(Stop::Wait(w));
        }
        let Some(won) = won.or(ended.first().copied()) else {
            return internal("a race without tasks");
        };
        let all = self.tasks.scope(id).tasks.clone();
        for t in &all {
            self.tasks.cancel(*t);
        }
        let at = all.iter().position(|t| *t == won);
        Ok(at.unwrap_or(0) as i128)
    }

    // ---- Channels -----------------------------------------------------------

    pub fn open_channel(&mut self, items: &Value, capacity: i128) -> Result<Value, Stop> {
        let Value::Handle(items) = self.follow(items)? else {
            return internal("the values of a channel");
        };
        let channel = Channel {
            capacity: usize::try_from(capacity).unwrap_or(usize::MAX),
            senders: 1,
            receiver: true,
            closed: false,
            items: *items,
        };
        self.tasks.channels.push(Some(channel));
        Ok(Value::Int(self.tasks.channels.len() as i128 - 1))
    }

    /// The number of a `Queue`, and the cell with its values.
    fn queue(&self, v: &Value) -> Result<(ChannelId, CellId), Stop> {
        let Value::Many(parts) = self.follow(v)? else {
            return self.wrong(v, "a channel");
        };
        match (&parts[0], &parts[1]) {
            (Value::Handle(items), Value::Int(id)) => Ok((*id as ChannelId, *items)),
            _ => self.wrong(v, "a channel"),
        }
    }

    fn values(&mut self, items: CellId) -> Result<&mut Vec<Value>, Stop> {
        match self.heap.get_mut(items).map(|c| &mut c.value) {
            Some(Value::Many(vs)) => Ok(vs),
            _ => internal("the values of a channel"),
        }
    }

    /// Whether a `send` can go on, and whether that is because the channel
    /// is closed.
    fn can_send(&mut self, id: ChannelId, items: CellId) -> Result<Option<bool>, Stop> {
        let len = self.values(items)?.len();
        let wanted = self.tasks.awaited(Event::Recv(id));
        let c = self.tasks.channel(id);
        let room = match c.capacity {
            0 => len == 0 && wanted,
            n => len < n,
        };
        Ok(match (c.closed || !c.receiver, room) {
            (true, _) => Some(false),
            (_, true) => Some(true),
            _ => None,
        })
    }

    fn deliver(&mut self, id: ChannelId, items: CellId, x: Value) -> Result<(), Stop> {
        self.values(items)?.push(x);
        self.tasks.wake(Event::Recv(id));
        Ok(())
    }

    /// `send`. With `wait` false, `None` means that the channel is full.
    pub fn send(&mut self, queue: &Value, x: &mut Value, wait: bool) -> Result<Option<bool>, Stop> {
        self.tasks.chose = false;
        self.suspension_point()?;
        let (id, items) = self.queue(queue)?;
        match self.can_send(id, items)? {
            Some(true) => {
                self.deliver(id, items, std::mem::take(x))?;
                Ok(Some(true))
            }
            None if wait => Err(Stop::Wait(Wait::new(
                vec![Event::Send(id)],
                "waits in `send` for room in a channel",
            ))),
            other => Ok(other),
        }
    }

    /// Puts back a value that was taken out before. The task isn't stopped here.
    pub fn put_back(&mut self, queue: &Value, x: &mut Value) -> Result<(), Stop> {
        let (id, items) = self.queue(queue)?;
        self.deliver(id, items, std::mem::take(x))
    }

    /// Whether a `recv` can go on.
    fn can_recv(&mut self, id: ChannelId, items: CellId) -> Result<bool, Stop> {
        // An iterator may outlive both ends.
        let channel = self.tasks.channels[id as usize].as_ref();
        let closed = channel.is_none_or(|c| c.closed);
        Ok(!self.values(items)?.is_empty() || closed)
    }

    /// `recv`.
    pub fn recv(&mut self, queue: &Value, wait: bool) -> Result<Value, Stop> {
        self.tasks.chose = false;
        self.suspension_point()?;
        let (id, items) = self.queue(queue)?;
        if !self.can_recv(id, items)? {
            let mut w = Wait::new(vec![Event::Recv(id)], "waits in `recv` for a value");
            if wait {
                return Err(Stop::Wait(w));
            }
            if self.offers(id) && !std::mem::replace(&mut self.tasks.me().asked, true) {
                w.turn = true;
                return Err(Stop::Wait(w));
            }
        }
        self.arrived();
        let list = self.values(items)?;
        if list.is_empty() {
            return Ok(Value::option(None));
        }
        let x = list.remove(0);
        self.tasks.wake(Event::Send(id));
        Ok(Value::option(Some(x)))
    }

    /// Whether a task waits to hand a value over. The current one gives it a
    /// turn to do so.
    fn offers(&mut self, id: ChannelId) -> bool {
        self.tasks.channel(id).capacity == 0 && self.tasks.awaited(Event::Send(id))
    }

    /// Waits until an arm of a `select` is ready, and gives its number.
    /// `arms` has the numbers and the cells of the channels.
    pub fn select(
        &mut self,
        arms: &[(ChannelId, bool)],
        timers: &[Nanos],
        poll: bool,
        line: i128,
    ) -> Result<i128, Stop> {
        self.suspension_point()?;
        let mut ready = Vec::new();
        for (i, (id, sends)) in arms.iter().enumerate() {
            let items = self.tasks.channel(*id).items;
            if *sends {
                ready.extend(self.can_send(*id, items)?.map(|_| i));
                continue;
            }
            if self.tasks.channel(*id).capacity == 0 && !self.values(items)?.is_empty() {
                // The sender has gone on already.
                self.arrived();
                self.tasks.chose = true;
                return Ok(i as i128);
            }
            if self.can_recv(*id, items)? || !self.tasks.me().asked && self.offers(*id) {
                ready.push(i);
            }
        }
        let until: Vec<Nanos> = timers.iter().map(|d| self.deadline(*d, line)).collect();
        let now = self.time_on(line);
        let due = until.iter().enumerate().filter(|(_, t)| **t <= now);
        ready.extend(due.map(|(i, _)| arms.len() + i));
        if ready.is_empty() {
            if poll {
                self.arrived();
                return Ok(-1);
            }
            let on = arms.iter().map(|(id, sends)| match sends {
                true => Event::Send(*id),
                false => Event::Recv(*id),
            });
            let mut w = Wait::new(on.collect(), "waits in `select`");
            (w.until, w.line) = (until.into_iter().min(), line as usize);
            return Err(Stop::Wait(w));
        }
        let chosen = ready[self.tasks.pick(ready.len())];
        let waits = match arms.get(chosen) {
            Some((id, false)) => {
                let items = self.tasks.channel(*id).items;
                (!self.can_recv(*id, items)?).then_some(id)
            }
            _ => None,
        };
        if let Some(id) = waits {
            // The value still has to be handed over.
            self.tasks.me().asked = true;
            let mut w = Wait::new(vec![Event::Recv(*id)], "waits in `select`");
            w.turn = true;
            return Err(Stop::Wait(w));
        }
        self.arrived();
        self.tasks.chose = chosen < arms.len();
        Ok(chosen as i128)
    }

    /// One more `Sender`.
    pub fn add_sender(&mut self, queue: &Value) -> Result<(), Stop> {
        let (id, _) = self.queue(queue)?;
        self.tasks.channel(id).senders += 1;
        Ok(())
    }

    /// The end of a channel, or of one of its ends.
    pub fn leave_channel(&mut self, queue: &Value, end: End) -> Result<(), Stop> {
        let (id, _) = self.queue(queue)?;
        let c = self.tasks.channel(id);
        match end {
            End::Close => c.closed = true,
            End::Receiver => c.receiver = false,
            End::Sender => {
                c.senders -= 1;
                c.closed |= c.senders == 0;
            }
        }
        let gone = c.senders == 0 && !c.receiver;
        if c.closed || !c.receiver {
            self.tasks.wake(Event::Recv(id));
            self.tasks.wake(Event::Send(id));
        }
        if gone {
            self.tasks.channels[id as usize] = None;
        }
        Ok(())
    }
}

/// What of a channel ends.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum End {
    Close,
    Sender,
    Receiver,
}

/// How the end of a scope went.
#[derive(Debug)]
pub enum Ended {
    With(Value),
    /// The function goes on to the end of a scope around it.
    Stopped,
    /// Another frame runs first.
    Switched,
}
