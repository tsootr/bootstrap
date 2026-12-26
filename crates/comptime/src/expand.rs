//! Runs the derives written in Tsootr
//! (`https://github.com/tsootr/reference/blob/main/attributes.md`, derives).

use crate::constant::{Nowhere, budget, outcome, own_item};
use crate::run::{Fault, Machine, Stop};
use crate::value::{Piece, Value};
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::{Db, Query};
use resolve::ParseFile;
use resolve::generated::{Generated, Part, WITHOUT};
use sir::FnRef;
use std::rc::Rc;
use syntax::{Element, Node, SyntaxKind as K};
use types::derives::{
    Declared, Place, UsesDerives, Wants, Written, attribute, declared, field_names, fields_near,
    node_at, struct_values, subject, uses, wants, written,
};
use types::lower::with_item_node;
use types::repr::HasNumbers;
use types::{ItemRef, ItemSignature, SigKind, Ty, pool};

/// What the derives used in `file` generate. For [`resolve::generated`].
pub fn generated(db: &Db, file: FileId) -> Rc<Generated> {
    if !db.get::<UsesDerives>(&file) && !db.get::<HasNumbers>(&file) {
        return Rc::default();
    }
    db.in_view(WITHOUT, || db.get::<Expand>(&file))
}

/// Query: runs the derives used in a file, in the view without what derives
/// generate.
#[derive(Debug)]
struct Expand;
impl Query for Expand {
    type Key = FileId;
    type Value = Rc<Generated>;
    const NAME: &'static str = "expand";

    fn execute(db: &Db, file: &FileId) -> Self::Value {
        let mut out = Generated {
            parts: types::repr::generated(db, *file),
            ..Generated::default()
        };
        for u in uses(db, *file) {
            let what = format!("the derive `{}` for `{}`", u.derive, u.on.name);
            let func = FnRef::At {
                file: u.home,
                node: u.decl,
            };
            let own = own_item(db, &func);
            let found = own.iter().flat_map(|o| &o.diagnostics);
            let mut found = found.filter(|d| d.is_error()).peekable();
            if found.peek().is_some() {
                found.cloned().for_each(|d| add(&mut out.errors, d));
                continue;
            }
            let mut nowhere = Nowhere;
            let mut m = Machine::new(db, None, &mut nowhere);
            m.by_item = true;
            m.budget = budget(db, u.home);
            m.derive = Some((u.home, u.decl));
            let end = m.call_with(&func, &[], vec![Value::Type(subject(db, &u.on))]);
            let made = outcome(end, &what, u.span, m.budget);
            let made = made.and_then(|v| match v {
                Value::Code(c) => finish(db, &u, &c).map_err(|d| {
                    out.rejected.push(assemble(&u, &c));
                    Some(d)
                }),
                _ => Err(None),
            });
            match made {
                Ok(part) => out.parts.push(part),
                Err(Some(d)) => add(&mut out.errors, *d),
                Err(None) => {
                    let msg = format!("{what} couldn't run");
                    let d = Diagnostic::error(codes::E1306, u.span, msg)
                        .help("code that it uses has an error");
                    out.unexplained.push(d);
                }
            }
        }
        Rc::new(out)
    }
}

/// The same error in a derive that several types use is reported once.
fn add(errors: &mut Vec<Diagnostic>, d: Diagnostic) {
    if !errors.contains(&d) {
        errors.push(d);
    }
}

/// The text of `pieces`, with where each comes from.
fn assemble(u: &types::derives::Use, pieces: &[Piece]) -> Part {
    let mut part = Part {
        derive: u.derive.clone(),
        on: u.on.name.clone(),
        home: u.home,
        used: u.span,
        text: "".into(),
        origins: Vec::new(),
        types: Vec::new(),
    };
    let mut text = String::new();
    for p in pieces.iter().filter(|p| !p.text.is_empty()) {
        let lo = text.len() as u32;
        text.push_str(&p.text);
        let hi = text.len() as u32;
        part.origins.push((lo, hi, p.from));
        if let Some(t) = p.ty {
            part.types.push((lo, hi, t.number()));
        }
    }
    part.text = text.into();
    part
}

