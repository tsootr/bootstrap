//! What the checker finds out about a body and lowering needs: the types of
//! expressions, what names and calls refer to, the shape of patterns, and
//! where errors go.
//!
//! Bodies are checked once: the ownership pass, a part of `tsootr check`,
//! needs their facts too. Each fact belongs to a node of the syntax tree, by
//! its position ([`Node::id`]).

use super::Checker;
use super::pat::{Ctor, Pat};
use crate::fnref::FnRef;
use crate::signature::FnSig;
use crate::ty::{Convention, Ty, TyKind};
use db::{StableHash, StableHasher, stable_hash_fields};
use std::rc::Rc;
use syntax::Node;

/// A function with everything a call needs to pick it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FnUse {
    pub func: FnRef,
    /// The type that implements the trait, for a method of a trait.
    pub self_ty: Option<Ty>,
    pub targs: Vec<Ty>,
    /// A method of a capability, called on the implementation provided.
    pub cap: bool,
}

/// What a name, a path or the callee of a call refers to. A name without
/// this fact is a local variable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Def {
    Fn(FnUse),
    /// A module-level `val`, or one of an `impl` block.
    Const(FnUse),
    /// The case with this number of the variant that is the type.
    Variant(u32),
    /// The struct that is the type: `Marker`, `UserId(…)`.
    Struct,
    /// A conversion between number types: `Int32(x)`.
    Convert,
    /// The name of a type as a value of type `Type`.
    Type(Ty),
    /// A field of a struct or a tuple, by its number.
    Field(u32),
    /// A value of a function type.
    Value,
    /// On a `for` loop: the value is an iterator.
    Iterator,
    /// On a `for` loop: the value gives an iterator of this type.
    Iterable(Ty),
    /// On a pattern of `catch`: the error type it matches, by its number
    /// among those caught.
    Member(u32),
    /// On a binding of `using`: the capability provided; `None` for `Std`.
    Capability(Option<crate::ItemRef>),
    /// On a `spawn`: whether its errors go to a `join` that surely runs, and
    /// not to the scope.
    Spawn {
        joined: bool,
    },
}

/// A call, after inference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallFact {
    pub callee: Def,
    /// The function has a receiver, which is the value before the `.`.
    pub recv: Option<Convention>,
    /// For each argument in the order written, the number of its parameter.
    pub args: Vec<u32>,
    /// The parameters, without the receiver.
    pub params: Vec<(Convention, Ty)>,
    pub ret: Ty,
    /// The error set; `Never` for a call that can't fail.
    pub fails: Ty,
}

/// A `try`, a `fail`, or a closure given to `Result.of`.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct TryFact {
    /// `try` on an `Option`: `none` leaves the function.
    pub option: bool,
    /// The error sets of what can fail here.
    pub errors: Vec<Ty>,
    /// The errors that convert through `From`: the type, and the member of
    /// the error set it becomes.
    pub from: Vec<(Ty, Ty)>,
}

impl TryFact {
    /// Whether an error or a `none` can leave the function here.
    pub fn leaves(&self) -> bool {
        self.option || self.errors.iter().any(|t| *t != Ty::NEVER)
    }
}

/// A template literal, such as `term"…"`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateFact {
    /// The type that its tag names.
    pub format: Ty,
    /// The associated types `Plan` and `Value` of the format.
    pub plan: Ty,
    pub value: Ty,
    /// How each value becomes a `Value`.
    pub slots: Vec<Inserted>,
}

/// How a value of a template literal becomes a value of its format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Inserted {
    Same,
    /// Through `From`.
    Converted,
    /// Through `From<Str>`, from its text.
    Text,
}

/// A body that was checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Body {
    pub func: FnRef,
    /// The declaration, or the expression of a value.
    pub node: u32,
    /// The signature, for [`FnRef::At`] functions.
    pub sig: Option<Rc<FnSig>>,
    /// The type of the value, for constants and defaults.
    pub ty: Ty,
}

/// The facts of a file. Each list is sorted by node.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Facts {
    /// In the order of the source.
    pub bodies: Vec<Body>,
    /// The type of each expression, before it is converted to the type its
    /// context expects.
    pub types: Vec<(u32, Ty)>,
    pub defs: Vec<(u32, Def)>,
    pub calls: Vec<(u32, CallFact)>,
    /// Each whole pattern, with the type of the value it matches.
    pub pats: Vec<(u32, (Ty, Pat))>,
    pub tries: Vec<(u32, TryFact)>,
    /// The expressions whose value is read through `SinglePtr`, `SharedPtr` or `SyncSharedPtr`,
    /// and through how many of them. For `x?.f`, it is the value inside the
    /// `Option` that is read through.
    pub through: Vec<(u32, u32)>,
    /// For each `catch`, the error types it handles. For each `scope`, those
    /// that its tasks give it.
    pub caught: Vec<(u32, Vec<Ty>)>,
    /// The failing calls given to an assertion, and the error types of each:
    /// their value is a `Result`.
    pub captured: Vec<(u32, Vec<Ty>)>,
    /// The literals that became a value of another type through `From`: the
    /// type they have by themselves.
    pub literals: Vec<(u32, Ty)>,
    /// The arguments of `comptime` parameters that are computed as if they
    /// were written with `comptime`, such as `P.LIMIT`.
    pub computed: Vec<u32>,
    /// The expressions whose value nothing uses.
    pub ignored: Vec<u32>,
    pub templates: Vec<(u32, TemplateFact)>,
}

