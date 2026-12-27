//! `@supplies`: the functions that a program without an operating system has
//! for its runtime (`https://github.com/tsootr/reference/blob/main/system-layer.md`,
//! functions that the program supplies; `E1907`).

use crate::attrs::{attr_name, attr_nodes};
use crate::builtins::item_name;
use crate::derives::prelude_args;
use crate::fnref::FnRef;
use crate::lower::item_in;
use crate::signature::{FnSig, ItemSignature, SigKind};
use crate::system::{is_address, is_sys};
use crate::{Convention, ItemRef, Scalar, Ty, TyKind, pool};
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::Db;
use resolve::{Modules, ParseFile, Pkg, WorkspaceInput};
use syntax::{Node, SyntaxKind as K};

/// What a function supplies.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum What {
    /// Memory.
    Pages,
    /// The report of a panic.
    Panic,
}

impl What {
    pub fn word(self) -> &'static str {
        match self {
            What::Pages => "pages",
            What::Panic => "panic",
        }
    }

    fn of_word(word: &str) -> Option<What> {
        [What::Pages, What::Panic]
            .into_iter()
            .find(|w| w.word() == word)
    }

    /// How such a function is declared.
    fn form(self) -> &'static str {
        match self {
            What::Pages => {
                "write `@system @supplies(pages) fn more_pages(size: Int) -> \
                 Option<sys.PtrMut<Byte>>`"
            }
            What::Panic => {
                "write `@supplies(panic) fn show_panic(report: sys.PanicReport) -> Never`"
            }
        }
    }
}

/// The attribute on a declaration: what it supplies, if that is a known word,
/// and where it is.
pub(crate) fn supplied_by(file: FileId, node: Node) -> Option<(Option<What>, Span)> {
    attr_nodes(node).find_map(|a| {
        let (_, _) = attr_name(file, a).filter(|(n, _)| n == "supplies")?;
        let (label, value) = crate::tests::attr_value(a);
        let word = value.filter(|_| label.is_none()).map(|v| v.text().trim());
        let (lo, hi) = a.range();
        Some((word.and_then(What::of_word), Span::new(file, lo, hi)))
    })
}

/// `E1907`: what is wrong with a function of a module that supplies `what`.
pub(crate) fn check(db: &Db, what: What, sig: &FnSig, out: &mut Vec<Diagnostic>) {
    let never_fails = sig.fails == Ty::NEVER || sig.fails == Ty::ERROR;
    let why = if sig.comptime {
        "is a `comptime fn`"
    } else if !sig.generics.is_empty() {
        "has type parameters"
    } else if !sig.caps.is_empty() {
        "has a `with` clause"
    } else if !never_fails {
        "has a `fails` clause"
    } else if !fits(db, what, sig) {
        "has other parameters or another result"
    } else if what == What::Pages && !sig.system {
        "isn't a `@system` function"
    } else {
        return;
    };
    let msg = format!("`{}` can't supply `{}`: it {why}", sig.name, what.word());
    let mut d = Diagnostic::error(codes::E1907, sig.name_span, msg).help(what.form());
    if what == What::Pages && why.contains("@system") {
        d = d.note("it promises that nothing else uses the memory");
    }
    out.push(d);
}

fn fits(db: &Db, what: What, sig: &FnSig) -> bool {
    let [p] = &sig.params[..] else { return false };
    if sig.receiver.is_some() || p.passing() != Convention::Read || p.has_default {
        return false;
    }
    let kind = |t: Ty| pool(db).kind(t);
    // Another error says what is wrong with them.
    if p.ty == Ty::ERROR || sig.ret == Ty::ERROR {
        return true;
    }
    match what {
        What::Pages => {
            let address = |t: &Ty| match kind(*t) {
                TyKind::Adt(i, of) => {
                    is_address(db, &i)
                        && &*i.name == "PtrMut"
                        && matches!(kind(of[0]), TyKind::Scalar(Scalar::UInt8))
                }
                _ => false,
            };
            matches!(kind(p.ty), TyKind::Scalar(Scalar::Int64))
                && prelude_args(db, sig.ret, "Option").is_some_and(|of| address(&of[0]))
        }
        What::Panic => {
            let is_report = |i: &ItemRef| &*i.name == "PanicReport" && is_sys(db, i.pkg, i.module);
            matches!(kind(p.ty), TyKind::Adt(i, _) if is_report(&i)) && sig.ret == Ty::NEVER
        }
    }
}

/// `E1907`: the attribute on something else than a function of a module.
pub(crate) fn misplaced(file: FileId, node: Node, out: &mut Vec<Diagnostic>) {
    if node.kind() != K::FN_DECL || node.around().len() == 1 {
        return;
    }
    if let Some((_, at)) = supplied_by(file, node) {
        let msg = "only a function of a module can supply something";
        out.push(
            Diagnostic::error(codes::E1907, at, msg)
                .help("declare it outside of other blocks: the runtime calls it without a value"),
        );
    }
}

/// The functions that a program supplies.
#[derive(Clone, Debug)]
pub struct Supplied {
    pub pages: Option<FnRef>,
    pub panic: FnRef,
}

/// What the program of the package `pkg` supplies, itself or through its
/// dependencies, or `E1907`. `main` is the place of its first function.
pub fn of_program(db: &Db, pkg: u32, main: Span) -> Result<Supplied, Vec<Diagnostic>> {
    let ws = db.input::<WorkspaceInput>(&());
    let mut packages = vec![pkg];
    let mut next = 0;
    while let Some(from) = packages.get(next).copied() {
        for l in ws.links.iter().filter(|l| l.from == from && !l.dev) {
            if !packages.contains(&l.to) {
                packages.push(l.to);
            }
        }
        next += 1;
    }
    let mut found: Vec<(What, FnRef, Span)> = Vec::new();
    for pkg in packages.into_iter().map(Pkg::Local) {
        for (module, m) in db.get::<Modules>(&pkg).modules.iter().enumerate() {
            for &file in &m.files {
                let parsed = db.get::<ParseFile>(&file);
                for node in parsed.parse.root().child_nodes() {
                    if node.kind() == K::FN_DECL
                        && let Some((Some(what), _)) = supplied_by(file, node)
                        && let Some(name) = item_name(node)
                        && let Some((item, _)) = item_in(db, pkg, module as u32, name.text())
                        && let SigKind::Fn(sig) = &db.get::<ItemSignature>(&item).kind
                    {
                        found.push((what, FnRef::Item(item), sig.name_span));
                    }
                }
            }
        }
    }
    let mut errors = Vec::new();
    let mut one = |what: What| {
        let mut all = found.iter().filter(|f| f.0 == what);
        let first = all.next();
        for (_, _, at) in all {
            let msg = format!(
                "the program has two functions that supply `{}`",
                what.word()
            );
            let d = Diagnostic::error(codes::E1907, *at, msg);
            errors.push(match first {
                Some(f) => d.secondary(f.2, "the other one is here"),
                None => d,
            });
        }
        first.map(|f| f.1.clone())
    };
    let (pages, panic) = (one(What::Pages), one(What::Panic));
    let Some(panic) = panic else {
        let msg = "the program has no function that reports a panic";
        errors.push(Diagnostic::error(codes::E1907, main, msg).help(What::Panic.form()));
        return Err(errors);
    };
    match errors.is_empty() {
        true => Ok(Supplied { pages, panic }),
        false => Err(errors),
    }
}
