-- PostgreSQL 16 initial schema for master-server (authoritative multi-store database).

-- 1. Stores & Auth
CREATE TABLE IF NOT EXISTS stores (
    id UUID PRIMARY KEY,
    code TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('master', 'satellite')),
    public_key_hex TEXT,
    api_token_hash TEXT,
    is_active BOOLEAN NOT NULL DEFAULT TRUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE IF NOT EXISTS cashiers (
    id UUID PRIMARY KEY,
    store_id UUID NOT NULL REFERENCES stores(id),
    username TEXT NOT NULL,
    display_name TEXT NOT NULL,
    pin_hash TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('admin', 'cashier')),
    can_authorize_no_receipt_exchange BOOLEAN NOT NULL DEFAULT FALSE,
    is_active BOOLEAN NOT NULL DEFAULT TRUE,
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    UNIQUE (store_id, username)
);

CREATE TABLE IF NOT EXISTS app_settings (
    store_id UUID NOT NULL REFERENCES stores(id),
    key TEXT NOT NULL,
    value_json JSONB NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (store_id, key)
);

-- 2. Shared Catalog
CREATE TABLE IF NOT EXISTS departments (
    id UUID PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    updated_at TIMESTAMPTZ NOT NULL,
    deleted_at TIMESTAMPTZ
);

CREATE TABLE IF NOT EXISTS product_groups (
    id UUID PRIMARY KEY,
    name TEXT NOT NULL,
    department_id UUID REFERENCES departments(id),
    brand TEXT,
    base_description TEXT,
    updated_at TIMESTAMPTZ NOT NULL
);

