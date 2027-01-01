//! Which implementation of a trait a concrete type uses, for the stages
//! that run or copy generic code: they know every type argument.

use crate::check::{Answer, Checker};
use crate::fnref::{FnRef, ImplKey};
use crate::lower::{prelude_module, subst, subst_self};
use crate::signature::{ItemSignature, SigKind};
use crate::traits::{TraitImpls, impl_at};
use crate::ty::{ItemRef, Ty, TyKind, pool};
use base::source::FileId;
use db::{Db, Query};
use resolve::{Modules, Pkg};
use std::collections::BTreeMap;
use std::rc::Rc;

/// Where the method of a trait comes from, for one type.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// A function, with the type arguments of its block or trait. The trait's
    /// default body is a [`FnRef::TraitMethod`].
    Fn(FnRef, Vec<Ty>),
    /// The type has the trait by its structure: a scalar, a tuple, an array,
    /// or a type with `@derive`.
    Structure,
}

/// A file whose scope has nothing but the prelude's names.
fn any_file(db: &Db) -> FileId {
    let module = prelude_module(db, "Eq").unwrap_or(0);
    db.get::<Modules>(&Pkg::Std).modules[module as usize].files[0]
}

/// The method `name` of `trait_` that `ty` has. `args` are the arguments of
/// the trait. `None` when the type doesn't implement it.
pub fn method_source(db: &Db, ty: Ty, trait_: &ItemRef, args: &[Ty], name: &str) -> Option<Source> {
    let mut c = Checker::new(db, any_file(db));
    let t = pool(db).intern(TyKind::Trait(trait_.clone(), args.into()));
    let t = c.full_trait(t, ty);
    let impls = db.get::<TraitImpls>(&());
    let mut fits = Vec::new();
    for r in impls.of(trait_) {
        let imp = impl_at(db, r)?;
        if !crate::traits::same_head(db, imp.self_ty, ty) {
            continue;
        }
        let snap = c.infer.snapshot();
        if c.bind_impl(ty, t, r).is_some() {
            fits.push((r, imp));
        }
        c.infer.rollback(snap);
    }
    // Then only their bounds tell which one is for this type.
    if fits.len() > 1 {
        fits.retain(|(r, imp)| {
            let snap = c.infer.snapshot();
            let map = c.bind_impl(ty, t, r).unwrap_or_default();
            let meets = c.meets_bounds(imp, &map, 0) != Answer::No;
            c.infer.rollback(snap);
            meets
        });
    }
    if let Some((r, imp)) = fits.first() {
        let map = c.bind_impl(ty, t, r)?;
        let method = imp.methods.iter().any(|m| &*m.name == name);
        if method || imp.consts.iter().any(|c| &*c.name == name) {
            let imp = ImplKey {
                pkg: r.pkg,
                module: r.module,
                index: r.index,
            };
            let targs = map.iter().map(|(_, t)| c.infer.resolve(*t)).collect();
            let name = name.into();
            let func = match method {
                true => FnRef::Method { imp, name },
                false => FnRef::AssocConst { imp, name },
            };
            return Some(Source::Fn(func, targs));
        }
        let func = FnRef::TraitMethod {
            trait_: trait_.clone(),
            name: name.into(),
        };
        return Some(Source::Fn(func, args.to_vec()));
    }
    if c.implements(ty, t) != Answer::Yes {
        return None;
    }
    // `Ord` by structure gives `cmp`; `min` and `max` have a body in the
    // trait. What a derive of `Error` writes itself is known by name.
    let has_body = match &db.get::<ItemSignature>(trait_).kind {
        SigKind::Trait {
            methods, consts, ..
        } => {
            let mut all = methods.iter().chain(consts);
            all.any(|m| &*m.name == name && m.has_body)
        }
        _ => false,
    };
    if has_body && name != "source" {
        let func = FnRef::TraitMethod {
            trait_: trait_.clone(),
            name: name.into(),
        };
        return Some(Source::Fn(func, args.to_vec()));
    }
    Some(Source::Structure)
}

