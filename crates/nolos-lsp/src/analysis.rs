//! Hover and go-to-definition over a checked package (ADR-0055): what is at a byte offset, its
//! type, a hold's typestate there, and where it is declared.

use nolos_driver::{Checked, PackageCheck};
use nolos_hir::{
    BodyId, DefId, DefKind, ExprId, ExprKind, LocalId, ModRef, Package, PatKind, Res, TyKind,
};
use nolos_span::{FileId, Span};
use nolos_types::Ty;

use crate::builtin;

/// What a position names.
#[derive(Clone, Debug)]
pub(crate) enum Target {
    /// A local where it is bound.
    Binding(BodyId, LocalId),
    /// An expression.
    Expr(BodyId, ExprId),
    /// An item where it is declared.
    Item(DefId),
    /// A name in a type, a pattern or an import.
    Name(Res),
    /// A rail operation: `transfer` in `Switch::transfer`.
    Op(DefId, String),
    /// The adapter of a rail binding.
    Adapter(&'static str, &'static str),
}

/// A place to jump to: a file of the package, or a built-in's document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    /// A span in the package.
    Span(Span),
    /// `keyword name` in a built-in adapter file (e.g. `op transfer`).
    Rail {
        /// The adapter file, e.g. `mojaloop_fspiop_v1_1.rail.nolos`.
        file: &'static str,
        /// `adapter` or `op`.
        keyword: &'static str,
        /// The name declared.
        name: String,
    },
    /// `sig Name` in the prelude.
    Prelude(&'static str),
}

/// The innermost target at `offset` of `file`, and its span.
pub(crate) fn target_at(check: &PackageCheck, file: FileId, offset: u32) -> Option<(Target, Span)> {
    let checked = check.checked.as_ref()?;
    let p = &checked.package;
    let text = check.sources.get(file).map_or("", |f| f.text());
    let mut best: Option<(Target, Span)> = None;
    let mut offer = |t: Target, s: Span| {
        if s.file == file && s.start <= offset && offset <= s.end {
            // Strictly smaller wins, so the first of equal spans (the more precise kind) stays.
            if best.as_ref().map_or(true, |(_, b)| s.len() < b.len()) {
                best = Some((t, s));
            }
        }
    };
    for (id, d) in p.defs.iter() {
        offer(Target::Item(id), d.name.span);
        if let DefKind::Rail {
            adapter: Res::Adapter { package, name },
            ..
        } = d.kind
        {
            if d.span.file == file {
                if let Some(s) = adapter_span(text, d.span, name) {
                    offer(Target::Adapter(package, name), s);
                }
            }
        }
    }
    for module in &p.modules {
        for import in &module.imports {
            offer(Target::Name(import.res), import.alias.span);
        }
    }
    for (_, ty) in p.types.iter() {
        if let TyKind::Path { res, .. } = &ty.kind {
            offer(Target::Name(*res), ty.span);
        }
    }
    for (bid, body) in p.bodies.iter() {
        if body_file(p, bid) != Some(file) {
            continue;
        }
        for (l, local) in body.locals.iter() {
            offer(Target::Binding(bid, l), local.name.span);
        }
        for (_, pat) in body.pats.iter() {
            if let PatKind::Variant { res, .. } = pat.kind {
                // The variant's name only: its sub-patterns are their own targets.
                let name_end = text
                    .get(pat.span.range())
                    .and_then(|t| t.find('('))
                    .map_or(pat.span.end, |i| pat.span.start + to_u32(i));
                offer(Target::Name(res), Span::new(file, pat.span.start, name_end));
            }
        }
        for (e, expr) in body.exprs.iter() {
            if let ExprKind::Path { res, tail } = &expr.kind {
                if let (Res::Def(rail), [op]) = (res, tail.as_slice()) {
                    if matches!(p.defs[*rail].kind, DefKind::Rail { .. }) {
                        let name = p.text(op.symbol).to_owned();
                        offer(Target::Op(*rail, name), op.span);
                    }
                }
            }
            offer(Target::Expr(bid, e), expr.span);
        }
    }
    best
}

/// The span of adapter `name` after the `:` of rail binding `span`.
fn adapter_span(text: &str, span: Span, name: &str) -> Option<Span> {
    let item = text.get(span.range())?;
    let colon = item.find(':')?;
    let at = colon + item[colon..].find(name)?;
    let start = span.start + to_u32(at);
    Some(Span::new(span.file, start, start + to_u32(name.len())))
}

/// The file of body `bid`: its owner's module's.
fn body_file(p: &Package, bid: BodyId) -> Option<FileId> {
    let owner = p.bodies[bid].owner;
    p.modules.get(p.defs[owner].module.index()).map(|m| m.file)
}

