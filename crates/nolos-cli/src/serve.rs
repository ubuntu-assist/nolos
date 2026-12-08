//! `nolos sim serve <files> [--port N]` (ADR-0050 decision 1): the simulator as HTTP rails, for
//! differential testing. Each rail binding of the package is served at `/rail/<binding>` as its
//! adapter describes it, from the simulator's scripted rails; the control endpoints load a
//! scenario (which also runs the simulator's own IR interpreter on it, for its trace), move the
//! shared clock, and report what the rails saw.
//!
//! - `POST /scenario {"flow", "fault": {"name", "arg"} | null}`: the fixture arguments, wallets,
//!   accounts, the merchant the simulated directory finds, and the reference run's trace,
//!   result and violations. Tariffs are functions of the generated code, and a `Pin` argument
//!   is `{"pin": …}` (ADR-0052).
//! - `POST /clock {"now"}`: the rails decide what is due by `now`; the deposits they made.
//! - `GET /flows`: the flows that reach a rail call.
//! - `GET /next`: when the rails next decide something by themselves.
//! - `GET /seen`: the requests and lookups the rails received.
//!
//! A rail answer that never comes is status 599 with `x-sim-no-answer`; the deposits a request
//! made come in `x-sim-deposits`, so the host records them before it reads the answer. The
//! reports the rails made by themselves (ADR-0065) come the same way, in `reports` and
//! `x-sim-reports`, and the callbacks they made (ADR-0068) in `callbacks` and `x-sim-callbacks`:
//! `[{ binding, key, body, headers, signedAt, forged }]`, for the host to sign with its test
//! credentials (or forge, as `forged` says, ADR-0069) and hand to `rt.callbacks.handle`. A
//! callback comes only once it has arrived: a replay six minutes after its original.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;

use nolos_currency::CurrencyTable;
use std::sync::Arc;

use nolos_rails::{
    parse_major, reference_id, Adapter, Custody, Field, Json as Template, KeyFormat, Method, OpDef,
    ParamTy,
};
use nolos_sim::diff::{trace, typed, typed_args};
use nolos_sim::faults::FaultSet;
use nolos_sim::json::{parse, Json};
use nolos_sim::ledger::Ledger;
use nolos_sim::rails::serve::Served;
use nolos_sim::rails::{DepositEvent, Rails};
use nolos_sim::testing::{run_flow, CUSTOMER};
use nolos_sim::value::{HoldKind, HoldRef};
use nolos_sim::{Amount, Program, Sim, Value};

use crate::test::{load, Loaded};
use crate::{EXIT_ERRORS, EXIT_OK};

/// The rails of one scenario, as the generated code meets them.
struct Scenario {
    rails: Rails,
    ledger: Ledger,
    now: i128,
    /// ADR-0072: the key each `uuid_v4` request id was sent for, by binding and id, kept even
    /// when a fault loses the request, so a lookup by the id is recorded under our key.
    reference_ids: BTreeMap<(String, String), String>,
}

/// The FX rate `nolos sim serve` quotes at: from, to, units of `to` per unit of `from`.
const SERVED_RATE: (&str, &str, &str) = ("USD", "XAF", "600");
/// The XAF the simulator's fixtures put on the FX desk when the program has a rate.
const SERVED_DESK_XAF: i128 = nolos_sim::testing::DESK_XAF;

struct State {
    program: Program,
    adapters: BTreeMap<String, Arc<Adapter>>,
    scenario: Option<Scenario>,
}

/// One HTTP request.
struct Http {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    body: String,
}

/// One HTTP answer: status, extra headers, body.
type Reply = (u16, Vec<(String, String)>, String);

fn json_reply(j: &Json) -> Reply {
    (200, Vec::new(), j.canonical())
}

fn error(code: u16, why: &str) -> Reply {
    (
        code,
        Vec::new(),
        Json::Obj(vec![("error".into(), Json::Str(why.to_owned()))]).canonical(),
    )
}

