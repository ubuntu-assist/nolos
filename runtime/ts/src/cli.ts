// `nolos escalations` (ADR-0058, Q-R5): what pilot operations use to review and resolve
// escalations, over the host's own `EscalationQueue`. The `nolos` command reads `[escalation]`
// from `nolos.toml` and runs `main` with it. Nobody types a status, an amount, a destination or
// an identity: evidence is named by reference, the destination is policy, and the person is who
// the host authenticates.
import { resolve as resolvePath } from "node:path";
import { pathToFileURL } from "node:url";

import type { EscalationQueue } from "./resolution.js";
import { EvidenceKind, parsePolicy, ResolutionOutcome, ResolutionPolicy, ResolutionRefused, Resolved } from "./resolution.js";

/** What a host module gives the command. */
export interface EscalationHost {
  readonly queue: EscalationQueue;
  /** Who is running the command, as the host authenticates them: the approver recorded. */
  identity(): Promise<string>;
  /** Releases the host's connections, if any. */
  close?(): Promise<void>;
}

/**
 * What the host module exports, as `escalations` or as its default: given the policy of
 * `nolos.toml`, the queue over the host's ledger, rails and statements.
 */
export type EscalationHostFactory = (policy: ResolutionPolicy) => EscalationHost | Promise<EscalationHost>;

/** Where the command writes, and its environment. */
export interface CliIo {
  out(text: string): void;
  err(text: string): void;
  readonly env: Readonly<Record<string, string | undefined>>;
}

/** The environment variable that carries `nolos.toml`'s `[escalation]` as JSON. */
export const POLICY_ENV = "NOLOS_ESCALATION_POLICY";

export const USAGE = `usage: nolos escalations <command> --host <module.js> [--json]

commands:
  list [--all]       the open escalations, unattributed records and proposals
                     (--all: the resolved ones too)
  show <id>          one escalation: what it is about, its resolution and its proposals
  resolve <id> --evidence <kind> --ref <reference> --expect <outcome>
                     kinds: final_status, statement_line, never_sent, deposit, internal_origin
                     outcomes: delivered, partially_delivered, refunded, received,
                     not_received, released, attributed, closed
  approve <proposal> a second person approves a proposal

The evidence decides the outcome; --expect states what you expect, and a mismatch is
refused. There is no way to type a status, an amount, a destination or an approver.`;

const KINDS: readonly EvidenceKind[] = ["final_status", "statement_line", "never_sent", "deposit", "internal_origin"];
const OUTCOMES: readonly ResolutionOutcome[] = [
  "delivered",
  "partially_delivered",
  "refunded",
  "received",
  "not_received",
  "released",
  "attributed",
  "closed",
];

const EXIT_OK = 0;
const EXIT_REFUSED = 1;
const EXIT_INTERNAL = 2;

const nodeIo: CliIo = {
  out: (t) => process.stdout.write(`${t}\n`),
  err: (t) => process.stderr.write(`${t}\n`),
  env: process.env,
};

class Usage extends Error {}

interface Args {
  readonly command: string;
  readonly positional: readonly string[];
  readonly flags: ReadonlyMap<string, string | true>;
}

const VALUED = new Set(["--host", "--evidence", "--ref", "--expect"]);
const SWITCHES = new Set(["--json", "--all"]);

function parse(argv: readonly string[]): Args {
  const [command, ...rest] = argv;
  if (command === undefined || command === "--help" || command === "-h") {
    throw new Usage("");
  }
  const positional: string[] = [];
  const flags = new Map<string, string | true>();
  for (let i = 0; i < rest.length; i += 1) {
    const a = rest[i] ?? "";
    if (a.startsWith("--")) {
      const [name, inline] = a.includes("=") ? [a.slice(0, a.indexOf("=")), a.slice(a.indexOf("=") + 1)] : [a, undefined];
      if (VALUED.has(name)) {
        const v = inline ?? rest[i + 1];
        if (v === undefined || (inline === undefined && v.startsWith("--"))) {
          throw new Usage(`${name} needs a value`);
        }
        if (inline === undefined) i += 1;
        flags.set(name, v);
      } else if (SWITCHES.has(name) && inline === undefined) {
        flags.set(name, true);
      } else {
        throw new Usage(`unknown option ${name}: nolos escalations never takes a status, amount, destination or approver`);
      }
    } else {
      positional.push(a);
    }
  }
  return { command, positional, flags };
}

function value(args: Args, name: string): string {
  const v = args.flags.get(name);
  if (typeof v !== "string") {
    throw new Usage(`${args.command} needs ${name}`);
  }
  return v;
}

function one(args: Args, what: string): string {
  const [id, ...more] = args.positional;
  if (id === undefined || more.length > 0) {
    throw new Usage(`${args.command} takes one ${what}`);
  }
  return id;
}

/** JSON with bigints as strings; amounts already serialize as minor-unit strings. */
const toJson = (v: unknown): string =>
  JSON.stringify(v, (_, x: unknown) => (typeof x === "bigint" ? x.toString() : x), 2);

