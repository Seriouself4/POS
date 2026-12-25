//! Shared domain models, schemas/migrations, sync protocol, ESC/POS formatting, and store profiles.

pub mod accounts;
pub mod catalog_normalize;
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

    #[test]
    fn sqlite_0005_adds_columns_indexes_and_runs_idempotent_backfill() {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::sqlite::apply_migrations(&conn).unwrap();

        let has_col = |table: &str, col: &str| {
            conn.prepare(&format!("PRAGMA table_info({table})"))
                .unwrap()
                .query_map([], |row| row.get::<_, String>(1))
                .unwrap()
                .any(|name| name.unwrap() == col)
        };
        assert!(has_col("departments", "origin_type"));
        assert!(has_col("products", "origin_type"));
        assert!(has_col("stores", "last_sync_at"));

        let has_idx = |table: &str, idx: &str| {
            conn.prepare(&format!("PRAGMA index_list({table})"))
                .unwrap()
                .query_map([], |row| row.get::<_, String>(1))
                .unwrap()
                .any(|name| name.unwrap() == idx)
        };
        assert!(has_idx("sales_ticket_items", "idx_sales_ticket_items_ticket_id"));
        assert!(has_idx("sales_ticket_items", "idx_sales_ticket_items_product_id"));
        assert!(has_idx("sales_tickets", "idx_sales_tickets_sold_at"));
        assert!(has_idx("layaways", "idx_layaways_status_paid_at"));

        // Sentinel not set on empty DB, so populating legacy rows + re-running migrates them.
        conn.execute(
            "INSERT INTO stores (id, code, name, role, created_at, updated_at)
             VALUES ('s1', 'BL', 'Blanco', 'master', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO departments (id, name, updated_at) VALUES
             ('d1', 'CAB BOM', '2026-01-01T00:00:00Z'),
             ('d2', 'BOMBACHO', '2026-01-01T00:00:00Z'),
             ('d3', 'GENERAL', '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO product_groups (id, name, department_id, updated_at)
             VALUES ('g1', 'Bombachos', 'd2', '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO promotions (id, name, promo_type, department_id, updated_at)
             VALUES ('pm1', 'Promo Bomb', 'percent', 'd2', '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO products (id, barcode, name, department_id, price_updated_at, price_updated_by_store_id, origin_type, created_at, updated_at) VALUES
             ('p1', '1001', 'cab bomb stone 34', 'd2', '2026-01-01T00:00:00Z', 's1', NULL, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
             ('p2', '1002', 'Bastillas Vestidos', 'd3', '2026-01-01T00:00:00Z', 's1', NULL, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
             ('p3', '1003', 'Am Cinto Bordado Vaquero', 'd3', '2026-01-01T00:00:00Z', 's1', 'manufactured', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();

        crate::db::sqlite::apply_migrations(&conn).unwrap();

        // Duplicate BOMBACHO merged into Caballero > Bombacho
        let bom_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM departments WHERE name = 'Caballero > Bombacho'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(bom_count, 1);
        let group_dept_name: String = conn
            .query_row(
                "SELECT d.name FROM product_groups g JOIN departments d ON d.id = g.department_id WHERE g.id = 'g1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(group_dept_name, "Caballero > Bombacho");
        let promo_dept_name: String = conn
            .query_row(
                "SELECT d.name FROM promotions pm JOIN departments d ON d.id = pm.department_id WHERE pm.id = 'pm1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(promo_dept_name, "Caballero > Bombacho");

        // p1 normalized and reassigned to Caballero > Bombacho
        let (p1_name, p1_dept, p1_origin): (String, String, Option<String>) = conn
            .query_row(
                "SELECT p.name, d.name, p.origin_type FROM products p JOIN departments d ON d.id = p.department_id WHERE p.id = 'p1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(p1_name, "Stone Bombacho 34");
        assert_eq!(p1_dept, "Caballero > Bombacho");
        assert_eq!(p1_origin, None);

        // p2 classified as Servicios > Bastillas with service origin
        let (p2_dept, p2_dept_origin): (String, String) = conn
            .query_row(
                "SELECT d.name, d.origin_type FROM products p JOIN departments d ON d.id = p.department_id WHERE p.id = 'p2'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(p2_dept, "Servicios > Bastillas");
        assert_eq!(p2_dept_origin, "service");

        // p3 explicit non-null origin_type preserved
        let (p3_dept, p3_dept_origin, p3_origin): (String, String, Option<String>) = conn
            .query_row(
                "SELECT d.name, d.origin_type, p.origin_type FROM products p JOIN departments d ON d.id = p.department_id WHERE p.id = 'p3'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(p3_dept, "Reventa > Cintos");
        assert_eq!(p3_dept_origin, "resale");
        assert_eq!(p3_origin.as_deref(), Some("manufactured"));

        // Re-running is a no-op (sentinel already recorded)
        let sentinel: String = conn
            .query_row(
                "SELECT value FROM sync_state WHERE key = 'catalog_norm_v1_applied'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(sentinel, "1");
        conn.execute(
            "UPDATE products SET name = 'Custom Manual Override' WHERE id = 'p1'",
            [],
        )
        .unwrap();
        crate::db::sqlite::apply_migrations(&conn).unwrap();
        let p1_after: String = conn
            .query_row("SELECT name FROM products WHERE id = 'p1'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(p1_after, "Custom Manual Override");
    }
}
