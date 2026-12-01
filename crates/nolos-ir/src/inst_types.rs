//! Verifier rule 2 for instructions: each opcode's operands and results (`docs/05-ir.md` §2).
//! Hold names are compared by shape: a function is generic in them (ADR-0021).

use crate::verify::V;
use crate::*;

type Check = Result<(), String>;

fn amount(t: &Ty) -> bool {
    t.head() == Some("Amount")
}

fn is(t: &Ty, heads: &[&str]) -> bool {
    t.head().is_some_and(|h| heads.contains(&h))
}

fn want(ok: bool, text: impl FnOnce() -> String) -> Check {
    if ok {
        Ok(())
    } else {
        Err(text())
    }
}

fn same(a: &Ty, b: &Ty) -> Check {
    want(a.same_shape(b), || format!("`{a}` where `{b}` belongs"))
}

fn targ(t: &Ty, i: usize) -> Option<&Ty> {
    match t {
        Ty::Con(_, args) => args
            .iter()
            .filter_map(|a| match a {
                TyArg::Ty(t) => Some(t),
                _ => None,
            })
            .nth(i),
        _ => None,
    }
}

impl V<'_> {
    /// The type of positional operand `i`, which must be a value.
    fn arg(&self, inst: &Inst, i: usize) -> Result<Ty, String> {
        self.item_ty(inst.items.get(i), i)
    }

    fn item_ty(&self, item: Option<&Item>, i: usize) -> Result<Ty, String> {
        match item {
            Some(Item::Val(v)) => self
                .ty(*v)
                .cloned()
                .ok_or_else(|| format!("operand {i} has no type")),
            Some(other) => Err(format!("operand {i} is not a value: {other:?}")),
            None => Err(format!("operand {i} is missing")),
        }
    }

    /// Operand `i`, or `None` for a named constant such as an account.
    fn arg_or_name(&self, inst: &Inst, i: usize) -> Result<Option<Ty>, String> {
        match inst.items.get(i) {
            Some(Item::Word(_)) => Ok(None),
            item => self.item_ty(item, i).map(Some),
        }
    }

    fn word(inst: &Inst, i: usize) -> Result<&str, String> {
        match inst.items.get(i) {
            Some(Item::Word(w)) => Ok(w),
            _ => Err(format!("operand {i} must be a name")),
        }
    }

    fn count(inst: &Inst, n: usize) -> Check {
        want(inst.items.len() == n, || {
            format!("takes {n} operands, not {}", inst.items.len())
        })
    }

    fn none(inst: &Inst) -> Check {
        want(inst.results.is_empty(), || "has no result".to_owned())
    }

    /// The type of the only result.
    fn result(&self, inst: &Inst) -> Result<Ty, String> {
        match inst.results.as_slice() {
            [r] => self
                .ty(*r)
                .cloned()
                .ok_or_else(|| "no result type".to_owned()),
            r => Err(format!("has one result, not {}", r.len())),
        }
    }

    fn result_is(&self, inst: &Inst, name: &str) -> Check {
        let t = self.result(inst)?;
        want(t.head() == Some(name), || {
            format!("yields `{name}`, not `{t}`")
        })
    }

    /// A string literal is a `String`, or a `Reason` where one is expected (`01` §3.6).
    fn text(&self, inst: &Inst) -> Check {
        let t = self.result(inst)?;
        want(is(&t, &["String", "Reason"]), || format!("yields `{t}`"))
    }

    fn account(&self, inst: &Inst, i: usize) -> Check {
        match self.arg_or_name(inst, i)? {
            Some(t) => want(is(&t, &["Wallet", "Account"]), || {
                format!("`{t}` is not an account")
            }),
            None => Ok(()),
        }
    }

    fn constant(&self, inst: &Inst, ty: &str, ok: bool) -> Check {
        want(ok, || "has the wrong kind of literal".to_owned())?;
        Self::count(inst, 1)?;
        self.result_is(inst, ty)
    }

    /// What a function operand takes and yields.
    fn function(&self, inst: &Inst, i: usize) -> Result<(Vec<Ty>, Ty), String> {
        if let Some(Item::Fun(name)) = inst.items.get(i) {
            let (params, ret, _) = self
                .m
                .signature(name)
                .ok_or_else(|| format!("no function @{name}"))?;
            return Ok((params, ret));
        }
        match self.arg(inst, i)? {
            Ty::Fn(params, ret) => Ok((params, *ret)),
            t => Err(format!("`{t}` is not a function")),
        }
    }

    /// Checks `%l, f`: `f` takes the elements of `%l`. Returns what it yields.
    fn mapper(&self, inst: &Inst, list: usize, f: usize) -> Result<Ty, String> {
        let elem = match self.arg(inst, list)? {
            Ty::List(e) => *e,
            t => return Err(format!("`{t}` is not a list")),
        };
        let (params, ret) = self.function(inst, f)?;
        match params.as_slice() {
            [p] => same(&elem, p)?,
            _ => return Err("the function must take one argument".to_owned()),
        }
        Ok(ret)
    }

    fn scalar(&self, inst: &Inst) -> Check {
        Self::count(inst, 2)?;
        let (a, b, r) = (self.arg(inst, 0)?, self.arg(inst, 1)?, self.result(inst)?);
        let num = |t: &Ty| is(t, &["Int", "Decimal"]);
        let scaled = (amount(&a) && b.head() == Some("Int") && inst.op == Op::Mul)
            || (a.head() == Some("Int") && amount(&b) && inst.op == Op::Mul);
        want((num(&a) && a == b) || scaled, || {
            format!("on `{a}` and `{b}`")
        })?;
        same(&r, if amount(&b) { &b } else { &a })
    }

    fn compare(&self, inst: &Inst) -> Check {
        Self::count(inst, 2)?;
        self.result_is(inst, "Bool")?;
        match (self.arg_or_name(inst, 0)?, self.arg_or_name(inst, 1)?) {
            (Some(a), Some(b)) => same(&a, &b),
            _ => Ok(()),
        }
    }

    fn read(&self, inst: &Inst) -> Check {
        Self::count(inst, 1)?;
        let on = self.arg(inst, 0)?;
        let r = self.result(inst)?;
        let field = match inst.get("field") {
            Some(Item::Word(f)) => f.clone(),
            Some(Item::Int(i)) => i.to_string(),
            _ => return Err("names no `field`".to_owned()),
        };
        let field = &field;
        if let Some(fields) = self.m.fields(&on) {
            let found = fields.iter().find(|(n, _)| n == field);
            let (_, t) = found.ok_or_else(|| format!("`{on}` has no field `{field}`"))?;
            same(&r, t)?;
        }
        Ok(())
    }

    /// `vals` are the operands from `from` on, against `want`; `()` stands for a unit value.
    fn parts(&self, inst: &Inst, from: usize, tys: &[Ty]) -> Check {
        let vals = inst.items.get(from..).unwrap_or(&[]);
        want(vals.len() == tys.len(), || {
            format!("needs {} parts, not {}", tys.len(), vals.len())
        })?;
        for (i, (item, t)) in vals.iter().zip(tys).enumerate() {
            if *item != Item::Word("()".to_owned()) {
                same(&self.item_ty(Some(item), i)?, t)?;
            }
        }
        Ok(())
    }

    fn unpack(&self, inst: &Inst) -> Check {
        Self::count(inst, 1)?;
        let on = self.arg(inst, 0)?;
        let tuple = matches!(on, Ty::Tuple(_));
        want(tuple == (inst.op == Op::TupleUnpack), || {
            format!("cannot take `{on}` apart")
        })?;
        let fields = self.m.fields(&on).ok_or("cannot be taken apart")?;
        want(fields.len() == inst.results.len(), || {
            format!("yields {} parts", fields.len())
        })?;
        for (&r, (_, t)) in inst.results.iter().zip(&fields) {
            if let Some(found) = self.ty(r) {
                same(found, t)?;
            }
        }
        Ok(())
    }

    fn make(&self, inst: &Inst) -> Check {
        let r = self.result(inst)?;
        match inst.op {
            Op::TupleMake => match &r {
                Ty::Tuple(ts) => self.parts(inst, 0, ts),
                t => Err(format!("yields `{t}`, not a tuple")),
            },
            Op::RecordMake => {
                want(Self::word(inst, 0)? == r.head().unwrap_or(""), || {
                    format!("does not make `{r}`")
                })?;
                let fields = self.m.fields(&r).ok_or("not a record")?;
                let tys: Vec<Ty> = fields.into_iter().map(|(_, t)| t).collect();
                self.parts(inst, 1, &tys)
            }
            _ => {
                let v = Self::word(inst, 0)?;
                let lower = v.to_lowercase();
                let payload = self.m.payload(&r, v).or_else(|| self.m.payload(&r, &lower));
                self.parts(
                    inst,
                    1,
                    &payload.ok_or_else(|| format!("`{r}` has no `{v}`"))?,
                )
            }
        }
    }

    fn list_make(&self, inst: &Inst) -> Check {
        match self.result(inst)? {
            Ty::List(e) => {
                let tys = vec![(*e).clone(); inst.items.len()];
                self.parts(inst, 0, &tys)
            }
            t => Err(format!("yields `{t}`, not a list")),
        }
    }

    fn closure_make(&self, inst: &Inst) -> Check {
        let Some(Item::Fun(name)) = inst.items.first() else {
            return Err("names no function".to_owned());
        };
        let (params, ret, _) = self
            .m
            .signature(name)
            .ok_or_else(|| format!("no function @{name}"))?;
        let Some(Item::List(captured)) = inst.get("captured") else {
            return Err("has no `captured`".to_owned());
        };
        let Ty::Fn(takes, yields) = self.result(inst)? else {
            return Err("does not yield a function".to_owned());
        };
        want(params.len() == captured.len() + takes.len(), || {
            format!("@{name} takes {} parameters", params.len())
        })?;
        same(&yields, &ret)
    }

    fn call_value(&self, inst: &Inst) -> Check {
        let (params, ret) = self.function(inst, 0)?;
        self.parts(inst, 1, &params)?;
        if ret == Ty::unit() {
            Self::none(inst)
        } else {
            same(&self.result(inst)?, &ret)
        }
    }

    fn money_math(&self, inst: &Inst) -> Check {
        let r = self.result(inst)?;
        let (take, by, yields_amount): (&str, Option<&str>, bool) = match inst.op {
            Op::AmountPercent => ("Amount", Some("Percent"), true),
            Op::AmountTimes => ("Amount", Some("Decimal"), true),
            Op::AmountDividedBy => ("Amount", Some("Int"), true),
            _ => ("Amount", Some("Amount"), false),
        };
        let a = self.arg(inst, 0)?;
        want(a.head() == Some(take), || format!("on `{a}`"))?;
        let b = self.arg(inst, 1)?;
        want(b.head() == by, || format!("by `{b}`"))?;
        if yields_amount {
            same(&r, &a)
        } else {
            let inner = targ(&r, 0).ok_or("yields an Option")?;
            want(r.head() == Some("Option"), || format!("yields `{r}`"))?;
            same(inner, &a)
        }
    }

    fn hold(&self, inst: &Inst, i: usize) -> Result<Ty, String> {
        let t = self.arg(inst, i)?;
        want(is(&t, &["Hold", "Collection"]), || {
            format!("`{t}` is not a hold")
        })?;
        Ok(t)
    }

    fn reserve(&self, inst: &Inst) -> Check {
        self.account(inst, 0)?;
        let a = self.arg(inst, 1)?;
        want(amount(&a), || format!("reserves `{a}`"))?;
        let r = self.result(inst)?;
        let ok = r.head() == Some("Result") && targ(&r, 0).is_some_and(|t| is(t, &["Hold"]));
        want(ok, || format!("yields `{r}`"))
    }

    fn post(&self, inst: &Inst) -> Check {
        let h = self.hold(inst, 0)?;
        let e = self.arg(inst, 1)?;
        want(is(&e, &["Receipt"]), || {
            format!("needs a Receipt, not `{e}`")
        })?;
        if h.head() == Some("Collection") {
            self.result_is(inst, "Money")
        } else {
            Self::none(inst)
        }
    }

    fn escalate(&self, inst: &Inst) -> Check {
        Self::none(inst)?;
        let v = self.arg(inst, 0)?;
        want(
            is(&v, &["Hold", "Collection", "Probe", "Money", "Remainder"]),
            || format!("cannot escalate `{v}`"),
        )?;
        match inst.items.get(1) {
            Some(_) => {
                let e = self.arg(inst, 1)?;
                want(is(&e, &["Receipt", "Abort", "Probe"]), || {
                    format!("`{e}` is not evidence")
                })
            }
            None => Ok(()),
        }
    }

    fn rail_call(&self, inst: &Inst) -> Check {
        let Some(Item::Call(head, _)) = inst.items.first() else {
            return Err("names no operation".to_owned());
        };
        let rail = head.rsplit_once("::").map_or("", |(r, _)| r);
        want(self.m.rails.iter().any(|r| r.name == rail), || {
            format!("no rail `{rail}`")
        })?;
        match inst.get("key") {
            Some(Item::Val(k)) => want(self.ty(*k).and_then(Ty::head) == Some("IdemKey"), || {
                "the key is not an IdemKey".to_owned()
            })?,
            _ => return Err("has no key".to_owned()),
        }
        self.result_is(inst, "Outcome")
    }

    fn split(&self, inst: &Inst) -> Check {
        let m = self.arg(inst, 0)?;
        want(is(&m, &["Money"]), || format!("splits `{m}`"))?;
        want(matches!(inst.items.get(1), Some(Item::List(_))), || {
            "needs a list of parts".to_owned()
        })?;
        want(!inst.results.is_empty(), || "has no results".to_owned())?;
        for &r in &inst.results {
            if let Some(t) = self.ty(r) {
                want(is(t, &["Money", "Remainder"]), || format!("yields `{t}`"))?;
            }
        }
        Ok(())
    }

    /// Rule 6.
    pub(crate) fn hold_identity(&mut self, inst: &Inst) {
        if !matches!(inst.op, Op::LedgerPost | Op::LedgerVoid | Op::Escalate) {
            return;
        }
        if let (Ok(h), Ok(e)) = (self.arg(inst, 0), self.arg(inst, 1)) {
            let held = is(&h, &["Hold", "Collection"]);
            let proof = is(&e, &["Receipt", "Abort", "Probe"]);
            if held && proof && h.hold() != e.hold() {
                self.err(6, format!("`{e}` used with `{h}`"));
            }
        }
    }

    fn check_inst(&self, inst: &Inst) -> Check {
        let lit = inst.items.first();
        match inst.op {
            Op::ConstInt => self.constant(inst, "Int", matches!(lit, Some(Item::Int(_)))),
            Op::ConstBool => {
                let ok = matches!(lit, Some(Item::Word(w)) if w == "true" || w == "false");
                self.constant(inst, "Bool", ok)
            }
            Op::ConstStr => {
                want(matches!(lit, None | Some(Item::Str(_))), || {
                    "needs a string".to_owned()
                })?;
                self.text(inst)
            }
            Op::ConstDur => self.constant(inst, "Duration", matches!(lit, Some(Item::Word(_)))),
            Op::ConstAmount => {
                self.constant(inst, "Amount", matches!(lit, Some(Item::Amount { .. })))
            }
            Op::ConstPercent => self.constant(inst, "Percent", matches!(lit, Some(Item::Str(_)))),
            Op::ConstDecimal => self.constant(inst, "Decimal", matches!(lit, Some(Item::Str(_)))),
            Op::ConstMsisdn => self.constant(inst, "Msisdn", matches!(lit, Some(Item::Str(_)))),
            Op::ConstUnit => {
                Self::count(inst, 0)?;
                same(&self.result(inst)?, &Ty::unit())
            }
            Op::ConstItem => {
                Self::count(inst, 1)?;
                want(matches!(lit, Some(Item::Word(_) | Item::Fun(_))), || {
                    "needs a name".to_owned()
                })?;
                self.result(inst).map(|_| ())
            }
            Op::Format => self.text(inst),
            Op::AddAmount | Op::SubAmount => {
                Self::count(inst, 2)?;
                let (a, b, r) = (self.arg(inst, 0)?, self.arg(inst, 1)?, self.result(inst)?);
                want(amount(&a) && a == b, || format!("on `{a}` and `{b}`"))?;
                same(&r, &a)
            }
            Op::MergeMoney => {
                Self::count(inst, 2)?;
                let (a, b, r) = (self.arg(inst, 0)?, self.arg(inst, 1)?, self.result(inst)?);
                want(is(&a, &["Money"]) && a == b, || {
                    format!("on `{a}` and `{b}`")
                })?;
                same(&r, &a)
            }
            Op::Add | Op::Sub | Op::Mul | Op::Div => self.scalar(inst),
            Op::Neg => {
                Self::count(inst, 1)?;
                let (a, r) = (self.arg(inst, 0)?, self.result(inst)?);
                want(is(&a, &["Int", "Decimal", "Amount"]), || {
                    format!("on `{a}`")
                })?;
                same(&r, &a)
            }
            Op::Not => {
                Self::count(inst, 1)?;
                let a = self.arg(inst, 0)?;
                want(is(&a, &["Bool"]), || format!("on `{a}`"))?;
                self.result_is(inst, "Bool")
            }
            Op::Split => self.split(inst),
            Op::CmpEq | Op::CmpNe | Op::CmpLt | Op::CmpLe | Op::CmpGt | Op::CmpGe => {
                self.compare(inst)
            }
            Op::Read => self.read(inst),
            Op::TupleMake | Op::RecordMake | Op::EnumMake => self.make(inst),
            Op::TupleUnpack | Op::RecordUnpack => self.unpack(inst),
            Op::ListMake => self.list_make(inst),
            Op::ListMap => {
                let ret = self.mapper(inst, 0, 1)?;
                same(&self.result(inst)?, &Ty::List(Box::new(ret)))
            }
            Op::ListLen => {
                want(matches!(self.arg(inst, 0)?, Ty::List(_)), || {
                    "needs a list".to_owned()
                })?;
                self.result_is(inst, "Int")
            }
            Op::ClosureMake => self.closure_make(inst),
            // `verify` checks a call's signature against the module.
            Op::Call => self.call_named(inst),
            Op::CallValue => self.call_value(inst),
            Op::AmountPercent | Op::AmountTimes | Op::AmountDividedBy | Op::AmountCheckedSub => {
                self.money_math(inst)
            }
            Op::AmountSum => {
                let l = self.arg(inst, 0)?;
                let r = self.result(inst)?;
                want(amount(&r), || format!("yields `{r}`"))?;
                same(&l, &Ty::List(Box::new(r)))
            }
            Op::QuoteApply => {
                let q = self.arg(inst, 0)?;
                want(is(&q, &["Quote"]), || format!("on `{q}`"))?;
                let a = self.arg(inst, 1)?;
                want(amount(&a), || format!("applies to `{a}`"))?;
                self.result_is(inst, "Amount")
            }
            Op::RemainderIntoMoney => {
                let a = self.arg(inst, 0)?;
                want(is(&a, &["Remainder"]), || format!("on `{a}`"))?;
                self.result_is(inst, "Money")
            }
            Op::IdemNew => {
                Self::count(inst, 0)?;
                self.result_is(inst, "IdemKey")
            }
            Op::IdemFrom => {
                self.arg(inst, 0)?;
                self.result_is(inst, "IdemKey")
            }
            Op::DirectoryVerifyPin => {
                let (c, pin) = (self.arg(inst, 0)?, self.arg(inst, 1)?);
                want(is(&c, &["Customer"]), || format!("verifies a PIN of `{c}`"))?;
                want(is(&pin, &["Pin"]), || format!("verifies `{pin}`"))?;
                self.result_is(inst, "Result")
            }
            Op::DirectoryFindMerchant => {
                let code = self.arg(inst, 0)?;
                want(is(&code, &["MerchantCode"]), || {
                    format!("finds by `{code}`")
                })?;
                self.result_is(inst, "Option")
            }
            Op::IdemDerive => {
                let k = self.arg(inst, 0)?;
                want(is(&k, &["IdemKey"]), || format!("derives from `{k}`"))?;
                self.result_is(inst, "IdemKey")
            }
            Op::LedgerReserve => self.reserve(inst),
            Op::LedgerExpect => {
                Self::word(inst, 0)?;
                let a = self.arg(inst, 1)?;
                want(amount(&a), || format!("expects `{a}`"))?;
                self.result_is(inst, "Collection")
            }
            Op::LedgerPost => self.post(inst),
            Op::LedgerVoid => {
                Self::none(inst)?;
                self.hold(inst, 0)?;
                let e = self.arg(inst, 1)?;
                want(is(&e, &["Abort", "Reason", "String"]), || {
                    format!("needs an Abort or a Reason, not `{e}`")
                })
            }
            Op::LedgerCredit => {
                Self::none(inst)?;
                self.account(inst, 0)?;
                let m = self.arg(inst, 1)?;
                want(is(&m, &["Money", "Remainder"]), || format!("credits `{m}`"))
            }
            Op::LedgerCapture => {
                self.hold(inst, 0)?;
                self.result_is(inst, "Money")
            }
            Op::LedgerHoldFunds => {
                self.account(inst, 0)?;
                let m = self.arg(inst, 1)?;
                want(is(&m, &["Money"]), || format!("holds `{m}`"))?;
                self.result_is(inst, "Hold")
            }
            Op::LedgerSplitBy => {
                self.hold(inst, 0)?;
                let ret = self.mapper(inst, 1, 2)?;
                want(amount(&ret), || format!("splits by `{ret}`"))?;
                want(matches!(self.result(inst)?, Ty::List(_)), || {
                    "yields a list".to_owned()
                })
            }
            Op::LedgerConvert => {
                let (m, q) = (self.arg(inst, 0)?, self.arg(inst, 1)?);
                want(is(&m, &["Money"]), || format!("converts `{m}`"))?;
                want(is(&q, &["Quote"]), || format!("needs a Quote, not `{q}`"))?;
                self.result_is(inst, "Result")
            }
            Op::LedgerAbsorb => {
                Self::none(inst)?;
                let r = self.arg(inst, 0)?;
                want(is(&r, &["Remainder"]), || format!("absorbs `{r}`"))?;
                self.account(inst, 1)
            }
            Op::FxQuote => {
                Self::word(inst, 0)?;
                Self::word(inst, 1)?;
                let r = self.result(inst)?;
                let quote = targ(&r, 0).is_some_and(|t| is(t, &["Quote"]));
                want(r.head() == Some("Result") && quote, || {
                    format!("yields `{r}`")
                })
            }
            Op::Escalate => self.escalate(inst),
            Op::Checkpoint => {
                Self::none(inst)?;
                want(matches!(lit, Some(Item::Id(_))), || {
                    "names no segment".to_owned()
                })?;
                want(matches!(inst.get("live"), Some(Item::List(_))), || {
                    "has no `live`".to_owned()
                })
            }
            Op::RailCall => self.rail_call(inst),
            Op::ProbeStatus => {
                let p = self.arg(inst, 0)?;
                want(is(&p, &["Probe"]), || format!("asks `{p}`"))?;
                self.result_is(inst, "Outcome")
            }
            Op::DeferSchedule => self.schedule(inst),
            Op::NotifySms => {
                Self::none(inst)?;
                let (to, text) = (self.arg(inst, 0)?, self.arg(inst, 1)?);
                want(is(&to, &["Msisdn"]), || format!("sends to `{to}`"))?;
                want(is(&text, &["String"]), || format!("sends `{text}`"))
            }
            Op::JournalEmit => {
                Self::none(inst)?;
                Self::word(inst, 0)?;
                want(matches!(inst.items.get(1), Some(Item::List(_))), || {
                    "needs a list of values".to_owned()
                })
            }
        }
    }

    fn call_named(&self, inst: &Inst) -> Check {
        let Some(Item::Call(head, args)) = inst.items.first() else {
            return Err("names no function".to_owned());
        };
        let name = head.strip_prefix('@').ok_or("names no function")?;
        let (params, ret, _) = self
            .m
            .signature(name)
            .ok_or_else(|| format!("no function @{name}"))?;
        want(args.len() == params.len(), || {
            format!("@{name} takes {} arguments", params.len())
        })?;
        for (i, (a, p)) in args.iter().zip(&params).enumerate() {
            if *a != Item::Word("()".to_owned()) && !matches!(a, Item::Fun(_)) {
                same(&self.item_ty(Some(a), i)?, p)?;
            }
        }
        if ret == Ty::unit() {
            Self::none(inst)
        } else {
            same(&self.result(inst)?, &ret)
        }
    }

    fn schedule(&self, inst: &Inst) -> Check {
        let Some(Item::Id(id)) = inst.items.first() else {
            return Err("names no defer".to_owned());
        };
        let defer = self.m.defers.iter().find(|d| d.id.to_string() == *id);
        let defer = defer.ok_or_else(|| format!("no defer #{id}"))?;
        for arm in [&defer.committed, &defer.aborted, &defer.timeout] {
            want(self.m.functions.iter().any(|f| f.name == *arm), || {
                format!("defer #{id} has no arm @{arm}")
            })?;
        }
        want(matches!(inst.get("probe"), Some(Item::Val(_))), || {
            "has no probe".to_owned()
        })?;
        want(
            inst.get("every").is_some() && inst.get("until").is_some(),
            || "needs `every` and `until`".to_owned(),
        )?;
        let Some(Item::List(captured)) = inst.get("captured") else {
            return Err("has no `captured`".to_owned());
        };
        want(captured.len() == defer.captured.len(), || {
            "captures the wrong number of values".to_owned()
        })
    }

    /// Rule 2 for one instruction.
    pub(crate) fn inst_types(&mut self, inst: &Inst) {
        if let Err(e) = self.check_inst(inst) {
            self.err(2, format!("{}: {e}", inst.op.as_str()));
        }
    }
}
