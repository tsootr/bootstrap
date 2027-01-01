//! The loop over the instructions.
//!
//! The running functions are in a list of frames, each with the number of
//! its caller. Calls in the program are not calls in the interpreter: the
//! depth of a program is bounded by a number, a panic can walk the frames,
//! and a `subscript` can wait after its `yield`.

use crate::constant::{Evaluated, Failed};
use crate::instance::{Instance, Target, TypeInfo, as_error, error_as, member_of};
use crate::memory::Heap;
use crate::tasks::{Clock, Ended, ScopeId, Tasks, Wait};
use crate::unwind::Work;
use crate::value::*;
use base::hash::{FastMap, FastSet};
use base::idx::Idx;
use base::source::{FileId, SourceMap, Span};
use db::Db;
use sir::{
    Arg, Base, BlockId, Callee, Const, FnRef, Function, Inst, Load, Op, Place, Proj, Store, Term,
    ValueId,
};
use std::cell::OnceCell;
use std::rc::Rc;
use types::shape::is_plain;
use types::{ItemRef, Scalar, Ty, TyKind, pool};

/// How many functions can be active at the same time.
const MAX_DEPTH: usize = 50_000;

/// The lines in the backtrace of a panic. A compiled program has as many. A
/// `drop` that panics can call itself, and each panic keeps its lines.
const TRACED: usize = 100;

/// A body with concrete types.
#[derive(Debug)]
pub struct Code {
    /// The body as it was written, when no type in it had to be replaced. Its
    /// closures are the ones below.
    pub f: Rc<Function>,
    pub closures: Vec<Rc<Code>>,
    /// For `comptime e`: its value, once it was needed.
    pub value: OnceCell<Value>,
    /// For each instruction that is a [`Const::Of`]: its value.
    pub given: FastMap<u32, Value>,
    pub name: Rc<str>,
    /// Part of the standard library: backtraces leave it out.
    pub std: bool,
    /// For each value: its type when it is a scalar, and whether it is copied
    /// implicitly.
    pub scalars: Vec<Option<Scalar>>,
    pub plain: Vec<bool>,
    /// For each value: what it is the result of a call to. Empty until the
    /// interpreter runs the body.
    pub targets: OnceCell<Box<[OnceCell<Target>]>>,
    /// For the values that are error sets taken apart: the members in the
    /// order that the body knows.
    pub sets: FastMap<u32, Vec<Ty>>,
}

impl Code {
    fn target_of(&self, result: u32) -> &OnceCell<Target> {
        let new = || self.plain.iter().map(|_| OnceCell::new()).collect();
        &self.targets.get_or_init(new)[result as usize]
    }
}

/// Where the result of a frame goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum To {
    /// It ends the run.
    Top,
    /// To a value of the caller, which goes on after its call.
    Reg(u32),
    /// Nowhere; the caller goes on after its instruction.
    Next,
    /// Nowhere; the caller goes on where it is.
    Same,
    /// Like `Reg`, as a `Result` that is `err` when the frame panics.
    Catch(u32),
    /// Like `Reg` and `Catch`, for a guarded instruction: inside a `some`.
    Guard(u32),
    CatchGuard(u32),
}

#[derive(Debug)]
pub struct Frame {
    /// `None` for a frame that destroys values.
    pub code: Option<Rc<Code>>,
    pub block: BlockId,
    pub at: usize,
    pub locals: Vec<Value>,
    pub regs: Vec<Value>,
    pub caps: Caps,
    pub parent: Option<FrameId>,
    pub to: To,
    /// Set while the frame cleans up after a panic.
    pub panic: Option<Box<Panic>>,
    pub work: Vec<Work>,
    /// How many `defer` actions it is in, and one more for a `drop`: nothing
    /// stops the task there.
    pub cleans: u32,
    /// How many of `caps`, from the first one, the call itself keeps: its
    /// `self`, which has them, can be destroyed before it ends.
    pub holds: u32,
}

/// One line of a backtrace: where, and the name of the function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub span: Span,
    pub name: Rc<str>,
}

/// Why frames are unwound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Panic,
    /// The task was cancelled.
    Cancelled,
    /// A task of this scope failed: the block of the scope stops.
    Stopped(ScopeId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Panic {
    pub message: String,
    pub trace: Vec<Line>,
    pub why: Why,
}

/// What ends a run without unwinding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    StackOverflow(Vec<Line>),
    /// A panic in a `drop` that runs because of a panic: the second, then
    /// the first.
    Aborted(Box<Panic>, Box<Panic>),
    /// A part of the language that has no code yet.
    Unsupported(String, Option<Span>),
    /// A `comptime` expression has no value: the error, if no other one
    /// says why.
    Comptime(Failed),
    /// A constant that the code needs has no value, which is its own error.
    Constant,
    /// The step budget is used up.
    Budget,
    /// The [deadline](Machine::deadline) has passed.
    Timeout,
    /// Every task waits for another one: where, and for what.
    Deadlock(Vec<(Option<Line>, &'static str)>),
    /// The program called `exit` with this code.
    Exit(u8),
    /// A mistake in the compiler.
    Internal(String),
}

/// What the program was started with.
#[derive(Clone, Debug, Default)]
pub struct Started {
    /// The program name as invoked.
    pub program: String,
    pub args: Vec<String>,
}

/// Why an instruction didn't finish.
#[derive(Clone, Debug)]
pub enum Stop {
    Panic(String),
    Fault(Fault),
    /// Unwinding starts, or goes on, with this.
    Raised(Box<Panic>),
    /// A panic that ends the program at once, without cleaning up.
    AtOnce(Box<Panic>),
    /// It can't go on yet. It changed nothing, and runs again.
    Wait(Box<Wait>),
}

/// Which clauses of contracts are checked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Contracts {
    #[default]
    All,
    /// The `requires` clauses of `export` functions.
    Pub,
    None,
}

/// How a program ended.
#[derive(Debug)]
pub enum Ending {
    /// With the result of its first function.
    Value(Value),
    /// `main` failed: its error and what caused it, as text.
    Error(String),
    Panic(Box<Panic>),
    Fault(Fault),
}

/// The standard streams of the program.
pub trait Output {
    fn out(&mut self, data: &[u8]) -> std::io::Result<()>;
    fn err(&mut self, data: &[u8]) -> std::io::Result<()>;
    /// Up to `max` bytes of the input; none at its end.
    fn read(&mut self, _max: usize) -> std::io::Result<Vec<u8>> {
        Ok(Vec::new())
    }
    /// Whether a stream is a terminal: 0 is the input, 1 the output and 2
    /// the errors.
    fn is_terminal(&self, _stream: i128) -> bool {
        false
    }
    /// The columns and rows of the terminal.
    fn terminal_size(&self) -> (u16, u16) {
        (80, 24)
    }
    /// The colours that a stream shows: 0 for none, 1 for the basic ones, 2
    /// for 256 and 3 for all.
    fn colors(&self, _stream: i128) -> u8 {
        0
    }
    /// The program waits: what it wrote has to be visible.
    fn flush(&mut self) {}
    /// What the program wrote so far doesn't matter.
    fn forget(&mut self) {}
}

/// Whether the current frame is still the same after an instruction.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flow {
    Next,
    /// Another frame runs now.
    Switched,
}

pub struct Machine<'a> {
    pub db: &'a Db,
    /// The texts, for the lines of a backtrace.
    pub sources: Option<&'a SourceMap>,
    pub output: &'a mut dyn Output,
    /// The program may use the files of the computer.
    pub real: bool,
    /// Its open files, by their number.
    pub open_files: Vec<Option<std::fs::File>>,
    /// Its open sockets, and how often in a row nothing came from the network.
    pub sockets: Vec<Option<crate::builtin::network::Socket>>,
    pub silent: u32,
    /// This side of its pipes to other programs, and these programs.
    pub pipes: Vec<Option<std::fs::File>>,
    pub children: Vec<Option<std::process::Child>>,
    /// The functions that make the implementations a compiled program starts
    /// with instead of the system's.
    pub starts: Vec<(ItemRef, FnRef)>,
    /// The implementations that a run starts with instead of the system's.
    pub given: Caps,
    pub heap: Heap,
    pub frames: Vec<Frame>,
    pub free: Vec<FrameId>,
    pub started: Started,
    pub cur: FrameId,
    /// The number of frames of the task that runs.
    pub depth: usize,
    pub tasks: Tasks,
    pub clock: Clock,
    /// The instructions run so far, and how many are allowed.
    pub steps: u64,
    pub budget: u64,
    /// The program is stopped when it still runs at this time.
    pub deadline: Option<std::time::Instant>,
    pub contracts: Contracts,
    /// The number of steps at which the loop looks up from the program.
    pub limit: u64,
    /// What the last built-in function left to destroy.
    pub trash: Vec<(Value, Ty)>,
    pub instances: FastMap<Instance, Target>,
    /// The bodies of built-in functions that only compiled programs run.
    pub system: FastMap<Instance, Target>,
    pub bodies: FastMap<FnRef, ownck::Shared>,
    pub files: FastSet<FileId>,
    /// Bodies are checked item by item, because their file may be in the
    /// middle of being checked.
    pub by_item: bool,
    /// The number of `comptime` expressions that wait for this run.
    pub inside: usize,
    /// The module-level `val`s that the bodies seen so far use.
    pub consts: Vec<Rc<Evaluated>>,
    pub const_ids: FastMap<ItemRef, u32>,
    pub infos: FastMap<Ty, Rc<TypeInfo>>,
    pub kinds: FastMap<Ty, crate::instance::Kind>,
    pub ended: Option<Ending>,
    /// The derive that is running: its file and its node.
    pub derive: Option<(FileId, u32)>,
    pub testing: crate::testing::Testing,
    /// A compiled program is a test, and reports to who runs it.
    pub reports: bool,
    /// A compiled program looks at each access of system code before it
    /// happens: `--sys-check`.
    pub sys_check: bool,
    /// A compiled program runs without an operating system.
    pub bare: Option<Rc<Bare>>,
}

