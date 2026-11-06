-- §37 (interfaces.md): named mask policy sets bound to data sources.
CREATE TABLE mask_policies (
    id         TEXT PRIMARY KEY,
    tenant_id  TEXT NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    name       TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (tenant_id, name)
);

CREATE TABLE mask_policy_rules (
    policy_id   TEXT NOT NULL REFERENCES mask_policies(id) ON DELETE CASCADE,
    column_name TEXT NOT NULL,
    strategy    TEXT NOT NULL CHECK (strategy IN ('full','partial','null')),
    PRIMARY KEY (policy_id, column_name)
);

ALTER TABLE datasources ADD COLUMN mask_policy_id TEXT REFERENCES mask_policies(id) ON DELETE RESTRICT;
CREATE INDEX idx_datasources_mask_policy ON datasources(mask_policy_id);
