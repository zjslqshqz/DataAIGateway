-- E2 30a (interfaces.md §30): time-boxed read-only cross-tenant support access.
-- Additive: a row is only a *window*, never a credential — the caller keeps their
-- own JWT and sends X-Support-Session. Expiry needs no job: validity is
-- `revoked_at IS NULL AND expires_at > NOW()`.
CREATE TABLE support_sessions (
    id            TEXT PRIMARY KEY,
    actor_user_id TEXT NOT NULL,
    actor_tenant  TEXT NOT NULL,
    target_tenant TEXT NOT NULL,
    reason        TEXT NOT NULL,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    expires_at    TIMESTAMPTZ NOT NULL,
    revoked_at    TIMESTAMPTZ
);

CREATE INDEX idx_support_sessions_actor ON support_sessions(actor_user_id, created_at DESC);