fn at<'a, T>(list: &'a [(u32, T)], node: Node) -> Option<&'a T> {
    let i = list.binary_search_by_key(&node.id(), |e| e.0).ok()?;
    Some(&list[i].1)
}

impl Facts {
    pub fn ty(&self, node: Node) -> Option<Ty> {
        at(&self.types, node).copied()
    }

    pub fn def(&self, node: Node) -> Option<&Def> {
        at(&self.defs, node)
    }

    pub fn call(&self, node: Node) -> Option<&CallFact> {
        at(&self.calls, node)
    }

    pub fn pat(&self, node: Node) -> Option<&(Ty, Pat)> {
        at(&self.pats, node)
    }

    pub fn tried(&self, node: Node) -> Option<&TryFact> {
        at(&self.tries, node)
    }

    /// Whether `node` is computed as if it were written with `comptime`.
    pub fn is_computed(&self, node: Node) -> bool {
        self.computed.binary_search(&node.id()).is_ok()
    }

    pub fn through(&self, node: Node) -> u32 {
        at(&self.through, node).copied().unwrap_or(0)
    }

    pub fn caught(&self, node: Node) -> Option<&[Ty]> {
        at(&self.caught, node).map(|v| &**v)
    }

    pub fn captured(&self, node: Node) -> Option<&[Ty]> {
        at(&self.captured, node).map(|v| &**v)
    }

    /// The type that a literal has before it is converted.
    pub fn literal(&self, node: Node) -> Option<Ty> {
        at(&self.literals, node).copied()
    }

    pub fn template(&self, node: Node) -> Option<&TemplateFact> {
        at(&self.templates, node)
    }

    pub(crate) fn append(&mut self, mut o: Facts) {
        self.bodies.append(&mut o.bodies);
        self.types.append(&mut o.types);
        self.defs.append(&mut o.defs);
        self.calls.append(&mut o.calls);
        self.pats.append(&mut o.pats);
        self.tries.append(&mut o.tries);
        self.through.append(&mut o.through);
        self.caught.append(&mut o.caught);
        self.captured.append(&mut o.captured);
        self.literals.append(&mut o.literals);
        self.templates.append(&mut o.templates);
        self.computed.append(&mut o.computed);
        self.ignored.append(&mut o.ignored);
    }

    /// Sorts each list, and keeps the last fact of a node checked twice.
    pub(crate) fn sort(&mut self) {
        fn sort<T>(list: &mut Vec<(u32, T)>) {
            if list.is_sorted_by(|a, b| a.0 < b.0) {
                return;
            }
            list.reverse();
            list.sort_by_key(|e| e.0);
            list.dedup_by_key(|e| e.0);
        }
        sort(&mut self.types);
        sort(&mut self.defs);
        sort(&mut self.calls);
        sort(&mut self.pats);
        sort(&mut self.tries);
        sort(&mut self.through);
        sort(&mut self.caught);
        sort(&mut self.captured);
        sort(&mut self.literals);
        sort(&mut self.templates);
        self.computed.sort_unstable();
        self.computed.dedup();
        self.ignored.sort_unstable();
        self.ignored.dedup();
    }
}

