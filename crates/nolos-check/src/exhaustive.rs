//! Exhaustiveness and the Outcome rules (G2, `docs/03-type-system.md` §6, ADR-0032): N0201 to
//! N0205, and the warning N0208, on typed HIR.
//!
//! Patterns are checked with the usefulness algorithm (Maranget, "Warnings for pattern
//! matching"): a matrix of rows, one per arm, whose columns are specialised by constructor. The
//! grammar has no guards or literal patterns, so a column of any other type only has wildcards.
//!
//! [`Mode::Named`] is the same search, except that a wildcard does not count for `Unknown`. A
//! value that search finds, and the ordinary one does not, is an `Unknown` covered only by `_`
//! or a binder: N0202.

use nolos_diagnostics::{codes, Diagnostic, Label};
use std::collections::HashSet;

use nolos_hir::{
    Arm, Body, BodyId, DefKind, ExprId, ExprKind, Package, PatId, PatKind, Res, StmtKind,
};
use nolos_span::Span;
use nolos_typeck::{BodyTypes, Typeck};
use nolos_types::{AdtDef, Ty, TyCtxt, TyId};

/// A pattern, reduced to what usefulness needs.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Pat {
    /// `_` or a binder.
    Wild,
    /// A variant or a tuple, with its fields.
    Ctor(String, Vec<Pat>),
}

/// The name of the only constructor of a tuple.
const TUPLE: &str = "()";

/// Whether a wildcard covers `Unknown`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// Yes: is every value matched?
    Covered,
    /// No: is `Unknown` always named?
    Named,
}

/// A column: its type, and whether it is the scrutinee or a tuple element of it.
#[derive(Clone, Copy, Debug)]
struct Column {
    ty: TyId,
    root: bool,
}

struct Checker<'a> {
    package: &'a Package,
    tcx: &'a mut TyCtxt,
}

