//! The independent owned-list check (ADR-0060, pilot precondition P3).
//!
//! Recovery trusts the compiler's ownership bookkeeping: a checkpoint's `live` list is all the
//! TypeScript runtime keeps of a frame, and a stop escalates what the `owned` lists name
//! (ADR-0048). The simulator keeps whole frames, so a wrong list never shows in its runs. The
//! [`Witness`] derives what each run owns from the effects of the instructions executed
//! (create, move, consume), with its own table of what consumes what, and compares it with the
//! interpreter's view at the compare points of ADR-0060 decision 4. It shares no code with the
//! interpreter's bookkeeping (`RunRec::holds`, the ledger's live set, `stop.rs`) or the type
//! checker.
//!
//! Its state lives in the [`crate::world::World`], so it commits or rolls back with each segment.

use std::collections::{BTreeMap, BTreeSet};

use nolos_ir::{Inst, Item, Module, Op};

use crate::value::{HoldKind, Value};
use crate::world::{Frame, Owner, Step};

/// The owner of escalated holds and collections: the human queue (ADR-0060 decision 3).
pub const QUEUE: &str = "queue";

/// Where a token was created or last touched: an instruction, or a runtime action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    /// `@f b0:3 ledger.reserve`, or what the runtime did.
    pub what: String,
}

impl Site {
    fn inst(frame: &Frame, block: usize, at: usize, op: &str) -> Self {
        Site {
            what: format!("@{} b{block}:{at} {op}", frame.f),
        }
    }

    fn runtime(what: &str) -> Self {
        Site {
            what: what.to_owned(),
        }
    }
}

/// A live token: who owns it, what it is, where it came from and what touched it last.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenRec {
    /// `inv:<id>`, `defer:<row>` or [`QUEUE`].
    pub owner: String,
    /// Its linear kind (`01` §2).
    pub kind: &'static str,
    /// Where it was created.
    pub created: Site,
    /// The last instruction or action that touched it.
    pub touched: Site,
}

/// What the check knows: every live token, every consumed one, and the mismatches found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Witness {
    /// Live tokens, by identity (`h3`, `money#7`, `receipt:h3`, `probe:h3`).
    pub tokens: BTreeMap<String, TokenRec>,
    /// Tokens consumed: seeing one again is a use after consumption.
    gone: BTreeSet<String>,
    /// Every mismatch, as its report (ADR-0060 decision 5).
    pub found: Vec<String>,
    /// How many comparisons ran, by compare point: `commit`, `recovery`, `end`, `resolution`.
    pub checked: BTreeMap<&'static str, usize>,
}

/// The linear tokens in `v` (`01` §2), inside aggregates too: identity and kind. Affine values
/// (`Quote`, `Pin`) and Copy values are not tokens.
fn tokens(v: &Value, out: &mut Vec<(String, &'static str)>) {
    match v {
        Value::Money { token, .. } => out.push((format!("money#{token}"), "Money")),
        Value::Remainder { token, .. } => out.push((format!("remainder#{token}"), "Remainder")),
        Value::Hold(h) => out.push((
            h.id.clone(),
            match h.kind {
                HoldKind::Hold => "Hold",
                HoldKind::Collection => "Collection",
            },
        )),
        Value::Receipt { hold, .. } => out.push((format!("receipt:{hold}"), "Receipt")),
        Value::Abort { hold, .. } => out.push((format!("abort:{hold}"), "Abort")),
        Value::HoldProbe { hold, .. } => out.push((format!("probe:{hold}"), "Probe")),
        Value::Probe { binding, key } => out.push((format!("probe:{binding}/{key}"), "Probe")),
        Value::Tuple(xs) | Value::List(xs) | Value::Enum(_, xs) | Value::Closure(_, xs) => {
            for x in xs {
                tokens(x, out);
            }
        }
        Value::Record(_, fields) => {
            for (_, x) in fields {
                tokens(x, out);
            }
        }
        _ => {}
    }
}

fn ids(values: &[&Value]) -> Vec<(String, &'static str)> {
    let mut out = Vec::new();
    for v in values {
        tokens(v, &mut out);
    }
    out
}

/// The values `item` names in `frame`: a value, a list's, a call's arguments. A name that is
/// not defined is absent.
fn named<'f>(frame: &'f Frame, item: &Item, out: &mut Vec<&'f Value>) {
    match item {
        Item::Val(v) => out.extend(frame.env.get(&v.0)),
        Item::List(items) | Item::Call(_, items) => {
            for i in items {
                named(frame, i, out);
            }
        }
        _ => {}
    }
}

