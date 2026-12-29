//! The code of derives as text, for `tsootr expand`. The derives that are
//! built into the compiler have no source; what is printed for them does the
//! same (`sir::glue`).

use base::source::FileId;
use db::Db;
use resolve::generated::{Part, of};
use resolve::{ParseFile, Pkg};
use std::fmt::Write;
use std::rc::Rc;
use syntax::{Element, Node, SyntaxKind as K};
use types::derives::{Written, attribute, written};
use types::lower::{is_type_node, type_child};
use types::traits::{CapturedCaps, TraitImpls, derive_names};

/// Code generated for a type.
#[derive(Debug)]
pub struct Shown {
    pub derive: String,
    pub on: String,
    /// Built into the compiler.
    pub built_in: bool,
    pub code: String,
}

/// The code of every derive used in `file`, in order.
pub fn shown(db: &Db, file: FileId) -> Vec<Shown> {
    let parsed = db.get::<ParseFile>(&file);
    let made = of(db, file);
    let index = db.get::<TraitImpls>(&());
    let mut out = Vec::new();
    for decl in parsed.parse.root().child_nodes() {
        if !matches!(decl.kind(), K::STRUCT_DECL | K::ENUM_DECL | K::TRAIT_DECL) {
            continue;
        }
        let Some(ty) = types::builtins::item_name(decl) else {
            continue;
        };
        for (name, span) in derive_names(file, decl) {
            let mut parts = made.parts.iter().chain(&made.rejected);
            let is_std = |d: &&types::traits::Derived| {
                d.span == span && d.trait_.pkg == Pkg::Std && *d.trait_.name == *name
            };
            let (built_in, code) = if let Some(Part { text, .. }) = parts.find(|p| p.used == span) {
                (false, text.to_string())
            } else if let Some(d) = index.derived.iter().find(is_std) {
                let mut on = Decl::new(decl, ty.text());
                on.keeps = !db.get::<CapturedCaps>(&d.ty).is_empty();
                (true, on.derive(&name))
            } else {
                continue;
            };
            out.push(Shown {
                derive: name,
                on: ty.text().to_string(),
                built_in,
                code,
            });
        }
    }
    out
}

/// A field: its name, if it has one, the name that a pattern binds it to,
/// its type and its default value.
struct Field {
    name: Option<Rc<str>>,
    bound: String,
    ty: String,
    default: Option<String>,
}

impl Field {
    /// The name that the pattern for another value binds it to.
    fn other(&self, prefix: &str) -> String {
        match (prefix, self.bound.strip_prefix('_')) {
            ("", _) => self.bound.clone(),
            (p, Some(rest)) => format!("{p}_{rest}"),
            (p, None) => format!("{p}_{}", self.bound),
        }
    }

    /// `name: value`, or only the value.
    fn with(&self, value: String) -> String {
        match &self.name {
            Some(n) => format!("{n}: {value}"),
            None => value,
        }
    }
}

struct Variant<'t> {
    name: String,
    fields: Vec<Field>,
    node: Node<'t>,
}

struct Decl<'t> {
    name: &'t str,
    node: Node<'t>,
    fields: Vec<Field>,
    variants: Option<Vec<Variant<'t>>>,
    /// Whether its values keep capabilities, so that no `From` makes one.
    keeps: bool,
}

fn fields(of: Node) -> Vec<Field> {
    let lists = of.child_nodes().filter(|n| {
        matches!(
            n.kind(),
            K::FIELD_LIST | K::VARIANT_FIELDS | K::TUPLE_FIELDS
        )
    });
    let all = lists.flat_map(|l| l.child_nodes());
    let is_field = |k: K| matches!(k, K::FIELD | K::VARIANT_FIELD) || is_type_node(k);
    let all = all.filter(|n| is_field(n.kind()));
    let one = |(i, n): (usize, Node)| {
        let named = n
            .children()
            .any(|c| matches!(c, Element::Token(t) if t.kind() == K::COLON));
        let word = n.children().find_map(|c| match c {
            Element::Token(t) if t.kind() == K::IDENT || t.kind().is_keyword() => Some(t.text()),
            _ => None,
        });
        let name = word.filter(|_| named).map(Rc::from);
        let default = n.child_nodes().find(|c| types::check::is_expr_node(*c));
        Field {
            bound: name.as_deref().map_or(format!("_{i}"), str::to_string),
            name,
            ty: match is_type_node(n.kind()) {
                true => n.text().into(),
                false => type_child(n).map_or("", |t| t.text()).into(),
            },
            default: default.map(|d| d.text().trim().to_string()),
        }
    };
    all.enumerate().map(one).collect()
}

