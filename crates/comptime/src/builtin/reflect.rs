//! `Type`: what compile-time code finds out about types
//! (`https://github.com/tsootr/reference/blob/main/attributes.md`, reflection).

use super::{Args, Run};
use crate::run::{Machine, Stop, panic};
use crate::value::Value;
use db::Db;
use resolve::Vis;
use std::rc::Rc;
use types::derives::{Place, node_at};
use types::lower::with_item_node;
use types::shape::{fields, variants};
use types::{ItemRef, ItemSignature, SigKind, Ty, TyKind, pool};

pub const TABLE: &[(&str, Run)] = &[
    ("Type.name", |m, _, a| {
        let ty = type_of(m, a, 0)?;
        Ok(Value::str(match pool(m.db).kind(ty) {
            TyKind::Adt(i, _) | TyKind::Trait(i, _) => i.name.to_string(),
            _ => types::display(m.db, ty),
        }))
    }),
    ("Type.args", |m, _, a| {
        let ty = type_of(m, a, 0)?;
        let (TyKind::Adt(_, args) | TyKind::Trait(_, args)) = pool(m.db).kind(ty) else {
            return Ok(Value::Many(Vec::new()));
        };
        Ok(Value::Many(args.iter().map(|t| Value::Type(*t)).collect()))
    }),
    ("Type.package", |m, _, a| {
        let ty = type_of(m, a, 0)?;
        let name = match item(m.db, ty).map(|i| i.pkg) {
            Some(resolve::Pkg::Local(n)) => {
                let m = m.db.get::<resolve::PackageManifest>(&n);
                let p = m.manifest.package.as_ref();
                p.map(|p| p.name.clone()).unwrap_or_default()
            }
            _ => "std".to_string(),
        };
        Ok(Value::str(name))
    }),
    ("Type.kind", |m, _, a| {
        let ty = type_of(m, a, 0)?;
        Ok(Value::Enum(kind(m.db, ty) as u32, Vec::new()))
    }),
    ("Type.fields", |m, _, a| {
        let ty = type_of(m, a, 0)?;
        Ok(Value::Many(fields_of(m.db, ty, None)))
    }),
    ("Type.variants", |m, _, a| {
        let ty = type_of(m, a, 0)?;
        let sigs = item(m.db, ty).map(|i| m.db.get::<ItemSignature>(&i));
        let Some(SigKind::Enum(sigs)) = sigs.as_ref().map(|s| &s.kind) else {
            return Ok(Value::Many(Vec::new()));
        };
        let tys = variants(m.db, ty).unwrap_or_default();
        let all = (0..sigs.len().min(tys.len()) as u32).map(|i| {
            Value::Many(vec![
                Value::str(&*sigs[i as usize].name),
                Value::Many(fields_of(m.db, ty, Some(i))),
                Value::Type(ty),
                Value::Int(i.into()),
            ])
        });
        Ok(Value::Many(all.collect()))
    }),
    ("Type.implements", |m, _, a| {
        let (ty, trait_) = (type_of(m, a, 0)?, type_of(m, a, 1)?);
        let TyKind::Trait(item, _) = pool(m.db).kind(trait_) else {
            let name = types::display(m.db, trait_);
            return panic(format!("`{name}` isn't a trait"));
        };
        Ok(Value::Bool(types::concrete::has_trait(m.db, ty, &item)))
    }),
    ("Type.attributes", |m, _, a| {
        let ty = type_of(m, a, 0)?;
        let names = item(m.db, ty).map(|i| types::attrs::names(m.db, &i));
        let names = names.unwrap_or_default().into_iter();
        Ok(Value::Many(names.map(Value::str).collect()))
    }),
    ("Type.shown", |m, _, a| {
        let ty = type_of(m, a, 0)?;
        Ok(Value::str(types::display(m.db, ty)))
    }),
    ("Type.same", |m, _, a| {
        Ok(Value::Bool(type_of(m, a, 0)? == type_of(m, a, 1)?))
    }),
    ("Type.has_attr", |m, _, a| has_attr(m, a)),
    ("Field.has_attr", |m, _, a| has_attr(m, a)),
    ("Variant.has_attr", |m, _, a| has_attr(m, a)),
    ("Type.attr", |m, _, a| attr(m, a)),
    ("Field.attr", |m, _, a| attr(m, a)),
    ("Variant.attr", |m, _, a| attr(m, a)),
    ("Type.doc", |m, _, a| doc(m, a)),
    ("Field.doc", |m, _, a| doc(m, a)),
    ("Variant.doc", |m, _, a| doc(m, a)),
    ("Copy for Type.copy", |m, _, a| {
        type_of(m, a, 0).map(Value::Type)
    }),
];

fn type_of(m: &Machine<'_>, a: Args<'_>, i: usize) -> Result<Ty, Stop> {
    match m.follow(&a[i])? {
        Value::Type(t) => Ok(*t),
        v => m.wrong(v, "a type"),
    }
}

