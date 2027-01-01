//! Checking the body of a function: the type of every expression, the
//! scopes of local names, patterns and the exhaustiveness of `match`
//! (`https://github.com/tsootr/reference/blob/main/expressions.md`, `https://github.com/tsootr/reference/blob/main/names-and-bindings.md`).
//!
//! The checker is bidirectional: an expression is checked against the type
//! its context expects when there is one, and its type is inferred
//! otherwise, with inference variables for what isn't known yet
//! ([`Infer`]). What later steps check (failures, traits and their methods,
//! closures, capabilities) gets the error type here, which agrees with
//! everything, so that no error is reported where this step can't be sure.

pub mod assert;
mod caps;
mod closure;
mod contracts;
mod exhaust;
mod expr;
pub(crate) use expr::hidden_item;
pub use expr::is_none;
pub mod facts;
mod fails;
mod methods;
mod near;
mod numbers;
mod ops;
mod pat;
mod solve;
mod tasks;
mod template;
mod through;
mod undecided;
pub(crate) use caps::InImpl;
pub(crate) use expr::{exprs, op_token};
pub(crate) use pat::variant_index;
pub(crate) use solve::{Answer, HasAssoc};
pub use tasks::{holds_task, racers, select_arms, select_call, select_operation, spawn_parts};
pub(crate) use tasks::{is_one_task, second_class};

use crate::infer::{Infer, VarKind};
use crate::lower::{Lower, is_type_node, type_child};
use crate::signature::{FnSig, Receiver};
use crate::ty::{ItemRef, Ty, TyKind, display};
use base::diag::{Code, Diagnostic, codes};
use base::source::{FileId, Span};
use db::Db;
use resolve::{Pkg, Vis};
use std::rc::Rc;
use syntax::{Element, Node, SyntaxKind, Token};

pub use pat::{Binding, Ctor, Pat, Way, apart, range_ends};

/// How a local name was declared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalKind {
    Val,
    Mut,
    /// A parameter, with its convention: `mut` and `own` parameters can be
    /// reassigned.
    Param(bool),
    /// A loop variable: never reassigned.
    LoopVar,
    /// A `comptime` parameter: a constant.
    Comptime,
    /// A function declared inside the body.
    Fn,
    /// What a contract or a clause looks at: it can't change it.
    Frozen,
    /// A name in a pattern of `match`, `is` or `catch`. The value says
    /// whether `mut` before it is enough to change it: otherwise the value
    /// is only looked at, and also needs `&`.
    Part(bool),
    /// A `val` declared with a type and no value: it is assigned later,
    /// once on every path. Paths are checked from phase 3 on.
    Deferred,
}

/// A name declared in a body.
#[derive(Clone, Debug)]
pub struct Local {
    pub name: Rc<str>,
    pub ty: Ty,
    pub kind: LocalKind,
    pub span: Span,
    /// The signature, for a nested function.
    pub sig: Option<Rc<FnSig>>,
    /// The node that declares a nested function.
    pub at: u32,
}

impl Local {
    fn assignable(&self) -> bool {
        matches!(self.kind, LocalKind::Mut | LocalKind::Param(true))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoopKind {
    Loop,
    For,
    While,
    /// Not a loop: a `defer`, which no `break` can leave.
    Defer,
    /// Not a loop: an expression that isn't the body of a function, which no
    /// `return` can leave. What it is, for the message.
    Value(&'static str),
}

#[derive(Debug)]
pub(crate) struct LoopCtx {
    pub(crate) label: Option<Rc<str>>,
    kind: LoopKind,
    /// The type of the `break value` expressions of a `loop`.
    break_ty: Option<Ty>,
}

impl LoopCtx {
    fn is_defer(&self) -> bool {
        self.kind == LoopKind::Defer
    }

    fn is_loop(&self) -> bool {
        !matches!(self.kind, LoopKind::Defer | LoopKind::Value(_))
    }
}

/// The result of checking one body.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct BodyResult {
    pub diagnostics: Vec<Diagnostic>,
    /// Every name bound in the body, with its type, in order: for tests and
    /// tools.
    pub bindings: Vec<(Rc<str>, Span, Ty)>,
    /// What lowering needs to know, shared with [`BodyFacts`](crate::BodyFacts).
    pub facts: Rc<facts::Facts>,
}

db::stable_hash_fields!(BodyResult {
    diagnostics,
    bindings,
    facts
});

/// The checker of one body.
pub struct Checker<'a> {
    pub(crate) db: &'a Db,
    pub(crate) lower: Lower<'a>,
    pub(crate) infer: Infer<'a>,
    pub(crate) scopes: Vec<Vec<Local>>,
    /// Locals whose block has ended, for `E0121`.
    gone: Vec<(Rc<str>, Span)>,
    /// Locals of the blocks around, declared at or after the statement that
    /// is being checked, for `E0121`.
    coming: Vec<(Rc<str>, Span)>,
    pub(crate) ret: Ty,
    pub(crate) loops: Vec<LoopCtx>,
    pub(crate) diags: Vec<Diagnostic>,
    bindings: Vec<(Rc<str>, Span, Ty)>,
    /// The bounds in scope: a type parameter, or `Self`, and a trait it
    /// implements.
    pub(crate) bounds: Vec<(Ty, Ty)>,
    /// Requirements to check again at the end of the body.
    pub(crate) pending: Vec<solve::Obligation>,
    /// Types that something else may still decide, each with its default: the
    /// type arguments of calls, and `Never` where a value of that type stands.
    pub(crate) defaults: Vec<(Ty, Ty)>,
    /// The bounds of the calls whose arguments are being checked: the type of
    /// an argument, and what it must implement.
    pub(crate) hints: Vec<(Ty, Ty)>,
    /// The functions named through their trait: the trait, the function, the
    /// type that has it, and where.
    pub(crate) by_trait: Vec<(ItemRef, FnSig, Ty, Span)>,
    /// The members found through a trait with type arguments, which later
    /// uses may decide.
    pub(crate) chosen: Vec<solve::Chosen>,
    /// Associated types of types that aren't known yet.
    pub(crate) projections: Vec<solve::Projection>,
    /// The format specifiers and the types of their values, checked at the
    /// end: the type of a literal is known then.
    pub(crate) specs: Vec<(Ty, crate::format::FormatSpec, Span)>,
    /// The template literals, whose values are looked at at the end too.
    pub(crate) templates: Vec<template::Template>,
    pub(crate) scope_traits: Option<Rc<Vec<ItemRef>>>,
    /// Failing calls not yet marked or handled.
    pub(crate) raised: Vec<fails::Raised>,
    /// Where `try` and `fail` send errors.
    pub(crate) sink: fails::Sink,
    /// The name of the function being checked, for messages.
    pub(crate) fn_name: Rc<str>,
    /// Set while checking the arguments of `Result.of` and the `expect…`
    /// functions: a closure there captures its failures.
    pub(crate) capturing: bool,
    /// The arguments are those of an assertion.
    pub(crate) captures: bool,
    /// The body belongs to a test, which can use assertions.
    pub(crate) asserts: bool,
    /// The types of the values that statements throw away: `()` where nothing
    /// else decides them.
    thrown: Vec<Ty>,
    /// A call has an error type that isn't known, because of another error.
    pub(crate) lost_error: bool,
    /// The labels of the loops around the closures being checked, for
    /// `E0215`.
    pub(crate) outer_labels: Vec<Rc<str>>,
    /// The variables of the scopes before this one can't be used: a capture
    /// list says what its closure sees.
    pub(crate) hidden: usize,
    /// The variables of the scopes before this one have no value yet: they
    /// are outside of a `comptime` expression.
    pub(crate) running: usize,
    /// The code being checked runs only during compilation.
    pub(crate) compiling: bool,
    /// The attributes that the derive being checked declares.
    pub(crate) derive: Option<Rc<Vec<crate::derives::Declared>>>,
    /// The capabilities the code being checked holds.
    pub(crate) caps: Vec<ItemRef>,
    pub(crate) cap_owner: caps::CapOwner,
    /// The capabilities whose implementation is that of the system.
    pub(crate) real: Vec<ItemRef>,
    /// The trait `impl` around a method.
    pub(crate) in_impl: Option<caps::InImpl>,
    /// Set for `main`, which holds every standard capability.
    is_main: bool,
    /// Set inside a contract or a clause: what it is, for `E1701`.
    pub(crate) contract_ctx: Option<Rc<str>>,
    /// Set inside an `ensures` clause, where `old(…)` is allowed: the number
    /// of scopes that `old(…)` sees.
    pub(crate) in_ensures: Option<usize>,
    /// Set inside `old(…)`.
    pub(crate) in_old: bool,
    /// The associated types that are being looked up, each for the one
    /// before it.
    pub(crate) finding: Vec<Ty>,
    /// One of them needs itself: an error at its declaration (`E0216`).
    pub(crate) endless: bool,
    /// The last effect reported with `E1701`.
    pub(crate) reported_effect: Option<Span>,
    /// What was found out, when it is recorded.
    pub(crate) facts: Option<Box<facts::Facts>>,
    /// The failures whose error type isn't known yet.
    pub(crate) waiting: Vec<fails::Waiting>,
    /// What had an open type when it was checked.
    pub(crate) open: Vec<undecided::Open>,
    /// The types noted in the arms of a `catch` that has nothing to catch,
    /// by their position in the facts. The names there have none, which is
    /// no error.
    pub(crate) idle: Vec<std::ops::Range<usize>>,
    /// The whole number literals.
    pub(crate) numbers: Vec<numbers::Number>,
    /// Numbers with a fraction, and durations, for the same check.
    pub(crate) fractions: Vec<numbers::Fraction>,
    /// Operands of the operators on bits.
    pub(crate) wholes: Vec<numbers::Whole>,
    /// What the last lookup found, for `resolve` to record.
    pub(crate) noted: Option<facts::Def>,
    /// The expressions that name a constant.
    pub(crate) constants: Vec<u32>,
    /// The expressions read through a wrapper: the node, how many wrappers,
    /// and the first of them that is `SharedPtr` or `SyncSharedPtr`.
    pub(crate) through: Vec<(u32, u32, Option<Ty>)>,
    /// The `SharedPtr` or `SyncSharedPtr` that the last patterns looked into.
    pub(crate) matched_shared: Option<Ty>,
    /// Whether a pattern was taken as one for every value, only because the
    /// checker knows too little about it.
    pub(crate) guessed: bool,
    /// Whether the pattern is one that tests a value, as in `match`.
    pub(crate) tests_value: bool,
    pub(crate) pat_use: pat::PatUse,
    /// Whether a name with `mut` in the pattern changes the matched place.
    pub(crate) in_place: bool,
    /// The expressions `x[…]` that give a new value, and not a part of `x`.
    pub(crate) computed: Vec<u32>,
    /// The values whose field is read here, by their node, and can't be
    /// changed: outside the package of a `readonly` struct. With the field
    /// and the struct for the message.
    pub(crate) kept: Vec<(u32, String, Rc<str>)>,
    /// The range between the `[` and `]` that is checked next.
    pub(crate) open_range: Option<u32>,
    /// The call of `comptime.embed_file`.
    pub(crate) embed: Option<u32>,
    /// The pattern for the key in `for mut (key, value) in map`: its names
    /// can't change.
    pub(crate) key_pat: Option<(u32, u32)>,
    /// The pattern is that of a `for` loop.
    pub(crate) in_for: bool,
    /// The place that an assignment writes: `map[key]` there reads nothing.
    pub(crate) written: Option<(u32, u32)>,
    /// The value that a pattern or `?.` only looks at: `map[key]` there is
    /// the entry in its place, and not a copy.
    pub(crate) looked_at: Option<(u32, u32)>,
    /// The type of the values, when `looked_at` is a `map[key]`.
    pub(crate) entry: Option<Ty>,
    /// Whether the last method found takes its receiver `own`.
    pub(crate) takes_receiver: bool,
    /// In the body of a `subscript`, where `yield` is allowed, the type of
    /// what it yields.
    pub(crate) in_subscript: Option<Ty>,
    /// The scopes of tasks around the code being checked, and how many of
    /// them are outside the current body.
    pub(crate) tasks: Vec<tasks::ScopeCx>,
    pub(crate) own_tasks: usize,
    /// The `spawn` expressions that the block of the function surely joins.
    pub(crate) joined: Vec<u32>,
    /// The operand of the `try` or `catch` being checked, when it is a scope.
    pub(crate) handled: Option<u32>,
    /// The body has a scope, a task or a `Spawner`.
    pub(crate) saw_task: bool,
}

impl std::fmt::Debug for Checker<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Checker").finish()
    }
}

