//! Sessions on the simulator (ADR-0052 S7, `docs/10-testing.md` §1): `merchant_pay`'s
//! `PayMerchant` played with scripted answers, with no fault and with each fault of `08` §3 on its
//! binding, holds every invariant of ADR-0046; a wrong PIN or an unknown merchant moves nothing;
//! and a session that ends after the rail request was sent still settles the hold, its last screen
//! sent by SMS.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use nolos_sim::faults::FaultSet;
use nolos_sim::testing::{run_session, SessionEnd, SessionRun, Store};
use nolos_sim::{Sabotage, Value};

mod common;
use common::*;

const SESSION: &str = "merchant_pay::PayMerchant";
const ANSWERS: &[&str] = &["M1", "5000", "1234"];

fn ms(n: i128) -> Value {
    Value::Int(n * 1_000)
}

fn play(
    inputs: &[&str],
    fault: Option<(&str, Vec<Value>)>,
    drop_after_ms: Option<i128>,
) -> SessionRun {
    let p = program(examples(), Sabotage::default());
    let mut set = FaultSet::default();
    let label = fault.as_ref().map(|(f, _)| f.to_string());
    if let Some((f, args)) = &fault {
        set.add(f, args).unwrap();
    }
    run_session(
        &p,
        SESSION,
        inputs,
        &set,
        drop_after_ms,
        Store::Durable,
        label.as_deref(),
    )
}

fn sent(r: &SessionRun) -> Vec<String> {
    r.run
        .world
        .as_deref()
        .map(|w| w.sent.clone())
        .unwrap_or_default()
}

fn posts(r: &SessionRun) -> usize {
    r.run.world.as_deref().map_or(0, |w| w.rails.posts.len())
}

#[test]
fn the_session_shows_its_screens_and_pays() {
    let r = play(ANSWERS, None, None);
    assert!(r.run.passed(), "{:?} {:?}", r.run.result, r.run.violations);
    assert_eq!(r.end, Some(SessionEnd::Done));
    assert_eq!(
        r.screens,
        [
            "Merchant code:",
            "Amount to pay merchant M1:",
            "Pay 5,000 XAF + 1% fee to M1? PIN:",
            "Request received. You will get an SMS.",
        ]
    );
    assert_eq!(posts(&r), 1, "one debit");
    assert!(
        sent(&r)
            .iter()
            .any(|s| s.ends_with("|Paid 5,000 XAF to Test Merchant")),
        "{:?}",
        sent(&r)
    );
}

#[test]
fn a_bad_answer_is_asked_again() {
    let r = play(&["M1", "five", "5000", "1234"], None, None);
    assert!(r.run.passed(), "{:?} {:?}", r.run.result, r.run.violations);
    let asked = r
        .screens
        .iter()
        .filter(|s| *s == "Amount to pay merchant M1:")
        .count();
    assert_eq!(asked, 2, "{:?}", r.screens);
}

#[test]
fn no_answer_ends_the_session_with_nothing_done() {
    let r = play(&["M1"], None, None);
    assert!(r.run.passed(), "{:?} {:?}", r.run.result, r.run.violations);
    assert_eq!(r.end, Some(SessionEnd::NoAnswer("ask_amount".into())));
    assert_eq!(posts(&r), 0);
}

#[test]
fn a_wrong_pin_or_an_unknown_merchant_moves_nothing() {
    for (inputs, text) in [
        (["M1", "5000", "0000"], "|Wrong PIN, nothing was paid"),
        (["0", "5000", "1234"], "|Unknown merchant 0"),
    ] {
        let r = play(&inputs, None, None);
        assert!(r.run.passed(), "{:?} {:?}", r.run.result, r.run.violations);
        assert_eq!(posts(&r), 0, "{inputs:?}");
        assert!(sent(&r).iter().any(|s| s.ends_with(text)), "{:?}", sent(&r));
    }
}

/// The step body outlives the USSD session once the debit was sent (the gateway drops the session
/// after 100 ms of the body), and the MNO commits late. The body runs on, its defer settles the
/// collection, and the last screen goes by SMS, once.
#[test]
fn a_session_that_ends_after_the_request_still_settles_the_hold() {
    for fault in [
        None,
        Some(("late_success", vec![ms(30)])),
        Some(("timeout", vec![])),
    ] {
        let r = play(ANSWERS, fault.clone(), Some(100));
        assert!(
            r.run.passed(),
            "{fault:?}: {:?} {:?}",
            r.run.result,
            r.run.violations
        );
        assert_eq!(
            r.end,
            Some(SessionEnd::TimedOut("execute".into())),
            "{fault:?}"
        );
        assert_eq!(posts(&r), 1, "{fault:?}: the request was sent");
        let all = sent(&r);
        let screens = all
            .iter()
            .filter(|s| s.ends_with("|Request received. You will get an SMS."))
            .count();
        assert_eq!(screens, 1, "{fault:?}: {all:?}");
        assert!(
            !r.screens
                .contains(&"Request received. You will get an SMS.".to_owned()),
            "{fault:?}: the last screen was not shown"
        );
        let w = r.run.world.as_deref().expect("a world");
        let open = w
            .ledger
            .holds
            .values()
            .filter(|h| {
                matches!(
                    h.state,
                    nolos_sim::ledger::HoldState::Reserved | nolos_sim::ledger::HoldState::Pending
                )
            })
            .count();
        assert_eq!(open, 0, "{fault:?}: the hold settled");
    }
}

