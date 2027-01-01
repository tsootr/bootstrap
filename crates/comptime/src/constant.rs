//! Code that runs during compilation: the values of module-level `val`s
//! (`https://github.com/tsootr/reference/blob/main/attributes.md`, `comptime`).

use crate::instance::Target;
use crate::run::{Code, Ending, Fault, Line, Machine, Output, Stop};
use crate::value::Value;
use base::diag::{DiagId, Diagnostic, Label, codes};
use base::hash::FastMap;
use base::idx::Idx;
use base::source::{FileId, Span};
use db::{Db, Query, StableHash, StableHasher};
use ownck::Owned;
use resolve::{
    ItemKind, ModuleItems, Modules, PackageDiagnostics, PackageManifest, ParseFile, Pkg, generated,
};
use sir::{Callee, FnRef, Function, Op};
use std::cell::RefCell;
use std::rc::Rc;
use types::later::{Ran, const_ty};
use types::lower::with_item_node;
use types::shape::{has_drop, parts, variants};
use types::system::is_sys;
use types::{CapturedCaps, ConstVal, ItemRef, Ty, TyKind, TyPool, pool};

/// The steps of one evaluation, unless `tsootr.toml` says otherwise.
pub const DEFAULT_STEPS: u64 = 10_000_000;

/// Compile-time code has no output: it can't have the capability for it.
pub(crate) struct Nowhere;

impl Output for Nowhere {
    fn out(&mut self, _: &[u8]) -> std::io::Result<()> {
        Ok(())
    }

    fn err(&mut self, _: &[u8]) -> std::io::Result<()> {
        Ok(())
    }
}

/// Why there is no value: an error, or `None` when it belongs to another
/// constant, which reports it.
pub type Failed = Option<Box<Diagnostic>>;

/// The value of a constant.
#[derive(Clone, Debug)]
pub struct Evaluated(pub Result<Value, Failed>);

impl StableHash for Evaluated {
    fn stable_hash(&self, h: &mut StableHasher) {
        match &self.0 {
            Ok(v) => {
                0u8.stable_hash(h);
                hash_value(v, h);
            }
            Err(d) => {
                1u8.stable_hash(h);
                d.as_deref().cloned().stable_hash(h);
            }
        }
    }
}

/// A constant holds only data, so its parts say everything about it.
fn hash_value(v: &Value, h: &mut StableHasher) {
    let list = |tag: u8, vs: &[Value], h: &mut StableHasher| {
        tag.stable_hash(h);
        h.write_u64(vs.len() as u64);
        vs.iter().for_each(|v| hash_value(v, h));
    };
    match v {
        Value::Bool(b) => {
            1u8.stable_hash(h);
            b.stable_hash(h);
        }
        Value::Int(i) => {
            2u8.stable_hash(h);
            h.write_u64(*i as u64);
            h.write_u64((*i >> 64) as u64);
        }
        Value::Float(f) => {
            3u8.stable_hash(h);
            h.write_u64(f.to_bits());
        }
        Value::Str(s) => {
            4u8.stable_hash(h);
            h.write_u64(s.len() as u64);
            h.write_bytes(s.as_bytes());
        }
        Value::Bytes(b) => {
            8u8.stable_hash(h);
            h.write_u64(b.len() as u64);
            h.write_bytes(b);
        }
        Value::Many(vs) => list(5, vs, h),
        Value::Enum(n, vs) => {
            h.write_u64(u64::from(*n));
            list(6, vs, h);
        }
        Value::Box(v) => list(7, std::slice::from_ref(v), h),
        _ => 0u8.stable_hash(h),
    }
}

/// The constants being evaluated, the outermost first, and those of them
/// that turned out to need themselves.
#[derive(Debug, Default)]
struct Active {
    consts: RefCell<Vec<ItemRef>>,
    circles: RefCell<Vec<ItemRef>>,
    /// The items being checked for them.
    items: RefCell<Vec<ItemKey>>,
    /// The `comptime` expressions being computed to compare a length.
    lengths: RefCell<Vec<Length>>,
}

/// An item of a file, by its number, or its member at a node.
type ItemKey = (FileId, u32, Option<u32>);

/// A `comptime` expression, and how many constants and items were active
/// when its evaluation began. Needing one of those isn't an error: the value
/// stays unknown.
#[derive(Debug)]
struct Length {
    func: FnRef,
    consts: usize,
    items: usize,
}

/// Query: the value of a module-level `val`. Asked through [`const_value`].
#[derive(Debug)]
struct ConstValue;
impl Query for ConstValue {
    type Key = ItemRef;
    type Value = Rc<Evaluated>;
    const NAME: &'static str = "const_value";

    fn execute(db: &Db, item: &ItemRef) -> Self::Value {
        let active = db.shared_here::<Active>();
        active.consts.borrow_mut().push(item.clone());
        let out = evaluate(db, item);
        active.consts.borrow_mut().pop();
        let mut circles = active.circles.borrow_mut();
        let circle = types::later::take_circle(db) || circles.contains(item);
        circles.retain(|i| i != item);
        drop(circles);
        Rc::new(Evaluated(match circle {
            true => Err(Some(Box::new(circle_error(db, item)))),
            false => out,
        }))
    }
}

