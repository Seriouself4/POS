-- Private migration evidence must never be replicated as application settings.
CREATE TABLE IF NOT EXISTS legacy_cutover (
    store_id UUID PRIMARY KEY REFERENCES stores(id),
    revision BIGINT NOT NULL CHECK (revision >= 0),
    status TEXT NOT NULL CHECK (status IN ('pending', 'reconciled', 'live')),
    seed_sha256 TEXT CHECK (seed_sha256 ~ '^[0-9a-f]{64}$'),
    evidence JSONB NOT NULL
);
