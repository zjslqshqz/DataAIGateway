-- §36 (interfaces.md): free-text data source tags, centrally managed per tenant.
-- Additive: existing rows get an empty tag set.
ALTER TABLE datasources ADD COLUMN tags TEXT[] NOT NULL DEFAULT '{}';
CREATE INDEX idx_datasources_tags ON datasources USING GIN (tags);

CREATE TABLE tenant_tags (
    tenant_id  TEXT NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    name       TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (tenant_id, name)
);
