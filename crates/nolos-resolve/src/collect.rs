//! Passes 1 and 2: collecting items into module scopes, and resolving imports.

use std::collections::HashMap;

use nolos_diagnostics::{codes, Label};
use nolos_hir::{
    builtin_package, Audit, Def, DefId, DefKind, Import, ModRef, ModuleId, ModuleInfo, Namespace,
    Res, Visibility,
};
use nolos_span::Span;
use nolos_syntax::ast::{self, ItemKind, TypeBody};
use nolos_syntax::Symbol;

use crate::{Binding, ModuleScope, Resolver};

impl Resolver<'_> {
    /// What the item's `@audit` says, with N0703 unless it is plain or `off` with a reason
    /// (ADR-0033 decision 5).
    fn audit(&mut self, m: ModuleId, annotations: &[ast::Annotation]) -> Audit {
        let mut audit = Audit::default();
        for a in annotations {
            if self.ast(m).text(a.name.symbol) != "audit" || a.args.is_empty() {
                continue;
            }
            let reason = match a.args.as_slice() {
                [ast::AnnoArg::Ident(off), ast::AnnoArg::Lit(ast::Lit::Str(parts))]
                    if self.ast(m).text(off.symbol) == "off" =>
                {
                    match parts.as_slice() {
                        [ast::StrPart::Text { text, .. }]
                            if !self.ast(m).text(*text).trim().is_empty() =>
                        {
                            Some(self.sym(m, *text))
                        }
                        _ => None,
                    }
                }
                _ => None,
            };
            match reason {
                Some(reason) => audit = Audit::Off(reason),
                None => self.error(
                    codes::N0703,
                    "`@audit(off)` needs a reason".to_owned(),
                    Label::new(a.span, "no justification"),
                    "write `@audit(off, \"why this item may leave no journal entry\")`".to_owned(),
                ),
            }
        }
        audit
    }

    /// Pass 1 for every module, then the package-wide account check.
    pub(crate) fn collect_all(&mut self) {
        for (i, input) in self.inputs.iter().enumerate() {
            self.package.modules.push(ModuleInfo {
                path: input.path.to_owned(),
                file: input.file,
                items: Vec::new(),
                imports: Vec::new(),
            });
            self.scopes.push(ModuleScope::default());
            self.collect(ModuleId(i as u32));
        }
        // Account names key `nolos.toml`, so they are unique in the package (ADR-0026).
        let mut seen: HashMap<String, Span> = HashMap::new();
        for &account in &self.accounts.clone() {
            let name = self.package.defs[account].name;
            let text = self.text(name.symbol).to_owned();
            match seen.get(&text) {
                Some(&first) if first.file != name.span.file => {
                    self.duplicate(&text, name.span, first);
                }
                Some(_) => {} // same module: already reported by `bind`
                None => {
                    seen.insert(text, name.span);
                }
            }
        }
    }

    /// Pass 1: one definition per item (and per variant and generic), bound in the module scope.
    fn collect(&mut self, m: ModuleId) {
        let ast = self.ast(m);
        let items: Vec<ast::ItemId> = ast.items.clone();
        for item_id in items {
            let item = self.ast(m)[item_id].clone();
            let def = self.collect_item(m, &item);
            self.scopes[m.index()].item_defs.push(def);
            if let Some(def) = def {
                self.package.modules[m.index()].items.push(def);
            }
        }
    }

    fn collect_item(&mut self, m: ModuleId, item: &ast::Item) -> Option<DefId> {
        let (name, kind, vis) = match &item.kind {
            ItemKind::Import { .. } | ItemKind::Error => return None,
            ItemKind::Type { name, body, .. } => {
                let kind = match body {
                    TypeBody::Record(_) => DefKind::Record {
                        generics: Vec::new(),
                        fields: Vec::new(),
                    },
                    TypeBody::Enum(_) => DefKind::Enum {
                        generics: Vec::new(),
                        variants: Vec::new(),
                    },
                };
                (*name, kind, Visibility::Public)
            }
            // The real kind of these is filled in by pass 3.
            ItemKind::Rail { name, .. } => (*name, placeholder(), Visibility::Public),
            ItemKind::Session { name, .. } => (*name, placeholder(), Visibility::Public),
            ItemKind::Flow(c) => (c.name, placeholder(), Visibility::Public),
            ItemKind::Fn(c) => (c.name, placeholder(), Visibility::Module),
            ItemKind::Tariff { name, .. } => (*name, placeholder(), Visibility::Public),
            ItemKind::Account { name, .. } => (*name, placeholder(), Visibility::Public),
        };
        // Not `kind.namespace()`: the placeholder kind is not the item's.
        let namespace = match item.kind {
            ItemKind::Type { .. } => Namespace::Type,
            _ => Namespace::Value,
        };
        let name = self.name(m, name);
        self.reject_currency(name);
        let annotations = item
            .annotations
            .iter()
            .map(|a| self.sym(m, a.name.symbol))
            .collect();
        let audit = self.audit(m, &item.annotations);
        let def = self.package.defs.alloc(Def {
            name,
            module: m,
            vis,
            kind,
            annotations,
            audit,
            span: item.span,
        });
        self.bind(m, namespace, name.symbol, Res::Def(def), name.span);
        if matches!(item.kind, ItemKind::Account { .. }) {
            self.accounts.push(def);
        }
        if let ItemKind::Type {
            body: TypeBody::Enum(variants),
            ..
        } = &item.kind
        {
            // Variants are bare names in the module's value namespace (ADR-0026 decision 3).
            let mut ids = Vec::new();
            for v in variants {
                let vname = self.name(m, v.name);
                self.reject_currency(vname);
                let vdef = self.package.defs.alloc(Def {
                    name: vname,
                    module: m,
                    vis: Visibility::Public,
                    kind: DefKind::Variant {
                        parent: def,
                        fields: Vec::new(),
                    },
                    annotations: Vec::new(),
                    audit: Audit::default(),
                    span: v.span,
                });
                self.bind(
                    m,
                    Namespace::Value,
                    vname.symbol,
                    Res::Def(vdef),
                    vname.span,
                );
                ids.push(vdef);
            }
            if let DefKind::Enum { variants, .. } = &mut self.package.defs[def].kind {
                *variants = ids;
            }
        }
        Some(def)
    }

    /// Binds `symbol` at module level, or reports N0002 if the namespace already has it.
    pub(crate) fn bind(
        &mut self,
        m: ModuleId,
        namespace: Namespace,
        symbol: Symbol,
        res: Res,
        span: Span,
    ) {
        let scope = &mut self.scopes[m.index()];
        let map = match namespace {
            Namespace::Type => &mut scope.types,
            Namespace::Value => &mut scope.values,
        };
        if let Some(first) = map.get(&symbol) {
            let first = first.span;
            let text = self.text(symbol).to_owned();
            self.duplicate(&text, span, first);
        } else {
            map.insert(symbol, Binding { res, span });
        }
    }

    /// Pass 2: the imports of module `m`.
    pub(crate) fn imports(&mut self, m: ModuleId) {
        let items: Vec<ast::ItemId> = self.ast(m).items.clone();
        for item_id in items {
            let item = self.ast(m)[item_id].clone();
            if let ItemKind::Import { path, alias } = &item.kind {
                self.import(m, path, *alias, item.span);
            }
        }
    }

    fn import(&mut self, m: ModuleId, path: &ast::Path, alias: Option<ast::Name>, span: Span) {
        let segments: Vec<String> = path
            .segments
            .iter()
            .map(|s| self.ast(m).text(s.symbol).to_owned())
            .collect();
        let Some(last) = path.segments.last().copied() else {
            return;
        };
        let alias = self.name(m, alias.unwrap_or(last));
        self.reject_currency(alias);
        let joined = segments.join("::");

        let found = match self.module_by_path(&joined) {
            Some(module) => Some((Res::Module(module), Namespace::Value)),
            None => {
                let prefix = segments[..segments.len() - 1].join("::");
                match self.module_by_path(&prefix) {
                    Some(module) if segments.len() > 1 => {
                        let name = &segments[segments.len() - 1];
                        self.member(m, module, name, last.span)
                    }
                    _ => None,
                }
            }
        };
        let Some((res, namespace)) = found else {
            self.error(
                codes::N0001,
                format!("unknown name `{joined}`"),
                Label::new(path.span, "no module or item with this path"),
                "import a module of this package (its file path, with `::` for `/`), an item \
                 of one (`import cash_out::settle`), or a built-in package: `fx`, \
                 `rails::gsma`, `rails::mojaloop`, `rails::aggregator`"
                    .to_owned(),
            );
            return;
        };
        if let Res::Module(ModRef::Builtin(p)) = res {
            if builtin_package(p).is_some_and(|p| !p.adapters.is_empty())
                || self.package.rails.package(p).is_some()
            {
                self.scopes[m.index()].rail_packages.push(p);
            }
        }
        self.bind(m, namespace, alias.symbol, res, alias.span);
        self.package.modules[m.index()]
            .imports
            .push(Import { alias, res, span });
    }

    /// The module of the package or built-in package at `path`.
    pub(crate) fn module_by_path(&self, path: &str) -> Option<ModRef> {
        if let Some(i) = self.inputs.iter().position(|input| input.path == path) {
            return Some(ModRef::Package(ModuleId(i as u32)));
        }
        builtin_package(path)
            .map(|p| p.path)
            .or_else(|| self.package.rails.package(path).map(|f| f.package))
            .map(ModRef::Builtin)
    }

    /// Adapter `name` of rail package `path`: a built-in one, or one of the package's own
    /// adapter files (ADR-0062).
    pub(crate) fn package_adapter(&self, path: &str, name: &str) -> Option<Res> {
        if let Some(p) = builtin_package(path) {
            let a = p.adapters.iter().find(|a| **a == name)?;
            return Some(Res::Adapter {
                package: p.path,
                name: a,
            });
        }
        let f = self.package.rails.package(path)?;
        (f.adapter.name == name).then(|| Res::Adapter {
            package: f.package,
            name: nolos_rails::intern(name),
        })
    }

    /// The item `name` of `module`, as seen from module `from`: values first, then types.
    /// Reports N0003 for another module's `fn` (and still returns it, to avoid cascades).
    pub(crate) fn member(
        &mut self,
        from: ModuleId,
        module: ModRef,
        name: &str,
        span: Span,
    ) -> Option<(Res, Namespace)> {
        match module {
            ModRef::Builtin(path) => {
                if let Some(package) = builtin_package(path) {
                    if let Some(v) = package.values.iter().find(|v| **v == name) {
                        return Some((
                            Res::BuiltinValue {
                                package: package.path,
                                name: v,
                            },
                            Namespace::Value,
                        ));
                    }
                }
                Some((self.package_adapter(path, name)?, Namespace::Value))
            }
            ModRef::Package(target) => {
                let symbol = self.package.symbols.intern(name);
                let scope = &self.scopes[target.index()];
                let found = [
                    (scope.values.get(&symbol), Namespace::Value),
                    (scope.types.get(&symbol), Namespace::Type),
                ]
                .into_iter()
                .find_map(|(b, ns)| match b.map(|b| b.res) {
                    // Only the module's own items, not what it imports.
                    Some(Res::Def(def)) if self.package.defs[def].module == target => {
                        Some((def, ns))
                    }
                    _ => None,
                });
                let (def, ns) = found?;
                if self.package.defs[def].vis == Visibility::Module && from != target {
                    let module_path = self.package.module(target).path.clone();
                    self.error(
                        codes::N0003,
                        format!("`{name}` is private to module `{module_path}`"),
                        Label::new(span, "a `fn` of another module"),
                        "a `fn` is a helper of its own module (ADR-0026); call a flow of that \
                         module instead, or move the `fn` here"
                            .to_owned(),
                    );
                }
                Some((Res::Def(def), ns))
            }
        }
    }
}

/// A kind that pass 3 replaces before [`crate::resolve`] returns.
fn placeholder() -> DefKind {
    DefKind::Generic
}
