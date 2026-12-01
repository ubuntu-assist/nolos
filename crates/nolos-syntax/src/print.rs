//! S-expression pretty-printer for the AST, used by parser snapshot tests
//! (`docs/02-grammar.md` §6).
//!
//! ```text
//! (flow p2p
//!   (params (param from Wallet) (param amt (Amount XAF int:0)))
//!   (block
//!     (let hold (method from reserve amt (= expires duration:120s)))
//!     (tail (match (call Switch::transfer hold to key) …))))
//! ```
//!
//! Literals print as `kind:text` (`money:"5000 XAF"`, `duration:30s`); string text and
//! anything containing spaces is quoted. A node that fits in 100 columns prints on one line;
//! otherwise its children go on indented lines. [`print_with_spans`] appends `@start..end` to
//! every node.

use nolos_span::Span;

use crate::ast::*;

const WIDTH: usize = 100;

/// Prints `module` as an indented S-expression.
pub fn print(module: &Module) -> String {
    Printer {
        m: module,
        spans: false,
    }
    .module()
}

/// Like [`print`], with the span of every node as `@start..end`.
pub fn print_with_spans(module: &Module) -> String {
    Printer {
        m: module,
        spans: true,
    }
    .module()
}

/// An S-expression: an atom or a parenthesised list. Shared with the HIR printer.
pub enum Sexp {
    /// A token, printed as is.
    Atom(String),
    /// `(a b c)`.
    List(Vec<Sexp>),
}

/// Lays `sexp` out as [`print`] does: one line if it fits in 100 columns, else indented, with a
/// final newline.
pub fn render_sexp(sexp: &Sexp) -> String {
    let mut out = String::new();
    layout(sexp, 0, &mut out);
    out.push('\n');
    out
}

struct Printer<'m> {
    m: &'m Module,
    spans: bool,
}