/// Checks what a derive returned, and gives each `impl` block the type
/// parameters of the type.
fn finish(db: &Db, u: &types::derives::Use, code: &[Piece]) -> Result<Part, Box<Diagnostic>> {
    let part = assemble(u, code);
    let parsed = syntax::parse(&part.text);
    let wrong = |at: (u32, u32), msg: String| {
        let hi = at.1.max(at.0);
        let span = Span::new(u.span.file, at.0, hi);
        let d = Diagnostic::error(codes::E1306, u.span, msg);
        let d = match part.origin(span) {
            Some(from) => d.secondary(from, "in the code generated here"),
            None => d,
        };
        Box::new(d.note("`tsootr expand` prints the code"))
    };
    let name = &u.derive;
    if let Some(e) = parsed.errors.first() {
        let msg = format!(
            "the derive `{name}` returned code that doesn't parse: {}",
            e.message
        );
        return Err(wrong((e.lo, e.hi), msg));
    }
    let mut items = parsed.root().child_nodes();
    if let Some(n) = items.find(|n| n.kind() != K::IMPL_DECL) {
        let msg = format!("the derive `{name}` returned code that isn't an `impl` block");
        return Err(wrong(n.range(), msg));
    }
    let params = with_item_node(db, &u.on, |_, n| type_params(n)).unwrap_or_default();
    if params.is_empty() {
        return Ok(part);
    }
    let mut pieces = code.to_vec();
    let blocks: Vec<Node> = parsed.root().child_nodes().collect();
    // From the last to the first, so that the places stay right.
    for b in blocks.into_iter().rev() {
        if b.child_nodes().any(|n| n.kind() == K::GENERIC_PARAMS) {
            continue;
        }
        let word = b.children().find_map(|c| match c {
            Element::Token(t) if t.kind() == K::IMPL_KW => Some(t.range().1),
            _ => None,
        });
        let Some(at) = word else { continue };
        let has_for = b
            .children()
            .any(|c| matches!(c, Element::Token(t) if t.kind() == K::FOR_KW));
        let trait_ = b
            .child_nodes()
            .find(|n| types::lower::is_type_node(n.kind()));
        let trait_ = trait_.filter(|_| has_for).map(|t| t.text().trim());
        let list: Vec<String> = params.iter().map(|p| p.with_bound(trait_)).collect();
        insert(&mut pieces, at, format!("<{}>", list.join(", ")), u.span);
    }
    Ok(assemble(u, &pieces))
}

/// A type parameter as written.
pub(crate) struct TypeParam {
    pub name: String,
    text: String,
    length: bool,
    bounded: bool,
}

impl TypeParam {
    /// The parameter, which also implements `trait_`.
    pub fn with_bound(&self, trait_: Option<&str>) -> String {
        match trait_ {
            Some(t) if !self.length && !t.contains('<') => {
                let by = if self.bounded { " +" } else { ":" };
                format!("{}{by} {t}", self.text)
            }
            _ => self.text.clone(),
        }
    }
}

pub(crate) fn type_params(decl: Node) -> Vec<TypeParam> {
    let lists = decl.child_nodes().filter(|n| n.kind() == K::GENERIC_PARAMS);
    let all = lists.flat_map(|l| l.child_nodes());
    let all = all.filter(|n| n.kind() == K::GENERIC_PARAM);
    let has = |n: Node, k: K| {
        n.children()
            .any(|c| matches!(c, Element::Token(t) if t.kind() == k))
    };
    let name = |n: Node| {
        let mut words = n.children().filter_map(|c| match c {
            Element::Token(t) if t.kind() == K::IDENT => Some(t.text().to_string()),
            _ => None,
        });
        words.next().unwrap_or_default()
    };
    all.map(|n| TypeParam {
        name: name(n),
        text: n.text().trim().to_string(),
        length: has(n, K::COMPTIME_KW),
        bounded: has(n, K::COLON),
    })
    .collect()
}