/// Runs the server until the process is stopped.
pub fn serve(paths: &[PathBuf], port: u16) -> u8 {
    let Loaded { mut program, .. } = match load(paths) {
        Ok(l) => l,
        Err(code) => return code,
    };
    // One FX rate, so a flow that converts (`remit`) reaches its rail call: the simulator's
    // fixtures then fund the FX desk, and `/scenario` says so, for the host to do the same.
    if let Ok(rate) = nolos_sim::value::Decimal::parse(SERVED_RATE.2) {
        program
            .rates
            .insert((SERVED_RATE.0.to_owned(), SERVED_RATE.1.to_owned()), rate);
    }
    let mut adapters = BTreeMap::new();
    for r in &program.module.rails {
        let name = r.adapter.rsplit("::").next().unwrap_or(&r.adapter);
        match program.rails.find(name) {
            Some(b) => {
                adapters.insert(r.name.clone(), Arc::clone(&b.adapter));
            }
            None => {
                eprintln!(
                    "error: `{}` uses `{name}`, which is not an adapter of this package",
                    r.name
                );
                return EXIT_ERRORS;
            }
        }
    }
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("error: cannot listen on port {port}: {e}");
            return EXIT_ERRORS;
        }
    };
    let addr = listener.local_addr().map(|a| a.port()).unwrap_or(port);
    println!("nolos sim serve: listening on http://127.0.0.1:{addr}");
    let _ = std::io::stdout().flush();
    let mut state = State {
        program,
        adapters,
        scenario: None,
    };
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let reply = match read(&mut stream) {
            Ok(req) => route(&mut state, &req),
            Err(e) => error(400, &e),
        };
        let _ = write(&mut stream, &reply);
    }
    EXIT_OK
}

fn read(stream: &mut TcpStream) -> Result<Http, String> {
    let mut r = BufReader::new(stream);
    let mut line = String::new();
    r.read_line(&mut line).map_err(|e| e.to_string())?;
    let mut parts = line.split_whitespace();
    let method = parts.next().ok_or("no method")?.to_owned();
    let path = parts.next().ok_or("no path")?.to_owned();
    let mut headers = BTreeMap::new();
    loop {
        let mut h = String::new();
        r.read_line(&mut h).map_err(|e| e.to_string())?;
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let n: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; n];
    r.read_exact(&mut body).map_err(|e| e.to_string())?;
    Ok(Http {
        method,
        path,
        headers,
        body: String::from_utf8(body).map_err(|e| e.to_string())?,
    })
}

fn write(stream: &mut TcpStream, (code, headers, body): &Reply) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {code} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n",
        body.len()
    );
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(body.as_bytes())?;
    stream.flush()
}

fn route(state: &mut State, req: &Http) -> Reply {
    let path = req.path.split('?').next().unwrap_or("");
    let result = match (req.method.as_str(), path) {
        ("POST", "/scenario") => scenario(state, &req.body),
        ("POST", "/clock") => clock(state, &req.body),
        ("GET", "/next") => Ok(json_reply(&next(state))),
        ("GET", "/flows") => Ok(json_reply(&Json::Arr(
            nolos_sim::diff::rail_flows(&state.program.module)
                .iter()
                .map(|f| s(f))
                .collect(),
        ))),
        ("GET", "/seen") => Ok(json_reply(&seen(state))),
        (_, p) if p.starts_with("/rail/") => rail(state, req, &p["/rail/".len()..]),
        _ => Err(format!("no route {} {path}", req.method)),
    };
    result.unwrap_or_else(|e| error(500, &e))
}

fn s(t: &str) -> Json {
    Json::Str(t.to_owned())
}

