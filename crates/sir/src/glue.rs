//! Bodies that no source file has: the core traits of tuples and arrays,
//! and what `@derive` gives a type (`docs/internals/specs/sir.md`, generated
//! bodies).
//!
//! They are written for one concrete type, as raw SIR, and go through the
//! ownership pass like any other body. Those of arrays call a function of the
//! prelude, which has a loop: naming each item would make long arrays cost
//! too much. The derives are here until they are
//! written in Tsootr.

use crate::builder::Builder;
use crate::declare::dyn_error;
use crate::ir::*;
use base::idx::{Idx, IndexVec};
use base::source::Span;
use db::Db;
use resolve::{Modules, Pkg};
use std::rc::Rc;
use syntax::SyntaxKind as K;
use types::derives::{ErrorAttrs, Piece, field_at, names_of, read_attrs};
use types::lower::{item_in, prelude_module, with_item_node};
use types::shape::{fields, is_plain, prelude_ty, variants};
use types::{ItemRef, ItemSignature, SigKind, Ty, TyKind, pool};

/// A part of a value: its name, if it has one, and its type.
type Part = (Option<Rc<str>>, Ty);

/// What the type is made of.
enum Shape {
    /// A struct or a tuple, with the name of the struct.
    Fields(Option<Rc<str>>, Vec<Part>),
    Enum(Vec<(Rc<str>, Vec<Part>)>),
    /// An array, with the type of its items and its length as a type.
    Items(Ty, Ty),
}

/// The method `name` of `trait_` for the concrete type `ty`, whose
/// implementation follows from its structure. `None` when it doesn't:
/// scalars are up to whoever runs the code.
pub fn structural(db: &Db, trait_: &ItemRef, name: &str, ty: Ty) -> Option<Function> {
    let shape = shape(db, ty)?;
    let str_ty = prelude_ty(db, "Str", &[])?;
    let hasher = {
        let (item, _) = item_in(db, Pkg::Std, hash_module(db)?, "Hasher")?;
        pool(db).intern(TyKind::Adt(item, Rc::new([])))
    };
    let own_error = |t: Ty| prelude_ty(db, "Option", &[t]);
    use Convention::*;
    let (params, result): (Vec<(&str, Convention, Ty)>, Ty) = match (&*trait_.name, name) {
        ("Eq", "eq") => (vec![("self", Read, ty), ("other", Read, ty)], Ty::BOOL),
        ("Ord", "cmp") => (
            vec![("self", Read, ty), ("other", Read, ty)],
            prelude_ty(db, "Ordering", &[])?,
        ),
        ("Hash", "hash") => (vec![("self", Read, ty), ("h", Mut, hasher)], Ty::UNIT),
        ("Show", "show") | ("Debug", "debug") | ("Error", "code") => {
            (vec![("self", Read, ty)], str_ty)
        }
        ("Copy", "copy") => (vec![("self", Read, ty)], ty),
        ("Default", "default") => (vec![], ty),
        ("Error", "source") => (vec![("self", Read, ty)], own_error(dyn_error(db))?),
        _ => return None,
    };
    let f = header(trait_, name, &params, result);
    let mut w = Writer {
        db,
        b: Builder::new(db, f),
        ty,
        str_ty,
        shape,
    };
    match name {
        _ if w.array(name, &params, result) => {}
        "eq" => w.eq(),
        "cmp" => w.cmp(result),
        "hash" => w.hash(),
        "copy" => w.copy(),
        "default" => w.default(),
        "debug" => w.text("Debug"),
        "code" => w.code(),
        "source" => w.source(result)?,
        _ if w.derives("Error") => w.message()?,
        _ => w.text("Show"),
    }
    w.b.prune();
    Some(w.b.finish(Stage::Raw))
}

/// `From.from` as `@derive(Error)` writes it: the variant or struct of `ty`
/// whose `source` field has the type `from`.
pub fn from_source(db: &Db, trait_: &ItemRef, from: Ty, ty: Ty) -> Option<Function> {
    let f = header(trait_, "from", &[("x", Convention::Own, from)], ty);
    let shape = shape(db, ty)?;
    let mut b = Builder::new(db, f);
    let x = b.load(Load::Use, LocalId::from_usize(0));
    let v = match shape {
        Shape::Enum(all) => {
            let at = (0..all.len() as u32).find(|v| {
                let a = attrs(db, ty, Some(*v)).source;
                a.is_some_and(|i| all[*v as usize].1.get(i).is_some_and(|p| p.1 == from))
            })?;
            b.push_value(Op::MakeVariant(at, vec![x]), ty)
        }
        _ => make(&mut b, db, vec![x], ty),
    };
    b.end(Term::Return(v));
    Some(b.finish(Stage::Raw))
}

