//! Whole-program collection: the functions that a program can run, once for
//! each list of types they are used with (`docs/internals/specs/lir.md`, from
//! SIR to LIR).
//!
//! The interpreter says which body a call runs, so compiled and interpreted
//! programs can't disagree about it.

mod bare;

use base::define_idx;
use base::hash::{FastMap, FastSet};
use base::idx::{Idx, IndexVec};
use comptime::Machine;
use comptime::builtin::Native;
use comptime::instance::Target;
use comptime::run::{Code, Fault, Stop};
use comptime::value::Value;
use db::Db;
use resolve::{PackageManifest, Pkg};
use sir::{Arg, BlockId, Callee, FnRef, Op, Store, ValueId};
use std::collections::hash_map::Entry;
use std::rc::Rc;
use types::interop::CFn;
use types::shape::{prelude_ty, variants};
use types::{Convention, ItemRef, Scalar, Ty, TyKind, display, pool};

/// Types of the standard library that the compiler implements and that
/// compiled programs don't have yet.
pub const OPAQUE: &[&str] = &["Code", "Type"];

/// The functions of `std/runtime` that the lowering can call. Those that it
/// doesn't call are left out of the program.
const HELPERS: &[&str] = &[
    "destroy_from",
    "push_step",
    "allocate",
    "arguments",
    "at_limit",
    "begin_cleanup",
    "bad_float",
    "bad_index",
    "broken_contract",
    "c_stack",
    "c_text",
    "check_moved",
    "clause_panicked",
    "cut",
    "end_borrowed",
    "end_cleanup",
    "end_process",
    "end_scope",
    "end_test",
    "feed_number",
    "feed_word",
    "find_provided",
    "fix_time",
    "float_rest",
    "float_to_wide",
    "format_float",
    "format_int",
    "format_other",
    "format_wide",
    "free",
    "free_link",
    "free_provided",
    "go_on",
    "grow_float",
    "keep_handle",
    "keep_link",
    "keep_provided",
    "keep_text",
    "keep_weak",
    "leave_provided",
    "let_go",
    "narrow_wide",
    "new_provided",
    "open_scope",
    "own_bytes",
    "panic_int",
    "panic_uint",
    "quote_char",
    "read_float",
    "round_down",
    "round_near",
    "round_up",
    "scale_float",
    "scale_int",
    "scale_wide",
    "show_bool",
    "shrink_float",
    "show_char",
    "show_duration",
    "show_float",
    "show_int",
    "show_uint",
    "show_wide",
    "start_panic",
    "start_program",
    "start_task",
    "start_test",
    "stopped_here",
    "wait_for_c",
    "wide_add",
    "wide_difference",
    "wide_div",
    "wide_flip",
    "wide_less",
    "wide_mul",
    "wide_next",
    "wide_product",
    "wide_rem",
    "wide_same",
    "wide_shl",
    "wide_shr",
    "wide_sub",
    "wide_sum",
    "wide_to_float",
];

/// A call of a capability that no system provides. `link` refuses programs
/// that could reach it without a `using`.
pub const NO_SYSTEM: &str = "no system";

/// How the names of the functions for `--sys-check` begin.
pub const CHECKED: &str = "std/runtime.checked_";

/// The function of `std/runtime` that takes the place of `func` with
/// `--sys-check`.
fn checked_name(db: &Db, func: &FnRef) -> Option<&'static str> {
    let FnRef::Item(i) = func else { return None };
    let is_sys = types::system::is_sys(db, i.pkg, i.module);
    Some(match (&*i.name, is_sys) {
        ("mark_free", true) => "checked_mark_free",
        ("mark_used", true) => "checked_mark_used",
        ("lend_at", true) => "checked_lend_at",
        ("with_ptr", true) => "checked_with_ptr",
        ("allocate" | "free" | "move_pages", false) if in_runtime(db, i) => match &*i.name {
            "allocate" => "checked_allocate",
            "move_pages" => "checked_move_pages",
            _ => "checked_free",
        },
        _ => return None,
    })
}

fn in_runtime(db: &Db, i: &ItemRef) -> bool {
    let runtime = || db.get::<resolve::Modules>(&Pkg::Std).find("runtime");
    i.pkg == Pkg::Std && runtime() == Some(i.module)
}

