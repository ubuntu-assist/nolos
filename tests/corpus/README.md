# Bug corpus

Each entry reproduces a real incident pattern (anonymised) and must be rejected with the codes
on its `// Expected:` line (`docs/10-testing.md` §2). `crates/nolos-driver/tests/corpus.rs`
checks each file as a package of one and snapshots its diagnostics in `snapshots/`.

| File | Incident | Codes |
|---|---|---|
| `01_timeout_refund.nolos` | A gateway timeout read as a failure: the agent was refunded while the MNO had paid out | N0202 |
| `03_fee_never_credited.nolos` | A settlement split computed the platform fee and never credited it | N0102 |
| `05_currency_mix.nolos` | A USD fee added to an XAF payout as plain numbers | N0301 |
| `06_float_fee_rounding.nolos` | A 1.5% fee computed in floating point and truncated | N0304, N0303 |
| `09_reconcile_gives_up.nolos` | A poller for unknown transfers stopped at its deadline and left the holds reserved | N0204 |
