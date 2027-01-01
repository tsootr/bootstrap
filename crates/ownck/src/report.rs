//! The messages of the pass, in the terms of the program.

use crate::body::Body;
use crate::functions::Doubt;
use crate::last_use::Later;
use crate::paths::{Fixed, ty_of};
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::Db;
use resolve::ParseFile;
use sir::{Base, FnRef, LocalId, Place, Proj};
use std::collections::HashSet;
use syntax::{Node, SyntaxKind as K};
use types::shape::NotSend;
use types::{Convention, Ty, TyKind, display, pool};

#[derive(Debug)]
pub struct Report {
    file: FileId,
    pub found: Vec<Diagnostic>,
    /// How many errors came up, with those that were reported before.
    pub count: usize,
    /// The actions of a `defer` are in the code several times, and so are
    /// the clauses of a contract.
    seen: HashSet<(Span, &'static str)>,
}

/// The syntax a span stands for.
struct Written {
    span: Span,
    /// What a copy needs before it: `T { name }` needs the name of the
    /// field, and `fn[name]()` that of the captured variable.
    before: String,
    /// Whether the span is that of the name.
    found: bool,
}

impl Report {
    pub fn new(file: FileId) -> Report {
        Report {
            file,
            found: Vec::new(),
            count: 0,
            seen: HashSet::new(),
        }
    }

    fn add(&mut self, d: Diagnostic, kind: &'static str) {
        self.count += 1;
        let span = d
            .primary
            .as_ref()
            .map_or(Span::new(self.file, 0, 0), |l| l.span);
        if self.seen.insert((span, kind)) {
            self.found.push(d);
        }
    }

    /// The line of the start of `span`, counted from 1.
    fn line(&self, b: &Body, span: Span) -> usize {
        // Generated code is shown in the derive.
        let span = resolve::generated::origin(b.kinds.db, span);
        let parsed = b.kinds.db.get::<ParseFile>(&span.file);
        parsed.parse.text()[..span.lo as usize]
            .matches('\n')
            .count()
            + 1
    }

    /// Whether `ty` has `.copy()`.
    fn can_copy(&self, b: &Body, ty: Ty) -> bool {
        types::shape::implements(b.kinds.db, self.file, b.kinds.bounds(), ty, "Copy")
    }

    /// Where the place `name` is written inside `span`.
    fn written(&self, db: &Db, name: &str, span: Span) -> Written {
        self.written_besides(db, name, span, None)
            .unwrap_or(Written {
                span,
                before: String::new(),
                found: false,
            })
    }

    /// Whether the body is a closure that isn't written as one, such as the
    /// block of a test with a table.
    fn in_braces(&self, b: &Body) -> bool {
        let parsed = b.kinds.db.get::<ParseFile>(&self.file);
        let text = parsed.parse.text().get(b.f.span.lo as usize..);
        text.is_some_and(|t| t.starts_with('{'))
    }

    /// Like [`written`](Self::written), but not inside `skip`. A name outside
    /// of the closures in `span` comes first: they run later.
    fn written_besides(
        &self,
        db: &Db,
        name: &str,
        span: Span,
        skip: Option<Span>,
    ) -> Option<Written> {
        let parsed = db.get::<ParseFile>(&self.file);
        let first = name.split(['.', '[']).next().unwrap_or(name);
        let find = |in_closures| {
            let mut s = Search {
                span,
                skip,
                in_closures,
                first,
                full: name,
                best: None,
            };
            s.visit(parsed.parse.root());
            s.best
        };
        find(false)
            .or_else(|| find(true))
            .map(|(lo, hi, before)| Written {
                span: Span::new(self.file, lo, hi),
                before,
                found: true,
            })
    }

    /// Adds the advice to copy, with the edit that does it.
    fn copy(&self, d: Diagnostic, name: &str, at: &Written, more: &str) -> Diagnostic {
        let text = format!("{}{name}.copy()", at.before);
        let d = d.help(format!("write `{text}`{more}"));
        // Without the name in the source, the span is that of more code.
        if name.contains(['[', ' ']) || !at.found {
            return d;
        }
        d.fix(format!("copy `{name}`"), at.span, text)
    }

    /// The advice for a closure that only reads one field of `name`, whose
    /// type is `ty`: to read it before the closure at `span`.
    fn read_before(&self, b: &Body, (name, ty): (&str, Ty), span: Span) -> Option<String> {
        let path = self.only_field(b, name, ty, span)?;
        let field = path.rsplit('.').next()?;
        let field = match field.starts_with(|c: char| c.is_ascii_digit()) {
            true => "part",
            false => field,
        };
        Some(format!(
            "the closure only reads `{path}`: write `val {field} = {path};` before it, and use `{field}` inside"
        ))
    }

