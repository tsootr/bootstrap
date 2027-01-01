//! From written types to [`Ty`]: names are looked up in the scope of the
//! file (`https://github.com/tsootr/reference/blob/main/names-and-bindings.md`, scopes), aliases are
//! expanded, and the scalars of the standard library become [`TyKind::Scalar`].

use crate::builtins;
use crate::check::{exprs, op_token};
use crate::equal::Equal;
use crate::fnref::{FnRef, Measure};
use crate::ty::{ConstVal, Convention, ItemRef, Scalar, Ty, TyKind, TyPool, pool};
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::{Db, Query};
use resolve::{Binding, FileScope, FileScopeQuery, ItemKind, ModuleItems, ModuleRef, Modules, Pkg};
use std::rc::Rc;
use syntax::{Element, Node, SyntaxKind};

/// What a written type is used as.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Expect {
    /// A type. A trait stands for any value that implements it.
    Type,
    /// A trait in a bound: `T: Ord`, a supertrait.
    Bound,
    /// The error of a `fails` clause: a type, or a trait.
    Fails,
    /// The type of a struct pattern. Without its type arguments it is
    /// lowered to a type with none, for the caller to fill in.
    Pattern,
}

/// Whether `kind` is the node of a written type.
pub fn is_type_node(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::PATH_TYPE
            | SyntaxKind::SELF_TYPE
            | SyntaxKind::TUPLE_TYPE
            | SyntaxKind::ARRAY_TYPE
            | SyntaxKind::FN_TYPE
            | SyntaxKind::TRAIT_SUM_TYPE
    )
}

/// The first written type among the children of `node`.
pub fn type_child(node: Node) -> Option<Node> {
    node.child_nodes().find(|n| is_type_node(n.kind()))
}

/// The types and lengths written between `<` and `>`.
pub(crate) fn written_args(args: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    args.child_nodes()
        .filter(|n| n.kind() == SyntaxKind::LITERAL || is_type_node(n.kind()))
}

/// The only argument of a call, when it is a text without values.
pub fn only_text(args: Node) -> Option<String> {
    let mut all = args.child_nodes();
    let (arg, None) = (all.next()?, all.next()) else {
        return None;
    };
    let mut parts = arg.child_nodes();
    let text = parts
        .next()
        .filter(|n| n.kind() == SyntaxKind::STRING_EXPR)?;
    crate::tests::name_of(text)
}

/// What a name in a type refers to.
pub(crate) enum Found {
    Item(ItemRef, ItemKind),
    Module(Option<(Pkg, u32)>),
    Param,
    SelfTy,
    /// Something whose error was reported elsewhere, or that can't be checked
    /// yet (a package that isn't loaded): no further error.
    Silent,
}

/// The module of the standard library's prelude declarations.
pub fn prelude_module(db: &Db, name: &str) -> Option<u32> {
    db.get::<Modules>(&Pkg::Std)
        .find(resolve::prelude::home(name))
}

/// Query: the items that the names of the prelude stand for. The compiler
/// asks for some of them all the time.
#[derive(Debug)]
struct PreludeItems;
impl db::Query for PreludeItems {
    type Key = ();
    type Value = Rc<Vec<Option<(ItemRef, ItemKind)>>>;
    const NAME: &'static str = "prelude_items";
    const VIEWS: bool = false;

    fn execute(db: &Db, _: &()) -> Self::Value {
        let names = resolve::prelude::NAMES.iter();
        let find = |name: &&str| item_in(db, Pkg::Std, prelude_module(db, name)?, name);
        Rc::new(names.map(find).collect())
    }
}

/// The item that the name `name` of the prelude stands for.
pub fn prelude_item(db: &Db, name: &str) -> Option<(ItemRef, ItemKind)> {
    match resolve::prelude::NAMES.binary_search(&name) {
        Ok(n) => db.get::<PreludeItems>(&())[n].clone(),
        Err(_) => item_in(db, Pkg::Std, prelude_module(db, name)?, name),
    }
}

/// The module that a lowercase prelude name stands for, if it exists.
pub fn alias(db: &Db, name: &str) -> Option<u32> {
    let path = resolve::prelude::module(name)?;
    db.get::<Modules>(&Pkg::Std).find(path)
}

/// The item `name` of `std/testing`.
pub fn testing_item(db: &Db, name: &str) -> Option<ItemRef> {
    std_item(db, "testing", name)
}

/// The item `name` of the module `module` of the standard library.
pub fn std_item(db: &Db, module: &str, name: &str) -> Option<ItemRef> {
    let module = db.get::<Modules>(&Pkg::Std).find(module)?;
    Some(item_in(db, Pkg::Std, module, name)?.0)
}

/// The trait of `std/math` that says which types take number literals as they are written, if `ty`
/// can be one of them (R2104).
pub fn exact_literal(db: &Db, ty: &TyKind) -> Option<ItemRef> {
    match ty {
        TyKind::Adt(item, _) if item.pkg == Pkg::Std => {
            let literal = std_item(db, "math", "Literal")?;
            let known = matches!(&*item.name, "Decimal" | "BigInt");
            (known && item.module == literal.module).then_some(literal)
        }
        _ => None,
    }
}

/// The item `name` of a module, with its kind.
pub fn item_in(db: &Db, pkg: Pkg, module: u32, name: &str) -> Option<(ItemRef, ItemKind)> {
    let scope = db.get::<ModuleItems>(&(pkg, module));
    scope.find(name).map(|i| {
        (
            ItemRef {
                pkg,
                module,
                name: i.decl.name.clone(),
            },
            i.decl.kind,
        )
    })
}

/// Calls `f` with the file and the syntax node of an item.
pub fn with_item_node<R>(db: &Db, item: &ItemRef, f: impl FnOnce(FileId, Node) -> R) -> Option<R> {
    let scope = db.get::<ModuleItems>(&(item.pkg, item.module));
    let decl = scope.find(&item.name)?;
    let parsed = db.get::<resolve::ParseFile>(&decl.file);
    let lo = decl.decl.name_span.lo;
    let node = parsed.parse.root().child_nodes().find(|n| {
        let (a, b) = n.range();
        a <= lo && lo < b
    })?;
    Some(f(decl.file, node))
}

/// `ty` with `Self` replaced by `self_ty`.
pub fn subst_self(pool: &TyPool, ty: Ty, self_ty: Ty) -> Ty {
    let one = |t: Ty| subst_self(pool, t, self_ty);
    let list = |tys: &[Ty]| -> Rc<[Ty]> { tys.iter().map(|t| one(*t)).collect() };
    let kind = match pool.kind(ty) {
        TyKind::SelfTy => return self_ty,
        TyKind::Tuple(items) => TyKind::Tuple(list(&items)),
        TyKind::Array(t, len) => TyKind::Array(one(t), one(len)),
        TyKind::Is(t) => TyKind::Is(one(t)),
        TyKind::Given(n, t) => TyKind::Given(n, one(t)),
        TyKind::Adt(item, args) => TyKind::Adt(item, list(&args)),
        TyKind::Trait(item, args) => TyKind::Trait(item, list(&args)),
        TyKind::Dyn(traits) => TyKind::Dyn(list(&traits)),
        TyKind::Fn(params, ret, fails) => {
            let params = params.iter().map(|(c, t)| (*c, one(*t))).collect();
            TyKind::Fn(params, one(ret), one(fails))
        }
        TyKind::Assoc(base, name) => TyKind::Assoc(one(base), name),
        TyKind::ErrorSet(tys) => return pool.error_set(list(&tys).iter().copied()),
        _ => return ty,
    };
    pool.intern(kind)
}

