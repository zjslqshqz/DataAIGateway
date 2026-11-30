-- §54 (interfaces.md): deterministic data-source documentation.
-- Additive: no existing table or endpoint changes.

CREATE TABLE datasource_doc_revisions (
    id                 TEXT PRIMARY KEY,
    tenant_id          TEXT NOT NULL,
    datasource_id      TEXT NOT NULL REFERENCES datasources(id) ON DELETE CASCADE,
    status             TEXT NOT NULL CHECK (status IN ('generating','draft','published','archived','failed')),
    source_fingerprint TEXT NOT NULL,
    overview_md        TEXT NOT NULL DEFAULT '',
    table_count        INTEGER NOT NULL DEFAULT 0,
    truncated          BOOLEAN NOT NULL DEFAULT FALSE,
    generator          TEXT NOT NULL CHECK (generator IN ('deterministic','ai')),
    model              TEXT,
    prompt_version     TEXT,
    error              TEXT,
    created_by         TEXT,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    published_at       TIMESTAMPTZ,
    published_by       TEXT
);

CREATE INDEX datasource_doc_revisions_lookup
    ON datasource_doc_revisions (tenant_id, datasource_id, created_at DESC);

-- One published revision per source; publish archives the previous one in the
-- same transaction.
CREATE UNIQUE INDEX datasource_doc_one_published
    ON datasource_doc_revisions (tenant_id, datasource_id)
    WHERE status = 'published';

-- One generation per source; duplicate POST /docs/generate maps to 409.
CREATE UNIQUE INDEX datasource_doc_one_generating
    ON datasource_doc_revisions (tenant_id, datasource_id)
    WHERE status = 'generating';

CREATE TABLE datasource_doc_tables (
    revision_id TEXT NOT NULL REFERENCES datasource_doc_revisions(id) ON DELETE CASCADE,
    schema_name TEXT NOT NULL,
    table_name  TEXT NOT NULL,
    table_type  TEXT,
    summary     TEXT NOT NULL DEFAULT '',
    content_md  TEXT NOT NULL,
    PRIMARY KEY (revision_id, schema_name, table_name)
);
