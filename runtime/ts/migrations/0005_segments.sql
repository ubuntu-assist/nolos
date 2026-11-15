-- Atomic segments (ADR-0043): the code a run started with, one checkpoint per run, the outbox.
ALTER TABLE flows ADD COLUMN ir_hash text;
CREATE UNIQUE INDEX checkpoints_one_per_invocation ON checkpoints (invocation_id)
  WHERE invocation_id IS NOT NULL;

-- SMS written by a segment, sent after it commits, once per (invocation, segment, index).
CREATE TABLE outbox (
  invocation_id  text NOT NULL REFERENCES flows (invocation_id) ON DELETE CASCADE,
  segment_n      integer NOT NULL CHECK (segment_n >= 0),
  idx            integer NOT NULL CHECK (idx >= 0),
  recipient      text NOT NULL,
  body           text NOT NULL,
  sent_at        bigint,
  PRIMARY KEY (invocation_id, segment_n, idx)
);