/// A typed value of a fault's argument (`{"int": "45000"}`, `{"amount": …}`, `{"str": …}`).
fn untyped(j: &Json) -> Result<Value, String> {
    let Json::Obj(m) = j else {
        return Err("a typed value is an object".into());
    };
    let (kind, v) = m.first().ok_or("an empty typed value")?;
    Ok(match kind.as_str() {
        "int" => Value::Int(v.as_str().and_then(|t| t.parse().ok()).ok_or("a bad int")?),
        "str" => Value::Str(v.as_str().ok_or("a bad str")?.to_owned()),
        "amount" => {
            let minor = v
                .get("minor")
                .and_then(Json::as_str)
                .and_then(|t| t.parse().ok());
            let currency = v.get("currency").and_then(Json::as_str);
            let scale = match v.get("scale") {
                Some(Json::Num(n)) => n.parse().ok(),
                _ => None,
            };
            match (minor, currency, scale) {
                (Some(m), Some(c), Some(sc)) => {
                    Value::Amount(Amount::of(m, c, sc).map_err(|e| e.to_string())?)
                }
                _ => return Err("a bad amount".into()),
            }
        }
        other => return Err(format!("no typed kind `{other}`")),
    })
}

fn scenario(state: &mut State, body: &str) -> Result<Reply, String> {
    let req = parse(body)?;
    let flow = req.get("flow").and_then(Json::as_str).ok_or("no flow")?;
    let mut set = FaultSet::default();
    if let Some(f @ Json::Obj(_)) = req.get("fault") {
        let name = f
            .get("name")
            .and_then(Json::as_str)
            .ok_or("a fault has a name")?;
        let args: Vec<Value> = match f.get("arg") {
            Some(Json::Null) | None => Vec::new(),
            Some(a) => vec![untyped(a)?],
        };
        set.add(name, &args).map_err(|e| e.to_string())?;
    }
    let p = &state.program;
    // The simulator's own run of the same scenario: the reference (ADR-0050 decision 2).
    let r = run_flow(p, flow, &set, None);
    let world = r.world.as_deref().ok_or("the reference left no world")?;
    let reference = Json::Obj(vec![
        ("trace".into(), trace(world)),
        (
            "result".into(),
            match &r.result {
                Ok(()) => Json::Null,
                Err(e) => s(&e.to_string()),
            },
        ),
        (
            "violations".into(),
            Json::Arr(
                r.violations
                    .iter()
                    .map(|v| s(&format!("{}: {}", v.invariant, v.detail)))
                    .collect(),
            ),
        ),
    ]);
    let args = typed_args(p, flow).map_err(|e| e.to_string())?;
    // The fixtures' wallets, as the reference opened them.
    let fixtures = Sim::with_fixtures(p).map_err(|e| e.to_string())?;
    let wallets = fixtures
        .w
        .ledger
        .balances()
        .filter_map(|((account, c), b)| {
            let id = account.strip_prefix("wallet:")?;
            Some(Json::Arr(vec![s(id), s(c), Json::Str(b.to_string())]))
        })
        .collect();
    let accounts = p
        .accounts
        .iter()
        .map(|(name, (id, c))| (name.clone(), Json::Arr(vec![s(id), s(c)])))
        .collect();
    // The merchant the simulated directory finds (ADR-0052), for the host's own directory.
    let merchant = match fixtures.w.fixtures.get("test_merchant") {
        Some(m) => typed(m).map_err(|e| e.to_string())?,
        None => Json::Null,
    };
    let bindings: Vec<(String, String)> = p
        .module
        .rails
        .iter()
        .map(|r| (r.name.clone(), r.adapter.clone()))
        .collect();
    let mut rails = Rails::new(&bindings, &p.rails).map_err(|e| e.to_string())?;
    let mut rail_set = set.clone();
    (
        rail_set.crash_after,
        rail_set.host_retry,
        rail_set.reuse_key,
    ) = (None, None, false);
    for (b, _) in &bindings {
        rails.faults.insert(b.clone(), rail_set.clone());
    }
    rails.deposit_events = Some(Vec::new());
    rails.balances.insert(CUSTOMER.to_owned(), 100_000);
    state.scenario = Some(Scenario {
        rails,
        ledger: Ledger::new(),
        now: 1_000,
        reference_ids: BTreeMap::new(),
    });
    let shown = bindings
        .iter()
        .map(|(b, a)| Json::Arr(vec![s(b), s(a.rsplit("::").next().unwrap_or(a))]))
        .collect();
    Ok(json_reply(&Json::Obj(vec![
        ("bindings".into(), Json::Arr(shown)),
        ("args".into(), Json::Arr(args)),
        ("wallets".into(), Json::Arr(wallets)),
        ("accounts".into(), Json::Obj(accounts)),
        ("merchant".into(), merchant),
        // The FX rate the reference quotes at, and the desk its fixtures funded.
        (
            "fx".into(),
            Json::Obj(vec![
                ("from".into(), s(SERVED_RATE.0)),
                ("to".into(), s(SERVED_RATE.1)),
                ("rate".into(), s(SERVED_RATE.2)),
                ("desk".into(), s(&SERVED_DESK_XAF.to_string())),
            ]),
        ),
        ("reference".into(), reference),
    ])))
}

