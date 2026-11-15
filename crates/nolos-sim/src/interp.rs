//! The interpreter (ADR-0046 decision 4): runs a frame of verified IR until it returns or reaches
//! a suspension point. Suspension points are exactly those of `nolos-codegen-ts`'s `segment.rs`:
//! a `checkpoint` followed by `rail.call`, `probe.status` or `fx.quote`, and a durable `call`
//! with a frame. Everything between two of them runs in one segment, inside one transaction.

use std::collections::BTreeSet;

use nolos_ir::{Function, Inst, Item, Op, SwitchKind, Target, Term, Ty, TyArg};
use sha2::{Digest, Sha256};

use crate::value::{millis, Amount, Decimal, HoldRef, Rounding, Value};
use crate::world::{DeferRow, Frame, Outbox, Owner, RowState, RunRec, Step, World};
use crate::{Program, SimError};

/// What one segment wrote, beside the world.
pub(crate) struct Seg {
    /// Whose run.
    pub owner: Owner,
    /// Its number: the segments committed before it.
    pub n: u32,
    /// SMS written, sent after commit.
    pub outbox: Vec<Outbox>,
    /// Holds whose write-ahead found their key bound to another hold.
    pub dups: BTreeSet<String>,
}

/// How a frame stopped.
pub(crate) enum Exit {
    /// It returned this value.
    Return(Value),
    /// It stopped before this step.
    Suspend(Step),
}

/// Whether instruction `i` of `insts` is a suspension point.
pub(crate) fn suspends(insts: &[Inst], i: usize) -> bool {
    match insts[i].op {
        Op::Checkpoint => insts
            .get(i + 1)
            .is_some_and(|n| matches!(n.op, Op::RailCall | Op::ProbeStatus | Op::FxQuote)),
        Op::Call => insts[i].get("frame").is_some(),
        _ => false,
    }
}

fn digest(v: &Value) -> String {
    let d = Sha256::digest(v.journal().as_bytes());
    d.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

fn amount_of(v: &Value) -> Result<Amount, SimError> {
    match v {
        Value::Amount(a) | Value::Money { amount: a, .. } | Value::Remainder { amount: a, .. } => {
            Ok(a.clone())
        }
        other => Err(SimError::Runtime(format!("not an amount: {other:?}"))),
    }
}

fn hold_of(v: &Value) -> Result<HoldRef, SimError> {
    match v {
        Value::Hold(h) => Ok(h.clone()),
        other => Err(SimError::Runtime(format!("not a hold: {other:?}"))),
    }
}

fn int_of(v: &Value) -> Result<i128, SimError> {
    match v {
        Value::Int(n) => Ok(*n),
        other => Err(SimError::Runtime(format!("not an Int: {other:?}"))),
    }
}

fn str_of(v: &Value) -> Result<String, SimError> {
    match v {
        Value::Str(s) | Value::Word(s) => Ok(s.clone()),
        other => Err(SimError::Runtime(format!("not a string: {other:?}"))),
    }
}

/// `Amount<C, s>`'s currency and scale.
fn amount_ty(t: Option<&Ty>) -> Option<(String, u8)> {
    let Some(Ty::Con(head, args)) = t else {
        return None;
    };
    if head != "Amount" && head != "Money" {
        return None;
    }
    let currency = match args.first() {
        Some(TyArg::Ty(Ty::Con(c, _))) => c.clone(),
        _ => return None,
    };
    let scale = match args.get(1) {
        Some(TyArg::Int(s)) => u8::try_from(*s).ok()?,
        _ => return None,
    };
    Some((currency, scale))
}

/// The interpreter over one program and the world.
pub(crate) struct Interp<'a> {
    pub p: &'a Program,
}

