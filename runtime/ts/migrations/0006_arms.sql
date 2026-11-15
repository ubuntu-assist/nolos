-- Durable segmented flows (ADR-0044): A4 as evidence.
-- When a lookup's "not found" for the key became final (A4): "never sent" evidence, never an abort.
ALTER TABLE idem_keys ADD COLUMN never_received_at bigint;
