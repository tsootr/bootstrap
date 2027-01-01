//! The lints about variables (`https://github.com/tsootr/reference/blob/main/cli.md`, lints): one that
//! nothing reads, a `mut` that nothing changes, and a stream that nothing
//! finishes.
//!
//! They look at raw SIR, where every use of a name is resolved. Only
//! variables of a `val` or `mut` statement count: a parameter belongs to the
//! signature, and a pattern has to name what it takes apart.

use crate::ir::*;
use base::diag::{Diagnostic, Edit, Fix};
use base::idx::Idx;
use base::source::Span;
use db::Db;
use resolve::lints::{PREFER_VAL, UNFLUSHED_WRITER, UNREAD_VARIABLE};
use syntax::{Node, SyntaxKind as K};

/// What a function does with a variable.
#[derive(Clone, Copy, Default)]
struct Use {
    read: bool,
    changed: bool,
    /// Its value goes somewhere else, or its `flush` is called.
    moved: bool,
    /// The block in which it starts to exist.
    live: Option<BlockId>,
    stores: u32,
}

/// Adds what the lints find in `f` and its closures. `root` is the syntax
/// tree of its file.
pub fn check(db: &Db, f: &Function, root: Node, out: &mut Vec<Diagnostic>) {
    let mut uses = vec![Use::default(); f.locals.len()];
    for (at, b) in f.blocks.iter_enumerated() {
        for (n, i) in b.insts.iter().enumerate() {
            // This access only asks whether the element for a new value exists.
            // So it reads nothing.
            let next = |k: usize| b.insts.get(n + k).map(|i| i.op.inner());
            if let Op::BeginAccess { place, .. } = i.op.inner()
                && matches!(next(1), Some(Op::EndAccess(v)) if Some(*v) == i.result)
                && matches!(next(2), Some(Op::Store(_, to, _)) if to == place)
            {
                continue;
            }
            inst(i.op.inner(), at, &mut uses);
        }
        if let Some(Term::Yield { mutable, place, .. }) = &b.term {
            touch(&mut uses, place, *mutable);
        }
    }
    for (id, local) in f.locals.iter_enumerated() {
        let u = uses[id.index()];
        let Some(name) = local.name.as_deref() else {
            continue;
        };
        // Code that is never reached is left out of SIR.
        if local.param.is_some() || name.starts_with('_') || u.live.is_none() {
            continue;
        }
        let Some(at) = declared(root, local.span, name) else {
            continue;
        };
        // What a `defer` does is there once for each way out of its scope.
        let is_known = |d: &Diagnostic| d.primary.as_ref().is_some_and(|p| p.span == at.name);
        if out.iter().any(is_known) {
            continue;
        }
        if !u.moved && types::shape::has_finish(db, local.ty) {
            let msg = format!("nothing finishes the stream `{name}`");
            let help = format!(
                "call `{name}.finish()` at the end: otherwise nobody hears when the last bytes can't be written"
            );
            out.push(Diagnostic::warning(UNFLUSHED_WRITER, at.name, msg).help(help));
        }
        if !u.read {
            // It is there for what happens at the end.
            if types::shape::has_drop(db, local.ty) {
                continue;
            }
            let msg = format!("nothing reads the variable `{name}`");
            let help = format!("remove it, or call it `_{name}` if it is there on purpose");
            out.push(Diagnostic::warning(UNREAD_VARIABLE, at.name, msg).help(help));
        } else if local.mutable && at.alone && !u.changed && u.stores == 1 {
            let msg = format!("nothing changes the variable `{name}`");
            let mut d = Diagnostic::warning(PREFER_VAL, at.name, msg);
            d.fixes.push(Fix {
                title: "declare it with `val`".into(),
                edits: vec![Edit {
                    span: at.word,
                    text: "val".into(),
                }],
            });
            out.push(d);
        }
    }
    for c in &f.closures {
        check(db, c, root, out);
    }
}

/// How a variable is declared.
struct Declared {
    name: Span,
    /// The word `val` or `mut`.
    word: Span,
    /// The statement declares nothing else.
    alone: bool,
}

/// The declaration of `name` in the `val` or `mut` statement at `at`. `None`
/// for a variable of another kind.
fn declared(root: Node, at: Span, name: &str) -> Option<Declared> {
    let mut stmt = root;
    while stmt.kind() != K::LET_STMT || stmt.range() != (at.lo, at.hi) {
        let around = |n: &Node| {
            let (lo, hi) = n.range();
            lo <= at.lo && at.hi <= hi
        };
        stmt = stmt.child_nodes().find(around)?;
    }
    let pattern = stmt.child_nodes().next()?;
    // The value may have patterns of its own.
    let mut words = pattern.all_nodes().flat_map(|n| n.tokens());
    let name = words.find(|t| t.kind() == K::IDENT && t.text() == name)?;
    let word = stmt.tokens().find(|t| !t.kind().is_trivia())?;
    let span = |(lo, hi)| Span::new(at.file, lo, hi);
    Some(Declared {
        name: span(name.range()),
        word: span(word.range()),
        alone: pattern.kind() == K::IDENT_PAT,
    })
}

fn local(place: &Place) -> Option<usize> {
    match place.base {
        Base::Local(l) => Some(l.index()),
        _ => None,
    }
}

fn touch(uses: &mut [Use], place: &Place, changes: bool) {
    if let Some(l) = local(place) {
        uses[l].read = true;
        uses[l].changed |= changes;
    }
}

fn args(uses: &mut [Use], all: &[Arg]) {
    for a in all {
        match a {
            Arg::Own(_) | Arg::Lend(_) => {}
            Arg::Read(p) | Arg::ReadAs(p, _) => touch(uses, p, false),
            Arg::Mut(p) => touch(uses, p, true),
        }
    }
}

fn callee(uses: &mut [Use], c: &Callee) {
    if let Callee::Place(p) = c {
        touch(uses, p, false);
    }
}

fn inst(op: &Op, at: BlockId, uses: &mut [Use]) {
    match op {
        Op::Live(l) => uses[l.index()].live = Some(at),
        Op::Store(_, p, _) => {
            if let Some(l) = local(p) {
                let u = &mut uses[l];
                u.stores += 1;
                // A later value, or one that may be given more than once.
                u.changed |= !p.proj.is_empty() || u.live != Some(at) || u.stores > 1;
            }
        }
        Op::Load(how, p) => {
            touch(uses, p, false);
            if let Some(l) = local(p) {
                uses[l].moved |= p.proj.is_empty() && !matches!(how, Load::Copy);
            }
        }
        Op::Tag(p) => touch(uses, p, false),
        Op::Bind { mutable, place, .. } | Op::BeginAccess { mutable, place } => {
            touch(uses, place, *mutable);
        }
        // Its methods may change it.
        Op::Provide { place, .. } | Op::DropPlace(place) | Op::LetGo(place) => {
            touch(uses, place, true)
        }
        Op::MakeClosure(_, all) | Op::Spawn { args: all, .. } => args(uses, all),
        Op::Call(c, all) => {
            callee(uses, c);
            args(uses, all);
            if let (Callee::Fn { func, .. }, Some(Arg::Mut(p))) = (&**c, all.first())
                && let Some(l) = local(p)
                && &*types::uses::fn_name(func) == "flush"
            {
                uses[l].moved = true;
            }
        }
        Op::Project {
            mutable,
            callee: c,
            args: all,
        } => {
            callee(uses, c);
            args(uses, all);
            for a in all {
                if let Arg::Read(p) = a {
                    touch(uses, p, *mutable);
                }
            }
        }
        _ => {}
    }
}