/// The value of a module-level `val`, or why it has none. `None` when it is
/// being evaluated right now: it depends on itself, which is its error.
pub fn const_value(db: &Db, item: &ItemRef) -> Option<Rc<Evaluated>> {
    let active = db.shared_here::<Active>();
    let at = active.consts.borrow().iter().position(|i| i == item);
    let Some(at) = at else {
        return Some(db.get::<ConstValue>(item));
    };
    let length = active.lengths.borrow().last().map_or(0, |l| l.consts);
    if at >= length {
        active.circle(db, at);
    }
    None
}

impl Active {
    /// The constant number `at` needs itself. The answer depends on every
    /// constant of the circle, so it is found again when one changes.
    fn circle(&self, db: &Db, at: usize) {
        let all = self.consts.borrow()[at..].to_vec();
        for i in &all {
            with_item_node(db, i, |_, _| ());
        }
        self.circles.borrow_mut().extend(all.first().cloned());
    }
}

fn circle_error(db: &Db, item: &ItemRef) -> Diagnostic {
    let msg = format!("the value of `{}` depends on itself", item.name);
    let span = value_span(db, item).unwrap_or(Span::new(FileId::from_usize(0), 0, 0));
    Diagnostic::error(codes::E1305, span, msg)
}

/// Where the value of a constant is written.
fn value_span(db: &Db, item: &ItemRef) -> Option<Span> {
    with_item_node(db, item, |file, node| {
        let init = node
            .child_nodes()
            .filter(|n| types::check::is_expr_node(*n));
        let (lo, hi) = init.last().unwrap_or(node).range();
        Span::new(file, lo, hi)
    })
}

/// Query: the owned bodies of one item of a file. Asked through
/// [`own_item`].
#[derive(Debug)]
struct OwnItem;
impl Query for OwnItem {
    type Key = ItemKey;
    type Value = Rc<Owned>;
    const NAME: &'static str = "own_item";

    fn execute(db: &Db, key: &ItemKey) -> Self::Value {
        let active = db.shared_here::<Active>();
        active.items.borrow_mut().push(*key);
        let out = own_one(db, key.0, Some(key.1), |db| {
            Some(types::check_one(db, key.0, key.1, key.2))
        });
        active.items.borrow_mut().pop();
        Rc::new(out.unwrap_or(Owned {
            bodies: Vec::new(),
            diagnostics: Vec::new(),
        }))
    }
}

/// The owned bodies that `check` finds in a file. Without bodies when they
/// have errors, which are reported with the file, and `None` when errors in
/// names or declarations concern them: errors in the item number `item`, or
/// any in the file that leave something in it unknown.
fn own_one(
    db: &Db,
    file: FileId,
    item: Option<u32>,
    check: impl FnOnce(&Db) -> Option<types::check::BodyResult>,
) -> Option<Owned> {
    let owner = types::Lower::new(db, file).scope.owner?;
    let Pkg::Local(n) = owner.pkg else {
        return None;
    };
    let names = db.get::<PackageDiagnostics>(&n);
    let decls = db.get::<types::TypeDiagnostics>(&owner.pkg);
    let parsed = db.get::<ParseFile>(&file);
    let mut items = parsed.parse.root().child_nodes().skip(item? as usize);
    let item = items.next()?.range();
    // The tree of an item with a syntax error has holes. The error can come
    // after it, where a part is missing.
    let next = items.next().map_or(u32::MAX, |n| n.range().0);
    let mut wrong = parsed.parse.errors.iter();
    if wrong.any(|e| item.0 <= e.lo && e.lo <= next) {
        return None;
    }
    let mut broken = false;
    for d in names.iter().chain(decls.iter()).filter(|d| d.is_error()) {
        let Some(at) = d.primary.as_ref().filter(|l| l.span.file == file) else {
            continue;
        };
        if item.0 <= at.span.lo && at.span.hi <= item.1 {
            return None;
        }
        broken = true;
    }
    let checked = check(db)?;
    let failed = |diagnostics| Owned {
        bodies: Vec::new(),
        diagnostics,
    };
    if checked.diagnostics.iter().any(Diagnostic::is_error) {
        return Some(failed(checked.diagnostics));
    }
    let raw = sir::lower_bodies(db, file, &checked.facts);
    let owned = ownck::own_bodies(db, file, raw);
    if broken && owned.bodies.iter().any(|(_, b)| b.is_err()) {
        return None;
    }
    Some(match owned.diagnostics.iter().any(Diagnostic::is_error) {
        true => failed(owned.diagnostics),
        false => owned,
    })
}

/// The bodies of the item that declares `func`, checked on their own.
pub fn own_item(db: &Db, func: &FnRef) -> Option<Rc<Owned>> {
    let key = item_of(db, func)?;
    let active = db.shared_here::<Active>();
    let within = active.items.borrow().iter().position(|i| *i == key);
    if let Some(at) = within {
        let length = active.lengths.borrow().last().map_or(0, |l| l.items);
        if at < length {
            return None;
        }
        // Checking the item needs a constant whose value needs the item.
        let last = active.consts.borrow().len().checked_sub(1)?;
        active.circle(db, last);
        return None;
    }
    Some(db.get::<OwnItem>(&key))
}

