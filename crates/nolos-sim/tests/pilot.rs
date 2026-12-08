//! The pilot package on the simulator (`docs/pilot-plan.md` §2, ADR-0067): `examples/pilot`, on
//! the MTN MoMo Open API adapter file (phase 1, ADR-0072). Each flow with a rail call, and both
//! USSD sessions (`PayMerchant`, `SendMoney`), runs with no fault, with each fault of `08` §3 on
//! every binding, and with a crash at every effect, and holds every invariant of ADR-0046. The
//! adapter's provisional `aborts_final = false` lets MTN undo a failure for 24 hours (A1′): a
//! `late_success_after_abort` within that breaks nothing, and one after it must be reported as
//! the rail breaking A1, and nothing else.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use nolos_sim::faults::FaultSet;
use nolos_sim::testing::{run_flow, run_session, Store, TestRun};
use nolos_sim::{Program, Sabotage, SimError, Value};

fn program() -> Program {
    let (module, rails) = common::package("examples/pilot");
    let mut p = Program::new(module);
    p.rails = rails;
    p.accounts
        .insert("merchant_pay::fees".into(), ("fees".into(), "XAF".into()));
    p.sabotage = Sabotage::default();
    p
}

fn ms(n: i128) -> Value {
    Value::Int(n * 1_000)
}

/// Every fault of `08` §3 but `crash_after`, which the sweeps run.
fn faults() -> Vec<(&'static str, Vec<Value>)> {
    let faults = vec![
        ("ok", vec![]),
        ("fail", vec![Value::Str("declined".into())]),
        ("timeout", vec![]),
        ("late_success", vec![ms(30)]),
        ("late_success", vec![ms(400)]),
        ("late_failure", vec![ms(30)]),
        ("duplicate_callback", vec![]),
        ("lost_callback", vec![]),
        ("stuck_pending", vec![]),
        ("http_5xx_but_done", vec![]),
        ("excess_deposit", vec![common::xaf(50)]),
        ("reuse_key", vec![]),
        ("host_retry", vec![Value::Int(2)]),
        ("not_found", vec![ms(45)]),
        ("duplicate_rejected", vec![]),
        ("deposit_mismatch", vec![common::xaf(10)]),
        ("late_success_after_abort", vec![ms(60)]),
        // Past the adapter's provisional `abort_final_after = 24h`.
        ("late_success_after_abort", vec![ms(25 * 3_600)]),
        ("commit_amount", vec![common::xaf(1)]),
        ("forged_callback", vec![Value::Str("other_binding".into())]),
    ];
    for name in nolos_sim::faults::ALL {
        assert!(
            *name == "crash_after" || faults.iter().any(|(f, _)| f == name),
            "`{name}` is not run"
        );
    }
    faults
}

fn set(fault: &str, args: &[Value]) -> FaultSet {
    let mut set = FaultSet::default();
    set.add(fault, args).unwrap();
    set
}

/// `abort_final_after` of the pilot's adapter, provisional (ADR-0072): 24 hours.
const ABORT_FINAL_AFTER: i128 = 24 * 3_600_000;

/// A run's failure, if any: an error, a violation other than A1, or an A1 report that is missing
/// (`late_success_after_abort` past `abort_final_after`, once a request was sent) or invented (any
/// other fault, or one within the window, A1′).
fn failure(r: &TestRun, fault: &str, args: &[Value]) -> Option<String> {
    let a1 = r
        .violations
        .iter()
        .filter(|v| v.invariant == "rail honesty (A1)")
        .count();
    let others: Vec<_> = r
        .violations
        .iter()
        .filter(|v| v.invariant != "rail honesty (A1)")
        .collect();
    let sent = r
        .world
        .as_deref()
        .is_some_and(|w| !w.rails.posts.is_empty());
    let late = matches!(args, [Value::Int(d)] if *d >= ABORT_FINAL_AFTER);
    let a1_ok = if fault == "late_success_after_abort" && late && sent {
        a1 > 0
    } else {
        a1 == 0
    };
    (r.result.is_err() || !others.is_empty() || !a1_ok)
        .then(|| format!("{:?} {:?}", r.result, r.violations))
}

fn did_not_apply(r: &TestRun) -> bool {
    matches!(&r.result, Err(SimError::Fault(m)) if m.contains("did not apply"))
}