    /// `name.field`, if the closure at `span` uses nothing else of the
    /// variable `name`, whose type is `ty`, and the field is copied
    /// implicitly.
    fn only_field(&self, b: &Body, name: &str, ty: Ty, span: Span) -> Option<String> {
        let db = b.kinds.db;
        let parsed = db.get::<ParseFile>(&self.file);
        let closure = closure_at(parsed.parse.root(), span)?;
        let mut field = None;
        if !same_field(closure, name, &mut field) {
            return None;
        }
        let field = field?;
        let fields = types::shape::fields(db, ty)?;
        let (_, t) = fields.iter().find(|(n, _)| **n == *field)?;
        types::shape::is_plain(db, *t, b.kinds.bounds()).then(|| format!("{name}.{field}"))
    }

    /// The advice for a place that a pattern with `mut` takes apart, as in
    /// `self.next is some(mut n)`: to lend it, so that the change is in the
    /// place itself.
    fn lend_to_pattern(&self, d: Diagnostic, b: &Body, p: &Place, at: Span) -> Option<Diagnostic> {
        let Base::Local(l) = p.base else { return None };
        let l = &b.f.locals[l];
        if !l.mutable && l.param != Some(Convention::Mut) {
            return None;
        }
        let name = show(b, p);
        let parsed = b.kinds.db.get::<ParseFile>(&self.file);
        let (lo, hi) = changed_by_pattern(parsed.parse.root(), &name, at)?;
        let text = format!("&{name}");
        Some(
            d.help(format!("write `{text}` to change the value in its place"))
                .fix(format!("lend `{name}`"), Span::new(self.file, lo, hi), text),
        )
    }

    // ---- Moves --------------------------------------------------------------

    /// `p` is given away at `at`, and used again at `later`.
    pub fn used_after(&mut self, b: &Body, p: &Place, at: Span, later: Option<Later>) {
        let name = show(b, p);
        let ty = ty_of(b.kinds, &b.f, p);
        let here = self.written(b.kinds.db, &name, at);
        let root = root_name(b, p);
        // A call that lends `p` runs after its other arguments, also after
        // those written behind it.
        let lent = later
            .filter(|l| l.call && l.span != at && l.span.lo <= at.lo && at.hi <= l.span.hi)
            .and_then(|l| self.written_besides(b.kinds.db, &root, l.span, Some(here.span)));
        if let Some(lent) = lent {
            return self.taken_and_lent(b, (&name, ty), &here, lent.span);
        }
        let later = later.map(|l| l.span);
        let next = later.map_or(at, |s| self.written(b.kinds.db, &root, s).span);
        let again = next == here.span || later == Some(at);
        if self.can_copy(b, ty) {
            let message = match again {
                true => format!("`{name}` is used again in the next pass of the loop"),
                false => format!("`{name}` is used later (line {})", self.line(b, next)),
            };
            let mut d = Diagnostic::error(codes::E0302, here.span, message);
            if !again {
                d = d
                    .label("this use needs to own the value")
                    .secondary(next, "used here");
            }
            let d = match self.lend_to_pattern(d.clone(), b, p, at) {
                Some(d) => return self.add(d, "E0302"),
                None => d,
            };
            let more = " to keep an independent copy";
            let d = match self.read_before(b, (&name, ty), at) {
                Some(advice) => d.help(advice),
                None => self.copy(d, &name, &here, more),
            };
            return self.add(d, "E0302");
        }
        let d = if again {
            Diagnostic::error(
                codes::E0301,
                here.span,
                format!("`{name}` was moved in the previous pass of the loop"),
            )
        } else {
            let line = self.line(b, here.span);
            Diagnostic::error(
                codes::E0301,
                next,
                format!("`{name}` was moved on line {line}"),
            )
            .label("used here")
            .secondary(here.span, "moved here")
        };
        if let Some(d) = self.lend_to_pattern(d.clone(), b, p, at) {
            return self.add(d, "E0301");
        }
        let d = match self.read_before(b, (&name, ty), at) {
            Some(advice) => d.help(advice),
            None => d,
        };
        self.add(d, "E0301");
    }