impl<'a> Checker<'a> {
    /// A checker for a body in `file`.
    pub fn new(db: &'a Db, file: FileId) -> Self {
        let lower = Lower::in_body(db, file);
        let infer = Infer::new(db);
        Checker {
            db,
            lower,
            infer,
            scopes: vec![Vec::new()],
            gone: Vec::new(),
            coming: Vec::new(),
            ret: Ty::UNIT,
            loops: Vec::new(),
            diags: Vec::new(),
            bindings: Vec::new(),
            bounds: Vec::new(),
            pending: Vec::new(),
            defaults: Vec::new(),
            hints: Vec::new(),
            by_trait: Vec::new(),
            chosen: Vec::new(),
            projections: Vec::new(),
            specs: Vec::new(),
            templates: Vec::new(),
            scope_traits: None,
            raised: Vec::new(),
            sink: fails::Sink::Set(Ty::ERROR),
            fn_name: "".into(),
            capturing: false,
            captures: false,
            asserts: false,
            thrown: Vec::new(),
            lost_error: false,
            outer_labels: Vec::new(),
            hidden: 0,
            running: 0,
            compiling: false,
            derive: None,
            caps: Vec::new(),
            cap_owner: caps::CapOwner::Fn("this value".into()),
            real: Vec::new(),
            in_impl: None,
            is_main: false,
            contract_ctx: None,
            in_ensures: None,
            in_old: false,
            finding: Vec::new(),
            endless: false,
            reported_effect: None,
            facts: None,
            waiting: Vec::new(),
            open: Vec::new(),
            idle: Vec::new(),
            numbers: Vec::new(),
            fractions: Vec::new(),
            wholes: Vec::new(),
            noted: None,
            constants: Vec::new(),
            through: Vec::new(),
            matched_shared: None,
            guessed: false,
            tests_value: false,
            pat_use: pat::PatUse::After,
            in_place: false,
            computed: Vec::new(),
            kept: Vec::new(),
            open_range: None,
            embed: None,
            key_pat: None,
            in_for: false,
            written: None,
            looked_at: None,
            entry: None,
            takes_receiver: false,
            in_subscript: None,
            tasks: Vec::new(),
            own_tasks: 0,
            joined: Vec::new(),
            handled: None,
            saw_task: false,
        }
    }

    /// Makes the functions of an enclosing `test group` visible.
    pub fn with_group_fns(mut self, fns: &[(Rc<FnSig>, u32)]) -> Self {
        self.asserts = true;
        for (sig, node) in fns {
            let ty = sig.value_ty(&self.infer.pool, |t| t);
            self.scopes[0].push(Local {
                name: sig.name.clone(),
                ty,
                kind: LocalKind::Fn,
                span: sig.name_span,
                sig: Some(sig.clone()),
                at: *node,
            });
        }
        self
    }

    /// Checks a function body against its signature. `generics` are the
    /// type parameters in scope from an enclosing `impl` or trait, `self_ty`
    /// the type of `self`.
    pub fn check_fn(
        mut self,
        sig: &FnSig,
        node: Node,
        generics: &[Rc<str>],
        self_ty: Option<Ty>,
    ) -> BodyResult {
        self.lower.generics.extend(generics.iter().cloned());
        self.lower
            .generics
            .extend(sig.generics.iter().map(|g| g.name.clone()));
        self.lower.self_ty = self_ty;
        let own = Self::bounds_of(&sig.generics, &sig.wheres, &self.infer.pool);
        self.learn(own);
        self.fn_body(sig, node, self_ty);
        self.finish()
    }

    /// Checks the body of a `subscript`: it yields a part of `self`, of the
    /// declared type, and returns nothing.
    pub fn check_subscript(
        mut self,
        sig: &FnSig,
        node: Node,
        generics: &[Rc<str>],
        self_ty: Option<Ty>,
    ) -> BodyResult {
        self.lower.generics.extend(generics.iter().cloned());
        self.lower.self_ty = self_ty;
        self.in_subscript = Some(sig.ret);
        self.fn_body(sig, node, self_ty);
        self.finish()
    }

    /// `yield place`.
    pub(crate) fn yield_expr(&mut self, node: Node) -> Ty {
        let span = self.span(node);
        let place = node.child_nodes().find(|n| expr::is_expr(n.kind()));
        let Some(lent) = self.in_subscript else {
            if let Some(e) = place {
                self.expr(e, None);
            }
            return self.err(
                base::diag::codes::E0212,
                span,
                "`yield` outside the body of a `subscript`",
            );
        };
        if let Some(e) = place {
            let (t, entry) = self.look_at(e);
            let espan = self.span(e);
            // The place itself is lent, so its type can't be converted.
            if !self.infer.unify(t, lent) {
                let msg = format!("expected {}, found {}", self.show(lent), self.show(t));
                self.err(base::diag::codes::E0201, espan, msg);
            } else if place_root(e).is_none() || self.constant_in(e).is_some() {
                self.push(
                    Diagnostic::error(
                        base::diag::codes::E0212,
                        espan,
                        "`yield` needs a part of a value, such as `self.items[i]`",
                    )
                    .help("a computed value has no place to lend: use a method instead"),
                );
            } else if entry.is_some() {
                let msg = "`yield` needs a part of a value, and the entry of a map may be missing";
                let d = Diagnostic::error(base::diag::codes::E0212, espan, msg);
                self.push(d.help("match it, and yield the name in `some(v)`"));
            } else if self.computed_in(e).is_some() {
                self.push(
                    Diagnostic::error(
                        base::diag::codes::E0212,
                        espan,
                        "`yield` needs a part of a value, and this `[…]` gives a new one",
                    )
                    .help("a computed value has no place to lend: use a method instead"),
                );
            } else {
                self.check_lent(e);
            }
        }
        Ty::UNIT
    }

