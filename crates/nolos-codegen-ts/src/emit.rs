//! One function: hoisted declarations, then structured code (ADR-0036 decision 4).

use std::collections::BTreeSet;
use std::fmt::Write;

use nolos_ir::{FnKind, Function, Item, Module, SwitchKind, Target, Term, Ty, ValueId};

use crate::structure::Cfg;
use crate::types::{ts, Imports};

/// Words JavaScript or TypeScript reserve, which a value name must not be.
const RESERVED: &[&str] = &[
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "new",
    "null",
    "return",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
    "let",
    "static",
    "implements",
    "interface",
    "package",
    "private",
    "protected",
    "public",
    "await",
    "async",
    "arguments",
    "eval",
    "undefined",
    "rt",
    "NaN",
    "Infinity",
    "of",
    "as",
    "any",
    "type",
];

/// A TypeScript identifier for an IR name.
pub(crate) fn ident(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '$' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() || out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, 'v');
    }
    if RESERVED.contains(&out.as_str()) {
        out.push('_');
    }
    out
}

/// The local name of a function: `payroll::pay_one` is `pay_one`.
pub(crate) fn fn_ident(name: &str) -> String {
    ident(name.rsplit("::").next().unwrap_or(name))
}

/// A duration literal such as `30s` in milliseconds.
pub(crate) fn millis(word: &str) -> Result<i128, String> {
    let digits: String = word
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '_')
        .collect();
    let unit = &word[digits.len()..];
    let n: i128 = digits
        .replace('_', "")
        .parse()
        .map_err(|_| format!("bad duration `{word}`"))?;
    let factor = match unit {
        "ms" => 1,
        "s" => 1_000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => return Err(format!("bad duration `{word}`")),
    };
    Ok(n * factor)
}

pub(crate) struct FnGen<'a> {
    pub m: &'a Module,
    pub f: &'a Function,
    pub im: &'a mut Imports,
    /// Imported modules, by path, for calls to other modules' functions.
    pub modules: &'a mut BTreeSet<String>,
    pub names: Vec<String>,
    pub cfg: Cfg,
    pub out: String,
    pub depth: usize,
    /// In segment mode (ADR-0043), the segment function's name: suspension points return a
    /// `Step`, and so does `return`.
    pub seg: Option<String>,
}

impl<'a> FnGen<'a> {
    pub fn new(
        m: &'a Module,
        f: &'a Function,
        im: &'a mut Imports,
        modules: &'a mut BTreeSet<String>,
    ) -> Result<Self, String> {
        let mut used = BTreeSet::new();
        let names = f
            .values
            .iter()
            .map(|d| {
                let base = ident(&d.name);
                let mut name = base.clone();
                let mut n = 1;
                while !used.insert(name.clone()) {
                    n += 1;
                    name = format!("{base}${n}");
                }
                name
            })
            .collect();
        let succ = f
            .blocks
            .iter()
            .map(|b| b.term.targets().iter().map(|t| t.block as usize).collect())
            .collect();
        Ok(FnGen {
            m,
            f,
            im,
            modules,
            names,
            cfg: Cfg::new(succ)?,
            out: String::new(),
            depth: 1,
            seg: None,
        })
    }

    pub fn v(&self, id: ValueId) -> &str {
        self.names
            .get(id.0 as usize)
            .map_or("undefined", String::as_str)
    }

