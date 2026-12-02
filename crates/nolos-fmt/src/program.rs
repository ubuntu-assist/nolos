//! The program formatter: the syntax tree printed back, its comments put back (crate docs).

use nolos_currency::CurrencyTable;
use nolos_span::SourceMap;
use nolos_syntax::ast::BinOp;
use nolos_syntax::ast::{
    AnnoArg, Annotation, Arg, Block, BlockId, Callable, ExprId, ExprKind, Item, ItemKind, Lit,
    Module, Name, PatId, Path, PatternKind, RailVal, StmtId, StmtKind, StrPart, TariffVal, TypeArg,
    TypeBody, TypeExprKind, TypeId, UnOp,
};
use nolos_syntax::{Keywords, Kw, Lang, Symbol};

use crate::comments::{in_gap, Comment};
use crate::FormatError;

/// The widest a record type is kept on one line.
const RECORD_WIDTH: usize = 100;

/// Formats program `text`, in a package with English keywords. It must lex and parse with no
/// error.
pub fn format_program(text: &str) -> Result<String, FormatError> {
    format_program_with(text, Keywords::English)
}

/// Formats program `text` of a package whose `nolos.toml` allows `keywords`. The module keeps
/// its language: a French module is printed with French keywords (ADR-0056).
pub fn format_program_with(text: &str, keywords: Keywords) -> Result<String, FormatError> {
    let currencies = CurrencyTable::iso();
    let mut sources = SourceMap::new();
    let file = sources
        .add("input.nolos", text.to_owned())
        .map_err(|e| FormatError {
            messages: vec![e.to_string()],
        })?;
    let lexed = nolos_lexer::lex_with(file, text, &currencies, keywords);
    let parsed = nolos_parser::parse(file, text, &lexed.tokens);
    let errors: Vec<String> = lexed
        .diagnostics
        .iter()
        .chain(&parsed.diagnostics)
        .filter(|d| d.is_error())
        .map(|d| match d.render(&sources) {
            Ok(r) => r,
            Err(_) => format!("{}: {}", d.code, d.message),
        })
        .collect();
    if !errors.is_empty() {
        return Err(FormatError { messages: errors });
    }
    let mut comments = Vec::new();
    let mut prev = 0u32;
    for (i, t) in lexed.tokens.iter().enumerate() {
        let gap = text
            .get(prev as usize..t.span.start as usize)
            .unwrap_or_default();
        in_gap(gap, prev, i > 0, &mut comments);
        prev = t.span.end;
    }
    // A doc comment attached to no item (at the end of a file) is kept as a comment.
    let m = &parsed.module;
    let docs: Vec<nolos_span::Span> = m.items.iter().filter_map(|&i| m[i].doc).collect();
    for t in &lexed.tokens {
        let attached = docs
            .iter()
            .any(|d| t.span.start >= d.start && t.span.end <= d.end);
        if t.kind == nolos_syntax::TokenKind::DocComment && !attached {
            comments.push(Comment {
                start: t.span.start,
                end: t.span.end,
                text: text
                    .get(t.span.start as usize..t.span.end as usize)
                    .unwrap_or_default()
                    .trim_end()
                    .to_owned(),
                trailing: false,
            });
        }
    }
    comments.sort_by_key(|c| c.start);
    let mut p = Printer {
        lang: lexed.language.unwrap_or(Lang::En),
        src: text,
        m: &parsed.module,
        out: String::new(),
        indent: 0,
        comments,
        next: 0,
        last: 0,
    };
    p.module();
    Ok(p.out)
}

struct Printer<'a> {
    /// The module's keyword language.
    lang: Lang,
    src: &'a str,
    m: &'a Module,
    out: String,
    indent: usize,
    comments: Vec<Comment>,
    /// The first comment not printed yet.
    next: usize,
    /// The end of the last source text printed, for blank lines.
    last: u32,
}

