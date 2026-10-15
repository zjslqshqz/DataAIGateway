-- Daily quota for tool governance (interfaces.md v2 §10.2, frozen 2026-10-15).
--
-- Adds a per-(tenant, data source, tool) daily call budget to `tool_policies`,
-- plus a per-day counter table. A policy with `daily_quota = NULL` keeps no
-- daily limit, so this migration changes nothing until a budget is set.
--
-- The counter's primary key includes `day`, so each UTC calendar day is a fresh
-- row: a new day resets the count naturally, with no scheduled job or cleanup.

ALTER TABLE tool_policies ADD COLUMN daily_quota INTEGER;

CREATE TABLE tool_usage_daily (
    tenant_id     TEXT   NOT NULL,
    datasource_id TEXT   NOT NULL,
    tool_name     TEXT   NOT NULL,
    day           DATE   NOT NULL,          -- server UTC calendar day
    count         BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (tenant_id, datasource_id, tool_name, day)
);
