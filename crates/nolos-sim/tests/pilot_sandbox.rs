//! `examples/pilot-sandbox`, the sandbox-only copy of the pilot (`docs/pilot-readiness.md`): the
//! MTN MoMo sandbox only takes EUR, so the copy is `examples/pilot` with XAF (scale 0) replaced
//! by EUR (scale 2), a `SANDBOX-ONLY` banner on each file and its own package name, and nothing
//! else changed. It is never deployed; the pilot is `examples/pilot`, in XAF.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use nolos_sim::faults::FaultSet;
use nolos_sim::testing::run_flow;
use nolos_sim::{Program, Sabotage};

const FILES: [&str; 4] = [
    "p2p.nolos",
    "merchant_pay.nolos",
    "nolos.toml",
    "rails/mtn_momo.rail.nolos",
];

/// The pilot's file as the sandbox copy must read once its banner is taken off.
fn in_eur(pilot: &str) -> String {
    pilot
        .replace("Amount<XAF, 0>", "Amount<EUR, 2>")
        .replace("Money<XAF, 0>", "Money<EUR, 2>")
        .replace("Account<XAF>", "Account<EUR>")
        .replace("XAF", "EUR")
        .replace("name = \"nolos-pilot\"", "name = \"nolos-pilot-sandbox\"")
}

#[test]
fn the_sandbox_copy_is_the_pilot_in_eur_and_nothing_else() {
    let root = common::root().join("examples");
    for f in FILES {
        let pilot = std::fs::read_to_string(root.join("pilot").join(f)).unwrap();
        let copy = std::fs::read_to_string(root.join("pilot-sandbox").join(f)).unwrap();
        let banner: Vec<&str> = copy
            .lines()
            .take_while(|l| l.starts_with("// SANDBOX-ONLY:") || l.starts_with("# SANDBOX-ONLY:"))
            .collect();
        assert!(
            banner.first().is_some_and(|l| l.contains("NEVER DEPLOYED")),
            "{f}: the copy must open with its SANDBOX-ONLY, NEVER DEPLOYED banner"
        );
        let body: String = copy
            .lines()
            .skip(banner.len())
            .map(|l| format!("{l}\n"))
            .collect();
        assert_eq!(
            body,
            in_eur(&pilot),
            "{f}: the copy differs from the pilot in more than its currency"
        );
    }
}

#[test]
fn the_sandbox_copy_runs_on_the_simulator() {
    let (module, rails) = common::package("examples/pilot-sandbox");
    let mut p = Program::new(module);
    p.rails = rails;
    p.accounts
        .insert("merchant_pay::fees".into(), ("fees".into(), "EUR".into()));
    p.sabotage = Sabotage::default();
    for flow in nolos_sim::diff::rail_flows(&p.module) {
        let r = run_flow(&p, &flow, &FaultSet::default(), None);
        assert!(r.passed(), "{flow}: {:?} {:?}", r.result, r.violations);
    }
}
