ALTER TABLE layaway_payments ADD COLUMN batch_id TEXT;
ALTER TABLE layaway_payments ADD COLUMN tendered_cents INTEGER NOT NULL DEFAULT 0;
ALTER TABLE layaway_payments ADD COLUMN change_cents INTEGER NOT NULL DEFAULT 0;

ALTER TABLE layaways ADD COLUMN closed_reason TEXT;
ALTER TABLE layaways ADD COLUMN closed_at TEXT;
ALTER TABLE layaways ADD COLUMN closed_by_cashier_id TEXT;
ALTER TABLE layaways ADD COLUMN closed_by_name TEXT;
ALTER TABLE layaways ADD COLUMN closed_stock_effect TEXT;
ALTER TABLE layaways ADD COLUMN client_phone_snapshot TEXT;

ALTER TABLE layaway_items ADD COLUMN size_snapshot TEXT;
ALTER TABLE layaway_items ADD COLUMN color_snapshot TEXT;

CREATE INDEX IF NOT EXISTS idx_layaway_payments_batch_id ON layaway_payments(batch_id);
CREATE INDEX IF NOT EXISTS idx_layaways_store_status_opened ON layaways(store_id, status, opened_at);
