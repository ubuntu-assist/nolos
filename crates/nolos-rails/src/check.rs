//! The loader's checks (ADR-0037 decision 7): the raw tree becomes an [`Adapter`] or a list of
//! diagnostics. N0902 to N0906 and N0911 to N0914; anything else malformed is N0913.

use std::collections::HashSet;

use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_span::Span;

use crate::lex::malformed;
use crate::model::{
    Adapter, AsyncMode, Custody, DepositEvidence, Endpoint, Field, Idempotency, Json, KeyFormat,
    OpDef, Param, ParamTy, Response, Variant,
};
use crate::parse::{EndpointKind, RawClause, RawFile, RawJson, RawOp, SettingV, Spanned};

#[path = "callback.rs"]
mod callback;

/// Operation names every binding already has (`02` §7.2).
pub const RESERVED_OPS: &[&str] = &["expect", "status", "collection"];

struct Cx {
    diags: Vec<Diagnostic>,
}

impl Cx {
    fn err(
        &mut self,
        code: nolos_diagnostics::Code,
        span: Span,
        msg: String,
        label: &str,
        help: &str,
    ) {
        self.diags
            .push(Diagnostic::error(code, msg, Label::new(span, label), help));
    }

    fn bad(&mut self, span: Span, msg: String, label: &str) {
        self.diags.push(*malformed(span, msg, label));
    }
}

/// The settings that may be written `undecided(<value>)` (ADR-0072 decision 2).
pub(crate) const PROVISIONAL: [&str; 5] = [
    "timeout",
    "aborts_final",
    "abort_final_after",
    "not_found_final_after",
    "idempotency_retention",
];

/// Under `key_format = uuid_v4`, every operation's `request` carries `key`: nothing else on the
/// wire names our key, and the rail echoes it to lookups and callbacks (N0925, ADR-0072).
fn key_in_requests(cx: &mut Cx, ops: &[(OpDef, Span)]) {
    fn has(j: &Json, index: usize) -> bool {
        match j {
            Json::Object(m) => m.iter().any(|(_, v)| has(v, index)),
            Json::Array(v) => v.iter().any(|v| has(v, index)),
            Json::Param { index: i, .. } => *i == index,
            _ => false,
        }
    }
    for (o, span) in ops {
        if !has(&o.request, o.key_index()) {
            cx.err(
                codes::N0925,
                *span,
                format!(
                    "operation `{}` does not send `key`, and `key_format = uuid_v4`",
                    o.name
                ),
                "its request carries no `key`",
                "add the key to the request (e.g. `externalId: key`): the rail sees only its \
                 UUID, and echoes our key to lookups and callbacks (ADR-0072)",
            );
        }
    }
}

