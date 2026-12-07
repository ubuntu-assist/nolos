//! The invariants the simulator checks (ADR-0046 decision 2): `03` §9's conservation, no orphan,
//! agreement with the rail and crash equivalence, totality (reported by the interpreter as
//! [`crate::SimError::Totality`]), and the runtime's: no request sent twice for one key, no
//! segment applied twice, no SMS sent twice; and the deadline (ADR-0051).

use std::collections::{BTreeMap, BTreeSet};

use crate::ledger::HoldState;
use crate::rails::Final;
use crate::value::HoldKind;
use crate::world::World;

/// A broken invariant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    /// Which: `conservation`, `no orphan`, `agreement`, `crash equivalence`, `totality`,
    /// `request twice`, `segment twice`, `sms twice`, `deadline`, `owned-list mismatch` (ADR-0060), or `rail honesty (A1)` for a rail that
    /// contradicted a final answer it gave (ADR-0047 decision 4), or `contradiction escalated`
    /// when the runtime did not open exactly one `rail_contradiction` for it, or `page once` when
    /// its page was not written and sent exactly once (ADR-0065).
    pub invariant: &'static str,
    /// What was wrong.
    pub detail: String,
}

/// Conservation (`03` §9), per currency: the double entry balances, custody is exactly the live
/// money the program holds (frames, checkpoints, defer captures), and a hold's account holds its
/// amount while it is `Reserved`, `Pending` or `Escalated`, and nothing otherwise.
pub fn conservation(w: &World) -> Vec<String> {
    let mut out = Vec::new();
    let mut totals: BTreeMap<&str, i128> = BTreeMap::new();
    for ((_, currency), b) in w.ledger.balances() {
        *totals.entry(currency.as_str()).or_default() += b;
    }
    for (c, t) in totals.iter().filter(|(_, t)| **t != 0) {
        out.push(format!("the entries of {c} sum to {t}, not 0"));
    }
    let mut live: BTreeMap<String, i128> = BTreeMap::new();
    for a in w.ledger.live.values() {
        *live.entry(a.currency.clone()).or_default() += a.minor;
    }
    let mut currencies: BTreeSet<String> = live.keys().cloned().collect();
    for ((account, c), _) in w.ledger.balances() {
        if account == "custody" {
            currencies.insert(c.clone());
        }
    }
    for c in currencies {
        let custody = w.ledger.raw("custody", &c);
        let held = live.get(&c).copied().unwrap_or(0);
        if custody != held {
            out.push(format!(
                "custody holds {custody} {c}, but the program's live money is {held} {c}"
            ));
        }
    }
    for (id, r) in &w.ledger.holds {
        if r.kind != HoldKind::Hold {
            continue;
        }
        let has = w.ledger.raw(&format!("hold:{id}"), &r.amount.currency);
        let want = if matches!(
            r.state,
            HoldState::Reserved | HoldState::Pending | HoldState::Escalated
        ) {
            r.amount.minor
        } else {
            0
        };
        if has != want {
            out.push(format!("hold {id} ({:?}) holds {has}, not {want}", r.state));
        }
    }
    // Suspense holds exactly the records not released yet (ADR-0025, ADR-0058).
    let mut open: BTreeMap<String, i128> = BTreeMap::new();
    for s in w.ledger.suspense.iter().filter(|s| !s.released) {
        *open.entry(s.amount.currency.clone()).or_default() += s.amount.minor;
    }
    for ((account, c), b) in w.ledger.balances() {
        if account == "suspense" && open.get(c).copied().unwrap_or(0) != *b {
            out.push(format!(
                "suspense holds {b} {c}, but its open records add up to {}",
                open.get(c).copied().unwrap_or(0)
            ));
        }
    }
    for (c, n) in &open {
        if w.ledger.raw("suspense", c) == 0 && *n != 0 {
            out.push(format!(
                "suspense holds 0 {c}, but its open records add up to {n}"
            ));
        }
    }
    out
}