    /// One call takes `name` in `here`, and borrows it at `lent`.
    fn taken_and_lent(&mut self, b: &Body, (name, ty): (&str, Ty), here: &Written, lent: Span) {
        if self.can_copy(b, ty) {
            let message = format!("`{name}` is also lent to this call");
            let d = Diagnostic::error(codes::E0302, here.span, message)
                .label("this use needs to own the value")
                .secondary(lent, "lent here");
            let d = self.copy(d, name, here, " to keep an independent copy");
            return self.add(d, "E0302");
        }
        let message = format!("`{name}` is moved and lent in the same call");
        let d = Diagnostic::error(codes::E0301, here.span, message)
            .label("moved here")
            .secondary(lent, "lent here");
        self.add(d, "E0301");
    }

    /// The function took the `own` parameter `p`, which an `ensures` clause
    /// uses at `at`.
    pub fn given_to_function(&mut self, b: &Body, p: &Place, at: Span) {
        let name = show(b, p);
        let here = self.written(b.kinds.db, &name, at);
        let d = Diagnostic::error(
            codes::E0301,
            here.span,
            format!("the function took `{name}`, so an `ensures` clause can't use it"),
        )
        .help(format!(
            "compute what the clause needs when the function is entered: `old({name}.…)`"
        ));
        self.add(d, "E0301");
    }

    /// `p` can't be moved, because the function doesn't own it.
    pub fn not_the_owner(&mut self, b: &Body, p: &Place, why: &Fixed, at: Span) {
        let (name, root) = (show(b, p), root_name(b, p));
        let ty = ty_of(b.kinds, &b.f, p);
        let here = self.written(b.kinds.db, &name, at);
        let message = match why {
            Fixed::Element => match name.rfind('[') {
                Some(i) => format!("cannot move an element out of `{}`", &name[..i]),
                None => format!("cannot move out of `{root}`: it is borrowed"),
            },
            Fixed::Borrowed => format!("cannot move out of `{root}`: it is borrowed"),
            Fixed::Captured if self.in_braces(b) => {
                format!("cannot move out of `{root}`: this block only borrows it")
            }
            Fixed::Captured => format!("cannot move out of `{root}`: the closure captured it"),
            Fixed::Module => format!("cannot move out of `{root}`: it is a module-level `val`"),
            Fixed::Wrapped(wrapper, ty) => {
                let wrapper = show(b, wrapper);
                let what = match wrapper == name {
                    true => "the value".to_string(),
                    false => format!("`{name}`"),
                };
                let kind = match display(b.kinds.db, *ty) {
                    t if t.starts_with("SinglePtr") => "a `SinglePtr`",
                    t if t.starts_with("SharedPtr") => "a `SharedPtr`",
                    _ => "a `SyncSharedPtr`",
                };
                format!("cannot move {what} out of `{wrapper}`, which is {kind}")
            }
            Fixed::Drops(ty) => {
                let ty = display(b.kinds.db, *ty);
                format!("cannot move `{name}` out of `{ty}`, which implements `Drop`")
            }
        };
        let owned = match p.base {
            // A condition takes nothing.
            Base::Local(l) if b.f.locals[l].param == Some(Convention::Read) && !in_condition(b) => {
                format!("declare the parameter as `own {root}`")
            }
            _ => String::new(),
        };
        let own = (*why == Fixed::Borrowed && !owned.is_empty()).then_some(owned);
        let mut d = Diagnostic::error(codes::E0303, here.span, message);
        if let Some(advice) = self.read_before(b, (&name, ty), at) {
            d = d.help(advice);
        } else if self.can_copy(b, ty) {
            let more = own.map_or(String::new(), |o| format!(", or {o}"));
            d = self.copy(d, &name, &here, &more);
        } else if let Some(o) = own {
            d = d.help(o);
        }
        if let Fixed::Wrapped(wrapper, ty) = why
            && matches!(pool(b.kinds.db).kind(*ty), TyKind::Adt(i, _) if &*i.name == "SinglePtr")
        {
            let wrapper = show(b, wrapper);
            d = d.help(format!(
                "`{wrapper}.into_inner()` takes the whole value out of the box"
            ));
        }
        self.add(d, "E0303");
    }

    /// The `mut` parameter is moved out of, and has no new value where
    /// `end` is: the end of the function, or something that may panic.
    pub fn not_given_back(&mut self, b: &Body, p: &Place, at: Span, panics: Option<Span>) {
        let (name, root) = (show(b, p), root_name(b, p));
        let here = self.written(b.kinds.db, &name, at);
        let message = format!("cannot move out of `{root}`: it is borrowed");
        let mut d = Diagnostic::error(codes::E0303, here.span, message);
        if let Some(d) = self.lend_to_pattern(d.clone(), b, p, at) {
            return self.add(d, "E0303");
        }
        d = match panics {
            Some(s) => d.secondary(s, "this may panic").help(format!(
                "give `{name}` a new value before anything that can panic"
            )),
            None => d.help(format!(
                "give `{name}` a new value before the function ends"
            )),
        };
        if self.can_copy(b, ty_of(b.kinds, &b.f, p)) {
            d = self.copy(d, &name, &here, "");
        }
        self.add(d, "E0303");
    }

