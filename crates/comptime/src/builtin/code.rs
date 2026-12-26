//! `Code`: what `quote` gives, and the values put into it
//! (`https://github.com/tsootr/reference/blob/main/attributes.md`, derives).

use super::num::show_float;
use super::{Args, Run};
use crate::run::{Fault, Machine, Stop, panic};
use crate::value::{Piece, Value};
use base::diag::{Diagnostic, codes};
use base::idx::Idx;
use base::source::{FileId, Span};
use resolve::{ParseFile, Pkg};
use std::rc::Rc;
use types::shape::{fields, variants};
use types::{ItemSignature, Scalar, SigKind, Ty, TyKind, pool};

pub const TABLE: &[(&str, Run)] = &[
    ("quote_text", |m, _, a| {
        let span = place(m, a, 0)?;
        let parsed = m.db.get::<ParseFile>(&span.file);
        let text = &parsed.parse.text()[span.lo as usize..span.hi as usize];
        Ok(Value::Code(Rc::new(vec![Piece {
            text: text.into(),
            from: span,
            ty: None,
        }])))
    }),
    ("wrong_text", |m, _, a| {
        let file = FileId::from_usize(m.int(&a[0])? as usize);
        let parsed = m.db.get::<ParseFile>(&file);
        let node = parsed.parse.node(m.int(&a[1])? as u32);
        let at = usize::try_from(m.int(&a[2])?).unwrap_or(0);
        let lo = syntax::literal::place(node, at);
        let next = parsed.parse.text()[lo as usize..].chars().next();
        let hi = lo + next.map_or(0, |c| c.len_utf8() as u32);
        let d = Diagnostic::error(codes::E1308, Span::new(file, lo, hi), m.text(&a[3])?);
        Err(Stop::Fault(Fault::Comptime(Some(Box::new(d)))))
    }),
    ("quote_value", |m, n, a| {
        let from = place(m, a, 1)?;
        let mut put = Put {
            from,
            out: Vec::new(),
        };
        let v = m.follow(&a[0])?.clone();
        put.value(m, &v, n.targs[0])?;
        Ok(Value::Code(Rc::new(put.out)))
    }),
    ("quote_two", |m, _, a| {
        let mut all = code(m, &a[0])?.to_vec();
        all.extend(code(m, &a[1])?.iter().cloned());
        Ok(Value::Code(Rc::new(all)))
    }),
    ("ident", |m, _, a| {
        let text = m.text(&a[0])?.to_string();
        let parsed = syntax::lexer::lex(&text);
        let one = [syntax::SyntaxKind::IDENT];
        if parsed
            .kinds()
            .strip_suffix(&[syntax::SyntaxKind::EOF])
            .unwrap_or(parsed.kinds())
            != one
        {
            return panic(format!("`{text}` isn't an identifier"));
        }
        Ok(unplaced(text))
    }),
    ("Variant.pattern", |m, _, a| {
        let v = m.many(&a[0])?;
        let mut text = format!(".{}", m.text(&v[0])?);
        for (i, f) in m.many(&v[1])?.iter().enumerate() {
            let name = m.text(&m.many(f)?[0])?;
            let positional = name.starts_with(|c: char| c.is_ascii_digit());
            text.push_str(if i == 0 { "(" } else { ", " });
            text.push_str(if positional { "_" } else { "" });
            text.push_str(name);
        }
        if text.contains('(') {
            text.push(')');
        }
        Ok(unplaced(text))
    }),
    ("Field.default", |m, _, a| {
        let f = m.many(&a[0])?;
        let (Value::Type(of), Value::Type(ty), Value::Bool(true)) = (&f[4], &f[1], &f[3]) else {
            return panic(format!(
                "the field `{}` has no default value",
                m.text(&f[0])?
            ));
        };
        let mut put = Put {
            from: Span::new(FileId::from_usize(0), 0, 0),
            out: Vec::new(),
        };
        put.text(format!("{}<", resolve::generated::FIELD_DEFAULT));
        put.ty(m, *of);
        put.text(", ");
        put.ty(m, *ty);
        put.text(format!(">({})", m.int(&f[6])?));
        Ok(Value::Code(Rc::new(put.out)))
    }),
    ("Copy for Code.copy", |m, _, a| {
        Ok(Value::Code(code(m, &a[0])?.clone()))
    }),
    ("Show for Code.show", |m, _, a| {
        let all = code(m, &a[0])?.iter().map(|p| &*p.text);
        Ok(Value::str(all.collect::<String>()))
    }),
];