/// The standard capability `name`, declared in the prelude, or a stand-in
/// for one whose module isn't written yet (`Gpu`).
pub fn std_capability(db: &Db, name: &str) -> ItemRef {
    match prelude_item(db, name) {
        Some((item, _)) => item,
        None => ItemRef {
            pkg: Pkg::Std,
            module: u32::MAX,
            name: name.into(),
        },
    }
}

/// Every standard capability: those that `Std` stands for.
pub fn std_capabilities(db: &Db) -> Vec<ItemRef> {
    let names = crate::builtins::STD_CAPABILITIES.iter();
    names.map(|n| std_capability(db, n)).collect()
}

/// The standard capability that the system implementation `item` is of:
/// `Fs` for `SystemFs`.
pub fn system_capability(db: &Db, item: &ItemRef) -> Option<ItemRef> {
    if item.pkg != Pkg::Std {
        return None;
    }
    let name = item.name.strip_prefix("System")?;
    let known = crate::builtins::STD_CAPABILITIES.contains(&name);
    known.then(|| std_capability(db, name))
}

/// The names of the type parameters of an item, and whether each has a
/// default.
pub fn generic_names(node: Node) -> Vec<(Rc<str>, bool)> {
    let Some(params) = node
        .child_nodes()
        .find(|n| n.kind() == SyntaxKind::GENERIC_PARAMS)
    else {
        return Vec::new();
    };
    params
        .child_nodes()
        .filter(|n| n.kind() == SyntaxKind::GENERIC_PARAM)
        .filter_map(|p| {
            let name = p.children().find_map(|c| match c {
                Element::Token(t) if t.kind() == SyntaxKind::IDENT => Some(t.text()),
                _ => None,
            })?;
            let default = p
                .children()
                .any(|c| matches!(c, Element::Token(t) if t.kind() == SyntaxKind::EQ));
            Some((Rc::from(name), default))
        })
        .collect()
}

/// Query: the type parameters of an item, from its declaration.
#[derive(Debug)]
pub struct ItemGenerics;
impl Query for ItemGenerics {
    type Key = ItemRef;
    type Value = Rc<Vec<(Rc<str>, bool)>>;
    const NAME: &'static str = "item_generics";

    fn execute(db: &Db, item: &ItemRef) -> Self::Value {
        Rc::new(with_item_node(db, item, |_, node| generic_names(node)).unwrap_or_default())
    }
}

/// Query: which of the type parameters of an item are lengths.
#[derive(Debug)]
pub(crate) struct ItemLengths;
impl Query for ItemLengths {
    type Key = ItemRef;
    type Value = Rc<Vec<bool>>;
    const NAME: &'static str = "item_lengths";

    fn execute(db: &Db, item: &ItemRef) -> Self::Value {
        let lengths = with_item_node(db, item, |_, node| {
            let lists = node.child_nodes();
            let lists = lists.filter(|n| n.kind() == SyntaxKind::GENERIC_PARAMS);
            let params = lists.flat_map(|l| l.child_nodes());
            let params = params.filter(|n| n.kind() == SyntaxKind::GENERIC_PARAM);
            params.map(is_comptime).collect()
        });
        Rc::new(lengths.unwrap_or_default())
    }
}

/// Whether a parameter is declared with `comptime`.
pub(crate) fn is_comptime(param: Node) -> bool {
    param
        .children()
        .any(|c| matches!(c, Element::Token(t) if t.kind() == SyntaxKind::COMPTIME_KW))
}

/// Replaces the type parameters named in `map` inside `ty`.
pub fn subst(pool: &TyPool, ty: Ty, map: &[(Rc<str>, Ty)]) -> Ty {
    if map.is_empty() {
        return ty;
    }
    let list = |tys: &[Ty]| -> Rc<[Ty]> { tys.iter().map(|t| subst(pool, *t, map)).collect() };
    let kind = match pool.kind(ty) {
        TyKind::Param(name) => {
            return map.iter().find(|(n, _)| *n == name).map_or(ty, |(_, t)| *t);
        }
        TyKind::Tuple(items) => TyKind::Tuple(list(&items)),
        TyKind::Array(t, len) => TyKind::Array(subst(pool, t, map), subst(pool, len, map)),
        TyKind::Is(t) => TyKind::Is(subst(pool, t, map)),
        TyKind::Given(n, t) => TyKind::Given(n, subst(pool, t, map)),
        TyKind::Adt(item, args) => TyKind::Adt(item, list(&args)),
        TyKind::Trait(item, args) => TyKind::Trait(item, list(&args)),
        TyKind::Dyn(traits) => TyKind::Dyn(list(&traits)),
        TyKind::Fn(params, ret, fails) => TyKind::Fn(
            params
                .iter()
                .map(|(c, t)| (*c, subst(pool, *t, map)))
                .collect(),
            subst(pool, ret, map),
            subst(pool, fails, map),
        ),
        TyKind::ErrorSet(tys) => return pool.error_set(list(&tys).iter().copied()),
        TyKind::Assoc(base, name) => TyKind::Assoc(subst(pool, base, map), name),
        TyKind::Error
        | TyKind::Never
        | TyKind::Scalar(_)
        | TyKind::Value(_)
        | TyKind::Later(_)
        | TyKind::SelfTy
        | TyKind::Infer(_) => return ty,
    };
    pool.intern(kind)
}

/// Lowers the written types of one file.
pub struct Lower<'a> {
    pub db: &'a Db,
    pub pool: Rc<TyPool>,
    pub file: FileId,
    pub scope: Rc<FileScope>,
    /// The type parameters in scope, innermost last.
    pub generics: Vec<Rc<str>>,
    /// What `Self` means here: the type of an `impl`, or `Self` in a trait.
    pub self_ty: Option<Ty>,
    /// The associated types that the bounds in scope fix.
    pub equal: Equal,
    /// Whether the type about to be lowered may say what an associated type
    /// is: only the bound of a type parameter or of a `where` clause.
    assoc_args: bool,
    pub diagnostics: Vec<Diagnostic>,
    /// The aliases being expanded, outermost first.
    visiting: Vec<ItemRef>,
    /// Set when an alias expansion came back to `visiting[0]`.
    pub alias_cycle: bool,
    /// The last alias that was expanded, with its place and its arguments: the
    /// type itself doesn't show it.
    pub(crate) expanded: Option<(Span, ItemRef, Vec<Ty>)>,
    /// Lowering inside a body, where the value of a constant can be asked
    /// for. A declaration keeps its name: the value may need the declaration.
    in_body: bool,
    /// Lowering the target of another alias: its errors belong to it.
    quiet: bool,
    /// The types that a derive inserted into the file it generated: start,
    /// end and number.
    inserted: Vec<(u32, u32, u32)>,
}

impl std::fmt::Debug for Lower<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lower").field("file", &self.file).finish()
    }
}

