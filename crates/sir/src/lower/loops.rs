//! Loops and `using`.

use super::expr::strip;
use super::*;
use types::check::Pat;

/// What a `for` loop goes through.
enum Items {
    /// A counter from the first value to the second.
    Range {
        start: ValueId,
        end: ValueId,
        inclusive: Inclusive,
    },
    /// The items of a list or an array that is borrowed.
    Indexed { of: Place, len: ValueId },
    /// The entries of a map that is borrowed.
    Entries { of: Place, len: ValueId },
    /// What `Iterator.next` gives.
    Iterator { it: LocalId, ty: Ty },
}

/// Whether the end of a range belongs to it.
#[derive(Clone, Copy)]
enum Inclusive {
    Known(bool),
    Value(ValueId),
}

impl<'t> Lowerer<'_, 't> {
    pub(super) fn loop_expr(&mut self, n: Node<'t>) -> ValueId {
        let label = child(n, K::LABEL).and_then(ident).map(|t| t.text().into());
        let body = n.child_nodes().filter(|c| c.kind() == K::BLOCK).last();
        let Some(body) = body else {
            return self.b.unit();
        };
        let head = before_body(n).first().copied();
        match (n.kind(), head) {
            (K::FOR_EXPR, Some(e)) => {
                // The options have no effect here, but they are values.
                for a in child(n, K::ARG_LIST).iter().flat_map(|a| a.child_nodes()) {
                    if let Some(e) = exprs(a).last() {
                        self.expr(*e, Ty::INT);
                    }
                }
                if let Some(p) = n.child_nodes().find(|p| self.facts.pat(*p).is_some()) {
                    self.for_loop(n, label, p, e, body);
                }
                self.b.unit()
            }
            (K::WHILE_EXPR, Some(c)) => {
                let (again, done) = (self.b.new_block(), self.b.new_block());
                self.b.goto(again, Vec::new());
                self.b.switch_to(again);
                let mark = self.open();
                self.cond(c, done, mark);
                self.run_body(label, body, (again, done, Ty::UNIT), mark);
                self.close(mark);
                self.b.goto(again, Vec::new());
                self.b.switch_to(done);
                self.b.unit()
            }
            _ => {
                let ty = self.ty(n);
                let again = self.b.new_block();
                let done = self.join(ty);
                self.b.goto(again, Vec::new());
                self.b.switch_to(again);
                let mark = self.open();
                self.run_body(label, body, (again, done.block, ty), mark);
                self.b.goto(again, Vec::new());
                self.land(done)
            }
        }
    }

    /// One pass through the body of a loop.
    fn run_body(
        &mut self,
        label: Option<Rc<str>>,
        body: Node<'t>,
        (again, done, ty): (BlockId, BlockId, Ty),
        outside: usize,
    ) {
        self.loops.push(LoopCx {
            label,
            outside,
            again,
            done,
            ty,
        });
        self.block(body, Ty::UNIT);
        self.loops.pop();
    }

    pub(super) fn break_expr(&mut self, n: Node<'t>) -> ValueId {
        let mut parts = exprs(n);
        let named = |cx: &LoopCx, name: &str| cx.label.as_deref() == Some(name);
        let label = parts.first().filter(|p| p.kind() == K::NAME_REF);
        let label = label.map(|p| p.text().trim().to_string());
        // The first name is a label when a loop around has it. The one of
        // `continue` is a token.
        let mut at = label.and_then(|l| self.loops.iter().rposition(|c| named(c, &l)));
        if at.is_some() {
            parts.remove(0);
        } else if let Some(t) = ident(n) {
            at = self.loops.iter().rposition(|c| named(c, t.text()));
        }
        let cx = match at {
            Some(i) => self.loops.get(i),
            None => self.loops.last(),
        };
        let Some(cx) = cx.cloned() else {
            self.missing(n, "`break` outside a loop");
            return self.b.unit();
        };
        if n.kind() == K::CONTINUE_EXPR {
            self.leave(cx.outside, false);
            self.b.goto(cx.again, Vec::new());
            return self.b.unit();
        }
        let v = match parts.first() {
            Some(e) => self.expr(*e, cx.ty),
            None => self.nothing(cx.ty),
        };
        self.leave(cx.outside, false);
        let done = Join {
            block: cx.done,
            ty: cx.ty,
        };
        self.give(done, v);
        v
    }

    // ---- `for` --------------------------------------------------------------

    /// Runs `body` for each item of `e`: a `for` loop, or a test with a
    /// table of values.
    pub(super) fn for_each(&mut self, n: Node<'t>, p: Node<'t>, e: Node<'t>, body: Node<'t>) {
        self.for_loop(n, None, p, e, body);
    }

    fn for_loop(
        &mut self,
        n: Node<'t>,
        label: Option<Rc<str>>,
        p: Node<'t>,
        e: Node<'t>,
        body: Node<'t>,
    ) {
        let (item, pat) = self.facts.pat(p).expect("the loop has a pattern");
        let item = self.known(p, *item);
        let mutable = n.kind() == K::FOR_EXPR && has_token(n, K::MUT_KW);
        let mark = self.open();
        let Some(items) = self.items(n, p, e, item, mutable) else {
            return self.close(mark);
        };
        if self.b.ended() {
            // `for i in return..4`: the loop is never reached, and the values
            // that stand for its ends don't have the type of an item.
            return self.close(mark);
        }
        let parallel = n.kind() == K::FOR_EXPR && has_token(n, K::PARALLEL_KW);
        let index = match parallel {
            true => self.pass_number(p, e, &items),
            false => None,
        };
        let tasks = parallel.then(|| self.begin_tasks(n));
        self.at(e);
        let (head, again, done) = (self.b.new_block(), self.b.new_block(), self.b.new_block());
        // The number of the pass, or the value of the counter.
        let counter = match &items {
            Items::Range { start, .. } => Some(self.temp(*start)),
            Items::Indexed { .. } | Items::Entries { .. } => {
                let zero = self.b.constant(Const::Int(0), Ty::INT);
                Some(self.temp(zero))
            }
            Items::Iterator { .. } => None,
        };
        self.b.goto(head, Vec::new());
        self.b.switch_to(head);
        let outside = self.open();
        // An item is a place in a list, or a value of its own.
        let found = match &items {
            Items::Range {
                start: _,
                end,
                inclusive,
            } => {
                let i = self.b.load(Load::Use, counter.expect("a range counts"));
                match inclusive {
                    Inclusive::Known(yes) => {
                        let op = if *yes { BinOp::Le } else { BinOp::Lt };
                        let v = self.b.binary(op, i, *end);
                        self.go_if(v, done);
                    }
                    Inclusive::Value(yes) => {
                        let run = self.b.new_block();
                        let not_less = self.b.new_block();
                        let less = self.b.binary(BinOp::Lt, i, *end);
                        self.b.end(Term::Branch(less, run.into(), not_less.into()));
                        self.b.switch_to(not_less);
                        let last = self.b.binary(BinOp::Eq, i, *end);
                        self.go_if(last, done);
                        self.b.end(Term::Branch(*yes, run.into(), done.into()));
                        self.b.switch_to(run);
                    }
                }
                Err(i)
            }
            Items::Indexed { of, len } => {
                let i = self.b.load(Load::Use, counter.expect("a list counts"));
                let v = self.b.binary(BinOp::Lt, i, *len);
                self.go_if(v, done);
                Ok(vec![of.clone().project(Proj::Index(i))])
            }
            Items::Entries { of, len } => {
                let i = self.b.load(Load::Use, counter.expect("a map counts"));
                let v = self.b.binary(BinOp::Lt, i, *len);
                self.go_if(v, done);
                // The keys and the values are two lists.
                let part = |f| of.clone().project(Proj::Field(f)).project(Proj::Index(i));
                Ok(vec![part(0), part(1)])
            }
            Items::Iterator { it, ty } => {
                let next = self.prelude_ty("Option", &[item]);
                let args = vec![Arg::Mut((*it).into())];
                let v = self.trait_call("Iterator", "next", *ty, &[], args, next);
                let (some, none) = (self.b.new_block(), self.b.new_block());
                let x = self.b.block_param(some, item);
                self.b.end(Term::SwitchVariant {
                    value: v,
                    cases: vec![
                        (self.variant_no(next, "some"), some),
                        (self.variant_no(next, "none"), none),
                    ],
                    default: None,
                });
                self.b.switch_to(none);
                self.b.goto(done, Vec::new());
                self.b.switch_to(some);
                Err(x)
            }
        };
        match found {
            Ok(places) => match (pat, places.as_slice()) {
                (Pat::Ctor(_, args), [key, value]) => {
                    self.bind_all(p, &args[0], key.clone(), false);
                    self.bind_all(p, &args[1], value.clone(), mutable);
                }
                // `_` for a whole entry.
                (_, [_, _]) => {}
                _ => self.bind_all(p, pat, places[0].clone(), mutable),
            },
            Err(v) => self.bind_value(p, pat, v),
        }
        match parallel {
            _ if n.kind() == K::TEST_DECL => self.row(n, p, body, again),
            true => self.loop_pass(n, body, index),
            false => self.run_body(label, body, (again, done, Ty::UNIT), outside),
        }
        self.close(outside);
        self.b.goto(again, Vec::new());

        self.b.switch_to(again);
        self.at(e);
        if let Some(counter) = counter {
            let i = self.b.load(Load::Use, counter);
            // The last value is the end, and the one after it may not exist.
            if let Items::Range { end, inclusive, .. } = &items
                && !matches!(inclusive, Inclusive::Known(false))
            {
                let more = self.b.binary(BinOp::Ne, i, *end);
                self.go_if(more, done);
            }
            let ty = self.b.value_ty(i);
            let one = self.b.constant(Const::Int(1), ty);
            // It can't overflow: the counter is below the end.
            let i = self.b.binary(BinOp::WrapAdd, i, one);
            self.b.store(Store::Any, counter, i);
        }
        self.b.goto(head, Vec::new());
        self.b.switch_to(done);
        if let Some(tasks) = tasks {
            self.end_tasks(n, tasks);
        }
        self.close(mark);
    }

    /// One row of a table test: its body runs as a function of its own, so
    /// that the other rows go on when it fails.
    fn row(&mut self, n: Node<'t>, p: Node<'t>, body: Node<'t>, again: BlockId) {
        self.row_filter(n, again);
        self.at(p);
        let mut names = Vec::new();
        bound_names(p, &mut names);
        let mut pieces = Vec::new();
        self.show_vars(&names, ["", ", "], "=", &mut pieces);
        let name = match pieces.is_empty() {
            true => self.text(""),
            false => self.join_text(pieces),
        };
        self.run_row(name, body);
    }

    /// Goes to `again` when the `where` of the test `n` leaves the row out.
    fn row_filter(&mut self, n: Node<'t>, again: BlockId) {
        if let Some(only) = before_body(n).into_iter().skip(1).last() {
            let v = self.expr(only, Ty::BOOL);
            self.go_if(v, again);
        }
    }

    fn run_row(&mut self, name: ValueId, body: Node<'t>) {
        self.at(body);
        let ty = TyKind::Fn(Rc::new([]), Ty::UNIT, crate::declare::dyn_error(self.db));
        let row = self.block_closure(body, self.pool.intern(ty));
        let args = vec![Arg::Lend(name), Arg::Lend(row)];
        self.prelude_call("test_row", &[], args, Ty::UNIT);
    }

    /// The property test `n`: the standard library runs its body, a function
    /// of the input, for what the generator `from` gives.
    pub(super) fn property(&mut self, n: Node<'t>, p: Node<'t>, from: Node<'t>, body: Node<'t>) {
        let Some((input, pat)) = self.facts.pat(p) else {
            return self.missing(p, "a pattern whose type isn't known");
        };
        let input = self.known(p, *input);
        let item = |name| types::lower::testing_item(self.db, name);
        let (Some(gen_), Some(arbitrary), Some(run)) =
            (item("Gen"), item("Arbitrary"), item("property"))
        else {
            return self.missing(n, "property tests without `std/testing`");
        };
        let gen_ty = self.pool.intern(TyKind::Adt(gen_, Rc::new([input])));
        let generator = if types::tests::is_any(from) {
            self.at(from);
            let c = Callee::Fn {
                func: FnRef::TraitMethod {
                    trait_: arbitrary,
                    name: "arbitrary".into(),
                },
                self_ty: Some(input),
                targs: Vec::new(),
            };
            self.call_as(c, Vec::new(), gen_ty)
        } else {
            self.expr(from, gen_ty)
        };
        self.at(n);
        let ty = TyKind::Fn(Rc::new([(Convention::Read, input)]), Ty::UNIT, Ty::NEVER);
        let ty = self.pool.intern(ty);
        let one = self.synthesize(ty, None, |l, params| {
            let done = l.b.new_block();
            l.scoped(|l| {
                l.bind_all(p, pat, params[0].into(), false);
                l.row_filter(n, done);
                l.at(p);
                let shows = l.prelude_call("input_shows", &[], Vec::new(), Ty::BOOL);
                let run = l.b.new_block();
                l.go_if(shows, run);
                let mut names = Vec::new();
                bound_names(p, &mut names);
                for name in names {
                    let mut pieces = Vec::new();
                    l.show_vars(&[name], ["", ""], "=", &mut pieces);
                    if !pieces.is_empty() {
                        let text = l.join_text(pieces);
                        l.prelude_call("note_input", &[], vec![Arg::Lend(text)], Ty::UNIT);
                    }
                }
                l.b.goto(run, Vec::new());
                l.b.switch_to(run);
                let name = l.text("");
                l.run_row(name, body);
            });
            l.b.goto(done, Vec::new());
            l.b.switch_to(done);
            l.b.unit()
        });
        let c = Callee::Fn {
            func: FnRef::Item(run),
            self_ty: None,
            targs: vec![input],
        };
        let args = vec![Arg::Own(generator), Arg::Lend(one)];
        self.call_as(c, args, Ty::UNIT);
    }

    /// The variable that has another number in each pass: the counter of a
    /// range, or the first part of what `enumerate()` gives.
    fn pass_number(&mut self, p: Node<'t>, e: Node<'t>, items: &Items) -> Option<Rc<str>> {
        let name = |p: Node<'t>| match p.kind() {
            K::IDENT_PAT => ident(p).map(|t| t.text().into()),
            _ => None,
        };
        if let Items::Range { .. } = items {
            return name(p);
        }
        let e = strip(e);
        let field = exprs(e).first().copied()?;
        if e.kind() != K::CALL_EXPR || field.kind() != K::FIELD_EXPR {
            return None;
        }
        // Another type can have an `enumerate` that counts differently.
        let of = exprs(field).first().map(|r| self.ty(*r));
        let of_std =
            of.is_some_and(|t| matches!(self.pool.kind(t), TyKind::Adt(i, _) if i.pkg == Pkg::Std));
        let counts = ident(field).is_some_and(|t| t.text() == "enumerate") && of_std;
        match (counts, p.kind()) {
            (true, K::TUPLE_PAT) => p.child_nodes().next().and_then(name),
            _ => None,
        }
    }

    /// Evaluates what a loop goes through, and borrows it for the loop.
    fn items(
        &mut self,
        n: Node<'t>,
        p: Node<'t>,
        e: Node<'t>,
        item: Ty,
        mutable: bool,
    ) -> Option<Items> {
        let ty = self.ty(e);
        let plain = strip(e);
        // A range of characters is an iterator like any other.
        let counts = matches!(self.pool.kind(item), TyKind::Scalar(s) if s.is_integer());
        if counts && self.as_prelude(ty, "Range").is_some() {
            let parts = exprs(plain);
            if let ([a, b], K::RANGE_EXPR) = (parts.as_slice(), plain.kind()) {
                let start = self.expr(*a, item);
                if self.b.ended() {
                    // `return..if b { 4 } else { 5 }`: the blocks of the end
                    // would hide that the loop is never reached.
                    return None;
                }
                let end = self.expr(*b, item);
                let inclusive = Inclusive::Known(has_token(plain, K::DOT2EQ));
                return Some(Items::Range {
                    start,
                    end,
                    inclusive,
                });
            }
            // Like every iterator, it is taken.
            let v = self.expr(e, ty);
            let range = Place::from(self.temp(v));
            let mut field = |i| {
                self.b
                    .load(Load::Use, range.clone().project(Proj::Field(i)))
            };
            return Some(Items::Range {
                start: field(0),
                end: field(1),
                inclusive: Inclusive::Value(field(2)),
            });
        }
        let array = match self.pool.kind(ty) {
            TyKind::Array(_, len) => Some(len),
            _ => None,
        };
        if n.kind() == K::FOR_EXPR && has_token(n, K::OWN_KW) {
            // The items are taken out one by one, from the front.
            for owner in ["List", "Map"] {
                if let Some(targs) = self.as_prelude(ty, owner) {
                    let v = self.expr(e, ty);
                    self.at(e);
                    let ty = self.prelude_ty("OwnItems", &[item]);
                    let args = vec![Arg::Own(v)];
                    let v = self.method_call(owner, "into_items", &targs, args, ty);
                    let it = self.temp(v);
                    return Some(Items::Iterator { it, ty });
                }
            }
            if let TyKind::Array(t, len) = self.pool.kind(ty) {
                let v = self.expr(e, ty);
                self.at(e);
                let ty = self.prelude_ty("OwnItems", &[item]);
                let args = vec![Arg::Own(v)];
                let v = self.prelude_call("array_items", &[t, len], args, ty);
                let it = self.temp(v);
                return Some(Items::Iterator { it, ty });
            }
        }
        if array.is_some() || self.as_prelude(ty, "List").is_some() {
            let place = self.place(e, mutable);
            let access = self.b.begin_access(mutable, place.clone());
            self.part_of(Base::Access(access), &place);
            self.hold(access, false);
            let len = match array {
                Some(n) => self.array_len(n),
                None => self.list_len(access.into(), ty),
            };
            return Some(Items::Indexed {
                of: access.into(),
                len,
            });
        }
        let whole = matches!(self.facts.pat(p), Some((_, Pat::Bind(..))));
        if let Some(kv) = self.as_prelude(ty, "Map")
            && !whole
        {
            let kv = kv.to_vec();
            let place = self.place(e, mutable);
            let access = self.b.begin_access(mutable, place.clone());
            self.part_of(Base::Access(access), &place);
            self.hold(access, false);
            let args = vec![Arg::Read(access.into())];
            let len = self.method_call("Map", "len", &kv, args, Ty::INT);
            return Some(Items::Entries {
                of: access.into(),
                len,
            });
        }
        if let Some(kv) = self.as_prelude(ty, "Map") {
            let map = self.lend(e, ty);
            let list = self.prelude_ty("List", &[item]);
            let v = self.method_call("Map", "to_list", &kv, vec![map], list);
            let of: Place = self.temp(v).into();
            let len = self.list_len(of.clone(), list);
            return Some(Items::Indexed { of, len });
        }
        match self.def(n) {
            Some(Def::Iterator) => {
                self.in_chain(e);
                let v = self.value(e);
                let it = self.temp(v);
                Some(Items::Iterator { it, ty })
            }
            Some(Def::Iterable(it_ty)) => {
                let it_ty = self.known(e, *it_ty);
                let place = self.place(e, false);
                let access = self.b.begin_access(false, place);
                self.hold(access, false);
                let args = vec![Arg::Read(access.into())];
                let v = self.trait_call("Iterable", "iter", ty, &[], args, it_ty);
                let it = self.temp(v);
                Some(Items::Iterator { it, ty: it_ty })
            }
            _ => {
                self.missing(e, "a loop over a value of an unknown kind");
                None
            }
        }
    }

    // ---- `using` ------------------------------------------------------------

    /// `using C = e, D = f { … }`. Every value is evaluated before the first
    /// one is provided.
    pub(super) fn using(&mut self, n: Node<'t>) -> ValueId {
        let ty = self.ty(n);
        let mark = self.open();
        let mut provided = Vec::new();
        for b in n.child_nodes().filter(|c| c.kind() == K::USING_BINDING) {
            let Some(e) = exprs(b).last().copied() else {
                continue;
            };
            match self.def(b) {
                Some(Def::Capability(Some(cap))) => {
                    let place = self.place(e, false);
                    provided.push((b, cap.clone(), place));
                }
                _ => self.missing(b, "a capability whose declaration isn't known"),
            }
        }
        for (b, cap, place) in provided {
            self.at(b);
            let access = self.b.provide(cap, place);
            self.hold(access, true);
        }
        let v = match child(n, K::BLOCK) {
            Some(b) => self.block(b, ty),
            None => self.b.unit(),
        };
        self.close(mark);
        v
    }
}

/// The names that a pattern gives to values, in order.
fn bound_names<'t>(p: Node<'t>, out: &mut Vec<&'t str>) {
    let whole = p.kind() == K::FIELD_PAT && p.child_nodes().next().is_none();
    if whole || matches!(p.kind(), K::IDENT_PAT | K::BIND_PAT | K::MUT_PAT) {
        out.extend(ident(p).map(|t| t.text()));
    }
    p.child_nodes().for_each(|c| bound_names(c, out));
}