    /// `E0212`: what `yield` gives is in a value of the caller, so a
    /// variable of the `subscript` can't be.
    fn check_lent(&mut self, place: Node) {
        let Some(root) = place_root(place) else {
            return;
        };
        let Some(local) = self.lookup_local(root.text().trim()) else {
            return;
        };
        // What a name of a pattern is a part of is known when the paths are
        // checked (`ownck::yields`).
        if matches!(local.kind, LocalKind::Param(_) | LocalKind::Part(_)) {
            return;
        }
        let msg = format!(
            "`yield` needs a part of `self` or of another parameter, and `{}` is a variable of the `subscript`",
            local.name
        );
        let declared = local.span;
        self.push(
            Diagnostic::error(base::diag::codes::E0212, self.span(place), msg)
                .secondary(declared, "declared here")
                .help("name the part from the parameter on, such as `self.items[i]`"),
        );
    }

    /// Checks the statements of a test, or the top-level statements of a
    /// documentation block, as a body returning `()`.
    pub fn check_block(mut self, node: Node) -> BodyResult {
        self.ret = Ty::UNIT;
        self.block(node, Some(Ty::UNIT));
        self.finish()
    }

    /// Checks a test: `test "name" { … }`, `test "name" for p in table
    /// { … }`, and the property test `test "name" for (x: T) in any { … }`.
    pub fn check_test(mut self, node: Node) -> BodyResult {
        self.ret = Ty::UNIT;
        self.asserts = true;
        // Every error fails the test.
        self.fn_name = "this test".into();
        self.sink = self.any_error();
        // A test holds nothing, except what its `with` clause names.
        self.cap_owner = caps::CapOwner::Test;
        if let Some(w) = node
            .child_nodes()
            .find(|n| n.kind() == SyntaxKind::WITH_CLAUSE)
        {
            self.caps = self.lower.capabilities(w);
        }
        self.real = self.caps.clone();
        // The clock of a test is virtual.
        self.real
            .push(crate::lower::std_capability(self.db, "Clock"));
        self.scopes.push(Vec::new());
        let mut property = false;
        if let Some(p) = node.child_nodes().find(|n| pat::is_pat(n.kind())) {
            let mut parts = before_body(node).into_iter();
            let (iter, filter) = (parts.next(), parts.next());
            let any =
                iter.is_some_and(|e| e.kind() == SyntaxKind::NAME_REF && e.text().trim() == "any");
            let arbitrary = crate::lower::testing_item(self.db, "Arbitrary");
            let elem = match iter {
                // Generated values: the pattern gives their types.
                _ if any => self.infer.fresh(VarKind::Any),
                Some(e) => {
                    let t = self.read(e, None);
                    self.noted = None;
                    let elem = match self.kind(t) {
                        TyKind::Adt(i, a) if i.pkg == Pkg::Std && &*i.name == "Gen" => {
                            property = true;
                            a[0]
                        }
                        _ => self.elem_of(t, self.span(e)),
                    };
                    if let Some(d) = self.noted.take() {
                        self.note_def(node, d);
                    }
                    elem
                }
                None => Ty::ERROR,
            };
            property |= any;
            let p = match property {
                true => crate::tests::input_pattern(p),
                false => p,
            };
            let (pat, locals) = self.pattern(p, elem, LocalKind::LoopVar);
            self.irrefutable(&pat, elem, p, "for");
            if any {
                self.generated(p, elem, &locals, arbitrary);
            }
            self.declare_all(locals);
            if let Some(f) = filter {
                self.check(f, Ty::BOOL);
            }
        }
        let file = self.lower.file;
        let mut attrs = crate::attrs::attr_nodes(node);
        if !property
            && let Some((_, at)) = attrs
                .find_map(|a| crate::attrs::attr_name(file, a).filter(|(name, _)| name == "cases"))
        {
            let msg = "`@cases` is for a test whose inputs are generated";
            let help = "write `for (x: Int) in any` after the name of the test";
            self.push(Diagnostic::error(codes::E1301, at, msg).help(help));
        }
        if let Some(b) = node.child_nodes().find(|n| n.kind() == SyntaxKind::BLOCK) {
            self.block(b, Some(Ty::UNIT));
        }
        self.pop_scope();
        self.finish()
    }

    /// The variables `locals` of a property test, whose values are generated:
    /// each needs a type that implements `Arbitrary`.
    fn generated(&mut self, p: Node, whole: Ty, locals: &[Local], arbitrary: Option<ItemRef>) {
        let Some(item) = arbitrary else { return };
        let trait_ = self.intern(TyKind::Trait(item, Rc::new([])));
        for l in locals {
            if self.infer.var_kind(l.ty) == Some(VarKind::Any) {
                let msg = format!("`{}` needs a type, which says what to generate", l.name);
                let help = format!("write it after the name: `({}: Int)`", l.name);
                let d = Diagnostic::error(codes::E0201, l.span, msg).help(help);
                self.push(d);
                self.infer.unify(l.ty, Ty::ERROR);
                continue;
            }
            let note = "`in any` generates values with `Arbitrary`".to_string();
            self.require(l.ty, trait_, l.span, Some(note));
        }
        // Each variable alone has a clearer message than the tuple of all.
        if !(1..=8).contains(&locals.len()) {
            self.require(whole, trait_, self.span(p), None);
        }
    }

    /// Checks the top-level statements of a documentation block: every
    /// child of `root` that isn't an item.
    pub fn check_script(mut self, root: Node) -> BodyResult {
        self.ret = Ty::UNIT;
        // The statements of an example run in a function that holds `Std`
        // (`docs/internals/specs/doc-tests.md`).
        self.caps = self.std_caps();
        self.real = self.caps.clone();
        self.cap_owner = caps::CapOwner::Fn("the example".into());
        let stmts: Vec<Node> = root
            .child_nodes()
            .filter(|n| is_statement(n.kind()) || expr::is_expr(n.kind()))
            .collect();
        self.statements(&stmts, Some(Ty::UNIT));
        self.finish()
    }

    /// Checks the value of a constant against its written type.
    pub fn check_value(
        mut self,
        node: Node,
        ty: Option<Ty>,
        generics: &[Rc<str>],
        self_ty: Option<Ty>,
    ) -> BodyResult {
        self.lower.generics.extend(generics.iter().cloned());
        self.lower.self_ty = self_ty;
        self.no_return("the value of a declaration");
        match ty {
            Some(t) => {
                let t = self.normalize(t);
                self.check(node, t);
            }
            None => {
                self.expr(node, None);
            }
        }
        self.finish()
    }

    /// The value is computed during compilation.
    pub fn as_constant(mut self) -> Self {
        self.cap_owner = caps::CapOwner::Comptime;
        self.compiling = true;
        self.sink = self.any_error();
        self
    }

    /// The value is a default one: no error can leave it.
    pub fn as_default(mut self) -> Self {
        self.sink = fails::Sink::Default;
        self
    }

    /// Where every error can go: it fails the test or the constant.
    pub(crate) fn any_error(&mut self) -> fails::Sink {
        let error = self.lang_trait("Error", &[]);
        let any = error.map(|e| self.intern(TyKind::Dyn(Rc::new([e]))));
        fails::Sink::Set(any.unwrap_or(Ty::ERROR))
    }

    /// The body is that of a derive, which declares `attrs`.
    pub(crate) fn in_derive(mut self, attrs: Vec<crate::derives::Declared>) -> Self {
        self.derive = Some(Rc::new(attrs));
        self
    }

    /// The capabilities of a default value: those of its function.
    pub fn with_caps_of(mut self, sig: &FnSig) -> Self {
        self.fn_name = sig.name.clone();
        self.compiling = sig.comptime;
        self.cap_owner = caps::CapOwner::Fn(sig.name.clone());
        self.caps = sig.caps.clone();
        self
    }

    /// The body is a method of a trait `impl`.
    pub(crate) fn in_impl(mut self, of: Option<caps::InImpl>) -> Self {
        self.in_impl = of;
        self
    }

    /// Marks the function as `main`, which holds the capabilities of the
    /// system.
    pub fn as_main(mut self) -> Self {
        self.is_main = true;
        self
    }

    /// Adds bounds in scope: those of an enclosing `impl` or trait.
    pub fn with_bounds(mut self, bounds: Vec<(Ty, Ty)>) -> Self {
        self.learn(bounds);
        self
    }

    /// Adds bounds in scope. Those that fix an associated type replace it.
    pub(crate) fn learn(&mut self, bounds: Vec<(Ty, Ty)>) {
        self.bounds.extend(bounds);
        let pool = self.infer.pool.clone();
        self.lower.equal.learn(&pool, &mut self.bounds);
    }