/// Puts `text` at the byte `at` of the code.
fn insert(pieces: &mut Vec<Piece>, at: u32, text: String, from: Span) {
    let mut start = 0;
    let found = pieces.iter().position(|p| {
        let end = start + p.text.len() as u32;
        let here = at <= end;
        if !here {
            start = end;
        }
        here
    });
    let Some(i) = found else { return };
    let cut = (at - start) as usize;
    let p = pieces[i].clone();
    let exact = p.from.len() as usize == p.text.len();
    let part = |lo: usize, hi: usize| Piece {
        text: p.text[lo..hi].into(),
        from: match exact {
            true => Span::new(p.from.file, p.from.lo + lo as u32, p.from.lo + hi as u32),
            false => p.from,
        },
        ty: None,
    };
    let new = Piece {
        text: text.into(),
        from,
        ty: None,
    };
    let parts = [part(0, cut), new, part(cut, p.text.len())];
    pieces.splice(i..=i, parts);
}

impl Machine<'_> {
    /// The attribute `name` of the derive that is running, as written at
    /// `place` of the declaration of `on`. `None` when it isn't written.
    pub fn attribute(&self, on: &ItemRef, place: Place, name: &str) -> Result<Option<Value>, Stop> {
        let (d, reads) = self.declared(on, name)?;
        let db = self.db;
        let found = with_item_node(db, on, |file, decl| {
            let attr = attribute(node_at(decl, place)?, name).filter(|_| reads)?;
            let at = Around {
                db,
                file,
                decl,
                place,
            };
            Some(at.find(attr, written(attr), d.ty))
        });
        let found = found.flatten();
        found.map(|f| self.attribute_value(on, f)).transpose()
    }

    fn attribute_value(&self, on: &ItemRef, found: Found) -> Result<Value, Stop> {
        // An error in the attribute, which its file reports.
        let wrong = || Stop::Fault(Fault::Constant);
        Ok(match found {
            Found::Wrong => return Err(wrong()),
            Found::Flag => Value::Bool(true),
            Found::Value(file, node, inside) => {
                let v = self.constant_at(file, node)?;
                if inside { Value::option(Some(v)) } else { v }
            }
            Found::Struct(item, span, mut given) => {
                let sig = self.db.get::<ItemSignature>(&item);
                let SigKind::Struct(fields) = &sig.kind else {
                    return Err(wrong());
                };
                let all = fields.iter().zip(0..).map(|(f, index)| {
                    let at = given.iter().position(|g| f.name.as_deref() == Some(&*g.0));
                    match at {
                        Some(at) => self.attribute_value(on, given.swap_remove(at).1),
                        None if f.has_default => {
                            let item = item.clone();
                            self.constant(&FnRef::FieldDefault { item, index }, span)
                        }
                        None => Err(wrong()),
                    }
                });
                Value::Many(all.collect::<Result<_, _>>()?)
            }
            Found::Fields(places, wants) => {
                let ty = subject(self.db, on);
                let all = places.iter();
                let mut all: Vec<Value> = all
                    .filter_map(|p| crate::builtin::reflect::field_at(self.db, ty, *p))
                    .collect();
                match (wants, all.pop()) {
                    (Wants::Fields, last) => {
                        all.extend(last);
                        Value::Many(all)
                    }
                    (Wants::MaybeField, Some(one)) => Value::option(Some(one)),
                    (_, Some(one)) => one,
                    (_, None) => return Err(wrong()),
                }
            }
        })
    }

    /// What the running derive declares for `name`, and whether `on` uses
    /// that derive.
    fn declared(&self, on: &ItemRef, name: &str) -> Result<(Declared, bool), Stop> {
        let db = self.db;
        let Some((home, decl)) = self.derive else {
            return Err(Stop::Fault(Fault::Internal(
                "an attribute is read outside of a derive".into(),
            )));
        };
        let all = declared(db, home, decl);
        let Some(d) = all.into_iter().find(|d| *d.name == *name) else {
            return Err(Stop::Fault(Fault::Constant));
        };
        let file = with_item_node(db, on, |file, _| file);
        let reads = file.is_some_and(|f| {
            let mut all = uses(db, f).into_iter();
            all.any(|u| u.on == *on && (u.home, u.decl) == (home, decl))
        });
        Ok((d, reads))
    }

    /// The value of an attribute that isn't written.
    pub fn attribute_default(&self, on: &ItemRef, name: &str) -> Result<Value, Stop> {
        let (d, reads) = self.declared(on, name)?;
        match d.default {
            Some(node) => self.constant_at(d.home, node),
            // The missing attribute was reported.
            None if reads => Err(Stop::Fault(Fault::Constant)),
            None => crate::run::panic(format!(
                "`{}` doesn't use this derive, so it has no attribute `{name}`",
                on.name
            )),
        }
    }

    /// The value of the constant expression `node`.
    fn constant_at(&self, file: FileId, node: u32) -> Result<Value, Stop> {
        let parsed = self.db.get::<ParseFile>(&file);
        let (lo, hi) = parsed.parse.node(node).range();
        self.constant(&FnRef::At { file, node }, Span::new(file, lo, hi))
    }

    /// The value that `func` computes for an attribute at `span`.
    fn constant(&self, func: &FnRef, span: Span) -> Result<Value, Stop> {
        let mut nowhere = Nowhere;
        let mut m = Machine::new(self.db, None, &mut nowhere);
        m.by_item = true;
        m.budget = budget(self.db, span.file);
        let end = m.call(func);
        outcome(end, "the value of the attribute", span, m.budget)
            .map_err(|d| Stop::Fault(Fault::Comptime(d)))
    }
}

