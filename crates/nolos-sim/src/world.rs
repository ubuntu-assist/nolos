//! What survives a crash (ADR-0046 decision 4): the ledger, the journal, invocations and their
//! checkpoints, defer rows, the outbox, what was sent, and the rails. Frames in memory are not
//! here: a crash drops them, and a retry resumes from a checkpoint.

use std::collections::BTreeMap;

use crate::ledger::Ledger;
use crate::ownership::Witness;
use crate::rails::Rails;
use crate::value::{Amount, HoldRef, Value};

/// A function's execution: where it is and its values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    /// The function.
    pub f: String,
    /// The block.
    pub block: usize,
    /// The next instruction.
    pub at: usize,
    /// Every value defined so far.
    pub env: BTreeMap<u32, Value>,
    /// The value the pending step's result goes to, if any.
    pub bind: Option<u32>,
}

/// What a segment ends with (ADR-0043), the same steps as `segments.ts`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// The function returned.
    Done(Value),
    /// A request, after its write-ahead.
    Rail {
        /// The binding.
        binding: String,
        /// The operation.
        op: String,
        /// The hold.
        hold: HoldRef,
        /// The key.
        key: String,
        /// The key belongs to another hold: never sent, `Aborted(DuplicateKey)`.
        duplicate: bool,
        /// Who pays or is paid at the rail: the request's first `Msisdn` (ADR-0047 decision 9).
        party: Option<String>,
    },
    /// A probe's status.
    Status(Value),
    /// An FX quote.
    Quote {
        /// From.
        from: String,
        /// To.
        to: String,
        /// How long it is valid, in milliseconds.
        valid: i128,
        /// The most it converts.
        max: Amount,
    },
    /// A failed split stopped the run, and what it owned was escalated (ADR-0048).
    Stop {
        /// The function whose split failed.
        f: String,
        /// The escalations, in order.
        escalated: Vec<String>,
    },
    /// A durable call.
    Call {
        /// The callee.
        callee: String,
        /// Its arguments.
        args: Vec<Value>,
    },
    /// In a `test` function: a call the simulator makes as the host, to the test prelude or to
    /// a flow it invokes (ADR-0047). Never stored, never counted as an effect.
    Host {
        /// The callee.
        callee: String,
        /// Its arguments.
        args: Vec<Value>,
    },
}

impl Step {
    /// `done`, `rail`, `status`, `quote`, `call` or `stop`: what `crash_after(n)` counts after a commit.
    pub fn tag(&self) -> &'static str {
        match self {
            Step::Done(_) => "done",
            Step::Rail { .. } => "rail",
            Step::Status(_) => "status",
            Step::Quote { .. } => "quote",
            Step::Call { .. } => "call",
            Step::Stop { .. } => "stop",
            Step::Host { .. } => "host",
        }
    }
}

/// A run's last checkpoint: its frames and the step it waits on, or a callee's value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkpoint {
    /// Segments committed so far.
    pub count: u32,
    /// The frames, the waiting one last.
    pub frames: Vec<Frame>,
    /// The step, or `Done(v)` for a callee's result its caller has not taken yet.
    pub step: Step,
}

/// An SMS in the outbox.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outbox {
    /// The segment number.
    pub n: u32,
    /// Its index in the segment.
    pub i: u32,
    /// To whom.
    pub to: String,
    /// What.
    pub text: String,
    /// Whether it was sent.
    pub sent: bool,
    /// The id the notifier dedupes on, when not `<owner>:<n>:<i>` (ADR-0052).
    pub id: Option<String>,
}

/// A message an invocation's final segment writes to its outbox, in that segment, if the
/// invocation has been charged more than `after_ms` by then: a timed-out session step's screen
/// (ADR-0052 S7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    /// To whom.
    pub to: String,
    /// What.
    pub text: String,
    /// The id the notifier dedupes on.
    pub id: String,
    /// The step's budget, or when the gateway drops the session.
    pub after_ms: i128,
}

/// Who a run belongs to: an invocation or a defer row (ADR-0044 decision 4).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Owner {
    /// `inv:<id>`.
    Inv(String),
    /// `defer:<row>`.
    Defer(String),
}

impl Owner {
    /// The outbox id prefix.
    pub fn prefix(&self) -> String {
        match self {
            Owner::Inv(id) => format!("inv:{id}"),
            Owner::Defer(row) => format!("defer:{row}"),
        }
    }
}

/// A durable run as stored: an invocation's, or an arm's on its row.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct RunRec {
    /// The IR hash it started with.
    pub ir_hash: String,
    /// Done or not.
    pub done: bool,
    /// Its result, once done.
    pub result: Option<Value>,
    /// Its last checkpoint.
    pub checkpoint: Option<Checkpoint>,
    /// Holds it made and still owns.
    pub holds: Vec<HoldRef>,
    /// Its outbox.
    pub outbox: Vec<Outbox>,
    /// Its lease, in milliseconds.
    pub lease_until: i128,
    /// Segments committed.
    pub count: u32,
}

