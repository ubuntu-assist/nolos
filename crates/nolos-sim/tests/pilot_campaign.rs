//! The pilot readiness campaign (prompt 43, `docs/pilot-readiness.md`): `examples/pilot` run
//! `NOLOS_PILOT_RUNS` times (1,000 by default) on the simulator, each run one of its four rail
//! flows or two USSD sessions under faults drawn at random from a fixed seed
//! (`NOLOS_PILOT_SEED`): every fault kind of `08` §3, on every facet at once (answer, fate,
//! deposit, forgery, process, program), crashes at any effect, and callbacks of every kind.
//!
//! Each run must end, break no invariant of ADR-0046 but the A1 the rail is made to break (a
//! `late_success_after_abort` past the adapter's provisional 24 h `abort_final_after`, once a
//! request was sent), record no forged callback, and leave every hold Posted, Voided or
//! Escalated. The tallies per flow (outcomes, hold states, escalations, contradictions,
//! invariants checked, callback kinds) are printed and written to
//! `target/pilot-campaign/report.md`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::collections::BTreeMap;

use nolos_sim::faults::{FaultSet, Forgery};
use nolos_sim::ledger::HoldState;
use nolos_sim::testing::{run_flow, run_session, Store, TestRun};
use nolos_sim::world::World;
use nolos_sim::{Program, Sabotage, SimError, Value};

const SEED: u64 = 0x0043_9170_7a11_0001;
/// `abort_final_after` of the pilot's adapter, provisional (ADR-0072): 24 hours.
const ABORT_FINAL_AFTER: i128 = 24 * 3_600_000;
const A1: &str = "rail honesty (A1)";

fn program() -> Program {
    let (module, rails) = common::package("examples/pilot");
    let mut p = Program::new(module);
    p.rails = rails;
    p.accounts
        .insert("merchant_pay::fees".into(), ("fees".into(), "XAF".into()));
    p.sabotage = Sabotage::default();
    p
}

/// xorshift64*: deterministic, so a failing run is reproduced from the seed and its index.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    /// One of `items`, by weight.
    fn pick<T: Clone>(&mut self, items: &[(u64, T)]) -> T {
        let total: u64 = items.iter().map(|(w, _)| w).sum();
        let mut r = self.below(total);
        for (w, t) in items {
            if r < *w {
                return t.clone();
            }
            r -= w;
        }
        unreachable!()
    }
}

