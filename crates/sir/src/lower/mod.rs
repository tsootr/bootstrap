//! From the checked syntax tree to raw SIR.
//!
//! Lowering reads the syntax tree and the facts that the checker recorded
//! about it ([`types::Facts`]); it decides nothing about types or names. It
//! writes no copies, moves or drops: that is the ownership pass.
//!
//! - this file: the bodies of a file, scopes and the ways out of them;
//! - [`template`]: template literals;
//! - [`expr`]: statements, blocks, literals, operators, `if`;
//! - [`place`]: expressions that name storage, and indexing;
//! - [`call`]: calls, constructors, functions as values, strings;
//! - [`pat`]: `match`, `is`, and what patterns bind;
//! - [`fails`]: `try`, `catch`, `fail`, `??`, `?.`;
//! - [`closure`]: closures and what they capture;
//! - [`contract`]: contracts, clauses and invariants;
//! - [`loops`]: loops and `using`;
//! - [`tasks`]: `scope` and `spawn`.

mod assert;
mod call;
mod chain;
mod closure;
mod contract;
mod expr;
mod fails;
mod loops;
mod pat;
mod place;
mod tasks;
mod template;

use crate::builder::Builder;
use crate::declare::declare;
use crate::ir::*;
use base::source::{FileId, Span};
use closure::Capture;
use db::{Db, Query, StableHash, StableHasher};
use resolve::{ParseFile, Pkg};
use std::collections::HashMap;
use std::rc::Rc;
use syntax::{Element, Node, SyntaxKind as K};
use types::check::{before_body, is_expr_node};
use types::lower::prelude_item;
use types::shape::variants;
use types::{BodyFacts, Convention, Def, Facts, ItemRef, Ty, TyKind, TyPool, pool};

/// Why a body has no SIR yet: a part of the language that a later step of
/// the development plan brings.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Unsupported {
    pub what: String,
    pub span: Span,
}

/// The SIR of a body, or why there is none.
pub type Lowered = Result<Function, Unsupported>;

/// The bodies of a file, in the order of the source. A `subscript` gives
/// two functions.
#[derive(Clone, Debug)]
pub struct Bodies(pub Vec<(FnRef, Lowered)>);

/// Query: the raw SIR of every body of a file. Only for programs without
/// errors.
#[derive(Debug)]
pub struct LowerFile;
impl Query for LowerFile {
    type Key = FileId;
    type Value = Rc<Bodies>;
    const NAME: &'static str = "lower_file";

    fn execute(db: &Db, file: &FileId) -> Self::Value {
        Rc::new(Bodies(lower_file(db, *file)))
    }
}

/// The raw SIR of every body of a file, for a caller that changes it. The
/// answer isn't stored: [`LowerFile`] does that.
pub fn lower_file(db: &Db, file: FileId) -> Vec<(FnRef, Lowered)> {
    lower_bodies(db, file, &db.get::<BodyFacts>(&file))
}

/// The raw SIR of the bodies that `facts` is about.
pub fn lower_bodies(db: &Db, file: FileId, facts: &Facts) -> Vec<(FnRef, Lowered)> {
    let parsed = db.get::<ParseFile>(&file);
    let mut out = Vec::new();
    for body in &facts.bodies {
        let node = parsed.parse.node(body.node);
        let mut ids = vec![body.func.clone()];
        if let FnRef::Subscript { imp, index, .. } = body.func {
            ids.push(FnRef::Subscript {
                imp,
                index,
                mutable: true,
            });
        }
        for id in ids {
            // The facts of the whole file may not be known yet.
            let header = match id.undirected() {
                FnRef::At { file, node } => crate::declare::of_body(db, *file, *node, body),
                _ => declare(db, &id),
            };
            if let Some(f) = header {
                let checks = crate::declare::checks(db, &id, &f);
                let contract = node.kind() == K::CONTRACT_DECL;
                let around = match (checks.any(), contract) {
                    (true, _) => Some(FnRef::Checked(Rc::new(id.clone()))),
                    (_, true) => Some(FnRef::Why(Rc::new(id.clone()))),
                    _ => None,
                };
                let around = around.map(|a| {
                    let f = crate::declare::around(db, a.clone(), &f);
                    (a, lower_body(db, file, facts, node, f))
                });
                out.push((id, lower_body(db, file, facts, node, f)));
                out.extend(around);
            }
        }
    }
    out
}

impl PartialEq for Bodies {
    fn eq(&self, other: &Bodies) -> bool {
        db::fingerprint(self) == db::fingerprint(other)
    }
}