    /// An escaping closure changes `l`.
    pub fn outlives(&mut self, b: &Body, l: LocalId, at: Span) {
        let name = local_name(b, l);
        let here = self.written(b.kinds.db, &name, at);
        let (why, help) = match b.f.chained {
            true => (
                "the chain runs this closure later",
                "write a `for` loop, or combine the values with `fold`",
            ),
            false => (
                "this closure outlives the call",
                "return the value from the closure, or share it with `SharedPtr<CheckedPtr<T>>`",
            ),
        };
        let message = format!("{why}, so it can't change `{name}`");
        let d = Diagnostic::error(codes::E0305, here.span, message).help(help);
        self.add(d, "E0305");
    }

    // ---- `subscript` --------------------------------------------------------

    pub fn lends_nothing(&mut self, at: Span) {
        let d = Diagnostic::error(
            codes::E0212,
            at,
            "this `subscript` can end without a `yield`",
        )
        .help("give access to a place on every path, or panic on the paths that have none");
        self.add(d, "E0212");
    }

    pub fn lends_twice(&mut self, at: Span) {
        let d = Diagnostic::error(
            codes::E0212,
            at,
            "this `yield` can run after another one, and a `subscript` gives access to one place",
        );
        self.add(d, "E0212");
    }

    /// A `yield` of something in the `subscript` itself: a variable with its
    /// name, or a value without one.
    pub fn lends_own(&mut self, at: Span, named: Option<(&str, Span)>) {
        let what = match named {
            Some((name, _)) => format!("`{name}` is a variable of the `subscript`"),
            None => "this is a new value".into(),
        };
        let msg = format!("`yield` needs a part of `self` or of another parameter, and {what}");
        let mut d = Diagnostic::error(codes::E0212, at, msg);
        if let Some((_, declared)) = named {
            d = d.secondary(declared, "declared here");
        }
        self.add(d, "E0212");
    }

    /// A change through a `subscript` that lends its parameter `name`.
    pub fn lent_for_reading(&mut self, name: &str, at: Span) {
        let msg = format!(
            "nothing can be changed through this `[…]`: it gives access to its argument `{name}`, which it only reads"
        );
        let d = Diagnostic::error(codes::E0120, at, msg);
        self.add(d.help("change the variable itself"), "E0120");
    }

    /// A change through a `subscript` that lends a part of a shared value.
    pub fn lent_shared(&mut self, of: &str, at: Span) {
        let msg = format!(
            "nothing can be changed through this `[…]`: it gives access to a part of a shared {of}"
        );
        let d = Diagnostic::error(codes::E0120, at, msg);
        self.add(
            d.help("put what changes in a `CheckedPtr` or a `Mutex`"),
            "E0120",
        );
    }

    // ---- Initialisation -----------------------------------------------------

    pub fn not_assigned(&mut self, b: &Body, l: LocalId, at: Span) {
        let name = local_name(b, l);
        let here = self.written(b.kinds.db, &name, at);
        let d = Diagnostic::error(
            codes::E0304,
            here.span,
            format!("`{name}` isn't assigned on every path to here"),
        )
        .secondary(b.f.locals[l].span, "declared here without a value");
        self.add(d, "E0304");
    }

    pub fn assigned_twice(&mut self, b: &Body, l: LocalId, at: Span) {
        let name = local_name(b, l);
        let here = self.written(b.kinds.db, &name, at);
        let d = Diagnostic::error(
            codes::E0304,
            here.span,
            format!("`{name}` may have a value already, and a `val` is assigned once"),
        )
        .secondary(b.f.locals[l].span, "declared here")
        .help(format!("declare it with `mut {name}` to assign it again"));
        self.add(d, "E0304");
    }

    // ---- Exclusivity --------------------------------------------------------

    /// `p` is used at `at` while `borrower` still has it, since `since`.
    pub fn borrowed(&mut self, b: &Body, p: &Place, how: Use, borrower: &Borrower, at: Span) {
        let name = show(b, p);
        let here = self.written(b.kinds.db, &root_name(b, p), at);
        let verb = match how {
            Use::Change => "mutate",
            Use::Move => "move",
            Use::Look => "use",
        };
        let as_mut = if borrower.mutable { " as `mut`" } else { "" };
        let line = match self.line(b, borrower.span) {
            line if line == self.line(b, here.span) => String::new(),
            line => format!(" (line {line})"),
        };
        let d = Diagnostic::error(
            codes::E0310,
            here.span,
            format!(
                "cannot {verb} `{name}` while it is borrowed{as_mut} by {}{line}",
                borrower.what
            ),
        )
        .secondary(borrower.span, "borrowed here");
        self.add(d, "E0310");
    }

