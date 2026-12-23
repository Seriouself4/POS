//! Shared domain models, schemas/migrations, sync protocol, ESC/POS formatting, and store profiles.

pub mod accounts;
pub mod crypto;
pub mod db;
pub mod domain;
#[cfg(feature = "epl")]
pub mod epl;
pub mod escpos;
pub mod fabric_color;
pub mod inventory_report;
pub mod money;
pub mod profile;
pub mod reports;
pub mod search;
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

    #[test]
    fn sqlite_product_label_text_migration_is_idempotent_for_fresh_and_legacy_dbs() {
        // Fresh DB + re-run
        let fresh = Connection::open_in_memory().unwrap();
        crate::db::sqlite::apply_migrations(&fresh).unwrap();
        crate::db::sqlite::apply_migrations(&fresh).unwrap();
        let has_col: bool = fresh
            .prepare("PRAGMA table_info(products)")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .any(|name| name.unwrap() == "label_text");
        assert!(has_col);

        // Legacy DB (0001 + 0002 only, without 0003) upgraded in place
        let legacy = Connection::open_in_memory().unwrap();
        legacy
            .execute_batch(crate::db::SQLITE_INITIAL_MIGRATION)
            .unwrap();
        legacy
            .execute_batch(include_str!("../migrations/sqlite/0002_accounts.sql"))
            .unwrap();
        let before: bool = legacy
            .prepare("PRAGMA table_info(products)")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .any(|name| name.unwrap() == "label_text");
        assert!(!before);

        crate::db::sqlite::apply_migrations(&legacy).unwrap();
        let after: bool = legacy
            .prepare("PRAGMA table_info(products)")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .any(|name| name.unwrap() == "label_text");
        assert!(after);
        crate::db::sqlite::apply_migrations(&legacy).unwrap();
    }
}