/// The function of `std/runtime` that destroys a type of the standard
/// library, with the same type arguments.
fn end_of(name: &str) -> Option<&'static str> {
    Some(match name {
        "SinglePtr" => "end_box",
        "SharedPtr" | "SyncSharedPtr" => "end_handle",
        "WeakPtr" => "end_weak",
        "CheckedPtr" => "end_cell",
        "List" => "end_list",
        "OwnItems" => "end_taken",
        _ => return None,
    })
}

/// The one that adds the steps for a value of such a type to a list, when the
/// type is [deep](Program::deep).
fn spread_of(name: &str) -> Option<&'static str> {
    Some(match name {
        "SinglePtr" => "spread_box",
        "SharedPtr" | "SyncSharedPtr" => "spread_handle",
        "CheckedPtr" => "spread_cell",
        "List" => "spread_list",
        "OwnItems" => "spread_taken",
        _ => return None,
    })
}

define_idx!(
    /// A function of the program, with concrete types.
    pub struct FuncId;
);

/// What a call calls.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Called {
    Func(FuncId),
    /// A function that has no body in the standard library.
    Builtin(Builtin),
    /// The function of a C library with this number in [`Program::c_fns`].
    C(u32),
    /// The method with this number in the table of a `dyn` value.
    Dynamic(u32),
    /// The function value that the call names.
    Value,
    /// Starts a task: its body, and `run_task` of the runtime for its types.
    Spawn {
        body: FuncId,
        run: FuncId,
    },
    /// A method of the current implementation of a capability that the program
    /// provides.
    Current {
        /// The number of the capability in [`Program::provided`].
        cap: u32,
        /// The number of the method in the tables.
        method: u32,
        /// What the implementation of the system calls.
        system: Box<Called>,
    },
    /// Something compiled code can't call yet, and what it is.
    Unsupported(Rc<str>),
}

/// A built-in function for concrete types.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Builtin {
    /// `panic`, `Int.wrapping_add`, or `Show.show` for what follows from the
    /// type.
    pub name: Rc<str>,
    pub self_ty: Ty,
    pub targs: Vec<Ty>,
}

/// What happens when a value of a type is destroyed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Drop {
    Nothing,
    /// A function of `std/runtime`, which gets the value.
    Runtime(FuncId),
    /// For a deep type: the same, and the function that gets the value and a
    /// list of steps when little of the stack is left.
    Deep(FuncId, FuncId),
    /// The `drop` of the type, if it has one, and then its parts.
    Parts(Option<FuncId>),
    /// A `dyn` value: what its table says, and then its memory.
    Dynamic,
    /// A function value: what its captures say.
    Closure,
    Unsupported(Rc<str>),
}

/// A method that is called on `dyn` values.
type Method = (ItemRef, Rc<str>, Rc<[Ty]>);

/// The types that these methods were first called on, for their results.
type On = Ty;

#[derive(Debug)]
pub struct Func {
    pub code: Rc<Code>,
    /// Its `self` is passed by its address, whatever its type is: the
    /// function is in the table of a `dyn` value.
    pub in_table: bool,
    /// For a closure: how many of the parameters it captured.
    pub captured: Option<u32>,
    /// It is the body of a task, which starts after the function that made
    /// it has gone on.
    pub task: bool,
    /// It gets the implementations that `using` provides.
    pub context: bool,
    /// The blocks that can run.
    pub live: Vec<bool>,
    /// What each call calls, by the value of its result.
    pub calls: FastMap<ValueId, Called>,
    /// The values of the `comptime` expressions.
    pub known: FastMap<ValueId, Value>,
}

#[derive(Debug)]
pub struct Program {
    pub funcs: IndexVec<FuncId, Func>,
    pub main: FuncId,
    /// The module-level `val`s that the functions use.
    pub consts: FastMap<ItemRef, Value>,
    /// The functions of `std/runtime` that the lowering calls.
    pub helpers: FastMap<&'static str, FuncId>,
    /// The types whose values are destroyed.
    pub drops: FastMap<Ty, Drop>,
    /// Those with values that can be nested without a limit, such as a node
    /// with a box for the next one. A list of steps destroys them when
    /// little of the stack is left.
    pub deep: FastSet<Ty>,
    /// The types whose values become `dyn` values, with their methods by
    /// number. A type doesn't have those of every trait.
    pub tables: FastMap<Ty, Vec<Option<FuncId>>>,
    /// The capabilities that the program provides an implementation of.
    pub provided: Vec<ItemRef>,
    /// Those that `main` starts with, by their number, and the function that
    /// makes each.
    pub given: Vec<(u32, Ty, FuncId)>,
    /// The methods in the tables that get the context.
    pub with_context: Vec<bool>,
    /// `report_error` for the errors of `main`.
    pub report: Option<FuncId>,
    /// The functions of C libraries.
    pub c_fns: Vec<(ItemRef, CFn)>,
    /// The libraries that the packages of these functions name.
    pub libs: Vec<String>,
}

