//! Types that a signature shows to more code than can name them
//! (`https://github.com/tsootr/reference/blob/main/modules.md`, visibility; `E1202`).

use crate::ItemRef;
use crate::signature::{FnSig, ItemSignature, ModuleImpls, SigKind};
use crate::ty::{Ty, TyKind, pool};
use base::diag::{Diagnostic, codes};
use base::source::Span;
use db::Db;
use resolve::{ItemDecl, ModuleItems, Pkg, Vis};

/// Who can see something, from fewer to more.
fn reach(v: Vis) -> u8 {
    match v {
        Vis::Module => 0,
        Vis::Pkg => 1,
        Vis::Pub => 2,
    }
}

pub(crate) fn less(a: Vis, b: Vis) -> Vis {
    if reach(a) < reach(b) { a } else { b }
}

pub(crate) fn declared(db: &Db, item: &ItemRef) -> Option<ItemDecl> {
    let items = db.get::<ModuleItems>(&(item.pkg, item.module));
    items.find(&item.name).map(|i| i.decl.clone())
}

struct Check<'a> {
    db: &'a Db,
    pkg: Pkg,
    out: Vec<Diagnostic>,
}

impl Check<'_> {
    /// The first item in `ty` that fewer places can see than `vis` says.
    fn hidden(&self, ty: Ty, vis: Vis) -> Option<(ItemRef, ItemDecl)> {
        let all = |tys: &[Ty]| tys.iter().find_map(|t| self.hidden(*t, vis));
        match pool(self.db).kind(ty) {
            TyKind::Adt(item, args) | TyKind::Trait(item, args) => {
                let own = item.pkg == self.pkg;
                let decl = declared(self.db, &item).filter(|d| own && reach(d.vis) < reach(vis));
                decl.map(|d| (item, d)).or_else(|| all(&args))
            }
            TyKind::Tuple(tys) | TyKind::Dyn(tys) | TyKind::ErrorSet(tys) => all(&tys),
            TyKind::Array(t, _) | TyKind::Given(_, t) | TyKind::Is(t) | TyKind::Assoc(t, _) => {
                self.hidden(t, vis)
            }
            TyKind::Fn(params, ret, fails) => params
                .iter()
                .find_map(|p| self.hidden(p.1, vis))
                .or_else(|| all(&[ret, fails])),
            _ => None,
        }
    }

    /// Reports a type in the signature of `name`, which is declared at `at`.
    fn types(&mut self, name: &str, at: Span, vis: Vis, tys: &[Ty]) {
        if vis == Vis::Module {
            return;
        }
        let Some((item, decl)) = tys.iter().find_map(|t| self.hidden(*t, vis)) else {
            return;
        };
        let written = vis.describe();
        let who = match decl.vis {
            Vis::Pkg => "is `export(package)`".to_string(),
            _ => {
                let module =
                    resolve::imports::module_name(self.db, item.pkg, item.module, self.pkg);
                format!("is private to module `{module}`")
            }
        };
        let msg = format!(
            "`{name}` is {written}, but it uses `{}`, which {who}",
            item.name
        );
        self.out.push(
            Diagnostic::error(codes::E1202, at, msg)
                .secondary(decl.name_span, "declared here")
                .help(format!(
                    "add {written} to `{}`, or let fewer places see `{name}`",
                    item.name
                )),
        );
    }

    /// The types of a field or a member, which count only if other packages
    /// see it.
    fn outside(&mut self, name: &str, at: Span, vis: Vis, tys: &[Ty]) {
        if vis == Vis::Pub {
            self.types(name, at, vis, tys);
        }
    }

    fn function(&mut self, f: &FnSig, vis: Vis) {
        let mut tys: Vec<Ty> = f.params.iter().map(|p| p.ty).collect();
        tys.extend([f.ret, f.fails]);
        self.types(&f.name, f.name_span, vis, &tys);
    }

    fn item(&mut self, item: &ItemRef, decl: &ItemDecl) {
        let (name, at, vis) = (&*decl.name, decl.name_span, decl.vis);
        match &self.db.get::<ItemSignature>(item).kind {
            SigKind::Struct(fields) => {
                for f in fields {
                    self.outside(name, at, f.vis, &[f.ty]);
                }
            }
            SigKind::Enum(variants) => {
                for f in variants.iter().flat_map(|v| &v.fields) {
                    self.types(name, at, vis, &[f.ty]);
                }
            }
            SigKind::Fn(f) => self.function(f, vis),
            SigKind::Alias(t) => self.types(name, at, vis, &[*t]),
            SigKind::Const(_) if vis != Vis::Module => {
                let ty = self.db.get::<crate::body::ConstTy>(item);
                self.types(name, at, vis, &[ty]);
            }
            SigKind::Trait {
                supertraits,
                consts,
                methods,
                ..
            } => {
                self.types(name, at, vis, supertraits);
                for f in consts.iter().chain(methods) {
                    self.function(f, vis);
                }
            }
            SigKind::Const(_) | SigKind::Other => {}
        }
    }
}

/// The errors of the items and the `impl` blocks of a module. The methods of
/// a trait are checked where the trait is declared.
pub(crate) fn check(db: &Db, pkg: Pkg, module: u32) -> Vec<Diagnostic> {
    let mut c = Check {
        db,
        pkg,
        out: Vec::new(),
    };
    for i in &db.get::<ModuleItems>(&(pkg, module)).items {
        let name = i.decl.name.clone();
        c.item(&ItemRef { pkg, module, name }, &i.decl);
    }
    for imp in &db.get::<ModuleImpls>(&(pkg, module)).impls {
        if imp.trait_.is_some() || !matches!(pool(db).kind(imp.self_ty), TyKind::Adt(..)) {
            continue;
        }
        for f in imp.methods.iter().chain(&imp.consts).chain(&imp.subscripts) {
            if f.vis == Vis::Pub {
                c.function(f, f.vis);
            }
        }
    }
    c.out
}