    pub fn ty_of(&self, id: ValueId) -> Result<&'a Ty, String> {
        self.f
            .value_ty(id)
            .ok_or_else(|| format!("%{} has no type", self.f.value_name(id)))
    }

    pub fn ts_of(&mut self, id: ValueId) -> Result<String, String> {
        let t = self.ty_of(id)?;
        ts(self.m, t, self.im)
    }

    pub fn line(&mut self, text: &str) {
        let _ = writeln!(self.out, "{}{text}", "  ".repeat(self.depth));
    }

    /// The function's signature and body. Only the locals the body mentions are declared, and a
    /// parameter it never reads is named with a leading `_`, so the output passes TypeScript's
    /// `noUnusedLocals` and `noUnusedParameters` (a segment reads only part of its function).
    pub fn function(mut self, rails: &str) -> Result<String, String> {
        let f = self.f;
        let (ret, exported, name) = match &self.seg {
            Some(seg) => (self.im.ty("Step"), false, seg.clone()),
            None => (
                ts(self.m, &f.ret, self.im)?,
                matches!(f.kind, FnKind::Flow | FnKind::Fn),
                fn_ident(&f.name),
            ),
        };
        self.do_tree(0)?;
        let marked = std::mem::take(&mut self.out);
        let reads = without_writes(&marked);
        let body = keep_read_writes(&marked, &reads);
        let rt = if mentions(&reads, "rt") { "rt" } else { "_rt" };
        let mut params = vec![format!("{rt}: {}<{rails}>", self.im.ty("Runtime"))];
        for &p in &f.params {
            let v = self.v(p).to_owned();
            let shown = if mentions(&reads, &v) {
                v
            } else {
                format!("_{v}")
            };
            params.push(format!("{shown}: {}", self.ts_of(p)?));
        }
        let head = format!(
            "{}async function {name}({}): Promise<{ret}> {{",
            if exported { "export " } else { "" },
            params.join(", ")
        );
        let params: BTreeSet<ValueId> = f.params.iter().copied().collect();
        let mut decls = Vec::new();
        for (i, _) in f.values.iter().enumerate() {
            let id = ValueId(u32::try_from(i).map_err(|_| "too many values")?);
            let v = self.v(id).to_owned();
            if !params.contains(&id) && mentions(&reads, &v) {
                let t = self.ts_of(id)?;
                decls.push(format!("let {v}!: {t};"));
            }
        }
        for d in decls {
            self.line(&d);
        }
        Ok(format!("{head}\n{}{body}}}\n", self.out))
    }

    fn label(b: usize) -> String {
        format!("bb{b}")
    }

    fn do_tree(&mut self, x: usize) -> Result<(), String> {
        let merges = self.cfg.merge_children(x);
        if self.cfg.loop_header[x] {
            self.line(&format!("{}: for (;;) {{", Self::label(x)));
            self.depth += 1;
            self.node_within(x, &merges)?;
            self.depth -= 1;
            self.line("}");
        } else {
            self.node_within(x, &merges)?;
        }
        Ok(())
    }

    fn node_within(&mut self, x: usize, merges: &[usize]) -> Result<(), String> {
        match merges.split_last() {
            None => {
                self.block(x)?;
                Ok(())
            }
            Some((&y, rest)) => {
                self.line(&format!("{}: {{", Self::label(y)));
                self.depth += 1;
                self.node_within(x, rest)?;
                self.depth -= 1;
                self.line("}");
                self.do_tree(y)
            }
        }
    }

    /// Jumps to `t`, with `payload` binding the target's first parameters.
    fn branch(&mut self, src: usize, t: &Target, payload: &[String]) -> Result<(), String> {
        let dst = t.block as usize;
        let params = self
            .f
            .blocks
            .get(dst)
            .map(|b| b.params.clone())
            .ok_or("a branch to a missing block")?;
        let mut values: Vec<String> = payload.to_vec();
        values.extend(t.args.iter().map(|&a| self.v(a).to_owned()));
        if !params.is_empty() {
            let lhs: Vec<String> = params.iter().map(|&p| self.v(p).to_owned()).collect();
            // A copy into a block parameter nobody reads is left out (`function`).
            if lhs.len() == 1 {
                self.line(&format!(
                    "{DROP}{}{DROP} = {};",
                    lhs[0],
                    values.first().ok_or("a missing argument")?
                ));
            } else {
                let marked: Vec<String> =
                    lhs.iter().map(|l| format!("{WRITE}{l}{WRITE}")).collect();
                self.line(&format!(
                    "[{}] = [{}];",
                    marked.join(", "),
                    values.join(", ")
                ));
            }
        }
        if self.cfg.is_back_edge(src, dst) {
            self.line(&format!("continue {};", Self::label(dst)));
        } else if self.cfg.merge[dst] {
            self.line(&format!("break {};", Self::label(dst)));
        } else {
            self.do_tree(dst)?;
        }
        Ok(())
    }

    fn block(&mut self, b: usize) -> Result<(), String> {
        let block = self.f.blocks.get(b).ok_or("a missing block")?;
        let insts = block.insts.clone();
        for (i, inst) in insts.iter().enumerate() {
            // ADR-0043: a segment ends here; the rest of the block is the next segment's.
            if self.seg.is_some() && crate::segment::suspends(self.f, b, i) {
                return self.suspend(&insts, i);
            }
            self.inst(inst, insts.get(i + 1))?;
        }
        let term = block.term.clone();
        match &term {
            Term::Jump(t) => self.branch(b, t, &[])?,
            Term::Br {
                cond,
                then,
                otherwise,
            } => {
                let c = self.v(*cond).to_owned();
                self.line(&format!("if ({c}) {{"));
                self.depth += 1;
                self.branch(b, then, &[])?;
                self.depth -= 1;
                self.line("} else {");
                self.depth += 1;
                self.branch(b, otherwise, &[])?;
                self.depth -= 1;
                self.line("}");
            }
            Term::Switch {
                kind,
                value,
                arms,
                otherwise,
            } => self.switch(b, *kind, *value, arms, otherwise.as_ref())?,
            Term::Return(Some(v)) => {
                let v = self.v(*v).to_owned();
                if self.seg.is_some() {
                    self.line(&format!("return {{ tag: \"done\", value: {v} }};"));
                } else {
                    self.line(&format!("return {v};"));
                }
            }
            Term::Return(None) => {
                if self.seg.is_some() {
                    self.line("return { tag: \"done\", value: undefined };");
                } else {
                    self.line("return;");
                }
            }
            Term::Unreachable => {
                let e = self.im.value("NolosInternalError");
                self.line(&format!(
                    "throw new {e}(\"unreachable: exhaustiveness proved this dead\");"
                ));
            }
        }
        Ok(())
    }

    fn switch(
        &mut self,
        b: usize,
        kind: SwitchKind,
        value: ValueId,
        arms: &[(String, Target)],
        otherwise: Option<&Target>,
    ) -> Result<(), String> {
        let v = self.v(value).to_owned();
        let ty = self.ty_of(value)?.clone();
        if kind == SwitchKind::List {
            let (mut cons, mut nil) = (None, None);
            for (name, t) in arms {
                match name.as_str() {
                    "cons" => cons = Some(t),
                    "nil" => nil = Some(t),
                    _ => return Err(format!("switch.list has no arm `{name}`")),
                }
            }
            self.line(&format!("if ({v}.length > 0) {{"));
            self.depth += 1;
            if let Some(t) = cons {
                self.branch(b, t, &[format!("{v}[0]!"), format!("{v}.slice(1)")])?;
            }
            self.depth -= 1;
            self.line("} else {");
            self.depth += 1;
            if let Some(t) = nil {
                self.branch(b, t, &[])?;
            }
            self.depth -= 1;
            self.line("}");
            return Ok(());
        }
        self.line(&format!("switch ({v}.tag) {{"));
        self.depth += 1;
        for (name, t) in arms {
            let (tag, field) = match (kind, name.as_str()) {
                (SwitchKind::Outcome, "committed") => ("Committed".to_owned(), "value"),
                (SwitchKind::Outcome, "aborted") => ("Aborted".to_owned(), "value"),
                (SwitchKind::Outcome, "unknown") => ("Unknown".to_owned(), "value"),
                (SwitchKind::Result, "ok") => ("Ok".to_owned(), "value"),
                (SwitchKind::Result, "err") => ("Err".to_owned(), "error"),
                (_, other) => (other.to_owned(), "value"),
            };
            let n = self.m.payload(&ty, name).map_or(0, |p| p.len());
            let payload: Vec<String> = match n {
                0 => Vec::new(),
                1 => vec![format!("{v}.{field}")],
                k => (0..k).map(|i| format!("{v}.value[{i}]")).collect(),
            };
            self.line(&format!("case {}: {{", json(&tag)));
            self.depth += 1;
            self.branch(b, t, &payload)?;
            self.depth -= 1;
            self.line("}");
        }
        self.line("default: {");
        self.depth += 1;
        match otherwise {
            Some(t) => self.branch(b, t, std::slice::from_ref(&v))?,
            None => {
                let never = self.im.value("assertNever");
                self.line(&format!("return {never}({v});"));
            }
        }
        self.depth -= 1;
        self.line("}");
        self.depth -= 1;
        self.line("}");
        Ok(())
    }

    /// An operand as an expression.
    pub fn ex(&mut self, item: &Item) -> Result<String, String> {
        Ok(match item {
            Item::Val(v) => self.v(*v).to_owned(),
            Item::Word(w) if w == "()" => "undefined".to_owned(),
            Item::Word(w) => json(w),
            Item::Int(n) => format!("{n}n"),
            Item::Str(s) => json(s),
            Item::Amount {
                minor,
                currency,
                scale,
            } => format!(
                "{}.of({minor}n, {}, {scale})",
                self.im.value("Amount"),
                json(currency)
            ),
            Item::List(items) => {
                let parts: Result<Vec<String>, String> = items.iter().map(|i| self.ex(i)).collect();
                format!("[{}]", parts?.join(", "))
            }
            Item::Fun(name) => self.fun_value(name)?,
            Item::Id(id) => json(id),
            Item::Call(head, _) => return Err(format!("a call `{head}` used as a value")),
        })
    }

    /// A function used as a value: bound to this runtime.
    fn fun_value(&mut self, name: &str) -> Result<String, String> {
        let (params, _, _) = self
            .m
            .signature(name)
            .ok_or_else(|| format!("no function @{name}"))?;
        let mut ps = Vec::new();
        let mut args = Vec::new();
        for (i, p) in params.iter().enumerate() {
            ps.push(format!("a{i}: {}", ts(self.m, p, self.im)?));
            args.push(format!("a{i}"));
        }
        let callee = self.callee(name)?;
        Ok(format!(
            "(({}) => {callee}(rt, {}))",
            ps.join(", "),
            args.join(", ")
        ))
    }

    /// How to name function `name` from here.
    pub fn callee(&mut self, name: &str) -> Result<String, String> {
        if self.m.functions.iter().any(|f| f.name == name) {
            return Ok(fn_ident(name));
        }
        let module = name.rsplit_once("::").map_or("", |(m, _)| m).to_owned();
        self.modules.insert(module.clone());
        Ok(format!("{}.{}", module_alias(&module), fn_ident(name)))
    }
}

