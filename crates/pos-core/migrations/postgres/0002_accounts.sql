CREATE TABLE IF NOT EXISTS cashier_accounts(
 id UUID PRIMARY KEY, username TEXT NOT NULL, password_hash TEXT NOT NULL,
 grants TEXT[] NOT NULL, enabled BOOLEAN NOT NULL, version BIGINT NOT NULL DEFAULT 1
);
CREATE UNIQUE INDEX IF NOT EXISTS cashier_username ON cashier_accounts(lower(username));
CREATE TABLE IF NOT EXISTS cashier_sessions(
 token_hash TEXT PRIMARY KEY, event_key TEXT NOT NULL UNIQUE, account_id UUID NOT NULL REFERENCES cashier_accounts,
 store_id UUID NOT NULL REFERENCES stores, version BIGINT NOT NULL, issued_at TIMESTAMPTZ NOT NULL DEFAULT now(),
 refreshed_at TIMESTAMPTZ NOT NULL DEFAULT now(), expires_at TIMESTAMPTZ NOT NULL, logged_out TIMESTAMPTZ
);
CREATE TABLE IF NOT EXISTS cashier_audit(
 id BIGSERIAL PRIMARY KEY, actor_id UUID, store_id UUID, action TEXT NOT NULL, target_id UUID, at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE IF NOT EXISTS disputed_events(
 event_id UUID PRIMARY KEY, store_id UUID NOT NULL, claimed_actor UUID, payload JSONB NOT NULL,
 reason TEXT NOT NULL, origin_role TEXT, occurred_at TIMESTAMPTZ, grant_version BIGINT,
 received_at TIMESTAMPTZ NOT NULL DEFAULT now(), resolved_by UUID, resolution TEXT, resolved_at TIMESTAMPTZ
);
ALTER TABLE disputed_events ADD COLUMN IF NOT EXISTS origin_role TEXT;
ALTER TABLE disputed_events ADD COLUMN IF NOT EXISTS occurred_at TIMESTAMPTZ;
ALTER TABLE disputed_events ADD COLUMN IF NOT EXISTS grant_version BIGINT;
ALTER TABLE inventory_movements DROP CONSTRAINT IF EXISTS inventory_movements_reason_check;
ALTER TABLE inventory_movements ADD CONSTRAINT inventory_movements_reason_check CHECK (reason IN ('sale', 'exchange_in', 'exchange_out', 'layaway_complete', 'layaway_cancelled', 'master_adjustment'));
ALTER TABLE sync_events ADD COLUMN IF NOT EXISTS actor_id UUID;
ALTER TABLE sync_events ADD COLUMN IF NOT EXISTS grant_version BIGINT;
