//! What a value of a type is made of, for the stages after checking: its
//! fields, its cases, and whether it is copied implicitly.

use crate::concrete::{Args, concrete_ty};
use crate::lower::{ItemGenerics, prelude_item, subst};
use crate::signature::{Field, FnSig, ItemSignature, ModuleImpls, Receiver, SigKind};
use crate::traits::TraitImpls;
use crate::ty::{ItemRef, Ty, TyKind, display, pool};
use base::source::FileId;
use db::Db;
use resolve::Pkg;
use std::rc::Rc;

/// The type `name` of the prelude with arguments `args`, if the standard
/// library is loaded.
pub fn prelude_ty(db: &Db, name: &str, args: &[Ty]) -> Option<Ty> {
    let (item, _) = prelude_item(db, name)?;
    Some(pool(db).intern(TyKind::Adt(item, args.into())))
}

fn field_tys(db: &Db, item: &ItemRef, args: &[Ty], fields: &[Field]) -> Vec<Ty> {
    let params = db.get::<ItemGenerics>(item);
    let map: Vec<(Rc<str>, Ty)> = params
        .iter()
        .map(|(n, _)| n.clone())
        .zip(args.iter().copied())
        .collect();
    let pool = pool(db);
    // An associated type of a known type is the one that its `impl` gives.
    let known = &mut |t: Ty| match pool.of_param(t) || pool.is_open(t) {
        true => t,
        false => concrete_ty(db, t, None, &[]),
    };
    if fields.iter().all(|f| pool.is_settled(f.ty)) {
        let put = |f: &Field| subst(&pool, f.ty, &map);
        return fields.iter().map(put).collect();
    }
    let args = Args::of_item(db, item, map);
    let put = |f: &Field| {
        let ty = pool.map_assoc(args.put(db, f.ty), known);
        crate::later::settle(db, ty)
    };
    fields.iter().map(put).collect()
}

/// What the bounds say that `ty`, an associated type, is.
fn fixed(db: &Db, ty: Ty, bounds: &[(Ty, Ty)]) -> Option<Ty> {
    let pool = pool(db);
    let is = |(_, b): &&(Ty, Ty)| matches!(pool.kind(*b), TyKind::Is(_));
    let mut equal = crate::equal::Equal::default();
    equal.learn(&pool, &mut bounds.iter().filter(is).copied().collect());
    Some(equal.put(&pool, ty)).filter(|t| *t != ty)
}

/// The fields of a struct or a tuple, in declaration order: name and type.
pub fn fields(db: &Db, ty: Ty) -> Option<Vec<(Rc<str>, Ty)>> {
    match pool(db).kind(ty) {
        TyKind::Tuple(items) => Some(
            items
                .iter()
                .enumerate()
                .map(|(i, t)| (i.to_string().into(), *t))
                .collect(),
        ),
        TyKind::Adt(item, args) => match &db.get::<ItemSignature>(&item).kind {
            SigKind::Struct(fields) => {
                let names = fields.iter().map(|f| f.name.clone().unwrap_or_default());
                Some(names.zip(field_tys(db, &item, &args, fields)).collect())
            }
            _ => None,
        },
        _ => None,
    }
}

/// The cases of a variant in declaration order, each with the types of its
/// fields. The cases of an error set are its members, in the order of the
/// set, each with one field.
pub fn variants(db: &Db, ty: Ty) -> Option<Vec<(Rc<str>, Vec<Ty>)>> {
    match pool(db).kind(ty) {
        TyKind::ErrorSet(tys) => Some(
            tys.iter()
                .map(|t| (display(db, *t).into(), vec![*t]))
                .collect(),
        ),
        TyKind::Adt(item, args) => match &db.get::<ItemSignature>(&item).kind {
            SigKind::Enum(variants) => Some(
                variants
                    .iter()
                    .map(|v| (v.name.clone(), field_tys(db, &item, &args, &v.fields)))
                    .collect(),
            ),
            _ => None,
        },
        _ => None,
    }
}