/// The file of the item that declares `func`, and its number there.
fn item_of(db: &Db, func: &FnRef) -> Option<ItemKey> {
    let find = |file: FileId, is: &dyn Fn(syntax::Node) -> bool| {
        let parsed = db.get::<ParseFile>(&file);
        let at = parsed.parse.root().child_nodes().position(is)?;
        Some((file, at as u32, None))
    };
    // A constant of a type is checked without the methods beside it, which
    // may use it.
    let constant = |key: ItemKey, name: &str| -> ItemKey {
        let parsed = db.get::<ParseFile>(&key.0);
        let item = parsed.parse.root().child_nodes().nth(key.1 as usize);
        let members = item.into_iter().flat_map(|n| n.child_nodes());
        let mut members = members
            .filter(|n| n.kind() == syntax::SyntaxKind::ITEM_LIST)
            .flat_map(|l| l.child_nodes());
        let found = members.find(|m| {
            m.kind() == syntax::SyntaxKind::CONST_DECL
                && types::builtins::item_name(*m).is_some_and(|t| t.text() == name)
        });
        (key.0, key.1, found.map(|m| m.id()))
    };
    match func {
        FnRef::Item(i)
        | FnRef::Const(i)
        | FnRef::FieldDefault { item: i, .. }
        | FnRef::Invariant(i) => {
            let (file, id) = with_item_node(db, i, |file, node| (file, node.id()))?;
            find(file, &|n| n.id() == id)
        }
        FnRef::TraitMethod { trait_, name } => {
            let key = item_of(db, &FnRef::Item(trait_.clone()))?;
            Some(constant(key, name))
        }
        FnRef::AssocConst { imp, name } => {
            let imp = types::traits::impl_at(db, &imp.to_ref())?;
            let key = find(imp.file, &|n| n.range().0 == imp.span.lo)?;
            Some(constant(key, name))
        }
        FnRef::Method { imp, .. } | FnRef::Subscript { imp, .. } => {
            let imp = types::traits::impl_at(db, &imp.to_ref())?;
            find(imp.file, &|n| n.range().0 == imp.span.lo)
        }
        FnRef::Closure { parent, .. }
        | FnRef::Default { of: parent, .. }
        | FnRef::Checked(parent)
        | FnRef::Direct(parent)
        | FnRef::Why(parent) => item_of(db, parent),
        FnRef::At { file, node } => {
            let parsed = db.get::<ParseFile>(file);
            let node = parsed.parse.node(*node).range();
            find(*file, &|n| n.range().0 <= node.0 && node.1 <= n.range().1)
        }
        FnRef::Layout { .. } => None,
    }
}

/// Lets types ask for the values of constants. Called once for a database,
/// before the first query.
pub fn install(db: &Db) {
    generated::install(db, crate::expand::generated);
    types::later::install(db, |db, body| {
        let value = match body {
            FnRef::Const(item) => const_value(db, item).and_then(|v| {
                let v = v.0.as_ref().ok()?;
                to_const(db, v, const_ty(db, item))
            }),
            FnRef::At { file, node } => return length(db, *file, *node, body),
            _ => None,
        };
        value.map_or(Ran::Unknown, Ran::Value)
    });
}

/// The value of the `comptime` expression `func`, while the body around it is
/// being checked.
fn length(db: &Db, file: FileId, node: u32, func: &FnRef) -> Ran {
    let active = db.shared_here::<Active>();
    if active.lengths.borrow().iter().any(|l| l.func == *func) {
        return Ran::Unknown;
    }
    let (consts, items) = (active.consts.borrow().len(), active.items.borrow().len());
    active.lengths.borrow_mut().push(Length {
        func: func.clone(),
        consts,
        items,
    });
    let item = item_of(db, func).map(|k| k.1);
    let owned = own_one(db, file, item, |db| types::check_length(db, file, node));
    let ran = owned.filter(|o| !o.bodies.is_empty()).map(|owned| {
        let mut out = Nowhere;
        let mut m = Machine::new(db, None, &mut out);
        m.by_item = true;
        m.budget = budget(db, file);
        for (id, body) in owned.bodies {
            m.bodies.insert(id.undirected().clone(), body);
        }
        m.call(&FnRef::Direct(Rc::new(func.clone())))
    });
    active.lengths.borrow_mut().pop();
    match ran {
        Some(Ending::Value(Value::Int(n))) => Ran::Value(ConstVal::Int(n)),
        Some(Ending::Panic(_)) => Ran::Panics,
        _ => Ran::Unknown,
    }
}

/// A value as a type argument.
pub fn to_const(db: &Db, v: &Value, ty: Ty) -> Option<ConstVal> {
    Some(match (v, pool(db).kind(ty)) {
        (Value::Int(n), _) => ConstVal::Int(*n),
        (Value::Bool(b), _) => ConstVal::Bool(*b),
        (Value::Enum(n, vs), _) if vs.is_empty() => {
            let name = variants(db, ty)?.get(*n as usize)?.0.clone();
            ConstVal::Variant(name, *n)
        }
        (Value::Many(vs), TyKind::Array(item, _)) => {
            let vs = vs.iter().map(|v| to_const(db, v, item));
            ConstVal::Array(vs.collect::<Option<_>>()?)
        }
        _ => return None,
    })
}

/// The value that a type argument stands for.
pub fn from_const(v: &ConstVal) -> Value {
    match v {
        ConstVal::Int(n) => Value::Int(*n),
        ConstVal::Bool(b) => Value::Bool(*b),
        ConstVal::Variant(_, n) => Value::Enum(*n, Vec::new()),
        ConstVal::Array(vs) => Value::Many(vs.iter().map(from_const).collect()),
    }
}

/// Whether the node is a template literal, whose plan is computed.
fn is_template(db: &Db, file: FileId, node: u32) -> bool {
    let parsed = db.get::<resolve::ParseFile>(&file);
    parsed.parse.node(node).kind() == syntax::SyntaxKind::STRING_EXPR
}