/// Checks a parsed file.
pub(crate) fn check(raw: RawFile) -> Result<Adapter, Vec<Diagnostic>> {
    let mut cx = Cx { diags: Vec::new() };
    let name = raw.name.v.clone();
    let mut seen = HashSet::new();
    let mut idempotency = None;
    let mut async_modes = None;
    let mut timeout_ms = None;
    let mut max_status_polls = None;
    let mut aborts_final = true;
    let mut abort_final_after_ms = None;
    let mut not_found_final_after_ms = None;
    let mut idempotency_retention_ms = None;
    let mut key_header = None;
    let mut key_format = KeyFormat::AsIs;
    let mut deposit_evidence = DepositEvidence::Deposit;
    let mut undecided = Vec::new();
    let mut callback_auth = None;
    let mut callback_url = None;
    for s in &raw.settings {
        let n = s.name.v.as_str();
        if !seen.insert(n.to_owned()) {
            cx.bad(s.name.span, format!("`{n}` is set twice"), "set again here");
            continue;
        }
        let vspan = s.value.span;
        let wrong = |cx: &mut Cx, what: &str| {
            cx.bad(vspan, format!("`{n}` takes {what}"), "wrong kind of value");
        };
        // ADR-0072 decision 2: a provisional value, used as written and refused in production.
        let value = match &s.value.v {
            SettingV::Undecided(inner) => {
                if !PROVISIONAL.contains(&n) {
                    cx.bad(
                        vspan,
                        format!(
                            "`{n}` cannot be `undecided(…)`: only `{}` or `{}` can",
                            PROVISIONAL[..PROVISIONAL.len() - 1].join("`, `"),
                            PROVISIONAL[PROVISIONAL.len() - 1]
                        ),
                        "not a provisional setting",
                    );
                    continue;
                }
                undecided.push(n.to_owned());
                &**inner
            }
            v => v,
        };
        match (n, value) {
            ("idempotency", SettingV::Idents(v)) if v.len() == 1 => match v[0].as_str() {
                "replay" => idempotency = Some(Idempotency::Replay),
                "reject" => idempotency = Some(Idempotency::Reject),
                _ => wrong(&mut cx, "`replay` or `reject`"),
            },
            ("idempotency", _) => wrong(&mut cx, "`replay` or `reject`"),
            ("async", SettingV::Idents(v)) => {
                let mut modes = Vec::new();
                for m in v {
                    let mode = match m.as_str() {
                        "callback" => AsyncMode::Callback,
                        "poll" => AsyncMode::Poll,
                        _ => {
                            wrong(&mut cx, "`callback`, `poll` or `callback | poll`");
                            break;
                        }
                    };
                    if !modes.contains(&mode) {
                        modes.push(mode);
                    }
                }
                async_modes = Some(modes);
            }
            ("async", _) => wrong(&mut cx, "`callback`, `poll` or `callback | poll`"),
            ("timeout", SettingV::Duration(ms)) => timeout_ms = Some(*ms),
            ("max_status_polls", SettingV::Int(k)) => max_status_polls = Some(*k),
            ("aborts_final", SettingV::Bool(b)) => aborts_final = *b,
            ("abort_final_after", SettingV::Duration(ms)) => abort_final_after_ms = Some(*ms),
            ("not_found_final_after", SettingV::Duration(ms)) => {
                not_found_final_after_ms = Some(*ms);
            }
            ("idempotency_retention", SettingV::Duration(ms)) => {
                idempotency_retention_ms = Some(*ms);
            }
            ("key_header", SettingV::Str(h)) => {
                if h.is_empty() || !h.bytes().all(|b| b == b'-' || b.is_ascii_alphanumeric()) {
                    wrong(&mut cx, "an HTTP header name");
                } else {
                    key_header = Some(h.clone());
                }
            }
            (
                "timeout" | "abort_final_after" | "not_found_final_after" | "idempotency_retention",
                _,
            ) => wrong(&mut cx, "a duration such as `30s`"),
            ("max_status_polls", _) => wrong(&mut cx, "an integer"),
            ("aborts_final", _) => wrong(&mut cx, "`true` or `false`"),
            ("key_header", _) => wrong(&mut cx, "a string"),
            ("key_format", SettingV::Idents(v)) if v.len() == 1 && v[0] == "uuid_v4" => {
                key_format = KeyFormat::UuidV4;
            }
            ("key_format", SettingV::Idents(v)) if v.len() == 1 && v[0] == "as_is" => {
                key_format = KeyFormat::AsIs;
            }
            ("key_format", _) => cx.err(
                codes::N0925,
                vspan,
                format!("`{n}` is `as_is` or `uuid_v4`"),
                "not a key format",
                "write `key_format = uuid_v4` for a rail that wants a UUID v4 request id \
                 (ADR-0072)",
            ),
            ("deposit_evidence", SettingV::Idents(v)) if v.len() == 1 && v[0] == "lookup" => {
                deposit_evidence = DepositEvidence::Lookup;
            }
            ("deposit_evidence", SettingV::Idents(v)) if v.len() == 1 && v[0] == "deposit" => {
                deposit_evidence = DepositEvidence::Deposit;
            }
            ("deposit_evidence", _) => wrong(&mut cx, "`deposit` or `lookup`"),
            ("callback_auth", v) => callback_auth = callback::auth(&mut cx, vspan, v),
            ("callback_header", v) => callback_url = callback::url(&mut cx, vspan, v),
            _ => cx.bad(
                s.name.span,
                format!("`{n}` is not an adapter setting"),
                "unknown setting",
            ),
        }
    }
    let at = raw.name.span;
    for (field, missing) in [
        ("idempotency", idempotency.is_none()),
        ("async", async_modes.is_none()),
    ] {
        if missing && !seen.contains(field) {
            cx.bad(
                at,
                format!("adapter `{name}` must declare `{field}`"),
                "this adapter",
            );
        }
    }
    if !aborts_final && abort_final_after_ms.is_none() {
        cx.err(
            codes::N0904,
            at,
            format!("adapter `{name}` has `aborts_final = false` but no `abort_final_after`"),
            "this adapter",
            "declare how long after a failure the rail may still commit, e.g. \
             `abort_final_after = 24h` (assumption A1′, ADR-0023)",
        );
    }
    for (field, missing) in [
        ("not_found_final_after", not_found_final_after_ms.is_none()),
        ("idempotency_retention", idempotency_retention_ms.is_none()),
    ] {
        if missing && !seen.contains(field) {
            cx.err(
                codes::N0906,
                at,
                format!("adapter `{name}` must declare `{field}`"),
                "this adapter",
                "declare both `not_found_final_after = D` and `idempotency_retention = D` \
                 (ADR-0025)",
            );
        }
    }
    let mut ops = Vec::new();
    let mut names = HashSet::new();
    for op in &raw.ops {
        if !names.insert(op.name.v.clone()) {
            cx.bad(
                op.name.span,
                format!("operation `{}` is declared twice", op.name.v),
                "declared again here",
            );
        }
        if let Some(def) = check_op(&mut cx, op) {
            ops.push((def, op.name.span));
        }
    }
    callback::adapter(
        &mut cx,
        at,
        &name,
        async_modes.as_deref(),
        &raw.settings,
        callback_auth.is_some(),
        &ops,
    );
    if key_format == KeyFormat::UuidV4 {
        key_in_requests(&mut cx, &ops);
    }
    if deposit_evidence == DepositEvidence::Lookup
        && !ops.iter().any(|(o, _)| o.custody == Custody::Internal)
    {
        if let Some(s) = raw.settings.iter().find(|s| s.name.v == "deposit_evidence") {
            cx.bad(
                s.value.span,
                format!(
                    "`deposit_evidence = lookup` on adapter `{name}`, which has no collection \
                     (`custody = internal`)"
                ),
                "nothing for it to apply to",
            );
        }
    }
    callback::url_token_needs_header(
        &mut cx,
        &raw.settings,
        callback_auth.as_ref(),
        callback_url.as_ref(),
    );
    let ops: Vec<OpDef> = ops.into_iter().map(|(d, _)| d).collect();
    if !cx.diags.is_empty() {
        return Err(cx.diags);
    }
    // Every `None` above has reported an error, so these are all present here.
    match (
        idempotency,
        async_modes,
        not_found_final_after_ms,
        idempotency_retention_ms,
    ) {
        (Some(idempotency), Some(async_modes), Some(nf), Some(ret)) => Ok(Adapter {
            name,
            idempotency,
            async_modes,
            timeout_ms,
            max_status_polls,
            aborts_final,
            abort_final_after_ms,
            not_found_final_after_ms: nf,
            idempotency_retention_ms: ret,
            key_header,
            key_format,
            deposit_evidence,
            undecided,
            callback_auth,
            callback_url: callback_url.unwrap_or_default(),
            ops,
        }),
        _ => Err(vec![*malformed(
            at,
            "incomplete adapter".to_owned(),
            "here",
        )]),
    }
}