impl StableHash for Bodies {
    fn stable_hash(&self, h: &mut StableHasher) {
        db::write_hash(&self.0, h);
    }
}

fn lower_body(db: &Db, file: FileId, facts: &Facts, node: Node, f: Function) -> Lowered {
    let is_fn = matches!(
        node.kind(),
        K::FN_DECL | K::SUBSCRIPT_DECL | K::CONTRACT_DECL
    );
    let id = f.id.clone();
    if is_fn && !matches!(id, FnRef::Checked(_)) && !has_body(node) {
        return Ok(f);
    }
    let mut l = Lowerer::new(db, file, facts, f, HashMap::new());
    l.at(node);
    if crate::declare::is_drop(db, &id) {
        l.b.push(Op::CleansUp(true));
        l.enter(Entry::CleansUp, false);
    }
    match id {
        FnRef::Checked(of) => l.checked(node, &of),
        FnRef::Invariant(item) => l.invariant(node, &item),
        FnRef::Why(of) => l.why(node, &crate::declare::contract_name(db, &of)),
        _ => l.whole_body(node),
    }
    l.finish()
}

fn has_body(node: Node) -> bool {
    node.kind() == K::CONTRACT_DECL || types::builtins::has_body(node)
}

fn is_statement(n: Node) -> bool {
    is_expr_node(n)
        || matches!(
            n.kind(),
            K::LET_STMT | K::ASSIGN_STMT | K::EXPR_STMT | K::DEFER_STMT | K::GUARD_STMT
        )
}

fn exprs(node: Node) -> Vec<Node> {
    node.child_nodes().filter(|n| is_expr_node(*n)).collect()
}

fn has_token(node: Node, kind: K) -> bool {
    node.children()
        .any(|c| matches!(c, Element::Token(t) if t.kind() == kind))
}

/// The first identifier among the node's own tokens.
fn ident(node: Node) -> Option<syntax::Token> {
    node.children().find_map(|c| match c {
        Element::Token(t) if t.kind() == K::IDENT => Some(t),
        _ => None,
    })
}

/// The first token of the node that isn't a space or a comment.
fn op_token(node: Node) -> Option<syntax::Token> {
    node.children().find_map(|c| match c {
        Element::Token(t) if !t.kind().is_trivia() => Some(t),
        _ => None,
    })
}

fn child(node: Node, kind: K) -> Option<Node> {
    node.child_nodes().find(|n| n.kind() == kind)
}

/// What is undone when a scope is left, in the reverse order of the source.
#[derive(Clone, Debug)]
enum Entry<'t> {
    Local {
        name: Option<Rc<str>>,
        id: LocalId,
        /// A parameter that isn't owned lives as long as the function.
        lives_on: bool,
        /// Its value may have to be dropped.
        drops: bool,
    },
    Access(ValueId),
    Defer {
        node: Node<'t>,
        only_errors: bool,
    },
    /// The open `scope` with this number.
    Scope(usize),
    /// The body of a `drop`, which nothing stops.
    CleansUp,
}

#[derive(Clone, Debug)]
struct Scoped<'t> {
    entry: Entry<'t>,
    /// The cleanup block for a panic while this is the last entry.
    cleanup: Option<BlockId>,
}

#[derive(Clone, Debug)]
struct LoopCx {
    label: Option<Rc<str>>,
    /// The number of entries outside the loop's body.
    outside: usize,
    again: BlockId,
    done: BlockId,
    /// The type of the loop's value, passed to `done`.
    ty: Ty,
}

/// Where the error of a failing call goes.
#[derive(Clone, Debug)]
enum Handler<'t> {
    /// Out of the function. `node` has the conversions; `context` is the
    /// text of `try … context`.
    Leave {
        node: Node<'t>,
        context: Option<Node<'t>>,
    },
    /// To a block of this function, as a value of type `ty`.
    Catch {
        block: BlockId,
        ty: Ty,
        outside: usize,
    },
}

/// Where paths come together, with a value unless its type is `()`.
#[derive(Clone, Copy, Debug)]
struct Join {
    block: BlockId,
    ty: Ty,
}

