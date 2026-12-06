//! TypeScript backend: verified Nolos IR to TypeScript source (`docs/06-codegen.md`, ADR-0036).
//!
//! [`module`] writes one module's `.ts`, and [`package`] every module plus `index.ts` and
//! `nolos.manifest.json`. The output is deterministic: the same IR gives the same bytes.

#![deny(unsafe_code)]

mod emit;
mod insts;
mod rails;
mod segment;
mod structure;
mod types;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use nolos_ir::{Item, Module, Op, TypeBody};
use nolos_rails::Rails;
use sha2::{Digest, Sha256};

use crate::emit::{fn_ident, json, module_alias, FnGen};
use crate::types::{generic_count, ts, Imports};

/// One generated file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    /// Its path, relative to the output directory.
    pub path: String,
    /// Its contents.
    pub text: String,
}

/// The SHA-256 of `text`, in lowercase hex.
pub fn sha256(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Where module `path` goes: `payments::p2p` is `payments/p2p.ts`.
pub fn file_of(path: &str) -> String {
    format!("{}.ts", path.replace("::", "/"))
}

fn relative(from: &str, to: &str) -> String {
    let depth = from.matches("::").count();
    let up = if depth == 0 {
        "./".to_owned()
    } else {
        "../".repeat(depth)
    };
    format!("{up}{}.js", to.replace("::", "/"))
}

fn types_section(m: &Module, im: &mut Imports) -> Result<String, String> {
    let mut out = String::new();
    for decl in &m.types {
        let n = generic_count(&decl.body);
        let generics = if n == 0 {
            String::new()
        } else {
            format!(
                "<{}>",
                (0..n)
                    .map(|i| format!("T{i}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        match &decl.body {
            TypeBody::Record(fields) => {
                let _ = writeln!(out, "export interface {}{generics} {{", decl.name);
                for (f, t) in fields {
                    let _ = writeln!(out, "  readonly {}: {};", emit::ident(f), ts(m, t, im)?);
                }
                out.push_str("}\n\n");
            }
            TypeBody::Enum(variants) => {
                let mut arms = Vec::new();
                for (v, payload) in variants {
                    let tys: Result<Vec<String>, String> =
                        payload.iter().map(|t| ts(m, t, im)).collect();
                    let tys = tys?;
                    arms.push(match tys.as_slice() {
                        [] => format!("{{ readonly tag: {} }}", json(v)),
                        [one] => format!("{{ readonly tag: {}; readonly value: {one} }}", json(v)),
                        many => format!(
                            "{{ readonly tag: {}; readonly value: readonly [{}] }}",
                            json(v),
                            many.join(", ")
                        ),
                    });
                }
                let _ = writeln!(
                    out,
                    "export type {}{generics} =\n  | {};\n",
                    decl.name,
                    arms.join("\n  | ")
                );
            }
        }
    }
    Ok(out)
}

/// The `Rails` interface: every operation this module's code calls, typed.
fn rails_section(
    m: &Module,
    im: &mut Imports,
    imported: &BTreeSet<String>,
) -> Result<String, String> {
    let mut ops: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for f in &m.functions {
        for inst in f.blocks.iter().flat_map(|b| &b.insts) {
            if inst.op != Op::RailCall {
                continue;
            }
            let Some(Item::Call(call, args)) = inst.items.first() else {
                continue;
            };
            let (binding, op) = call
                .rsplit_once("::")
                .ok_or("a rail call names no binding")?;
            let mut params = Vec::new();
            for (i, a) in args.iter().enumerate() {
                let t = match a {
                    Item::Val(v) => f.value_ty(*v).ok_or("an untyped rail argument")?,
                    _ => return Err("a rail argument must be a value".to_owned()),
                };
                params.push(format!("a{i}: {}", ts(m, t, im)?));
            }
            params.push(format!("key: {}", im.ty("IdemKey")));
            let ret = match inst.results.first() {
                Some(&r) => ts(m, f.value_ty(r).ok_or("an untyped rail result")?, im)?,
                None => "void".to_owned(),
            };
            let sig = format!(
                "{}({}): Promise<{ret}>;",
                emit::ident(op),
                params.join(", ")
            );
            ops.entry(binding.to_owned())
                .or_default()
                .insert(emit::ident(op), sig);
        }
    }
    let extends: Vec<String> = imported
        .iter()
        .map(|m| format!("{}.Rails", module_alias(m)))
        .collect();
    let mut out = format!(
        "/** The rail operations this module calls; an adapter per binding provides them. */\nexport interface Rails{} {{\n",
        if extends.is_empty() { String::new() } else { format!(" extends {}", extends.join(", ")) }
    );
    for (binding, sigs) in &ops {
        let rail = im.ty("RailClient");
        let _ = writeln!(out, "  readonly {}: {rail} & {{", json(binding));
        for sig in sigs.values() {
            let _ = writeln!(out, "    {sig}");
        }
        out.push_str("  };\n");
    }
    out.push_str("}\n\n");
    Ok(out)
}

/// `bindings`: this module's rail bindings and their effective timeouts (ADR-0051).
fn bindings_section(m: &Module, path: &str, table: &Rails) -> String {
    let prefix = format!("{path}::");
    let own: Vec<&nolos_ir::RailDecl> = m
        .rails
        .iter()
        .filter(|r| r.name.starts_with(&prefix) && !r.name[prefix.len()..].contains("::"))
        .collect();
    if own.is_empty() {
        return String::new();
    }
    let mut out = "/** This module's rail bindings: each one's timeout in milliseconds, its own `timeout` else its adapter's (ADR-0051). */\nexport const bindings: Readonly<Record<string, { readonly timeoutMs: number }>> = {\n".to_owned();
    for r in own {
        let _ = writeln!(
            out,
            "  {}: {{ timeoutMs: {} }},",
            json(&r.name),
            rails::effective_timeout(r, table)
        );
    }
    out.push_str("};\n\n");
    out
}

/// `segments`: this module's durable functions and arms and those of the modules it calls, for
/// the dispatcher, `createRuntime({ segments })` and the scheduler (ADR-0043, ADR-0044). An arm is
/// `<defer id>$<arm>`. Every module exports one, so a module
/// can always spread the tables of those it imports.
fn segments_section(
    durable: &[(String, Vec<u32>)],
    hash: &str,
    modules: &BTreeSet<String>,
    im: &mut Imports,
) -> String {
    let table = im.ty("SegmentTable");
    let mut out = format!(
        "\n/** The durable functions of this module and of those it calls, for the dispatcher (ADR-0043). */\nexport const segments: {table}<Rails> = {{\n"
    );
    for other in modules {
        let _ = writeln!(out, "  ...{}.segments,", module_alias(other));
    }
    for (name, numbers) in durable {
        let fns: Vec<String> = numbers
            .iter()
            .map(|n| segment::segment_name(name, *n))
            .collect();
        let _ = writeln!(
            out,
            "  {}: {{ hash: {}, segments: [{}] }},",
            json(name),
            json(hash),
            fns.join(", ")
        );
    }
    out.push_str("};\n");
    out
}

/// `sessions`: this module's USSD sessions, for `rt.session` (ADR-0052 S7): each step's budget,
/// the input it reads, and its screen fn and body flow with the session names they take.
fn sessions_section(m: &Module, path: &str, im: &mut Imports) -> Result<String, String> {
    let prefix = format!("{path}::");
    let own: Vec<&nolos_ir::Session> = m
        .sessions
        .iter()
        .filter(|s| s.name.starts_with(&prefix))
        .collect();
    if own.is_empty() {
        return Ok(String::new());
    }
    let spec = im.ty("SessionSpec");
    let mut out = format!(
        "/** This module's USSD sessions, for `rt.session` (ADR-0052). */\nexport const sessions: Readonly<Record<string, {spec}<Rails>>> = {{\n"
    );
    for s in own {
        let _ = writeln!(out, "  {}: {{", json(&s.name));
        let _ = writeln!(out, "    budgetMs: {},", s.budget_ms);
        let _ = writeln!(out, "    chars: {},", s.chars);
        out.push_str("    steps: [\n");
        for st in &s.steps {
            let mut parts = vec![
                format!("name: {}", json(&st.name)),
                format!("withinMs: {}", st.within_ms),
            ];
            if let Some(t) = &st.input {
                parts.push(format!("input: {}", step_input(t)?));
            }
            for (what, call) in [("screen", &st.screen), ("body", &st.body)] {
                let Some(c) = call else { continue };
                let f = m
                    .functions
                    .iter()
                    .find(|f| f.name == c.fun)
                    .ok_or_else(|| format!("no function @{}", c.fun))?;
                let mut args = Vec::new();
                for (i, &p) in f.params.iter().enumerate() {
                    let ty = f
                        .value_ty(p)
                        .ok_or_else(|| format!("@{} has an untyped parameter", c.fun))?;
                    args.push(format!("a[{i}] as {}", ts(m, ty, im)?));
                }
                let names: Vec<String> = c.args.iter().map(|a| json(a)).collect();
                // A body's effects, so `createRuntime` can require a durable store for one that
                // moves money (ADR-0052).
                let flow = if what == "body" {
                    let effects: Vec<String> = f.effects.iter().map(|e| json(e)).collect();
                    format!(
                        "flow: {}, effects: [{}], ",
                        json(&c.fun),
                        effects.join(", ")
                    )
                } else {
                    String::new()
                };
                parts.push(format!(
                    "{what}: {{ {flow}args: [{}], run: (rt, a) => {}(rt, {}) }}",
                    names.join(", "),
                    fn_ident(&c.fun),
                    args.join(", ")
                ));
            }
            let _ = writeln!(out, "      {{ {} }},", parts.join(", "));
        }
        out.push_str("    ],\n  },\n");
    }
    out.push_str("};\n\n");
    Ok(out)
}

/// What the runtime reads a step's input as.
fn step_input(t: &nolos_ir::Ty) -> Result<String, String> {
    use nolos_ir::{Ty, TyArg};
    match t {
        Ty::Con(name, args) if args.is_empty() => match name.as_str() {
            "MerchantCode" | "Pin" | "Msisdn" | "Int" | "String" => {
                Ok(format!("{{ type: {} }}", json(name)))
            }
            other => Err(format!("a step cannot read a `{other}`")),
        },
        Ty::Con(name, args) if name == "Amount" => match args.as_slice() {
            [TyArg::Ty(Ty::Con(c, _)), TyArg::Int(s)] => Ok(format!(
                "{{ type: \"Amount\", currency: {}, scale: {s} }}",
                json(c)
            )),
            _ => Err(format!("a step cannot read `{t}`")),
        },
        _ => Err(format!("a step cannot read `{t}`")),
    }
}

/// A durable function's entry point: its segments, run by the dispatcher (ADR-0043).
fn entry(gen: &mut FnGen<'_>) -> Result<String, String> {
    let f = gen.f;
    let mut params = vec![format!("rt: {}<Rails>", gen.im.ty("Runtime"))];
    let mut args = Vec::new();
    for &p in &f.params {
        let name = gen.v(p).to_owned();
        params.push(format!("{name}: {}", gen.ts_of(p)?));
        args.push(name);
    }
    let ret = ts(gen.m, &f.ret, gen.im)?;
    Ok(format!(
        "export async function {}({}): Promise<{ret}> {{\n  return rt.run<{ret}>(segments, {}, [{}]);\n}}\n",
        fn_ident(&f.name),
        params.join(", "),
        json(&f.name),
        args.join(", ")
    ))
}

/// Module `path` of `package` as TypeScript. `source` names the file it came from; `rails`
/// `table` holds the adapters its bindings use (ADR-0062).
pub fn module(
    package: &Module,
    path: &str,
    source: &str,
    version: &str,
    table: &Rails,
) -> Result<File, String> {
    let m = package.only(path);
    let hash = sha256(&nolos_ir::print(&m));
    let mut im = Imports::default();
    let mut modules = BTreeSet::new();
    let mut functions = String::new();
    let mut durable: Vec<(String, Vec<u32>)> = Vec::new();
    // `@test` functions run on the simulator, never in generated code (ADR-0047).
    for f in m
        .functions
        .iter()
        .filter(|f| f.kind != nolos_ir::FnKind::Test)
    {
        let at = |e: String| format!("@{}: {e}", f.name);
        if !segment::segmented(f) {
            let gen = FnGen::new(&m, f, &mut im, &mut modules).map_err(at)?;
            functions.push_str(&gen.function("Rails").map_err(at)?);
            functions.push('\n');
            continue;
        }
        // ADR-0043: the entry point, then segment 0, then one function per suspension point. An
        // arm has no entry point: the scheduler runs it from the segments table (ADR-0044).
        let mut gen = FnGen::new(&m, f, &mut im, &mut modules).map_err(at)?;
        if f.kind != nolos_ir::FnKind::Arm {
            functions.push_str(&entry(&mut gen).map_err(at)?);
            functions.push('\n');
        }
        gen.segment_mode(segment::segment_name(&f.name, 0))
            .map_err(at)?;
        functions.push_str(&gen.function("Rails").map_err(at)?);
        functions.push('\n');
        let mut points = segment::points(f);
        points.sort_by_key(|p| p.n);
        let mut numbers = vec![0u32];
        for p in &points {
            if p.n as usize != numbers.len() {
                return Err(at(format!("segment {} is out of order", p.n)));
            }
            let synth = segment::after(f, p);
            let mut gen = FnGen::new(&m, &synth, &mut im, &mut modules).map_err(at)?;
            gen.segment_mode(segment::segment_name(&f.name, p.n))
                .map_err(at)?;
            functions.push_str(&gen.function("Rails").map_err(at)?);
            functions.push('\n');
            numbers.push(p.n);
        }
        durable.push((f.name.clone(), numbers));
    }
    let types = types_section(&m, &mut im)?;
    let mut rails = rails_section(&m, &mut im, &modules)?;
    rails.push_str(&bindings_section(&m, path, table));
    let sessions = sessions_section(&m, path, &mut im)?;
    let segments = segments_section(&durable, &hash, &modules, &mut im);
    let mut out = format!(
        "// Generated by nolos {version} from {source}. DO NOT EDIT. nolos-ir-hash: {hash}\n\n"
    );
    let values: Vec<&str> = im.values.iter().copied().collect();
    let types_only: Vec<&str> = im
        .types
        .iter()
        .copied()
        .filter(|t| !im.values.contains(t))
        .collect();
    if !values.is_empty() {
        let _ = writeln!(
            out,
            "import {{ {} }} from \"@nolos/runtime\";",
            values.join(", ")
        );
    }
    if !types_only.is_empty() {
        let _ = writeln!(
            out,
            "import type {{ {} }} from \"@nolos/runtime\";",
            types_only.join(", ")
        );
    }
    for other in &modules {
        let _ = writeln!(
            out,
            "import * as {} from \"{}\";",
            module_alias(other),
            relative(path, other)
        );
    }
    out.push('\n');
    out.push_str(&types);
    out.push_str(&rails);
    out.push_str(&functions);
    out.push_str(&sessions);
    out.push_str(&segments);
    while out.ends_with("\n\n") {
        out.pop();
    }
    Ok(File {
        path: file_of(path),
        text: out,
    })
}

/// Every module of `modules` (path and source file), `index.ts` and `nolos.manifest.json`.
pub fn package(
    package: &Module,
    modules: &[(String, String)],
    version: &str,
    table: &Rails,
) -> Result<Vec<File>, String> {
    let mut files = Vec::new();
    let mut manifest = Vec::new();
    for (path, source) in modules {
        let file = module(package, path, source, version, table)?;
        let hash = file
            .text
            .split("nolos-ir-hash: ")
            .nth(1)
            .and_then(|s| s.lines().next())
            .unwrap_or("")
            .to_owned();
        manifest.push(format!(
            "    {{ \"module\": {}, \"file\": {}, \"source\": {}, \"irHash\": {} }}",
            json(path),
            json(&file.path),
            json(source),
            json(&hash)
        ));
        files.push(file);
    }
    let mut index = format!("// Generated by nolos {version}. DO NOT EDIT.\n\n");
    for (path, _) in modules {
        let _ = writeln!(
            index,
            "export * as {} from \"{}\";",
            emit::ident(&path.replace("::", "_")),
            relative("", path)
        );
    }
    // A client for each adapter the bindings use (ADR-0037 decision 9), in name order.
    // The IR names an adapter by its package path, `rails::mojaloop::Mojaloop_FSPIOP_v1_1`.
    let mut adapters: Vec<&str> = package
        .rails
        .iter()
        .map(|r| r.adapter.rsplit("::").next().unwrap_or(&r.adapter))
        .collect();
    adapters.sort_unstable();
    adapters.dedup();
    let mut clients = Vec::new();
    for name in adapters {
        let b = table
            .find(name)
            .ok_or_else(|| format!("no adapter `{name}` to generate a client for"))?;
        let file = rails::client(b, version);
        let _ = writeln!(
            index,
            "export * as rails_{} from \"./rails/{}.js\";",
            emit::ident(&b.stem),
            b.stem
        );
        clients.push(format!(
            "    {{ \"adapter\": {}, \"file\": {}, \"source\": {} }}",
            json(name),
            json(&file.path),
            json(&b.source)
        ));
        files.push(file);
    }
    if !package.rails.is_empty() {
        files.push(rails::bindings(&package.rails, version, table));
    }
    files.push(File {
        path: "index.ts".to_owned(),
        text: index,
    });
    files.push(File {
        path: "nolos.manifest.json".to_owned(),
        text: format!(
            "{{\n  \"nolos\": {},\n  \"crashSafe\": true,\n  \"modules\": [\n{}\n  ],\n  \"rails\": [{}{}]\n}}\n",
            json(version),
            manifest.join(",\n"),
            if clients.is_empty() { "" } else { "\n" },
            if clients.is_empty() { String::new() } else { format!("{}\n  ", clients.join(",\n")) }
        ),
    });
    Ok(files)
}
