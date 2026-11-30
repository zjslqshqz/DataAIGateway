-- §51 (interfaces.md): TOTP two-step login.
-- Additive: existing users keep totp_enabled = FALSE and log in unchanged.
ALTER TABLE users ADD COLUMN IF NOT EXISTS totp_secret_enc TEXT;
ALTER TABLE users ADD COLUMN IF NOT EXISTS totp_pending_at TIMESTAMPTZ;
ALTER TABLE users ADD COLUMN IF NOT EXISTS totp_enabled BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE users ADD COLUMN IF NOT EXISTS totp_last_step BIGINT;

-- NOT VALID: existing rows are not scanned; the app applies the same rule.
ALTER TABLE users ADD CONSTRAINT users_totp_secret_when_enabled
  CHECK (NOT totp_enabled OR totp_secret_enc IS NOT NULL) NOT VALID;