fn check_op(cx: &mut Cx, op: &RawOp) -> Option<OpDef> {
    let before = cx.diags.len();
    let name = op.name.v.as_str();
    if RESERVED_OPS.contains(&name) {
        cx.bad(
            op.name.span,
            format!("`{name}` is reserved: every rail binding already has it"),
            "reserved name",
        );
    }
    // Parameters.
    let mut params = Vec::new();
    let mut hold_name = None;
    let mut pnames = HashSet::new();
    for (i, p) in op.params.iter().enumerate() {
        if !pnames.insert(p.name.v.clone()) {
            cx.bad(
                p.name.span,
                format!("parameter `{}` is declared twice", p.name.v),
                "declared again here",
            );
        }
        let (ty, arity) = match p.ty.v.as_str() {
            "Hold" => (ParamTy::Hold, 2),
            "Collection" => (ParamTy::Collection, 3),
            "Msisdn" => (ParamTy::Msisdn, 0),
            "IdemKey" => (ParamTy::IdemKey, 0),
            "String" => (ParamTy::String, 0),
            "Int" => (ParamTy::Int, 0),
            "Bool" => (ParamTy::Bool, 0),
            "Reason" => (ParamTy::Reason, 0),
            other => {
                cx.bad(
                    p.ty.span,
                    format!("`{other}` is not an adapter parameter type"),
                    "expected `Hold<C, h>`, `Collection<R, C, h>`, `Msisdn`, `IdemKey`, \
                     `String`, `Int`, `Bool` or `Reason`",
                );
                continue;
            }
        };
        if p.args.len() != arity {
            cx.bad(
                p.ty.span,
                format!(
                    "`{}` takes {arity} type argument{}, not {}",
                    p.ty.v,
                    if arity == 1 { "" } else { "s" },
                    p.args.len()
                ),
                "wrong number of type arguments",
            );
        }
        let held = matches!(ty, ParamTy::Hold | ParamTy::Collection);
        if held && i != 0 {
            cx.bad(
                p.name.span,
                format!("`{}` must be the first parameter of `{name}`", p.name.v),
                "a hold or collection comes first",
            );
        }
        if held && i == 0 {
            hold_name = p.args.last().cloned();
        }
        params.push(Param {
            name: p.name.v.clone(),
            ty,
        });
    }
    match op.params.first() {
        None => cx.bad(
            op.name.span,
            format!("operation `{name}` takes no hold or collection"),
            "its first parameter must be a `Hold<C, h>` or a `Collection<R, C, h>`",
        ),
        Some(p) if !matches!(p.ty.v.as_str(), "Hold" | "Collection") => cx.bad(
            p.name.span,
            format!("`{}` must be a `Hold` or a `Collection`", p.name.v),
            "an operation takes its hold or collection first",
        ),
        Some(_) => {}
    }
    let keys = params.iter().filter(|p| p.ty == ParamTy::IdemKey).count();
    if keys != 1 {
        cx.bad(
            op.name.span,
            format!("operation `{name}` must take exactly one `IdemKey`, not {keys}"),
            "every rail operation declares its key (`01` §7)",
        );
    }
    // N0902: the result names the hold.
    if let Some(h) = &hold_name {
        if op.ret.v != *h {
            cx.err(
                codes::N0902,
                op.ret.span,
                format!("adapter operation `{name}` takes a hold but returns a plain `Outcome`"),
                &format!("this does not name the hold `{h}`"),
                &format!("return `Outcome<{h}>`, the outcome of the hold it takes (ADR-0022)"),
            );
        }
    }
    // Clauses.
    let mut seen = HashSet::new();
    let mut custody = None;
    let mut http = None;
    let mut status = None;
    let mut lookup = None;
    let mut request = None;
    let mut response = None;
    let mut map_state = None;
    let mut cb = None;
    for c in &op.clauses {
        let k = c.v.keyword();
        if !seen.insert(k) {
            cx.bad(
                c.span,
                format!("`{k}` is given twice in `{name}`"),
                "given again here",
            );
            continue;
        }
        match &c.v {
            RawClause::Custody(v) => match v.v.as_str() {
                "outbound" => custody = Some((Custody::Outbound, v.span)),
                "internal" => custody = Some((Custody::Internal, v.span)),
                other => cx.bad(
                    v.span,
                    format!("`{other}` is not a custody"),
                    "expected `outbound` or `internal`",
                ),
            },
            RawClause::Endpoint(kind, method, path) => {
                let e = Endpoint {
                    method: *method,
                    path: path.v.clone(),
                };
                match kind {
                    EndpointKind::Http => http = Some((e, path.span)),
                    EndpointKind::Status => status = Some((e, path.span)),
                    EndpointKind::Lookup => lookup = Some((e, path.span)),
                }
            }
            RawClause::Request(j) => request = Some(json(cx, op, &params, j)),
            RawClause::Response(m) => response = Some((m, c.span)),
            RawClause::MapState(m) => map_state = Some(states(cx, m)),
            RawClause::Callback(m) => cb = callback::block(cx, name, m, c.span),
        }
    }
    // Custody agrees with the hold kind (N0903).
    let hold_ty = params.first().map(|p| p.ty);
    let want = match hold_ty {
        Some(ParamTy::Hold) => Some(Custody::Outbound),
        Some(ParamTy::Collection) => Some(Custody::Internal),
        _ => None,
    };
    match (custody, want) {
        (Some((c, span)), Some(w)) if c != w => {
            let (cn, ty) = match c {
                Custody::Outbound => ("outbound", "Collection"),
                Custody::Internal => ("internal", "Hold"),
            };
            cx.err(
                codes::N0903,
                span,
                format!("adapter operation `{name}` has `custody = {cn}` but takes a `{ty}`"),
                "custody disagrees with the hold kind",
                "`custody = outbound` operations take a `Hold`, and `custody = internal` ones a \
                 `Collection` (ADR-0022)",
            );
        }
        (None, Some(w)) => cx.err(
            codes::N0903,
            op.name.span,
            format!("adapter operation `{name}` declares no `custody`"),
            "no `custody` clause",
            match w {
                Custody::Outbound => {
                    "an operation that takes a `Hold` declares `custody = outbound`"
                }
                Custody::Internal => {
                    "an operation that takes a `Collection` declares `custody = internal`"
                }
            },
        ),
        _ => {}
    }
    // Responses (N0912) and their captures, then placeholders.
    let response = match response {
        Some((m, span)) => mapping(cx, name, m, span),
        None => {
            cx.err(
                codes::N0912,
                op.name.span,
                format!("adapter operation `{name}` has no `response` mapping"),
                "no `response` clause",
                "map at least `status = $.…` and `reference = $.…` (ADR-0037)",
            );
            None
        }
    };
    let captures: Vec<String> = response
        .as_ref()
        .map(|r| r.captures.iter().map(|(n, _)| n.clone()).collect())
        .unwrap_or_default();
    if let Some((e, span)) = &http {
        placeholders(cx, &e.path, *span, &[]);
    } else {
        cx.bad(
            op.name.span,
            format!("operation `{name}` has no `http` request"),
            "no `http METHOD \"path\"` clause",
        );
    }
    if let Some((e, span)) = &status {
        placeholders(cx, &e.path, *span, &captures);
    }
    match &lookup {
        Some((e, span)) => {
            // The lookup is asked with nothing but the key, possibly long after a crash.
            let used = placeholders(cx, &e.path, *span, &[]);
            if !used.iter().any(|p| p == "key") {
                cx.err(
                    codes::N0905,
                    *span,
                    format!("adapter operation `{name}` has no key-addressable `lookup`"),
                    "this path does not use `{key}`",
                    "address the lookup by the idempotency key, e.g. `lookup GET \
                     \"/transfers/{key}\"`, so a request is never resent blind (ADR-0025)",
                );
            }
        }
        None => cx.err(
            codes::N0905,
            op.name.span,
            format!("adapter operation `{name}` has no key-addressable `lookup`"),
            "no `lookup` clause",
            "declare `lookup GET \"…/{key}\"`, so a request is never resent blind (ADR-0025)",
        ),
    }
    if map_state.is_none() {
        cx.bad(
            op.name.span,
            format!("operation `{name}` has no `map_state`"),
            "no `map_state { … }` clause",
        );
    }
    if cx.diags.len() != before {
        return None;
    }
    Some(OpDef {
        name: name.to_owned(),
        params,
        custody: custody?.0,
        http: http?.0,
        status: status.map(|(e, _)| e),
        lookup: lookup?.0,
        request: request.flatten().unwrap_or(Json::Object(Vec::new())),
        response: response?,
        map_state: map_state?,
        callback: cb,
    })
}

