import { invariant } from "./errors.js";

/** The time, in integer milliseconds since the epoch, injectable so tests are deterministic. */
export interface Clock {
  now(): number;
}

/** The real clock. */
export const systemClock: Clock = { now: () => Date.now() };

/** A clock that only moves when told to. */
export class ManualClock implements Clock {
  constructor(private time = 0) {
    invariant(Number.isSafeInteger(time), "time is integer milliseconds");
  }

  now(): number {
    return this.time;
  }

  /** Moves forward by `ms`. */
  advance(ms: number): void {
    invariant(Number.isSafeInteger(ms) && ms >= 0, `cannot move the clock by ${ms}`);
    this.time += ms;
  }
}
