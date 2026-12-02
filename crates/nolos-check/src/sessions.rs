//! Sessions (ADR-0052): the session budget **N0601**, screen length **N0602**, and a collected
//! PIN that is never verified **N0609**.
//!
//! - **N0601 (S1):** a step counts for its declared `within`, and the steps' budgets must add up
//!   to at most the session's. A step body's own worst case is N0604, on its synthetic flow.
//! - **N0602 (S6, ADR-0057):** each `screen` template's worst-case length must fit the session's
//!   `chars`. A screen that is GSM-7 counts septets (extension characters 2). A screen that may
//!   be UCS-2, because a literal is outside GSM-7 or a `String` is interpolated, counts UTF-16
//!   code units (a character outside the BMP counts 2) against half the limit.
//! - **N0609 (S4):** a `Pin` a step collects goes to the first step body after it, which must
//!   consume it on every path (`customer.verify_pin`). A backward analysis over MIR finds a path
//!   on which the PIN parameter is never passed to an operation.

use std::collections::{BTreeMap, HashSet};

use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_hir::{
    DefId, DefKind, ExprKind, Package, SessionInput, StepPart, StrPart, TyKind as HirTy,
};
use nolos_mir::{Body, Callee, Mir, Operand, StmtKind, TerminatorKind};
use nolos_span::Span;
use nolos_typeck::{BodyTypes, Typeck};
use nolos_types::{Cur, Scale, Ty, TyCtxt, TyId};

use crate::budgets::duration_ms;

/// What N0602 measures amounts with: `[build] locale` and the `[currencies]` maxima.
#[derive(Clone, Debug)]
pub struct ScreenConfig {
    /// The locales amounts render in (ADR-0034); `["en"]` by default.
    pub locales: Vec<String>,
    /// `[currencies] C = { max = "…" }`, in minor units; the largest `i64` otherwise.
    pub max: BTreeMap<String, u128>,
}

impl Default for ScreenConfig {
    fn default() -> Self {
        ScreenConfig {
            locales: vec!["en".to_owned()],
            max: BTreeMap::new(),
        }
    }
}

/// The longest rendering of an `Msisdn`: E.164's 15 digits and `+`.
const MSISDN_LEN: usize = 16;
/// The longest `MerchantCode`.
const MERCHANT_CODE_LEN: usize = 12;
/// The longest `Int`: a sign and 19 digits.
const INT_LEN: usize = 20;
/// `false`.
const BOOL_LEN: usize = 5;

/// GSM 03.38's basic character set.
const GSM7_BASIC: &str = "@£$¥èéùìòÇ\nØø\rÅåΔ_ΦΓΛΩΠΨΣΘΞÆæßÉ !\"#¤%&'()*+,-./0123456789:;<=>?¡\
                          ABCDEFGHIJKLMNOPQRSTUVWXYZÄÖÑÜ§¿abcdefghijklmnopqrstuvwxyzäöñüà";
/// GSM 03.38's extension table: each costs an escape and the character, two septets.
const GSM7_EXTENSION: &str = "\u{c}^{}\\[~]|€";

/// The length of `text` in GSM-7 septets, or `None` if a character is outside GSM-7.
pub fn septets(text: &str) -> Option<usize> {
    text.chars().try_fold(0, |n, c| {
        if GSM7_BASIC.contains(c) {
            Some(n + 1)
        } else if GSM7_EXTENSION.contains(c) {
            Some(n + 2)
        } else {
            None
        }
    })
}

fn text_of(package: &Package, s: nolos_hir::ScalarLit) -> String {
    package.text(s.text).to_owned()
}

