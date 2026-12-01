//! S-expression printer for the HIR, used by `tests/check/` snapshots.
//!
//! ```text
//! (module p2p
//!   (import mojaloop mod:rails::mojaloop)
//!   (rail Switch rails::mojaloop::Mojaloop_FSPIOP_v1_1)
//!   (flow p2p (params (param from#0 prelude:Wallet) …) (ret (prelude:Result () prelude:Insufficient))
//!     (block (let hold#4 (? (method from#0 reserve amt#2 (= expires duration:120s)))) …)))
//! ```
//!
//! A resolution prints as: `x#3` for a local (its index in the body), `module::Name` for a
//! definition, `generic:T` for a generic parameter, `prelude:Name`, `cur:XAF`, `round:up`, `mod:path` for a module,
//! `package::name` for a built-in value or adapter, and `<err>` when resolution failed. A
//! binding that hides another prints as `(bind x#3 (shadows x#1))`.

use nolos_syntax::ast::LitKind;
use nolos_syntax::{quote_if_needed, render_sexp, Sexp};

use crate::*;

/// Prints every module of `package`.
pub fn print(package: &Package) -> String {
    let p = Printer { p: package };
    let modules = package
        .modules
        .iter()
        .map(|m| p.module(m))
        .collect::<Vec<_>>();
    modules.iter().map(render_sexp).collect::<Vec<_>>().join("")
}

/// `res` as snapshots print it, for a resolution outside any body.
pub fn res_text(package: &Package, res: Res) -> String {
    Printer { p: package }.res_text(res, None)
}

struct Printer<'p> {
    p: &'p Package,
}

fn atom(text: impl Into<String>) -> Sexp {
    Sexp::Atom(text.into())
}

fn list(head: &str, mut rest: Vec<Sexp>) -> Sexp {
    rest.insert(0, atom(head));
    Sexp::List(rest)
}

