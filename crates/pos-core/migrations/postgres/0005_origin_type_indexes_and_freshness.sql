ALTER TABLE departments ADD COLUMN IF NOT EXISTS origin_type TEXT NOT NULL DEFAULT 'manufactured' CHECK (origin_type IN ('manufactured', 'resale', 'service'));
ALTER TABLE products ADD COLUMN IF NOT EXISTS origin_type TEXT CHECK (origin_type IS NULL OR origin_type IN ('manufactured', 'resale', 'service'));
ALTER TABLE stores ADD COLUMN IF NOT EXISTS last_sync_at TIMESTAMPTZ;

CREATE INDEX IF NOT EXISTS idx_sales_ticket_items_ticket_id ON sales_ticket_items(ticket_id);
CREATE INDEX IF NOT EXISTS idx_sales_ticket_items_product_id ON sales_ticket_items(product_id);
CREATE INDEX IF NOT EXISTS idx_sales_tickets_sold_at ON sales_tickets(sold_at);
CREATE INDEX IF NOT EXISTS idx_layaways_status_paid_at ON layaways(status, paid_at);
