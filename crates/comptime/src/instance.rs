//! From a call to the code it runs. Generic bodies are copied for each list
//! of concrete types, and a method of a trait is found by the type.

use crate::builtin::{self, Native};
use crate::constant::{const_value, from_const, own_item, to_const};
use crate::run::{Code, Contracts, Fault, Machine, Stop};
use crate::value::Value;
use base::hash::FastMap;
use base::idx::Idx;
use base::source::FileId;
use resolve::generated::WITHOUT;
use resolve::{Modules, Pkg};
use sir::{Arg, Base, BlockId, Callee, Const, FnRef, Function, Op, Place, Stage, Term, glue};
use std::cell::OnceCell;
use std::rc::Rc;
use types::concrete::{Args, Source, called_through_dyn, concrete_ty, method_source};
use types::shape::{has_drop, is_plain, parts};
use types::{ItemRef, Scalar, Ty, TyKind, TyPool, pool};

/// What a call runs.
#[derive(Clone, Debug)]
pub enum Target {
    Code(Rc<Code>),
    Native(Rc<Native>),
    /// A method of the type that a `dyn` value or an error has.
    Dynamic {
        trait_: ItemRef,
        name: Rc<str>,
        targs: Rc<[Ty]>,
    },
    /// `isolate`: runs a closure, and stops its panic.
    Isolate,
    /// `Task.join`.
    Join,
}

pub type Instance = (FnRef, Option<Ty>, Vec<Ty>);

/// What destroying a value of a type means.
#[derive(Clone, Debug, Default)]
pub struct TypeInfo {
    /// Whether anything but memory is released, or the type is inside
    /// itself, so that the work can be deep.
    pub works: bool,
    /// Whether anything at all is released, memory included.
    pub frees: bool,
    /// The `drop` method of the type itself.
    pub drop: Option<Target>,
    /// The capabilities that its values keep.
    pub kept: Rc<Vec<ItemRef>>,
}

/// The name of the function that takes the place of a check that the mode
/// leaves out. It does nothing.
pub const NO_CHECK: &str = "no_check";

/// A function that only gives a value.
fn fixed(v: Value) -> Target {
    let run = match v {
        Value::Unit => |_: &mut Machine<'_>, _: &Native, _: &mut Vec<Value>| Ok(Value::Unit),
        _ => |_: &mut Machine<'_>, _: &Native, _: &mut Vec<Value>| Ok(Value::str("")),
    };
    let name = match v {
        Value::Unit => NO_CHECK,
        _ => "",
    };
    Target::Native(Rc::new(Native {
        run,
        name: name.into(),
        func: None,
        self_ty: Ty::ERROR,
        targs: Vec::new(),
    }))
}

fn internal<T>(what: impl Into<String>) -> Result<T, Stop> {
    Err(Stop::Fault(Fault::Internal(what.into())))
}

/// Of a concrete type: its scalar, and whether it is copied implicitly.
#[derive(Clone, Copy, Debug)]
pub struct Kind {
    scalar: Option<Scalar>,
    plain: bool,
}