impl Machine<'_> {
    /// The value of `comptime e`, computed the first time.
    pub fn comptime(&mut self, code: &Rc<Code>) -> Result<Value, Stop> {
        if let Some(v) = code.value.get() {
            return Ok(v.clone());
        }
        let span = code.f.span;
        let failed = |d| Stop::Fault(Fault::Comptime(d));
        if let Some(d) = holds_too_much(self.db, code.f.result, span) {
            return Err(failed(Some(d)));
        }
        if self.inside == INSIDE {
            let msg = format!(
                "this `comptime` expression needs itself, or more than {INSIDE} others inside each other"
            );
            let d = Diagnostic::error(codes::E1305, span, msg);
            return Err(failed(Some(Box::new(d))));
        }
        let mut out = Nowhere;
        let mut m = Machine::new(self.db, None, &mut out);
        m.by_item = self.by_item;
        m.inside = self.inside + 1;
        let budget = budget(self.db, span.file);
        // Those inside each other share the steps, and the functions that
        // are ready to run: without them, the time doubles at each level.
        let shares = self.by_item || self.inside > 0;
        m.budget = match shares {
            true => budget.min(self.budget.saturating_sub(self.steps)),
            false => budget,
        };
        let same = m.contracts == self.contracts;
        if same {
            self.lend_code(&mut m);
        }
        let end = match m.load_consts(code) {
            Ok(()) => m.run(code.clone(), Vec::new()),
            Err(Stop::Fault(f)) => Ending::Fault(f),
            Err(Stop::Panic(p)) => Ending::Fault(Fault::Internal(p)),
            Err(e) => Ending::Fault(Fault::Internal(format!("{e:?}"))),
        };
        if shares {
            self.steps += m.steps;
        }
        if same {
            self.lend_code(&mut m);
        }
        let what = match &code.f.id {
            FnRef::At { file, node } if is_template(self.db, *file, *node) => {
                "the template literal"
            }
            _ => "the `comptime` expression",
        };
        let v = outcome(end, what, span, budget).map_err(failed)?;
        Ok(code.value.get_or_init(|| v).clone())
    }
}

impl<'a> Machine<'a> {
    /// Exchanges the functions that are ready to run, and the constants that
    /// they use, with those of `other`.
    fn lend_code(&mut self, other: &mut Machine<'_>) {
        std::mem::swap(&mut self.consts, &mut other.consts);
        std::mem::swap(&mut self.const_ids, &mut other.const_ids);
        std::mem::swap(&mut self.instances, &mut other.instances);
        std::mem::swap(&mut self.bodies, &mut other.bodies);
        std::mem::swap(&mut self.files, &mut other.files);
    }
}

/// `E1304` for a value of type `ty`.
fn holds_too_much(db: &Db, ty: Ty, span: Span) -> Option<Box<Diagnostic>> {
    let what = cannot_hold(db, ty, 0, &mut FastMap::default())?;
    let msg = format!("a constant can't hold {what}");
    Some(Box::new(Diagnostic::error(codes::E1304, span, msg).help(
        "create the value while the program runs, and pass it where it is needed",
    )))
}

fn evaluate(db: &Db, item: &ItemRef) -> Result<Value, Failed> {
    let Some(span) = value_span(db, item) else {
        return Err(None);
    };
    let ty = const_ty(db, item);
    if ty == Ty::ERROR {
        // Without another error, its type depends on its value.
        return Err(Some(Box::new(circle_error(db, item))));
    }
    if let Some(d) = holds_too_much(db, ty, span) {
        return Err(Some(d));
    }
    let mut out = Nowhere;
    let mut m = Machine::new(db, None, &mut out);
    m.by_item = true;
    m.budget = budget(db, span.file);
    let end = m.call(&FnRef::Const(item.clone()));
    let what = format!("the value of `{}`", item.name);
    outcome(end, &what, span, m.budget)
}

/// The step budget of the package that `file` is part of.
pub(crate) fn budget(db: &Db, file: FileId) -> u64 {
    let owner = types::Lower::new(db, file).scope.owner;
    let steps = match owner.map(|o| o.pkg) {
        Some(Pkg::Local(n)) => {
            let loaded = db.get::<PackageManifest>(&n);
            loaded.manifest.build.comptime_steps
        }
        _ => None,
    };
    steps.unwrap_or(DEFAULT_STEPS)
}

/// How many `comptime` expressions can wait for each other: a function with a
/// `comptime` parameter may call itself with another value.
const INSIDE: usize = 100;

/// How many values a constant can have inside each other. The compiler goes
/// through them with functions that call themselves.
const LEVELS: usize = 1000;