struct Lowerer<'a, 't> {
    db: &'a Db,
    pool: Rc<TyPool>,
    file: FileId,
    facts: &'a Facts,
    b: Builder<'a>,
    entries: Vec<Scoped<'t>>,
    loops: Vec<LoopCx>,
    handlers: Vec<Handler<'t>>,
    /// The closures of chains that are used up in place.
    chained: std::collections::HashSet<u32>,
    /// The scopes of tasks around the code being lowered.
    scopes: Vec<tasks::ScopeCx>,
    /// For names and accesses that are part of another variable: its
    /// [`home`](Lowerer::home).
    homes: HashMap<Base, usize>,
    /// Expressions that were evaluated before, and the variables that have
    /// their values.
    given: Vec<(u32, LocalId)>,
    /// For the place of a matched `map[key]`, which has only the number of
    /// the entry: the place of the value.
    looked_up: HashMap<LocalId, Place>,
    /// The call whose value becomes a `Result` for an assertion.
    capturing: Option<u32>,
    /// In a closure, the variables of the function around it, the innermost
    /// last, and those it has used so far.
    outer: Vec<(Rc<str>, Ty)>,
    captured: Vec<Capture>,
    /// The local of each binding, by where it is written. Code that is
    /// lowered several times, such as a `defer`, uses the same locals.
    bound: HashMap<u32, LocalId>,
    ret: Ty,
    fails: Ty,
    /// Whether the body is the value of a constant or of a `comptime`
    /// expression. An error that leaves it is a panic, so it has no `Result`.
    constant: bool,
    /// The expressions whose own value is being computed, before it is read
    /// through a wrapper.
    bare: Vec<u32>,
    /// The argument that this function computes for a `comptime` parameter.
    computing: Option<u32>,
    /// The literal being built, before it is converted, and its type.
    building: Option<(u32, Ty)>,
    in_cleanup: bool,
    /// In a `subscript`, the names that a `yield` gives a part of.
    lent: Vec<Rc<str>>,
    /// The names of patterns for parts of a parameter that is only read.
    only_read: Vec<LocalId>,
    unsupported: Option<Unsupported>,
    span: Span,
    /// The call that is made to the [`FnRef::Why`] of its contract.
    why: Option<u32>,
}

impl<'a, 't> Lowerer<'a, 't> {
    fn new(
        db: &'a Db,
        file: FileId,
        facts: &'a Facts,
        f: Function,
        bound: HashMap<u32, LocalId>,
    ) -> Lowerer<'a, 't> {
        let (ret, mut fails, span) = (f.ret, f.fails, f.span);
        let constant = matches!(f.id, FnRef::Const(_) | FnRef::AssocConst { .. });
        if constant {
            fails = crate::declare::dyn_error(db);
        }
        let params: Vec<LocalId> = f.locals.indices().collect();
        let mut l = Lowerer {
            db,
            pool: pool(db),
            file,
            facts,
            b: Builder::new(db, f),
            entries: Vec::new(),
            loops: Vec::new(),
            handlers: Vec::new(),
            chained: Default::default(),
            scopes: Vec::new(),
            homes: HashMap::new(),
            given: Vec::new(),
            looked_up: HashMap::new(),
            capturing: None,
            outer: Vec::new(),
            captured: Vec::new(),
            bound,
            ret,
            fails,
            constant,
            bare: Vec::new(),
            computing: None,
            building: None,
            in_cleanup: false,
            lent: Vec::new(),
            only_read: Vec::new(),
            unsupported: None,
            span,
            why: None,
        };
        l.b.set_span(span);
        for id in params {
            let p = &l.b.function().locals[id];
            let (name, ty) = (p.name.clone(), p.ty);
            let drops = p.param == Some(Convention::Own) && !l.is_plain(ty);
            let entry = Entry::Local {
                name,
                id,
                lives_on: !drops,
                drops,
            };
            l.enter(entry, drops);
        }
        l
    }

    fn is_plain(&self, ty: Ty) -> bool {
        types::shape::is_plain(self.db, ty, &self.b.function().bounds)
    }

    /// Whether values of `ty` are copied implicitly.
    fn is_cheap(&self, ty: Ty) -> bool {
        let bounds = &self.b.function().bounds;
        self.is_plain(ty) || types::shape::is_counted(self.db, ty, bounds)
    }

    fn whole_body(&mut self, node: Node<'t>) {
        match node.kind() {
            K::FN_DECL | K::SUBSCRIPT_DECL | K::DERIVE_DECL => self.fn_body(node),
            K::CONTRACT_DECL => self.contract(node),
            K::TEST_DECL => self.test(node),
            K::SOURCE_FILE => {
                let stmts: Vec<Node> = node.child_nodes().filter(|n| is_statement(*n)).collect();
                self.statements(&stmts, Ty::UNIT);
                let v = self.b.unit();
                self.return_value(v);
            }
            _ => self.value_body(node),
        }
    }

