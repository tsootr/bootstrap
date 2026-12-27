//! The assertions that show what is inside their argument:
//! `expect(cond)`, `require(cond)`, `expect_err(call, pattern)` and
//! `expect_match(value, pattern)`. The others are functions of the prelude.

use super::contract::source;
use super::expr::strip;
use super::*;
use types::{CallFact, Convention};

/// A part of a condition whose value is shown when the condition is false.
#[derive(Clone, Copy)]
struct Part<'t> {
    node: Node<'t>,
    ty: Ty,
}

impl<'t> Lowerer<'_, 't> {
    /// The assertion that `n` calls, if this module lowers it.
    pub(super) fn assertion(&mut self, n: Node<'t>, call: Option<&CallFact>) -> Option<ValueId> {
        let name = exprs(n).first()?.text().trim();
        let list = child(n, K::ARG_LIST)?.child_nodes();
        let args: Vec<Node> = list
            .filter(|a| a.kind() == K::ARG)
            .filter_map(|a| a.child_nodes().last())
            .collect();
        match (call.map(|c| &c.callee), &args[..]) {
            (Some(Def::Fn(u)), [cond]) if matches!(name, "expect" | "require") => {
                let std =
                    matches!(&u.func, FnRef::Item(i) if i.pkg == Pkg::Std && *i.name == *name);
                std.then(|| self.expect(n, *cond, name == "require"))
            }
            (None, [e, p]) if self.facts.pat(*p).is_some() => Some(self.expect_pattern(n, *e, *p)),
            _ => None,
        }
    }

    /// `expect(cond)`, and `require(cond)`, which `stops` the test.
    fn expect(&mut self, n: Node<'t>, cond: Node<'t>, stops: bool) -> ValueId {
        let given = self.given.len();
        let mark = self.open();
        let done = self.b.new_block();
        let mut parts = Vec::new();
        self.holds(cond, true, &mut parts, &mut |l, parts| {
            l.at(n);
            l.again(|l| parts.iter().for_each(|p| l.note_part(*p)));
            l.fails(n, stops);
            l.leave(mark, false);
            l.b.goto(done, Vec::new());
        });
        self.close(mark);
        self.b.goto(done, Vec::new());
        self.b.switch_to(done);
        self.given.truncate(given);
        self.b.unit()
    }

    /// Goes on where `e` is `want`. Elsewhere it runs `fail`, which is given
    /// the parts seen on the way and ends the path.
    fn holds(
        &mut self,
        e: Node<'t>,
        want: bool,
        parts: &mut Vec<Part<'t>>,
        fail: &mut dyn FnMut(&mut Self, &[Part<'t>]),
    ) {
        let e = strip(e);
        let inner = exprs(e);
        let not = e.kind() == K::PREFIX_EXPR && has_token(e, K::BANG);
        let binary = |k| e.kind() == K::BIN_EXPR && has_token(e, k);
        // Both sides have to hold, or one of them.
        let (both, one) = match want {
            true => (K::AMP2, K::PIPE2),
            false => (K::PIPE2, K::AMP2),
        };
        match inner[..] {
            [x] if not => self.holds(x, !want, parts, fail),
            [a, b] if binary(both) => {
                self.holds(a, want, parts, fail);
                self.holds(b, want, parts, fail);
            }
            [a, b] if binary(one) => {
                self.keep_parts(a, parts);
                let known = parts.len();
                let (yes, next) = (self.b.new_block(), self.b.new_block());
                let v = self.truth(a, want);
                self.b.end(Term::Branch(v, yes.into(), next.into()));
                self.b.switch_to(next);
                let mark = self.open();
                self.holds(b, want, parts, fail);
                self.close(mark);
                self.b.goto(yes, Vec::new());
                self.b.switch_to(yes);
                parts.truncate(known);
            }
            _ => {
                self.keep_parts(e, parts);
                let level = self.open();
                let before = self.entries.clone();
                let no = self.b.new_block();
                if want {
                    // The names of `x is some(y)` stay in scope.
                    self.cond(e, no, level);
                } else {
                    let v = self.truth(e, want);
                    self.branch(v, no, level);
                }
                let on = self.b.current();
                let ahead = std::mem::replace(&mut self.entries, before);
                self.set_cleanup();
                self.b.switch_to(no);
                fail(self, parts);
                self.entries = ahead;
                self.set_cleanup();
                self.b.switch_to(on);
            }
        }
    }

    /// Whether `e` is `want`, as a value.
    fn truth(&mut self, e: Node<'t>, want: bool) -> ValueId {
        let v = self.scoped(|l| l.expr(e, Ty::BOOL));
        match want {
            true => v,
            false => self.b.unary(UnOp::Not, v),
        }
    }

    /// Evaluates the parts of `e` that can be shown: the sides of a
    /// comparison, and the receiver and the arguments of a call. Each is
    /// evaluated once, in the order of the source.
    fn keep_parts(&mut self, e: Node<'t>, parts: &mut Vec<Part<'t>>) {
        let mut found: Vec<(Node, Convention)> = Vec::new();
        match e.kind() {
            K::BIN_EXPR | K::IS_EXPR => {
                found.extend(exprs(e).into_iter().map(|x| (x, Convention::Read)));
            }
            K::CALL_EXPR => {
                let Some(call) = self.facts.call(e) else {
                    return;
                };
                let recv = exprs(e)
                    .into_iter()
                    .next()
                    .filter(|f| f.kind() == K::FIELD_EXPR);
                let recv = recv.and_then(|f| exprs(f).first().copied());
                found.extend(recv.zip(call.recv));
                let args = self.arg_nodes(e).into_iter().zip(&call.args);
                found.extend(args.map(|(a, i)| (a, call.params[*i as usize].0)));
            }
            _ => return,
        }
        for (x, conv) in found {
            let x = strip(x);
            if is_literal(x) {
                continue;
            }
            let ty = self.ty(x);
            // `map[key]` that is matched stays in the map: showing it may
            // take only an implicit copy.
            if e.kind() == K::IS_EXPR && self.is_entry(x) && !self.is_cheap(ty) {
                continue;
            }
            let place = self.is_place(x);
            let copied = self.pool.is_open(ty) || self.is_plain(ty);
            let safe = match conv {
                Convention::Read => true,
                Convention::Own => copied,
                Convention::Mut => false,
            };
            if !safe || x.kind() == K::CLOSURE || place && has_call(x) {
                // What follows can't be evaluated before it.
                if place && !has_call(x) {
                    continue;
                }
                return;
            }
            if !place {
                self.give_now(x);
            }
            if !parts
                .iter()
                .any(|p| p.node.text().trim() == x.text().trim())
            {
                parts.push(Part { node: x, ty });
            }
        }
    }

    /// Notes the value of a part, if it has a `Debug` form.
    fn note_part(&mut self, p: Part<'t>) {
        let place = self.place(p.node, false);
        self.note(&source(p.node), p.ty, place);
    }

    /// Notes what the storage `place` holds, for the report.
    /// Gives whether it can.
    fn note(&mut self, label: &str, ty: Ty, place: Place) -> bool {
        let bounds = &self.b.function().bounds;
        if self.pool.is_open(ty)
            || !types::shape::implements(self.db, self.file, bounds, ty, "Debug")
        {
            return false;
        }
        let label = self.text(label);
        let args = vec![Arg::Lend(label), Arg::Read(place)];
        self.prelude_call("note", &[ty], args, Ty::UNIT);
        true
    }

    /// Notes `text` for the report.
    fn note_text(&mut self, label: &str, text: &str) {
        let label = self.text(label);
        let text = self.text(text);
        let args = vec![Arg::Lend(label), Arg::Lend(text)];
        self.prelude_call("note_text", &[], args, Ty::UNIT);
    }

    /// Records that the assertion `n` doesn't hold.
    fn fails(&mut self, n: Node<'t>, stops: bool) {
        self.at(n);
        let (name, result) = match stops {
            true => ("check_stops", Ty::NEVER),
            false => ("check_fails", Ty::UNIT),
        };
        self.prelude_call(name, &[], Vec::new(), result);
        if stops {
            self.b.end(Term::Unreachable);
        }
    }

    /// `expect_err(e, p)` and `expect_match(e, p)`.
    fn expect_pattern(&mut self, n: Node<'t>, e: Node<'t>, p: Node<'t>) -> ValueId {
        let Some((ty, pat)) = self.facts.pat(p) else {
            return self.b.unit();
        };
        let ty = self.known(p, *ty);
        let mark = self.open();
        let place = self.place(e, false);
        self.at(n);
        let (no, done) = (self.b.new_block(), self.b.new_block());
        let level = self.open();
        self.matches(p, pat, &place, false, Some((no, level)));
        self.close(level);
        self.b.goto(done, Vec::new());
        self.b.switch_to(no);
        if !self.note("actual", ty, place) {
            let what = types::display(self.db, ty);
            self.note_text(
                "actual",
                &format!("a value of type `{what}`, which has no `Debug`"),
            );
        }
        self.note_text("expected", &source(p));
        self.fails(n, false);
        self.b.goto(done, Vec::new());
        self.b.switch_to(done);
        self.close(mark);
        self.b.unit()
    }

    /// The call `n`, given to an assertion, as a `Result` whose errors are
    /// `members`.
    pub(super) fn capture_call(&mut self, n: Node<'t>, members: &[Ty]) -> ValueId {
        let ty = self.ty(n);
        let set = self.pool.error_set(members.to_vec());
        let done = self.join(ty);
        let caught = self.b.new_block();
        let error = self.b.block_param(caught, set);
        let outside = self.open();
        self.handlers.push(Handler::Catch {
            block: caught,
            ty: set,
            outside,
        });
        let outer = self.capturing.replace(n.id());
        let v = self.scoped(|l| l.call(n));
        self.capturing = outer;
        self.handlers.pop();
        let ok = self.variant_no(ty, "ok");
        let v = self.b.push_value(Op::MakeVariant(ok, vec![v]), ty);
        self.give(done, v);
        self.b.switch_to(caught);
        self.at(n);
        let err = self.variant_no(ty, "err");
        let v = self.b.push_value(Op::MakeVariant(err, vec![error]), ty);
        self.give(done, v);
        self.land(done)
    }
}

/// Whether showing the value would only repeat the source.
fn is_literal(n: Node) -> bool {
    match n.kind() {
        K::LITERAL => true,
        K::STRING_EXPR => n.child_nodes().next().is_none(),
        K::PREFIX_EXPR | K::LIST_EXPR | K::TUPLE_EXPR | K::PAREN_EXPR => {
            exprs(n).into_iter().all(is_literal)
        }
        _ => false,
    }
}

fn has_call(n: Node) -> bool {
    n.kind() == K::CALL_EXPR || n.child_nodes().any(has_call)
}
