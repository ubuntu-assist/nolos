//! Callbacks in the simulator (P1.3, ADR-0068 decision 6), on `tests/packages/callbacks`: a rail
//! that calls back reports each decision once, and the runtime records it and makes its key's
//! reconciliation due at once. A lost callback leaves the poll to settle it; a duplicate one is
//! recorded once. A callback is a hint: the lookup still decides. A forged callback
//! (`forged_callback`, ADR-0069) is refused and journaled, and changes nothing else.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::collections::BTreeMap;

use nolos_sim::faults::FaultSet;
use nolos_sim::ledger::HoldState;
use nolos_sim::testing::{run_case, TestRun};
use nolos_sim::world::World;
use nolos_sim::{Amount, Program, SimError, Value};

/// The simulator's clock at the start of a run.
const START: i128 = 1_000;
/// The flows' `every`.
const EVERY: i128 = 30_000;

fn program() -> Program {
    let (module, rails) = common::package("tests/packages/callbacks");
    let mut p = Program::new(module);
    p.rails = rails;
    p
}

/// `pay::<flow>_<binding>` (`send` or `collect`; `hm`, `jw`, `mt` or `ut`) under `fault`.
fn run(flow: &str, binding: &str, fault: &str, arg: Option<i128>) -> TestRun {
    run_with(flow, binding, fault, arg, &FaultSet::default())
}

/// [`run`], with the process's faults.
fn run_with(
    flow: &str,
    binding: &str,
    fault: &str,
    arg: Option<i128>,
    process: &FaultSet,
) -> TestRun {
    let mut set = FaultSet::default();
    let args: Vec<Value> = arg.map(Value::Int).into_iter().collect();
    set.add(fault, &args).unwrap();
    run_set(flow, binding, set, process)
}

/// [`run`], with the binding's whole fault set.
fn run_set(flow: &str, binding: &str, set: FaultSet, process: &FaultSet) -> TestRun {
    let p = program();
    let name = binding_name(binding);
    let faults = BTreeMap::from([(format!("pay::{name}"), set)]);
    let send = flow == "send";
    let prepare = move |w: &mut World| -> Result<Vec<Value>, SimError> {
        let xaf = Value::Amount(Amount::of(3_000, "XAF", 0)?);
        let shop = w.ledger.open_wallet("shop", &[])?;
        if send {
            let wallet = w
                .ledger
                .open_wallet("w", &[Amount::of(10_000, "XAF", 0)?])?;
            Ok(vec![
                wallet,
                Value::Str("+237670000050".into()),
                xaf,
                Value::Str("k-cb".into()),
            ])
        } else {
            Ok(vec![
                Value::Str("+237670000051".into()),
                shop,
                xaf,
                Value::Str("k-cb".into()),
            ])
        }
    };
    run_case(
        &p,
        &format!("pay::{flow}_{binding}"),
        &prepare,
        &faults,
        process,
    )
}

/// The binding a short name stands for: `hm`, `jw`, `mt` or `ut`.
fn binding_name(b: &str) -> &'static str {
    match b {
        "hm" => "Hm",
        "jw" => "Jw",
        "mt" => "Mt",
        _ => "Ut",
    }
}

fn world(r: &TestRun) -> &World {
    assert!(r.result.is_ok(), "{:?}", r.result);
    assert!(r.violations.is_empty(), "{:?}", r.violations);
    r.world.as_deref().expect("a world")
}

fn only_hold(w: &World) -> HoldState {
    let states: Vec<HoldState> = w.ledger.holds.values().map(|h| h.state).collect();
    assert_eq!(states.len(), 1, "{states:?}");
    states[0]
}

#[test]
fn a_decision_is_called_back_once_on_every_scheme() {
    for b in ["hm", "jw", "mt", "ut"] {
        for flow in ["send", "collect"] {
            let w = world(&run(flow, b, "ok", None)).clone();
            assert_eq!(w.callbacks.len(), 1, "{flow}_{b}");
            assert!(w.callbacks.iter().all(|c| c.acted), "{flow}_{b}");
            assert_eq!(w.callbacks[0].event.fate, "Committed", "{flow}_{b}");
            let failed = world(&run(flow, b, "fail", None)).clone();
            assert_eq!(failed.callbacks.len(), 1, "{flow}_{b}");
            assert_eq!(failed.callbacks[0].event.fate, "Aborted", "{flow}_{b}");
        }
    }
}

#[test]
fn a_callback_makes_the_reconciliation_due_before_its_next_poll() {
    for flow in ["send", "collect"] {
        // The rail decides 10 s after the request; the row would poll at 30 s.
        let r = run(flow, "hm", "late_success", Some(10_000));
        let w = world(&r);
        assert_eq!(w.callbacks.len(), 1, "{flow}");
        assert_eq!(only_hold(w), HoldState::Posted, "{flow}");
        // Settled when the callback came, not at the poll; and by a lookup.
        assert!(w.now < START + EVERY, "{flow}: settled at {}", w.now);
        assert_eq!(w.rails.lookups.len(), 1, "{flow}");
    }
}

#[test]
fn a_lost_callback_leaves_the_poll_to_settle_it() {
    for flow in ["send", "collect"] {
        let w = world(&run(flow, "jw", "lost_callback", None)).clone();
        assert!(w.callbacks.is_empty(), "{flow}");
        assert_eq!(only_hold(&w), HoldState::Posted, "{flow}");
        assert!(w.now >= START + EVERY, "{flow}: settled at {}", w.now);
    }
}