/// Code without a place of its own: it gets that of the insertion.
fn unplaced(text: String) -> Value {
    Value::Code(Rc::new(vec![Piece {
        text: text.into(),
        from: Span::new(FileId::from_usize(0), 0, 0),
        ty: None,
    }]))
}

fn code<'v>(m: &'v Machine<'_>, v: &'v Value) -> Result<&'v Rc<Vec<Piece>>, Stop> {
    match m.follow(v)? {
        Value::Code(c) => Ok(c),
        v => m.wrong(v, "code"),
    }
}

/// The three numbers of a span, from argument number `i` on.
fn place(m: &Machine<'_>, a: Args<'_>, i: usize) -> Result<Span, Stop> {
    let n = |k: usize| m.int(&a[i + k]);
    let file = FileId::from_usize(n(0)? as usize);
    Ok(Span::new(file, n(1)? as u32, n(2)? as u32))
}

/// Writes values as code.
struct Put {
    from: Span,
    out: Vec<Piece>,
}

impl Put {
    fn text(&mut self, text: impl Into<String>) {
        self.out.push(Piece {
            text: text.into().into(),
            from: self.from,
            ty: None,
        });
    }

    fn ty(&mut self, m: &Machine<'_>, ty: Ty) {
        self.out.push(Piece {
            text: types::display(m.db, ty).into(),
            from: self.from,
            ty: Some(ty),
        });
    }

    /// `(a, b)` or `(name: a, name: b)`.
    fn args(
        &mut self,
        m: &Machine<'_>,
        vs: &[Value],
        tys: &[Ty],
        names: &[Option<Rc<str>>],
    ) -> Result<(), Stop> {
        self.text("(");
        for (i, (v, t)) in vs.iter().zip(tys).enumerate() {
            if i > 0 {
                self.text(", ");
            }
            if let Some(Some(n)) = names.get(i) {
                self.text(format!("{n}: "));
            }
            self.value(m, v, *t)?;
        }
        self.text(")");
        Ok(())
    }

