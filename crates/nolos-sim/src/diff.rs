//! What differential testing compares (ADR-0050 decision 2): a run's trace as JSON, the fixture
//! arguments of a flow, and values in the typed form a host rebuilds them from. The TypeScript
//! harness (`runtime/ts/test/diff.test.ts`) builds the same trace from the generated code's run
//! and compares the two after renaming ids through a bijection.

use crate::interp::Interp;
use crate::json::Json;
use crate::run::Sim;
use crate::value::{HoldKind, Value};
use crate::world::World;
use crate::{Program, SimError};

fn s(t: &str) -> Json {
    Json::Str(t.to_owned())
}

fn obj(m: Vec<(&str, Json)>) -> Json {
    Json::Obj(m.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

/// A journal payload or an escalation's context as JSON; none is `null`, and text that is not
/// JSON stays text.
fn payload(text: &str) -> Json {
    if text.is_empty() {
        return Json::Null;
    }
    crate::json::parse(text).unwrap_or_else(|_| s(text))
}

/// The trace of `w`: balances, holds, journal, escalations, outbox and rail requests.
pub fn trace(w: &World) -> Json {
    let mut balances: Vec<Json> = w
        .ledger
        .balances()
        .filter(|(_, b)| **b != 0)
        .map(|((account, currency), b)| {
            Json::Arr(vec![s(account), s(currency), Json::Str(b.to_string())])
        })
        .collect();
    balances.sort_by_key(Json::canonical);
    let holds = w
        .ledger
        .order
        .iter()
        .filter_map(|id| {
            let r = w.ledger.holds.get(id)?;
            let kind = if r.kind == HoldKind::Hold {
                "hold"
            } else {
                "collection"
            };
            Some(Json::Arr(vec![
                s(id),
                s(kind),
                s(&format!("{:?}", r.state)),
                Json::Str(r.amount.minor.to_string()),
                s(&r.amount.currency),
            ]))
        })
        .collect();
    let journal = w
        .journal
        .iter()
        .map(|e| Json::Arr(vec![s(&e.kind), payload(&e.payload)]))
        .collect();
    let escalations = w
        .ledger
        .escalations
        .iter()
        .map(|e| {
            // The hold it escalated, if it escalated one (an exception escalates none).
            let hold = if matches!(e.kind, "hold" | "collection") {
                e.hold.as_deref().map_or(Json::Null, s)
            } else {
                Json::Null
            };
            Json::Arr(vec![s(e.kind), hold, payload(&e.context)])
        })
        .collect();
    let pairs = |v: &[(String, String)]| {
        Json::Arr(v.iter().map(|(a, b)| Json::Arr(vec![s(a), s(b)])).collect())
    };
    obj(vec![
        ("balances", Json::Arr(balances)),
        ("holds", Json::Arr(holds)),
        ("journal", Json::Arr(journal)),
        ("escalations", Json::Arr(escalations)),
        ("outbox", Json::Arr(w.sent.iter().map(|t| s(t)).collect())),
        ("posts", pairs(&w.rails.posts)),
        ("lookups", pairs(&w.rails.lookups)),
    ])
}

/// The fixture arguments `nolos test` gives `flow` (ADR-0047 decision 11).
pub fn fixture_args(p: &Program, flow: &str) -> Result<Vec<Value>, SimError> {
    let sim = Sim::with_fixtures(p)?;
    let f = Interp { p }.func(flow)?;
    let mut n = 0;
    f.params
        .iter()
        .map(|&v| {
            let t = f
                .value_ty(v)
                .ok_or_else(|| SimError::Ir(format!("@{flow}: an untyped parameter")))?;
            sim.fixture_for(t, flow, &mut n)
        })
        .collect()
}

/// The fixture arguments of `flow`, typed for a host to rebuild; a `Pin` is `{"pin": …}`, so the
/// host can make one (ADR-0052).
pub fn typed_args(p: &Program, flow: &str) -> Result<Vec<Json>, SimError> {
    let f = Interp { p }.func(flow)?;
    let args = fixture_args(p, flow)?;
    f.params
        .iter()
        .zip(&args)
        .map(|(&v, a)| match (f.value_ty(v), a) {
            (Some(nolos_ir::Ty::Con(name, _)), Value::Str(t)) if name == "Pin" => {
                Ok(obj(vec![("pin", s(t))]))
            }
            _ => typed(a),
        })
        .collect()
}

/// `v` in the typed form of `tests/vectors/idemkey.json`, for a host to rebuild.
pub fn typed(v: &Value) -> Result<Json, SimError> {
    Ok(match v {
        Value::Unit => obj(vec![("unit", Json::Null)]),
        Value::Int(n) => obj(vec![("int", Json::Str(n.to_string()))]),
        Value::Bool(b) => obj(vec![("bool", Json::Bool(*b))]),
        Value::Str(t) => obj(vec![("str", s(t))]),
        Value::Amount(a) => obj(vec![(
            "amount",
            obj(vec![
                ("minor", Json::Str(a.minor.to_string())),
                ("currency", s(&a.currency)),
                ("scale", Json::Num(a.scale.to_string())),
            ]),
        )]),
        Value::Wallet(id) => obj(vec![("wallet", s(id))]),
        Value::List(items) => obj(vec![(
            "list",
            Json::Arr(items.iter().map(typed).collect::<Result<_, _>>()?),
        )]),
        Value::Record(_, fields) => obj(vec![(
            "record",
            Json::Obj(
                fields
                    .iter()
                    .map(|(k, x)| Ok((k.clone(), typed(x)?)))
                    .collect::<Result<_, SimError>>()?,
            ),
        )]),
        other => return Err(SimError::Runtime(format!("no typed form for {other:?}"))),
    })
}

/// The flows of `module` that reach a rail call, through any calls.
pub fn rail_flows(module: &nolos_ir::Module) -> Vec<String> {
    use nolos_ir::{FnKind, Item, Op};
    let calls = |name: &str| -> (bool, Vec<String>) {
        let Some(f) = module.functions.iter().find(|f| f.name == name) else {
            return (false, Vec::new());
        };
        let insts = f.blocks.iter().flat_map(|b| &b.insts);
        let rail = insts.clone().any(|i| i.op == Op::RailCall);
        let callees = insts
            .filter(|i| i.op == Op::Call)
            .filter_map(|i| match i.items.first() {
                Some(Item::Call(n, _)) => Some(n.trim_start_matches('@').to_owned()),
                _ => None,
            })
            .chain(
                module
                    .defers
                    .iter()
                    .filter(|d| d.committed.starts_with(name))
                    .flat_map(|d| [d.committed.clone(), d.aborted.clone(), d.timeout.clone()]),
            )
            .collect();
        (rail, callees)
    };
    let reaches = |root: &str| {
        let mut seen = std::collections::BTreeSet::new();
        let mut todo = vec![root.to_owned()];
        while let Some(n) = todo.pop() {
            if !seen.insert(n.clone()) {
                continue;
            }
            let (rail, next) = calls(&n);
            if rail {
                return true;
            }
            todo.extend(next);
        }
        false
    };
    module
        .functions
        .iter()
        .filter(|f| f.kind == FnKind::Flow && reaches(&f.name))
        .map(|f| f.name.clone())
        .collect()
}
