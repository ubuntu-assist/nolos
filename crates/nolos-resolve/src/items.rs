//! Pass 3 for items: type declarations, rails, tariffs, sessions, accounts, and the types
//! written anywhere.

use std::collections::HashMap;

use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_hir::{
    builtin_package, Audit, Def, DefId, DefKind, Field, ModRef, ModuleId, Namespace, PreludeType,
    Res, Rounding, ScalarLit, Step, TariffRow, TariffValue, Ty, TyArg, TyId, TyKind, Visibility,
};
use nolos_syntax::ast::{self, ItemKind, TariffVal, TypeBody, TypeExprKind};
use nolos_syntax::Symbol;

use crate::{suggest, Resolver};

/// Generic parameters in scope while resolving a `type` declaration.
pub(crate) type Generics = HashMap<Symbol, DefId>;

impl Resolver<'_> {
    /// Pass 3 for every item of module `m`.
    pub(crate) fn items(&mut self, m: ModuleId) {
        let items: Vec<ast::ItemId> = self.ast(m).items.clone();
        for (i, item_id) in items.into_iter().enumerate() {
            let Some(def) = self.scopes[m.index()].item_defs[i] else {
                continue;
            };
            let item = self.ast(m)[item_id].clone();
            let is_test = item
                .annotations
                .iter()
                .any(|a| self.ast(m).text(a.name.symbol) == "test");
            let kind = match &item.kind {
                ItemKind::Type { generics, body, .. } => {
                    self.type_decl(m, def, generics, body);
                    continue;
                }
                ItemKind::Rail {
                    adapter, options, ..
                } => {
                    let adapter = self.adapter(m, adapter);
                    let timeout_ms = self.rail_options(m, adapter, options);
                    DefKind::Rail {
                        adapter,
                        timeout_ms,
                    }
                }
                ItemKind::Tariff {
                    input,
                    output,
                    rows,
                    ..
                } => DefKind::Tariff {
                    input: self.ty(m, &Generics::new(), *input),
                    output: self.ty(m, &Generics::new(), *output),
                    rows: rows
                        .iter()
                        .map(|row| {
                            let lo = self.scalar(m, &row.lo);
                            let hi = row.hi.as_ref().map(|hi| self.scalar(m, hi));
                            let value = match &row.value {
                                TariffVal::Money(lit) => TariffValue::Money(self.scalar(m, lit)),
                                TariffVal::Percent { pct, round } => {
                                    let pct = self.scalar(m, pct);
                                    TariffValue::Percent(pct, self.rounding(m, *round))
                                }
                            };
                            TariffRow { lo, hi, value }
                        })
                        .collect(),
                },
                ItemKind::Session { steps, .. } => DefKind::Session {
                    steps: self.steps(m, steps),
                },
                ItemKind::Account { ty, .. } => DefKind::Account {
                    ty: self.ty(m, &Generics::new(), *ty),
                },
                ItemKind::Flow(c) => DefKind::Flow(self.callable(m, def, c, is_test)),
                ItemKind::Fn(c) => DefKind::Fn(self.callable(m, def, c, is_test)),
                ItemKind::Import { .. } | ItemKind::Error => continue,
            };
            self.package.defs[def].kind = kind;
        }
    }

    fn type_decl(&mut self, m: ModuleId, def: DefId, generics: &[ast::Name], body: &TypeBody) {
        let mut scope = Generics::new();
        let mut ids = Vec::new();
        for g in generics {
            let name = self.name(m, *g);
            self.reject_currency(name);
            if let Some(&first) = scope.get(&name.symbol) {
                let first = self.package.defs[first].name.span;
                let text = self.text(name.symbol).to_owned();
                self.duplicate(&text, name.span, first);
                continue;
            }
            let id = self.package.defs.alloc(Def {
                name,
                module: m,
                vis: Visibility::Public,
                kind: DefKind::Generic,
                annotations: Vec::new(),
                audit: Audit::default(),
                span: name.span,
            });
            scope.insert(name.symbol, id);
            ids.push(id);
        }
        match body {
            TypeBody::Record(fields) => {
                let mut seen: HashMap<Symbol, nolos_span::Span> = HashMap::new();
                let mut out = Vec::new();
                for f in fields {
                    let name = self.name(m, f.name);
                    if let Some(&first) = seen.get(&name.symbol) {
                        let text = self.text(name.symbol).to_owned();
                        self.duplicate(&text, name.span, first);
                    } else {
                        seen.insert(name.symbol, name.span);
                    }
                    let annotations = f
                        .annotations
                        .iter()
                        .map(|a| self.sym(m, a.name.symbol))
                        .collect();
                    let ty = self.ty(m, &scope, f.ty);
                    out.push(Field {
                        name,
                        ty,
                        annotations,
                    });
                }
                self.package.defs[def].kind = DefKind::Record {
                    generics: ids,
                    fields: out,
                };
            }
            TypeBody::Enum(variants) => {
                let variant_defs = match &self.package.defs[def].kind {
                    DefKind::Enum { variants, .. } => variants.clone(),
                    _ => Vec::new(),
                };
                for (v, vdef) in variants.iter().zip(variant_defs.iter().copied()) {
                    let fields = v.fields.iter().map(|&t| self.ty(m, &scope, t)).collect();
                    self.package.defs[vdef].kind = DefKind::Variant {
                        parent: def,
                        fields,
                    };
                }
                if let DefKind::Enum { generics, .. } = &mut self.package.defs[def].kind {
                    *generics = ids;
                }
            }
        }
    }

    fn steps(&mut self, m: ModuleId, steps: &[ast::Step]) -> Vec<Step> {
        let mut seen: HashMap<Symbol, nolos_span::Span> = HashMap::new();
        let mut out = Vec::new();
        for s in steps {
            let name = self.name(m, s.name);
            if let Some(&first) = seen.get(&name.symbol) {
                let text = self.text(name.symbol).to_owned();
                self.duplicate(&text, name.span, first);
            } else {
                seen.insert(name.symbol, name.span);
            }
            let ret = s.ret.map(|t| self.ty(m, &Generics::new(), t));
            let unchecked_body = s.body.map(|b| self.ast(m)[b].span);
            if let Some(span) = unchecked_body {
                let text = self.text(name.symbol).to_owned();
                self.diagnostics.push(Diagnostic::note(
                    codes::N0004,
                    format!("the body of session step `{text}` is not checked until M5"),
                    nolos_diagnostics::Label::new(span, "names in this body are not resolved"),
                    "session step bodies are resolved and type-checked from milestone M5 \
                     (ADR-0026); until then, errors in them are not reported",
                ));
            }
            out.push(Step {
                name,
                ret,
                unchecked_body,
            });
        }
        out
    }

    /// A literal in the package interner.
    pub(crate) fn scalar(&mut self, m: ModuleId, lit: &ast::ScalarLit) -> ScalarLit {
        ScalarLit {
            kind: lit.kind,
            text: self.sym(m, lit.text),
            span: lit.span,
        }
    }

    /// `round up` in a tariff, or `round = up` in a call: a rounding mode only (ADR-0026).
    pub(crate) fn rounding(&mut self, m: ModuleId, name: ast::Name) -> Option<Rounding> {
        let text = self.ast(m).text(name.symbol).to_owned();
        let found = Rounding::from_name(&text);
        if found.is_none() {
            self.error(
                codes::N0001,
                format!("unknown rounding mode `{text}`"),
                Label::new(name.span, "not a rounding mode"),
                "use one of `up`, `down`, `half_up`, `half_even`".to_owned(),
            );
        }
        found
    }

    /// The options of `rail X : Adapter { … }` (ADR-0051): `timeout` in milliseconds, which may
    /// only tighten the adapter's (N0918); `idempotency` and `async` are parsed but have no effect
    /// yet, and say so (N0919). Other options are left alone.
    fn rail_options(&mut self, m: ModuleId, adapter: Res, options: &[ast::RailOpt]) -> Option<u64> {
        let adapter_name = match adapter {
            Res::Adapter { name, .. } => Some(name),
            _ => None,
        };
        let found = adapter_name.and_then(nolos_rails::find).map(|b| &b.adapter);
        let mut timeout = None;
        for opt in options {
            let name = self.ast(m).text(opt.name.symbol).to_owned();
            match (name.as_str(), &opt.value) {
                ("timeout", ast::RailVal::Lit(lit)) => {
                    let text = self.ast(m).text(lit.text).to_owned();
                    let Some(ms) = duration_ms(&text) else {
                        continue;
                    };
                    // An adapter without a timeout gets `HttpRail`'s default, 30 s.
                    let limit = found.and_then(|a| a.timeout_ms).unwrap_or(30_000);
                    if ms > limit {
                        let adapter_text = adapter_name.unwrap_or("its adapter");
                        self.error(
                            codes::N0918,
                            format!(
                                "rail binding timeout {text} is above the timeout of `{adapter_text}`, {limit}ms"
                            ),
                            Label::new(lit.span, "a binding may only tighten its adapter's timeout"),
                            format!(
                                "the adapter's timeout is the rail's declared worst case; use at most {limit}ms, or leave `timeout` out"
                            ),
                        );
                    }
                    timeout = Some(ms);
                }
                ("idempotency" | "async", value) => {
                    // A value that restates the adapter's changes nothing; any other is ignored. An
                    // unknown adapter is N0001 already.
                    let words: Vec<String> = match value {
                        ast::RailVal::Idents(ns) => ns
                            .iter()
                            .map(|n| self.ast(m).text(n.symbol).to_owned())
                            .collect(),
                        ast::RailVal::Lit(lit) => vec![self.ast(m).text(lit.text).to_owned()],
                    };
                    if found.map_or(true, |a| adapter_value(a, &name) == words) {
                        continue;
                    }
                    let adapter_text = adapter_name.unwrap_or("the adapter");
                    self.diagnostics.push(Diagnostic::warning(
                        codes::N0919,
                        format!("rail binding option `{name}` has no effect yet; `{adapter_text}`'s value is used"),
                        Label::new(opt.span, "differs from the adapter, and is ignored"),
                        format!(
                            "the adapter declares `{name}` (`08-rails.md` §1); remove the option, or rely on the adapter's value (ADR-0051)"
                        ),
                    ));
                }
                _ => {}
            }
        }
        timeout
    }

    /// The adapter of `rail X : path` (ADR-0026 decision 6).
    fn adapter(&mut self, m: ModuleId, path: &ast::Path) -> Res {
        let texts: Vec<String> = path
            .segments
            .iter()
            .map(|s| self.ast(m).text(s.symbol).to_owned())
            .collect();
        let found = match texts.as_slice() {
            [name] => {
                let symbol = self.package.symbols.intern(name);
                match self.scopes[m.index()].values.get(&symbol).map(|b| b.res) {
                    Some(res @ Res::Adapter { .. }) => Some(res),
                    _ => self.scopes[m.index()]
                        .rail_packages
                        .iter()
                        .filter_map(|p| builtin_package(p))
                        .find_map(|p| {
                            p.adapters
                                .iter()
                                .find(|a| *a == name)
                                .map(|a| Res::Adapter {
                                    package: p.path,
                                    name: a,
                                })
                        }),
                }
            }
            [prefix @ .., name] => {
                let symbol = self.package.symbols.intern(&prefix[0]);
                let head = match self.scopes[m.index()].values.get(&symbol).map(|b| b.res) {
                    Some(Res::Module(module)) if prefix.len() == 1 => Some(module),
                    _ => self.module_by_path(&prefix.join("::")),
                };
                match head {
                    Some(module @ ModRef::Builtin(_)) => {
                        match self.member(m, module, name, path.span) {
                            Some((res @ Res::Adapter { .. }, _)) => Some(res),
                            _ => None,
                        }
                    }
                    _ => None,
                }
            }
            [] => None,
        };
        found.unwrap_or_else(|| {
            self.error(
                codes::N0001,
                format!("unknown name `{}`", texts.join("::")),
                Label::new(path.span, "no rail adapter with this name"),
                "import the rail package that defines it, e.g. `import rails::gsma` for \
                 `GsmaMM_v1_2`"
                    .to_owned(),
            );
            Res::Err
        })
    }

    /// Resolves a written type.
    pub(crate) fn ty(&mut self, m: ModuleId, generics: &Generics, id: ast::TypeId) -> TyId {
        self.ty_in(m, generics, id, false)
    }

    fn ty_in(&mut self, m: ModuleId, generics: &Generics, id: ast::TypeId, in_arg: bool) -> TyId {
        let t = self.ast(m)[id].clone();
        let kind = match &t.kind {
            TypeExprKind::Path { path, args } => {
                let res = self.type_path(m, generics, path, in_arg);
                let args = args
                    .iter()
                    .map(|a| match a {
                        ast::TypeArg::Type(t) => TyArg::Type(self.ty_in(m, generics, *t, true)),
                        ast::TypeArg::Lit(lit) => TyArg::Lit(ScalarLit {
                            kind: lit.kind,
                            text: self.sym(m, lit.text),
                            span: lit.span,
                        }),
                    })
                    .collect();
                TyKind::Path { res, args }
            }
            TypeExprKind::List(inner) => TyKind::List(self.ty_in(m, generics, *inner, false)),
            TypeExprKind::Tuple(elems) => TyKind::Tuple(
                elems
                    .iter()
                    .map(|&e| self.ty_in(m, generics, e, false))
                    .collect(),
            ),
            TypeExprKind::Error => TyKind::Error,
        };
        self.package.types.alloc(Ty { kind, span: t.span })
    }

    /// A type name: a generic, a module type, a prelude type, a currency in argument position,
    /// or `module::Type`.
    fn type_path(
        &mut self,
        m: ModuleId,
        generics: &Generics,
        path: &ast::Path,
        in_arg: bool,
    ) -> Res {
        let texts: Vec<String> = path
            .segments
            .iter()
            .map(|s| self.ast(m).text(s.symbol).to_owned())
            .collect();
        let found = match texts.as_slice() {
            [name] => {
                let symbol = self.package.symbols.intern(name);
                generics
                    .get(&symbol)
                    .map(|&g| Res::Def(g))
                    .or_else(|| self.scopes[m.index()].types.get(&symbol).map(|b| b.res))
                    .or_else(|| PreludeType::from_name(name).map(Res::PreludeType))
                    .or_else(|| {
                        (in_arg && self.currencies.lookup(name).is_some())
                            .then_some(Res::Currency(symbol))
                    })
            }
            [head, rest @ ..] => {
                let symbol = self.package.symbols.intern(head);
                match self.scopes[m.index()].values.get(&symbol).map(|b| b.res) {
                    Some(Res::Module(module)) if rest.len() == 1 => {
                        match self.member(m, module, &rest[0], path.span) {
                            Some((res, Namespace::Type)) => Some(res),
                            _ => None,
                        }
                    }
                    _ => None,
                }
            }
            [] => None,
        };
        found.unwrap_or_else(|| {
            let text = texts.join("::");
            let help = match self.type_candidates(m, generics, &text) {
                Some(s) => format!("did you mean `{s}`?"),
                None => "declare it with `type`, import it, or check the spelling".to_owned(),
            };
            self.error(
                codes::N0001,
                format!("unknown name `{text}`"),
                Label::new(path.span, "no type with this name"),
                help,
            );
            Res::Err
        })
    }

    fn type_candidates(&self, m: ModuleId, generics: &Generics, text: &str) -> Option<String> {
        let mut names: Vec<String> = generics
            .keys()
            .chain(self.scopes[m.index()].types.keys())
            .map(|s| self.text(*s).to_owned())
            .collect();
        names.extend(PreludeType::ALL.iter().map(|t| t.as_str().to_owned()));
        suggest::closest(text, names.iter().map(String::as_str))
    }
}

/// Milliseconds of a duration literal: `500ms`, `3s`, `2m`, `1h`, `1d`.
fn duration_ms(text: &str) -> Option<u64> {
    let i = text.find(|c: char| !c.is_ascii_digit() && c != '_')?;
    let (num, unit) = text.split_at(i);
    let n: u64 = num.replace('_', "").parse().ok()?;
    let unit_ms = match unit {
        "ms" => 1,
        "s" => 1_000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => return None,
    };
    n.checked_mul(unit_ms)
}

/// An adapter's `idempotency` or `async` value, as the words a binding would write.
fn adapter_value(a: &nolos_rails::Adapter, option: &str) -> Vec<String> {
    use nolos_rails::{AsyncMode, Idempotency};
    match option {
        "idempotency" => vec![match a.idempotency {
            Idempotency::Replay => "replay".to_owned(),
            Idempotency::Reject => "reject".to_owned(),
        }],
        _ => a
            .async_modes
            .iter()
            .map(|m| match m {
                AsyncMode::Callback => "callback".to_owned(),
                AsyncMode::Poll => "poll".to_owned(),
            })
            .collect(),
    }
}