/// The member of the error set `set` that `ty` is, by its number.
pub fn member(m: &Machine<'_>, set: Ty, ty: Ty) -> Option<u32> {
    let members = pool(m.db).members(set);
    members.iter().position(|t| *t == ty).map(|n| n as u32)
}

/// The function of `std/runtime` that shows a scalar.
pub fn shows(s: Scalar) -> Option<&'static str> {
    Some(match s {
        Scalar::Bool => "show_bool",
        Scalar::Char => "show_char",
        Scalar::Duration => "show_duration",
        s if s.size() > 8 || !s.is_integer() => return None,
        Scalar::UInt8 | Scalar::UInt16 | Scalar::UInt32 | Scalar::UInt64 => "show_uint",
        _ => "show_int",
    })
}

/// The type that gets a table when a value of type `from` is lent as a `to`:
/// a `dyn`, or an `Option` of one.
pub fn lent_as_dyn(db: &Db, from: Ty, to: Ty) -> Option<Ty> {
    if from == to {
        return None;
    }
    match pool(db).kind(to) {
        TyKind::Dyn(_) => Some(from),
        TyKind::Adt(_, args) if prelude_ty(db, "Option", &args) == Some(to) => {
            lent_as_dyn(db, from, args[0])
        }
        _ => None,
    }
}

struct Collector<'m, 'a> {
    m: &'m mut Machine<'a>,
    funcs: IndexVec<FuncId, Func>,
    /// By the address of the code, which `funcs` keeps alive.
    ids: FastMap<usize, FuncId>,
    helpers: FastMap<&'static str, FuncId>,
    drops: FastMap<Ty, Drop>,
    deep: FastMap<Ty, bool>,
    methods: Vec<(Method, On)>,
    tables: FastMap<Ty, Vec<Option<FuncId>>>,
    /// The types of `tables`, in the order they were found.
    made_dyn: Vec<Ty>,
    /// The calls through capabilities whose implementation is the one of the
    /// system so far: the function, the result, and the method.
    current: Vec<(FuncId, ValueId, ItemRef, Rc<str>)>,
    provided: Vec<ItemRef>,
    given: Vec<(u32, Ty, FuncId)>,
    /// The bodies that look at which error of a set they have.
    of_sets: FastMap<(Ty, Method), FuncId>,
    c_fns: Vec<(ItemRef, CFn)>,
}

/// Everything that `main` can reach.
pub fn collect(m: &mut Machine<'_>, main: &FnRef) -> Result<Program, Fault> {
    let code = match m.target(main, None, &[]).map_err(fault)? {
        Target::Code(code) => code,
        _ => return Err(Fault::Internal("`main` has no body".into())),
    };
    let mut c = Collector {
        m,
        funcs: IndexVec::default(),
        ids: FastMap::default(),
        helpers: FastMap::default(),
        drops: FastMap::default(),
        deep: FastMap::default(),
        methods: Vec::new(),
        tables: FastMap::default(),
        made_dyn: Vec::new(),
        of_sets: FastMap::default(),
        provided: Vec::new(),
        given: Vec::new(),
        current: Vec::new(),
        c_fns: Vec::new(),
    };
    let fails = code.f.fails;
    let main = c.add(code)?;
    for name in HELPERS {
        c.helper(name)?;
    }
    if c.m.sys_check {
        for name in ["checked_access", "checked_start", "checked_static"] {
            c.helper(name)?;
        }
    }
    let report = c.report(fails)?;
    let mut next = 0;
    loop {
        while next < c.funcs.len() {
            c.follow(FuncId::from_usize(next))?;
            next += 1;
        }
        // What is called on the implementations gets a place in the tables,
        // and the methods in the tables can call others.
        c.find_current()?;
        if !c.fill_tables()? && next == c.funcs.len() {
            break;
        }
    }
    let mut consts = FastMap::default();
    for (item, at) in &c.m.const_ids {
        if let Ok(v) = &c.m.consts[*at as usize].0 {
            consts.insert(item.clone(), v.clone());
        }
    }
    let with_context = c.contexts();
    let libs = c.libs();
    Ok(Program {
        libs,
        c_fns: c.c_fns,
        provided: c.provided,
        given: c.given,
        with_context,
        funcs: c.funcs,
        main,
        consts,
        helpers: c.helpers,
        drops: c.drops,
        deep: c.deep.into_iter().filter(|d| d.1).map(|d| d.0).collect(),
        tables: c.tables,
        report,
    })
}