impl Printer<'_> {
    fn module(&self) -> String {
        let items = self.m.items.iter().map(|&id| self.item(id)).collect();
        render_sexp(&self.node("module", self.m.span, items))
    }

    // --- building blocks -------------------------------------------------------------------

    /// A list whose head is `head`, with the span after it when spans are on.
    fn node(&self, head: &str, span: Span, children: Vec<Sexp>) -> Sexp {
        let mut items = vec![Sexp::Atom(head.to_owned())];
        if self.spans {
            items.push(Sexp::Atom(span_text(span)));
        }
        items.extend(children);
        Sexp::List(items)
    }

    /// An atom, with `@start..end` appended when spans are on.
    fn atom(&self, text: &str, span: Span) -> Sexp {
        if self.spans {
            Sexp::Atom(format!("{text}{}", span_text(span)))
        } else {
            Sexp::Atom(text.to_owned())
        }
    }

    fn name(&self, name: Name) -> Sexp {
        self.atom(self.m.text(name.symbol), name.span)
    }

    fn path(&self, path: &Path) -> Sexp {
        let text: Vec<&str> = path
            .segments
            .iter()
            .map(|n| self.m.text(n.symbol))
            .collect();
        self.atom(&text.join("::"), path.span)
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
        let text = self.m.text(lit.text);
        self.atom(&format!("{kind}:{}", quote_if_needed(text)), lit.span)
    }

    fn lit(&self, lit: &Lit, span: Span) -> Sexp {
        match lit {
            Lit::Scalar(scalar) => self.scalar(scalar),
            Lit::Str(parts) => {
                let parts = parts
                    .iter()
                    .map(|part| match part {
                        StrPart::Text { text, span } => {
                            self.atom(&format!("{:?}", self.m.text(*text)), *span)
                        }
                        StrPart::Interp(expr) => {
                            self.node("interp", self.m[*expr].span, vec![self.expr(*expr)])
                        }
                    })
                    .collect();
                self.node("str", span, parts)
            }
        }
    }

    fn annotation(&self, a: &Annotation) -> Sexp {
        let args = a
            .args
            .iter()
            .map(|arg| match arg {
                AnnoArg::Ident(name) => self.name(*name),
                AnnoArg::Lit(lit) => self.lit(lit, a.span),
            })
            .collect();
        let head = format!("@{}", self.m.text(a.name.symbol));
        self.node(&head, a.span, args)
    }

    fn error(&self, span: Span) -> Sexp {
        self.node("error", span, Vec::new())
    }

    // --- items -----------------------------------------------------------------------------

    fn item(&self, id: ItemId) -> Sexp {
        let item = &self.m[id];
        let mut prefix: Vec<Sexp> = item
            .annotations
            .iter()
            .map(|a| self.annotation(a))
            .collect();
        if let Some(doc) = item.doc {
            prefix.push(self.node("doc", doc, Vec::new()));
        }
        let (head, mut children) = match &item.kind {
            ItemKind::Import { path, alias } => {
                let mut c = vec![self.path(path)];
                if let Some(alias) = alias {
                    c.push(self.node("as", alias.span, vec![self.name(*alias)]));
                }
                ("import", c)
            }
            ItemKind::Type {
                name,
                generics,
                body,
            } => {
                let mut c = vec![self.name(*name)];
                if !generics.is_empty() {
                    let g = generics.iter().map(|g| self.name(*g)).collect();
                    c.push(self.node("generics", item.span, g));
                }
                c.push(self.type_body(body, item.span));
                ("type", c)
            }
            ItemKind::Rail {
                name,
                adapter,
                options,
            } => {
                let mut c = vec![self.name(*name), self.path(adapter)];
                c.extend(options.iter().map(|o| {
                    let value = match &o.value {
                        RailVal::Idents(names) => names.iter().map(|n| self.name(*n)).collect(),
                        RailVal::Lit(lit) => vec![self.scalar(lit)],
                    };
                    let mut opt = vec![self.name(o.name)];
                    opt.extend(value);
                    self.node("opt", o.span, opt)
                }));
                ("rail", c)
            }
            ItemKind::Session {
                channel,
                name,
                budget,
                screen,
                steps,
            } => {
                let mut c = vec![
                    self.name(*channel),
                    self.name(*name),
                    self.scalar(budget),
                    self.scalar(screen),
                ];
                c.extend(steps.iter().map(|s| self.step(s)));
                ("session", c)
            }
            ItemKind::Flow(callable) => ("flow", self.callable(callable)),
            ItemKind::Fn(callable) => ("fn", self.callable(callable)),
            ItemKind::Tariff {
                name,
                input,
                output,
                rows,
            } => {
                let mut c = vec![self.name(*name), self.ty(*input), self.ty(*output)];
                c.extend(rows.iter().map(|r| self.tariff_row(r)));
                ("tariff", c)
            }
            ItemKind::Account { name, ty } => ("account", vec![self.name(*name), self.ty(*ty)]),
            ItemKind::Error => return self.error(item.span),
        };
        // Name (or import path) first, then annotations and doc, then the rest.
        let rest = children.split_off(children.len().min(1));
        children.extend(prefix);
        children.extend(rest);
        self.node(head, item.span, children)
    }

    fn callable(&self, c: &Callable) -> Vec<Sexp> {
        let mut out = vec![self.name(c.name)];
        let params = c
            .params
            .iter()
            .map(|p| self.node("param", p.span, vec![self.name(p.name), self.ty(p.ty)]))
            .collect();
        out.push(Sexp::List(prepend("params", params)));
        if let Some(ret) = c.ret {
            out.push(Sexp::List(vec![Sexp::Atom("->".into()), self.ty(ret)]));
        }
        if let Some(within) = &c.within {
            out.push(Sexp::List(vec![
                Sexp::Atom("within".into()),
                self.scalar(within),
            ]));
        }
        out.push(self.block(c.body));
        out
    }

    fn type_body(&self, body: &TypeBody, span: Span) -> Sexp {
        match body {
            TypeBody::Record(fields) => {
                let fields = fields
                    .iter()
                    .map(|f| {
                        let mut c: Vec<Sexp> =
                            f.annotations.iter().map(|a| self.annotation(a)).collect();
                        c.push(self.name(f.name));
                        c.push(self.ty(f.ty));
                        self.node("field", f.span, c)
                    })
                    .collect();
                self.node("record", span, fields)
            }
            TypeBody::Enum(variants) => {
                let variants = variants
                    .iter()
                    .map(|v| {
                        let mut c = vec![self.name(v.name)];
                        c.extend(v.fields.iter().map(|&t| self.ty(t)));
                        self.node("variant", v.span, c)
                    })
                    .collect();
                self.node("enum", span, variants)
            }
        }
    }

    fn step(&self, s: &Step) -> Sexp {
        let mut c = vec![self.name(s.name), self.scalar(&s.within)];
        if let Some(screen) = s.screen {
            c.push(Sexp::List(vec![
                Sexp::Atom("screen".into()),
                self.expr(screen),
            ]));
        }
        if let Some(ret) = s.ret {
            c.push(Sexp::List(vec![Sexp::Atom("->".into()), self.ty(ret)]));
        }
        if let Some(body) = s.body {
            c.push(self.block(body));
        }
        self.node("step", s.span, c)
    }

    fn tariff_row(&self, r: &TariffRow) -> Sexp {
        let mut c = vec![
            self.scalar(&r.lo),
            Sexp::Atom(if r.inclusive { "..=" } else { ".." }.into()),
        ];
        if let Some(hi) = &r.hi {
            c.push(self.scalar(hi));
        }
        c.push(match &r.value {
            TariffVal::Money(lit) => self.scalar(lit),
            TariffVal::Percent { pct, round } => Sexp::List(vec![
                self.scalar(pct),
                Sexp::Atom("round".into()),
                self.name(*round),
            ]),
        });
        self.node("row", r.span, c)
    }

    // --- types -----------------------------------------------------------------------------

    fn ty(&self, id: TypeId) -> Sexp {
        let t = &self.m[id];
        match &t.kind {
            TypeExprKind::Path { path, args } if args.is_empty() => self.path(path),
            TypeExprKind::Path { path, args } => {
                let mut c = vec![self.path(path)];
                c.extend(args.iter().map(|a| match a {
                    TypeArg::Type(t) => self.ty(*t),
                    TypeArg::Lit(lit) => self.scalar(lit),
                }));
                if self.spans {
                    c.insert(1, Sexp::Atom(span_text(t.span)));
                }
                Sexp::List(c)
            }
            TypeExprKind::List(elem) => self.node("list", t.span, vec![self.ty(*elem)]),
            TypeExprKind::Tuple(elems) => {
                let elems = elems.iter().map(|&e| self.ty(e)).collect();
                self.node("tuple", t.span, elems)
            }
            TypeExprKind::Error => self.error(t.span),
        }
    }

    // --- statements ------------------------------------------------------------------------

    fn block(&self, id: BlockId) -> Sexp {
        let b = &self.m[id];
        let mut c: Vec<Sexp> = b.stmts.iter().map(|&s| self.stmt(s)).collect();
        if let Some(tail) = b.tail {
            c.push(Sexp::List(vec![Sexp::Atom("tail".into()), self.expr(tail)]));
        }
        self.node("block", b.span, c)
    }

    fn stmt(&self, id: StmtId) -> Sexp {
        let s = &self.m[id];
        let (head, c) = match &s.kind {
            StmtKind::Let { pat, ty, init } => {
                let mut c = vec![self.pat(*pat)];
                if let Some(ty) = ty {
                    c.push(Sexp::List(vec![Sexp::Atom(":".into()), self.ty(*ty)]));
                }
                c.push(self.expr(*init));
                ("let", c)
            }
            StmtKind::For { pat, iter, body } => (
                "for",
                vec![self.pat(*pat), self.expr(*iter), self.block(*body)],
            ),
            StmtKind::Return(value) => ("return", value.iter().map(|&e| self.expr(e)).collect()),
            StmtKind::Expr(e) => ("expr", vec![self.expr(*e)]),
            StmtKind::Error => return self.error(s.span),
        };
        self.node(head, s.span, c)
    }

    // --- expressions -----------------------------------------------------------------------

    fn expr(&self, id: ExprId) -> Sexp {
        let e = &self.m[id];
        let (head, c): (&str, Vec<Sexp>) = match &e.kind {
            ExprKind::Lit(lit) => return self.lit(lit, e.span),
            ExprKind::Path(path) => return self.path(path),
            ExprKind::Call { callee, args } => {
                let mut c = vec![self.expr(*callee)];
                c.extend(args.iter().map(|a| self.arg(a)));
                ("call", c)
            }
            ExprKind::Method {
                receiver,
                method,
                args,
            } => {
                let mut c = vec![self.expr(*receiver), self.name(*method)];
                c.extend(args.iter().map(|a| self.arg(a)));
                ("method", c)
            }
            ExprKind::Field { base, field } => ("field", vec![self.expr(*base), self.name(*field)]),
            ExprKind::Binary { op, lhs, rhs } => {
                (op.as_str(), vec![self.expr(*lhs), self.expr(*rhs)])
            }
            ExprKind::Unary { op, operand } => (op.as_str(), vec![self.expr(*operand)]),
            ExprKind::Try(inner) => ("?", vec![self.expr(*inner)]),
            ExprKind::Tuple(elems) => ("tuple", elems.iter().map(|&x| self.expr(x)).collect()),
            ExprKind::List(elems) => ("list", elems.iter().map(|&x| self.expr(x)).collect()),
            ExprKind::Block(block) => return self.block(*block),
            ExprKind::If {
                cond,
                then,
                otherwise,
            } => {
                let mut c = vec![self.expr(*cond), self.block(*then)];
                c.extend(otherwise.iter().map(|&x| self.expr(x)));
                ("if", c)
            }
            ExprKind::Match { scrutinee, arms } => {
                let mut c = vec![self.expr(*scrutinee)];
                c.extend(arms.iter().map(|a| self.arm(a)));
                ("match", c)
            }
            ExprKind::Lambda { param, body } => {
                ("lambda", vec![self.name(*param), self.expr(*body)])
            }
            ExprKind::Escalate { value, evidence } => {
                let mut c = vec![self.expr(*value)];
                c.extend(evidence.iter().map(|&e| self.expr(e)));
                ("escalate", c)
            }
            ExprKind::Defer { probe, args, arms } => {
                let mut c = vec![self.expr(*probe)];
                c.extend(args.iter().map(|a| self.arg(a)));
                c.extend(arms.iter().map(|a| self.arm(a)));
                ("defer", c)
            }
            ExprKind::Error => return self.error(e.span),
        };
        self.node(head, e.span, c)
    }

    /// Positional arguments print bare; named ones as `(= name value)`.
    fn arg(&self, a: &Arg) -> Sexp {
        match a.name {
            None => self.expr(a.value),
            Some(name) => self.node("=", a.span, vec![self.name(name), self.expr(a.value)]),
        }
    }

    fn arm(&self, a: &Arm) -> Sexp {
        self.node("arm", a.span, vec![self.pat(a.pat), self.expr(a.body)])
    }

    // --- patterns --------------------------------------------------------------------------

    fn pat(&self, id: PatId) -> Sexp {
        let p = &self.m[id];
        match &p.kind {
            PatternKind::Bind(name) => self.name(*name),
            PatternKind::Wild => self.atom("_", p.span),
            PatternKind::Tuple(elems) => {
                let elems = elems.iter().map(|&x| self.pat(x)).collect();
                self.node("tuple", p.span, elems)
            }
            PatternKind::Variant { path, fields } => {
                let mut c = vec![self.path(path)];
                c.extend(fields.iter().flatten().map(|&x| self.pat(x)));
                self.node("variant", p.span, c)
            }
            PatternKind::Error => self.error(p.span),
        }
    }
}