#[test]
fn the_session_holds_every_invariant_under_every_fault() {
    let xaf = |n: i128| Value::Amount(nolos_sim::Amount::of(n, "XAF", 0).unwrap());
    let mut faults: Vec<(&str, Vec<Value>)> = vec![
        ("ok", vec![]),
        ("fail", vec![Value::Str("declined".into())]),
        ("timeout", vec![]),
        ("late_success", vec![ms(30)]),
        ("late_failure", vec![ms(30)]),
        ("duplicate_callback", vec![]),
        ("lost_callback", vec![]),
        ("stuck_pending", vec![]),
        ("http_5xx_but_done", vec![]),
        ("excess_deposit", vec![xaf(50)]),
        ("reuse_key", vec![]),
        ("host_retry", vec![Value::Int(2)]),
        ("not_found", vec![ms(45)]),
        ("duplicate_rejected", vec![]),
        ("deposit_mismatch", vec![xaf(10)]),
        ("late_success_after_abort", vec![ms(60)]),
        ("commit_amount", vec![xaf(1)]),
        ("forged_callback", vec![Value::Str("replay".into())]),
    ];
    for n in 1..=6 {
        faults.push(("crash_after", vec![Value::Int(n)]));
    }
    for name in nolos_sim::faults::ALL {
        assert!(faults.iter().any(|(f, _)| f == name), "`{name}` is not run");
    }
    let mut failed = Vec::new();
    for (fault, args) in faults {
        let r = play(ANSWERS, Some((fault, args.clone())), None);
        // The built-in adapter does not call back (ADR-0068 decision 7): a forged callback fails
        // loudly, never passes silently (ADR-0069).
        if fault == "forged_callback" {
            if !matches!(&r.run.result, Err(nolos_sim::SimError::Fault(m)) if m.contains("did not apply"))
            {
                failed.push(format!(
                    "{fault}: should fail loudly, got {:?}",
                    r.run.result
                ));
            }
            continue;
        }
        // `late_success_after_abort` is the rail breaking A1, which the run must report.
        let others: Vec<_> = r
            .run
            .violations
            .iter()
            .filter(|v| v.invariant != "rail honesty (A1)")
            .collect();
        if r.run.result.is_err() || !others.is_empty() || r.end.is_none() {
            failed.push(format!(
                "{fault}{args:?}: {:?} {:?}",
                r.run.result, r.run.violations
            ));
        }
    }
    assert!(
        failed.is_empty(),
        "{} failed:\n{}",
        failed.len(),
        failed.join("\n")
    );
}