    fn finish(mut self) -> Lowered {
        if let Some(u) = self.unsupported {
            return Err(u);
        }
        self.b.prune();
        Ok(self.b.finish(Stage::Raw))
    }

    fn fn_body(&mut self, node: Node<'t>) {
        let block = child(node, K::BLOCK);
        let expr = child(node, K::FN_BODY).and_then(|b| exprs(b).first().copied());
        if node.kind() == K::SUBSCRIPT_DECL {
            pat::lent_names(node, &mut self.lent);
            // It lends its result with `yield`, and returns nothing.
            self.ret = Ty::UNIT;
        }
        if let Some(e) = block.or(expr) {
            let v = self.expr(e, self.ret);
            self.return_value(v);
        }
    }

    fn value_body(&mut self, e: Node<'t>) {
        let v = self.expr(e, self.ret);
        self.return_value(v);
    }

    /// `test "name" { … }`, and a test that runs for each value of a table.
    fn test(&mut self, node: Node<'t>) {
        let body = node.child_nodes().filter(|n| n.kind() == K::BLOCK).last();
        let pat = node.child_nodes().find(|n| types::check::is_pat_node(*n));
        let table = before_body(node).first().copied();
        match (pat, table, body) {
            (Some(p), Some(g), Some(b)) if types::tests::is_property(self.db, self.facts, g) => {
                self.property(node, types::tests::input_pattern(p), g, b);
            }
            (Some(p), Some(t), Some(b)) => self.for_each(node, p, t, b),
            (_, _, Some(b)) => {
                self.block(b, Ty::UNIT);
            }
            _ => {}
        }
        let v = self.b.unit();
        self.return_value(v);
    }

    // ---- What is known ------------------------------------------------------

    fn span_of(&self, n: Node) -> Span {
        let (lo, hi) = n.range();
        Span::new(self.file, lo, hi)
    }

    /// The instructions that follow come from `n`.
    fn at(&mut self, n: Node) {
        self.span = self.span_of(n);
        self.b.set_span(self.span);
    }

    /// The body can't be lowered yet. Lowering goes on, so that the rest
    /// needs no special case, and its result is thrown away.
    fn missing(&mut self, n: Node, what: impl Into<String>) {
        if self.unsupported.is_none() {
            self.unsupported = Some(Unsupported {
                what: what.into(),
                span: self.span_of(n),
            });
        }
    }

    /// Through how many of `SinglePtr`, `SharedPtr` and `SyncSharedPtr` the value of `n` is read.
    fn through(&self, n: Node) -> u32 {
        let n = expr::strip(n);
        // For `x?.f`, the fact is about the value inside the `Option`.
        let other = n.kind() == K::OPT_FIELD_EXPR;
        match self.facts.through.is_empty() || other || self.bare.contains(&n.id()) {
            true => 0,
            false => self.facts.through(n),
        }
    }

    /// The type of an expression, as its context reads it.
    fn ty(&mut self, n: Node) -> Ty {
        if let Some((_, t)) = self.building.filter(|b| b.0 == n.id()) {
            return self.known(n, t);
        }
        let mut t = self.facts.ty(n).unwrap_or(Ty::ERROR);
        for _ in 0..self.through(n) {
            t = types::shape::wrapped(self.db, t).unwrap_or(Ty::ERROR);
        }
        self.known(n, t)
    }

    /// `t`, which the checker must have found out completely.
    fn known(&mut self, n: Node, t: Ty) -> Ty {
        if self.pool.is_open(t) {
            self.missing(n, "an expression whose type isn't known");
        }
        t
    }

    /// The item `name` of the prelude.
    fn prelude(&self, name: &str) -> Option<ItemRef> {
        prelude_item(self.db, name).map(|(i, _)| i)
    }

    /// The arguments of `ty` when it is the prelude type `name`.
    fn as_prelude(&self, ty: Ty, name: &str) -> Option<Rc<[Ty]>> {
        match self.pool.kind(ty) {
            TyKind::Adt(i, args) if i.pkg == Pkg::Std && &*i.name == name => Some(args),
            _ => None,
        }
    }

    fn prelude_ty(&self, name: &str, args: &[Ty]) -> Ty {
        types::shape::prelude_ty(self.db, name, args).unwrap_or(Ty::ERROR)
    }

