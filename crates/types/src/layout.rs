//! Types with a fixed layout (`https://github.com/tsootr/reference/blob/main/types.md`, layout): where
//! the fields of a struct with `@repr(C)`, `@repr(packed)` or
//! `@repr(C, overlay)` are. The compiler chooses the layout of every other
//! type when it makes the program (the crate `lir`).

use crate::attrs::{attr_name, attr_nodes};
use crate::fnref::Measure;
use crate::lower::with_item_node;
use crate::shape::fields;
use crate::signature::{ItemSignature, SigKind};
use crate::ty::{ConstVal, ItemRef, Scalar, Ty, TyKind, display, pool};
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::{Db, Query, StableHash, StableHasher};
use resolve::{PackageManifest, Pkg};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use syntax::{Node, SyntaxKind as K};

/// How a struct with an attribute lays out its fields.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Form {
    /// One after the other, each at a multiple of its alignment.
    C,
    /// One after the other, without padding.
    Packed,
    /// All of them at the start.
    Overlay,
}

/// The words in `@repr(…)`.
pub(crate) fn words(attr: Node) -> Vec<String> {
    let args = attr.child_nodes();
    args.map(|n| n.text().trim().to_string()).collect()
}

/// The form that the attributes of a struct ask for, and where.
pub(crate) fn written(file: FileId, node: Node) -> Option<(Form, Span)> {
    if node.kind() != K::STRUCT_DECL {
        return None;
    }
    let mut all = attr_nodes(node).filter_map(|a| Some((a, attr_name(file, a)?)));
    let (attr, (_, at)) = all.find(|(_, (name, _))| name == "repr")?;
    let words = words(attr);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let form = match words[..] {
        ["C"] => Form::C,
        ["packed"] => Form::Packed,
        ["C", "overlay"] => Form::Overlay,
        _ => return None,
    };
    Some((form, at))
}

impl StableHash for Form {
    fn stable_hash(&self, h: &mut StableHasher) {
        (*self as u8).stable_hash(h);
    }
}

/// Query: the form of a struct; `None` when the compiler chooses it.
#[derive(Debug)]
struct FormOf;
impl Query for FormOf {
    type Key = ItemRef;
    type Value = Option<Form>;
    const NAME: &'static str = "form_of";

    fn execute(db: &Db, item: &ItemRef) -> Self::Value {
        with_item_node(db, item, |file, node| written(file, node).map(|f| f.0)).flatten()
    }
}

pub fn form(db: &Db, ty: Ty) -> Option<Form> {
    match pool(db).kind(ty) {
        TyKind::Adt(item, _) => db.get::<FormOf>(&item),
        _ => None,
    }
}

/// Whether the fields of `ty` share their place.
pub fn is_overlay(db: &Db, ty: Ty) -> bool {
    form(db, ty) == Some(Form::Overlay)
}

/// The size and the alignment of a type, and where its fields start.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Fixed {
    pub size: u64,
    pub align: u64,
    pub fields: Vec<u64>,
}

/// Why a type has no fixed layout.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Unfixed {
    /// Its size is needed to find its size.
    Itself,
    /// The compiler chooses the layout of this type, which is in it.
    Chosen(Ty),
    /// It has more bytes than an address can count, or a length with an
    /// error.
    NoSize,
}

/// The types whose layout is being found.
#[derive(Debug, Default)]
struct InProgress {
    types: RefCell<Vec<Ty>>,
    /// One of them was needed to find itself. A length only shows that it
    /// has no value.
    circle: Cell<bool>,
}

/// The layout of `ty`, if the language fixes it.
pub fn fixed(db: &Db, ty: Ty) -> Result<Fixed, Unfixed> {
    let ty = crate::later::settle(db, ty);
    match pool(db).kind(ty) {
        TyKind::Error => Err(Unfixed::NoSize),
        TyKind::Scalar(s) if s != Scalar::Duration => {
            let size = u64::from(s.size());
            Ok(Fixed {
                size,
                align: size,
                fields: Vec::new(),
            })
        }
        TyKind::Adt(item, _) if crate::system::is_address(db, &item) => Ok(Fixed {
            size: 8,
            align: 8,
            fields: Vec::new(),
        }),
        TyKind::Array(item, n) => {
            let of = fixed(db, item)?;
            let n = pool(db).length(n).ok_or(Unfixed::NoSize)?;
            Ok(Fixed {
                size: n.checked_mul(of.size).ok_or(Unfixed::NoSize)?,
                align: of.align,
                fields: Vec::new(),
            })
        }
        _ => {
            let form = form(db, ty).ok_or(Unfixed::Chosen(ty))?;
            let open = db.shared_here::<InProgress>();
            if open.types.borrow().contains(&ty) {
                open.circle.set(true);
                return Err(Unfixed::Itself);
            }
            open.types.borrow_mut().push(ty);
            let of = |t: &(Rc<str>, Ty)| fixed(db, t.1);
            let parts: Result<Vec<Fixed>, Unfixed> =
                fields(db, ty).unwrap_or_default().iter().map(of).collect();
            open.types.borrow_mut().pop();
            let last = open.types.borrow().is_empty();
            let circle = if last {
                open.circle.take()
            } else {
                open.circle.get()
            };
            match parts {
                Err(Unfixed::NoSize) if circle => Err(Unfixed::Itself),
                parts => place(form, &parts?).ok_or(Unfixed::NoSize),
            }
        }
    }
}