/// An invocation (ADR-0040).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invocation {
    /// The flow.
    pub flow: String,
    /// The arguments, as journal text.
    pub args: String,
    /// The arguments.
    pub values: Vec<Value>,
    /// Its run.
    pub run: RunRec,
}

/// A defer row's state (`07` §3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RowState {
    /// Waiting for its next run.
    Scheduled,
    /// An arm committed its first segment.
    Running,
    /// Ended.
    Done,
}

/// A defer row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeferRow {
    /// Its id.
    pub id: String,
    /// `module::flow$d0`.
    pub defer_id: String,
    /// The probe.
    pub probe: Value,
    /// What it captured.
    pub captured: Vec<Value>,
    /// Every.
    pub every: i128,
    /// Next run.
    pub next_run_at: i128,
    /// Until.
    pub until: i128,
    /// Its state.
    pub state: RowState,
    /// The arm, once chosen.
    pub arm: Option<String>,
    /// Refused (ADR-0040).
    pub refused: bool,
    /// Ended by the fallback (ADR-0044 decision 2).
    pub interrupted: bool,
    /// Its arm was stopped by a failed split (ADR-0048).
    pub stopped: bool,
    /// The arm's run.
    pub run: RunRec,
}

/// A journal entry: its kind, and its values as journal text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JournalEntry {
    /// The kind.
    pub kind: String,
    /// The payload.
    pub payload: String,
}

/// A page to the pilot owner in the outbox, written with the exception it is about (ADR-0065).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    /// `page:<escalation id>`: the id the pager dedupes on.
    pub id: String,
    /// What it says: the `rail_contradiction` entry's payload.
    pub text: String,
    /// Sent.
    pub sent: bool,
}

/// Everything durable.
#[derive(Clone, Debug, Default)]
pub struct World {
    /// The virtual clock, in milliseconds.
    pub now: i128,
    /// The ledger.
    pub ledger: Ledger,
    /// The journal.
    pub journal: Vec<JournalEntry>,
    /// Invocations, by id.
    pub invocations: BTreeMap<String, Invocation>,
    /// Defer rows, in order.
    pub defers: Vec<DeferRow>,
    /// SMS and pages sent, as `id|text`.
    pub sent: Vec<String>,
    /// The page outbox (ADR-0065).
    pub pages: Vec<Page>,
    /// The rails.
    pub rails: Rails,
    /// Every segment committed: its owner and number. One more than once is a violation.
    pub applied: Vec<(Owner, u32)>,
    /// Sabotage: the next journal entry is lost (crash equivalence's own test).
    pub drop_next_emit: bool,
    /// The test prelude's fixtures, by name (ADR-0047 decision 10).
    pub fixtures: BTreeMap<String, Value>,
    /// How many times a host invoked a flow, retries included.
    pub invoked: usize,
    /// How many times a process crashed and another took over.
    pub restarts: usize,
    /// Instructions executed so far, across processes (ADR-0049's step bound).
    pub steps: u64,
    /// The latency meter (ADR-0051 decision D6): what each invocation, by id, has been charged
    /// at the static model's costs, in milliseconds. It never moves `now`.
    pub charged: BTreeMap<String, i128>,
    /// The final notes of invocations, by id, as their host gives them (ADR-0052).
    pub notes: BTreeMap<String, Note>,
    /// The independent owned-list check (ADR-0060): durable, so it commits with the segment.
    pub witness: Witness,
    /// The callbacks the runtime recorded, in order (ADR-0068).
    pub callbacks: Vec<Recorded>,
}

/// A callback the runtime recorded (ADR-0068 decision 5): deduplicated on everything it says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recorded {
    /// The callback.
    pub event: crate::rails::CallbackEvent,
    /// Whether the runtime acted on it.
    pub acted: bool,
}

impl World {
    /// Charges `ms` to `owner`'s meter, when it is an invocation: a defer arm runs after the
    /// deadline's window and is never charged (decision D7).
    pub fn charge(&mut self, owner: &Owner, ms: i128) {
        if let Owner::Inv(id) = owner {
            *self.charged.entry(id.clone()).or_default() += ms;
        }
    }

    /// The run of `owner`.
    pub fn run_mut(&mut self, owner: &Owner) -> Option<&mut RunRec> {
        match owner {
            Owner::Inv(id) => self.invocations.get_mut(id).map(|i| &mut i.run),
            Owner::Defer(row) => self
                .defers
                .iter_mut()
                .find(|d| &d.id == row)
                .map(|d| &mut d.run),
        }
    }

    /// Appends a journal entry.
    pub fn emit(&mut self, kind: &str, payload: String) {
        if self.drop_next_emit {
            self.drop_next_emit = false;
            return;
        }
        self.journal.push(JournalEntry {
            kind: kind.to_owned(),
            payload,
        });
    }
}
