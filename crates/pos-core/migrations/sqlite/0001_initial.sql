-- SQLite initial schema for pos-desktop (per-store offline-first database, WAL mode).
PRAGMA foreign_keys = ON;

-- 1. Stores & Auth
CREATE TABLE IF NOT EXISTS stores (
    id TEXT PRIMARY KEY,
    code TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('master', 'satellite')),
    public_key_hex TEXT,
    is_active INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS cashiers (
    id TEXT PRIMARY KEY,
    store_id TEXT NOT NULL REFERENCES stores(id),
    username TEXT NOT NULL,
    display_name TEXT NOT NULL,
    pin_hash TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('admin', 'cashier')),
    can_authorize_no_receipt_exchange INTEGER NOT NULL DEFAULT 0,
    is_active INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (store_id, username)
);

CREATE TABLE IF NOT EXISTS app_settings (
    store_id TEXT NOT NULL REFERENCES stores(id),
    key TEXT NOT NULL,
    value_json TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (store_id, key)
);

-- 2. Shared Catalog
CREATE TABLE IF NOT EXISTS departments (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    updated_at TEXT NOT NULL,
    deleted_at TEXT
);

CREATE TABLE IF NOT EXISTS product_groups (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    department_id TEXT REFERENCES departments(id),
    brand TEXT,
    base_description TEXT,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS products (
    id TEXT PRIMARY KEY,
    barcode TEXT NOT NULL UNIQUE,
    sku TEXT,
    name TEXT NOT NULL,
    department_id TEXT REFERENCES departments(id),
    group_id TEXT REFERENCES product_groups(id),
    size TEXT,
    color TEXT,
    cost_cents INTEGER NOT NULL DEFAULT 0,
    price_cents INTEGER NOT NULL DEFAULT 0,
    wholesale_cents INTEGER NOT NULL DEFAULT 0,
    wholesale_min_qty INTEGER NOT NULL DEFAULT 1,
    tracks_inventory INTEGER NOT NULL DEFAULT 1,
    min_stock INTEGER NOT NULL DEFAULT 0,
    price_updated_at TEXT NOT NULL,
    price_updated_by_store_id TEXT NOT NULL REFERENCES stores(id),
    is_active INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_products_name ON products(name);
CREATE INDEX IF NOT EXISTS idx_products_group_id ON products(group_id);
CREATE INDEX IF NOT EXISTS idx_products_department_id ON products(department_id);

CREATE TABLE IF NOT EXISTS price_change_audit (
    id TEXT PRIMARY KEY,
    product_id TEXT NOT NULL REFERENCES products(id),
    old_price_cents INTEGER NOT NULL,
    new_price_cents INTEGER NOT NULL,
    old_wholesale_cents INTEGER NOT NULL,
    new_wholesale_cents INTEGER NOT NULL,
    changed_by_store_id TEXT NOT NULL REFERENCES stores(id),
    changed_by_cashier_id TEXT REFERENCES cashiers(id),
    changed_at TEXT NOT NULL,
    event_id TEXT NOT NULL UNIQUE
);

CREATE INDEX IF NOT EXISTS idx_price_audit_product ON price_change_audit(product_id, changed_at);

CREATE TABLE IF NOT EXISTS promotions (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    promo_type TEXT NOT NULL,
    discount_bps INTEGER NOT NULL DEFAULT 0,
    discount_cents INTEGER NOT NULL DEFAULT 0,
    department_id TEXT REFERENCES departments(id),
    product_id TEXT REFERENCES products(id),
    min_qty INTEGER NOT NULL DEFAULT 1,
    starts_at TEXT,
    ends_at TEXT,
    is_active INTEGER NOT NULL DEFAULT 1,
    updated_at TEXT NOT NULL
);

-- 3. Per-Store Inventory
CREATE TABLE IF NOT EXISTS store_inventory (
    store_id TEXT NOT NULL REFERENCES stores(id),
    product_id TEXT NOT NULL REFERENCES products(id),
    quantity INTEGER NOT NULL DEFAULT 0,
    min_stock INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (store_id, product_id)
);

CREATE TABLE IF NOT EXISTS inventory_movements (
    id TEXT PRIMARY KEY,
    event_id TEXT NOT NULL UNIQUE,
    store_id TEXT NOT NULL REFERENCES stores(id),
    product_id TEXT NOT NULL REFERENCES products(id),
    delta INTEGER NOT NULL,
    reason TEXT NOT NULL CHECK (reason IN ('sale', 'exchange_in', 'exchange_out', 'layaway_complete', 'layaway_cancelled', 'master_adjustment')),
    reference_id TEXT,
    authorized_by_store_id TEXT NOT NULL REFERENCES stores(id),
    cashier_id TEXT REFERENCES cashiers(id),
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_inv_movements_store_prod ON inventory_movements(store_id, product_id, created_at);

-- 4. Layaways (Apartados)
CREATE TABLE IF NOT EXISTS clients (
    id TEXT PRIMARY KEY,
    store_id TEXT NOT NULL REFERENCES stores(id),
    full_name TEXT NOT NULL,
    phone TEXT,
    address TEXT,
    notes TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_clients_store_name ON clients(store_id, full_name);

CREATE TABLE IF NOT EXISTS layaways (
    id TEXT PRIMARY KEY,
    store_id TEXT NOT NULL REFERENCES stores(id),
    client_id TEXT REFERENCES clients(id) ON DELETE SET NULL,
    client_name_snapshot TEXT NOT NULL,
    ticket_number TEXT,
    status TEXT NOT NULL CHECK (status IN ('open', 'paid', 'cancelled')),
    total_cents INTEGER NOT NULL,
    paid_cents INTEGER NOT NULL DEFAULT 0,
    remaining_cents INTEGER NOT NULL,
    stock_already_deducted INTEGER NOT NULL DEFAULT 0,
    cashier_id TEXT REFERENCES cashiers(id),
    opened_at TEXT NOT NULL,
    paid_at TEXT,
    is_readonly_archive INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_layaways_store_status ON layaways(store_id, status, opened_at);
CREATE INDEX IF NOT EXISTS idx_layaways_client ON layaways(client_id, status);

CREATE TABLE IF NOT EXISTS layaway_items (
    id TEXT PRIMARY KEY,
    layaway_id TEXT NOT NULL REFERENCES layaways(id) ON DELETE CASCADE,
    product_id TEXT NOT NULL REFERENCES products(id),
    barcode_snapshot TEXT NOT NULL,
    product_name_snapshot TEXT NOT NULL,
    quantity INTEGER NOT NULL CHECK (quantity > 0),
    unit_price_cents INTEGER NOT NULL,
    line_total_cents INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_layaway_items_product ON layaway_items(product_id);

CREATE TABLE IF NOT EXISTS layaway_payments (
    id TEXT PRIMARY KEY,
    layaway_id TEXT NOT NULL REFERENCES layaways(id) ON DELETE CASCADE,
    store_id TEXT NOT NULL REFERENCES stores(id),
    amount_cents INTEGER NOT NULL CHECK (amount_cents > 0),
    payment_method TEXT NOT NULL,
    reference TEXT,
    cashier_id TEXT REFERENCES cashiers(id),
    paid_at TEXT NOT NULL
);

-- 5. Sales & Exchanges
CREATE TABLE IF NOT EXISTS sales_tickets (
    id TEXT PRIMARY KEY,
    store_id TEXT NOT NULL REFERENCES stores(id),
    ticket_number TEXT NOT NULL,
    cashier_id TEXT REFERENCES cashiers(id),
    subtotal_cents INTEGER NOT NULL,
    discount_cents INTEGER NOT NULL DEFAULT 0,
    total_cents INTEGER NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('completed', 'voided')),
    is_readonly_archive INTEGER NOT NULL DEFAULT 0,
    sold_at TEXT NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE (store_id, ticket_number)
);

CREATE INDEX IF NOT EXISTS idx_sales_tickets_store_sold ON sales_tickets(store_id, sold_at);

CREATE TABLE IF NOT EXISTS sales_ticket_items (
    id TEXT PRIMARY KEY,
    ticket_id TEXT NOT NULL REFERENCES sales_tickets(id) ON DELETE CASCADE,
    product_id TEXT NOT NULL REFERENCES products(id),
    barcode_snapshot TEXT NOT NULL,
    product_name_snapshot TEXT NOT NULL,
    quantity INTEGER NOT NULL CHECK (quantity > 0),
    unit_price_cents INTEGER NOT NULL,
    discount_cents INTEGER NOT NULL DEFAULT 0,
    line_total_cents INTEGER NOT NULL,
    used_wholesale INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS sales_mixed_payments (
    id TEXT PRIMARY KEY,
    ticket_id TEXT NOT NULL REFERENCES sales_tickets(id) ON DELETE CASCADE,
    payment_method TEXT NOT NULL CHECK (payment_method IN ('cash', 'card', 'transfer', 'voucher', 'credit_applied')),
    amount_cents INTEGER NOT NULL,
    tendered_cents INTEGER NOT NULL DEFAULT 0,
    change_cents INTEGER NOT NULL DEFAULT 0,
    reference TEXT
);

CREATE TABLE IF NOT EXISTS exchanges (
    id TEXT PRIMARY KEY,
    store_id TEXT NOT NULL REFERENCES stores(id),
    original_ticket_id TEXT REFERENCES sales_tickets(id),
    new_ticket_id TEXT REFERENCES sales_tickets(id),
    no_receipt INTEGER NOT NULL DEFAULT 0,
    pin_authorized_by TEXT,
    returned_total_cents INTEGER NOT NULL,
    replacement_total_cents INTEGER NOT NULL,
    settlement_type TEXT NOT NULL CHECK (settlement_type IN ('charge_diff', 'even_waived_credit', 'applied_to_extra_item')),
    difference_cents INTEGER NOT NULL,
    cashier_id TEXT REFERENCES cashiers(id),
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS exchange_returned_items (
    id TEXT PRIMARY KEY,
    exchange_id TEXT NOT NULL REFERENCES exchanges(id) ON DELETE CASCADE,
    product_id TEXT NOT NULL REFERENCES products(id),
    barcode_snapshot TEXT NOT NULL,
    product_name_snapshot TEXT NOT NULL,
    quantity INTEGER NOT NULL CHECK (quantity > 0),
    unit_price_cents INTEGER NOT NULL,
    line_total_cents INTEGER NOT NULL
);

-- 6. Cortes & Cash Movements
CREATE TABLE IF NOT EXISTS cortes (
    id TEXT PRIMARY KEY,
    store_id TEXT NOT NULL REFERENCES stores(id),
    cashier_id TEXT REFERENCES cashiers(id),
    opened_at TEXT NOT NULL,
    closed_at TEXT,
    opening_cash_cents INTEGER NOT NULL DEFAULT 0,
    cash_sales_cents INTEGER NOT NULL DEFAULT 0,
    card_sales_cents INTEGER NOT NULL DEFAULT 0,
    other_sales_cents INTEGER NOT NULL DEFAULT 0,
    layaway_payments_cents INTEGER NOT NULL DEFAULT 0,
    cash_in_cents INTEGER NOT NULL DEFAULT 0,
    cash_out_cents INTEGER NOT NULL DEFAULT 0,
    expected_cash_cents INTEGER NOT NULL DEFAULT 0,
    counted_cash_cents INTEGER NOT NULL DEFAULT 0,
    difference_cents INTEGER NOT NULL DEFAULT 0,
    is_readonly_archive INTEGER NOT NULL DEFAULT 0,
    notes TEXT
);

CREATE TABLE IF NOT EXISTS cash_movements (
    id TEXT PRIMARY KEY,
    store_id TEXT NOT NULL REFERENCES stores(id),
    corte_id TEXT REFERENCES cortes(id),
    movement_type TEXT NOT NULL CHECK (movement_type IN ('in', 'out', 'layaway_payment')),
    amount_cents INTEGER NOT NULL CHECK (amount_cents >= 0),
    reason TEXT NOT NULL,
    cashier_id TEXT REFERENCES cashiers(id),
    created_at TEXT NOT NULL
);

-- 7. Sync Plumbing
CREATE TABLE IF NOT EXISTS sync_outbox (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    event_id TEXT NOT NULL UNIQUE,
    event_type TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    sent_at TEXT,
    acked_at TEXT,
    retry_count INTEGER NOT NULL DEFAULT 0,
    last_error TEXT
);

CREATE INDEX IF NOT EXISTS idx_sync_outbox_pending ON sync_outbox(acked_at, seq);

CREATE TABLE IF NOT EXISTS sync_state (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
