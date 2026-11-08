-- Invocations, defers and checkpoints (ADR-0025, ADR-0033, ADR-0035).

CREATE TABLE flows (
  invocation_id  text PRIMARY KEY,
  flow           text NOT NULL,
  args_hash      text NOT NULL,
  state          text NOT NULL CHECK (state IN ('running', 'done', 'aborted')),
  result_json    text,
  created_at     bigint NOT NULL,
  finished_at    bigint,
  CHECK ((state = 'running') = (finished_at IS NULL))
);

-- The outbox of `defer reconcile` (`07` §3).
CREATE TABLE defers (
  id             text PRIMARY KEY,
  invocation_id  text REFERENCES flows (invocation_id),
  defer_id       text NOT NULL,
  state          text NOT NULL CHECK (state IN ('scheduled', 'running', 'done')),
  arm            text CHECK (arm IN ('committed', 'aborted', 'timeout')),
  segment_index  integer NOT NULL DEFAULT 0 CHECK (segment_index >= 0),
  probe_json     text NOT NULL,
  captured_json  text NOT NULL,
  every_ms       bigint NOT NULL CHECK (every_ms > 0),
  next_run_at    bigint NOT NULL,
  until_at       bigint NOT NULL,
  lease_owner    text,
  lease_until    bigint,
  version        integer NOT NULL DEFAULT 0,
  created_at     bigint NOT NULL,
  CHECK ((state = 'scheduled') = (arm IS NULL)),
  CHECK ((state = 'scheduled') = (segment_index = 0)),
  CHECK ((lease_owner IS NULL) = (lease_until IS NULL))
);

CREATE INDEX defers_due ON defers (next_run_at) WHERE state = 'scheduled';

CREATE FUNCTION bump_version() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.version <> OLD.version + 1 THEN
    RAISE EXCEPTION '% % updated without bumping its version', TG_TABLE_NAME, OLD.id;
  END IF;
  RETURN NEW;
END $$;

CREATE TRIGGER defers_version BEFORE UPDATE ON defers
  FOR EACH ROW EXECUTE FUNCTION bump_version();

-- A checkpoint belongs to one flow invocation or one defer arm, and stores its frames (ADR-0033).
CREATE TABLE checkpoints (
  id                 bigserial PRIMARY KEY,
  invocation_id      text REFERENCES flows (invocation_id) ON DELETE CASCADE,
  defer_row          text REFERENCES defers (id) ON DELETE CASCADE,
  segment_index      integer NOT NULL CHECK (segment_index >= 1),
  continuation_json  text NOT NULL,
  owned_json         text NOT NULL,
  binding            text,
  idem_key           text,
  hold_id            text REFERENCES holds (id),
  request_hash       text,
  sent_at            bigint,
  created_at         bigint NOT NULL,
  CHECK (num_nonnulls(invocation_id, defer_row) = 1)
);