    fn value(&mut self, m: &Machine<'_>, v: &Value, ty: Ty) -> Result<(), Stop> {
        let kind = pool(m.db).kind(ty);
        let std = match &kind {
            TyKind::Adt(i, _) if i.pkg == Pkg::Std => &*i.name,
            _ => "",
        };
        match (m.follow(v)?, &kind) {
            (Value::Code(c), _) => {
                let nowhere = |p: &Piece| p.from.hi == 0;
                let from = self.from;
                self.out.extend(c.iter().cloned().map(|mut p| {
                    if nowhere(&p) {
                        p.from = from;
                    }
                    p
                }));
            }
            (Value::Type(t), _) => self.ty(m, *t),
            (Value::Unit, _) => self.text("()"),
            (Value::Bool(b), _) => self.text(b.to_string()),
            (Value::Str(s), _) => self.text(literal(s)),
            (Value::Int(n), TyKind::Scalar(Scalar::Char)) => {
                let c = char::from_u32(*n as u32).unwrap_or_default();
                let c = match c {
                    '\'' => "\\'".to_string(),
                    '"' | '{' | '}' => c.to_string(),
                    c => escaped(c),
                };
                self.text(format!("'{c}'"));
            }
            (Value::Int(n), TyKind::Scalar(Scalar::Duration)) => self.number(format!("{n}ns")),
            (Value::Int(n), TyKind::Scalar(Scalar::UInt128)) => self.text((*n as u128).to_string()),
            (Value::Int(n), _) => self.number(n.to_string()),
            (Value::Float(x), TyKind::Scalar(s)) if x.is_finite() => {
                let text = show_float(*x, *s);
                let whole = !text.contains(['.', 'e']);
                self.number(if whole { format!("{text}.0") } else { text });
            }
            (Value::Many(vs), TyKind::Tuple(tys)) => self.args(m, vs, tys, &[])?,
            (Value::Many(vs), TyKind::Array(t, _)) => self.list(m, vs, *t)?,
            (Value::Many(vs), TyKind::Adt(_, args)) if std == "List" => {
                let code = matches!(pool(m.db).kind(args[0]), TyKind::Adt(i, _)
                    if i.pkg == Pkg::Std && &*i.name == "Code");
                if !code {
                    return self.list(m, vs, args[0]);
                }
                for (i, v) in vs.iter().enumerate() {
                    if i > 0 {
                        self.text("\n");
                    }
                    self.value(m, v, args[0])?;
                }
            }
            (Value::Enum(n, vs), TyKind::Adt(item, _)) => {
                let all = variants(m.db, ty).unwrap_or_default();
                let Some((name, tys)) = all.get(*n as usize) else {
                    return m.wrong(v, "a variant");
                };
                let sig = m.db.get::<ItemSignature>(item);
                let names = match &sig.kind {
                    SigKind::Enum(vs) => vs[*n as usize].fields.iter(),
                    _ => [].iter(),
                };
                let names: Vec<_> = names.map(|f| f.name.clone()).collect();
                if matches!(std, "Option" | "Result") {
                    self.text(name.to_lowercase());
                } else {
                    self.ty(m, ty);
                    self.text(format!(".{name}"));
                }
                if !tys.is_empty() {
                    self.args(m, vs, tys, &names)?;
                }
            }
            (Value::Many(vs), TyKind::Adt(item, _)) if is_struct(m, item) => {
                let all = fields(m.db, ty).unwrap_or_default();
                self.ty(m, ty);
                if all.first().is_some_and(|f| &*f.0 == "0") {
                    let tys: Vec<Ty> = all.iter().map(|f| f.1).collect();
                    return self.args(m, vs, &tys, &[]);
                }
                self.text(" { ");
                for (v, (name, t)) in vs.iter().zip(&all) {
                    self.text(format!("{name}: "));
                    self.value(m, v, *t)?;
                    self.text(", ");
                }
                self.text("}");
            }
            _ => {
                let ty = types::display(m.db, ty);
                return panic(format!("a value of type `{ty}` can't be put into code"));
            }
        }
        Ok(())
    }

    /// A number, which a method can be called on.
    fn number(&mut self, text: String) {
        match text.starts_with('-') {
            true => self.text(format!("({text})")),
            false => self.text(text),
        }
    }

    fn list(&mut self, m: &Machine<'_>, vs: &[Value], ty: Ty) -> Result<(), Stop> {
        self.text("[");
        for (i, v) in vs.iter().enumerate() {
            if i > 0 {
                self.text(", ");
            }
            self.value(m, v, ty)?;
        }
        self.text("]");
        Ok(())
    }
}

/// Whether the declaration of `item` says what its values hold.
fn is_struct(m: &Machine<'_>, item: &types::ItemRef) -> bool {
    match &m.db.get::<ItemSignature>(item).kind {
        // Code outside the library can't name its private fields.
        SigKind::Struct(fields) => {
            let open = || fields.iter().all(|f| f.vis == resolve::Vis::Pub);
            item.pkg != Pkg::Std || !fields.is_empty() && open()
        }
        _ => false,
    }
}

fn escaped(c: char) -> String {
    match c {
        '\n' => "\\n".into(),
        '\t' => "\\t".into(),
        '\r' => "\\r".into(),
        '\\' | '"' | '{' | '}' => format!("\\{c}"),
        c if c.is_control() => format!("\\u{{{:x}}}", c as u32),
        c => c.to_string(),
    }
}

/// A string as a literal.
fn literal(s: &str) -> String {
    format!("\"{}\"", s.chars().map(escaped).collect::<String>())
}