/// A body for the method `name` of `trait_` that only calls the one of the
/// value's own type. For a set of errors, it looks at which one the value
/// is; for another type, a result `Self` becomes the trait type `as_dyn`.
/// Compiled code uses these where the interpreter looks at the value.
/// `targs` are those of the trait, and then those of the method.
pub fn forward(
    db: &Db,
    trait_: &ItemRef,
    name: &Rc<str>,
    targs: &[Ty],
    ty: Ty,
    as_dyn: Ty,
) -> Option<Function> {
    let func = FnRef::TraitMethod {
        trait_: trait_.clone(),
        name: name.clone(),
    };
    let mut f = crate::declare(db, &func)?;
    let names = std::mem::take(&mut f.generics).into_iter().map(|g| g.name);
    let map: Vec<(Rc<str>, Ty)> = names.zip(targs.iter().copied()).collect();
    let put = |t: Ty, on: Ty| types::concrete::concrete_ty(db, t, Some(on), &map);
    let members = match pool(db).kind(ty) {
        TyKind::ErrorSet(all) => Some(all),
        _ => None,
    };
    let outside = if members.is_some() { ty } else { as_dyn };
    let given = f.result;
    f.locals.iter_mut().for_each(|l| l.ty = put(l.ty, ty));
    f.result = put(f.result, outside);
    (f.ret, f.fails) = (put(f.ret, outside), put(f.fails, outside));
    f.bounds.clear();
    f.clauses.clear();
    f.builtin = false;
    let result = f.result;
    // Only a result that is the value itself, or for a trait type an `Option`
    // or a `Result` of it, has another form outside.
    for on in members.as_deref().unwrap_or(&[ty]) {
        let inside = put(given, *on);
        let fits = match members {
            Some(_) => inside == result || inside == *on && result == outside,
            None => becomes_dyn(db, inside, result),
        };
        if !fits {
            return None;
        }
    }
    let rest: Vec<Convention> = f.param_locals().filter_map(|l| l.param).collect();
    let how = *rest.first()?;
    let call = |b: &mut Builder<'_>, on: Ty, this: Arg| {
        let mut args = vec![this];
        for (n, how) in rest.iter().enumerate().skip(1) {
            let of = argument(b, param(n), *how);
            args.push(of);
        }
        let callee = Callee::Fn {
            func: func.clone(),
            self_ty: Some(on),
            targs: targs.to_vec(),
        };
        let inside = put(given, on);
        let mut v = b.call_as(callee, args, inside);
        if inside != result {
            v = match members {
                Some(_) => b.push_value(Op::Widen(v), result),
                None => as_dyn_value(b, db, v, inside, result),
            };
        }
        b.end(Term::Return(v));
    };
    let mut b = Builder::new(db, f);
    let Some(members) = &members else {
        let this = argument(&mut b, param(SELF), how);
        call(&mut b, ty, this);
        return Some(b.finish(Stage::Raw));
    };
    let start = b.current();
    if how == Convention::Own {
        let value = b.load(Load::Use, param(SELF));
        let mut cases = Vec::new();
        for (n, m) in members.iter().enumerate() {
            let block = b.new_block();
            let v = b.block_param(block, *m);
            cases.push((n as u32, block));
            b.switch_to(block);
            call(&mut b, *m, Arg::Own(v));
        }
        b.switch_to(start);
        b.end(Term::SwitchVariant {
            value,
            cases,
            default: None,
        });
        return Some(b.finish(Stage::Raw));
    }
    let value = b.tag(param(SELF));
    let mut cases = Vec::new();
    for (n, m) in members.iter().enumerate() {
        let block = b.new_block();
        cases.push((n as i128, block.into()));
        b.switch_to(block);
        let at = param(SELF).project(Proj::Variant(n as u32, 0));
        let this = argument(&mut b, at, how);
        call(&mut b, *m, this);
    }
    let default = b.new_block();
    b.switch_to(default);
    b.end(Term::Unreachable);
    b.switch_to(start);
    b.end(Term::Switch {
        value,
        cases,
        default: default.into(),
    });
    Some(b.finish(Stage::Raw))
}