#[test]
fn every_pilot_flow_passes_every_fault_and_every_crash_point() {
    let p = program();
    let flows = nolos_sim::diff::rail_flows(&p.module);
    // The flows and the sessions' `execute` step bodies.
    assert_eq!(
        flows,
        [
            "merchant_pay::PayMerchant$execute",
            "merchant_pay::pay",
            "p2p::SendMoney$execute",
            "p2p::p2p"
        ]
    );
    // A deposit fault must fail loudly, not pass silently: on a payout there is no collection,
    // and MTN's Collection reports no deposit by itself, our own lookup is its deposit
    // (`deposit_evidence = lookup`, ADR-0073), so no deposit fault applies to any pilot flow. The
    // pilot adapter calls back (ADR-0068), so `duplicate_callback` applies to payouts too: the rail's
    // callback comes twice and is recorded once. Its `callback_auth` is `url_token` (ADR-0071), so
    // a forged callback is refused and journaled, and changes nothing.
    let deposit = ["excess_deposit", "deposit_mismatch"];
    let mut failed = Vec::new();
    let mut rows = Vec::new();
    for flow in &flows {
        for (fault, args) in faults() {
            let r = run_flow(&p, flow, &set(fault, &args), Some(fault));
            if deposit.contains(&fault) {
                if !did_not_apply(&r) {
                    failed.push(format!("{flow} with {fault}: should fail loudly"));
                }
            } else if let Some(why) = failure(&r, fault, &args) {
                failed.push(format!("{flow} with {fault}{args:?}: {why}"));
            }
        }
        // The crash sweep: every effect of the run with no fault, then one past the end.
        let n = run_flow(&p, flow, &FaultSet::default(), None).effects;
        let before = failed.len();
        for k in 1..=n {
            let k = i128::try_from(k).unwrap();
            let r = run_flow(
                &p,
                flow,
                &set("crash_after", &[Value::Int(k)]),
                Some("crash"),
            );
            if r.result.is_err() || !r.violations.is_empty() {
                failed.push(format!(
                    "{flow} with crash_after({k}): {:?} {:?}",
                    r.result, r.violations
                ));
            }
        }
        let past = i128::try_from(n + 1).unwrap();
        let r = run_flow(&p, flow, &set("crash_after", &[Value::Int(past)]), None);
        if !did_not_apply(&r) {
            failed.push(format!(
                "{flow} with crash_after({past}): should fail loudly"
            ));
        }
        rows.push(common::SweepRow {
            flow: flow.clone(),
            effects: n,
            run: n + 1,
            passed: failed.len() == before,
        });
    }
    common::record_sweep("pilot", &rows);
    assert!(
        failed.is_empty(),
        "{} failed:\n{}",
        failed.len(),
        failed.join("\n")
    );
}

/// `session` played with `inputs` under `fault`, on the durable store.
fn play(p: &Program, session: &str, inputs: &[&str], fault: Option<(&str, &[Value])>) -> TestRun {
    let extra = fault.map_or_else(FaultSet::default, |(f, a)| set(f, a));
    let label = fault.map(|(f, _)| f);
    let r = run_session(p, session, inputs, &extra, None, Store::Durable, label);
    assert!(
        r.end.is_some() || r.run.result.is_err(),
        "{session} did not end"
    );
    r.run
}

/// The merchant session confirms with `1`: MTN asks for the MoMo PIN on the handset (ADR-0072).
const SESSIONS: [(&str, &[&str]); 2] = [
    ("merchant_pay::PayMerchant", &["M1", "5000", "1"]),
    ("p2p::SendMoney", &["+237670000099", "5000", "1234"]),
];

#[test]
fn both_pilot_sessions_pay_once_and_hold_every_invariant_under_every_fault() {
    let p = program();
    let mut failed = Vec::new();
    for (session, inputs) in SESSIONS {
        // With no fault, the session sends exactly one rail request.
        let r = play(&p, session, inputs, None);
        let posts = r.world.as_deref().map_or(0, |w| w.rails.posts.len());
        if r.result.is_err() || !r.violations.is_empty() || posts != 1 {
            failed.push(format!(
                "{session}: {:?} {:?}, {posts} requests",
                r.result, r.violations
            ));
        }
        let mut all = faults();
        for n in 1..=6 {
            all.push(("crash_after", vec![Value::Int(n)]));
        }
        for (fault, args) in all {
            let r = play(&p, session, inputs, Some((fault, &args)));
            // As above: no deposit fault applies to the pilot (ADR-0073).
            let deposit_on_payout = ["excess_deposit", "deposit_mismatch"].contains(&fault);
            if deposit_on_payout {
                if !did_not_apply(&r) {
                    failed.push(format!("{session} with {fault}: should fail loudly"));
                }
            } else if let Some(why) = failure(&r, fault, &args) {
                failed.push(format!("{session} with {fault}{args:?}: {why}"));
            }
        }
    }
    assert!(
        failed.is_empty(),
        "{} failed:\n{}",
        failed.len(),
        failed.join("\n")
    );
}

/// A merchant payment not confirmed, or a P2P transfer with a wrong PIN, moves nothing, and the P2P
/// session's sender pays from their own wallet in our ledger (ADR-0067): a transfer larger than
/// it is refused with nothing sent.
#[test]
fn a_cancelled_payment_a_wrong_pin_or_too_little_in_the_wallet_moves_nothing() {
    let p = program();
    for (session, inputs) in SESSIONS {
        // Anything but `1` cancels the merchant payment; the simulated directory refuses the PIN
        // `0000` (ADR-0052).
        let no = if session == "p2p::SendMoney" {
            "0000"
        } else {
            "2"
        };
        let wrong = [inputs[0], inputs[1], no];
        let r = play(&p, session, &wrong, None);
        assert!(r.passed(), "{session}: {:?} {:?}", r.result, r.violations);
        let w = r.world.as_deref().unwrap();
        assert!(
            w.rails.posts.is_empty(),
            "{session}: a cancelled or wrongly authorized payment sent a request"
        );
    }
    let r = play(
        &p,
        "p2p::SendMoney",
        &["+237670000099", "999999999", "1234"],
        None,
    );
    assert!(r.passed(), "{:?} {:?}", r.result, r.violations);
    let w = r.world.as_deref().unwrap();
    assert!(
        w.rails.posts.is_empty(),
        "an unfunded transfer sent a request"
    );
    assert!(
        w.ledger.order.is_empty(),
        "an unfunded transfer made a hold"
    );
}