impl<'a> Lower<'a> {
    /// The capabilities of a `with` clause; `Std` stands for every
    /// standard capability.
    pub fn capabilities(&mut self, clause: Node) -> Vec<ItemRef> {
        let mut out = Vec::new();
        let mut written = Vec::new();
        for t in clause.child_nodes().filter(|n| is_type_node(n.kind())) {
            let ty = self.lower(t, Expect::Bound);
            let TyKind::Trait(item, _) = self.pool.kind(ty) else {
                continue;
            };
            if written.contains(&item) {
                let msg = format!("`{}` stands twice after this `with`", item.name);
                let d = Diagnostic::error(codes::E0203, self.span(t), msg);
                self.error(d.help("remove one of them"));
            }
            written.push(item.clone());
            if item.pkg == Pkg::Std && &*item.name == "Std" {
                for name in crate::builtins::STD_CAPABILITIES {
                    let cap = std_capability(self.db, name);
                    if !out.contains(&cap) {
                        out.push(cap);
                    }
                }
            } else if self.is_capability(&item, t) && !out.contains(&item) {
                out.push(item);
            }
        }
        out
    }

    /// Whether `item`, which `node` names, is a capability (`E0124`).
    pub(crate) fn is_capability(&mut self, item: &ItemRef, node: Node) -> bool {
        let is = crate::traits::is_capability(self.db, item);
        if !is {
            let name = &item.name;
            let msg = format!("`{name}` is a trait, not a capability");
            let help = format!("a capability is declared with `capability trait {name}`");
            let (lo, hi) = node.range();
            let span = Span::new(self.file, lo, hi);
            self.error(Diagnostic::error(codes::E0124, span, msg).help(help));
        }
        is
    }

    /// A lowering context for `file`.
    pub fn new(db: &'a Db, file: FileId) -> Self {
        Lower {
            db,
            pool: pool(db),
            file,
            scope: db.get::<FileScopeQuery>(&file),
            generics: Vec::new(),
            self_ty: None,
            equal: Equal::default(),
            assoc_args: false,
            diagnostics: Vec::new(),
            visiting: Vec::new(),
            alias_cycle: false,
            expanded: None,
            in_body: false,
            quiet: false,
            inserted: resolve::generated::part(db, file).map_or(Vec::new(), |p| p.types),
        }
    }

    /// A context for the types written in a body.
    pub fn in_body(db: &'a Db, file: FileId) -> Self {
        Lower {
            in_body: true,
            ..Lower::new(db, file)
        }
    }

    /// Lowering the target of the alias `item`, to find cycles back to it.
    pub fn for_alias(db: &'a Db, file: FileId, item: ItemRef) -> Self {
        let mut l = Lower::new(db, file);
        l.visiting.push(item);
        l
    }

    pub(crate) fn span(&self, node: Node) -> Span {
        let (lo, hi) = node.range();
        Span::new(self.file, lo, hi)
    }

    fn error(&mut self, d: Diagnostic) -> Ty {
        if !self.quiet {
            self.diagnostics.push(d);
        }
        Ty::ERROR
    }

    fn intern(&self, kind: TyKind) -> Ty {
        self.pool.intern(kind)
    }

    /// The type that a derive inserted at `node`, whatever its name means
    /// here.
    pub(crate) fn inserted(&self, node: Node) -> Option<Ty> {
        if self.inserted.is_empty() {
            return None;
        }
        let (lo, hi) = node.range();
        let mut all = self.inserted.iter();
        let found = all.find(|t| (t.0, t.1) == (lo, hi))?;
        Some(Ty::from_number(found.2))
    }

    /// The type written at `node`.
    pub fn lower(&mut self, node: Node, expect: Expect) -> Ty {
        if let Some(ty) = self.inserted(node) {
            return ty;
        }
        match node.kind() {
            SyntaxKind::TUPLE_TYPE
            | SyntaxKind::ARRAY_TYPE
            | SyntaxKind::FN_TYPE
            | SyntaxKind::SELF_TYPE
                if expect == Expect::Bound =>
            {
                let msg = format!("expected a trait, found the type `{}`", node.text().trim());
                self.error(Diagnostic::error(codes::E0124, self.span(node), msg))
            }
            SyntaxKind::PATH_TYPE => self.path_type(node, expect),
            SyntaxKind::SELF_TYPE => self.self_type(node),
            SyntaxKind::TUPLE_TYPE => {
                let items: Rc<[Ty]> = node
                    .child_nodes()
                    .filter(|n| is_type_node(n.kind()))
                    .map(|n| self.lower(n, Expect::Type))
                    .collect();
                self.intern(TyKind::Tuple(items))
            }
            SyntaxKind::ARRAY_TYPE => self.array_type(node),
            SyntaxKind::FN_TYPE => {
                let mut params = Vec::new();
                let mut ret = Ty::UNIT;
                let mut fails = Ty::NEVER;
                let mut after_arrow = false;
                // The word before the next parameter.
                let mut conv = Convention::Read;
                for c in node.children() {
                    match c {
                        Element::Token(t)
                            if matches!(t.kind(), SyntaxKind::MUT_KW | SyntaxKind::OWN_KW) =>
                        {
                            conv = Convention::from_word(Some(t.text()));
                        }
                        Element::Token(t) if t.kind() == SyntaxKind::ARROW => after_arrow = true,
                        Element::Node(n) if n.kind() == SyntaxKind::FAILS_CLAUSE => {
                            fails = self.error_set(n);
                        }
                        Element::Node(n) if n.kind() == SyntaxKind::WITH_CLAUSE => {
                            let at = type_child(n).unwrap_or(n);
                            let msg = "a function type has no `with`";
                            let d = Diagnostic::error(codes::E1002, self.span(at), msg);
                            self.error(d.help("a closure keeps what it needs"));
                        }
                        Element::Node(n) if is_type_node(n.kind()) => {
                            let t = self.lower(n, Expect::Type);
                            if after_arrow {
                                ret = t;
                            } else {
                                params.push((conv, t));
                                conv = Convention::Read;
                            }
                        }
                        _ => {}
                    }
                }
                self.intern(TyKind::Fn(params.into(), ret, fails))
            }
            SyntaxKind::TRAIT_SUM_TYPE if expect == Expect::Bound => {
                let msg = format!("expected one trait, found `{}`", node.text().trim());
                self.error(Diagnostic::error(codes::E0124, self.span(node), msg))
            }
            SyntaxKind::TRAIT_SUM_TYPE => {
                let list = node.child_nodes().find(|n| n.kind() == SyntaxKind::BOUNDS);
                let nodes = list.into_iter().flat_map(|b| b.child_nodes());
                let mut parts = Vec::new();
                for n in nodes.filter(|n| is_type_node(n.kind())) {
                    let (bound, given) = self.bound_with(n);
                    // Not a trait: that has an error.
                    if bound == Ty::ERROR {
                        return bound;
                    }
                    self.add_part(&mut parts, bound, given);
                }
                self.intern(TyKind::Dyn(parts.into()))
            }
            _ => Ty::ERROR,
        }
    }