    /// The number of the variant `name` of `ty`.
    fn variant_no(&self, ty: Ty, name: &str) -> u32 {
        let all = variants(self.db, ty).unwrap_or_default();
        all.iter().position(|v| &*v.0 == name).unwrap_or(0) as u32
    }

    // ---- Paths --------------------------------------------------------------

    fn join(&mut self, ty: Ty) -> Join {
        let block = self.b.new_block();
        if ty != Ty::UNIT && ty != Ty::NEVER {
            self.b.block_param(block, ty);
        }
        Join { block, ty }
    }

    /// Goes to the join with `v`, a value of its type.
    fn give(&mut self, j: Join, v: ValueId) {
        let args = match j.ty {
            Ty::UNIT | Ty::NEVER => vec![],
            _ => vec![v],
        };
        self.b.goto(j.block, args);
    }

    /// Goes on at the join; returns the value given.
    fn land(&mut self, j: Join) -> ValueId {
        self.b.switch_to(j.block);
        if j.ty == Ty::NEVER {
            self.b.end(Term::Unreachable);
        }
        match self.b.function().blocks[j.block].params.first() {
            Some(v) => *v,
            None => self.b.unit(),
        }
    }

    // ---- Scopes -------------------------------------------------------------

    /// Starts a scope: what is added from here on is undone by `close`.
    fn open(&self) -> usize {
        self.entries.len()
    }

    fn close(&mut self, mark: usize) {
        self.leave(mark, false);
        self.entries.truncate(mark);
        self.set_cleanup();
    }