/// How tightly an expression binds: an operand that binds less tightly than its place needs
/// gets parentheses.
fn prec(kind: &ExprKind) -> u8 {
    match kind {
        ExprKind::Lambda { .. } => 0,
        ExprKind::Binary { op, .. } => match op {
            BinOp::Or => 1,
            BinOp::And => 2,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge => 3,
            BinOp::Add | BinOp::Sub => 4,
            BinOp::Mul | BinOp::Div => 5,
        },
        ExprKind::Unary { .. } => 6,
        ExprKind::Call { .. }
        | ExprKind::Method { .. }
        | ExprKind::Field { .. }
        | ExprKind::Try(_) => 7,
        _ => 8,
    }
}

impl Printer<'_> {
    fn text(&self, s: Symbol) -> &str {
        self.m.text(s)
    }

    fn slice(&self, a: u32, b: u32) -> &str {
        self.src.get(a as usize..b as usize).unwrap_or_default()
    }

    fn put(&mut self, s: &str) {
        if self.out.is_empty() || self.out.ends_with('\n') {
            for _ in 0..self.indent {
                self.out.push_str("  ");
            }
        }
        self.out.push_str(s);
    }

    /// Whether the source between `a` and `b` has a blank line.
    fn blank(&self, a: u32, b: u32) -> bool {
        let gap = self.slice(a.min(b), b);
        let mut newlines = 0;
        for c in gap.chars() {
            match c {
                '\n' => {
                    newlines += 1;
                    if newlines >= 2 {
                        return true;
                    }
                }
                ' ' | '\t' | '\r' => {}
                _ => newlines = 0,
            }
        }
        false
    }

    /// Ends the current line, whose source ends at `anchor`: comments that follow on that source
    /// line go at its end (a block comment may be followed by more), then the line break.
    fn end_line(&mut self, anchor: u32) {
        let line_end = self
            .src
            .get(anchor as usize..)
            .and_then(|r| r.find('\n'))
            .map_or(self.src.len(), |n| anchor as usize + n);
        let line_end = u32::try_from(line_end).unwrap_or(u32::MAX);
        while let Some(c) = self.comments.get(self.next) {
            if c.start >= line_end || !c.trailing {
                break;
            }
            let text = c.text.clone();
            let line_comment = text.starts_with("//");
            self.out.push(' ');
            self.out.push_str(&text);
            self.last = self.last.max(c.end);
            self.next += 1;
            if line_comment {
                break;
            }
        }
        self.last = self.last.max(anchor);
        self.out.push('\n');
    }

    /// Before a construct that starts at `pos`: the comments before it, each on its own line, and
    /// the blank lines the source had (none at the start of a block, or before its `}`).
    fn before(&mut self, pos: u32, first: bool, closing: bool) {
        let mut first = first;
        while let Some(c) = self.comments.get(self.next) {
            if c.start >= pos {
                break;
            }
            let c = c.clone();
            if !first && self.blank(self.last, c.start) {
                self.out.push('\n');
            }
            self.put(&c.text);
            self.out.push('\n');
            self.last = c.end;
            self.next += 1;
            first = false;
        }
        if !first && !closing && self.blank(self.last, pos) {
            self.out.push('\n');
        }
    }

    // --- items ---------------------------------------------------------------------------

    fn module(&mut self) {
        let items = self.m.items.clone();
        for (i, &id) in items.iter().enumerate() {
            let item = self.m[id].clone();
            self.before(item.span.start, i == 0, false);
            self.item(&item);
        }
        let end = u32::try_from(self.src.len()).unwrap_or(u32::MAX);
        self.before(end, self.out.is_empty(), true);
    }

    fn item(&mut self, item: &Item) {
        // Doc lines and annotations, in source order: they may interleave.
        let mut heads: Vec<(u32, u32, Option<&Annotation>)> = item
            .annotations
            .iter()
            .map(|a| (a.span.start, a.span.end, Some(a)))
            .collect();
        if let Some(d) = item.doc {
            let mut at = d.start;
            for line in self.slice(d.start, d.end).split_inclusive('\n') {
                let trimmed = line.trim_start();
                let start = at + u32::try_from(line.len() - trimmed.len()).unwrap_or(0);
                if trimmed.starts_with("///") {
                    let end = start + u32::try_from(trimmed.trim_end().len()).unwrap_or(0);
                    heads.push((start, end, None));
                }
                at += u32::try_from(line.len()).unwrap_or(0);
            }
        }
        heads.sort_by_key(|h| h.0);
        for (start, end, head) in heads {
            self.before(start, true, false);
            match head {
                Some(a) => self.annotation(a),
                None => {
                    let line = self.slice(start, end).to_owned();
                    self.put(&line);
                }
            }
            self.end_line(end);
        }
        match &item.kind {
            ItemKind::Import { path, alias } => {
                self.kw_space(Kw::Import);
                self.path(path);
                if let Some(a) = alias {
                    self.put(" as ");
                    self.name(*a);
                }
                self.end_line(item.span.end);
            }
            ItemKind::Type {
                name,
                generics,
                body,
            } => {
                self.kw_space(Kw::Type);
                self.name(*name);
                if !generics.is_empty() {
                    self.put("<");
                    for (i, g) in generics.iter().enumerate() {
                        if i > 0 {
                            self.put(", ");
                        }
                        self.name(*g);
                    }
                    self.put(">");
                }
                self.put(" = ");
                match body {
                    TypeBody::Record(fields) => {
                        let one: Vec<String> = fields
                            .iter()
                            .map(|f| {
                                let mut s = String::new();
                                for a in &f.annotations {
                                    s.push_str(&self.annotation_text(a));
                                    s.push(' ');
                                }
                                s.push_str(self.text(f.name.symbol));
                                s.push_str(": ");
                                s.push_str(&self.type_text(f.ty));
                                s
                            })
                            .collect();
                        let line = if one.is_empty() {
                            "{}".to_owned()
                        } else {
                            format!("{{ {} }}", one.join(", "))
                        };
                        let inner_comments = self.comments_within(item.span.start, item.span.end);
                        if line.len() + self.out.len() - self.line_start() <= RECORD_WIDTH
                            && !inner_comments
                        {
                            self.put(&line);
                            self.end_line(item.span.end);
                        } else {
                            self.put("{");
                            self.end_line(item.span.start);
                            self.indent += 1;
                            for (i, (f, text)) in fields.iter().zip(one).enumerate() {
                                self.before(f.span.start, i == 0, false);
                                self.put(&text);
                                self.put(",");
                                self.end_line(f.span.end);
                            }
                            self.before(item.span.end.saturating_sub(1), false, true);
                            self.indent -= 1;
                            self.put("}");
                            self.end_line(item.span.end);
                        }
                    }
                    TypeBody::Enum(variants) => {
                        for (i, v) in variants.iter().enumerate() {
                            if i > 0 {
                                self.put(" | ");
                            }
                            self.name(v.name);
                            if !v.fields.is_empty() {
                                self.put("(");
                                self.types(&v.fields);
                                self.put(")");
                            }
                        }
                        self.end_line(item.span.end);
                    }
                }
            }
            ItemKind::Rail {
                name,
                adapter,
                options,
            } => {
                self.kw_space(Kw::Rail);
                self.name(*name);
                self.put(" : ");
                self.path(adapter);
                if options.is_empty() {
                    self.put(" {}");
                } else {
                    self.put(" { ");
                    for (i, o) in options.iter().enumerate() {
                        if i > 0 {
                            self.put(", ");
                        }
                        self.name(o.name);
                        self.put(" = ");
                        match &o.value {
                            RailVal::Idents(ns) => {
                                for (j, n) in ns.iter().enumerate() {
                                    if j > 0 {
                                        self.put(" | ");
                                    }
                                    self.name(*n);
                                }
                            }
                            RailVal::Lit(l) => {
                                let t = self.scalar(l);
                                self.put(&t);
                            }
                        }
                    }
                    self.put(" }");
                }
                self.end_line(item.span.end);
            }
            ItemKind::Session {
                channel,
                name,
                budget,
                screen,
                steps,
            } => {
                self.kw_space(Kw::Session);
                self.name(*channel);
                self.put(" ");
                self.name(*name);
                let head = format!(
                    "({}, {}) {{",
                    self.text(budget.text),
                    self.text(screen.text)
                );
                self.put(&head);
                self.end_line(screen.span.end);
                self.indent += 1;
                for (i, s) in steps.iter().enumerate() {
                    self.before(s.span.start, i == 0, false);
                    self.kw_space(Kw::Step);
                    self.name(s.name);
                    let within = format!(
                        " {} {}",
                        Kw::Within.spelled(self.lang),
                        self.text(s.within.text)
                    );
                    self.put(&within);
                    let mut anchor = s.within.span.end;
                    if let Some(e) = s.screen {
                        self.put(&format!(" {} ", Kw::Screen.spelled(self.lang)));
                        self.expr(e);
                        anchor = self.m[e].span.end;
                    }
                    if let Some(t) = s.ret {
                        self.put(" -> ");
                        self.ty(t);
                        anchor = self.m[t].span.end;
                    }
                    match s.body {
                        Some(b) => {
                            self.put(" ");
                            self.block(b);
                            self.end_line(s.span.end);
                        }
                        None => self.end_line(anchor),
                    }
                }
                self.before(item.span.end.saturating_sub(1), steps.is_empty(), true);
                self.indent -= 1;
                self.put("}");
                self.end_line(item.span.end);
            }
            ItemKind::Flow(c) => self.callable(Kw::Flow, c, item),
            ItemKind::Fn(c) => self.callable(Kw::Fn, c, item),
            ItemKind::Tariff {
                name,
                input,
                output,
                rows,
            } => {
                self.kw_space(Kw::Tariff);
                self.name(*name);
                self.put(": ");
                self.ty(*input);
                self.put(" -> ");
                self.ty(*output);
                self.put(" {");
                self.end_line(self.m[*output].span.end);
                self.indent += 1;
                for (i, r) in rows.iter().enumerate() {
                    self.before(r.span.start, i == 0, false);
                    let lo = self.text(r.lo.text).to_owned();
                    self.put(&lo);
                    match (&r.hi, r.inclusive) {
                        (Some(h), true) => {
                            let h = format!(" ..= {}", self.text(h.text));
                            self.put(&h);
                        }
                        (Some(h), false) => {
                            let h = format!(" .. {}", self.text(h.text));
                            self.put(&h);
                        }
                        (None, _) => self.put(" .."),
                    }
                    self.put(" => ");
                    match &r.value {
                        TariffVal::Money(l) => {
                            let t = self.text(l.text).to_owned();
                            self.put(&t);
                        }
                        TariffVal::Percent { pct, round } => {
                            let t = format!(
                                "{} round {}",
                                self.text(pct.text),
                                self.text(round.symbol)
                            );
                            self.put(&t);
                        }
                    }
                    self.end_line(r.span.end);
                }
                self.before(item.span.end.saturating_sub(1), rows.is_empty(), true);
                self.indent -= 1;
                self.put("}");
                self.end_line(item.span.end);
            }
            ItemKind::Account { name, ty } => {
                self.kw_space(Kw::Account);
                self.name(*name);
                self.put(": ");
                self.ty(*ty);
                self.end_line(item.span.end);
            }
            ItemKind::Error => {}
        }
    }

    /// Where the current output line starts.
    fn line_start(&self) -> usize {
        self.out.rfind('\n').map_or(0, |n| n + 1)
    }

    /// Whether a comment not printed yet lies inside `a..b`.
    fn comments_within(&self, a: u32, b: u32) -> bool {
        self.comments[self.next..]
            .iter()
            .any(|c| c.start > a && c.start < b)
    }

    /// A literal's source text; `true` and `false`, which the tree keeps in English, in the
    /// module's language (ADR-0056).
    fn scalar(&self, l: &nolos_syntax::ast::ScalarLit) -> String {
        let text = self.text(l.text);
        match (l.kind, text) {
            (nolos_syntax::ast::LitKind::Bool, "true") => Kw::True.spelled(self.lang).to_owned(),
            (nolos_syntax::ast::LitKind::Bool, "false") => Kw::False.spelled(self.lang).to_owned(),
            _ => text.to_owned(),
        }
    }

    /// Keyword `kw` in the module's language, then a space.
    fn kw_space(&mut self, kw: Kw) {
        self.put(kw.spelled(self.lang));
        self.put(" ");
    }

    fn callable(&mut self, kw: Kw, c: &Callable, item: &Item) {
        self.kw_space(kw);
        self.name(c.name);
        self.put("(");
        for (i, p) in c.params.iter().enumerate() {
            if i > 0 {
                self.put(", ");
            }
            self.name(p.name);
            self.put(": ");
            self.ty(p.ty);
        }
        self.put(")");
        if let Some(r) = c.ret {
            self.put(" -> ");
            self.ty(r);
        }
        if let Some(w) = c.within {
            let w = format!(" {} {}", Kw::Within.spelled(self.lang), self.text(w.text));
            self.put(&w);
        }
        self.put(" ");
        self.block(c.body);
        self.end_line(item.span.end);
    }

    fn annotation(&mut self, a: &Annotation) {
        let t = self.annotation_text(a);
        self.put(&t);
    }

    fn annotation_text(&self, a: &Annotation) -> String {
        let mut s = format!("@{}", self.text(a.name.symbol));
        if !a.args.is_empty() {
            let args: Vec<String> = a
                .args
                .iter()
                .map(|x| match x {
                    AnnoArg::Ident(n) => self.text(n.symbol).to_owned(),
                    AnnoArg::Lit(Lit::Scalar(l)) => self.scalar(l),
                    AnnoArg::Lit(Lit::Str(parts)) => self.str_text(parts),
                })
                .collect();
            s.push('(');
            s.push_str(&args.join(", "));
            s.push(')');
        }
        s
    }

    /// A string literal of an annotation argument, as written.
    fn str_text(&self, parts: &[StrPart]) -> String {
        let mut s = String::from('"');
        for p in parts {
            match p {
                StrPart::Text { span, .. } => s.push_str(self.slice(span.start, span.end)),
                // An interpolation in an annotation argument, as written.
                StrPart::Interp(e) => {
                    let span = self.m[*e].span;
                    s.push('{');
                    s.push_str(self.slice(span.start, span.end).trim());
                    s.push('}');
                }
            }
        }
        s.push('"');
        s
    }

    // --- blocks and statements -----------------------------------------------------------

    /// `{ … }`, its statements one per line; the caller ends the line after `}`.
    fn block(&mut self, b: BlockId) {
        let block: Block = self.m[b].clone();
        let close = block.span.end.saturating_sub(1);
        if block.stmts.is_empty()
            && block.tail.is_none()
            && !self.comments_within(block.span.start, close)
        {
            self.put("{}");
            return;
        }
        self.put("{");
        self.end_line(block.span.start);
        self.indent += 1;
        let mut first = true;
        for (i, &s) in block.stmts.iter().enumerate() {
            self.before(self.m[s].span.start, first, false);
            // The last expression statement before `}` would be the block's value without its
            // `;` (`02` §3.2): it keeps it.
            let semi = i + 1 == block.stmts.len() && block.tail.is_none();
            self.stmt(s, semi);
            first = false;
        }
        if let Some(t) = block.tail {
            self.before(self.m[t].span.start, first, false);
            self.expr(t);
            self.end_line(self.m[t].span.end);
            first = false;
        }
        self.before(close, first, true);
        self.indent -= 1;
        self.put("}");
    }

    fn stmt(&mut self, s: StmtId, semi: bool) {
        let stmt = self.m[s].clone();
        match &stmt.kind {
            StmtKind::Let { pat, ty, init } => {
                self.kw_space(Kw::Let);
                self.pat(*pat);
                if let Some(t) = ty {
                    self.put(": ");
                    self.ty(*t);
                }
                self.put(" = ");
                self.expr(*init);
            }
            StmtKind::For { pat, iter, body } => {
                self.kw_space(Kw::For);
                self.pat(*pat);
                self.put(&format!(" {} ", Kw::In.spelled(self.lang)));
                self.expr(*iter);
                self.put(" ");
                self.block(*body);
            }
            StmtKind::Return(e) => {
                self.put(Kw::Return.spelled(self.lang));
                if let Some(e) = e {
                    self.put(" ");
                    self.expr(*e);
                }
            }
            StmtKind::Expr(e) => {
                self.expr(*e);
                if semi {
                    self.put(";");
                }
            }
            StmtKind::Error => {}
        }
        self.end_line(stmt.span.end);
    }

    // --- expressions ---------------------------------------------------------------------

    fn expr(&mut self, e: ExprId) {
        self.expr_in(e, 0);
    }

    /// `e`, in parentheses if it binds less tightly than `min`.
    fn expr_in(&mut self, e: ExprId, min: u8) {
        let paren = prec(&self.m[e].kind) < min;
        if paren {
            self.put("(");
        }
        self.expr_bare(e);
        if paren {
            self.put(")");
        }
    }

    fn args(&mut self, args: &[Arg]) {
        for (i, a) in args.iter().enumerate() {
            if i > 0 {
                self.put(", ");
            }
            if let Some(n) = a.name {
                self.name(n);
                self.put(" = ");
            }
            self.expr(a.value);
        }
    }

    fn exprs(&mut self, es: &[ExprId]) {
        for (i, &e) in es.iter().enumerate() {
            if i > 0 {
                self.put(", ");
            }
            self.expr(e);
        }
    }

    fn expr_bare(&mut self, e: ExprId) {
        let expr = self.m[e].clone();
        match &expr.kind {
            ExprKind::Lit(Lit::Scalar(l)) => {
                let t = self.scalar(l);
                self.put(&t);
            }
            ExprKind::Lit(Lit::Str(parts)) => {
                self.put("\"");
                for p in parts {
                    match p {
                        StrPart::Text { span, .. } => {
                            let t = self.slice(span.start, span.end).to_owned();
                            self.put(&t);
                        }
                        StrPart::Interp(x) => {
                            self.put("{");
                            self.expr(*x);
                            self.put("}");
                        }
                    }
                }
                self.put("\"");
            }
            ExprKind::Path(p) => self.path(p),
            ExprKind::Call { callee, args } => {
                self.expr_in(*callee, 7);
                self.put("(");
                self.args(args);
                self.put(")");
            }
            ExprKind::Method {
                receiver,
                method,
                args,
            } => {
                self.expr_in(*receiver, 7);
                self.put(".");
                self.name(*method);
                self.put("(");
                self.args(args);
                self.put(")");
            }
            ExprKind::Field { base, field } => {
                self.expr_in(*base, 7);
                self.put(".");
                self.name(*field);
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let p = prec(&expr.kind);
                // Comparisons do not chain, so a comparison operand is always grouped.
                let left = if p == 3 { p + 1 } else { p };
                self.expr_in(*lhs, left);
                self.put(" ");
                self.put(op.as_str());
                self.put(" ");
                self.expr_in(*rhs, p + 1);
            }
            ExprKind::Unary { op, operand } => {
                self.put(match op {
                    UnOp::Not => "!",
                    UnOp::Neg => "-",
                });
                self.expr_in(*operand, 6);
            }
            ExprKind::Try(x) => {
                self.expr_in(*x, 7);
                self.put("?");
            }
            ExprKind::Tuple(es) => {
                self.put("(");
                self.exprs(es);
                self.put(")");
            }
            ExprKind::List(es) => {
                self.put("[");
                self.exprs(es);
                self.put("]");
            }
            ExprKind::Block(b) => self.block(*b),
            ExprKind::If {
                cond,
                then,
                otherwise,
            } => {
                self.kw_space(Kw::If);
                self.expr(*cond);
                self.put(" ");
                self.block(*then);
                if let Some(o) = otherwise {
                    self.put(&format!(" {} ", Kw::Else.spelled(self.lang)));
                    self.expr_bare(*o);
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                self.kw_space(Kw::Match);
                self.expr(*scrutinee);
                self.put(" {");
                let anchor = self.m[*scrutinee].span.end;
                self.arms(anchor, arms, expr.span.end);
            }
            ExprKind::Lambda { param, body } => {
                self.name(*param);
                self.put(" -> ");
                self.expr(*body);
            }
            ExprKind::Escalate { value, evidence } => {
                self.put(Kw::Escalate.spelled(self.lang));
                self.put("(");
                self.expr(*value);
                if let Some(ev) = evidence {
                    self.put(", ");
                    self.expr(*ev);
                }
                self.put(")");
            }
            ExprKind::Defer { probe, args, arms } => {
                self.kw_space(Kw::Defer);
                self.put(Kw::Reconcile.spelled(self.lang));
                self.put("(");
                self.expr(*probe);
                if !args.is_empty() {
                    self.put(", ");
                    self.args(args);
                }
                self.put(") {");
                let anchor = args.last().map_or(self.m[*probe].span.end, |a| a.span.end);
                self.arms(anchor, arms, expr.span.end);
            }
            ExprKind::Error => {}
        }
    }

    /// The arms of a `match` or `defer`, after its `{`, and its `}`.
    fn arms(&mut self, anchor: u32, arms: &[nolos_syntax::ast::Arm], end: u32) {
        self.end_line(anchor);
        self.indent += 1;
        for (i, a) in arms.iter().enumerate() {
            self.before(a.span.start, i == 0, false);
            self.pat(a.pat);
            self.put(" => ");
            self.expr(a.body);
            self.end_line(a.span.end);
        }
        self.before(end.saturating_sub(1), arms.is_empty(), true);
        self.indent -= 1;
        self.put("}");
    }

    // --- names, paths, patterns, types ---------------------------------------------------

    fn name(&mut self, n: Name) {
        let t = self.text(n.symbol).to_owned();
        self.put(&t);
    }

    fn path(&mut self, p: &Path) {
        let t: Vec<&str> = p.segments.iter().map(|s| self.text(s.symbol)).collect();
        let t = t.join("::");
        self.put(&t);
    }

    fn pat(&mut self, id: PatId) {
        let p = self.m[id].clone();
        match &p.kind {
            PatternKind::Bind(n) => self.name(*n),
            PatternKind::Wild => self.put("_"),
            PatternKind::Tuple(ps) => {
                self.put("(");
                for (i, &q) in ps.iter().enumerate() {
                    if i > 0 {
                        self.put(", ");
                    }
                    self.pat(q);
                }
                self.put(")");
            }
            PatternKind::Variant { path, fields } => {
                self.path(path);
                if let Some(fs) = fields {
                    self.put("(");
                    for (i, &q) in fs.iter().enumerate() {
                        if i > 0 {
                            self.put(", ");
                        }
                        self.pat(q);
                    }
                    self.put(")");
                }
            }
            PatternKind::Error => {}
        }
    }

    fn ty(&mut self, t: TypeId) {
        let s = self.type_text(t);
        self.put(&s);
    }

    fn types(&mut self, ts: &[TypeId]) {
        let s: Vec<String> = ts.iter().map(|&t| self.type_text(t)).collect();
        self.put(&s.join(", "));
    }

    fn type_text(&self, t: TypeId) -> String {
        match &self.m[t].kind {
            TypeExprKind::Path { path, args } => {
                let mut s: String = path
                    .segments
                    .iter()
                    .map(|n| self.text(n.symbol))
                    .collect::<Vec<_>>()
                    .join("::");
                if !args.is_empty() {
                    let a: Vec<String> = args
                        .iter()
                        .map(|a| match a {
                            TypeArg::Type(t) => self.type_text(*t),
                            TypeArg::Lit(l) => self.text(l.text).to_owned(),
                        })
                        .collect();
                    s.push('<');
                    s.push_str(&a.join(", "));
                    s.push('>');
                }
                s
            }
            TypeExprKind::List(t) => format!("[{}]", self.type_text(*t)),
            TypeExprKind::Tuple(ts) => {
                let a: Vec<String> = ts.iter().map(|&t| self.type_text(t)).collect();
                format!("({})", a.join(", "))
            }
            TypeExprKind::Error => String::new(),
        }
    }
}
