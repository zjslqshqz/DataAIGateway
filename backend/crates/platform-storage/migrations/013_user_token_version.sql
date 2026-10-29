-- A3 (interfaces.md §23): per-user token generation for immediate revocation.
-- Additive; default 0 keeps every existing token valid across the upgrade.
ALTER TABLE users ADD COLUMN token_version INTEGER NOT NULL DEFAULT 0;
