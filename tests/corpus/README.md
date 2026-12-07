# Bug corpus

Each entry reproduces a real incident pattern (anonymised) and must be rejected with the codes
on its `// Expected:` line, and, if it has a `// Warnings:` line, warn with exactly those codes
(ADR-0050) (`docs/10-testing.md` §2). `crates/nolos-driver/tests/corpus.rs`
checks each file as a package of one and snapshots its diagnostics in `snapshots/`.

| File | Incident | Codes |
|---|---|---|
| `01_timeout_refund.nolos` | A gateway timeout read as a failure: the agent was refunded while the MNO had paid out | N0202 |
| `02_webhook_lost_hold_kept.nolos` | A payout waited for an aggregator webhook that was lost, and the sender's funds stayed reserved for ever (revisited with real callbacks, P1.5: the corrected program, `02_fixed/`, passes in the simulator with the webhook lost, duplicated and late) | N0102 |
| `03_fee_never_credited.nolos` | A settlement split computed the platform fee and never credited it | N0102 |
| `04_retry_new_correlation.nolos` | A debit retried after a timeout under a fresh correlation ID was executed twice | N0402 |
| `05_currency_mix.nolos` | A USD fee added to an XAF payout as plain numbers | N0301 |
| `06_float_fee_rounding.nolos` | A 1.5% fee computed in floating point and truncated | N0304, N0303 |
| `07_ussd_session_too_slow.nolos` | A USSD menu with four generous prompts and a slow MNO outlived the gateway's 180 s; the customer paid again while the first payment went through | N0601 |
| `08_confirmation_screen_too_long.nolos` | A confirmation screen longer than 182 characters was cut by the gateway; the customer confirmed without seeing the total | N0602 |
| `09_reconcile_gives_up.nolos` | A poller for unknown transfers stopped at its deadline and left the holds reserved | N0204 |
| `10_payroll_rounding_loss.nolos` | Salaries rounded down from a budget, and the leftover francs booked nowhere | N0102 (N0110 once the compiler emits it) |
