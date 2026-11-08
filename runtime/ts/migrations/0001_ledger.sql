-- Accounts, double-entry, holds, deposits, suspense, escalations and the journal (ADR-0035).
-- Money is numeric(40, 0): at least 128 bits of minor units (`01` §3). Times are epoch
-- milliseconds from the runtime's Clock, never the database's now().

CREATE SEQUENCE ids;

CREATE TABLE accounts (
  id          text PRIMARY KEY,
  kind        text NOT NULL CHECK (kind IN ('wallet', 'designated', 'collection', 'suspense',
                                            'fx_desk', 'custody', 'hold', 'outbound',
                                            'external', 'seed')),
  binding     text,
  created_at  bigint NOT NULL,
  CHECK ((binding IS NOT NULL) = (kind IN ('collection', 'outbound', 'external')))
);

-- One row per account and currency. Only accounts outside the ledger may go negative.
CREATE TABLE balances (
  account_id  text NOT NULL REFERENCES accounts (id),
  currency    char(3) NOT NULL,
  minor       numeric(40, 0) NOT NULL DEFAULT 0,
  outside     boolean NOT NULL,
  PRIMARY KEY (account_id, currency),
  CHECK (outside OR minor >= 0)
);

CREATE TABLE transactions (
  id          bigserial PRIMARY KEY,
  created_at  bigint NOT NULL
);

CREATE TABLE entries (
  id          bigserial PRIMARY KEY,
  tx_id       bigint NOT NULL REFERENCES transactions (id),
  account_id  text NOT NULL REFERENCES accounts (id),
  currency    char(3) NOT NULL,
  delta       numeric(40, 0) NOT NULL CHECK (delta <> 0)
);

CREATE FUNCTION append_only() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  RAISE EXCEPTION '% is append-only', TG_TABLE_NAME;
END $$;

CREATE TRIGGER entries_append_only BEFORE UPDATE OR DELETE ON entries
  FOR EACH ROW EXECUTE FUNCTION append_only();

-- Each entry moves its account's balance. The row is created at zero, then updated, because
-- Postgres checks a CHECK on the row an INSERT proposes before it resolves ON CONFLICT: a debit
-- proposed as a new row would fail even when the existing balance covers it.
CREATE FUNCTION apply_entry() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  INSERT INTO balances (account_id, currency, minor, outside)
  SELECT NEW.account_id, NEW.currency, 0, kind IN ('outbound', 'external', 'seed')
  FROM accounts WHERE id = NEW.account_id
  ON CONFLICT (account_id, currency) DO NOTHING;
  UPDATE balances SET minor = minor + NEW.delta
  WHERE account_id = NEW.account_id AND currency = NEW.currency;
  RETURN NEW;
END $$;

CREATE TRIGGER entries_apply AFTER INSERT ON entries
  FOR EACH ROW EXECUTE FUNCTION apply_entry();

-- Conservation: at commit, every transaction sums to zero in every currency.
CREATE FUNCTION check_balanced() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF (SELECT sum(delta) FROM entries
      WHERE tx_id = NEW.tx_id AND currency = NEW.currency) <> 0 THEN
    RAISE EXCEPTION 'transaction % does not balance in %', NEW.tx_id, NEW.currency;
  END IF;
  RETURN NULL;
END $$;

CREATE CONSTRAINT TRIGGER entries_balanced AFTER INSERT ON entries
  DEFERRABLE INITIALLY DEFERRED
  FOR EACH ROW EXECUTE FUNCTION check_balanced();

CREATE TABLE holds (
  id               text PRIMARY KEY,
  seq              bigint NOT NULL UNIQUE,
  kind             text NOT NULL CHECK (kind IN ('hold', 'collection')),
  state            text NOT NULL CHECK (state IN ('Reserved', 'Pending', 'Posted', 'Voided',
                                                  'Captured', 'Escalated', 'Expired', 'Split')),
  currency         char(3) NOT NULL,
  scale            smallint NOT NULL CHECK (scale BETWEEN 0 AND 6),
  amount_minor     numeric(40, 0) NOT NULL CHECK (amount_minor >= 0),
  deposited_minor  numeric(40, 0) NOT NULL DEFAULT 0,
  source           text NOT NULL,
  binding          text,
  idem_key         text,
  request_hash     text,
  parent_id        text REFERENCES holds (id),
  expires_at       bigint NOT NULL,
  version          integer NOT NULL DEFAULT 0,
  CHECK (deposited_minor >= 0 AND deposited_minor <= amount_minor),
  CHECK (kind = 'collection' OR deposited_minor = 0),
  CHECK (kind = 'hold' OR binding IS NOT NULL),
  -- Write-ahead (ADR-0024): a hold sent to a rail names the binding and key it was sent with.
  CHECK (state NOT IN ('Pending', 'Posted') OR (binding IS NOT NULL AND idem_key IS NOT NULL))
);