impl Machine<'_> {
    pub fn target(
        &mut self,
        func: &FnRef,
        self_ty: Option<Ty>,
        targs: &[Ty],
    ) -> Result<Target, Stop> {
        let key = (func.clone(), self_ty, targs.to_vec());
        if let Some(t) = self.instances.get(&key) {
            return Ok(t.clone());
        }
        let t = self.find_target(func, self_ty, targs)?;
        self.instances.insert(key, t.clone());
        Ok(t)
    }

    fn find_target(
        &mut self,
        func: &FnRef,
        self_ty: Option<Ty>,
        targs: &[Ty],
    ) -> Result<Target, Stop> {
        let db = self.db;
        match (func, self_ty) {
            (FnRef::TraitMethod { trait_, name }, Some(ty)) => {
                let kind = pool(db).kind(ty);
                let through = match kind {
                    TyKind::Dyn(_) => called_through_dyn(db, ty, trait_, name),
                    // Two errors can be of different types.
                    TyKind::ErrorSet(_) => &**name != "eq",
                    _ => false,
                };
                if through {
                    return Ok(Target::Dynamic {
                        trait_: trait_.clone(),
                        name: name.clone(),
                        targs: targs.into(),
                    });
                }
                match self.is_checked(func) {
                    true => self.checked(func, Some(ty), targs),
                    false => self.method(ty, trait_, name, targs),
                }
            }
            (FnRef::Method { imp, name }, _) => {
                // The clauses of the trait come first.
                if let Some((of, ty, all)) = self.of_trait(*imp, name, targs)
                    && self.is_checked(&of)
                {
                    return self.checked(&of, Some(ty), &all);
                }
                self.with_checks(func, self_ty, targs)
            }
            (FnRef::Direct(of), _) => match (&**of, self_ty) {
                (FnRef::TraitMethod { trait_, name }, Some(ty)) => {
                    self.method(ty, trait_, name, targs)
                }
                (of, _) => self.function(of, self_ty, targs),
            },
            (FnRef::Why(of), Some(ty)) => {
                let FnRef::TraitMethod { trait_, name } = &**of else {
                    return self.function(func, self_ty, targs);
                };
                let n = db.get::<types::ItemSignature>(trait_).generics.len();
                let (args, own) = targs.split_at(n.min(targs.len()));
                match method_source(db, ty, trait_, args, name) {
                    Some(Source::Fn(of, mut all)) => {
                        all.extend(own);
                        let this = matches!(of, FnRef::TraitMethod { .. }).then_some(ty);
                        self.function(&FnRef::Why(Rc::new(of)), this, &all)
                    }
                    // The type of a `dyn` value isn't known here.
                    _ => Ok(fixed(Value::str(""))),
                }
            }
            (FnRef::Invariant(_), _) if self.contracts != Contracts::All => Ok(fixed(Value::Unit)),
            _ => self.with_checks(func, self_ty, targs),
        }
    }

    /// Whether the current mode checks something around a call of `func`.
    fn is_checked(&self, func: &FnRef) -> bool {
        if self.contracts == Contracts::None {
            return false;
        }
        let Some(f) = sir::declare(self.db, func) else {
            return false;
        };
        let c = sir::declare::checks(self.db, func, &f);
        match self.contracts {
            Contracts::All => c.any(),
            _ => c.requires && c.public,
        }
    }

    fn checked(&mut self, func: &FnRef, self_ty: Option<Ty>, targs: &[Ty]) -> Result<Target, Stop> {
        self.function(&FnRef::Checked(Rc::new(func.clone())), self_ty, targs)
    }

    /// `func`, with the checks that it declares itself.
    fn with_checks(
        &mut self,
        func: &FnRef,
        self_ty: Option<Ty>,
        targs: &[Ty],
    ) -> Result<Target, Stop> {
        match self.is_checked(func) {
            true => self.checked(func, self_ty, targs),
            false => self.function(func, self_ty, targs),
        }
    }

    /// The type that the `impl` block of the method `func` is for.
    fn type_of(&self, func: &FnRef, targs: &[Ty]) -> Option<Ty> {
        let FnRef::Method { imp, .. } = func else {
            return None;
        };
        let imp = types::traits::impl_at(self.db, &imp.to_ref())?;
        let names = imp.generics.iter().map(|g| g.name.clone());
        let map: Vec<(Rc<str>, Ty)> = names.zip(targs.iter().copied()).collect();
        Some(concrete_ty(self.db, imp.self_ty, None, &map))
    }

    /// The method of the trait that the method `name` of `imp` implements,
    /// with the type and the type arguments for a call of it.
    fn of_trait(
        &self,
        imp: types::ImplKey,
        name: &Rc<str>,
        targs: &[Ty],
    ) -> Option<(FnRef, Ty, Vec<Ty>)> {
        let db = self.db;
        let imp = types::traits::impl_at(db, &imp.to_ref())?;
        let trait_ = imp.trait_?;
        let names = imp.generics.iter().map(|g| g.name.clone());
        let map: Vec<(Rc<str>, Ty)> = names.zip(targs.iter().copied()).collect();
        let ty = concrete_ty(db, imp.self_ty, None, &map);
        let TyKind::Trait(item, args) = pool(db).kind(concrete_ty(db, trait_, Some(ty), &map))
        else {
            return None;
        };
        let mut all = args.to_vec();
        all.extend(targs.iter().skip(imp.generics.len()));
        let of = FnRef::TraitMethod {
            trait_: item,
            name: name.clone(),
        };
        Some((of, ty, all))
    }

    fn method(
        &mut self,
        ty: Ty,
        trait_: &ItemRef,
        name: &Rc<str>,
        targs: &[Ty],
    ) -> Result<Target, Stop> {
        let db = self.db;
        let n = db.get::<types::ItemSignature>(trait_).generics.len();
        let (args, own) = targs.split_at(n.min(targs.len()));
        let source = method_source(db, ty, trait_, args, name);
        match source {
            Some(Source::Fn(func, mut all)) => {
                all.extend(own);
                let of = matches!(func, FnRef::TraitMethod { .. }).then_some(ty);
                match of {
                    // The default body of a trait: its clauses are those
                    // of the trait.
                    Some(_) => self.function(&func, of, &all),
                    None => self.with_checks(&func, None, &all),
                }
            }
            Some(Source::Structure) => {
                if let Some(f) = glue::structural(db, trait_, name, ty) {
                    return self.generated(f, ty, trait_, name);
                }
                if &*trait_.name == "From"
                    && let [from] = args
                    && let Some(f) = glue::from_source(db, trait_, *from, ty)
                {
                    return self.generated(f, ty, trait_, name);
                }
                if ty == Ty::NEVER
                    && let Some(f) = glue::of_never(db, trait_, name, targs)
                {
                    return self.generated(f, ty, trait_, name);
                }
                if trait_.pkg != resolve::Pkg::Std {
                    let what = format!("the derive of `{}`", trait_.name);
                    return Err(Stop::Fault(Fault::Unsupported(what, None)));
                }
                let key = format!("{}.{name}", trait_.name);
                match builtin::scalar(&key) {
                    Some(run) => Ok(Target::Native(Rc::new(Native {
                        run,
                        name: key,
                        func: None,
                        self_ty: ty,
                        targs: targs.to_vec(),
                    }))),
                    None => internal(format!(
                        "no code for `{key}` of `{}`",
                        types::display(db, ty)
                    )),
                }
            }
            None => internal(format!(
                "`{}` has no `{}.{name}`",
                types::display(db, ty),
                trait_.name
            )),
        }
    }

    /// A body for a method of `ty` that calls the one of the value's own
    /// type (`sir::glue::forward`); `None` when the type doesn't have it.
    pub fn forward(
        &mut self,
        trait_: &ItemRef,
        name: &Rc<str>,
        targs: &[Ty],
        ty: Ty,
        as_dyn: Ty,
    ) -> Result<Option<Target>, Stop> {
        let db = self.db;
        if !matches!(pool(db).kind(ty), TyKind::ErrorSet(_)) {
            let n = db.get::<types::ItemSignature>(trait_).generics.len();
            let args = &targs[..n.min(targs.len())];
            if method_source(db, ty, trait_, args, name).is_none() {
                return Ok(None);
            }
        }
        match glue::forward(db, trait_, name, targs, ty, as_dyn) {
            Some(f) => self.generated(f, ty, trait_, name).map(Some),
            None => Ok(None),
        }
    }

    /// A body without a source.
    fn generated(
        &mut self,
        mut f: Function,
        ty: Ty,
        trait_: &ItemRef,
        name: &str,
    ) -> Result<Target, Stop> {
        f.span = base::source::Span::new(self.std_file(), 0, 0);
        if name == "copy" {
            // The copy keeps what the value keeps.
            f.self_caps = self.info(ty).kept.to_vec();
        }
        let f = ownck::own_generated(self.db, f).map_err(|e| {
            let of = types::display(self.db, ty);
            Stop::Fault(Fault::Internal(format!(
                "the generated `{}` for `{of}`: {e}",
                trait_.name
            )))
        })?;
        let name = format!(
            "<{} for {}>.{name}",
            trait_.name,
            types::display(self.db, ty)
        );
        let code = self.instance(&Rc::new(f), None, &[], name.into(), true)?;
        Ok(Target::Code(code))
    }

    fn std_file(&self) -> FileId {
        self.db.get::<Modules>(&Pkg::Std).modules[0].files[0]
    }

    /// A declared function: its body, or the compiler's.
    fn function(
        &mut self,
        func: &FnRef,
        self_ty: Option<Ty>,
        targs: &[Ty],
    ) -> Result<Target, Stop> {
        let db = self.db;
        let known = self.bodies.contains_key(func);
        if self.by_item
            && !known
            && db.view() == WITHOUT
            && !matches!(file_pkg(db, func), Some(Pkg::Std))
        {
            // The error may exist only in this view: the function uses what
            // a derive generates.
            let own = own_item(db, func);
            let mut found = own.iter().flat_map(|o| &o.diagnostics);
            if let Some(d) = found.find(|d| d.is_error()) {
                return Err(Stop::Fault(Fault::Comptime(Some(Box::new(d.clone())))));
            }
        }
        let Some(body) = self.body(func) else {
            return internal(format!("no body for {}", self.name(func)));
        };
        let f = match &body {
            Ok(f) => f,
            Err(u) => {
                let fault = Fault::Unsupported(u.what.clone(), Some(u.span));
                return Err(Stop::Fault(fault));
            }
        };
        if f.stage == Stage::Declared || f.builtin {
            if let FnRef::Item(item) = func.undirected()
                && types::interop::c_fn(db, item).is_some()
            {
                return Ok(Target::Native(Rc::new(Native {
                    run: builtin::c_function,
                    name: builtin::C_FUNCTION.into(),
                    func: Some(func.clone()),
                    self_ty: Ty::ERROR,
                    targs: Vec::new(),
                })));
            }
            let key = builtin::key(db, func);
            if key == "isolate" {
                return Ok(Target::Isolate);
            }
            if key == "Task.join" {
                return Ok(Target::Join);
            }
            if let Some(run) = builtin::find(&key) {
                return Ok(Target::Native(Rc::new(Native {
                    run,
                    name: key,
                    func: Some(func.clone()),
                    self_ty: self_ty.or(self.type_of(func, targs)).unwrap_or(Ty::ERROR),
                    targs: targs.to_vec(),
                })));
            }
            // `code()` of an error that doesn't write its own.
            if let FnRef::TraitMethod { trait_, name } = func
                && let Some(ty) = self_ty
                && let Some(g) = glue::structural(db, trait_, name, ty)
            {
                return self.generated(g, ty, trait_, name);
            }
            // An enum of the prelude, whose implementation follows from its
            // variants.
            if let FnRef::Method { imp, name } = func
                && let Some(imp) = types::traits::impl_at(db, &imp.to_ref())
                && let Some((trait_, _)) = types::traits::impl_trait(db, &imp)
            {
                let map: Vec<_> = f.generics.iter().map(|g| g.name.clone()).collect();
                let map: Vec<_> = map.into_iter().zip(targs.iter().copied()).collect();
                let ty = concrete_ty(db, imp.self_ty, None, &map);
                if let Some(g) = glue::structural(db, &trait_, name, ty) {
                    return self.generated(g, ty, &trait_, name);
                }
            }
            if self.by_item && !matches!(file_pkg(db, func), Some(Pkg::Std)) {
                // Its file has errors, which are reported there.
                return Err(Stop::Fault(Fault::Constant));
            }
            return Err(Stop::Fault(Fault::Unsupported(
                format!("the built-in function `{key}`"),
                None,
            )));
        }
        self.compiled(func, f, self_ty, targs)
    }

    /// The body that a built-in function has for compiled programs. The
    /// interpreter runs its own code instead.
    pub fn system_body(&mut self, func: &FnRef, targs: &[Ty]) -> Result<Option<Target>, Stop> {
        let body = self.body(func);
        let Some(Ok(f)) = &body else {
            return Ok(None);
        };
        if f.stage == Stage::Declared {
            return Ok(None);
        }
        let key = (func.clone(), None, targs.to_vec());
        if let Some(t) = self.system.get(&key) {
            return Ok(Some(t.clone()));
        }
        let t = self.compiled(func, f, None, targs)?;
        self.system.insert(key, t.clone());
        Ok(Some(t))
    }

    fn compiled(
        &mut self,
        func: &FnRef,
        f: &Rc<Function>,
        self_ty: Option<Ty>,
        targs: &[Ty],
    ) -> Result<Target, Stop> {
        let db = self.db;
        if f.stage == Stage::Raw {
            return internal(format!("{} has ownership errors", self.name(func)));
        }
        let name = self.name(func);
        // Backtraces leave out what only checks, too.
        let checks = matches!(
            func,
            FnRef::Checked(_) | FnRef::Invariant(_) | FnRef::Why(_)
        );
        let mut within = func;
        while let FnRef::Closure { parent, .. } = within {
            within = parent;
        }
        let derived = match within {
            FnRef::Method { imp, .. } => types::traits::impl_at(db, &imp.to_ref())
                .is_some_and(|i| resolve::generated::by_std(db, i.file)),
            _ => false,
        };
        let std = checks || derived || matches!(file_pkg(db, func), Some(Pkg::Std));
        let code = self.instance(f, self_ty, targs, name.into(), std)?;
        self.load_consts(&code)?;
        Ok(Target::Code(code))
    }

    /// Evaluates the module-level `val`s that `f` uses.
    pub fn load_consts(&mut self, code: &Code) -> Result<(), Stop> {
        let mut used: Vec<Rc<ItemRef>> = Vec::new();
        let mut see = |p: &Place| {
            if let Base::Item(item) = &p.base {
                used.push(item.clone());
            }
        };
        for b in code.f.blocks.iter() {
            b.insts.iter().for_each(|i| i.op.each_place(&mut see));
            if let Some(Term::Yield { place, .. }) = &b.term {
                see(place);
            }
        }
        for item in used {
            if self.const_ids.contains_key(&*item) {
                continue;
            }
            let v = const_value(self.db, &item);
            let v = match v {
                Some(v) if v.0.is_ok() => v,
                Some(v) if self.db.view() == WITHOUT => {
                    let why = v.0.as_ref().err().cloned().flatten();
                    return Err(Stop::Fault(Fault::Comptime(why)));
                }
                _ => return Err(Stop::Fault(Fault::Constant)),
            };
            self.const_ids
                .insert((*item).clone(), self.consts.len() as u32);
            self.consts.push(v);
        }
        // A `comptime` expression loads its own when it runs.
        let inner = code.closures.iter();
        let mut inner = inner.filter(|c| !matches!(c.f.id, FnRef::At { .. }));
        inner.try_for_each(|c| self.load_consts(c))
    }

    /// Which blocks can run: `if comptime` selects one of its branches.
    pub fn live_blocks(
        &mut self,
        f: &Function,
        closure: &dyn Fn(u32) -> Option<Rc<Code>>,
    ) -> Result<Vec<bool>, Stop> {
        let mut live = vec![false; f.blocks.len()];
        let mut work = vec![BlockId::from_usize(0)];
        while let Some(b) = work.pop() {
            if std::mem::replace(&mut live[b.index()], true) {
                continue;
            }
            let block = &f.blocks[b];
            if let Some(Term::Branch(v, yes, no)) = &block.term {
                let v = *v;
                let is_it = |i: &sir::Inst| {
                    i.result == Some(v) && matches!(i.op, Op::Const(sir::Const::ShowsValues))
                };
                if block.insts.iter().any(is_it) {
                    if self.has_heap() {
                        work.push(yes.block);
                    }
                    // Without a system, an interrupt shows no values.
                    if !self.has_heap() || self.bare.is_some() {
                        work.push(no.block);
                    }
                    continue;
                }
                let mut insts = block.insts.iter();
                let by = insts.find_map(|i| match i.op {
                    Op::Comptime(n) if i.result == Some(v) => Some(n),
                    _ => None,
                });
                if let Some(code) = by.and_then(closure) {
                    let yes_no = self.comptime(&code)?;
                    let on = matches!(yes_no, Value::Bool(true));
                    work.push(if on { yes.block } else { no.block });
                    continue;
                }
            }
            if let Some(t) = &block.term {
                t.each_target(&mut |b, _| work.push(b));
            }
            // Where a panic goes on.
            work.extend(block.insts.iter().filter_map(|i| i.cleanup));
        }
        Ok(live)
    }

    /// The name of a function as a backtrace shows it.
    fn name(&self, func: &FnRef) -> String {
        let pkg = file_pkg(self.db, func).unwrap_or(Pkg::Local(0));
        let name = sir::print::fn_name(self.db, func, pkg);
        let owner = file_owner(self.db, func);
        let module = owner.map(|o| resolve::imports::module_name(self.db, o.pkg, o.module, pkg));
        in_backtrace(&name, module.as_deref())
    }

    /// The body of `func` before its types are put in.
    fn body(&mut self, func: &FnRef) -> Option<ownck::Shared> {
        if let Some(b) = self.bodies.get(func) {
            return Some(b.clone());
        }
        let files = match func {
            FnRef::At { file, .. } => vec![*file],
            FnRef::Default { of, .. } if let FnRef::At { file, .. } = **of => vec![file],
            _ => {
                let (pkg, module) = home(func)?;
                let modules = self.db.get::<Modules>(&pkg);
                let m = modules.modules.get(module as usize)?;
                let written = m.files.iter().chain(&m.test_files);
                resolve::generated::with_generated(self.db, written)
            }
        };
        if self.by_item && !matches!(file_pkg(self.db, func), Some(Pkg::Std)) {
            if let Some(owned) = own_item(self.db, func) {
                for (id, body) in &owned.bodies {
                    self.bodies.insert(id.clone(), body.clone());
                }
            }
            if let Some(b) = self.bodies.get(func) {
                return Some(b.clone());
            }
            // An error in it, or no body in the source.
            let f = Ok(Rc::new(sir::declare(self.db, func)?));
            self.bodies.insert(func.clone(), f.clone());
            return Some(f);
        }
        for file in files {
            if !self.files.insert(file) {
                continue;
            }
            for (id, body) in &self.db.get::<ownck::OwnFile>(&file).bodies {
                self.bodies.insert(id.clone(), body.clone());
            }
        }
        if let Some(b) = self.bodies.get(func) {
            return Some(b.clone());
        }
        // Without a body in the source.
        let f = Ok(Rc::new(sir::declare(self.db, func)?));
        self.bodies.insert(func.clone(), f.clone());
        Some(f)
    }

    /// `f` with concrete types: a copy, unless it has them already.
    fn instance(
        &mut self,
        f: &Rc<Function>,
        self_ty: Option<Ty>,
        targs: &[Ty],
        name: Rc<str>,
        std: bool,
    ) -> Result<Rc<Code>, Stop> {
        let names = f.generics.iter().map(|g| g.name.clone());
        let map: Vec<(Rc<str>, Ty)> = names.zip(targs.iter().copied()).collect();
        let db = self.db;
        let mut put = Put {
            m: self,
            generic: !map.is_empty() || self_ty.is_some(),
            args: Args::new(db, &f.bounds, self_ty, map),
            done: FastMap::default(),
            later: Vec::new(),
        };
        put.laters(f)?;
        put.code(f, name, std)
    }

    /// What running code asks about the values of a concrete type.
    fn kind(&mut self, ty: Ty) -> Kind {
        let db = self.db;
        *self.kinds.entry(ty).or_insert_with(|| Kind {
            scalar: match pool(db).kind(ty) {
                TyKind::Scalar(s) => Some(s),
                _ => None,
            },
            plain: is_plain(db, ty, &[]),
        })
    }

    pub fn info(&mut self, ty: Ty) -> Rc<TypeInfo> {
        if let Some(i) = self.infos.get(&ty) {
            return i.clone();
        }
        // A type inside itself asks again: its values can be deep.
        let first = TypeInfo {
            works: true,
            frees: true,
            ..TypeInfo::default()
        };
        self.infos.insert(ty, Rc::new(first));
        let db = self.db;
        let kept = sir::declare::kept_caps(db, ty);
        let drop = has_drop(db, ty)
            .then(|| {
                let trait_ = types::lower::prelude_module(db, "Drop")
                    .and_then(|m| types::lower::item_in(db, Pkg::Std, m, "Drop"))?
                    .0;
                self.method(ty, &trait_, &"drop".into(), &[]).ok()
            })
            .flatten();
        let mut any = |ts: &[Ty]| ts.iter().any(|t| self.info(*t).works);
        let works = !kept.is_empty()
            || drop.is_some()
            || match pool(db).kind(ty) {
                TyKind::Tuple(ts) => any(&ts),
                TyKind::Array(t, _) => any(&[t]),
                TyKind::Dyn(_) | TyKind::ErrorSet(_) | TyKind::Fn(..) => true,
                TyKind::Adt(item, args) => {
                    let handle = matches!(
                        &*item.name,
                        "SharedPtr" | "SyncSharedPtr" | "WeakPtr" | "CheckedPtr"
                    );
                    let inside = parts(db, ty);
                    (item.pkg == Pkg::Std && handle)
                        || any(&inside)
                        || (inside.is_empty() && item.pkg == Pkg::Std && any(&args))
                }
                _ => false,
            };
        let mut any = |ts: &[Ty]| ts.iter().any(|t| self.info(*t).frees);
        let frees = works
            || match pool(db).kind(ty) {
                TyKind::Tuple(ts) => any(&ts),
                TyKind::Array(t, _) => any(&[t]),
                TyKind::Adt(item, _) => {
                    let on_heap = ["Str", "Bytes", "SinglePtr", "List", "OwnItems"];
                    (item.pkg == Pkg::Std && on_heap.contains(&&*item.name)) || any(&parts(db, ty))
                }
                _ => false,
            };
        let info = Rc::new(TypeInfo {
            works,
            frees,
            drop,
            kept,
        });
        self.infos.insert(ty, info.clone());
        info
    }
}

