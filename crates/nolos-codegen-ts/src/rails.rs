//! `rails/<file>.ts`: a typed client for each adapter a package's bindings use (ADR-0037
//! decision 9). The client is a thin wrapper: the adapter becomes a `RailSpec` literal, and
//! `HttpRail` in `@nolos/runtime` does the mapping and the `Unknown` rules.
//!
//! Generated code passes the key last (the IR moves it there), so each method takes the other
//! arguments in order, then the key, and gives `HttpRail` the adapter's own order.

use std::fmt::Write as _;

use nolos_rails::{
    CallbackAuth, CallbackKey, CallbackUrl, Custody, Endpoint, Field, Idempotency, Json, OpDef,
    ParamTy, RailFile, Rails,
};

use crate::emit::{ident, json};
use crate::File;

fn endpoint(e: &Endpoint) -> String {
    format!(
        "{{ method: {}, path: {} }}",
        json(e.method.as_str()),
        json(&e.path)
    )
}

fn path(p: &[String]) -> String {
    let segs: Vec<String> = p.iter().map(|s| json(s)).collect();
    format!("[{}]", segs.join(", "))
}

fn template(j: &Json, indent: usize) -> String {
    let pad = "  ".repeat(indent + 1);
    let close = "  ".repeat(indent);
    match j {
        Json::Object(members) if members.is_empty() => "{ t: \"object\", members: [] }".to_owned(),
        Json::Object(members) => {
            let items: Vec<String> = members
                .iter()
                .map(|(k, v)| format!("{pad}[{}, {}],", json(k), template(v, indent + 1)))
                .collect();
            format!(
                "{{ t: \"object\", members: [\n{}\n{close}] }}",
                items.join("\n")
            )
        }
        Json::Array(items) => {
            let items: Vec<String> = items.iter().map(|v| template(v, indent)).collect();
            format!("{{ t: \"array\", items: [{}] }}", items.join(", "))
        }
        Json::Str(s) => format!("{{ t: \"string\", value: {} }}", json(s)),
        Json::Int(n) => format!("{{ t: \"int\", value: \"{n}\" }}"),
        Json::Bool(b) => format!("{{ t: \"bool\", value: {b} }}"),
        Json::Null => "{ t: \"null\" }".to_owned(),
        Json::Param { index, field } => {
            let f = match field {
                Field::Whole => "whole",
                Field::Amount => "amount",
                Field::Currency => "currency",
            };
            format!("{{ t: \"param\", index: {index}, field: \"{f}\" }}")
        }
    }
}

fn op_spec(o: &OpDef) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "    {}: {{", ident(&o.name));
    let custody = match o.custody {
        Custody::Outbound => "outbound",
        Custody::Internal => "internal",
    };
    let _ = writeln!(s, "      custody: \"{custody}\",");
    let _ = writeln!(s, "      keyIndex: {},", o.key_index());
    let _ = writeln!(s, "      http: {},", endpoint(&o.http));
    if let Some(st) = &o.status {
        let _ = writeln!(s, "      status: {},", endpoint(st));
    }
    let _ = writeln!(s, "      lookup: {},", endpoint(&o.lookup));
    let _ = writeln!(s, "      request: {},", template(&o.request, 3));
    let r = &o.response;
    let _ = writeln!(s, "      response: {{");
    let _ = writeln!(s, "        status: {},", path(&r.status));
    let _ = writeln!(s, "        reference: {},", path(&r.reference));
    if let Some(a) = &r.amount {
        let _ = writeln!(s, "        amount: {},", path(a));
    }
    if let Some(a) = &r.reason {
        let _ = writeln!(s, "        reason: {},", path(a));
    }
    if let Some(a) = &r.key {
        let _ = writeln!(s, "        key: {},", path(a));
    }
    let caps: Vec<String> = r
        .captures
        .iter()
        .map(|(n, p)| format!("{}: {}", json(n), path(p)))
        .collect();
    let _ = writeln!(s, "        captures: {{ {} }},", caps.join(", "));
    let _ = writeln!(s, "      }},");
    let states: Vec<String> = o
        .map_state
        .iter()
        .map(|(k, v)| format!("{}: \"{}\"", json(k), v.name()))
        .collect();
    let _ = writeln!(s, "      mapState: {{ {} }},", states.join(", "));
    if let Some(c) = &o.callback {
        // How a callback about this operation is read (ADR-0062 D10, ADR-0068).
        let key = match &c.key {
            CallbackKey::Header(h) => format!("{{ header: {} }}", json(h)),
            CallbackKey::Path(p) => format!("{{ path: {} }}", path(p)),
        };
        let mut fields = vec![
            format!("key: {key}"),
            format!("status: {}", path(&c.status)),
        ];
        for (n, p) in [
            ("reference", &c.reference),
            ("amount", &c.amount),
            ("reason", &c.reason),
        ] {
            if let Some(p) = p {
                fields.push(format!("{n}: {}", path(p)));
            }
        }
        let _ = writeln!(s, "      callback: {{ {} }},", fields.join(", "));
    }
    let _ = writeln!(s, "    }},");
    s
}