fn fault(s: Stop) -> Fault {
    match s {
        Stop::Fault(f) => f,
        s => Fault::Internal(format!("{s:?}")),
    }
}

impl Collector<'_, '_> {
    fn add(&mut self, code: Rc<Code>) -> Result<FuncId, Fault> {
        let key = Rc::as_ptr(&code) as usize;
        if let Some(id) = self.ids.get(&key) {
            return Ok(*id);
        }
        let closures = code.closures.clone();
        let of = |n: u32| closures.get(n as usize).cloned();
        let live = self.m.live_blocks(&code.f, &of).map_err(fault)?;
        let id = self.funcs.push(Func {
            code,
            in_table: false,
            captured: None,
            task: false,
            context: false,
            live,
            calls: FastMap::default(),
            known: FastMap::default(),
        });
        self.ids.insert(key, id);
        Ok(id)
    }

    /// The number of a capability that the program provides.
    fn provide(&mut self, cap: &ItemRef, ty: Ty) -> Result<u32, Fault> {
        self.made_dyn(ty)?;
        let known = self.provided.iter().position(|c| c == cap);
        let n = known.unwrap_or_else(|| {
            self.provided.push(cap.clone());
            self.provided.len() - 1
        });
        Ok(n as u32)
    }

    /// Finds the calls through the capabilities that are provided.
    fn find_current(&mut self) -> Result<(), Fault> {
        for (f, r, cap, name) in std::mem::take(&mut self.current) {
            // An example starts with some implementations of its own.
            let start = self.m.starts.iter().find(|s| s.0 == cap).cloned();
            if let Some((_, make)) = start
                && !self
                    .given
                    .iter()
                    .any(|g| self.provided[g.0 as usize] == cap)
                && let Target::Code(code) = self.m.target(&make, None, &[]).map_err(fault)?
            {
                let ty = code.f.result;
                let n = self.provide(&cap, ty)?;
                let id = self.add(code)?;
                self.given.push((n, ty, id));
            }
            let Some(n) = self.provided.iter().position(|c| *c == cap) else {
                self.current.push((f, r, cap, name));
                continue;
            };
            let method = (cap, name, [].into());
            let Called::Dynamic(method) = self.dynamic(None, method)? else {
                continue;
            };
            if let Some(c) = self.funcs[f].calls.get_mut(&r) {
                *c = Called::Current {
                    cap: n as u32,
                    method,
                    system: Box::new(c.clone()),
                };
            }
        }
        Ok(())
    }

    /// Marks the functions that need the context: they call a method of a
    /// provided capability, keep an implementation, or call or make a
    /// function that needs it. Says it for the methods in the tables too.
    fn contexts(&mut self) -> Vec<bool> {
        let mut methods = vec![false; self.methods.len()];
        if self.provided.is_empty() {
            return methods;
        }
        // Who needs it as soon as a function or a method does.
        let mut of_func = vec![Vec::new(); self.funcs.len()];
        let mut of_method = vec![Vec::new(); self.methods.len()];
        let mut in_tables = vec![Vec::new(); self.funcs.len()];
        for table in self.tables.values() {
            for (n, f) in table.iter().enumerate() {
                if let Some(f) = f {
                    in_tables[f.index()].push(n);
                }
            }
        }
        let mut work = Vec::new();
        for id in (0..self.funcs.len()).map(FuncId::from_usize) {
            let code = self.funcs[id].code.clone();
            // A closure keeps what it requires, also for a call that uses it
            // for nothing.
            let mut needs = self.funcs[id].captured.is_some()
                && code.f.caps.iter().any(|c| self.provided.contains(c));
            for (n, b) in code.f.blocks.iter_enumerated() {
                if !self.is_live(id, n) {
                    continue;
                }
                for i in &b.insts {
                    if let (Op::Make(_) | Op::MakeVariant(..), Some(r)) = (i.op.inner(), i.result) {
                        let kept = &self.m.info(code.f.values[r].ty).kept;
                        needs |= kept.iter().any(|c| self.provided.contains(c));
                    }
                }
            }
            for c in self.funcs[id].calls.values() {
                match c {
                    Called::Func(f) | Called::Spawn { body: f, .. } => {
                        of_func[f.index()].push(id);
                    }
                    Called::Dynamic(n) => of_method[*n as usize].push(id),
                    Called::Current { .. } => needs = true,
                    _ => {}
                }
            }
            if needs {
                work.push(id);
            }
        }
        while let Some(id) = work.pop() {
            if std::mem::replace(&mut self.funcs[id].context, true) {
                continue;
            }
            work.extend(&of_func[id.index()]);
            for n in &in_tables[id.index()] {
                if !std::mem::replace(&mut methods[*n], true) {
                    work.extend(&of_method[*n]);
                    let all = self.tables.values().filter_map(|t| t.get(*n).copied());
                    work.extend(all.flatten());
                }
            }
        }
        methods
    }