/// The module that `func` is declared in.
fn home(func: &FnRef) -> Option<(Pkg, u32)> {
    match func {
        FnRef::Item(i)
        | FnRef::Const(i)
        | FnRef::Invariant(i)
        | FnRef::FieldDefault { item: i, .. } => Some((i.pkg, i.module)),
        FnRef::TraitMethod { trait_, .. } => Some((trait_.pkg, trait_.module)),
        FnRef::Method { imp, .. }
        | FnRef::Subscript { imp, .. }
        | FnRef::AssocConst { imp, .. } => Some((imp.pkg, imp.module)),
        FnRef::Closure { parent, .. }
        | FnRef::Default { of: parent, .. }
        | FnRef::Checked(parent)
        | FnRef::Direct(parent)
        | FnRef::Why(parent) => home(parent),
        FnRef::At { .. } | FnRef::Layout { .. } => None,
    }
}

/// A function of the program with the last part of its module (`R1214`):
/// `~/deep/inner.f` is `inner.f`, and so is `{f at 50}`, an `f` in a function of
/// `module`. Other names stay as they are.
fn in_backtrace(name: &str, module: Option<&str>) -> String {
    if let Some(name) = name.strip_prefix("~.") {
        return name.to_string();
    }
    if let Some((module, name)) = name.strip_prefix("~/").and_then(|n| n.split_once('.')) {
        let last = module.rsplit('/').next().unwrap_or(module);
        return format!("{last}.{name}");
    }
    if let Some((of, rest)) = name.strip_prefix('{').and_then(|n| n.split_once('}'))
        && let Some((of, node)) = of.split_once(" at ")
        && node.bytes().all(|b| b.is_ascii_digit())
        && let Some(module) = module
    {
        return in_backtrace(&format!("{module}.{of}{rest}"), None);
    }
    name.to_string()
}

