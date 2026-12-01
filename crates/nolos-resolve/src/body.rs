//! Pass 3 for flow and fn bodies: locals, scopes, paths and patterns.

use std::collections::HashMap;

use la_arena::Arena;
use nolos_diagnostics::{codes, Label};
use nolos_hir::{
    Arg, Arm, Availability, Block, BlockId, Body, DefId, DefKind, Expr, ExprId, ExprKind, Local,
    LocalId, ModRef, ModuleId, Name, Origin, Pat, PatId, PatKind, PreludeType, PreludeValue, Res,
    ScalarLit, Signature, Stmt, StmtId, StmtKind, StrPart, TariffValue, TyId,
};
use nolos_span::Span;
use nolos_syntax::ast::{self, Lit};
use nolos_syntax::Symbol;

use crate::items::Generics;
use crate::{suggest, Resolver};

/// The signature of a synthetic flow or fn: its parameters (the session's names), its result,
/// its budget and where it comes from.
pub(crate) struct SyntheticSig {
    pub(crate) params: Vec<(Name, TyId)>,
    pub(crate) ret: Option<TyId>,
    pub(crate) within: Option<ScalarLit>,
    pub(crate) origin: Origin,
}

/// What a synthetic body is made of.
pub(crate) enum SyntheticRoot {
    /// A step's block.
    Block(ast::BlockId),
    /// A screen's string expression, and the span to give its block.
    Expr(ast::ExprId, Span),
}

/// The state of one body being lowered.
struct Cx {
    m: ModuleId,
    /// Inside a `@test` fn: the test prelude and `assert` are available.
    in_test: bool,
    /// How many `defer reconcile` arms enclose this point: `Timeout` is available if > 0.
    reconcile_arms: u32,
    /// Lexical scopes, innermost last.
    scopes: Vec<Vec<(Symbol, LocalId)>>,
    locals: Arena<Local>,
    exprs: Arena<Expr>,
    stmts: Arena<Stmt>,
    pats: Arena<Pat>,
    blocks: Arena<Block>,
}

impl Cx {
    fn lookup(&self, symbol: Symbol) -> Option<LocalId> {
        self.scopes
            .iter()
            .rev()
            .flat_map(|s| s.iter().rev())
            .find(|(s, _)| *s == symbol)
            .map(|&(_, l)| l)
    }

    /// A new local in the innermost scope, recording the local it hides.
    fn bind(&mut self, name: Name) -> LocalId {
        let shadows = self.lookup(name.symbol);
        let id = self.locals.alloc(Local { name, shadows });
        if let Some(scope) = self.scopes.last_mut() {
            scope.push((name.symbol, id));
        }
        id
    }
}

