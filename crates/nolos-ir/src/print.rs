//! The `.kir` printer (`docs/05-ir.md` §5). Spans are left out, so a moved comment changes no
//! snapshot.

use std::fmt::Write;

use crate::*;

fn list(xs: impl Iterator<Item = String>) -> String {
    xs.collect::<Vec<_>>().join(", ")
}

fn item(f: &Function, i: &Item) -> String {
    match i {
        Item::Val(v) => format!("%{}", f.value_name(*v)),
        Item::Word(w) => w.clone(),
        Item::Int(n) => n.to_string(),
        Item::Str(s) => format!("{s:?}"),
        Item::Amount {
            minor,
            currency,
            scale,
        } => format!("{minor} {currency}@{scale}"),
        Item::List(xs) => format!("[{}]", list(xs.iter().map(|x| item(f, x)))),
        Item::Fun(n) => format!("@{n}"),
        Item::Id(n) => format!("#{n}"),
        Item::Call(head, xs) => format!("{head}({})", list(xs.iter().map(|x| item(f, x)))),
    }
}

fn typed(f: &Function, v: ValueId) -> String {
    match f.value_ty(v) {
        Some(t) => format!("%{}: {t}", f.value_name(v)),
        None => format!("%{}", f.value_name(v)),
    }
}

fn inst(f: &Function, i: &Inst) -> String {
    let mut out = String::new();
    if !i.results.is_empty() {
        let _ = write!(out, "{} = ", list(i.results.iter().map(|&r| typed(f, r))));
    }
    out.push_str(i.op.as_str());
    let items = i
        .items
        .iter()
        .map(|x| item(f, x))
        .chain(i.named.iter().map(|(n, x)| format!("{n}={}", item(f, x))));
    let text = list(items);
    if !text.is_empty() {
        out.push(' ');
        out.push_str(&text);
    }
    out
}

fn target(f: &Function, t: &Target) -> String {
    if t.args.is_empty() {
        format!("bb{}", t.block)
    } else {
        let args = list(t.args.iter().map(|&a| format!("%{}", f.value_name(a))));
        format!("bb{}({args})", t.block)
    }
}

fn term(f: &Function, t: &Term) -> String {
    match t {
        Term::Jump(t) => format!("jump {}", target(f, t)),
        Term::Br {
            cond,
            then,
            otherwise,
        } => format!(
            "br %{}, {}, {}",
            f.value_name(*cond),
            target(f, then),
            target(f, otherwise)
        ),
        Term::Switch {
            kind,
            value,
            arms,
            otherwise,
        } => {
            let shown = arms.iter().map(|(n, t)| format!("{n}: {}", target(f, t)));
            let mut parts: Vec<String> = if *kind == SwitchKind::Enum {
                vec![format!("[{}]", list(shown))]
            } else {
                shown.collect()
            };
            // One list, so a switch with only `otherwise` has no empty arm before it.
            parts.extend(
                otherwise
                    .iter()
                    .map(|t| format!("otherwise: {}", target(f, t))),
            );
            format!(
                "{} %{}, {}",
                kind.as_str(),
                f.value_name(*value),
                parts.join(", ")
            )
        }
        Term::Return(Some(v)) => format!("return %{}", f.value_name(*v)),
        Term::Return(None) => "return ()".to_owned(),
        Term::Unreachable => "unreachable".to_owned(),
    }
}

fn function(out: &mut String, f: &Function) {
    let params = list(f.params.iter().map(|&p| typed(f, p)));
    let _ = write!(
        out,
        "{} @{}({params}) -> {}",
        f.kind.as_str(),
        f.name,
        f.ret
    );
    if let Some(d) = &f.deadline {
        let _ = write!(out, " within {d}");
    }
    if let Some(w) = f.wcet_ms {
        let _ = write!(out, " wcet {w}ms");
    }
    let effects: Vec<&str> = f.effects.iter().map(String::as_str).collect();
    let _ = write!(out, " effects{{{}}}", effects.join(","));
    if f.durable {
        out.push_str(" durable");
    }
    if f.audit {
        out.push_str(" audit");
    }
    out.push_str(" {\n");
    for (i, b) in f.blocks.iter().enumerate() {
        let _ = write!(out, "bb{i}");
        if !b.params.is_empty() && i > 0 {
            let _ = write!(out, "({})", list(b.params.iter().map(|&p| typed(f, p))));
        }
        out.push_str(":\n");
        for x in &b.insts {
            let _ = writeln!(out, "  {}", inst(f, x));
        }
        let _ = writeln!(out, "  {}", term(f, &b.term));
    }
    out.push_str("}\n");
}

/// `m` as `.kir` text.
pub fn print(m: &Module) -> String {
    let mut out = format!("module {}\n", m.name);
    for t in &m.types {
        let _ = write!(out, "type {} = ", t.name);
        match &t.body {
            TypeBody::Record(fields) => {
                let shown = list(fields.iter().map(|(n, t)| format!("{n}: {t}")));
                let _ = writeln!(out, "{{ {shown} }}");
            }
            TypeBody::Enum(variants) => {
                let shown: Vec<String> = variants
                    .iter()
                    .map(|(n, ts)| {
                        if ts.is_empty() {
                            n.clone()
                        } else {
                            format!("{n}({})", list(ts.iter().map(ToString::to_string)))
                        }
                    })
                    .collect();
                let _ = writeln!(out, "{}", shown.join(" | "));
            }
        }
    }
    for r in &m.rails {
        let timeout = r
            .timeout_ms
            .map_or(String::new(), |t| format!(" timeout {t}ms"));
        let _ = writeln!(out, "rail {} : {}{timeout}", r.name, r.adapter);
    }
    for e in &m.externs {
        let params = list(e.params.iter().map(ToString::to_string));
        let durable = if e.durable { " durable" } else { "" };
        let _ = writeln!(out, "extern @{}({params}) -> {}{durable}", e.name, e.ret);
    }
    for s in &m.sessions {
        let _ = writeln!(
            out,
            "session @{} within {}ms chars {} {{",
            s.name, s.budget_ms, s.chars
        );
        for st in &s.steps {
            let mut line = format!("  step {} within {}ms", st.name, st.within_ms);
            if let Some(t) = &st.input {
                let _ = write!(line, " input {t}");
            }
            for (what, call) in [("screen", &st.screen), ("body", &st.body)] {
                if let Some(c) = call {
                    let _ = write!(line, " {what}=@{}({})", c.fun, c.args.join(", "));
                }
            }
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "}}");
    }
    for d in &m.defers {
        let captured = list(d.captured.iter().map(ToString::to_string));
        let _ = writeln!(
            out,
            "defer #{} ({captured}) committed=@{}, aborted=@{}, timeout=@{}",
            d.id, d.committed, d.aborted, d.timeout
        );
    }
    for f in &m.functions {
        out.push('\n');
        function(&mut out, f);
    }
    out
}