/// N0601 and N0602 for every session of `package`.
pub fn check(
    package: &Package,
    types: &Typeck,
    tcx: &TyCtxt,
    screens: &ScreenConfig,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for (session, def) in package.defs.iter() {
        let DefKind::Session {
            budget,
            size,
            steps,
        } = &def.kind
        else {
            continue;
        };
        let name = package.text(def.name.symbol).to_owned();
        // N0601: the steps' budgets against the session's.
        let budget_text = text_of(package, *budget);
        if let Some(b) = duration_ms(&budget_text) {
            let parts: Option<Vec<u64>> = steps
                .iter()
                .map(|s| duration_ms(&text_of(package, s.within)))
                .collect();
            if let Some(parts) = parts {
                let total: u64 = parts.iter().sum();
                if total > b {
                    let mut d = Diagnostic::error(
                        codes::N0601,
                        format!(
                            "session `{name}` worst case {} exceeds budget {budget_text}",
                            show_ms(total)
                        ),
                        Label::new(
                            budget.span,
                            format!("its steps' budgets add up to {}", show_ms(total)),
                        ),
                        "a step counts for its `within`, and the steps run one after the other; \
                         shorten the steps' budgets, drop a step, or raise the session's budget \
                         if the channel allows it (ADR-0052)"
                            .to_owned(),
                    );
                    for s in steps {
                        d = d.with_secondary(Label::new(
                            s.within.span,
                            format!("`{}`", package.text(s.name.symbol)),
                        ));
                    }
                    out.push(d);
                }
            }
        }
        // N0602: each screen against the screen size.
        let Some(chars) = screen_chars(package, *size) else {
            continue;
        };
        for s in steps {
            let Some(screen) = s.screen else { continue };
            let step = package.text(s.name.symbol).to_owned();
            if let Some(d) = screen_length(package, types, tcx, screens, screen, &step, chars) {
                out.push(d.with_secondary(Label::new(size.span, "the screen size")));
            }
        }
        let _ = session;
    }
    out
}

/// `12000ms` as `12s`, `1500ms` as `1500ms`.
fn show_ms(ms: u64) -> String {
    if ms % 1_000 == 0 {
        format!("{}s", ms / 1_000)
    } else {
        format!("{ms}ms")
    }
}

/// What one interpolation may add to a screen.
enum Bound {
    /// At most this many characters, all in GSM-7's basic set and the BMP: as many septets as
    /// UTF-16 code units (`Msisdn`, `MerchantCode`, `Int`, `Bool`, amounts).
    Gsm7(usize),
    /// At most this many characters of any kind (a `String` field's `@max_len(n)`): the screen
    /// may be UCS-2, and each character may take 2 UTF-16 code units (ADR-0057).
    Text(usize),
    /// No bound: a `String` without `@max_len`, or a type with no rendering bound.
    Unbounded,
}

/// The worst case of one screen (ADR-0052 S6, ADR-0057).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenMeasure {
    /// Whether the screen may be sent as UCS-2: a literal outside GSM-7, or an interpolated
    /// `String`.
    pub ucs2: bool,
    /// The worst-case length: GSM-7 septets, or UTF-16 code units when `ucs2`.
    pub len: usize,
    /// What the screen holds in that unit: the session's `chars`, halved when `ucs2`.
    pub limit: usize,
    /// The first interpolation with no maximum length, if any; then `len` is meaningless.
    pub unbounded: Option<Span>,
    /// The screen's text, for diagnostics.
    pub span: Span,
}

/// Every screen of every session of `package` with its worst case, as `(session, step,
/// measure)`; screens that are not a plain template are left out.
pub fn screen_measures(
    package: &Package,
    types: &Typeck,
    tcx: &TyCtxt,
    cfg: &ScreenConfig,
) -> Vec<(String, String, ScreenMeasure)> {
    let mut out = Vec::new();
    for (_, def) in package.defs.iter() {
        let DefKind::Session { size, steps, .. } = &def.kind else {
            continue;
        };
        let Some(chars) = screen_chars(package, *size) else {
            continue;
        };
        for s in steps {
            let Some(screen) = s.screen else { continue };
            if let Some(m) = measure(package, types, tcx, cfg, screen, chars) {
                let session = package.text(def.name.symbol).to_owned();
                out.push((session, package.text(s.name.symbol).to_owned(), m));
            }
        }
    }
    out
}

/// The session's screen size, `182 chars` → 182.
fn screen_chars(package: &Package, size: nolos_hir::ScalarLit) -> Option<usize> {
    let digits: String = text_of(package, size)
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '_')
        .filter(|c| *c != '_')
        .collect();
    digits.parse().ok()
}