/// Every invariant but crash equivalence and no orphan after resolution, once a scenario is
/// done.
pub fn after(w: &World) -> Vec<Violation> {
    let mut out: Vec<Violation> = conservation(w)
        .into_iter()
        .map(|detail| Violation {
            invariant: "conservation",
            detail,
        })
        .collect();
    // ADR-0060: every mismatch the independent owned-list check found on the way.
    for detail in &w.witness.found {
        out.push(Violation {
            invariant: "owned-list mismatch",
            detail: detail.clone(),
        });
    }
    let mut v = |invariant: &'static str, detail: String| out.push(Violation { invariant, detail });
    for (id, r) in &w.ledger.holds {
        if matches!(r.state, HoldState::Reserved | HoldState::Pending) {
            v("no orphan", format!("hold {id} is left {:?}", r.state));
        }
        let (Some(binding), Some(key)) = (&r.binding, &r.key) else {
            continue;
        };
        let req = w.rails.requests.get(&(binding.clone(), key.clone()));
        let bound_here = w
            .ledger
            .keys
            .get(&(binding.clone(), key.clone()))
            .is_some_and(|k| &k.hold == id);
        // A rail that broke A1 is reported as such, below, not as the program's disagreement.
        // If the ledger held the failure as final, the runtime must have opened exactly one
        // `rail_contradiction` exception and journaled it once (P1.4, ADR-0065).
        if req.is_some_and(|q| q.flipped) {
            if bound_here && crate::contradiction::final_fate(r.state) == Some("Aborted") {
                let (exceptions, entries) = contradictions(w, id);
                if (exceptions, entries) != (1, 1) {
                    v(
                        "contradiction escalated",
                        format!(
                            "hold {id} is {:?} and its rail committed it: {exceptions} \
                             rail_contradiction exceptions and {entries} entries, not one each",
                            r.state
                        ),
                    );
                }
            }
            continue;
        }
        match r.state {
            HoldState::Posted => match req {
                Some(q) if q.hold == *id && q.fate == Final::Committed(r.amount.minor) => {}
                other => v(
                    "agreement",
                    format!("hold {id} is posted, but its rail has {other:?}"),
                ),
            },
            HoldState::Voided => match req {
                Some(q) if q.hold == *id && matches!(q.fate, Final::Aborted(_)) => {}
                // `Aborted(DuplicateKey)`: the key is another hold's, and this one never left.
                _ if !bound_here => {}
                other => v(
                    "agreement",
                    format!("hold {id} is voided, but its rail has {other:?}"),
                ),
            },
            // Resolutions (ADR-0058): a delivered hold, or a received collection, was committed
            // by its rail; a refunded hold, or a collection not received, was not.
            HoldState::Delivered => match req {
                Some(q) if q.hold == *id && matches!(q.fate, Final::Committed(_)) => {}
                other => v(
                    "agreement",
                    format!("hold {id} was resolved as delivered, but its rail has {other:?}"),
                ),
            },
            HoldState::Refunded => match req {
                Some(q) if bound_here && q.hold == *id && !matches!(q.fate, Final::Aborted(_)) => {
                    v(
                        "agreement",
                        format!("hold {id} was refunded, but its rail has {:?}", q.fate),
                    )
                }
                _ => {}
            },
            HoldState::Resolved => {
                let committed =
                    req.is_some_and(|q| bound_here && matches!(q.fate, Final::Committed(_)));
                if committed != (r.deposited > 0) {
                    v(
                        "agreement",
                        format!(
                            "collection {id} was resolved with a deposit of {}, but its rail has {:?}",
                            r.deposited,
                            req.map(|q| &q.fate)
                        ),
                    );
                }
            }
            _ => {}
        }
    }
    for m in &w.rails.broken_a1 {
        v("rail honesty (A1)", m.clone());
    }
    // Each contradiction's page was written with it and sent exactly once (ADR-0065).
    for e in w
        .ledger
        .escalations
        .iter()
        .filter(|e| e.kind == "exception" && e.context.contains(crate::contradiction::CAUSE))
    {
        let id = format!("page:{}", e.id);
        let written = w.pages.iter().filter(|p| p.id == id).count();
        let sent = w
            .sent
            .iter()
            .filter(|s| s.split('|').next() == Some(id.as_str()))
            .count();
        if (written, sent) != (1, 1) {
            v(
                "page once",
                format!("{id} was written {written} times and sent {sent} times, not once each"),
            );
        }
    }
    // A contradiction is opened only for a rail that contradicted a final answer.
    for e in w
        .journal
        .iter()
        .filter(|e| e.kind == crate::contradiction::CAUSE)
    {
        let p = crate::json::parse(&e.payload).ok();
        let field = |k: &str| match p.as_ref().and_then(|p| p.get(k)) {
            Some(crate::json::Json::Str(s)) => s.clone(),
            _ => String::new(),
        };
        let flipped = w
            .rails
            .requests
            .get(&(field("binding"), field("key")))
            .is_some_and(|q| q.flipped);
        if !flipped {
            v(
                "contradiction escalated",
                format!(
                    "a rail_contradiction for a rail that kept its answer: {}",
                    e.payload
                ),
            );
        }
    }
    let mut posts: BTreeMap<&(String, String), usize> = BTreeMap::new();
    for p in &w.rails.posts {
        *posts.entry(p).or_default() += 1;
    }
    for ((b, k), n) in posts.into_iter().filter(|(_, n)| *n > 1) {
        v(
            "request twice",
            format!("`{b}` was sent key `{k}` {n} times"),
        );
    }
    let mut seen = BTreeSet::new();
    for a in &w.applied {
        if !seen.insert(a) {
            v(
                "segment twice",
                format!("segment {} of {} was applied twice", a.1, a.0.prefix()),
            );
        }
    }
    let mut sent = BTreeSet::new();
    for s in &w.sent {
        if !sent.insert(s) {
            v("sms twice", format!("`{s}` was sent twice"));
        }
    }
    out.extend(resolution(w));
    out
}

