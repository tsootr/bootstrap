//! Headers of declared functions, functions built by hand, their text form,
//! and the mistakes that the checker of SIR finds.

use base::assert_snapshot;
use base::folders;
use base::source::SourceMap;
use db::Db;
use resolve::{Modules, Pkg, loader};
use sir::declare::module_functions;
use sir::*;
use types::shape::{fields, prelude_ty};
use types::{ItemRef, Scalar, Ty, TyKind, pool};

const SOURCE: &str = r#"
@derive(Error, Debug)
variant ParseError { @{ msg: "empty" } Empty, @{ msg: "bad digit at {at}" } Bad(at: Int) }

@derive(Error, Debug)
@{ msg: "closed" }
struct Closed {}

struct Pair { left: Str, right: Str }

capability trait Notes {
    fn add(self, text: Str) -> Int;
}

trait Area {
    fn area(self) -> Int;
    fn double(self) -> Int => self.area() + self.area();
}

struct Square { side: Int }

impl Area for Square {
    fn area(self) -> Int => self.side * self.side;
}

impl Pair {
    fn swap(mut self, own other: Str) -> () { self.left = other; }
}

struct Grid { cells: [Int; 4] }

impl Grid {
    fn cell(mut self, i: Int) -> Int => self.cells[i];
}

fn parse(s: Str) -> Int fails ParseError { fail .Empty }
fn take(own s: Str) -> () {}
fn take_all(own xs: List<Str>) -> () {}
fn show_len(s: Str) -> Int => 1;
fn bump(mut n: Int) -> () { n += 1; }
fn biggest<T: Ord>(own a: T, own b: T) -> T => a;
fn both(s: Str) -> Int fails ParseError, Closed with Notes { try parse(s) }
fn abort() -> Never { panic("no") }
contract positive(n: Int) = n > 0;
fn main() -> () {}
"#;