/// The declaration of a type.
fn item(db: &Db, ty: Ty) -> Option<ItemRef> {
    match pool(db).kind(ty) {
        TyKind::Adt(i, _) | TyKind::Trait(i, _) => Some(i),
        _ => None,
    }
}

/// The variants of `TypeKind`, in the order of the prelude.
enum Kind {
    Struct,
    Enum,
    Trait,
    Primitive,
    Tuple,
    Array,
    Function,
}

fn kind(db: &Db, ty: Ty) -> Kind {
    match pool(db).kind(ty) {
        _ if ty == Ty::UNIT => Kind::Primitive,
        TyKind::Adt(i, _) => match db.get::<ItemSignature>(&i).kind {
            SigKind::Enum(_) => Kind::Enum,
            _ => Kind::Struct,
        },
        TyKind::ErrorSet(_) => Kind::Enum,
        TyKind::Trait(..) | TyKind::Dyn(_) => Kind::Trait,
        TyKind::Tuple(_) => Kind::Tuple,
        TyKind::Array(..) => Kind::Array,
        TyKind::Fn(..) => Kind::Function,
        _ => Kind::Primitive,
    }
}

/// The declaration and the part of it that a `Type`, a `Field` or a
/// `Variant` stands for.
fn place(m: &Machine<'_>, a: Args<'_>) -> Result<Option<(ItemRef, Place)>, Stop> {
    let (ty, place) = match m.follow(&a[0])? {
        Value::Type(t) => (*t, Place::default()),
        Value::Many(vs) => {
            let number = |v: &Value| match v {
                Value::Int(n) => u32::try_from(*n).ok(),
                _ => None,
            };
            match vs.as_slice() {
                [.., Value::Type(t), v, f] if vs.len() == 7 => (
                    *t,
                    Place {
                        variant: number(v),
                        field: number(f),
                    },
                ),
                [.., Value::Type(t), v] => (
                    *t,
                    Place {
                        variant: number(v),
                        field: None,
                    },
                ),
                _ => return m.wrong(&a[0], "a part of a type"),
            }
        }
        v => return m.wrong(v, "a part of a type"),
    };
    Ok(item(m.db, ty).map(|i| (i, place)))
}

fn doc(m: &Machine<'_>, a: Args<'_>) -> Result<Value, Stop> {
    let text = place(m, a)?.and_then(|(item, at)| {
        with_item_node(m.db, &item, |_, decl| {
            node_at(decl, at).map(types::derives::doc)
        })
    });
    Ok(Value::str(text.flatten().unwrap_or_default()))
}

fn has_attr(m: &Machine<'_>, a: Args<'_>) -> Result<Value, Stop> {
    let Some((item, at)) = place(m, a)? else {
        return Ok(Value::Bool(false));
    };
    let name = m.text(&a[1])?;
    Ok(Value::Bool(m.attribute(&item, at, name)?.is_some()))
}

fn attr(m: &Machine<'_>, a: Args<'_>) -> Result<Value, Stop> {
    let Some((item, at)) = place(m, a)? else {
        return panic("only a declared type has attributes");
    };
    let name = m.text(&a[1])?;
    match m.attribute(&item, at, name)? {
        Some(v) => Ok(v),
        None => m.attribute_default(&item, name),
    }
}

/// The `Field` for a part of the declaration of `ty`.
pub fn field_at(db: &Db, ty: Ty, at: Place) -> Option<Value> {
    let mut all = fields_of(db, ty, at.variant).into_iter();
    all.nth(at.field? as usize)
}

/// The fields of a struct, or of a variant of an enum.
fn fields_of(db: &Db, ty: Ty, variant: Option<u32>) -> Vec<Value> {
    let Some(sig) = item(db, ty).map(|i| db.get::<ItemSignature>(&i)) else {
        return Vec::new();
    };
    let (sigs, tys): (_, Vec<Ty>) = match (&sig.kind, variant) {
        (SigKind::Struct(sigs), None) => {
            let tys = fields(db, ty).unwrap_or_default().into_iter();
            (sigs, tys.map(|f| f.1).collect())
        }
        (SigKind::Enum(vs), Some(n)) => {
            let mut tys = variants(db, ty).unwrap_or_default().into_iter();
            let tys = tys.nth(n as usize).map(|v| v.1);
            (&vs[n as usize].fields, tys.unwrap_or_default())
        }
        _ => return Vec::new(),
    };
    let number = |n: Option<u32>| Value::Int(n.map_or(-1, i128::from));
    let each = sigs.iter().zip(tys).zip(0..).map(|((f, ty_), i)| {
        let name: Rc<str> = f.name.clone().unwrap_or_else(|| i.to_string().into());
        Value::Many(vec![
            Value::str(&*name),
            Value::Type(ty_),
            Value::Bool(f.vis == Vis::Pub),
            Value::Bool(f.has_default),
            Value::Type(ty),
            number(variant),
            number(Some(i)),
        ])
    });
    each.collect()
}