/// The value that an evaluation ended with, or its error. `what` names it,
/// and `span` is its code.
pub(crate) fn outcome(end: Ending, what: &str, span: Span, steps: u64) -> Result<Value, Failed> {
    let at = |trace: &[Line]| trace.first().map_or(span, |l| l.span);
    let failed = |mut d: Diagnostic, trace: &[Line]| {
        // The place where it went wrong, then the way there.
        for l in trace.iter().skip(1).take(8) {
            d = d.secondary(l.span, format!("called in `{}`", l.name));
        }
        let l = at(trace);
        let inside = l.file == span.file && span.lo <= l.lo && l.hi <= span.hi;
        if !inside && trace.len() < 2 {
            d = d.secondary(span, format!("while computing {what}"));
        }
        Err(Some(Box::new(d)))
    };
    let error = |code, trace: &[Line], msg: String| Diagnostic::error(code, at(trace), msg);
    match end {
        Ending::Value(v) if crate::value::deeper_than(&v, LEVELS) => {
            crate::value::free(vec![v]);
            let msg = format!("{what} has more than {LEVELS} values inside each other");
            let d = error(codes::E1304, &[], msg);
            failed(d.help("create it while the program runs"), &[])
        }
        Ending::Value(v) => Ok(v),
        Ending::Panic(p) => {
            // The message of `comptime assert` says enough.
            let msg = if let Some(m) = p.message.strip_prefix("assertion failed: ") {
                m.to_string()
            } else if let Some(m) = p.message.strip_prefix("unhandled error: ") {
                format!("{what} failed: {m}")
            } else {
                format!("{what} panicked: {}", p.message)
            };
            failed(error(codes::E1302, &p.trace, msg), &p.trace)
        }
        Ending::Error(e) => failed(error(codes::E1302, &[], format!("{what} failed: {e}")), &[]),
        Ending::Fault(Fault::Budget) => failed(
            error(
                codes::E1303,
                &[],
                format!("{what} took more than {steps} steps"),
            )
            .help("if it does end, raise `comptime_steps` under `[build]` in `tsootr.toml`"),
            &[],
        ),
        // Only a test has a deadline.
        Ending::Fault(Fault::Timeout) => failed(
            error(codes::E1303, &[], format!("{what} took too long")),
            &[],
        ),
        Ending::Fault(Fault::StackOverflow(t)) => {
            let msg = format!("{what} calls functions too deeply: stack overflow");
            failed(error(codes::E1302, &t[..1.min(t.len())], msg), &[])
        }
        Ending::Fault(Fault::Aborted(second, _)) => {
            let msg = format!("{what} panicked twice: {}", second.message);
            failed(error(codes::E1302, &second.trace, msg), &second.trace)
        }
        Ending::Fault(Fault::Deadlock(at)) => {
            let trace: Vec<Line> = at.into_iter().filter_map(|w| w.0).collect();
            let msg = format!("{what} can't end: every task waits for another one");
            failed(error(codes::E1302, &trace, msg), &trace)
        }
        Ending::Fault(Fault::Comptime(d)) => Err(d),
        // Only the implementation of the system can end the process, and
        // code that runs during compilation doesn't hold it.
        Ending::Fault(Fault::Exit(_)) => failed(
            error(codes::E1302, &[], format!("{what} ends the process")),
            &[],
        ),
        // The other constant says why.
        Ending::Fault(Fault::Constant) => Err(None),
        Ending::Fault(Fault::Unsupported(w, s)) => failed(
            Diagnostic::error(
                codes::E1302,
                s.unwrap_or(span),
                format!("{what} uses what can't run during compilation: {w}"),
            ),
            &[],
        ),
        Ending::Fault(Fault::Internal(w)) => failed(
            error(
                codes::E1302,
                &[],
                format!("a mistake in the compiler, while computing {what}: {w}"),
            ),
            &[],
        ),
    }
}

/// What a value of type `ty` can hold that a constant can't, as in "a
/// `CheckedPtr<Int>`" (`E1304`). `seen` has the depth at which each type was looked
/// at: types that refer to each other are reached in a great many ways, and
/// only a way that is shorter can find more.
fn cannot_hold(db: &Db, ty: Ty, depth: usize, seen: &mut FastMap<Ty, usize>) -> Option<String> {
    let show = |what: &str| Some(format!("{what} `{}`", types::display(db, ty)));
    let mut inside = |tys: &[Ty]| tys.iter().find_map(|t| cannot_hold(db, *t, depth, seen));
    match pool(db).kind(ty) {
        TyKind::Fn(..) => show("a function value"),
        TyKind::Dyn(_) => show("a"),
        TyKind::Tuple(ts) | TyKind::ErrorSet(ts) => inside(&ts),
        TyKind::Array(t, _) => inside(&[t]),
        TyKind::Adt(item, args) => {
            let std = item.pkg == Pkg::Std;
            if std
                && matches!(
                    &*item.name,
                    "CheckedPtr" | "SharedPtr" | "SyncSharedPtr" | "WeakPtr" | "Type" | "Code"
                )
            {
                return show("a");
            }
            if has_drop(db, ty) {
                return show("a value with a `drop` method,");
            }
            if let Some(cap) = db.get::<CapturedCaps>(&item).first() {
                return Some(format!(
                    "a `{}`, which keeps an implementation of `{}`",
                    types::display(db, ty),
                    cap.name
                ));
            }
            if depth > 32 || seen.get(&ty).is_some_and(|d| *d <= depth) {
                return None;
            }
            seen.insert(ty, depth);
            let fields = parts(db, ty);
            let all = fields.iter().chain(args.iter());
            all.copied()
                .collect::<Vec<_>>()
                .iter()
                .find_map(|t| cannot_hold(db, *t, depth + 1, seen))
        }
        _ => None,
    }
}

/// How deep one copy of a function may need another one.
const MAX_COPIES: usize = 256;

/// Query: the errors of the `comptime` expressions of a file: those in
/// functions without type parameters, and those in the copies of the generic
/// functions that they call.
#[derive(Debug)]
pub struct RunsInFile;
impl Query for RunsInFile {
    type Key = FileId;
    type Value = Rc<Vec<Diagnostic>>;
    const NAME: &'static str = "comptime_file";

