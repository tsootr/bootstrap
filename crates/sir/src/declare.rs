//! From the signatures of the checker to the headers of SIR functions.

use crate::ir::*;
use base::idx::IndexVec;
use base::source::{FileId, Span};
use db::Db;
use resolve::{ItemKind, ModuleItems, Pkg};
use std::rc::Rc;
use syntax::SyntaxKind;
use types::builtins::STD_CAPABILITIES;
use types::check::Checker;
use types::concrete::{Args, normal};
use types::lower::{item_in, prelude_module, std_capability};
use types::shape::prelude_ty;
use types::signature::{FnSig, Generic, Impl, Impls, Receiver};
use types::{
    Body, BodyFacts, ConstTy, Convention, ItemRef, ItemSignature, ModuleImpls, SigKind, Ty, TyKind,
    pool,
};

/// The type a body returns: `Result<T, E>` for a function that can fail.
pub fn result_ty(db: &Db, ret: Ty, fails: Ty) -> Ty {
    if fails == Ty::NEVER {
        ret
    } else {
        prelude_ty(db, "Result", &[ret, fails]).unwrap_or(Ty::ERROR)
    }
}

/// What a call needs to know about a function, with the call's type
/// arguments put in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    pub params: Vec<(Convention, Ty)>,
    pub result: Ty,
}

/// Where a function is declared.
struct Found {
    sig: FnSig,
    /// The type parameters of the `impl` block or the trait.
    outer: Vec<Generic>,
    wheres: Vec<(Ty, Vec<Ty>)>,
    self_ty: Option<Ty>,
    /// Within a trait, `Self` implements it.
    self_bound: Option<Ty>,
}

fn find(db: &Db, func: &FnRef) -> Option<Found> {
    match func {
        FnRef::Item(item) => {
            let sig = db.get::<ItemSignature>(item);
            let SigKind::Fn(f) = &sig.kind else {
                return None;
            };
            Some(Found::alone(f.clone()))
        }
        FnRef::Method { imp, name } => {
            let impls: Rc<Impls> = db.get::<ModuleImpls>(&(imp.pkg, imp.module));
            let imp = impls.impls.get(imp.index as usize)?;
            let sig = imp.methods.iter().find(|m| m.name == *name)?.clone();
            Some(Found::of_impl(imp, sig))
        }
        FnRef::TraitMethod { trait_, name } => {
            let sig = db.get::<ItemSignature>(trait_);
            let SigKind::Trait {
                methods, consts, ..
            } = &sig.kind
            else {
                return None;
            };
            let mut all = methods.iter().chain(consts);
            let pool = pool(db);
            let args = sig.generics.iter();
            let args = args.map(|g| pool.intern(TyKind::Param(g.name.clone())));
            let this = TyKind::Trait(trait_.clone(), args.collect());
            Some(Found {
                sig: all.find(|m| m.name == *name)?.clone(),
                outer: sig.generics.clone(),
                wheres: sig.wheres.clone(),
                self_ty: Some(pool.intern(TyKind::SelfTy)),
                self_bound: Some(pool.intern(this)),
            })
        }
        FnRef::Subscript {
            imp,
            index,
            mutable,
        } => {
            let impls: Rc<Impls> = db.get::<ModuleImpls>(&(imp.pkg, imp.module));
            let imp = impls.impls.get(imp.index as usize)?;
            let mut sig = imp.subscripts.get(*index as usize)?.clone();
            sig.receiver = Some(if *mutable {
                Receiver::Mut
            } else {
                Receiver::Read
            });
            Some(Found::of_impl(imp, sig))
        }
        FnRef::AssocConst { imp, name } => {
            let impls: Rc<Impls> = db.get::<ModuleImpls>(&(imp.pkg, imp.module));
            let imp = impls.impls.get(imp.index as usize)?;
            let sig = imp.consts.iter().find(|c| c.name == *name)?.clone();
            Some(Found::of_impl(imp, sig))
        }
        FnRef::Const(item) => {
            let ty = db.get::<ConstTy>(item);
            let sig = FnSig::of_value(item.name.clone(), ty, item_span(db, item)?);
            Some(Found::alone(sig))
        }
        FnRef::Default { of, index } => {
            let mut found = find(db, of)?;
            let param = found.sig.params.get(*index as usize)?.clone();
            found.sig.params.clear();
            found.sig.receiver = None;
            found.sig.ret = param.ty;
            found.sig.fails = Ty::NEVER;
            found.sig.builtin = false;
            Some(found)
        }
        FnRef::FieldDefault { item, index } => {
            let sig = db.get::<ItemSignature>(item);
            let SigKind::Struct(fields) = &sig.kind else {
                return None;
            };
            let field = fields.get(*index as usize)?;
            let name = field.name.clone().unwrap_or_default();
            Some(Found {
                outer: sig.generics.clone(),
                wheres: sig.wheres.clone(),
                ..Found::alone(FnSig::of_value(name, field.ty, item_span(db, item)?))
            })
        }
        FnRef::At { file, node } => {
            let facts = db.get::<BodyFacts>(file);
            let body = facts.bodies.iter().find(|b| b.func == *func)?;
            Some(find_body(db, *file, *node, body))
        }
        FnRef::Closure { .. } | FnRef::Layout { .. } => None,
        FnRef::Checked(of) | FnRef::Direct(of) => find(db, of),
        FnRef::Invariant(item) => {
            let sig = db.get::<ItemSignature>(item);
            let pool = pool(db);
            let args = sig.generics.iter();
            let args = args.map(|g| pool.intern(TyKind::Param(g.name.clone())));
            let this = TyKind::Adt(item.clone(), args.collect());
            let mut f = FnSig::of_value(item.name.clone(), Ty::UNIT, item_span(db, item)?);
            f.receiver = Some(Receiver::Read);
            Some(Found {
                outer: sig.generics.clone(),
                wheres: sig.wheres.clone(),
                self_ty: Some(pool.intern(this)),
                ..Found::alone(f)
            })
        }
        FnRef::Why(of) => {
            let mut found = find(db, of)?;
            found.sig.ret = prelude_ty(db, "Str", &[]).unwrap_or(Ty::ERROR);
            Some(found)
        }
    }
}

