// The MTN sandbox env file (docs/pilot-plan.md §2): the file `NOLOS_MTN_ENV_FILE` names, or else
// the nearest `.env.mtn-sandbox` in the working directory or above it (the repository root). It
// is gitignored (`.env.*`) and must be mode 600; `node scripts/mtn-sandbox.mjs provision` creates
// and fills it. Never commit it.
//
// The file only fills gaps, and only for the sandbox: a variable set in the process environment
// wins, and the file is ignored altogether unless it says `NOLOS_MTN_TARGET_ENVIRONMENT=sandbox`
// and the process does not name another target. So a production host, whose target is not
// `sandbox`, never picks up a sandbox credential, even when such a file lies around.
import { existsSync, readFileSync, statSync } from "node:fs";
import { dirname, join } from "node:path";

/** The name of the sandbox env file. */
export const SANDBOX_ENV_FILE = ".env.mtn-sandbox";

/** The nearest `SANDBOX_ENV_FILE` in `dir` or above it, if any. */
export function findSandboxEnvFile(dir: string = process.cwd()): string | undefined {
  for (let d = dir; ; d = dirname(d)) {
    const f = join(d, SANDBOX_ENV_FILE);
    if (existsSync(f)) return f;
    if (dirname(d) === d) return undefined;
  }
}

type Env = Readonly<Record<string, string | undefined>>;

/** A file that is unsafe to read. The message names the file, never a value. */
export class EnvFileError extends Error {
  override readonly name = "EnvFileError";
}

/** `KEY=VALUE` lines. `#` comments, blank lines and a leading `export ` are skipped; one pair of
 * matching quotes around a value is removed. */
export function parseEnvFile(text: string): Record<string, string> {
  const out: Record<string, string> = {};
  for (const raw of text.split("\n")) {
    const line = raw.trim();
    if (line === "" || line.startsWith("#")) continue;
    const m = /^(?:export\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*)$/.exec(line);
    if (m === null || m[1] === undefined || m[2] === undefined) continue;
    let v = m[2];
    const q = v[0];
    if (v.length >= 2 && (q === '"' || q === "'") && v.endsWith(q)) v = v.slice(1, -1);
    out[m[1]] = v;
  }
  return out;
}

/**
 * `env` with the sandbox file's `NOLOS_MTN_*` variables filling what it leaves unset, under the
 * rules above. A missing file changes nothing; a file readable by group or others is refused.
 */
export function withSandboxEnvFile(env: Env = process.env, file: string | undefined = env["NOLOS_MTN_ENV_FILE"] ?? findSandboxEnvFile()): Env {
  if (file === undefined || !existsSync(file)) return env;
  if (process.platform !== "win32" && (statSync(file).mode & 0o077) !== 0) {
    throw new EnvFileError(`${file} is readable by group or others: run chmod 600 on it`);
  }
  const vars = parseEnvFile(readFileSync(file, "utf8"));
  const target = env["NOLOS_MTN_TARGET_ENVIRONMENT"]?.trim();
  if (vars["NOLOS_MTN_TARGET_ENVIRONMENT"] !== "sandbox" || (target && target !== "sandbox")) return env;
  const filled: Record<string, string | undefined> = { ...env };
  for (const [k, v] of Object.entries(vars)) {
    if (k.startsWith("NOLOS_MTN_") && !filled[k]?.trim()) filled[k] = v;
  }
  return filled;
}
