-- P0 encrypted credentials (interfaces.md v2 §9.4).
--
-- Stores the AES-256-GCM ciphertext (base64) and the master-key version used to
-- produced it, alongside the existing `credential_ref` JSONB. Existing
-- env/vault/k8s rows keep both columns NULL — v1 semantics are unchanged.

ALTER TABLE datasources ADD COLUMN IF NOT EXISTS credential_enc TEXT;
ALTER TABLE datasources ADD COLUMN IF NOT EXISTS key_version INT;
