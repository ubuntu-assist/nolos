//! A synthetic package for the pipeline benchmark (ADR-0053): 5 modules, each with 10 flows,
//! 4 fns, 1 session and 1 tariff, over the 3 built-in adapters (`GsmaMM_v1_2`,
//! `Mojaloop_FSPIOP_v1_1`, `Aggregator_Generic`): 50 flows, 20 fns, 5 sessions and 5 tariffs.
//! The flows cycle through payouts with a `defer`, collections with a fee split, aggregator
//! payouts and charges, and tariffed cash-outs, so every phase has real work.

/// The modules of the synthetic package: `(module path, source)`.
pub fn modules() -> Vec<(String, String)> {
    (0..5).map(|m| (format!("synth_{m}"), module(m))).collect()
}

fn module(m: usize) -> String {
    let mut s = String::new();
    s.push_str(
        "import rails::gsma\nimport rails::mojaloop\nimport rails::aggregator\n\
         rail Momo : GsmaMM_v1_2 { idempotency = reject, timeout = 1500ms }\n\
         rail Switch : Mojaloop_FSPIOP_v1_1 { idempotency = replay }\n\
         rail Pawa : Aggregator_Generic { idempotency = reject, timeout = 2s }\n\n",
    );
    // House accounts are package-wide names (ADR-0026): one per module.
    s.push_str(&format!("account fees_{m}: Account<XAF>\n\n"));
    s.push_str(&format!(
        "tariff fee_{m}: Amount<XAF,0> -> Amount<XAF,0> {{\n  0 XAF ..= 5000 XAF     => 100 XAF\n  \
         5001 XAF ..= 50000 XAF => 1.5% round up\n  50001 XAF ..           => 750 XAF\n}}\n\n"
    ));
    // 4 fns: two fee splits the collections use, two pure helpers.
    for j in 0..2 {
        s.push_str(&format!(
            "fn settle_{m}_{j}(funds: Money<XAF, 0>, shop: Wallet, amt: Amount<XAF, 0>) {{\n  \
             let (to_shop, fee) = split(funds, [amt])\n  shop.credit(to_shop)\n  fees_{m}.credit(fee)\n}}\n\n"
        ));
    }
    s.push_str(&format!(
        "fn bump_{m}(a: Amount<XAF, 0>) -> Amount<XAF, 0> {{\n  a.percent(2%, round = down)\n}}\n\n\
         fn total_{m}(a: Amount<XAF, 0>) -> Amount<XAF, 0> {{\n  a + fee_{m}(a) + bump_{m}(a)\n}}\n\n"
    ));
    for i in 0..10 {
        let f = format!("{m}_{i}");
        s.push_str(&match i % 5 {
            0 => format!(
                "flow pay_{f}(w: Wallet, to: Msisdn, amt: Amount<XAF, 0>, key: IdemKey) -> Result<(), Insufficient> within 10s {{\n  \
                 let hold = w.reserve(amt, expires = 2m)?\n  \
                 match Switch::transfer(hold, to, key) {{\n    \
                 Committed(r) => {{\n      hold.post(r)\n      sms(to, \"sent {{amt}}\")\n    }}\n    \
                 Aborted(why) => hold.void(why)\n    \
                 Unknown(p) => defer reconcile(p, every = 30s, until = hold.expiry) {{\n      \
                 Committed(r) => hold.post(r)\n      Aborted(why) => hold.void(why)\n      Timeout => escalate(hold)\n    }}\n  }}\n  Ok(())\n}}\n\n"
            ),
            1 => format!(
                "flow collect_{f}(c: Customer, shop: Wallet, amt: Amount<XAF, 0>, key: IdemKey) {{\n  \
                 let fee = amt.percent(1%, round = up)\n  \
                 let col = Momo::expect(amt + fee, expires = 120s)\n  \
                 match Momo::debit(col, c.msisdn, key) {{\n    \
                 Committed(r) => settle_{m}_{j}(col.post(r), shop, amt)\n    \
                 Aborted(why) => col.void(why)\n    \
                 Unknown(p) => escalate(col, p)\n  }}\n}}\n\n",
                j = i % 2
            ),
            2 => format!(
                "flow send_{f}(w: Wallet, to: Msisdn, amt: Amount<XAF, 0>, key: IdemKey) -> Result<(), Insufficient> {{\n  \
                 let hold = w.reserve(total_{m}(amt), expires = 2m)?\n  \
                 match Pawa::payout(hold, to, key) {{\n    \
                 Committed(r) => hold.post(r)\n    Aborted(why) => hold.void(why)\n    \
                 Unknown(p) => escalate(hold, p)\n  }}\n  Ok(())\n}}\n\n"
            ),
            3 => format!(
                "flow cash_{f}(c: Customer, shop: Wallet, amt: Amount<XAF, 0>, key: IdemKey) {{\n  \
                 let col = Pawa::expect(amt + fee_{m}(amt), expires = 90s)\n  \
                 match Pawa::charge(col, c.msisdn, key) {{\n    \
                 Committed(r) => settle_{m}_{j}(col.post(r), shop, amt)\n    \
                 Aborted(why) => col.void(why)\n    \
                 Unknown(p) => defer reconcile(p, every = 20s, until = col.expiry) {{\n      \
                 Committed(r) => settle_{m}_{j}(col.post(r), shop, amt)\n      \
                 Aborted(why) => col.void(why)\n      Timeout => escalate(col)\n    }}\n  }}\n}}\n\n",
                j = (i + 1) % 2
            ),
            _ => format!(
                "flow fan_{f}(w: Wallet, to: Msisdn, a: Amount<XAF, 0>, b: Amount<XAF, 0>, key: IdemKey) -> Result<(), Insufficient> {{\n  \
                 let first = w.reserve(a, expires = 2m)?\n  \
                 match Momo::credit(first, to, key.derive(\"a\")) {{\n    \
                 Committed(r) => first.post(r)\n    Aborted(why) => first.void(why)\n    \
                 Unknown(p) => escalate(first, p)\n  }}\n  \
                 let second = w.reserve(b, expires = 2m)?\n  \
                 match Switch::transfer(second, to, key.derive(\"b\")) {{\n    \
                 Committed(r) => second.post(r)\n    Aborted(why) => second.void(why)\n    \
                 Unknown(p) => escalate(second, p)\n  }}\n  Ok(())\n}}\n\n"
            ),
        });
    }
    s.push_str(&format!(
        "session ussd Pay{m}(180s, 182 chars) {{\n  \
         step ask_code   within 20s screen \"Merchant code:\" -> MerchantCode\n  \
         step ask_amount within 20s screen \"Amount for {{ask_code}}:\" -> Amount<XAF,0>\n  \
         step confirm    within 30s screen \"Pay {{ask_amount}} to {{ask_code}}? PIN:\" -> Pin\n  \
         step execute    within 10s screen \"Request received. You will get an SMS.\" {{\n    \
         match customer.verify_pin(confirm) {{\n      \
         Ok(_) => match Merchant::find(ask_code) {{\n        \
         Some(m) => collect_{m}_1(customer, m.wallet, ask_amount, key)\n        \
         None    => sms(customer.msisdn, \"Unknown merchant {{ask_code}}\")\n      }}\n      \
         Err(_) => sms(customer.msisdn, \"Wrong PIN, nothing was paid\")\n    }}\n  }}\n}}\n"
    ));
    s
}
