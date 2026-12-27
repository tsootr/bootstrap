//! Functions that can't allocate: those with `@no_alloc` (`E0312`,
//! `https://github.com/tsootr/reference/blob/main/memory.md`, functions that
//! don't allocate) and those that an interrupt enters (`E1908`).
//!
//! The LIR has every call, also those that the compiler adds. What the program
//! calls without knowing the function is in the SIR.

use crate::bare::{insts_of, is_list, short_name};
use base::diag::{Code, Diagnostic, codes};
use base::hash::FastMap;
use base::idx::Idx;
use base::source::Span;
use db::Db;
use lir::{Callee, FuncId, Inst, Program, Symbol};
use mono::Called;
use resolve::{Pkg, WorkspaceInput};
use sir::{FnRef, Op};
use std::collections::VecDeque;
use types::no_alloc::{MayHaveMarks, has_mark, in_file};
use types::{Ty, TyKind, pool};

/// Whether the program that starts with `main` may have the mark: a quick
/// look, before anything is collected.
pub(crate) fn may_have_marks(db: &Db, main: &FnRef) -> bool {
    let packages = db.input::<WorkspaceInput>(&()).packages.len() as u32;
    let file = || sir::declare(db, main).map(|f| f.span.file);
    (0..packages).any(|n| db.get::<MayHaveMarks>(&Pkg::Local(n)))
        || file().is_some_and(|f| in_file(db, f))
}

/// Whether the program has a function with the mark.
pub(crate) fn has_marks(db: &Db, mono: &mono::Program) -> bool {
    mono.funcs.iter().any(|f| has_mark(db, &f.code.f.id))
}

/// The errors of the functions with `@no_alloc`.
pub(crate) fn check(db: &Db, mono: &mono::Program, p: &Program) -> Vec<Diagnostic> {
    if !may_have_marks(db, &mono.funcs[mono.main].code.f.id) {
        return Vec::new();
    }
    let marked = mono.funcs.iter().map(|f| has_mark(db, &f.code.f.id));
    let marked: Vec<bool> = marked.collect();
    let roots: Vec<FuncId> = (0..marked.len())
        .filter(|n| marked[*n])
        .map(FuncId::from_usize)
        .collect();
    let mut c = Check::new(db, mono, p, codes::E0312);
    for f in roots {
        c.root(f, &marked);
    }
    c.out
}

/// The errors of the functions that an interrupt enters.
pub(crate) fn interrupts(db: &Db, mono: &mono::Program, p: &Program) -> Vec<Diagnostic> {
    let mut roots: Vec<FuncId> = Vec::new();
    for (i, _) in p
        .funcs
        .iter()
        .flat_map(|f| f.blocks.iter())
        .flat_map(insts_of)
    {
        if let Inst::Symbol(_, Symbol::Interrupt(f, _)) = i
            && !roots.contains(f)
        {
            roots.push(*f);
        }
    }
    let mut c = Check::new(db, mono, p, codes::E1908);
    for f in roots {
        c.root(f, &[]);
    }
    c.out
}

/// What `--sys-check` calls instead of `allocate`.
const CHECKED_ALLOCATE: &str = "std/runtime.checked_allocate";

/// A function that another one calls, or whose value it uses.
type Edge = (FuncId, Option<Span>);

/// For each function that was reached: from which one, and the place there.
type Ways = FastMap<FuncId, Option<(FuncId, Option<Span>)>>;

/// Where something allocates, and the functions that lead there.
struct Place {
    at: Span,
    names: Vec<String>,
}

struct Check<'a> {
    db: &'a Db,
    mono: &'a mono::Program,
    p: &'a Program,
    code: Code,
    /// What each function calls, once it was needed.
    edges: FastMap<FuncId, Vec<Edge>>,
    /// Whether a function of the standard library allocates without going
    /// through one of the program.
    allocates: FastMap<FuncId, bool>,
    /// The places that have an error, each with the function that can't
    /// allocate.
    known: Vec<(Option<Span>, Span)>,
    out: Vec<Diagnostic>,
}

