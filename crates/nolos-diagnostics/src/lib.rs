//! `Diagnostic` type, the `N####` code registry and rendering.
//!
//! Every diagnostic has a severity, a code, a message, a primary span with a label, optional
//! secondary labels, optional notes, an optional `path` note for path-sensitive errors, and a
//! help message (`docs/09-diagnostics.md` §1). Diagnostics reference [`Span`]s only; lines and
//! columns are computed when rendering.
//!
//! ```text
//! error[N0102]: Hold<XAF> `hold` may reach end of flow in state Reserved
//!   --> flows/p2p.nolos:14:9
//!    |
//!  9 |   let hold = from.reserve(amt, expires = 120s)
//!    |       ---- hold created here
//! ...
//! 14 |       Timeout => notify_ops(hold.amount)
//!    |       ^^^^^^^ on this path `hold` is never posted, voided or escalated
//!    |
//!    = path: Switch::transfer → Unknown → reconcile → Timeout
//!    = help: add `escalate(hold)` to the Timeout arm
//! ```

#![deny(unsafe_code)]

mod render;

use std::fmt;

use nolos_span::Span;

pub use render::RenderError;

/// Registered codes (`docs/09-diagnostics.md` §3), added here as each phase starts using them.
pub mod codes {
    use crate::Code;