    /// The function that turns the error of `main` into text.
    fn report(&mut self, fails: Ty) -> Result<Option<FuncId>, Fault> {
        if fails == Ty::NEVER {
            return Ok(None);
        }
        self.helper("write_report")?;
        let db = self.m.db;
        let item = types::lower::prelude_module(db, "Error")
            .and_then(|m| types::lower::item_in(db, Pkg::Std, m, "report_error"));
        let Some((item, _)) = item else {
            return Ok(None);
        };
        match self.m.target(&FnRef::Item(item), None, &[fails]) {
            Ok(Target::Code(code)) => self.add(code).map(Some),
            Ok(_) => Ok(None),
            Err(e) => Err(fault(e)),
        }
    }

    /// Adds the missing methods to the tables. Says whether there was one.
    fn fill_tables(&mut self) -> Result<bool, Fault> {
        let mut any = false;
        for ty in self.made_dyn.clone() {
            for n in self.tables[&ty].len()..self.methods.len() {
                let ((trait_, name, targs), on) = self.methods[n].clone();
                let t = self.m.forward(&trait_, &name, &targs, ty, on);
                let t = t.map_err(fault)?;
                let id = match t {
                    Some(Target::Code(code)) => {
                        let id = self.add(code)?;
                        self.funcs[id].in_table = true;
                        Some(id)
                    }
                    _ => None,
                };
                self.tables.entry(ty).or_default().push(id);
                any = true;
            }
        }
        Ok(any)
    }

    /// The function of a closure, whose first parameters are its captures.
    fn closure(&mut self, code: &Rc<Code>, captured: usize) -> Result<FuncId, Fault> {
        let id = self.add(code.clone())?;
        self.funcs[id].captured = Some(captured as u32);
        for l in code.f.param_locals().take(captured) {
            if l.param == Some(Convention::Own) {
                self.dropped(l.ty)?;
            }
        }
        Ok(id)
    }

    /// Values of the type `ty` become `dyn` values.
    fn made_dyn(&mut self, ty: Ty) -> Result<(), Fault> {
        match pool(self.m.db).kind(ty) {
            // It has a table already.
            TyKind::Dyn(_) => return Ok(()),
            TyKind::ErrorSet(all) => return all.iter().try_for_each(|t| self.made_dyn(*t)),
            _ => {}
        }
        if let Entry::Vacant(e) = self.tables.entry(ty) {
            e.insert(Vec::new());
            self.made_dyn.push(ty);
            self.dropped(ty)?;
        }
        Ok(())
    }