/// The screen of a timed-out step is written to the outbox in its body's final segment
/// (ADR-0052): a crash at any effect of the session, the step's body included, and the host's
/// retry, still send it exactly once, and every invariant holds.
#[test]
fn a_crash_at_every_effect_of_a_timed_out_step_sends_its_screen_once() {
    // The per-session crash sweep (`docs/10-testing.md` §1): `n` is the session's effects in
    // its run with no fault (its `execute` step timed out); `crash_after(k)` for every `k` in
    // `1..=n` sends the screen exactly once, alone and with a late success, and
    // `crash_after(n + 1)` fails loudly. Kept in `target/crash-sweeps/sessions.md`.
    let screen = "|Request received. You will get an SMS.";
    let invoked = |r: &SessionRun| r.run.world.as_deref().map_or(0, |w| w.invoked);
    let clean = play(ANSWERS, None, Some(100));
    assert!(clean.run.passed(), "{:?}", clean.run.result);
    let (calm, n) = (invoked(&clean), clean.run.effects);
    assert!(n >= 8, "the session has {n} effects");
    let mut crashed = 0;
    let mut failures = Vec::new();
    let run = |k: usize, fault: &Option<(&str, Vec<Value>)>| {
        let p = program(examples(), Sabotage::default());
        let mut set = FaultSet::default();
        set.add("crash_after", &[Value::Int(i128::try_from(k).unwrap())])
            .unwrap();
        if let Some((f, args)) = fault {
            set.add(f, args).unwrap();
        }
        run_session(
            &p,
            SESSION,
            ANSWERS,
            &set,
            Some(100),
            Store::Durable,
            Some("crash_after"),
        )
    };
    for k in 1..=n {
        for fault in [None, Some(("late_success", vec![ms(30)]))] {
            let r = run(k, &fault);
            // A crash before the request the late fate needs: the runner says that fault was
            // not applied, loudly, and the combination tests nothing.
            if let (Err(nolos_sim::SimError::Fault(m)), Some(_)) = (&r.run.result, &fault) {
                if m.contains("did not apply `late_success`") {
                    continue;
                }
            }
            if invoked(&r) > calm {
                crashed += 1;
            }
            let all = sent(&r);
            let screens: Vec<&String> = all.iter().filter(|s| s.ends_with(screen)).collect();
            let ok = r.run.passed()
                && r.end == Some(SessionEnd::TimedOut("execute".into()))
                && screens == [&format!("ussd:ussd-PayMerchant:execute:screen{screen}")];
            if !ok {
                failures.push(format!(
                    "crash_after({k}) {fault:?}: {:?} {:?} {:?} {all:?}",
                    r.run.result, r.run.violations, r.end
                ));
            }
        }
    }
    // One past the last effect: no crash, and the runner says so.
    match &run(n + 1, &None).run.result {
        Err(nolos_sim::SimError::Fault(m)) if m.contains("did not apply `crash_after") => {}
        other => failures.push(format!(
            "crash_after({}): should fail loudly, got {other:?}",
            n + 1
        )),
    }
    // The retries did run: a crash at each effect, the final commit's included.
    if crashed < n {
        failures.push(format!("only {crashed} of {n} runs crashed"));
    }
    let mut rows = vec![SweepRow {
        flow: "merchant_pay::PayMerchant (execute timed out)".into(),
        effects: n,
        run: n + 1,
        passed: failures.is_empty(),
    }];
    // `ShopHours`, whose `tell` step only sends an SMS: the same sweep, in time.
    let hours = program(codegen("sessions"), Sabotage::default());
    let session = "sessions::ShopHours";
    let play_hours =
        |set: &FaultSet| run_session(&hours, session, &["M1"], set, None, Store::Durable, None);
    let h = play_hours(&FaultSet::default()).run.effects;
    let before = failures.len();
    for k in 1..=h + 1 {
        let mut set = FaultSet::default();
        set.add("crash_after", &[Value::Int(i128::try_from(k).unwrap())])
            .unwrap();
        let r = play_hours(&set);
        let ok = if k <= h {
            r.run.passed()
                && sent(&r)
                    .iter()
                    .filter(|s| s.ends_with("|Shop M1 is open 8:00-18:00"))
                    .count()
                    == 1
        } else {
            matches!(&r.run.result, Err(nolos_sim::SimError::Fault(m)) if m.contains("did not apply `crash_after"))
        };
        if !ok {
            failures.push(format!(
                "ShopHours crash_after({k}): {:?} {:?}",
                r.run.result,
                sent(&r)
            ));
        }
    }
    rows.push(SweepRow {
        flow: session.into(),
        effects: h,
        run: h + 1,
        passed: failures.len() == before,
    });
    record_sweep("sessions", &rows);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ADR-0052: a session whose body moves money is refused without a durable store, naming the
/// session and the step; one whose bodies move none runs, a late screen through the notifier.
#[test]
fn a_session_that_moves_money_needs_a_durable_store() {
    let p = program(examples(), Sabotage::default());
    let r = run_session(
        &p,
        SESSION,
        ANSWERS,
        &FaultSet::default(),
        None,
        Store::None,
        None,
    );
    let err = format!("{:?}", r.run.result);
    assert!(
        err.contains("session `merchant_pay::PayMerchant`: step `execute` moves money"),
        "{err}"
    );
    assert_eq!(posts(&r), 0, "nothing ran");

    let p = program(codegen("sessions"), Sabotage::default());
    let session = "sessions::ShopHours";
    let r = run_session(
        &p,
        session,
        &["M1"],
        &FaultSet::default(),
        None,
        Store::None,
        None,
    );
    assert!(r.run.passed(), "{:?} {:?}", r.run.result, r.run.violations);
    assert_eq!(r.end, Some(SessionEnd::Done));
    assert_eq!(
        r.screens.last().map(String::as_str),
        Some("We sent you the hours by SMS.")
    );
    // Late (the gateway drops the session at once): the screen goes through the notifier, once.
    let r = run_session(
        &p,
        session,
        &["M1"],
        &FaultSet::default(),
        Some(-1),
        Store::None,
        None,
    );
    assert!(r.run.passed(), "{:?} {:?}", r.run.result, r.run.violations);
    assert_eq!(r.end, Some(SessionEnd::TimedOut("tell".into())));
    let all = sent(&r);
    let screens: Vec<&String> = all
        .iter()
        .filter(|s| s.ends_with("|We sent you the hours by SMS."))
        .collect();
    assert_eq!(
        screens,
        [&"ussd:ussd-ShopHours:tell:screen|We sent you the hours by SMS.".to_owned()],
        "{all:?}"
    );
}