async function loadHost(path: string, policy: ResolutionPolicy): Promise<EscalationHost> {
  const mod = (await import(pathToFileURL(resolvePath(path)).href)) as { escalations?: unknown; default?: unknown };
  const factory = mod.escalations ?? mod.default;
  if (typeof factory !== "function") {
    throw new Usage(`${path} exports no \`escalations\` factory (or default export)`);
  }
  const host = (await (factory as EscalationHostFactory)(policy)) as Partial<EscalationHost> | undefined;
  const queue = host?.queue as Partial<EscalationQueue> | undefined;
  if (typeof queue?.resolve !== "function" || typeof host?.identity !== "function") {
    throw new Usage(`${path}'s factory must return { queue: EscalationQueue, identity() }`);
  }
  return host as EscalationHost;
}

function describe(r: Resolved): string {
  if (r.status === "proposed") {
    const p = r.proposal;
    return `proposed ${p.id} for ${p.target}: ${p.outcome} (${p.evidence.kind} ${p.evidence.ref}) by ${p.maker}; a second person must approve it`;
  }
  const x = r.resolution;
  const moved = x.moved === undefined ? "nothing moved" : `${x.moved.toString()} moved`;
  return `resolved ${x.target}: ${x.outcome} (${x.evidence.kind} ${x.evidence.ref}), ${moved}, approved by ${x.approvers.join(" and ")}`;
}

/**
 * Runs `nolos escalations <argv…>`. Exit code 0 when it did what was asked, 1 for a refusal or
 * a usage error (nothing was resolved), 2 when the host or the runtime failed.
 */
export async function main(argv: readonly string[], io: CliIo = nodeIo): Promise<number> {
  let args: Args;
  try {
    args = parse(argv);
    if (!["list", "show", "resolve", "approve"].includes(args.command)) {
      throw new Usage(`unknown command \`${args.command}\``);
    }
  } catch (e) {
    return usage(io, e);
  }
  const policyText = io.env[POLICY_ENV];
  if (policyText === undefined) {
    io.err(`error: ${POLICY_ENV} is not set: run this through \`nolos escalations\`, which reads [escalation] from nolos.toml`);
    return EXIT_REFUSED;
  }
  let host: EscalationHost | undefined;
  try {
    const hostPath = value(args, "--host");
    host = await loadHost(hostPath, parsePolicy(policyText));
    const json = args.flags.get("--json") === true;
    const q = host.queue;
    switch (args.command) {
      case "list": {
        if (args.positional.length > 0) throw new Usage("list takes no arguments");
        const all = args.flags.get("--all") === true;
        const records = await q.list(all ? undefined : "open");
        const proposals = await q.proposals(all ? undefined : "open");
        if (json) {
          io.out(toJson({ escalations: records, proposals }));
        } else {
          for (const r of records) {
            const about = r.refId === null ? "" : ` ${r.refId}`;
            io.out(`${r.id}\t${r.kind}${about}\t${r.status}${r.outcome === undefined ? "" : ` ${r.outcome}`}`);
          }
          for (const p of proposals) {
            io.out(`${p.id}\tproposal for ${p.target}: ${p.outcome}\t${p.status}\tby ${p.maker}`);
          }
          if (records.length === 0 && proposals.length === 0) io.out(all ? "nothing escalated" : "nothing open");
        }
        return EXIT_OK;
      }
      case "show": {
        io.out(toJson(await q.show(one(args, "escalation id"))));
        return EXIT_OK;
      }
      case "resolve": {
        const target = one(args, "escalation id");
        const kind = value(args, "--evidence");
        const expect = value(args, "--expect");
        if (!KINDS.includes(kind as EvidenceKind)) throw new Usage(`unknown evidence kind \`${kind}\``);
        if (!OUTCOMES.includes(expect as ResolutionOutcome)) throw new Usage(`unknown outcome \`${expect}\``);
        const r = await q.resolve({
          target,
          evidence: { kind: kind as EvidenceKind, ref: value(args, "--ref") },
          expect: expect as ResolutionOutcome,
          approver: await host.identity(),
        });
        io.out(json ? toJson(r) : describe(r));
        return EXIT_OK;
      }
      default: {
        const r = await q.approve({ proposal: one(args, "proposal id"), approver: await host.identity() });
        io.out(json ? toJson(r) : describe(r));
        return EXIT_OK;
      }
    }
  } catch (e) {
    if (e instanceof Usage) {
      return usage(io, e);
    }
    if (e instanceof ResolutionRefused) {
      io.err(`refused (${e.code}): ${e.message}`);
      return EXIT_REFUSED;
    }
    io.err(`error: ${e instanceof Error ? e.message : String(e)}`);
    return EXIT_INTERNAL;
  } finally {
    await host?.close?.();
  }
}

function usage(io: CliIo, e: unknown): number {
  const message = e instanceof Error ? e.message : "";
  if (message !== "") {
    io.err(`error: ${message}`);
  }
  io.err(USAGE);
  return message === "" ? EXIT_OK : EXIT_REFUSED;
}
