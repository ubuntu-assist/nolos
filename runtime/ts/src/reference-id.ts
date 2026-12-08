// The request id a `key_format = uuid_v4` rail sees (ADR-0072 decision 1): a UUID v4 derived from
// our key, so the same key always names the same request, across retries and restarts. Vectors:
// `tests/vectors/reference_id.json`, which the simulator checks too.

import { createHash } from "node:crypto";

/**
 * The UUID v4 for `key`: the first 16 bytes of SHA-256(`"nolos-reference-id"` NUL `key`), with
 * the version nibble 4 and the variant bits `10`, lowercase 8-4-4-4-12.
 */
export function referenceId(key: string): string {
  const b = createHash("sha256").update("nolos-reference-id\0").update(key, "utf8").digest().subarray(0, 16);
  b[6] = ((b[6] ?? 0) & 0x0f) | 0x40;
  b[8] = ((b[8] ?? 0) & 0x3f) | 0x80;
  const h = b.toString("hex");
  return `${h.slice(0, 8)}-${h.slice(8, 12)}-${h.slice(12, 16)}-${h.slice(16, 20)}-${h.slice(20, 32)}`;
}