/// Puts the fields of a struct at their places.
fn place(form: Form, parts: &[Fixed]) -> Option<Fixed> {
    let mut out = Fixed {
        align: 1,
        ..Fixed::default()
    };
    let mut end = 0u64;
    for p in parts {
        if form != Form::Packed {
            out.align = out.align.max(p.align);
        }
        let at = match form {
            Form::C => end.checked_next_multiple_of(p.align)?,
            Form::Packed => end,
            Form::Overlay => 0,
        };
        out.fields.push(at);
        end = end.max(at.checked_add(p.size)?);
    }
    out.size = end.checked_next_multiple_of(out.align)?;
    i64::try_from(out.size).ok()?;
    Some(out)
}

/// What `sys.size_of<ty>()` and the like give.
pub fn measure(db: &Db, what: &Measure, ty: Ty) -> Result<u64, Unfixed> {
    let all = fixed(db, ty)?;
    Ok(match what {
        Measure::Size => all.size,
        Measure::Align => all.align,
        Measure::Offset(name) => {
            let fields = fields(db, ty).unwrap_or_default();
            let at = fields.iter().position(|f| f.0 == *name);
            let at = at.and_then(|i| all.fields.get(i).copied());
            at.ok_or(Unfixed::NoSize)?
        }
    })
}

/// The same as a type argument, or why there is none.
pub(crate) fn as_value(db: &Db, what: &Measure, ty: Ty) -> Result<Ty, Unfixed> {
    let n = i128::from(measure(db, what, ty)?);
    Ok(pool(db).intern(TyKind::Value(ConstVal::Int(n))))
}

/// The error for a constant that needs a layout which isn't fixed; `None`
/// when another error says enough.
pub(crate) fn no_constant(db: &Db, ty: Ty, why: Unfixed, at: Span) -> Option<Diagnostic> {
    match why {
        Unfixed::Itself => {
            let msg = format!("the size of `{}` is needed to find itself", display(db, ty));
            Some(Diagnostic::error(codes::E0216, at, msg))
        }
        Unfixed::Chosen(t) => {
            let shown = display(db, t);
            let msg = format!("the size of `{shown}` isn't known while the program is checked");
            let help = "only numbers, `Bool`, `Char`, addresses, arrays of these and structs with \
                        `@repr(C)` or `@repr(packed)` have a fixed layout";
            Some(Diagnostic::error(codes::E1302, at, msg).help(help))
        }
        Unfixed::NoSize => None,
    }
}

/// The errors of `sys.offset_of<ty>(name)`.
pub(crate) fn no_field(db: &Db, ty: Ty, name: &str, at: Span) -> Option<Diagnostic> {
    let shown = display(db, ty);
    if form(db, ty).is_none() {
        let msg = format!("`{shown}` isn't a struct with a fixed layout");
        let help = "`@repr(C)` or `@repr(packed)` above a struct says where its fields are";
        return Some(Diagnostic::error(codes::E0201, at, msg).help(help));
    }
    let all = fields(db, ty).unwrap_or_default();
    if all.iter().any(|f| *f.0 == *name) {
        return None;
    }
    let d = Diagnostic::error(codes::E0204, at, format!("no field `{name}` on `{shown}`"));
    let near = resolve::manifest::closest(name, all.iter().map(|f| &*f.0));
    Some(match near {
        Some(s) => d.help(format!("did you mean `{s}`?")),
        None => d,
    })
}

