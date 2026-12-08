//! Lowering statements and calls: constants, operands, the opcode of each MIR call, journal
//! entries, checkpoints, closures and defers.

use std::collections::HashMap;

use nolos_hir::{DefKind, Res};
use nolos_mir as mir;
use nolos_mir::{Body, CallArg, Callee, Operand, Place, Rvalue, StrPiece, TerminatorKind, UseMode};
use nolos_span::Span;
use nolos_syntax::ast::{BinOp, LitKind, UnOp};

use crate::lower::{word, Job};
use crate::region::{Lower, R};
use crate::slots::{PartKind, Parts, Slot};
use crate::*;

/// An instruction's named operands.
type Named = Vec<(String, Item)>;

/// The test prelude's members, called as `test::<name>(receiver, …)` (ADR-0047).
const TEST_METHODS: &[&str] = &["balance", "run_until_idle", "balanced"];

/// The test prelude's functions: `simulate`, `assert` and the fault constructors with an
/// argument of `08` §3 (ADR-0047).
const TEST_FUNCTIONS: &[&str] = &[
    "simulate",
    "assert",
    "fail",
    "late_success",
    "late_failure",
    "not_found",
    "late_success_after_abort",
    "crash_after",
    "host_retry",
    "excess_deposit",
    "commit_amount",
    "deposit_mismatch",
    "forged_callback",
];

