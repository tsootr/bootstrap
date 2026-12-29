//! `@tailrec`: calls of a function to itself become jumps
//! (`https://github.com/tsootr/reference/blob/main/functions.md`, declarations rule 6;
//! `docs/internals/specs/sir.md`, tail calls).
//!
//! It works on raw SIR. A call that is the last thing the function does gives
//! new values to the parameters and jumps to the start. The ownership pass
//! then destroys what the variables still hold, as at any other jump back.

use crate::builder::prune;
use crate::ir::*;
use base::diag::{Diagnostic, codes};
use base::idx::Idx;
use base::source::Span;
use db::Db;
use std::collections::{BTreeMap, HashMap};
use types::shape::{is_counted, is_plain};
use types::{Ty, TyKind, pool};

/// Part of the result of the call that is followed.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Part {
    Whole,
    /// What the variant with this number holds.
    Of(u32),
    Unit,
}

type Known = HashMap<ValueId, Part>;

/// Why a call can't be a jump: a place, and what is there.
struct Why {
    at: Span,
    message: String,
    help: Option<&'static str>,
}

impl Why {
    fn new(at: Span, message: impl Into<String>) -> Why {
        Why {
            at,
            message: message.into(),
            help: None,
        }
    }
}

/// Turns the calls of `f` to itself into jumps. Gives the errors of those
/// that can't be one (`E0412`); then `f` stays as it is.
pub fn write(db: &Db, f: &mut Function, name: &str, at: Span) -> Vec<Diagnostic> {
    let error = |at: Span, msg: String| Diagnostic::error(codes::E0412, at, msg);
    if matches!(f.id, FnRef::TraitMethod { .. }) {
        let msg = format!("`{name}` can call the method of another type instead of itself");
        let help = "move the code to a function outside the trait";
        return vec![error(at, msg).help(help)];
    }
    if crate::declare::checks(db, &f.id.clone(), f).any() {
        let msg = format!("each call of `{name}` checks a contract, so it can't be a jump");
        let help = "put the loop in a function without a contract, and call it";
        return vec![error(at, msg).help(help)];
    }
    let mut out = Vec::new();
    in_closures(f, &f.id, name, &mut out);
    let mut jumps = Vec::new();
    for b in f.blocks.indices() {
        for (i, inst) in f.blocks[b].insts.iter().enumerate() {
            if !calls(&inst.op, &f.id) || f.blocks[b].cleanup {
                continue;
            }
            match jump(db, f, b, i) {
                Ok(j) => jumps.push(j),
                Err(why) => {
                    let msg = format!("this call isn't the last thing that `{name}` does");
                    let mut d = error(inst.span, msg);
                    d = match why.at == inst.span {
                        true => d.note(why.message),
                        false => d.secondary(why.at, why.message),
                    };
                    out.push(match why.help {
                        Some(h) => d.help(h),
                        None => d,
                    });
                }
            }
        }
    }
    if jumps.is_empty() && out.is_empty() {
        let msg = format!("`{name}` never calls itself, so `@tailrec` has no effect");
        out.push(error(at, msg).help("remove the attribute"));
    }
    if out.is_empty() {
        rewrite(f, jumps);
    }
    out
}

/// Whether an instruction calls the function `id`.
fn calls(op: &Op, id: &FnRef) -> bool {
    matches!(op.inner(), Op::Call(c, _) if matches!(&**c, Callee::Fn { func, .. } if func == id))
}

fn in_closures(f: &Function, id: &FnRef, name: &str, out: &mut Vec<Diagnostic>) {
    for c in &f.closures {
        for inst in c.blocks.iter().flat_map(|b| &b.insts) {
            if calls(&inst.op, id) {
                let msg = format!("this call isn't the last thing that `{name}` does");
                let d = Diagnostic::error(codes::E0412, inst.span, msg);
                out.push(d.note("a closure or a task runs it"));
            }
        }
        in_closures(c, id, name, out);
    }
}