/// The package that declares `func`.
fn file_pkg(db: &db::Db, func: &FnRef) -> Option<Pkg> {
    file_owner(db, func)
        .map(|o| o.pkg)
        .or_else(|| home(func).map(|h| h.0))
}

/// The module of a function that has only a place to be found by: a derive, or
/// one in another function.
fn file_owner(db: &db::Db, func: &FnRef) -> Option<resolve::Owner> {
    match func {
        FnRef::At { file, .. } => types::Lower::new(db, *file).scope.owner,
        FnRef::Closure { parent, .. }
        | FnRef::Default { of: parent, .. }
        | FnRef::Checked(parent)
        | FnRef::Direct(parent)
        | FnRef::Why(parent) => file_owner(db, parent),
        _ => None,
    }
}

/// Puts concrete types in a body.
struct Put<'m, 'a> {
    m: &'m mut Machine<'a>,
    generic: bool,
    args: Args,
    done: FastMap<Ty, Ty>,
    /// The arguments of `comptime` parameters that were computed.
    later: Vec<(Ty, Ty)>,
}

impl Put<'_, '_> {
    fn ty(&mut self, ty: Ty) -> Ty {
        if !self.generic {
            return ty;
        }
        if let Some(t) = self.done.get(&ty) {
            return *t;
        }
        let mut of = ty;
        if !self.later.is_empty() {
            let known = &self.later;
            of = pool(self.m.db).map_later(ty, &mut |t| {
                known.iter().find(|v| v.0 == t).map_or(t, |v| v.1)
            });
        }
        let t = self.args.concrete(self.m.db, of);
        self.done.insert(ty, t);
        t
    }