/// What is checked around a call.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Checks {
    pub requires: bool,
    pub ensures: bool,
    pub invariant: bool,
    /// Other packages can call the function.
    pub public: bool,
}

impl Checks {
    pub fn any(&self) -> bool {
        self.requires || self.ensures || self.invariant
    }
}

/// What is checked around a call of `func`, whose header is `f`.
pub fn checks(db: &Db, func: &FnRef, f: &Function) -> Checks {
    let facts;
    let found;
    let sig = match func {
        FnRef::Item(_) | FnRef::Method { .. } | FnRef::TraitMethod { .. } => {
            found = find(db, func);
            found.as_ref().map(|f| &f.sig)
        }
        FnRef::At { file, .. } => {
            facts = db.get::<BodyFacts>(file);
            let body = facts.bodies.iter().find(|b| b.func == *func);
            body.and_then(|b| b.sig.as_deref())
        }
        _ => None,
    };
    let Some(sig) = sig else {
        return Checks::default();
    };
    let this = f.locals.iter().next().map(|l| l.ty);
    let changes = sig.receiver == Some(Receiver::Mut);
    let public = match func {
        FnRef::TraitMethod { trait_, .. } => {
            let items = db.get::<ModuleItems>(&(trait_.pkg, trait_.module));
            let mut all = items.items.iter();
            all.any(|i| i.decl.name == trait_.name && i.decl.vis == resolve::Vis::Pub)
        }
        _ => sig.vis == resolve::Vis::Pub,
    };
    Checks {
        requires: sig.requires,
        ensures: sig.ensures,
        invariant: changes && this.is_some_and(|t| invariant_of(db, func, t).is_some()),
        public,
    }
}

/// The invariant to check after a call of the method `func` on a value of
/// type `this`. After `drop`, there is no value.
pub fn invariant_of(db: &Db, func: &FnRef, this: Ty) -> Option<(ItemRef, Vec<Ty>)> {
    let FnRef::Method { imp, name } = func else {
        return None;
    };
    if &**name == "drop" && is_of_drop(db, imp) {
        return None;
    }
    invariant(db, this)
}

/// Whether `func` is the `drop` of a type.
pub fn is_drop(db: &Db, func: &FnRef) -> bool {
    matches!(func, FnRef::Method { imp, name } if &**name == "drop" && is_of_drop(db, imp))
}

