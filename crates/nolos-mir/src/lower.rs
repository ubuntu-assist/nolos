//! Lowering expressions and statements. An expression is lowered into a place, or to an
//! operand that says how it uses its place.

use nolos_hir as hir;
use nolos_hir::{ExprKind, PatKind, PreludeValue as V, Res, StmtKind as HirStmt};
use nolos_span::Span;
use nolos_syntax::ast::BinOp;
use nolos_syntax::sig::SigReceiver;
use nolos_typeck::Access;
use nolos_types::Ty;

use crate::build::{Builder, End};
use crate::*;

impl Builder<'_> {
    /// Lowers a block; its value goes to `dest`.
    pub(crate) fn block_into(&mut self, id: hir::BlockId, dest: &Place) {
        let h = self.h;
        let block = &h.blocks[id];
        self.push_scope();
        for &s in &block.stmts {
            self.stmt(s);
        }
        match block.tail {
            Some(e) => self.expr_into(e, dest),
            None => self.assign(dest, Rvalue::Tuple(Vec::new()), block.span),
        }
        self.pop_scope(block.span);
    }

    fn stmt(&mut self, id: hir::StmtId) {
        let h = self.h;
        let stmt = &h.stmts[id];
        match &stmt.kind {
            HirStmt::Let { pat, init, .. } => match &h.pats[*pat].kind {
                PatKind::Bind(l) => {
                    let local = self.bind_local(*l);
                    self.expr_into(*init, &Place::local(local));
                }
                // `_` moves nothing: a linear place stays live, and a linear temporary is
                // dead at scope end. Either way it is N0102 (ADR-0024).
                PatKind::Wild if self.is_place_expr(*init) => {}
                PatKind::Wild => {
                    let ty = self.expr_ty(*init);
                    let t = self.temp(ty, stmt.span);
                    self.expr_into(*init, &Place::local(t));
                }
                _ => {
                    let place = self.place_of(*init);
                    let fail = self.unreachable_block(stmt.span);
                    let mut binds = Vec::new();
                    self.test(*pat, &place, fail, &mut binds);
                    self.bind_all(binds, stmt.span);
                }
            },
            HirStmt::For { pat, iter, body } => self.for_loop(*pat, *iter, *body, stmt.span),
            HirStmt::Return(value) => {
                let dest = Place::local(self.ret_local);
                match value {
                    Some(e) => self.expr_into(*e, &dest),
                    None => self.assign(&dest, Rvalue::Tuple(Vec::new()), stmt.span),
                }
                self.leave_early(stmt.span);
            }
            HirStmt::Expr(e) => {
                self.push_scope();
                let ty = self.expr_ty(*e);
                let t = self.temp(ty, stmt.span);
                self.expr_into(*e, &Place::local(t));
                self.pop_scope(stmt.span);
            }
            HirStmt::Error => {}
        }
    }

    /// `for pat in iter { body }`: `iter` is moved only when exhausted, so leaving the loop
    /// early leaves it live (ADR-0029 decision 5).
    fn for_loop(&mut self, pat: hir::PatId, iter: hir::ExprId, body: hir::BlockId, span: Span) {
        let list_ty = self.expr_ty(iter);
        let list = self.temp(list_ty, span);
        self.expr_into(iter, &Place::local(list));
        let header = self.new_block(span);
        self.goto(header, span);
        self.cur = header;

        let elem = self.pat_ty(pat);
        let option_ty = self.tcx.intern(Ty::Option(elem));
        let next = self.unscoped_temp(option_ty, span);
        let (read, dest) = (
            Operand::Place(Place::local(list), UseMode::Read),
            Place::local(next),
        );
        self.call(
            Callee::ListNext,
            vec![CallArg {
                name: None,
                value: read,
            }],
            dest.clone(),
            span,
        );

        let (some, none) = (self.new_block(span), self.new_block(span));
        self.terminate(
            TerminatorKind::Switch {
                place: dest.clone(),
                arms: vec![("Some".to_owned(), some), ("None".to_owned(), none)],
                otherwise: None,
            },
            span,
        );

        self.cur = some;
        self.push_scope();
        self.scope_local(next);
        let fail = self.unreachable_block(span);
        let mut binds = Vec::new();
        let item = dest.project(Projection::Variant("Some".to_owned(), 0));
        self.test(pat, &item, fail, &mut binds);
        self.bind_all(binds, span);
        let unit = self.unit();
        let result = self.temp(unit, span);
        self.block_into(body, &Place::local(result));
        self.pop_scope(span);
        self.goto(header, span);

        self.cur = none;
        let mode = self.mode(list_ty);
        self.push(StmtKind::Use(Place::local(list), mode), span);
    }

    /// Whether `e` denotes a place, without evaluating anything.
    fn is_place_expr(&self, e: hir::ExprId) -> bool {
        match &self.h.exprs[e].kind {
            ExprKind::Path {
                res: Res::Local(_),
                tail,
            } => tail.is_empty(),
            ExprKind::Field { base, .. } => {
                self.types.access.get(&e) != Some(&Access::Move) && self.is_place_expr(*base)
            }
            _ => false,
        }
    }

    /// A place holding `e`'s value: the place itself, or a new temporary.
    pub(crate) fn place_of(&mut self, e: hir::ExprId) -> Place {
        let h = self.h;
        if self.is_place_expr(e) {
            match &h.exprs[e].kind {
                ExprKind::Path {
                    res: Res::Local(l), ..
                } => {
                    if let Some(local) = self.use_local(*l) {
                        return Place::local(local);
                    }
                }
                ExprKind::Field { base, field } => {
                    let base = self.place_of(*base);
                    let name = self.p.text(field.symbol).to_owned();
                    let place = base.project(Projection::Field(name));
                    let ty = self.expr_ty(e);
                    self.body.field_tys.insert(place.clone(), ty);
                    return place;
                }
                _ => {}
            }
        }
        let ty = self.expr_ty(e);
        let t = self.temp(ty, h.exprs[e].span);
        let place = Place::local(t);
        self.expr_into(e, &place);
        place
    }

    /// `e` as an operand, evaluating it first if it is not a place or a constant.
    pub(crate) fn operand(&mut self, e: hir::ExprId) -> Operand {
        let h = self.h;
        match &h.exprs[e].kind {
            ExprKind::Lit(lit) => Operand::Lit(*lit),
            ExprKind::Path {
                res: Res::Local(l),
                tail,
            } if tail.is_empty() => {
                let ty = self.expr_ty(e);
                let mode = self.mode(ty);
                match self.use_local(*l) {
                    Some(local) => Operand::Place(Place::local(local), mode),
                    None => Operand::Item(Res::Err, Vec::new()),
                }
            }
            ExprKind::Path { res, tail } => Operand::Item(
                *res,
                tail.iter()
                    .map(|n| self.p.text(n.symbol).to_owned())
                    .collect(),
            ),
            ExprKind::Field { base, field } => {
                let name = self.p.text(field.symbol).to_owned();
                if self.types.access.get(&e) == Some(&Access::Move) {
                    // No partial moves: the whole record moves (ADR-0027 decision 10).
                    let base_ty = self.expr_ty(*base);
                    let whole = self.temp(base_ty, h.exprs[e].span);
                    self.expr_into(*base, &Place::local(whole));
                    let ty = self.expr_ty(e);
                    let mode = self.mode(ty);
                    let place = Place::local(whole).project(Projection::Field(name));
                    self.body.field_tys.insert(place.clone(), ty);
                    return Operand::Place(place, mode);
                }
                let base = self.place_of(*base);
                let place = base.project(Projection::Field(name));
                let ty = self.expr_ty(e);
                self.body.field_tys.insert(place.clone(), ty);
                Operand::Place(place, UseMode::Read)
            }
            _ => {
                let ty = self.expr_ty(e);
                let t = self.temp(ty, h.exprs[e].span);
                let place = Place::local(t);
                self.expr_into(e, &place);
                let mode = self.mode(ty);
                Operand::Place(place, mode)
            }
        }
    }

    /// `e` as an operand that leaves its place alone.
    fn read_operand(&mut self, e: hir::ExprId) -> Operand {
        match self.operand(e) {
            Operand::Place(place, UseMode::Move) => Operand::Place(place, UseMode::Read),
            other => other,
        }
    }

    fn operands(&mut self, es: &[hir::ExprId]) -> Vec<Operand> {
        es.iter().map(|&e| self.operand(e)).collect()
    }

    fn call_args(&mut self, args: &[hir::Arg]) -> Vec<CallArg> {
        args.iter()
            .map(|a| CallArg {
                name: a.name.map(|n| self.p.text(n.symbol).to_owned()),
                value: self.operand(a.value),
            })
            .collect()
    }

    /// Ends the block with a call; control continues in a new block.
    fn call(&mut self, callee: Callee, args: Vec<CallArg>, dest: Place, span: Span) {
        let target = self.new_block(span);
        self.terminate(
            TerminatorKind::Call {
                callee,
                args,
                dest,
                target,
            },
            span,
        );
        self.cur = target;
    }

    /// Lowers `e`, putting its value in `dest`.
    pub(crate) fn expr_into(&mut self, e: hir::ExprId, dest: &Place) {
        let h = self.h;
        let expr = &h.exprs[e];
        let span = expr.span;
        match &expr.kind {
            ExprKind::Lit(_) | ExprKind::Path { .. } | ExprKind::Field { .. } => {
                let op = self.operand(e);
                self.assign(dest, Rvalue::Use(op), span);
            }
            ExprKind::Str(parts) => {
                let pieces = parts
                    .iter()
                    .map(|p| match p {
                        hir::StrPart::Text(t) => StrPiece::Text(self.p.text(*t).to_owned()),
                        hir::StrPart::Interp(e) => StrPiece::Value(self.operand(*e)),
                    })
                    .collect();
                self.assign(dest, Rvalue::Str(pieces), span);
            }
            ExprKind::Call { callee, args } => self.call_expr(*callee, args, dest, span),
            ExprKind::Method {
                receiver,
                method,
                args,
            } => {
                let borrowed = self.types.receivers.get(&e) == Some(&SigReceiver::Borrow);
                let value = if borrowed {
                    self.read_operand(*receiver)
                } else {
                    self.operand(*receiver)
                };
                let mut all = vec![CallArg { name: None, value }];
                all.extend(self.call_args(args));
                let name = self.p.text(method.symbol).to_owned();
                self.call(Callee::Method(name), all, dest.clone(), span);
            }
            ExprKind::Binary { op, lhs, rhs } => match op {
                BinOp::And | BinOp::Or => self.short_circuit(*op, *lhs, *rhs, dest, span),
                _ => {
                    let (a, b) = (self.operand(*lhs), self.operand(*rhs));
                    self.assign(dest, Rvalue::Binary(*op, a, b), span);
                }
            },
            ExprKind::Unary { op, operand } => {
                let a = self.operand(*operand);
                self.assign(dest, Rvalue::Unary(*op, a), span);
            }
            ExprKind::Try(inner) => self.try_op(*inner, dest, span),
            ExprKind::Tuple(es) => {
                let ops = self.operands(es);
                self.assign(dest, Rvalue::Tuple(ops), span);
            }
            ExprKind::List(es) => {
                let ops = self.operands(es);
                self.assign(dest, Rvalue::List(ops), span);
            }
            ExprKind::Block(b) => self.block_into(*b, dest),
            ExprKind::If {
                cond,
                then,
                otherwise,
            } => {
                let cond = self.operand(*cond);
                let (t, f, join) = (
                    self.new_block(span),
                    self.new_block(span),
                    self.new_block(span),
                );
                self.terminate(
                    TerminatorKind::Branch {
                        cond,
                        then: t,
                        otherwise: f,
                    },
                    span,
                );
                self.cur = t;
                self.block_into(*then, dest);
                self.goto(join, span);
                self.cur = f;
                match otherwise {
                    Some(e) => self.expr_into(*e, dest),
                    None => self.assign(dest, Rvalue::Tuple(Vec::new()), span),
                }
                self.goto(join, span);
                self.cur = join;
            }
            ExprKind::Match { scrutinee, arms } => {
                let place = self.place_of(*scrutinee);
                self.match_arms(&place, arms, dest, span);
            }
            ExprKind::Lambda { param, body } => {
                let (saved, entry) = self.enter(End::Closure, span);
                let param = self.bind_local(*param);
                let result = self.ret_local;
                let ty = self.expr_ty(*body);
                self.body.locals[result].ty = ty;
                self.expr_into(*body, &Place::local(result));
                self.pop_scope(span);
                let mode = self.mode(ty);
                self.terminate(
                    TerminatorKind::ClosureEnd(Operand::Place(Place::local(result), mode)),
                    span,
                );
                let captures = self.leave(saved);
                self.body.closures.push(Closure {
                    param,
                    captures,
                    entry,
                });
                let id = self.body.closures.len() - 1;
                self.assign(dest, Rvalue::Closure(id), span);
            }
            ExprKind::Escalate { value, evidence } => {
                let mut es = vec![*value];
                es.extend(*evidence);
                let args = es
                    .into_iter()
                    .map(|e| CallArg {
                        name: None,
                        value: self.operand(e),
                    })
                    .collect();
                self.call(Callee::Escalate, args, dest.clone(), span);
            }
            ExprKind::Defer { probe, args, arms } => {
                self.defer(*probe, args, arms, dest, span);
            }
            ExprKind::Error => {}
        }
    }

    fn call_expr(&mut self, callee: hir::ExprId, args: &[hir::Arg], dest: &Place, span: Span) {
        let h = self.h;
        let (res, tail) = match &h.exprs[callee].kind {
            ExprKind::Path { res, tail } => (*res, tail.as_slice()),
            _ => (Res::Err, [].as_slice()),
        };
        let is_path = matches!(h.exprs[callee].kind, ExprKind::Path { .. });
        let variant = match (res, tail) {
            (Res::PreludeValue(v), []) if v.is_variant() => Some(v.as_str().to_owned()),
            (Res::Def(d), []) => match self.p.defs[d].kind {
                hir::DefKind::Variant { .. } => {
                    Some(self.p.text(self.p.defs[d].name.symbol).to_owned())
                }
                _ => None,
            },
            _ => None,
        };
        if let Some(name) = variant {
            let es: Vec<hir::ExprId> = args.iter().map(|a| a.value).collect();
            let ops = self.operands(&es);
            self.assign(dest, Rvalue::Variant(name, ops), span);
            return;
        }
        let callee_kind = match (res, tail) {
            (Res::Def(d), []) => Callee::Def(d),
            (Res::Def(d), [op]) => {
                let op = self.p.text(op.symbol).to_owned();
                // A rail call borrows its hold (`01` §2). `expect` creates one, and `status`
                // consumes a probe.
                if op != "expect" && op != "status" {
                    if let Some((first, rest)) = args.split_first() {
                        let mut all = vec![CallArg {
                            name: None,
                            value: self.read_operand(first.value),
                        }];
                        all.extend(self.call_args(rest));
                        self.call(Callee::Rail(d, op), all, dest.clone(), span);
                        return;
                    }
                }
                Callee::Rail(d, op)
            }
            (Res::PreludeValue(V::Split), []) => Callee::Prelude("split".to_owned()),
            (Res::PreludeValue(v), []) => Callee::Prelude(v.as_str().to_owned()),
            (Res::PreludeType(t), [f]) => {
                Callee::Static(t.as_str().to_owned(), self.p.text(f.symbol).to_owned())
            }
            (Res::BuiltinValue { package, name }, []) => {
                Callee::Builtin(format!("{package}::{name}"))
            }
            _ if is_path => Callee::Value(Operand::Item(res, Vec::new())),
            _ => Callee::Value(self.operand(callee)),
        };
        let args = self.call_args(args);
        self.call(callee_kind, args, dest.clone(), span);
    }

    fn short_circuit(
        &mut self,
        op: BinOp,
        lhs: hir::ExprId,
        rhs: hir::ExprId,
        dest: &Place,
        span: Span,
    ) {
        self.expr_into(lhs, dest);
        let cond = Operand::Place(dest.clone(), UseMode::Copy);
        let (right, join) = (self.new_block(span), self.new_block(span));
        let (then, otherwise) = if op == BinOp::And {
            (right, join)
        } else {
            (join, right)
        };
        self.terminate(
            TerminatorKind::Branch {
                cond,
                then,
                otherwise,
            },
            span,
        );
        self.cur = right;
        self.expr_into(rhs, dest);
        self.goto(join, span);
        self.cur = join;
    }

    /// `e?` (`01` §4): the success value goes to `dest`, and the failure returns.
    fn try_op(&mut self, e: hir::ExprId, dest: &Place, span: Span) {
        let ty = self.expr_ty(e);
        let shape = self.tcx.get(ty).clone();
        let (good, bad, ok_ty, err_ty) = match shape {
            Ty::Result(ok, err) => ("Ok", "Err", ok, err),
            Ty::Outcome(ok) => ("Committed", "Aborted", ok, self.tcx.intern(Ty::Reason)),
            // `?` on a hold-bound outcome is rejected by the exhaustiveness check.
            _ => {
                self.expr_into(e, dest);
                return;
            }
        };
        let place = self.place_of(e);
        let (ok_bb, err_bb) = (self.new_block(span), self.new_block(span));
        let mut arms = vec![(good.to_owned(), ok_bb), (bad.to_owned(), err_bb)];
        if good == "Committed" {
            // N0203 rejects `?` where `Unknown` is possible.
            arms.push(("Unknown".to_owned(), self.unreachable_block(span)));
        }
        self.terminate(
            TerminatorKind::Switch {
                place: place.clone(),
                arms,
                otherwise: None,
            },
            span,
        );

        self.cur = err_bb;
        let payload = place.project(Projection::Variant(bad.to_owned(), 0));
        let reason = self.tcx.intern(Ty::Reason);
        // Into a `Result<_, Reason>`, an error with a `.reason` propagates that (`01` §4).
        let value = if self.ret_err == Some(reason) && err_ty != reason {
            let field = payload.project(Projection::Field("reason".to_owned()));
            self.body.field_tys.insert(field.clone(), reason);
            Operand::Place(field, UseMode::Read)
        } else {
            let mode = self.mode(err_ty);
            Operand::Place(payload, mode)
        };
        let ret = Place::local(self.ret_local);
        self.assign(&ret, Rvalue::Variant("Err".to_owned(), vec![value]), span);
        self.leave_early(span);

        self.cur = ok_bb;
        let mode = self.mode(ok_ty);
        let payload = place.project(Projection::Variant(good.to_owned(), 0));
        self.assign(dest, Rvalue::Use(Operand::Place(payload, mode)), span);
    }

    /// `defer reconcile(…) { arms }`: the header first, then the arms as a sub-CFG that
    /// `Switch`es on a fresh outcome (ADR-0029 decision 7).
    fn defer(
        &mut self,
        probe: hir::ExprId,
        args: &[hir::Arg],
        arms: &[hir::Arm],
        dest: &Place,
        span: Span,
    ) {
        let probe_ty = self.expr_ty(probe);
        let outcome_ty = match self.tcx.get(probe_ty).clone() {
            Ty::HoldProbe(h) => self.tcx.intern(Ty::HoldOutcome(h)),
            _ => {
                let arm_ty = arms.first().map(|a| self.pat_ty(a.pat));
                arm_ty.unwrap_or(probe_ty)
            }
        };
        let probe = self.operand(probe);
        let header = self.call_args(args);
        let outcome = self.unscoped_temp(outcome_ty, span);
        let (saved, entry) = self.enter(End::Defer, span);
        self.scope_local(outcome);
        let unit = self.unit();
        let result = self.temp(unit, span);
        self.match_arms(&Place::local(outcome), arms, &Place::local(result), span);
        self.pop_scope(span);
        self.terminate(TerminatorKind::DeferEnd, span);
        let captures = self.leave(saved);
        let arm_names = arms
            .iter()
            .map(|a| (self.pattern_name(a.pat), self.h.pats[a.pat].span))
            .collect();
        self.body.defers.push(Defer {
            probe,
            header,
            captures,
            outcome,
            entry,
            arms: arm_names,
            span,
        });
        let id = self.body.defers.len() - 1;
        let target = self.new_block(span);
        self.terminate(TerminatorKind::Defer { id, target }, span);
        self.cur = target;
        self.assign(dest, Rvalue::Tuple(Vec::new()), span);
    }
}
