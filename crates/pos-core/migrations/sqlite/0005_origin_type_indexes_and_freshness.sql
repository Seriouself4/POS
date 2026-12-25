CREATE INDEX IF NOT EXISTS idx_sales_ticket_items_ticket_id ON sales_ticket_items(ticket_id);
CREATE INDEX IF NOT EXISTS idx_sales_ticket_items_product_id ON sales_ticket_items(product_id);
CREATE INDEX IF NOT EXISTS idx_sales_tickets_sold_at ON sales_tickets(sold_at);
CREATE INDEX IF NOT EXISTS idx_layaways_status_paid_at ON layaways(status, paid_at);
