-- Durable segmented flows (ADR-0044): A4 as evidence.
-- When a lookup's "not found" for the key became final (A4): "never sent" evidence, never an abort.
ALTER TABLE idem_keys ADD COLUMN never_received_at bigint;

-- Arms as segments (ADR-0044 decision 2): the code an arm started with, the fallback's end, one
-- checkpoint per running arm, and the holds an arm makes.
ALTER TABLE defers ADD COLUMN ir_hash text;
ALTER TABLE defers ADD COLUMN interrupted boolean NOT NULL DEFAULT false;
ALTER TABLE defers ADD CONSTRAINT defers_interrupted_is_done CHECK (NOT interrupted OR state = 'done');
CREATE UNIQUE INDEX checkpoints_one_per_defer ON checkpoints (defer_row)
  WHERE defer_row IS NOT NULL;
CREATE TABLE defer_holds (
  defer_row  text NOT NULL REFERENCES defers (id) ON DELETE CASCADE,
  hold_id    text NOT NULL,
  hold_json  text NOT NULL,
  released   boolean NOT NULL DEFAULT false,
  PRIMARY KEY (defer_row, hold_id)
);

-- The outbox has exactly one owner per notification, an invocation or a defer row
-- (ADR-0044 decision 4).
ALTER TABLE outbox ADD COLUMN defer_row text REFERENCES defers (id) ON DELETE CASCADE;
ALTER TABLE outbox DROP CONSTRAINT outbox_pkey;
ALTER TABLE outbox ALTER COLUMN invocation_id DROP NOT NULL;
ALTER TABLE outbox ADD CONSTRAINT outbox_one_owner CHECK (num_nonnulls(invocation_id, defer_row) = 1);
CREATE UNIQUE INDEX outbox_per_invocation ON outbox (invocation_id, segment_n, idx)
  WHERE invocation_id IS NOT NULL;
CREATE UNIQUE INDEX outbox_per_defer ON outbox (defer_row, segment_n, idx)
  WHERE defer_row IS NOT NULL;