/// A request template (N0914 for anything but a parameter, its `@copy` fields or a constant).
fn json(cx: &mut Cx, op: &RawOp, params: &[Param], j: &RawJson) -> Option<Json> {
    Some(match j {
        RawJson::Object(members) => {
            let mut keys = HashSet::new();
            let mut out = Vec::new();
            for (k, v) in members {
                if !keys.insert(k.as_str()) {
                    cx.bad(
                        op.name.span,
                        format!("the request of `{}` sets `{k}` twice", op.name.v),
                        "in this operation",
                    );
                }
                out.push((k.clone(), json(cx, op, params, v)?));
            }
            Json::Object(out)
        }
        RawJson::Array(items) => Json::Array(
            items
                .iter()
                .map(|v| json(cx, op, params, v))
                .collect::<Option<_>>()?,
        ),
        RawJson::Str(s) => Json::Str(s.clone()),
        RawJson::Int(n) => Json::Int(*n),
        RawJson::Bool(b) => Json::Bool(*b),
        RawJson::Null => Json::Null,
        RawJson::Ref(r) => return reference(cx, op, params, r),
    })
}

fn reference(cx: &mut Cx, op: &RawOp, params: &[Param], r: &Spanned<Vec<String>>) -> Option<Json> {
    let text = r.v.join(".");
    let fail = |cx: &mut Cx, label: &str| {
        cx.err(
            codes::N0914,
            r.span,
            format!("the request of `{}` references `{text}`", op.name.v),
            label,
            "a request may only use the operation's parameters, a hold's `amount` and \
             `amount.currency`, and constants (ADR-0037)",
        );
        None
    };
    let Some(index) = params.iter().position(|p| p.name == r.v[0]) else {
        // A parameter whose type was rejected has been reported already.
        if op.params.iter().any(|p| p.name.v == r.v[0]) {
            return None;
        }
        return fail(cx, "not a parameter of this operation");
    };
    let held = matches!(params[index].ty, ParamTy::Hold | ParamTy::Collection);
    let field = match (held, &r.v[1..]) {
        (false, []) => Field::Whole,
        (true, [a]) if a == "amount" => Field::Amount,
        (true, [a, c]) if a == "amount" && c == "currency" => Field::Currency,
        (true, []) => return fail(cx, "a hold is not a value to send: use `.amount`"),
        _ => return fail(cx, "not a field the request may use"),
    };
    Some(Json::Param { index, field })
}