type Fault = (&'static str, Vec<Value>);

fn ms(rng: &mut Rng) -> i128 {
    // Seconds to a day and more: inside and past every provisional window of the adapter.
    rng.pick(&[
        (2, 1_000),
        (2, 45_000),
        (2, 400_000),
        (1, 3_600_000),
        (1, 25 * 3_600_000),
    ])
}

/// The faults of one run, at most one per facet (ADR-0047 decision 7). `collection`: the flow
/// collects (a deposit fault applies); `effects`: its effects with no fault, for `crash_after`.
fn draw(rng: &mut Rng, collection: bool, effects: usize) -> Vec<Fault> {
    let mut out: Vec<Fault> = Vec::new();
    let mut add = |f: Option<Fault>| out.extend(f);
    let d = ms(rng);
    let (c1, h1, m1, r1) = (
        common::xaf(1 + rng_n(rng, 99)),
        common::xaf(1 + rng_n(rng, 99)),
        common::xaf(1 + rng_n(rng, 999)),
        Value::Int(1 + rng_n(rng, 2)),
    );
    add(rng.pick(&[
        (4, None),
        (1, Some(("timeout", vec![]))),
        (1, Some(("http_5xx_but_done", vec![]))),
        (1, Some(("duplicate_rejected", vec![]))),
        (1, Some(("commit_amount", vec![c1]))),
    ]));
    add(rng.pick(&[
        (2, None),
        (1, Some(("ok", vec![]))),
        (1, Some(("fail", vec![Value::Str("declined".into())]))),
        (1, Some(("late_success", vec![Value::Int(d)]))),
        (1, Some(("late_failure", vec![Value::Int(d)]))),
        (1, Some(("stuck_pending", vec![]))),
        (1, Some(("not_found", vec![Value::Int(d)]))),
        (1, Some(("late_success_after_abort", vec![Value::Int(d)]))),
        (1, Some(("lost_callback", vec![]))),
    ]));
    let mut deposit = vec![(4, None), (1, Some(("duplicate_callback", vec![])))];
    if collection {
        deposit.push((1, Some(("excess_deposit", vec![h1]))));
        deposit.push((1, Some(("deposit_mismatch", vec![m1]))));
    }
    add(rng.pick(&deposit));
    let kind = Forgery::ALL[usize::try_from(rng.below(4)).unwrap()].name();
    add(rng.pick(&[
        (3, None),
        (1, Some(("forged_callback", vec![Value::Str(kind.into())]))),
    ]));
    let k = i128::from(1 + rng.below(u64::try_from(effects.max(1)).unwrap()));
    add(rng.pick(&[
        (2, None),
        (1, Some(("crash_after", vec![Value::Int(k)]))),
        (1, Some(("host_retry", vec![r1]))),
    ]));
    add(rng.pick(&[(5, None), (1, Some(("reuse_key", vec![])))]));
    out
}

fn rng_n(rng: &mut Rng, n: u64) -> i128 {
    i128::from(rng.below(n))
}

fn set(faults: &[Fault]) -> FaultSet {
    let mut s = FaultSet::default();
    for (name, args) in faults {
        s.add(name, args).unwrap();
    }
    s
}

fn did_not_apply(r: &TestRun) -> bool {
    matches!(&r.result, Err(SimError::Fault(m)) if m.contains("did not apply"))
}

/// What one target is: a flow, or a session with its inputs.
#[derive(Clone)]
enum Target {
    Flow(String),
    Session(&'static str, Vec<&'static str>),
}

impl Target {
    fn name(&self) -> String {
        match self {
            Target::Flow(f) => f.clone(),
            Target::Session(s, _) => format!("{s} (session)"),
        }
    }
    /// Whether a deposit fault applies: never on the pilot, whose collections take our own
    /// lookup as their deposit (`deposit_evidence = lookup`, ADR-0073), and whose payouts have none.
    fn collection(&self) -> bool {
        false
    }
    fn run(&self, p: &Program, faults: &FaultSet, label: Option<&str>) -> TestRun {
        match self {
            Target::Flow(f) => run_flow(p, f, faults, label),
            Target::Session(s, inputs) => {
                run_session(p, s, inputs, faults, None, Store::Durable, label).run
            }
        }
    }
}

/// The tallies of one target.
#[derive(Default)]
struct Tally {
    runs: usize,
    outcomes: BTreeMap<&'static str, usize>,
    holds: BTreeMap<String, usize>,
    escalations: BTreeMap<String, usize>,
    contradictions: usize,
    a1_reported: usize,
    checked: usize,
    callbacks: BTreeMap<&'static str, usize>,
    faults: BTreeMap<&'static str, usize>,
}

/// The run's outcome, from its holds: what the subscriber sees once the runtime is done.
fn outcome(w: &World) -> &'static str {
    let states: Vec<HoldState> = w.ledger.holds.values().map(|h| h.state).collect();
    if states.is_empty() {
        "nothing reserved"
    } else if states.contains(&HoldState::Escalated) {
        "escalated"
    } else if states.contains(&HoldState::Posted) {
        "paid"
    } else if states.iter().all(|s| *s == HoldState::Voided) {
        "not paid (voided)"
    } else {
        "other"
    }
}

/// The run's callbacks by kind (as the soundness suite counts them, ADR-0070).
fn callback_kinds(w: &World, faults: &[Fault]) -> Vec<&'static str> {
    let used = |names: &[&str]| {
        names
            .iter()
            .any(|n| w.rails.used.iter().any(|(_, u)| u == n))
    };
    let heard = w.callbacks.len();
    let mut kinds = Vec::new();
    if used(&["lost_callback"]) {
        kinds.push("lost");
    }
    if used(&["forged_callback"]) {
        kinds.push(
            match faults
                .iter()
                .find(|f| f.0 == "forged_callback")
                .map(|f| &f.1[..])
            {
                Some([Value::Str(k)]) if k == "wrong_signature" => "forged: wrong_signature",
                Some([Value::Str(k)]) if k == "wrong_key" => "forged: wrong_key",
                Some([Value::Str(k)]) if k == "other_binding" => "forged: other_binding",
                _ => "forged: replay",
            },
        );
    }
    if heard > 0 {
        if used(&["duplicate_callback"]) {
            kinds.push("duplicated");
        }
        if used(&["late_success", "late_failure", "late_success_after_abort"]) {
            kinds.push("late");
        } else if used(&["timeout", "http_5xx_but_done"]) {
            kinds.push("early");
        } else {
            kinds.push("on time");
        }
    }
    kinds
}

