//! The loader's callback checks (ADR-0062 D9–D11, ADR-0068): `callback_auth`, `callback_header`
//! and each operation's `callback { … }` clause. N0923 for the settings, N0924 for the clauses.

use std::collections::HashSet;

use nolos_diagnostics::codes;
use nolos_span::Span;

use super::Cx;
use crate::model::{AsyncMode, CallbackAuth, CallbackDef, CallbackKey, CallbackUrl, OpDef};
use crate::parse::{CbSource, RawSetting, SettingV, Spanned};

const AUTH_HELP: &str = "write `hmac_sha256(header = \"…\", timestamp = \"…\")`, \
                         `jws(header = \"…\")`, `mtls(header = \"…\")`, `url_token`, `none` or \
                         `undecided` (ADR-0068, ADR-0071)";

fn header_name(h: &str) -> bool {
    !h.is_empty() && h.bytes().all(|b| b == b'-' || b.is_ascii_alphanumeric())
}

/// `callback_auth = …`.
pub(super) fn auth(cx: &mut Cx, span: Span, v: &SettingV) -> Option<CallbackAuth> {
    let fail = |cx: &mut Cx, msg: String| {
        cx.err(codes::N0923, span, msg, "not a callback scheme", AUTH_HELP);
        None
    };
    match v {
        SettingV::Idents(n) if n.len() == 1 && n[0] == "none" => Some(CallbackAuth::None),
        SettingV::Idents(n) if n.len() == 1 && n[0] == "url_token" => Some(CallbackAuth::UrlToken),
        SettingV::Idents(n) if n.len() == 1 && n[0] == "undecided" => Some(CallbackAuth::Undecided),
        SettingV::Call(scheme, args) => {
            let want: &[&str] = match scheme.as_str() {
                "hmac_sha256" => &["header", "timestamp"],
                "jws" | "mtls" => &["header"],
                _ => return fail(cx, format!("`{scheme}` is not a callback scheme")),
            };
            let mut got = Vec::new();
            for (n, value) in args {
                if !want.contains(&n.v.as_str()) || got.iter().any(|(g, _)| *g == n.v) {
                    return fail(cx, format!("`{scheme}` takes no argument `{}` here", n.v));
                }
                if !header_name(value) {
                    return fail(cx, format!("`{}` is not an HTTP header name", value));
                }
                got.push((n.v.clone(), value.clone()));
            }
            let arg = |name: &str| got.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone());
            let missing: Vec<&str> = want.iter().copied().filter(|w| arg(w).is_none()).collect();
            if !missing.is_empty() {
                return fail(
                    cx,
                    format!("`{scheme}` needs `{}`", missing.join("` and `")),
                );
            }
            let header = arg("header")?;
            Some(match scheme.as_str() {
                "hmac_sha256" => CallbackAuth::HmacSha256 {
                    header,
                    timestamp: arg("timestamp")?,
                },
                "jws" => CallbackAuth::Jws { header },
                _ => CallbackAuth::Mtls { header },
            })
        }
        _ => fail(cx, "`callback_auth` takes a callback scheme".to_owned()),
    }
}

/// `url_token` without `callback_header` (N0923): its token is per transaction, so the URL goes
/// with each request (ADR-0071 decision 1).
pub(super) fn url_token_needs_header(
    cx: &mut Cx,
    settings: &[RawSetting],
    auth: Option<&CallbackAuth>,
    url: Option<&CallbackUrl>,
) {
    if auth != Some(&CallbackAuth::UrlToken) || url.is_some() {
        return;
    }
    if let Some(s) = settings.iter().find(|s| s.name.v == "callback_auth") {
        cx.err(
            codes::N0923,
            s.value.span,
            "`callback_auth = url_token` needs `callback_header`".to_owned(),
            "the token is per transaction",
            "send the callback URL with each request, e.g. `callback_header = \"X-Callback-Url\"` \
             (ADR-0071)",
        );
    }
}

/// `callback_header = "…"` or `undecided`.
pub(super) fn url(cx: &mut Cx, span: Span, v: &SettingV) -> Option<CallbackUrl> {
    match v {
        SettingV::Str(h) if header_name(h) => Some(CallbackUrl::Header(h.clone())),
        SettingV::Idents(n) if n.len() == 1 && n[0] == "undecided" => Some(CallbackUrl::Undecided),
        _ => {
            cx.err(
                codes::N0923,
                span,
                "`callback_header` takes an HTTP header name or `undecided`".to_owned(),
                "not a header name",
                "e.g. `callback_header = \"X-Callback-URL\"`; leave it out when the callback URL \
                 is registered with the rail (ADR-0062 D9)",
            );
            None
        }
    }
}

