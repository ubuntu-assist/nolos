-- A deposit counts only for the collection its idempotency key names (ADR-0049): the key it
-- arrived with is recorded; none means it was never attributed.
ALTER TABLE deposits ADD COLUMN idem_key text;
