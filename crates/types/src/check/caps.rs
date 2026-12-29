//! Capabilities: `with` clauses and `using` blocks
//! (`https://github.com/tsootr/reference/blob/main/capabilities.md`).

use super::facts::Def;
use super::{Checker, expr};
use crate::lower::{Expect, std_capability};
use crate::ty::{ItemRef, Ty, TyKind};
use base::diag::{Diagnostic, codes};
use base::source::Span;
use resolve::{Binding, Pkg};
use syntax::{Node, SyntaxKind as K};

/// Who holds the capabilities of a body, for messages.
#[derive(Clone, Debug)]
pub(crate) enum CapOwner {
    /// A function or method: the help suggests its `with` clause.
    Fn(std::rc::Rc<str>),
    /// A method of a trait `impl`: the help suggests its `with` clause.
    Method {
        name: std::rc::Rc<str>,
        /// The trait and the type.
        of: (Ty, Ty),
        receiver: bool,
    },
    /// A test: the help suggests `using`.
    Test,
    /// Code that runs during compilation, which has none.
    Comptime,
    /// A contract or a clause, which may not use any (`E1701`).
    Contract(std::rc::Rc<str>),
}

/// The trait `impl` that a method is in.
#[derive(Clone, Debug)]
pub(crate) struct InImpl {
    /// Its `with` clause.
    pub caps: Vec<ItemRef>,
    /// The trait and the type.
    pub of: (Ty, Ty),
}