impl<'a> Check<'a> {
    fn new(db: &'a Db, mono: &'a mono::Program, p: &'a Program, code: Code) -> Check<'a> {
        Check {
            db,
            mono,
            p,
            code,
            edges: FastMap::default(),
            allocates: FastMap::default(),
            known: Vec::new(),
            out: Vec::new(),
        }
    }

    /// The function that people wrote, for one that the compiler didn't make.
    fn source(&self, id: FuncId) -> Option<&'a mono::Func> {
        let known = id.index() < self.mono.funcs.len();
        known.then(|| &self.mono.funcs[mono::FuncId::from_usize(id.index())])
    }

    /// Whether the function is one of the program itself.
    fn is_own(&self, id: FuncId) -> bool {
        self.source(id).is_some_and(|f| !f.code.std)
    }

    /// Whether a call of `id` begins a panic, or ends the program: what comes
    /// then doesn't count.
    fn ends(&self, id: FuncId) -> bool {
        self.p.funcs[id].name.starts_with("std/runtime.")
            && self
                .source(id)
                .is_some_and(|f| f.code.f.result == Ty::NEVER)
    }

    /// Whether the function belongs to `--sys-check`. The memory that it needs
    /// for itself doesn't count: the answer is the same without the option.
    fn only_checks(&self, id: FuncId) -> bool {
        let name = &*self.p.funcs[id].name;
        name.starts_with("std/runtime.checked_") && name != CHECKED_ALLOCATE
    }

    fn edges(&mut self, id: FuncId) -> Vec<Edge> {
        if let Some(e) = self.edges.get(&id) {
            return e.clone();
        }
        let p = self.p;
        let mut out: Vec<Edge> = Vec::new();
        for (i, at) in p.funcs[id]
            .blocks
            .iter()
            .filter(|b| !b.rare)
            .flat_map(insts_of)
        {
            let to = match i {
                Inst::Symbol(_, Symbol::Data(d)) => {
                    // Constants can hold functions. The methods of a `dyn`
                    // value count where they are called.
                    let mut seen = vec![*d];
                    let mut n = 0;
                    while n < seen.len() {
                        for (_, s) in &p.data[seen[n]].refs {
                            match s {
                                Symbol::Data(d) if !seen.contains(d) => seen.push(*d),
                                Symbol::Func(f) if !self.source(*f).is_some_and(|f| f.in_table) => {
                                    out.push((*f, at));
                                }
                                _ => {}
                            }
                        }
                        n += 1;
                    }
                    continue;
                }
                Inst::Symbol(_, Symbol::Func(f)) => *f,
                Inst::Call(c) => match c.callee {
                    Callee::Func(f) => f,
                    _ => continue,
                },
                _ => continue,
            };
            out.push((to, at));
        }
        out.retain(|(f, _)| !self.ends(*f) && !self.only_checks(*f) && !is_list(p, id, *f));
        self.edges.insert(id, out.clone());
        out
    }

    fn allocates(&mut self, id: FuncId) -> bool {
        if let Some(known) = self.allocates.get(&id) {
            return *known;
        }
        let mut seen = vec![id];
        let mut n = 0;
        let mut found = false;
        while n < seen.len() && !found {
            let f = seen[n];
            n += 1;
            let name = &*self.p.funcs[f].name;
            found = name == "std/runtime.allocate" || name == CHECKED_ALLOCATE;
            for (to, _) in self.edges(f) {
                if !self.is_own(to) && !seen.contains(&to) {
                    seen.push(to);
                }
            }
        }
        self.allocates.insert(id, found);
        found
    }