    /// Finds what the function `id` calls.
    fn follow(&mut self, id: FuncId) -> Result<(), Fault> {
        let code = self.funcs[id].code.clone();
        let (mut calls, mut known) = (FastMap::default(), FastMap::default());
        for (n, block) in code.f.blocks.iter_enumerated() {
            if !self.is_live(id, n) {
                continue;
            }
            for i in &block.insts {
                let of = match i.op.inner() {
                    Op::DropValue(v) | Op::Store(Store::Replace, _, v) => {
                        Some(code.f.values[*v].ty)
                    }
                    // A copy counts what destroying it gives up, also when
                    // nothing destroys a whole value of the type.
                    Op::DropPlace(p) | Op::Load(sir::Load::Copy, p) => {
                        sir::verify::place_ty(self.m.db, &code.f, p).ok()
                    }
                    Op::Concat(_) => {
                        self.helper("join")?;
                        None
                    }
                    _ => None,
                };
                if let Some(ty) = of {
                    self.dropped(ty)?;
                }
                if let Op::Provide { cap, place } = i.op.inner()
                    && let Ok(ty) = sir::verify::place_ty(self.m.db, &code.f, place)
                {
                    self.provide(cap, ty)?;
                    self.dropped(ty)?;
                }
                if let Op::MakeDyn(v) = i.op.inner() {
                    self.made_dyn(code.f.values[*v].ty)?;
                }
                if let Op::Call(_, args) | Op::Project { args, .. } = i.op.inner() {
                    for a in args {
                        if let Arg::ReadAs(p, to) = a
                            && let Ok(from) = sir::verify::place_ty(self.m.db, &code.f, p)
                            && let Some(from) = lent_as_dyn(self.m.db, from, *to)
                        {
                            self.made_dyn(from)?;
                        }
                    }
                }
                let Some(result) = i.result else { continue };
                match i.op.inner() {
                    Op::Call(callee, _) | Op::Project { callee, .. } => {
                        let own = code.name.starts_with(CHECKED);
                        calls.insert(result, self.called(callee, own)?);
                        if let Callee::Cap { cap, name } = &**callee {
                            let call = (id, result, cap.clone(), name.clone());
                            self.current.push(call);
                        }
                    }
                    Op::MakeClosure(n, args) => {
                        let id = self.closure(&code.closures[*n as usize], args.len())?;
                        calls.insert(result, Called::Func(id));
                    }
                    Op::Spawn { body, args, .. } => {
                        let body = self.closure(&code.closures[*body as usize], args.len())?;
                        self.funcs[body].task = true;
                        let TyKind::Adt(_, targs) = pool(self.m.db).kind(code.f.values[result].ty)
                        else {
                            return Err(Fault::Internal("`spawn` without a task".into()));
                        };
                        let run = self.runtime("run_task", &targs)?;
                        calls.insert(result, Called::Spawn { body, run });
                    }
                    Op::Comptime(c) => {
                        let v = self.m.comptime(&code.closures[*c as usize]);
                        known.insert(result, v.map_err(fault)?);
                    }
                    _ => {}
                }
            }
        }
        for (r, v) in &code.given {
            known.insert(ValueId::from_usize(*r as usize), v.clone());
        }
        let f = &mut self.funcs[id];
        (f.calls, f.known) = (calls, known);
        Ok(())
    }

    /// Finds what destroying a value of the type runs.
    fn dropped(&mut self, ty: Ty) -> Result<Drop, Fault> {
        if let Some(d) = self.drops.get(&ty) {
            return Ok(d.clone());
        }
        // A type inside itself has something to destroy: a `SinglePtr`.
        self.drops.insert(ty, Drop::Parts(None));
        self.is_deep(ty);
        let d = self.find_drop(ty)?;
        self.drops.insert(ty, d.clone());
        Ok(d)
    }

    /// Whether a value of the type can have another one inside, at any depth.
    /// A value of a trait type and a function value can have anything inside.
    fn is_deep(&mut self, ty: Ty) -> bool {
        if let Some(d) = self.deep.get(&ty) {
            return *d;
        }
        let mut seen = FastSet::default();
        let mut work = vec![ty];
        let mut deep = false;
        while let Some(t) = work.pop().filter(|_| !deep) {
            deep = matches!(pool(self.m.db).kind(t), TyKind::Dyn(_) | TyKind::Fn(..))
                || !self.m.info(t).kept.is_empty();
            for inside in self.inside(t) {
                deep |= inside == ty;
                if seen.insert(inside) {
                    work.push(inside);
                }
            }
        }
        self.deep.insert(ty, deep);
        deep
    }

    /// The types of the values that are destroyed with one of type `ty`.
    fn inside(&self, ty: Ty) -> Vec<Ty> {
        match pool(self.m.db).kind(ty) {
            TyKind::Array(item, _) => vec![item],
            TyKind::Adt(item, args) if item.pkg == Pkg::Std => match &*item.name {
                "Str" | "Bytes" | "WeakPtr" => Vec::new(),
                name if spread_of(name).is_some() => args.to_vec(),
                _ => self.parts(ty),
            },
            _ => self.parts(ty),
        }
    }

