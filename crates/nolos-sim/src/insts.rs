//! What each instruction does (ADR-0046): the simulator's half of `nolos-codegen-ts`'s
//! `insts.rs`, on the runtime's semantics, inside the segment the interpreter is running.

use nolos_ir::{Inst, Item, Op, Ty};

use crate::interp::{amount_of, amount_ty, hold_of, int_of, str_of, Interp, Seg};
use crate::testing::{UNKNOWN_MERCHANT, WRONG_PIN};
use crate::value::{millis, Amount, Decimal, Value};
use crate::world::{DeferRow, Frame, Outbox, RowState, RunRec, World};
use crate::SimError;

impl Interp<'_> {
    pub(crate) fn inst(
        &self,
        w: &mut World,
        seg: &mut Seg,
        frame: &mut Frame,
        inst: &Inst,
    ) -> Result<(), SimError> {
        let p = |i: usize| self.pos(frame, inst, i);
        // The latency meter, at the static model's costs (ADR-0051 decision D3).
        match inst.op {
            Op::LedgerReserve
            | Op::LedgerExpect
            | Op::LedgerPost
            | Op::LedgerVoid
            | Op::LedgerCredit
            | Op::LedgerCapture
            | Op::LedgerHoldFunds
            | Op::LedgerSplitBy
            | Op::LedgerConvert
            | Op::LedgerAbsorb
            | Op::DirectoryVerifyPin
            | Op::DirectoryFindMerchant
            | Op::Escalate => w.charge(&seg.owner, self.p.ledger_ms),
            Op::FxQuote => w.charge(&seg.owner, self.p.fx_quote_ms),
            _ => {}
        }
        let v = match inst.op {
            Op::ConstInt => p(0)?,
            Op::ConstBool => match inst.items.first() {
                Some(Item::Word(b)) => Value::Bool(b == "true"),
                _ => p(0)?,
            },
            Op::ConstStr => match inst.items.first() {
                Some(i) => Value::Str(str_of(&self.val(frame, i)?)?),
                None => Value::Str(String::new()),
            },
            Op::ConstDur => match inst.items.first() {
                Some(Item::Word(d)) => Value::Int(millis(d)?),
                _ => p(0)?,
            },
            Op::ConstAmount => p(0)?,
            Op::ConstPercent | Op::ConstDecimal => {
                Value::Decimal(Decimal::parse(&str_of(&p(0)?)?)?)
            }
            Op::ConstMsisdn => Value::Str(str_of(&p(0)?)?),
            Op::ConstUnit => Value::Unit,
            Op::ConstItem => match inst.items.first() {
                // The test prelude's fixtures (ADR-0047 decision 10).
                Some(Item::Word(name)) if w.fixtures.contains_key(name) => w.fixtures[name].clone(),
                _ => p(0)?,
            },
            Op::Format => {
                let mut s = String::new();
                for item in &inst.items {
                    match item {
                        Item::Str(t) => s.push_str(t),
                        other => s.push_str(&self.val(frame, other)?.show()),
                    }
                }
                Value::Str(s)
            }
            Op::AddAmount => Value::Amount(amount_of(&p(0)?)?.add(&amount_of(&p(1)?)?)?),
            Op::SubAmount => Value::Amount(amount_of(&p(0)?)?.sub(&amount_of(&p(1)?)?)?),
            Op::Add | Op::Sub | Op::Mul | Op::Div => match (p(0)?, p(1)?, inst.op) {
                (Value::Int(a), Value::Int(b), Op::Add) => Value::Int(a + b),
                (Value::Int(a), Value::Int(b), Op::Sub) => Value::Int(a - b),
                (Value::Int(a), Value::Int(b), Op::Mul) => Value::Int(a * b),
                (Value::Int(a), Value::Int(b), Op::Div) if b != 0 => Value::Int(a / b),
                (Value::Amount(a), Value::Int(n), Op::Mul)
                | (Value::Int(n), Value::Amount(a), Op::Mul) => {
                    Value::Amount(Amount::of(a.minor * n, &a.currency, a.scale)?)
                }
                (a, b, op) => {
                    return Err(SimError::Runtime(format!(
                        "{} on {a:?} and {b:?}",
                        op.as_str()
                    )))
                }
            },
            Op::Neg => Value::Int(-int_of(&p(0)?)?),
            Op::Not => Value::Bool(p(0)? != Value::Bool(true)),
            Op::MergeMoney => {
                let (a, b) = (p(0)?, p(1)?);
                w.ledger.merge(&a, &b)?
            }
            Op::Split => return self.split(w, frame, inst),
            Op::CmpEq | Op::CmpNe | Op::CmpLt | Op::CmpLe | Op::CmpGt | Op::CmpGe => {
                let (a, b) = (p(0)?, p(1)?);
                let ord = match (&a, &b) {
                    (Value::Int(x), Value::Int(y)) => Some(x.cmp(y)),
                    (Value::Amount(x), Value::Amount(y)) => Some(x.minor.cmp(&y.minor)),
                    (Value::Str(x), Value::Str(y)) => Some(x.cmp(y)),
                    _ => None,
                };
                let eq = a.journal() == b.journal();
                Value::Bool(match (inst.op, ord) {
                    (Op::CmpEq, _) => eq,
                    (Op::CmpNe, _) => !eq,
                    (Op::CmpLt, Some(o)) => o.is_lt(),
                    (Op::CmpLe, Some(o)) => o.is_le(),
                    (Op::CmpGt, Some(o)) => o.is_gt(),
                    (Op::CmpGe, Some(o)) => o.is_ge(),
                    _ => return Err(SimError::Runtime(format!("no ordering on {a:?}"))),
                })
            }
            Op::Read => {
                let on = p(0)?;
                match inst.get("field") {
                    Some(Item::Int(i)) => match &on {
                        Value::Tuple(items) => items
                            .get(*i as usize)
                            .cloned()
                            .ok_or_else(|| SimError::Runtime("no such element".into()))?,
                        other => return Err(SimError::Runtime(format!("index into {other:?}"))),
                    },
                    Some(Item::Word(name)) => on.field(name)?,
                    _ => return Err(SimError::Ir("read names no field".into())),
                }
            }
            Op::TupleMake => Value::Tuple((0..inst.items.len()).map(p).collect::<Result<_, _>>()?),
            Op::TupleUnpack => {
                let Value::Tuple(items) = p(0)? else {
                    return Err(SimError::Runtime("tuple.unpack of a non-tuple".into()));
                };
                for (r, v) in inst.results.iter().zip(items) {
                    frame.env.insert(r.0, v);
                }
                return Ok(());
            }
            Op::RecordMake => {
                let r = inst
                    .results
                    .first()
                    .ok_or_else(|| SimError::Ir("record.make has no result".into()))?;
                let f = self.func(&frame.f)?;
                let ty = f
                    .value_ty(*r)
                    .ok_or_else(|| SimError::Ir("record.make of no type".into()))?;
                let fields = self
                    .p
                    .module
                    .fields(ty)
                    .ok_or_else(|| SimError::Ir(format!("`{ty}` has no fields")))?;
                let name = match ty {
                    Ty::Con(n, _) => n.clone(),
                    _ => String::new(),
                };
                let mut out = Vec::new();
                for (i, (n, _)) in fields.into_iter().enumerate() {
                    out.push((n, p(i + 1)?));
                }
                Value::Record(name, out)
            }
            Op::RecordUnpack => {
                let Value::Record(_, fields) = p(0)? else {
                    return Err(SimError::Runtime("record.unpack of a non-record".into()));
                };
                for (r, (_, v)) in inst.results.iter().zip(fields) {
                    frame.env.insert(r.0, v);
                }
                return Ok(());
            }
            Op::EnumMake => {
                let Some(Item::Word(variant)) = inst.items.first() else {
                    return Err(SimError::Ir("enum.make names no variant".into()));
                };
                Value::Enum(
                    variant.clone(),
                    (1..inst.items.len()).map(p).collect::<Result<_, _>>()?,
                )
            }
            Op::ListMake => Value::List((0..inst.items.len()).map(p).collect::<Result<_, _>>()?),
            Op::ListMap => {
                let (Value::List(items), f) = (p(0)?, p(1)?) else {
                    return Err(SimError::Runtime("list.map of a non-list".into()));
                };
                let mut out = Vec::new();
                for x in items {
                    out.push(self.call_value(w, seg, &f, vec![x])?);
                }
                Value::List(out)
            }
            Op::ListLen => match p(0)? {
                Value::List(items) => Value::Int(items.len() as i128),
                other => return Err(SimError::Runtime(format!("list.len of {other:?}"))),
            },
            Op::ClosureMake => {
                let Some(Item::Fun(name)) = inst.items.first() else {
                    return Err(SimError::Ir("closure.make names no function".into()));
                };
                let captured = match inst.get("captured") {
                    Some(Item::List(items)) => items
                        .iter()
                        .map(|i| self.val(frame, i))
                        .collect::<Result<_, _>>()?,
                    _ => Vec::new(),
                };
                Value::Closure(name.clone(), captured)
            }
            Op::Call => {
                let Some(Item::Call(name, args)) = inst.items.first() else {
                    return Err(SimError::Ir("call names no function".into()));
                };
                let args: Vec<Value> = args
                    .iter()
                    .map(|a| self.val(frame, a))
                    .collect::<Result<_, _>>()?;
                match self.call_inline(w, seg, name.trim_start_matches('@'), &args) {
                    Ok(v) => v,
                    // ADR-0048: a stop passing this call takes what the caller owns after it.
                    Err(SimError::SplitFailed(mut s)) => {
                        s.owned.extend(self.owned(frame, inst)?);
                        return Err(SimError::SplitFailed(s));
                    }
                    Err(e) => return Err(e),
                }
            }
            Op::CallValue => {
                let f = p(0)?;
                let args = (1..inst.items.len()).map(p).collect::<Result<_, _>>()?;
                self.call_value(w, seg, &f, args)?
            }
            Op::AmountPercent => match p(1)? {
                Value::Decimal(d) => {
                    Value::Amount(amount_of(&p(0)?)?.percent(&d, Self::round(inst)?)?)
                }
                other => return Err(SimError::Runtime(format!("percent of {other:?}"))),
            },
            Op::AmountTimes => match p(1)? {
                Value::Decimal(d) => {
                    Value::Amount(amount_of(&p(0)?)?.times(&d, Self::round(inst)?)?)
                }
                other => return Err(SimError::Runtime(format!("times {other:?}"))),
            },
            Op::AmountDividedBy => {
                Value::Amount(amount_of(&p(0)?)?.divided_by(int_of(&p(1)?)?, Self::round(inst)?)?)
            }
            Op::AmountCheckedSub => match amount_of(&p(0)?)?.checked_sub(&amount_of(&p(1)?)?)? {
                Some(a) => Value::Enum("Some".into(), vec![Value::Amount(a)]),
                None => Value::Enum("None".into(), Vec::new()),
            },
            Op::AmountSum => {
                let Value::List(items) = p(0)? else {
                    return Err(SimError::Runtime("amount.sum of a non-list".into()));
                };
                let f = self.func(&frame.f)?;
                let ty = inst.results.first().and_then(|r| f.value_ty(*r));
                let (currency, scale) = amount_ty(ty)
                    .ok_or_else(|| SimError::Ir("amount.sum of no currency".into()))?;
                let mut total = Amount::of(0, &currency, scale)?;
                for x in &items {
                    total = total.add(&amount_of(x)?)?;
                }
                Value::Amount(total)
            }
            Op::QuoteApply => {
                let Value::Quote { to, rate, .. } = p(0)? else {
                    return Err(SimError::Runtime("quote.apply of a non-quote".into()));
                };
                let a = amount_of(&p(1)?)?;
                let to_scale = w.ledger.scale(&to)?;
                let n = a.minor * rate.digits * crate::value::pow10(u32::from(to_scale));
                let d = crate::value::pow10(u32::from(a.scale)) * rate.denominator();
                Value::Amount(Amount::of(
                    crate::value::divide(n, d, Self::round(inst)?)?,
                    &to,
                    to_scale,
                )?)
            }
            Op::RemainderIntoMoney => {
                let r = p(0)?;
                w.ledger.into_money(&r)?
            }
            Op::IdemNew => Value::Str(format!("new-{}", w.journal.len())),
            Op::IdemFrom => Value::Str(crate::idem_from(&p(0)?)),
            // The simulated directory (`08` §3, ADR-0052): any PIN but `0000` is right, and
            // any code but `0` is the fixture merchant.
            Op::DirectoryVerifyPin => match p(1)? {
                Value::Str(pin) if pin == WRONG_PIN => {
                    Value::Enum("Err".into(), vec![Value::Str("wrong_pin".into())])
                }
                _ => Value::Enum("Ok".into(), vec![Value::Unit]),
            },
            Op::DirectoryFindMerchant => match (p(0)?, w.fixtures.get("test_merchant")) {
                (Value::Str(code), _) if code == UNKNOWN_MERCHANT => {
                    Value::Enum("None".into(), Vec::new())
                }
                (_, Some(m)) => Value::Enum("Some".into(), vec![m.clone()]),
                (_, None) => Value::Enum("None".into(), Vec::new()),
            },
            Op::IdemDerive => Value::Str(crate::idem_derive(&str_of(&p(0)?)?, &p(1)?)),
            Op::LedgerReserve => {
                let (wallet, amount) = (p(0)?, amount_of(&p(1)?)?);
                let exp = self.expires(w, frame, inst)?;
                let r = w.ledger.reserve(&wallet, &amount, exp)?;
                if let Value::Enum(tag, payload) = &r {
                    if let (true, Some(Value::Hold(h))) = (tag == "Ok", payload.first()) {
                        Self::track(w, seg, h);
                    }
                }
                r
            }
            Op::LedgerExpect => {
                let binding = match inst.items.first() {
                    Some(Item::Word(b)) => b.clone(),
                    _ => return Err(SimError::Ir("ledger.expect names no binding".into())),
                };
                let exp = self.expires(w, frame, inst)?;
                let c = w.ledger.expect(&binding, &amount_of(&p(1)?)?, exp)?;
                if let Value::Hold(h) = &c {
                    Self::track(w, seg, h);
                }
                c
            }
            Op::LedgerPost => {
                let (h, r) = (hold_of(&p(0)?)?, p(1)?);
                w.ledger.post(&h, &r)?
            }
            Op::LedgerVoid => {
                let (h, why) = (hold_of(&p(0)?)?, p(1)?);
                w.ledger.void(&h, &why)?;
                Value::Unit
            }
            Op::LedgerCredit => {
                let (to, m) = (p(0)?, p(1)?);
                w.ledger.credit(&to, &m)?;
                if self.p.sabotage.leak_on_credit {
                    // Sabotage: the money moved, but stays live (conservation's own test).
                    if let Value::Money { token, amount } | Value::Remainder { token, amount } = &m
                    {
                        w.ledger.live.insert(*token, amount.clone());
                    }
                }
                Value::Unit
            }
            Op::LedgerCapture => {
                let h = hold_of(&p(0)?)?;
                w.ledger.capture(&h)?
            }
            Op::LedgerHoldFunds => {
                let (account, m) = (p(0)?, p(1)?);
                let exp = self.expires(w, frame, inst)?;
                let h = w.ledger.hold_funds(&account, &m, exp)?;
                if let Value::Hold(h) = &h {
                    Self::track(w, seg, h);
                }
                h
            }
            Op::LedgerSplitBy => {
                let (h, list, f) = (hold_of(&p(0)?)?, p(1)?, p(2)?);
                let Value::List(items) = list else {
                    return Err(SimError::Runtime("split_by of a non-list".into()));
                };
                let mut amounts = Vec::new();
                for x in &items {
                    amounts.push(amount_of(&self.call_value(w, seg, &f, vec![x.clone()])?)?);
                }
                let Some(parts) = w.ledger.split_by(&h, &amounts)? else {
                    // ADR-0048: parts that do not add up stop the run with what it owns.
                    let total = Amount::of(
                        amounts.iter().map(|a| a.minor).sum(),
                        &h.amount.currency,
                        h.amount.scale,
                    )?;
                    let detail = format!(
                        "parts of {} do not add up to {}",
                        total.show(),
                        h.amount.show()
                    );
                    let amount = h.amount.clone();
                    return Err(self.split_stop(
                        frame,
                        inst,
                        Value::Hold(h),
                        amount,
                        total,
                        detail,
                    ));
                };
                let mut out = Vec::new();
                for (x, part) in items.into_iter().zip(parts) {
                    Self::track(w, seg, &part);
                    out.push(Value::Tuple(vec![x, Value::Hold(part)]));
                }
                Value::List(out)
            }
            Op::LedgerConvert => {
                let (m, q) = (p(0)?, p(1)?);
                w.ledger.convert(&m, &q, Self::round(inst)?, w.now)?
            }
            Op::LedgerAbsorb => {
                let (r, account) = (p(0)?, p(1)?);
                w.ledger.credit(&account, &r)?;
                Value::Unit
            }
            Op::FxQuote => {
                // A local rate: no checkpoint, no network step (ADR-0033).
                let from = str_of(&p(0)?)?;
                let to = str_of(&p(1)?)?;
                let valid = match inst.get("valid") {
                    Some(Item::Word(d)) => millis(d)?,
                    _ => return Err(SimError::Ir("fx.quote has no `valid`".into())),
                };
                let max = amount_of(&self.named(frame, inst, "max")?)?;
                crate::run::quote(self.p, w, &from, &to, valid, &max)?
            }
            Op::Escalate => {
                let target = p(0)?;
                let evidence = if inst.items.len() > 1 {
                    Some(p(1)?)
                } else {
                    None
                };
                // The runtime gives a program's own escalation no context.
                w.ledger.escalate(&target, evidence.as_ref(), "")?;
                Value::Unit
            }
            Op::Checkpoint => Value::Unit,
            Op::RailCall | Op::ProbeStatus => {
                return Err(SimError::Ir(format!(
                    "{} without its checkpoint",
                    inst.op.as_str()
                )));
            }
            Op::DeferSchedule => {
                self.schedule(w, seg, frame, inst)?;
                Value::Unit
            }
            Op::NotifySms => {
                let (to, text) = (str_of(&p(0)?)?, str_of(&p(1)?)?);
                let i = seg.outbox.len() as u32;
                seg.outbox.push(Outbox {
                    n: seg.n,
                    i,
                    to,
                    text,
                    sent: false,
                    id: None,
                });
                Value::Unit
            }
            Op::JournalEmit => {
                let Some(Item::Word(kind)) = inst.items.first() else {
                    return Err(SimError::Ir("journal.emit names no kind".into()));
                };
                let values = match inst.items.get(1) {
                    // A name (`cash_out::revenue`) is journaled as written, as generated code
                    // journals it (ADR-0050's note).
                    Some(Item::List(items)) => items
                        .iter()
                        .map(|i| match i {
                            Item::Word(name) => Ok(Value::Str(name.clone())),
                            _ => self.val(frame, i),
                        })
                        .filter(|v| !matches!(v, Ok(Value::Closure(..))))
                        .collect::<Result<Vec<_>, _>>()?,
                    _ => Vec::new(),
                };
                w.emit(kind, Value::List(values).journal());
                return Ok(());
            }
        };
        Self::set(frame, inst, v);
        Ok(())
    }

    /// The values `inst` lists as `owned` (verifier rule 11), in `frame`.
    pub(crate) fn owned(&self, frame: &Frame, inst: &Inst) -> Result<Vec<Value>, SimError> {
        match inst.get("owned") {
            Some(Item::List(items)) => items.iter().map(|i| self.val(frame, i)).collect(),
            _ => Ok(Vec::new()),
        }
    }

    /// A failed split of `input` at `inst` (ADR-0048): it carries `input` and what `frame` owns.
    fn split_stop(
        &self,
        frame: &Frame,
        inst: &Inst,
        input: Value,
        amount: Amount,
        total: Amount,
        detail: String,
    ) -> SimError {
        let mut owned = vec![input];
        match self.owned(frame, inst) {
            Ok(more) => owned.extend(more),
            Err(e) => return e,
        }
        SimError::SplitFailed(Box::new(crate::SplitStop {
            f: frame.f.clone(),
            detail,
            amount,
            total,
            owned,
        }))
    }

    fn split(&self, w: &mut World, frame: &mut Frame, inst: &Inst) -> Result<(), SimError> {
        let m = self.pos(frame, inst, 0)?;
        let Value::Money { amount, .. } = &m else {
            return Err(SimError::Runtime("split of non-money".into()));
        };
        let raw = match inst.items.get(1) {
            Some(Item::List(items)) if items.len() == 1 => match self.val(frame, &items[0])? {
                Value::List(xs) => xs,
                one => vec![one],
            },
            Some(Item::List(items)) => items
                .iter()
                .map(|i| self.val(frame, i))
                .collect::<Result<_, _>>()?,
            _ => return Err(SimError::Ir("split has no parts".into())),
        };
        let mut parts = Vec::new();
        for x in raw {
            parts.push(match x {
                Value::Decimal(d) => amount.percent(&d, Self::round(inst)?)?,
                other => amount_of(&other)?,
            });
        }
        let Some((outs, rest)) = w.ledger.split(&m, &parts)? else {
            // `01` §5, ADR-0048: the run stops, and what it owns is escalated.
            let total = Amount::of(
                parts.iter().map(|a| a.minor).sum(),
                &amount.currency,
                amount.scale,
            )?;
            let detail = format!("parts of {} do not fit in {}", total.show(), amount.show());
            return Err(self.split_stop(frame, inst, m.clone(), amount.clone(), total, detail));
        };
        let (rest_id, part_ids) = inst
            .results
            .split_last()
            .ok_or_else(|| SimError::Ir("split has no results".into()))?;
        for (r, v) in part_ids.iter().zip(outs) {
            frame.env.insert(r.0, v);
        }
        frame.env.insert(rest_id.0, rest);
        Ok(())
    }

    /// `defer.schedule`: a row, in this segment's transaction, with `until` clamped (ADR-0044).
    fn schedule(
        &self,
        w: &mut World,
        seg: &mut Seg,
        frame: &Frame,
        inst: &Inst,
    ) -> Result<(), SimError> {
        let Some(Item::Id(n)) = inst.items.first() else {
            return Err(SimError::Ir("defer.schedule names no defer".into()));
        };
        let d = self
            .p
            .module
            .defers
            .iter()
            .find(|d| d.id.to_string() == *n)
            .ok_or_else(|| SimError::Ir(format!("no defer #{n}")))?;
        let defer_id = d.committed.trim_end_matches("$committed").to_owned();
        let probe = self.named(frame, inst, "probe")?;
        let every = match inst.get("every") {
            Some(Item::Word(e)) => millis(e)?,
            Some(i) => int_of(&self.val(frame, i)?)?,
            None => return Err(SimError::Ir("defer.schedule has no `every`".into())),
        };
        let mut until = match inst.get("until") {
            Some(Item::Word(u)) => w.now + millis(u)?,
            Some(i) => int_of(&self.val(frame, i)?)?,
            None => return Err(SimError::Ir("defer.schedule has no `until`".into())),
        };
        let captured: Vec<Value> = match inst.get("captured") {
            Some(Item::List(items)) => items
                .iter()
                .map(|i| self.val(frame, i))
                .collect::<Result<_, _>>()?,
            _ => Vec::new(),
        };
        // ADR-0044 decision 7: a hold-bound probe was written ahead at a known time.
        if let Value::HoldProbe { binding, key, .. } = &probe {
            if let (Some(sent), Some(ret)) = (
                w.ledger.write_ahead_at(binding, key),
                w.rails.retention(binding),
            ) {
                if sent + ret < until {
                    w.emit(
                        "until_clamped",
                        format!(
                            "{{\"clampedTo\":{},\"defer\":{defer_id:?},\"until\":{until}}}",
                            sent + ret
                        ),
                    );
                    until = sent + ret;
                }
            }
        }
        // The scheduler owns the captured holds from now on.
        let held: Vec<String> = captured
            .iter()
            .filter_map(|v| match v {
                Value::Hold(h) => Some(h.id.clone()),
                _ => None,
            })
            .collect();
        if let Some(run) = w.run_mut(&seg.owner) {
            run.holds.retain(|h| !held.contains(&h.id));
        }
        let id = format!("d{}", w.defers.len() + 1);
        // D15: a row whose key the rail already called back about is due at once.
        let next_run_at = match &probe {
            Value::HoldProbe { binding, key, .. } if crate::callbacks::heard(w, binding, key) => {
                w.now
            }
            _ => w.now + every,
        };
        w.defers.push(DeferRow {
            id,
            defer_id,
            probe,
            captured,
            every,
            next_run_at,
            until,
            state: RowState::Scheduled,
            arm: None,
            refused: false,
            interrupted: false,
            stopped: false,
            run: RunRec::default(),
        });
        Ok(())
    }
}