/// `ty` with the type arguments `map` and `Self` put in, and every
/// associated type replaced by the type it stands for.
pub fn concrete_ty(db: &Db, ty: Ty, self_ty: Option<Ty>, map: &[(Rc<str>, Ty)]) -> Ty {
    let pool = pool(db);
    let ty = match self_ty {
        Some(s) => {
            // `Self` and the parameters are replaced at the same time.
            let marker = pool.intern(TyKind::Param("Self".into()));
            let mut map = map.to_vec();
            map.push(("Self".into(), s));
            subst(&pool, subst_self(&pool, ty, marker), &map)
        }
        None => subst(&pool, ty, map),
    };
    normal(db, ty)
}

/// `ty` with every associated type replaced by the type it stands for, if
/// that is known.
pub fn normal(db: &Db, ty: Ty) -> Ty {
    if pool(db).is_settled(ty) {
        return ty;
    }
    let mut c = Checker::new(db, any_file(db));
    let ty = c.normalize(ty);
    // The type of an `impl` is in terms of what its parameters stand for.
    c.infer.resolve(ty)
}

/// Query: for each name of an associated type, the traits that declare it
/// and have an implementation.
#[derive(Debug)]
struct Declaring;
impl Query for Declaring {
    type Key = ();
    type Value = Rc<BTreeMap<Rc<str>, Vec<ItemRef>>>;
    const NAME: &'static str = "declaring";

    fn execute(db: &Db, _: &()) -> Self::Value {
        let mut out: BTreeMap<Rc<str>, Vec<ItemRef>> = BTreeMap::new();
        for (item, _) in &db.get::<TraitImpls>(&()).impls {
            if let SigKind::Trait { assoc, .. } = &db.get::<ItemSignature>(item).kind {
                for a in assoc {
                    out.entry(a.name.clone()).or_default().push(item.clone());
                }
            }
        }
        Rc::new(out)
    }
}

/// The traits that declare the associated type `name` and have an
/// implementation.
pub(crate) fn declaring(db: &Db, name: &str) -> Vec<ItemRef> {
    let all = db.get::<Declaring>(&());
    all.get(name).cloned().unwrap_or_default()
}

/// The associated types of `trait_` whose name can stand for several of one
/// type: a trait with parameters can be implemented more than once, and
/// another trait can declare the same name.
pub(crate) fn assoc_names(db: &Db, trait_: Ty) -> Vec<Rc<str>> {
    let TyKind::Trait(item, _) = pool(db).kind(trait_) else {
        return Vec::new();
    };
    let sig = db.get::<ItemSignature>(&item);
    let SigKind::Trait { assoc, .. } = &sig.kind else {
        return Vec::new();
    };
    let names = assoc.iter().map(|a| a.name.clone());
    let many = |name: &Rc<str>| !sig.generics.is_empty() || declaring(db, name).len() > 1;
    names.filter(many).collect()
}

/// Whether the name of an associated type of `trait_` doesn't say which one
/// is meant for a type like `ty`: it implements the trait more than once,
/// with different arguments, or another trait with that name.
pub(crate) fn implements_often(db: &Db, trait_: Ty, ty: Ty) -> bool {
    let p = pool(db);
    let TyKind::Trait(item, args) = p.kind(trait_) else {
        return false;
    };
    if matches!(p.kind(ty), TyKind::Infer(_)) || p.of_param(ty) {
        return false;
    }
    let impls = db.get::<TraitImpls>(&());
    let count = |item: &ItemRef| {
        let same = |r: &&crate::traits::ImplRef| {
            impl_at(db, r).is_some_and(|i| crate::traits::same_head(db, i.self_ty, ty))
        };
        impls.of(item).iter().filter(same).take(2).count()
    };
    if !args.is_empty() && count(&item) == 2 {
        return true;
    }
    let names = assoc_names(db, trait_).into_iter();
    let mut others = names.flat_map(|n| declaring(db, &n));
    others.any(|o| o != item && count(&o) > 0)
}

