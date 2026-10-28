-- Privileged write tool (interfaces.md §20.2).
-- Off by default: existing data sources keep the read-only guarantee.
ALTER TABLE datasources ADD COLUMN IF NOT EXISTS write_enabled BOOLEAN NOT NULL DEFAULT false;