    fn code(&mut self, f: &Rc<Function>, name: Rc<str>, std: bool) -> Result<Rc<Code>, Stop> {
        let db = self.m.db;
        let mut closures = Vec::new();
        for (i, c) in f.closures.iter().enumerate() {
            let name = match c.id {
                FnRef::At { .. } => format!("{name}.{{comptime {i}}}"),
                _ => format!("{name}.{{closure {i}}}"),
            };
            closures.push(self.code(c, name.into(), std)?);
        }
        let mut sets = FastMap::default();
        self.sets(f, &mut sets);
        let mut given = FastMap::default();
        for i in f.blocks.iter().flat_map(|b| &b.insts) {
            if let (Op::Const(Const::Of(t)), Some(r)) = (&i.op, i.result) {
                let t = self.ty(*t);
                let v = match pool(db).kind(t) {
                    TyKind::Value(v) => from_const(&v),
                    _ => Value::Type(t),
                };
                given.insert(r.index() as u32, v);
            }
        }
        let out = match self.generic {
            true => Rc::new(self.replaced(f)),
            false => f.clone(),
        };
        let kinds: Vec<Kind> = out.values.iter().map(|v| self.m.kind(v.ty)).collect();
        Ok(Rc::new(Code {
            value: OnceCell::new(),
            given,
            scalars: kinds.iter().map(|k| k.scalar).collect(),
            plain: kinds.iter().map(|k| k.plain).collect(),
            targets: OnceCell::new(),
            sets,
            f: out,
            closures,
            name,
            std,
        }))
    }