    /// The error set of a `fails` clause: the union of its types.
    pub fn error_set(&mut self, clause: Node) -> Ty {
        let nodes = clause.child_nodes().filter(|n| is_type_node(n.kind()));
        let mut tys: Vec<Ty> = Vec::new();
        for n in nodes {
            let t = self.lower(n, Expect::Fails);
            if t != Ty::ERROR && tys.contains(&t) {
                let msg = format!("`{}` is written twice in this `fails`", n.text().trim());
                self.error(Diagnostic::error(codes::E0702, self.span(n), msg));
            }
            tys.push(t);
        }
        self.pool.error_set(tys)
    }

    /// The traits of the `BOUNDS` child of `node`.
    pub fn bounds(&mut self, node: Node) -> Vec<Ty> {
        node.child_nodes()
            .filter(|n| n.kind() == SyntaxKind::BOUNDS)
            .flat_map(|b| b.child_nodes())
            .filter(|n| is_type_node(n.kind()))
            .collect::<Vec<_>>()
            .into_iter()
            .map(|n| self.lower(n, Expect::Bound))
            .collect()
    }

    /// Like [`Lower::bounds`], for the bounds of `subject`. What they say
    /// about its associated types is added to `equal`, and to `wheres` for
    /// the callers.
    pub fn bounds_on(
        &mut self,
        node: Node,
        subject: Ty,
        wheres: &mut Vec<(Ty, Vec<Ty>)>,
    ) -> Vec<Ty> {
        let list = node.child_nodes().find(|n| n.kind() == SyntaxKind::BOUNDS);
        let nodes = list.into_iter().flat_map(|b| b.child_nodes());
        let mut out = Vec::new();
        for n in nodes.filter(|n| is_type_node(n.kind())) {
            let (bound, given) = self.bound_with(n);
            out.push(bound);
            for (name, ty) in given {
                let assoc = self.intern(TyKind::Assoc(subject, name));
                self.equal.add(&self.pool, assoc, ty);
                wheres.push((assoc, vec![self.intern(TyKind::Is(ty))]));
            }
        }
        out
    }

    /// The bound `n`, and what it says about associated types of its trait
    /// (`E0124` for one that the trait doesn't declare).
    fn bound_with(&mut self, n: Node) -> (Ty, Vec<(Rc<str>, Ty)>) {
        self.assoc_args = true;
        let bound = self.lower(n, Expect::Bound);
        self.assoc_args = false;
        let TyKind::Trait(item, _) = self.pool.kind(bound) else {
            return (bound, Vec::new());
        };
        let args = n.child_nodes().find(|n| n.kind() == SyntaxKind::TYPE_ARGS);
        (bound, self.given(&item, args))
    }

