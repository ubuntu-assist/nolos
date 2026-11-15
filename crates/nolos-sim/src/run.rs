//! The dispatcher and the scheduler (ADR-0046 decisions 4 and 6): the contracts of
//! `segments.ts` and the scheduler core, over the simulator's world. A segment is a copy of the
//! world that is kept on commit or dropped; network steps happen between segments;
//! `crash_after(n)` counts each commit and each network step, as the TypeScript harness does.

use crate::interp::{Exit, Interp, Seg};
use crate::ledger::HoldState;
use crate::value::{Amount, HoldKind, HoldRef, Value};
use crate::world::{Checkpoint, Frame, Invocation, Owner, RowState, RunRec, Step, World};
use crate::{Program, SimError};

/// An invocation's lease, as `rt.invoke` takes it in the TypeScript tests.
pub const INVOCATION_LEASE: i128 = 10_000;
/// A defer row's lease.
pub const DEFER_LEASE: i128 = 30_000;

/// An FX quote from the program's scripted rates.
pub(crate) fn quote(
    p: &Program,
    w: &mut World,
    from: &str,
    to: &str,
    valid: i128,
    max: &Amount,
) -> Result<Value, SimError> {
    match p.rates.get(&(from.to_owned(), to.to_owned())) {
        Some(rate) => {
            let token = w.ledger.quote_token();
            Ok(Value::Enum(
                "Ok".into(),
                vec![Value::Quote {
                    token,
                    from: from.to_owned(),
                    to: to.to_owned(),
                    rate: rate.clone(),
                    expires_at: w.now + valid,
                    max: max.clone(),
                }],
            ))
        }
        None => Ok(Value::Enum(
            "Err".into(),
            vec![Value::Str("no_rate".into())],
        )),
    }
}

/// How a segment starts its run.
enum Begin {
    /// Not the first segment: the lease is renewed.
    No,
    /// An invocation's first segment records it (ADR-0040).
    Invocation(Box<Invocation>),
    /// An arm's first segment moves its row to `running` (ADR-0025 H3).
    Arm(String),
}

/// The request an outcome is about, for the deposit check (ADR-0044 decision 6).
struct Delivered {
    hold: String,
    binding: String,
    key: String,
    op: String,
}

fn delivered(step: &Step) -> Option<Delivered> {
    match step {
        Step::Rail {
            binding,
            op,
            hold,
            key,
            ..
        } => Some(Delivered {
            hold: hold.id.clone(),
            binding: binding.clone(),
            key: key.clone(),
            op: op.clone(),
        }),
        Step::Status(Value::HoldProbe {
            hold,
            binding,
            key,
            op,
            ..
        }) => Some(Delivered {
            hold: hold.clone(),
            binding: binding.clone(),
            key: key.clone(),
            op: op.clone(),
        }),
        _ => None,
    }
}

/// `crash_after(n)` (ADR-0044 decision 1): the process stops right after its n-th effect.
#[derive(Clone, Debug, Default)]
pub struct Faults {
    /// The effect to crash after, if any.
    pub n: Option<usize>,
    /// Every effect so far: `commit:<step>`, `rail`, `status`, `quote`.
    pub trace: Vec<String>,
}

/// One simulated process over a world.
pub struct Sim<'p> {
    pub(crate) p: &'p Program,
    /// The durable state.
    pub w: World,
    /// This process's faults.
    pub faults: Faults,
    /// Conservation violations found after a commit: the effect number and what failed.
    pub found: Vec<(usize, String)>,
}

impl<'p> Sim<'p> {
    /// A simulation of `p`, with nothing done yet.
    pub fn new(p: &'p Program) -> Result<Self, SimError> {
        let bindings: Vec<(String, String)> = p
            .module
            .rails
            .iter()
            .map(|r| (r.name.clone(), r.adapter.clone()))
            .collect();
        let w = World {
            now: 1_000,
            rails: crate::rails::Rails::new(&bindings)?,
            ..World::default()
        };
        Ok(Sim {
            p,
            w,
            faults: Faults::default(),
            found: Vec::new(),
        })
    }