fn current(state: &mut State) -> Result<&mut Scenario, String> {
    state
        .scenario
        .as_mut()
        .ok_or_else(|| "no scenario loaded".to_owned())
}

fn deposits(sc: &mut Scenario) -> Json {
    let events: Vec<DepositEvent> = sc
        .rails
        .deposit_events
        .as_mut()
        .map(std::mem::take)
        .unwrap_or_default();
    Json::Arr(
        events
            .iter()
            .map(|d| {
                Json::Obj(vec![
                    ("binding".into(), s(&d.binding)),
                    ("railRef".into(), s(&d.rail_ref)),
                    ("minor".into(), Json::Str(d.amount.minor.to_string())),
                    ("currency".into(), s(&d.amount.currency)),
                    ("scale".into(), Json::Num(d.amount.scale.to_string())),
                    ("key".into(), s(&d.key)),
                ])
            })
            .collect(),
    )
}

/// The reports the rails made by themselves since the last answer (P1.4, ADR-0065), for the host
/// to settle with its `ReportLog`: `[{ binding, key, reported }]`.
fn reports(sc: &mut Scenario) -> Json {
    Json::Arr(
        std::mem::take(&mut sc.rails.reports)
            .iter()
            .map(|r| {
                Json::Obj(vec![
                    ("binding".into(), s(&r.binding)),
                    ("key".into(), s(&r.key)),
                    ("reported".into(), s(r.reported)),
                ])
            })
            .collect(),
    )
}

/// The callbacks the rails made since the last answer (P1.3, ADR-0068): the body as the text the
/// host signs, and the headers the rail sets besides the signature.
fn callbacks(sc: &mut Scenario) -> Json {
    Json::Arr(
        sc.rails
            .arrived(sc.now)
            .iter()
            .map(|c| {
                Json::Obj(vec![
                    ("binding".into(), s(&c.binding)),
                    ("key".into(), s(&c.key)),
                    ("body".into(), s(&c.body.canonical())),
                    (
                        "headers".into(),
                        Json::Obj(c.headers.iter().map(|(k, v)| (k.clone(), s(v))).collect()),
                    ),
                    ("signedAt".into(), Json::Num(c.signed_at.to_string())),
                    (
                        "forged".into(),
                        c.forged.map_or(Json::Null, |f| s(f.name())),
                    ),
                ])
            })
            .collect(),
    )
}

fn clock(state: &mut State, body: &str) -> Result<Reply, String> {
    let req = parse(body)?;
    let now: i128 = req
        .get("now")
        .and_then(|n| match n {
            Json::Num(t) | Json::Str(t) => t.parse().ok(),
            _ => None,
        })
        .ok_or("no now")?;
    let sc = current(state)?;
    sc.now = now;
    sc.rails
        .advance(&mut sc.ledger, now)
        .map_err(|e| e.to_string())?;
    Ok(json_reply(&Json::Obj(vec![
        ("deposits".into(), deposits(sc)),
        ("reports".into(), reports(sc)),
        ("callbacks".into(), callbacks(sc)),
    ])))
}

