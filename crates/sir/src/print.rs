//! The text form of SIR, for reading and for snapshot tests.
//!
//! ```text
//! fn ~.half(n: Int) -> Int [owned] {
//! bb0:
//!     v0 = load.copy n : Int
//!     v1 = const 2 : Int
//!     v2 = div v0, v1 : Int
//!     return v2
//! }
//! ```

use crate::declare::kept_caps;
use crate::ir::*;
use base::idx::Idx;
use db::Db;
use resolve::Pkg;
use resolve::imports::module_name;
use std::fmt::Write as _;
use types::check::is_expr_node;
use types::{ItemRef, ModuleImpls, Ty, display};

/// The package whose code is shown: its modules are written with `~`.
fn home(f: &FnRef) -> Pkg {
    match f {
        FnRef::Item(i) | FnRef::Const(i) | FnRef::FieldDefault { item: i, .. } => i.pkg,
        FnRef::Method { imp, .. }
        | FnRef::Subscript { imp, .. }
        | FnRef::AssocConst { imp, .. } => imp.pkg,
        FnRef::TraitMethod { trait_, .. } => trait_.pkg,
        FnRef::Closure { parent, .. } | FnRef::Default { of: parent, .. } => home(parent),
        FnRef::At { .. } => Pkg::Local(0),
        FnRef::Checked(of) | FnRef::Direct(of) | FnRef::Why(of) => home(of),
        FnRef::Invariant(i) => i.pkg,
        FnRef::Layout { .. } => Pkg::Std,
    }
}

fn item(db: &Db, i: &ItemRef, from: Pkg) -> String {
    // A stand-in for a capability that isn't declared yet has no module.
    if i.module == u32::MAX {
        return i.name.to_string();
    }
    format!("{}.{}", module_name(db, i.pkg, i.module, from), i.name)
}

/// The name of a function: `~/users.find`, `~.Email.parse`,
/// `~.<Show for Money>.show`, `~.main.{closure 0}`.
pub fn fn_name(db: &Db, f: &FnRef, from: Pkg) -> String {
    match f {
        FnRef::Item(i) | FnRef::Const(i) => item(db, i, from),
        FnRef::FieldDefault { item: i, index } => {
            let name = match &db.get::<types::ItemSignature>(i).kind {
                types::SigKind::Struct(f) => f.get(*index as usize).and_then(|f| f.name.clone()),
                _ => None,
            };
            let name = name.unwrap_or_else(|| index.to_string().into());
            format!("{}.{{default {name}}}", item(db, i, from))
        }
        FnRef::Default { of, index } => {
            let name = crate::declare::param_name(db, of, *index);
            let name = name.unwrap_or_else(|| index.to_string().into());
            format!("{}.{{default {name}}}", fn_name(db, of, from))
        }
        FnRef::At { file, node } => {
            let parsed = db.get::<resolve::ParseFile>(file);
            let decl = parsed.parse.node(*node);
            if decl.kind() == syntax::SyntaxKind::DERIVE_DECL {
                let name = types::builtins::item_name(decl).map_or("", |t| t.text());
                return format!("derive {name}");
            }
            if decl.kind() == syntax::SyntaxKind::TEST_DECL {
                let name = types::tests::name_of(decl).unwrap_or_default();
                return format!("test {name:?}");
            }
            if is_expr_node(decl) {
                // The file may be in the middle of being checked.
                return "{comptime}".to_string();
            }
            let facts = db.get::<types::BodyFacts>(file);
            let body = facts.bodies.iter().find(|b| b.func == *f);
            match body.and_then(|b| b.sig.as_ref()) {
                Some(s) => format!("{{{} at {node}}}", s.name),
                None => "{statements}".to_string(),
            }
        }
        FnRef::Subscript {
            imp,
            index,
            mutable,
        } => {
            let name = format!("{}subscript#{index}", word(*mutable));
            let imp = *imp;
            fn_name(
                db,
                &FnRef::Method {
                    imp,
                    name: name.into(),
                },
                from,
            )
        }
        FnRef::Method { imp, name } | FnRef::AssocConst { imp, name } => {
            let impls = db.get::<ModuleImpls>(&(imp.pkg, imp.module));
            let owner = impls.impls.get(imp.index as usize).map(|i| {
                let ty = display(db, i.self_ty);
                match i.trait_ {
                    Some(t) => format!("<{} for {ty}>", display(db, t)),
                    None => ty,
                }
            });
            let module = module_name(db, imp.pkg, imp.module, from);
            format!("{module}.{}.{name}", owner.unwrap_or_default())
        }
        FnRef::TraitMethod { trait_, name } => format!("{}.{name}", item(db, trait_, from)),
        FnRef::Closure { parent, index } => {
            format!("{}.{{closure {index}}}", fn_name(db, parent, from))
        }
        FnRef::Checked(of) => format!("checked {}", fn_name(db, of, from)),
        FnRef::Direct(of) => format!("direct {}", fn_name(db, of, from)),
        FnRef::Invariant(i) => format!("invariant {}", item(db, i, from)),
        FnRef::Layout { of, .. } => format!("layout of {}", display(db, *of)),
        FnRef::Why(of) => format!("why {}", fn_name(db, of, from)),
    }
}