/// The fields of the variants of an `Option` or a `Result`.
fn wrapper_fields(db: &Db, ty: Ty) -> Option<Vec<Vec<Ty>>> {
    let TyKind::Adt(item, args) = pool(db).kind(ty) else {
        return None;
    };
    match &*item.name {
        _ if item.pkg != Pkg::Std => None,
        "Option" => Some(vec![vec![args[0]], Vec::new()]),
        "Result" => Some(vec![vec![args[0]], vec![args[1]]]),
        _ => None,
    }
}

/// Whether [`as_dyn_value`] can make a `want` of a `have`.
fn becomes_dyn(db: &Db, have: Ty, want: Ty) -> bool {
    if have == want || matches!(pool(db).kind(want), TyKind::Dyn(_)) {
        return true;
    }
    let (Some(have), Some(want)) = (wrapper_fields(db, have), wrapper_fields(db, want)) else {
        return false;
    };
    let mut fields = have.iter().flatten().zip(want.iter().flatten());
    have.len() == want.len() && fields.all(|(h, w)| becomes_dyn(db, *h, *w))
}

/// The value `v` of type `have` as a `want`, which has a trait type in its
/// place, also inside an `Option` or a `Result`.
fn as_dyn_value(b: &mut Builder<'_>, db: &Db, v: ValueId, have: Ty, want: Ty) -> ValueId {
    if have == want {
        return v;
    }
    let (Some(from), Some(to)) = (wrapper_fields(db, have), wrapper_fields(db, want)) else {
        return b.push_value(Op::MakeDyn(v), want);
    };
    let start = b.current();
    let done = b.new_block();
    let made = b.block_param(done, want);
    let mut cases = Vec::new();
    for (n, (from, to)) in from.iter().zip(&to).enumerate() {
        let block = b.new_block();
        cases.push((n as u32, block));
        let fields: Vec<ValueId> = from.iter().map(|t| b.block_param(block, *t)).collect();
        b.switch_to(block);
        let types = from.iter().zip(to);
        let fields = fields.into_iter().zip(types);
        let fields = fields.map(|(v, (h, w))| as_dyn_value(b, db, v, *h, *w));
        let fields = fields.collect();
        let whole = b.push_value(Op::MakeVariant(n as u32, fields), want);
        b.goto(done, vec![whole]);
    }
    b.switch_to(start);
    b.end(Term::SwitchVariant {
        value: v,
        cases,
        default: None,
    });
    b.switch_to(done);
    made
}

/// A body for the method `name` of `trait_` for the type `Never`. Nothing
/// calls it, because there is no value to call it on; `None` for a function
/// without `self`.
pub fn of_never(db: &Db, trait_: &ItemRef, name: &Rc<str>, targs: &[Ty]) -> Option<Function> {
    let func = FnRef::TraitMethod {
        trait_: trait_.clone(),
        name: name.clone(),
    };
    let mut f = crate::declare(db, &func)?;
    let first = f.param_locals().next()?;
    if first.name.as_deref() != Some("self") {
        return None;
    }
    let names = std::mem::take(&mut f.generics).into_iter().map(|g| g.name);
    let map: Vec<(Rc<str>, Ty)> = names.zip(targs.iter().copied()).collect();
    let put = |t: Ty| types::concrete::concrete_ty(db, t, Some(Ty::NEVER), &map);
    f.locals.iter_mut().for_each(|l| l.ty = put(l.ty));
    f.result = put(f.result);
    (f.ret, f.fails) = (put(f.ret), put(f.fails));
    f.bounds.clear();
    f.clauses.clear();
    f.builtin = false;
    let mut b = Builder::new(db, f);
    b.end(Term::Unreachable);
    Some(b.finish(Stage::Raw))
}

/// What passes the place on to a parameter with the same convention.
fn argument(b: &mut Builder<'_>, at: Place, how: Convention) -> Arg {
    match how {
        Convention::Read => Arg::Read(at),
        Convention::Mut => Arg::Mut(at),
        Convention::Own => Arg::Own(b.load(Load::Use, at)),
    }
}

fn header(trait_: &ItemRef, name: &str, params: &[(&str, Convention, Ty)], result: Ty) -> Function {
    let span = Span::new(base::source::FileId::from_usize(0), 0, 0);
    let locals = params.iter().map(|(name, c, ty)| Local {
        name: Some((*name).into()),
        ty: *ty,
        param: Some(*c),
        mutable: *c != Convention::Read,
        span,
    });
    Function {
        id: FnRef::TraitMethod {
            trait_: trait_.clone(),
            name: name.into(),
        },
        stage: Stage::Declared,
        generics: Vec::new(),
        bounds: Vec::new(),
        params: params.len() as u32,
        captures: 0,
        result,
        ret: result,
        fails: Ty::NEVER,
        caps: Vec::new(),
        self_caps: Vec::new(),
        builtin: false,
        tailrec: None,
        locals: locals.collect::<IndexVec<_, _>>(),
        names: Vec::new(),
        values: IndexVec::new(),
        blocks: IndexVec::new(),
        chained: false,
        closures: Vec::new(),
        clauses: Vec::new(),
        guards: Vec::new(),
        span,
    }
}

