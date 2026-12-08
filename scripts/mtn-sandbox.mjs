#!/usr/bin/env node
// The MTN MoMo Open API sandbox, for pilot phase 1 (docs/pilot-plan.md §2, ADR-0072).
//
//   node scripts/mtn-sandbox.mjs provision   # create the missing API users and keys, fill the file
//   node scripts/mtn-sandbox.mjs check       # one token and one balance read per product
//
// Reads and appends to `.env.mtn-sandbox` at the repository root (or `NOLOS_MTN_ENV_FILE`). That
// file is gitignored and kept mode 600; nothing here prints a key, token or secret: only variable
// names, value lengths, HTTP statuses and MTN's error bodies with every known secret redacted.
// A variable already set in the process environment wins over the file.
import { appendFileSync, chmodSync, existsSync, readFileSync, statSync } from "node:fs";
import { randomBytes, randomUUID } from "node:crypto";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const FILE = process.env.NOLOS_MTN_ENV_FILE ?? join(ROOT, ".env.mtn-sandbox");
const SANDBOX_URL = "https://sandbox.momodeveloper.mtn.com";
const CALLBACK_HOST = process.env.NOLOS_MTN_CALLBACK_HOST ?? "sendsasa.com";
const PRODUCTS = ["disbursement", "collection"];

/** `KEY=VALUE` lines; `#` comments, blank lines and an optional `export ` are skipped. */
function parse(text) {
  const out = {};
  for (const raw of text.split("\n")) {
    const line = raw.trim();
    if (line === "" || line.startsWith("#")) continue;
    const m = /^(?:export\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*)$/.exec(line);
    if (m === null) continue;
    let v = m[2];
    if (v.length >= 2 && (v[0] === '"' || v[0] === "'") && v.at(-1) === v[0]) v = v.slice(1, -1);
    out[m[1]] = v;
  }
  return out;
}

function load() {
  if (!existsSync(FILE)) throw new Error(`${FILE} does not exist`);
  const mode = statSync(FILE).mode & 0o777;
  if (mode & 0o077) throw new Error(`${FILE} is mode ${mode.toString(8)}; run chmod 600 on it`);
  return { ...parse(readFileSync(FILE, "utf8")), ...pick(process.env) };
}

const pick = (env) => Object.fromEntries(Object.entries(env).filter(([k]) => k.startsWith("NOLOS_MTN_")));

function append(name, value, env) {
  const text = readFileSync(FILE, "utf8");
  appendFileSync(FILE, `${text === "" || text.endsWith("\n") ? "" : "\n"}${name}=${value}\n`, { mode: 0o600 });
  chmodSync(FILE, 0o600);
  env[name] = value;
  console.log(`  appended ${name} (${value.length} characters)`);
}

const names = (p) => ({
  key: `NOLOS_MTN_${p.toUpperCase()}_SUBSCRIPTION_KEY`,
  user: `NOLOS_MTN_${p.toUpperCase()}_API_USER`,
  apiKey: `NOLOS_MTN_${p.toUpperCase()}_API_KEY`,
});

function need(env, name) {
  const v = env[name]?.trim();
  if (!v) throw new Error(`${name} is not set in ${FILE}`);
  return v;
}

/** MTN's answer, with every value of `env` that looks like a secret replaced by its name. */
async function failure(what, res, env) {
  let body = await res.text().catch(() => "");
  for (const [k, v] of Object.entries(env)) {
    if (/KEY|SECRET|USER/.test(k) && v && v.length >= 8) body = body.split(v).join(`<${k}>`);
  }
  return new Error(`${what}: HTTP ${res.status} ${res.statusText}${body ? `: ${body.slice(0, 500)}` : ""}`);
}