    /// Adds a trait to the parts of a [`TyKind::Dyn`], with what is said
    /// about its associated types.
    fn add_part(&self, parts: &mut Vec<Ty>, bound: Ty, mut given: Vec<(Rc<str>, Ty)>) {
        parts.push(bound);
        given.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, ty) in given {
            parts.push(self.intern(TyKind::Given(name, ty)));
        }
    }

    /// What the type arguments `args` say about associated types of the
    /// trait `item`.
    fn given(&mut self, item: &ItemRef, args: Option<Node>) -> Vec<(Rc<str>, Ty)> {
        let mut given = Vec::new();
        for a in args.map(assoc_args).unwrap_or_default() {
            let (Some(name), Some(ty)) = (first_name(a), type_child(a)) else {
                continue;
            };
            let ty = self.lower(ty, Expect::Type);
            if declares_assoc(self.db, item, name.text()) {
                given.push((name.text().into(), ty));
                continue;
            }
            self.error(Diagnostic::error(
                codes::E0124,
                span_of(self.file, name.range()),
                format!(
                    "the trait `{}` declares no associated type `{}`",
                    item.name,
                    name.text()
                ),
            ));
        }
        given
    }

    pub(crate) fn self_type(&mut self, node: Node) -> Ty {
        match self.self_ty {
            Some(t) => t,
            None => self.error(Diagnostic::error(
                codes::E0124,
                self.span(node),
                "`Self` is only allowed in an `impl` block or a trait",
            )),
        }
    }

    fn array_type(&mut self, node: Node) -> Ty {
        let elem = type_child(node).map_or(Ty::ERROR, |n| self.lower(n, Expect::Type));
        let mut after_semi = false;
        let mut count = None;
        for c in node.children() {
            match c {
                Element::Token(t) if t.kind() == SyntaxKind::SEMI => after_semi = true,
                Element::Node(n) if after_semi => count = Some(n),
                _ => {}
            }
        }
        // Without a length, there is a syntax error.
        let Some(count) = count else { return Ty::ERROR };
        let text = count.text();
        let name = text.trim();
        if let Some(error) = self.missing_const(count) {
            return error;
        }
        // The errors in the type of `sys.size_of<T>()`.
        if let Some((_, _, of)) = self.measured(count) {
            self.lower(of, Expect::Type);
        }
        // A parameter that stands for a type is no length.
        let is_length = |t: &Ty| match self.pool.kind(*t) {
            TyKind::Param(name) => self.is_length_param(&name, count),
            _ => true,
        };
        match self.length(count).filter(is_length) {
            Some(len) => self.intern(TyKind::Array(elem, len)),
            None if count.kind() == SyntaxKind::NAME_REF && self.find(name).is_none() => {
                let msg = format!("no value `{name}` in scope");
                self.error(Diagnostic::error(codes::E0124, self.span(count), msg))
            }
            None => self.error(
                Diagnostic::error(
                    codes::E0410,
                    self.span(count),
                    format!("`{}` can't be the length of an array", count.text().trim()),
                )
                .help("a length is an integer, a module-level `val`, or a length or `comptime` parameter"),
            ),
        }
    }

    /// The length written at `node`: an integer, or the name of a constant
    /// or a parameter.
    fn length(&self, node: Node) -> Option<Ty> {
        if node.kind() == SyntaxKind::LITERAL {
            let n = u64::try_from(syntax::literal::int(node.text().trim())?).ok()?;
            return Some(self.intern(TyKind::Value(ConstVal::Int(i128::from(n)))));
        }
        if let Some((what, of, _)) = self.measured(node) {
            if self.pool.has_param(of) {
                return None;
            }
            let body = FnRef::Layout { what, of };
            return Some(match self.in_body {
                true => crate::later::value(self.db, &body),
                false => self.intern(TyKind::Later(body)),
            });
        }
        self.named_const(node).map(|t| self.no_negative(t))
    }

    /// What `sys.size_of<T>()`, `sys.align_of<T>()` or
    /// `sys.offset_of<T>("field")` asks for, and the type. The errors in the
    /// type are left to others.
    pub(crate) fn measured<'t>(&self, node: Node<'t>) -> Option<(Measure, Ty, Node<'t>)> {
        if node.kind() != SyntaxKind::CALL_EXPR {
            return None;
        }
        let mut parts = node.child_nodes();
        let callee = parts
            .next()
            .filter(|n| n.kind() == SyntaxKind::GENERIC_EXPR)?;
        let args = parts.find(|n| n.kind() == SyntaxKind::ARG_LIST)?;
        let mut inner = callee.child_nodes();
        let what = match self.named(inner.next()?)? {
            Found::Item(item, ItemKind::Fn)
                if crate::system::is_sys(self.db, item.pkg, item.module) =>
            {
                Measure::named(&item.name)?
            }
            _ => return None,
        };
        let list = inner.find(|n| n.kind() == SyntaxKind::TYPE_ARGS)?;
        let mut types = written_args(list);
        let (ty, None) = (types.next()?, types.next()) else {
            return None;
        };
        let what = match what {
            Measure::Offset(_) => Measure::Offset(only_text(args)?.into()),
            what => what,
        };
        let mut quiet = Lower {
            db: self.db,
            pool: self.pool.clone(),
            file: self.file,
            scope: self.scope.clone(),
            generics: self.generics.clone(),
            self_ty: self.self_ty,
            equal: self.equal.clone(),
            assoc_args: false,
            diagnostics: Vec::new(),
            visiting: self.visiting.clone(),
            alias_cycle: false,
            expanded: None,
            in_body: self.in_body,
            quiet: true,
            inserted: self.inserted.clone(),
        };
        Some((what, quiet.lower(ty, Expect::Type), ty))
    }

    /// The error for a name of the prelude whose module doesn't exist yet,
    /// where a constant could be written.
    fn missing_const(&mut self, node: Node) -> Option<Ty> {
        let first = node.text().trim().split('.').next()?;
        let is_missing = matches!(self.named(node), Some(Found::Silent));
        is_missing.then(|| self.missing_module(first, self.span(node)))
    }

    /// `LengthChecks` reports a negative length: it fits any other one.
    fn no_negative(&self, length: Ty) -> Ty {
        match self.pool.kind(length) {
            TyKind::Value(ConstVal::Int(n)) if n < 0 => Ty::ERROR,
            _ => length,
        }
    }

    /// The constant or parameter that a name or a path such as
    /// `limits.SIZE` stands for.
    pub(crate) fn named_const(&self, node: Node) -> Option<Ty> {
        match self.named(node)? {
            Found::Param => Some(self.intern(TyKind::Param(node.text().trim().into()))),
            Found::Item(item, ItemKind::Const) => Some(match simple_const(self.db, &item, 0) {
                Some(n) => self.intern(TyKind::Value(ConstVal::Int(n))),
                None if self.in_body => crate::later::value(self.db, &FnRef::Const(item)),
                None => self.intern(TyKind::Later(FnRef::Const(item))),
            }),
            // The import has the error.
            Found::Silent | Found::Module(None) => Some(Ty::ERROR),
            _ => None,
        }
    }

    /// The value of the constant expression `node` as a type argument, for a
    /// parameter of type `ty`. `None` when it can't be one.
    pub(crate) fn const_value(&mut self, node: Node, ty: Ty) -> Option<Ty> {
        let value = |l: &Self, v: ConstVal| Some(l.intern(TyKind::Value(v)));
        let parts = exprs(node);
        match node.kind() {
            SyntaxKind::PAREN_EXPR => self.const_value(*parts.first()?, ty),
            SyntaxKind::LITERAL => {
                let text = node.text().trim().replace('_', "");
                match text.as_str() {
                    "true" => value(self, ConstVal::Bool(true)),
                    "false" => value(self, ConstVal::Bool(false)),
                    n => match syntax::literal::int(n) {
                        Some(n) => value(self, ConstVal::Int(i128::try_from(n).ok()?)),
                        None => None,
                    },
                }
            }
            SyntaxKind::CALL_EXPR => {
                let (what, of, _) = self.measured(node)?;
                Some(match crate::layout::as_value(self.db, &what, of) {
                    Ok(v) => v,
                    Err(why) => {
                        // Checking the call itself reports a wrong field.
                        let (lo, hi) = node.range();
                        let at = Span::new(self.file, lo, hi);
                        if let Some(d) = crate::layout::no_constant(self.db, of, why, at) {
                            self.diagnostics.push(d);
                        }
                        Ty::ERROR
                    }
                })
            }
            SyntaxKind::COMPTIME_EXPR => {
                // `comptime 4` is as good as `4`.
                // The code of an inner `comptime` belongs to this one.
                if let Some(t) = self.const_value(*parts.first()?, ty)
                    && !matches!(self.pool.kind(t), TyKind::Later(FnRef::At { .. }))
                {
                    return Some(t);
                }
                let (file, node) = (self.file, node.id());
                Some(self.intern(TyKind::Later(FnRef::At { file, node })))
            }
            SyntaxKind::PREFIX_EXPR => {
                let of = self.const_value(*parts.first()?, ty)?;
                match (self.pool.kind(of), op_token(node)?.kind()) {
                    (TyKind::Value(ConstVal::Int(n)), SyntaxKind::MINUS) => {
                        value(self, ConstVal::Int(-n))
                    }
                    (TyKind::Value(ConstVal::Bool(b)), SyntaxKind::BANG) => {
                        value(self, ConstVal::Bool(!b))
                    }
                    _ => None,
                }
            }
            SyntaxKind::LIST_EXPR => {
                let TyKind::Array(item, _) = self.pool.kind(ty) else {
                    return None;
                };
                let mut items = Vec::new();
                for p in parts {
                    match self.const_value(p, item).map(|t| self.pool.kind(t)) {
                        Some(TyKind::Value(v)) => items.push(v),
                        _ => return None,
                    }
                }
                value(self, ConstVal::Array(items.into()))
            }
            SyntaxKind::VARIANT_EXPR | SyntaxKind::FIELD_EXPR | SyntaxKind::NAME_REF => {
                let text = node.text().trim().to_string();
                let name = text.rsplit('.').next()?;
                if let Some((i, _)) = crate::check::variant_index(self.db, ty, name)
                    && (node.kind() == SyntaxKind::VARIANT_EXPR || self.named_const(node).is_none())
                {
                    return value(self, ConstVal::Variant(name.into(), i as u32));
                }
                self.named_const(node)
            }
            _ => None,
        }
    }

    /// The constant that a name or a path stands for.
    pub(crate) fn const_item(&self, node: Node) -> Option<ItemRef> {
        match self.named(node)? {
            Found::Item(item, ItemKind::Const) => Some(item),
            _ => None,
        }
    }

    /// What a name or a path such as `limits.SIZE` stands for.
    pub(crate) fn named(&self, node: Node) -> Option<Found> {
        let text = node.text().trim();
        match node.kind() {
            SyntaxKind::NAME_REF => self.find(text),
            SyntaxKind::PATH_TYPE if !text.contains('.') => self.find(text),
            SyntaxKind::FIELD_EXPR | SyntaxKind::PATH_TYPE => {
                let (module, name) = text.rsplit_once('.')?;
                let (pkg, module) = match self.find(module)? {
                    Found::Module(Some(m)) => m,
                    Found::Module(None) | Found::Silent => return Some(Found::Silent),
                    _ => return None,
                };
                let (item, kind) = item_in(self.db, pkg, module, name)?;
                Some(Found::Item(item, kind))
            }
            _ => None,
        }
    }

    pub(crate) fn find(&self, name: &str) -> Option<Found> {
        if self.generics.iter().any(|g| **g == *name) {
            return Some(Found::Param);
        }
        if name == "Self" {
            return Some(Found::SelfTy);
        }
        let owner_pkg = self.scope.owner.map(|o| o.pkg);
        Some(match self.scope.lookup(name)? {
            Binding::Item { module, name } => match owner_pkg {
                Some(pkg) => item_in(self.db, pkg, module, &name)
                    .map_or(Found::Silent, |(i, k)| Found::Item(i, k)),
                None => Found::Silent,
            },
            Binding::Module(ModuleRef::Module { pkg, module }) => {
                Found::Module(Some((pkg, module)))
            }
            Binding::Module(_) => Found::Module(None),
            Binding::Imported {
                module: ModuleRef::Module { pkg, module },
                name,
            } => item_in(self.db, pkg, module, &name)
                .map_or(Found::Silent, |(i, k)| Found::Item(i, k)),
            Binding::Imported { .. } | Binding::Unresolved => Found::Silent,
            Binding::Prelude if let Some(m) = alias(self.db, name) => {
                Found::Module(Some((Pkg::Std, m)))
            }
            Binding::Prelude => {
                prelude_item(self.db, name).map_or(Found::Silent, |(i, k)| Found::Item(i, k))
            }
        })
    }

    /// The type names in scope that look like `name`, for a suggestion.
    fn suggestion(&self, name: &str) -> Option<String> {
        let names = self
            .scope
            .names
            .iter()
            .map(|b| &*b.name)
            .chain(self.generics.iter().map(|g| &**g))
            .chain(resolve::prelude::NAMES.iter().copied())
            .filter(|n| n.starts_with(|c: char| c.is_ascii_uppercase()));
        resolve::manifest::closest(name, names).map(str::to_string)
    }

    fn path_type(&mut self, node: Node, expect: Expect) -> Ty {
        let Some(path) = node.child_nodes().find(|n| n.kind() == SyntaxKind::PATH) else {
            return Ty::ERROR;
        };
        let segments: Vec<syntax::Token> = path
            .tokens()
            .filter(|t| matches!(t.kind(), SyntaxKind::IDENT | SyntaxKind::SELF_TYPE_KW))
            .collect();
        let args_node = node
            .child_nodes()
            .find(|n| n.kind() == SyntaxKind::TYPE_ARGS);
        let span = self.span(path);
        let Some(first) = segments.first() else {
            return Ty::ERROR;
        };
        let what = if expect == Expect::Bound {
            "trait"
        } else {
            "type"
        };
        let found = match self.find(first.text()) {
            Some(f) => f,
            None => {
                let mut d = Diagnostic::error(
                    codes::E0124,
                    span_of(self.file, first.range()),
                    format!("no {what} `{}` in scope", first.text()),
                );
                if let Some(s) = self.suggestion(first.text()) {
                    d = d.help(format!("did you mean `{s}`?"));
                }
                return self.error(d);
            }
        };
        if segments.len() > 2 && !matches!(found, Found::Param | Found::SelfTy) {
            return Ty::ERROR;
        }
        if let Some(second) = segments.get(1) {
            let base = match found {
                Found::Module(Some((pkg, module))) => {
                    return match item_in(self.db, pkg, module, second.text()) {
                        Some((item, kind)) => {
                            let from = self.scope.owner.map(|o| (o.pkg, o.module));
                            let at = span_of(self.file, second.range());
                            if let Some(d) = crate::check::hidden_item(self.db, &item, from, at) {
                                self.error(d);
                            }
                            self.item_type(item, kind, args_node, span, expect)
                        }
                        None => {
                            let shown = resolve::imports::module_name(
                                self.db,
                                pkg,
                                module,
                                self.scope.owner.map_or(pkg, |o| o.pkg),
                            );
                            self.error(Diagnostic::error(
                                codes::E0124,
                                span_of(self.file, second.range()),
                                format!("no {what} `{}` in module `{shown}`", second.text()),
                            ))
                        }
                    };
                }
                Found::Module(None) | Found::Silent => {
                    return self.missing_module(first.text(), span);
                }
                Found::Param => self.intern(TyKind::Param(first.text().into())),
                Found::SelfTy => self.self_type(path),
                Found::Item(item, ItemKind::Trait) => {
                    let (tr, name) = (&item.name, second.text());
                    let msg = format!("`{tr}` is a trait, so it doesn't say what `{name}` is");
                    let help = format!("write `T.{name}`, where `T: {tr}` is a type parameter");
                    return self.error(Diagnostic::error(codes::E0124, span, msg).help(help));
                }
                Found::Item(item, kind) => self.item_type(item, kind, None, span, Expect::Type),
            };
            if expect == Expect::Bound {
                if base == Ty::ERROR {
                    return base;
                }
                let names: Vec<&str> = segments.iter().map(|t| t.text()).collect();
                let msg = format!("`{}` is an associated type, not a trait", names.join("."));
                return self.error(Diagnostic::error(codes::E0124, span, msg));
            }
            // `C.Iter.Item` is the `Item` of `C.Iter`.
            let ty = segments[1..].iter().fold(base, |base, name| {
                self.intern(TyKind::Assoc(base, name.text().into()))
            });
            return self.equal.put(&self.pool, ty);
        }
        match found {
            Found::Item(item, kind) => self.item_type(item, kind, args_node, span, expect),
            Found::Param => {
                if expect == Expect::Bound {
                    return self.error(Diagnostic::error(
                        codes::E0124,
                        span,
                        format!("`{}` is a type parameter, not a trait", first.text()),
                    ));
                }
                self.intern(TyKind::Param(first.text().into()))
            }
            Found::SelfTy => self.self_type(path),
            Found::Module(_) => self.error(Diagnostic::error(
                codes::E0124,
                span,
                format!("`{}` is a module, not a {what}", first.text()),
            )),
            Found::Silent => self.missing_module(first.text(), span),
        }
    }

    /// The item that the path `node` of a pattern names, as in `Shape`,
    /// `geo.Shape` and `geo.Shape.Circle`, and whether nothing follows it.
    pub(crate) fn item_of_path(&mut self, node: Node) -> Option<(ItemRef, bool)> {
        let path = node.child_nodes().find(|n| n.kind() == SyntaxKind::PATH)?;
        let mut names = path.tokens().filter(|t| t.kind() == SyntaxKind::IDENT);
        let (item, kind) = match self.find(names.next()?.text())? {
            Found::Item(item, kind) => (item, kind),
            Found::Module(Some((pkg, module))) => {
                item_in(self.db, pkg, module, names.next()?.text())?
            }
            _ => return None,
        };
        let is_whole = names.next().is_none();
        Some((self.behind_alias(item, kind, node), is_whole))
    }

    /// The struct or variant that an alias stands for, and every other item itself.
    pub(crate) fn behind_alias(&mut self, item: ItemRef, kind: ItemKind, node: Node) -> ItemRef {
        if kind != ItemKind::TypeAlias {
            return item;
        }
        // Its mistakes are reported where the pattern is checked.
        let errors = self.diagnostics.len();
        let span = span_of(self.file, node.range());
        let ty = self.item_type(item.clone(), kind, None, span, Expect::Pattern);
        self.diagnostics.truncate(errors);
        match self.pool.kind(ty) {
            TyKind::Adt(of, _) => of,
            _ => item,
        }
    }

    /// The type whose case the path `node` of a pattern names: `Shape` in
    /// `Shape.Circle` and in `geo.Shape.Circle`. `None` if it can't be told.
    pub(crate) fn type_of_variant(&mut self, node: Node) -> Option<Ty> {
        let path = node.child_nodes().find(|n| n.kind() == SyntaxKind::PATH)?;
        let names: Vec<syntax::Token> = path
            .tokens()
            .filter(|t| matches!(t.kind(), SyntaxKind::IDENT | SyntaxKind::SELF_TYPE_KW))
            .collect();
        let (first, second) = (names.first()?, names.get(1)?);
        let span = span_of(self.file, first.range());
        Some(match self.find(first.text()) {
            None => {
                let msg = format!("no type `{}` in scope", first.text());
                self.error(Diagnostic::error(codes::E0124, span, msg))
            }
            Some(Found::Item(item, kind)) => {
                self.item_type(item, kind, None, span, Expect::Pattern)
            }
            Some(Found::SelfTy) => self.self_type(path),
            Some(Found::Module(Some((pkg, module)))) if names.len() > 2 => {
                let (item, kind) = item_in(self.db, pkg, module, second.text())?;
                self.item_type(item, kind, None, span, Expect::Pattern)
            }
            Some(_) => return None,
        })
    }

    /// The error for a prelude name of a module that the standard library
    /// doesn't have yet. What else stands for nothing has its error already.
    pub(crate) fn missing_module(&mut self, name: &str, span: Span) -> Ty {
        match (resolve::prelude::module(name), self.scope.lookup(name)) {
            (Some(path), Some(Binding::Prelude)) => {
                let missing = resolve::PathError::NoModule {
                    shown: format!("std/{path}").into(),
                    suggestion: None,
                };
                self.error(missing.diagnostic(span))
            }
            _ => Ty::ERROR,
        }
    }

    fn type_args(&mut self, args: Option<Node>) -> Vec<Ty> {
        let args = args.into_iter().flat_map(written_args);
        args.map(|n| self.type_arg(n)).collect()
    }

    /// A type argument: a type, or a length, which is an integer or the
    /// name of a constant.
    pub(crate) fn type_arg(&mut self, node: Node) -> Ty {
        if node.kind() == SyntaxKind::LITERAL {
            return self.length(node).unwrap_or_else(|| {
                let msg = format!("`{}` is too large for a length", node.text().trim());
                self.error(Diagnostic::error(codes::E0201, self.span(node), msg))
            });
        }
        if let Some(error) = self.missing_const(node) {
            return error;
        }
        let is_param = |t: &Ty| matches!(self.pool.kind(*t), TyKind::Param(_));
        match self.named_const(node).filter(|t| !is_param(t)) {
            Some(length) => self.no_negative(length),
            None => self.lower(node, Expect::Type),
        }
    }

    /// Checks that `arg`, written at `node`, is a length where the parameter
    /// `param` of `of` is one, and a type where it isn't (`E0201`).
    pub(crate) fn check_arg(
        &self,
        of: &str,
        param: &str,
        length: bool,
        arg: Ty,
        node: Node,
    ) -> Option<Diagnostic> {
        let is_length = match self.pool.kind(arg) {
            TyKind::Error => return None,
            TyKind::Value(ConstVal::Int(_)) | TyKind::Later(_) => true,
            TyKind::Param(name) => !length || self.is_length_param(&name, node),
            _ => false,
        };
        let text = node.text().trim();
        let msg = match (length, is_length) {
            (true, false) => format!("`{of}` takes a length for `{param}`, and `{text}` isn't one"),
            (false, true) if !matches!(self.pool.kind(arg), TyKind::Param(_)) => {
                format!("`{of}` takes a type for `{param}`, and `{text}` isn't one")
            }
            _ => return None,
        };
        let d = Diagnostic::error(codes::E0201, self.span(node), msg);
        Some(match length {
            true => d.help(
                "a length is an integer, a module-level `val` of type `Int`, \
                 or a length or `comptime` parameter",
            ),
            false => d,
        })
    }

    /// Whether the parameter that `name` means at `node` is declared with
    /// `comptime`.
    fn is_length_param(&self, name: &str, node: Node) -> bool {
        let parsed = self.db.get::<resolve::ParseFile>(&self.file);
        let (lo, hi) = node.range();
        let mut at = Some(parsed.parse.root());
        let mut found = false;
        while let Some(n) = at {
            let lists = n.child_nodes().filter(|c| {
                matches!(
                    c.kind(),
                    SyntaxKind::GENERIC_PARAMS | SyntaxKind::PARAM_LIST
                )
            });
            for p in lists.flat_map(|l| l.child_nodes()) {
                if first_name(p).is_some_and(|t| t.text() == name) {
                    // A value parameter without `comptime` isn't a type or
                    // a length.
                    found = is_comptime(p) || (found && p.kind() == SyntaxKind::PARAM);
                }
            }
            at = n.child_nodes().find(|c| {
                let (from, to) = c.range();
                from <= lo && hi <= to
            });
        }
        found
    }

    fn item_type(
        &mut self,
        item: ItemRef,
        kind: ItemKind,
        args_node: Option<Node>,
        span: Span,
        expect: Expect,
    ) -> Ty {
        let allowed = std::mem::take(&mut self.assoc_args)
            || (kind == ItemKind::Trait && expect != Expect::Bound);
        if let Some(a) = args_node.and_then(|n| assoc_args(n).into_iter().next())
            && !allowed
        {
            let msg = "an associated type can't be given here";
            self.error(Diagnostic::error(codes::E0201, self.span(a), msg).help(
                "write it in the bound of a type parameter or in a `where` clause: \
                 `<I: Iterator<Item = Int>>`",
            ));
        }
        let args = self.type_args(args_node);
        match kind {
            ItemKind::Struct | ItemKind::Enum if expect != Expect::Bound => {
                if item.pkg == Pkg::Std && builtins::is_type(&item.name) {
                    if let Some(s) = Scalar::from_name(&item.name) {
                        return self.no_args(&item, &args, span, Ty::scalar(s));
                    }
                    if &*item.name == "Never" {
                        return self.no_args(&item, &args, span, Ty::NEVER);
                    }
                }
                if expect == Expect::Pattern && args_node.is_none() {
                    return self.intern(TyKind::Adt(item, Rc::new([])));
                }
                let Some(args) = self.check_arity(&item, args, args_node, span, false) else {
                    return Ty::ERROR;
                };
                self.intern(TyKind::Adt(item, args.into()))
            }
            ItemKind::TypeAlias if expect != Expect::Bound => {
                let Some(args) = self.check_arity(&item, args, args_node, span, false) else {
                    return Ty::ERROR;
                };
                self.expand_alias(item, args, span)
            }
            ItemKind::Trait => {
                let Some(args) = self.check_arity(&item, args, args_node, span, true) else {
                    return Ty::ERROR;
                };
                let t = self.intern(TyKind::Trait(item.clone(), args.into()));
                if expect == Expect::Bound {
                    return t;
                }
                let mut parts = Vec::new();
                let given = self.given(&item, args_node);
                self.add_part(&mut parts, t, given);
                self.intern(TyKind::Dyn(parts.into()))
            }
            other => {
                let expected = if expect == Expect::Bound {
                    "trait"
                } else {
                    "type"
                };
                self.error(Diagnostic::error(
                    codes::E0124,
                    span,
                    format!(
                        "`{}` is {}, not a {expected}",
                        item.name,
                        article(other.describe())
                    ),
                ))
            }
        }
    }

    fn no_args(&mut self, item: &ItemRef, args: &[Ty], span: Span, ty: Ty) -> Ty {
        if args.is_empty() {
            ty
        } else {
            let msg = format!("`{}` takes no type arguments", item.name);
            self.error(hides(item, Diagnostic::error(codes::E0201, span, msg)))
        }
    }

    /// The arguments, if their number fits the item's parameters. Parameters
    /// with a default (only in traits) may be left out.
    fn check_arity(
        &mut self,
        item: &ItemRef,
        mut args: Vec<Ty>,
        written: Option<Node>,
        span: Span,
        trait_: bool,
    ) -> Option<Vec<Ty>> {
        // `Result<Int, A, B>`: the errors after the first type are a set.
        if args.len() > 2 && item.pkg == Pkg::Std && &*item.name == "Result" {
            let errors = args.split_off(1);
            args.push(self.pool.error_set(errors));
        }
        let params = self.db.get::<ItemGenerics>(item);
        let required = params.iter().filter(|(_, d)| !d || !trait_).count();
        if (required..=params.len()).contains(&args.len()) {
            let lengths = self.db.get::<ItemLengths>(item);
            let nodes = written.into_iter().flat_map(written_args);
            let mut fits = true;
            for (((name, _), length), (arg, node)) in
                params.iter().zip(&*lengths).zip(args.iter().zip(nodes))
            {
                if let Some(d) = self.check_arg(&item.name, name, *length, *arg, node) {
                    self.error(d);
                    fits = false;
                }
            }
            return fits.then_some(args);
        }
        let n = params.len();
        let expected = if required == n {
            format!("{n} type argument{}", if n == 1 { "" } else { "s" })
        } else {
            format!("{required} to {n} type arguments")
        };
        let msg = format!("`{}` takes {expected}, found {}", item.name, args.len());
        self.error(hides(item, Diagnostic::error(codes::E0201, span, msg)));
        None
    }

    fn expand_alias(&mut self, item: ItemRef, args: Vec<Ty>, span: Span) -> Ty {
        if let Some(i) = self.visiting.iter().position(|v| *v == item) {
            if i == 0 {
                self.alias_cycle = true;
            }
            return Ty::ERROR;
        }
        self.expanded = Some((span, item.clone(), args.clone()));
        let db = self.db;
        let visiting = self.visiting.clone();
        let result = with_item_node(db, &item, |file, node| {
            let mut inner = Lower::new(db, file);
            inner.quiet = true;
            inner.visiting = visiting;
            inner.visiting.push(item.clone());
            let names = generic_names(node);
            inner.generics = names.iter().map(|(n, _)| n.clone()).collect();
            let target = type_child(node).map_or(Ty::ERROR, |n| inner.lower(n, Expect::Type));
            let map: Vec<(Rc<str>, Ty)> = names.into_iter().map(|(n, _)| n).zip(args).collect();
            (subst(&inner.pool, target, &map), inner.alias_cycle)
        });
        let (ty, cycle) = result.unwrap_or((Ty::ERROR, false));
        self.alias_cycle |= cycle;
        self.equal.put(&self.pool, ty)
    }
}