/// A new value for a parameter.
enum New {
    Value(ValueId),
    Copy(Place),
}

struct Jump {
    block: BlockId,
    at: usize,
    /// The parameters that get a new value.
    new: Vec<(LocalId, New)>,
    /// The variables and borrows that end between the call and the end of the
    /// function.
    dead: Vec<Inst>,
}

fn jump(db: &Db, f: &Function, block: BlockId, at: usize) -> Result<Jump, Why> {
    let inst = &f.blocks[block].insts[at];
    let Op::Call(callee, args) = &inst.op else {
        let why = "the `scope` around it waits for its tasks afterwards";
        return Err(Why::new(inst.span, why));
    };
    let pool = pool(db);
    if let Callee::Fn { targs, .. } = &**callee {
        let own = f.generics.iter();
        let mut own = own.map(|g| pool.intern(TyKind::Param(g.name.clone())));
        if !targs.iter().all(|t| own.next() == Some(*t)) {
            let why =
                "it calls the function with other type arguments, which is another copy of it";
            return Err(Why::new(inst.span, why));
        }
    }
    let mut dead = Vec::new();
    if let Some(v) = inst.result {
        let known = HashMap::from([(v, Part::Whole)]);
        follow(f, block, at + 1, known, &mut dead, 0)?;
    }
    let mut new = Vec::new();
    for (i, arg) in args.iter().enumerate() {
        let param = LocalId::from_usize(i);
        let local = &f.locals[param];
        let same = |p: &Place| *p == Place::from(param);
        let copied = |ty: Ty| is_plain(db, ty, &f.bounds) || is_counted(db, ty, &f.bounds);
        let name = local.name.as_deref().unwrap_or("self");
        match arg {
            Arg::Own(v) => new.push((param, New::Value(*v))),
            Arg::Lend(v) if copied(local.ty) => new.push((param, New::Value(*v))),
            Arg::Read(p) | Arg::Mut(p) if same(p) => {}
            Arg::Read(p) if copied(local.ty) => new.push((param, New::Copy(p.clone()))),
            Arg::Mut(_) => {
                let why = format!("the next call changes another variable through `{name}`");
                return Err(Why::new(inst.span, why));
            }
            _ => {
                let why = format!("the next call borrows the value of `{name}` from this one");
                return Err(Why {
                    help: Some("take the parameter as `own`, or pass it on unchanged"),
                    ..Why::new(inst.span, why)
                });
            }
        }
    }
    Ok(Jump {
        block,
        at,
        new,
        dead,
    })
}