/// The worst case of the screen fn `screen` in a session of `chars` characters.
fn measure(
    package: &Package,
    types: &Typeck,
    tcx: &TyCtxt,
    cfg: &ScreenConfig,
    screen: DefId,
    chars: usize,
) -> Option<ScreenMeasure> {
    let DefKind::Fn(sig) = &package.defs[screen].kind else {
        return None;
    };
    let body = &package.bodies[sig.body];
    let bt = types.bodies.get(sig.body)?;
    let tail = body.blocks[body.root].tail?;
    let ExprKind::Str(parts) = &body.exprs[tail].kind else {
        return None;
    };
    // Both measures at once: septets while the screen can still be GSM-7, and UTF-16 code
    // units, which decide once it may be UCS-2.
    let (mut septets_len, mut units, mut ucs2) = (0usize, 0usize, false);
    let mut unbounded: Option<Span> = None;
    for part in parts {
        match part {
            StrPart::Text(t) => {
                let text = package.text(*t);
                units += text.encode_utf16().count();
                match septets(text) {
                    Some(n) => septets_len += n,
                    None => ucs2 = true,
                }
            }
            StrPart::Interp(e) => match bound(package, body, bt, tcx, cfg, *e) {
                Bound::Gsm7(n) => {
                    septets_len += n;
                    units += n;
                }
                Bound::Text(n) => {
                    ucs2 = true;
                    units += 2 * n;
                }
                Bound::Unbounded => {
                    unbounded.get_or_insert(body.exprs[*e].span);
                }
            },
        }
    }
    let (len, limit) = if ucs2 {
        (units, chars / 2)
    } else {
        (septets_len, chars)
    };
    Some(ScreenMeasure {
        ucs2,
        len,
        limit,
        unbounded,
        span: body.exprs[tail].span,
    })
}

/// N0602 for the screen fn `screen` of step `step`, if it may not fit `chars`.
fn screen_length(
    package: &Package,
    types: &Typeck,
    tcx: &TyCtxt,
    cfg: &ScreenConfig,
    screen: DefId,
    step: &str,
    chars: usize,
) -> Option<Diagnostic> {
    let m = measure(package, types, tcx, cfg, screen, chars)?;
    let limit = m.limit;
    let help = "a GSM-7 screen holds the session's `chars` septets; a screen with text outside \
                GSM-7, or an interpolated `String`, may be UCS-2 and holds half as many UTF-16 \
                code units; shorten the text, give each `String` field an `@max_len(n)`, or set \
                a currency's `max` in `nolos.toml` `[currencies]` (ADR-0052, ADR-0057)"
        .to_owned();
    if let Some(at) = m.unbounded {
        return Some(
            Diagnostic::error(
                codes::N0602,
                format!("screen text at step `{step}` has no maximum length (max {limit})"),
                Label::new(at, "this value has no maximum length"),
                help,
            )
            .with_secondary(Label::new(m.span, "the screen")),
        );
    }
    (m.len > limit).then(|| {
        let (unit, why) = if m.ucs2 {
            (
                "UTF-16 code units",
                format!(", which is UCS-2: the screen holds {limit} of its {chars} chars"),
            )
        } else {
            ("chars", String::new())
        };
        Diagnostic::error(
            codes::N0602,
            format!(
                "screen text at step `{step}` may be {} {unit} (max {limit}){why}",
                m.len
            ),
            Label::new(m.span, format!("up to {} {unit}", m.len)),
            help,
        )
    })
}

/// The longest rendering of interpolation `e`.
fn bound(
    package: &Package,
    body: &nolos_hir::Body,
    bt: &BodyTypes,
    tcx: &TyCtxt,
    cfg: &ScreenConfig,
    e: nolos_hir::ExprId,
) -> Bound {
    let Some(&ty) = bt.exprs.get(e) else {
        return Bound::Unbounded;
    };
    match tcx.get(ty) {
        Ty::Msisdn => Bound::Gsm7(MSISDN_LEN),
        Ty::MerchantCode => Bound::Gsm7(MERCHANT_CODE_LEN),
        Ty::Int => Bound::Gsm7(INT_LEN),
        Ty::Bool => Bound::Gsm7(BOOL_LEN),
        Ty::Amount(Cur::Const(c), Scale::Const(s)) => {
            let max = cfg
                .max
                .get(c.as_str())
                .copied()
                .unwrap_or(u128::from(i64::MAX.unsigned_abs()));
            match nolos_currency::max_rendered_length(c.as_str(), *s, max, &cfg.locales) {
                Some(n) => Bound::Gsm7(n),
                None => Bound::Unbounded,
            }
        }
        Ty::String => match &body.exprs[e].kind {
            ExprKind::Field { base, field } => field_max_len(package, bt, tcx, *base, field.symbol)
                .map_or(Bound::Unbounded, Bound::Text),
            _ => Bound::Unbounded,
        },
        _ => Bound::Unbounded,
    }
}

/// The `@max_len(n)` of field `field` of the record `base` is.
fn field_max_len(
    package: &Package,
    bt: &BodyTypes,
    tcx: &TyCtxt,
    base: nolos_hir::ExprId,
    field: nolos_syntax::Symbol,
) -> Option<usize> {
    let ty: TyId = *bt.exprs.get(base)?;
    let Ty::Record(def, _) = tcx.get(ty) else {
        return None;
    };
    let DefKind::Record { fields, .. } = &package.defs[*def].kind else {
        return None;
    };
    let f = fields.iter().find(|f| f.name.symbol == field)?;
    f.max_len.map(|n| n as usize)
}