/// `f` as text, with its closures after it.
pub fn print(db: &Db, f: &Function) -> String {
    let mut p = Printer {
        db,
        f,
        from: home(&f.id),
        out: String::new(),
    };
    p.function();
    let mut out = p.out;
    for c in &f.closures {
        out.push('\n');
        out.push_str(&print(db, c));
    }
    out
}

struct Printer<'a> {
    db: &'a Db,
    f: &'a Function,
    from: Pkg,
    out: String,
}

fn list<T>(items: &[T], f: impl Fn(&T) -> String) -> String {
    items.iter().map(f).collect::<Vec<_>>().join(", ")
}

pub(crate) fn val(v: ValueId) -> String {
    format!("v{}", v.index())
}

pub(crate) fn blk(b: BlockId) -> String {
    format!("bb{}", b.index())
}

/// A local's name; a second local of the same name is `x#4`, with its
/// number, and a temporary is `_4`.
pub(crate) fn local_name(f: &Function, l: LocalId) -> String {
    let Some(name) = f.locals.get(l).and_then(|x| x.name.clone()) else {
        return format!("_{}", l.index());
    };
    let first = f
        .locals
        .iter()
        .position(|x| x.name.as_ref() == Some(&name))
        .unwrap_or(l.index());
    if first == l.index() {
        name.to_string()
    } else {
        format!("{name}#{}", l.index())
    }
}

fn word(mutable: bool) -> &'static str {
    if mutable { "mut " } else { "" }
}