fn mapping(
    cx: &mut Cx,
    op: &str,
    m: &[(Spanned<String>, Spanned<Vec<String>>)],
    span: Span,
) -> Option<Response> {
    let mut seen = HashSet::new();
    let (mut status, mut reference, mut amount, mut reason) = (None, None, None, None);
    let mut key = None;
    let mut captures = Vec::new();
    for (n, p) in m {
        if !seen.insert(n.v.as_str()) {
            cx.bad(
                n.span,
                format!("`{}` is mapped twice", n.v),
                "mapped again here",
            );
            continue;
        }
        let path = p.v.clone();
        match n.v.as_str() {
            // The rail's echo of the idempotency key, checked against the request (ADR-0038).
            "key" => key = Some(path),
            "status" => status = Some(path),
            "reference" => reference = Some(path),
            "amount" => amount = Some(path),
            "reason" => reason = Some(path),
            _ => captures.push((n.v.clone(), path)),
        }
    }
    let mut ok = true;
    for (field, missing) in [
        ("status", status.is_none()),
        ("reference", reference.is_none()),
    ] {
        if missing {
            ok = false;
            cx.err(
                codes::N0912,
                span,
                format!("the response of adapter operation `{op}` does not map `{field}`"),
                &format!("no `{field} = $.…`"),
                "a response maps both `status` (read through `map_state`) and `reference` \
                 (ADR-0037)",
            );
        }
    }
    if !ok {
        return None;
    }
    Some(Response {
        status: status?,
        reference: reference?,
        amount,
        reason,
        key,
        captures,
    })
}