/// Why the run failed, if it did.
fn failure(r: &TestRun, faults: &[Fault]) -> Option<String> {
    if let Err(e) = &r.result {
        return Some(format!("did not end: {e}"));
    }
    let w = r.world.as_deref()?;
    let (a1, others): (Vec<_>, Vec<_>) = r.violations.iter().partition(|v| v.invariant == A1);
    if !others.is_empty() {
        return Some(format!("{others:?}"));
    }
    let sent = !w.rails.posts.is_empty();
    let due = faults.iter().any(|(n, a)| {
        *n == "late_success_after_abort"
            && matches!(a[..], [Value::Int(d)] if d >= ABORT_FINAL_AFTER)
    }) && sent
        && w.rails
            .used
            .iter()
            .any(|(_, u)| *u == "late_success_after_abort");
    if due == a1.is_empty() {
        return Some(format!("A1 reported {} times, due {due}", a1.len()));
    }
    if let Some(c) = w.callbacks.iter().find(|c| c.event.forged.is_some()) {
        return Some(format!("a forged callback was recorded: {:?}", c.event));
    }
    let open: Vec<_> = w
        .ledger
        .holds
        .iter()
        .filter(|(_, h)| {
            !matches!(
                h.state,
                HoldState::Posted | HoldState::Voided | HoldState::Escalated
            )
        })
        .map(|(id, h)| format!("{id}: {:?}", h.state))
        .collect();
    (!open.is_empty()).then(|| format!("holds not Posted, Voided or Escalated: {open:?}"))
}

fn env_u64(name: &str) -> Option<u64> {
    let v = std::env::var(name).ok()?;
    let v = v.trim();
    match v.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => v.parse().ok(),
    }
}