    /// The bounds that the type parameters and `where` clauses of a
    /// signature give.
    pub fn bounds_of<'g>(
        generics: impl IntoIterator<Item = &'g crate::signature::Generic>,
        wheres: &[(Ty, Vec<Ty>)],
        pool: &crate::ty::TyPool,
    ) -> Vec<(Ty, Ty)> {
        let mut out = Vec::new();
        // A length parameter has its type in place of a trait.
        for g in generics {
            let p = pool.intern(TyKind::Param(g.name.clone()));
            out.extend(g.bounds.iter().map(|b| (p, *b)));
        }
        for (t, bs) in wheres {
            out.extend(bs.iter().map(|b| (*t, *b)));
        }
        out
    }

    /// Checks `e`, whose value nothing uses. It doesn't have to be `()`, so
    /// that says nothing about the types in a call.
    fn thrown_away(&mut self, e: Node) -> Ty {
        let call = |e: Node| e.kind() == SyntaxKind::CALL_EXPR;
        let calls = call(e) || e.kind() == SyntaxKind::TRY_EXPR && e.child_nodes().any(call);
        let t = self.expr(e, (!calls).then_some(Ty::UNIT));
        self.thrown.push(t);
        if let Some(f) = &mut self.facts {
            f.ignored.push(e.id());
        }
        t
    }

    fn finish(mut self) -> BodyResult {
        self.unhandled(0);
        self.settle();
        for t in std::mem::take(&mut self.thrown) {
            if self.infer.var_kind(t) == Some(VarKind::Any) {
                self.infer.unify(t, Ty::UNIT);
            }
        }
        self.infer.default_numbers();
        self.settle();
        for (t, default) in std::mem::take(&mut self.defaults) {
            if self.infer.var_kind(t) == Some(VarKind::Any) {
                self.infer.unify(t, default);
                self.settle();
            }
        }
        self.check_templates();
        self.settle();
        self.check_by_trait();
        self.check_waiting();
        self.check_chosen();
        self.stored_tasks();
        self.check_undecided();
        self.check_numbers();
        self.check_wholes();
        for (ty, spec, span) in std::mem::take(&mut self.specs) {
            let ty = self.infer.resolve(ty);
            if self.infer.var_kind(ty).is_none() {
                self.diags
                    .extend(crate::format::check(self.db, &spec, ty, span));
            }
        }
        let bindings = self
            .bindings
            .iter()
            .map(|(n, s, t)| (n.clone(), *s, self.infer.resolve(*t)))
            .collect();
        let mut diagnostics = std::mem::take(&mut self.lower.diagnostics);
        diagnostics.append(&mut self.diags);
        let facts = Rc::new(self.take_facts());
        BodyResult {
            diagnostics,
            bindings,
            facts,
        }
    }

    fn fn_body(&mut self, sig: &FnSig, node: Node, self_ty: Option<Ty>) {
        // In an `impl`, `Self.Out` is a known type.
        let known;
        let sig = match sig.params.iter().any(|p| self.has_assoc(p.ty))
            || self.has_assoc(sig.ret)
            || self.has_assoc(sig.fails)
        {
            true => {
                let mut own = sig.clone();
                for p in &mut own.params {
                    p.ty = self.normalize(p.ty);
                }
                own.ret = self.normalize(own.ret);
                own.fails = self.normalize(own.fails);
                known = own;
                &known
            }
            false => sig,
        };
        // A `subscript` returns nothing: `sig.ret` is what it yields.
        self.ret = match self.in_subscript {
            Some(_) => {
                self.in_subscript = Some(sig.ret);
                Ty::UNIT
            }
            None => sig.ret,
        };
        self.sink = fails::Sink::Set(sig.fails);
        self.fn_name = sig.name.clone();
        self.compiling = sig.comptime;
        self.cap_owner = caps::CapOwner::Fn(sig.name.clone());
        self.caps = sig.caps.clone();
        if let Some(i) = self.in_impl.take() {
            // A function without `self` has no value to take them from.
            if sig.receiver.is_some() {
                self.caps.extend(i.caps.iter().cloned());
            }
            self.cap_owner = caps::CapOwner::Method {
                name: sig.name.clone(),
                of: i.of,
                receiver: sig.receiver.is_some(),
            };
        }
        if self.is_main {
            self.real = sig.caps.clone();
        }
        self.scopes.push(Vec::new());
        if let (Some(r), Some(t)) = (sig.receiver, self_ty) {
            self.declare_raw(Local {
                name: "self".into(),
                ty: t,
                kind: LocalKind::Param(r != Receiver::Read),
                span: sig.name_span,
                sig: None,
                at: 0,
            });
        }
        let param_spans = param_spans(self.lower.file, node);
        for (i, p) in sig.params.iter().enumerate() {
            let conv = p.convention.as_deref();
            let span = param_spans.get(i).copied().unwrap_or(sig.name_span);
            self.declare(Local {
                name: p.name.clone(),
                ty: p.ty,
                kind: if conv == Some("comptime") {
                    LocalKind::Comptime
                } else {
                    LocalKind::Param(matches!(conv, Some("mut" | "own")))
                },
                span,
                sig: None,
                at: 0,
            });
        }
        let spawner = |p: &crate::signature::Param| self.as_lang(p.ty, "Spawner").is_some();
        if sig.params.iter().any(spawner) {
            self.saw_task = true;
            let body = node.child_nodes().find(|n| n.kind() == SyntaxKind::BLOCK);
            self.joined = body.map(tasks::surely_joined).unwrap_or_default();
        }
        self.fn_clauses(node, sig.ret);
        if let Some(body) = node.child_nodes().find(|n| n.kind() == SyntaxKind::BLOCK) {
            let ret = self.ret;
            let ty = self.block(body, Some(ret));
            self.coerce(ty, ret, self.last_value_span(body));
        } else if let Some(body) = node.child_nodes().find(|n| n.kind() == SyntaxKind::FN_BODY)
            && let Some(e) = body.child_nodes().find(|n| expr::is_expr(n.kind()))
        {
            self.check(e, sig.ret);
        }
        self.pop_scope();
    }

    // ----- diagnostics and types -----

    pub(crate) fn span(&self, node: Node) -> Span {
        self.lower.span(node)
    }

    pub(crate) fn token_span(&self, t: syntax::Token) -> Span {
        let (lo, hi) = t.range();
        Span::new(self.lower.file, lo, hi)
    }

    pub(crate) fn err(&mut self, code: Code, span: Span, msg: impl Into<String>) -> Ty {
        self.diags.push(Diagnostic::error(code, span, msg));
        Ty::ERROR
    }

    pub(crate) fn push(&mut self, d: Diagnostic) -> Ty {
        self.diags.push(d);
        Ty::ERROR
    }

    /// A type as messages show it. Number variables show as the literal
    /// they come from.
    pub(crate) fn show(&self, ty: Ty) -> String {
        match self.infer.var_kind(ty) {
            Some(VarKind::Int) => "an integer literal".into(),
            Some(VarKind::Float) => "a float literal".into(),
            _ => format!("`{}`", display(self.db, self.infer.resolve(ty))),
        }
    }

    pub(crate) fn intern(&self, kind: TyKind) -> Ty {
        self.infer.pool.intern(kind)
    }

    pub(crate) fn kind(&self, ty: Ty) -> TyKind {
        self.infer.kind(ty)
    }

    /// The standard library's prelude item `name` (`Option`, `List`, …).
    pub(crate) fn lang(&self, name: &str) -> Option<ItemRef> {
        crate::lower::prelude_item(self.db, name).map(|(i, _)| i)
    }

    /// The prelude type `name<args>`, or the error type without a standard
    /// library.
    pub(crate) fn lang_ty(&self, name: &str, args: &[Ty]) -> Ty {
        match self.lang(name) {
            Some(item) => self.intern(TyKind::Adt(item, args.into())),
            None => Ty::ERROR,
        }
    }

    /// The type arguments of `ty` when it is the prelude type `name`.
    pub(crate) fn as_lang(&self, ty: Ty, name: &str) -> Option<Rc<[Ty]>> {
        match self.kind(ty) {
            TyKind::Adt(item, args) if item.pkg == Pkg::Std && &*item.name == name => Some(args),
            _ => None,
        }
    }

    /// Whether `ty` is the error type or still unknown, so that nothing can
    /// be said about it.
    pub(crate) fn unknown(&self, ty: Ty) -> bool {
        if matches!(self.infer.var_kind(ty), Some(VarKind::Int | VarKind::Float)) {
            return false;
        }
        matches!(
            self.kind(ty),
            TyKind::Error | TyKind::Infer(_) | TyKind::Assoc(..)
        ) && !self.is_param(ty)
    }

    /// Whether the bounds in scope say everything about `ty`: a type
    /// parameter, `Self`, or an associated type of one.
    pub(crate) fn is_param(&self, ty: Ty) -> bool {
        let pool = &self.infer.pool;
        pool.of_param(self.infer.resolve(ty))
    }

    /// Checks that a value of type `found` fits where `expected` is
    /// expected: a value of `Never` fits everywhere, and a `T` converts to
    /// `Option<T>` (`https://github.com/tsootr/reference/blob/main/errors.md`, optional values).
    pub(crate) fn coerce(&mut self, found: Ty, expected: Ty, span: Span) -> Ty {
        if matches!(self.kind(found), TyKind::Never) {
            // When nothing else decides the type, it is `Never`.
            if self.infer.var_kind(expected) == Some(VarKind::Any) {
                self.defaults.push((expected, Ty::NEVER));
            }
            return expected;
        }
        let snap = self.infer.snapshot();
        if self.infer.unify(found, expected) {
            return expected;
        }
        self.infer.rollback(snap);
        if self.convert_fn(found, expected) {
            return expected;
        }
        if self.convert_dyn(found, expected, span) || self.convert_error(found, expected) {
            return expected;
        }
        if let Some(args) = self.as_lang(expected, "Option")
            && self.as_lang(found, "Option").is_none()
        {
            let snap = self.infer.snapshot();
            if self.infer.unify(found, args[0]) {
                return expected;
            }
            self.infer.rollback(snap);
            if self.convert_dyn(found, args[0], span) {
                return expected;
            }
        }
        let msg = format!(
            "expected {}, found {}",
            self.show(expected),
            self.show(found)
        );
        let mut d = Diagnostic::error(base::diag::codes::E0201, span, msg);
        if self.fits_inside(found, expected) {
            d = d.help("a value becomes an `Option` by itself only once: write `some(…)`");
        } else if let Some(bound) = self.fixing_bound(found, expected) {
            d = d.help(format!("a bound can say which type it is: `{bound}`"));
        } else if let TyKind::Adt(item, _) = self.kind(expected)
            && !self.unknown(found)
            && self.takes(expected, found) == Answer::Yes
        {
            d = d.help(format!(
                "only a literal converts by itself; write `{}.from(…)`",
                item.name
            ));
        }
        self.push(d)
    }

    /// Whether `expected` is `Option<Option<T>>` and `found` is a `T`.
    fn fits_inside(&mut self, found: Ty, expected: Ty) -> bool {
        let inside = |c: &Self, t: Ty| c.as_lang(t, "Option").map(|a| a[0]);
        let Some(mut t) = inside(self, expected).and_then(|t| inside(self, t)) else {
            return false;
        };
        while let Some(next) = inside(self, t) {
            t = next;
        }
        let snap = self.infer.snapshot();
        let fits = !self.unknown(found) && self.infer.unify(found, t);
        self.infer.rollback(snap);
        fits
    }

    /// The bound that makes `found`, an associated type of a type parameter,
    /// the type `want`: `T: Add<Output = T>`.
    fn fixing_bound(&self, found: Ty, want: Ty) -> Option<String> {
        let (found, want) = (self.infer.resolve(found), self.infer.resolve(want));
        let TyKind::Assoc(base, name) = self.kind(found) else {
            return None;
        };
        let of_self = matches!(self.kind(base), TyKind::SelfTy);
        if of_self || !self.is_param(base) || self.infer.pool.is_open(want) {
            return None;
        }
        let trait_ = self
            .known_traits(base)
            .into_iter()
            .find(|t| crate::bounds::declared(self.db, *t, &name, base, found).is_some())?;
        let TyKind::Trait(item, _) = self.kind(trait_) else {
            return None;
        };
        let (base, want) = (display(self.db, base), display(self.db, want));
        Some(format!("{base}: {}<{name} = {want}>", item.name))
    }

    /// A function converts when its error set is included in the type's
    /// (`https://github.com/tsootr/reference/blob/main/functions.md`, function types).
    pub(crate) fn convert_fn(&mut self, found: Ty, expected: Ty) -> bool {
        let (TyKind::Fn(p1, r1, f1), TyKind::Fn(p2, r2, f2)) = (
            self.kind(self.infer.shallow(found)),
            self.kind(self.infer.shallow(expected)),
        ) else {
            return false;
        };
        let snap = self.infer.snapshot();
        let same = self.infer.accepts_params(&p2, &p1) && self.infer.unify(r1, r2);
        if same && self.fails_included(f1, f2) {
            return true;
        }
        self.infer.rollback(snap);
        false
    }

    /// What must hold for `found` to convert to a `dyn` of `traits`: a type
    /// and a trait it implements, for each.
    pub(crate) fn dyn_needs(&self, found: Ty, traits: &[Ty]) -> Vec<(Ty, Ty)> {
        let need = |t: &Ty| match self.kind(*t) {
            TyKind::Given(name, want) => (
                self.intern(TyKind::Assoc(found, name)),
                self.intern(TyKind::Is(want)),
            ),
            _ => (found, *t),
        };
        traits.iter().map(need).collect()
    }

    /// `T` converts to `dyn Trait` when it implements the trait (`E0604`).
    /// False when `expected` isn't a `dyn`.
    fn convert_dyn(&mut self, found: Ty, expected: Ty, span: Span) -> bool {
        let TyKind::Dyn(traits) = self.kind(self.infer.shallow(expected)) else {
            return false;
        };
        // A trait type doesn't show the task that is in it.
        self.no_task_in(found, span, "stored");
        for (ty, trait_) in self.dyn_needs(found, &traits) {
            self.require_behind(ty, trait_, span, None);
        }
        true
    }

    /// An error converts to a set of errors that has its type
    /// (`https://github.com/tsootr/reference/blob/main/errors.md`, error sets).
    fn convert_error(&self, found: Ty, expected: Ty) -> bool {
        let (found, expected) = (self.infer.resolve(found), self.infer.resolve(expected));
        let pool = &self.infer.pool;
        let set = pool.members(expected);
        matches!(self.kind(expected), TyKind::ErrorSet(_))
            && pool.members(found).iter().all(|t| set.contains(t))
    }

    /// Checks `node` against `expected`.
    pub(crate) fn check(&mut self, node: Node, expected: Ty) -> Ty {
        let found = self.expr(node, Some(expected));
        self.coerce(found, expected, self.span(node))
    }

    // ----- scopes -----

    pub(crate) fn pop_scope(&mut self) {
        if let Some(scope) = self.scopes.pop() {
            self.gone
                .extend(scope.into_iter().map(|l| (l.name, l.span)));
        }
    }

    pub(crate) fn lookup_local(&self, name: &str) -> Option<&Local> {
        let scopes = self.scopes.iter().enumerate().rev();
        scopes
            .flat_map(|(i, s)| s.iter().rev().map(move |l| (i, l)))
            .find(|(i, l)| &*l.name == name && (*i >= self.hidden || l.sig.is_some()))
            .map(|(_, l)| l)
    }

    /// The variable `name` that exists, but can't be used here.
    pub(crate) fn outside(&self, name: &str) -> Option<Span> {
        let mut hidden = self.scopes[..self.hidden].iter().rev().flatten();
        hidden.find(|l| *l.name == *name).map(|l| l.span)
    }

    /// Adds a local to the innermost scope, after checking that no visible
    /// local has its name (`E0123`).
    pub(crate) fn declare(&mut self, local: Local) {
        if !local.name.starts_with('_')
            && let Some(prev) = self.lookup_local(&local.name)
        {
            let line = prev.span;
            let d = Diagnostic::error(
                base::diag::codes::E0123,
                local.span,
                format!("`{}` is already declared in this function", local.name),
            )
            .secondary(line, "declared here")
            .help("choose another name, or assign to it without `val`");
            self.diags.push(d);
        }
        self.declare_raw(local);
    }

    fn is_example(&self) -> bool {
        let file = self.lower.file;
        let block = self.db.try_input::<resolve::DocBlock>(&file);
        block.unwrap_or(false)
    }

    pub(crate) fn declare_raw(&mut self, local: Local) {
        self.coming.retain(|(_, at)| *at != local.span);
        // The names of parameters and nested functions are looked at with
        // those of items, and generated code uses names of its own.
        let item = matches!(local.kind, LocalKind::Param(_) | LocalKind::Comptime);
        // One error for a name is enough.
        let wrong = |d: &Diagnostic| d.primary.as_ref().is_some_and(|l| l.span == local.span);
        if !item
            && local.sig.is_none()
            && !resolve::generated::is(local.span.file)
            && !self.diags.iter().any(wrong)
        {
            use crate::names::Style;
            let error = crate::names::check(&local.name, local.span, "a variable", Style::Snake);
            // A `val` that isn't in a function of an example is an item or a
            // statement, by its uses, so it may be written like either.
            let outside = local.kind == LocalKind::Val
                && self.scopes.len() == 1
                && self.is_example()
                && Style::Screaming.fits(&local.name);
            self.diags.extend(error.filter(|_| !outside));
        }
        if &*local.name != "_" {
            self.bindings
                .push((local.name.clone(), local.span, local.ty));
        }
        self.scopes.last_mut().expect("a scope").push(local);
    }

    pub(crate) fn declare_all(&mut self, locals: Vec<Local>) {
        for l in locals {
            self.declare(l);
        }
    }

    /// A local declared in a block that has ended, for `E0121`.
    pub(crate) fn gone_local(&self, name: &str) -> Option<Span> {
        self.gone
            .iter()
            .rev()
            .find(|(n, _)| &**n == name)
            .map(|(_, s)| *s)
    }

    /// A local that a statement from here on declares, for `E0121`.
    pub(crate) fn coming_local(&self, name: &str) -> Option<Span> {
        let mut all = self.coming.iter().rev();
        all.find(|(n, _)| &**n == name).map(|(_, s)| *s)
    }

    /// Adds the names that the pattern or the declaration `node` binds.
    fn will_bind(&mut self, node: Node) {
        for n in node.child_nodes() {
            if matches!(
                n.kind(),
                SyntaxKind::IDENT_PAT | SyntaxKind::MUT_PAT | SyntaxKind::BIND_PAT
            ) && let Some(t) = n.tokens().find(|t| t.kind() == SyntaxKind::IDENT)
            {
                self.coming.push((t.text().into(), self.token_span(t)));
            }
            if !expr::is_expr(n.kind()) {
                self.will_bind(n);
            }
        }
    }

    /// What an error says when `name` hides something of the prelude.
    pub(crate) fn hides(&self, name: &str) -> Option<String> {
        let hidden = resolve::prelude::contains(name)
            && (self.lookup_local(name).is_some()
                || !matches!(
                    self.lower.scope.lookup(name),
                    None | Some(resolve::Binding::Prelude)
                ));
        hidden.then(|| format!("this `{name}` hides the `{name}` of the prelude"))
    }

    /// The names a suggestion may offer for a misspelled value.
    pub(crate) fn value_names(&self) -> Vec<Rc<str>> {
        let mut names: Vec<Rc<str>> = self
            .scopes
            .iter()
            .flat_map(|s| s.iter().map(|l| l.name.clone()))
            .collect();
        names.extend(self.lower.scope.names.iter().map(|b| b.name.clone()));
        names
    }

    // ----- statements and blocks -----

    /// The type of a block. Where `()` is expected, the last expression is a
    /// statement (`https://github.com/tsootr/reference/blob/main/names-and-bindings.md`, statements).
    pub(crate) fn block(&mut self, node: Node, expected: Option<Ty>) -> Ty {
        self.scopes.push(Vec::new());
        let stmts: Vec<Node> = node.child_nodes().collect();
        let ty = self.statements(&stmts, expected);
        self.pop_scope();
        self.note_ty(node, ty);
        ty
    }

    fn statements(&mut self, stmts: &[Node], expected: Option<Ty>) -> Ty {
        let unit_expected = expected.is_some_and(|t| self.infer.shallow(t) == Ty::UNIT);
        let mut diverges = false;
        let mut value = None;
        let coming = self.coming.len();
        for s in stmts {
            match s.kind() {
                SyntaxKind::LET_STMT => self.will_bind(*s),
                SyntaxKind::ITEM_STMT | SyntaxKind::FN_DECL => {
                    for f in functions_in(*s) {
                        if let Some(t) = crate::builtins::item_name(f) {
                            self.coming.push((t.text().into(), self.token_span(t)));
                        }
                    }
                }
                _ => {}
            }
        }
        for (i, s) in stmts.iter().enumerate() {
            let last = i + 1 == stmts.len();
            let k = s.kind();
            let tail = last && (expr::is_expr(k) || (k == SyntaxKind::EXPR_STMT && !has_semi(*s)));
            let ty = if tail {
                let e = if k == SyntaxKind::EXPR_STMT {
                    s.child_nodes().find(|n| expr::is_expr(n.kind()))
                } else {
                    Some(*s)
                };
                match e {
                    Some(e) if unit_expected => {
                        let t = self.thrown_away(e);
                        if matches!(self.kind(t), TyKind::Never) {
                            t
                        } else {
                            Ty::UNIT
                        }
                    }
                    Some(e) => {
                        let t = self.expr(e, expected);
                        value = Some(t);
                        t
                    }
                    None => Ty::UNIT,
                }
            } else {
                self.statement(*s)
            };
            if matches!(self.kind(ty), TyKind::Never) {
                diverges = true;
            }
        }
        self.coming.truncate(coming);
        match value {
            Some(t) => t,
            None if diverges => Ty::NEVER,
            None => Ty::UNIT,
        }
    }

    /// Checks a statement; its type is `Never` when it can't complete.
    fn statement(&mut self, node: Node) -> Ty {
        match node.kind() {
            SyntaxKind::LET_STMT => self.let_stmt(node),
            SyntaxKind::CONST_DECL => self.let_stmt(node),
            SyntaxKind::ASSIGN_STMT => {
                self.assign(node);
                Ty::UNIT
            }
            SyntaxKind::EXPR_STMT => match node.child_nodes().find(|n| expr::is_expr(n.kind())) {
                Some(e) => {
                    let t = self.thrown_away(e);
                    match self.kind(t) {
                        TyKind::Never => Ty::NEVER,
                        _ => Ty::UNIT,
                    }
                }
                None => Ty::UNIT,
            },
            SyntaxKind::DEFER_STMT => {
                // It runs when the access is over.
                let lends = std::mem::take(&mut self.in_subscript);
                self.loops.push(LoopCtx {
                    label: None,
                    kind: LoopKind::Defer,
                    break_ty: None,
                });
                for e in node.child_nodes().filter(|n| expr::is_expr(n.kind())) {
                    self.thrown_away(e);
                }
                self.loops.pop();
                self.in_subscript = lends;
                Ty::UNIT
            }
            SyntaxKind::GUARD_STMT => {
                self.guard(node);
                Ty::UNIT
            }
            SyntaxKind::ITEM_STMT | SyntaxKind::FN_DECL => {
                self.nested_items(node);
                Ty::UNIT
            }
            k if expr::is_expr(k) => {
                let t = self.expr(node, Some(Ty::UNIT));
                if matches!(self.kind(t), TyKind::Never) {
                    Ty::NEVER
                } else {
                    Ty::UNIT
                }
            }
            _ => Ty::UNIT,
        }
    }

    /// `val p: T = e;`, `mut x = e;`, `val x: T;`.
    fn let_stmt(&mut self, node: Node) -> Ty {
        let mutable = node
            .children()
            .any(|c| matches!(c, Element::Token(t) if t.kind() == SyntaxKind::MUT_KW));
        let written = type_child(node).map(|n| self.written(n));
        let pat_node = node.child_nodes().find(|n| pat::is_pat(n.kind()));
        let init = node.child_nodes().find(|n| expr::is_expr(n.kind()));
        let ty = match (written, init) {
            (Some(t), Some(e)) => {
                self.check(e, t);
                t
            }
            (Some(t), None) => t,
            (None, Some(e)) => self.expr(e, None),
            (None, None) => self.infer.fresh(VarKind::Any),
        };
        let diverges = matches!(self.kind(ty), TyKind::Never);
        let kind = match (mutable, init) {
            (true, _) => LocalKind::Mut,
            (false, None) => LocalKind::Deferred,
            (false, Some(_)) => LocalKind::Val,
        };
        if init.is_none()
            && let Some(p) = pat_node
        {
            self.without_value(p, written.is_some());
        }
        match pat_node {
            Some(p) => {
                let (pat, locals) = self.pattern(p, ty, kind);
                self.irrefutable(&pat, ty, p, "val");
                if p.kind() == SyntaxKind::IDENT_PAT
                    && let [l] = locals.as_slice()
                {
                    self.open_variable(&l.name, l.span, l.ty);
                }
                self.declare_all(locals);
            }
            None => {
                // A top-level `val NAME = …` of a documentation block.
                if let Some(name) = node.children().find_map(|c| match c {
                    Element::Token(t) if t.kind() == SyntaxKind::IDENT => Some(t),
                    _ => None,
                }) {
                    let span = self.token_span(name);
                    self.open_variable(name.text(), span, ty);
                    self.declare(Local {
                        name: name.text().into(),
                        ty,
                        kind,
                        span,
                        sig: None,
                        at: 0,
                    });
                }
            }
        }
        if diverges { Ty::NEVER } else { Ty::UNIT }
    }

    /// `mut x: T;` gets its value later: it is a name with a type.
    fn without_value(&mut self, pat: Node, typed: bool) {
        let written = pat.text().trim();
        if pat.kind() != SyntaxKind::IDENT_PAT {
            let msg =
                format!("a declaration without a value has a name, not the pattern `{written}`");
            let d = Diagnostic::error(codes::E0208, self.span(pat), msg);
            self.push(d.help("give it a value with `=`, or declare each name by itself"));
        } else if !typed {
            let msg = format!("`{written}` has no value and no type");
            let d = Diagnostic::error(codes::E0218, self.span(pat), msg);
            self.push(d.help(format!(
                "write `{written}: Type`, or give it a value with `=`"
            )));
        }
    }

    /// `place = e;` and `place op= e;`.
    pub(crate) fn assign(&mut self, node: Node) {
        let parts: Vec<Node> = node
            .child_nodes()
            .filter(|n| expr::is_expr(n.kind()))
            .collect();
        let [place, value] = parts.as_slice() else {
            return;
        };
        let op = node
            .children()
            .filter_map(|c| match c {
                Element::Token(t) if !t.kind().is_trivia() && t.kind() != SyntaxKind::SEMI => {
                    Some(t.text())
                }
                _ => None,
            })
            .collect::<String>();
        self.entry = None;
        // `_ = e` discards the value; `_ += e` would read `_`.
        let discards = op == "=" && place.text().trim() == "_";
        if discards {
            self.expr(*value, None);
            return;
        }
        let place_ty = self.place(*place);
        // `map[key]` is an `Option` when it is read; an entry is written.
        let entry = self.entry.take();
        if op == "=" {
            let found = self.check(*value, entry.unwrap_or(place_ty));
            self.assigned_task(*place, found, self.span(*value));
        } else {
            let place_ty = self.peel(*place, place_ty);
            self.check_not_shared(*place);
            let bin = &op[..op.len() - 1];
            match bin {
                "+%" | "-%" | "*%" | "&" | "|" | "^" | "<<" | ">>" => {
                    self.bits(bin, place_ty, self.span(*place), *value);
                }
                _ => {
                    // `d /= 2s` gives a number, which isn't stored in a `Duration`.
                    let found = self.arith(bin, place_ty, *value, self.span(*value));
                    self.coerce(found, place_ty, self.span(*value));
                }
            }
        }
    }

    /// The type of an assigned place, after checking that it can be
    /// assigned: its root variable is `mut` (`E0120`), and declared
    /// (`E0122`). A constant and a computed value can't be (`E0120`).
    fn place(&mut self, node: Node) -> Ty {
        let node = expr::strip(node);
        if node.kind() == SyntaxKind::NAME_REF {
            let name = node.text().trim().to_string();
            match self.lookup_local(&name).cloned() {
                Some(l) => {
                    if self.only_running(&l, self.span(node)) {
                        return Ty::ERROR;
                    }
                    if !l.assignable() && l.kind != LocalKind::Deferred {
                        self.not_mutable(&l, self.span(node));
                    }
                    return l.ty;
                }
                None => {
                    if name != "_"
                        && self.gone_local(&name).is_none()
                        && self.lower.scope.lookup(&name).is_none()
                    {
                        let d = Diagnostic::error(
                            base::diag::codes::E0122,
                            self.span(node),
                            format!("`{name}` is not declared"),
                        )
                        .help(format!("declare it with `mut {name} = …`"));
                        return self.push(d);
                    }
                }
            }
        }
        self.written = Some(node.range());
        let ty = self.expr(node, None);
        self.written = None;
        self.check_root_mutable(node);
        if ty == Ty::ERROR || self.is_part_of_variable(node) || self.constant_in(node).is_some() {
            return ty;
        }
        let text = node.text().trim();
        let msg = format!("`{text}` isn't a variable or a part of one, so it can't be assigned");
        self.push(Diagnostic::error(
            base::diag::codes::E0120,
            self.span(node),
            msg,
        ))
    }

    fn is_part_of_variable(&self, place: Node) -> bool {
        place_root(place).is_some_and(|r| self.lookup_local(r.text().trim()).is_some())
    }

    /// The constant that `place`, checked before, is or is a part of.
    fn constant_in<'t>(&self, place: Node<'t>) -> Option<Node<'t>> {
        if self.constants.contains(&place.id()) {
            return Some(place);
        }
        match place.kind() {
            SyntaxKind::FIELD_EXPR | SyntaxKind::INDEX_EXPR | SyntaxKind::PAREN_EXPR => {
                let mut inside = place.child_nodes();
                self.constant_in(inside.find(|n| expr::is_expr(n.kind()))?)
            }
            _ => None,
        }
    }

    /// The `x[…]` that `place`, checked before, is or is a part of, if it
    /// gives a new value.
    fn computed_in<'t>(&self, place: Node<'t>) -> Option<Node<'t>> {
        if self.computed.contains(&place.id()) {
            return Some(place);
        }
        match place.kind() {
            SyntaxKind::FIELD_EXPR | SyntaxKind::INDEX_EXPR | SyntaxKind::PAREN_EXPR => {
                let mut inside = place.child_nodes();
                self.computed_in(inside.find(|n| expr::is_expr(n.kind()))?)
            }
            _ => None,
        }
    }

    /// Notes that the field `f` of the value `node` can't be changed here.
    pub(crate) fn keeps_field(
        &mut self,
        node: Node,
        item: &crate::ItemRef,
        f: &crate::signature::Field,
    ) {
        if self.sees_field(item, f.vis) && !self.sees_field(item, f.change) {
            let shown = expr::field_shown(&item.name, f);
            self.kept.push((node.id(), shown, item.name.clone()));
        }
    }

    /// The part of `place`, checked before, that is a field of a `readonly`
    /// struct of another package: the field and the struct.
    fn kept_in<'t>(&self, place: Node<'t>) -> Option<(Node<'t>, String, Rc<str>)> {
        let mut inside = match place.kind() {
            SyntaxKind::FIELD_EXPR | SyntaxKind::INDEX_EXPR | SyntaxKind::PAREN_EXPR => {
                place.child_nodes()
            }
            _ => return None,
        };
        let base = inside.find(|n| expr::is_expr(n.kind()))?;
        if place.kind() == SyntaxKind::FIELD_EXPR
            && let Some(k) = self.kept.iter().find(|k| k.0 == base.id())
        {
            return Some((place, k.1.clone(), k.2.clone()));
        }
        self.kept_in(base)
    }

    /// `E0120`: a field of the `readonly` struct `name`.
    pub(crate) fn field_kept(&mut self, span: Span, field: &str, name: &str) {
        let msg =
            format!("{field} can't be changed here: `{name}` is `readonly` outside its package");
        let d = Diagnostic::error(base::diag::codes::E0120, span, msg);
        self.push(d.help(format!(
            "use a method of `{name}`, or replace the whole value"
        )));
    }

    /// `E0120`: the variable that a place is part of can change, and a
    /// constant can't. Another expression that isn't a place is accepted.
    pub(crate) fn check_root_mutable(&mut self, place: Node) {
        if self.check_not_shared(place) {
            return;
        }
        if let Some(c) = self.computed_in(place) {
            let text = c.text().trim().to_string();
            let msg = format!("`{text}` is a new value, so nothing can be changed through it");
            let d = Diagnostic::error(base::diag::codes::E0120, self.span(c), msg);
            let help = "change the items one by one, or change a copy and put it back";
            self.push(d.help(help));
            return;
        }
        if let Some((at, field, name)) = self.kept_in(place) {
            self.field_kept(self.span(at), &field, &name);
            return;
        }
        if let Some(c) = self.constant_in(place) {
            let msg = format!(
                "`{}` is a constant, so it can't be changed",
                c.text().trim()
            );
            self.push(
                Diagnostic::error(base::diag::codes::E0120, self.span(c), msg)
                    .help("change a `mut` variable that starts with its value"),
            );
            return;
        }
        if let Some(root) = place_root(place)
            && let Some(l) = self.lookup_local(root.text().trim()).cloned()
            && !l.assignable()
            && l.kind != LocalKind::Fn
        {
            self.not_mutable(&l, self.span(root));
        }
    }

    /// `E0120`: `local` can't be changed.
    pub(crate) fn not_mutable(&mut self, local: &Local, span: Span) {
        let (msg, help) = match local.kind {
            LocalKind::Val | LocalKind::Deferred => (
                format!("`{}` is a `val`", local.name),
                Some(format!("declare it with `mut {} = …`", local.name)),
            ),
            LocalKind::Part(owned) => (
                format!("`{}` is only read: its pattern has no `mut`", local.name),
                Some(match owned {
                    true => format!("write `mut {}` in the pattern", local.name),
                    false => format!(
                        "write `mut {}` in the pattern, and `&` before the matched value, \
                         to change it in place",
                        local.name
                    ),
                }),
            ),
            LocalKind::Param(_) => (
                format!("parameter `{}` can't be changed", local.name),
                Some(format!(
                    "take it as `mut {}` to change the caller's value",
                    local.name
                )),
            ),
            LocalKind::LoopVar => (
                format!("loop variable `{}` can't be changed", local.name),
                None,
            ),
            LocalKind::Fn => (format!("`{}` is a function", local.name), None),
            LocalKind::Comptime => (
                format!("`comptime` parameter `{}` is a constant", local.name),
                None,
            ),
            LocalKind::Frozen => {
                self.effect_in_contract(span, &format!("changes `{}`", local.name));
                return;
            }
            LocalKind::Mut => return,
        };
        let mut d = Diagnostic::error(base::diag::codes::E0120, span, msg)
            .secondary(local.span, "declared here");
        if let Some(h) = help {
            d = d.help(h);
        }
        self.diags.push(d);
    }

    /// `guard cond else { … }`: the `else` block must leave (`E0206`), and the
    /// names bound by the condition stay in scope.
    fn guard(&mut self, node: Node) {
        let parts: Vec<Node> = node.child_nodes().collect();
        let Some(cond) = before_body(node).first().copied() else {
            return;
        };
        let locals = self.cond(cond);
        if let Some(els) = parts.iter().rev().find(|n| n.kind() == SyntaxKind::BLOCK) {
            let t = self.block(*els, Some(Ty::UNIT));
            if !matches!(self.kind(t), TyKind::Never | TyKind::Error) {
                let d = Diagnostic::error(
                    base::diag::codes::E0206,
                    self.span(*els),
                    "the `else` block of `guard` must leave the enclosing block",
                )
                .help("end it with `return`, `fail`, `break` or `continue`");
                self.diags.push(d);
            }
        }
        self.declare_all(locals);
    }

    /// Functions declared inside a body: their names are in scope, and their
    /// bodies see the functions declared before them, but no variables.
    fn nested_items(&mut self, node: Node) {
        for f in functions_in(node) {
            crate::interop::nested(self.lower.file, f, &mut self.diags);
            // It sees the names of the file, and no type parameters around it.
            let generics = std::mem::take(&mut self.lower.generics);
            let self_ty = self.lower.self_ty.take();
            let equal = std::mem::take(&mut self.lower.equal);
            let outer_bounds = std::mem::take(&mut self.bounds);
            let sig = Rc::new(crate::signature::fn_sig(&mut self.lower, f));
            let fn_ty = sig.value_ty(&self.infer.pool, |t| t);
            self.declare(Local {
                name: sig.name.clone(),
                ty: fn_ty,
                kind: LocalKind::Fn,
                span: sig.name_span,
                sig: Some(sig.clone()),
                at: f.id(),
            });
            let func = crate::FnRef::At {
                file: self.lower.file,
                node: f.id(),
            };
            if let Some(facts) = &mut self.facts {
                facts.bodies.push(facts::Body {
                    func: func.clone(),
                    node: f.id(),
                    sig: Some(sig.clone()),
                    ty: sig.ret,
                });
            }
            let saved_ret = self.ret;
            let saved_loops = std::mem::take(&mut self.loops);
            // What `fn_body` sets for the function.
            let sink = self.sink.clone();
            let name = self.fn_name.clone();
            let compiling = self.compiling;
            let owner = self.cap_owner.clone();
            let caps = std::mem::take(&mut self.caps);
            let real = std::mem::take(&mut self.real);
            let is_main = std::mem::take(&mut self.is_main);
            let lends = std::mem::take(&mut self.in_subscript);
            // It can be called where the variables around it don't exist.
            let hidden = std::mem::replace(&mut self.hidden, self.scopes.len());
            let coming = std::mem::take(&mut self.coming);
            let gone = std::mem::take(&mut self.gone);
            self.lower.generics = sig.generics.iter().map(|g| g.name.clone()).collect();
            let bounds = Self::bounds_of(&sig.generics, &sig.wheres, &self.infer.pool);
            self.learn(bounds);
            self.nested_defaults(&func, &sig, f);
            self.fn_body(&sig, f, None);
            self.hidden = hidden;
            self.coming = coming;
            self.gone = gone;
            self.loops = saved_loops;
            self.in_subscript = lends;
            self.ret = saved_ret;
            self.sink = sink;
            self.fn_name = name;
            self.compiling = compiling;
            self.cap_owner = owner;
            self.caps = caps;
            self.real = real;
            self.is_main = is_main;
            self.lower.generics = generics;
            self.lower.self_ty = self_ty;
            self.lower.equal = equal;
            self.bounds = outer_bounds;
        }
    }

    /// The default values of the parameters of the nested function `func`,
    /// declared by `node`.
    fn nested_defaults(&mut self, func: &crate::FnRef, sig: &FnSig, node: Node) {
        let lists = node.child_nodes();
        let params = lists
            .filter(|n| n.kind() == SyntaxKind::PARAM_LIST)
            .flat_map(|l| l.child_nodes())
            .filter(|n| n.kind() == SyntaxKind::PARAM);
        for ((p, param), index) in params.zip(&sig.params).zip(0..) {
            let value = p.child_nodes().find(|n| expr::is_expr(n.kind()));
            let Some(v) = value.filter(|_| param.has_default) else {
                continue;
            };
            if let Some(facts) = &mut self.facts {
                let of = Rc::new(func.clone());
                facts.bodies.push(facts::Body {
                    func: crate::FnRef::Default { of, index },
                    node: v.id(),
                    sig: None,
                    ty: param.ty,
                });
            }
            self.sink = fails::Sink::Default;
            self.fn_name = sig.name.clone();
            self.compiling = sig.comptime;
            self.cap_owner = caps::CapOwner::Fn(sig.name.clone());
            self.caps = sig.caps.clone();
            self.no_return("the value of a declaration");
            self.check(v, param.ty);
            self.loops.pop();
        }
    }

    fn last_value_span(&self, block: Node) -> Span {
        match block.child_nodes().last() {
            Some(n) => self.span(n),
            None => self.span(block),
        }
    }

    // ----- loops -----

    /// From here on, `return` is an error, until the last of `loops` is
    /// removed: it can't leave `what`.
    pub(crate) fn no_return(&mut self, what: &'static str) {
        self.loops.push(LoopCtx {
            label: None,
            kind: LoopKind::Value(what),
            break_ty: None,
        });
    }

    fn push_loop(&mut self, node: Node, kind: LoopKind) {
        let token = label_of(node);
        if let Some(t) = token
            && self.is_label(t.text())
        {
            let msg = format!("the loop around this one has the label `{}` too", t.text());
            let d = Diagnostic::error(base::diag::codes::E0123, self.token_span(t), msg)
                .help("choose another name");
            self.push(d);
        }
        let label = token.map(|t| Rc::<str>::from(t.text()));
        self.loops.push(LoopCtx {
            label,
            kind,
            break_ty: None,
        });
    }

    fn is_label(&self, name: &str) -> bool {
        self.loops.iter().any(|l| l.label.as_deref() == Some(name))
    }

    /// Whether `node`, which is in a nested function, is in a loop with the
    /// label `name` outside that function.
    fn labelled_outside(&self, node: Node, name: &str) -> bool {
        let parsed = self.db.get::<resolve::ParseFile>(&self.lower.file);
        let (lo, hi) = node.range();
        let mut at = Some(parsed.parse.root());
        while let Some(n) = at {
            if label_of(n).is_some_and(|t| t.text() == name) {
                return true;
            }
            at = n.child_nodes().find(|c| {
                let (from, to) = c.range();
                from <= lo && hi <= to && c.id() != node.id()
            });
        }
        false
    }
}