/// The type arguments of an item, for its types: what its type parameters
/// are, and what the associated types are that its bounds declare. In a
/// function with the bound `T: Join<Int>`, `T.Out` is the one of the
/// implementation of `Join<Int>`, also for a type that implements `Join` too.
#[derive(Debug)]
pub struct Args {
    self_ty: Option<Ty>,
    map: Vec<(Rc<str>, Ty)>,
    /// These are parameters while the others are put in.
    through: Vec<(Ty, Ty)>,
}

impl Args {
    pub fn new(db: &Db, bounds: &[(Ty, Ty)], self_ty: Option<Ty>, map: Vec<(Rc<str>, Ty)>) -> Args {
        let pool = pool(db);
        let mut args = Args {
            self_ty,
            map,
            through: Vec::new(),
        };
        for (of, trait_) in bounds {
            let names = assoc_names(db, *trait_);
            if names.is_empty() {
                continue;
            }
            let base = args.put(db, *of);
            let mut c = Checker::new(db, any_file(db));
            let t = c.full_trait(args.put(db, *trait_), base);
            if !implements_often(db, t, base) {
                continue;
            }
            for name in names {
                let assoc = pool.intern(TyKind::Assoc(*of, name.clone()));
                if args.through.iter().any(|(a, _)| *a == assoc) {
                    continue;
                }
                let Some(ty) = c.assoc_of(base, t, &name) else {
                    continue;
                };
                let ty = c.normalize(ty);
                let ty = c.infer.resolve(ty);
                // No parameter has such a name.
                let n: Rc<str> = format!("{}.{name}", args.through.len()).into();
                let marker = pool.intern(TyKind::Param(n.clone()));
                args.through.push((assoc, marker));
                args.map.push((n, ty));
            }
        }
        args
    }

    /// The arguments `map` of the struct or variant `item`, for its fields.
    pub(crate) fn of_item(db: &Db, item: &ItemRef, map: Vec<(Rc<str>, Ty)>) -> Args {
        let sig = db.get::<ItemSignature>(item);
        let bounds = Checker::bounds_of(&sig.generics, &sig.wheres, &pool(db));
        Args::new(db, &bounds, None, map)
    }

    /// Like [`put`](Args::put), with every associated type replaced by the
    /// type it stands for.
    pub fn concrete(&self, db: &Db, ty: Ty) -> Ty {
        normal(db, self.put(db, ty))
    }

    /// `ty`, of the item, for these arguments.
    pub fn put(&self, db: &Db, ty: Ty) -> Ty {
        let pool = pool(db);
        let ty = match self.through.is_empty() {
            true => ty,
            false => pool.map_assoc(ty, &mut |t| {
                let known = self.through.iter().find(|(a, _)| *a == t);
                known.map_or(t, |(_, marker)| *marker)
            }),
        };
        match self.self_ty {
            Some(s) => {
                // `Self` first: the arguments may hold the caller's own.
                let marker = pool.intern(TyKind::Param("Self".into()));
                let ty = subst(&pool, subst_self(&pool, ty, marker), &self.map);
                subst(&pool, ty, &[("Self".into(), s)])
            }
            None => subst(&pool, ty, &self.map),
        }
    }
}

/// Whether the concrete type `ty` implements `trait_`.
pub fn has_trait(db: &Db, ty: Ty, trait_: &ItemRef) -> bool {
    let mut c = Checker::new(db, any_file(db));
    let t = pool(db).intern(TyKind::Trait(trait_.clone(), Rc::new([])));
    c.implements(ty, t) == Answer::Yes
}

/// Whether a call of the method `name` of `trait_` on the `dyn` type `ty`
/// runs the method of the value behind it. Any other method runs for the
/// `dyn` itself: one with a default body, or one of an `impl` for every type
/// with a bound. So does a constant.
pub fn called_through_dyn(db: &Db, ty: Ty, trait_: &ItemRef, name: &str) -> bool {
    if crate::traits::trait_const(db, trait_, name).is_some() {
        return false;
    }
    let mut c = Checker::new(db, any_file(db));
    if !c.is_behind(ty, trait_) {
        return false;
    }
    let m = c.trait_fn(trait_, name);
    m.is_none_or(|m| c.why_not_dyn(&m).is_none())
}