    // ---- Tasks --------------------------------------------------------------

    /// The new task at `at` uses `p`, which a task started at `since` may
    /// still use. One of them changes it, or `both` do. `again` says that
    /// they come from the same `spawn`.
    pub fn two_tasks(
        &mut self,
        b: &Body,
        p: &Place,
        both: bool,
        (again, in_loop): (bool, bool),
        since: Span,
        at: Span,
    ) {
        let name = show(b, p);
        let here = self.written(b.kinds.db, &root_name(b, p), at);
        let message = match (again, both) {
            (true, _) if in_loop => {
                format!("`{name}` is mutated by several passes of this `parallel for`")
            }
            (true, _) => {
                format!("`{name}` is mutated by several tasks: this `spawn` runs more than once")
            }
            (_, true) => format!("`{name}` is mutated by two tasks in the same scope"),
            _ => format!("`{name}` is mutated by one task and used by another in the same scope"),
        };
        let mut d = Diagnostic::error(codes::E0901, here.span, message);
        if !again {
            d = d.secondary(since, "the other task starts here");
        }
        let ty = ty_of(b.kinds, &b.f, p);
        let shown = display(b.kinds.db, ty);
        let lock = match pool(b.kinds.db).kind(ty) {
            TyKind::Scalar(s) if s.is_integer() => format!("Atomic<{shown}>"),
            _ => format!("Mutex<{shown}>"),
        };
        let d = match in_loop {
            true => d.help(format!(
                "a pass may change only `list[i]`, where `i` is the index of the loop, \
                 or the variable of `for mut`; otherwise use `{lock}`"
            )),
            false => d.help(format!(
                "use `{lock}`, a channel, or return values with `join()`"
            )),
        };
        self.add(d, "E0901");
    }

    /// The task at `at` captures `name`, whose type isn't `Send`.
    pub fn not_send(&mut self, b: &Body, name: &str, ty: Ty, why: &NotSend, at: Span) {
        let here = self.written(b.kinds.db, name, at);
        self.crosses(b, ty, why, here.span, "sent to another task", "E0902");
    }

    /// The result of the task at `at` isn't `Send`.
    pub fn result_not_send(&mut self, b: &Body, ty: Ty, why: &NotSend, at: Span) {
        self.crosses(b, ty, why, at, "returned from a task", "E0902 result");
    }

    /// An error that isn't `Send` becomes an `Error`.
    pub fn not_send_error(&mut self, b: &Body, ty: Ty, why: &NotSend, at: Span) {
        let how = "converted to `Error`, which can cross into another task";
        self.crosses(b, ty, why, at, how, "E0902 error");
    }

    /// The closure that `d` is about is kept at `at`, as a function value.
    pub fn keeps(&mut self, db: &Db, d: &Doubt, at: Span) {
        let rule = "a function value can cross into another task";
        let d = match d {
            Doubt::Captured {
                name,
                ty,
                why,
                at: made,
            } => {
                let (note, help) = blocked(db, *ty, why);
                let here = self.written(db, name, *made);
                let shown = display(db, *ty);
                let d = Diagnostic::error(
                    codes::E0902,
                    here.span,
                    format!("this closure can't be kept: it captured `{name}` of type `{shown}`"),
                );
                let d = match at == *made {
                    true => d,
                    false => d.secondary(at, "kept here"),
                };
                d.note(rule).note(note).help(help)
            }
            Doubt::Lent(name) => {
                let here = self.written(db, name, at);
                Diagnostic::error(
                    codes::E0902,
                    here.span,
                    format!("`{name}` can't be given to a parameter that isn't a function"),
                )
                .note(rule)
                .note(format!(
                    "`{name}` is borrowed, and may have captured something that isn't `Send`"
                ))
                .help(format!("declare the parameter as `own {name}`"))
            }
        };
        self.add(d, "E0902 kept");
    }