impl Printer<'_> {
    fn text(&self, name: Name) -> &str {
        self.p.text(name.symbol)
    }

    fn module(&self, m: &ModuleInfo) -> Sexp {
        let mut c = vec![atom(&m.path)];
        for import in &m.imports {
            c.push(list(
                "import",
                vec![atom(self.text(import.alias)), self.res(import.res, None)],
            ));
        }
        for &def in &m.items {
            if let Some(item) = self.item(def) {
                c.push(item);
            }
        }
        list("module", c)
    }

    fn item(&self, id: DefId) -> Option<Sexp> {
        let def = &self.p.defs[id];
        let name = atom(self.text(def.name));
        let annotations: Vec<Sexp> = def
            .annotations
            .iter()
            .map(|a| atom(format!("@{}", self.p.text(*a))))
            .collect();
        let (head, c) = match &def.kind {
            DefKind::Flow(sig) => ("flow", self.signature(sig)),
            DefKind::Fn(sig) => ("fn", self.signature(sig)),
            DefKind::Rail {
                adapter,
                timeout_ms,
            } => {
                let mut parts = vec![self.res(*adapter, None)];
                if let Some(t) = timeout_ms {
                    parts.push(atom(format!("timeout {t}ms")));
                }
                ("rail", parts)
            }
            DefKind::Tariff {
                input,
                output,
                rows,
                ..
            } => {
                let mut c = vec![self.ty(*input), self.ty(*output)];
                c.extend(rows.iter().map(|row| {
                    let mut rc = vec![self.scalar(&row.lo)];
                    rc.extend(row.hi.as_ref().map(|hi| self.scalar(hi)));
                    match &row.value {
                        TariffValue::Money(lit) => rc.push(self.scalar(lit)),
                        TariffValue::Percent(lit, round) => {
                            rc.push(self.scalar(lit));
                            rc.push(match round {
                                Some(r) => atom(format!("round:{}", r.as_str())),
                                None => atom("<err>"),
                            });
                        }
                    }
                    list("row", rc)
                }));
                ("tariff", c)
            }
            DefKind::Session {
                budget,
                size,
                steps,
            } => {
                let mut c = vec![atom(self.p.text(budget.text)), atom(self.p.text(size.text))];
                c.extend(steps.iter().map(|s| {
                    let mut c = vec![atom(self.text(s.name)), atom(self.p.text(s.within.text))];
                    c.extend(s.ret.map(|t| self.ty(t)));
                    if let Some(d) = s.screen {
                        c.push(atom(format!("screen:{}", self.text(self.p.defs[d].name))));
                    }
                    if let Some(d) = s.body {
                        c.push(atom(format!("body:{}", self.text(self.p.defs[d].name))));
                    }
                    list("step", c)
                }));
                ("session", c)
            }
            DefKind::Account { ty } => ("account", vec![self.ty(*ty)]),
            DefKind::Record { generics, fields } => {
                let mut c = self.generics(generics);
                c.extend(fields.iter().map(|f| {
                    let mut fc = vec![atom(self.text(f.name))];
                    fc.extend(
                        f.annotations
                            .iter()
                            .map(|a| atom(format!("@{}", self.p.text(*a)))),
                    );
                    fc.push(self.ty(f.ty));
                    list("field", fc)
                }));
                ("record", c)
            }
            DefKind::Enum { generics, variants } => {
                let mut c = self.generics(generics);
                c.extend(variants.iter().map(|&v| {
                    let vd = &self.p.defs[v];
                    let mut vc = vec![atom(self.text(vd.name))];
                    if let DefKind::Variant { fields, .. } = &vd.kind {
                        vc.extend(fields.iter().map(|&t| self.ty(t)));
                    }
                    list("variant", vc)
                }));
                ("enum", c)
            }
            DefKind::Variant { .. } | DefKind::Generic => return None,
        };
        let mut all = vec![name];
        all.extend(annotations);
        all.extend(c);
        Some(list(head, all))
    }

    fn generics(&self, generics: &[DefId]) -> Vec<Sexp> {
        if generics.is_empty() {
            return Vec::new();
        }
        let g = generics
            .iter()
            .map(|&g| atom(self.text(self.p.defs[g].name)))
            .collect();
        vec![list("generics", g)]
    }

    fn signature(&self, sig: &Signature) -> Vec<Sexp> {
        let body = &self.p.bodies[sig.body];
        let params = body
            .params
            .iter()
            .zip(&sig.params)
            .map(|(&l, &t)| list("param", vec![self.local(body, l), self.ty(t)]))
            .collect();
        let mut c = vec![list("params", params)];
        if let Some(ret) = sig.ret {
            c.push(list("ret", vec![self.ty(ret)]));
        }
        c.push(BodyPrinter { pr: self, b: body }.block(body.root));
        c
    }

    fn local(&self, body: &Body, id: LocalId) -> Sexp {
        atom(self.local_name(body, id))
    }

    fn local_name(&self, body: &Body, id: LocalId) -> String {
        let name = self.text(body.locals[id].name);
        format!("{name}#{}", id.into_raw().into_u32())
    }

    fn res(&self, res: Res, body: Option<&Body>) -> Sexp {
        atom(self.res_text(res, body))
    }

    fn res_text(&self, res: Res, body: Option<&Body>) -> String {
        match res {
            Res::Def(id) => {
                let def = &self.p.defs[id];
                let module = &self.p.module(def.module).path;
                match def.kind {
                    DefKind::Variant { parent, .. } => format!(
                        "{module}::{}::{}",
                        self.text(self.p.defs[parent].name),
                        self.text(def.name)
                    ),
                    DefKind::Generic => format!("generic:{}", self.text(def.name)),
                    _ => format!("{module}::{}", self.text(def.name)),
                }
            }
            Res::Local(id) => match body {
                Some(b) => self.local_name(b, id),
                None => "<local>".to_owned(),
            },
            Res::PreludeType(t) => format!("prelude:{}", t.as_str()),
            Res::PreludeValue(v) => format!("prelude:{}", v.as_str()),
            Res::Currency(c) => format!("cur:{}", self.p.text(c)),
            Res::Rounding(r) => format!("round:{}", r.as_str()),
            Res::Module(ModRef::Package(m)) => format!("mod:{}", self.p.module(m).path),
            Res::Module(ModRef::Builtin(path)) => format!("mod:{path}"),
            Res::BuiltinValue { package, name } | Res::Adapter { package, name } => {
                format!("{package}::{name}")
            }
            Res::Err => "<err>".to_owned(),
        }
    }

    fn ty(&self, id: TyId) -> Sexp {
        let ty = &self.p.types[id];
        match &ty.kind {
            TyKind::Path { res, args } if args.is_empty() => self.res(*res, None),
            TyKind::Path { res, args } => {
                let mut c = vec![self.res(*res, None)];
                c.extend(args.iter().map(|a| match a {
                    TyArg::Type(t) => self.ty(*t),
                    TyArg::Lit(lit) => self.scalar(lit),
                }));
                Sexp::List(c)
            }
            TyKind::List(t) => list("list", vec![self.ty(*t)]),
            TyKind::Tuple(ts) if ts.is_empty() => atom("()"),
            TyKind::Tuple(ts) => list("tuple", ts.iter().map(|&t| self.ty(t)).collect()),
            TyKind::Error => atom("(error)"),
        }
    }

    fn scalar(&self, lit: &ScalarLit) -> Sexp {
        let kind = match lit.kind {
            LitKind::Int => "int",
            LitKind::Decimal => "dec",
            LitKind::Percent => "pct",
            LitKind::Duration => "duration",
            LitKind::Size => "size",
            LitKind::Money => "money",
            LitKind::Msisdn => "msisdn",
            LitKind::Bool => "bool",
        };
        atom(format!("{kind}:{}", quote_if_needed(self.p.text(lit.text))))
    }
}