fn states(cx: &mut Cx, m: &[(Spanned<Option<String>>, Variant)]) -> Vec<(String, Variant)> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (k, v) in m {
        match &k.v {
            None if *v != Variant::Unknown => cx.err(
                codes::N0911,
                k.span,
                format!("the wildcard `_` maps to `{}`", v.name()),
                "a state nobody named",
                "map `_ => Unknown`, and name each state that commits or aborts: an \
                 unrecognised answer is never final (ADR-0037)",
            ),
            None => {
                if !seen.insert(None) {
                    cx.bad(k.span, "`_` is given twice".to_owned(), "given again here");
                }
            }
            Some(s) => {
                if !seen.insert(Some(s.clone())) {
                    cx.bad(
                        k.span,
                        format!("state \"{s}\" is mapped twice"),
                        "mapped again here",
                    );
                } else {
                    out.push((s.clone(), *v));
                }
            }
        }
    }
    out
}

/// Checks the `{name}` placeholders of `path` against `key` and `captures`; returns them.
fn placeholders(cx: &mut Cx, path: &str, span: Span, captures: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = path;
    loop {
        let open = rest.find('{');
        let close = rest.find('}');
        match (open, close) {
            (None, None) => return out,
            (Some(o), Some(c)) if o < c => {
                let name = &rest[o + 1..c];
                if name != "key" && !captures.iter().any(|x| x == name) {
                    let hint = if captures.is_empty() {
                        "only `{key}` is known here".to_owned()
                    } else {
                        format!("expected `{{key}}` or a capture: {}", captures.join(", "))
                    };
                    cx.bad(
                        span,
                        format!("unknown placeholder `{{{name}}}` in `{path}`"),
                        &hint,
                    );
                }
                out.push(name.to_owned());
                rest = &rest[c + 1..];
            }
            _ => {
                cx.bad(
                    span,
                    format!("unbalanced `{{` or `}}` in `{path}`"),
                    "in this path",
                );
                return out;
            }
        }
    }
}