    fn find_drop(&mut self, ty: Ty) -> Result<Drop, Fault> {
        let db = self.m.db;
        let parts: Vec<Ty> = match pool(db).kind(ty) {
            TyKind::Never | TyKind::Scalar(_) => return Ok(Drop::Nothing),
            TyKind::Array(item, _) => vec![item],
            TyKind::Dyn(_) => return Ok(Drop::Dynamic),
            TyKind::Fn(..) => return Ok(Drop::Closure),
            TyKind::ErrorSet(_) => self.parts(ty),
            TyKind::Adt(item, args) if item.pkg == Pkg::Std => match &*item.name {
                "Str" | "Bytes" => return Ok(Drop::Runtime(self.helper("end_text")?)),
                name if OPAQUE.contains(&name) => return Ok(self.no_drop(ty)),
                name if let (Some(spread), true) = (spread_of(name), self.is_deep(ty)) => {
                    // What the function pushes is known by its type.
                    self.dropped(args[0])?;
                    let end = end_of(name).expect("it has both");
                    let end = self.runtime(end, &args)?;
                    return Ok(Drop::Deep(end, self.runtime(spread, &args)?));
                }
                name if let Some(end) = end_of(name) => {
                    return Ok(Drop::Runtime(self.runtime(end, &args)?));
                }
                _ => self.parts(ty),
            },
            TyKind::Adt(..) | TyKind::Tuple(_) => self.parts(ty),
            _ => return Ok(self.no_drop(ty)),
        };
        let user = match self.m.info(ty).drop.clone() {
            Some(Target::Code(code)) => Some(self.add(code)?),
            Some(_) => return Ok(self.no_drop(ty)),
            None => None,
        };
        let mut any = user.is_some() || !self.m.info(ty).kept.is_empty();
        for p in parts {
            any |= self.dropped(p)? != Drop::Nothing;
        }
        Ok(match any {
            true => Drop::Parts(user),
            false => Drop::Nothing,
        })
    }

    fn no_drop(&self, ty: Ty) -> Drop {
        let shown = display(self.m.db, ty);
        Drop::Unsupported(format!("destroying a `{shown}`").into())
    }

    fn parts(&self, ty: Ty) -> Vec<Ty> {
        let db = self.m.db;
        let fields = types::shape::fields(db, ty).unwrap_or_default();
        let variants = variants(db, ty).unwrap_or_default();
        let fields = fields.into_iter().map(|f| f.1);
        fields
            .chain(variants.into_iter().flat_map(|v| v.1))
            .collect()
    }

    /// A function of `std/runtime` without type parameters.
    fn helper(&mut self, name: &'static str) -> Result<FuncId, Fault> {
        if let Some(id) = self.helpers.get(name) {
            return Ok(*id);
        }
        let of = match name {
            "allocate" if self.m.sys_check => "checked_allocate",
            "free" if self.m.sys_check => "checked_free",
            _ if self.m.bare.is_some() => bare::replaced(name).unwrap_or(name),
            _ => name,
        };
        let id = self.runtime(of, &[])?;
        self.helpers.insert(name, id);
        Ok(id)
    }

    fn runtime(&mut self, name: &str, targs: &[Ty]) -> Result<FuncId, Fault> {
        match self.m.runtime(name, targs).map_err(fault)? {
            Target::Code(code) => self.add(code),
            _ => Err(Fault::Internal(format!("`{name}` has no body"))),
        }
    }

    fn c_fn(&mut self, n: &Native) -> Result<Called, Fault> {
        let found = match n.func.as_ref().map(FnRef::undirected) {
            Some(FnRef::Item(i)) => types::interop::c_fn(self.m.db, i).map(|c| (i.clone(), c)),
            _ => None,
        };
        let Some(found) = found else {
            return Err(Fault::Internal("a C function without a name".into()));
        };
        let known = self.c_fns.iter().position(|f| f.0 == found.0);
        let n = known.unwrap_or_else(|| {
            self.c_fns.push(found);
            self.c_fns.len() - 1
        });
        Ok(Called::C(n as u32))
    }

    /// The libraries of the packages whose C functions are called.
    fn libs(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for (item, _) in &self.c_fns {
            let Pkg::Local(n) = item.pkg else { continue };
            for l in &self.m.db.get::<PackageManifest>(&n).manifest.interop_libs {
                if !out.contains(l) {
                    out.push(l.clone());
                }
            }
        }
        out
    }

    fn native_body(&mut self, n: &Native) -> Result<Option<Target>, Stop> {
        match &n.func {
            Some(func) => self.m.system_body(func, &n.targs),
            None => Ok(None),
        }
    }