impl<'a> Interp<'a> {
    pub fn func(&self, name: &str) -> Result<&'a Function, SimError> {
        self.p
            .module
            .functions
            .iter()
            .find(|f| f.name == name)
            .ok_or_else(|| SimError::Ir(format!("no function @{name}")))
    }

    /// A fresh frame of `name` with `args` as its parameters.
    pub fn frame(&self, name: &str, args: &[Value]) -> Result<Frame, SimError> {
        let f = self.func(name)?;
        if f.params.len() != args.len() {
            return Err(SimError::Ir(format!(
                "@{name} takes {} arguments, not {}",
                f.params.len(),
                args.len()
            )));
        }
        Ok(Frame {
            f: name.to_owned(),
            block: 0,
            at: 0,
            env: f
                .params
                .iter()
                .map(|p| p.0)
                .zip(args.iter().cloned())
                .collect(),
            bind: None,
        })
    }

    fn val(&self, frame: &Frame, item: &Item) -> Result<Value, SimError> {
        Ok(match item {
            Item::Val(v) => frame
                .env
                .get(&v.0)
                .cloned()
                .ok_or_else(|| SimError::Ir(format!("@{}: %{} is not defined", frame.f, v.0)))?,
            Item::Word(w) if w == "()" => Value::Unit,
            Item::Word(w) => match self.p.accounts.get(w) {
                Some((id, currency)) => Value::Account(id.clone(), currency.clone()),
                None => Value::Word(w.clone()),
            },
            Item::Int(n) => Value::Int(*n),
            Item::Str(s) => Value::Str(s.clone()),
            Item::Amount {
                minor,
                currency,
                scale,
            } => Value::Amount(Amount::of(*minor, currency, *scale)?),
            Item::List(items) => Value::List(
                items
                    .iter()
                    .map(|i| self.val(frame, i))
                    .collect::<Result<_, _>>()?,
            ),
            other => return Err(SimError::Ir(format!("cannot evaluate {other:?}"))),
        })
    }

    fn pos(&self, frame: &Frame, inst: &Inst, i: usize) -> Result<Value, SimError> {
        let item = inst
            .items
            .get(i)
            .ok_or_else(|| SimError::Ir(format!("{} has no operand {i}", inst.op.as_str())))?;
        self.val(frame, item)
    }

    fn named(&self, frame: &Frame, inst: &Inst, name: &str) -> Result<Value, SimError> {
        let item = inst
            .get(name)
            .ok_or_else(|| SimError::Ir(format!("{} has no `{name}`", inst.op.as_str())))?;
        self.val(frame, item)
    }

    fn round(inst: &Inst) -> Result<Rounding, SimError> {
        match inst.get("round") {
            Some(Item::Word(w)) => Rounding::parse(w),
            _ => Ok(Rounding::Down),
        }
    }

    /// `expires=120s` or `expires=%d`: an instant.
    fn expires(&self, w: &World, frame: &Frame, inst: &Inst) -> Result<i128, SimError> {
        match inst.get("expires") {
            Some(Item::Word(d)) => Ok(w.now + millis(d)?),
            Some(item) => Ok(w.now + int_of(&self.val(frame, item)?)?),
            None => Err(SimError::Ir(format!(
                "{} has no `expires`",
                inst.op.as_str()
            ))),
        }
    }

    fn set(frame: &mut Frame, inst: &Inst, v: Value) {
        if let Some(r) = inst.results.first() {
            frame.env.insert(r.0, v);
        }
    }

    /// The owner's run records `hold` as one it made (ADR-0040).
    fn track(w: &mut World, seg: &Seg, hold: &HoldRef) {
        if let Some(run) = w.run_mut(&seg.owner) {
            if !run.holds.iter().any(|h| h.id == hold.id) {
                run.holds.push(hold.clone());
            }
        }
    }

    /// Calls `name` inline: a function that never suspends.
    fn call_inline(
        &self,
        w: &mut World,
        seg: &mut Seg,
        name: &str,
        args: &[Value],
    ) -> Result<Value, SimError> {
        if let Some(t) = self.p.tariffs.get(name) {
            return t(args);
        }
        let mut f = self.frame(name, args)?;
        match self.exec(w, seg, &mut f)? {
            Exit::Return(v) => Ok(v),
            Exit::Suspend(_) => Err(SimError::Ir(format!(
                "@{name} suspends but was called inline"
            ))),
        }
    }

    fn call_value(
        &self,
        w: &mut World,
        seg: &mut Seg,
        f: &Value,
        args: Vec<Value>,
    ) -> Result<Value, SimError> {
        let Value::Closure(name, captured) = f else {
            return Err(SimError::Runtime(format!("not a function: {f:?}")));
        };
        let mut all = captured.clone();
        all.extend(args);
        self.call_inline(w, seg, name, &all)
    }

    /// Runs `frame` from where it is until it returns or suspends.
    pub fn exec(&self, w: &mut World, seg: &mut Seg, frame: &mut Frame) -> Result<Exit, SimError> {
        let f = self.func(&frame.f)?;
        loop {
            let block = f
                .blocks
                .get(frame.block)
                .ok_or_else(|| SimError::Ir(format!("@{}: no block {}", f.name, frame.block)))?;
            while frame.at < block.insts.len() {
                let i = frame.at;
                if suspends(&block.insts, i) {
                    return self
                        .suspend(w, seg, frame, &block.insts, i)
                        .map(Exit::Suspend);
                }
                frame.at += 1;
                self.inst(w, seg, frame, &block.insts[i])?;
            }
            match &block.term {
                Term::Return(v) => {
                    let v = match v {
                        Some(v) => self.val(frame, &Item::Val(*v))?,
                        None => Value::Unit,
                    };
                    return Ok(Exit::Return(v));
                }
                Term::Unreachable => {
                    return Err(SimError::Runtime(format!(
                        "@{}: reached `unreachable`",
                        f.name
                    )))
                }
                Term::Jump(t) => self.go(f, frame, t, Vec::new())?,
                Term::Br {
                    cond,
                    then,
                    otherwise,
                } => {
                    let c = self.val(frame, &Item::Val(*cond))?;
                    let t = if c == Value::Bool(true) {
                        then
                    } else {
                        otherwise
                    };
                    self.go(f, frame, t, Vec::new())?;
                }
                Term::Switch {
                    kind,
                    value,
                    arms,
                    otherwise,
                } => {
                    let v = self.val(frame, &Item::Val(*value))?;
                    let (arm, payload) = match (kind, &v) {
                        (SwitchKind::List, Value::List(items)) => match items.split_first() {
                            Some((h, rest)) => (
                                "cons".to_owned(),
                                vec![h.clone(), Value::List(rest.to_vec())],
                            ),
                            None => ("nil".to_owned(), Vec::new()),
                        },
                        (SwitchKind::Outcome | SwitchKind::Result, Value::Enum(tag, p)) => {
                            (tag.to_lowercase(), p.clone())
                        }
                        (SwitchKind::Enum, Value::Enum(tag, p)) => (tag.clone(), p.clone()),
                        (_, other) => {
                            return Err(SimError::Runtime(format!(
                                "@{}: switch on {other:?}",
                                f.name
                            )))
                        }
                    };
                    match arms.iter().find(|(a, _)| a.eq_ignore_ascii_case(&arm)) {
                        Some((_, t)) => self.go(f, frame, t, payload)?,
                        None => match otherwise {
                            Some(t) => self.go(f, frame, t, vec![v.clone()])?,
                            // Totality (`03` §9): a variant with no arm.
                            None => {
                                return Err(SimError::Totality(format!(
                                    "@{}: no arm for `{arm}`",
                                    f.name
                                )))
                            }
                        },
                    }
                }
            }
        }
    }

    /// Jumps to `t`: its parameters get the payload, then the arguments.
    fn go(
        &self,
        f: &Function,
        frame: &mut Frame,
        t: &Target,
        payload: Vec<Value>,
    ) -> Result<(), SimError> {
        let block = f
            .blocks
            .get(t.block as usize)
            .ok_or_else(|| SimError::Ir(format!("@{}: no block {}", f.name, t.block)))?;
        let mut values: Vec<Value> = Vec::new();
        let want = block.params.len().saturating_sub(t.args.len());
        let mut payload = payload.into_iter();
        for _ in 0..want {
            values.push(payload.next().unwrap_or(Value::Unit));
        }
        for a in &t.args {
            values.push(self.val(frame, &Item::Val(*a))?);
        }
        for (p, v) in block.params.iter().zip(values) {
            frame.env.insert(p.0, v);
        }
        frame.block = t.block as usize;
        frame.at = 0;
        Ok(())
    }

    /// The step a segment stops before, at suspension point `insts[i]` (`segment.rs`).
    fn suspend(
        &self,
        w: &mut World,
        seg: &mut Seg,
        frame: &mut Frame,
        insts: &[Inst],
        i: usize,
    ) -> Result<Step, SimError> {
        let inst = &insts[i];
        if inst.op == Op::Call {
            let Some(Item::Call(name, args)) = inst.items.first() else {
                return Err(SimError::Ir("call names no function".into()));
            };
            let args = args
                .iter()
                .map(|a| self.val(frame, a))
                .collect::<Result<_, _>>()?;
            frame.at = i + 1;
            frame.bind = inst.results.first().map(|r| r.0);
            return Ok(Step::Call {
                callee: name.trim_start_matches('@').to_owned(),
                args,
            });
        }
        let next = &insts[i + 1];
        frame.at = i + 2;
        frame.bind = next.results.first().map(|r| r.0);
        match next.op {
            Op::RailCall => {
                let Some(Item::Call(call, _)) = next.items.first() else {
                    return Err(SimError::Ir("a rail call names no operation".into()));
                };
                let (binding, op) = call
                    .rsplit_once("::")
                    .ok_or_else(|| SimError::Ir("a rail call names no binding".into()))?;
                let key = str_of(&self.named(frame, next, "key")?)?;
                let hold = hold_of(&self.named(frame, inst, "hold")?)?;
                // Write-ahead (ADR-0024), in this segment's transaction.
                let fresh = w.ledger.mark_pending(&hold, binding, &key, w.now)?;
                let duplicate = !fresh;
                if duplicate {
                    seg.dups.insert(hold.id.clone());
                    w.emit(
                        "duplicate_key",
                        Value::Tuple(vec![
                            Value::Str(binding.to_owned()),
                            Value::Str(key.clone()),
                            Value::Hold(hold.clone()),
                        ])
                        .journal(),
                    );
                }
                Ok(Step::Rail {
                    binding: binding.to_owned(),
                    op: op.to_owned(),
                    hold,
                    key,
                    duplicate,
                })
            }
            Op::ProbeStatus => Ok(Step::Status(self.pos(frame, next, 0)?)),
            Op::FxQuote => {
                let from = str_of(&self.pos(frame, next, 0)?)?;
                let to = str_of(&self.pos(frame, next, 1)?)?;
                let valid = match next.get("valid") {
                    Some(Item::Word(d)) => millis(d)?,
                    _ => return Err(SimError::Ir("fx.quote has no `valid`".into())),
                };
                let max = amount_of(&self.named(frame, next, "max")?)?;
                Ok(Step::Quote {
                    from,
                    to,
                    valid,
                    max,
                })
            }
            _ => Err(SimError::Ir("a checkpoint before no network step".into())),
        }
    }

    fn inst(
        &self,
        w: &mut World,
        seg: &mut Seg,
        frame: &mut Frame,
        inst: &Inst,
    ) -> Result<(), SimError> {
        let p = |i: usize| self.pos(frame, inst, i);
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
            Op::ConstItem => p(0)?,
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
                self.call_inline(w, seg, name.trim_start_matches('@'), &args)?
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
            Op::IdemFrom => Value::Str(format!("k:{}", digest(&p(0)?))),
            Op::IdemDerive => Value::Str(format!("{}/{}", str_of(&p(0)?)?, digest(&p(1)?))),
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
                let parts = w.ledger.split_by(&h, &amounts)?;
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
                w.ledger.escalate(&target, evidence.as_ref(), "program")?;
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
                });
                Value::Unit
            }
            Op::JournalEmit => {
                let Some(Item::Word(kind)) = inst.items.first() else {
                    return Err(SimError::Ir("journal.emit names no kind".into()));
                };
                let values = match inst.items.get(1) {
                    Some(Item::List(items)) => items
                        .iter()
                        .map(|i| self.val(frame, i))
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
            // `05` §2: the function stops and what it owns is escalated; the runtime does not do
            // that yet either, so the simulator fails loudly (ADR-0046).
            return Err(SimError::SplitFailed(format!(
                "@{}: parts do not fit in {}",
                frame.f,
                amount.show()
            )));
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
        w.defers.push(DeferRow {
            id,
            defer_id,
            probe,
            captured,
            every,
            next_run_at: w.now + every,
            until,
            state: RowState::Scheduled,
            arm: None,
            refused: false,
            interrupted: false,
            run: RunRec::default(),
        });
        Ok(())
    }
}
