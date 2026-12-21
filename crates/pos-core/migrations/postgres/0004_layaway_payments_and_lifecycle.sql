ALTER TABLE layaway_payments ADD COLUMN IF NOT EXISTS batch_id UUID;
ALTER TABLE layaway_payments ADD COLUMN IF NOT EXISTS tendered_cents BIGINT NOT NULL DEFAULT 0;
ALTER TABLE layaway_payments ADD COLUMN IF NOT EXISTS change_cents BIGINT NOT NULL DEFAULT 0;

ALTER TABLE layaways ADD COLUMN IF NOT EXISTS closed_reason TEXT;
ALTER TABLE layaways ADD COLUMN IF NOT EXISTS closed_at TIMESTAMPTZ;
ALTER TABLE layaways ADD COLUMN IF NOT EXISTS closed_by_cashier_id UUID;
ALTER TABLE layaways ADD COLUMN IF NOT EXISTS closed_by_name TEXT;
ALTER TABLE layaways ADD COLUMN IF NOT EXISTS closed_stock_effect TEXT;
ALTER TABLE layaways ADD COLUMN IF NOT EXISTS client_phone_snapshot TEXT;

ALTER TABLE layaway_items ADD COLUMN IF NOT EXISTS size_snapshot TEXT;
ALTER TABLE layaway_items ADD COLUMN IF NOT EXISTS color_snapshot TEXT;

CREATE INDEX IF NOT EXISTS idx_layaway_payments_batch_id ON layaway_payments(batch_id);
CREATE INDEX IF NOT EXISTS idx_layaways_store_status_opened ON layaways(store_id, status, opened_at);
