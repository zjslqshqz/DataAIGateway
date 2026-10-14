-- Tool governance policies (interfaces.md v2 §10).
--
-- One override row per (tenant, data source, bare tool name). A tool with no row
-- keeps the global `config.mcp.*` defaults, so this migration changes nothing
-- until a policy is actually written.
--
-- `tool_name` is the BARE tool name (`list_tables`, …) — the data source has its
-- own column. Deliberately no foreign keys: a policy row must never block
-- deleting a data source (mirrors `audit_logs`).

CREATE TABLE tool_policies (
    tenant_id        TEXT NOT NULL,
    datasource_id    TEXT NOT NULL,
    tool_name        TEXT NOT NULL,
    enabled          BOOLEAN NOT NULL DEFAULT TRUE,
    max_rows         INTEGER,
    timeout_secs     INTEGER,
    max_bytes        BIGINT,
    confirm_required BOOLEAN NOT NULL DEFAULT FALSE,
    qps              INTEGER,
    updated_at       TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (tenant_id, datasource_id, tool_name)
);

CREATE INDEX idx_tool_policies_tenant ON tool_policies(tenant_id, datasource_id);
