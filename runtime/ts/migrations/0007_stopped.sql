-- A failed split stops a defer arm (ADR-0048): its row ends `done` and `stopped`.
ALTER TABLE defers ADD COLUMN stopped boolean NOT NULL DEFAULT false;
ALTER TABLE defers ADD CONSTRAINT defers_stopped_is_done CHECK (NOT stopped OR state = 'done');