impl Resolver<'_> {
    /// The signature and body of a flow or fn.
    pub(crate) fn callable(
        &mut self,
        m: ModuleId,
        owner: DefId,
        c: &ast::Callable,
        in_test: bool,
    ) -> Signature {
        let params_ty = c
            .params
            .iter()
            .map(|p| self.ty(m, &Generics::new(), p.ty))
            .collect();
        let ret = c.ret.map(|t| self.ty(m, &Generics::new(), t));
        let mut cx = Cx {
            m,
            in_test,
            reconcile_arms: 0,
            scopes: vec![Vec::new()],
            locals: Arena::new(),
            exprs: Arena::new(),
            stmts: Arena::new(),
            pats: Arena::new(),
            blocks: Arena::new(),
        };
        let mut seen: HashMap<Symbol, Span> = HashMap::new();
        let mut params = Vec::new();
        for p in &c.params {
            let name = self.name(m, p.name);
            self.reject_currency(name);
            if let Some(&first) = seen.get(&name.symbol) {
                let text = self.text(name.symbol).to_owned();
                self.duplicate(&text, name.span, first);
            } else {
                seen.insert(name.symbol, name.span);
            }
            params.push(cx.bind(name));
        }
        let root = self.block(&mut cx, c.body);
        let body = self.package.bodies.alloc(Body {
            owner,
            params,
            root,
            locals: cx.locals,
            exprs: cx.exprs,
            stmts: cx.stmts,
            pats: cx.pats,
            blocks: cx.blocks,
        });
        let within = c.within.as_ref().map(|lit| self.scalar(m, lit));
        Signature {
            params: params_ty,
            ret,
            within,
            body,
            origin: None,
        }
    }

    /// The signature and body of tariff `owner`'s function (ADR-0052 S8): `fn (amount: input)
    /// -> output`, whose body is `if amount <= hi₁ { fee₁ } else if … else { feeₙ }` over `bands`,
    /// sorted by their lower bound. The bands are contiguous (N0501, N0502), so the upper bounds
    /// alone choose the band.
    pub(crate) fn tariff_fn(
        &mut self,
        m: ModuleId,
        owner: DefId,
        input: TyId,
        output: TyId,
        bands: &[(Option<ScalarLit>, TariffValue)],
        span: Span,
    ) -> Signature {
        let mut cx = Cx {
            m,
            in_test: false,
            reconcile_arms: 0,
            scopes: vec![Vec::new()],
            locals: Arena::new(),
            exprs: Arena::new(),
            stmts: Arena::new(),
            pats: Arena::new(),
            blocks: Arena::new(),
        };
        let name = Name {
            symbol: self.package.symbols.intern("amount"),
            span,
        };
        let amount = cx.bind(name);
        let percent = self.package.symbols.intern("percent");
        let round = self.package.symbols.intern("round");
        let fee = |cx: &mut Cx, v: &TariffValue| -> ExprId {
            match v {
                TariffValue::Money(lit) => cx.exprs.alloc(Expr {
                    kind: ExprKind::Lit(*lit),
                    span: lit.span,
                }),
                TariffValue::Percent(pct, r) => {
                    let receiver = cx.exprs.alloc(Expr {
                        kind: ExprKind::Path {
                            res: Res::Local(amount),
                            tail: Vec::new(),
                        },
                        span: pct.span,
                    });
                    let value = cx.exprs.alloc(Expr {
                        kind: ExprKind::Lit(*pct),
                        span: pct.span,
                    });
                    let mode = cx.exprs.alloc(Expr {
                        kind: ExprKind::Path {
                            res: r.map_or(Res::Err, Res::Rounding),
                            tail: Vec::new(),
                        },
                        span: pct.span,
                    });
                    cx.exprs.alloc(Expr {
                        kind: ExprKind::Method {
                            receiver,
                            method: Name {
                                symbol: percent,
                                span: pct.span,
                            },
                            args: vec![
                                Arg { name: None, value },
                                Arg {
                                    name: Some(Name {
                                        symbol: round,
                                        span: pct.span,
                                    }),
                                    value: mode,
                                },
                            ],
                        },
                        span: pct.span,
                    })
                }
            }
        };
        // Built from the last band up: each band's test wraps the chain after it.
        let mut chain: Option<ExprId> = None;
        for (hi, value) in bands.iter().rev() {
            let value = fee(&mut cx, value);
            chain = Some(match (hi, chain) {
                (Some(hi), Some(rest)) => {
                    let lhs = cx.exprs.alloc(Expr {
                        kind: ExprKind::Path {
                            res: Res::Local(amount),
                            tail: Vec::new(),
                        },
                        span: hi.span,
                    });
                    let rhs = cx.exprs.alloc(Expr {
                        kind: ExprKind::Lit(*hi),
                        span: hi.span,
                    });
                    let cond = cx.exprs.alloc(Expr {
                        kind: ExprKind::Binary {
                            op: ast::BinOp::Le,
                            lhs,
                            rhs,
                        },
                        span: hi.span,
                    });
                    let then = cx.blocks.alloc(Block {
                        stmts: Vec::new(),
                        tail: Some(value),
                        span: hi.span,
                    });
                    cx.exprs.alloc(Expr {
                        kind: ExprKind::If {
                            cond,
                            then,
                            otherwise: Some(rest),
                        },
                        span,
                    })
                }
                // The last band, or one with no upper bound, ends the chain.
                _ => value,
            });
        }
        let tail = chain.unwrap_or_else(|| {
            cx.exprs.alloc(Expr {
                kind: ExprKind::Error,
                span,
            })
        });
        let root = cx.blocks.alloc(Block {
            stmts: Vec::new(),
            tail: Some(tail),
            span,
        });
        let body = self.package.bodies.alloc(Body {
            owner,
            params: vec![amount],
            root,
            locals: cx.locals,
            exprs: cx.exprs,
            stmts: cx.stmts,
            pats: cx.pats,
            blocks: cx.blocks,
        });
        Signature {
            params: vec![input],
            ret: Some(output),
            within: None,
            body,
            origin: None,
        }
    }

    /// The signature and body of a synthetic flow or fn made from a session step (ADR-0052
    /// S7): its parameters are the session's names in scope, and its body is the step's block
    /// or, for a screen, the screen's string as the tail of an empty block.
    pub(crate) fn synthetic(
        &mut self,
        m: ModuleId,
        owner: DefId,
        root: SyntheticRoot,
        sig: SyntheticSig,
    ) -> Signature {
        let mut cx = Cx {
            m,
            in_test: false,
            reconcile_arms: 0,
            scopes: vec![Vec::new()],
            locals: Arena::new(),
            exprs: Arena::new(),
            stmts: Arena::new(),
            pats: Arena::new(),
            blocks: Arena::new(),
        };
        let SyntheticSig {
            params,
            ret,
            within,
            origin,
        } = sig;
        let locals = params.iter().map(|&(name, _)| cx.bind(name)).collect();
        let root = match root {
            SyntheticRoot::Block(b) => self.block(&mut cx, b),
            SyntheticRoot::Expr(e, span) => {
                let tail = Some(self.expr(&mut cx, e));
                cx.blocks.alloc(Block {
                    stmts: Vec::new(),
                    tail,
                    span,
                })
            }
        };
        let body = self.package.bodies.alloc(Body {
            owner,
            params: locals,
            root,
            locals: cx.locals,
            exprs: cx.exprs,
            stmts: cx.stmts,
            pats: cx.pats,
            blocks: cx.blocks,
        });
        Signature {
            params: params.iter().map(|&(_, t)| t).collect(),
            ret,
            within,
            body,
            origin: Some(origin),
        }
    }

    fn block(&mut self, cx: &mut Cx, id: ast::BlockId) -> BlockId {
        let block = self.ast(cx.m)[id].clone();
        cx.scopes.push(Vec::new());
        let stmts = block.stmts.iter().map(|&s| self.stmt(cx, s)).collect();
        let tail = block.tail.map(|e| self.expr(cx, e));
        cx.scopes.pop();
        cx.blocks.alloc(Block {
            stmts,
            tail,
            span: block.span,
        })
    }

    fn stmt(&mut self, cx: &mut Cx, id: ast::StmtId) -> StmtId {
        let stmt = self.ast(cx.m)[id].clone();
        let kind = match &stmt.kind {
            ast::StmtKind::Let { pat, ty, init } => {
                // The initialiser sees the scope before the new bindings.
                let init = self.expr(cx, *init);
                let ty = ty.map(|t| self.ty(cx.m, &Generics::new(), t));
                let pat = self.pattern(cx, *pat);
                StmtKind::Let { pat, ty, init }
            }
            ast::StmtKind::For { pat, iter, body } => {
                let iter = self.expr(cx, *iter);
                cx.scopes.push(Vec::new());
                let pat = self.pattern(cx, *pat);
                let body = self.block(cx, *body);
                cx.scopes.pop();
                StmtKind::For { pat, iter, body }
            }
            ast::StmtKind::Return(value) => StmtKind::Return(value.map(|e| self.expr(cx, e))),
            ast::StmtKind::Expr(e) => StmtKind::Expr(self.expr(cx, *e)),
            ast::StmtKind::Error => StmtKind::Error,
        };
        cx.stmts.alloc(Stmt {
            kind,
            span: stmt.span,
        })
    }

    fn args(&mut self, cx: &mut Cx, args: &[ast::Arg]) -> Vec<Arg> {
        args.iter()
            .map(|a| {
                let name = a.name.map(|n| self.name(cx.m, n));
                let is_round = a
                    .name
                    .is_some_and(|n| self.ast(cx.m).text(n.symbol) == "round");
                let value = match &self.ast(cx.m)[a.value].kind {
                    // `round = up`: a rounding mode only, never a local (ADR-0026).
                    ast::ExprKind::Path(path) if is_round && path.segments.len() == 1 => {
                        let seg = path.segments[0];
                        let res = self.rounding(cx.m, seg).map_or(Res::Err, Res::Rounding);
                        let span = self.ast(cx.m)[a.value].span;
                        cx.exprs.alloc(Expr {
                            kind: ExprKind::Path {
                                res,
                                tail: Vec::new(),
                            },
                            span,
                        })
                    }
                    _ => self.expr(cx, a.value),
                };
                Arg { name, value }
            })
            .collect()
    }

    fn arms(&mut self, cx: &mut Cx, arms: &[ast::Arm], reconcile: bool) -> Vec<Arm> {
        arms.iter()
            .map(|a| {
                if reconcile {
                    cx.reconcile_arms += 1;
                }
                cx.scopes.push(Vec::new());
                let pat = self.pattern(cx, a.pat);
                let body = self.expr(cx, a.body);
                cx.scopes.pop();
                if reconcile {
                    cx.reconcile_arms -= 1;
                }
                Arm { pat, body }
            })
            .collect()
    }

    fn expr(&mut self, cx: &mut Cx, id: ast::ExprId) -> ExprId {
        let expr = self.ast(cx.m)[id].clone();
        let kind = match &expr.kind {
            ast::ExprKind::Lit(Lit::Scalar(lit)) => ExprKind::Lit(ScalarLit {
                kind: lit.kind,
                text: self.sym(cx.m, lit.text),
                span: lit.span,
            }),
            ast::ExprKind::Lit(Lit::Str(parts)) => ExprKind::Str(
                parts
                    .iter()
                    .map(|p| match p {
                        ast::StrPart::Text { text, .. } => StrPart::Text(self.sym(cx.m, *text)),
                        ast::StrPart::Interp(e) => StrPart::Interp(self.expr(cx, *e)),
                    })
                    .collect(),
            ),
            ast::ExprKind::Path(path) => {
                let (res, tail) = self.value_path(cx, path);
                ExprKind::Path { res, tail }
            }
            ast::ExprKind::Call { callee, args } => ExprKind::Call {
                callee: self.expr(cx, *callee),
                args: self.args(cx, args),
            },
            ast::ExprKind::Method {
                receiver,
                method,
                args,
            } => ExprKind::Method {
                receiver: self.expr(cx, *receiver),
                method: self.name(cx.m, *method),
                args: self.args(cx, args),
            },
            ast::ExprKind::Field { base, field } => ExprKind::Field {
                base: self.expr(cx, *base),
                field: self.name(cx.m, *field),
            },
            ast::ExprKind::Binary { op, lhs, rhs } => ExprKind::Binary {
                op: *op,
                lhs: self.expr(cx, *lhs),
                rhs: self.expr(cx, *rhs),
            },
            ast::ExprKind::Unary { op, operand } => ExprKind::Unary {
                op: *op,
                operand: self.expr(cx, *operand),
            },
            ast::ExprKind::Try(e) => ExprKind::Try(self.expr(cx, *e)),
            ast::ExprKind::Tuple(es) => {
                ExprKind::Tuple(es.iter().map(|&e| self.expr(cx, e)).collect())
            }
            ast::ExprKind::List(es) => {
                ExprKind::List(es.iter().map(|&e| self.expr(cx, e)).collect())
            }
            ast::ExprKind::Block(b) => ExprKind::Block(self.block(cx, *b)),
            ast::ExprKind::If {
                cond,
                then,
                otherwise,
            } => ExprKind::If {
                cond: self.expr(cx, *cond),
                then: self.block(cx, *then),
                otherwise: otherwise.map(|e| self.expr(cx, e)),
            },
            ast::ExprKind::Match { scrutinee, arms } => ExprKind::Match {
                scrutinee: self.expr(cx, *scrutinee),
                arms: self.arms(cx, arms, false),
            },
            ast::ExprKind::Lambda { param, body } => {
                cx.scopes.push(Vec::new());
                let name = self.name(cx.m, *param);
                self.reject_currency(name);
                let param = cx.bind(name);
                let body = self.expr(cx, *body);
                cx.scopes.pop();
                ExprKind::Lambda { param, body }
            }
            ast::ExprKind::Escalate { value, evidence } => ExprKind::Escalate {
                value: self.expr(cx, *value),
                evidence: evidence.map(|e| self.expr(cx, e)),
            },
            ast::ExprKind::Defer { probe, args, arms } => ExprKind::Defer {
                // The header is evaluated before the arms capture anything (`01` §6).
                probe: self.expr(cx, *probe),
                args: self.args(cx, args),
                arms: self.arms(cx, arms, true),
            },
            ast::ExprKind::Error => ExprKind::Error,
        };
        cx.exprs.alloc(Expr {
            kind,
            span: expr.span,
        })
    }

    /// A path in an expression: its resolved head and the unresolved tail.
    fn value_path(&mut self, cx: &mut Cx, path: &ast::Path) -> (Res, Vec<Name>) {
        let segments: Vec<Name> = path.segments.iter().map(|&s| self.name(cx.m, s)).collect();
        let Some(&head) = segments.first() else {
            return (Res::Err, Vec::new());
        };
        let text = self.text(head.symbol).to_owned();
        let multi = segments.len() > 1;

        let mut res = match self.value_head(cx, head, multi) {
            Some(res) => res,
            None => {
                self.unknown_value(cx, head, &text);
                return (Res::Err, segments[1..].to_vec());
            }
        };
        let mut rest = &segments[1..];
        // Walk through module segments: `cash_out::settle`, `fx::quote`.
        while let (Res::Module(module), Some(&next)) = (res, rest.first()) {
            let next_text = self.text(next.symbol).to_owned();
            match self.member(cx.m, module, &next_text, next.span) {
                Some((found, _)) => {
                    res = found;
                    rest = &rest[1..];
                }
                None => {
                    let module_text = module_path(self, module);
                    self.error(
                        codes::N0001,
                        format!("unknown name `{module_text}::{next_text}`"),
                        Label::new(next.span, format!("not an item of `{module_text}`")),
                        "check the spelling, or the module that defines it".to_owned(),
                    );
                    return (Res::Err, rest[1..].to_vec());
                }
            }
        }
        // N0401 (`01` §7): a random key is a test fixture; real keys come from business ids.
        if let (Res::PreludeType(PreludeType::IdemKey), Some(&next)) = (res, rest.first()) {
            if !cx.in_test && self.text(next.symbol) == "new" {
                self.error(
                    codes::N0401,
                    "`IdemKey::new()` is only allowed in tests".to_owned(),
                    Label::new(next.span, "a fresh random key on every run"),
                    "derive the key from a stable business id, `IdemKey::from(order.id)`, or \
                     from the caller's key, `key.derive(\"step\")`: a retried request must reuse \
                     the same key"
                        .to_owned(),
                );
            }
        }
        // `Enum::Variant` for an enum of the package.
        if let (Res::Def(def), Some(&next)) = (res, rest.first()) {
            if let Some(variant) = self.variant_of(def, next.symbol) {
                res = Res::Def(variant);
                rest = &rest[1..];
            }
        }
        if rest.is_empty() {
            if let Res::Module(module) = res {
                let module_text = module_path(self, module);
                self.error(
                    codes::N0001,
                    format!("unknown name `{module_text}`"),
                    Label::new(path.span, "a module, not a value"),
                    format!("name an item of it, e.g. `{module_text}::…`"),
                );
                return (Res::Err, Vec::new());
            }
        }
        (res, rest.to_vec())
    }

    /// The head of a value path. Types count only for a path with more segments
    /// (`IdemKey::new`), never alone.
    fn value_head(&mut self, cx: &Cx, head: Name, multi: bool) -> Option<Res> {
        if let Some(local) = cx.lookup(head.symbol) {
            return Some(Res::Local(local));
        }
        let scope = &self.scopes[cx.m.index()];
        if let Some(b) = scope.values.get(&head.symbol) {
            return Some(b.res);
        }
        let text = self.text(head.symbol).to_owned();
        if let Some(value) = PreludeValue::from_name(&text) {
            match value.availability() {
                Availability::Everywhere => return Some(Res::PreludeValue(value)),
                Availability::ReconcileArms if cx.reconcile_arms > 0 => {
                    return Some(Res::PreludeValue(value))
                }
                Availability::Test if cx.in_test => return Some(Res::PreludeValue(value)),
                Availability::TestAssert => {
                    if !cx.in_test {
                        self.error(
                            codes::N0702,
                            "`assert` is only allowed in @test functions".to_owned(),
                            Label::new(head.span, "outside a `@test` fn"),
                            "handle the case explicitly (`match`, `Outcome`, `escalate`), or \
                             move this check into a `@test` fn"
                                .to_owned(),
                        );
                    }
                    return Some(Res::PreludeValue(value));
                }
                _ => {}
            }
        }
        if self.currencies.lookup(&text).is_some() {
            return Some(Res::Currency(head.symbol));
        }
        // Rail evidence has no constructors: resolve it here, and the type checker reports
        // N0310 rather than an unknown name (ADR-0023).
        if let Some(
            t @ (PreludeType::Receipt
            | PreludeType::Abort
            | PreludeType::Probe
            | PreludeType::Outcome),
        ) = PreludeType::from_name(&text)
        {
            return Some(Res::PreludeType(t));
        }
        if multi {
            let scope = &self.scopes[cx.m.index()];
            if let Some(b) = scope.types.get(&head.symbol) {
                return Some(b.res);
            }
            if let Some(t) = PreludeType::from_name(&text) {
                return Some(Res::PreludeType(t));
            }
        }
        None
    }

    fn unknown_value(&mut self, cx: &Cx, head: Name, text: &str) {
        let help = match PreludeValue::from_name(text).map(PreludeValue::availability) {
            Some(Availability::ReconcileArms) => {
                format!("`{text}` exists only inside the arms of `defer reconcile` (`01` §6)")
            }
            Some(Availability::Test) => {
                format!("`{text}` is part of the test prelude: only `@test` fns can use it")
            }
            _ => match self.value_candidates(cx, text) {
                Some(s) => format!("did you mean `{s}`?"),
                None if self.scopes[cx.m.index()].types.contains_key(&head.symbol)
                    || PreludeType::from_name(text).is_some() =>
                {
                    format!("`{text}` is a type, not a value")
                }
                None => "declare it, import it, or check the spelling".to_owned(),
            },
        };
        self.error(
            codes::N0001,
            format!("unknown name `{text}`"),
            Label::new(head.span, "not found in this scope"),
            help,
        );
    }

    fn value_candidates(&self, cx: &Cx, text: &str) -> Option<String> {
        let mut names: Vec<String> = cx
            .scopes
            .iter()
            .flatten()
            .map(|(s, _)| self.text(*s).to_owned())
            .collect();
        names.extend(
            self.scopes[cx.m.index()]
                .values
                .keys()
                .map(|s| self.text(*s).to_owned()),
        );
        names.extend(
            PreludeValue::ALL
                .iter()
                .filter(|v| match v.availability() {
                    Availability::Everywhere => true,
                    Availability::ReconcileArms => cx.reconcile_arms > 0,
                    Availability::Test | Availability::TestAssert => cx.in_test,
                })
                .map(|v| v.as_str().to_owned()),
        );
        suggest::closest(text, names.iter().map(String::as_str))
    }

    fn variant_of(&self, def: DefId, symbol: Symbol) -> Option<DefId> {
        match &self.package.defs[def].kind {
            DefKind::Enum { variants, .. } => variants
                .iter()
                .copied()
                .find(|&v| self.package.defs[v].name.symbol == symbol),
            _ => None,
        }
    }

    fn pattern(&mut self, cx: &mut Cx, id: ast::PatId) -> PatId {
        let mut seen = HashMap::new();
        self.pattern_in(cx, id, &mut seen)
    }

    /// `seen` holds the names already bound by this pattern (N0002 on a repeat).
    fn pattern_in(
        &mut self,
        cx: &mut Cx,
        id: ast::PatId,
        seen: &mut HashMap<Symbol, Span>,
    ) -> PatId {
        let pat = self.ast(cx.m)[id].clone();
        let kind = match &pat.kind {
            ast::PatternKind::Bind(name) => {
                let name = self.name(cx.m, *name);
                self.reject_currency(name);
                if let Some(&first) = seen.get(&name.symbol) {
                    let text = self.text(name.symbol).to_owned();
                    self.duplicate(&text, name.span, first);
                } else {
                    seen.insert(name.symbol, name.span);
                }
                PatKind::Bind(cx.bind(name))
            }
            ast::PatternKind::Wild => PatKind::Wild,
            ast::PatternKind::Tuple(ps) => {
                PatKind::Tuple(ps.iter().map(|&p| self.pattern_in(cx, p, seen)).collect())
            }
            // `let USD = …` parses as a variant pattern (ADR-0015): an attempt to bind a
            // currency code, so N0005 rather than N0001.
            ast::PatternKind::Variant { path, fields: None }
                if path.segments.len() == 1
                    && self
                        .currencies
                        .lookup(self.ast(cx.m).text(path.segments[0].symbol))
                        .is_some() =>
            {
                let name = self.name(cx.m, path.segments[0]);
                self.reject_currency(name);
                PatKind::Variant {
                    res: Res::Err,
                    fields: None,
                }
            }
            ast::PatternKind::Variant { path, fields } => {
                let res = self.variant_path(cx, path);
                let fields = fields
                    .as_ref()
                    .map(|fs| fs.iter().map(|&p| self.pattern_in(cx, p, seen)).collect());
                PatKind::Variant { res, fields }
            }
            ast::PatternKind::Error => PatKind::Error,
        };
        cx.pats.alloc(Pat {
            kind,
            span: pat.span,
        })
    }

    /// A variant in a pattern: it must resolve to a variant (`03` §1), else N0001.
    fn variant_path(&mut self, cx: &mut Cx, path: &ast::Path) -> Res {
        let segments: Vec<Name> = path.segments.iter().map(|&s| self.name(cx.m, s)).collect();
        let texts: Vec<String> = segments
            .iter()
            .map(|s| self.text(s.symbol).to_owned())
            .collect();
        let found = match segments.as_slice() {
            [single] => {
                let scope = &self.scopes[cx.m.index()];
                match scope.values.get(&single.symbol).map(|b| b.res) {
                    Some(Res::Def(d))
                        if matches!(self.package.defs[d].kind, DefKind::Variant { .. }) =>
                    {
                        Some(Res::Def(d))
                    }
                    Some(_) => None,
                    None => PreludeValue::from_name(&texts[0])
                        .filter(|v| v.is_variant())
                        .filter(|v| {
                            v.availability() != Availability::ReconcileArms || cx.reconcile_arms > 0
                        })
                        .map(Res::PreludeValue),
                }
            }
            [ty, variant] => {
                let scope = &self.scopes[cx.m.index()];
                match scope.types.get(&ty.symbol).map(|b| b.res) {
                    Some(Res::Def(d)) => self.variant_of(d, variant.symbol).map(Res::Def),
                    _ => prelude_variant(&texts[0], &texts[1]).map(Res::PreludeValue),
                }
            }
            _ => None,
        };
        found.unwrap_or_else(|| {
            let text = texts.join("::");
            let help = if texts.len() == 1 && texts[0] == "Timeout" {
                "`Timeout` exists only inside the arms of `defer reconcile` (`01` §6)".to_owned()
            } else {
                let mut names: Vec<String> = self.scopes[cx.m.index()]
                    .values
                    .iter()
                    .filter(|(_, b)| matches!(b.res, Res::Def(d) if matches!(self.package.defs[d].kind, DefKind::Variant { .. })))
                    .map(|(s, _)| self.text(*s).to_owned())
                    .collect();
                names.extend(
                    PreludeValue::ALL
                        .iter()
                        .filter(|v| v.is_variant())
                        .map(|v| v.as_str().to_owned()),
                );
                match suggest::closest(&text, names.iter().map(String::as_str)) {
                    Some(s) => format!("did you mean `{s}`?"),
                    None => "a capitalised name in a pattern must be a variant (ADR-0015); \
                             write a lowercase name to bind a value"
                        .to_owned(),
                }
            };
            self.error(
                codes::N0001,
                format!("unknown name `{text}`"),
                Label::new(path.span, "not a variant in scope"),
                help,
            );
            Res::Err
        })
    }
}

/// `Outcome::Committed`, `Result::Ok`, `Option::None`, …
fn prelude_variant(ty: &str, variant: &str) -> Option<PreludeValue> {
    use PreludeValue::*;
    let v = PreludeValue::from_name(variant)?;
    let ok = match ty {
        "Outcome" => matches!(v, Committed | Aborted | Unknown),
        "Result" => matches!(v, Ok | Err),
        "Option" => matches!(v, Some | None),
        _ => false,
    };
    ok.then_some(v)
}

fn module_path(r: &Resolver<'_>, module: ModRef) -> String {
    match module {
        ModRef::Package(m) => r.package.module(m).path.clone(),
        ModRef::Builtin(p) => p.to_owned(),
    }
}