/// `callbackAuth` and `callbackUrl` of an adapter with callbacks (ADR-0068).
fn callback_settings(a: &nolos_rails::Adapter) -> String {
    let Some(auth) = &a.callback_auth else {
        return String::new();
    };
    let scheme = json(auth.scheme());
    let auth = match auth {
        CallbackAuth::HmacSha256 { header, timestamp } => format!(
            "{{ scheme: {scheme}, header: {}, timestamp: {} }}",
            json(header),
            json(timestamp)
        ),
        CallbackAuth::Jws { header } | CallbackAuth::Mtls { header } => {
            format!("{{ scheme: {scheme}, header: {} }}", json(header))
        }
        CallbackAuth::UrlToken | CallbackAuth::None | CallbackAuth::Undecided => {
            format!("{{ scheme: {scheme} }}")
        }
    };
    let url = match &a.callback_url {
        CallbackUrl::Registered => "{ mode: \"registered\" }".to_owned(),
        CallbackUrl::Header(h) => format!("{{ mode: \"header\", header: {} }}", json(h)),
        CallbackUrl::Undecided => "{ mode: \"undecided\" }".to_owned(),
    };
    format!("  callbackAuth: {auth},\n  callbackUrl: {url},\n")
}

fn ts_ty(t: ParamTy) -> &'static str {
    match t {
        ParamTy::Hold => "Hold",
        ParamTy::Collection => "Collection",
        ParamTy::Msisdn => "Msisdn",
        ParamTy::IdemKey => "IdemKey",
        ParamTy::String => "string",
        ParamTy::Int => "bigint",
        ParamTy::Bool => "boolean",
        ParamTy::Reason => "Reason",
    }
}

/// The parameters in the order generated code passes them: the key last.
fn call_order(o: &OpDef) -> Vec<usize> {
    let k = o.key_index();
    (0..o.params.len())
        .filter(|&i| i != k)
        .chain(std::iter::once(k))
        .collect()
}

