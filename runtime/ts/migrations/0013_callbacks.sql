-- Callbacks (ADR-0062 D12–D15, ADR-0068): each one the handler accepted, deduped on its binding,
-- key, raw status, reference and the sha256 of its body (D13). Recording one makes the scheduled
-- defer rows of its key due at once, in the same transaction, and a row scheduled later under a
-- key with a recorded callback is due at once (D15). `acted` is set once the lookups it causes
-- are done: an event left unacted by a crash is acted on by the scheduler's next pass.
CREATE TABLE callback_events (
  id             bigserial PRIMARY KEY,
  binding        text NOT NULL,
  key            text NOT NULL,
  status         text NOT NULL,
  reference      text NOT NULL,
  body_hash      text NOT NULL,
  fate           text NOT NULL CHECK (fate IN ('Committed', 'Aborted', 'Unknown')),
  amount         text,
  authenticated  boolean NOT NULL,
  received_at    bigint NOT NULL,
  acted          boolean NOT NULL DEFAULT false,
  UNIQUE (binding, key, status, reference, body_hash)
);

CREATE INDEX callback_events_key ON callback_events (binding, key);
CREATE INDEX callback_events_unacted ON callback_events (id) WHERE NOT acted;
