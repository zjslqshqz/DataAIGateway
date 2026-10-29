-- B4 (interfaces.md §25): per-column masking policies.
-- Additive; matching is by column name (result sets carry no table provenance).
CREATE TABLE column_masks (
    tenant_id     TEXT NOT NULL,
    datasource_id TEXT NOT NULL,
    column_name   TEXT NOT NULL,
    strategy      TEXT NOT NULL CHECK (strategy IN ('full','partial','null')),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (tenant_id, datasource_id, column_name)
);