/// Whether a value of the struct or variant `item` holds another one in itself,
/// not on the heap: `struct A { next: Option<A> }`.
pub fn contains_itself(db: &Db, item: &ItemRef) -> bool {
    /// Enough for any type that people write. A generic type that grows
    /// without holding `item` is found when it is checked itself.
    const MOST: usize = 1000;
    let parts = |ty: Ty| -> Vec<Ty> {
        if let TyKind::Array(t, _) = pool(db).kind(ty) {
            return vec![t];
        }
        let fields = fields(db, ty).map(|f| f.into_iter().map(|f| f.1).collect());
        let variants = || variants(db, ty).map(|v| v.into_iter().flat_map(|v| v.1).collect());
        fields.or_else(variants).unwrap_or_default()
    };
    let sig = db.get::<ItemSignature>(item);
    let args = sig.generics.iter().map(|g| match g.length {
        true => Ty::ERROR,
        false => pool(db).intern(TyKind::Param(g.name.clone())),
    });
    let this = pool(db).intern(TyKind::Adt(item.clone(), args.collect()));
    let mut seen: Vec<Ty> = Vec::new();
    let mut work = parts(this);
    while let Some(ty) = work.pop() {
        if seen.contains(&ty) || seen.len() > MOST {
            continue;
        }
        seen.push(ty);
        if matches!(pool(db).kind(ty), TyKind::Adt(i, _) if i == *item) {
            return true;
        }
        work.extend(parts(ty));
    }
    false
}

/// Whether values of `ty` are copied implicitly because the type is `Plain`
/// (`https://github.com/tsootr/reference/blob/main/memory.md`, plain types and copies). `bounds` are the
/// traits that type parameters implement. A type with an error counts as
/// plain, so that it causes no further errors.
pub fn is_plain(db: &Db, ty: Ty, bounds: &[(Ty, Ty)]) -> bool {
    plain_within(db, ty, bounds, &mut Vec::new())
}

/// How deep types may nest before one stops counting as plain. A generic
/// type can hold itself with ever larger arguments.
const MAX_NESTING: usize = 32;

/// `outer` holds the types that `ty` is inside of. A type inside itself
/// (`struct Node { next: Option<Node> }`) adds nothing new.
fn plain_within(db: &Db, ty: Ty, bounds: &[(Ty, Ty)], outer: &mut Vec<Ty>) -> bool {
    let mut all = |tys: &[Ty]| tys.iter().all(|t| plain_within(db, *t, bounds, outer));
    match pool(db).kind(ty) {
        TyKind::Error | TyKind::Never | TyKind::Scalar(_) => true,
        TyKind::Tuple(items) | TyKind::ErrorSet(items) => all(&items),
        TyKind::Array(t, _) => all(&[t]),
        TyKind::Adt(item, _) => {
            if outer.contains(&ty) {
                return true;
            }
            if outer.len() >= MAX_NESTING || !declares_plain(db, &item) {
                return false;
            }
            outer.push(ty);
            let plain = parts(db, ty)
                .iter()
                .all(|t| plain_within(db, *t, bounds, outer));
            outer.pop();
            plain
        }
        TyKind::Param(_) | TyKind::SelfTy | TyKind::Assoc(..) => {
            if let Some(t) = fixed(db, ty, bounds) {
                return plain_within(db, t, bounds, outer);
            }
            let known = crate::bounds::known(db, bounds, ty);
            known.iter().any(|t| is_std(db, *t, "Plain"))
        }
        TyKind::Dyn(_)
        | TyKind::Fn(..)
        | TyKind::Trait(..)
        | TyKind::Is(_)
        | TyKind::Given(..)
        | TyKind::Infer(_) => false,
        TyKind::Value(_) | TyKind::Later(_) => true,
    }
}

/// Why a value can't cross into another task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotSend {
    /// The type that isn't `Send` itself.
    pub ty: Ty,
    /// The field that has it, such as `user.cache`.
    pub field: Option<String>,
}

/// Why `ty` isn't `Send`, or `None` when it is
/// (`https://github.com/tsootr/reference/blob/main/concurrency.md`, `Send`). `bounds` are the traits that
/// type parameters implement.
pub fn not_send(db: &Db, ty: Ty, bounds: &[(Ty, Ty)]) -> Option<NotSend> {
    not_send_within(db, ty, bounds, false, &mut Vec::new())
}

