//! The interpreter (ADR-0046 decision 4): runs a frame of verified IR until it returns or reaches
//! a suspension point. Suspension points are exactly those of `nolos-codegen-ts`'s `segment.rs`:
//! a `checkpoint` followed by `rail.call`, `probe.status` or `fx.quote`, and a durable `call`
//! with a frame. Everything between two of them runs in one segment, inside one transaction.

use std::collections::BTreeSet;

use nolos_ir::{Function, Inst, Item, Op, SwitchKind, Target, Term, Ty, TyArg};
use sha2::{Digest, Sha256};

use crate::value::{millis, Amount, HoldRef, Rounding, Value};
use crate::world::{Frame, Outbox, Owner, Step, World};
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

pub(crate) fn digest(v: &Value) -> String {
    let d = Sha256::digest(v.journal().as_bytes());
    d.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn amount_of(v: &Value) -> Result<Amount, SimError> {
    match v {
        Value::Amount(a) | Value::Money { amount: a, .. } | Value::Remainder { amount: a, .. } => {
            Ok(a.clone())
        }
        other => Err(SimError::Runtime(format!("not an amount: {other:?}"))),
    }
}

pub(crate) fn hold_of(v: &Value) -> Result<HoldRef, SimError> {
    match v {
        Value::Hold(h) => Ok(h.clone()),
        other => Err(SimError::Runtime(format!("not a hold: {other:?}"))),
    }
}

pub(crate) fn int_of(v: &Value) -> Result<i128, SimError> {
    match v {
        Value::Int(n) => Ok(*n),
        other => Err(SimError::Runtime(format!("not an Int: {other:?}"))),
    }
}

pub(crate) fn str_of(v: &Value) -> Result<String, SimError> {
    match v {
        Value::Str(s) | Value::Word(s) => Ok(s.clone()),
        other => Err(SimError::Runtime(format!("not a string: {other:?}"))),
    }
}

/// `Amount<C, s>`'s currency and scale.
pub(crate) fn amount_ty(t: Option<&Ty>) -> Option<(String, u8)> {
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

    pub(crate) fn val(&self, frame: &Frame, item: &Item) -> Result<Value, SimError> {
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

    pub(crate) fn pos(&self, frame: &Frame, inst: &Inst, i: usize) -> Result<Value, SimError> {
        let item = inst
            .items
            .get(i)
            .ok_or_else(|| SimError::Ir(format!("{} has no operand {i}", inst.op.as_str())))?;
        self.val(frame, item)
    }

    pub(crate) fn named(&self, frame: &Frame, inst: &Inst, name: &str) -> Result<Value, SimError> {
        let item = inst
            .get(name)
            .ok_or_else(|| SimError::Ir(format!("{} has no `{name}`", inst.op.as_str())))?;
        self.val(frame, item)
    }

    pub(crate) fn round(inst: &Inst) -> Result<Rounding, SimError> {
        match inst.get("round") {
            Some(Item::Word(w)) => Rounding::parse(w),
            _ => Ok(Rounding::Down),
        }
    }

    /// `expires=120s` or `expires=%d`: an instant.
    pub(crate) fn expires(&self, w: &World, frame: &Frame, inst: &Inst) -> Result<i128, SimError> {
        match inst.get("expires") {
            Some(Item::Word(d)) => Ok(w.now + millis(d)?),
            Some(item) => Ok(w.now + int_of(&self.val(frame, item)?)?),
            None => Err(SimError::Ir(format!(
                "{} has no `expires`",
                inst.op.as_str()
            ))),
        }
    }

    pub(crate) fn set(frame: &mut Frame, inst: &Inst, v: Value) {
        if let Some(r) = inst.results.first() {
            frame.env.insert(r.0, v);
        }
    }

    /// The owner's run records `hold` as one it made (ADR-0040).
    pub(crate) fn track(w: &mut World, seg: &Seg, hold: &HoldRef) {
        if let Some(run) = w.run_mut(&seg.owner) {
            if !run.holds.iter().any(|h| h.id == hold.id) {
                run.holds.push(hold.clone());
            }
        }
    }

    /// Calls `name` inline: a function that never suspends.
    pub(crate) fn call_inline(
        &self,
        w: &mut World,
        seg: &mut Seg,
        name: &str,
        args: &[Value],
    ) -> Result<Value, SimError> {
        let mut f = self.frame(name, args)?;
        match self.exec(w, seg, &mut f)? {
            Exit::Return(v) => Ok(v),
            Exit::Suspend(_) => Err(SimError::Ir(format!(
                "@{name} suspends but was called inline"
            ))),
        }
    }

    pub(crate) fn call_value(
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
                if f.kind == nolos_ir::FnKind::Test && self.host_call(&block.insts[i]) {
                    let inst = &block.insts[i];
                    let Some(Item::Call(name, args)) = inst.items.first() else {
                        return Err(SimError::Ir("call names no function".into()));
                    };
                    let args = args
                        .iter()
                        .map(|a| self.val(frame, a))
                        .collect::<Result<_, _>>()?;
                    frame.at = i + 1;
                    frame.bind = inst.results.first().map(|r| r.0);
                    return Ok(Exit::Suspend(Step::Host {
                        callee: name.trim_start_matches('@').to_owned(),
                        args,
                    }));
                }
                if suspends(&block.insts, i) {
                    return self
                        .suspend(w, seg, frame, &block.insts, i)
                        .map(Exit::Suspend);
                }
                frame.at += 1;
                w.steps += 1;
                if self.p.step_limit.is_some_and(|l| w.steps > l) {
                    return Err(SimError::Termination(format!(
                        "more than {} instructions",
                        w.steps - 1
                    )));
                }
                let inst = &block.insts[i];
                self.inst(w, seg, frame, inst)?;
                // ADR-0060: the independent owned-list check sees every instruction a run
                // executes. A test function is the host, and owns nothing.
                if f.kind != nolos_ir::FnKind::Test
                    && !matches!(&seg.owner, Owner::Inv(id) if id.starts_with('@'))
                {
                    let row = (inst.op == nolos_ir::Op::DeferSchedule)
                        .then(|| w.defers.last().map(|d| d.id.clone()))
                        .flatten();
                    w.witness
                        .observe(&seg.owner, frame, frame.block, i, inst, row.as_deref());
                }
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

    /// In a `test` function, a call the host makes: the test prelude, or a durable function the
    /// test invokes (ADR-0047).
    fn host_call(&self, inst: &Inst) -> bool {
        if inst.op != Op::Call {
            return false;
        }
        let Some(Item::Call(name, _)) = inst.items.first() else {
            return false;
        };
        let name = name.trim_start_matches('@');
        name.starts_with("test::")
            || self
                .p
                .module
                .signature(name)
                .is_some_and(|(_, _, durable)| durable)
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
    pub(crate) fn suspend(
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
                let Some(Item::Call(call, args)) = next.items.first() else {
                    return Err(SimError::Ir("a rail call names no operation".into()));
                };
                // The payer or payee at the rail: the first string argument after the hold.
                let mut party = None;
                for a in args.iter().skip(1) {
                    if let Value::Str(s) = self.val(frame, a)? {
                        party = Some(s);
                        break;
                    }
                }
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
                    // As the runtime journals it: `{ binding, key, hold }`.
                    w.emit(
                        "duplicate_key",
                        Value::Record(
                            String::new(),
                            vec![
                                ("binding".into(), Value::Str(binding.to_owned())),
                                ("key".into(), Value::Str(key.clone())),
                                ("hold".into(), Value::Hold(hold.clone())),
                            ],
                        )
                        .journal(),
                    );
                }
                Ok(Step::Rail {
                    binding: binding.to_owned(),
                    op: op.to_owned(),
                    hold,
                    key,
                    duplicate,
                    party,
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
}
