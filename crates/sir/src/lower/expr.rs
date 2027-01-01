//! Statements, blocks, literals, operators, `if` and assignment.

use super::*;
use syntax::literal;
use types::Scalar;

const BOOL: Ty = Ty::BOOL;

impl<'t> Lowerer<'_, 't> {
    /// The value of `n`, converted to `want`: the type its context expects.
    pub(super) fn expr(&mut self, n: Node<'t>, want: Ty) -> ValueId {
        if n.kind() == K::CLOSURE && self.is_given(n).is_none() {
            let v = self.closure(n, false);
            let from = self.b.value_ty(v);
            return self.convert(v, from, want);
        }
        let v = self.value(n);
        let from = self.ty(n);
        self.convert(v, from, want)
    }

    /// Runs `n` for what it does.
    pub(super) fn discard(&mut self, n: Node<'t>) {
        self.scoped(|l| {
            if n.kind() == K::ASSIGN_STMT {
                l.assign(n);
            } else {
                l.unused(n);
            }
        });
    }

    /// Runs `n`, whose value nothing uses. An element is still looked up, also
    /// for a part of it, so a position that doesn't exist panics.
    fn unused(&mut self, n: Node<'t>) {
        let n = strip(n);
        if through_index(n) && self.is_place(n) {
            let place = self.place(n, false);
            let access = self.b.begin_access(false, place);
            self.hold(access, false);
        } else {
            let v = self.value(n);
            self.b.discard(v);
        }
    }

    /// `v`, of type `from`, as a value of type `want`: the conversions that
    /// the checker allows without a call.
    pub(super) fn convert(&mut self, v: ValueId, from: Ty, want: Ty) -> ValueId {
        if from == want || self.b.ended() {
            return v;
        }
        // A value of `Never` can't exist: nothing runs after it.
        if from == Ty::NEVER {
            self.b.end(Term::Unreachable);
            return v;
        }
        if want == Ty::UNIT {
            self.b.discard(v);
            return self.b.unit();
        }
        // `want` may name associated types that `from` has worked out.
        if let Some(args) = self.as_prelude(want, "Option")
            && self.as_prelude(from, "Option").is_none()
            && (self.pool.of_param(from) || !matches!(self.pool.kind(from), TyKind::Assoc(..)))
        {
            let v = self.convert(v, from, args[0]);
            let some = self.variant_no(want, "some");
            return self.b.push_value(Op::MakeVariant(some, vec![v]), want);
        }
        match self.pool.kind(want) {
            TyKind::Dyn(_) => self.as_dyn(v, from, want),
            TyKind::ErrorSet(_) => self.b.push_value(Op::Widen(v), want),
            _ if self.adapts(from, want) => self.adapt(Arg::Own(v), from, want),
            _ => v,
        }
    }

    /// What `return;` and `break;` give where a `want` is needed.
    pub(super) fn nothing(&mut self, want: Ty) -> ValueId {
        let v = self.b.unit();
        self.convert(v, Ty::UNIT, want)
    }

    /// The type of the literal `n` by itself, when it takes another one.
    fn converted(&self, n: Node) -> Option<Ty> {
        if self.building.is_some_and(|b| b.0 == n.id()) {
            return None;
        }
        let from = self.facts.literal(n)?;
        (self.facts.ty(n) != Some(from)).then_some(from)
    }

    /// A literal of `Decimal` or `BigInt`, made from its digits (R2104).
    fn exact_literal(&mut self, n: Node<'t>, from: Ty, into: Ty) -> Option<ValueId> {
        let literal = types::lower::exact_literal(self.db, &self.pool.kind(into))?;
        let negative = n.kind() != K::LITERAL;
        let number = if negative { *exprs(n).first()? } else { n };
        let t = op_token(number).filter(|t| matches!(t.kind(), K::INT | K::FLOAT))?;
        let (units, scale, digits) = literal::exact(t.text(), negative)?;
        self.at(n);
        let int = Ty::scalar(Scalar::Int64);
        let units = self.b.constant(Const::Int(units as i128), int);
        let scale = self.b.constant(Const::Int(scale as i128), int);
        let digits = self.b.constant(Const::Str(digits.into()), self.str_ty());
        let c = Callee::Fn {
            func: FnRef::TraitMethod {
                trait_: literal,
                name: "of_literal".into(),
            },
            self_ty: Some(into),
            targs: vec![from],
        };
        let args = vec![Arg::Lend(units), Arg::Lend(scale), Arg::Lend(digits)];
        Some(self.call_as(c, args, into))
    }

    /// The value of `n`, of the type the checker found for it. The
    /// temporaries that it uses are gone when it is known.
    pub(super) fn value(&mut self, n: Node<'t>) -> ValueId {
        let mark = self.open();
        let v = self.value_in_scope(n);
        if self.entries.len() > mark {
            self.close(mark);
        }
        v
    }

    fn value_in_scope(&mut self, n: Node<'t>) -> ValueId {
        if self.is_computed(n) {
            return self.compute(n, n);
        }
        if let Some(from) = self.converted(n) {
            let into = self.ty(n);
            if let Some(v) = self.exact_literal(n, from, into) {
                return v;
            }
            let outer = self.building.replace((n.id(), from));
            let v = self.value(n);
            self.building = outer;
            self.at(n);
            return self.trait_call("From", "from", into, &[from], vec![Arg::Own(v)], into);
        }
        self.at(n);
        if n.kind() != K::PAREN_EXPR && self.through(n) > 0 {
            let p = self.place(n, false);
            self.at(n);
            return self.b.load(Load::Use, p);
        }
        if let Some(id) = self.is_given(n) {
            return self.b.load(Load::Use, id);
        }
        match n.kind() {
            K::LITERAL => self.literal(n, false),
            K::STRING_EXPR => self.string(n),
            K::PAREN_EXPR => match exprs(n).first() {
                Some(e) => self.value(*e),
                None => self.b.unit(),
            },
            K::BLOCK => {
                let ty = self.ty(n);
                self.block(n, ty)
            }
            K::NAME_REF | K::FIELD_EXPR | K::GENERIC_EXPR | K::PATH_EXPR => self.path(n),
            K::SYSTEM_EXPR => match exprs(n).first() {
                Some(b) => self.value(*b),
                None => self.b.unit(),
            },
            K::VARIANT_EXPR => self.variant_expr(n),
            K::CALL_EXPR => self.call(n),
            K::INDEX_EXPR => self.index_value(n),
            K::STRUCT_LIT => self.struct_lit(n),
            K::TUPLE_EXPR => {
                let ty = self.ty(n);
                let items = match self.pool.kind(ty) {
                    TyKind::Tuple(t) => t,
                    _ => return self.b.unit(),
                };
                let vs = exprs(n).into_iter().zip(items.iter());
                let vs: Vec<ValueId> = vs.map(|(e, t)| self.expr(e, *t)).collect();
                self.b.push_value(Op::Make(vs), ty)
            }
            K::LIST_EXPR => self.list(n),
            K::MAP_EXPR => self.map(n),
            K::RANGE_EXPR => self.range(n),
            K::PREFIX_EXPR => self.prefix(n),
            K::BIN_EXPR => self.binary(n),
            K::IS_EXPR => self.test_value(n),
            K::TRY_EXPR if exprs(n).first().is_some_and(|e| e.kind() == K::IS_EXPR) => {
                self.test_value(n)
            }
            K::IF_EXPR => self.if_expr(n),
            K::MATCH_EXPR => self.match_expr(n),
            K::LOOP_EXPR | K::WHILE_EXPR | K::FOR_EXPR => self.loop_expr(n),
            K::BREAK_EXPR | K::CONTINUE_EXPR => self.break_expr(n),
            K::RETURN_EXPR => {
                let v = match exprs(n).first() {
                    Some(e) => self.expr(*e, self.ret),
                    None => self.nothing(self.ret),
                };
                self.return_value(v);
                v
            }
            K::FAIL_EXPR => self.fail_expr(n),
            K::TRY_EXPR => self.try_expr(n),
            K::CATCH_EXPR => self.catch_expr(n),
            K::OPT_FIELD_EXPR => self.opt_field(n, n),
            K::CLOSURE => self.closure(n, false),
            K::USING_EXPR => self.using(n),
            K::ASSIGN_STMT => {
                self.assign(n);
                self.b.unit()
            }
            K::YIELD_EXPR => self.yield_expr(n),
            K::SCOPE_EXPR => self.scope_expr(n),
            K::SPAWN_EXPR => self.spawn(n),
            K::SELECT_EXPR => self.select(n),
            K::COMPTIME_EXPR => self.comptime(n),
            K::QUOTE_EXPR => self.quote(n),
            _ => {
                self.missing(n, "an expression of a later step");
                self.b.unit()
            }
        }
    }

    // ---- Statements ---------------------------------------------------------

    pub(super) fn block(&mut self, n: Node<'t>, want: Ty) -> ValueId {
        let stmts: Vec<Node> = n.child_nodes().collect();
        self.scoped(|l| l.statements(&stmts, want))
    }

    /// Runs the statements; the value of the last one, if `want` needs one.
    pub(super) fn statements(&mut self, stmts: &[Node<'t>], want: Ty) -> ValueId {
        for (i, s) in stmts.iter().enumerate() {
            let last = i + 1 == stmts.len();
            let e = match s.kind() {
                K::EXPR_STMT if !has_token(*s, K::SEMI) => exprs(*s).first().copied(),
                _ => Some(*s).filter(|s| is_expr_node(*s)),
            };
            if let Some(e) = e
                && last
                && want != Ty::UNIT
            {
                // What the expression borrows ends with it; its value stays.
                return self.scoped(|l| l.expr(e, want));
            }
            self.statement(*s);
        }
        self.b.unit()
    }

    fn statement(&mut self, n: Node<'t>) {
        self.at(n);
        match n.kind() {
            K::LET_STMT | K::CONST_DECL => self.let_stmt(n),
            K::ASSIGN_STMT => self.discard(n),
            K::EXPR_STMT => {
                if let Some(e) = exprs(n).first() {
                    self.discard(*e);
                }
            }
            K::DEFER_STMT => {
                let only_errors = has_token(n, K::ERRDEFER_KW);
                let entry = Entry::Defer {
                    node: n,
                    only_errors,
                };
                self.enter(entry, true);
            }
            K::GUARD_STMT => self.guard(n),
            _ if is_expr_node(n) => self.discard(n),
            // Nested functions are bodies of their own.
            _ => {}
        }
    }

    fn let_stmt(&mut self, n: Node<'t>) {
        let mutable = has_token(n, K::MUT_KW);
        let init = exprs(n).first().copied();
        let pat = n.child_nodes().find(|p| self.facts.pat(*p).is_some());
        let Some(p) = pat else {
            // `val NAME = …` among the statements of an example.
            let Some((name, e)) = ident(n).zip(init) else {
                return;
            };
            let ty = self.ty(e);
            let v = self.scoped(|l| l.expr(e, ty));
            let id = self.declare(name.text(), ty, mutable, name.range().0);
            self.b.store(Store::Any, id, v);
            return;
        };
        let (ty, pat) = self.facts.pat(p).expect("found above");
        let ty = self.known(p, *ty);
        // `val (a, b) = pair;`: the names stand for parts of `pair`.
        let whole =
            matches!(pat, types::check::Pat::Bind(_, inner) if **inner == types::check::Pat::Wild);
        if let Some(e) = init
            && !whole
            && self.is_place(e)
            && self.ty(e) == ty
        {
            let place = self.place(e, false);
            self.at(n);
            return self.bind_all(p, pat, place, false);
        }
        let v = init.map(|e| self.scoped(|l| l.expr(e, ty)));
        self.at(n);
        match (v, pat) {
            // Nothing runs after this, but a closure may name the variable.
            (Some(_), types::check::Pat::Bind(b, _)) if ty == Ty::NEVER => {
                self.declare(&b.name, ty, mutable, b.span.lo);
            }
            (Some(v), pat) => self.bind_value(p, pat, v),
            // `mut x: T;`, given a value later.
            (None, types::check::Pat::Bind(b, _)) => {
                self.declare(&b.name, ty, mutable, b.span.lo);
            }
            _ => {}
        }
    }

    fn guard(&mut self, n: Node<'t>) {
        let Some(cond) = before_body(n).first().copied() else {
            return;
        };
        let otherwise = self.b.new_block();
        let mark = self.open();
        self.cond(cond, otherwise, mark);
        let on = self.b.current();
        // The bindings stay; the `else` block doesn't see them.
        let inner = self.entries.split_off(mark);
        self.set_cleanup();
        self.b.switch_to(otherwise);
        if let Some(b) = n.child_nodes().filter(|c| c.kind() == K::BLOCK).last() {
            self.block(b, Ty::UNIT);
        }
        self.b.end(Term::Unreachable);
        self.entries.extend(inner);
        self.set_cleanup();
        self.b.switch_to(on);
    }

    /// `place = e` and `place op= e`. The parts of the place are evaluated
    /// first, then the value; the place is read and written last.
    pub(super) fn assign(&mut self, n: Node<'t>) {
        let parts = exprs(n);
        let [target, e] = parts.as_slice() else {
            return;
        };
        // `>>=` is three tokens.
        let op = n.children().filter_map(|c| match c {
            Element::Token(t) if !t.kind().is_trivia() && t.kind() != K::SEMI => Some(t.text()),
            _ => None,
        });
        let op = op.collect::<String>();
        let op = op.trim_end_matches('=');
        let target = strip(*target);
        if op.is_empty() && target.kind() == K::NAME_REF && target.text().trim() == "_" {
            self.scoped(|l| l.unused(*e));
            return;
        }
        if op.is_empty() && self.assign_entry(target, *e) {
            return;
        }
        let place = self.place(target, true);
        let ty = self.b.place_ty(&place);
        let v = if op.is_empty() {
            self.expr(*e, ty)
        } else if op == "+"
            && let Some(add) = self.adds_in_place(ty)
        {
            let part = self.lend(*e, ty);
            self.at(n);
            let same = match &part {
                Arg::Read(p) | Arg::ReadAs(p, _) => p.base == place.base,
                _ => false,
            };
            if !same {
                self.prelude_call(add, &[], vec![Arg::Mut(place), part], Ty::UNIT);
                return;
            }
            // `s += s` can't change `s` while it reads it.
            self.trait_call(
                "Add",
                "add",
                ty,
                &[ty],
                vec![Arg::Read(place.clone()), part],
                ty,
            )
        } else {
            self.arith(
                op,
                Operand::Place(place.clone(), ty, self.span_of(target)),
                *e,
                ty,
            )
        };
        self.at(n);
        if place.proj.iter().any(|p| matches!(p, Proj::Index(_))) && !self.is_plain(ty) {
            // Whether the element exists is an instruction of its own, so that
            // a panic still destroys the new value (R2010).
            let a = self.b.begin_access(true, place.clone());
            self.b.end_access(a);
        }
        self.b.store(Store::Any, place, v);
    }

    /// The function of the prelude that adds to a value of type `ty` without
    /// a copy of what it has already.
    fn adds_in_place(&self, ty: Ty) -> Option<&'static str> {
        let is = |name| self.as_prelude(ty, name).is_some();
        match () {
            _ if is("Str") => Some("add_to_str"),
            _ if is("Bytes") => Some("add_to_bytes"),
            _ => None,
        }
    }

    fn yield_expr(&mut self, n: Node<'t>) -> ValueId {
        self.scoped(|l| {
            if let Some(e) = exprs(n).first() {
                let mutable = l.lends_to_change(*e);
                let place = l.place(*e, mutable);
                if place.proj.iter().any(|p| matches!(p, Proj::Index(_))) {
                    // Whether the element exists is an instruction, so that
                    // a panic has a cleanup block.
                    let v = l.b.begin_access(mutable, place.clone());
                    l.b.end_access(v);
                }
                let next = l.b.new_block();
                l.b.end(Term::Yield {
                    mutable,
                    place,
                    next,
                });
                l.b.switch_to(next);
                // The next instruction says where the `yield` is.
                l.at(n);
                l.b.unit();
            }
        });
        self.b.unit()
    }

    // ---- Literals -----------------------------------------------------------

    fn literal(&mut self, n: Node<'t>, negative: bool) -> ValueId {
        let ty = self.ty(n);
        let Some(t) = op_token(n) else {
            return self.b.unit();
        };
        let text = t.text();
        let sign = if negative { -1 } else { 1 };
        let c = match t.kind() {
            K::INT => literal::int(text).map(|v| match i128::try_from(v) {
                Ok(i) => Const::Int(i * sign),
                Err(_) if negative => Const::Int(i128::MIN),
                Err(_) => Const::BigInt(v),
            }),
            K::FLOAT => literal::float(text).map(|f| Const::Float((f * sign as f64).to_bits())),
            K::DURATION => literal::duration(text).map(|d| Const::Duration(d * sign as i64)),
            K::CHAR => literal::char(text).map(Const::Char),
            K::BYTE => literal::char(text).map(|c| Const::Int(c as i128)),
            K::BYTES => Some(Const::Bytes(literal::bytes(text).into())),
            K::TRUE_KW => Some(Const::Bool(true)),
            K::FALSE_KW => Some(Const::Bool(false)),
            K::NONE_KW => {
                let none = self.variant_no(ty, "none");
                return self.b.push_value(Op::MakeVariant(none, Vec::new()), ty);
            }
            _ => None,
        };
        // An integer literal can have a float type.
        let float = matches!(self.pool.kind(ty), TyKind::Scalar(s) if s.is_float());
        let c = match c {
            Some(Const::Int(i)) if float => Some(Const::Float((i as f64).to_bits())),
            c => c,
        };
        match c {
            Some(c) => self.b.constant(c, ty),
            None => {
                self.missing(n, "a literal of a later step");
                self.b.unit()
            }
        }
    }

    // ---- Operators ----------------------------------------------------------

    fn prefix(&mut self, n: Node<'t>) -> ValueId {
        let Some(e) = exprs(n).first().copied() else {
            return self.b.unit();
        };
        match op_token(n).map(|t| t.kind()) {
            Some(K::BANG) => {
                let v = self.expr(e, BOOL);
                self.b.unary(UnOp::Not, v)
            }
            Some(K::TILDE) => {
                let v = self.value(e);
                self.at(n);
                self.b.unary(UnOp::BitNot, v)
            }
            Some(K::MINUS) => {
                let number = op_token(e)
                    .is_some_and(|t| matches!(t.kind(), K::INT | K::FLOAT | K::DURATION));
                if e.kind() == K::LITERAL && number {
                    return self.literal(e, true);
                }
                let ty = self.ty(e);
                if matches!(self.pool.kind(ty), TyKind::Scalar(_)) {
                    let v = self.value(e);
                    self.at(n);
                    return self.b.unary(UnOp::Neg, v);
                }
                let a = self.lend(e, ty);
                self.at(n);
                let result = self.ty(n);
                self.trait_call("Neg", "neg", ty, &[], vec![a], result)
            }
            _ => self.value(e),
        }
    }

    fn binary(&mut self, n: Node<'t>) -> ValueId {
        let parts = exprs(n);
        let [lhs, rhs] = parts.as_slice() else {
            return self.b.unit();
        };
        // `>=` is two tokens, because `>` can also end type arguments.
        let op: String = n
            .children()
            .filter_map(|c| match c {
                Element::Token(t) if !t.kind().is_trivia() => Some(t.text()),
                _ => None,
            })
            .collect();
        let op = op.as_str();
        match op {
            "&&" => {
                // The right side is the value, so a call there can be a jump.
                let done = self.join(BOOL);
                let no = self.b.new_block();
                let mark = self.open();
                self.cond(*lhs, no, mark);
                // Parentheses in a condition have no type of their own.
                let mut right = *rhs;
                while right.kind() == K::PAREN_EXPR
                    && let Some(e) = exprs(right).first()
                {
                    right = *e;
                }
                let v = match is_condition(right) {
                    true => self.test_value(right),
                    false => self.scoped(|l| l.expr(right, BOOL)),
                };
                self.close(mark);
                self.give(done, v);
                self.b.switch_to(no);
                let v = self.b.constant(Const::Bool(false), BOOL);
                self.give(done, v);
                self.land(done)
            }
            "||" => {
                let a = self.expr(*lhs, BOOL);
                let (yes, no) = (self.b.new_block(), self.b.new_block());
                let done = self.join(BOOL);
                self.b.end(Term::Branch(a, yes.into(), no.into()));
                self.b.switch_to(yes);
                let t = self.b.constant(Const::Bool(true), BOOL);
                self.give(done, t);
                self.b.switch_to(no);
                let b = self.scoped(|l| l.expr(*rhs, BOOL));
                self.give(done, b);
                self.land(done)
            }
            "??" => self.or_else(n, *lhs, *rhs),
            "==" | "!=" | "<" | "<=" | ">" | ">=" => self.compare(n, op, *lhs, *rhs),
            "in" => {
                let (x, c) = (self.ty(*lhs), self.ty(*rhs));
                let a = self.lend(*lhs, x);
                let b = self.lend(*rhs, c);
                self.at(n);
                self.trait_call("Contains", "contains", c, &[x], vec![b, a], BOOL)
            }
            _ => {
                let l = self.ty(*lhs);
                // The operator never runs, so it doesn't matter which it is.
                if l == Ty::NEVER {
                    return self.value(*lhs);
                }
                let result = self.ty(n);
                // A plain operand is read before the other one runs.
                let a = if self.is_place(*lhs) && matches!(self.pool.kind(l), TyKind::Scalar(_)) {
                    Operand::Value(self.read_part(*lhs), l)
                } else if self.is_place(*lhs) {
                    Operand::Place(self.place(*lhs, false), l, self.span_of(*lhs))
                } else {
                    Operand::Value(self.value(*lhs), l)
                };
                let v = self.arith(op, a, *rhs, result);
                self.at(n);
                v
            }
        }
    }

    /// `lhs op rhs` for an arithmetic operator.
    fn arith(&mut self, op: &str, lhs: Operand, rhs: Node<'t>, result: Ty) -> ValueId {
        let l = lhs.ty();
        let r = self.ty(rhs);
        let scalar = |t: Ty| match self.pool.kind(t) {
            TyKind::Scalar(s) => Some(s),
            _ => None,
        };
        let mixed = scalar(l) == Some(Scalar::Duration) && matches!(op, "*" | "/")
            || scalar(r) == Some(Scalar::Duration)
                && scalar(l).is_some_and(|s| s != Scalar::Duration);
        let bin = match op {
            "+" => BinOp::Add,
            "-" => BinOp::Sub,
            "*" => BinOp::Mul,
            "/" => BinOp::Div,
            "%" => BinOp::Rem,
            "+%" => BinOp::WrapAdd,
            "-%" => BinOp::WrapSub,
            "*%" => BinOp::WrapMul,
            "&" => BinOp::BitAnd,
            "|" => BinOp::BitOr,
            "^" => BinOp::BitXor,
            "<<" => BinOp::Shl,
            ">>" => BinOp::Shr,
            _ => {
                self.missing(rhs, format!("the operator `{op}`"));
                return self.b.unit();
            }
        };
        if scalar(l).is_some() && !mixed {
            let b = match bin {
                BinOp::Shl | BinOp::Shr => self.expr(rhs, Ty::scalar(Scalar::Int64)),
                _ => self.expr(rhs, l),
            };
            let a = match lhs {
                Operand::Value(v, _) => v,
                Operand::Place(p, _, target) => {
                    self.b.set_span(target);
                    self.b.load(Load::Use, p)
                }
            };
            // A panic is reported at the right side, whatever ran last in it.
            self.at(strip(rhs));
            return self.b.binary(bin, a, b);
        }
        let b = self.lend(rhs, r);
        let a = match lhs {
            Operand::Value(v, _) => Arg::Lend(v),
            Operand::Place(p, ..) => Arg::Read(p),
        };
        if mixed {
            let duration = Ty::scalar(Scalar::Duration);
            let (name, targs, args) = match (bin, l == duration, r == duration) {
                (BinOp::Mul, true, _) => ("duration_times", vec![r], vec![a, b]),
                (BinOp::Mul, ..) => ("duration_times", vec![l], vec![b, a]),
                (_, _, true) => ("duration_ratio", vec![], vec![a, b]),
                _ => ("duration_over", vec![r], vec![a, b]),
            };
            return self.prelude_call(name, &targs, args, result);
        }
        let (trait_, method) = match bin {
            BinOp::Add => ("Add", "add"),
            BinOp::Sub => ("Sub", "sub"),
            BinOp::Mul => ("Mul", "mul"),
            BinOp::Div => ("Div", "div"),
            BinOp::Rem => ("Rem", "rem"),
            _ => {
                self.missing(rhs, format!("`{op}` on a type that isn't a number"));
                return self.b.unit();
            }
        };
        self.trait_call(trait_, method, l, &[r], vec![a, b], result)
    }

    fn compare(&mut self, n: Node<'t>, op: &str, lhs: Node<'t>, rhs: Node<'t>) -> ValueId {
        // A left side that leaves fits the type of the other one (R0202).
        let ty = match self.ty(lhs) {
            Ty::NEVER => self.ty(rhs),
            ty => ty,
        };
        if matches!(self.pool.kind(ty), TyKind::Scalar(_)) {
            // Like that of `+`, a part of a temporary is read before `rhs`
            // runs, and the temporary is destroyed after the operator.
            let a = if self.is_place(lhs) {
                self.read_part(lhs)
            } else {
                self.expr(lhs, ty)
            };
            let b = self.expr(rhs, ty);
            self.at(n);
            return self.b.binary(comparison(op), a, b);
        }
        let a = self.lend(lhs, ty);
        let b = self.lend(rhs, ty);
        self.at(n);
        self.compare_args(op, ty, a, b)
    }

    /// `a op b` through `Eq` or `Ord`.
    fn compare_args(&mut self, op: &str, ty: Ty, a: Arg, b: Arg) -> ValueId {
        if matches!(op, "==" | "!=") {
            let v = self.trait_call("Eq", "eq", ty, &[], vec![a, b], BOOL);
            return match op {
                "==" => v,
                _ => self.b.unary(UnOp::Not, v),
            };
        }
        let ordering = self.prelude_ty("Ordering", &[]);
        let v = self.trait_call("Ord", "cmp", ty, &[], vec![a, b], ordering);
        let id = self.temp(v);
        let tag = self.b.tag(id);
        // `Less`, `Equal` and `Greater` are the cases 0, 1 and 2.
        let int = Ty::scalar(Scalar::Int64);
        let one = self.b.constant(Const::Int(1), int);
        self.b.binary(comparison(op), tag, one)
    }

    /// Whether two values are equal; for literal patterns.
    pub(super) fn equal(&mut self, ty: Ty, a: Place, b: ValueId) -> ValueId {
        if matches!(self.pool.kind(ty), TyKind::Scalar(_)) {
            let a = self.b.load(Load::Use, a);
            return self.b.binary(BinOp::Eq, a, b);
        }
        self.compare_args("==", ty, Arg::Read(a), Arg::Lend(b))
    }

    // ---- Conditions ---------------------------------------------------------

    /// Goes on where the condition is true, with what its patterns bind
    /// declared, and goes to `no` where it is false, after leaving every
    /// scope down to `mark`.
    pub(super) fn cond(&mut self, n: Node<'t>, no: BlockId, mark: usize) {
        self.at(n);
        let first = exprs(n).first().copied();
        match n.kind() {
            K::PAREN_EXPR if first.is_some() => self.cond(first.expect("checked"), no, mark),
            K::BIN_EXPR if has_token(n, K::AMP2) => {
                for e in exprs(n) {
                    self.cond(e, no, mark);
                }
            }
            K::IS_EXPR => self.is_test(n, None, no, mark),
            K::TRY_EXPR if first.is_some_and(|e| e.kind() == K::IS_EXPR) => {
                self.is_test(first.expect("checked"), Some(n), no, mark);
            }
            _ => {
                let v = self.scoped(|l| l.expr(n, BOOL));
                self.branch(v, no, mark);
            }
        }
    }

    /// Goes on where `v` is true, and to `no` otherwise.
    pub(super) fn branch(&mut self, v: ValueId, no: BlockId, mark: usize) {
        let yes = self.b.new_block();
        let out = self.way_out(no, mark);
        self.b.end(Term::Branch(v, yes.into(), out.into()));
        self.b.switch_to(yes);
    }

    /// A block that leaves every scope down to `mark` and goes to `to`.
    pub(super) fn way_out(&mut self, to: BlockId, mark: usize) -> BlockId {
        if self.entries.len() == mark {
            return to;
        }
        let current = self.b.current();
        let block = self.b.new_block();
        self.b.switch_to(block);
        self.leave(mark, false);
        self.b.goto(to, Vec::new());
        self.b.switch_to(current);
        block
    }

    /// A condition as a value.
    fn test_value(&mut self, n: Node<'t>) -> ValueId {
        let done = self.join(BOOL);
        let no = self.b.new_block();
        let mark = self.open();
        self.cond(n, no, mark);
        self.close(mark);
        let v = self.b.constant(Const::Bool(true), BOOL);
        self.give(done, v);
        self.b.switch_to(no);
        let v = self.b.constant(Const::Bool(false), BOOL);
        self.give(done, v);
        self.land(done)
    }

    fn if_expr(&mut self, n: Node<'t>) -> ValueId {
        let ty = self.ty(n);
        let parts: Vec<Node> = n.child_nodes().collect();
        let Some(cond) = parts.first().copied() else {
            return self.b.unit();
        };
        let mut branches = parts[1..]
            .iter()
            .filter(|n| matches!(n.kind(), K::BLOCK | K::IF_EXPR));
        let (then, els) = (branches.next(), branches.next());
        let done = self.join(ty);
        let no = self.b.new_block();
        let mark = self.open();
        self.cond(cond, no, mark);
        if let Some(t) = then {
            let v = self.expr(*t, ty);
            self.close(mark);
            self.give(done, v);
        }
        self.b.switch_to(no);
        let v = match els {
            Some(e) => self.expr(*e, ty),
            None => self.b.unit(),
        };
        self.give(done, v);
        self.land(done)
    }
}