/// What the compiler has to know about a program without an operating system.
#[derive(Debug)]
pub struct Bare {
    pub image: resolve::manifest::Image,
    pub supplied: types::supplies::Supplied,
}

impl Bare {
    /// The start of the 2 GiB with the program: 0, or the highest ones.
    pub fn code_start(&self) -> u64 {
        match self.image.address >= resolve::manifest::Image::HIGH {
            true => resolve::manifest::Image::HIGH,
            false => 0,
        }
    }
}

impl std::fmt::Debug for Machine<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Machine({} steps)", self.steps)
    }
}

fn internal<T>(what: impl Into<String>) -> Result<T, Stop> {
    Err(Stop::Fault(Fault::Internal(what.into())))
}

pub fn panic<T>(message: impl Into<String>) -> Result<T, Stop> {
    Err(Stop::Panic(message.into()))
}

impl<'a> Machine<'a> {
    /// Whether the compiled program can allocate memory.
    pub fn has_heap(&self) -> bool {
        self.bare
            .as_ref()
            .is_none_or(|b| b.supplied.pages.is_some())
    }

    pub fn new(
        db: &'a Db,
        sources: Option<&'a SourceMap>,
        output: &'a mut dyn Output,
    ) -> Machine<'a> {
        Machine {
            db,
            sources,
            output,
            real: false,
            open_files: Vec::new(),
            sockets: Vec::new(),
            silent: 0,
            pipes: Vec::new(),
            children: Vec::new(),
            given: None,
            starts: Vec::new(),
            heap: Heap::default(),
            frames: Vec::new(),
            free: Vec::new(),
            started: Started::default(),
            cur: 0,
            depth: 0,
            tasks: Tasks::default(),
            clock: Clock::default(),
            steps: 0,
            budget: u64::MAX,
            deadline: None,
            contracts: Contracts::default(),
            limit: 0,
            trash: Vec::new(),
            instances: FastMap::default(),
            system: FastMap::default(),
            bodies: FastMap::default(),
            files: FastSet::default(),
            by_item: false,
            inside: 0,
            consts: Vec::new(),
            const_ids: FastMap::default(),
            infos: FastMap::default(),
            kinds: FastMap::default(),
            derive: None,
            testing: Default::default(),
            reports: false,
            sys_check: false,
            bare: None,
            ended: None,
        }
    }

    /// Frees the bodies made so far, once the program is lowered.
    pub fn forget_bodies(&mut self) {
        self.instances = FastMap::default();
        self.system = FastMap::default();
        self.infos = FastMap::default();
    }

    /// The arguments of the program, as a list.
    pub fn args_list(&self) -> Value {
        Value::Many(self.started.args.iter().map(|a| Value::str(&**a)).collect())
    }

    fn maker(&self, cap: &str, make: &str) -> Option<(ItemRef, FnRef)> {
        let prelude = types::lower::prelude_module(self.db, cap);
        let cap = prelude.and_then(|m| types::lower::item_in(self.db, resolve::Pkg::Std, m, cap));
        let make = types::lower::testing_item(self.db, make).map(FnRef::Item);
        Some((cap?.0, make?))
    }

    /// The same as [`start_with`](Self::start_with), for a compiled program.
    pub fn compile_with(&mut self, cap: &str, make: &str) {
        self.starts.extend(self.maker(cap, make));
    }

    /// Starts later runs with a value of the function `make` of
    /// `std/testing` as the implementation of the prelude's `cap`.
    pub fn start_with(&mut self, cap: &str, make: &str) {
        let Some((cap, make)) = self.maker(cap, make) else {
            return;
        };
        let ty = sir::declare(self.db, &make).map_or(Ty::ERROR, |f| f.ret);
        if let Ending::Value(v) = self.call(&make) {
            let by = Some((ty, self.heap.add(v, ty)));
            let next = self.given.take();
            self.given = Cap::before(cap, by, next);
        }
    }

    /// Destroys what [`start_with`](Self::start_with) made.
    pub fn take_given(&mut self) {
        let discard = types::lower::prelude_module(self.db, "discard")
            .and_then(|m| types::lower::item_in(self.db, resolve::Pkg::Std, m, "discard"));
        let mut at = self.given.take();
        while let Some(c) = at {
            let last = c.by.and_then(|(_, id)| self.heap.release(id));
            if let (Some((v, ty)), Some((f, _))) = (last, &discard) {
                _ = self.call_with(&FnRef::Item(f.clone()), &[ty], vec![v]);
            }
            at = c.next.clone();
        }
    }

    /// Runs `func`, which takes no arguments, to its end.
    pub fn call(&mut self, func: &FnRef) -> Ending {
        self.call_with(func, &[], Vec::new())
    }

    /// Runs `main`, which may take the arguments of the program, or a body
    /// without parameters. An error it returns becomes text.
    pub fn main(&mut self, func: &FnRef) -> Ending {
        let f = sir::declare(self.db, func);
        let fails = f.as_ref().map_or(Ty::NEVER, |f| f.fails);
        let args = (0..f.map_or(0, |f| f.params)).map(|_| self.args_list());
        let args = args.collect();
        let end = self.call_with(func, &[], args);
        let report = types::lower::prelude_module(self.db, "Error")
            .and_then(|m| types::lower::item_in(self.db, resolve::Pkg::Std, m, "report_error"));
        match (end, report) {
            (Ending::Value(Value::Enum(1, mut vs)), Some((item, _))) if fails != Ty::NEVER => {
                let e = vs.pop().unwrap_or_default();
                match self.call_with(&FnRef::Item(item), &[fails], vec![e]) {
                    Ending::Value(Value::Str(s)) => Ending::Error(s.to_string()),
                    end => end,
                }
            }
            (end, _) => end,
        }
    }

    pub fn call_with(&mut self, func: &FnRef, targs: &[Ty], args: Vec<Value>) -> Ending {
        let start = match self.target(func, None, targs) {
            Ok(Target::Code(code)) => return self.run(code, args),
            Ok(_) => internal("a run starts with a body"),
            Err(e) => Err(e),
        };
        self.tasks.reset();
        self.until_done(start)
    }

    /// Runs `code` to its end.
    pub fn run(&mut self, code: Rc<Code>, args: Vec<Value>) -> Ending {
        self.tasks.reset();
        self.depth = 0;
        self.set_limit();
        let start = self.enter(code, args, self.given.clone(), To::Top);
        self.until_done(start)
    }

    /// Goes on until the first frame ends.
    fn until_done(&mut self, start: Result<Flow, Stop>) -> Ending {
        if let Err(e) = start {
            return Ending::Fault(match e {
                Stop::Fault(f) => f,
                Stop::Panic(p) => Fault::Internal(p),
                Stop::Raised(_) | Stop::AtOnce(_) | Stop::Wait(_) => {
                    Fault::Internal("the start of a run".into())
                }
            });
        }
        loop {
            let mut now = self.go();
            while let Err(stop) = now {
                now = match stop {
                    Stop::Fault(f) => {
                        let f = self.located(f);
                        self.end_frames();
                        return Ending::Fault(f);
                    }
                    Stop::Panic(message) => {
                        let p = self.new_panic(message);
                        self.start_unwind(p)
                    }
                    Stop::Raised(p) => self.start_unwind(p),
                    Stop::AtOnce(p) => {
                        self.end_frames();
                        self.heap.left_behind = self.heap.len();
                        return Ending::Panic(p);
                    }
                    Stop::Wait(w) => self.wait(w),
                };
            }
            if let Some(e) = self.ended.take() {
                return e;
            }
        }
    }

    /// Ends every frame, without `drop`.
    pub(crate) fn end_frames(&mut self) {
        for f in self.frames.drain(..) {
            free(f.locals);
            free(f.regs);
            free(f.work.into_iter().map(|w| w.value).collect());
        }
        self.free.clear();
    }

    /// A part that isn't supported, with the place in the program.
    fn located(&self, f: Fault) -> Fault {
        match f {
            Fault::Unsupported(what, None) => {
                Fault::Unsupported(what, self.trace().first().map(|l| l.span))
            }
            Fault::Unsupported(what, Some(s)) => {
                Fault::Unsupported(what, Some(resolve::generated::origin(self.db, s)))
            }
            f => f,
        }
    }

    pub fn frame(&self) -> &Frame {
        &self.frames[self.cur as usize]
    }

    pub fn frame_mut(&mut self) -> &mut Frame {
        &mut self.frames[self.cur as usize]
    }

    /// A panic that starts at the current instruction.
    pub fn new_panic(&self, message: String) -> Box<Panic> {
        Box::new(Panic {
            message,
            trace: self.trace_of(self.cur, TRACED),
            why: Why::Panic,
        })
    }

    /// The active functions, the innermost first.
    pub fn trace(&self) -> Vec<Line> {
        self.trace_of(self.cur, usize::MAX)
    }

    /// The active functions from the frame `at` on, and an empty name when
    /// there are more than `most`.
    pub fn trace_of(&self, at: FrameId, most: usize) -> Vec<Line> {
        let mut out = Vec::new();
        let mut at = Some(at);
        while let Some(f) = at.and_then(|i| self.frames.get(i as usize)) {
            if let Some(code) = &f.code
                && !code.std
            {
                let b = &code.f.blocks[f.block];
                let i = b.insts.get(f.at).or(b.insts.last());
                if out.len() == most {
                    out.push(Line {
                        span: code.f.span,
                        name: "".into(),
                    });
                    break;
                }
                out.push(Line {
                    span: resolve::generated::origin(self.db, i.map_or(code.f.span, |i| i.span)),
                    name: code.name.clone(),
                });
            }
            at = f.parent;
        }
        out
    }

    /// Starts a frame, which becomes the current one.
    pub fn push(&mut self, frame: Frame) -> Result<Flow, Stop> {
        if self.depth >= MAX_DEPTH {
            return Err(Stop::Fault(Fault::StackOverflow(self.trace())));
        }
        self.depth += 1;
        self.cur = match self.free.pop() {
            Some(id) => {
                self.frames[id as usize] = frame;
                id
            }
            None => {
                self.frames.push(frame);
                self.frames.len() as u32 - 1
            }
        };
        Ok(Flow::Switched)
    }

    /// Ends the current frame; its caller becomes the current one.
    pub fn pop(&mut self) -> Frame {
        let id = self.cur;
        let empty = Frame::empty();
        self.depth = self.depth.saturating_sub(1);
        let f = std::mem::replace(&mut self.frames[id as usize], empty);
        self.free.push(id);
        self.cur = f.parent.unwrap_or(0);
        f
    }

    /// Starts a function. `caps` are those of the caller, or of a closure.
    pub fn enter(
        &mut self,
        code: Rc<Code>,
        args: Vec<Value>,
        caps: Caps,
        to: To,
    ) -> Result<Flow, Stop> {
        let mut caps = caps;
        let mut holds = 0;
        if !code.f.self_caps.is_empty()
            && let Some(this) = args.first()
            && let Some(kept) = self.follow(this)?.kept()
        {
            for cap in &code.f.self_caps {
                caps = Cap::before(cap.clone(), find_cap(kept, cap), caps);
            }
            let this = code.f.param_locals().next().and_then(|l| l.param);
            if this != Some(types::Convention::Read) {
                holds = code.f.self_caps.len() as u32;
                let mut at = caps.as_ref();
                for _ in 0..holds {
                    let Some(c) = at else { break };
                    if let Some((_, id)) = c.by {
                        self.heap.retain(id);
                    }
                    at = c.next.as_ref();
                }
            }
        }
        let mut locals = args;
        locals.resize_with(code.f.locals.len(), Value::default);
        let mut regs = Vec::new();
        regs.resize_with(code.f.values.len(), Value::default);
        let parent = (to != To::Top).then_some(self.cur);
        self.push(Frame {
            code: Some(code),
            block: BlockId::from_usize(0),
            at: 0,
            locals,
            regs,
            caps,
            parent,
            to,
            panic: None,
            work: Vec::new(),
            cleans: 0,
            holds,
        })
    }

    /// Counts the memory for a new value as steps: a text that doubles again
    /// and again has few steps, and soon no computer has room for it. A small
    /// value costs nothing more than its instruction.
    pub fn count_memory(&mut self, bytes: usize) {
        self.steps = self.steps.saturating_add((bytes / 64 * 8) as u64);
    }

    /// Like [`count_memory`](Self::count_memory), before a value is made
    /// whose size a number of the program decides.
    pub fn make_room(&mut self, bytes: Option<usize>) -> Result<(), Stop> {
        self.count_memory(bytes.unwrap_or(usize::MAX));
        match self.steps > self.budget {
            true => Err(Stop::Fault(Fault::Budget)),
            false => Ok(()),
        }
    }

    /// Runs the current frame until another one is the current one.
    fn go(&mut self) -> Result<(), Stop> {
        let Some(code) = self.frame().code.clone() else {
            return self.drop_step();
        };
        let mut block = &code.f.blocks[self.frame().block];
        loop {
            self.steps += 1;
            if self.steps > self.limit && self.at_limit()? {
                return Ok(());
            }
            let at = self.frame().at;
            match block.insts.get(at) {
                Some(i) => {
                    if self.inst(&code, i)? == Flow::Switched {
                        return Ok(());
                    }
                    self.frames[self.cur as usize].at = at + 1;
                }
                None => {
                    let Some(t) = &block.term else {
                        return internal("a block without an end");
                    };
                    if self.term(&code, t)? == Flow::Switched {
                        return Ok(());
                    }
                    block = &code.f.blocks[self.frame().block];
                }
            }
        }
    }

    // ---- Values and places ----------------------------------------------------

    fn root(&self, r: Root) -> Result<&Value, Stop> {
        let frame = |id: FrameId| &self.frames[id as usize];
        let v = match r {
            Root::Local(f, l) => frame(f).locals.get(l as usize),
            Root::Reg(f, v) => frame(f).regs.get(v as usize),
            Root::Work(f, i) => frame(f).work.get(i as usize).map(|w| &w.value),
            Root::Cell(c) => self.heap.get(c).map(|c| &c.value),
            Root::Const(i) => self.consts.get(i as usize).and_then(|c| c.0.as_ref().ok()),
        };
        v.map_or_else(|| internal("a path to storage that is gone"), Ok)
    }

    pub fn at(&self, p: &Path) -> Result<&Value, Stop> {
        let mut v = self.root(p.root)?;
        for s in &p.steps {
            let Some(next) = v.part(*s) else {
                return internal(format!("a path to a missing part {s} of {v:?}"));
            };
            v = next;
        }
        Ok(v)
    }

    pub fn at_mut(&mut self, p: &Path) -> Result<&mut Value, Stop> {
        let frames = &mut self.frames;
        let mut v = match p.root {
            Root::Local(f, l) => frames[f as usize].locals.get_mut(l as usize),
            Root::Reg(f, v) => frames[f as usize].regs.get_mut(v as usize),
            Root::Work(f, i) => frames[f as usize]
                .work
                .get_mut(i as usize)
                .map(|w| &mut w.value),
            Root::Cell(c) => self.heap.get_mut(c).map(|c| &mut c.value),
            Root::Const(_) => return internal("a change to a constant"),
        };
        for s in &p.steps {
            v = v.and_then(|v| v.part_mut(*s));
        }
        v.map_or_else(|| internal("a path to storage that is gone"), Ok)
    }

    /// The value that an argument gives or lends.
    pub fn follow<'v>(&'v self, v: &'v Value) -> Result<&'v Value, Stop> {
        let (Value::Ref(p) | Value::Lent(p, _)) = v else {
            return Ok(v);
        };
        let mut v = self.at(p)?;
        loop {
            v = match v {
                Value::Shared(id) => self.at(&Root::Cell(*id).into())?,
                // A borrowed implementation.
                Value::Ref(p) => self.at(p)?,
                v => return Ok(v),
            };
        }
    }

    /// The path that an argument lends.
    pub fn path_of(&self, v: &Value) -> Result<Rc<Path>, Stop> {
        match v {
            Value::Ref(p) | Value::Lent(p, _) => Ok(p.clone()),
            _ => internal("a value where a place was expected"),
        }
    }

    /// The path of a place, through what is lent and what is shared.
    pub fn path(&self, place: &Place) -> Result<Path, Stop> {
        let mut path = self.base(&place.base)?;
        self.settle(&mut path)?;
        for step in &place.proj {
            self.step(&mut path, step)?;
            self.settle(&mut path)?;
        }
        Ok(path)
    }

    /// Goes on from storage to a part of it.
    fn step(&self, path: &mut Path, step: &Proj) -> Result<(), Stop> {
        let part = match step {
            Proj::Field(i) | Proj::Variant(_, i) => *i,
            Proj::Overlay(_) => return Err(shared_place()),
            Proj::Index(i) => self.index(self.at(path)?, *i)?,
            Proj::Deref => match self.at(path)? {
                Value::Handle(id) => {
                    *path = Root::Cell(*id).into();
                    return Ok(());
                }
                _ => 0,
            },
        };
        path.steps.push(part);
        Ok(())
    }

    fn base(&self, base: &Base) -> Result<Path, Stop> {
        Ok(match base {
            Base::Local(l) => Root::Local(self.cur, l.index() as u32).into(),
            Base::Access(v) => Root::Reg(self.cur, v.index() as u32).into(),
            Base::Item(i) => match self.const_ids.get(i) {
                Some(id) => Root::Const(*id).into(),
                None => return internal(format!("the value of `{}` isn't loaded", i.name)),
            },
        })
    }

    /// Follows a path that leads to lent or shared storage.
    fn settle(&self, path: &mut Path) -> Result<(), Stop> {
        loop {
            match self.at(path)? {
                Value::Ref(p) | Value::Lent(p, _) => *path = (**p).clone(),
                Value::Shared(id) => *path = Root::Cell(*id).into(),
                _ => return Ok(()),
            }
        }
    }

    fn index(&self, of: &Value, i: ValueId) -> Result<u32, Stop> {
        let Value::Many(vs) = of else {
            return internal(format!("an index into {of:?}"));
        };
        let Value::Int(i) = self.frame().regs[i.index()] else {
            return internal("an index that isn't a number");
        };
        if i < 0 || i >= vs.len() as i128 {
            return panic(format!(
                "index {i} is out of bounds for length {}",
                vs.len()
            ));
        }
        Ok(i as u32)
    }

    /// The value of a place, without making a path.
    fn look(&self, place: &Place) -> Result<&Value, Stop> {
        let f = self.frame();
        let mut v = match &place.base {
            Base::Local(l) => &f.locals[l.index()],
            Base::Access(v) => &f.regs[v.index()],
            Base::Item(_) => {
                let at = self.base(&place.base)?;
                self.root(at.root)?
            }
        };
        v = self.settled(v)?;
        for step in &place.proj {
            let part = match step {
                Proj::Field(i) | Proj::Variant(_, i) => *i,
                Proj::Overlay(_) => return Err(shared_place()),
                Proj::Index(i) => self.index(v, *i)?,
                Proj::Deref => match v {
                    Value::Handle(id) => {
                        v = self.settled(self.root(Root::Cell(*id))?)?;
                        continue;
                    }
                    _ => 0,
                },
            };
            let Some(next) = v.part(part) else {
                return internal(format!("the part {part} of {v:?}, for {place:?}"));
            };
            v = self.settled(next)?;
        }
        Ok(v)
    }

    fn settled<'v>(&'v self, mut v: &'v Value) -> Result<&'v Value, Stop> {
        loop {
            v = match v {
                Value::Ref(p) | Value::Lent(p, _) => self.at(p)?,
                Value::Shared(id) => self.root(Root::Cell(*id))?,
                v => return Ok(v),
            };
        }
    }

    /// Another handle to the same value, or a copy of a plain one.
    pub fn duplicate(&mut self, v: &Value) -> Value {
        self.retain(v);
        v.clone()
    }

    /// Counts one more use of each handle in `v`.
    fn retain(&mut self, v: &Value) {
        match v {
            Value::Handle(id) => self.heap.retain(*id),
            Value::Weak(id) => {
                if let Some(c) = self.heap.get_mut(*id) {
                    c.weak += 1;
                }
            }
            // A tuple or an `Option` of handles.
            Value::Many(vs) | Value::Enum(_, vs) => vs.iter().for_each(|v| self.retain(v)),
            _ => {}
        }
    }

    /// Uses up a value of the current frame.
    fn take(&mut self, code: &Code, v: ValueId) -> Value {
        let slot = &mut self.frames[self.cur as usize].regs[v.index()];
        if code.plain[v.index()] {
            return slot.clone();
        }
        std::mem::take(slot)
    }

    fn take_all(&mut self, code: &Code, vs: &[ValueId]) -> Vec<Value> {
        let mut out = Vec::with_capacity(vs.len() + 1);
        out.extend(vs.iter().map(|v| self.take(code, *v)));
        out
    }

    pub fn set(&mut self, reg: u32, v: Value) {
        self.frames[self.cur as usize].regs[reg as usize] = v;
    }

    fn arg(&mut self, code: &Code, a: &Arg) -> Result<Value, Stop> {
        Ok(match a {
            Arg::Own(v) => self.take(code, *v),
            Arg::Lend(v) => match &self.frame().regs[v.index()] {
                r if r.is_scalar() => r.clone(),
                r @ (Value::Ref(_) | Value::Lent(..)) => Value::Ref(self.path_of(r)?),
                _ => Value::Ref(Rc::new(Root::Reg(self.cur, v.index() as u32).into())),
            },
            Arg::Read(p) => {
                let v = self.look(p)?;
                if v.is_scalar() {
                    return Ok(v.clone());
                }
                Value::Ref(Rc::new(self.path(p)?))
            }
            Arg::ReadAs(p, to) => {
                let from = sir::verify::place_ty(self.db, &code.f, p).unwrap_or(Ty::ERROR);
                let v = self.look(p)?;
                let is_dyn = matches!(v, Value::Dyn(..));
                // The items of an array, which the callee reads as a list.
                if matches!(pool(self.db).kind(from), TyKind::Array(..))
                    && matches!(pool(self.db).kind(*to), TyKind::Adt(i, _) if &*i.name == "List")
                {
                    return Ok(Value::Ref(Rc::new(self.path(p)?)));
                }
                let v = match is_plain(self.db, from, &[]) {
                    // The callee may copy it to a place that lives longer.
                    true => v.clone(),
                    false => Value::Ref(Rc::new(self.path(p)?)),
                };
                self.lent_as(v, from, *to, is_dyn)
            }
            Arg::Mut(p) => Value::Ref(Rc::new(self.path(p)?)),
        })
    }

    /// Makes `v`, a copy of a value that may be lent, independent of its
    /// owner: `Arg::ReadAs` lends a `Str` as an `Option` that refers to it.
    fn unlend(&self, v: &mut Value) -> Result<(), Stop> {
        if let Value::Enum(_, parts) = v
            && let [part] = &mut parts[..]
        {
            if let Value::Ref(p) = part {
                *part = self.at(p)?.clone();
            }
            self.unlend(part)?;
        }
        Ok(())
    }

    /// The lent value `v`, of type `from`, as a `to`. The function that gets
    /// it owns nothing in it, so it is never destroyed.
    fn lent_as(&self, v: Value, from: Ty, to: Ty, is_dyn: bool) -> Value {
        match pool(self.db).kind(to) {
            _ if from == to => v,
            TyKind::Adt(..) => {
                let v = self.lent_as(v, from, self.inside(to), is_dyn);
                Value::option(Some(v))
            }
            TyKind::Dyn(_) if !is_dyn => Value::Dyn(from, Box::new(v)),
            _ => v,
        }
    }

    pub fn args(&mut self, code: &Code, args: &[Arg]) -> Result<Vec<Value>, Stop> {
        let mut out = Vec::with_capacity(args.len() + 1);
        for a in args {
            out.push(self.arg(code, a)?);
        }
        Ok(out)
    }

    // ---- Instructions -----------------------------------------------------------

    /// The instructions of contracts. They are rare: apart, they don't slow
    /// the others down.
    #[cold]
    #[inline(never)]
    fn contract(&self, op: &Op) -> Result<Value, Stop> {
        match op {
            Op::Const(Const::Place(at)) => Ok(Value::str(self.line_of(*at))),
            Op::Violated(blame, text) => match &self.frame().regs[text.index()] {
                Value::Str(s) => panic(self.violation(*blame, s)),
                _ => internal("a report that isn't text"),
            },
            _ => Ok(Value::Bool(self.contracts == Contracts::All)),
        }
    }

    /// The file and the line of `at`.
    pub fn line_of(&self, at: Span) -> String {
        let at = resolve::generated::origin(self.db, at);
        let place = self.sources.map(|s| {
            let file = s.file(at.file);
            format!("{}:{}", file.path, file.line_col(at.lo).line)
        });
        place.unwrap_or_else(|| "during compilation".into())
    }

    fn inst(&mut self, code: &Rc<Code>, i: &Inst) -> Result<Flow, Stop> {
        let ty = |r: ValueId| code.f.values[r].ty;
        let result = i.result.map_or(0, |r| r.index() as u32);
        let v = match &i.op {
            Op::Const(Const::Of(_)) => code.given.get(&result).cloned().unwrap_or_default(),
            Op::Const(Const::AllChecks | Const::Place(_)) | Op::Violated(..) => {
                self.contract(&i.op)?
            }
            Op::Const(Const::ShowsValues) => Value::Bool(self.has_heap()),
            Op::Const(c) => constant(c, i.result.and_then(|r| code.scalars[r.index()])),
            Op::Unary(op, a) => {
                let v = &self.frame().regs[a.index()];
                crate::builtin::num::unary(*op, v, code.scalars[a.index()])?
            }
            Op::Binary(op, a, b) => {
                let regs = &self.frame().regs;
                let s = code.scalars[a.index()];
                crate::builtin::num::binary(*op, &regs[a.index()], &regs[b.index()], s)?
            }
            Op::Convert(a) => {
                let v = &self.frame().regs[a.index()];
                let (from, to) = (code.scalars[a.index()], code.scalars[result as usize]);
                crate::builtin::num::convert(v, from, to)?
            }
            Op::Live(l) => {
                self.frame_mut().locals[l.index()] = Value::Empty;
                return Ok(Flow::Next);
            }
            Op::Dead(l) => {
                let old = std::mem::take(&mut self.frame_mut().locals[l.index()]);
                self.check_gone(&old, code.f.locals[*l].ty, code)?;
                return Ok(Flow::Next);
            }
            Op::Bind { .. } => return internal("a `bind` in owned code"),
            Op::Load(Load::Move, p) => {
                self.check_moved(p)?;
                let path = self.path(p)?;
                let v = std::mem::take(self.at_mut(&path)?);
                if v.is_empty() {
                    return internal(format!("a move out of {p:?}, which has no value"));
                }
                v
            }
            Op::Load(_, p) => {
                let v = self.look(p)?;
                if v.is_empty() {
                    return internal(format!("a copy of {p:?}, which has no value"));
                }
                let mut v = v.clone();
                self.unlend(&mut v)?;
                self.retain(&v);
                v
            }
            Op::Store(how, p, v) => {
                let new = self.take(code, *v);
                // An access to a whole place has the path to it.
                let path = self.store_path(p)?;
                let old = std::mem::replace(self.at_mut(&path)?, new);
                if *how == Store::Replace {
                    return self.destroy(old, ty(*v), To::Next);
                }
                return Ok(Flow::Next);
            }
            Op::LetGo(p) => {
                let path = self.path(p)?;
                let kept = self.at_mut(&path)?.take_kept();
                self.release_caps(&kept);
                let last = std::mem::take(&mut self.trash);
                if last.is_empty() {
                    return Ok(Flow::Next);
                }
                return self.destroy_all(last, To::Next, None);
            }
            Op::DropPlace(p) => {
                let ty = sir::verify::place_ty(self.db, &code.f, p).unwrap_or(Ty::ERROR);
                let slot = match (&p.base, p.proj.is_empty()) {
                    // What a provided value left behind is given up here.
                    (Base::Local(l), true) => &mut self.frame_mut().locals[l.index()],
                    _ => {
                        let path = self.path(p)?;
                        self.at_mut(&path)?
                    }
                };
                let old = std::mem::take(slot);
                if old.is_empty() {
                    return internal(format!("{p:?} is destroyed without a value"));
                }
                return self.destroy(old, ty, To::Next);
            }
            Op::DropValue(v) => {
                let old = self.take(code, *v);
                return self.destroy(old, ty(*v), To::Next);
            }
            Op::Tag(p) => {
                let v = self.look(p)?;
                let tag = match v {
                    Value::Enum(t, _) => *t as usize,
                    Value::Dyn(t, _) => {
                        let set = code.sets.get(&result).map_or(&[][..], |s| s);
                        member_of(self, set, *t).unwrap_or(0)
                    }
                    v => return internal(format!("the variant of {v:?}")),
                };
                Value::Int(tag as i128)
            }
            Op::Make(vs) => {
                let mut vs = self.take_all(code, vs);
                self.keep(ty(ValueId::from_usize(result as usize)), &mut vs);
                match vs.is_empty() && ty(ValueId::from_usize(result as usize)) == Ty::UNIT {
                    true => Value::Unit,
                    false => Value::Many(vs),
                }
            }
            Op::MakeVariant(n, vs) => {
                let of = ty(ValueId::from_usize(result as usize));
                let from = vs.first().map(|v| ty(*v));
                let mut vs = self.take_all(code, vs);
                if let TyKind::ErrorSet(_) = pool(self.db).kind(of) {
                    let v = vs.pop().unwrap_or_default();
                    error_as(self, from.unwrap_or(of), of, v)
                } else {
                    self.keep(of, &mut vs);
                    Value::Enum(*n, vs)
                }
            }
            Op::Repeat(a) => {
                let pool = pool(self.db);
                let len = match pool.kind(ty(ValueId::from_usize(result as usize))) {
                    TyKind::Array(_, n) => pool.length(n),
                    _ => None,
                };
                let Some(n) = len.map(|n| n as usize) else {
                    return internal("the length of an array isn't known");
                };
                let v = self.take(code, *a);
                let bare = matches!(&v, Value::Enum(_, vs) if vs.is_empty());
                if !bare && self.info(ty(*a)).works {
                    return Err(Stop::Fault(Fault::Unsupported(
                        "repeating a value whose copies run code".into(),
                        Some(i.span),
                    )));
                }
                self.make_room(n.checked_mul(size_of::<Value>()))?;
                Value::Many(vec![v; n])
            }
            Op::Concat(vs) => {
                let mut out: Option<Rc<String>> = None;
                for v in vs {
                    let Value::Str(s) = self.take(code, *v) else {
                        return internal("a part of a text isn't text");
                    };
                    match &mut out {
                        None => out = Some(s),
                        Some(o) => Rc::make_mut(o).push_str(&s),
                    }
                }
                self.count_memory(out.as_ref().map_or(0, |s| s.len()));
                Value::Str(out.unwrap_or_default())
            }
            Op::Widen(a) => {
                let from = ty(*a);
                let v = self.take(code, *a);
                let to = ty(ValueId::from_usize(result as usize));
                error_as(self, from, to, v)
            }
            Op::MakeDyn(a) => {
                let from = ty(*a);
                let v = self.take(code, *a);
                let to = ty(ValueId::from_usize(result as usize));
                error_as(self, from, to, v)
            }
            Op::Comptime(n) => self.comptime(&code.closures[*n as usize])?,
            Op::MakeClosure(n, args) => {
                let captures = self.args(code, args)?;
                let caps = self.kept_by(&code.closures[*n as usize]);
                self.steps += self.heap.retain_caps(&caps);
                Value::Closure(Box::new(Closure {
                    code: code.closures[*n as usize].clone(),
                    captures,
                    caps,
                }))
            }
            Op::Call(callee, args) => {
                return self.start_call(code, callee, args, result, To::Reg(result), i);
            }
            Op::Project { callee, args, .. } => {
                return self.start_call(code, callee, args, result, To::Reg(result), i);
            }
            Op::CleansUp(begins) => {
                let n = &mut self.frame_mut().cleans;
                *n = if *begins { *n + 1 } else { *n - 1 };
                return Ok(Flow::Next);
            }
            Op::BeginScope => self.begin_scope(),
            Op::Spawn {
                scope,
                how,
                body,
                args,
            } => self.spawn(
                code,
                (
                    *scope,
                    *how == sir::TaskKind::Joined || *how == sir::TaskKind::Inside,
                    *body,
                ),
                args,
            )?,
            Op::EndScope { scope, cancel } => {
                let want = ty(ValueId::from_usize(result as usize));
                match self.end_scope(*scope, *cancel, want)? {
                    Ended::With(v) => v,
                    Ended::Stopped => return internal("an end of a scope without a guard"),
                    Ended::Switched => return Ok(Flow::Switched),
                }
            }
            Op::Guarded(op) => match &**op {
                Op::Call(callee, args) => {
                    return self.start_call(code, callee, args, result, To::Guard(result), i);
                }
                Op::EndScope { scope, cancel } => {
                    let want = self.inside(ty(ValueId::from_usize(result as usize)));
                    match self.end_scope(*scope, *cancel, want)? {
                        Ended::With(v) => Value::option(Some(v)),
                        Ended::Stopped => Value::option(None),
                        Ended::Switched => return Ok(Flow::Switched),
                    }
                }
                _ => return internal("a guard around another instruction"),
            },
            Op::BeginAccess { place, .. } => Value::Ref(Rc::new(self.path(place)?)),
            Op::Provide { cap, place } => self.provide(code, cap, place)?,
            Op::EndAccess(a) => {
                let old = std::mem::take(&mut self.frame_mut().regs[a.index()]);
                return self.end_access(old);
            }
        };
        self.set(result, v);
        Ok(Flow::Next)
    }

    /// Where a store writes: the last part may have no value yet.
    fn store_path(&self, p: &Place) -> Result<Path, Stop> {
        self.path(p)
    }

    /// Adds the capabilities that a new value of type `ty` keeps.
    fn keep(&mut self, ty: Ty, vs: &mut Vec<Value>) {
        let kept = self.info(ty).kept.clone();
        if kept.is_empty() {
            return;
        }
        let mut caps = None;
        for cap in kept.iter() {
            caps = Cap::before(cap.clone(), find_cap(&self.frame().caps, cap), caps);
        }
        self.steps += self.heap.retain_caps(&caps);
        vs.push(Value::Caps(caps));
    }

    fn provide(&mut self, code: &Code, cap: &ItemRef, place: &Place) -> Result<Value, Stop> {
        let ty = sir::verify::place_ty(self.db, &code.f, place).unwrap_or(Ty::ERROR);
        let mut path = self.base(&place.base)?;
        for step in &place.proj {
            self.settle(&mut path)?;
            self.step(&mut path, step)?;
        }
        while let Value::Ref(p) | Value::Lent(p, _) = self.at(&path)? {
            path = (**p).clone();
        }
        let frees = self.info(ty).frees;
        // Whether the value is of a variable that this function ends.
        let own = match place.base {
            Base::Local(l) if place.proj.is_empty() && l.index() >= code.f.captures as usize => {
                let how = code.f.locals[l].param;
                matches!(how, None | Some(types::Convention::Own))
            }
            _ => false,
        };
        let borrowed = frees && !own;
        let (cell, release) = match self.at(&path)? {
            _ if borrowed => {
                let id = self.heap.add(Value::Ref(Rc::new(path)), ty);
                (id, Some(id))
            }
            Value::Shared(id) => (*id, None),
            _ if frees => {
                let v = std::mem::take(self.at_mut(&path)?);
                let id = self.heap.add(v, ty);
                *self.at_mut(&path)? = Value::Shared(id);
                (id, None)
            }
            v => {
                let v = v.clone();
                let id = self.heap.add(v, ty);
                (id, Some(id))
            }
        };
        let old = self.frame().caps.clone();
        self.frame_mut().caps = Cap::before(cap.clone(), Some((ty, cell)), old.clone());
        Ok(Value::Provided(old, release, borrowed))
    }

    /// Nothing may keep the value of a variable as an implementation when it
    /// is moved. It is in the variable again afterwards.
    fn check_moved(&mut self, p: &Place) -> Result<(), Stop> {
        if let Base::Local(l) = p.base
            && let Some(Value::Shared(id)) = self.frame().locals.get(l.index())
        {
            let id = *id;
            if self.heap.get(id).is_some_and(|c| c.strong > 1) {
                return Err(Stop::Panic(MOVED.into()));
            }
            if let Some((v, _)) = self.heap.release(id) {
                self.frame_mut().locals[l.index()] = v;
            }
        }
        Ok(())
    }

    fn end_access(&mut self, access: Value) -> Result<Flow, Stop> {
        match access {
            Value::Lent(_, frame) => {
                // The `subscript` goes on after its `yield`.
                let caller = self.cur;
                let f = &mut self.frames[frame as usize];
                f.parent = Some(caller);
                f.to = To::Next;
                self.cur = frame;
                Ok(Flow::Switched)
            }
            Value::Provided(old, release, borrowed) => {
                self.frame_mut().caps = old;
                if let (Some(id), true) = (release, borrowed) {
                    if self.heap.get(id).is_some_and(|c| c.strong > 1) {
                        // The cell stays: whoever keeps it last would
                        // destroy a value that belongs to someone else.
                        self.heap.left_behind += 1;
                        // Cleaning up would destroy a value that another
                        // task may be using.
                        if self.tasks.has_others() {
                            return Err(Stop::AtOnce(self.new_panic(BORROWED.into())));
                        }
                        return Err(Stop::Panic(BORROWED.into()));
                    }
                    self.heap.release(id);
                    return Ok(Flow::Next);
                }
                match release.and_then(|id| self.heap.release(id)) {
                    Some((v, ty)) => self.destroy(v, ty, To::Next),
                    None => Ok(Flow::Next),
                }
            }
            _ => Ok(Flow::Next),
        }
    }

    // ---- Calls --------------------------------------------------------------------

    fn start_call(
        &mut self,
        code: &Rc<Code>,
        callee: &Callee,
        args: &[Arg],
        result: u32,
        to: To,
        i: &Inst,
    ) -> Result<Flow, Stop> {
        let caps = self.frame().caps.clone();
        let target = match callee {
            Callee::Fn {
                func,
                self_ty,
                targs,
            } => match code.target_of(result).get() {
                Some(t) => t.clone(),
                None => {
                    let t = self.target(func, *self_ty, targs)?;
                    _ = code.target_of(result).set(t.clone());
                    t
                }
            },
            Callee::Cap { cap, name } => {
                let given = find_cap(&caps, cap)
                    .map(|(ty, cell)| (ty, Value::Ref(Rc::new(Root::Cell(cell).into()))));
                let Some((ty, by)) = given.or_else(|| self.system(cap)) else {
                    return Err(Stop::Fault(Fault::Unsupported(
                        format!("the system's `{}`", cap.name),
                        Some(i.span),
                    )));
                };
                let mut all = vec![by];
                all.extend(self.args(code, args)?);
                let func = FnRef::TraitMethod {
                    trait_: cap.clone(),
                    name: name.clone(),
                };
                let t = self.target(&func, Some(ty), &[])?;
                return self.run_target(t, all, caps, to, code, args);
            }
            Callee::Value(v) => {
                let path = Root::Reg(self.cur, v.index() as u32).into();
                return self.call_closure(code, path, args, to);
            }
            Callee::Place(p) => {
                let path = self.path(p)?;
                return self.call_closure(code, path, args, to);
            }
        };
        let all = self.args(code, args)?;
        self.run_target(target, all, caps, to, code, args)
    }

    /// A function of `std/runtime`.
    pub fn runtime(&mut self, name: &str, targs: &[Ty]) -> Result<Target, Stop> {
        let module = self
            .db
            .get::<resolve::Modules>(&resolve::Pkg::Std)
            .find("runtime");
        let item = module.and_then(|m| types::lower::item_in(self.db, resolve::Pkg::Std, m, name));
        match item {
            Some((item, _)) => self.target(&FnRef::Item(item), None, targs),
            None => Err(Stop::Fault(Fault::Internal(format!(
                "`std/runtime` has no `{name}`"
            )))),
        }
    }

    /// What the function `name` of `cap` runs when no `using` gives another
    /// implementation; `None` if the system has none here.
    pub fn system_target(&mut self, cap: &ItemRef, name: &Rc<str>) -> Result<Option<Target>, Stop> {
        let Some((ty, _)) = self.system(cap) else {
            return Ok(None);
        };
        let func = FnRef::TraitMethod {
            trait_: cap.clone(),
            name: name.clone(),
        };
        self.target(&func, Some(ty), &[]).map(Some)
    }

    /// The implementation of `cap` that `main` starts with: `SystemStdio`,
    /// a struct without fields next to `Stdio`.
    fn system(&self, cap: &ItemRef) -> Option<(Ty, Value)> {
        if !matches!(&*cap.name, "Clock" | "Stdio") && !self.real {
            return None;
        }
        let name = format!("System{}", cap.name);
        let (item, _) = types::lower::item_in(self.db, cap.pkg, cap.module, &name)?;
        let ty = pool(self.db).intern(TyKind::Adt(item, [].into()));
        Some((ty, Value::Many(Vec::new())))
    }

    fn call_closure(
        &mut self,
        code: &Rc<Code>,
        path: Path,
        args: &[Arg],
        to: To,
    ) -> Result<Flow, Stop> {
        let args = self.args(code, args)?;
        self.enter_closure(path, args, to)
    }

    /// Runs the closure at `path`. It keeps the values it captured: the body
    /// borrows them.
    pub fn enter_closure(
        &mut self,
        mut path: Path,
        args: Vec<Value>,
        to: To,
    ) -> Result<Flow, Stop> {
        self.settle(&mut path)?;
        let Value::Closure(c) = self.at(&path)? else {
            return internal(format!("a call of {:?}", self.at(&path)?));
        };
        let (body, caps) = (c.code.clone(), c.caps.clone());
        let mut all = Vec::with_capacity(body.f.locals.len());
        for (n, v) in c.captures.iter().enumerate() {
            all.push(match v {
                Value::Ref(_) => v.clone(),
                _ => {
                    let mut p = path.clone();
                    p.steps.push(n as u32);
                    Value::Ref(Rc::new(p))
                }
            });
        }
        all.extend(args);
        self.enter(body, all, caps, to)
    }

    fn run_target(
        &mut self,
        target: Target,
        mut args: Vec<Value>,
        caps: Caps,
        to: To,
        code: &Rc<Code>,
        given: &[Arg],
    ) -> Result<Flow, Stop> {
        match target {
            Target::Code(c) => self.enter(c, args, caps, to),
            Target::Join => {
                match self.join(&args[0]) {
                    Ok((v, ty)) => self.give(to, v, Some(ty)),
                    Err(e) => {
                        self.give_back(args, given);
                        return Err(e);
                    }
                }
                Ok(Flow::Next)
            }
            Target::Native(n) => {
                let out = (n.run)(self, &n, &mut args);
                if let Err(Stop::Wait(_)) = out {
                    self.give_back(args, given);
                    return out.map(|_| Flow::Next);
                }
                // A value given away belongs to the function: what it didn't
                // use is destroyed.
                let skip = args.len() - given.len();
                for (v, a) in args.into_iter().skip(skip).zip(given) {
                    if let Arg::Own(r) = a
                        && !v.is_empty()
                        && !v.is_scalar()
                    {
                        self.trash.push((v, code.f.values[*r].ty));
                    }
                }
                let trash = std::mem::take(&mut self.trash);
                match out {
                    Ok(v) => {
                        self.count_memory(v.new_bytes());
                        let v = self.self_as_dyn(to, v, n.self_ty);
                        self.give(to, v, None);
                        if trash.is_empty() {
                            return Ok(Flow::Next);
                        }
                        self.destroy_all(trash, To::Next, None)
                    }
                    Err(Stop::Panic(message)) if !trash.is_empty() => {
                        let panic = self.new_panic(message);
                        self.destroy_all(trash, To::Next, Some(panic))
                    }
                    Err(Stop::Raised(p)) if !trash.is_empty() => {
                        self.destroy_all(trash, To::Next, Some(p))
                    }
                    Err(e) => Err(e),
                }
            }
            Target::Dynamic {
                trait_,
                name,
                targs,
            } => {
                // The value behind the `dyn` takes its place.
                let func = FnRef::TraitMethod { trait_, name };
                let Some(this) = args.first_mut() else {
                    return internal("a `dyn` call without a value");
                };
                if let Value::Dyn(ty, inside) = this {
                    // Given away, to an `own self`.
                    let ty = *ty;
                    *this = std::mem::take(&mut **inside);
                    let t = self.target(&func, Some(ty), &targs)?;
                    return self.run_target(t, args, caps, to, code, given);
                }
                let mut path = (*self.path_of(&args[0])?).clone();
                self.settle(&mut path)?;
                let Value::Dyn(ty, _) = self.at(&path)? else {
                    return internal(format!("a `dyn` call on {:?}", self.at(&path)?));
                };
                let ty = *ty;
                path.steps.push(0);
                self.settle(&mut path)?;
                args[0] = Value::Ref(Rc::new(path));
                let t = self.target(&func, Some(ty), &targs)?;
                self.run_target(t, args, caps, to, code, given)
            }
            Target::Isolate => {
                let to = match to {
                    To::Reg(r) => To::Catch(r),
                    To::Guard(r) => To::CatchGuard(r),
                    _ => return internal("`isolate` without a result"),
                };
                let path = match &args[0] {
                    Value::Ref(p) => (**p).clone(),
                    _ => return internal("`isolate` borrows its function"),
                };
                self.enter_closure(path, Vec::new(), to)
            }
        }
    }

    // ---- Ends of blocks -------------------------------------------------------------

    fn jump(&mut self, code: &Code, block: BlockId, args: &[ValueId]) {
        if !args.is_empty() {
            let vs = self.take_all(code, args);
            for (p, v) in code.f.blocks[block].params.iter().zip(vs) {
                self.set(p.index() as u32, v);
            }
        }
        let f = self.frame_mut();
        f.block = block;
        f.at = 0;
    }

    fn term(&mut self, code: &Code, t: &Term) -> Result<Flow, Stop> {
        match t {
            Term::Goto(t) => self.jump(code, t.block, &t.args),
            Term::Branch(v, a, b) => {
                let Value::Bool(v) = self.frame().regs[v.index()] else {
                    return internal("a branch on something else than a `Bool`");
                };
                let t = if v { a } else { b };
                self.jump(code, t.block, &t.args);
            }
            Term::Switch {
                value,
                cases,
                default,
            } => {
                let Value::Int(v) = self.frame().regs[value.index()] else {
                    return internal("a switch on something else than a number");
                };
                let t = cases.iter().find(|c| c.0 == v).map_or(default, |c| &c.1);
                self.jump(code, t.block, &t.args);
            }
            Term::SwitchVariant {
                value,
                cases,
                default,
            } => {
                let v = self.take(code, *value);
                let set = code.sets.get(&(value.index() as u32));
                let of = code.f.values[*value].ty;
                let is_dyn = |t| matches!(pool(self.db).kind(t), TyKind::Dyn(_));
                let tag = match (&v, set) {
                    (_, Some(set)) if is_dyn(of) => member_of(self, set, of),
                    (Value::Dyn(t, _), Some(set)) => member_of(self, set, *t),
                    // The set became a single type.
                    (_, Some(set)) => member_of(self, set, of),
                    (Value::Enum(t, _), None) => Some(*t as usize),
                    _ => None,
                };
                let Some(tag) = tag else {
                    return internal(format!("the variant of {v:?}"));
                };
                let Some((_, b)) = cases.iter().find(|c| c.0 as usize == tag) else {
                    let Some(b) = default else {
                        return internal("a variant without a case");
                    };
                    if let Some(p) = code.f.blocks[*b].params.first() {
                        let v = error_as(self, of, code.f.values[*p].ty, v);
                        self.set(p.index() as u32, v);
                    }
                    self.jump(code, *b, &[]);
                    return Ok(Flow::Next);
                };
                let params = &code.f.blocks[*b].params;
                let fields = match (v, set) {
                    (v, Some(set)) => {
                        let kind = pool(self.db).kind(set[tag]);
                        let whole = matches!(kind, TyKind::Dyn(_) | TyKind::ErrorSet(_));
                        vec![match v {
                            Value::Dyn(t, v) if !whole || is_dyn(t) => *v,
                            v => v,
                        }]
                    }
                    (Value::Enum(_, mut vs), None) => {
                        // The capabilities it kept end with the value.
                        if vs.len() > params.len()
                            && let Some(Value::Caps(c)) = vs.pop()
                        {
                            self.release_caps(&c);
                        }
                        vs
                    }
                    _ => Vec::new(),
                };
                for (p, v) in params.iter().zip(fields) {
                    self.set(p.index() as u32, v);
                }
                self.jump(code, *b, &[]);
                if !self.trash.is_empty() {
                    let trash = std::mem::take(&mut self.trash);
                    return self.destroy_all(trash, To::Same, None);
                }
            }
            Term::Return(v) => {
                let trash = self.end_holds();
                if !trash.is_empty() {
                    return self.destroy_all(trash, To::Same, None);
                }
                let v = self.take(code, *v);
                return self.finish(v);
            }
            Term::Yield { place, next, .. } => {
                let path = Rc::new(self.path(place)?);
                let id = self.cur;
                let f = self.frame_mut();
                f.block = *next;
                f.at = 0;
                let (Some(caller), To::Reg(r)) = (f.parent, f.to) else {
                    return internal("a `yield` without a caller");
                };
                self.cur = caller;
                self.set(r, Value::Lent(path, id));
                self.frame_mut().at += 1;
                return Ok(Flow::Switched);
            }
            Term::Resume => {
                let Some(p) = self.frame_mut().panic.take() else {
                    return internal("`resume` without a panic");
                };
                self.pop_panicking(p)?;
                return Ok(Flow::Switched);
            }
            Term::Unreachable => return internal("code that is never reached was reached"),
        }
        Ok(Flow::Next)
    }

    /// Ends the current frame with its result.
    pub fn finish(&mut self, v: Value) -> Result<Flow, Stop> {
        let f = self.pop();
        if let Some(code) = &f.code {
            for (l, v) in f.locals.iter().enumerate() {
                if !matches!(v, Value::Empty | Value::Ref(_)) && !v.is_scalar() {
                    let ty = code.f.locals.iter().nth(l).map_or(Ty::ERROR, |l| l.ty);
                    self.check_gone(v, ty, code)?;
                }
            }
        }
        match f.to {
            To::Top => {
                if self.tasks.is_main() {
                    self.ended = Some(Ending::Value(v));
                } else {
                    self.task_ended(Ok(v))?;
                }
                return Ok(Flow::Switched);
            }
            To::Reg(_) | To::Guard(_) => {
                let ty = f.code.as_ref().map(|c| c.f.result);
                self.give(f.to, v, ty);
            }
            To::Catch(r) | To::CatchGuard(r) => {
                // An error of the function that `isolate` runs goes on.
                let code = f.code.as_ref();
                let fails = code.is_some_and(|c| c.f.fails != Ty::NEVER);
                let v = match v {
                    Value::Enum(1, _) if fails => v,
                    Value::Enum(0, vs) if fails => Value::result(Ok(Value::result(Ok(vs
                        .into_iter()
                        .next()
                        .unwrap_or_default())))),
                    v => {
                        let gives = code.map(|c| c.f.result);
                        self.isolated(f.to, gives, Value::result(Ok(v)))
                    }
                };
                self.put(f.to, r, v);
            }
            To::Next => {}
            To::Same => return Ok(Flow::Switched),
        }
        self.frame_mut().at += 1;
        Ok(Flow::Switched)
    }

    /// The type inside the `Option` that a guarded instruction gives.
    fn inside(&self, ty: Ty) -> Ty {
        match pool(self.db).kind(ty) {
            TyKind::Adt(_, args) if args.len() == 1 => args[0],
            _ => Ty::ERROR,
        }
    }

    /// Gives the result of a call where `to` says. `ty` is the type that the
    /// function returns, when its value may have another form.
    fn give(&mut self, to: To, v: Value, ty: Option<Ty>) {
        let (To::Reg(r) | To::Guard(r)) = to else {
            return;
        };
        let v = match ty {
            Some(ty) => {
                let want = self.reg_ty(r);
                let guarded = matches!(to, To::Guard(_));
                let want = if guarded { self.inside(want) } else { want };
                self.fitted(v, ty, want)
            }
            None => v,
        };
        self.put(to, r, v);
    }

    /// Puts `v` in the value `r`, inside a `some` for a guarded instruction.
    pub fn put(&mut self, to: To, r: u32, v: Value) {
        let guarded = matches!(to, To::Guard(_) | To::CatchGuard(_));
        self.set(r, if guarded { Value::option(Some(v)) } else { v });
    }

    /// A call that waits runs again: it gets what it was given.
    fn give_back(&mut self, args: Vec<Value>, given: &[Arg]) {
        let skip = args.len() - given.len();
        for (v, a) in args.into_iter().skip(skip).zip(given) {
            if let Arg::Own(r) = a {
                self.set(r.index() as u32, v);
            }
        }
    }

    /// The outcome of `isolate`, for the value `r`: inside an `ok` when the
    /// function it runs could have failed. `gives` is what the function
    /// returns, which may be a `Result` of its own.
    pub fn isolated(&self, to: To, gives: Option<Ty>, v: Value) -> Value {
        let ty = match to {
            To::CatchGuard(r) => self.inside(self.reg_ty(r)),
            To::Catch(r) => self.reg_ty(r),
            _ => return v,
        };
        let inner = |t: Ty| match pool(self.db).kind(t) {
            TyKind::Adt(_, args) => args.first().copied(),
            _ => None,
        };
        if gives.is_some() && inner(ty) == gives {
            return v;
        }
        let nested = inner(ty).is_some_and(|t| Some(ty) == self.result_never(t));
        let nested = nested
            || inner(ty).is_some_and(|t| match pool(self.db).kind(t) {
                TyKind::Adt(i, a) => {
                    &*i.name == "Result"
                        && matches!(pool(self.db).kind(a[1]), TyKind::Adt(e, _) if &*e.name == "TaskPanicked")
                }
                _ => false,
            });
        if nested { Value::result(Ok(v)) } else { v }
    }

    fn reg_ty(&self, r: u32) -> Ty {
        let code = self.frame().code.as_ref();
        code.map_or(Ty::ERROR, |c| {
            c.f.values[ValueId::from_usize(r as usize)].ty
        })
    }

    fn result_never(&self, t: Ty) -> Option<Ty> {
        types::shape::prelude_ty(self.db, "Result", &[t, Ty::NEVER])
    }

    /// Generic code for `fn() -> T fails E` has a `Result<T, E>` also where
    /// `E` is `Never`, and other code has a `T`. The result `v` of type `ty`
    /// as the type `want` has it.
    fn fitted(&self, v: Value, ty: Ty, want: Ty) -> Value {
        if want == ty {
            return v;
        }
        if self.result_never(ty) == Some(want) {
            return Value::result(Ok(v));
        }
        if self.result_never(want) == Some(ty)
            && let Value::Enum(0, vs) = v
        {
            return vs.into_iter().next().unwrap_or_default();
        }
        self.made_dyn(v, ty, want)
    }

    /// A method called through `dyn Trait` gives its `Self` as the type of
    /// the value behind it, and the caller has a `dyn Trait`. The result `v`
    /// of type `ty` as the type `want` has it.
    fn made_dyn(&self, v: Value, ty: Ty, want: Ty) -> Value {
        let pool = pool(self.db);
        match (pool.kind(ty), pool.kind(want), v) {
            (TyKind::Dyn(_), _, v) => v,
            (_, TyKind::Dyn(_), v) => as_error(ty, v),
            // An `Option` or a `Result`: only the value inside is `Self`.
            (TyKind::Adt(a, have), TyKind::Adt(b, want), Value::Enum(n, vs))
                if a == b
                    && a.pkg == resolve::Pkg::Std
                    && matches!(&*a.name, "Option" | "Result") =>
            {
                let at = if &*a.name == "Option" { 0 } else { n as usize };
                let fit = |v| self.made_dyn(v, have[at], want[at]);
                Value::Enum(n, vs.into_iter().map(fit).collect())
            }
            (_, _, v) => v,
        }
    }

    /// Like [`made_dyn`](Self::made_dyn) for a built-in method of the type
    /// `this`, such as the `copy` of `Str`: a `dyn` that isn't one yet can
    /// only be its `Self`.
    fn self_as_dyn(&self, to: To, v: Value, this: Ty) -> Value {
        let To::Reg(r) = to else { return v };
        let is_dyn = |t| matches!(pool(self.db).kind(t), TyKind::Dyn(_));
        match this != Ty::ERROR && is_dyn(self.reg_ty(r)) && !is_dyn(this) {
            true => as_error(this, v),
            false => v,
        }
    }

    /// Reports a value that should have been destroyed.
    fn check_gone(&mut self, v: &Value, ty: Ty, code: &Code) -> Result<(), Stop> {
        if v.is_empty() || v.is_scalar() || matches!(v, Value::Ref(_)) || !self.info(ty).works {
            return Ok(());
        }
        if self.left(v, ty) {
            return internal(format!(
                "a value of type `{}` in `{}` wasn't destroyed: {v:?}",
                types::display(self.db, ty),
                code.name
            ));
        }
        Ok(())
    }

    /// Whether `v` still has something to destroy.
    fn left(&mut self, v: &Value, ty: Ty) -> bool {
        match v {
            Value::Empty | Value::Ref(_) => false,
            // The types inside a type that isn't deep say more.
            Value::Many(vs) | Value::Enum(_, vs) => {
                let own = self.info(ty).drop.is_some();
                let parts = self.part_tys(v, ty);
                own && !vs.is_empty() && vs.iter().any(|v| !v.is_empty())
                    || vs.iter().zip(parts).any(|(v, t)| self.left(v, t))
            }
            Value::Box(v) => {
                let inside = self.part_tys(&Value::Box(Box::default()), ty);
                inside.first().is_some_and(|t| self.left(v, *t))
            }
            Value::Handle(_) | Value::Weak(_) | Value::Shared(_) => true,
            Value::Closure(_) => true,
            // What `Arg::ReadAs` lends stays with its owner.
            Value::Dyn(_, v) if matches!(**v, Value::Ref(_)) => false,
            // An arm has taken parts of the error out of its set.
            Value::Dyn(t, v) if v.has_gap() => self.left(v, *t),
            Value::Dyn(..) => true,
            _ => false,
        }
    }
}

