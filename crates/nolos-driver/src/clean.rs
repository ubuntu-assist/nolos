//! The flows and fns of a package with errors that the editor may still lower for hold states
//! (ADR-0061): those with no error of their own and naming nothing that has one.

use std::collections::{BTreeMap, BTreeSet};

use nolos_diagnostics::Diagnostic;
use nolos_hir::{DefId, ExprKind, Package, PatKind, Res, TyKind};
use nolos_span::Span;
use nolos_typeck::Typeck;
use nolos_types::{Ty, TyCtxt};

/// The definitions with no error: no error diagnostic inside the definition, no pattern or
/// local of its body typed as an error, and every definition it names (types,
/// calls, rails, accounts, variants) also without one, transitively.
pub(crate) fn clean_defs(
    package: &Package,
    types: &Typeck,
    tcx: &TyCtxt,
    diagnostics: &[Diagnostic],
) -> BTreeSet<DefId> {
    let errors: Vec<Span> = diagnostics
        .iter()
        .filter(|d| d.is_error())
        .map(|d| d.primary.span)
        .collect();
    let inside = |outer: Span, inner: Span| {
        inner.file == outer.file && outer.start <= inner.start && inner.end <= outer.end
    };
    // What each definition names, and whether it has an error of its own.
    let mut names: BTreeMap<DefId, BTreeSet<DefId>> = BTreeMap::new();
    let mut dirty: BTreeSet<DefId> = BTreeSet::new();
    for (id, def) in package.defs.iter() {
        names.insert(id, BTreeSet::new());
        if errors.iter().any(|e| inside(def.span, *e)) {
            dirty.insert(id);
        }
    }
    let owner_of = |span: Span| {
        package
            .defs
            .iter()
            .filter(|(_, d)| inside(d.span, span))
            .min_by_key(|(_, d)| d.span.len())
            .map(|(id, _)| id)
    };
    for (_, ty) in package.types.iter() {
        if let TyKind::Path {
            res: Res::Def(named),
            ..
        } = ty.kind
        {
            if let Some(owner) = owner_of(ty.span) {
                names.entry(owner).or_default().insert(named);
            }
        }
    }
    let is_error = |ty| matches!(tcx.get(ty), Ty::Error);
    for (bid, body) in package.bodies.iter() {
        let owner = body.owner;
        let named = names.entry(owner).or_default();
        for (_, expr) in body.exprs.iter() {
            if let ExprKind::Path {
                res: Res::Def(d), ..
            } = expr.kind
            {
                named.insert(d);
            }
        }
        for (_, pat) in body.pats.iter() {
            if let PatKind::Variant {
                res: Res::Def(d), ..
            } = pat.kind
            {
                named.insert(d);
            }
        }
        // Expressions are left out: a callee such as `Switch::transfer` or `Ok` has no type of
        // its own and is typed as an error on purpose.
        let typed_error = types.bodies.get(bid).map_or(true, |t| {
            t.pats.values().any(|ty| is_error(*ty)) || t.locals.values().any(|ty| is_error(*ty))
        });
        if typed_error {
            dirty.insert(owner);
        }
    }
    // A definition naming a dirty one is dirty: spread until nothing changes.
    loop {
        let more: Vec<DefId> = names
            .iter()
            .filter(|(d, named)| !dirty.contains(*d) && named.iter().any(|n| dirty.contains(n)))
            .map(|(d, _)| *d)
            .collect();
        if more.is_empty() {
            break;
        }
        dirty.extend(more);
    }
    package
        .defs
        .iter()
        .map(|(id, _)| id)
        .filter(|id| !dirty.contains(id))
        .collect()
}