    /// Unknown name.
    pub const N0001: Code = Code::new(1);
    /// Name defined more than once.
    pub const N0002: Code = Code::new(2);
    /// Name private to another module.
    pub const N0003: Code = Code::new(3);
    /// Retired (ADR-0052): was "session step body not checked until M5"; never reused.
    pub const N0004: Code = Code::new(4);
    /// A currency code bound as a name (ADR-0026).
    pub const N0005: Code = Code::new(5);
    /// The test prelude is not type-checked until M4 (note, ADR-0027).
    pub const N0006: Code = Code::new(6);
    /// Unexpected character.
    pub const N0010: Code = Code::new(10);
    /// Money literal has more decimals than its currency's scale.
    pub const N0011: Code = Code::new(11);
    /// Unknown currency code.
    pub const N0012: Code = Code::new(12);
    /// Unterminated string.
    pub const N0013: Code = Code::new(13);
    /// Unterminated block comment.
    pub const N0014: Code = Code::new(14);
    /// Unknown escape sequence in a string.
    pub const N0015: Code = Code::new(15);
    /// Unescaped `}` in a string.
    pub const N0016: Code = Code::new(16);
    /// A module mixes English and French keywords (ADR-0056).
    pub const N0017: Code = Code::new(17);
    /// Expected one construct, found another.
    pub const N0020: Code = Code::new(20);
    /// Chained comparison operators.
    pub const N0021: Code = Code::new(21);
    /// A match or reconcile arm with nothing after `=>`.
    pub const N0022: Code = Code::new(22);
    /// A value used after it was moved.
    pub const N0101: Code = Code::new(101);
    /// A linear value dropped, or moved on only some paths.
    pub const N0102: Code = Code::new(102);
    /// A value used after it was moved into a `defer`.
    pub const N0104: Code = Code::new(104);
    /// Shadowing a live linear binding (ADR-0026).
    pub const N0105: Code = Code::new(105);
    /// A hold transition from a state it is not defined in, or a use after a terminal one
    /// (`03` §5, ADR-0042).
    pub const N0103: Code = Code::new(103);
    /// A linear value from outside a loop moved inside it.
    pub const N0106: Code = Code::new(106);
    /// Rail evidence for a different hold (ADR-0021).
    pub const N0107: Code = Code::new(107);
    /// A hold-bound probe escalated without its hold (ADR-0022).
    pub const N0108: Code = Code::new(108);
    /// Element access on a list of holds (ADR-0022).
    pub const N0109: Code = Code::new(109);
    /// A `Pending` hold or its evidence moved out of its body (ADR-0023, ADR-0041).
    pub const N0111: Code = Code::new(111);
    /// A list pairing a hold with a non-Copy value, or nesting lists of linear values (ADR-0023).
    pub const N0112: Code = Code::new(112);
    /// A match or refutable pattern that does not cover every value.
    pub const N0201: Code = Code::new(201);
    /// `Unknown` covered by `_` or a binder instead of being named.
    pub const N0202: Code = Code::new(202);
    /// `?` on a plain `Outcome` (ADR-0032).
    pub const N0203: Code = Code::new(203);
    /// A reconcile block without exactly `Committed`, `Aborted` and `Timeout`.
    pub const N0204: Code = Code::new(204);
    /// `?` on the outcome of a rail operation on a hold (ADR-0023).
    pub const N0205: Code = Code::new(205);
    /// A reconcile block with no `until` (ADR-0023).
    pub const N0206: Code = Code::new(206);
    /// A probe asked through another rail binding's `status` (ADR-0024).
    pub const N0207: Code = Code::new(207);
    /// A match arm that can never run (warning, ADR-0032).
    pub const N0208: Code = Code::new(208);
    /// Currency mismatch.
    pub const N0301: Code = Code::new(301);
    /// Scale mismatch.
    pub const N0302: Code = Code::new(302);
    /// A bare number where money is expected.
    pub const N0303: Code = Code::new(303);
    /// Rounding mode required.
    pub const N0304: Code = Code::new(304);
    /// Subtraction may underflow.
    pub const N0305: Code = Code::new(305);
    /// Money × money is not defined.
    pub const N0306: Code = Code::new(306);
    /// A money operation on a rail's collection account (ADR-0021 follow-up).
    pub const N0307: Code = Code::new(307);
    /// A collection used through another rail binding (ADR-0023).
    pub const N0308: Code = Code::new(308);
    /// A flow signature with a non-Copy type or an `Outcome` (ADR-0023).
    pub const N0309: Code = Code::new(309);
    /// Rail evidence constructed or converted (ADR-0023).
    pub const N0310: Code = Code::new(310);
    /// A secret `Pin` interpolated, compared, stored or journaled (ADR-0026).
    pub const N0311: Code = Code::new(311);
    /// Mismatched types (ADR-0027).
    pub const N0312: Code = Code::new(312);
    /// No such method, field or rail operation (ADR-0027).
    pub const N0313: Code = Code::new(313);
    /// Wrong arguments: count, missing, unknown or duplicate named (ADR-0027).
    pub const N0314: Code = Code::new(314);
    /// A type that cannot be inferred (ADR-0027).
    pub const N0315: Code = Code::new(315);
    /// `return` or `?` inside a `defer` arm (ADR-0029).
    pub const N0316: Code = Code::new(316);
    /// A lambda capturing a linear or affine value (ADR-0029).
    pub const N0317: Code = Code::new(317);
    /// `@copy` on a field of a non-Copy type (ADR-0030).
    pub const N0318: Code = Code::new(318);
    /// `IdemKey::new()` outside `@test` (`01` §7).
    pub const N0401: Code = Code::new(401);
    /// One key provenance used for two rail calls on one path (`03` §8, ADR-0039).
    pub const N0402: Code = Code::new(402);
    /// A rail call without its `IdemKey` (`03` §8, ADR-0039).
    pub const N0403: Code = Code::new(403);
    /// Two tariff bands share an amount (ADR-0052).
    pub const N0501: Code = Code::new(501);
    /// An amount no tariff band covers (ADR-0052).
    pub const N0502: Code = Code::new(502);
    /// A session's step budgets add up to more than its budget (ADR-0052).
    pub const N0601: Code = Code::new(601);
    /// A screen may be longer than the session's screen size (ADR-0052).
    pub const N0602: Code = Code::new(602);
    /// An effect a `defer reconcile` arm may not have (ADR-0023, ADR-0051).
    pub const N0603: Code = Code::new(603);
    /// A flow's worst case exceeds its `within` deadline (ADR-0051).
    pub const N0604: Code = Code::new(604);
    /// A loop over a list of unknown length in a deadline-bound flow (ADR-0051).
    pub const N0605: Code = Code::new(605);
    /// The function passed to `split_by` is not pure (ADR-0023, ADR-0051).
    pub const N0606: Code = Code::new(606);
    /// A request inside a lambda, or a durable function used as a value (ADR-0033).
    pub const N0607: Code = Code::new(607);
    /// A `Pin` live across a checkpoint, which would persist it (ADR-0043).
    pub const N0608: Code = Code::new(608);
    /// A `Pin` a session collects is never verified (ADR-0052).
    pub const N0609: Code = Code::new(609);
    /// A cycle in the call graph (ADR-0006, ADR-0033).
    pub const N0701: Code = Code::new(701);
    /// `assert` outside a `@test` function.
    pub const N0702: Code = Code::new(702);
    /// `@audit(off)` without a reason (ADR-0033).
    pub const N0703: Code = Code::new(703);
    /// Adapter hold operation returning a plain `Outcome` (ADR-0022).
    pub const N0902: Code = Code::new(902);
    /// Adapter `custody` disagrees with the operation's hold type (ADR-0022).
    pub const N0903: Code = Code::new(903);
    /// Adapter with `aborts_final = false` and no `abort_final_after` (ADR-0023).
    pub const N0904: Code = Code::new(904);
    /// Adapter operation without a key-addressable `lookup` (ADR-0025).
    pub const N0905: Code = Code::new(905);
    /// Adapter without `not_found_final_after` or `idempotency_retention` (ADR-0025).
    pub const N0906: Code = Code::new(906);
    /// House account declared but missing from `nolos.toml` (ADR-0026).
    pub const N0907: Code = Code::new(907);
    /// `nolos.toml` account with no declaration (ADR-0026).
    pub const N0908: Code = Code::new(908);
    /// Malformed `nolos.toml` (ADR-0026).
    pub const N0909: Code = Code::new(909);
    /// A `.sig.nolos` file in a package (ADR-0028).
    pub const N0910: Code = Code::new(910);
    /// Adapter `map_state` wildcard mapped to something other than `Unknown` (ADR-0037).
    pub const N0911: Code = Code::new(911);
    /// Adapter response without a `status` or `reference` mapping (ADR-0037).
    pub const N0912: Code = Code::new(912);
    /// Malformed adapter file (ADR-0037).
    pub const N0913: Code = Code::new(913);
    /// Adapter request referencing something other than a parameter or constant (ADR-0037).
    pub const N0914: Code = Code::new(914);
    /// `nolos build` without a `nolos.toml` (ADR-0026, ADR-0038).
    pub const N0915: Code = Code::new(915);
    /// Linearity and exhaustiveness did not run because of errors (ADR-0038).
    pub const N0916: Code = Code::new(916);
    /// Retired (ADR-0064): was "`aborts_final = false` is not enforced by the runtime yet"
    /// (ADR-0045). The runtime enforces it; the code is never emitted and never reused.
    pub const N0917: Code = Code::new(917);
    /// A rail binding's `timeout` above its adapter's (ADR-0051).
    pub const N0918: Code = Code::new(918);
    /// A rail binding option that is parsed but has no effect yet (ADR-0051).
    pub const N0919: Code = Code::new(919);
    /// An adapter name declared twice: by a built-in or another of the package's adapter files
    /// (ADR-0062).
    pub const N0920: Code = Code::new(920);
    /// A package adapter file whose name is not `<name>.rail.nolos`, or whose import path
    /// `rails::<name>` another file already has (ADR-0062).
    pub const N0921: Code = Code::new(921);
    /// A package adapter file named in `nolos.toml` that cannot be read (ADR-0062).
    pub const N0922: Code = Code::new(922);
    /// Callback settings that do not fit together, or an unknown or malformed `callback_auth`
    /// (ADR-0068).
    pub const N0923: Code = Code::new(923);
    /// A `callback` clause without `key` or `status`, with an unknown field, or that disagrees
    /// with another operation's (ADR-0068).
    pub const N0924: Code = Code::new(924);
    /// An unknown `key_format`, or `key_format = uuid_v4` with an operation whose `request` does
    /// not carry `key` (ADR-0072).
    pub const N0925: Code = Code::new(925);
}