/// `rails/<stem>.ts` for adapter file `b`: a built-in or one of the package's own (ADR-0062).
pub fn client(b: &RailFile, version: &str) -> File {
    let a = &b.adapter;
    let iface = ident(&a.name);
    let mut out = format!(
        "// Generated by nolos {version} from {}. DO NOT EDIT.\n\n",
        b.source
    );
    let mut types = vec!["HoldOutcome", "HttpRailOptions", "RailClient", "RailSpec"];
    for o in &a.ops {
        for p in &o.params {
            let t = ts_ty(p.ty);
            if t.starts_with(|c: char| c.is_ascii_uppercase()) && !types.contains(&t) {
                types.push(t);
            }
        }
    }
    types.sort_unstable();
    out.push_str("import { HttpRail } from \"@nolos/runtime\";\n");
    out.push_str("import { timeouts } from \"./bindings.js\";\n");
    let _ = writeln!(
        out,
        "import type {{ {} }} from \"@nolos/runtime\";\n",
        types.join(", ")
    );
    let _ = writeln!(
        out,
        "/** `{}`, as `HttpRail` runs it (ADR-0037). */\nexport const spec: RailSpec = {{",
        a.name
    );
    let _ = writeln!(out, "  adapter: {},", json(&a.name));
    let idem = match a.idempotency {
        Idempotency::Replay => "replay",
        Idempotency::Reject => "reject",
    };
    let _ = writeln!(out, "  idempotency: \"{idem}\",");
    if let Some(t) = a.timeout_ms {
        let _ = writeln!(out, "  timeoutMs: {t},");
    }
    let _ = writeln!(
        out,
        "  notFoundFinalAfterMs: {},",
        a.not_found_final_after_ms
    );
    let _ = writeln!(
        out,
        "  idempotencyRetentionMs: {},",
        a.idempotency_retention_ms
    );
    // A1′ (ADR-0064): a failure from this rail is final only this long after it is reported.
    let abort_final = (!a.aborts_final)
        .then_some(a.abort_final_after_ms)
        .flatten();
    if let Some(d) = abort_final {
        let _ = writeln!(out, "  abortFinalAfterMs: {d},");
    }
    if let Some(h) = &a.key_header {
        let _ = writeln!(out, "  keyHeader: {},", json(h));
    }
    // ADR-0072: the rail sees a UUID derived from the key.
    if a.key_format == nolos_rails::KeyFormat::UuidV4 {
        out.push_str("  keyFormat: \"uuid_v4\",\n");
    }
    // ADR-0072 decision 2: provisional settings, refused by a production `connect()`.
    if !a.undecided.is_empty() {
        let names: Vec<String> = a.undecided.iter().map(|n| json(n)).collect();
        let _ = writeln!(out, "  undecided: [{}],", names.join(", "));
    }
    out.push_str(&callback_settings(a));
    out.push_str("  ops: {\n");
    for o in &a.ops {
        out.push_str(&op_spec(o));
    }
    out.push_str("  },\n};\n\n");
    let _ = writeln!(
        out,
        "/** One binding of `{}`: what generated code calls. */\nexport interface {iface} extends RailClient {{",
        a.name
    );
    for o in &a.ops {
        let params: Vec<String> = call_order(o)
            .into_iter()
            .map(|i| {
                let p = &o.params[i];
                format!("{}: {}", ident(&p.name), ts_ty(p.ty))
            })
            .collect();
        let _ = writeln!(
            out,
            "  {}({}): Promise<HoldOutcome>;",
            ident(&o.name),
            params.join(", ")
        );
    }
    out.push_str("}\n\n");
    let _ = writeln!(
        out,
        "/** Connects binding `binding`, e.g. `p2p::Switch`, to the rail at `options.baseUrl`. */\nexport function connect(binding: string, options: HttpRailOptions): {iface} {{\n  // The binding's own timeout, unless the host gives one (ADR-0051).\n  const timeoutMs = options.timeoutMs ?? timeouts[binding];\n  const rail = new HttpRail(binding, spec, timeoutMs === undefined ? options : {{ ...options, timeoutMs }});\n  return {{\n    finality: {{ notFoundFinalAfterMs: spec.notFoundFinalAfterMs, idempotencyRetentionMs: spec.idempotencyRetentionMs{} }},\n    status: (probe) => rail.status(probe),",
        abort_final.map_or(String::new(), |d| format!(", abortFinalAfterMs: {d}"))
    );
    for o in &a.ops {
        let order = call_order(o);
        let given: Vec<String> = order.iter().map(|&i| ident(&o.params[i].name)).collect();
        let adapter_order: Vec<String> = o.params.iter().map(|p| ident(&p.name)).collect();
        let _ = writeln!(
            out,
            "    {}: ({}) => rail.call({}, [{}]),",
            ident(&o.name),
            given.join(", "),
            json(&o.name),
            adapter_order.join(", ")
        );
    }
    if a.deposit_evidence == nolos_rails::DepositEvidence::Lookup {
        // ADR-0073: our own lookup's `Committed` is a collection's deposit.
        out.push_str("    depositEvidence: \"lookup\",\n");
    }
    if a.callback_auth.is_some() {
        // How the runtime's callback handler reads and checks this binding (ADR-0068).
        out.push_str("    callbacks: rail.callbackReader(),\n");
    }
    out.push_str("  };\n}\n");
    File {
        path: format!("rails/{}.ts", b.stem),
        text: out,
    }
}

/// `HttpRail`'s timeout when neither the binding nor its adapter sets one.
const DEFAULT_TIMEOUT_MS: u64 = 30_000;

/// A binding's effective timeout (ADR-0051): its own, else its adapter's, else 30 s.
pub fn effective_timeout(r: &nolos_ir::RailDecl, rails: &Rails) -> u64 {
    let name = r.adapter.rsplit("::").next().unwrap_or(&r.adapter);
    r.timeout_ms
        .or_else(|| rails.find(name).and_then(|b| b.adapter.timeout_ms))
        .unwrap_or(DEFAULT_TIMEOUT_MS)
}

/// `rails/bindings.ts`: every binding of the package and its effective timeout, which each
/// adapter's `connect` uses unless the host gives its own (ADR-0051).
pub fn bindings(decls: &[nolos_ir::RailDecl], version: &str, rails: &Rails) -> File {
    let mut out = format!("// Generated by nolos {version}. DO NOT EDIT.\n\n");
    out.push_str(
        "/** Each rail binding's timeout in milliseconds: its own `timeout`, else its adapter's (ADR-0051). */\nexport const timeouts: Readonly<Record<string, number>> = {\n",
    );
    let mut sorted: Vec<&nolos_ir::RailDecl> = decls.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    for r in sorted {
        let _ = writeln!(out, "  {}: {},", json(&r.name), effective_timeout(r, rails));
    }
    out.push_str("};\n");
    File {
        path: "rails/bindings.ts".to_owned(),
        text: out,
    }
}
