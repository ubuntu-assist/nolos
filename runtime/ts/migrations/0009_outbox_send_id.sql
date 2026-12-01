-- Sessions (ADR-0052): an outbox row may carry the id its notifier dedupes on, when it is not the
-- default `inv:<invocation>:<segment>:<index>`. A timed-out session step's screen is written with
-- `ussd:<session id>:<step>:screen`, in its body's final segment.
ALTER TABLE outbox ADD COLUMN send_id text;