/// Evidence once and maker-checker, over every resolution (ADR-0058): no evidence resolved two
/// targets, nothing was resolved twice, and a resolution weighing more than its currency's
/// `second_approver_above`, or in a currency with none, has two different approvers.
pub fn resolution(w: &World) -> Vec<Violation> {
    let mut out = Vec::new();
    let mut evidence: BTreeMap<&(&'static str, String), &str> = BTreeMap::new();
    let mut targets = BTreeSet::new();
    for r in &w.ledger.resolutions {
        if !targets.insert(&r.target) {
            out.push(Violation {
                invariant: "evidence once",
                detail: format!("{} was resolved twice", r.target),
            });
        }
        if let Some(other) = evidence.insert(&r.evidence, &r.target) {
            out.push(Violation {
                invariant: "evidence once",
                detail: format!(
                    "{} {} resolved both {other} and {}",
                    r.evidence.0, r.evidence.1, r.target
                ),
            });
        }
        let Some(a) = &r.weight else { continue };
        let two = match w.ledger.second_approver_above.get(&a.currency) {
            Some(t) => a.minor > *t,
            None => true,
        };
        let distinct: BTreeSet<&String> = r.approvers.iter().collect();
        if two && distinct.len() < 2 {
            out.push(Violation {
                invariant: "maker-checker",
                detail: format!(
                    "{} moved {} {} with approvers {:?}",
                    r.target, a.minor, a.currency, r.approvers
                ),
            });
        }
    }
    out
}

/// The `rail_contradiction` exceptions of hold `id`, and its journal entries (ADR-0065).
fn contradictions(w: &World, id: &str) -> (usize, usize) {
    let exceptions = w
        .ledger
        .escalations
        .iter()
        .filter(|e| e.kind == "exception" && e.hold.as_deref() == Some(id))
        .filter(|e| {
            crate::json::parse(&e.context)
                .ok()
                .and_then(|c| c.get("cause").cloned())
                == Some(crate::json::Json::Str(crate::contradiction::CAUSE.into()))
        })
        .count();
    let entries = w
        .journal
        .iter()
        .filter(|e| e.kind == crate::contradiction::CAUSE)
        .filter(|e| {
            crate::json::parse(&e.payload)
                .ok()
                .and_then(|p| p.get("holdId").cloned())
                == Some(crate::json::Json::Str(id.into()))
        })
        .count();
    (exceptions, entries)
}

/// No orphan after resolution (ADR-0058): once the rails have settled and the team has resolved,
/// nothing whose evidence is final is left open. A request the rail never decides
/// (`stuck_pending`), a collection whose deposit contradicts its rail, a plain probe, and an
/// exception whose hold is still open may stay.
pub fn unresolved(w: &World) -> Vec<Violation> {
    let mut out = Vec::new();
    let done = |t: &str| w.ledger.resolutions.iter().any(|r| r.target == t);
    let mut v = |detail: String| {
        out.push(Violation {
            invariant: "no orphan",
            detail,
        })
    };
    for e in &w.ledger.escalations {
        if done(&e.id) {
            continue;
        }
        let Some(h) = e
            .hold
            .as_ref()
            .and_then(|h| w.ledger.holds.get(h).map(|r| (h, r)))
        else {
            continue;
        };
        let (id, r) = h;
        match e.kind {
            "hold" | "collection" if r.state == HoldState::Escalated => {
                let (Some(b), Some(k)) = (&r.binding, &r.key) else {
                    v(format!(
                        "escalation {} of {id}, never sent, is still open",
                        e.id
                    ));
                    continue;
                };
                let key = (b.clone(), k.clone());
                let mine = w.ledger.keys.get(&key).is_some_and(|x| &x.hold == id);
                let fate = w.rails.requests.get(&key).map(|q| &q.fate);
                let decided = match fate {
                    _ if !mine => true,
                    None => true,
                    Some(Final::Pending(_)) => false,
                    Some(Final::Committed(_)) => r.kind != HoldKind::Collection || r.deposited > 0,
                    Some(Final::Aborted(_)) => r.kind != HoldKind::Collection || r.deposited == 0,
                };
                if decided {
                    v(format!(
                        "escalation {} of {id} is still open, with its rail at {fate:?}",
                        e.id
                    ));
                }
            }
            "exception"
                if !matches!(
                    r.state,
                    HoldState::Reserved | HoldState::Pending | HoldState::Escalated
                ) =>
            {
                v(format!(
                    "exception {} is still open, though {id} is {:?}",
                    e.id, r.state
                ));
            }
            _ => {}
        }
    }
    for s in w.ledger.suspense.iter().filter(|s| !s.released) {
        v(format!(
            "suspense escalation {} is still open",
            s.escalation
        ));
    }
    for (i, u) in w
        .ledger
        .unattributed
        .iter()
        .enumerate()
        .filter(|(_, u)| !u.released)
    {
        v(format!(
            "unattributed record u{i} ({}) is still open",
            u.rail_ref
        ));
    }
    out
}

/// What crash equivalence compares: the ledger and journal, with hold and escalation ids
/// renamed by creation order, the rails' effects, the defer rows and what was sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    balances: Vec<(String, String, i128)>,
    holds: Vec<(String, String, i128)>,
    escalations: Vec<(String, Option<String>)>,
    journal: Vec<(String, String)>,
    rails: Vec<(String, String, String)>,
    defers: Vec<String>,
    sent: Vec<String>,
}