    /// Follows the calls of `root`, but not into another function that is
    /// `marked`, which has its own errors.
    fn root(&mut self, root: FuncId, marked: &[bool]) {
        let mut from: Ways = FastMap::default();
        let mut all: Vec<FuncId> = Vec::new();
        let mut work = VecDeque::from([(root, None)]);
        // Places where memory is asked for: the function, and the place there.
        let mut wrong: Vec<(FuncId, Option<Span>, Option<Unknown>)> = Vec::new();
        while let Some((id, by)) = work.pop_front() {
            if from.contains_key(&id) {
                continue;
            }
            from.insert(id, by);
            all.push(id);
            let own = self.is_own(id) || id == root;
            for (to, at) in self.edges(id) {
                if to != root && marked.get(to.index()) == Some(&true) {
                    continue;
                }
                if own && !self.is_own(to) && self.allocates(to) {
                    wrong.push((id, at, None));
                }
                work.push_back((to, Some((id, at))));
            }
        }
        for (f, at, what) in self.unknown(&all) {
            wrong.push((f, at, Some(what)));
        }
        let mut wrong: Vec<(Place, Option<Unknown>)> = wrong
            .into_iter()
            .map(|(f, at, what)| (self.place(root, &from, f, at), what))
            .collect();
        // A call around another one often allocates for the same reason, so
        // only the inner one is shown.
        wrong.sort_by_key(|(p, _)| (p.at.file, p.at.hi - p.at.lo));
        let mut known: Vec<Span> = Vec::new();
        wrong.retain(|(p, _)| {
            let is_in = |s: &Span| s.file == p.at.file && p.at.lo <= s.lo && s.hi <= p.at.hi;
            let new = !known.iter().any(is_in);
            known.push(p.at);
            new
        });
        wrong.sort_by_key(|(p, _)| (p.at.file, p.at.lo));
        let start = self.p.funcs[root].span;
        for (p, what) in wrong {
            // Another copy of a generic function says the same.
            if !self.known.contains(&(start, p.at)) {
                self.known.push((start, p.at));
                self.report(root, p, what);
            }
        }
    }

    /// The last place in the program's own code on the way from `root` to a
    /// place in `f`, and the functions on that way.
    fn place(&self, root: FuncId, from: &Ways, f: FuncId, at: Option<Span>) -> Place {
        let (mut f, mut at) = (f, at);
        while !self.is_own(f)
            && let Some(Some((by, place))) = from.get(&f)
        {
            (f, at) = (*by, *place);
        }
        let main = self.mono.funcs[self.mono.main].code.f.span;
        let declared = |f: FuncId| self.p.funcs[f].span;
        let at = at.or(declared(f)).or(declared(root)).unwrap_or(main);
        let mut names = vec![short_name(self.p, f).to_string()];
        while let Some(Some((by, _))) = from.get(&f) {
            f = *by;
            // A function with a contract has two parts.
            let name = short_name(self.p, f);
            if (self.is_own(f) || f == root) && names.last().is_none_or(|n| n != name) {
                names.push(name.to_string());
            }
        }
        names.reverse();
        Place { at, names }
    }

    fn report(&mut self, root: FuncId, place: Place, what: Option<Unknown>) {
        let name = short_name(self.p, root);
        let because = match self.code == codes::E1908 {
            true => ", because an interrupt enters it",
            false => "",
        };
        let msg = match &what {
            None if because.is_empty() => format!("`{name}` can't allocate, and this does"),
            None => format!("`{name}` can't allocate{because}"),
            Some(w) => format!("`{name}` can't allocate{because}, and {} may", w.what),
        };
        let mut d = Diagnostic::error(self.code, place.at, msg);
        if place.names.len() > 1 {
            let names: Vec<String> = place.names.iter().map(|n| format!("`{n}`")).collect();
            d = d.note(format!("the calls: {}", names.join(", ")));
        }
        if let Some(help) = what.and_then(|w| w.help) {
            d = d.help(help);
        }
        self.out.push(d);
    }

    /// The calls in the functions `all` of something that isn't known: a
    /// method of a `dyn` value or a capability without the mark, a C function,
    /// and for an interrupt a function value that was stored elsewhere.
    fn unknown(&self, all: &[FuncId]) -> Vec<(FuncId, Option<Span>, Unknown)> {
        let stored = match self.code == codes::E1908 {
            true => self.stored(all),
            false => Vec::new(),
        };
        let mut out = Vec::new();
        for (id, f) in all.iter().filter_map(|id| Some((*id, self.source(*id)?))) {
            let sir = &f.code.f;
            let rare = sir.rare_blocks();
            for (n, b) in sir.blocks.iter().enumerate() {
                if rare[n] || !f.live[n] {
                    continue;
                }
                for i in &b.insts {
                    let (Op::Call(callee, _) | Op::Project { callee, .. }) = &i.op else {
                        continue;
                    };
                    let called = i.result.and_then(|r| f.calls.get(&r));
                    let what = match (&**callee, called) {
                        (sir::Callee::Cap { cap, name }, _) => self.method(cap, name),
                        (
                            sir::Callee::Fn {
                                func: FnRef::TraitMethod { trait_, name },
                                ..
                            },
                            Some(Called::Dynamic(_)),
                        ) => self.method(trait_, name),
                        (_, Some(Called::C(n))) => Some(Unknown {
                            what: format!(
                                "the C function `{}`",
                                self.mono.c_fns[*n as usize].0.name
                            ),
                            help: None,
                        }),
                        (sir::Callee::Value(v), _) => self.value(&stored, sir.values[*v].ty),
                        (sir::Callee::Place(at), _) => sir::verify::place_ty(self.db, sir, at)
                            .ok()
                            .and_then(|t| self.value(&stored, t)),
                        _ => None,
                    };
                    out.extend(what.map(|w| (id, Some(i.span), w)));
                }
            }
        }
        out
    }

