//! The dispatcher and the scheduler (ADR-0046 decisions 4 and 6): the contracts of
//! `segments.ts` and the scheduler core, over the simulator's world. A segment is a copy of the
//! world that is kept on commit or dropped; network steps happen between segments;
//! `crash_after(n)` counts each commit and each network step, as the TypeScript harness does.

use crate::interp::{Exit, Interp, Seg};
use crate::json::Json;
use crate::ledger::HoldState;
use crate::value::{Amount, HoldKind, HoldRef, Value};
use crate::world::{Checkpoint, Frame, Invocation, Outbox, Owner, RowState, RunRec, Step, World};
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
pub(crate) enum Begin {
    /// Not the first segment: the lease is renewed.
    No,
    /// An invocation's first segment records it (ADR-0040).
    Invocation(Box<Invocation>),
    /// An arm's first segment moves its row to `running` (ADR-0025 H3).
    Arm(String),
}

/// The request an outcome is about, for the deposit check (ADR-0044 decision 6).
pub(crate) struct Delivered {
    hold: String,
    binding: String,
    key: String,
    op: String,
    /// The rail committed another amount (ADR-0047 decision 5).
    mismatch: bool,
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
            mismatch: false,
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
            mismatch: false,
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
    /// The run to compare a crash with (ADR-0047 decision 12): at effect `n` the process
    /// pauses for as long as a restart takes instead of crashing, so time-based faults see the
    /// same clock; a pause right after a write-ahead loses that request, which a crashed process
    /// never sent (ADR-0025 H1).
    pub pause: bool,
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
    /// Whether the last rail answer was a commit for another amount.
    pub(crate) last_mismatch: bool,
    /// A pause right after a network read: its answer is lost, as a crash loses it, and is
    /// asked again the way a retry asks it (ADR-0049's note).
    pub(crate) reask: bool,
    /// The pause of `crash_after(n)` fired (ADR-0047 decision 12). A scheduler pass it falls in
    /// ends there, as the crashed process's did, and a new pass starts over every row due at
    /// the clock after the pause, as the restarted process's does.
    pub(crate) paused: bool,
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
            last_mismatch: false,
            reask: false,
            paused: false,
        })
    }

    pub(crate) fn interp(&self) -> Interp<'p> {
        Interp { p: self.p }
    }

    /// A new process: no faults, and every lease of the dead one lapsed.
    pub fn restart(&mut self) {
        self.faults = Faults::default();
        self.w.restarts += 1;
        self.w.now += DEFER_LEASE + 1;
    }

    pub(crate) fn effect(&mut self, what: String) -> Result<(), SimError> {
        self.faults.trace.push(what.clone());
        if Some(self.faults.trace.len()) == self.faults.n && self.faults.pause {
            self.faults.n = None;
            self.paused = true;
            self.w.now += DEFER_LEASE + 1;
            if what == "commit:rail" {
                self.w.rails.lose_next = true;
            }
            if what == "rail" || what == "status" {
                self.reask = true;
            }
            return Ok(());
        }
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
                self.w.witness.begin(owner, &inv.values);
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
                // A stale event (a duplicate callback) finds the row taken: no arm runs.
                if r.state != RowState::Scheduled {
                    return Err(SimError::Lost(format!("defer row {row} is {:?}", r.state)));
                }
                r.state = RowState::Running;
                r.arm = Some(arm);
                r.run.ir_hash = hash;
                // ADR-0060: the scheduler's status consumed the probe; the arm's inputs are
                // its captured values and the evidence that status created.
                let probe = r.probe.clone();
                if let Some(top) = stack.last() {
                    let inputs: Vec<&Value> = top.env.values().collect();
                    self.w.witness.arm(owner, &probe, &inputs);
                }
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
                top.env.insert(b, v.clone());
                // ADR-0060: the step the run waited on, and what its answer created.
                let inst = self
                    .interp()
                    .func(&top.f)
                    .ok()
                    .and_then(|f| f.blocks.get(top.block))
                    .and_then(|b| top.at.checked_sub(1).and_then(|i| b.insts.get(i)));
                self.w.witness.bound(owner, top, inst, &v);
            }
        }
        let step = match self.interp().exec(&mut self.w, &mut seg, top) {
            Ok(Exit::Return(v)) => Step::Done(v),
            Ok(Exit::Suspend(s)) => s,
            // ADR-0048: the work before the split, the escalations and the end of the run
            // commit together.
            Err(SimError::SplitFailed(s)) => {
                let step = self.stop(owner, stack, *s)?;
                self.w.witness.stopped(owner);
                step
            }
            Err(e) => return Err(e),
        };
        let bottom = stack.len() == 1;
        // ADR-0052: a timed-out session step's screen, in the body's final segment.
        if let (Owner::Inv(id), Step::Done(_), true) = (owner, &step, bottom) {
            let charged = self.w.charged.get(id).copied().unwrap_or(0);
            if let Some(note) = self.w.notes.get(id).filter(|n| charged > n.after_ms) {
                let i = u32::try_from(seg.outbox.len()).unwrap_or(u32::MAX);
                seg.outbox.push(Outbox {
                    n: seg.n,
                    i,
                    to: note.to.clone(),
                    text: note.text.clone(),
                    sent: false,
                    id: Some(note.id.clone()),
                });
            }
        }
        let frames = stack.to_vec();
        let run = self
            .w
            .run_mut(owner)
            .ok_or_else(|| SimError::Ir("a segment of no run".into()))?;
        run.count = n + 1;
        run.outbox.extend(seg.outbox);
        match (&step, bottom) {
            (Step::Stop { .. }, _) => {
                run.done = true;
                run.result = Some(Value::Enum("Stopped".into(), Vec::new()));
                run.checkpoint = None;
            }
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
        if let (Owner::Defer(row), Step::Stop { .. }) = (owner, &step) {
            if let Some(r) = self.w.defers.iter_mut().find(|d| &d.id == row) {
                r.state = RowState::Done;
                r.stopped = true;
            }
        }
        self.w.applied.push((owner.clone(), n));
        Ok(step)
    }

    /// Sends what the run's outbox has not sent, once each (ADR-0043 decision 4).
    pub(crate) fn flush(&mut self, owner: &Owner) {
        let twice = self.p.sabotage.flush_twice;
        let prefix = owner.prefix();
        let Some(run) = self.w.run_mut(owner) else {
            return;
        };
        let mut out = Vec::new();
        for e in run.outbox.iter_mut().filter(|e| !e.sent) {
            e.sent = true;
            let id =
                e.id.clone()
                    .unwrap_or_else(|| format!("{prefix}:{}:{}", e.n, e.i));
            out.push(format!("{id}|{}", e.text));
        }
        for s in out {
            if twice {
                self.w.sent.push(s.clone());
            }
            self.w.sent.push(s);
        }
    }

    /// `rt.status`: a lookup under the key, with A4 recorded as evidence (ADR-0044 decision 8).
    pub(crate) fn status(&mut self, probe: &Value) -> Result<Value, SimError> {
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
        let now = self.w.now;
        let (out, marks) = self
            .w
            .rails
            .lookup(&mut self.w.ledger, binding, &h, key, op, now)?;
        self.last_mismatch = marks.amount_mismatch;
        if marks.not_found {
            if let Some(after) = self.w.rails.final_after(binding) {
                if let Some((hid, at)) = self
                    .w
                    .ledger
                    .never_received(binding, key, self.w.now, after)
                {
                    // As the runtime journals it (ADR-0044 decision 8).
                    let n = |x: i128| Json::Num(x.to_string());
                    let payload = Json::Obj(vec![
                        ("binding".into(), Json::Str(binding.clone())),
                        ("key".into(), Json::Str(key.clone())),
                        ("holdId".into(), Json::Str(hid)),
                        ("writeAheadAt".into(), n(at)),
                        ("at".into(), n(self.w.now)),
                        ("finalAfterMs".into(), n(after)),
                    ]);
                    self.w.emit("never_received", payload.canonical());
                }
            }
        }
        Ok(out)
    }

    /// The network step after a commit, charged to `owner`'s latency meter (ADR-0051).
    fn perform(&mut self, owner: &Owner, step: &Step) -> Result<Value, SimError> {
        Ok(match step {
            Step::Rail {
                duplicate: true,
                hold,
                ..
            } => {
                // Never sent: a pause after its write-ahead loses no request (ADR-0049's note).
                self.w.rails.lose_next = false;
                duplicate_abort(hold)
            }
            Step::Rail {
                binding,
                op,
                hold,
                key,
                party,
                ..
            } => {
                let now = self.w.now;
                let asked = self.w.rails.lookups.len();
                let (v, marks) = self.w.rails.request(
                    &mut self.w.ledger,
                    binding,
                    op,
                    hold,
                    key,
                    party.as_deref(),
                    now,
                )?;
                // The request waits at most its timeout, and a lost answer's one lookup as
                // long again (ADR-0039): `lat(rail call)` = 2 × timeout covers both.
                let waits = 1
                    + (self.w.rails.lookups.len() - asked)
                    + usize::from(self.p.sabotage.wait_twice);
                let waited = self.p.timeout_ms(binding) * waits as i128;
                self.w.charge(owner, waited);
                self.last_mismatch = marks.amount_mismatch;
                self.effect("rail".into())?;
                if std::mem::take(&mut self.reask) {
                    // As a retry learns it: by lookup under the key, never a resend.
                    self.last_mismatch = false;
                    let probe = Value::HoldProbe {
                        hold: hold.id.clone(),
                        binding: binding.clone(),
                        key: key.clone(),
                        op: op.clone(),
                        amount: hold.amount.clone(),
                        reference: None,
                    };
                    return self.status(&probe);
                }
                v
            }
            Step::Status(p) => {
                let v = self.status(p)?;
                let t = match p {
                    Value::HoldProbe { binding, .. } | Value::Probe { binding, .. } => {
                        self.p.timeout_ms(binding)
                    }
                    _ => 0,
                };
                self.w.charge(owner, t);
                self.effect("status".into())?;
                if std::mem::take(&mut self.reask) {
                    self.last_mismatch = false;
                    return self.status(p);
                }
                v
            }
            Step::Quote {
                from,
                to,
                valid,
                max,
            } => {
                let v = quote(self.p, &mut self.w, from, to, *valid, max)?;
                self.w.charge(owner, self.p.fx_quote_ms);
                self.effect("quote".into())?;
                v
            }
            Step::Done(_) | Step::Call { .. } | Step::Host { .. } | Step::Stop { .. } => {
                return Err(SimError::Ir("not a network step".into()))
            }
        })
    }

    /// Runs frames until the bottom one returns.
    pub(crate) fn drive(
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
            // ADR-0060: after every commit, the run's list against the interpreter's view, or
            // nothing at its end; the queue against the ledger.
            let ended = matches!(step, Step::Stop { .. })
                || (matches!(step, Step::Done(_)) && stack.len() == 1);
            let frames = match (&step, ended) {
                (Step::Done(_), false) => &stack[..stack.len() - 1],
                _ => &stack[..],
            };
            let n = self.w.run_mut(owner).map_or(0, |r| r.count);
            self.check_owned(&format!("after commit {n}"), owner, frames, &step, ended);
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
                // `rt.invoke` returns `Stopped`, and a retry returns the same (ADR-0048).
                Step::Stop { .. } => return Ok(Value::Enum("Stopped".into(), Vec::new())),
                Step::Host { .. } => return Err(SimError::Ir("a host step outside a test".into())),
                other => {
                    self.last_mismatch = false;
                    let v = self.perform(owner, &other)?;
                    check = delivered(&other).map(|d| Delivered {
                        mismatch: self.last_mismatch,
                        ..d
                    });
                    input = Some(v);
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
        self.w.invoked += 1;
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
    pub(crate) fn resume(&mut self, owner: &Owner, name: &str) -> Result<Value, SimError> {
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
        if self.p.sabotage.resume_loses_live_value {
            crate::compare::lose_live_value(self.p, &mut stack, &cp.step);
        }
        // ADR-0060: what the restarted process loads, against what the run owns.
        self.check_owned("after crash recovery", owner, &stack, &cp.step, false);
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
                party,
                ..
            } => {
                self.last_mismatch = false;
                let out = if self.p.sabotage.resend_on_resume {
                    // Sabotage: a resume that resends (no-request-twice's own test).
                    let now = self.w.now;
                    self.w
                        .rails
                        .request(
                            &mut self.w.ledger,
                            binding,
                            op,
                            hold,
                            key,
                            party.as_deref(),
                            now,
                        )?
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
                let d = delivered(&cp.step).map(|d| Delivered {
                    mismatch: self.last_mismatch,
                    ..d
                });
                (Some(out), d)
            }
            Step::Status(p) => {
                self.last_mismatch = false;
                let out = self.status(p)?;
                let d = delivered(&cp.step).map(|d| Delivered {
                    mismatch: self.last_mismatch,
                    ..d
                });
                (Some(out), d)
            }
            Step::Host { .. } | Step::Stop { .. } => {
                return Err(SimError::Ir("a host or stop step in a checkpoint".into()))
            }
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
    pub(crate) fn interrupt(
        &mut self,
        owner: &Owner,
        name: &str,
        run: &RunRec,
    ) -> Result<Value, SimError> {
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
        let s = |t: &str| Json::Str(t.to_owned());
        let (arm, whose, id) = match owner {
            Owner::Defer(row) => (true, "defer", row.clone()),
            Owner::Inv(id) => (false, "invocationId", id.clone()),
        };
        for h in &holds {
            let state = match self.w.ledger.state(&h.id) {
                Some(HoldState::Reserved) => "Reserved",
                Some(HoldState::Pending) => "Pending",
                _ => continue,
            };
            // As the runtime's fallback escalates it (ADR-0043 decision 5).
            let context = Json::Obj(vec![
                (
                    "reason".into(),
                    s(if arm {
                        "interrupted_arm"
                    } else {
                        "interrupted_invocation"
                    }),
                ),
                (whose.into(), s(&id)),
                ("flow".into(), s(name)),
                ("holdId".into(), s(&h.id)),
                ("state".into(), s(state)),
            ]);
            let e = self
                .w
                .ledger
                .escalate(&Value::Hold(h.clone()), None, &context.canonical())?;
            escalated.push(Json::Obj(vec![
                ("holdId".into(), s(&h.id)),
                ("state".into(), s(state)),
                ("escalation".into(), s(&e)),
            ]));
        }
        let kind = if arm {
            "defer_interrupted"
        } else {
            "invocation_interrupted"
        };
        let payload = Json::Obj(vec![
            (whose.into(), s(&id)),
            (if arm { "arm" } else { "flow" }.into(), s(name)),
            ("fn".into(), s(name)),
            ("recordedHash".into(), s(&run.ir_hash)),
            ("currentHash".into(), s(&self.p.ir_hash)),
            ("escalated".into(), Json::Arr(escalated)),
        ]);
        self.w.emit(kind, payload.canonical());
        // ADR-0060: the fallback moved the run's holds to the queue, and the run owns nothing.
        self.w.witness.interrupted(owner);
        self.check_owned(
            "at the end of an interrupted run",
            owner,
            &[],
            &Step::Done(Value::Unit),
            true,
        );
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
    if d.mismatch {
        // ADR-0023, ADR-0047 decision 5: a commit for another amount is an exception.
        mismatch(w, &d.hold);
        return Ok(outcome);
    }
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
    let detail = w.ledger.deposit_detail(&d.hold, tag);
    if w.ledger.exception(&d.hold, cause, detail.clone()).is_some() {
        w.emit("deposit_mismatch", mismatch_payload(&d.hold, cause, detail));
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

/// Opens the `commit_amount_mismatch` exception of `hold`, once, and journals it (ADR-0047).
pub(crate) fn mismatch(w: &mut World, hold: &str) {
    if w.ledger
        .exception(hold, "commit_amount_mismatch", None)
        .is_some()
    {
        w.emit(
            "commit_amount_mismatch",
            Json::Obj(vec![("holdId".into(), Json::Str(hold.to_owned()))]).canonical(),
        );
    }
}

/// The runtime's `deposit_mismatch` payload: `{ holdId, cause, expected, deposited, report }`.
pub(crate) fn mismatch_payload(hold: &str, cause: &str, detail: Option<Json>) -> String {
    let mut m = vec![
        ("holdId".to_owned(), Json::Str(hold.to_owned())),
        ("cause".to_owned(), Json::Str(cause.to_owned())),
    ];
    if let Some(Json::Obj(d)) = detail {
        m.extend(d);
    }
    Json::Obj(m).canonical()
}