    /// A copy of `f` with the concrete types, without its closures.
    fn replaced(&mut self, f: &Function) -> Function {
        let mut out = Function {
            chained: false,
            closures: Vec::new(),
            ..f.clone()
        };
        out.result = self.ty(f.result);
        out.fails = self.ty(f.fails);
        out.locals.iter_mut().for_each(|l| l.ty = self.ty(l.ty));
        out.values.iter_mut().for_each(|v| v.ty = self.ty(v.ty));
        for i in out.blocks.iter_mut().flat_map(|b| &mut b.insts) {
            if let Op::Call(c, _) | Op::Project { callee: c, .. } = i.op.inner_mut()
                && let Callee::Fn { self_ty, targs, .. } = &mut **c
            {
                *self_ty = self_ty.map(|t| self.ty(t));
                targs.iter_mut().for_each(|t| *t = self.ty(*t));
            }
            if let Op::Call(_, args) | Op::Project { args, .. } = i.op.inner_mut() {
                for a in args {
                    if let Arg::ReadAs(_, t) = a {
                        *t = self.ty(*t);
                    }
                }
            }
        }
        out
    }

    /// Computes the `comptime` expressions of `f` and its closures whose
    /// values are part of a type: arguments of `comptime` parameters, and
    /// lengths.
    fn laters(&mut self, f: &Function) -> Result<(), Stop> {
        let mut needed = Vec::new();
        mentioned(&pool(self.m.db), f, &mut needed);
        match needed.is_empty() {
            true => Ok(()),
            false => self.compute(f, &needed),
        }
    }

