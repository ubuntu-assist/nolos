/**
 * A misuse the compiler should have made impossible: a hold in the wrong state, evidence for
 * another hold, money used twice. It is the runtime's internal compiler error (ADR-0034).
 */
export class NolosInternalError extends Error {
  override readonly name = "NolosInternalError";
}

/**
 * A `split` or `split_by` whose parts do not fit. The flow stops, and everything it owns is
 * escalated (ADR-0024 decision 7).
 */
export class SplitFailed extends Error {
  override readonly name = "SplitFailed";
}

/** Throws a {@link NolosInternalError} unless `condition` holds. */
export function invariant(condition: boolean, message: string): asserts condition {
  if (!condition) {
    throw new NolosInternalError(message);
  }
}