impl Checker<'_> {
    /// Turns recording on, for the body `body`.
    pub fn record(mut self, body: Option<Body>) -> Self {
        if let Some(b) = body {
            self.facts = Some(Box::new(Facts {
                bodies: vec![b],
                ..Facts::default()
            }));
        }
        self
    }

    pub(crate) fn note_ty(&mut self, node: Node, ty: Ty) {
        self.open_expr(node, ty);
        if let Some(f) = &mut self.facts {
            f.types.push((node.id(), ty));
        }
    }

    pub(crate) fn note_computed(&mut self, node: Node) {
        if let Some(f) = &mut self.facts {
            f.computed.push(node.id());
        }
    }

    pub(crate) fn note_def(&mut self, node: Node, def: Def) {
        if let Some(f) = &mut self.facts {
            f.defs.push((node.id(), def));
        }
    }

    pub(crate) fn note_pat(&mut self, node: Node, ty: Ty, pat: &Pat) {
        if let Some(f) = &mut self.facts {
            f.pats.push((node.id(), (ty, pat.clone())));
        }
    }

    /// The facts with their types resolved, at the end of the body.
    pub(crate) fn take_facts(&mut self) -> Facts {
        let Some(mut f) = self.facts.take() else {
            return Facts::default();
        };
        f.through = self.through.iter().map(|t| (t.0, t.1)).collect();
        for (_, t) in f.types.iter_mut().chain(&mut f.literals) {
            *t = self.final_ty(*t);
        }
        for (_, d) in &mut f.defs {
            self.final_def(d);
        }
        for (_, c) in &mut f.calls {
            self.final_def(&mut c.callee);
            for (_, t) in &mut c.params {
                *t = self.final_ty(*t);
            }
            c.ret = self.final_ty(c.ret);
            // Nothing decided what the call fails with: it can't fail.
            c.fails = match self.final_ty(c.fails) {
                t if matches!(self.kind(t), TyKind::Error | TyKind::Infer(_)) => Ty::NEVER,
                t => t,
            };
        }
        for (_, (t, _)) in &mut f.pats {
            *t = self.final_ty(*t);
        }
        for (_, t) in &mut f.tries {
            for e in &mut t.errors {
                *e = self.final_ty(*e);
            }
            for (a, b) in &mut t.from {
                *a = self.final_ty(*a);
                *b = self.final_ty(*b);
            }
        }
        for (_, t) in &mut f.templates {
            for t in [&mut t.format, &mut t.plan, &mut t.value] {
                *t = self.final_ty(*t);
            }
        }
        for (_, tys) in f.caught.iter_mut().chain(&mut f.captured) {
            for t in tys {
                *t = self.final_ty(*t);
            }
        }
        *f
    }

    fn final_def(&mut self, d: &mut Def) {
        match d {
            Def::Fn(u) | Def::Const(u) => {
                u.self_ty = u.self_ty.map(|t| self.final_ty(t));
                for t in &mut u.targs {
                    *t = self.final_ty(*t);
                }
            }
            Def::Iterable(t) | Def::Type(t) => *t = self.final_ty(*t),
            _ => {}
        }
    }

    fn final_ty(&mut self, t: Ty) -> Ty {
        if self.infer.pool.is_settled(t) {
            return t;
        }
        let t = self.infer.resolve(t);
        let t = self.normalize(t);
        self.infer.resolve(t)
    }
}

stable_hash_fields!(FnUse {
    func,
    self_ty,
    targs,
    cap
});
stable_hash_fields!(CallFact {
    callee,
    recv,
    args,
    params,
    ret,
    fails
});
stable_hash_fields!(TryFact {
    option,
    errors,
    from
});
stable_hash_fields!(Body {
    func,
    node,
    sig,
    ty
});
stable_hash_fields!(Facts {
    bodies,
    types,
    defs,
    calls,
    pats,
    tries,
    through,
    caught,
    captured,
    literals,
    computed,
    ignored,
    templates
});
stable_hash_fields!(TemplateFact {
    format,
    plan,
    value,
    slots
});

impl StableHash for Inserted {
    fn stable_hash(&self, h: &mut StableHasher) {
        (*self as u8).stable_hash(h);
    }
}

impl StableHash for Def {
    fn stable_hash(&self, h: &mut StableHasher) {
        match self {
            Def::Fn(u) => (0u8, u).stable_hash(h),
            Def::Const(u) => (1u8, u).stable_hash(h),
            Def::Variant(n) => (2u8, n).stable_hash(h),
            Def::Struct => 3u8.stable_hash(h),
            Def::Convert => 4u8.stable_hash(h),
            Def::Field(n) => (5u8, n).stable_hash(h),
            Def::Value => 6u8.stable_hash(h),
            Def::Iterator => 7u8.stable_hash(h),
            Def::Iterable(t) => (8u8, t).stable_hash(h),
            Def::Member(n) => (9u8, n).stable_hash(h),
            Def::Type(t) => (11u8, t).stable_hash(h),
            Def::Capability(c) => (10u8, c).stable_hash(h),
            Def::Spawn { joined } => (12u8, joined).stable_hash(h),
        }
    }
}

impl StableHash for Pat {
    fn stable_hash(&self, h: &mut StableHasher) {
        match self {
            Pat::Wild => 0u8.stable_hash(h),
            Pat::Bind(b, p) => {
                (1u8, &b.name).stable_hash(h);
                (b.span, b.mutable).stable_hash(h);
                p.stable_hash(h);
            }
            Pat::Ctor(c, args) => {
                match c {
                    Ctor::Variant(n) => (2u8, n).stable_hash(h),
                    Ctor::Bool(b) => (3u8, b).stable_hash(h),
                    Ctor::Single => 4u8.stable_hash(h),
                    Ctor::List(n) => (5u8, n).stable_hash(h),
                    Ctor::ListRest(p, s) => (6u8, (p, s)).stable_hash(h),
                    Ctor::Lit(s) => (7u8, s).stable_hash(h),
                    Ctor::Deref => 9u8.stable_hash(h),
                }
                args.stable_hash(h);
            }
            Pat::Or(alts) => (8u8, alts).stable_hash(h),
        }
    }
}