    fn compute(&mut self, f: &Function, needed: &[Ty]) -> Result<(), Stop> {
        let db = self.m.db;
        let mut closures = Vec::new();
        for c in &f.closures {
            let is_comptime = matches!(c.id, FnRef::At { .. });
            if is_comptime {
                self.laters(c)?;
            }
            closures.push(match is_comptime {
                true => Some(self.code(c, "comptime".into(), false)?),
                false => None,
            });
        }
        // A branch that isn't selected computes nothing.
        let of = |n: u32| closures[n as usize].clone();
        let live = self.m.live_blocks(f, &of)?;
        let blocks = f.blocks.iter().zip(live).filter(|b| b.1);
        for i in blocks.flat_map(|(b, _)| &b.insts) {
            match &i.op {
                Op::MakeClosure(n, _) | Op::Spawn { body: n, .. } => {
                    self.compute(&f.closures[*n as usize], needed)?
                }
                Op::Comptime(n) => {
                    let id = f.closures[*n as usize].id.clone();
                    let t = pool(db).intern(TyKind::Later(id));
                    let Some(code) = of(*n).filter(|_| needed.contains(&t)) else {
                        continue;
                    };
                    let v = self.m.comptime(&code)?;
                    let Some(v) = to_const(db, &v, code.f.result) else {
                        return internal("the value of a `comptime` argument");
                    };
                    self.later.push((t, pool(db).intern(TyKind::Value(v))));
                    self.generic = true;
                    self.done.clear();
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// The members of each error set that is taken apart, in the order that
    /// the body was written for.
    fn sets(&mut self, f: &Function, out: &mut FastMap<u32, Vec<Ty>>) {
        let db = self.m.db;
        let members = |ty: Ty| match pool(db).kind(ty) {
            TyKind::ErrorSet(ts) => Some(ts),
            _ => None,
        };
        for b in f.blocks.iter() {
            if let Some(Term::SwitchVariant { value, .. }) = &b.term
                && let Some(ts) = members(f.values[*value].ty)
            {
                let ts = ts.iter().map(|t| self.ty(*t)).collect();
                out.insert(value.index() as u32, ts);
            }
            for i in &b.insts {
                if let (Op::Tag(p), Some(r)) = (&i.op, i.result)
                    && let Some(ts) = sir::verify::place_ty(db, f, p).ok().and_then(members)
                {
                    let ts = ts.iter().map(|t| self.ty(*t)).collect();
                    out.insert(r.index() as u32, ts);
                }
            }
        }
    }
}

/// The values still to be computed that the types of `f` mention.
fn mentioned(pool: &TyPool, f: &Function, out: &mut Vec<Ty>) {
    let mut see = |ty: Ty| {
        pool.map_later(ty, &mut |t| {
            if matches!(pool.kind(t), TyKind::Later(FnRef::At { .. })) {
                out.push(t);
            }
            t
        });
    };
    f.values.iter().for_each(|v| see(v.ty));
    f.locals.iter().for_each(|l| see(l.ty));
    for i in f.blocks.iter().flat_map(|b| &b.insts) {
        if let Some((_, _, targs)) = crate::constant::callee(&i.op) {
            targs.iter().for_each(|t| see(*t));
        }
    }
    for c in &f.closures {
        mentioned(pool, c, out);
    }
}

/// The member of a set that an error of type `ty` is, by position. `dyn
/// Error` takes what no other member does.
pub fn member_of(m: &Machine<'_>, set: &[Ty], ty: Ty) -> Option<usize> {
    let pool = pool(m.db);
    let exact = set.iter().position(|t| match pool.kind(*t) {
        TyKind::ErrorSet(ts) => ts.contains(&ty),
        _ => *t == ty,
    });
    exact.or_else(|| {
        set.iter()
            .position(|t| matches!(pool.kind(*t), TyKind::Dyn(_)))
    })
}

/// An error of the type `from` as an error set or a `dyn Error`. In a set,
/// an error that was a `dyn Error` stays one, so its type isn't known there.
pub fn error_as(m: &Machine<'_>, from: Ty, to: Ty, v: Value) -> Value {
    let pool = pool(m.db);
    let is_dyn = |t| matches!(pool.kind(t), TyKind::Dyn(_));
    match (pool.kind(to), v) {
        (TyKind::ErrorSet(_), v) if is_dyn(from) => Value::Dyn(from, Box::new(v)),
        (TyKind::Dyn(_), Value::Dyn(t, v)) if is_dyn(t) => *v,
        (TyKind::ErrorSet(_) | TyKind::Dyn(_), v) => as_error(from, v),
        (_, v) => v,
    }
}

/// The value of a `dyn` for a type that isn't one yet.
pub fn as_error(ty: Ty, v: Value) -> Value {
    match v {
        Value::Dyn(..) => v,
        v => Value::Dyn(ty, Box::new(v)),
    }
}