/// The left side of an operator.
#[derive(Clone, Debug)]
pub(super) enum Operand {
    Value(ValueId, Ty),
    /// The place, its type, and the target of the assignment that it is. Its
    /// value is read after the right side has run (R0208).
    Place(Place, Ty, Span),
}

impl Operand {
    fn ty(&self) -> Ty {
        match self {
            Operand::Value(_, t) | Operand::Place(_, t, _) => *t,
        }
    }
}

/// Whether `n` is an element or a part of one, as `xs[0].name` is.
fn through_index(n: Node) -> bool {
    let n = strip(n);
    match n.kind() {
        K::INDEX_EXPR => true,
        K::FIELD_EXPR => exprs(n).first().is_some_and(|inner| through_index(*inner)),
        _ => false,
    }
}

fn comparison(op: &str) -> BinOp {
    match op {
        "==" => BinOp::Eq,
        "!=" => BinOp::Ne,
        "<" => BinOp::Lt,
        "<=" => BinOp::Le,
        ">" => BinOp::Gt,
        _ => BinOp::Ge,
    }
}

/// An expression without the parentheses around it.
pub(super) fn strip(n: Node) -> Node {
    match n.kind() {
        K::PAREN_EXPR => exprs(n).first().map_or(n, |e| strip(*e)),
        _ => n,
    }
}

/// Whether `cond` takes `n` apart: only a condition knows what it is.
fn is_condition(n: Node) -> bool {
    match n.kind() {
        K::IS_EXPR => true,
        K::BIN_EXPR => has_token(n, K::AMP2),
        K::TRY_EXPR => exprs(n).first().is_some_and(|e| e.kind() == K::IS_EXPR),
        _ => false,
    }
}
