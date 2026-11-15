-- A defer whose hold was escalated before its arm ran ends without running it (ADR-0040).
ALTER TABLE defers ADD COLUMN refused boolean NOT NULL DEFAULT false;
ALTER TABLE defers DROP CONSTRAINT defers_check1;
ALTER TABLE defers ADD CONSTRAINT defers_segment_or_refused
  CHECK (((state = 'scheduled') = (segment_index = 0) AND NOT refused)
         OR (state = 'done' AND refused AND segment_index = 0));