/// Whether `imp` is an `impl Drop for …`.
fn is_of_drop(db: &Db, imp: &types::fnref::ImplKey) -> bool {
    let impls: Rc<Impls> = db.get::<ModuleImpls>(&(imp.pkg, imp.module));
    let imp = impls.impls.get(imp.index as usize);
    let of = imp.and_then(|i| i.trait_).map(|t| pool(db).kind(t));
    matches!(of, Some(TyKind::Trait(i, _)) if i.pkg == Pkg::Std && &*i.name == "Drop")
}

/// The struct `ty` and its type arguments, if it has an invariant.
pub fn invariant(db: &Db, ty: Ty) -> Option<(ItemRef, Vec<Ty>)> {
    let TyKind::Adt(item, args) = pool(db).kind(ty) else {
        return None;
    };
    if item.pkg == Pkg::Std {
        return None;
    }
    let has = types::lower::with_item_node(db, &item, |_, node| {
        let lists = node.child_nodes();
        lists
            .filter(|n| n.kind() == SyntaxKind::FIELD_LIST)
            .flat_map(|l| l.child_nodes())
            .any(|n| n.kind() == SyntaxKind::INVARIANT)
    });
    (has == Some(true)).then(|| (item, args.to_vec()))
}

pub fn is_contract(db: &Db, func: &FnRef) -> bool {
    find(db, func).is_some_and(|f| f.sig.contract)
}

/// The name of a function in a report: `withdraw`, `Account.withdraw`,
/// `Queue.push`.
pub fn contract_name(db: &Db, func: &FnRef) -> String {
    let Some(found) = find(db, func) else {
        return String::new();
    };
    let owner = match (func, found.self_ty.map(|t| pool(db).kind(t))) {
        (FnRef::TraitMethod { trait_, .. }, _) => trait_.name.to_string(),
        (_, Some(TyKind::Adt(i, _))) => i.name.to_string(),
        (_, Some(_)) => types::display(db, found.self_ty.unwrap_or(Ty::ERROR)),
        _ => return found.sig.name.to_string(),
    };
    format!("{owner}.{}", found.sig.name)
}

/// The header of `id`, a [`FnRef::Checked`] or a [`FnRef::Why`], from that
/// of the function it is about.
pub fn around(db: &Db, id: FnRef, of: &Function) -> Function {
    let mut f = of.clone();
    if let FnRef::Why(_) = id {
        f.ret = prelude_ty(db, "Str", &[]).unwrap_or(Ty::ERROR);
        f.result = f.ret;
    }
    f.id = id;
    f.builtin = false;
    f
}

/// A body that no item declares, from what the checker found out.
fn find_body(db: &Db, file: FileId, node: u32, body: &Body) -> Found {
    Found::alone(match &body.sig {
        Some(s) => (**s).clone(),
        None => {
            // The statements of an example, and a test: an error that leaves
            // them ends the run.
            let mut sig = FnSig::of_value("".into(), body.ty, Span::new(file, 0, 0));
            sig.fails = dyn_error(db);
            if node == 0 {
                // The statements of an example hold `Std`.
                sig.caps = std_caps(db);
            }
            sig
        }
    })
}

/// The function of a body that no item declares, without its code.
pub(crate) fn of_body(db: &Db, file: FileId, node: u32, body: &Body) -> Option<Function> {
    declare_found(db, &body.func, find_body(db, file, node, body))
}

fn item_span(db: &Db, item: &ItemRef) -> Option<Span> {
    let items = db.get::<ModuleItems>(&(item.pkg, item.module));
    let mut all = items.items.iter();
    Some(all.find(|i| i.decl.name == item.name)?.decl.name_span)
}

/// Every standard capability.
fn std_caps(db: &Db) -> Vec<ItemRef> {
    let names = STD_CAPABILITIES.iter();
    names.map(|n| std_capability(db, n)).collect()
}

impl Found {
    /// Gives `A.Item` in the signature the type that it stands for. The
    /// `Self.Item` of a trait stays: it depends on the call.
    fn settle(&mut self, db: &Db) {
        let known = |t: &mut Ty| *t = normal(db, *t);
        self.sig.params.iter_mut().for_each(|p| known(&mut p.ty));
        known(&mut self.sig.ret);
        known(&mut self.sig.fails);
    }

    fn alone(sig: FnSig) -> Found {
        Found {
            sig,
            outer: Vec::new(),
            wheres: Vec::new(),
            self_ty: None,
            self_bound: None,
        }
    }

    fn of_impl(imp: &Impl, sig: FnSig) -> Found {
        Found {
            sig,
            outer: imp.generics.clone(),
            wheres: imp.wheres.clone(),
            self_ty: Some(imp.self_ty),
            self_bound: None,
        }
    }
}

