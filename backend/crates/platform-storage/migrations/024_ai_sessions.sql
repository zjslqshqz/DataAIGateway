-- §57 (interfaces.md): AI session workspace.
-- Additive: no existing table or endpoint changes.

CREATE TABLE ai_sessions (
    id         TEXT PRIMARY KEY,
    tenant_id  TEXT NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    user_id    TEXT NOT NULL,
    title      TEXT NOT NULL DEFAULT '',
    context    JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX ai_sessions_tenant_user ON ai_sessions (tenant_id, user_id, updated_at DESC);

CREATE TABLE ai_messages (
    session_id TEXT NOT NULL REFERENCES ai_sessions(id) ON DELETE CASCADE,
    seq        BIGINT NOT NULL,
    role       TEXT NOT NULL CHECK (role IN ('user','assistant')),
    content    TEXT NOT NULL DEFAULT '',
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (session_id, seq)
);

CREATE TABLE ai_tool_calls (
    session_id     TEXT NOT NULL REFERENCES ai_sessions(id) ON DELETE CASCADE,
    message_seq    BIGINT NOT NULL,
    call_index     INTEGER NOT NULL,
    tool_name      TEXT NOT NULL,
    arguments      JSONB NOT NULL DEFAULT '{}'::jsonb,
    status         TEXT NOT NULL CHECK (status IN ('ok','error','denied')),
    result_excerpt TEXT,
    error          TEXT,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (session_id, message_seq, call_index)
);

CREATE TABLE ai_prompt_templates (
    id            TEXT PRIMARY KEY,
    tenant_id     TEXT NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    name          TEXT NOT NULL,
    system_prompt TEXT NOT NULL,
    version       INTEGER NOT NULL DEFAULT 1,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (tenant_id, name)
);