/// `promised` says that `@system impl Send` of the type around `ty` answers for
/// its addresses. `seen` holds the types that were looked at, or are being
/// looked at.
fn not_send_within(
    db: &Db,
    ty: Ty,
    bounds: &[(Ty, Ty)],
    promised: bool,
    seen: &mut Vec<(Ty, bool)>,
) -> Option<NotSend> {
    let itself = || Some(NotSend { ty, field: None });
    let mut any = |tys: &[Ty]| {
        tys.iter()
            .find_map(|t| not_send_within(db, *t, bounds, promised, seen))
    };
    match pool(db).kind(ty) {
        TyKind::Error | TyKind::Never | TyKind::Scalar(_) => None,
        TyKind::Tuple(items) | TyKind::ErrorSet(items) => any(&items),
        TyKind::Array(t, _) => any(&[t]),
        TyKind::Adt(item, args) => {
            let std = item.pkg == Pkg::Std;
            if std && matches!(&*item.name, "SharedPtr" | "WeakPtr" | "CheckedPtr") {
                return itself();
            }
            if crate::system::is_address(db, &item) {
                return if promised { any(&args) } else { itself() };
            }
            // What the author of the type promises is only about its own
            // fields, and what these hold directly.
            let promised = match std {
                true => promised,
                false => match crate::system::promise(db, &item) {
                    Some(needed) => {
                        // Those with the bound `T: Send`.
                        let args = args.iter().zip(needed.iter());
                        let mut args = args.filter(|(_, n)| **n);
                        let why =
                            args.find_map(|(t, _)| not_send_within(db, *t, bounds, false, seen));
                        if why.is_some() {
                            return why;
                        }
                        true
                    }
                    None => false,
                },
            };
            if seen.contains(&(ty, promised)) {
                return None;
            }
            // A generic type can hold itself with ever larger arguments.
            if seen.len() > 1000 {
                return itself();
            }
            seen.push((ty, promised));
            let named = fields(db, ty).unwrap_or_default();
            let of_enum = variants(db, ty).unwrap_or_default();
            if named.is_empty() && of_enum.is_empty() {
                // What the compiler implements holds its arguments.
                return args
                    .iter()
                    .find_map(|t| not_send_within(db, *t, bounds, promised, seen));
            }
            for (name, t) in named {
                if let Some(mut why) = not_send_within(db, t, bounds, promised, seen) {
                    // The fields of the standard library say nothing to a
                    // program.
                    if !std {
                        why.field = Some(match why.field {
                            Some(rest) => format!("{name}.{rest}"),
                            None => name.to_string(),
                        });
                    }
                    return Some(why);
                }
            }
            let of_enum = of_enum.into_iter().flat_map(|(_, f)| f);
            of_enum
                .into_iter()
                .find_map(|t| not_send_within(db, t, bounds, promised, seen))
        }
        TyKind::Param(_) | TyKind::SelfTy | TyKind::Assoc(..) => {
            if let Some(t) = fixed(db, ty, bounds) {
                return not_send_within(db, t, bounds, promised, seen);
            }
            let known = crate::bounds::known(db, bounds, ty);
            let has = |t: &Ty| is_std(db, *t, "Send");
            (!known.iter().any(has)).then(itself).flatten()
        }
        // Only an error that is `Send` converts to `dyn Error`.
        TyKind::Dyn(traits) => {
            let has = |t: &Ty| is_std(db, *t, "Error") || requires(db, *t, "Send");
            (!traits.iter().any(has)).then(itself).flatten()
        }
        // A type still to be inferred isn't known to be.
        TyKind::Infer(_) => itself(),
        // Only a closure whose captures are `Send` becomes a function value;
        // the ownership pass sees to that.
        TyKind::Fn(..) => None,
        TyKind::Trait(..)
        | TyKind::Is(_)
        | TyKind::Given(..)
        | TyKind::Value(_)
        | TyKind::Later(_) => None,
    }
}

/// Whether `trait_` is `Send`, or requires it.
fn requires(db: &Db, trait_: Ty, name: &str) -> bool {
    let mut all = vec![trait_];
    let mut i = 0;
    while i < all.len() && all.len() < 64 {
        if is_std(db, all[i], name) {
            return true;
        }
        if let TyKind::Trait(item, _) = pool(db).kind(all[i])
            && let SigKind::Trait { supertraits, .. } = &db.get::<ItemSignature>(&item).kind
        {
            all.extend(
                supertraits
                    .iter()
                    .filter(|s| !all.contains(s))
                    .copied()
                    .collect::<Vec<_>>(),
            );
        }
        i += 1;
    }
    false
}

/// The types of all fields of a struct or a variant, in declaration order.
pub fn parts(db: &Db, ty: Ty) -> Vec<Ty> {
    let of_struct = fields(db, ty).unwrap_or_default();
    let of_enum = variants(db, ty).unwrap_or_default();
    of_struct
        .into_iter()
        .map(|(_, t)| t)
        .chain(of_enum.into_iter().flat_map(|(_, f)| f))
        .collect()
}

/// Whether `trait_` is the trait `name` of the standard library.
fn is_std(db: &Db, trait_: Ty, name: &str) -> bool {
    matches!(pool(db).kind(trait_), TyKind::Trait(i, _) if i.pkg == Pkg::Std && &*i.name == name)
}