/// A diagnostic code such as `N0102`. Codes are registered in `docs/09-diagnostics.md` §3 and
/// are never reused or renumbered. Valid codes are `0..=9999`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Code(u16);

impl Code {
    /// The code `N{number:04}`.
    pub const fn new(number: u16) -> Self {
        Self(number)
    }

    /// The numeric part of the code.
    pub const fn number(self) -> u16 {
        self.0
    }
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "N{:04}", self.0)
    }
}

/// How serious a diagnostic is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// The program is rejected.
    Error,
    /// The program is accepted, but something deserves attention (e.g. N0110).
    Warning,
    /// Information that does not judge the program, e.g. a check that did not run (N0916).
    Note,
}

/// A span with a short explanation, rendered under the source line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Label {
    /// The source range the label points at.
    pub span: Span,
    /// The text printed next to the underline.
    pub message: String,
}

impl Label {
    /// Creates a label.
    pub fn new(span: Span, message: impl Into<String>) -> Self {
        Self {
            span,
            message: message.into(),
        }
    }
}

/// A compiler message about a source program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// Error or warning.
    pub severity: Severity,
    /// The registered `N####` code.
    pub code: Code,
    /// One-line summary, printed after `error[N####]:`.
    pub message: String,
    /// Where the problem is, underlined with `^`.
    pub primary: Label,
    /// Related locations, underlined with `-`.
    pub secondary: Vec<Label>,
    /// Free-form notes, printed as `= {note}`.
    pub notes: Vec<String>,
    /// For path-sensitive errors: the branch steps leading to the problem, printed as
    /// `= path: a → b → c`. Empty when not applicable.
    pub path: Vec<String>,
    /// How to fix the problem, printed last as `= help: {help}`.
    pub help: String,
}