/// What an attribute says, before its values are computed.
enum Found {
    Flag,
    Fields(Vec<Place>, Wants),
    /// The expression at a node; the value goes inside `some`.
    Value(FileId, u32, bool),
    /// Values for fields of a struct.
    Struct(ItemRef, Span, Vec<(String, Found)>),
    Wrong,
}

/// Where an attribute is written.
struct Around<'t> {
    db: &'t Db,
    file: FileId,
    decl: Node<'t>,
    place: Place,
}

impl Around<'_> {
    /// Reads what is written at `node` for the type `ty`.
    fn find(&self, node: Node, written: Written, ty: Ty) -> Found {
        match (wants(self.db, ty), written) {
            (Wants::Struct(item), _) => {
                let SigKind::Struct(fields) = &self.db.get::<ItemSignature>(&item).kind else {
                    return Found::Wrong;
                };
                let given = struct_values(node).into_iter().filter_map(|v| {
                    let name = v.name?;
                    let f = fields.iter().find(|f| f.name.as_deref() == Some(name))?;
                    let written = v.value.map_or(Written::Flag, Written::Value);
                    Some((name.to_string(), self.find(v.node, written, f.ty)))
                });
                let given = given.collect();
                let (lo, hi) = node.range();
                Found::Struct(item, Span::new(self.file, lo, hi), given)
            }
            (_, Written::Flag) if ty == Ty::BOOL => Found::Flag,
            (_, Written::Flag | Written::Several(_)) => Found::Wrong,
            (w @ (Wants::Field | Wants::MaybeField | Wants::Fields), Written::Value(v)) => {
                let near = fields_near(self.decl, self.place);
                let names = field_names(v).into_iter();
                let places = names.filter_map(|n| {
                    let text = n.text().trim();
                    near.iter().find(|(f, _)| f == text).map(|f| f.1)
                });
                Found::Fields(places.collect(), w)
            }
            (Wants::Inside(_), Written::Value(v)) => Found::Value(self.file, v.id(), true),
            (Wants::Value(_), Written::Value(v)) => Found::Value(self.file, v.id(), false),
        }
    }
}

/// The type or trait that `ty` is declared as.
pub fn item_of_ty(db: &Db, ty: Ty) -> Option<ItemRef> {
    match pool(db).kind(ty) {
        types::TyKind::Adt(i, _) | types::TyKind::Trait(i, _) => Some(i),
        _ => None,
    }
}