CREATE TABLE IF NOT EXISTS products (
    id UUID PRIMARY KEY,
    barcode TEXT NOT NULL UNIQUE,
    sku TEXT,
    name TEXT NOT NULL,
    department_id UUID REFERENCES departments(id),
    group_id UUID REFERENCES product_groups(id),
    size TEXT,
    color TEXT,
    cost_cents BIGINT NOT NULL DEFAULT 0,
    price_cents BIGINT NOT NULL DEFAULT 0,
    wholesale_cents BIGINT NOT NULL DEFAULT 0,
    wholesale_min_qty INTEGER NOT NULL DEFAULT 1,
    tracks_inventory BOOLEAN NOT NULL DEFAULT TRUE,
    min_stock INTEGER NOT NULL DEFAULT 0,
    price_updated_at TIMESTAMPTZ NOT NULL,
    price_updated_by_store_id UUID NOT NULL REFERENCES stores(id),
    is_active BOOLEAN NOT NULL DEFAULT TRUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_products_name ON products(name);
CREATE INDEX IF NOT EXISTS idx_products_group_id ON products(group_id);
CREATE INDEX IF NOT EXISTS idx_products_department_id ON products(department_id);

CREATE TABLE IF NOT EXISTS price_change_audit (
    id UUID PRIMARY KEY,
    product_id UUID NOT NULL REFERENCES products(id),
    old_price_cents BIGINT NOT NULL,
    new_price_cents BIGINT NOT NULL,
    old_wholesale_cents BIGINT NOT NULL,
    new_wholesale_cents BIGINT NOT NULL,
    changed_by_store_id UUID NOT NULL REFERENCES stores(id),
    changed_by_cashier_id UUID REFERENCES cashiers(id),
    changed_at TIMESTAMPTZ NOT NULL,
    event_id UUID NOT NULL UNIQUE
);

CREATE INDEX IF NOT EXISTS idx_price_audit_product ON price_change_audit(product_id, changed_at);

CREATE TABLE IF NOT EXISTS promotions (
    id UUID PRIMARY KEY,
    name TEXT NOT NULL,
    promo_type TEXT NOT NULL,
    discount_bps INTEGER NOT NULL DEFAULT 0,
    discount_cents BIGINT NOT NULL DEFAULT 0,
    department_id UUID REFERENCES departments(id),
    product_id UUID REFERENCES products(id),
    min_qty INTEGER NOT NULL DEFAULT 1,
    starts_at TIMESTAMPTZ,
    ends_at TIMESTAMPTZ,
    is_active BOOLEAN NOT NULL DEFAULT TRUE,
    updated_at TIMESTAMPTZ NOT NULL
);

-- 3. Per-Store Inventory
CREATE TABLE IF NOT EXISTS store_inventory (
    store_id UUID NOT NULL REFERENCES stores(id),
    product_id UUID NOT NULL REFERENCES products(id),
    quantity BIGINT NOT NULL DEFAULT 0,
    min_stock INTEGER NOT NULL DEFAULT 0,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (store_id, product_id)
);

CREATE TABLE IF NOT EXISTS inventory_movements (
    id UUID PRIMARY KEY,
    event_id UUID NOT NULL UNIQUE,
    store_id UUID NOT NULL REFERENCES stores(id),
    product_id UUID NOT NULL REFERENCES products(id),
    delta BIGINT NOT NULL,
    reason TEXT NOT NULL CHECK (reason IN ('sale', 'exchange_in', 'exchange_out', 'layaway_complete', 'layaway_cancelled', 'master_adjustment')),
    reference_id UUID,
    authorized_by_store_id UUID NOT NULL REFERENCES stores(id),
    cashier_id UUID REFERENCES cashiers(id),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_inv_movements_store_prod ON inventory_movements(store_id, product_id, created_at);

-- 4. Layaways (Apartados)
CREATE TABLE IF NOT EXISTS clients (
    id UUID PRIMARY KEY,
    store_id UUID NOT NULL REFERENCES stores(id),
    full_name TEXT NOT NULL,
    phone TEXT,
    address TEXT,
    notes TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_clients_store_name ON clients(store_id, full_name);

CREATE TABLE IF NOT EXISTS layaways (
    id UUID PRIMARY KEY,
    store_id UUID NOT NULL REFERENCES stores(id),
    client_id UUID REFERENCES clients(id) ON DELETE SET NULL,
    client_name_snapshot TEXT NOT NULL,
    ticket_number TEXT,
    status TEXT NOT NULL CHECK (status IN ('open', 'paid', 'cancelled')),
    total_cents BIGINT NOT NULL,
    paid_cents BIGINT NOT NULL DEFAULT 0,
    remaining_cents BIGINT NOT NULL,
    stock_already_deducted BOOLEAN NOT NULL DEFAULT FALSE,
    cashier_id UUID REFERENCES cashiers(id),
    opened_at TIMESTAMPTZ NOT NULL,
    paid_at TIMESTAMPTZ,
    is_readonly_archive BOOLEAN NOT NULL DEFAULT FALSE,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_layaways_store_status ON layaways(store_id, status, opened_at);
CREATE INDEX IF NOT EXISTS idx_layaways_client ON layaways(client_id, status);

CREATE TABLE IF NOT EXISTS layaway_items (
    id UUID PRIMARY KEY,
    layaway_id UUID NOT NULL REFERENCES layaways(id) ON DELETE CASCADE,
    product_id UUID NOT NULL REFERENCES products(id),
    barcode_snapshot TEXT NOT NULL,
    product_name_snapshot TEXT NOT NULL,
    quantity BIGINT NOT NULL CHECK (quantity > 0),
    unit_price_cents BIGINT NOT NULL,
    line_total_cents BIGINT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_layaway_items_product ON layaway_items(product_id);

CREATE TABLE IF NOT EXISTS layaway_payments (
    id UUID PRIMARY KEY,
    layaway_id UUID NOT NULL REFERENCES layaways(id) ON DELETE CASCADE,
    store_id UUID NOT NULL REFERENCES stores(id),
    amount_cents BIGINT NOT NULL CHECK (amount_cents > 0),
    payment_method TEXT NOT NULL,
    reference TEXT,
    cashier_id UUID REFERENCES cashiers(id),
    paid_at TIMESTAMPTZ NOT NULL
);

-- 5. Sales & Exchanges
CREATE TABLE IF NOT EXISTS sales_tickets (
    id UUID PRIMARY KEY,
    store_id UUID NOT NULL REFERENCES stores(id),
    ticket_number TEXT NOT NULL,
    cashier_id UUID REFERENCES cashiers(id),
    subtotal_cents BIGINT NOT NULL,
    discount_cents BIGINT NOT NULL DEFAULT 0,
    total_cents BIGINT NOT NULL,
    status TEXT NOT NULL DEFAULT 'completed' CHECK (status IN ('completed', 'voided')),
    is_readonly_archive BOOLEAN NOT NULL DEFAULT FALSE,
    sold_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (store_id, ticket_number)
);

CREATE INDEX IF NOT EXISTS idx_sales_tickets_store_sold ON sales_tickets(store_id, sold_at);

CREATE TABLE IF NOT EXISTS sales_ticket_items (
    id UUID PRIMARY KEY,
    ticket_id UUID NOT NULL REFERENCES sales_tickets(id) ON DELETE CASCADE,
    product_id UUID NOT NULL REFERENCES products(id),
    barcode_snapshot TEXT NOT NULL,
    product_name_snapshot TEXT NOT NULL,
    quantity BIGINT NOT NULL CHECK (quantity > 0),
    unit_price_cents BIGINT NOT NULL,
    discount_cents BIGINT NOT NULL DEFAULT 0,
    line_total_cents BIGINT NOT NULL,
    used_wholesale BOOLEAN NOT NULL DEFAULT FALSE
);

CREATE TABLE IF NOT EXISTS sales_mixed_payments (
    id UUID PRIMARY KEY,
    ticket_id UUID NOT NULL REFERENCES sales_tickets(id) ON DELETE CASCADE,
    payment_method TEXT NOT NULL CHECK (payment_method IN ('cash', 'card', 'transfer', 'voucher', 'credit_applied')),
    amount_cents BIGINT NOT NULL,
    tendered_cents BIGINT NOT NULL DEFAULT 0,
    change_cents BIGINT NOT NULL DEFAULT 0,
    reference TEXT
);

CREATE TABLE IF NOT EXISTS exchanges (
    id UUID PRIMARY KEY,
    store_id UUID NOT NULL REFERENCES stores(id),
    original_ticket_id UUID REFERENCES sales_tickets(id),
    new_ticket_id UUID REFERENCES sales_tickets(id),
    no_receipt BOOLEAN NOT NULL DEFAULT FALSE,
    pin_authorized_by TEXT,
    returned_total_cents BIGINT NOT NULL,
    replacement_total_cents BIGINT NOT NULL,
    settlement_type TEXT NOT NULL CHECK (settlement_type IN ('charge_diff', 'even_waived_credit', 'applied_to_extra_item')),
    difference_cents BIGINT NOT NULL,
    cashier_id UUID REFERENCES cashiers(id),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE IF NOT EXISTS exchange_returned_items (
    id UUID PRIMARY KEY,
    exchange_id UUID NOT NULL REFERENCES exchanges(id) ON DELETE CASCADE,
    product_id UUID NOT NULL REFERENCES products(id),
    barcode_snapshot TEXT NOT NULL,
    product_name_snapshot TEXT NOT NULL,
    quantity BIGINT NOT NULL CHECK (quantity > 0),
    unit_price_cents BIGINT NOT NULL,
    line_total_cents BIGINT NOT NULL
);

-- 6. Cortes & Cash Movements
CREATE TABLE IF NOT EXISTS cortes (
    id UUID PRIMARY KEY,
    store_id UUID NOT NULL REFERENCES stores(id),
    cashier_id UUID REFERENCES cashiers(id),
    opened_at TIMESTAMPTZ NOT NULL,
    closed_at TIMESTAMPTZ,
    opening_cash_cents BIGINT NOT NULL DEFAULT 0,
    cash_sales_cents BIGINT NOT NULL DEFAULT 0,
    card_sales_cents BIGINT NOT NULL DEFAULT 0,
    other_sales_cents BIGINT NOT NULL DEFAULT 0,
    layaway_payments_cents BIGINT NOT NULL DEFAULT 0,
    cash_in_cents BIGINT NOT NULL DEFAULT 0,
    cash_out_cents BIGINT NOT NULL DEFAULT 0,
    expected_cash_cents BIGINT NOT NULL DEFAULT 0,
    counted_cash_cents BIGINT NOT NULL DEFAULT 0,
    difference_cents BIGINT NOT NULL DEFAULT 0,
    is_readonly_archive BOOLEAN NOT NULL DEFAULT FALSE,
    notes TEXT
);

CREATE TABLE IF NOT EXISTS cash_movements (
    id UUID PRIMARY KEY,
    store_id UUID NOT NULL REFERENCES stores(id),
    corte_id UUID REFERENCES cortes(id),
    movement_type TEXT NOT NULL CHECK (movement_type IN ('in', 'out', 'layaway_payment')),
    amount_cents BIGINT NOT NULL CHECK (amount_cents >= 0),
    reason TEXT NOT NULL,
    cashier_id UUID REFERENCES cashiers(id),
    created_at TIMESTAMPTZ NOT NULL
);

-- 7. Sync Plumbing
CREATE TABLE IF NOT EXISTS sync_events (
    server_seq BIGSERIAL PRIMARY KEY,
    event_id UUID NOT NULL UNIQUE,
    origin_store_id UUID NOT NULL REFERENCES stores(id),
    origin_role TEXT NOT NULL CHECK (origin_role IN ('master', 'satellite')),
    event_type TEXT NOT NULL,
    payload_json JSONB NOT NULL,
    occurred_at TIMESTAMPTZ NOT NULL,
    received_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_sync_events_origin ON sync_events(origin_store_id, server_seq);