    fn execute(db: &Db, file: &FileId) -> Self::Value {
        let owned = db.get::<ownck::OwnFile>(file);
        let mut out = Nowhere;
        let mut m = Machine::new(db, None, &mut out);
        let mut walk = Walk::default();
        for (func, body) in &owned.bodies {
            let Ok(f) = body else { continue };
            // The value of a module-level `val` is checked on its own.
            let skip = matches!(func, FnRef::Const(_) | FnRef::TraitMethod { .. });
            if skip || !f.generics.is_empty() {
                continue;
            }
            if !needs_running(db, f) {
                continue;
            }
            let found = match m.target(func, None, &[]) {
                Ok(Target::Code(code)) => walk.code(&mut m, &code),
                Ok(_) => continue,
                Err(e) => walk.stopped(e),
            };
            walk.found.extend(found.into_iter().map(|f| f.finish()));
        }
        Rc::new(walk.found)
    }
}

/// Whether `f` has code that runs during compilation, or calls a function
/// that may.
fn needs_running(db: &Db, f: &Function) -> bool {
    let mut insts = f.blocks.iter().flat_map(|b| &b.insts);
    insts.any(|i| match &i.op {
        Op::Comptime(_) => true,
        op => callee(op)
            .is_some_and(|c| c.2.iter().any(|t| has_value(&pool(db), *t)) || runs_code(db, c.0)),
    }) || f.closures.iter().any(|c| needs_running(db, c))
}

/// The package of a function that the walk can go into for its own sake: a
/// function or a method of the program or of `std/sys`, or a trait's default
/// method. The rest of the standard library checks nothing of its callers.
fn walked(db: &Db, func: &FnRef) -> Option<Pkg> {
    let (pkg, module) = match func {
        FnRef::Item(i) | FnRef::TraitMethod { trait_: i, .. } => (i.pkg, i.module),
        FnRef::Method { imp, .. } => (imp.pkg, imp.module),
        _ => return None,
    };
    (pkg != Pkg::Std || is_sys(db, pkg, module)).then_some(pkg)
}

/// Whether `func` is one of the [`GenericsThatRun`] of its package.
fn runs_code(db: &Db, func: &FnRef) -> bool {
    walked(db, func).is_some_and(|pkg| {
        let all = db.get::<GenericsThatRun>(&pkg);
        !all.is_empty() && all.contains(func)
    })
}

/// Query: the generic functions and the default methods of traits of a
/// package that have code that runs during compilation, or call such a
/// function. Each of their copies is checked where it is called.
#[derive(Debug)]
pub struct GenericsThatRun;
impl Query for GenericsThatRun {
    type Key = Pkg;
    type Value = Rc<Vec<FnRef>>;
    const NAME: &'static str = "comptime_generics";

    fn execute(db: &Db, pkg: &Pkg) -> Self::Value {
        let mut found: Vec<FnRef> = Vec::new();
        // The functions that call others, until nothing changes.
        let mut callers: Vec<(FnRef, Vec<FnRef>)> = Vec::new();
        for (n, m) in db.get::<Modules>(pkg).modules.iter().enumerate() {
            if *pkg == Pkg::Std && !is_sys(db, *pkg, n as u32) {
                continue;
            }
            let written = m.files.iter().chain(&m.test_files);
            for file in generated::with_generated(db, written) {
                for (func, body) in &db.get::<ownck::OwnFile>(&file).bodies {
                    let Ok(f) = body else { continue };
                    // The type that implements a trait isn't one of the
                    // parameters of its methods.
                    let is_default = matches!(func, FnRef::TraitMethod { .. });
                    if walked(db, func).is_none() || f.generics.is_empty() && !is_default {
                        continue;
                    }
                    let mut calls = Vec::new();
                    if has_comptime(db, f, &mut calls) {
                        found.push(func.clone());
                    } else if !calls.is_empty() {
                        callers.push((func.clone(), calls));
                    }
                }
            }
        }
        loop {
            let runs = |c: &FnRef| match walked(db, c) {
                Some(p) if p == *pkg => found.contains(c),
                _ => runs_code(db, c),
            };
            let (more, rest): (Vec<_>, Vec<_>) =
                callers.into_iter().partition(|c| c.1.iter().any(runs));
            if more.is_empty() {
                return Rc::new(found);
            }
            found.extend(more.into_iter().map(|c| c.0));
            callers = rest;
        }
    }
}

/// Whether `f` itself has code that runs during compilation. If not, `calls`
/// gets the functions of the program that it calls.
fn has_comptime(db: &Db, f: &Function, calls: &mut Vec<FnRef>) -> bool {
    for i in f.blocks.iter().flat_map(|b| &b.insts) {
        match &i.op {
            Op::Comptime(_) => return true,
            op => calls.extend(
                callee(op)
                    .map(|c| c.0)
                    .filter(|c| walked(db, c).is_some())
                    .cloned(),
            ),
        }
    }
    f.closures.iter().any(|c| has_comptime(db, c, calls))
}

/// The function that an instruction calls, with its type arguments.
pub fn callee(op: &Op) -> Option<(&FnRef, Option<Ty>, &[Ty])> {
    let (Op::Call(callee, _) | Op::Project { callee, .. }) = op.inner() else {
        return None;
    };
    match &**callee {
        Callee::Fn {
            func,
            self_ty,
            targs,
        } => Some((func, *self_ty, targs)),
        _ => None,
    }
}