fn hash_module(db: &Db) -> Option<u32> {
    prelude_module(db, "Hasher")
}

fn shape(db: &Db, ty: Ty) -> Option<Shape> {
    let named = |i: &ItemRef, fs: Vec<(Rc<str>, Ty)>| {
        let tuple = |n: &str| n.is_empty() || n.starts_with(|c: char| c.is_ascii_digit());
        let parts = fs
            .into_iter()
            .map(|(n, t)| (Some(n).filter(|n| !tuple(n)), t));
        Shape::Fields(Some(i.name.clone()), parts.collect())
    };
    Some(match pool(db).kind(ty) {
        TyKind::Tuple(ts) => Shape::Fields(None, ts.iter().map(|t| (None, *t)).collect()),
        TyKind::Array(t, n) => match pool(db).length(n) {
            Some(_) => Shape::Items(t, n),
            None => return None,
        },
        TyKind::ErrorSet(ts) => {
            Shape::Enum(ts.iter().map(|t| ("".into(), vec![(None, *t)])).collect())
        }
        TyKind::Adt(item, _) => match &db.get::<ItemSignature>(&item).kind {
            SigKind::Struct(_) => named(&item, fields(db, ty)?),
            SigKind::Enum(vs) => {
                let tys = variants(db, ty)?.into_iter().zip(vs);
                let parts = tys.map(|((name, tys), v)| {
                    let names = v.fields.iter().map(|f| f.name.clone());
                    (name, names.zip(tys).collect())
                });
                Shape::Enum(parts.collect())
            }
            _ => return None,
        },
        _ => return None,
    })
}

struct Writer<'a> {
    db: &'a Db,
    b: Builder<'a>,
    ty: Ty,
    str_ty: Ty,
    shape: Shape,
}

const SELF: usize = 0;
const OTHER: usize = 1;

fn param(n: usize) -> Place {
    LocalId::from_usize(n).into()
}

