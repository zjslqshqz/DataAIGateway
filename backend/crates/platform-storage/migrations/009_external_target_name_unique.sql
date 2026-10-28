-- Global uniqueness for external MCP target names (interfaces.md §18.3, frozen 2026-10-28).
--
-- A target name is the tool-name prefix (`<target>_<tool>`) and therefore lives
-- in the same namespace as `datasources.id`. Two rows with the same name make
-- routing ambiguous: `McpRouter::dispatch` resolves a target string to the
-- *first* backend that reports it, so duplicate names can route one tenant's
-- call to another tenant's upstream. The application-level pre-check only
-- exists to return a friendly 409; only the database can stop two concurrent
-- inserts (same tenant or across tenants).
--
-- Existing duplicates are NOT repaired automatically: this migration aborts and
-- keeps every row so an operator can decide which target survives.

DO $$
DECLARE
    dup_names TEXT;
BEGIN
    SELECT string_agg(name, ', ' ORDER BY name)
      INTO dup_names
      FROM (
            SELECT name
              FROM external_mcp_targets
             GROUP BY name
            HAVING count(*) > 1
           ) d;

    IF dup_names IS NOT NULL THEN
        RAISE EXCEPTION
            'migration 009 aborted: duplicate external_mcp_targets.name values [%]; '
            'resolve them manually (no automatic rename/delete), then re-run',
            dup_names;
    END IF;
END $$;

CREATE UNIQUE INDEX uq_external_targets_name ON external_mcp_targets(name);