fn positional<'f>(frame: &'f Frame, inst: &Inst, i: usize) -> Vec<&'f Value> {
    let mut out = Vec::new();
    if let Some(item) = inst.items.get(i) {
        named(frame, item, &mut out);
    }
    out
}

fn by_name<'f>(frame: &'f Frame, inst: &Inst, name: &str) -> Vec<&'f Value> {
    let mut out = Vec::new();
    if let Some(item) = inst.get(name) {
        named(frame, item, &mut out);
    }
    out
}

/// The positional operands `op` consumes (ADR-0060 decision 2), its own table: `01` §3's
/// operations that take a linear value by value.
fn consumes(op: Op) -> &'static [usize] {
    match op {
        Op::LedgerPost | Op::LedgerVoid | Op::MergeMoney | Op::Escalate => &[0, 1],
        Op::LedgerCredit | Op::LedgerHoldFunds => &[1],
        Op::LedgerAbsorb
        | Op::LedgerCapture
        | Op::LedgerSplitBy
        | Op::Split
        | Op::RemainderIntoMoney
        | Op::LedgerConvert
        | Op::ProbeStatus => &[0],
        _ => &[],
    }
}

/// The instruction at `frame`'s position minus `back` in function `f` of `m`.
fn inst_before<'m>(m: &'m Module, frame: &Frame, back: usize) -> Option<&'m Inst> {
    let f = m.functions.iter().find(|f| f.name == frame.f)?;
    let i = frame.at.checked_sub(back)?;
    f.blocks.get(frame.block)?.insts.get(i)
}

/// The interpreter's view of what a run owns at a checkpoint (ADR-0060 decision 4): the linear
/// values its frames name in the IR, and the probe a pending status asks about, which the
/// checkpoint stores as its step. `frames` are as the checkpoint stores them: for a returned
/// value its caller has not taken yet (`Done`), the callers only.
pub fn view(m: &Module, frames: &[Frame], step: &Step) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let take = |frame: &Frame, inst: Option<&Inst>, out: &mut Vec<Value>| {
        if let Some(inst) = inst {
            out.extend(by_name(frame, inst, "live").into_iter().cloned());
        }
    };
    let (callers, top) = match step {
        Step::Done(_) => (frames, None),
        _ => match frames.split_last() {
            Some((top, callers)) => (callers, Some(top)),
            None => (frames, None),
        },
    };
    // Each caller waits at its durable call, which names what it keeps.
    for frame in callers {
        take(frame, inst_before(m, frame, 1), &mut out);
    }
    match (step, top) {
        (Step::Rail { .. } | Step::Quote { .. }, Some(top)) => {
            // The checkpoint before the network step.
            take(top, inst_before(m, top, 2), &mut out);
        }
        (Step::Status(probe), Some(top)) => {
            // The probe asked about is the step itself, not in `live`: the checkpoint stores it.
            take(top, inst_before(m, top, 2), &mut out);
            out.push(probe.clone());
        }
        (Step::Call { args, .. }, Some(top)) => {
            take(top, inst_before(m, top, 1), &mut out);
            out.extend(args.iter().cloned());
        }
        (Step::Done(v), _) => out.push(v.clone()),
        _ => {}
    }
    let mut linear = Vec::new();
    for v in out {
        let mut t = Vec::new();
        tokens(&v, &mut t);
        if !t.is_empty() {
            linear.push(v);
        }
    }
    linear
}

impl Witness {
    fn create(&mut self, owner: &str, id: String, kind: &'static str, site: &Site) {
        if self.gone.contains(&id) {
            self.found.push(format!(
                "owned-list mismatch at {}: token {id} ({kind}) used after it was consumed",
                site.what
            ));
            self.gone.remove(&id);
        }
        self.tokens.insert(
            id,
            TokenRec {
                owner: owner.to_owned(),
                kind,
                created: site.clone(),
                touched: site.clone(),
            },
        );
    }

    /// `id` was used, created if new.
    fn touch(&mut self, owner: &str, id: String, kind: &'static str, site: &Site) {
        match self.tokens.get_mut(&id) {
            Some(t) => t.touched = site.clone(),
            None => self.create(owner, id, kind, site),
        }
    }