/// `(a, b)`, or nothing.
fn listed(items: impl Iterator<Item = String>) -> String {
    let all = items.collect::<Vec<_>>().join(", ");
    match all.is_empty() {
        true => all,
        false => format!("({all})"),
    }
}

impl Variant<'_> {
    fn pattern(&self, prefix: &str) -> String {
        let names = self.fields.iter().map(|f| f.other(prefix));
        format!(".{}{}", self.name, listed(names))
    }

    fn any(&self) -> String {
        let all = self.fields.iter().map(|_| "_".to_string());
        format!(".{}{}", self.name, listed(all))
    }
}

impl<'t> Decl<'t> {
    fn new(node: Node<'t>, name: &'t str) -> Decl<'t> {
        let list = node.child_nodes().find(|n| n.kind() == K::VARIANT_LIST);
        let variants = list.map(|l| {
            let all = l.child_nodes().filter(|n| n.kind() == K::VARIANT);
            let one = |v: Node<'t>| Variant {
                name: types::builtins::item_name(v)
                    .map_or("", |t| t.text())
                    .into(),
                fields: fields(v),
                node: v,
            };
            all.map(one).collect()
        });
        Decl {
            name,
            node,
            fields: fields(node),
            variants,
            keeps: false,
        }
    }

    /// `impl<T: Eq> Eq for Pair<T> { … }`
    fn block(&self, trait_: &str, body: &str) -> String {
        let params = crate::expand::type_params(self.node);
        let head = trait_.split('<').next().unwrap_or(trait_);
        let names: Vec<&str> = params.iter().map(|p| p.name.as_str()).collect();
        // An error shows its parts, and `From` asks nothing of them.
        let bound = match head {
            "Error" => Some("Show + Debug"),
            "From" => None,
            _ => Some(head),
        };
        let bounded = params.iter().map(|p| p.with_bound(bound));
        let bounded = bounded.collect::<Vec<_>>().join(", ");
        let (before, after) = match names.is_empty() {
            true => (String::new(), String::new()),
            false => (format!("<{bounded}>"), format!("<{}>", names.join(", "))),
        };
        format!(
            "impl{before} {trait_} for {}{after} {{ {body} }}\n",
            self.name
        )
    }

    /// `match self { … }` with an arm for each variant.
    fn arms(&self, arm: impl Fn(usize, &Variant) -> String) -> String {
        let all = self.variants.iter().flatten().enumerate();
        let arms = all.map(|(i, v)| format!("{} => {},\n", v.pattern(""), arm(i, v)));
        format!("match self {{ {} }}", arms.collect::<String>())
    }

    /// `self.name` for a field of a struct.
    fn part(i: usize, f: &Field) -> String {
        f.name.as_deref().map_or(i.to_string(), str::to_string)
    }

    fn derive(&self, name: &str) -> String {
        match name {
            "Eq" => self.block(
                "Eq",
                &format!("fn eq(self, other: Self) -> Bool {{ {} }}", self.eq()),
            ),
            "Ord" => {
                let body = self.cmp();
                self.block(
                    "Ord",
                    &format!("fn cmp(self, other: Self) -> Ordering {{ {body} }}"),
                )
            }
            "Hash" => {
                let body = self.hash();
                self.block(
                    "Hash",
                    &format!("fn hash(self, mut h: Hasher) -> () {{ {body} }}"),
                )
            }
            "Show" | "Debug" => {
                let method = name.to_lowercase();
                let body = self.text(if name == "Show" { "" } else { ":?" });
                self.block(name, &format!("fn {method}(self) -> Str {{ {body} }}"))
            }
            "Copy" => {
                let body = self.copy();
                self.block("Copy", &format!("fn copy(self) -> Self {{ {body} }}"))
            }
            "Default" => {
                let body = self.default();
                self.block("Default", &format!("fn default() -> Self {{ {body} }}"))
            }
            "Error" => self.error(),
            _ => format!("// `{name}` has no code: it is a property that the compiler checks.\n"),
        }
    }

    fn eq(&self) -> String {
        let all = |pairs: Vec<String>| match pairs.is_empty() {
            true => "true".to_string(),
            false => pairs.join(" && "),
        };
        let Some(vs) = &self.variants else {
            let parts = self.fields.iter().enumerate().map(|(i, f)| {
                let p = Self::part(i, f);
                format!("self.{p} == other.{p}")
            });
            return all(parts.collect());
        };
        self.arms(|_, v| {
            let same = v
                .fields
                .iter()
                .map(|f| format!("{} == {}", f.bound, f.other("other")));
            let rest = if vs.len() > 1 { "_ => false," } else { "" };
            let same = all(same.collect());
            format!("match other {{ {} => {same}, {rest} }}", v.pattern("other"))
        })
    }

    fn cmp(&self) -> String {
        let chain = |pairs: Vec<(String, String)>| {
            let one = |rest: String, (a, b): (String, String)| {
                format!("match {a}.cmp({b}) {{ .Equal => {rest}, order => order, }}")
            };
            pairs.into_iter().rev().fold("Ordering.Equal".into(), one)
        };
        let Some(vs) = &self.variants else {
            let parts = self.fields.iter().enumerate().map(|(i, f)| {
                let p = Self::part(i, f);
                (format!("self.{p}"), format!("other.{p}"))
            });
            return chain(parts.collect());
        };
        self.arms(|i, v| {
            let same = v.fields.iter();
            let same = same.map(|f| (f.bound.clone(), f.other("other")));
            let same = chain(same.collect());
            let later: Vec<String> = vs[i + 1..].iter().map(Variant::any).collect();
            let mut out = format!("match other {{ {} => {same},", v.pattern("other"));
            if !later.is_empty() {
                _ = write!(out, " {} => Ordering.Less,", later.join(" | "));
            }
            if i > 0 {
                out.push_str(" _ => Ordering.Greater,");
            }
            out + " }"
        })
    }

    fn hash(&self) -> String {
        if self.variants.is_none() {
            let parts = self.fields.iter().enumerate();
            let parts = parts.map(|(i, f)| format!("self.{}.hash(&h);", Self::part(i, f)));
            return parts.collect();
        }
        self.arms(|i, v| {
            let parts = v.fields.iter().map(|f| format!(" {}.hash(&h);", f.bound));
            format!("{{ {i}.hash(&h);{} }}", parts.collect::<String>())
        })
    }

    fn text(&self, spec: &str) -> String {
        let show = |f: &Field, value: String| f.with(format!("{{{value}{spec}}}"));
        if self.variants.is_some() {
            return self.arms(|_, v| {
                let parts = v.fields.iter().map(|f| show(f, f.bound.clone()));
                format!("\"{}{}\"", v.name, listed(parts))
            });
        }
        let parts = self.fields.iter().enumerate();
        let parts = parts.map(|(i, f)| show(f, format!("self.{}", Self::part(i, f))));
        match self.fields.first() {
            None => format!("\"{} {{{{}}}}\"", self.name),
            Some(f) if f.name.is_none() => format!("\"{}{}\"", self.name, listed(parts)),
            Some(_) => {
                let parts = parts.collect::<Vec<_>>().join(", ");
                format!("\"{} {{{{ {parts} }}}}\"", self.name)
            }
        }
    }

    /// The struct with a value for each field.
    fn build(&self, value: impl Fn(usize, &Field) -> String) -> String {
        let all = self.fields.iter().enumerate();
        let all: Vec<String> = all.map(|(i, f)| f.with(value(i, f))).collect();
        let all = all.join(", ");
        match self.fields.first() {
            Some(f) if f.name.is_none() => format!("Self({all})"),
            _ => format!("Self {{ {all} }}"),
        }
    }

    fn copy(&self) -> String {
        if self.variants.is_some() {
            return self.arms(|_, v| {
                let parts = v.fields.iter();
                let parts = parts.map(|f| f.with(format!("{}.copy()", f.bound)));
                format!(".{}{}", v.name, listed(parts))
            });
        }
        self.build(|i, f| format!("self.{}.copy()", Self::part(i, f)))
    }

    fn default(&self) -> String {
        if let Some(vs) = &self.variants {
            let first = vs.iter().find(|v| v.fields.is_empty());
            return format!(".{}", first.map_or("", |v| &v.name));
        }
        self.build(|_, f| {
            let written = f.default.clone();
            written.unwrap_or_else(|| format!("{}.default()", f.ty))
        })
    }

    fn error(&self) -> String {
        let value = |on: Node<'t>, name: &str| match written(attribute(on, name)?) {
            Written::Value(v) => Some(v.text().trim().to_string()),
            _ => None,
        };
        let code = |on: Node<'t>, name: &str| {
            let written = value(on, "code");
            written.unwrap_or_else(|| format!("\"{}\"", sir::glue::snake_case(name)))
        };
        // The names in a message are those of the fields.
        let whole = |body: String| {
            let names: Vec<&str> = self.fields.iter().map(|f| f.bound.as_str()).collect();
            let pattern = match self.fields.first() {
                None => return body,
                Some(f) if f.name.is_none() => format!("{}({})", self.name, names.join(", ")),
                Some(_) => format!("{} {{ {} }}", self.name, names.join(", ")),
            };
            format!("match self {{ {pattern} => {body}, }}")
        };
        let all = |of: &dyn Fn(Node<'t>, &str) -> String| match &self.variants {
            Some(vs) => {
                let arms = vs.iter();
                let arms = arms.map(|v| format!("{} => {},\n", v.pattern(""), of(v.node, &v.name)));
                format!("match self {{ {} }}", arms.collect::<String>())
            }
            None => whole(of(self.node, self.name)),
        };
        let message = |on: Node<'t>, name: &str| {
            let msg = value(on, "msg").unwrap_or_else(|| format!("\"{name}\""));
            numbered(&msg)
        };
        let mut sources = Vec::new();
        match &self.variants {
            Some(vs) => sources.extend(
                vs.iter()
                    .map(|v| (value(v.node, "source"), &v.fields, Some(v))),
            ),
            None => sources.push((value(self.node, "source"), &self.fields, None)),
        }
        sources.retain(|s| s.0.is_some());
        let body = format!("fn code(self) -> Str {{ {} }}", all(&code));
        let lends = match sources.is_empty() {
            true => "",
            false => {
                "// `source` lends the field that the attribute names, which only the\n// compiler can write.\n"
            }
        };
        let show = format!("fn show(self) -> Str {{ {} }}", all(&message));
        let mut out = self.block("Show", &show) + lends + &self.block("Error", &body);
        // With another field, nothing says what that one is, with the same type in two
        // variants, which one it is, and with a capability, where it comes from.
        sources.retain(|s| s.1.len() == 1 && !self.keeps);
        let types: Vec<String> = sources.iter().map(|s| s.1[0].ty.to_string()).collect();
        for (_, fields, variant) in sources {
            let f = &fields[0];
            let ty = f.ty.to_string();
            if types.iter().filter(|t| **t == ty).count() > 1 {
                continue;
            }
            let made = f.with("x".into());
            let made = match variant {
                Some(v) => format!(".{}({made})", v.name),
                None if f.name.is_none() => format!("Self({made})"),
                None => format!("Self {{ {made} }}"),
            };
            let from = format!("fn from(own x: {}) -> Self {{ {made} }}", f.ty);
            out += &self.block(&format!("From<{}>", f.ty), &from);
        }
        out
    }
}

/// A message that names fields by their number, `{0}`, with the names that
/// the pattern binds.
fn numbered(msg: &str) -> String {
    let mut out = String::new();
    let mut last = ' ';
    for c in msg.chars() {
        if last == '{' && c.is_ascii_digit() {
            out.push('_');
        }
        out.push(c);
        last = c;
    }
    out
}