/// The name of the label of a loop.
fn label_of(node: Node<'_>) -> Option<Token<'_>> {
    let label = node.child_nodes().find(|n| n.kind() == SyntaxKind::LABEL)?;
    label.children().find_map(|c| match c {
        Element::Token(t) if t.kind() == SyntaxKind::IDENT => Some(t),
        _ => None,
    })
}

/// Whether a node is a statement that isn't an expression.
fn is_statement(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::LET_STMT
            | SyntaxKind::ASSIGN_STMT
            | SyntaxKind::EXPR_STMT
            | SyntaxKind::DEFER_STMT
            | SyntaxKind::GUARD_STMT
            | SyntaxKind::ITEM_STMT
    )
}

fn has_semi(node: Node) -> bool {
    node.children()
        .any(|c| matches!(c, Element::Token(t) if t.kind() == SyntaxKind::SEMI))
}

/// The variable at the root of a place: `x` in `x.a[i].b`.
pub(crate) fn place_root(node: Node) -> Option<Node> {
    match node.kind() {
        SyntaxKind::NAME_REF => Some(node),
        SyntaxKind::FIELD_EXPR | SyntaxKind::INDEX_EXPR | SyntaxKind::PAREN_EXPR => node
            .child_nodes()
            .find(|n| expr::is_expr(n.kind()))
            .and_then(place_root),
        _ => None,
    }
}