fn next(state: &mut State) -> Json {
    let n = state.scenario.as_ref().and_then(|sc| sc.rails.next_event());
    Json::Obj(vec![(
        "next".into(),
        n.map_or(Json::Null, |t| Json::Num(t.to_string())),
    )])
}

fn seen(state: &mut State) -> Json {
    let pairs = |v: &[(String, String)]| {
        Json::Arr(v.iter().map(|(a, b)| Json::Arr(vec![s(a), s(b)])).collect())
    };
    match &state.scenario {
        Some(sc) => Json::Obj(vec![
            ("posts".into(), pairs(&sc.rails.posts)),
            ("lookups".into(), pairs(&sc.rails.lookups)),
        ]),
        None => Json::Obj(Vec::new()),
    }
}

/// `%3A` and the like.
fn decode(t: &str) -> String {
    let b = t.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&t[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn method(m: Method) -> &'static str {
    match m {
        Method::Get => "GET",
        Method::Post => "POST",
        Method::Put => "PUT",
        Method::Patch => "PATCH",
    }
}

/// The placeholders of `template` (`/responses/{key}`) bound by `path`, if it matches.
fn matches(template: &str, path: &str) -> Option<BTreeMap<String, String>> {
    let (t, p): (Vec<&str>, Vec<&str>) = (template.split('/').collect(), path.split('/').collect());
    if t.len() != p.len() {
        return None;
    }
    let mut out = BTreeMap::new();
    for (a, b) in t.iter().zip(&p) {
        match a.strip_prefix('{').and_then(|x| x.strip_suffix('}')) {
            Some(name) => {
                out.insert(name.to_owned(), decode(b));
            }
            None if a == b => {}
            None => return None,
        }
    }
    Some(out)
}

/// The value the template puts at parameter `index`'s `field`, read from `body`.
fn param<'b>(t: &Template, body: &'b Json, index: usize, field: Field) -> Option<&'b Json> {
    match t {
        Template::Param { index: i, field: f } if *i == index && *f == field => Some(body),
        Template::Object(members) => members
            .iter()
            .find_map(|(k, sub)| param(sub, body.get(k)?, index, field)),
        Template::Array(items) => {
            let got = body.as_arr()?;
            items
                .iter()
                .zip(got)
                .find_map(|(sub, b)| param(sub, b, index, field))
        }
        _ => None,
    }
}

fn rail(state: &mut State, req: &Http, rest: &str) -> Result<Reply, String> {
    let (binding, path) = match rest.split_once('/') {
        Some((b, p)) => (decode(b), format!("/{p}")),
        None => (decode(rest), "/".to_owned()),
    };
    let adapter = Arc::clone(
        state
            .adapters
            .get(&binding)
            .ok_or_else(|| format!("no binding `{binding}`"))?,
    );
    let adapter = &*adapter;
    let sc = current(state)?;
    let now = sc.now;
    for o in &adapter.ops {
        if method(o.http.method) == req.method && matches(&o.http.path, &path).is_some() {
            return request(sc, adapter, o, &binding, req, now);
        }
    }
    for o in &adapter.ops {
        if method(o.lookup.method) != req.method {
            continue;
        }
        let Some(vars) = matches(&o.lookup.path, &path) else {
            continue;
        };
        let wire = vars.get("key").ok_or("a lookup path has no {key}")?.clone();
        // ADR-0072: a `uuid_v4` rail is asked by the id it was sent; the request it names is
        // kept under our key.
        let key = match adapter.key_format {
            KeyFormat::AsIs => wire,
            KeyFormat::UuidV4 => sc
                .reference_ids
                .get(&(binding.clone(), wire.clone()))
                .cloned()
                .unwrap_or(wire),
        };
        // Several operations may share one lookup: answer as the one sent under the key.
        let op = sc
            .rails
            .requests
            .get(&(binding.clone(), key.clone()))
            .map_or_else(|| o.name.clone(), |r| r.op.clone());
        let served = sc
            .rails
            .serve_lookup(&mut sc.ledger, &binding, &op, &key, now)
            .map_err(|e| e.to_string())?;
        return Ok(answer(sc, served));
    }
    Err(format!("`{binding}` has no endpoint {} {path}", req.method))
}