/// Whether a value is part of the type argument `ty`.
fn has_value(pool: &TyPool, ty: Ty) -> bool {
    match pool.kind(ty) {
        TyKind::Value(_) | TyKind::Later(_) => true,
        TyKind::Array(t, n) => has_value(pool, t) || has_value(pool, n),
        TyKind::Tuple(ts) | TyKind::Adt(_, ts) => ts.iter().any(|t| has_value(pool, *t)),
        _ => false,
    }
}

/// An error in a copy of a function, with the call that asked for the copy.
#[derive(Clone, Debug)]
struct InCopy {
    error: Box<Diagnostic>,
    call: Option<Span>,
    /// The function that it was checked in, with its values.
    of: Option<String>,
}

impl InCopy {
    /// The error at the outermost call.
    fn finish(self) -> Diagnostic {
        let (Some(call), Some(of)) = (self.call, self.of) else {
            return *self.error;
        };
        // A text that is wrong for its format is wrong for every caller.
        if self.error.id == Some(DiagId::Code(codes::E1308)) && self.error.primary.is_some() {
            return *self.error;
        }
        let mut d = (*self.error).clone();
        let at = d.primary.take();
        d.primary = Some(Label {
            span: call,
            message: String::new(),
        });
        if let Some(l) = at {
            d = d.secondary(l.span, "checked here");
        }
        d.note(format!("checked in {of}"))
    }
}

/// What is wrong with the `sys.Order` of a call: a load can't write, a store
/// can't read, and a fence without an order is nothing. Or with the alignment
/// for `sys.static_of`.
fn wrong_value(db: &Db, func: &FnRef, targs: &[Ty]) -> Option<String> {
    let FnRef::Item(i) = func else { return None };
    if &*i.name == "static_of" {
        let TyKind::Value(ConstVal::Int(n)) = pool(db).kind(*targs.last()?) else {
            return None;
        };
        let fits = (1..=4096).contains(&n) && n & (n - 1) == 0;
        return (!fits && is_sys(db, i.pkg, i.module)).then(|| {
            format!("`static_of` can't align memory to {n}: it takes a power of two up to 4096")
        });
    }
    if let "read_control" | "write_control" = &*i.name
        && is_sys(db, i.pkg, i.module)
    {
        return match (&*i.name, pool(db).kind(*targs.last()?)) {
            ("read_control", TyKind::Value(ConstVal::Int(0 | 2 | 3 | 4 | 8)))
            | ("write_control", TyKind::Value(ConstVal::Int(0 | 3 | 4 | 8))) => None,
            (name, TyKind::Value(ConstVal::Int(n))) => {
                let of = if name == "read_control" {
                    "0, 2, 3, 4 and 8"
                } else {
                    "0, 3, 4 and 8"
                };
                Some(format!(
                    "`{name}` can't use the register {n}: it takes {of}"
                ))
            }
            _ => None,
        };
    }
    let wrong: &[&str] = match &*i.name {
        "atomic_load" => &["Release", "AcquireRelease"],
        "atomic_store" => &["Acquire", "AcquireRelease"],
        "fence" | "compiler_fence" => &["Relaxed"],
        _ => return None,
    };
    let TyKind::Value(ConstVal::Variant(order, _)) = pool(db).kind(*targs.last()?) else {
        return None;
    };
    let is_wrong = is_sys(db, i.pkg, i.module) && wrong.contains(&&*order);
    is_wrong.then(|| format!("`{}` can't have the order `.{order}`", i.name))
}

/// A walk through the calls whose compile-time arguments are known.
#[derive(Default)]
struct Walk {
    found: Vec<Diagnostic>,
    /// What each copy has: nothing while it is being walked.
    done: Vec<(Rc<Code>, Vec<InCopy>)>,
    depth: usize,
}

impl Walk {
    fn stopped(&self, stop: Stop) -> Vec<InCopy> {
        match stop {
            Stop::Fault(Fault::Comptime(Some(error))) => vec![InCopy {
                error,
                call: None,
                of: None,
            }],
            // What isn't supported yet is reported when it runs.
            _ => Vec::new(),
        }
    }

    fn code(&mut self, m: &mut Machine, code: &Rc<Code>) -> Vec<InCopy> {
        if let Some((_, found)) = self.done.iter().find(|d| Rc::ptr_eq(&d.0, code)) {
            return found.clone();
        }
        let at = self.done.len();
        self.done.push((code.clone(), Vec::new()));
        self.depth += 1;
        let mut found = Vec::new();
        let live = match m.live_blocks(&code.f, &|n| code.closures.get(n as usize).cloned()) {
            Ok(live) => live,
            Err(e) => {
                found.extend(self.stopped(e));
                vec![false; code.f.blocks.len()]
            }
        };
        let blocks = code.f.blocks.iter().zip(live).filter(|b| b.1);
        for i in blocks.flat_map(|(b, _)| &b.insts) {
            // `[0; n]`, where only this copy knows `n`.
            let made = i.result.map(|r| pool(m.db).kind(code.f.values[r].ty));
            if let Some(TyKind::Array(_, n)) = made
                && let TyKind::Value(ConstVal::Int(n)) = pool(m.db).kind(n)
                && n < 0
            {
                let msg = format!("a length can't be negative, and this one is {n}");
                found.push(InCopy {
                    error: Box::new(Diagnostic::error(codes::E1302, i.span, msg)),
                    call: None,
                    of: None,
                });
                continue;
            }
            match &i.op {
                Op::Comptime(n) => {
                    if let Err(e) = m.comptime(&code.closures[*n as usize]) {
                        found.extend(self.stopped(e));
                    }
                }
                Op::MakeClosure(n, _) | Op::Spawn { body: n, .. } => {
                    found.extend(self.code(m, &code.closures[*n as usize]))
                }
                op => {
                    let Some((func, self_ty, targs)) = callee(op) else {
                        continue;
                    };
                    let known = targs.iter().any(|t| has_value(&pool(m.db), *t));
                    if !known && !runs_code(m.db, func) {
                        continue;
                    }
                    let inner = self.call(m, func, self_ty, targs, i.span);
                    found.extend(inner);
                }
            }
        }
        self.depth -= 1;
        self.done[at].1.clone_from(&found);
        found
    }