#[test]
fn the_pilot_holds_every_invariant_over_a_thousand_random_runs() {
    let runs = usize::try_from(env_u64("NOLOS_PILOT_RUNS").unwrap_or(1_000)).unwrap();
    let seed = env_u64("NOLOS_PILOT_SEED").unwrap_or(SEED);
    let p = program();
    let mut targets: Vec<Target> = nolos_sim::diff::rail_flows(&p.module)
        .into_iter()
        .map(Target::Flow)
        .collect();
    targets.push(Target::Session(
        "merchant_pay::PayMerchant",
        vec!["M1", "5000", "1"],
    ));
    targets.push(Target::Session(
        "p2p::SendMoney",
        vec!["+237670000099", "5000", "1234"],
    ));
    let effects: Vec<usize> = targets
        .iter()
        .map(|t| t.run(&p, &FaultSet::default(), None).effects)
        .collect();
    let mut rng = Rng(seed | 1);
    let mut tallies: BTreeMap<String, Tally> = BTreeMap::new();
    let mut failed = Vec::new();
    let mut redrawn = 0usize;
    for i in 0..runs {
        let t = usize::try_from(rng.below(u64::try_from(targets.len()).unwrap())).unwrap();
        let target = &targets[t];
        // A draw the run cannot meet (a crash before the request, so no rail fault applies) is
        // drawn again: the simulator refuses to ignore a fault, and such a run tests nothing.
        let (faults, r) = loop {
            let faults = draw(&mut rng, target.collection(), effects[t]);
            let r = target.run(&p, &set(&faults), Some("campaign"));
            if !did_not_apply(&r) {
                break (faults, r);
            }
            redrawn += 1;
        };
        let tally = tallies.entry(target.name()).or_default();
        tally.runs += 1;
        for (f, _) in &faults {
            *tally.faults.entry(f).or_default() += 1;
        }
        if let Some(why) = failure(&r, &faults) {
            failed.push(format!(
                "run {i} ({}) with {faults:?}: {why}",
                target.name()
            ));
        }
        let Some(w) = r.world.as_deref() else {
            continue;
        };
        *tally.outcomes.entry(outcome(w)).or_default() += 1;
        for h in w.ledger.holds.values() {
            *tally.holds.entry(format!("{:?}", h.state)).or_default() += 1;
        }
        for e in &w.ledger.escalations {
            // An exception by its cause (`rail_contradiction`, a deposit mismatch…).
            let cause = nolos_sim::json::parse(&e.context)
                .ok()
                .and_then(|c| c.get("cause").cloned())
                .and_then(|c| c.as_str().map(str::to_owned));
            let kind = match cause {
                Some(c) if e.kind == "exception" => format!("exception ({c})"),
                _ => e.kind.to_owned(),
            };
            *tally.escalations.entry(kind).or_default() += 1;
        }
        tally.contradictions += w
            .journal
            .iter()
            .filter(|e| e.kind == "rail_contradiction")
            .count();
        tally.a1_reported += r.violations.iter().filter(|v| v.invariant == A1).count();
        tally.checked += w.witness.checked.values().sum::<usize>();
        for k in callback_kinds(w, &faults) {
            *tally.callbacks.entry(k).or_default() += 1;
        }
    }
    let report = render(runs, seed, redrawn, &tallies, failed.len());
    {
        use std::io::Write;
        let _ = writeln!(std::io::stdout().lock(), "{report}");
    }
    let dir = common::root().join("target/pilot-campaign");
    if std::fs::create_dir_all(&dir).is_ok() {
        let _ = std::fs::write(dir.join("report.md"), &report);
    }
    assert!(
        failed.is_empty(),
        "{} runs failed:\n{}",
        failed.len(),
        failed.join("\n")
    );
    // Every fault kind and every kind of callback ran, on a large enough campaign.
    if runs >= 1_000 {
        let all: BTreeMap<&str, usize> = tallies.values().flat_map(|t| t.faults.clone()).fold(
            BTreeMap::new(),
            |mut m, (k, v)| {
                *m.entry(k).or_default() += v;
                m
            },
        );
        // The deposit faults apply to no pilot flow (ADR-0073); the pilot tests check they fail
        // loudly.
        for name in nolos_sim::faults::ALL {
            let deposit = ["excess_deposit", "deposit_mismatch"].contains(name);
            assert!(deposit || all.contains_key(name), "`{name}` never ran");
        }
        let kinds: Vec<&str> = tallies
            .values()
            .flat_map(|t| t.callbacks.keys().copied())
            .collect();
        for k in [
            "lost",
            "duplicated",
            "late",
            "early",
            "on time",
            "forged: wrong_signature",
            "forged: wrong_key",
            "forged: other_binding",
            "forged: replay",
        ] {
            assert!(kinds.contains(&k), "no run had a callback `{k}`");
        }
    }
}

fn render(
    runs: usize,
    seed: u64,
    redrawn: usize,
    tallies: &BTreeMap<String, Tally>,
    failed: usize,
) -> String {
    let join = |m: Vec<(String, usize)>| -> String {
        if m.is_empty() {
            "none".into()
        } else {
            m.into_iter()
                .map(|(k, v)| format!("{k} {v}"))
                .collect::<Vec<_>>()
                .join(", ")
        }
    };
    let mut out = format!(
        "pilot campaign: {runs} runs, seed {seed:#x}, {redrawn} draws redrawn (a fault the run \
         could not meet), {failed} failed\n\n\
         | flow | runs | outcomes | holds at the end | escalations | contradictions journaled | A1 reported | invariant checks | callbacks |\n\
         |---|---|---|---|---|---|---|---|---|\n"
    );
    for (name, t) in tallies {
        out.push_str(&format!(
            "| {name} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
            t.runs,
            join(
                t.outcomes
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), *v))
                    .collect()
            ),
            join(t.holds.iter().map(|(k, v)| (k.clone(), *v)).collect()),
            join(t.escalations.iter().map(|(k, v)| (k.clone(), *v)).collect()),
            t.contradictions,
            t.a1_reported,
            t.checked,
            join(
                t.callbacks
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), *v))
                    .collect()
            ),
        ));
    }
    out
}
