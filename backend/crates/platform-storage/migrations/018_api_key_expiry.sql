-- §38 (interfaces.md): optional hard expiry for agent API keys.
ALTER TABLE api_keys ADD COLUMN expires_at TIMESTAMPTZ;