fn renamer(w: &World) -> BTreeMap<String, String> {
    let mut names = BTreeMap::new();
    for (i, id) in w.ledger.order.iter().enumerate() {
        names.insert(id.clone(), format!("#{i}"));
    }
    for (i, e) in w.ledger.escalations.iter().enumerate() {
        names.insert(e.id.clone(), format!("!{i}"));
    }
    names
}

fn rename(names: &BTreeMap<String, String>, text: &str) -> String {
    let mut s = text.to_owned();
    for (from, to) in names {
        s = s.replace(&format!("\"{from}\""), &format!("\"{to}\""));
        s = s.replace(&format!("hold:{from}"), &format!("hold:{to}"));
    }
    s
}

/// The snapshot of `w`.
pub fn snapshot(w: &World) -> Snapshot {
    let names = renamer(w);
    let r = |t: &str| rename(&names, t);
    let mut balances: Vec<_> = w
        .ledger
        .balances()
        .filter(|(_, b)| **b != 0)
        .map(|((a, c), b)| (r(a), c.clone(), *b))
        .collect();
    balances.sort();
    let holds = w
        .ledger
        .order
        .iter()
        .filter_map(|id| w.ledger.holds.get(id))
        .map(|h| {
            (
                format!("{:?}", h.kind),
                format!("{:?}", h.state),
                h.amount.minor,
            )
        })
        .collect();
    let escalations = w
        .ledger
        .escalations
        .iter()
        .map(|e| (e.kind.to_owned(), e.hold.as_ref().map(|h| r(h))))
        .collect();
    // A4's `never_received` is evidence of when a lookup happened, not of what the program did:
    // a retry's later lookup may record it where the run without the crash did not. So are
    // A1′'s `abort_reported` and `until_before_abort_final` (ADR-0064), which follow from when
    // the first failure report was. So is P1.4's `rail_contradiction` (ADR-0065), which follows
    // from when the runtime next reads the rails' reports.
    let journal = w
        .journal
        .iter()
        .filter(|e| {
            !matches!(
                e.kind.as_str(),
                "never_received"
                    | "abort_reported"
                    | "until_before_abort_final"
                    | "rail_contradiction"
            )
        })
        .map(|e| (e.kind.clone(), r(&e.payload)))
        .collect();
    let mut rails: Vec<_> = w
        .rails
        .requests
        .iter()
        .map(|((b, k), q)| (b.clone(), k.clone(), format!("{:?}", q.fate)))
        .collect();
    rails.sort();
    let defers = w
        .defers
        .iter()
        .map(|d| {
            format!(
                "{} {:?} {:?} refused={} interrupted={} stopped={}",
                d.defer_id, d.state, d.arm, d.refused, d.interrupted, d.stopped
            )
        })
        .collect();
    let mut sent: Vec<String> = w
        .sent
        .iter()
        .map(|s| s.split_once('|').map_or(s.clone(), |(_, t)| t.to_owned()))
        .collect();
    sent.sort();
    Snapshot {
        balances,
        holds,
        escalations,
        journal,
        rails,
        defers,
        sent,
    }
}