impl Writer<'_> {
    fn call(&mut self, tr: &str, method: &str, on: Ty, args: Vec<Arg>, result: Ty) -> ValueId {
        let item = prelude_module(self.db, tr).and_then(|m| item_in(self.db, Pkg::Std, m, tr));
        let (trait_, _) = item.expect("a trait of the prelude");
        let func = FnRef::TraitMethod {
            trait_,
            name: method.into(),
        };
        let callee = Callee::Fn {
            func,
            self_ty: Some(on),
            targs: Vec::new(),
        };
        self.b.call_as(callee, args, result)
    }

    fn prelude(&mut self, name: &str, targs: &[Ty], args: Vec<Arg>, result: Ty) -> ValueId {
        let item = prelude_module(self.db, name).and_then(|m| item_in(self.db, Pkg::Std, m, name));
        let callee = Callee::Fn {
            func: FnRef::Item(item.expect("a function of the prelude").0),
            self_ty: None,
            targs: targs.to_vec(),
        };
        self.b.call_as(callee, args, result)
    }

    fn ret(&mut self, v: ValueId) {
        self.b.end(Term::Return(v));
    }

    fn str(&mut self, s: &str) -> ValueId {
        self.b.constant(Const::Str(s.into()), self.str_ty)
    }

    /// For an array, calls the function of the prelude that does the work of
    /// the method `name`. Says whether it did.
    fn array(&mut self, name: &str, params: &[(&str, Convention, Ty)], result: Ty) -> bool {
        let Shape::Items(item, len) = self.shape else {
            return false;
        };
        if name == "copy" && is_plain(self.db, self.ty, &[]) {
            return false;
        }
        let args = params.iter().enumerate();
        let args = args.map(|(n, p)| argument(&mut self.b, param(n), p.1));
        let args = args.collect();
        let v = self.prelude(&format!("array_{name}"), &[item, len], args, result);
        self.ret(v);
        true
    }

    /// The parts of the struct or tuple, with the step to each.
    fn parts(&mut self) -> Vec<(Proj, Part)> {
        match &self.shape {
            Shape::Fields(_, ps) => {
                let ps = ps.iter().cloned().enumerate();
                ps.map(|(i, p)| (Proj::Field(i as u32), p)).collect()
            }
            Shape::Items(..) | Shape::Enum(_) => Vec::new(),
        }
    }

    /// Runs `f` for each variant of `self`, in a block of its own, with the
    /// steps to its fields.
    fn each_variant(&mut self, mut f: impl FnMut(&mut Self, u32, Rc<str>, Vec<(Proj, Part)>)) {
        let Shape::Enum(all) = &self.shape else {
            return;
        };
        let all = all.clone();
        let value = self.b.tag(param(SELF));
        let start = self.b.current();
        let mut cases = Vec::new();
        for (v, (name, parts)) in all.into_iter().enumerate() {
            let block = self.b.new_block();
            cases.push((v as i128, block.into()));
            self.b.switch_to(block);
            let parts = parts.into_iter().enumerate();
            let parts = parts.map(|(i, p)| (Proj::Variant(v as u32, i as u32), p));
            f(self, v as u32, name, parts.collect());
        }
        let default = self.b.new_block();
        self.b.switch_to(default);
        self.b.end(Term::Unreachable);
        self.b.switch_to(start);
        self.b.end(Term::Switch {
            value,
            cases,
            default: default.into(),
        });
    }

    /// Goes on when `v` is true, and returns `false` otherwise.
    fn need(&mut self, v: ValueId) {
        let (yes, no) = (self.b.new_block(), self.b.new_block());
        self.b.end(Term::Branch(v, yes.into(), no.into()));
        self.b.switch_to(no);
        let f = self.b.constant(Const::Bool(false), Ty::BOOL);
        self.ret(f);
        self.b.switch_to(yes);
    }

    fn eq(&mut self) {
        if matches!(self.shape, Shape::Enum(_)) {
            let (a, b) = (self.b.tag(param(SELF)), self.b.tag(param(OTHER)));
            let same = self.b.binary(BinOp::Eq, a, b);
            self.need(same);
            return self.each_variant(|w, _, _, parts| w.eq_parts(parts));
        }
        let parts = self.parts();
        self.eq_parts(parts);
    }

    fn both(step: Proj) -> Vec<Arg> {
        let at = |n| Arg::Read(param(n).project(step));
        vec![at(SELF), at(OTHER)]
    }

    fn eq_parts(&mut self, parts: Vec<(Proj, Part)>) {
        for (step, (_, t)) in parts {
            let v = self.call("Eq", "eq", t, Self::both(step), Ty::BOOL);
            self.need(v);
        }
        let t = self.b.constant(Const::Bool(true), Ty::BOOL);
        self.ret(t);
    }

    fn cmp(&mut self, ordering: Ty) {
        let done = |w: &mut Self, v: u32| {
            let o = w.b.push_value(Op::MakeVariant(v, Vec::new()), ordering);
            w.ret(o);
        };
        if matches!(self.shape, Shape::Enum(_)) {
            let (a, b) = (self.b.tag(param(SELF)), self.b.tag(param(OTHER)));
            for (op, v) in [(BinOp::Lt, 0), (BinOp::Gt, 2)] {
                let (yes, no) = (self.b.new_block(), self.b.new_block());
                let c = self.b.binary(op, a, b);
                self.b.end(Term::Branch(c, yes.into(), no.into()));
                self.b.switch_to(yes);
                done(self, v);
                self.b.switch_to(no);
            }
            return self.each_variant(|w, _, _, parts| w.cmp_parts(parts, ordering));
        }
        let parts = self.parts();
        self.cmp_parts(parts, ordering);
    }

    /// `Less`, `Equal` and `Greater` are the variants 0, 1 and 2.
    fn cmp_parts(&mut self, parts: Vec<(Proj, Part)>, ordering: Ty) {
        for (step, (_, t)) in parts {
            let value = self.call("Ord", "cmp", t, Self::both(step), ordering);
            let blocks = [0, 1, 2].map(|v| (v, self.b.new_block()));
            self.b.end(Term::SwitchVariant {
                value,
                cases: blocks.to_vec(),
                default: None,
            });
            for v in [0, 2] {
                self.b.switch_to(blocks[v as usize].1);
                let o = self.b.push_value(Op::MakeVariant(v, Vec::new()), ordering);
                self.ret(o);
            }
            self.b.switch_to(blocks[1].1);
        }
        let o = self.b.push_value(Op::MakeVariant(1, Vec::new()), ordering);
        self.ret(o);
    }

    fn hash(&mut self) {
        if matches!(self.shape, Shape::Enum(_)) {
            let tag = self.b.tag(param(SELF));
            let args = vec![Arg::Lend(tag), Arg::Mut(param(OTHER))];
            self.call("Hash", "hash", Ty::INT, args, Ty::UNIT);
            return self.each_variant(|w, _, _, parts| w.hash_parts(parts));
        }
        let parts = self.parts();
        self.hash_parts(parts);
    }

    fn hash_parts(&mut self, parts: Vec<(Proj, Part)>) {
        for (step, (_, t)) in parts {
            let args = vec![Arg::Read(param(SELF).project(step)), Arg::Mut(param(OTHER))];
            self.call("Hash", "hash", t, args, Ty::UNIT);
        }
        let u = self.b.unit();
        self.ret(u);
    }

    fn copy(&mut self) {
        if is_plain(self.db, self.ty, &[]) {
            let v = self.b.load(Load::Use, param(SELF));
            return self.ret(v);
        }
        let ty = self.ty;
        // The fields that share their place are plain, so the bytes are the
        // whole value.
        if types::layout::is_overlay(self.db, ty)
            && let Some(sys) = self.db.get::<Modules>(&Pkg::Std).find("sys")
        {
            let item = ItemRef {
                pkg: Pkg::Std,
                module: sys,
                name: "bits_of".into(),
            };
            let callee = Callee::Fn {
                func: FnRef::Item(item),
                self_ty: None,
                targs: vec![ty, ty],
            };
            let v = self.b.call_as(callee, vec![Arg::Read(param(SELF))], ty);
            return self.ret(v);
        }
        if matches!(self.shape, Shape::Enum(_)) {
            return self.each_variant(|w, v, _, parts| {
                let vs = w.copies(parts);
                let v = w.b.push_value(Op::MakeVariant(v, vs), ty);
                w.ret(v);
            });
        }
        let parts = self.parts();
        let vs = self.copies(parts);
        let v = make(&mut self.b, self.db, vs, ty);
        self.ret(v);
    }

    fn copies(&mut self, parts: Vec<(Proj, Part)>) -> Vec<ValueId> {
        let parts = parts.into_iter();
        let one = |(step, (_, t)): (Proj, Part)| {
            let at = Arg::Read(param(SELF).project(step));
            self.call("Copy", "copy", t, vec![at], t)
        };
        parts.map(one).collect()
    }

    /// The first variant without fields, or the default of each part.
    fn default(&mut self) {
        let ty = self.ty;
        let v = match &self.shape {
            Shape::Enum(all) => {
                let v = all.iter().position(|v| v.1.is_empty()).unwrap_or(0);
                self.b.push_value(Op::MakeVariant(v as u32, Vec::new()), ty)
            }
            Shape::Items(..) => unreachable!("done by `array`"),
            Shape::Fields(_, parts) => {
                let parts = parts.clone();
                let written = self.written_defaults();
                let mut vs = Vec::new();
                for (i, (_, t)) in parts.into_iter().enumerate() {
                    vs.push(match written.get(i) {
                        Some(Some(c)) => self.b.call_as(c.clone(), Vec::new(), t),
                        _ => self.call("Default", "default", t, Vec::new(), t),
                    });
                }
                make(&mut self.b, self.db, vs, ty)
            }
        };
        self.ret(v);
    }

    /// For each field of the struct, the function of the default written in
    /// its declaration.
    fn written_defaults(&self) -> Vec<Option<Callee>> {
        let TyKind::Adt(item, args) = pool(self.db).kind(self.ty) else {
            return Vec::new();
        };
        let sig = self.db.get::<ItemSignature>(&item);
        let SigKind::Struct(fields) = &sig.kind else {
            return Vec::new();
        };
        let fields = fields.iter().zip(0..);
        let one = |(f, index): (&types::signature::Field, u32)| {
            f.has_default.then(|| Callee::Fn {
                func: FnRef::FieldDefault {
                    item: item.clone(),
                    index,
                },
                self_ty: None,
                targs: args.to_vec(),
            })
        };
        fields.map(one).collect()
    }

    // ---- Text ---------------------------------------------------------------

    /// The value as `trait_` (`Show` or `Debug`) shows it.
    fn text(&mut self, trait_: &'static str) {
        if let Shape::Enum(_) = &self.shape {
            return self.each_variant(|w, _, name, parts| {
                if parts.is_empty() {
                    let v = w.str(&name);
                    return w.ret(v);
                }
                w.listed(trait_, &format!("{name}("), parts, ")");
            });
        }
        // A range is shown as it is written.
        if matches!(pool(self.db).kind(self.ty), TyKind::Adt(i, _) if i.pkg == Pkg::Std && &*i.name == "Range")
        {
            return self.range_text(trait_);
        }
        let parts = self.parts();
        let (open, close) = match &self.shape {
            Shape::Fields(Some(name), p) if p.is_empty() => {
                let v = format!("{name} {{}}");
                let v = self.str(&v);
                return self.ret(v);
            }
            Shape::Fields(Some(name), p) if p[0].0.is_some() => (format!("{name} {{ "), " }"),
            Shape::Fields(Some(name), _) => (format!("{name}("), ")"),
            Shape::Fields(None, p) if p.len() == 1 => ("(".to_string(), ",)"),
            Shape::Fields(None, _) => ("(".to_string(), ")"),
            _ => ("[".to_string(), "]"),
        };
        self.listed(trait_, &open, parts, close);
    }

    fn shown(&mut self, trait_: &'static str, step: Proj, t: Ty) -> ValueId {
        let method = match trait_ {
            "Show" => "show",
            _ => "debug",
        };
        let at = Arg::Read(param(SELF).project(step));
        self.call(trait_, method, t, vec![at], self.str_ty)
    }

    fn listed(&mut self, trait_: &'static str, open: &str, parts: Vec<(Proj, Part)>, close: &str) {
        let mut pieces = Vec::new();
        let mut before = open.to_string();
        for (i, (step, (name, t))) in parts.into_iter().enumerate() {
            if i > 0 {
                before.push_str(", ");
            }
            if let Some(n) = name {
                before.push_str(&n);
                before.push_str(": ");
            }
            let text = std::mem::take(&mut before);
            if !text.is_empty() {
                pieces.push(self.str(&text));
            }
            pieces.push(self.shown(trait_, step, t));
        }
        before.push_str(close);
        pieces.push(self.str(&before));
        let v = self.b.push_value(Op::Concat(pieces), self.str_ty);
        self.ret(v);
    }

    fn range_text(&mut self, trait_: &'static str) {
        let parts = self.parts();
        let t = parts[0].1.1;
        let inclusive = self.b.load(Load::Use, param(SELF).project(Proj::Field(2)));
        let (yes, no) = (self.b.new_block(), self.b.new_block());
        self.b.end(Term::Branch(inclusive, yes.into(), no.into()));
        for (block, dots) in [(yes, "..="), (no, "..")] {
            self.b.switch_to(block);
            let a = self.shown(trait_, parts[0].0, t);
            let dots = self.str(dots);
            let b = self.shown(trait_, parts[1].0, t);
            let v = self.b.push_value(Op::Concat(vec![a, dots, b]), self.str_ty);
            self.ret(v);
        }
    }

    // ---- Errors -------------------------------------------------------------

    fn derives(&self, name: &str) -> bool {
        let TyKind::Adt(item, _) = pool(self.db).kind(self.ty) else {
            return false;
        };
        let index = self.db.get::<types::traits::TraitImpls>(&());
        index
            .derived
            .iter()
            .any(|d| d.ty == item && *d.trait_.name == *name)
    }

    /// `Show` of an error: its `msg`.
    fn message(&mut self) -> Option<()> {
        let ty = self.ty;
        if matches!(self.shape, Shape::Enum(_)) {
            self.each_variant(|w, v, name, parts| {
                let msg = attrs(w.db, ty, Some(v)).msg;
                w.formatted(
                    msg.unwrap_or_else(|| vec![Piece::Text(name.to_string())]),
                    &parts,
                );
            });
        } else {
            let msg = attrs(self.db, ty, None).msg?;
            let parts = self.parts();
            self.formatted(msg, &parts);
        }
        Some(())
    }

    fn formatted(&mut self, msg: Vec<Piece>, parts: &[(Proj, Part)]) {
        let names = parts.iter().zip(0..);
        let names: Vec<Rc<str>> = names
            .map(|(p, i)| p.1.0.clone().unwrap_or_else(|| i.to_string().into()))
            .collect();
        let mut pieces = Vec::new();
        for p in msg {
            let (name, spec) = match p {
                Piece::Text(t) => {
                    pieces.push(self.str(&t));
                    continue;
                }
                Piece::Field(name, spec) => (name, spec),
            };
            let Some((step, (_, t))) = field_at(&names, &name).map(|i| parts[i].clone()) else {
                continue;
            };
            let at = Arg::Read(param(SELF).project(step));
            pieces.push(match spec.as_str() {
                "" => self.shown("Show", step, t),
                "?" => self.shown("Debug", step, t),
                "#?" => self.prelude("debug_lines", &[t], vec![at], self.str_ty),
                spec => {
                    let s = self.str(spec);
                    let args = vec![at, Arg::Lend(s)];
                    self.prelude("format_with", &[t], args, self.str_ty)
                }
            });
        }
        let v = self.b.push_value(Op::Concat(pieces), self.str_ty);
        self.ret(v);
    }

    fn code(&mut self) {
        let ty = self.ty;
        if matches!(self.shape, Shape::Enum(_)) {
            return self.each_variant(|w, v, name, _| {
                let code = attrs(w.db, ty, Some(v)).code;
                let v = w.str(&code.unwrap_or_else(|| snake_case(&name)));
                w.ret(v);
            });
        }
        let name = match &self.shape {
            Shape::Fields(Some(n), _) => n.to_string(),
            _ => String::new(),
        };
        let code = attrs(self.db, ty, None).code;
        let v = self.str(&code.unwrap_or_else(|| snake_case(&name)));
        self.ret(v);
    }

    fn source(&mut self, option: Ty) -> Option<()> {
        let ty = self.ty;
        let give = |w: &mut Self, at: Option<usize>, parts: &[(Proj, Part)]| {
            let v = match at.map(|i| parts[i].clone()) {
                Some((step, (_, t))) => {
                    let error = dyn_error(w.db);
                    let at = Arg::Read(param(SELF).project(step));
                    // The error keeps its source, so the caller gets what
                    // can be read of it.
                    let e = w.prelude("seen", &[t], vec![at], error);
                    w.b.push_value(Op::MakeVariant(0, vec![e]), option)
                }
                None => w.b.push_value(Op::MakeVariant(1, Vec::new()), option),
            };
            w.ret(v);
        };
        if matches!(self.shape, Shape::Enum(_)) {
            self.each_variant(|w, v, _, parts| {
                let at = attrs(w.db, ty, Some(v)).source;
                give(w, at, &parts);
            });
        } else {
            let parts = self.parts();
            let at = attrs(self.db, ty, None).source;
            give(self, at, &parts);
        }
        Some(())
    }
}