/// The hover text of `target`, as Markdown.
pub(crate) fn hover(check: &PackageCheck, target: &Target, offset: u32) -> Option<String> {
    let checked = check.checked.as_ref()?;
    let p = &checked.package;
    let ty_text = |ty| nolos_typeck::user_type_text(&checked.tcx, p, ty);
    let (code, state) = match target {
        Target::Binding(bid, l) => {
            let ty = checked.types.bodies.get(*bid)?.locals.get(*l).copied()?;
            let name = p.text(p.bodies[*bid].locals[*l].name.symbol);
            let state = hold_state(checked, *bid, *l, offset, true, ty);
            (format!("{name}: {}", ty_text(ty)), state)
        }
        Target::Expr(bid, e) => {
            let ty = checked.types.bodies.get(*bid)?.exprs.get(*e).copied()?;
            match &p.bodies[*bid].exprs[*e].kind {
                ExprKind::Path {
                    res: Res::Local(l),
                    tail,
                } if tail.is_empty() => {
                    let name = p.text(p.bodies[*bid].locals[*l].name.symbol);
                    let state = hold_state(checked, *bid, *l, offset, false, ty);
                    (format!("{name}: {}", ty_text(ty)), state)
                }
                ExprKind::Path {
                    res: Res::Def(d),
                    tail,
                } if tail.is_empty() => (item_text(checked, *d), None),
                _ => (ty_text(ty), None),
            }
        }
        Target::Item(d) => (item_text(checked, *d), None),
        Target::Name(res) => (res_text(checked, *res)?, None),
        Target::Op(rail, op) => {
            let src = adapter_source(check, rail_adapter(p, *rail)?)?;
            let sig = builtin::op_signature(src.text(check)?, op)?;
            (sig, Some(format!("Defined by `{}`.", src.shown())))
        }
        Target::Adapter(package, name) => return adapter_hover(check, package, name),
    };
    let mut out = format!("```nolos\n{code}\n```");
    if let Some(s) = state {
        out.push_str(&format!("\n\n{s}"));
    }
    Some(out)
}

/// A hold's or collection's typestate at `offset`, for hover: before the use there, or just
/// after binding when `bound`.
fn hold_state(
    checked: &Checked,
    bid: BodyId,
    l: LocalId,
    offset: u32,
    bound: bool,
    ty: nolos_types::TyId,
) -> Option<String> {
    if !matches!(checked.tcx.get(ty), Ty::Hold(..) | Ty::Collection(..)) {
        return None;
    }
    // With errors elsewhere in the package, each flow free of them is still lowered
    // (ADR-0061); only a flow with an error of its own, or naming one that has, has no state.
    let Some(body) = checked
        .mir
        .as_ref()
        .or(checked.flow_mir.as_ref())
        .and_then(|mir| mir.bodies.get(bid))
    else {
        return Some(
            "Hold state: not computed while this flow, or something it names, has errors \
             (N0916)."
                .to_owned(),
        );
    };
    let span = checked.package.bodies[bid].locals[l].name.span;
    let (local, _) = body
        .locals
        .iter()
        .find(|(_, d)| d.name.is_some() && d.span == span)?;
    let states = nolos_check::typestate::states_at(body, &checked.tcx);
    let mine = states
        .iter()
        .filter(|s| s.local == local && s.bound == bound);
    let found = if bound {
        mine.map(|s| s.states).reduce(|a, b| a.join(b))
    } else {
        mine.filter(|s| s.span.start <= offset && offset <= s.span.end)
            .min_by_key(|s| s.span.len())
            .map(|s| s.states)
    }?;
    let when = if bound { "once bound" } else { "here" };
    Some(format!("Hold state {when}: `{}`", found.describe()))
}

/// `kind name: type` of item `d`.
fn item_text(checked: &Checked, d: DefId) -> String {
    let p = &checked.package;
    let def = &p.defs[d];
    let name = p.text(def.name.symbol);
    match &def.kind {
        DefKind::Rail {
            adapter: Res::Adapter { name: a, .. },
            ..
        } => format!("rail {name} : {a}"),
        kind => match checked.types.items.get(&d) {
            Some(ty) => format!(
                "{} {name}: {}",
                kind.describe(),
                nolos_typeck::user_type_text(&checked.tcx, p, *ty)
            ),
            None => format!("{} {name}", kind.describe()),
        },
    }
}

/// What a resolved name in a type, pattern or import is.
fn res_text(checked: &Checked, res: Res) -> Option<String> {
    Some(match res {
        Res::Def(d) => item_text(checked, d),
        Res::PreludeType(t) => format!("type {} // prelude", t.as_str()),
        Res::PreludeValue(v) => format!("{} // prelude", v.as_str()),
        Res::Currency(c) => format!("currency {}", checked.package.text(c)),
        Res::Module(ModRef::Package(m)) => {
            format!("module {}", checked.package.modules.get(m.index())?.path)
        }
        Res::Module(ModRef::Builtin(path)) => format!("package {path} // built in"),
        Res::BuiltinValue { package, name } => format!("{package}::{name} // built in"),
        Res::Adapter { package, name } => format!("adapter {name} // {package}"),
        Res::Local(_) | Res::Rounding(_) | Res::Err => return None,
    })
}

