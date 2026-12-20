//! Shared domain models, schemas/migrations, sync protocol, ESC/POS formatting, and store profiles.

pub mod accounts;
pub mod crypto;
pub mod db;
pub mod domain;
pub mod escpos;
pub mod money;
pub mod profile;
pub mod reports;
pub mod sync;

pub use money::Money;

/// Returns the crate name for bootstrap diagnostics.
pub fn crate_name() -> &'static str {
    "pos-core"
}

/// Smoke tests for optional database features (such as SQLite initial schema execution).
#[cfg(all(test, feature = "sqlite"))]
mod sqlite_tests {
    use rusqlite::Connection;

    #[test]
    fn sqlite_initial_migration_applies_cleanly() {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::sqlite::apply_migrations(&conn).unwrap();

        let table_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN (
                    'stores', 'cashiers', 'app_settings', 'departments', 'product_groups',
                    'products', 'price_change_audit', 'promotions', 'store_inventory',
                    'inventory_movements', 'clients', 'layaways', 'layaway_items',
                    'layaway_payments', 'sales_tickets', 'sales_ticket_items',
                    'sales_mixed_payments', 'exchanges', 'exchange_returned_items',
                    'cortes', 'cash_movements', 'sync_outbox', 'sync_state'
                )",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(table_count, 23);
    }
}