impl Checker<'_> {
    /// Every constructor of `ty` with its field types, if `ty` has constructors.
    fn signature(&mut self, ty: TyId) -> Option<Vec<(String, Vec<TyId>)>> {
        let named = |n: &str, fields: Vec<TyId>| (n.to_owned(), fields);
        Some(match self.tcx.get(ty).clone() {
            Ty::Tuple(ts) => vec![named(TUPLE, ts)],
            Ty::Option(t) => vec![named("Some", vec![t]), named("None", Vec::new())],
            Ty::Result(a, b) => vec![named("Ok", vec![a]), named("Err", vec![b])],
            Ty::Outcome(t) => {
                let (reason, probe) = (self.tcx.intern(Ty::Reason), self.tcx.intern(Ty::Probe(t)));
                vec![
                    named("Committed", vec![t]),
                    named("Aborted", vec![reason]),
                    named("Unknown", vec![probe]),
                ]
            }
            Ty::HoldOutcome(h) => {
                let (r, a, p) = (
                    self.tcx.intern(Ty::Receipt(h)),
                    self.tcx.intern(Ty::Abort(h)),
                    self.tcx.intern(Ty::HoldProbe(h)),
                );
                vec![
                    named("Committed", vec![r]),
                    named("Aborted", vec![a]),
                    named("Unknown", vec![p]),
                ]
            }
            Ty::Enum(def, args) => {
                let names: Vec<String> = match &self.package.defs[def].kind {
                    DefKind::Enum { variants, .. } => variants
                        .iter()
                        .map(|&v| {
                            self.package
                                .text(self.package.defs[v].name.symbol)
                                .to_owned()
                        })
                        .collect(),
                    _ => return None,
                };
                let payloads = match self.tcx.adt(def) {
                    Some(AdtDef::Enum(payloads)) => payloads.clone(),
                    _ => return None,
                };
                names
                    .into_iter()
                    .zip(payloads)
                    .map(|(name, fields)| {
                        let fields = fields.iter().map(|&t| self.tcx.subst(t, &args)).collect();
                        (name, fields)
                    })
                    .collect()
            }
            _ => return None,
        })
    }

    /// The rows that can match constructor `name`, with its fields in place of the first
    /// column. A wildcard matches, unless this is `Unknown` under [`Mode::Named`].
    fn specialize(rows: &[Vec<Pat>], name: &str, arity: usize, keep_wild: bool) -> Vec<Vec<Pat>> {
        rows.iter()
            .filter_map(|row| {
                let (head, rest) = row.split_first()?;
                let mut out = match head {
                    Pat::Wild if keep_wild => vec![Pat::Wild; arity],
                    Pat::Wild => return None,
                    Pat::Ctor(c, fields) if c == name => fields.clone(),
                    Pat::Ctor(..) => return None,
                };
                out.extend_from_slice(rest);
                Some(out)
            })
            .collect()
    }

    fn fields_columns(name: &str, fields: &[TyId], parent: Column) -> Vec<Column> {
        fields
            .iter()
            .map(|&ty| Column {
                ty,
                root: parent.root && name == TUPLE,
            })
            .collect()
    }

    /// Whether a wildcard in this column stands for `name` under `mode`.
    fn wild_counts(&self, mode: Mode, column: Column, tested: bool, name: &str) -> bool {
        let outcome = matches!(self.tcx.get(column.ty), Ty::Outcome(_) | Ty::HoldOutcome(_));
        !(mode == Mode::Named && outcome && (tested || column.root) && name == "Unknown")
    }

    /// A value no row matches, one pattern per column, or `None` if every value is matched.
    fn witness(&mut self, rows: &[Vec<Pat>], columns: &[Column], mode: Mode) -> Option<Vec<Pat>> {
        let Some((&column, rest)) = columns.split_first() else {
            return rows.is_empty().then(Vec::new);
        };
        let tested = has_head(rows);
        // A column nothing tests needs no splitting, which also ends the search on a recursive
        // enum. Under `Named`, a root column is split anyway: `_` does not cover `Unknown`.
        let split = tested || (mode == Mode::Named && column.root);
        let signature = if split {
            self.signature(column.ty)
        } else {
            None
        };
        let Some(signature) = signature else {
            let mut out = self.witness(&default_rows(rows), rest, mode)?;
            out.insert(0, Pat::Wild);
            return Some(out);
        };
        for (name, fields) in signature {
            let keep_wild = self.wild_counts(mode, column, tested, &name);
            let specialized = Self::specialize(rows, &name, fields.len(), keep_wild);
            let mut sub = Self::fields_columns(&name, &fields, column);
            sub.extend_from_slice(rest);
            if let Some(found) = self.witness(&specialized, &sub, mode) {
                let (head, tail) = found.split_at(fields.len());
                let mut out = vec![Pat::Ctor(name, head.to_vec())];
                out.extend_from_slice(tail);
                return Some(out);
            }
        }
        None
    }

    /// Whether `row` matches a value no row of `rows` matches.
    fn useful(&mut self, rows: &[Vec<Pat>], row: &[Pat], columns: &[Column]) -> bool {
        let (Some((&column, rest)), Some((head, tail))) =
            (columns.split_first(), row.split_first())
        else {
            return rows.is_empty();
        };
        let tested = matches!(head, Pat::Ctor(..)) || has_head(rows);
        let signature = if tested {
            self.signature(column.ty)
        } else {
            None
        };
        let Some(signature) = signature else {
            return self.useful(&default_rows(rows), tail, rest);
        };
        for (name, fields) in signature {
            let mut q = match head {
                Pat::Wild => vec![Pat::Wild; fields.len()],
                Pat::Ctor(c, args) if *c == name => args.clone(),
                Pat::Ctor(..) => continue,
            };
            q.extend_from_slice(tail);
            let specialized = Self::specialize(rows, &name, fields.len(), true);
            let mut sub = Self::fields_columns(&name, &fields, column);
            sub.extend_from_slice(rest);
            if self.useful(&specialized, &q, &sub) {
                return true;
            }
        }
        false
    }

    /// Each top-level constructor with a value no row matches, or the one value for a type
    /// without constructors.
    fn missing(&mut self, rows: &[Vec<Pat>], column: Column, mode: Mode) -> Vec<Pat> {
        let Some(signature) = self.signature(column.ty) else {
            return self
                .witness(rows, &[column], mode)
                .map_or(Vec::new(), |mut w| w.drain(..1).collect());
        };
        let tested = has_head(rows);
        let mut out = Vec::new();
        for (name, fields) in signature {
            let keep_wild = self.wild_counts(mode, column, tested, &name);
            let specialized = Self::specialize(rows, &name, fields.len(), keep_wild);
            let sub = Self::fields_columns(&name, &fields, column);
            if let Some(found) = self.witness(&specialized, &sub, mode) {
                out.push(Pat::Ctor(name, found));
            }
        }
        out
    }
}

/// Whether a row tests its first column.
fn has_head(rows: &[Vec<Pat>]) -> bool {
    rows.iter()
        .any(|r| matches!(r.first(), Some(Pat::Ctor(..))))
}

/// The rows a wildcard's value can reach, without their first column.
fn default_rows(rows: &[Vec<Pat>]) -> Vec<Vec<Pat>> {
    rows.iter()
        .filter(|r| r.first() == Some(&Pat::Wild))
        .map(|r| r[1..].to_vec())
        .collect()
}

