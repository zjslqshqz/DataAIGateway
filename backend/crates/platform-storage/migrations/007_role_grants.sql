-- Per-tenant role grants (interfaces.md v2 §11).
--
-- A row *overrides* the built-in role matrix for one (role, kind, target) cell;
-- `allow = false` narrows a role at that single point. With no rows at all the
-- platform behaves exactly as before (§BE-08 matrix), so this migration changes
-- nothing until a grant is actually written.
--
-- Deliberately no foreign keys: grants are tenant-scoped bookkeeping and must
-- never block deleting a data source (mirrors `audit_logs` / `tool_policies`).

CREATE TABLE role_grants (
    tenant_id  TEXT NOT NULL,
    role       TEXT NOT NULL CHECK (role IN ('admin', 'operator', 'viewer')),
    kind       TEXT NOT NULL CHECK (kind IN ('datasource', 'tool', 'operation')),
    target     TEXT NOT NULL,
    allow      BOOLEAN NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (tenant_id, role, kind, target)
);

CREATE INDEX idx_role_grants_tenant ON role_grants(tenant_id, role);