    /// The task at `at` captures `name`, a function that `d` is about.
    pub fn sends_function(&mut self, db: &Db, name: &str, ty: Ty, d: &Doubt, at: Span) {
        let here = self.written(db, name, at);
        let shown = display(db, ty);
        let found = Diagnostic::error(
            codes::E0902,
            here.span,
            format!("`{shown}` can't be sent to another task"),
        );
        let found = match d {
            Doubt::Captured {
                name: held,
                ty,
                why,
                ..
            } => {
                let (note, help) = blocked(db, *ty, why);
                let held = format!("`{name}` captured `{held}` of type `{}`", display(db, *ty));
                found.note(held).note(note).help(help)
            }
            Doubt::Lent(param) => found
                .note(format!(
                    "`{param}` is borrowed, and may have captured something that isn't `Send`"
                ))
                .help(format!("declare the parameter as `own {param}`")),
        };
        self.add(found, "E0902");
    }

    fn crosses(
        &mut self,
        b: &Body,
        ty: Ty,
        why: &NotSend,
        at: Span,
        how: &str,
        kind: &'static str,
    ) {
        let (note, help) = blocked(b.kinds.db, ty, why);
        let shown = display(b.kinds.db, ty);
        let d = Diagnostic::error(codes::E0902, at, format!("`{shown}` can't be {how}"));
        self.add(d.note(note).help(help), kind);
    }

    /// The task at `at` has to own `p`, which is borrowed because of `why`.
    pub fn task_needs(&mut self, b: &Body, p: &Place, why: &Fixed, at: Span) {
        let name = show(b, p);
        let here = self.written(b.kinds.db, &name, at);
        let mut d = Diagnostic::error(
            codes::E0303,
            here.span,
            format!("this task has to own `{name}`, which is borrowed"),
        )
        .note("a task borrows only variables declared outside its scope");
        let param = match p.base {
            Base::Local(l) => b.f.locals[l].param == Some(Convention::Read),
            _ => false,
        };
        if param {
            d = d.help(format!("declare the parameter as `own {name}`"));
        } else if matches!(why, Fixed::Element | Fixed::Borrowed) {
            d = d.help(format!(
                "write `in own` in the loop that gives `{name}`, to take the items out"
            ));
        }
        if self.can_copy(b, ty_of(b.kinds, &b.f, p)) {
            d = d.help(format!(
                "copy it before the `spawn`: `val {name} = {name}.copy();`"
            ));
        }
        self.add(d, "E0303");
    }

    /// The task at `at` changes its copy of `name`.
    pub fn changes_copy(&mut self, b: &Body, name: &str, at: Span) {
        let here = self.written(b.kinds.db, name, at);
        let d = Diagnostic::error(
            codes::E0305,
            here.span,
            format!("this task gets a copy of `{name}`, so it can't change `{name}`"),
        )
        .note("a task borrows only variables declared outside its scope")
        .help("return the value from the task, and use it with `join()`");
        self.add(d, "E0305");
    }

    /// `who` keeps `name`, a handle of a scope that may end before it.
    pub fn outlives_scope(&mut self, b: &Body, name: &str, what: &str, who: &str, at: Span) {
        let here = self.written(b.kinds.db, name, at);
        let d = Diagnostic::error(
            codes::E0903,
            here.span,
            format!("a `{what}` can't be captured by {who}"),
        )
        .note(format!("a `{what}` is used only inside its scope"));
        self.add(d, "E0903");
    }