struct BodyPrinter<'a, 'p> {
    pr: &'a Printer<'p>,
    b: &'a Body,
}

impl BodyPrinter<'_, '_> {
    fn res(&self, res: Res) -> Sexp {
        self.pr.res(res, Some(self.b))
    }

    fn block(&self, id: BlockId) -> Sexp {
        let block = &self.b.blocks[id];
        let mut c: Vec<Sexp> = block.stmts.iter().map(|&s| self.stmt(s)).collect();
        if let Some(tail) = block.tail {
            c.push(list("tail", vec![self.expr(tail)]));
        }
        list("block", c)
    }

    fn stmt(&self, id: StmtId) -> Sexp {
        match &self.b.stmts[id].kind {
            StmtKind::Let { pat, ty, init } => {
                let mut c = vec![self.pat(*pat)];
                c.extend(ty.map(|t| self.pr.ty(t)));
                c.push(self.expr(*init));
                list("let", c)
            }
            StmtKind::For { pat, iter, body } => list(
                "for",
                vec![self.pat(*pat), self.expr(*iter), self.block(*body)],
            ),
            StmtKind::Return(value) => {
                list("return", value.iter().map(|&e| self.expr(e)).collect())
            }
            StmtKind::Expr(e) => self.expr(*e),
            StmtKind::Error => atom("(error)"),
        }
    }

    fn args(&self, args: &[Arg]) -> Vec<Sexp> {
        args.iter()
            .map(|a| match a.name {
                None => self.expr(a.value),
                Some(name) => list("=", vec![atom(self.pr.text(name)), self.expr(a.value)]),
            })
            .collect()
    }

    fn arms(&self, arms: &[Arm]) -> Vec<Sexp> {
        arms.iter()
            .map(|a| list("arm", vec![self.pat(a.pat), self.expr(a.body)]))
            .collect()
    }

