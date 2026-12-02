# 12 — Canonical Examples

Each example lives in `examples/` and must compile at the milestone shown. CI compiles every
example whose milestone has been reached. Update these whenever syntax or semantics change.

CI also checks this file (`crates/nolos-parser/tests/docs_examples.rs`):
- each `## name.nolos` block is identical to `examples/name.nolos`;
- each negative example below parses without diagnostics, because it must be rejected by a
  later phase, not by the parser;
- each code a negative example cites is registered in `09-diagnostics.md`.

Reminder (`01-language-spec.md` §2, §3, §5): `Amount<C,S>` is a Copy quantity; `Money<C,S>`
is linear funds, which only appear from `post` on a `Collection` (funds from the rail
binding's collection account), `capture`, `convert` and `allowance.spend`. `reserve` returns
`Result<Hold, Insufficient>`; a rail call borrows its hold, and its outcome carries linear
evidence for that hold only (ADR-0021). A `Pending` hold and its evidence stay in the body
that made the call, and flow signatures are Copy: flows that can fail return
`Result<T, Reason>` (ADR-0023).

| File | Milestone | Shows |
|---|---|---|
| `p2p.nolos` | M3 | reserve, outbound rail call, Outcome, defer reconcile |
| `p2p_fr.nolos` | M5 | `p2p.nolos` in French keywords (`01` §15, ADR-0056); the same tree |
| `payroll.nolos` | M4 | split_by, derived keys, for-loop over holds |
| `remittance.nolos` | M4 | capture, FX conversion, dust, `?` from `Outcome` and `Result` into `Result<(), Reason>` |
| `cash_out.nolos` | M5 | tariff, internal-custody debit (`R::expect`), Money split, Remainder |
| `merchant_pay.nolos` | M5 | USSD session, deadlines, fee split |
| `offline.nolos` | M8 | allowances. Its flows pass `Allowance` across the host boundary, which N0309 forbids (ADR-0023); it awaits the M8 ADR on allowances |
| `tests.nolos` | M4 | simulated faults |

## p2p.nolos

```nolos
import rails::mojaloop
rail Switch : Mojaloop_FSPIOP_v1_1 { idempotency = replay }

/// Wallet-to-wallet transfer through the national switch.
flow p2p(from: Wallet, to: Msisdn, amt: Amount<XAF, 0>, key: IdemKey) -> Result<(), Insufficient> {
  let hold = from.reserve(amt, expires = 120s)?
  match Switch::transfer(hold, to, key) {
    Committed(r) => hold.post(r) // outbound custody: post returns ()
    Aborted(why) => hold.void(why)
    Unknown(p) => defer reconcile(p, every = 30s, until = hold.expiry) {
      Committed(r) => hold.post(r)
      Aborted(r) => hold.void(r)
      Timeout => escalate(hold)
    }
  }
  Ok(())
}
```

## p2p_fr.nolos

`p2p.nolos` written with French keywords. `examples/nolos.toml` sets `keywords = "fr"`, so
each module of the package may be English or French (`01` §15, ADR-0056). Prelude names
(`Wallet`, `reserve`, `Committed`), named arguments (`expires`, `every`, `until`) and rail
adapters stay English. CI checks that this file parses to the same tree as `p2p.nolos`
(`crates/nolos-parser/tests/french.rs`).

```nolos
importe rails::mojaloop
rail Switch : Mojaloop_FSPIOP_v1_1 { idempotency = replay }

/// Wallet-to-wallet transfer through the national switch.
flux p2p(from: Wallet, to: Msisdn, amt: Amount<XAF, 0>, key: IdemKey) -> Result<(), Insufficient> {
  soit hold = from.reserve(amt, expires = 120s)?
  selon Switch::transfer(hold, to, key) {
    Committed(r) => hold.post(r) // garde sortante : post renvoie ()
    Aborted(why) => hold.void(why)
    Unknown(p) => differe rapproche(p, every = 30s, until = hold.expiry) {
      Committed(r) => hold.post(r)
      Aborted(r) => hold.void(r)
      Timeout => escalade(hold)
    }
  }
  Ok(())
}
```

## payroll.nolos

```nolos
import rails::gsma
rail MTN_MoMo : GsmaMM_v1_2 { idempotency = reject }

type Employee = { id: String, msisdn: Msisdn, salary: Amount<XAF, 0> }

flow payroll(company: Wallet, staff: [Employee], batch: IdemKey) -> Result<(), Insufficient> {
  let total = sum(staff.map(e -> e.salary))
  let pool = company.reserve(total, expires = 2h)?
  let parts = pool.split_by(staff, e -> e.salary) // Σ parts == total, checked
  for (e, part) in parts {
    pay_one(e, part, batch.derive(part.id))
  }
  Ok(())
}

fn pay_one(e: Employee, part: Hold<XAF>, key: IdemKey) {
  match MTN_MoMo::credit(part, e.msisdn, key) {
    Committed(r) => part.post(r)
    Aborted(why) => part.void(why) // salary returns to the company wallet
    Unknown(p) => defer reconcile(p, every = 1m, until = part.expiry) {
      Committed(r) => part.post(r)
      Aborted(r) => part.void(r)
      Timeout => escalate(part)
    }
  }
}
```

## remittance.nolos

```nolos
import rails::gsma
import fx
rail MTN_MoMo : GsmaMM_v1_2 { idempotency = reject }
account fx_dust: Account<USD>
account payout_pool: Account<XAF>

/// USD wallet (sender, in our ledger) → XAF mobile money (recipient).
flow remit(s: Sender, r: Msisdn, usd: Amount<USD, 2>, key: IdemKey) -> Result<(), Reason> {
  let quote = fx::quote(USD, XAF, valid = 60s, max = usd)? // Err → return; affine Quote

  let src = s.wallet.reserve(usd, expires = 5m)? // Insufficient → Err(reason)
  let funds = src.capture() // Money<USD,2>, linear
  let (xaf, dust) = match convert(funds, quote, round = down) {
    Ok(converted) => converted
    Err((why, back)) => { // the desk cannot convert: refund
      s.wallet.credit(back)
      return Err(why.reason)
    }
  }
  fx_dust.credit(dust) // leftover cents must go somewhere

  let out = payout_pool.hold_funds(xaf, expires = 10m) // Hold<XAF>
  match MTN_MoMo::credit(out, r, key) {
    Committed(rc) => out.post(rc)
    Aborted(why) => out.void(why) // funds stay in payout_pool; refund flow handles it
    Unknown(p) => defer reconcile(p, every = 30s, until = out.expiry) {
      Committed(rc) => out.post(rc)
      Aborted(rc) => out.void(rc)
      Timeout => escalate(out)
    }
  }
  Ok(())
}
```

## cash_out.nolos

```nolos
import rails::gsma
rail Orange_Money : GsmaMM_v1_2 { idempotency = reject, timeout = 3s }
account revenue: Account<XAF> // ledger id in nolos.toml (ADR-0026)

tariff cash_out_fee: Amount<XAF, 0> -> Amount<XAF, 0> {
  0 XAF ..= 5000 XAF => 100 XAF
  5001 XAF ..= 50000 XAF => 1.5% round up
  50001 XAF .. => 750 XAF
}

/// Customer pays an agent from their Orange Money wallet; agent gives cash.
@audit
flow cash_out(c: Customer, a: Agent, amt: Amount<XAF, 0>, key: IdemKey) {
  let fee = cash_out_fee(amt)
  let hold = Orange_Money::expect(amt + fee, expires = 90s) // on the collection account

  match Orange_Money::debit(hold, c.msisdn, key) {
    Committed(r) => settle(hold.post(r), a, amt) // internal custody: post returns Money
    Aborted(why) => hold.void(why)
    Unknown(p) => defer reconcile(p, every = 20s, until = hold.expiry) {
      Committed(r) => settle(hold.post(r), a, amt)
      Aborted(r) => hold.void(r)
      Timeout => escalate(hold)
    }
  }
}

fn settle(funds: Money<XAF, 0>, a: Agent, amt: Amount<XAF, 0>) {
  let (to_agent, commission) = split(funds, [amt]) // commission is the Remainder
  a.float.credit(to_agent)
  revenue.credit(commission)
}
```

## merchant_pay.nolos

```nolos
import rails::gsma
rail MTN_MoMo : GsmaMM_v1_2 { idempotency = reject, timeout = 1500ms }
account fees: Account<XAF>

session ussd PayMerchant(180s, 182 chars) {
  step ask_code within 20s screen "Merchant code:" -> MerchantCode
  step ask_amount within 20s screen "Amount to pay merchant {ask_code}:" -> Amount<XAF, 0>
  step confirm within 30s screen "Pay {ask_amount} + 1% fee to {ask_code}? PIN:" -> Pin
  step execute within 4s screen "Request received. You will get an SMS." {
    match customer.verify_pin(confirm) {
      Ok(_) => match Merchant::find(ask_code) {
        Some(m) => pay(customer, m, ask_amount, key)
        None => sms(customer.msisdn, "Unknown merchant {ask_code}")
      }
      Err(_) => sms(customer.msisdn, "Wrong PIN, nothing was paid")
    }
  }
}

flow pay(c: Customer, m: Merchant, amt: Amount<XAF, 0>, key: IdemKey) within 4s {
  let fee = amt.percent(1%, round = up)
  let hold = MTN_MoMo::expect(amt + fee, expires = 120s)

  match MTN_MoMo::debit(hold, c.msisdn, key) {
    Committed(r) => {
      pay_out(hold.post(r), m, amt)
      sms(c.msisdn, "Paid {amt} to {m.name}")
    }
    Aborted(why) => hold.void(why)
    Unknown(p) => defer reconcile(p, every = 30s, until = hold.expiry) {
      Committed(r) => pay_out(hold.post(r), m, amt)
      Aborted(r) => hold.void(r)
      Timeout => escalate(hold)
    }
  }
}

fn pay_out(funds: Money<XAF, 0>, m: Merchant, amt: Amount<XAF, 0>) {
  let (to_m, fee) = split(funds, [amt])
  m.wallet.credit(to_m)
  fees.credit(fee)
}
```

## offline.nolos (M8)

```nolos
flow prepare_offline(w: Wallet, d: Device) -> Allowance<XAF> {
  w.grant_allowance(d, limit = 20000 XAF, valid = 48h)
}

flow offline_pay(al: Allowance<XAF>, m: Merchant, amt: Amount<XAF, 0>) -> Allowance<XAF> {
  let (spent, rest) = al.spend(amt)? // spent: Money<XAF,0>; fails if amt > remaining
  m.pending.queue(spent) // settled when either side reconnects
  rest
}
```

## tests.nolos

```nolos
import cash_out::cash_out
import cash_out::Orange_Money

@test
fn cash_out_survives_late_success() {
  let sim = simulate(Orange_Money, [timeout, late_success(after = 75s)])
  let before = sim.balance(test_customer)
  cash_out(test_customer, test_agent, 5000 XAF, IdemKey::new())
  sim.run_until_idle()
  assert(sim.balance(test_customer) + 5100 XAF == before) // charged once, not twice
  assert(ledger.balanced())
}
```

## Negative examples (must be rejected)

```nolos
// N0202: Unknown not handled
match MTN_MoMo::debit(hold, c.msisdn, key) {
  Committed(r) => settle(hold.post(r), a, amt)
  _            => hold.void("failed")
}

// N0102: commission (Remainder) dropped
fn settle(funds: Money<XAF,0>, a: Agent, amt: Amount<XAF,0>) {
  let (to_agent, commission) = split(funds, [amt])
  a.float.credit(to_agent)
}

// N0301: currency mismatch
let total = 5000 XAF + 10.00 USD

// N0402: same key used twice
MTN_MoMo::debit(h1, c.msisdn, key)
MTN_MoMo::debit(h2, c.msisdn, key)

// N0103 + N0102: refund after the rail committed (formal finding F1)
match MTN_MoMo::credit(hold, to, key) {
  Committed(r) => hold.void("customer asked")
  Aborted(why) => hold.void(why)
  Unknown(p)   => escalate(hold, p)
}

// N0103 + N0102: timeout treated as failure, so the customer is refunded (corpus item 1)
match MTN_MoMo::credit(hold, to, key) {
  Committed(r) => hold.post(r)
  Aborted(why) => hold.void(why)
  Unknown(p)   => hold.void("timed out")
}

// N0107: settling another hold with this hold's receipt
match MTN_MoMo::credit(h1, to, key) {
  Committed(r) => h2.post(r)
  Aborted(why) => h1.void(why)
  Unknown(p)   => escalate(h1, p)
}

// N0307: taking money out of a collection account other than by posting an expected hold
let skim = Orange_Money::collection.reserve(5000 XAF, expires = 1m)?

// N0108 + N0102: escalating the probe without its hold
match MTN_MoMo::credit(hold, to, key) {
  Committed(r) => hold.post(r)
  Aborted(why) => hold.void(why)
  Unknown(p)   => escalate(p)
}

// N0109: reaching into a list of holds instead of iterating it
let parts = pool.split_by(staff, e -> e.salary)
let first = parts.first()

// N0111: passing a Pending hold and its receipt to a helper
match MTN_MoMo::credit(hold, to, key) {
  Committed(r) => finish(hold, r)
  Aborted(why) => hold.void(why)
  Unknown(p)   => escalate(hold, p)
}

// N0112: pairing holds with linear values (payouts: [Money<XAF,0>])
let parts = pool.split_by(payouts, m -> m.amount)

// N0205: `?` on the outcome of a rail operation on a hold drops the Abort
let r = MTN_MoMo::credit(hold, to, key)?

// N0206: a reconcile block with no `until` might never end
match MTN_MoMo::credit(hold, to, key) {
  Committed(r) => hold.post(r)
  Aborted(why) => hold.void(why)
  Unknown(p)   => defer reconcile(p, every = 30s) {
    Committed(r) => hold.post(r)
    Aborted(r)   => hold.void(r)
    Timeout      => escalate(hold)
  }
}

// N0308: a collection expected on one rail, debited through another
let c = Orange_Money::expect(amt, expires = 90s)
match MTN_MoMo::debit(c, payer, key) {
  Committed(r) => revenue.credit(c.post(r))
  Aborted(why) => c.void(why)
  Unknown(p)   => escalate(c, p)
}

// N0309: a flow taking Money from the host and returning an Outcome
flow refund(m: Money<XAF,0>, to: Wallet) -> Outcome<()> {
  to.credit(m)
  Committed(())
}

// N0310 + N0102: forging a receipt; the abort `why` is dropped
match MTN_MoMo::credit(hold, to, key) {
  Committed(r) => hold.post(r)
  Aborted(why) => hold.post(Receipt())
  Unknown(p)   => escalate(hold, p)
}

// N0606: split_by with a function that reads the ledger
let parts = pool.split_by(staff, e -> current_salary(e))

// N0102: leaving a loop over holds early drops the parts not yet visited
for (e, part) in parts {
  if e.blocked { return Ok(()) }
  pay_one(e, part, batch.derive(part.id))
}

// N0102: a linear value bound to `_` is dropped, not used
let _ = c.post(r)

// N0207: a probe from MTN_MoMo asked through another rail binding
match MTN_MoMo::credit(hold, to, key) {
  Committed(r) => hold.post(r)
  Aborted(why) => hold.void(why)
  Unknown(p)   => escalate(hold, Orange_Money::status(p))
}

// N0304: a percentage part needs a rounding mode
let (fee, rest) = split(funds, [10%])

// N0311: a Pin is secret; it cannot be interpolated into a string (ADR-0026)
fn confirm(phone: Msisdn, pin: Pin) {
  sms(phone, "your PIN is {pin}")
}

// N0203: an Outcome has three results, and `?` handles two
fn total(o: Outcome<Int>) -> Result<Int, Reason> {
  let n = o?
  Ok(n)
}
```