    fn call(
        &mut self,
        m: &mut Machine,
        func: &FnRef,
        self_ty: Option<Ty>,
        targs: &[Ty],
        span: Span,
    ) -> Vec<InCopy> {
        let name = sir::print::fn_name(m.db, func, Pkg::Local(0));
        let name = name.trim_start_matches(['~', '/', '.']).to_string();
        if self.depth > MAX_COPIES {
            let msg = format!("`{name}` needs more than {MAX_COPIES} copies of itself");
            let error =
                Diagnostic::error(codes::E1303, span, msg).help("end the calls with `if comptime`");
            return vec![InCopy {
                error: Box::new(error),
                call: None,
                of: None,
            }];
        }
        if let Some(msg) = wrong_value(m.db, func, targs) {
            return vec![InCopy {
                error: Box::new(Diagnostic::error(codes::E1302, span, msg)),
                call: None,
                of: None,
            }];
        }
        let found = match m.target(func, self_ty, targs) {
            Ok(Target::Code(code)) => {
                let std = code.std;
                let mut found = self.code(m, &code);
                if std {
                    // The place is of no use to the reader.
                    found.iter_mut().for_each(|f| f.error.primary = None);
                }
                found
            }
            Ok(_) => Vec::new(),
            Err(e) => self.stopped(e),
        };
        let values = || {
            let f = sir::declare(m.db, func)?;
            let all = f.generics.iter().zip(targs);
            let known = all.filter(|(_, t)| matches!(pool(m.db).kind(**t), TyKind::Value(_)));
            let known = known.map(|(g, t)| format!("{} = {}", g.name, types::display(m.db, *t)));
            Some(known.collect::<Vec<_>>().join(", "))
        };
        if found.is_empty() {
            return found;
        }
        let of = match values() {
            Some(v) if !v.is_empty() => format!("`{name}` with {v}"),
            _ => format!("`{name}`"),
        };
        let found = found.into_iter().map(|mut f| {
            f.call = Some(span);
            f.of.get_or_insert_with(|| of.clone());
            f
        });
        found.collect()
    }
}

/// Query: every error of the package number `n`, and what its lints find,
/// at the level that the package gives them: what `tsootr check` prints.
#[derive(Debug)]
pub struct PackageCheck;
impl Query for PackageCheck {
    type Key = u32;
    type Value = Rc<Vec<Diagnostic>>;
    const NAME: &'static str = "package_lints";

    fn execute(db: &Db, n: &u32) -> Self::Value {
        Rc::new(resolve::lints::apply(db, *n, &db.get::<PackageErrors>(n)))
    }
}

/// Query: every error of the package number `n`: those of
/// [`ownck::PackageCheck`], and, when it finds none, those of the code that
/// runs during compilation.
#[derive(Debug)]
struct PackageErrors;
impl Query for PackageErrors {
    type Key = u32;
    type Value = Rc<Vec<Diagnostic>>;
    const NAME: &'static str = "package_comptime";

    fn execute(db: &Db, n: &u32) -> Self::Value {
        let checked = db.get::<ownck::PackageCheck>(n);
        if checked.iter().any(Diagnostic::is_error) {
            return checked;
        }
        let mut found = running_errors(db, *n);
        if found.is_empty() {
            return checked;
        }
        found.extend(checked.iter().cloned());
        found.sort_by_key(|d| d.primary.as_ref().map(|l| (l.span.file, l.span.lo)));
        found.dedup();
        Rc::new(found)
    }
}

/// The errors of the code of the package number `n` that runs during
/// compilation. They say something only when the package has no other errors
/// that matter to that code.
pub fn running_errors(db: &Db, n: u32) -> Vec<Diagnostic> {
    let mut found = Vec::new();
    let pkg = Pkg::Local(n);
    let modules = db.get::<Modules>(&pkg);
    for m in &modules.modules {
        let written = m.files.iter().chain(&m.test_files);
        for file in generated::with_generated(db, written) {
            let all = db.get::<RunsInFile>(&file);
            found.extend(all.iter().map(|d| generated::place(db, d.clone())));
        }
    }
    for module in 0..modules.modules.len() as u32 {
        for i in &db.get::<ModuleItems>(&(pkg, module)).items {
            if i.decl.kind != ItemKind::Const {
                continue;
            }
            let item = ItemRef {
                pkg,
                module,
                name: i.decl.name.clone(),
            };
            if let Some(v) = const_value(db, &item)
                && let Err(Some(d)) = &v.0
            {
                found.push((**d).clone());
            }
        }
    }
    if found.is_empty() {
        for m in &modules.modules {
            for file in m.files.iter().chain(&m.test_files) {
                found.extend(generated::of(db, *file).unexplained.iter().cloned());
            }
        }
    }
    found
}