    fn consume(&mut self, id: &str, site: &Site) {
        if self.tokens.remove(id).is_none() && self.gone.contains(id) {
            self.found.push(format!(
                "owned-list mismatch at {}: token {id} consumed twice",
                site.what
            ));
        }
        self.gone.insert(id.to_owned());
    }

    fn move_to(&mut self, id: &str, kind: &'static str, to: &str, site: &Site) {
        match self.tokens.get_mut(id) {
            Some(t) => {
                t.owner = to.to_owned();
                t.touched = site.clone();
            }
            None => self.create(to, id.to_owned(), kind, site),
        }
    }

    /// The tokens `owner` has.
    pub fn of(&self, owner: &str) -> BTreeSet<String> {
        self.tokens
            .iter()
            .filter(|(_, t)| t.owner == owner)
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// An instruction of `owner`'s run executed in `frame` at `(block, at)`: what it consumed,
    /// moved and created. `row` is the defer row a `defer.schedule` made.
    pub fn observe(
        &mut self,
        owner: &Owner,
        frame: &Frame,
        block: usize,
        at: usize,
        inst: &Inst,
        row: Option<&str>,
    ) {
        let who = owner.prefix();
        let site = Site::inst(frame, block, at, inst.op.as_str());
        let results: Vec<&Value> = inst
            .results
            .iter()
            .filter_map(|r| frame.env.get(&r.0))
            .collect();
        let given_back: BTreeSet<String> = ids(&results).into_iter().map(|(id, _)| id).collect();
        // Operands it touches but keeps.
        for i in 0..inst.items.len() {
            for (id, kind) in ids(&positional(frame, inst, i)) {
                if self.tokens.contains_key(&id) {
                    self.touch(&who, id, kind, &site);
                }
            }
        }
        for &i in consumes(inst.op) {
            for (id, kind) in ids(&positional(frame, inst, i)) {
                if given_back.contains(&id) {
                    continue;
                }
                // `01` §3.5: an escalated hold or collection goes to the human queue.
                if inst.op == Op::Escalate && matches!(kind, "Hold" | "Collection") {
                    self.move_to(&id, kind, QUEUE, &site);
                } else {
                    self.consume(&id, &site);
                }
            }
        }
        if inst.op == Op::DeferSchedule {
            if let Some(row) = row {
                let to = Owner::Defer(row.to_owned()).prefix();
                let mut moved = by_name(frame, inst, "captured");
                moved.extend(by_name(frame, inst, "probe"));
                for (id, kind) in ids(&moved) {
                    self.move_to(&id, kind, &to, &site);
                }
            }
        }
        for (id, kind) in ids(&results) {
            self.touch(&who, id, kind, &site);
        }
    }

    /// A network step's answer, or a durable callee's value, bound for `inst` (the
    /// `rail.call`, `probe.status`, `fx.quote` or `call` the run waited on).
    pub fn bound(&mut self, owner: &Owner, frame: &Frame, inst: Option<&Inst>, v: &Value) {
        let who = owner.prefix();
        let op = inst.map_or("bind", |i| i.op.as_str());
        let site = Site::inst(frame, frame.block, frame.at.saturating_sub(1), op);
        let got: Vec<(String, &'static str)> = ids(&[v]);
        if let Some(inst) = inst.filter(|i| i.op == Op::ProbeStatus) {
            let back: BTreeSet<&String> = got.iter().map(|(id, _)| id).collect();
            for (id, _) in ids(&positional(frame, inst, 0)) {
                if !back.contains(&id) {
                    self.consume(&id, &site);
                }
            }
        }
        for (id, kind) in got {
            self.touch(&who, id, kind, &site);
        }
    }

    /// An invocation's first segment: tokens in its arguments are its own.
    pub fn begin(&mut self, owner: &Owner, args: &[Value]) {
        let who = owner.prefix();
        let site = Site::runtime("the invocation's arguments");
        let refs: Vec<&Value> = args.iter().collect();
        for (id, kind) in ids(&refs) {
            self.touch(&who, id, kind, &site);
        }
    }

    /// An arm's first segment: the scheduler's status consumed the row's probe, and the arm's
    /// inputs are its captured values and the evidence that status created.
    pub fn arm(&mut self, owner: &Owner, probe: &Value, inputs: &[&Value]) {
        let who = owner.prefix();
        let site = Site::runtime("the scheduler starting the arm");
        for (id, _) in ids(&[probe]) {
            self.consume(&id, &site);
        }
        for (id, kind) in ids(inputs) {
            self.touch(&who, id, kind, &site);
        }
    }

    /// A failed split stopped `owner`'s run (ADR-0048): its holds and collections go to the
    /// queue, the rest into suspense or with their hold's record.
    pub fn stopped(&mut self, owner: &Owner) {
        let who = owner.prefix();
        let site = Site::runtime("a failed split stopping the run");
        for id in self.of(&who) {
            let kind = self.tokens.get(&id).map_or("", |t| t.kind);
            if matches!(kind, "Hold" | "Collection") {
                self.move_to(&id, kind, QUEUE, &site);
            } else {
                self.consume(&id, &site);
            }
        }
    }

    /// The fallback (ADR-0043 decision 5) ended `owner`'s run: its holds and collections go to
    /// the queue.
    pub fn interrupted(&mut self, owner: &Owner) {
        let who = owner.prefix();
        let site = Site::runtime("the fallback escalating the run's holds");
        for id in self.of(&who) {
            let kind = self.tokens.get(&id).map_or("", |t| t.kind);
            if matches!(kind, "Hold" | "Collection") {
                self.move_to(&id, kind, QUEUE, &site);
            }
        }
    }

    /// A resolution closed the escalation of hold or collection `id` (ADR-0058).
    pub fn resolved(&mut self, id: &str) {
        if self.tokens.get(id).is_some_and(|t| t.owner == QUEUE) {
            self.tokens.remove(id);
            self.gone.insert(id.to_owned());
        }
    }

    fn describe(&self, id: &str) -> String {
        match self.tokens.get(id) {
            Some(t) => format!(
                "{id} ({}, created at {}, last touched at {})",
                t.kind, t.created.what, t.touched.what
            ),
            None => format!("{id} (unknown to the independent list)"),
        }
    }

    fn report(
        &mut self,
        point: &str,
        owner: &str,
        mine: &BTreeSet<String>,
        theirs: &BTreeSet<String>,
        what: &str,
    ) {
        // The first mismatches tell the story; a run that keeps diverging is not listed whole.
        if mine == theirs || self.found.len() >= 20 {
            return;
        }
        let only_mine: Vec<String> = mine.difference(theirs).map(|t| self.describe(t)).collect();
        let only_theirs: Vec<String> = theirs.difference(mine).map(|t| self.describe(t)).collect();
        let list = |s: &BTreeSet<String>| s.iter().cloned().collect::<Vec<_>>().join(", ");
        self.found.push(format!(
            "owned-list mismatch {point} of {owner}: only in the independent list: [{}]; only in \
             {what}: [{}]; independent list: [{}]; {what}: [{}]",
            only_mine.join("; "),
            only_theirs.join("; "),
            list(mine),
            list(theirs),
        ));
    }

    /// Counts one comparison at compare point `kind`.
    pub fn count(&mut self, kind: &'static str) {
        *self.checked.entry(kind).or_default() += 1;
    }

    /// `owner`'s list against the interpreter's view (`view`): after a commit or a recovery.
    pub fn compare(&mut self, point: &str, owner: &Owner, view: &[Value]) {
        let who = owner.prefix();
        let mine = self.of(&who);
        let refs: Vec<&Value> = view.iter().collect();
        let theirs: BTreeSet<String> = ids(&refs).into_iter().map(|(id, _)| id).collect();
        self.report(point, &who, &mine, &theirs, "the interpreter's view");
    }

    /// The end of `owner`'s run: it owns nothing.
    pub fn ended(&mut self, point: &str, owner: &Owner) {
        let who = owner.prefix();
        let mine = self.of(&who);
        self.report(point, &who, &mine, &BTreeSet::new(), "an ended run");
    }

    /// The queue against the ledger's open escalations of holds and collections.
    pub fn compare_queue(&mut self, point: &str, open: &BTreeSet<String>) {
        let mine = self.of(QUEUE);
        self.report(point, QUEUE, &mine, open, "the ledger's open escalations");
    }
}

/// The holds and collections whose escalation is open in `l`: no resolution recorded for it.
pub fn open_escalations(l: &crate::ledger::Ledger) -> BTreeSet<String> {
    l.escalations
        .iter()
        .filter(|e| e.kind == "hold" || e.kind == "collection")
        .filter(|e| !l.resolutions.iter().any(|r| r.target == e.id))
        .filter_map(|e| e.hold.clone())
        .collect()
}
