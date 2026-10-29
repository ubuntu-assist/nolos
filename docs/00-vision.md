# 00 — Vision

## The fight Nolos is built for

Every major language was built for a specific fight: C for hardware, Python for fast results,
Rust for memory safety, SQL for querying data. **Nolos's fight is money moving over unreliable
networks.**

In mobile money and interoperable payments, a call to an external rail (an MNO, a switch, a
bank) can succeed, fail, or — very often — return nothing useful: a timeout, a 5xx, a late
callback. The payment standards themselves (Mojaloop FSPIOP, GSMA Mobile Money API) push this
"unknown outcome" out of the protocol and into "reconcile according to scheme rules".
Engineers handle it today by convention: Redis TTLs, polling loops, retry code and Friday
reconciliation scripts. Users experience it as "debited but not received".

Nolos makes the unknown outcome a **first-class, compiler-checked value**.

## The five core guarantees

If a Nolos program compiles:

1. **Conservation (G1).** Money values are linear: they cannot be copied, and cannot be
   dropped. Every amount reserved, split, converted or received ends up somewhere explicit.
2. **Outcome totality (G2).** Every call to an external rail returns
   `Outcome = Committed | Aborted | Unknown` (`Outcome<ι>` for an operation on hold `ι`), and
   every case is handled. `Unknown` can only
   be discharged by a probe (status query) or by escalation.
3. **No orphaned holds (G3).** Every `Hold` and `Collection` reaches a terminal state
   (`Posted`, `Voided`, `Captured`, `Split` or `Escalated`) on every control-flow path.
   (`Expired` is reached only by holds a crash orphaned, through the runtime.)
4. **Static time budgets (G4).** Declared deadlines (`within`, session limits such as USSD
   180 s / 182 chars) are checked statically by summing worst-case budgets along each path.
5. **Correct idempotency (G5).** Every effectful rail call carries an `IdemKey` derived from a
   stable business identity, and retries follow the rail's declared duplicate semantics
   (`replay` or `reject`).

Later (M8+): **bounded offline spending (G6)** via typed escrow allowances, and
**deadlock-free multi-party flows (G7)** via choreography projection.

## What Nolos is

- A **domain-specific programming language** with its own lexer, parser, type system,
  IR and compiler.
- A **code generator** into existing stacks (TypeScript, Kotlin/JVM, Go). Nothing new runs in
  production except the generated code and a small runtime library.
- Small on purpose: about 5% of a fintech's code — the part that moves money — and the part
  that causes most costly incidents.

## Non-goals

- Not general-purpose. No web servers, UIs, ML, or arbitrary I/O in Nolos.
- Not a ledger or database. Ledgers (Postgres double-entry, TigerBeetle, Formance) are
  pluggable backends.
- Not a blockchain language. Rails are off-chain REST/callback systems.
- No self-hosting. The compiler stays in Rust.
- No unbounded loops or recursion in money flows (keeps analyses decidable).
- No floating-point money, ever.

## Target users

- Fintech, aggregator, switch and bank engineers integrating with mobile money.
- Compliance and audit teams (they read the generated reconciliation reports).
- AI coding agents: Nolos is the safety net that verifies agent-written payment logic.

## Success metric for the first pilot

Reconciliation exceptions per 10,000 transactions, and "debited but not received" tickets,
on one USSD P2P + merchant-payment flow in Cameroon (XAF, scale 0), compared with the
existing hand-written implementation.
