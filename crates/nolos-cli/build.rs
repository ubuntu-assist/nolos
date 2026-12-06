//! Embeds `docs/diagnostics/N####.md` into the binary for `nolos explain`, and the git commit
//! it is built from for `nolos --version`.

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let docs = manifest_dir.join("../../docs/diagnostics").canonicalize()?;
    println!("cargo:rerun-if-changed={}", docs.display());

    let mut entries = Vec::new();
    for entry in fs::read_dir(&docs)? {
        let path = entry?.path();
        let Some(code) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let is_code = code.len() == 5
            && code.starts_with('N')
            && code[1..].bytes().all(|b| b.is_ascii_digit());
        if is_code && path.extension().is_some_and(|e| e == "md") {
            println!("cargo:rerun-if-changed={}", path.display());
            entries.push((code.to_owned(), path));
        }
    }
    entries.sort();

    let mut out = String::from("/// `(code, long-form explanation)` pairs, sorted by code.\n");
    out.push_str("pub static EXPLANATIONS: &[(&str, &str)] = &[\n");
    for (code, path) in &entries {
        out.push_str(&format!(
            "    ({code:?}, include_str!({:?})),\n",
            path.display()
        ));
    }
    out.push_str("];\n");

    fs::write(
        PathBuf::from(env::var("OUT_DIR")?).join("explanations.rs"),
        out,
    )?;

    // The commit `nolos --version` names (ADR-0063), so an installed binary can be matched to
    // `git rev-parse HEAD`; `unknown` outside a git checkout.
    let git = manifest_dir.join("../../.git");
    // Only paths that exist: a missing one would rerun this script on every build.
    for watched in ["HEAD", "refs/heads", "packed-refs"] {
        let path = git.join(watched);
        if path.exists() {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
    let sha = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&manifest_dir)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_owned());
    println!("cargo:rustc-env=NOLOS_GIT_SHA={sha}");
    Ok(())
}