/// Whether `func` has a receiver, which isn't one of its parameters.
pub fn has_receiver(db: &Db, func: &FnRef) -> bool {
    find(db, func).is_some_and(|f| f.sig.receiver.is_some())
}

/// The type `dyn Error`, which every error converts to.
pub fn dyn_error(db: &Db) -> Ty {
    let item = prelude_module(db, "Error").and_then(|m| item_in(db, Pkg::Std, m, "Error"));
    let Some((item, _)) = item else {
        return Ty::ERROR;
    };
    let pool = pool(db);
    let error = pool.intern(TyKind::Trait(item, Rc::new([])));
    pool.intern(TyKind::Dyn(Rc::new([error])))
}

/// The type of `s` in `scope as s`.
pub fn spawner_ty(db: &Db) -> Ty {
    prelude_ty(db, "Spawner", &[]).unwrap_or(Ty::ERROR)
}

/// `T` and `E` of a `Result<T, E>`.
pub fn result_parts(db: &Db, ty: Ty) -> Option<(Ty, Ty)> {
    match pool(db).kind(ty) {
        TyKind::Adt(i, args) if i.pkg == Pkg::Std && &*i.name == "Result" => {
            Some((args[0], args[1]))
        }
        _ => None,
    }
}

/// Whether a call of `func` needs the type that implements a trait.
pub fn of_trait(func: &FnRef) -> bool {
    match func {
        FnRef::TraitMethod { .. } => true,
        FnRef::Default { of, .. } | FnRef::Checked(of) | FnRef::Direct(of) | FnRef::Why(of) => {
            of_trait(of)
        }
        _ => false,
    }
}

/// The name of parameter number `index` of `func`, without the receiver.
pub fn param_name(db: &Db, func: &FnRef, index: u32) -> Option<Rc<str>> {
    let found = find(db, func)?;
    Some(found.sig.params.get(index as usize)?.name.clone())
}

/// Which type argument has the value of parameter number `index` of `func`,
/// without the receiver, if it is a `comptime` parameter.
pub fn comptime_arg(db: &Db, func: &FnRef, index: u32) -> Option<usize> {
    let found = find(db, func)?;
    let name = &found.sig.params.get(index as usize)?.name;
    let at = found
        .sig
        .generics
        .iter()
        .position(|g| g.param && g.name == *name)?;
    Some(found.outer.len() + at)
}

/// The parameters of a signature, with the receiver first.
fn params(f: &Found) -> Vec<(Rc<str>, Convention, Ty)> {
    let recv = f.sig.receiver.map(|r| {
        let ty = f.self_ty.unwrap_or(Ty::ERROR);
        ("self".into(), Convention::from(r), ty)
    });
    let rest = f.sig.params.iter();
    recv.into_iter()
        .chain(rest.map(|p| (p.name.clone(), p.passing(), p.ty)))
        .collect()
}

/// The header of `func` as a call sees it. `None` for a closure, whose type
/// is all a call knows, and for a function that doesn't exist.
pub fn header(db: &Db, func: &FnRef, self_ty: Option<Ty>, targs: &[Ty]) -> Option<Header> {
    let mut found = find(db, func)?;
    found.settle(db);
    let pool = pool(db);
    let names = found.outer.iter().chain(&found.sig.generics);
    let map: Vec<(Rc<str>, Ty)> = names
        .map(|g| g.name.clone())
        .zip(targs.iter().copied())
        .collect();
    let bounds = bounds_of(&found, &pool);
    let args = Args::new(db, &bounds, self_ty.filter(|_| of_trait(func)), map);
    let put = |t: Ty| args.put(db, t);
    Some(Header {
        params: params(&found)
            .into_iter()
            .map(|(_, c, t)| (c, put(t)))
            .collect(),
        // A generic error set may turn out to be `Never`.
        result: result_ty(db, put(found.sig.ret), put(found.sig.fails)),
    })
}

/// The capabilities whose implementations a new value of type `ty` keeps:
/// those that are current where a `make` instruction creates it.
pub fn kept_caps(db: &Db, ty: Ty) -> Rc<Vec<ItemRef>> {
    match pool(db).kind(ty) {
        TyKind::Adt(item, _) => db.get::<types::CapturedCaps>(&item),
        _ => Rc::default(),
    }
}