/// Goes from an instruction to the end of the function. On the way, variables
/// may end, and the result may be taken apart and put together again.
fn follow(
    f: &Function,
    block: BlockId,
    from: usize,
    mut known: Known,
    dead: &mut Vec<Inst>,
    depth: usize,
) -> Result<(), Why> {
    let b = &f.blocks[block];
    for inst in &b.insts[from..] {
        match &inst.op {
            Op::Dead(l) => {
                let same = |d: &Inst| matches!(d.op, Op::Dead(m) if m == *l);
                if !dead.iter().any(same) {
                    dead.push(inst.clone());
                }
            }
            Op::Const(c) => {
                if *c == Const::Unit
                    && let Some(v) = inst.result
                {
                    known.insert(v, Part::Unit);
                }
            }
            Op::MakeVariant(n, parts) if is_part(&known, parts, *n) && inst.result.is_some() => {
                known.insert(inst.result.unwrap_or(parts[0]), Part::Whole);
            }
            // Nothing notices when a borrow ends before the jump.
            Op::EndAccess(v) if is_borrow(f, *v) => {
                let same = |d: &Inst| matches!(d.op, Op::EndAccess(w) if w == *v);
                if !dead.iter().any(same) {
                    dead.push(inst.clone());
                }
            }
            Op::EndAccess(_) => {
                return Err(Why::new(
                    inst.span,
                    "a `using` or a projection ends afterwards",
                ));
            }
            Op::Binary(op, ..) => {
                let why = format!("`{}` needs its result", symbol(*op));
                return Err(Why::new(inst.span, why));
            }
            Op::EndScope { .. } => {
                return Err(Why::new(inst.span, "the `scope` ends afterwards"));
            }
            _ => return Err(Why::new(inst.span, "this is done afterwards")),
        }
    }
    let end = Why::new(f.blocks[block].insts.last().map_or(f.span, |i| i.span), "");
    let other = |message: &str| {
        Err(Why {
            message: message.into(),
            ..end
        })
    };
    // Every step leads to another block, or the code goes round.
    if depth > f.blocks.len() {
        return other("the loop around it goes on");
    }
    match &b.term {
        Some(Term::Return(v)) => match known.get(v) {
            Some(Part::Whole) => Ok(()),
            Some(Part::Unit) if f.result == Ty::UNIT => Ok(()),
            _ => other("the function returns another value"),
        },
        Some(Term::Goto(t)) => {
            for (p, a) in f.blocks[t.block].params.iter().zip(&t.args) {
                if let Some(k) = known.get(a).copied() {
                    known.insert(*p, k);
                }
            }
            follow(f, t.block, 0, known, dead, depth + 1)
        }
        Some(Term::SwitchVariant {
            value,
            cases,
            default,
        }) if known.get(value) == Some(&Part::Whole) => {
            let cases = cases.iter().map(|(n, b)| (Part::Of(*n), *b));
            for (part, to) in cases.chain(default.map(|b| (Part::Whole, b))) {
                let mut known = known.clone();
                if let [p] = f.blocks[to].params[..] {
                    known.insert(p, part);
                }
                follow(f, to, 0, known, dead, depth + 1)?;
            }
            Ok(())
        }
        _ => other("the function looks at the result"),
    }
}

/// Whether an access is a borrow, which runs no code when it ends.
fn is_borrow(f: &Function, v: ValueId) -> bool {
    let mut all = f.blocks.iter().flat_map(|b| &b.insts);
    let made = all.find(|i| i.result == Some(v));
    made.is_some_and(|i| matches!(i.op, Op::BeginAccess { .. }))
}

fn symbol(op: BinOp) -> &'static str {
    match op {
        BinOp::Add | BinOp::WrapAdd => "+",
        BinOp::Sub | BinOp::WrapSub => "-",
        BinOp::Mul | BinOp::WrapMul => "*",
        BinOp::Div => "/",
        BinOp::Rem => "%",
        BinOp::BitAnd => "&",
        BinOp::BitOr => "|",
        BinOp::BitXor => "^",
        BinOp::Shl => "<<",
        BinOp::Shr => ">>",
        BinOp::Eq => "==",
        BinOp::Ne => "!=",
        BinOp::Lt => "<",
        BinOp::Le => "<=",
        BinOp::Gt => ">",
        BinOp::Ge => ">=",
    }
}

/// Whether `parts` are what the variant `n` of the result holds.
fn is_part(known: &Known, parts: &[ValueId], n: u32) -> bool {
    let [v] = parts else { return false };
    match known.get(v) {
        Some(Part::Of(m)) => *m == n,
        // There is only one `()`, and the first variant holds the value.
        Some(Part::Unit) => n == 0,
        _ => false,
    }
}

