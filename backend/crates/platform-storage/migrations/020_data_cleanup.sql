-- §5.4.2 / §16.1 (2026-11-09): one-time cleanup of derived column masks.
-- `column_masks` has no foreign key to `datasources` (014), so a source
-- deleted before this fix left its masks behind. Masks without a source are
-- unreachable, and keeping them would make a re-created source inherit them.
DELETE FROM column_masks AS cm
WHERE NOT EXISTS (
    SELECT 1
    FROM datasources AS d
    WHERE d.id = cm.datasource_id
      AND d.tenant_id = cm.tenant_id
);
