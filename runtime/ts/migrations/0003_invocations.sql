-- Invocation leases, and the holds an invocation made (ADR-0040).
ALTER TABLE flows ADD COLUMN lease_owner text;
ALTER TABLE flows ADD COLUMN lease_until bigint;
ALTER TABLE flows ADD CONSTRAINT flows_running_has_lease
  CHECK (state <> 'running' OR (lease_owner IS NOT NULL AND lease_until IS NOT NULL));

-- Every hold or collection a flow made, until a scheduled `defer` takes it over. A retry that
-- finds the flow interrupted escalates those still `Reserved` or `Pending`.
CREATE TABLE flow_holds (
  invocation_id  text NOT NULL REFERENCES flows (invocation_id) ON DELETE CASCADE,
  hold_id        text NOT NULL,
  hold_json      text NOT NULL,
  released       boolean NOT NULL DEFAULT false,
  PRIMARY KEY (invocation_id, hold_id)
);
