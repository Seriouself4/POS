-- Private enrollment data. Only the operator CLI can issue or replace a grant.
-- expires_at governs unclaimed codes (code_hash IS NOT NULL) only; once claimed,
-- claimed_at is recorded and the bound device may resume download/activate past expires_at.
CREATE TABLE IF NOT EXISTS device_pairing (
    store_id UUID PRIMARY KEY REFERENCES legacy_cutover(store_id),
    revision BIGINT NOT NULL,
    digest TEXT NOT NULL,
    seed_path TEXT NOT NULL,
    credential_path TEXT NOT NULL,
    session_id TEXT UNIQUE NOT NULL,
    code_hash TEXT,
    claimed_at TIMESTAMPTZ,
    expires_at TIMESTAMPTZ NOT NULL,
    failures INTEGER NOT NULL DEFAULT 0,
    activated BOOLEAN NOT NULL DEFAULT FALSE
);
