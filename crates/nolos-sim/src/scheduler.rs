//! The defer scheduler (`07` §3, ADR-0046 decision 6): one pass over the rows due, each row
//! processed as `DeferScheduler.process` does, and `settle`, which moves the clock to the next
//! thing due until nothing is.

use crate::ledger::HoldState;
use crate::run::{mismatch, Begin, Sim};
use crate::value::Value;
use crate::world::{Owner, RowState};
use crate::SimError;

impl Sim<'_> {
    /// One pass of the scheduler (`07` §3) over the rows due now.
    pub fn run_due(&mut self) -> Result<(), SimError> {
        // The defer runner applies a binding's rail faults to its arms' requests and lookups; a
        // process or program fault there would be ignored, so it is an error.
        for (b, set) in &self.w.rails.faults {
            if let Some(name) = set.host_names().first() {
                return Err(SimError::Fault(format!(
                    "the defer runner does not apply `{name}` on binding `{b}`: process and \
                     program faults belong to the host"
                )));
            }
        }
        if self.p.sabotage.ignore_defers {
            return Ok(());
        }
        // A pass sees one clock. A pause in it (the run a crash is compared with) ends it, as the
        // crash ends the crashed process's pass, and a new pass starts at once over every row
        // due at the clock after the pause, in order, as the restarted process's does
        // (ADR-0047 decision 12). Going on with the old pass would judge the next rows due at
        // the old clock and run them at the new one, which no process does.
        self.paused = false;
        let now = self.w.now;
        // What the rails decided by now: late fates, and a rail breaking A1.
        self.rails_moved(now)?;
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
                    // `duplicate_callback`: the rail's event comes again. The row is taken, so
                    // no arm runs twice (ADR-0047 decision 6). A pause in the first one ended
                    // the pass, and the event with it.
                    if !self.paused && self.duplicate_events(&row) {
                        self.process(&row)?;
                    }
                }
                _ => {}
            }
            if std::mem::take(&mut self.paused) {
                return self.run_due();
            }
        }
        Ok(())
    }

    /// Whether `row`'s binding delivers its events twice (`duplicate_callback`).
    fn duplicate_events(&self, row: &crate::world::DeferRow) -> bool {
        let Value::HoldProbe { binding, .. } = &row.probe else {
            return false;
        };
        self.w
            .rails
            .faults
            .get(binding)
            .is_some_and(|f| f.deposit == Some(crate::faults::Deposit::DuplicateCallback))
    }

    fn process(&mut self, row: &crate::world::DeferRow) -> Result<(), SimError> {
        // The row as stored now, not a copy taken earlier: a duplicate event about a row another
        // pass already took does nothing, as the runtime's lease re-check ensures (ADR-0049's
        // note).
        let Some(row) = self.w.defers.iter().find(|d| d.id == row.id).cloned() else {
            return Ok(());
        };
        if row.state != RowState::Scheduled {
            return Ok(());
        }
        let row = &row;
        let owner = Owner::Defer(row.id.clone());
        let (arm, payload) = if self.w.now >= row.until {
            self.until_before_abort_final(row);
            ("timeout", None)
        } else {
            self.last_mismatch = false;
            let out = self.status(&row.probe)?;
            self.effect("status".into())?;
            if std::mem::take(&mut self.reask) {
                // The answer is lost, as a crash loses it: the row stays as it was, and the pause
                // ends this pass where a crashed process's would (ADR-0049's note).
                return Ok(());
            }
            match out {
                Value::Enum(tag, p) if tag == "Committed" => ("committed", p.into_iter().next()),
                Value::Enum(tag, p) if tag == "Aborted" => ("aborted", p.into_iter().next()),
                _ => {
                    if let (true, Value::HoldProbe { hold, .. }) = (self.last_mismatch, &row.probe)
                    {
                        // ADR-0047 decision 5, as for a segment's outcome.
                        mismatch(&mut self.w, hold);
                    }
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
            use crate::json::Json;
            let s = |t: &str| Json::Str(t.to_owned());
            let holds = escalated
                .iter()
                .map(|h| {
                    Json::Obj(vec![
                        ("holdId".into(), s(h)),
                        (
                            "escalation".into(),
                            self.w
                                .ledger
                                .open_escalation(h)
                                .map_or(Json::Null, |e| s(&e)),
                        ),
                    ])
                })
                .collect();
            // As the runtime journals it (`07` §3 step 4).
            self.w.emit(
                "defer_refused",
                Json::Obj(vec![
                    ("defer".into(), s(&row.id)),
                    ("deferId".into(), s(&row.defer_id)),
                    ("arm".into(), s(arm)),
                    ("reason".into(), s("hold_already_escalated")),
                    ("holds".into(), Json::Arr(holds)),
                ])
                .canonical(),
            );
            if let Some(r) = self.w.defers.iter_mut().find(|d| d.id == row.id) {
                r.state = RowState::Done;
                r.arm = Some(arm.to_owned());
                r.refused = true;
            }
            return Ok(());
        }
        // ADR-0073: our own lookup's `Committed`, on a rail whose deposit evidence it is, records
        // the collection's deposit, bound to its key and hold, before the check below.
        if let (
            "committed",
            Some(Value::Receipt { reference, .. }),
            Value::HoldProbe {
                hold, binding, key, ..
            },
        ) = (arm, &payload, &row.probe)
        {
            self.deposit_from_lookup(hold, binding, key, reference)?;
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
                    let detail = self.w.ledger.deposit_detail(hold, arm);
                    if self
                        .w
                        .ledger
                        .exception(hold, cause, detail.clone())
                        .is_some()
                    {
                        self.w.emit(
                            "deposit_mismatch",
                            crate::run::mismatch_payload(hold, cause, detail),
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
        match self.drive(&owner, Begin::Arm(arm.to_owned()), stack, None, None) {
            Ok(_) | Err(SimError::Lost(_)) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// D7 (ADR-0064): a row reaching `Timeout` while its rail's reported failure is not final
    /// yet, as the runtime journals it.
    fn until_before_abort_final(&mut self, row: &crate::world::DeferRow) {
        let Value::HoldProbe { binding, key, .. } = &row.probe else {
            return;
        };
        let (Some(after), Some(first)) = (
            self.w.rails.abort_final_after(binding),
            self.w.ledger.first_abort_at(binding, key),
        ) else {
            return;
        };
        if row.until < first + after {
            use crate::json::Json;
            let s = |t: &str| Json::Str(t.to_owned());
            let n = |x: i128| Json::Num(x.to_string());
            self.w.emit(
                "until_before_abort_final",
                Json::Obj(vec![
                    ("defer".into(), s(&row.id)),
                    ("deferId".into(), s(&row.defer_id)),
                    ("binding".into(), s(binding)),
                    ("key".into(), s(key)),
                    ("until".into(), n(row.until)),
                    ("abortFinalAt".into(), n(first + after)),
                ])
                .canonical(),
            );
        }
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
            let now = self.w.now;
            self.rails_moved(now)?;
            let open = !self.p.sabotage.ignore_defers
                && self
                    .w
                    .defers
                    .iter()
                    .any(|d| d.state != RowState::Done || d.run.outbox.iter().any(|e| !e.sent));
            // Idle: no row open, and nothing the rails will still decide by themselves.
            let event = self.w.rails.next_event();
            if !open && event.is_none() {
                return Ok(());
            }
            // To the next time something is due: a row's next run, its `until` or its lease's
            // end, or a rail's own event.
            let rows = self
                .w
                .defers
                .iter()
                .filter(|d| open && d.state != RowState::Done)
                .map(|d| match d.state {
                    RowState::Scheduled => d.next_run_at.min(d.until).max(d.run.lease_until + 1),
                    _ => d.run.lease_until + 1,
                })
                .min();
            let next = match (rows, event) {
                (Some(a), Some(b)) => a.min(b),
                (Some(a), None) | (None, Some(a)) => a,
                (None, None) => now + 1,
            };
            self.w.now = next.max(now + 1);
        }
        Err(SimError::Termination("the scheduler did not settle".into()))
    }

    /// ADR-0073, as the runtime's scheduler: on a `deposit_evidence = lookup` rail, records the
    /// whole amount of the collection `hold` under the rail's reference (or `lookup:<key>`), for
    /// `key`, once, while nothing is deposited yet.
    fn deposit_from_lookup(
        &mut self,
        hold: &str,
        binding: &str,
        key: &str,
        reference: &str,
    ) -> Result<(), SimError> {
        if !self.w.rails.deposit_by_lookup(binding) {
            return Ok(());
        }
        let Some((_, 0)) = self.w.ledger.collection_deposit(hold) else {
            return Ok(());
        };
        let Some(amount) = self.w.ledger.holds.get(hold).map(|h| h.amount.clone()) else {
            return Ok(());
        };
        let reference = if reference.is_empty() {
            format!("lookup:{key}")
        } else {
            reference.to_owned()
        };
        self.w
            .ledger
            .record_deposit(binding, &reference, &amount, Some(key))
    }
}
