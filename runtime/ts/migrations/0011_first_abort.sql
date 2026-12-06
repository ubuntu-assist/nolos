-- A1′ enforced (ADR-0064, P1.2): when a rail with `aborts_final = false` first reported a failure
-- under a key. Written once; its failure is final `abort_final_after` later, and not before.
ALTER TABLE idem_keys ADD COLUMN first_abort_at bigint;