/// The module above, with the standard library.
fn load() -> Db {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("tsootr-sir-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("m.tsr");
    std::fs::write(&file, SOURCE).unwrap();
    let (mut db, mut sources) = (Db::new(), SourceMap::new());
    let std = folders::std();
    let std = loader::StdSource::Dir(&std);
    loader::load_file(&mut db, &mut sources, &file, std, &dir).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let errors: Vec<String> = db
        .get::<types::PackageCheck>(&0)
        .iter()
        .map(|d| d.render(&sources))
        .collect();
    assert!(errors.is_empty(), "{}", errors.join("\n"));
    db
}

const PKG: Pkg = Pkg::Local(0);
const INT: Scalar = Scalar::Int64;

fn item(name: &str) -> ItemRef {
    ItemRef {
        pkg: PKG,
        module: 0,
        name: name.into(),
    }
}

fn func(name: &str) -> Callee {
    Callee::Fn {
        func: FnRef::Item(item(name)),
        self_ty: None,
        targs: Vec::new(),
    }
}

fn int() -> Ty {
    Ty::scalar(INT)
}

fn str_ty(db: &Db) -> Ty {
    prelude_ty(db, "Str", &[]).unwrap()
}

fn adt(db: &Db, name: &str) -> Ty {
    pool(db).intern(TyKind::Adt(item(name), [].into()))
}

/// The body of the declared function `name`, made by `build`.
fn body(db: &Db, name: &str, stage: Stage, build: impl FnOnce(&mut Builder)) -> Function {
    let f = declare(db, &FnRef::Item(item(name))).unwrap();
    let mut b = Builder::new(db, f);
    build(&mut b);
    b.finish(stage)
}

fn param(n: usize) -> LocalId {
    base::idx::Idx::from_usize(n)
}

/// Returns `()`.
fn done(b: &mut Builder) {
    let u = b.unit();
    b.end(Term::Return(u));
}

fn text(b: &mut Builder, db: &Db, s: &str) -> ValueId {
    b.constant(Const::Str(s.into()), str_ty(db))
}

#[test]
fn headers() {
    let db = load();
    let mut out = String::new();
    for id in module_functions(&db, PKG, 0) {
        let f = declare(&db, &id).unwrap();
        assert_eq!(verify(&db, &f), Vec::<String>::new());
        out.push_str(&print(&db, &f));
    }
    // Two from the standard library: a builtin, and a generic method.
    let tree = db.get::<Modules>(&Pkg::Std);
    let prelude = tree.find("prelude").unwrap();
    for id in module_functions(&db, Pkg::Std, prelude) {
        let f = declare(&db, &id).unwrap();
        let text = print(&db, &f);
        if text.contains("Result<T, E>.map<") || text.contains("fn std/prelude.println") {
            out.push_str(&text);
        }
    }
    assert_snapshot!("headers", out);
}

/// Every declaration of the standard library has a header that agrees with
/// what a call of it sees.
#[test]
fn std_headers() {
    let db = load();
    let mut n = 0;
    for m in 0..db.get::<Modules>(&Pkg::Std).modules.len() as u32 {
        for id in module_functions(&db, Pkg::Std, m) {
            let f = declare(&db, &id).unwrap();
            let targs: Vec<Ty> = f
                .generics
                .iter()
                .map(|g| pool(&db).intern(TyKind::Param(g.name.clone())))
                .collect();
            let this =
                matches!(id, FnRef::TraitMethod { .. }).then(|| pool(&db).intern(TyKind::SelfTy));
            let h = header(&db, &id, this, &targs).unwrap();
            assert_eq!(h.result, f.result, "{}", print(&db, &f));
            let params: Vec<_> = f.param_locals().map(|l| (l.param.unwrap(), l.ty)).collect();
            assert_eq!(h.params, params, "{}", print(&db, &f));
            n += 1;
        }
    }
    assert!(n > 100, "only {n} functions");
}

/// A trait's method, called for a type: `Self` and the trait's own
/// parameters are put in.
#[test]
fn trait_header() {
    let db = load();
    let from = db.get::<Modules>(&Pkg::Std).find("prelude").unwrap();
    let from = FnRef::TraitMethod {
        trait_: ItemRef {
            pkg: Pkg::Std,
            module: from,
            name: "From".into(),
        },
        name: "from".into(),
    };
    let (money, text) = (adt(&db, "Pair"), str_ty(&db));
    let h = header(&db, &from, Some(money), &[text]).unwrap();
    assert_eq!(h.params.iter().map(|p| p.1).collect::<Vec<_>>(), [text]);
    assert_eq!(h.result, money);
}

/// One valid function for each part of SIR.
fn valid(db: &Db) -> Vec<Function> {
    let pair = adt(db, "Pair");
    let bool_ = Ty::scalar(Scalar::Bool);
    let result = declare(db, &FnRef::Item(item("both"))).unwrap();
    let set = result.fails;
    assert_eq!(fields(db, pair).unwrap().len(), 2);

    let mut out = Vec::new();
    // A loop with a variable, before and after the ownership pass.
    for (stage, load, init, set) in [
        (Stage::Raw, Load::Use, Store::Any, Store::Any),
        (Stage::Owned, Load::Copy, Store::Init, Store::Replace),
    ] {
        out.push(body(db, "show_len", stage, |b| {
            let i = b.local(Some("i"), int(), true);
            let (head, step, exit) = (b.new_block(), b.new_block(), b.new_block());
            b.push(Op::Live(i));
            let zero = b.constant(Const::Int(0), int());
            b.store(init, i, zero);
            b.goto(head, vec![]);
            b.switch_to(head);
            let now = b.load(load, i);
            let ten = b.constant(Const::Int(10), int());
            let more = b.binary(BinOp::Lt, now, ten);
            b.end(Term::Branch(more, step.into(), exit.into()));
            b.switch_to(step);
            let one = b.constant(Const::Int(1), int());
            let next = b.binary(BinOp::Add, now, one);
            b.store(set, i, next);
            b.goto(head, vec![]);
            b.switch_to(exit);
            let last = b.load(load, i);
            b.push(Op::Dead(i));
            b.end(Term::Return(last));
        }));
    }
    // A failing call, its error widened, and a capability.
    out.push(body(db, "both", Stage::Owned, |b| {
        let (ok, bad) = (b.new_block(), b.new_block());
        let r = b.call(func("parse"), vec![Arg::Read(param(0).into())]);
        b.end(Term::SwitchVariant {
            value: r,
            cases: vec![(0, ok), (1, bad)],
            default: None,
        });
        let n = b.block_param(ok, int());
        b.switch_to(ok);
        let note = text(b, db, "parsed");
        let add = Callee::Cap {
            cap: item("Notes"),
            name: "add".into(),
        };
        b.call(add, vec![Arg::Lend(note)]);
        b.push(Op::DropValue(note));
        let out = b.push_value(Op::MakeVariant(0, vec![n]), result.result);
        b.end(Term::Return(out));
        let e = b.block_param(bad, adt(db, "ParseError"));
        b.switch_to(bad);
        let e = b.push_value(Op::Widen(e), set);
        let out = b.push_value(Op::MakeVariant(1, vec![e]), result.result);
        b.end(Term::Return(out));
    }));
    // A value moved on one path only, with a flag, and a cleanup block.
    out.push(body(db, "take", Stage::Owned, |b| {
        let flag = b.local(None, bool_, true);
        let (give, keep, join) = (b.new_block(), b.new_block(), b.new_block());
        let (free, exit, unwind) = (b.new_block(), b.new_block(), b.new_cleanup());
        b.push(Op::Live(flag));
        let yes = b.constant(Const::Bool(true), bool_);
        b.store(Store::Init, flag, yes);
        b.set_cleanup(Some(unwind));
        let n = b.call(func("show_len"), vec![Arg::Read(param(0).into())]);
        b.set_cleanup(None);
        b.end(Term::Switch {
            value: n,
            cases: vec![(0, give.into()), (1, keep.into())],
            default: keep.into(),
        });
        b.switch_to(give);
        let s = b.load(Load::Move, param(0));
        let no = b.constant(Const::Bool(false), bool_);
        b.store(Store::Replace, flag, no);
        b.call(func("take"), vec![Arg::Own(s)]);
        b.goto(join, vec![]);
        b.switch_to(keep);
        b.goto(join, vec![]);
        b.switch_to(join);
        let held = b.load(Load::Copy, flag);
        b.push(Op::Dead(flag));
        b.end(Term::Branch(held, free.into(), exit.into()));
        b.switch_to(free);
        b.push(Op::DropPlace(param(0).into()));
        b.goto(exit, vec![]);
        b.switch_to(exit);
        done(b);
        b.switch_to(unwind);
        b.push(Op::DropPlace(param(0).into()));
        b.end(Term::Resume);
    }));
    // Structs, parts of places, accesses, closures.
    out.push(body(db, "main", Stage::Owned, |b| {
        let p = b.local(Some("p"), pair, true);
        let n = b.local(Some("n"), int(), true);
        b.push(Op::Live(p));
        b.push(Op::Live(n));
        let (l, r) = (text(b, db, "a"), text(b, db, "b\n"));
        let whole = b.push_value(Op::Make(vec![l, r]), pair);
        b.store(Store::Init, p, whole);
        let zero = b.constant(Const::Int(0), int());
        b.store(Store::Init, n, zero);
        let left = Place::from(p).project(Proj::Field(0));
        let right = Place::from(p).project(Proj::Field(1));
        let a = b.begin_access(true, left);
        let c = text(b, db, "c");
        b.store(Store::Replace, a, c);
        let len = b.call(func("show_len"), vec![Arg::Read(right)]);
        b.end_access(a);
        b.call(func("bump"), vec![Arg::Mut(n.into())]);

        // `fn[n](x: Int) => x + n`
        let mut inner = declare(db, &FnRef::Item(item("show_len"))).unwrap();
        inner.id = FnRef::Closure {
            parent: std::rc::Rc::new(b.function().id.clone()),
            index: 0,
        };
        inner.locals = ["n", "x"]
            .into_iter()
            .map(|name| Local {
                name: Some(name.into()),
                ty: int(),
                param: Some(Convention::Read),
                mutable: false,
                span: inner.span,
            })
            .collect();
        inner.params = 2;
        let mut c = Builder::new(db, inner);
        let (x, y) = (c.load(Load::Copy, param(1)), c.load(Load::Copy, param(0)));
        let sum = c.binary(BinOp::Add, x, y);
        c.end(Term::Return(sum));
        let k = b.add_closure(c.finish(Stage::Owned));
        let fn_ty = TyKind::Fn([(Convention::Read, int())].into(), int(), Ty::NEVER);
        let fn_ty = pool(db).intern(fn_ty);
        let a = b.begin_access(false, n);
        let f = b.push_value(Op::MakeClosure(k, vec![Arg::Read(a.into())]), fn_ty);
        b.call(Callee::Value(f), vec![Arg::Lend(len)]);
        b.push(Op::DropValue(f));
        b.end_access(a);
        b.push(Op::Dead(n));
        b.push(Op::DropPlace(p.into()));
        b.push(Op::Dead(p));
        done(b);
    }));
    // What only lowering writes: names for parts of values, text from pieces,
    // lists, repeated items, arithmetic that wraps, a call of a stored
    // function.
    out.push(body(db, "main", Stage::Raw, |b| {
        let list = prelude_ty(db, "List", &[int()]).unwrap();
        let array = pool(db).array(int(), 3);
        let fn_ty = TyKind::Fn([(Convention::Read, int())].into(), int(), Ty::NEVER);
        let xs = b.local(Some("xs"), list, true);
        let x = b.local(Some("x"), int(), true);
        let f = b.local(Some("f"), pool(db).intern(fn_ty), false);
        let one = b.constant(Const::Int(1), int());
        let items = b.push_value(Op::Make(vec![one, one]), list);
        b.push(Op::Live(xs));
        b.store(Store::Any, xs, items);
        b.push(Op::Live(x));
        b.push(Op::Bind {
            local: x,
            mutable: true,
            place: Place::from(xs).project(Proj::Index(one)),
            apart: Vec::new(),
        });
        let old = b.load(Load::Use, x);
        let next = b.binary(BinOp::WrapMul, old, one);
        b.store(Store::Any, x, next);
        b.push_value(Op::Repeat(one), array);
        let (l, r) = (text(b, db, "a"), text(b, db, "b"));
        b.push_value(Op::Concat(vec![l, r]), str_ty(db));
        b.push(Op::Live(f));
        b.call(Callee::Place(f.into()), vec![Arg::Lend(one)]);
        b.push(Op::Dead(f));
        b.push(Op::Dead(x));
        b.push(Op::Dead(xs));
        done(b);
    }));
    // A call that never returns ends its block.
    out.push(body(db, "abort", Stage::Raw, |b| {
        b.call(func("abort"), vec![]);
        done(b);
    }));
    out
}

#[test]
fn valid_functions() {
    let db = load();
    let mut out = String::new();
    for f in valid(&db) {
        let text = print(&db, &f);
        assert_eq!(verify(&db, &f), Vec::<String>::new(), "{text}");
        out.push_str(&text);
        out.push('\n');
    }
    assert_snapshot!("valid", out);
}

/// Each mistake alone, with what the checker says about it.
#[test]
fn mistakes() {
    let db = load();
    let db = &db;
    let s0 = || Place::from(param(0));
    let str_ = str_ty(db);
    type Build<'a> = Box<dyn FnOnce(&mut Builder) + 'a>;
    let cases: Vec<(&str, &str, Stage, Build)> = vec![
        (
            "a block without an end",
            "main",
            Stage::Raw,
            Box::new(|_| {}),
        ),
        (
            "a jump to a block that doesn't exist",
            "main",
            Stage::Raw,
            Box::new(|b| b.goto(base::idx::Idx::from_usize(7), vec![])),
        ),
        (
            "a wrong result",
            "main",
            Stage::Raw,
            Box::new(|b| {
                let n = b.constant(Const::Int(1), int());
                b.end(Term::Return(n));
            }),
        ),
        (
            "a constant too large",
            "main",
            Stage::Raw,
            Box::new(|b| {
                b.constant(Const::Int(256), Ty::scalar(Scalar::UInt8));
                done(b);
            }),
        ),
        (
            "operands of two types",
            "main",
            Stage::Raw,
            Box::new(|b| {
                let x = b.constant(Const::Int(1), int());
                let y = b.constant(Const::Int(1), Ty::scalar(Scalar::Int32));
                b.binary(BinOp::Add, x, y);
                done(b);
            }),
        ),
        (
            "a wrong argument, and a missing one",
            "main",
            Stage::Raw,
            Box::new(|b| {
                let n = b.constant(Const::Int(1), int());
                b.call(func("show_len"), vec![Arg::Lend(n)]);
                b.call(func("bump"), vec![Arg::Lend(n)]);
                b.call(func("take"), vec![]);
                done(b);
            }),
        ),
        (
            "a function value called with a wrong convention",
            "main",
            Stage::Raw,
            Box::new(|b| {
                let ty = TyKind::Fn([(Convention::Mut, int())].into(), Ty::UNIT, Ty::NEVER);
                let f = b.local(Some("f"), pool(db).intern(ty), false);
                b.push(Op::Live(f));
                let v = b.load(Load::Use, f);
                let n = b.constant(Const::Int(1), int());
                b.call(Callee::Value(v), vec![Arg::Lend(n)]);
                done(b);
            }),
        ),
        (
            "a mutable name for a part of a borrowed parameter",
            "show_len",
            Stage::Raw,
            Box::new(|b| {
                let x = b.local(Some("x"), str_, true);
                b.push(Op::Live(x));
                b.push(Op::Bind {
                    local: x,
                    mutable: true,
                    place: s0(),
                    apart: Vec::new(),
                });
                b.push(Op::Dead(x));
                let n = b.constant(Const::Int(1), int());
                b.end(Term::Return(n));
            }),
        ),
        (
            "a name after the ownership pass, a name of another type",
            "take",
            Stage::Owned,
            Box::new(|b| {
                let x = b.local(Some("x"), int(), false);
                b.push(Op::Live(x));
                b.push(Op::Bind {
                    local: x,
                    mutable: false,
                    place: s0(),
                    apart: Vec::new(),
                });
                b.push(Op::Dead(x));
                b.push(Op::DropPlace(s0()));
                done(b);
            }),
        ),
        (
            "text from a number, a list with an item of another type",
            "main",
            Stage::Raw,
            Box::new(|b| {
                let n = b.constant(Const::Int(1), int());
                b.push_value(Op::Concat(vec![n]), str_);
                let list = prelude_ty(db, "List", &[str_]).unwrap();
                b.push_value(Op::Make(vec![n]), list);
                done(b);
            }),
        ),
        (
            "a write to a borrowed parameter",
            "show_len",
            Stage::Raw,
            Box::new(|b| {
                let t = text(b, db, "x");
                b.store(Store::Any, param(0), t);
                let n = b.constant(Const::Int(1), int());
                b.end(Term::Return(n));
            }),
        ),
        (
            "a move and a drop before the ownership pass",
            "take",
            Stage::Raw,
            Box::new(|b| {
                let v = b.load(Load::Move, param(0));
                b.push(Op::DropValue(v));
                done(b);
            }),
        ),
        (
            "an implicit copy of a list",
            "take_all",
            Stage::Owned,
            Box::new(|b| {
                let v = b.load(Load::Copy, param(0));
                b.push(Op::DropValue(v));
                b.push(Op::DropPlace(s0()));
                done(b);
            }),
        ),
        (
            // Copying an `Option<Str>` is accepted.
            "an implicit copy of an optional list",
            "take",
            Stage::Owned,
            Box::new(|b| {
                let some_of = |t| prelude_ty(db, "Option", &[t]).unwrap();
                let list = prelude_ty(db, "List", &[str_]).unwrap();
                let n = b.local(Some("n"), some_of(str_), false);
                b.push(Op::Live(n));
                let none = b.push_value(Op::MakeVariant(1, vec![]), some_of(str_));
                b.store(Store::Init, n, none);
                let copy = b.load(Load::Copy, n);
                b.push(Op::DropValue(copy));
                b.push(Op::DropPlace(n.into()));
                b.push(Op::Dead(n));
                let s = b.local(Some("o"), some_of(list), false);
                b.push(Op::Live(s));
                let none = b.push_value(Op::MakeVariant(1, vec![]), some_of(list));
                b.store(Store::Init, s, none);
                let copy = b.load(Load::Copy, s);
                b.push(Op::DropValue(copy));
                b.push(Op::DropPlace(s.into()));
                b.push(Op::Dead(s));
                b.push(Op::DropPlace(s0()));
                done(b);
            }),
        ),
        (
            "a value never dropped, a parameter never dropped",
            "take",
            Stage::Owned,
            Box::new(|b| {
                text(b, db, "lost");
                done(b);
            }),
        ),
        (
            // Two pairs: the parts of the first are all used up once.
            "a part moved twice, a part never dropped",
            "main",
            Stage::Owned,
            Box::new(|b| {
                let part = |p: LocalId, n| Place::from(p).project(Proj::Field(n));
                let pairs = ["fine", "twice", "lost", "whole"].map(|name| {
                    let p = b.local(Some(name), adt(db, "Pair"), false);
                    b.push(Op::Live(p));
                    let parts = vec![text(b, db, "l"), text(b, db, "r")];
                    let v = b.push_value(Op::Make(parts), adt(db, "Pair"));
                    b.store(Store::Init, p, v);
                    let v = b.load(Load::Move, part(p, 0));
                    b.push(Op::DropValue(v));
                    p
                });
                let [fine, twice, _, whole] = pairs;
                b.push(Op::DropPlace(part(fine, 1)));
                b.push(Op::DropPlace(part(twice, 0)));
                b.push(Op::DropPlace(part(twice, 1)));
                b.push(Op::DropPlace(whole.into()));
                for p in pairs.into_iter().rev() {
                    b.push(Op::Dead(p));
                }
                done(b);
            }),
        ),
        (
            "a value used twice, a place moved twice",
            "take",
            Stage::Owned,
            Box::new(|b| {
                let v = b.load(Load::Move, param(0));
                b.call(func("take"), vec![Arg::Own(v)]);
                b.push(Op::DropValue(v));
                b.push(Op::DropPlace(s0()));
                done(b);
            }),
        ),
        (
            "a value dropped on one path",
            "take",
            Stage::Owned,
            Box::new(|b| {
                let v = b.load(Load::Move, param(0));
                let (x, y, join) = (b.new_block(), b.new_block(), b.new_block());
                let c = b.constant(Const::Bool(true), Ty::scalar(Scalar::Bool));
                b.end(Term::Branch(c, x.into(), y.into()));
                b.switch_to(x);
                b.push(Op::DropValue(v));
                b.goto(join, vec![]);
                b.switch_to(y);
                b.goto(join, vec![]);
                b.switch_to(join);
                done(b);
            }),
        ),
        (
            "a value defined on one path",
            "main",
            Stage::Raw,
            Box::new(|b| {
                let (x, join) = (b.new_block(), b.new_block());
                let c = b.constant(Const::Bool(true), Ty::scalar(Scalar::Bool));
                b.end(Term::Branch(c, x.into(), join.into()));
                b.switch_to(x);
                let u = b.unit();
                b.goto(join, vec![]);
                b.switch_to(join);
                b.end(Term::Return(u));
            }),
        ),
        (
            "a variable used outside its scope, and one left full",
            "main",
            Stage::Owned,
            Box::new(|b| {
                let x = b.local(Some("x"), str_, true);
                let y = b.local(Some("x"), str_, true);
                let v = text(b, db, "a");
                b.store(Store::Init, x, v);
                b.push(Op::Live(y));
                let v = text(b, db, "b");
                b.store(Store::Init, y, v);
                b.push(Op::Dead(y));
                b.push(Op::DropPlace(x.into()));
                done(b);
            }),
        ),
        (
            "an access left open, one closed twice, a write through a read",
            "take",
            Stage::Raw,
            Box::new(|b| {
                let a = b.begin_access(false, param(0));
                let t = text(b, db, "x");
                b.store(Store::Any, a, t);
                b.end_access(a);
                b.end_access(a);
                b.begin_access(false, param(0));
                done(b);
            }),
        ),
        (
            "a switch that misses a case",
            "main",
            Stage::Raw,
            Box::new(|b| {
                let t = text(b, db, "x");
                let r = b.call(func("parse"), vec![Arg::Lend(t)]);
                let ok = b.new_block();
                b.end(Term::SwitchVariant {
                    value: r,
                    cases: vec![(0, ok)],
                    default: None,
                });
                b.switch_to(ok);
                done(b);
            }),
        ),
        (
            "cleanup that loses a value and returns",
            "take",
            Stage::Owned,
            Box::new(|b| {
                let c = b.new_cleanup();
                b.set_cleanup(Some(c));
                let t = text(b, db, "x");
                b.call(func("show_len"), vec![Arg::Lend(t)]);
                b.set_cleanup(None);
                b.push(Op::DropValue(t));
                b.push(Op::DropPlace(s0()));
                done(b);
                b.switch_to(c);
                done(b);
            }),
        ),
    ];
    let mut out = String::new();
    for (what, name, stage, build) in cases {
        let f = body(db, name, stage, build);
        let errors = verify(db, &f);
        assert!(!errors.is_empty(), "{what}\n{}", print(db, &f));
        out.push_str(&format!("== {what}\n{}\n", errors.join("\n")));
        out.push('\n');
    }
    assert_snapshot!("mistakes", out);
}