fn request(
    sc: &mut Scenario,
    adapter: &Adapter,
    o: &OpDef,
    binding: &str,
    req: &Http,
    now: i128,
) -> Result<Reply, String> {
    let body = parse(&req.body)?;
    let in_body = || {
        param(&o.request, &body, o.key_index(), Field::Whole)
            .and_then(Json::as_str)
            .map(str::to_owned)
    };
    let key = match (&adapter.key_header, adapter.key_format) {
        // ADR-0072: the header has the UUID; our key is in the body (N0925 makes it so).
        (header, KeyFormat::UuidV4) => {
            let key = in_body().ok_or("the request carries no key")?;
            let sent = match header {
                Some(h) => req.headers.get(&h.to_ascii_lowercase()).cloned(),
                None => Some(reference_id(&key)),
            };
            if sent.as_deref() != Some(reference_id(&key).as_str()) {
                return Err(format!(
                    "the request id {sent:?} is not the UUID of its key `{key}` (ADR-0072)"
                ));
            }
            sc.reference_ids
                .insert((binding.to_owned(), reference_id(&key)), key.clone());
            Some(key)
        }
        (Some(h), KeyFormat::AsIs) => req.headers.get(&h.to_ascii_lowercase()).cloned(),
        (None, KeyFormat::AsIs) => in_body(),
    }
    .ok_or("the request carries no key")?;
    let currency = param(&o.request, &body, 0, Field::Currency)
        .and_then(Json::as_str)
        .ok_or("the request carries no currency")?
        .to_owned();
    let scale = CurrencyTable::iso()
        .scale(&currency)
        .ok_or("an unknown currency")?;
    let minor = param(&o.request, &body, 0, Field::Amount)
        .and_then(Json::as_str)
        .and_then(|t| parse_major(t, scale))
        .ok_or("the request carries no amount")?;
    let party = o
        .params
        .iter()
        .position(|p| p.ty == ParamTy::Msisdn)
        .and_then(|i| param(&o.request, &body, i, Field::Whole))
        .and_then(Json::as_str)
        .map(str::to_owned);
    let kind = if o.custody == Custody::Internal {
        HoldKind::Collection
    } else {
        HoldKind::Hold
    };
    let hold = HoldRef {
        id: format!("served-{key}"),
        kind,
        binding: Some(binding.to_owned()),
        amount: Amount::of(minor, &currency, scale).map_err(|e| e.to_string())?,
        expiry: 0,
    };
    let served = sc
        .rails
        .serve(
            &mut sc.ledger,
            binding,
            &o.name,
            &hold,
            &key,
            party.as_deref(),
            now,
        )
        .map_err(|e| e.to_string())?;
    Ok(answer(sc, served))
}

fn answer(sc: &mut Scenario, served: Served) -> Reply {
    let deposits = vec![
        ("x-sim-deposits".to_owned(), deposits(sc).canonical()),
        ("x-sim-reports".to_owned(), reports(sc).canonical()),
        ("x-sim-callbacks".to_owned(), callbacks(sc).canonical()),
    ];
    match served {
        Served::NoAnswer => {
            let mut h = deposits;
            h.push(("x-sim-no-answer".into(), "1".into()));
            (599, h, "{}".into())
        }
        Served::Status(code) => (code, deposits, "{}".into()),
        Served::Body(j) => (200, deposits, j.canonical()),
    }
}