fn prepend(head: &str, mut rest: Vec<Sexp>) -> Vec<Sexp> {
    rest.insert(0, Sexp::Atom(head.to_owned()));
    rest
}

fn span_text(span: Span) -> String {
    format!("@{}..{}", span.start, span.end)
}

/// Quotes `text` unless it is a plain token (no whitespace, parentheses or quotes).
pub fn quote_if_needed(text: &str) -> String {
    let plain = !text.is_empty()
        && !text
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '(' | ')' | '"' | '\\'));
    if plain {
        text.to_owned()
    } else {
        format!("{text:?}")
    }
}

/// The one-line form of `sexp`.
fn flat(sexp: &Sexp, out: &mut String) {
    match sexp {
        Sexp::Atom(text) => out.push_str(text),
        Sexp::List(items) => {
            out.push('(');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                flat(item, out);
            }
            out.push(')');
        }
    }
}

/// Writes `sexp` at column `indent`: on one line if it fits in [`WIDTH`]; otherwise the leading
/// atoms stay on the first line and every other child goes on its own indented line.
fn layout(sexp: &Sexp, indent: usize, out: &mut String) {
    let mut one_line = String::new();
    flat(sexp, &mut one_line);
    let Sexp::List(items) = sexp else {
        return out.push_str(&one_line);
    };
    if indent + one_line.len() <= WIDTH {
        return out.push_str(&one_line);
    }
    out.push('(');
    let head_len = items
        .iter()
        .take_while(|item| matches!(item, Sexp::Atom(_)))
        .count()
        .max(1);
    for (i, item) in items.iter().enumerate() {
        if i < head_len {
            if i > 0 {
                out.push(' ');
            }
            layout(item, indent + 1, out);
        } else {
            out.push('\n');
            out.push_str(&" ".repeat(indent + 2));
            layout(item, indent + 2, out);
        }
    }
    out.push(')');
}