    /// One call uses two overlapping places, and changes one or both.
    pub fn at_once(&mut self, b: &Body, p: &Place, both: bool, at: Span) {
        let name = show(b, p);
        let d = if both {
            Diagnostic::error(
                codes::E0311,
                at,
                format!("`{name}` passed as `mut` twice in the same call"),
            )
        } else {
            Diagnostic::error(
                codes::E0310,
                at,
                format!("cannot mutate `{name}` while it is borrowed by the same call"),
            )
        };
        let shares = p.proj.iter().any(|s| matches!(s, Proj::Overlay(_)));
        let d = match shares {
            true => d.note("the fields of this struct share their place"),
            false => d,
        };
        self.add(d, "at once");
    }
}

/// Why a type isn't `Send`: the note, and what to do about it.
fn blocked(db: &Db, ty: Ty, why: &NotSend) -> (String, String) {
    let pool = pool(db);
    let show = |t: Ty| display(db, t);
    let std = |t: Ty, name: &str| match pool.kind(t) {
        TyKind::Adt(i, args) if i.pkg == resolve::Pkg::Std && &*i.name == name => {
            args.first().copied()
        }
        _ => None,
    };
    let int = |t: Ty| matches!(pool.kind(t), TyKind::Scalar(s) if s.is_integer());
    let shared = |t: Ty| match std(t, "CheckedPtr") {
        Some(t) if int(t) => format!("Atomic<{}>", show(t)),
        Some(t) => format!("Mutex<{}>", show(t)),
        None => show(t),
    };
    let (reason, instead) = if let Some(t) = std(why.ty, "SharedPtr") {
        let reason = "`SharedPtr` counts its owners without synchronisation";
        (
            reason.to_string(),
            Some(format!("SyncSharedPtr<{}>", shared(t))),
        )
    } else if std(why.ty, "WeakPtr").is_some() {
        let reason = "`WeakPtr` counts its handles without synchronisation";
        (reason.to_string(), None)
    } else if std(why.ty, "CheckedPtr").is_some() {
        let reason = "a `CheckedPtr` is changed without synchronisation";
        (reason.to_string(), Some(shared(why.ty)))
    } else {
        let shown = show(why.ty);
        match pool.kind(why.ty) {
            _ if std(why.ty, "Ptr").or(std(why.ty, "PtrMut")).is_some() => {
                let reason = "an address doesn't say who may use the memory behind it";
                (reason.to_string(), None)
            }
            TyKind::Dyn(_) => (format!("`{shown}` doesn't show what is inside"), None),
            _ => {
                let help = format!("add the bound `{shown}: Send`");
                let reason = format!("`{shown}` can be a type that isn't `Send`");
                return (reason, help);
            }
        }
    };
    let help = instead.map(|i| match &why.field {
        Some(_) => format!("change the field to `{i}`"),
        None => format!("use `{i}` to share it between tasks"),
    });
    let is_address = std(why.ty, "Ptr").or(std(why.ty, "PtrMut")).is_some();
    let help = help.or(is_address.then(|| {
        "keep the address in a type of its own, and promise with `@system impl Send` that another \
         task can use it"
            .into()
    }));
    let help =
        help.unwrap_or_else(|| "use a type that is `Send`, or create the value in the task".into());
    let note = match &why.field {
        Some(f) => format!(
            "field `{f}` has type `{}`, which is not `Send`",
            show(why.ty)
        ),
        None if why.ty != ty => format!("`{}` is not `Send`: {reason}", show(why.ty)),
        None => reason,
    };
    (note, help)
}

/// How a borrowed place is used.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Use {
    Look,
    Change,
    Move,
}

/// What has a borrow that lasts.
#[derive(Clone, Debug)]
pub struct Borrower {
    pub what: String,
    pub mutable: bool,
    pub span: Span,
}

/// Whether the function computes conditions.
fn in_condition(b: &Body) -> bool {
    matches!(
        b.f.id,
        FnRef::Checked(_) | FnRef::Why(_) | FnRef::Invariant(_)
    ) || sir::declare::is_contract(b.kinds.db, &b.f.id)
}

fn local_name(b: &Body, l: LocalId) -> String {
    match &b.f.locals[l].name {
        // What `old` keeps has a name that no variable can have.
        Some(n) if n.starts_with("old ") => "old(…)".into(),
        Some(n) => n.to_string(),
        None => "this value".into(),
    }
}

/// The variable a place starts at.
pub fn root_name(b: &Body, p: &Place) -> String {
    match &p.base {
        Base::Local(l) => local_name(b, *l),
        Base::Access(_) => "this value".into(),
        Base::Item(i) => i.name.to_string(),
    }
}

/// A place as it is written in the program: `user.names`, `xs[…]`.
pub fn show(b: &Body, p: &Place) -> String {
    let mut out = root_name(b, p);
    let mut at = Place {
        base: p.base.clone(),
        proj: Vec::new(),
    };
    for step in &p.proj {
        match step {
            Proj::Field(i) | Proj::Overlay(i) => {
                let ty = ty_of(b.kinds, &b.f, &at);
                // `map[key]` that is matched is an item of a field of `Map`.
                let is_map = matches!(pool(b.kinds.db).kind(ty), TyKind::Adt(i, _)
                    if i.pkg == resolve::Pkg::Std && &*i.name == "Map");
                if is_map {
                    at.proj.push(*step);
                    continue;
                }
                let all = types::shape::fields(b.kinds.db, ty).unwrap_or_default();
                match all.get(*i as usize) {
                    Some((name, _)) if !name.is_empty() => out.push_str(&format!(".{name}")),
                    _ => out.push_str(&format!(".{i}")),
                }
            }
            Proj::Index(_) => out.push_str("[…]"),
            Proj::Variant(..) | Proj::Deref => {}
        }
        at.proj.push(*step);
    }
    out
}