    /// Runs `f` in a scope of its own.
    fn scoped<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let mark = self.open();
        let v = f(self);
        self.close(mark);
        v
    }

    /// Writes what leaving every scope down to `mark` does, on this path
    /// only: the scopes stay open for the code that follows in the source.
    fn leave(&mut self, mark: usize, with_error: bool) {
        for i in (mark..self.entries.len()).rev() {
            if self.b.ended() {
                break;
            }
            // A panic in here must not undo this entry again.
            // Neither is there a way out of the code that runs after one.
            let outer = i.checked_sub(1).and_then(|i| self.entries[i].cleanup);
            self.b.set_cleanup(outer.filter(|_| !self.in_cleanup));
            self.undo(i, with_error);
        }
        self.set_cleanup();
    }

    fn undo(&mut self, i: usize, with_error: bool) {
        match self.entries[i].entry.clone() {
            Entry::Local { lives_on: true, .. } => {}
            Entry::Local { id, drops, .. } => {
                if !drops {
                    self.b.set_cleanup(None);
                }
                self.b.push(Op::Dead(id));
            }
            Entry::Access(v) => self.b.end_access(v),
            Entry::Scope(i) => self.leave_scope(i, with_error),
            Entry::CleansUp => self.b.push(Op::CleansUp(false)),
            Entry::Defer { node, only_errors } => {
                if with_error || !only_errors {
                    // The action sees what was declared before it.
                    let inner = self.entries.split_off(i);
                    let loops = std::mem::take(&mut self.loops);
                    let handlers = std::mem::take(&mut self.handlers);
                    // Each copy of the action has variables of its own.
                    let bound = std::mem::take(&mut self.bound);
                    let span = self.span;
                    if let Some(e) = exprs(node).first() {
                        self.at(*e);
                    }
                    self.b.push(Op::CleansUp(true));
                    for e in exprs(node) {
                        self.discard(e);
                    }
                    self.span = span;
                    self.b.set_span(span);
                    if !self.b.ended() {
                        self.b.push(Op::CleansUp(false));
                    }
                    self.loops = loops;
                    self.handlers = handlers;
                    self.bound = bound;
                    self.entries.truncate(i);
                    self.entries.extend(inner);
                }
            }
        }
    }

    /// Ends the accesses of the entries from `from` on, on this path. The
    /// others stay in scope.
    fn end_accesses(&mut self, from: usize) {
        let first = self.entries[from..]
            .iter()
            .position(|e| matches!(e.entry, Entry::Access(_)));
        let Some(first) = first.filter(|_| !self.b.ended()) else {
            return;
        };
        // Their cleanup blocks would end the accesses again.
        let rest = self.entries.split_off(from + first);
        self.set_cleanup();
        let mut others = Vec::new();
        for e in rest.into_iter().rev() {
            match e.entry {
                Entry::Access(v) => self.b.end_access(v),
                other => others.push(other),
            }
        }
        for e in others.into_iter().rev() {
            let drops = matches!(e, Entry::Local { drops: true, .. });
            self.enter(e, drops);
        }
    }

    fn set_cleanup(&mut self) {
        let block = self.entries.last().and_then(|e| e.cleanup);
        self.b.set_cleanup(block.filter(|_| !self.in_cleanup));
    }

    /// Adds an entry. `runs_code` says whether undoing it matters even when
    /// a panic leaves the function.
    fn enter(&mut self, entry: Entry<'t>, runs_code: bool) {
        let before = self.entries.last().and_then(|e| e.cleanup);
        let quiet = matches!(
            entry,
            Entry::Local { drops: false, .. }
                | Entry::CleansUp
                | Entry::Defer {
                    only_errors: true,
                    ..
                }
        );
        self.entries.push(Scoped {
            entry,
            cleanup: before,
        });
        if !quiet && !self.in_cleanup && (runs_code || before.is_some()) {
            let block = self.cleanup_block(before);
            self.entries.last_mut().expect("just added").cleanup = Some(block);
        }
        self.set_cleanup();
    }

    /// The block that undoes the last entry after a panic, and goes on with
    /// `next`, which undoes those before it.
    fn cleanup_block(&mut self, next: Option<BlockId>) -> BlockId {
        let current = self.b.current();
        let block = self.b.new_cleanup();
        self.b.switch_to(block);
        self.in_cleanup = true;
        self.b.set_in_cleanup(true);
        self.b.set_cleanup(None);
        let last = self.entries.len() - 1;
        self.undo(last, false);
        match next {
            Some(b) => self.b.goto(b, Vec::new()),
            None => {
                for i in (0..last).rev() {
                    if let Entry::Access(v) = self.entries[i].entry {
                        self.b.end_access(v);
                    }
                }
                self.b.end(Term::Resume);
            }
        }
        self.b.set_in_cleanup(false);
        self.in_cleanup = false;
        self.b.switch_to(current);
        block
    }

    /// The local of the variable whose name is written at `lo`.
    fn variable(&mut self, name: &str, ty: Ty, mutable: bool, lo: u32) -> LocalId {
        if let Some(id) = self.bound.get(&lo) {
            return *id;
        }
        let id = self.b.local(Some(name), ty, mutable);
        self.bound.insert(lo, id);
        id
    }

    /// A variable of the program, which lives until its scope is closed.
    /// `lo` is where its name is written.
    fn declare(&mut self, name: &str, ty: Ty, mutable: bool, lo: u32) -> LocalId {
        let id = self.variable(name, ty, mutable, lo);
        self.start(id, Some(name.into()), true);
        id
    }

    /// Starts the scope of a variable. One that only names a part of a value
    /// doesn't own it.
    fn start(&mut self, id: LocalId, name: Option<Rc<str>>, owns: bool) {
        let drops = owns && !self.is_plain(self.b.function().locals[id].ty);
        self.b.push(Op::Live(id));
        let entry = Entry::Local {
            name,
            id,
            lives_on: false,
            drops,
        };
        self.enter(entry, drops);
    }

    /// A temporary that holds `v` until the scope is closed.
    fn temp(&mut self, v: ValueId) -> LocalId {
        let ty = self.b.value_ty(v);
        let id = self.b.local(None, ty, true);
        self.start(id, None, true);
        self.b.store(Store::Any, id, v);
        id
    }

    /// Opens an access that the scope closes.
    fn hold(&mut self, access: ValueId, runs_code: bool) {
        self.enter(Entry::Access(access), runs_code);
    }

    // ---- Leaving the function -----------------------------------------------

    fn return_value(&mut self, v: ValueId) {
        self.leave(0, false);
        let v = self.wrap_result("ok", v);
        self.b.end(Term::Return(v));
    }

    fn return_error(&mut self, e: ValueId) {
        if self.constant {
            self.prelude_call("constant_failed", &[], vec![Arg::Own(e)], Ty::NEVER);
            self.b.end(Term::Unreachable);
            return;
        }
        self.leave(0, true);
        let v = self.wrap_result("err", e);
        self.b.end(Term::Return(v));
    }

    /// The result of a function that can fail is a `Result`.
    fn wrap_result(&mut self, variant: &str, v: ValueId) -> ValueId {
        if self.fails == Ty::NEVER || self.constant {
            return v;
        }
        let ty = self.b.function().result;
        let n = self.variant_no(ty, variant);
        self.b.push_value(Op::MakeVariant(n, vec![v]), ty)
    }

    /// What a name refers to, when it isn't a variable.
    fn def(&self, n: Node) -> Option<&'a Def> {
        self.facts.def(n)
    }
}