-- The typestate of `03` §5, and optimistic concurrency: every update bumps the version.
CREATE FUNCTION hold_transition() RETURNS trigger LANGUAGE plpgsql AS $$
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
       ('Pending', 'Posted'), ('Pending', 'Voided'), ('Pending', 'Escalated')) THEN
    RAISE EXCEPTION 'hold %: % to % is not a transition', OLD.id, OLD.state, NEW.state;
  END IF;
  RETURN NEW;
END $$;

CREATE TRIGGER holds_transition BEFORE UPDATE ON holds
  FOR EACH ROW EXECUTE FUNCTION hold_transition();

-- A key binds to one hold (ADR-0024, ADR-0025).
CREATE TABLE idem_keys (
  binding        text NOT NULL,
  key            text NOT NULL,
  hold_id        text NOT NULL REFERENCES holds (id),
  request_hash   text NOT NULL,
  response_json  text,
  created_at     bigint NOT NULL,
  PRIMARY KEY (binding, key)
);

-- Only deposits credit a collection account (ADR-0025).
CREATE TABLE deposits (
  id                bigserial PRIMARY KEY,
  binding           text NOT NULL,
  rail_ref          text NOT NULL,
  currency          char(3) NOT NULL,
  amount_minor      numeric(40, 0) NOT NULL CHECK (amount_minor > 0),
  hold_id           text REFERENCES holds (id),
  attributed_minor  numeric(40, 0) NOT NULL,
  received_at       bigint NOT NULL,
  UNIQUE (binding, rail_ref),
  CHECK (attributed_minor >= 0 AND attributed_minor <= amount_minor)
);

CREATE TABLE unattributed (
  id            bigserial PRIMARY KEY,
  binding       text NOT NULL,
  currency      char(3) NOT NULL,
  amount_minor  numeric(40, 0) NOT NULL CHECK (amount_minor > 0),
  deposit_id    bigint REFERENCES deposits (id),
  rail_ref      text NOT NULL,
  destination   text,
  status        text NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'released'))
);

CREATE TABLE escalations (
  id             text PRIMARY KEY,
  kind           text NOT NULL CHECK (kind IN ('hold', 'collection', 'suspense', 'probe',
                                               'exception')),
  ref_id         text,
  payload_json   text NOT NULL,
  status         text NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'resolved')),
  evidence_kind  text CHECK (evidence_kind IN ('final_status', 'statement_line', 'deposit',
                                               'never_sent', 'internal_origin')),
  evidence_ref   text,
  approver_1     text,
  approver_2     text,
  created_at     bigint NOT NULL,
  resolved_at    bigint,
  -- One resolution per deposit or statement line (ADR-0025).
  UNIQUE (evidence_kind, evidence_ref),
  CHECK (approver_2 IS NULL OR approver_2 <> approver_1),
  CHECK ((status = 'resolved') = (resolved_at IS NOT NULL))
);

-- One record per escalation of money, released in full (ADR-0025).
CREATE TABLE suspense (
  id             bigserial PRIMARY KEY,
  currency       char(3) NOT NULL,
  amount_minor   numeric(40, 0) NOT NULL CHECK (amount_minor > 0),
  origin_tx_id   bigint NOT NULL REFERENCES transactions (id),
  escalation_id  text NOT NULL REFERENCES escalations (id),
  destination    text,
  status         text NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'released'))
);

CREATE TABLE journal (
  seq           bigint PRIMARY KEY CHECK (seq >= 0),
  prev_hash     char(64) NOT NULL,
  hash          char(64) NOT NULL UNIQUE,
  kind          text NOT NULL,
  payload_json  text NOT NULL,
  created_at    bigint NOT NULL
);

CREATE TRIGGER journal_append_only BEFORE UPDATE OR DELETE ON journal
  FOR EACH ROW EXECUTE FUNCTION append_only();