/// The value of a module-level `val` that is an integer, or simple arithmetic
/// on integers and such `val`s: found without checking its body, because a
/// signature that needs it is itself needed to check bodies.
fn simple_const(db: &Db, item: &ItemRef, depth: u32) -> Option<i128> {
    if depth > 16 {
        return None;
    }
    with_item_node(db, item, |file, node| {
        if type_child(node).is_some_and(|t| t.text().trim() != "Int") {
            return None;
        }
        let init = node
            .child_nodes()
            .find(|n| crate::check::is_expr_node(*n))?;
        simple_int(&Lower::new(db, file), init, depth)
    })?
}

fn simple_int(l: &Lower, node: Node, depth: u32) -> Option<i128> {
    let parts: Vec<Node> = node
        .child_nodes()
        .filter(|n| crate::check::is_expr_node(*n))
        .collect();
    let op = node.children().find_map(|c| match c {
        Element::Token(t) if !t.kind().is_trivia() => Some(t.kind()),
        _ => None,
    });
    let value = |n: Node| simple_int(l, n, depth);
    match (node.kind(), parts.as_slice()) {
        (SyntaxKind::LITERAL, _) => node.text().trim().replace('_', "").parse().ok(),
        (SyntaxKind::PAREN_EXPR, [e]) => value(*e),
        (SyntaxKind::NAME_REF, _) => match l.find(node.text().trim())? {
            Found::Item(i, ItemKind::Const) => simple_const(l.db, &i, depth + 1),
            _ => None,
        },
        (SyntaxKind::BIN_EXPR, [a, b]) => {
            let (a, b) = (value(*a)?, value(*b)?);
            let n = match op? {
                SyntaxKind::PLUS => a.checked_add(b),
                SyntaxKind::MINUS => a.checked_sub(b),
                SyntaxKind::STAR => a.checked_mul(b),
                _ => None,
            }?;
            // Anything else is an overflow, which running it reports.
            i64::try_from(n).is_ok().then_some(n)
        }
        _ => None,
    }
}