fn matches(pattern: &Pat, value: &Pat) -> bool {
    match (pattern, value) {
        (Pat::Wild, _) => true,
        (Pat::Ctor(a, xs), Pat::Ctor(b, ys)) => {
            a == b && xs.iter().zip(ys).all(|(x, y)| matches(x, y))
        }
        (Pat::Ctor(..), Pat::Wild) => false,
    }
}

fn text(p: &Pat) -> String {
    match p {
        Pat::Wild => "_".to_owned(),
        Pat::Ctor(name, fields) => {
            let inner: Vec<String> = fields.iter().map(text).collect();
            if name == TUPLE {
                format!("({})", inner.join(", "))
            } else if inner.is_empty() {
                name.clone()
            } else {
                format!("{name}({})", inner.join(", "))
            }
        }
    }
}

fn list(values: &[Pat]) -> String {
    let all: Vec<String> = values.iter().map(|v| format!("`{}`", text(v))).collect();
    all.join(", ")
}

/// One body's patterns.
struct BodyCheck<'a, 'c> {
    cx: &'c mut Checker<'a>,
    package: &'a Package,
    body: &'a Body,
    types: &'a BodyTypes,
    out: Vec<Diagnostic>,
}

impl BodyCheck<'_, '_> {
    fn lower(&self, id: PatId) -> Pat {
        match &self.body.pats[id].kind {
            PatKind::Bind(_) | PatKind::Wild | PatKind::Error => Pat::Wild,
            PatKind::Tuple(ps) => Pat::Ctor(
                TUPLE.to_owned(),
                ps.iter().map(|&p| self.lower(p)).collect(),
            ),
            PatKind::Variant { res, fields } => {
                let name = match res {
                    Res::PreludeValue(v) => v.as_str().to_owned(),
                    Res::Def(d) => self
                        .package
                        .text(self.package.defs[*d].name.symbol)
                        .to_owned(),
                    _ => return Pat::Wild,
                };
                let fields = fields.iter().flatten().map(|&p| self.lower(p)).collect();
                Pat::Ctor(name, fields)
            }
        }
    }

    fn expr_ty(&self, e: ExprId) -> Option<TyId> {
        self.types.exprs.get(e).copied()
    }

    fn check_match(&mut self, ty: TyId, arms: &[Arm], span: Span) {
        let patterns: Vec<(Pat, Span)> = arms
            .iter()
            .map(|a| (self.lower(a.pat), self.body.pats[a.pat].span))
            .collect();
        let column = Column { ty, root: true };
        let rows: Vec<Vec<Pat>> = patterns.iter().map(|(p, _)| vec![p.clone()]).collect();

        for (i, (pattern, at)) in patterns.iter().enumerate() {
            if !self
                .cx
                .useful(&rows[..i], std::slice::from_ref(pattern), &[column])
            {
                self.out.push(Diagnostic::warning(
                    codes::N0208,
                    "this match arm can never run".to_owned(),
                    Label::new(*at, "unreachable"),
                    "earlier arms match every value this one would; remove it, or move it up"
                        .to_owned(),
                ));
            }
        }

        let missing = self.cx.missing(&rows, column, Mode::Covered);
        if !missing.is_empty() {
            let shown = list(&missing);
            self.out.push(Diagnostic::error(
                codes::N0201,
                format!("match is not exhaustive: missing {shown}"),
                Label::new(span, "not every value is handled"),
                format!("add an arm for {shown}"),
            ));
            return;
        }
        if let Some(value) = self.cx.missing(&rows, column, Mode::Named).first() {
            let at = patterns
                .iter()
                .find(|(p, _)| matches(p, value))
                .map_or(span, |(_, at)| *at);
            self.out.push(Diagnostic::error(
                codes::N0202,
                "`Unknown` must be handled explicitly, not by `_`".to_owned(),
                Label::new(at, "this also covers `Unknown`"),
                format!(
                    "add an arm for {}: an unknown result is neither a success nor a failure",
                    list(std::slice::from_ref(value))
                ),
            ));
        }
    }

    /// N0201 unless `pat` matches every value of `ty`: `let` and `for` have no other arm.
    fn check_irrefutable(&mut self, pat: PatId, ty: TyId, what: &str) {
        let span = self.body.pats[pat].span;
        let rows = vec![vec![self.lower(pat)]];
        let missing = self
            .cx
            .missing(&rows, Column { ty, root: false }, Mode::Covered);
        if !missing.is_empty() {
            let shown = list(&missing);
            self.out.push(Diagnostic::error(
                codes::N0201,
                format!("the pattern of this {what} does not cover {shown}"),
                Label::new(span, "not every value matches"),
                "use `match`, so that every case has an arm".to_owned(),
            ));
        }
    }

