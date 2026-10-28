-- D2 (interfaces.md §19.4 #1): failure reason for error/denied/rejected rows.
-- Additive only: no backfill, no index change. `ok` rows keep NULL.
ALTER TABLE audit_logs ADD COLUMN IF NOT EXISTS error_reason TEXT NULL;