    fn interp(&self) -> Interp<'p> {
        Interp { p: self.p }
    }

    /// A new process: no faults, and every lease of the dead one lapsed.
    pub fn restart(&mut self) {
        self.faults = Faults::default();
        self.w.now += DEFER_LEASE + 1;
    }

    fn effect(&mut self, what: String) -> Result<(), SimError> {
        self.faults.trace.push(what.clone());
        if Some(self.faults.trace.len()) == self.faults.n {
            return Err(SimError::Crash(format!(
                "crash_after({}): {what}",
                self.faults.trace.len()
            )));
        }
        Ok(())
    }

    /// Runs one segment of the top frame of `stack`, as one transaction.
    fn segment(
        &mut self,
        owner: &Owner,
        begin: Begin,
        stack: &mut Vec<Frame>,
        input: Option<Value>,
        check: Option<Delivered>,
    ) -> Result<Step, SimError> {
        let saved_world = self.w.clone();
        let saved_stack = stack.clone();
        self.w.ledger.begin();
        let r = self.segment_body(owner, begin, stack, input, check);
        self.w.ledger.tx = None;
        if r.is_err() {
            self.w = saved_world;
            *stack = saved_stack;
        }
        r
    }

    fn segment_body(
        &mut self,
        owner: &Owner,
        begin: Begin,
        stack: &mut [Frame],
        input: Option<Value>,
        check: Option<Delivered>,
    ) -> Result<Step, SimError> {
        let now = self.w.now;
        match begin {
            Begin::Invocation(inv) => {
                let Owner::Inv(id) = owner else {
                    return Err(SimError::Ir("an invocation without an id".into()));
                };
                self.w.invocations.insert(id.clone(), *inv);
            }
            Begin::Arm(arm) => {
                let Owner::Defer(row) = owner else {
                    return Err(SimError::Ir("an arm without a row".into()));
                };
                let hash = self.p.ir_hash.clone();
                let r = self
                    .w
                    .defers
                    .iter_mut()
                    .find(|d| &d.id == row)
                    .ok_or_else(|| SimError::Ir(format!("no defer row {row}")))?;
                r.state = RowState::Running;
                r.arm = Some(arm);
                r.run.ir_hash = hash;
            }
            Begin::No => {}
        }
        let lease = if matches!(owner, Owner::Defer(_)) {
            DEFER_LEASE
        } else {
            INVOCATION_LEASE
        };
        let n = {
            let run = self
                .w
                .run_mut(owner)
                .ok_or_else(|| SimError::Ir("a segment of no run".into()))?;
            run.lease_until = now + lease;
            run.count
        };
        let mut seg = Seg {
            owner: owner.clone(),
            n,
            outbox: Vec::new(),
            dups: Default::default(),
        };
        let top = stack
            .last_mut()
            .ok_or_else(|| SimError::Ir("an empty stack".into()))?;
        if let Some(v) = input {
            let v = match check {
                Some(d) => reconcile(&mut self.w, &d, v)?,
                None => v,
            };
            if let Some(b) = top.bind.take() {
                top.env.insert(b, v);
            }
        }
        let exit = self.interp().exec(&mut self.w, &mut seg, top)?;
        let step = match exit {
            Exit::Return(v) => Step::Done(v),
            Exit::Suspend(s) => s,
        };
        let bottom = stack.len() == 1;
        let frames = stack.to_vec();
        let run = self
            .w
            .run_mut(owner)
            .ok_or_else(|| SimError::Ir("a segment of no run".into()))?;
        run.count = n + 1;
        run.outbox.extend(seg.outbox);
        match (&step, bottom) {
            (Step::Done(v), true) => {
                run.done = true;
                run.result = Some(v.clone());
                run.checkpoint = None;
            }
            (Step::Done(_), false) => {
                run.checkpoint = Some(Checkpoint {
                    count: n + 1,
                    frames: frames[..frames.len() - 1].to_vec(),
                    step: step.clone(),
                });
            }
            _ => {
                run.checkpoint = Some(Checkpoint {
                    count: n + 1,
                    frames,
                    step: step.clone(),
                });
            }
        }
        if let (Owner::Defer(row), Step::Done(_), true) = (owner, &step, bottom) {
            if let Some(r) = self.w.defers.iter_mut().find(|d| &d.id == row) {
                r.state = RowState::Done;
            }
        }
        self.w.applied.push((owner.clone(), n));
        Ok(step)
    }

    /// Sends what the run's outbox has not sent, once each (ADR-0043 decision 4).
    fn flush(&mut self, owner: &Owner) {
        let twice = self.p.sabotage.flush_twice;
        let prefix = owner.prefix();
        let Some(run) = self.w.run_mut(owner) else {
            return;
        };
        let mut out = Vec::new();
        for e in run.outbox.iter_mut().filter(|e| !e.sent) {
            e.sent = true;
            out.push(format!("{prefix}:{}:{}|{}", e.n, e.i, e.text));
        }
        for s in out {
            if twice {
                self.w.sent.push(s.clone());
            }
            self.w.sent.push(s);
        }
    }

    /// `rt.status`: a lookup under the key, with A4 recorded as evidence (ADR-0044 decision 8).
    fn status(&mut self, probe: &Value) -> Result<Value, SimError> {
        let Value::HoldProbe {
            hold,
            binding,
            key,
            op,
            amount,
            ..
        } = probe
        else {
            return Ok(Value::Enum("Unknown".into(), vec![probe.clone()]));
        };
        let h = HoldRef {
            id: hold.clone(),
            kind: HoldKind::Hold,
            binding: None,
            amount: amount.clone(),
            expiry: 0,
        };
        let (out, not_found) = self.w.rails.lookup(binding, &h, key, op)?;
        if not_found {
            if let Some(after) = self.w.rails.final_after(binding) {
                if let Some((hid, at)) = self
                    .w
                    .ledger
                    .never_received(binding, key, self.w.now, after)
                {
                    self.w.emit("never_received", format!("{{\"binding\":{binding:?},\"holdId\":{hid:?},\"key\":{key:?},\"writeAheadAt\":{at}}}"));
                }
            }
        }
        Ok(out)
    }

    /// The network step after a commit.
    fn perform(&mut self, step: &Step) -> Result<Value, SimError> {
        Ok(match step {
            Step::Rail {
                duplicate: true,
                hold,
                ..
            } => duplicate_abort(hold),
            Step::Rail {
                binding,
                op,
                hold,
                key,
                ..
            } => {
                let (v, _) = self
                    .w
                    .rails
                    .request(&mut self.w.ledger, binding, op, hold, key)?;
                self.effect("rail".into())?;
                v
            }
            Step::Status(p) => {
                let v = self.status(p)?;
                self.effect("status".into())?;
                v
            }
            Step::Quote {
                from,
                to,
                valid,
                max,
            } => {
                let v = quote(self.p, &mut self.w, from, to, *valid, max)?;
                self.effect("quote".into())?;
                v
            }
            Step::Done(_) | Step::Call { .. } => {
                return Err(SimError::Ir("not a network step".into()))
            }
        })
    }

    /// Runs frames until the bottom one returns.
    fn drive(
        &mut self,
        owner: &Owner,
        mut begin: Begin,
        mut stack: Vec<Frame>,
        mut input: Option<Value>,
        mut check: Option<Delivered>,
    ) -> Result<Value, SimError> {
        loop {
            let step = self.segment(
                owner,
                std::mem::replace(&mut begin, Begin::No),
                &mut stack,
                input.take(),
                check.take(),
            )?;
            let tag = step.tag();
            self.effect(format!("commit:{tag}"))?;
            self.conservation();
            self.flush(owner);
            match step {
                Step::Done(v) => {
                    stack.pop();
                    if stack.is_empty() {
                        return Ok(v);
                    }
                    input = Some(v);
                }
                Step::Call { callee, args } => stack.push(self.interp().frame(&callee, &args)?),
                other => {
                    check = delivered(&other);
                    input = Some(self.perform(&other)?);
                }
            }
        }
    }

    fn conservation(&mut self) {
        for v in crate::check::conservation(&self.w) {
            self.found.push((self.faults.trace.len(), v));
        }
    }

    /// `rt.invoke(flow, args, { invocationId })`: runs it once, returns the recorded result to a
    /// retry, or resumes it from its last checkpoint once the lease lapsed.
    pub fn invoke(&mut self, flow: &str, args: &[Value], id: &str) -> Result<Value, SimError> {
        let owner = Owner::Inv(id.to_owned());
        let args_text = Value::List(args.to_vec()).journal();
        match self.w.invocations.get(id) {
            None => {
                let inv = Invocation {
                    flow: flow.to_owned(),
                    args: args_text,
                    values: args.to_vec(),
                    run: RunRec {
                        ir_hash: self.p.ir_hash.clone(),
                        ..RunRec::default()
                    },
                };
                let stack = vec![self.interp().frame(flow, args)?];
                self.drive(&owner, Begin::Invocation(Box::new(inv)), stack, None, None)
            }
            Some(inv) if inv.flow != flow || inv.args != args_text => Err(SimError::Runtime(
                format!("invocation `{id}` with other arguments"),
            )),
            Some(inv) if inv.run.done => {
                let result = inv.run.result.clone().unwrap_or(Value::Unit);
                // A crash after the last commit can leave its notifications unsent.
                self.flush(&owner);
                Ok(result)
            }
            Some(inv) if inv.run.lease_until > self.w.now => Err(SimError::Runtime(format!(
                "invocation `{id}` is running elsewhere"
            ))),
            Some(_) => self.resume(&owner, flow),
        }
    }

    /// Continues a run from its last checkpoint: a pending request by lookup only.
    fn resume(&mut self, owner: &Owner, name: &str) -> Result<Value, SimError> {
        let run = self
            .w
            .run_mut(owner)
            .cloned()
            .ok_or_else(|| SimError::Ir("resume of no run".into()))?;
        if run.ir_hash != self.p.ir_hash {
            return self.interrupt(owner, name, &run);
        }
        self.flush(owner);
        if self.p.sabotage.resume_skips_journal {
            self.w.drop_next_emit = true;
        }
        if self.p.sabotage.retry_from_start {
            // Sabotage: the run starts again, its committed segments applied a second time.
            if let (Owner::Inv(id), Some(r)) = (owner, self.w.run_mut(owner)) {
                r.count = 0;
                let inv = self.w.invocations.get(id).cloned();
                if let Some(inv) = inv {
                    let stack = vec![self.interp().frame(&inv.flow, &inv.values)?];
                    return self.drive(owner, Begin::No, stack, None, None);
                }
            }
        }
        let cp = run.checkpoint.ok_or_else(|| {
            SimError::Runtime(format!("{} is running with no checkpoint", owner.prefix()))
        })?;
        let mut stack = cp.frames;
        let (input, check) = match &cp.step {
            Step::Rail {
                duplicate: true,
                hold,
                ..
            } => (Some(duplicate_abort(hold)), None),
            Step::Rail {
                binding,
                op,
                hold,
                key,
                ..
            } => {
                let out = if self.p.sabotage.resend_on_resume {
                    // Sabotage: a resume that resends (no-request-twice's own test).
                    self.w
                        .rails
                        .request(&mut self.w.ledger, binding, op, hold, key)?
                        .0
                } else {
                    let probe = Value::HoldProbe {
                        hold: hold.id.clone(),
                        binding: binding.clone(),
                        key: key.clone(),
                        op: op.clone(),
                        amount: hold.amount.clone(),
                        reference: None,
                    };
                    self.status(&probe)?
                };
                (Some(out), delivered(&cp.step))
            }
            Step::Status(p) => (Some(self.status(p)?), delivered(&cp.step)),
            Step::Quote {
                from,
                to,
                valid,
                max,
            } => (
                Some(quote(self.p, &mut self.w, from, to, *valid, max)?),
                None,
            ),
            Step::Call { callee, args } => {
                stack.push(self.interp().frame(callee, args)?);
                (None, None)
            }
            Step::Done(v) => (Some(v.clone()), None),
        };
        self.drive(owner, Begin::No, stack, input, check)
    }

    /// The fallback (ADR-0043 decision 5, ADR-0044 decision 2): escalate, journal, end.
    fn interrupt(&mut self, owner: &Owner, name: &str, run: &RunRec) -> Result<Value, SimError> {
        let mut escalated = Vec::new();
        // An arm's captured holds as well as those it made (ADR-0044's note).
        let mut holds = run.holds.clone();
        if let Owner::Defer(row) = owner {
            if let Some(r) = self.w.defers.iter().find(|d| &d.id == row) {
                for v in &r.captured {
                    if let Value::Hold(h) = v {
                        if !holds.iter().any(|x| x.id == h.id) {
                            holds.push(h.clone());
                        }
                    }
                }
            }
        }
        for h in &holds {
            if matches!(
                self.w.ledger.state(&h.id),
                Some(HoldState::Reserved | HoldState::Pending)
            ) {
                self.w
                    .ledger
                    .escalate(&Value::Hold(h.clone()), None, "interrupted")?;
                escalated.push(h.id.clone());
            }
        }
        let kind = if matches!(owner, Owner::Defer(_)) {
            "defer_interrupted"
        } else {
            "invocation_interrupted"
        };
        self.w.emit(kind, format!("{{\"fn\":{name:?},\"recordedHash\":{:?},\"currentHash\":{:?},\"escalated\":{escalated:?}}}", run.ir_hash, self.p.ir_hash));
        let result = Value::Enum("Interrupted".into(), Vec::new());
        if let Some(r) = self.w.run_mut(owner) {
            r.done = true;
            r.result = Some(result.clone());
            r.checkpoint = None;
        }
        if let Owner::Defer(row) = owner {
            if let Some(r) = self.w.defers.iter_mut().find(|d| &d.id == row) {
                r.state = RowState::Done;
                r.interrupted = true;
            }
        }
        Ok(result)
    }

    /// One pass of the scheduler (`07` §3) over the rows due now.
    pub fn run_due(&mut self) -> Result<(), SimError> {
        if self.p.sabotage.ignore_defers {
            return Ok(());
        }
        let now = self.w.now;
        let ids: Vec<String> = self.w.defers.iter().map(|d| d.id.clone()).collect();
        for id in ids {
            let Some(row) = self.w.defers.iter().find(|d| d.id == id).cloned() else {
                continue;
            };
            let owner = Owner::Defer(id.clone());
            match row.state {
                RowState::Done => {
                    // A crash after the arm's last commit: its outbox goes now.
                    self.flush(&owner);
                }
                RowState::Running if row.run.lease_until < now => {
                    let name = format!("{}${}", row.defer_id, row.arm.clone().unwrap_or_default());
                    self.resume(&owner, &name)?;
                }
                // Due at its next run, or at `until`, whichever comes first.
                RowState::Scheduled
                    if (row.next_run_at <= now || now >= row.until)
                        && row.run.lease_until < now =>
                {
                    self.process(&row)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn process(&mut self, row: &crate::world::DeferRow) -> Result<(), SimError> {
        let owner = Owner::Defer(row.id.clone());
        let (arm, payload) = if self.w.now >= row.until {
            ("timeout", None)
        } else {
            let out = self.status(&row.probe)?;
            self.effect("status".into())?;
            match out {
                Value::Enum(tag, p) if tag == "Committed" => ("committed", p.into_iter().next()),
                Value::Enum(tag, p) if tag == "Aborted" => ("aborted", p.into_iter().next()),
                _ => {
                    self.reschedule(&row.id);
                    return Ok(());
                }
            }
        };
        // ADR-0040: a hold escalated before its arm ran is refused, once.
        let escalated: Vec<String> = row
            .captured
            .iter()
            .filter_map(|v| match v {
                Value::Hold(h) if self.w.ledger.state(&h.id) == Some(HoldState::Escalated) => {
                    Some(h.id.clone())
                }
                _ => None,
            })
            .collect();
        if !escalated.is_empty() {
            self.w.emit(
                "defer_refused",
                format!(
                    "{{\"arm\":{arm:?},\"defer\":{:?},\"holds\":{escalated:?}}}",
                    row.id
                ),
            );
            if let Some(r) = self.w.defers.iter_mut().find(|d| d.id == row.id) {
                r.state = RowState::Done;
                r.arm = Some(arm.to_owned());
                r.refused = true;
            }
            return Ok(());
        }
        // ADR-0044 decision 6: a collection's report against its deposit.
        if let Value::HoldProbe { hold, .. } = &row.probe {
            if let Some((expected, deposited)) = self.w.ledger.collection_deposit(hold) {
                let cause = match arm {
                    "committed" if deposited != expected => Some(if deposited == 0 {
                        "committed_without_deposit"
                    } else {
                        "short_deposit"
                    }),
                    "aborted" if deposited > 0 => Some("deposit_with_abort"),
                    "timeout" if deposited != expected => Some("no_deposit_by_until"),
                    _ => None,
                };
                if let Some(cause) = cause {
                    if self.w.ledger.exception(hold, cause, arm).is_some() {
                        self.w.emit(
                            "deposit_mismatch",
                            format!("{{\"cause\":{cause:?},\"holdId\":{hold:?}}}"),
                        );
                    }
                    if arm == "committed" {
                        self.reschedule(&row.id);
                        return Ok(());
                    }
                }
            }
        }
        let name = format!("{}${arm}", row.defer_id);
        let mut inputs = row.captured.clone();
        if let Some(p) = payload {
            inputs.push(p);
        }
        let stack = vec![self.interp().frame(&name, &inputs)?];
        self.drive(&owner, Begin::Arm(arm.to_owned()), stack, None, None)?;
        Ok(())
    }

    fn reschedule(&mut self, id: &str) {
        let now = self.w.now;
        if let Some(r) = self.w.defers.iter_mut().find(|d| d.id == id) {
            r.next_run_at = now + r.every;
        }
    }

    /// Runs the scheduler until every row is done, moving the clock on (A2: `until` is finite).
    pub fn settle(&mut self) -> Result<(), SimError> {
        for _ in 0..10_000 {
            self.run_due()?;
            let open = self
                .w
                .defers
                .iter()
                .any(|d| d.state != RowState::Done || d.run.outbox.iter().any(|e| !e.sent));
            if !open || self.p.sabotage.ignore_defers {
                return Ok(());
            }
            // To the next time a row is due: its next run, its `until`, or its lease's end.
            let next = self
                .w
                .defers
                .iter()
                .filter(|d| d.state != RowState::Done)
                .map(|d| match d.state {
                    RowState::Scheduled => d.next_run_at.min(d.until).max(d.run.lease_until + 1),
                    _ => d.run.lease_until + 1,
                })
                .min()
                .unwrap_or(self.w.now + 1);
            self.w.now = next.max(self.w.now + 1);
        }
        Err(SimError::Runtime("the scheduler did not settle".into()))
    }
}

/// The answer to a request never sent: its key belongs to another hold (ADR-0044 decision 5).
fn duplicate_abort(hold: &HoldRef) -> Value {
    Value::Enum(
        "Aborted".into(),
        vec![Value::Abort {
            hold: hold.id.clone(),
            reason: "DuplicateKey".into(),
        }],
    )
}

/// ADR-0044 decision 6: a collection is `Committed` only with its whole deposit.
fn reconcile(w: &mut World, d: &Delivered, outcome: Value) -> Result<Value, SimError> {
    let Value::Enum(tag, payload) = &outcome else {
        return Ok(outcome);
    };
    let Some((expected, deposited)) = w.ledger.collection_deposit(&d.hold) else {
        return Ok(outcome);
    };
    let cause = match tag.as_str() {
        "Committed" if deposited != expected => Some(if deposited == 0 {
            "committed_without_deposit"
        } else {
            "short_deposit"
        }),
        "Aborted" if deposited > 0 => Some("deposit_with_abort"),
        _ => None,
    };
    let Some(cause) = cause else {
        return Ok(outcome);
    };
    if w.ledger.exception(&d.hold, cause, tag).is_some() {
        w.emit(
            "deposit_mismatch",
            format!("{{\"cause\":{cause:?},\"holdId\":{:?}}}", d.hold),
        );
    }
    if tag == "Aborted" {
        return Ok(outcome);
    }
    let amount = match payload.first() {
        Some(Value::Receipt { amount, .. }) => amount.clone(),
        _ => return Ok(outcome),
    };
    Ok(Value::Enum(
        "Unknown".into(),
        vec![Value::HoldProbe {
            hold: d.hold.clone(),
            binding: d.binding.clone(),
            key: d.key.clone(),
            op: d.op.clone(),
            amount,
            reference: None,
        }],
    ))
}