/// Adds to an error about `item` that it hides a type of the prelude.
fn hides(item: &ItemRef, d: Diagnostic) -> Diagnostic {
    let name = &item.name;
    match item.pkg != Pkg::Std && resolve::prelude::contains(name) {
        true => d.note(format!("this `{name}` hides the `{name}` of the prelude")),
        false => d,
    }
}

/// The `Item = T` among type arguments.
fn assoc_args(args: Node) -> Vec<Node> {
    args.child_nodes()
        .filter(|n| n.kind() == SyntaxKind::ASSOC_ARG)
        .collect()
}

pub(crate) fn first_name(node: Node) -> Option<syntax::Token> {
    node.tokens().find(|t| t.kind() == SyntaxKind::IDENT)
}

/// Whether the trait itself declares the associated type `name`. Read from
/// the syntax: its signature may be the one being lowered.
pub(crate) fn declares_assoc(db: &Db, trait_: &ItemRef, name: &str) -> bool {
    with_item_node(db, trait_, |_, node| {
        node.child_nodes()
            .filter(|n| n.kind() == SyntaxKind::ITEM_LIST)
            .flat_map(|l| l.child_nodes())
            .filter(|n| n.kind() == SyntaxKind::ASSOC_TYPE)
            .any(|n| first_name(n).is_some_and(|t| t.text() == name))
    })
    .unwrap_or(false)
}

fn span_of(file: FileId, (lo, hi): (u32, u32)) -> Span {
    Span::new(file, lo, hi)
}

/// "a function", "a variant".
fn article(what: &str) -> String {
    if what.starts_with(['a', 'e', 'i', 'o', 'u']) {
        format!("an {what}")
    } else {
        format!("a {what}")
    }
}