/// Crash equivalence: `got` ends as `want` did, up to renaming; the first difference otherwise.
pub fn equivalent(got: &World, want: &World) -> Option<Violation> {
    let (g, w) = (snapshot(got), snapshot(want));
    let diff = |what: &str, a: &dyn std::fmt::Debug, b: &dyn std::fmt::Debug| Violation {
        invariant: "crash equivalence",
        detail: format!("{what}: {a:?} instead of {b:?}"),
    };
    if g.balances != w.balances {
        return Some(diff("balances", &g.balances, &w.balances));
    }
    if g.holds != w.holds {
        return Some(diff("holds", &g.holds, &w.holds));
    }
    if g.escalations != w.escalations {
        return Some(diff("escalations", &g.escalations, &w.escalations));
    }
    if g.journal != w.journal {
        let i = g
            .journal
            .iter()
            .zip(&w.journal)
            .position(|(a, b)| a != b)
            .unwrap_or(g.journal.len().min(w.journal.len()));
        return Some(diff(
            &format!("journal entry {i}"),
            &g.journal.get(i),
            &w.journal.get(i),
        ));
    }
    if g.rails != w.rails {
        return Some(diff("rail effects", &g.rails, &w.rails));
    }
    if g.defers != w.defers {
        return Some(diff("defer rows", &g.defers, &w.defers));
    }
    if g.sent != w.sent {
        return Some(diff("SMS", &g.sent, &w.sent));
    }
    None
}

/// The deadline invariant (ADR-0051 decision D6): each invocation of a flow with `within D` was
/// charged at most `D`, and at most the checker's worst case for it. Only runs without process
/// faults count: crash recovery is outside the deadline (decision D7).
pub fn deadlines(p: &crate::Program, w: &World) -> Vec<Violation> {
    let mut out = Vec::new();
    for (id, inv) in &w.invocations {
        let Some(f) = p.module.functions.iter().find(|f| f.name == inv.flow) else {
            continue;
        };
        let Some(text) = &f.deadline else {
            continue;
        };
        let charged = w.charged.get(id).copied().unwrap_or(0);
        match crate::value::millis(text) {
            Ok(d) if charged > d => out.push(Violation {
                invariant: "deadline",
                detail: format!(
                    "invocation {id} of @{} was charged {charged}ms, over `within {text}`",
                    f.name
                ),
            }),
            Err(e) => out.push(Violation {
                invariant: "deadline",
                detail: format!("@{}: {e}", f.name),
            }),
            _ => {}
        }
        if let Some(wcet) = f.wcet_ms.map(i128::from) {
            if charged > wcet {
                out.push(Violation {
                    invariant: "deadline",
                    detail: format!(
                        "invocation {id} of @{} was charged {charged}ms, over the checker's worst case {wcet}ms",
                        f.name
                    ),
                });
            }
        }
    }
    out
}