/// ADR-0073: a merchant payment posts on our own lookup alone, whether MTN's answer comes on the
/// first lookup or a later one, and its deposit is recorded once, for the whole amount, under the
/// rail's reference; nothing escalates. A SUCCESSFUL after a final FAILED (A1) is reported as the
/// rail breaking A1, and the voided collection is not posted.
#[test]
fn a_merchant_payment_posts_on_our_own_lookup_and_a_later_contradiction_is_reported() {
    use nolos_sim::ledger::HoldState;
    use nolos_sim::value::HoldKind;
    let p = program();
    let (session, inputs) = SESSIONS[0];
    for fault in [None, Some(("late_success", &[ms(30)][..]))] {
        let r = play(&p, session, inputs, fault);
        assert!(r.passed(), "{fault:?}: {:?} {:?}", r.result, r.violations);
        let w = r.world.as_deref().unwrap();
        let colls: Vec<_> = w
            .ledger
            .holds
            .values()
            .filter(|h| h.kind == HoldKind::Collection)
            .collect();
        assert_eq!(colls.len(), 1, "{fault:?}");
        let c = colls[0];
        assert_eq!(c.state, HoldState::Posted, "{fault:?}");
        assert_eq!(c.deposited, c.amount.minor, "{fault:?}");
        assert!(
            w.ledger.escalations.is_empty(),
            "{fault:?}: {:?}",
            w.ledger.escalations
        );
        assert_eq!(w.rails.posts.len(), 1, "{fault:?}");
    }
    let late = [ms(25 * 3_600)];
    let r = play(
        &p,
        session,
        inputs,
        Some(("late_success_after_abort", &late)),
    );
    assert!(r.result.is_ok(), "{:?}", r.result);
    assert!(
        r.violations
            .iter()
            .all(|v| v.invariant == "rail honesty (A1)"),
        "{:?}",
        r.violations
    );
    let w = r.world.as_deref().unwrap();
    assert!(w
        .ledger
        .holds
        .values()
        .filter(|h| h.kind == HoldKind::Collection)
        .all(|h| h.state != HoldState::Posted && h.deposited == 0));
}

/// ADR-0074: the merchant session does not wait for the customer's approval on the handset. Its
/// `execute` step ends once the request is sent, whatever MTN answers later, and the customer
/// learns the result by SMS from the reconciliation: paid, not paid, or being checked. The hold
/// lasts 20 minutes, past MTN's approval window, and is reconciled until it expires.
#[test]
fn the_merchant_session_ends_before_approval_and_the_result_comes_by_sms() {
    use nolos_sim::testing::SessionEnd;
    let p = program();
    let (session, inputs) = SESSIONS[0];
    let cases: [(&str, Vec<Value>, &str); 5] = [
        ("ok", vec![], "Paid "),
        ("late_success", vec![ms(14 * 60)], "Paid "),
        // Under the provisional `aborts_final = false` (R2), a failure is final only after 24
        // hours, past the hold: the payment is escalated, and the customer told it is checked.
        (
            "late_failure",
            vec![ms(14 * 60)],
            "is being checked by our team",
        ),
        (
            "fail",
            vec![Value::Str("declined".into())],
            "is being checked by our team",
        ),
        ("stuck_pending", vec![], "is being checked by our team"),
    ];
    for (fault, args, sms) in cases {
        let r = run_session(
            &p,
            session,
            inputs,
            &set(fault, &args),
            None,
            Store::Durable,
            Some(fault),
        );
        assert!(
            matches!(r.end, Some(SessionEnd::Done)),
            "{fault}: the session waited: {:?}",
            r.end
        );
        assert!(
            r.run.passed(),
            "{fault}: {:?} {:?}",
            r.run.result,
            r.run.violations
        );
        let w = r.run.world.as_deref().unwrap();
        let texts: Vec<&str> = w.sent.iter().map(String::as_str).collect();
        assert!(
            texts.iter().any(|t| t.contains(sms)),
            "{fault}: no SMS with {sms:?} in {texts:?}"
        );
        // A defer runs until the hold's expiry, 20 minutes after it was made.
        let hold = w.ledger.holds.values().next().unwrap();
        for d in &w.defers {
            assert_eq!(d.until, hold.expiry, "{fault}");
        }
        assert!(hold.expiry >= 20 * 60 * 1_000, "{fault}: {}", hold.expiry);
        assert!(hold.expiry < 21 * 60 * 1_000, "{fault}: {}", hold.expiry);
    }
}