impl Diagnostic {
    /// Creates an error. A code, a primary label and a help message are mandatory.
    pub fn error(
        code: Code,
        message: impl Into<String>,
        primary: Label,
        help: impl Into<String>,
    ) -> Self {
        Self::new(Severity::Error, code, message, primary, help)
    }

    /// Creates a note. A code, a primary label and a help message are mandatory.
    pub fn note(
        code: Code,
        message: impl Into<String>,
        primary: Label,
        help: impl Into<String>,
    ) -> Self {
        Self::new(Severity::Note, code, message, primary, help)
    }

    /// Creates a warning. A code, a primary label and a help message are mandatory.
    pub fn warning(
        code: Code,
        message: impl Into<String>,
        primary: Label,
        help: impl Into<String>,
    ) -> Self {
        Self::new(Severity::Warning, code, message, primary, help)
    }

    fn new(
        severity: Severity,
        code: Code,
        message: impl Into<String>,
        primary: Label,
        help: impl Into<String>,
    ) -> Self {
        Self {
            severity,
            code,
            message: message.into(),
            primary,
            secondary: Vec::new(),
            notes: Vec::new(),
            path: Vec::new(),
            help: help.into(),
        }
    }

    /// Adds a secondary label.
    pub fn with_secondary(mut self, label: Label) -> Self {
        self.secondary.push(label);
        self
    }

    /// Adds a note.
    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.notes.push(note.into());
        self
    }

    /// Sets the path note: the sequence of steps leading to the problem.
    pub fn with_path<S: Into<String>>(mut self, steps: impl IntoIterator<Item = S>) -> Self {
        self.path = steps.into_iter().map(Into::into).collect();
        self
    }

    /// Whether this diagnostic rejects the program.
    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nolos_span::SourceMap;

    #[test]
    fn code_is_four_digits() {
        assert_eq!(Code::new(102).to_string(), "N0102");
        assert_eq!(Code::new(1).to_string(), "N0001");
        assert_eq!(Code::new(9999).to_string(), "N9999");
    }

    #[test]
    fn builder_collects_everything() {
        let mut map = SourceMap::new();
        let f = map.add("a.nolos", "let x = 1").unwrap();
        let d = Diagnostic::warning(
            Code::new(110),
            "split sum could not be proven equal",
            Label::new(Span::new(f, 0, 3), "here"),
            "use literal parts",
        )
        .with_secondary(Label::new(Span::new(f, 4, 5), "x"))
        .with_note("a runtime assertion was inserted")
        .with_path(["a", "b"]);

        assert!(!d.is_error());
        assert_eq!(d.secondary.len(), 1);
        assert_eq!(d.notes, ["a runtime assertion was inserted"]);
        assert_eq!(d.path, ["a", "b"]);
        assert_eq!(d.help, "use literal parts");
    }
}
