-- Pages (ADR-0065): a rail contradiction's page to the pilot owner is written to the outbox in the
-- transaction that opens its exception, and sent after commit under `page:<escalation id>`, which
-- the pager dedupes on. Its owner is the exception: one page each.
ALTER TABLE outbox ADD COLUMN escalation_id text REFERENCES escalations (id);
ALTER TABLE outbox DROP CONSTRAINT outbox_one_owner;
ALTER TABLE outbox ADD CONSTRAINT outbox_one_owner
  CHECK (num_nonnulls(invocation_id, defer_row, escalation_id) = 1);
CREATE UNIQUE INDEX outbox_per_escalation ON outbox (escalation_id) WHERE escalation_id IS NOT NULL;