impl Printer<'_> {
    fn ty(&self, t: Ty) -> String {
        display(self.db, t)
    }

    fn function(&mut self) {
        let f = self.f;
        if f.builtin {
            self.out.push_str("builtin ");
        }
        let _ = write!(self.out, "fn {}", fn_name(self.db, &f.id, self.from));
        if !f.generics.is_empty() {
            self.out
                .push_str(&types::signature::render_generics(self.db, &f.generics));
        }
        let params: Vec<String> = (0..f.params as usize)
            .map(|i| {
                let l = LocalId::from_usize(i);
                let x = &f.locals[l];
                let conv = x.param.map_or("", Convention::prefix);
                format!("{conv}{}: {}", local_name(f, l), self.ty(x.ty))
            })
            .collect();
        let _ = write!(self.out, "({}) -> {}", params.join(", "), self.ty(f.ret));
        if f.fails != Ty::NEVER {
            let _ = write!(self.out, " fails {}", self.ty(f.fails));
        }
        if !f.caps.is_empty() {
            let _ = write!(self.out, " with {}", list(&f.caps, |c| c.name.to_string()));
        }
        if !f.self_caps.is_empty() {
            let caps = list(&f.self_caps, |c| c.name.to_string());
            let _ = write!(self.out, " with {caps} from self");
        }
        match f.stage {
            Stage::Declared => return self.out.push_str(";\n"),
            Stage::Raw => self.out.push_str(" [raw] {\n"),
            Stage::Owned => self.out.push_str(" [owned] {\n"),
        }
        for (l, x) in f.locals.iter_enumerated().skip(f.params as usize) {
            let kind = if x.mutable { "mut" } else { "val" };
            let name = local_name(f, l);
            let place = f.names.iter().find(|n| n.0 == l);
            let place = place.map_or(String::new(), |n| format!(" is {}", self.place(&n.1)));
            let _ = writeln!(self.out, "    {kind} {name}: {}{place}", self.ty(x.ty));
        }
        for (b, block) in f.blocks.iter_enumerated() {
            self.block(b, block);
        }
        self.out.push_str("}\n");
    }

    /// ` with C`: the implementations that a new value keeps.
    fn kept(&self, result: Option<ValueId>) -> String {
        let ty = result.and_then(|r| self.f.values.get(r)).map(|v| v.ty);
        let caps = ty.map_or_else(Default::default, |t| kept_caps(self.db, t));
        if caps.is_empty() {
            return String::new();
        }
        format!(" with {}", list(&caps, |c| c.name.to_string()))
    }

    fn block(&mut self, b: BlockId, block: &Block) {
        let _ = write!(self.out, "{}", blk(b));
        if !block.params.is_empty() {
            let params = list(&block.params, |v| format!("{}: {}", val(*v), self.vty(*v)));
            let _ = write!(self.out, "({params})");
        }
        self.out
            .push_str(if block.cleanup { ": cleanup\n" } else { ":\n" });
        for i in &block.insts {
            let mut line = String::from("    ");
            if let Some(r) = i.result {
                let _ = write!(line, "{} = ", val(r));
            }
            line.push_str(&self.op(&i.op, i.result));
            if let Some(r) = i.result {
                let _ = write!(line, " : {}", self.vty(r));
            }
            if let Some(c) = i.cleanup {
                let _ = write!(line, " cleanup {}", blk(c));
            }
            self.out.push_str(&line);
            self.out.push('\n');
        }
        let term = match &block.term {
            Some(t) => self.term(t),
            None => "<no terminator>".to_string(),
        };
        let _ = writeln!(self.out, "    {term}");
    }

    fn vty(&self, v: ValueId) -> String {
        match self.f.values.get(v) {
            None => "<undefined>".to_string(),
            Some(x) => match x.kind {
                ValueKind::Owned => self.ty(x.ty),
                ValueKind::Access { mutable } => {
                    format!("access {}{}", word(mutable), self.ty(x.ty))
                }
            },
        }
    }

    fn place(&self, p: &Place) -> String {
        let mut out = match &p.base {
            Base::Local(l) => local_name(self.f, *l),
            Base::Access(v) => format!("*{}", val(*v)),
            Base::Item(i) => item(self.db, i, self.from),
        };
        let mut ty = crate::verify::base_ty(self.db, self.f, &p.base);
        for step in &p.proj {
            match step {
                Proj::Field(n) | Proj::Overlay(n) => {
                    let name = ty
                        .and_then(|t| types::shape::fields(self.db, t))
                        .and_then(|f| f.get(*n as usize).map(|x| x.0.to_string()));
                    let _ = write!(out, ".{}", name.unwrap_or_else(|| n.to_string()));
                }
                Proj::Variant(v, n) => {
                    let _ = write!(out, ".{}.{n}", self.variant(ty, *v));
                }
                Proj::Deref => out.push_str(".*"),
                Proj::Index(v) => {
                    let _ = write!(out, "[{}]", val(*v));
                }
            }
            ty = ty.and_then(|t| crate::verify::project(self.db, t, step).ok());
        }
        out
    }

    /// `(name)`: a variant's name, or its number when there is none.
    fn variant(&self, ty: Option<Ty>, n: u32) -> String {
        let name = ty
            .and_then(|t| types::shape::variants(self.db, t))
            .and_then(|v| v.get(n as usize).map(|x| x.0.to_string()));
        format!("({})", name.unwrap_or_else(|| n.to_string()))
    }

    fn args(&self, args: &[Arg]) -> String {
        list(args, |a| match a {
            Arg::Own(v) => format!("own {}", val(*v)),
            Arg::Lend(v) => val(*v),
            Arg::Read(p) => format!("read {}", self.place(p)),
            Arg::ReadAs(p, t) => format!("read {} as {}", self.place(p), self.ty(*t)),
            Arg::Mut(p) => format!("&{}", self.place(p)),
        })
    }

    fn callee(&self, c: &Callee) -> String {
        match c {
            Callee::Fn {
                func,
                self_ty,
                targs,
            } => {
                let mut s = fn_name(self.db, func, self.from);
                if !targs.is_empty() {
                    let _ = write!(s, "<{}>", list(targs, |t| self.ty(*t)));
                }
                if let Some(t) = self_ty {
                    let _ = write!(s, " for {}", self.ty(*t));
                }
                s
            }
            Callee::Cap { cap, name } => format!("current {}.{name}", cap.name),
            Callee::Value(v) => format!("value {}", val(*v)),
            Callee::Place(p) => format!("value {}", self.place(p)),
        }
    }

    fn vals(&self, vs: &[ValueId]) -> String {
        list(vs, |v| val(*v))
    }

    fn op(&self, op: &Op, result: Option<ValueId>) -> String {
        match op {
            Op::Const(c) => format!("const {}", constant(c)),
            Op::Unary(o, v) => format!("{} {}", lower_name(o), val(*v)),
            Op::Binary(o, a, b) => format!("{} {}, {}", lower_name(o), val(*a), val(*b)),
            Op::Convert(v) => format!("convert {}", val(*v)),
            Op::Live(l) => format!("live {}", local_name(self.f, *l)),
            Op::Dead(l) => format!("dead {}", local_name(self.f, *l)),
            Op::Bind {
                local,
                mutable,
                place,
                ..
            } => format!(
                "bind {}{} = {}",
                word(*mutable),
                local_name(self.f, *local),
                self.place(place)
            ),
            Op::Load(m, p) => format!("load.{} {}", lower_name(m), self.place(p)),
            Op::Store(m, p, v) => {
                format!("store.{} {}, {}", lower_name(m), self.place(p), val(*v))
            }
            Op::DropPlace(p) => format!("drop {}", self.place(p)),
            Op::LetGo(p) => format!("letgo {}", self.place(p)),
            Op::DropValue(v) => format!("drop {}", val(*v)),
            Op::Tag(p) => format!("tag {}", self.place(p)),
            Op::Make(vs) => format!("make ({}){}", self.vals(vs), self.kept(result)),
            Op::Repeat(v) => format!("repeat {}", val(*v)),
            Op::Concat(vs) => format!("concat ({})", self.vals(vs)),
            Op::MakeVariant(n, vs) => {
                let ty = result.and_then(|r| self.f.values.get(r)).map(|v| v.ty);
                let kept = self.kept(result);
                format!("make {} ({}){kept}", self.variant(ty, *n), self.vals(vs))
            }
            Op::Widen(v) => format!("widen {}", val(*v)),
            Op::MakeDyn(v) => format!("dyn {}", val(*v)),
            Op::Comptime(n) => format!("comptime {n}"),
            Op::MakeClosure(n, args) => format!("closure {n} [{}]", self.args(args)),
            Op::Call(c, args) => format!("call {}({})", self.callee(c), self.args(args)),
            Op::BeginAccess { mutable, place } => {
                format!("access {}{}", word(*mutable), self.place(place))
            }
            Op::Project {
                mutable,
                callee,
                args,
            } => format!(
                "project {}{}({})",
                word(*mutable),
                self.callee(callee),
                self.args(args)
            ),
            Op::Provide { cap, place } => format!("provide {} = {}", cap.name, self.place(place)),
            Op::EndAccess(v) => format!("end_access {}", val(*v)),
            Op::BeginScope => "scope".into(),
            Op::CleansUp(begins) => format!("cleans_up {begins}"),
            Op::Spawn {
                scope,
                how,
                body,
                args,
            } => {
                let how = match how {
                    TaskKind::Plain => String::new(),
                    TaskKind::Joined => ".joined".into(),
                    TaskKind::Inside => ".inside".into(),
                    TaskKind::Each(None) => ".each".into(),
                    TaskKind::Each(Some(i)) => format!(".each({i})"),
                };
                format!("spawn{how} {} {body} [{}]", val(*scope), self.args(args))
            }
            Op::EndScope { scope, cancel } => {
                let how = if *cancel { ".cancel" } else { "" };
                format!("end_scope{how} {}", val(*scope))
            }
            Op::Violated(blame, v) => {
                let clause = match blame {
                    Blame::Caller => "requires",
                    Blame::Function => "ensures",
                    Blame::Type => "invariant",
                };
                format!("violated.{clause} {}", val(*v))
            }
            Op::Guarded(op) => format!("guarded {}", self.op(op, result)),
        }
    }

    fn target(&self, t: &Target) -> String {
        if t.args.is_empty() {
            blk(t.block)
        } else {
            format!("{}({})", blk(t.block), self.vals(&t.args))
        }
    }

    fn term(&self, t: &Term) -> String {
        match t {
            Term::Goto(t) => format!("goto {}", self.target(t)),
            Term::Branch(v, a, b) => {
                let (a, b) = (self.target(a), self.target(b));
                format!("branch {} ? {a} : {b}", val(*v))
            }
            Term::Switch {
                value,
                cases,
                default,
            } => {
                let cases = cases.iter();
                let mut arms: Vec<String> = cases
                    .map(|(n, t)| format!("{n} => {}", self.target(t)))
                    .collect();
                arms.push(format!("_ => {}", self.target(default)));
                format!("switch {} {{ {} }}", val(*value), arms.join(", "))
            }
            Term::SwitchVariant {
                value,
                cases,
                default,
            } => {
                let ty = self.f.values.get(*value).map(|v| v.ty);
                let cases = cases.iter();
                let mut arms: Vec<String> = cases
                    .map(|(n, b)| format!("{} => {}", self.variant(ty, *n), blk(*b)))
                    .collect();
                arms.extend(default.map(|b| format!("_ => {}", blk(b))));
                format!("switch variant {} {{ {} }}", val(*value), arms.join(", "))
            }
            Term::Return(v) => format!("return {}", val(*v)),
            Term::Yield {
                mutable,
                place,
                next,
            } => format!(
                "yield {}{} then {}",
                word(*mutable),
                self.place(place),
                blk(*next)
            ),
            Term::Resume => "resume".to_string(),
            Term::Unreachable => "unreachable".to_string(),
        }
    }
}

/// `BitAnd` as `bitand`.
fn lower_name(x: &impl std::fmt::Debug) -> String {
    format!("{x:?}").to_ascii_lowercase()
}

fn constant(c: &Const) -> String {
    match c {
        Const::Unit => "()".to_string(),
        Const::Bool(b) => b.to_string(),
        Const::Int(n) => n.to_string(),
        Const::BigInt(n) => n.to_string(),
        Const::Float(bits) => format!("{:?}", f64::from_bits(*bits)),
        Const::Char(c) => format!("{c:?}"),
        Const::Str(s) => format!("{s:?}"),
        Const::Bytes(b) => format!("b\"{}\"", b.escape_ascii()),
        Const::Duration(n) => format!("{n}ns"),
        Const::Of(_) => "value".to_string(),
        Const::AllChecks => "all_checks".to_string(),
        Const::ShowsValues => "shows_values".to_string(),
        Const::Place(_) => "place".to_string(),
    }
}
