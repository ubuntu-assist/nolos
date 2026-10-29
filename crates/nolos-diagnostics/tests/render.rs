//! Rendering snapshot for the example in `docs/09-diagnostics.md` §1.

#![allow(clippy::unwrap_used)]

use nolos_diagnostics::{Code, Diagnostic, Label};
use nolos_span::{FileId, SourceMap, Span};

const P2P: &str = "\
import rails::mojaloop
rail Switch : Mojaloop_FSPIOP_v1_1 { idempotency = replay }

fn notify_ops(amt: Amount<XAF,0>) {}

/// Wallet-to-wallet transfer through the national switch.
/// Bug: the Timeout arm only notifies ops.
flow p2p(from: Wallet, to: Msisdn, amt: Amount<XAF,0>, key: IdemKey) {
  let hold = from.reserve(amt, expires = 120s)
  match Switch::transfer(hold, to, key) {
    Committed(r) => hold.post(r)
    Aborted(why) => hold.void(why)
    Unknown(p)   => defer reconcile(p, every = 30s, until = hold.expiry) {
      Timeout => notify_ops(hold.amount)
      Committed(r) => hold.post(r)
      Aborted(r)   => hold.void(r)
    }
  }
}
";

/// The span of `needle` inside the first occurrence of `context` in `P2P`.
fn span(file: FileId, context: &str, needle: &str) -> Span {
    let at = P2P.find(context).unwrap() + context.find(needle).unwrap();
    Span::new(file, at as u32, (at + needle.len()) as u32)
}

#[test]
fn n0102_orphaned_hold() {
    let mut map = SourceMap::new();
    let f = map.add("flows/p2p.nolos", P2P).unwrap();

    let diag = Diagnostic::error(
        Code::new(102),
        "Hold<XAF> `hold` may reach end of flow in state Reserved",
        Label::new(
            span(f, "Timeout =>", "Timeout"),
            "on this path `hold` is never posted, voided or escalated",
        ),
        "add `escalate(hold)` to the Timeout arm",
    )
    .with_secondary(Label::new(span(f, "let hold", "hold"), "hold created here"))
    .with_path(["Switch::transfer", "Unknown", "reconcile", "Timeout"]);

    insta::assert_snapshot!(diag.render(&map).unwrap());
}
