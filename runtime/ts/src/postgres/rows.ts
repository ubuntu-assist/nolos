import { NolosInternalError } from "../errors.js";
import type { HoldState } from "../hold.js";

export interface HoldRow {
  id: string;
  kind: "hold" | "collection";
  state: HoldState;
  currency: string;
  scale: number;
  amount: string;
  deposited: string;
  source: string;
  binding: string | null;
  expires_at: string;
}

/** The kind and binding of a raw account id, as `07` §2 has them (ADR-0035). */
export function accountKind(id: string): { kind: string; binding: string | null } {
  const [prefix, rest = null] = id.split(/:(.*)/s);
  switch (prefix) {
    case "wallet":
      return { kind: "wallet", binding: null };
    case "account":
      return { kind: "designated", binding: null };
    case "K":
      return { kind: "collection", binding: rest };
    case "hold":
      return { kind: "hold", binding: null };
    case "outbound":
      return { kind: "outbound", binding: rest };
    case "external":
      return { kind: "external", binding: rest };
    case "desk":
      return { kind: "fx_desk", binding: null };
    case "custody":
    case "suspense":
    case "seed":
      return { kind: prefix, binding: null };
    default:
      throw new NolosInternalError(`unknown account ${id}`);
  }
}

export const HOLD_COLUMNS = `id, kind, state, currency, scale, amount_minor::text AS amount,
  deposited_minor::text AS deposited, source, binding, expires_at::text AS expires_at`;