    /// A call that depends on the type that the value turns out to have.
    fn dynamic(&mut self, on: Option<Ty>, method: Method) -> Result<Called, Fault> {
        if let Some(ty) = on
            && let TyKind::ErrorSet(_) = pool(self.m.db).kind(ty)
        {
            let key = (ty, method);
            if let Some(id) = self.of_sets.get(&key) {
                return Ok(Called::Func(*id));
            }
            let (trait_, name, targs) = &key.1;
            let t = self.m.forward(trait_, name, targs, ty, ty).map_err(fault)?;
            let Some(Target::Code(code)) = t else {
                return Err(Fault::Internal(format!("no `{name}` of a set of errors")));
            };
            let id = self.add(code)?;
            self.of_sets.insert(key, id);
            return Ok(Called::Func(id));
        }
        let known = self.methods.iter().position(|m| m.0 == method);
        let n = known.unwrap_or_else(|| {
            self.methods.push((method, on.unwrap_or(Ty::ERROR)));
            self.methods.len() - 1
        });
        Ok(Called::Dynamic(n as u32))
    }

    fn is_live(&self, id: FuncId, b: BlockId) -> bool {
        self.funcs[id].live[b.index()]
    }

    /// What a call calls. `own` says that it is in the functions that check
    /// others.
    fn called(&mut self, callee: &Callee, own: bool) -> Result<Called, Fault> {
        if let Some(bare) = self.m.bare.clone()
            && let Callee::Fn { func, targs, .. } = callee
            && let FnRef::Item(i) = func
        {
            if in_runtime(self.m.db, i)
                && let Some(name) = bare::replaced(&i.name)
            {
                return Ok(Called::Func(self.runtime(name, targs)?));
            }
            if types::system::is_sys(self.m.db, i.pkg, i.module) {
                let supplied = match &*i.name {
                    "more_pages" => bare.supplied.pages.as_ref(),
                    "show_panic" => Some(&bare.supplied.panic),
                    _ => None,
                };
                if let Some(f) = supplied {
                    let Target::Code(code) = self.m.target(f, None, &[]).map_err(fault)? else {
                        return Err(Fault::Internal("a supplied function has no body".into()));
                    };
                    return Ok(Called::Func(self.add(code)?));
                }
            }
        }
        if let Callee::Fn { func, targs, .. } = callee
            && self.m.sys_check
            && !own
            && let Some(name) = checked_name(self.m.db, func)
        {
            return Ok(Called::Func(self.runtime(name, targs)?));
        }
        let target = match callee {
            Callee::Fn {
                func,
                self_ty,
                targs,
            } => self.m.target(func, *self_ty, targs),
            // The implementation has no fields, so nothing is passed for it.
            // `find_current` looks for others.
            Callee::Cap { .. } if self.m.bare.is_some() => {
                return Ok(Called::Builtin(Builtin {
                    name: NO_SYSTEM.into(),
                    self_ty: Ty::ERROR,
                    targs: Vec::new(),
                }));
            }
            Callee::Cap { cap, name } => match self.m.system_target(cap, name) {
                Ok(Some(t)) => Ok(t),
                Ok(None) => {
                    let what = format!("the capability `{}`", cap.name);
                    return Ok(Called::Unsupported(what.into()));
                }
                Err(e) => Err(e),
            },
            _ => return Ok(Called::Value),
        };
        Ok(match target {
            Ok(Target::Code(code)) => Called::Func(self.add(code)?),
            Ok(Target::Native(n)) if n.name == comptime::builtin::C_FUNCTION => self.c_fn(&n)?,
            Ok(Target::Native(n)) => match self.native_body(&n) {
                Ok(Some(Target::Code(code))) => Called::Func(self.add(code)?),
                Ok(_) => {
                    if let ("destroys" | "step_of", [ty]) = (&*n.name, &n.targs[..]) {
                        self.dropped(*ty)?;
                    }
                    Called::Builtin(Builtin {
                        name: n.name.as_str().into(),
                        self_ty: n.self_ty,
                        targs: n.targs.clone(),
                    })
                }
                Err(s) => return Err(fault(s)),
            },
            Ok(Target::Dynamic {
                trait_,
                name,
                targs,
            }) => {
                let on = match callee {
                    Callee::Fn { self_ty, .. } => *self_ty,
                    _ => None,
                };
                return self.dynamic(on, (trait_, name, targs));
            }
            Ok(Target::Isolate | Target::Join) => {
                let body = match callee {
                    Callee::Fn { func, targs, .. } => self.m.system_body(func, targs),
                    _ => Ok(None),
                };
                match body.map_err(fault)? {
                    Some(Target::Code(code)) => Called::Func(self.add(code)?),
                    _ => Called::Unsupported("`isolate` or `join`".into()),
                }
            }
            Err(Stop::Fault(Fault::Unsupported(what, _))) => Called::Unsupported(what.into()),
            Err(s) => return Err(fault(s)),
        })
    }
}