/// Where an adapter comes from: a built-in file, or one of the package's own (ADR-0062).
enum AdapterSource {
    /// A built-in adapter file, e.g. `gsma_mm_v1_2.rail.nolos`.
    Builtin(&'static str),
    /// A file of the package, as `nolos.toml` names it, and its id in the check.
    Package { source: String, file: FileId },
}

impl AdapterSource {
    /// The file's text: the compiled-in one, or the package's (unsaved text included).
    fn text<'c>(&self, check: &'c PackageCheck) -> Option<&'c str> {
        match self {
            AdapterSource::Builtin(file) => builtin::rail_text(file),
            AdapterSource::Package { file, .. } => check.sources.get(*file).map(|f| f.text()),
        }
    }

    /// How hover names the file.
    fn shown(&self) -> String {
        match self {
            AdapterSource::Builtin(file) => format!("rails/{file}"),
            AdapterSource::Package { source, .. } => source.clone(),
        }
    }

    /// Where `keyword name` is declared in it.
    fn place(&self, check: &PackageCheck, keyword: &'static str, name: &str) -> Option<Place> {
        match self {
            AdapterSource::Builtin(file) => Some(Place::Rail {
                file,
                keyword,
                name: name.to_owned(),
            }),
            AdapterSource::Package { file, .. } => {
                let (s, e) = builtin::declaration(self.text(check)?, keyword, name)?;
                Some(Place::Span(Span::new(*file, s, e)))
            }
        }
    }
}

/// The file adapter `name` comes from.
fn adapter_source(check: &PackageCheck, name: &str) -> Option<AdapterSource> {
    let rails = &check.checked.as_ref()?.package.rails;
    let f = rails.find(name)?;
    if f.builtin {
        return Some(AdapterSource::Builtin(nolos_rails::find(name)?.file));
    }
    // The package's files are kept by the path `nolos.toml`'s entry joins to its directory.
    let file = check
        .files
        .iter()
        .find(|(path, _)| path.ends_with(&f.source))
        .map(|(_, id)| *id)?;
    Some(AdapterSource::Package {
        source: f.source.clone(),
        file,
    })
}

/// The hover of an adapter name: what it is and where it comes from. A built-in's edits are
/// checked live in its file but do not change the package check (ADR-0055 L4); a package's own
/// adapter file is part of the package, and editing it re-checks the package (ADR-0062).
fn adapter_hover(check: &PackageCheck, package: &str, name: &str) -> Option<String> {
    let rails = &check.checked.as_ref()?.package.rails;
    let found = rails.find(name)?;
    let ops = found
        .adapter
        .ops
        .iter()
        .map(|o| format!("`{}`", o.name))
        .collect::<Vec<_>>()
        .join(", ");
    let origin = match adapter_source(check, name)? {
        AdapterSource::Builtin(file) => format!(
            "Built into this `nolos`, from `rails/{file}`. Edits to that file are checked live \
             in its editor, but this package is checked against the built-in adapter: they \
             take effect only in a `nolos` built from the edited file."
        ),
        AdapterSource::Package { source, .. } => format!(
            "This package's own adapter, from `{source}` (`nolos.toml` `[rails] adapters`, \
             ADR-0062). Edits to it re-check the package."
        ),
    };
    Some(format!(
        "```nolos\nadapter {name} // {package}\n```\n\nOperations: {ops}.\n\n{origin}"
    ))
}

/// The adapter of rail binding `rail`.
fn rail_adapter(p: &Package, rail: DefId) -> Option<&'static str> {
    match p.defs[rail].kind {
        DefKind::Rail {
            adapter: Res::Adapter { name, .. },
            ..
        } => Some(name),
        _ => None,
    }
}

/// Where `target` is declared.
pub(crate) fn definition(check: &PackageCheck, target: &Target) -> Option<Place> {
    let checked = check.checked.as_ref()?;
    let p = &checked.package;
    match target {
        Target::Binding(bid, l) => Some(Place::Span(p.bodies[*bid].locals[*l].name.span)),
        Target::Item(d) => Some(Place::Span(p.defs[*d].name.span)),
        Target::Expr(bid, e) => match &p.bodies[*bid].exprs[*e].kind {
            ExprKind::Path { res, .. } => res_place(check, *res, Some(*bid)),
            _ => None,
        },
        Target::Name(res) => res_place(check, *res, None),
        Target::Op(rail, op) => {
            adapter_source(check, rail_adapter(p, *rail)?)?.place(check, "op", op)
        }
        Target::Adapter(_, name) => adapter_source(check, name)?.place(check, "adapter", name),
    }
}

fn res_place(check: &PackageCheck, res: Res, body: Option<BodyId>) -> Option<Place> {
    let p = &check.checked.as_ref()?.package;
    match res {
        Res::Local(l) => Some(Place::Span(p.bodies[body?].locals[l].name.span)),
        Res::Def(d) => Some(Place::Span(p.defs[d].name.span)),
        Res::PreludeType(t) => Some(Place::Prelude(t.as_str())),
        Res::Adapter { name, .. } => adapter_source(check, name)?.place(check, "adapter", name),
        Res::Module(ModRef::Package(m)) => {
            let file = p.modules.get(m.index())?.file;
            Some(Place::Span(Span::new(file, 0, 0)))
        }
        _ => None,
    }
}

fn to_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}