/// N0609 (ADR-0052 S4): every `Pin` a session collects must be consumed, on every path, by the
/// step body it goes to.
pub fn pins(package: &Package, mir: &Mir) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for (_, def) in package.defs.iter() {
        let DefKind::Session { steps, .. } = &def.kind else {
            continue;
        };
        let session = package.text(def.name.symbol).to_owned();
        for (i, s) in steps.iter().enumerate() {
            let Some(ret) = s.ret else { continue };
            let is_pin = matches!(
                package.types[ret].kind,
                HirTy::Path {
                    res: nolos_hir::Res::PreludeType(nolos_hir::PreludeType::Pin),
                    ..
                }
            );
            if !is_pin {
                continue;
            }
            let step = package.text(s.name.symbol).to_owned();
            // The first body after this step that takes the PIN.
            let taker = steps[i + 1..].iter().find_map(|later| {
                let body = later.body?;
                let DefKind::Flow(sig) = &package.defs[body].kind else {
                    return None;
                };
                let origin = sig.origin.as_ref()?;
                let k = origin
                    .inputs
                    .iter()
                    .position(|x| *x == SessionInput::Step(i))?;
                (origin.part == StepPart::Body).then_some((body, k))
            });
            let missing = match taker {
                None => Some(s.span),
                Some((body, k)) => mir
                    .bodies
                    .iter()
                    .find(|(_, b)| b.owner == body)
                    .and_then(|(_, b)| unconsumed(b, k)),
            };
            if let Some(at) = missing {
                out.push(
                    Diagnostic::error(
                        codes::N0609,
                        format!("PIN `{step}` is collected but never verified"),
                        Label::new(at, "on this path the PIN is never verified"),
                        "pass it to `customer.verify_pin(…)` in the first step body after it, \
                         on every path, before moving money; a PIN that is asked for and \
                         dropped protects nothing (ADR-0052)"
                            .to_owned(),
                    )
                    .with_secondary(Label::new(
                        s.span,
                        format!("session `{session}` asks for it here"),
                    )),
                );
            }
        }
    }
    out
}

/// Where a path of `body` returns without passing parameter `k` to a call, if one does.
fn unconsumed(body: &Body, k: usize) -> Option<Span> {
    let pin = *body.params.get(k)?;
    let consumes = |b: nolos_mir::BlockId| {
        let block = &body.blocks[b];
        let moved = block.stmts.iter().any(|st| match &st.kind {
            StmtKind::Assign(_, rv) => mentions(rv, pin),
            _ => false,
        });
        let called = matches!(&block.terminator.kind, TerminatorKind::Call { callee, args, .. }
            if !matches!(callee, Callee::ListNext)
                && args.iter().any(|a| matches!(&a.value, Operand::Place(p, _) if p.local == pin)));
        moved || called
    };
    // A depth-first search for a return reachable without consuming the PIN.
    let mut seen = HashSet::new();
    let mut todo = vec![body.entry];
    while let Some(b) = todo.pop() {
        if !seen.insert(b) || consumes(b) {
            continue;
        }
        let term = &body.blocks[b].terminator;
        if matches!(term.kind, TerminatorKind::Return) {
            return Some(term.span);
        }
        todo.extend(term.kind.successors());
    }
    None
}

/// Whether `rv` reads local `l` (a PIN copied into another place still counts as passed on).
fn mentions(rv: &nolos_mir::Rvalue, l: nolos_mir::Local) -> bool {
    use nolos_mir::Rvalue as R;
    let is = |o: &Operand| matches!(o, Operand::Place(p, _) if p.local == l);
    match rv {
        R::Use(o) | R::Unary(_, o) => is(o),
        R::Binary(_, a, b) => is(a) || is(b),
        R::Tuple(os) | R::List(os) | R::Variant(_, os) => os.iter().any(is),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn septets_count_gsm7() {
        assert_eq!(septets("Pay 100 XAF?"), Some(12));
        assert_eq!(septets("€5"), Some(3));
        assert_eq!(septets("{x}"), Some(5));
        assert_eq!(septets("café"), Some(4));
        assert_eq!(septets("→"), None);
        assert_eq!(septets("ü"), Some(1));
    }
}