/// `E1301`: a struct whose attribute doesn't fit its declaration, and
/// `E1901` for an overlay in a package without system code.
pub(crate) fn check(db: &Db, file: FileId, node: Node, item: &ItemRef, out: &mut Vec<Diagnostic>) {
    let Some((form, at)) = written(file, node) else {
        return;
    };
    let name = match form {
        Form::C => "@repr(C)",
        Form::Packed => "@repr(packed)",
        Form::Overlay => "@repr(C, overlay)",
    };
    let mut error = |at: Span, msg: String, help: &str| {
        out.push(Diagnostic::error(codes::E1301, at, msg).help(help));
    };
    let sig = db.get::<ItemSignature>(item);
    let SigKind::Struct(fields) = &sig.kind else {
        return;
    };
    if let Some(g) = sig.generics.iter().find(|g| !g.length) {
        let msg = format!(
            "a struct with `{name}` can't have the type parameter `{}`",
            g.name
        );
        error(at, msg, "its layout would depend on the type");
        return;
    }
    if form == Form::Overlay {
        let allowed = match item.pkg {
            Pkg::Std => true,
            Pkg::Local(n) => db.get::<PackageManifest>(&n).manifest.system_code,
        };
        if !allowed {
            let msg = "only a package with `[system] code = true` can have fields that share \
                       their place";
            out.push(Diagnostic::error(codes::E1901, at, msg));
            return;
        }
        for (derive, span) in crate::traits::derive_names(file, node) {
            if !matches!(&*derive, "Plain" | "Copy") {
                let msg = format!("`{derive}` can't be derived for a struct with `{name}`");
                let help = "it would read every field, and only one of them was written";
                error(span, msg, help);
            }
        }
        let lists = node.child_nodes().filter(|n| n.kind() == K::FIELD_LIST);
        let mut parts = lists.flat_map(|l| l.child_nodes());
        if parts.any(|n| n.kind() == K::INVARIANT) {
            let msg = format!("a struct with `{name}` can't have an `invariant`");
            error(
                at,
                msg,
                "it would read fields that may not have been written",
            );
        }
        let has_name = |n: &str| !n.starts_with(|c: char| c.is_ascii_digit());
        if !fields
            .iter()
            .all(|f| f.name.as_deref().is_some_and(has_name))
        {
            let msg = format!("the fields of a struct with `{name}` need names");
            error(at, msg, "a value is written with the name of one field");
        }
    }
    let nodes = node
        .child_nodes()
        .flat_map(|l| l.child_nodes())
        .filter(|n| n.kind() == K::FIELD);
    let spans: Vec<Span> = nodes
        .map(|n| Span::new(file, n.range().0, n.range().1))
        .collect();
    let help = "numbers, `Bool`, `Char`, addresses, arrays of these and structs with `@repr(C)` or \
                `@repr(packed)` have one";
    for (i, f) in fields.iter().enumerate() {
        let span = spans.get(i).copied().unwrap_or(at);
        let ty = crate::later::settle(db, f.ty);
        let shown = f.name.as_deref().unwrap_or("0");
        if let Some(t) = chosen(db, ty) {
            let msg = format!(
                "the field `{shown}` has the type `{}`, which has no fixed layout",
                display(db, t)
            );
            error(span, msg, help);
        } else if form == Form::Overlay
            && let Some(t) = dropped(db, ty)
        {
            let msg = format!(
                "the field `{shown}` shares its place with others, and `{}` has a `drop`",
                display(db, t)
            );
            let help = "nothing says which field was written, so nothing could be destroyed";
            error(span, msg, help);
        }
    }
}

/// The part of a field's type whose layout the compiler chooses. Unlike
/// [`fixed`], this doesn't need the lengths.
fn chosen(db: &Db, ty: Ty) -> Option<Ty> {
    match pool(db).kind(ty) {
        TyKind::Error => None,
        TyKind::Scalar(s) if s != Scalar::Duration => None,
        TyKind::Array(t, _) => chosen(db, t),
        TyKind::Adt(item, _) if crate::system::is_address(db, &item) => None,
        _ if form(db, ty).is_some() => None,
        _ => Some(ty),
    }
}

/// The type with a `drop` in one whose layout is fixed.
fn dropped(db: &Db, ty: Ty) -> Option<Ty> {
    match pool(db).kind(ty) {
        TyKind::Array(t, _) => dropped(db, t),
        TyKind::Adt(..) if crate::shape::has_drop(db, ty) => Some(ty),
        // One inside itself has an error of its own.
        TyKind::Adt(..) if fixed(db, ty).is_ok() => {
            let all = fields(db, ty).unwrap_or_default();
            all.iter().find_map(|f| dropped(db, f.1))
        }
        _ => None,
    }
}

/// Whether a `@repr` of a struct or a variant is written right.
pub(crate) fn is_known(words: &[String]) -> bool {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    matches!(words[..], ["Int"] | ["C"] | ["packed"] | ["C", "overlay"])
}
