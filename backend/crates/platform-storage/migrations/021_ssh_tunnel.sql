-- SSH tunnel for data sources (interfaces §46.3, frozen 2026-11-10, additive).
--
-- ssh_tunnel      : non-secret jump-host config (host/port/user/auth/host_key_sha256/timeouts)
-- ssh_secret_enc  : AES-256-GCM ciphertext (base64), AAD scope `ssh-secret` (§46.4)
-- ssh_key_version : master-key generation that produced ssh_secret_enc
--
-- NOT VALID keeps the constraint off existing rows (there are none with the new
-- columns) while still guarding every write from here on.
ALTER TABLE datasources ADD COLUMN IF NOT EXISTS ssh_tunnel JSONB;
ALTER TABLE datasources ADD COLUMN IF NOT EXISTS ssh_secret_enc TEXT;
ALTER TABLE datasources ADD COLUMN IF NOT EXISTS ssh_key_version INT;

ALTER TABLE datasources ADD CONSTRAINT datasources_ssh_secret_needs_tunnel
  CHECK (ssh_secret_enc IS NULL OR ssh_tunnel IS NOT NULL) NOT VALID;
