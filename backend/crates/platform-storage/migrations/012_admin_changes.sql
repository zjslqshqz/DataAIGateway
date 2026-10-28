-- A1 (interfaces.md §22): append-only log of admin (permission-changing) writes.
-- Additive only; no foreign keys (same rationale as audit_logs / role_grants).
CREATE TABLE admin_changes (
    id BIGSERIAL PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    actor_user_id TEXT,
    actor_role TEXT NOT NULL,
    action TEXT NOT NULL,
    target TEXT,
    before JSONB,
    after JSONB,
    reversible BOOLEAN NOT NULL DEFAULT FALSE,
    rolled_back_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX idx_admin_changes_tenant_time ON admin_changes(tenant_id, created_at DESC, id DESC);