impl Frame {
    pub fn empty() -> Frame {
        Frame {
            code: None,
            block: BlockId::from_usize(0),
            at: 0,
            locals: Vec::new(),
            regs: Vec::new(),
            caps: None,
            parent: None,
            to: To::Top,
            panic: None,
            work: Vec::new(),
            cleans: 0,
            holds: 0,
        }
    }
}

/// `std/runtime/context.tsr` has the same texts.
const BORROWED: &str =
    "a borrowed value is still kept as the implementation of a capability after its `using` block";
const MOVED: &str =
    "a value is moved while something keeps it as the implementation of a capability";

impl Machine<'_> {
    /// The implementations that a new closure or task with the code `code`
    /// keeps: the current ones of the capabilities that it requires.
    pub fn kept_by(&self, code: &Code) -> Caps {
        let now = &self.frame().caps;
        let mut kept = None;
        for cap in code.f.caps.iter().rev() {
            if let Some(by) = find_cap(now, cap) {
                kept = Cap::before(cap.clone(), Some(by), kept);
            }
        }
        kept
    }
}

/// The implementation of `cap` in `caps`; `None` for the system's.
pub fn find_cap(caps: &Caps, cap: &ItemRef) -> Option<(Ty, CellId)> {
    let nearest = &caps.as_ref()?.nearest;
    nearest.iter().find(|(c, _)| c == cap)?.1
}

fn constant(c: &Const, s: Option<Scalar>) -> Value {
    match c {
        Const::Unit => Value::Unit,
        Const::Bool(b) => Value::Bool(*b),
        Const::Int(i) => match s {
            // A literal without a point where a float is expected.
            Some(s) if s.is_float() => Value::Float(*i as f64),
            _ => Value::Int(*i),
        },
        Const::BigInt(i) => Value::Int(*i as i128),
        Const::Float(bits) => {
            let x = f64::from_bits(*bits);
            Value::Float(s.map_or(x, |s| crate::builtin::num::round_to(x, s)))
        }
        Const::Char(c) => Value::Int(*c as i128),
        Const::Str(s) => Value::str(&**s),
        Const::Bytes(b) => Value::Bytes(b.to_vec().into()),
        Const::Duration(n) => Value::Int(*n as i128),
        // Its value was put in with the types.
        Const::Of(_) | Const::AllChecks | Const::ShowsValues | Const::Place(_) => Value::default(),
    }
}

/// The interpreter keeps values, and no bytes that could be seen in another
/// way.
fn shared_place() -> Stop {
    let what = "a field that shares its place with others, outside a compiled program";
    Stop::Fault(Fault::Unsupported(what.into(), None))
}