    /// A method of a trait, unless it has the mark.
    fn method(&self, trait_: &types::ItemRef, name: &std::rc::Rc<str>) -> Option<Unknown> {
        let f = FnRef::TraitMethod {
            trait_: trait_.clone(),
            name: name.clone(),
        };
        let help = || {
            format!(
                "write `@no_alloc` above `{name}` in the trait `{}`",
                trait_.name
            )
        };
        (!has_mark(self.db, &f)).then(|| Unknown {
            what: format!("`{}.{name}`", trait_.name),
            help: (trait_.pkg != Pkg::Std).then(help),
        })
    }

    /// A function value of the type `ty`, if one was stored elsewhere.
    fn value(&self, stored: &[Ty], ty: Ty) -> Option<Unknown> {
        let form = |t: Ty| match pool(self.db).kind(t) {
            TyKind::Fn(params, result, _) => Some((params, result)),
            _ => None,
        };
        let form_of = form(ty)?;
        // A value can become one of a type with more errors.
        let same = |t: &Ty| form(*t).is_some_and(|f| f == form_of);
        stored.iter().any(same).then(|| Unknown {
            what: "this function value, which was stored elsewhere,".into(),
            help: Some("call the function by its name".into()),
        })
    }

    /// The types of the function values that the program's own functions read
    /// from an address.
    fn stored(&self, all: &[FuncId]) -> Vec<Ty> {
        let is_sys = |f: &FnRef| match f {
            FnRef::Item(i) => types::system::is_sys(self.db, i.pkg, i.module),
            FnRef::Method { imp, .. } => types::system::is_sys(self.db, imp.pkg, imp.module),
            _ => false,
        };
        let mut out = Vec::new();
        let mut seen = Vec::new();
        for f in all.iter().filter(|id| self.is_own(**id)) {
            let Some(f) = self.source(*f) else { continue };
            for i in f.code.f.blocks.iter().flat_map(|b| &b.insts) {
                if let Op::Call(callee, _) = &i.op
                    && let sir::Callee::Fn { func, .. } = &**callee
                    && is_sys(func)
                    && let Some(r) = i.result
                {
                    self.functions_in(f.code.f.values[r].ty, &mut seen, &mut out);
                }
            }
        }
        out
    }

    /// Adds the function types in `ty` to `out`.
    fn functions_in(&self, ty: Ty, seen: &mut Vec<Ty>, out: &mut Vec<Ty>) {
        // A generic type can grow without an end.
        const MOST: usize = 1000;
        if seen.contains(&ty) || seen.len() > MOST {
            return;
        }
        seen.push(ty);
        let mut parts: Vec<Ty> = Vec::new();
        match pool(self.db).kind(ty) {
            TyKind::Fn(..) => out.push(ty),
            TyKind::Array(t, _) => parts.push(t),
            // An address isn't what is there.
            TyKind::Adt(i, _) if types::system::is_sys(self.db, i.pkg, i.module) => return,
            TyKind::Adt(_, args) => parts.extend(args.iter().copied()),
            _ => {}
        }
        let fields = types::shape::fields(self.db, ty).unwrap_or_default();
        parts.extend(fields.into_iter().map(|f| f.1));
        let variants = types::shape::variants(self.db, ty).unwrap_or_default();
        parts.extend(variants.into_iter().flat_map(|v| v.1));
        for t in parts {
            self.functions_in(t, seen, out);
        }
    }
}

/// A call that may allocate.
struct Unknown {
    what: String,
    help: Option<String>,
}