/// The spans of the parameter names of a function node.
fn param_spans(file: FileId, node: Node) -> Vec<Span> {
    let Some(list) = node
        .child_nodes()
        .find(|n| n.kind() == SyntaxKind::PARAM_LIST)
    else {
        return Vec::new();
    };
    list.child_nodes()
        .filter(|p| p.kind() == SyntaxKind::PARAM)
        .filter_map(|p| {
            p.children().find_map(|c| match c {
                Element::Token(t) if t.kind() == SyntaxKind::IDENT => {
                    let (lo, hi) = t.range();
                    Some(Span::new(file, lo, hi))
                }
                _ => None,
            })
        })
        .collect()
}

/// Whether an item with visibility `vis` declared in `(pkg, module)` can be
/// seen from `(from_pkg, from_module)`.
pub(crate) fn visible(db: &Db, vis: Vis, pkg: Pkg, module: u32, from: Option<(Pkg, u32)>) -> bool {
    from.is_none_or(|(p, m)| resolve::imports::visible(db, vis, pkg, module, p, m))
}

/// Whether a node is an expression.
pub fn is_expr_node(n: Node) -> bool {
    expr::is_expr(n.kind())
}

/// The expressions before the body of a loop, a test or a `guard`: `xs` in
/// `for x in xs { … }`. They can be blocks too.
pub fn before_body(n: Node) -> Vec<Node> {
    let mut all = expr::exprs(n);
    all.pop_if(|e| e.kind() == SyntaxKind::BLOCK);
    all
}

/// Whether a node is a pattern.
pub fn is_pat_node(n: Node) -> bool {
    pat::is_pat(n.kind())
}

pub(crate) fn is_type_child(n: Node) -> bool {
    is_type_node(n.kind())
}

/// The functions that a statement declares.
fn functions_in(node: Node) -> Vec<Node> {
    if node.kind() == SyntaxKind::FN_DECL {
        return vec![node];
    }
    let is_fn = |n: &Node| n.kind() == SyntaxKind::FN_DECL;
    node.child_nodes().filter(is_fn).collect()
}