    fn expr(&self, id: ExprId) -> Sexp {
        match &self.b.exprs[id].kind {
            ExprKind::Lit(lit) => self.pr.scalar(lit),
            ExprKind::Str(parts) => list(
                "str",
                parts
                    .iter()
                    .map(|p| match p {
                        StrPart::Text(t) => atom(format!("{:?}", self.pr.p.text(*t))),
                        StrPart::Interp(e) => list("interp", vec![self.expr(*e)]),
                    })
                    .collect(),
            ),
            ExprKind::Path { res, tail } if tail.is_empty() => self.res(*res),
            ExprKind::Path { res, tail } => {
                let mut c = vec![self.res(*res)];
                c.extend(tail.iter().map(|n| atom(self.pr.text(*n))));
                list("path", c)
            }
            ExprKind::Call { callee, args } => {
                let mut c = vec![self.expr(*callee)];
                c.extend(self.args(args));
                list("call", c)
            }
            ExprKind::Method {
                receiver,
                method,
                args,
            } => {
                let mut c = vec![self.expr(*receiver), atom(self.pr.text(*method))];
                c.extend(self.args(args));
                list("method", c)
            }
            ExprKind::Field { base, field } => {
                list("field", vec![self.expr(*base), atom(self.pr.text(*field))])
            }
            ExprKind::Binary { op, lhs, rhs } => {
                list(op.as_str(), vec![self.expr(*lhs), self.expr(*rhs)])
            }
            ExprKind::Unary { op, operand } => list(op.as_str(), vec![self.expr(*operand)]),
            ExprKind::Try(e) => list("?", vec![self.expr(*e)]),
            ExprKind::Tuple(es) if es.is_empty() => atom("()"),
            ExprKind::Tuple(es) => list("tuple", es.iter().map(|&e| self.expr(e)).collect()),
            ExprKind::List(es) => list("list", es.iter().map(|&e| self.expr(e)).collect()),
            ExprKind::Block(b) => self.block(*b),
            ExprKind::If {
                cond,
                then,
                otherwise,
            } => {
                let mut c = vec![self.expr(*cond), self.block(*then)];
                c.extend(otherwise.map(|e| self.expr(e)));
                list("if", c)
            }
            ExprKind::Match { scrutinee, arms } => {
                let mut c = vec![self.expr(*scrutinee)];
                c.extend(self.arms(arms));
                list("match", c)
            }
            ExprKind::Lambda { param, body } => {
                list("lambda", vec![self.binding(*param), self.expr(*body)])
            }
            ExprKind::Escalate { value, evidence } => {
                let mut c = vec![self.expr(*value)];
                c.extend(evidence.map(|e| self.expr(e)));
                list("escalate", c)
            }
            ExprKind::Defer { probe, args, arms } => {
                let mut c = vec![self.expr(*probe)];
                c.extend(self.args(args));
                c.extend(self.arms(arms));
                list("defer", c)
            }
            ExprKind::Error => atom("(error)"),
        }
    }

    fn binding(&self, id: LocalId) -> Sexp {
        let name = self.pr.local(self.b, id);
        match self.b.locals[id].shadows {
            None => name,
            Some(hidden) => list(
                "bind",
                vec![name, list("shadows", vec![self.pr.local(self.b, hidden)])],
            ),
        }
    }

    fn pat(&self, id: PatId) -> Sexp {
        match &self.b.pats[id].kind {
            PatKind::Bind(local) => self.binding(*local),
            PatKind::Wild => atom("_"),
            PatKind::Tuple(ps) if ps.is_empty() => atom("()"),
            PatKind::Tuple(ps) => list("tuple", ps.iter().map(|&p| self.pat(p)).collect()),
            PatKind::Variant { res, fields } => {
                let mut c = vec![self.res(*res)];
                c.extend(fields.iter().flatten().map(|&p| self.pat(p)));
                list("variant", c)
            }
            PatKind::Error => atom("(error)"),
        }
    }
}