#[test]
fn a_duplicate_callback_is_recorded_once_on_payouts_too() {
    for flow in ["send", "collect"] {
        let r = run(flow, "mt", "duplicate_callback", None);
        let w = world(&r);
        assert_eq!(w.callbacks.len(), 1, "{flow}");
        assert!(
            w.rails
                .used
                .contains(&("pay::Mt".to_owned(), "duplicate_callback")),
            "{flow}"
        );
        assert_eq!(w.rails.posts.len(), 1, "{flow}");
    }
}

#[test]
fn a_crash_at_any_point_of_receiving_a_callback_settles_once() {
    for flow in ["send", "collect"] {
        let mut k = 1;
        loop {
            let mut crash = FaultSet::default();
            crash.add("crash_after", &[Value::Int(k)]).unwrap();
            let r = run_with(flow, "hm", "late_success", Some(10_000), &crash);
            let w = world(&r);
            // Past the run's last effect: no process crashed.
            if w.restarts == 0 {
                break;
            }
            // A crash before the request left the write-ahead unsent: it is never resent, and
            // the hold is escalated (ADR-0046). Once sent, the rail calls back once, and it is
            // recorded and acted on once.
            let sent = w.rails.posts.len();
            assert!(sent <= 1, "{flow} crash_after({k})");
            let want = if sent == 1 {
                HoldState::Posted
            } else {
                HoldState::Escalated
            };
            assert_eq!(only_hold(w), want, "{flow} crash_after({k})");
            assert_eq!(w.callbacks.len(), sent, "{flow} crash_after({k})");
            assert!(
                w.callbacks.iter().all(|c| c.acted),
                "{flow} crash_after({k})"
            );
            k += 1;
            assert!(k < 200, "{flow}: the sweep did not end");
        }
        // Every point of a run that receives a callback, `commit:callback` among them.
        assert!(k > 3, "{flow}: {k}");
    }
}

/// `set` plus `forged_callback(kind)`.
fn forged(set: &FaultSet, kind: &str) -> FaultSet {
    let mut s = set.clone();
    s.add("forged_callback", &[Value::Str(kind.into())])
        .unwrap();
    s
}

#[test]
fn every_forgery_is_refused_journaled_and_changes_nothing_else_on_every_scheme() {
    use nolos_sim::faults::Forgery;
    let mut checked = 0;
    for (b, scheme) in [
        ("hm", "hmac_sha256"),
        ("jw", "jws"),
        ("mt", "mtls"),
        ("ut", "url_token"),
    ] {
        for flow in ["send", "collect"] {
            // At once, and late: a forged `Committed` before the rail decides must wake nothing.
            for fate in [None, Some(45_000)] {
                let mut base = FaultSet::default();
                if let Some(d) = fate {
                    base.add("late_success", &[Value::Int(d)]).unwrap();
                }
                let plain = run_set(flow, b, base.clone(), &FaultSet::default());
                let want = world(&plain).clone();
                for kind in Forgery::ALL {
                    let at = format!("{flow}_{b} {fate:?} {}", kind.name());
                    let r = run_set(flow, b, forged(&base, kind.name()), &FaultSet::default());
                    let w = world(&r);
                    // Never recorded: only the rail's own callback is.
                    assert_eq!(w.callbacks.len(), 1, "{at}");
                    assert!(w.callbacks.iter().all(|c| c.event.forged.is_none()), "{at}");
                    // No money moved and no lookup woken: the same as without the forgery.
                    assert_eq!(w.rails.posts, want.rails.posts, "{at}");
                    assert_eq!(w.rails.lookups, want.rails.lookups, "{at}");
                    let balances = |w: &World| {
                        w.ledger
                            .balances()
                            .map(|(k, v)| (k.clone(), *v))
                            .collect::<Vec<_>>()
                    };
                    assert_eq!(balances(w), balances(&want), "{at}");
                    let states =
                        |w: &World| w.ledger.holds.values().map(|h| h.state).collect::<Vec<_>>();
                    assert_eq!(states(w), states(&want), "{at}");
                    // Journaled: the refusal, or for an mTLS or URL-token replay the repeat
                    // (ADR-0069, ADR-0071).
                    let extra: Vec<_> = w
                        .journal
                        .iter()
                        .filter(|e| !want.journal.contains(e))
                        .map(|e| (e.kind.as_str(), e.payload.as_str()))
                        .collect();
                    let binding = format!("pay::{}", binding_name(b));
                    let expected = match nolos_sim::callbacks::refusal(scheme, kind) {
                        Some(reason) => (
                            "callback_rejected",
                            format!("{{\"binding\":\"{binding}\",\"reason\":\"{reason}\"}}"),
                        ),
                        None => (
                            "callback_repeated",
                            format!("{{\"binding\":\"{binding}\",\"key\":\"k-cb\"}}"),
                        ),
                    };
                    assert_eq!(extra, vec![(expected.0, expected.1.as_str())], "{at}");
                    checked += 1;
                }
            }
        }
    }
    assert_eq!(checked, 4 * 2 * 2 * 4);
}

#[test]
fn a_forgery_with_nothing_to_forge_fails_loudly() {
    // No callback at all (`lost_callback`): nothing to replay. The flow runner checks each fault
    // applied, so it fails instead of passing silently.
    let p = program();
    let mut set = forged(&FaultSet::default(), "replay");
    set.add("lost_callback", &[]).unwrap();
    let r = nolos_sim::testing::run_flow(&p, "pay::send_hm", &set, Some("forged"));
    assert!(
        matches!(&r.result, Err(SimError::Fault(m)) if m.contains("did not apply") && m.contains("forged_callback")),
        "{:?}",
        r.result
    );
}