fn rewrite(f: &mut Function, jumps: Vec<Jump>) {
    // A parameter that isn't owned gets a variable for its later values.
    let mut own: BTreeMap<LocalId, LocalId> = BTreeMap::new();
    for (p, _) in jumps.iter().flat_map(|j| &j.new) {
        let old = &f.locals[*p];
        if old.param != Some(Convention::Own) && !own.contains_key(p) {
            let local = Local {
                param: None,
                mutable: true,
                ..old.clone()
            };
            own.insert(*p, f.locals.push(local));
        }
    }
    f.map_locals(&|l| own.get(&l).copied().unwrap_or(l));
    let plain = |op: Op, result: Option<ValueId>, span: Span| Inst {
        op,
        result,
        cleanup: None,
        scope: None,
        span,
    };
    // Those variables end where the function does.
    for b in f.blocks.iter_mut() {
        if matches!(b.term, Some(Term::Return(_) | Term::Resume)) {
            for l in own.values() {
                b.insts.push(plain(Op::Dead(*l), None, f.span));
            }
        }
    }
    // A panic ends them too, wherever no other variable needed a cleanup.
    if !own.is_empty() {
        let mut end = Block {
            cleanup: true,
            term: Some(Term::Resume),
            ..Block::default()
        };
        let all = own.values();
        end.insts = all.map(|l| plain(Op::Dead(*l), None, f.span)).collect();
        let end = f.blocks.push(end);
        for b in f.blocks.iter_mut().filter(|b| !b.cleanup) {
            b.scope = b.scope.or(Some(end));
            for i in &mut b.insts {
                i.scope = i.scope.or(Some(end));
                if i.op.can_panic() {
                    i.cleanup = i.cleanup.or(Some(end));
                }
            }
        }
    }
    // The first block gives them their first values, and is left for good.
    let start = f.blocks.push(Block::default());
    let first = BlockId::from_usize(ENTRY);
    f.blocks[start] = std::mem::take(&mut f.blocks[first]);
    let mut entry = Vec::new();
    for (p, l) in &own {
        let ty = f.locals[*p].ty;
        let v = f.values.push(Value {
            discarded: false,
            ty,
            kind: ValueKind::Owned,
        });
        let span = f.locals[*p].span;
        entry.push(plain(Op::Live(*l), None, span));
        entry.push(plain(Op::Load(Load::Use, (*p).into()), Some(v), span));
        entry.push(plain(Op::Store(Store::Any, (*l).into(), v), None, span));
    }
    f.blocks[first].insts = entry;
    f.blocks[first].term = Some(Term::Goto(start.into()));
    for j in jumps {
        let block = match j.block == first {
            true => start,
            false => j.block,
        };
        let mut rest = f.blocks[block].insts.split_off(j.at);
        let call = rest.swap_remove(0);
        let mut code = Vec::new();
        let mut stores = Vec::new();
        for (p, new) in j.new {
            let v = match new {
                New::Value(v) => v,
                New::Copy(mut place) => {
                    if let Base::Local(l) = &mut place.base {
                        *l = own.get(l).copied().unwrap_or(*l);
                    }
                    let ty = f.locals[p].ty;
                    let v = f.values.push(Value {
                        discarded: false,
                        ty,
                        kind: ValueKind::Owned,
                    });
                    code.push(Inst {
                        op: Op::Load(Load::Use, place),
                        result: Some(v),
                        ..call.clone()
                    });
                    v
                }
            };
            let to = own.get(&p).copied().unwrap_or(p);
            stores.push(Op::Store(Store::Any, to.into(), v));
        }
        // The parameters stay, and everything else ends before the jump.
        let is_param = |d: &Inst| matches!(d.op, Op::Dead(l) if l.index() < f.params as usize);
        let (_, ends): (Vec<Inst>, Vec<Inst>) = j.dead.into_iter().partition(is_param);
        // Where a panic goes that leaves only the parameters.
        let around = ends
            .last()
            .map_or((call.cleanup, call.scope), |d| (d.cleanup, d.scope));
        code.extend(ends);
        code.extend(stores.into_iter().map(|op| Inst {
            op,
            result: None,
            cleanup: around.0,
            scope: around.1,
            span: call.span,
        }));
        let b = &mut f.blocks[block];
        b.insts.extend(code);
        b.term = Some(Term::Goto(start.into()));
    }
    prune(f);
}