/// One operation's `callback { … }` (N0924).
pub(super) fn block(
    cx: &mut Cx,
    op: &str,
    m: &[(Spanned<String>, Spanned<CbSource>)],
    span: Span,
) -> Option<CallbackDef> {
    let mut seen = HashSet::new();
    let (mut key, mut status, mut reference, mut amount, mut reason) =
        (None, None, None, None, None);
    let mut ok = true;
    for (n, src) in m {
        if !seen.insert(n.v.as_str()) {
            cx.bad(
                n.span,
                format!("`{}` is mapped twice", n.v),
                "mapped again here",
            );
            ok = false;
            continue;
        }
        let path = match (&src.v, n.v.as_str()) {
            (CbSource::Header(h), "key") if header_name(h) => {
                key = Some(CallbackKey::Header(h.clone()));
                continue;
            }
            (CbSource::Path(p), _) => p.clone(),
            (CbSource::Header(_), _) => {
                cx.err(
                    codes::N0924,
                    src.span,
                    format!("the callback of `{op}` reads `{}` from a header", n.v),
                    "only `key` may be read from a header",
                    "read it from the body, e.g. `status = $.status` (ADR-0068)",
                );
                ok = false;
                continue;
            }
        };
        match n.v.as_str() {
            "key" => key = Some(CallbackKey::Path(path)),
            "status" => status = Some(path),
            "reference" => reference = Some(path),
            "amount" => amount = Some(path),
            "reason" => reason = Some(path),
            other => {
                cx.err(
                    codes::N0924,
                    n.span,
                    format!("the callback of `{op}` maps `{other}`"),
                    "not a callback field",
                    "a callback maps `key`, `status`, `reference`, `amount` and `reason` \
                     (ADR-0068)",
                );
                ok = false;
            }
        }
    }
    for (field, missing) in [("key", key.is_none()), ("status", status.is_none())] {
        if missing {
            ok = false;
            cx.err(
                codes::N0924,
                span,
                format!("the callback of `{op}` does not map `{field}`"),
                &format!("no `{field} = …`"),
                "a callback names our key (a path, or `header(\"…\")`) and the rail's \
                 `status` (ADR-0062 D10)",
            );
        }
    }
    if !ok {
        return None;
    }
    Some(CallbackDef {
        key: key?,
        status: status?,
        reference,
        amount,
        reason,
    })
}

/// The rules across the adapter (N0923, N0924).
pub(super) fn adapter(
    cx: &mut Cx,
    at: Span,
    name: &str,
    modes: Option<&[AsyncMode]>,
    settings: &[RawSetting],
    has_auth: bool,
    ops: &[(OpDef, Span)],
) {
    let with: Vec<&(OpDef, Span)> = ops.iter().filter(|(o, _)| o.callback.is_some()).collect();
    let set = |n: &str| settings.iter().find(|s| s.name.v == n).map(|s| s.name.span);
    if with.is_empty() {
        for n in ["callback_auth", "callback_header"] {
            if let Some(span) = set(n) {
                cx.err(
                    codes::N0923,
                    span,
                    format!("adapter `{name}` sets `{n}` but no operation has a `callback`"),
                    "this setting has no callback to apply to",
                    "add a `callback { key = …, status = … }` clause to the operations the rail \
                     calls back about, or remove the setting (ADR-0068)",
                );
            }
        }
        return;
    }
    let calls_back = modes.is_some_and(|m| m.contains(&AsyncMode::Callback));
    if modes.is_some() && !calls_back {
        cx.err(
            codes::N0923,
            with[0].1,
            format!(
                "operation `{}` has a `callback`, but adapter `{name}` does not call back",
                with[0].0.name
            ),
            "this operation has a `callback` clause",
            "declare `async = callback | poll` (ADR-0068)",
        );
    }
    if !has_auth && set("callback_auth").is_none() {
        cx.err(
            codes::N0923,
            at,
            format!("adapter `{name}` has callbacks but no `callback_auth`"),
            "this adapter",
            AUTH_HELP,
        );
    }
    // One block per custody, and one key for all: a callback's key and its hold's kind name its
    // operation (ADR-0068 decision 2).
    for (i, (o, span)) in with.iter().enumerate().skip(1) {
        let first = &with[0].0;
        // The first earlier operation of the same custody, else the first one (for the key).
        let other = with[..i]
            .iter()
            .map(|(d, _)| d)
            .find(|d| d.custody == o.custody)
            .unwrap_or(first);
        let (a, b) = (other.callback.as_ref(), o.callback.as_ref());
        let same_key = a.map(|c| &c.key) == b.map(|c| &c.key);
        let same_custody = other.custody == o.custody;
        if !same_key || (same_custody && a != b) {
            cx.err(
                codes::N0924,
                *span,
                format!(
                    "the callback of `{}` disagrees with the callback of `{}`",
                    o.name, other.name
                ),
                if same_key {
                    "a different block for the same custody"
                } else {
                    "a different `key`"
                },
                "every callback of an adapter reads the key the same way, and operations of the \
                 same custody read callbacks the same way (ADR-0068)",
            );
        }
    }
}