/// A JSON string literal, which is also a TypeScript one.
pub(crate) fn json(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{2028}' || c == '\u{2029}' => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The import alias of another module: `payments::p2p` is `m_payments_p2p`.
pub(crate) fn module_alias(path: &str) -> String {
    format!("m_{}", ident(&path.replace("::", "_")))
}

/// Marks a destructuring target in emitted code, so a target nobody reads can be left out.
pub(crate) const WRITE: char = '\u{1}';

/// Marks the target of a copy that is a whole line, so the line goes if nobody reads it.
pub(crate) const DROP: char = '\u{2}';

/// `text` with every marked target and every string literal removed: what the code reads.
fn without_writes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            WRITE | DROP => {
                for d in chars.by_ref() {
                    if d == c {
                        break;
                    }
                }
            }
            '"' => {
                out.push(' ');
                while let Some(d) = chars.next() {
                    match d {
                        '\\' => {
                            chars.next();
                        }
                        '"' => break,
                        _ => {}
                    }
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// `text` with each marked target kept if `reads` mentions it, else left out (`[, b] = t`), and
/// each marked copy's line kept only if `reads` mentions its target.
fn keep_read_writes(text: &str, reads: &str) -> String {
    let mut lines = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let mut parts = line.splitn(3, DROP);
        match (parts.next(), parts.next(), parts.next()) {
            (Some(indent), Some(name), Some(rest)) => {
                if mentions(reads, name) {
                    lines.push_str(indent);
                    lines.push_str(name);
                    lines.push_str(rest);
                }
            }
            _ => lines.push_str(line),
        }
    }
    let text = lines.as_str();
    let mut out = String::with_capacity(text.len());
    let mut parts = text.split(WRITE);
    if let Some(first) = parts.next() {
        out.push_str(first);
    }
    while let (Some(name), Some(rest)) = (parts.next(), parts.next()) {
        if mentions(reads, name) {
            out.push_str(name);
        }
        out.push_str(rest);
    }
    out
}

/// Whether `text` reads identifier `name`: not as part of a longer identifier, as a property
/// after a `.`, or as an object key before a `:`.
fn mentions(text: &str, name: &str) -> bool {
    let ident = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$';
    let mut from = 0;
    while let Some(at) = text[from..].find(name) {
        let start = from + at;
        let end = start + name.len();
        let before = text[..start].chars().next_back();
        let after = text[end..].chars().next();
        if !before.is_some_and(|c| ident(c) || c == '.')
            && !after.is_some_and(|c| ident(c) || c == ':')
        {
            return true;
        }
        from = end;
    }
    false
}