/// The function `func`, without its body.
pub fn declare(db: &Db, func: &FnRef) -> Option<Function> {
    if let FnRef::Checked(of) | FnRef::Why(of) = func {
        return Some(around(db, func.clone(), &declare(db, of)?));
    }
    declare_found(db, func, find(db, func)?)
}

/// The bounds that hold inside a function.
fn bounds_of(found: &Found, pool: &types::TyPool) -> Vec<(Ty, Ty)> {
    let sig = &found.sig;
    let mut bounds = Checker::bounds_of(&found.outer, &found.wheres, pool);
    bounds.extend(Checker::bounds_of(&sig.generics, &sig.wheres, pool));
    if let (Some(s), Some(t)) = (found.self_ty, found.self_bound) {
        bounds.push((s, t));
    }
    bounds
}

fn declare_found(db: &Db, func: &FnRef, mut found: Found) -> Option<Function> {
    found.settle(db);
    let sig = &found.sig;
    let pool = pool(db);
    let mut bounds = bounds_of(&found, &pool);
    // Those that fix an associated type stay: field types may name it.
    let is = |(_, b): &(Ty, Ty)| matches!(pool.kind(*b), TyKind::Is(_));
    let fixed: Vec<(Ty, Ty)> = bounds.iter().filter(|b| is(b)).copied().collect();
    types::equal::Equal::default().learn(&pool, &mut bounds);
    bounds.extend(fixed);
    let mut self_caps = Vec::new();
    if let (FnRef::Method { imp, .. }, Some(_)) = (func, sig.receiver) {
        let impls: Rc<Impls> = db.get::<ModuleImpls>(&(imp.pkg, imp.module));
        let imp = impls.impls.get(imp.index as usize)?;
        // What the trait declares comes from the caller.
        let kept = imp.caps.iter().filter(|c| !sig.caps.contains(c));
        self_caps.extend(kept.cloned());
    }
    let params = params(&found);
    let is_main = matches!(func, FnRef::Item(i) if &*i.name == "main" && i.pkg != Pkg::Std);
    Some(Function {
        id: func.clone(),
        stage: Stage::Declared,
        generics: found.outer.iter().chain(&sig.generics).cloned().collect(),
        bounds,
        params: params.len() as u32,
        captures: 0,
        result: result_ty(db, sig.ret, sig.fails),
        ret: sig.ret,
        fails: sig.fails,
        // `main` holds every standard capability without a `with` clause.
        caps: if is_main {
            std_caps(db)
        } else {
            sig.caps.clone()
        },
        self_caps,
        builtin: sig.builtin,
        tailrec: sig.tailrec.then_some(sig.name_span),
        locals: params
            .into_iter()
            .map(|(name, convention, ty)| Local {
                name: Some(name),
                ty,
                param: Some(convention),
                mutable: convention != Convention::Read,
                span: sig.name_span,
            })
            .collect(),
        names: Vec::new(),
        values: IndexVec::new(),
        blocks: IndexVec::new(),
        chained: false,
        closures: Vec::new(),
        clauses: Vec::new(),
        guards: Vec::new(),
        span: sig.name_span,
    })
}

/// The functions a module declares, in a fixed order: its functions and
/// contracts, the default methods of its traits, and the methods of its `impl` blocks.
pub fn module_functions(db: &Db, pkg: Pkg, module: u32) -> Vec<FnRef> {
    let mut out = Vec::new();
    for item in &db.get::<ModuleItems>(&(pkg, module)).items {
        let r = ItemRef {
            pkg,
            module,
            name: item.decl.name.clone(),
        };
        match item.decl.kind {
            ItemKind::Fn | ItemKind::Contract => out.push(FnRef::Item(r)),
            ItemKind::Trait => {
                if let SigKind::Trait { methods, .. } = &db.get::<ItemSignature>(&r).kind {
                    for m in methods.iter().filter(|m| m.has_body) {
                        out.push(FnRef::TraitMethod {
                            trait_: r.clone(),
                            name: m.name.clone(),
                        });
                    }
                }
            }
            _ => {}
        }
    }
    let impls = db.get::<ModuleImpls>(&(pkg, module));
    for (i, imp) in impls.impls.iter().enumerate() {
        let imp_key = ImplKey {
            pkg,
            module,
            index: i as u32,
        };
        for m in &imp.methods {
            out.push(FnRef::Method {
                imp: imp_key,
                name: m.name.clone(),
            });
        }
    }
    out
}