impl<'a> Lower<'_, 'a> {
    pub(crate) fn lit(&mut self, lit: &nolos_hir::ScalarLit, span: Span) -> R<Item> {
        let text = self.cx.p.text(lit.text).to_owned();
        let (op, ty, item) = match lit.kind {
            LitKind::Duration => return Ok(Item::Word(text)),
            LitKind::Int => {
                let n = text.replace('_', "");
                let n: i128 = n.parse().map_err(|_| format!("bad integer `{text}`"))?;
                (Op::ConstInt, Ty::name("Int"), Item::Int(n))
            }
            LitKind::Bool => (Op::ConstBool, Ty::name("Bool"), Item::Word(text)),
            LitKind::Decimal => (Op::ConstDecimal, Ty::name("Decimal"), Item::Str(text)),
            LitKind::Percent => (Op::ConstPercent, Ty::name("Percent"), Item::Str(text)),
            LitKind::Msisdn => (Op::ConstMsisdn, Ty::name("Msisdn"), Item::Str(text)),
            LitKind::Money => {
                let (ty, item) = self.money(&text)?;
                (Op::ConstAmount, ty, item)
            }
            other => return Err(format!("no IR for a {other:?} literal")),
        };
        let v = self.emit_value("lit", ty, op, vec![item], span)?;
        Ok(Item::Val(v))
    }

    /// `10.00 USD` in minor units, with integer arithmetic only (CLAUDE.md rule 6).
    pub(crate) fn money(&self, text: &str) -> R<(Ty, Item)> {
        let bad = || format!("bad money literal `{text}`");
        let (number, code) = text.rsplit_once(' ').ok_or_else(bad)?;
        let scale = self.cx.currencies.scale(code).ok_or_else(bad)?;
        let digits = number.replace('_', "");
        let (int, frac) = digits.split_once('.').unwrap_or((&digits, ""));
        let places = usize::from(scale);
        if frac.len() > places {
            return Err(bad());
        }
        let minor = format!("{int}{frac:0<places$}");
        let minor: i128 = minor.parse().map_err(|_| bad())?;
        let ty = Ty::Con(
            "Amount".to_owned(),
            vec![TyArg::Ty(Ty::name(code)), TyArg::Int(u32::from(scale))],
        );
        Ok((
            ty,
            Item::Amount {
                minor,
                currency: code.to_owned(),
                scale,
            },
        ))
    }

    pub(crate) fn operand(&mut self, op: &Operand, span: Span) -> R<Item> {
        match op {
            Operand::Place(place, mode) => {
                let slot = self.use_place(place, *mode, span)?;
                let item = self.item(&slot, span)?;
                if let (Slot::Parts(_), Item::Val(v), true) = (
                    &slot,
                    &item,
                    place.projection.is_empty() && *mode != UseMode::Move,
                ) {
                    self.env.insert(place.local, Slot::Val(*v));
                }
                Ok(item)
            }
            Operand::Lit(lit) => self.lit(lit, span),
            Operand::Item(Res::Def(d), tail)
                if tail.is_empty()
                    && matches!(self.cx.p.defs[*d].kind, DefKind::Flow(_) | DefKind::Fn(_)) =>
            {
                Ok(Item::Fun(self.cx.def_name(*d)))
            }
            Operand::Item(Res::Def(d), tail)
                if matches!(self.cx.p.defs[*d].kind, DefKind::Rail { .. }) =>
            {
                let mut text = self.cx.def_name(*d);
                for t in tail {
                    text.push_str("::");
                    text.push_str(t);
                }
                Ok(Item::Word(text))
            }
            // The test prelude's fixtures, `ledger` and faults are values (ADR-0047).
            Operand::Item(Res::PreludeValue(v), tail)
                if tail.is_empty() && v.availability() == nolos_hir::Availability::Test =>
            {
                use nolos_hir::PreludeValue as V;
                let ty = match v {
                    V::TestCustomer => "Customer",
                    V::TestAgent => "Agent",
                    V::TestMerchant => "Merchant",
                    V::TestWallet => "Wallet",
                    V::Ledger => "TestLedger",
                    _ => "Fault",
                };
                let name = v.as_str();
                let value = self.emit_value(
                    name,
                    Ty::name(ty),
                    Op::ConstItem,
                    vec![Item::Word(name.to_owned())],
                    span,
                )?;
                Ok(Item::Val(value))
            }
            Operand::Item(res, tail) => Ok(Item::Word(word(self.cx.p, *res, tail))),
        }
    }

    pub(crate) fn operands(&mut self, ops: &[Operand], span: Span) -> R<Vec<Item>> {
        ops.iter().map(|o| self.operand(o, span)).collect()
    }

    /// Splits call arguments into positional and named ones.
    pub(crate) fn call_args(&mut self, args: &[CallArg], span: Span) -> R<(Vec<Item>, Named)> {
        let (mut items, mut named) = (Vec::new(), Vec::new());
        for a in args {
            let item = self.operand(&a.value, span)?;
            match &a.name {
                Some(n) => named.push((n.clone(), item)),
                None => items.push(item),
            }
        }
        Ok((items, named))
    }

    /// The values to journal: never a `Pin` (ADR-0026).
    pub(crate) fn journaled(
        &self,
        items: &[Item],
        named: &[(String, Item)],
        skip_linear: bool,
    ) -> Vec<Item> {
        let mut out = Vec::new();
        let mut add = |v: ValueId| {
            let Some(ty) = self.f.value_ty(v) else {
                return;
            };
            let linear = self.cx.module.kind(ty) != Kind::Copy;
            if !self.cx.module.contains_pin(ty) && !(skip_linear && linear) {
                out.push(Item::Val(v));
            }
        };
        for item in items.iter().chain(named.iter().map(|(_, i)| i)) {
            item.each_value(&mut add);
        }
        // An account or a binding is a name, not a value, and the entry must say which.
        out.extend(items.iter().filter(|i| matches!(i, Item::Word(_))).cloned());
        out
    }

    pub(crate) fn journal(&mut self, op: Op, values: Vec<Item>, span: Span) -> R<()> {
        if !self.audit {
            return Ok(());
        }
        let Some(kind) = op.audit_kind() else {
            return Ok(());
        };
        let mut items = vec![Item::Word(kind.to_owned())];
        items.push(Item::List(values));
        self.emit(Op::JournalEmit, items, Vec::new(), span)
    }

    /// Results for `dest`: none for `()`, one per element for `split`.
    pub(crate) fn results(&mut self, op: Op, dest: &Place) -> R<(Vec<ValueId>, Slot)> {
        let ty = self.local_ty(dest.local)?;
        if ty == Ty::unit() {
            return Ok((Vec::new(), Slot::Unit));
        }
        if let (Op::Split, Ty::Tuple(ts)) = (op, &ty) {
            let mut results = Vec::new();
            for t in ts {
                results.push(self.fresh("part", t.clone()));
            }
            let slot = Slot::Parts(Parts {
                ty: ty.clone(),
                kind: PartKind::Tuple,
                names: (0..ts.len()).map(|i| i.to_string()).collect(),
                fields: results.iter().map(|&r| Some(Slot::Val(r))).collect(),
            });
            return Ok((results, slot));
        }
        let v = self.fresh_for(dest.local, ty);
        Ok((vec![v], Slot::Val(v)))
    }

    /// One effect or pure call, with its journal entry.
    pub(crate) fn op(
        &mut self,
        op: Op,
        items: Vec<Item>,
        named: Vec<(String, Item)>,
        dest: &Place,
        span: Span,
    ) -> R<()> {
        if !op.audit_after() {
            let values = self.journaled(&items, &named, false);
            self.journal(op, values, span)?;
        }
        let (results, slot) = self.results(op, dest)?;
        let after = op
            .audit_after()
            .then(|| self.journaled(&items, &named, true));
        self.emit_into(results.clone(), op, items, named, span)?;
        if let Some(mut values) = after {
            values.extend(results.iter().map(|&r| Item::Val(r)));
            self.journal(op, values, span)?;
        }
        self.put(dest, slot)
    }

    pub(crate) fn rail_call(
        &mut self,
        name: String,
        items: Vec<Item>,
        dest: &Place,
        span: Span,
    ) -> R<()> {
        let is = |me: &Self, item: &Item, heads: &[&str]| match item {
            Item::Val(v) => {
                me.f.value_ty(*v)
                    .and_then(Ty::head)
                    .is_some_and(|h| heads.contains(&h))
            }
            _ => false,
        };
        let key = items
            .iter()
            .rfind(|i| is(self, i, &["IdemKey"]))
            .cloned()
            .ok_or_else(|| format!("rail call `{name}` has no key"))?;
        let hold = items
            .first()
            .filter(|i| is(self, i, &["Hold", "Collection"]))
            .cloned();
        let args: Vec<Item> = items.iter().filter(|i| **i != key).cloned().collect();
        let values = self.journaled(&items, &[], false);
        self.journal(Op::RailCall, values, span)?;
        let mut named = vec![
            ("live".to_owned(), Item::List(Vec::new())),
            ("key".to_owned(), key.clone()),
        ];
        if let Some(hold) = hold {
            named.push(("hold".to_owned(), hold));
        }
        named.push(("request".to_owned(), Item::List(args.clone())));
        self.emit(
            Op::Checkpoint,
            vec![Item::Id("seg".to_owned())],
            named,
            span,
        )?;
        let (results, slot) = self.results(Op::RailCall, dest)?;
        let named = vec![("key".to_owned(), key)];
        self.emit_into(
            results,
            Op::RailCall,
            vec![Item::Call(name, args)],
            named,
            span,
        )?;
        self.put(dest, slot)
    }

    pub(crate) fn status(&mut self, items: Vec<Item>, dest: &Place, span: Span) -> R<()> {
        let named = vec![("live".to_owned(), Item::List(Vec::new()))];
        self.emit(
            Op::Checkpoint,
            vec![Item::Id("seg".to_owned())],
            named,
            span,
        )?;
        let (results, slot) = self.results(Op::ProbeStatus, dest)?;
        self.emit_into(results, Op::ProbeStatus, items, Vec::new(), span)?;
        self.put(dest, slot)
    }

    pub(crate) fn call_def(
        &mut self,
        name: String,
        items: Vec<Item>,
        dest: &Place,
        span: Span,
    ) -> R<()> {
        let (results, slot) = self.results(Op::Call, dest)?;
        self.emit_into(
            results,
            Op::Call,
            vec![Item::Call(format!("@{name}"), items)],
            Vec::new(),
            span,
        )?;
        self.put(dest, slot)
    }

    /// A test-prelude call: `call @test::<name>(…)`, an extern only a `test` function may call
    /// (ADR-0047 decision 2, verifier rule 13). Named arguments follow the positional ones.
    fn test_call(
        &mut self,
        name: &str,
        mut items: Vec<Item>,
        named: Vec<(String, Item)>,
        dest: &Place,
        span: Span,
    ) -> R<()> {
        items.extend(named.into_iter().map(|(_, i)| i));
        // `simulate`'s rail binding, and a duration literal, are values too.
        for (i, item) in items.iter_mut().enumerate() {
            if let Item::Word(w) = item {
                let duration = w.starts_with(|c: char| c.is_ascii_digit());
                let value = if duration {
                    self.emit_value(
                        "lit",
                        Ty::name("Duration"),
                        Op::ConstDur,
                        vec![Item::Word(w.clone())],
                        span,
                    )?
                } else if name == "simulate" && i == 0 {
                    self.emit_value(
                        "rail",
                        Ty::name("Rail"),
                        Op::ConstItem,
                        vec![Item::Word(w.clone())],
                        span,
                    )?
                } else {
                    continue;
                };
                *item = Item::Val(value);
            }
        }
        let mut params = Vec::new();
        for item in &items {
            if let Item::Val(v) = item {
                params.push(self.value_ty(*v)?);
            }
        }
        let ret = self.local_ty(dest.local)?;
        // One extern per signature: `balance` of a `Customer` and of a `Wallet` are
        // `test::balance` and `test::balance_2` (rule 2 checks a call against one signature).
        let mut full = format!("test::{name}");
        let mut n = 1;
        while let Some(e) = self.cx.module.externs.iter().find(|e| e.name == full) {
            if e.params == params && e.ret == ret {
                break;
            }
            n += 1;
            full = format!("test::{name}_{n}");
        }
        self.cx.declare_test_extern(&full, params, ret);
        self.call_def(full, items, dest, span)
    }

    pub(crate) fn method_op(name: &str) -> Option<Op> {
        Some(match name {
            "reserve" => Op::LedgerReserve,
            "credit" => Op::LedgerCredit,
            "post" => Op::LedgerPost,
            "void" => Op::LedgerVoid,
            "capture" => Op::LedgerCapture,
            "split_by" => Op::LedgerSplitBy,
            "hold_funds" => Op::LedgerHoldFunds,
            "absorb_into" => Op::LedgerAbsorb,
            "percent" => Op::AmountPercent,
            "times" => Op::AmountTimes,
            "divided_by" => Op::AmountDividedBy,
            "checked_sub" => Op::AmountCheckedSub,
            "into_money" => Op::RemainderIntoMoney,
            "derive" => Op::IdemDerive,
            "verify_pin" => Op::DirectoryVerifyPin,
            "apply" => Op::QuoteApply,
            "map" => Op::ListMap,
            "len" => Op::ListLen,
            _ => return None,
        })
    }

    pub(crate) fn call(
        &mut self,
        callee: &Callee,
        args: &[CallArg],
        dest: &Place,
        span: Span,
    ) -> R<()> {
        let (mut items, named) = self.call_args(args, span)?;
        match callee {
            Callee::Def(d) => {
                // A tariff is its pure fn (ADR-0052 S8).
                let target = match &self.cx.p.defs[*d].kind {
                    DefKind::Tariff { func, .. } => {
                        func.ok_or_else(|| "a tariff without its function".to_owned())?
                    }
                    _ => *d,
                };
                let name = self.cx.def_name(target);
                items.extend(named.into_iter().map(|(_, i)| i));
                self.call_def(name, items, dest, span)
            }
            Callee::Rail(d, op) if op == "expect" => {
                items.insert(0, Item::Word(self.cx.def_name(*d)));
                self.op(Op::LedgerExpect, items, named, dest, span)
            }
            Callee::Rail(_, op) if op == "status" => self.status(items, dest, span),
            Callee::Method(m) if m == "status" => self.status(items, dest, span),
            Callee::Rail(d, op) => {
                let name = format!("{}::{op}", self.cx.def_name(*d));
                items.extend(named.into_iter().map(|(_, i)| i));
                self.rail_call(name, items, dest, span)
            }
            Callee::Method(m) if TEST_METHODS.contains(&m.as_str()) => {
                self.test_call(m, items, named, dest, span)
            }
            Callee::Method(m) => {
                let op = Self::method_op(m).ok_or_else(|| format!("no IR for method `{m}`"))?;
                self.op(op, items, named, dest, span)
            }
            Callee::Static(ty, f) => {
                let op = match (ty.as_str(), f.as_str()) {
                    ("IdemKey", "new") => Op::IdemNew,
                    ("IdemKey", "from") => Op::IdemFrom,
                    ("Merchant", "find") => Op::DirectoryFindMerchant,
                    _ => return Err(format!("no IR for `{ty}::{f}`")),
                };
                self.op(op, items, named, dest, span)
            }
            Callee::Prelude(f) if TEST_FUNCTIONS.contains(&f.as_str()) => {
                self.test_call(f, items, named, dest, span)
            }
            Callee::Prelude(f) => {
                let op = match f.as_str() {
                    "convert" => Op::LedgerConvert,
                    "sum" => Op::AmountSum,
                    "sms" => Op::NotifySms,
                    "split" => {
                        let mut parts = items.split_off(1.min(items.len()));
                        parts = vec![Item::List(std::mem::take(&mut parts))];
                        items.append(&mut parts);
                        Op::Split
                    }
                    _ => return Err(format!("no IR for prelude `{f}`")),
                };
                self.op(op, items, named, dest, span)
            }
            // A rate may be a network wait, so a quote ends the segment (ADR-0033 decision 18).
            Callee::Builtin(f) if f == "fx::quote" => {
                let live = vec![("live".to_owned(), Item::List(Vec::new()))];
                self.emit(Op::Checkpoint, vec![Item::Id("seg".to_owned())], live, span)?;
                self.op(Op::FxQuote, items, named, dest, span)
            }
            Callee::Builtin(f) => Err(format!("no IR for `{f}`")),
            Callee::Escalate => self.op(Op::Escalate, items, named, dest, span),
            Callee::ListNext => Err("`list.next` outside a loop header".to_owned()),
            Callee::Value(Operand::Item(Res::Def(d), tail)) if tail.is_empty() => {
                let name = self.cx.def_name(*d);
                items.extend(named.into_iter().map(|(_, i)| i));
                self.call_def(name, items, dest, span)
            }
            Callee::Value(f) => {
                let head = self.operand(f, span)?;
                items.insert(0, head);
                self.op(Op::CallValue, items, named, dest, span)
            }
        }
    }

    pub(crate) fn binary(
        &mut self,
        op: BinOp,
        a: &Operand,
        b: &Operand,
        dest: &Place,
        span: Span,
    ) -> R<()> {
        let items = vec![self.operand(a, span)?, self.operand(b, span)?];
        let head = match items.first() {
            Some(Item::Val(v)) => self.value_ty(*v)?.head().map(str::to_owned),
            _ => None,
        };
        let (amount, money) = (
            head.as_deref() == Some("Amount"),
            head.as_deref() == Some("Money"),
        );
        let code = match op {
            BinOp::Add if money => Op::MergeMoney,
            BinOp::Add if amount => Op::AddAmount,
            BinOp::Sub if amount => Op::SubAmount,
            BinOp::Add => Op::Add,
            BinOp::Sub => Op::Sub,
            BinOp::Mul => Op::Mul,
            BinOp::Div => Op::Div,
            BinOp::Eq => Op::CmpEq,
            BinOp::Ne => Op::CmpNe,
            BinOp::Lt => Op::CmpLt,
            BinOp::Le => Op::CmpLe,
            BinOp::Gt => Op::CmpGt,
            BinOp::Ge => Op::CmpGe,
            other => return Err(format!("no IR for {other:?}")),
        };
        self.op(code, items, Vec::new(), dest, span)
    }

    pub(crate) fn assign(&mut self, dest: &Place, value: &Rvalue, span: Span) -> R<()> {
        match value {
            Rvalue::Use(Operand::Place(place, mode)) => {
                let slot = self.use_place(place, *mode, span)?;
                self.put(dest, slot)
            }
            Rvalue::Use(Operand::Lit(lit)) => {
                let ty = self.local_ty(dest.local)?;
                match self.lit(lit, span)? {
                    Item::Val(v) => self.put(dest, Slot::Val(v)),
                    item => {
                        let v = self.emit_value(
                            &self.hint(dest.local),
                            ty,
                            Op::ConstDur,
                            vec![item],
                            span,
                        )?;
                        self.put(dest, Slot::Val(v))
                    }
                }
            }
            Rvalue::Use(Operand::Item(res, tail)) => {
                let variant = match res {
                    Res::PreludeValue(v) if v.is_variant() => Some(v.as_str().to_owned()),
                    Res::Def(d) if matches!(self.cx.p.defs[*d].kind, DefKind::Variant { .. }) => {
                        Some(self.cx.p.text(self.cx.p.defs[*d].name.symbol).to_owned())
                    }
                    _ => None,
                };
                let (op, items) = match variant {
                    Some(name) => (Op::EnumMake, vec![Item::Word(name)]),
                    None => {
                        let item = self.operand(&Operand::Item(*res, tail.clone()), span)?;
                        (Op::ConstItem, vec![item])
                    }
                };
                self.op(op, items, Vec::new(), dest, span)
            }
            Rvalue::Str(pieces) => {
                let mut items = Vec::new();
                for piece in pieces {
                    items.push(match piece {
                        StrPiece::Text(t) => Item::Str(t.clone()),
                        StrPiece::Value(o) => self.operand(o, span)?,
                    });
                }
                let plain = items.iter().all(|i| matches!(i, Item::Str(_)));
                let op = if plain && items.len() <= 1 {
                    Op::ConstStr
                } else {
                    Op::Format
                };
                self.op(op, items, Vec::new(), dest, span)
            }
            Rvalue::Binary(op, a, b) => self.binary(*op, a, b, dest, span),
            Rvalue::Unary(op, a) => {
                let code = match op {
                    UnOp::Not => Op::Not,
                    UnOp::Neg => Op::Neg,
                };
                let item = self.operand(a, span)?;
                self.op(code, vec![item], Vec::new(), dest, span)
            }
            Rvalue::Tuple(ops) if ops.is_empty() => self.put(dest, Slot::Unit),
            Rvalue::Tuple(ops) => {
                let items = self.operands(ops, span)?;
                self.op(Op::TupleMake, items, Vec::new(), dest, span)
            }
            Rvalue::List(ops) => {
                let items = self.operands(ops, span)?;
                // A list of `split` parts is typed as the parts' union; the IR says what the
                // elements are (`[10%, 20%]` is `[Percent]`).
                let mut tys = Vec::new();
                for item in &items {
                    if let Item::Val(v) = item {
                        tys.push(self.value_ty(*v)?);
                    }
                }
                let declared = self.local_ty(dest.local)?;
                let actual = match tys.split_first() {
                    Some((t, rest)) if tys.len() == items.len() && rest.iter().all(|r| r == t) => {
                        Ty::List(Box::new(t.clone()))
                    }
                    _ => declared,
                };
                let hint = self.hint(dest.local);
                let v = self.emit_value(&hint, actual, Op::ListMake, items, span)?;
                self.put(dest, Slot::Val(v))
            }
            Rvalue::Variant(name, ops) => {
                let mut items = vec![Item::Word(name.clone())];
                items.extend(self.operands(ops, span)?);
                self.op(Op::EnumMake, items, Vec::new(), dest, span)
            }
            Rvalue::Closure(id) => self.closure(*id, dest, span),
        }
    }

    pub(crate) fn closure(&mut self, id: usize, dest: &Place, span: Span) -> R<()> {
        let body: &'a Body = self.body;
        let closure = body.closures.get(id).ok_or("no such closure")?;
        let name = format!("{}$c{id}", self.name);
        let mut captured = Vec::new();
        let mut params = Vec::new();
        for c in &closure.captures {
            params.push(c.local);
            captured.push(self.operand(&Operand::Place(Place::local(c.local), c.mode), span)?);
        }
        params.push(closure.param);
        self.cx.queue.push_back(Job {
            body,
            kind: FnKind::Closure,
            name: name.clone(),
            start: closure.entry,
            params,
            arm: None,
            ret: None,
            deadline: None,
            audit: self.audit,
        });
        let named = vec![("captured".to_owned(), Item::List(captured))];
        self.op(Op::ClosureMake, vec![Item::Fun(name)], named, dest, span)
    }

    pub(crate) fn schedule(&mut self, defer: &'a mir::Defer) -> R<()> {
        let span = defer.span;
        let id = u32::try_from(self.cx.module.defers.len()).unwrap_or(u32::MAX);
        let probe = self.operand(&defer.probe, span)?;
        let mut named = vec![("probe".to_owned(), probe)];
        for a in &defer.header {
            let item = self.operand(&a.value, span)?;
            named.push((a.name.clone().unwrap_or_default(), item));
        }
        let mut captured = Vec::new();
        let mut tys = Vec::new();
        let mut params = Vec::new();
        for c in &defer.captures {
            let place = Place::local(c.local);
            let ty = self.local_ty(c.local)?;
            tys.push(ty);
            params.push(c.local);
            captured.push(self.operand(&Operand::Place(place, c.mode), span)?);
        }
        named.push(("captured".to_owned(), Item::List(captured)));
        self.emit(
            Op::DeferSchedule,
            vec![Item::Id(id.to_string())],
            named,
            span,
        )?;
        let body: &'a Body = self.body;
        let TerminatorKind::Switch { arms, .. } = &body.blocks[defer.entry].terminator.kind else {
            return Err("a defer does not start with a switch".to_owned());
        };
        let prefix = format!("{}$d", self.name);
        let local = self
            .cx
            .module
            .defers
            .iter()
            .filter(|d| d.committed.starts_with(&prefix))
            .count();
        let mut names = HashMap::new();
        for (variant, block) in arms {
            // Stable per function: a scheduled defer's row names it, across deploys (ADR-0036).
            let arm = format!("{}$d{local}${}", self.name, variant.to_lowercase());
            names.insert(variant.as_str(), arm.clone());
            self.cx.queue.push_back(Job {
                body,
                kind: FnKind::Arm,
                name: arm,
                start: *block,
                params: params.clone(),
                arm: Some((defer.outcome, variant.clone())),
                ret: Some(Ty::unit()),
                deadline: None,
                audit: self.audit,
            });
        }
        let mut arm = |v: &str| {
            names
                .remove(v)
                .ok_or_else(|| format!("a defer has no `{v}` arm"))
        };
        let (committed, aborted, timeout) = (arm("Committed")?, arm("Aborted")?, arm("Timeout")?);
        self.cx.module.defers.push(Defer {
            id,
            captured: tys,
            committed,
            aborted,
            timeout,
        });
        Ok(())
    }
}