/// The trait `Plain` of the prelude.
pub(crate) fn plain_trait(db: &Db) -> Option<ItemRef> {
    prelude_item(db, "Plain").map(|(i, _)| i)
}

/// Whether `item` has `@derive(Plain)`, the only way to be plain (`E0609`).
fn declares_plain(db: &Db, item: &ItemRef) -> bool {
    plain_trait(db).is_some_and(|plain| db.get::<TraitImpls>(&()).derives(&plain, item))
}

/// Whether values of `ty` are copied implicitly although the type isn't
/// `Plain`: `Str`, `Bytes`, `SharedPtr` and `SyncSharedPtr`, whose copies share what is on the heap and
/// count it, and an `Option` or a tuple of these and plain types.
pub fn is_counted(db: &Db, ty: Ty, bounds: &[(Ty, Ty)]) -> bool {
    fn cheap(db: &Db, ty: Ty, bounds: &[(Ty, Ty)]) -> bool {
        match pool(db).kind(ty) {
            TyKind::Tuple(items) => items.iter().all(|t| cheap(db, *t, bounds)),
            TyKind::Adt(i, args) if i.pkg == Pkg::Std => match &*i.name {
                "Str" | "Bytes" | "SharedPtr" | "SyncSharedPtr" => true,
                "Option" => args.iter().all(|t| cheap(db, *t, bounds)),
                _ => is_plain(db, ty, bounds),
            },
            _ => is_plain(db, ty, bounds),
        }
    }
    !is_plain(db, ty, bounds) && cheap(db, ty, bounds)
}

/// The type inside `SinglePtr<T>`, `SharedPtr<T>` or `SyncSharedPtr<T>`, whose value is read
/// through the wrapper (`https://github.com/tsootr/reference/blob/main/memory.md`, shared ownership).
pub fn wrapped(db: &Db, ty: Ty) -> Option<Ty> {
    match pool(db).kind(ty) {
        TyKind::Adt(i, args)
            if i.pkg == Pkg::Std
                && matches!(&*i.name, "SinglePtr" | "SharedPtr" | "SyncSharedPtr") =>
        {
            args.first().copied()
        }
        _ => None,
    }
}

/// Whether `ty` has an `impl Drop`: its value can't be taken apart, because
/// `drop` needs all of it.
pub fn has_drop(db: &Db, ty: Ty) -> bool {
    let TyKind::Adt(item, _) = pool(db).kind(ty) else {
        return false;
    };
    let index = db.get::<TraitImpls>(&());
    let of = |t: &ItemRef| t.pkg == Pkg::Std && &*t.name == "Drop";
    let blocks = index.impls.iter().filter(|(t, _)| of(t));
    blocks.flat_map(|(_, refs)| refs).any(|r| {
        crate::traits::impl_at(db, r)
            .is_some_and(|i| matches!(pool(db).kind(i.self_ty), TyKind::Adt(of, _) if of == item))
    })
}

/// Whether `ty` is a stream that has to be finished: it implements `Write` of
/// `std/io`, and its method `finish` takes it and can fail.
pub fn has_finish(db: &Db, ty: Ty) -> bool {
    let TyKind::Adt(item, _) = pool(db).kind(ty) else {
        return false;
    };
    let is_for = |t: Ty| matches!(pool(db).kind(t), TyKind::Adt(of, _) if of == item);
    let finish = |m: &FnSig| {
        &*m.name == "finish" && m.receiver == Some(Receiver::Own) && m.fails != Ty::NEVER
    };
    let own = db.get::<ModuleImpls>(&(item.pkg, item.module));
    let mut own = own.impls.iter().filter(|i| i.trait_.is_none());
    if !own.any(|i| is_for(i.self_ty) && i.methods.iter().any(finish)) {
        return false;
    }
    let Some(write) = crate::lower::std_item(db, "io", "Write") else {
        return false;
    };
    let index = db.get::<TraitImpls>(&());
    index
        .of(&write)
        .iter()
        .any(|r| crate::traits::impl_at(db, r).is_some_and(|i| is_for(i.self_ty)))
}

/// Whether `ty` implements the trait `name` of the prelude, in code of
/// `file` where type parameters implement `bounds`.
pub fn implements(db: &Db, file: FileId, bounds: &[(Ty, Ty)], ty: Ty, name: &str) -> bool {
    let mut c = crate::check::Checker::new(db, file);
    c.learn(bounds.to_vec());
    let ty = c.normalize(ty);
    c.lang_trait(name, &[])
        .is_some_and(|t| c.implements(ty, t) == crate::check::Answer::Yes)
}