async function provision() {
  const env = load();
  const base = env.NOLOS_MTN_BASE_URL ?? SANDBOX_URL;
  for (const p of PRODUCTS) {
    const n = names(p);
    const key = need(env, n.key);
    console.log(`${p}:`);
    if (env[n.user] && env[n.apiKey]) {
      console.log(`  ${n.user} and ${n.apiKey} already set, skipped`);
      continue;
    }
    let user = env[n.user];
    if (!user) {
      user = randomUUID();
      const res = await fetch(`${base}/v1_0/apiuser`, {
        method: "POST",
        headers: { "X-Reference-Id": user, "Ocp-Apim-Subscription-Key": key, "Content-Type": "application/json" },
        body: JSON.stringify({ providerCallbackHost: CALLBACK_HOST }),
      });
      if (res.status !== 201) throw await failure(`POST /v1_0/apiuser (${p})`, res, env);
      console.log(`  POST /v1_0/apiuser: 201, providerCallbackHost ${CALLBACK_HOST}`);
      // Kept at once: an API user without its key can still be given one later.
      append(n.user, user, env);
    }
    const res = await fetch(`${base}/v1_0/apiuser/${user}/apikey`, {
      method: "POST",
      headers: { "Ocp-Apim-Subscription-Key": key },
    });
    if (res.status !== 201) throw await failure(`POST /v1_0/apiuser/{id}/apikey (${p})`, res, env);
    const { apiKey } = await res.json();
    if (typeof apiKey !== "string" || apiKey === "") throw new Error(`POST /apikey (${p}): no apiKey in the answer`);
    console.log("  POST /v1_0/apiuser/{id}/apikey: 201");
    append(n.apiKey, apiKey, env);
  }
  if (!env.NOLOS_MTN_TARGET_ENVIRONMENT) append("NOLOS_MTN_TARGET_ENVIRONMENT", "sandbox", env);
  if (!env.NOLOS_MTN_BASE_URL) append("NOLOS_MTN_BASE_URL", SANDBOX_URL, env);
  if (!env.NOLOS_MTN_CALLBACK_BASE_URL) append("NOLOS_MTN_CALLBACK_BASE_URL", `https://${CALLBACK_HOST}`, env);
  if (!env.NOLOS_MTN_CALLBACK_SECRET) append("NOLOS_MTN_CALLBACK_SECRET", randomBytes(32).toString("base64url"), env);
}

async function check() {
  const env = load();
  const base = need(env, "NOLOS_MTN_BASE_URL").replace(/\/+$/, "");
  const target = need(env, "NOLOS_MTN_TARGET_ENVIRONMENT");
  let failed = 0;
  for (const p of PRODUCTS) {
    const n = names(p);
    try {
      const key = need(env, n.key);
      const basic = Buffer.from(`${need(env, n.user)}:${need(env, n.apiKey)}`).toString("base64");
      const t = await fetch(`${base}/${p}/token/`, {
        method: "POST",
        headers: { Authorization: `Basic ${basic}`, "Ocp-Apim-Subscription-Key": key },
      });
      if (t.status !== 200) throw await failure(`POST /${p}/token/`, t, env);
      const { access_token: token, expires_in: expires } = await t.json();
      if (typeof token !== "string" || token === "") throw new Error(`POST /${p}/token/: no access_token`);
      console.log(`${p}: POST /${p}/token/: 200, a token of ${token.length} characters, expires_in ${expires}`);
      const b = await fetch(`${base}/${p}/v1_0/account/balance`, {
        headers: { Authorization: `Bearer ${token}`, "X-Target-Environment": target, "Ocp-Apim-Subscription-Key": key },
      });
      if (b.status !== 200) throw await failure(`GET /${p}/v1_0/account/balance`, b, { ...env, TOKEN: token });
      const balance = await b.json();
      console.log(`${p}: GET /${p}/v1_0/account/balance: 200, ${balance.availableBalance} ${balance.currency}`);
    } catch (e) {
      failed += 1;
      console.log(`${p}: FAILED: ${e instanceof Error ? e.message : String(e)}`);
    }
  }
  if (failed > 0) process.exitCode = 1;
}

const command = process.argv[2];
const run = { provision, check }[command];
if (run === undefined) {
  console.error("usage: node scripts/mtn-sandbox.mjs provision|check");
  process.exit(2);
}
run().catch((e) => {
  console.error(`mtn-sandbox ${command}: ${e instanceof Error ? e.message : String(e)}`);
  process.exit(1);
});