impl Checker<'_> {
    /// Every standard capability: those of the statements of a documentation
    /// example.
    pub(crate) fn std_caps(&self) -> Vec<ItemRef> {
        crate::lower::std_capabilities(self.db)
    }

    /// Requires the capabilities of `sig` for a call of it (`E1001`). `main`
    /// has many, so one error is about all of them.
    pub(crate) fn need_caps(&mut self, sig: &crate::FnSig, span: Span, callee: &str) {
        let missing = |c: &&ItemRef| !self.caps.contains(c);
        let missing: Vec<ItemRef> = sig.caps.iter().filter(missing).cloned().collect();
        if callee != "main" || missing.len() < 2 || matches!(self.cap_owner, CapOwner::Contract(_))
        {
            for cap in &sig.caps {
                self.need_cap(cap, span, callee);
            }
            return;
        }
        let names: Vec<String> = missing.iter().map(|c| format!("`{}`", c.name)).collect();
        let d = Diagnostic::error(codes::E1001, span, "`main` requires all it holds")
            .secondary(span, format!("missing here: {}", names.join(", ")))
            .help("move what both need into a function with a smaller `with` clause");
        self.push(d);
    }

    /// Naming `SystemFs` requires the `Fs` of the system: a `with` clause
    /// isn't enough, because the caller may provide another one (`E1001`).
    fn needs_real(&mut self, item: &ItemRef, span: Span) {
        let Some(cap) = crate::lower::system_capability(self.db, item) else {
            return;
        };
        let of_std = self.lower.scope.owner.is_some_and(|o| o.pkg == Pkg::Std);
        let runs = !matches!(self.cap_owner, CapOwner::Comptime | CapOwner::Contract(_));
        // The clock of a test is virtual, also for the functions beside it.
        let in_test = || {
            self.lower.scope.owner.is_some_and(|o| {
                let modules = self.db.get::<resolve::Modules>(&o.pkg);
                o.test || modules.modules[o.module as usize].is_outside()
            })
        };
        let virtual_clock = &*cap.name == "Clock" && in_test();
        if of_std || runs && (virtual_clock || self.real.contains(&cap)) {
            return;
        }
        let who = match &self.cap_owner {
            CapOwner::Fn(name) | CapOwner::Method { name, .. } => format!("`{name}`"),
            CapOwner::Test => "this test".into(),
            CapOwner::Comptime => "code that runs during compilation".into(),
            CapOwner::Contract(name) => name.to_string(),
        };
        let (name, cap) = (&item.name, &cap.name);
        let (msg, help) = if self.is_main && runs {
            (
                format!("{who} can't use `{name}`: its `with` clause doesn't name `{cap}`"),
                format!("add `{cap}` to the clause"),
            )
        } else {
            (
                format!(
                    "{who} can't use `{name}`: only `main` and `@integration` tests hold the real `{cap}`"
                ),
                match &self.cap_owner {
                    CapOwner::Comptime => "compute the value while the program runs".into(),
                    CapOwner::Test => format!("provide a fake with `using {cap} = … {{ … }}`"),
                    _ => format!("call `{cap}`, which is what the caller provides"),
                },
            )
        };
        self.push(Diagnostic::error(codes::E1001, span, msg).help(help));
    }

    /// Requires capability `cap` for a call of `callee` (`E1001`).
    pub(crate) fn need_cap(&mut self, cap: &ItemRef, span: Span, callee: &str) {
        if self.caps.contains(cap) {
            return;
        }
        let (title, uses) = match &self.cap_owner {
            CapOwner::Fn(name) | CapOwner::Method { name, .. } => (
                format!("`{name}` requires capability `{}`", cap.name),
                format!("`{callee}` uses `{}`", cap.name),
            ),
            CapOwner::Test => (
                format!("this test requires capability `{}`", cap.name),
                format!("`{callee}` uses `{}`", cap.name),
            ),
            CapOwner::Comptime => (
                format!("code that runs during compilation has no `{}`", cap.name),
                format!("`{callee}` uses `{}`", cap.name),
            ),
            CapOwner::Contract(name) => {
                let msg = format!(
                    "{name} calls `{callee}`, which requires capability `{}`",
                    cap.name
                );
                self.push(Diagnostic::error(codes::E1701, span, msg));
                return;
            }
        };
        let d = Diagnostic::error(codes::E1001, span, title)
            .secondary(span, uses)
            .help(self.cap_help(cap));
        self.push(d);
    }

    /// Creating a value of `ty` requires the capabilities that its `impl`
    /// blocks name (`E1001`), and type arguments that meet the bounds of the
    /// type (`E0604`).
    pub(crate) fn creates(&mut self, ty: Ty, span: Span) {
        let TyKind::Adt(item, args) = self.kind(ty) else {
            return;
        };
        self.meets_own_bounds(&item, &args, span);
        self.needs_real(&item, span);
        let caps = self.db.get::<crate::traits::CapturedCaps>(&item);
        let held = |c: &&ItemRef| self.caps.contains(c);
        let missing: Vec<&ItemRef> = caps.iter().filter(|c| !held(c)).collect();
        for cap in missing {
            let what = format!("creating `{}`", item.name);
            if let CapOwner::Contract(name) = &self.cap_owner {
                let msg = format!(
                    "{name} creates `{}`, which requires capability `{}`",
                    item.name, cap.name
                );
                self.push(Diagnostic::error(codes::E1701, span, msg));
                continue;
            }
            let msg = format!("{what} requires capability `{}`", cap.name);
            let mut d = Diagnostic::error(codes::E1001, span, msg);
            if let Some(at) = crate::traits::captured_at(self.db, &item, cap) {
                d = d.secondary(
                    at,
                    format!(
                        "a `{}` keeps the `{}` it is created with",
                        item.name, cap.name
                    ),
                );
            }
            let d = d.help(self.cap_help(cap));
            self.push(d);
        }
    }

    fn meets_own_bounds(&mut self, item: &ItemRef, args: &[Ty], span: Span) {
        let sig = self.db.get::<crate::ItemSignature>(item);
        let names = sig.generics.iter().map(|g| g.name.clone());
        let map: Vec<(std::rc::Rc<str>, Ty)> = names.zip(args.iter().copied()).collect();
        let mut all = Vec::new();
        for (g, (_, arg)) in sig.generics.iter().zip(&map).filter(|(g, _)| !g.length) {
            all.extend(g.bounds.iter().map(|b| (*arg, *b)));
        }
        for (t, bounds) in &sig.wheres {
            let t = crate::lower::subst(&self.infer.pool, *t, &map);
            all.extend(bounds.iter().map(|b| (t, *b)));
        }
        for (t, b) in all {
            let b = crate::lower::subst(&self.infer.pool, b, &map);
            let shown = crate::display(self.db, self.infer.resolve(b));
            let note = format!("`{}` requires `{shown}`", item.name);
            self.require(t, b, span, Some(note));
        }
    }

    /// Where the code being checked can get `cap` from.
    fn cap_help(&self, cap: &ItemRef) -> String {
        let using = format!("provide it with `using {} = … {{ … }}`", cap.name);
        match &self.cap_owner {
            CapOwner::Comptime => "compute the value while the program runs".to_string(),
            CapOwner::Fn(name) if &**name == "subscript" => {
                format!("a `subscript` can't have a `with` clause: do this in a method, or {using}")
            }
            // The default of a field has no signature.
            CapOwner::Fn(name) if &**name == "this value" => {
                "give the value where it is used, instead of here".to_string()
            }
            CapOwner::Fn(name) => {
                format!("add `with {}` to the signature of `{name}`", cap.name)
            }
            CapOwner::Method {
                of, receiver: true, ..
            } if matches!(self.kind(of.1), TyKind::Adt(ref i, _)
                    if self.lower.scope.owner.is_some_and(|o| (o.pkg, o.module) == (i.pkg, i.module))) =>
            {
                let head = crate::traits::impl_head(self.db, Some(of.0), of.1);
                format!("write `{head} with {} {{ … }}`", cap.name)
            }
            _ => using,
        }
    }

    /// `log.info(…)`: a function of a lowercase module alias requires its
    /// capability, unless a name of the file or a local hides the alias.
    pub(crate) fn alias_call(&mut self, callee: Node, span: Span) {
        if callee.kind() != K::FIELD_EXPR {
            return;
        }
        let Some(base) = expr::exprs(callee).first().copied() else {
            return;
        };
        if base.kind() != K::NAME_REF {
            return;
        }
        let name = base.text().trim().to_string();
        let Some((_, cap)) = crate::builtins::CAPABILITY_ALIASES
            .iter()
            .find(|(a, _)| *a == name)
        else {
            return;
        };
        // The functions of a module that exists say what they require.
        if crate::lower::alias(self.db, &name).is_some()
            || self.lookup_local(&name).is_some()
            || !matches!(self.lower.scope.lookup(&name), Some(Binding::Prelude))
        {
            return;
        }
        let cap = std_capability(self.db, cap);
        let callee_text = callee.text().trim().to_string();
        self.need_cap(&cap, span, &callee_text);
    }

    /// `using C = expr, D = expr { block }`: each value implements its
    /// capability, and the block holds them.
    pub(crate) fn using_expr(&mut self, node: Node, expected: Option<Ty>) -> Ty {
        let mut added = Vec::new();
        for b in node.child_nodes().filter(|n| n.kind() == K::USING_BINDING) {
            let Some(t) = b
                .child_nodes()
                .find(|n| crate::lower::is_type_node(n.kind()))
            else {
                continue;
            };
            let trait_ = self.lower.lower(t, Expect::Bound);
            let value = expr::exprs(b).into_iter().last();
            // The value may use the implementation provided outside.
            let vt = value.map_or(Ty::ERROR, |v| self.expr(v, None));
            let TyKind::Trait(item, _) = self.kind(trait_) else {
                if trait_ != Ty::ERROR {
                    let msg = format!("{} isn't a capability", self.show(trait_));
                    self.err(codes::E0124, self.span(t), msg);
                }
                continue;
            };
            if !self.lower.is_capability(&item, t) {
                continue;
            }
            if added.contains(&item) {
                let msg = format!("`{}` is provided twice", item.name);
                let d = Diagnostic::error(codes::E0203, self.span(t), msg);
                self.push(d.help("the second one would hide the first one: remove one of them"));
                continue;
            }
            let all = item.pkg == Pkg::Std && &*item.name == "Std";
            let cap = (!all).then(|| item.clone());
            self.note_def(b, Def::Capability(cap));
            if all {
                let msg = "`Std` stands for every standard capability, and no value implements it";
                let d = Diagnostic::error(codes::E0124, self.span(t), msg);
                self.push(d.help("name each one: `using Stdio = …, Fs = … { … }`"));
            }
            if !(item.pkg == Pkg::Std && &*item.name == "Std")
                && let Some(v) = value
                && !self.unknown(vt)
            {
                let note = format!(
                    "`using {}` requires an implementation of `{}`",
                    item.name, item.name
                );
                self.require(vt, trait_, self.span(v), Some(note));
            }
            added.push(item);
        }
        let n = self.caps.len();
        for item in added {
            if item.pkg == Pkg::Std && &*item.name == "Std" {
                let all = self.std_caps();
                self.caps.extend(all);
            } else {
                self.caps.push(item);
            }
        }
        let t = match node.child_nodes().find(|n| n.kind() == K::BLOCK) {
            Some(b) => self.block(b, expected),
            None => Ty::ERROR,
        };
        self.caps.truncate(n);
        t
    }
}