/// Where `name` is written as the value that is matched at `at` with a
/// pattern that has a `mut` name.
fn changed_by_pattern(n: Node, name: &str, at: Span) -> Option<(u32, u32)> {
    let touches = |n: &Node| n.range().0 < at.hi && at.lo < n.range().1;
    if !touches(&n) {
        return None;
    }
    if let Some(found) = n
        .child_nodes()
        .find_map(|c| changed_by_pattern(c, name, at))
    {
        return Some(found);
    }
    if !matches!(n.kind(), K::IS_EXPR | K::MATCH_EXPR) {
        return None;
    }
    let value = n.child_nodes().next().filter(|v| v.text() == name)?;
    let changes = match n.kind() {
        K::IS_EXPR => n.child_nodes().skip(1).any(has_mut),
        _ => n
            .child_nodes()
            .filter(|c| c.kind() == K::MATCH_ARMS)
            .flat_map(|arms| arms.child_nodes())
            .filter(|arm| touches(&value) || touches(arm))
            .any(|arm| arm.child_nodes().next().is_some_and(has_mut)),
    };
    changes.then(|| value.range())
}

/// Whether the pattern `n` has a `mut` name.
fn has_mut(n: Node) -> bool {
    n.kind() == K::MUT_PAT || n.child_nodes().any(has_mut)
}

/// The closure written at `span`.
fn closure_at(n: Node, span: Span) -> Option<Node> {
    let (lo, hi) = n.range();
    if hi <= span.lo || lo >= span.hi {
        return None;
    }
    if n.kind() == K::CLOSURE && (lo, hi) == (span.lo, span.hi) {
        return Some(n);
    }
    n.child_nodes().find_map(|c| closure_at(c, span))
}

/// Whether every use of the variable `name` in `n` reads the same field of
/// it, which is then in `field`.
fn same_field(n: Node, name: &str, field: &mut Option<String>) -> bool {
    match n.kind() {
        K::NAME_REF | K::STRUCT_LIT_FIELD if n.text() == name => return false,
        K::CALL_EXPR => {
            // `name.method()` uses all of it.
            let callee = n.child_nodes().next();
            if callee.is_some_and(|c| field_of(c, name).is_some()) {
                return false;
            }
        }
        _ => {}
    }
    if let Some(f) = field_of(n, name) {
        return *field.get_or_insert_with(|| f.to_string()) == f;
    }
    n.child_nodes().all(|c| same_field(c, name, field))
}

/// `field`, if `n` is `name.field`.
fn field_of<'a>(n: Node<'a>, name: &str) -> Option<&'a str> {
    let base = n.child_nodes().next()?;
    if n.kind() != K::FIELD_EXPR || base.kind() != K::NAME_REF || base.text() != name {
        return None;
    }
    Some(
        n.text()[base.text().len()..]
            .trim()
            .strip_prefix('.')?
            .trim(),
    )
}

/// Looks for the place where a program writes a name.
struct Search<'a> {
    span: Span,
    skip: Option<Span>,
    /// Whether it looks into the closures in the span.
    in_closures: bool,
    /// The variable, and the place that begins with it.
    first: &'a str,
    full: &'a str,
    /// The start and the end, and what a copy needs before it.
    best: Option<(u32, u32, String)>,
}

impl Search<'_> {
    /// Finds the first place in `n`, with the fields after the name.
    fn visit(&mut self, n: Node) {
        let (lo, hi) = n.range();
        let span = self.span;
        if self.best.is_some()
            || hi <= span.lo
            || lo >= span.hi
            || self.skip.is_some_and(|s| s.lo <= lo && hi <= s.hi)
        {
            return;
        }
        let inside = lo >= span.lo && hi <= span.hi;
        let is_whole = (lo, hi) == (span.lo, span.hi);
        match n.kind() {
            K::CLOSURE if inside && !is_whole && !self.in_closures => {}
            K::NAME_REF if inside && n.text() == self.first => {
                self.best = Some((lo, hi, String::new()));
            }
            K::STRUCT_LIT_FIELD if inside && n.text() == self.first => {
                self.best = Some((lo, hi, format!("{}: ", self.first)));
            }
            K::CAPTURE if inside && n.text() == self.first => {
                self.best = Some((lo, hi, format!("{} = ", self.first)));
            }
            kind => {
                for c in n.child_nodes() {
                    self.visit(c);
                }
                let text = n.text();
                if let Some(b) = &mut self.best
                    && kind == K::FIELD_EXPR
                    && b.0 == lo
                    && inside
                    && self
                        .full
                        .strip_prefix(text)
                        .is_some_and(|r| r.is_empty() || r.starts_with('.'))
                {
                    *b = (lo, hi, String::new());
                }
            }
        }
    }
}
