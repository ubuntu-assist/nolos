//! `nolos escalations` (ADR-0058, Q-R5): the policy it reads from `nolos.toml`, and how it runs
//! the runtime's command. The command itself is tested in `runtime/ts/test/cli.test.ts`; here
//! a stub stands in for it (`NOLOS_RUNTIME_CLI`), so these tests need only Node.js.

#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const POLICY: &str = r#"[escalation]
second_approver_above = { XAF = "1000000 XAF" }

[escalation.destinations]
suspense = { XAF = "acct:suspense" }
unattributed = { XAF = "acct:unattributed" }
collection_received = { XAF = "acct:collections" }
"#;

/// Echoes what it was given, and exits as asked.
const STUB: &str = r#"export async function main(argv) {
  console.log(JSON.stringify({ argv, policy: JSON.parse(process.env.NOLOS_ESCALATION_POLICY), cwd: process.cwd() }));
  return argv.includes("refuse") ? 1 : 0;
}
"#;

fn package(name: &str, toml: Option<&str>) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nolos-escalations-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("ops")).unwrap();
    if let Some(t) = toml {
        fs::write(dir.join("nolos.toml"), t).unwrap();
    }
    fs::write(
        dir.join("ops/host.mjs"),
        "export function escalations() {}\n",
    )
    .unwrap();
    fs::write(dir.join("stub.mjs"), STUB).unwrap();
    dir.canonicalize().unwrap()
}

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nolos"))
        .arg("escalations")
        .args(args)
        .current_dir(dir)
        .env("NOLOS_RUNTIME_CLI", dir.join("stub.mjs"))
        .output()
        .unwrap()
}

fn has_node() -> bool {
    Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

#[test]
fn runs_the_runtime_command_with_the_policy_and_an_absolute_host() {
    if !has_node() {
        eprintln!("skipped: no node");
        return;
    }
    let dir = package("ok", Some(POLICY));
    let out = run(
        &dir,
        &[
            "resolve",
            "e1",
            "--host",
            "ops/host.mjs",
            "--evidence",
            "final_status",
            "--ref",
            "mtn#k1",
            "--expect",
            "delivered",
        ],
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    let host = dir.join("ops/host.mjs").display().to_string();
    assert_eq!(
        v["argv"],
        serde_json::json!([
            "resolve",
            "e1",
            "--host",
            host,
            "--evidence",
            "final_status",
            "--ref",
            "mtn#k1",
            "--expect",
            "delivered"
        ])
    );
    assert_eq!(
        v["policy"],
        serde_json::json!({
            "secondApproverAbove": { "XAF": "1000000" },
            "destinations": {
                "collection_received": { "XAF": "acct:collections" },
                "suspense": { "XAF": "acct:suspense" },
                "unattributed": { "XAF": "acct:unattributed" },
            },
        })
    );
    // The host's directory, so the host's own `@nolos/runtime` is the one imported.
    assert_eq!(
        v["cwd"],
        serde_json::json!(dir.join("ops").display().to_string())
    );
    let refused = run(&dir, &["approve", "refuse", "--host=ops/host.mjs"]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&refused.stdout).contains(&format!("--host={host}")));
}

#[test]
fn finds_nolos_toml_with_package() {
    if !has_node() {
        eprintln!("skipped: no node");
        return;
    }
    let dir = package("package", Some(POLICY));
    let out = Command::new(env!("CARGO_BIN_EXE_nolos"))
        .args(["escalations", "--package"])
        .arg(&dir)
        .args(["list", "--host"])
        .arg(dir.join("ops/host.mjs"))
        .current_dir(std::env::temp_dir())
        .env("NOLOS_RUNTIME_CLI", dir.join("stub.mjs"))
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn needs_a_nolos_toml_with_a_valid_escalation_section() {
    let none = package("none", None);
    let out = run(&none, &["list", "--host", "ops/host.mjs"]);
    // A temp directory may have a nolos.toml above it only in a strange setup; this one has none.
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("nolos.toml"));

    let bare = package("bare", Some("[accounts]\n"));
    let out = run(&bare, &["list", "--host", "ops/host.mjs"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("has no [escalation]"));

    let broken = package(
        "broken",
        Some("[escalation]\nsecond_approver_above = { XAF = \"lots\" }\n"),
    );
    let out = run(&broken, &["list", "--host", "ops/host.mjs"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.contains("error[N0909]"), "{err}");
    assert!(err.contains("must be an amount in XAF"), "{err}");
    assert!(err.contains("has no `suspense` account for XAF"), "{err}");
}

#[test]
fn a_missing_node_is_reported() {
    let dir = package("nonode", Some(POLICY));
    let out = Command::new(env!("CARGO_BIN_EXE_nolos"))
        .args(["escalations", "list", "--host", "ops/host.mjs"])
        .current_dir(&dir)
        .env("NOLOS_NODE", dir.join("no-such-node"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("needs Node.js 20+"));
}