    /// N0204 unless the arms are exactly `Committed`, `Aborted` and `Timeout`.
    fn check_reconcile(&mut self, arms: &[Arm], span: Span) {
        let heads: Vec<Option<String>> = arms
            .iter()
            .map(|a| match self.lower(a.pat) {
                Pat::Ctor(name, _) => Some(name),
                Pat::Wild => None,
            })
            .collect();
        let required = ["Committed", "Aborted", "Timeout"];
        let exact = heads.len() == required.len()
            && required
                .iter()
                .all(|r| heads.iter().flatten().any(|h| h == r));
        if !exact {
            self.out.push(Diagnostic::error(
                codes::N0204,
                "reconcile block must have arms Committed, Aborted, Timeout".to_owned(),
                Label::new(span, "needs exactly these three arms"),
                "each result must be handled once, and `Timeout` is what happens if `until` \
                 passes with no answer"
                    .to_owned(),
            ));
            return;
        }
        // The payload of an arm may be refutable too.
        for arm in arms {
            if let PatKind::Variant {
                fields: Some(fields),
                ..
            } = &self.body.pats[arm.pat].kind
            {
                for &field in fields {
                    if let Some(&ty) = self.types.pats.get(field) {
                        self.check_irrefutable(field, ty, "reconcile arm");
                    }
                }
            }
        }
    }

    fn check_try(&mut self, inner: ExprId, span: Span) {
        let Some(ty) = self.expr_ty(inner) else {
            return;
        };
        match self.cx.tcx.get(ty) {
            Ty::Outcome(_) => self.out.push(Diagnostic::error(
                codes::N0203,
                "`?` cannot propagate `Unknown`".to_owned(),
                Label::new(span, "this `Outcome` may be `Unknown`"),
                "an `Outcome` has three results and `?` handles two: `match` it, and handle \
                 `Unknown` (ADR-0032)"
                    .to_owned(),
            )),
            Ty::HoldOutcome(_) => self.out.push(Diagnostic::error(
                codes::N0205,
                "`?` cannot be used on the outcome of a rail operation on a hold".to_owned(),
                Label::new(span, "would drop the rail's evidence"),
                "`match` it, so that each result settles the hold (ADR-0023)".to_owned(),
            )),
            _ => {}
        }
    }

    fn run(&mut self) {
        for (_, expr) in self.body.exprs.iter() {
            match &expr.kind {
                ExprKind::Match { scrutinee, arms } => {
                    if let Some(ty) = self.expr_ty(*scrutinee) {
                        self.check_match(ty, arms, expr.span);
                    }
                }
                ExprKind::Defer { arms, .. } => self.check_reconcile(arms, expr.span),
                ExprKind::Try(inner) => self.check_try(*inner, expr.span),
                _ => {}
            }
        }
        for (_, stmt) in self.body.stmts.iter() {
            let (pat, what) = match &stmt.kind {
                StmtKind::Let { pat, .. } => (*pat, "`let`"),
                StmtKind::For { pat, .. } => (*pat, "`for`"),
                _ => continue,
            };
            if let Some(&ty) = self.types.pats.get(pat) {
                self.check_irrefutable(pat, ty, what);
            }
        }
    }
}

/// What the check found.
#[derive(Debug, Default)]
pub struct Report {
    /// The diagnostics, body by body.
    pub diagnostics: Vec<Diagnostic>,
    /// Bodies with an N0202 or N0204. An arm that should have named a result drops what that
    /// result carries, so linearity skips them: the one mistake gets one error (ADR-0032).
    pub unsettled: HashSet<BodyId>,
}

/// Checks every body of `package`.
pub fn check(package: &Package, types: &Typeck, tcx: &mut TyCtxt) -> Report {
    let mut report = Report::default();
    for (id, body) in package.bodies.iter() {
        let Some(body_types) = types.bodies.get(id) else {
            continue;
        };
        let mut cx = Checker { package, tcx };
        let mut check = BodyCheck {
            cx: &mut cx,
            package,
            body,
            types: body_types,
            out: Vec::new(),
        };
        check.run();
        let mut found = check.out;
        found.sort_by_key(|d| (d.primary.span.start, d.code));
        if found
            .iter()
            .any(|d| d.code == codes::N0202 || d.code == codes::N0204)
        {
            report.unsettled.insert(id);
        }
        report.diagnostics.extend(found);
    }
    report
}