/// `InsufficientFunds` as `insufficient_funds`.
pub fn snake_case(name: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = name.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if c.is_ascii_uppercase() {
            let word = i > 0
                && (!chars[i - 1].is_ascii_uppercase()
                    || chars.get(i + 1).is_some_and(|n| n.is_ascii_lowercase()));
            if word && !out.ends_with('_') {
                out.push('_');
            }
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// The attributes of the struct `ty`, or of its variant number `variant`.
fn attrs(db: &Db, ty: Ty, variant: Option<u32>) -> ErrorAttrs {
    let TyKind::Adt(item, _) = pool(db).kind(ty) else {
        return ErrorAttrs::default();
    };
    let found = with_item_node(db, &item, |_, node| {
        let node = match variant {
            None => node,
            Some(v) => node
                .child_nodes()
                .find(|n| n.kind() == K::VARIANT_LIST)?
                .child_nodes()
                .filter(|n| n.kind() == K::VARIANT)
                .nth(v as usize)?,
        };
        Some(read_attrs(node, &fields_of(db, &item, variant)))
    });
    found.flatten().unwrap_or_default()
}

fn fields_of(db: &Db, item: &ItemRef, variant: Option<u32>) -> Vec<Rc<str>> {
    let sig = db.get::<ItemSignature>(item);
    let fields = match (&sig.kind, variant) {
        (SigKind::Struct(f), None) => f,
        (SigKind::Enum(vs), Some(v)) => &vs[v as usize].fields,
        _ => return Vec::new(),
    };
    names_of(fields)
}

/// Builds a value from all its parts, and checks its invariant.
fn make(b: &mut Builder<'_>, db: &Db, parts: Vec<ValueId>, ty: Ty) -> ValueId {
    let v = b.push_value(Op::Make(parts), ty);
    if let Some((item, targs)) = crate::declare::invariant(db, ty) {
        let f = Callee::Fn {
            func: FnRef::Invariant(item),
            self_ty: None,
            targs,
        };
        b.call_as(f, vec![Arg::Lend(v)], Ty::UNIT);
    }
    v
}
