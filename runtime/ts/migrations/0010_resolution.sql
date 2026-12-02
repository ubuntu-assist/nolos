-- Resolving escalations (ADR-0058): a person closes an escalation with evidence. A hold leaves
-- `Escalated` only for `Delivered`, `Refunded` or `Resolved`, and nothing leaves those.
ALTER TABLE holds DROP CONSTRAINT holds_state_check;
ALTER TABLE holds ADD CONSTRAINT holds_state_check CHECK (state IN (
  'Reserved', 'Pending', 'Posted', 'Voided', 'Captured', 'Escalated', 'Expired', 'Split',
  'Delivered', 'Refunded', 'Resolved'));

CREATE OR REPLACE FUNCTION hold_transition() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.version <> OLD.version + 1 THEN
    RAISE EXCEPTION 'hold % updated without bumping its version', OLD.id;
  END IF;
  IF NEW.kind <> OLD.kind OR NEW.currency <> OLD.currency OR NEW.scale <> OLD.scale
     OR NEW.amount_minor <> OLD.amount_minor OR NEW.seq <> OLD.seq THEN
    RAISE EXCEPTION 'hold % changed what it holds', OLD.id;
  END IF;
  IF NEW.state <> OLD.state AND (OLD.state, NEW.state) NOT IN (
       ('Reserved', 'Pending'), ('Reserved', 'Voided'), ('Reserved', 'Captured'),
       ('Reserved', 'Expired'), ('Reserved', 'Split'), ('Reserved', 'Escalated'),
       ('Pending', 'Posted'), ('Pending', 'Voided'), ('Pending', 'Escalated'),
       ('Escalated', 'Delivered'), ('Escalated', 'Refunded'), ('Escalated', 'Resolved')) THEN
    RAISE EXCEPTION 'hold %: % to % is not a transition', OLD.id, OLD.state, NEW.state;
  END IF;
  RETURN NEW;
END $$;

ALTER TABLE escalations ADD COLUMN outcome text;
ALTER TABLE escalations ADD COLUMN evidence_json text;
ALTER TABLE unattributed ADD COLUMN created_at bigint;

-- One resolution per piece of evidence, and per escalation or unattributed record (the `Rf` of
-- λ-Nolos): a closing that moves nothing records its reference prefixed with its target.
CREATE TABLE resolutions (
  evidence_kind  text NOT NULL CHECK (evidence_kind IN ('final_status', 'statement_line',
                                                       'deposit', 'never_sent',
                                                       'internal_origin')),
  evidence_ref   text NOT NULL,
  target         text NOT NULL UNIQUE,
  outcome        text NOT NULL CHECK (outcome IN ('delivered', 'partially_delivered',
                                                 'refunded', 'received', 'not_received',
                                                 'released', 'attributed', 'closed')),
  evidence_json  text NOT NULL,
  currency       char(3),
  moved_minor    numeric(40, 0),
  approver_1     text NOT NULL,
  approver_2     text,
  resolved_at    bigint NOT NULL,
  PRIMARY KEY (evidence_kind, evidence_ref),
  CHECK (approver_2 IS NULL OR approver_2 <> approver_1),
  CHECK ((currency IS NULL) = (moved_minor IS NULL))
);

-- Maker-checker: above `second_approver_above`, `resolve` stores a proposal and moves nothing.
CREATE TABLE escalation_proposals (
  id             text PRIMARY KEY,
  target         text NOT NULL,
  outcome        text NOT NULL,
  evidence_kind  text NOT NULL,
  evidence_ref   text NOT NULL,
  maker          text NOT NULL,
  checker        text,
  status         text NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'approved')),
  created_at     bigint NOT NULL,
  CHECK (checker IS NULL OR checker <> maker),
  CHECK ((status = 'approved') = (checker IS NOT NULL))
);

-- At most one open proposal per target.
CREATE UNIQUE INDEX escalation_proposals_open ON escalation_proposals (target)
  WHERE status = 'open';
