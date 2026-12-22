//! Embedded SQL schema migrations and optional database helpers.

/// Initial SQLite schema for per-store offline-first POS databases.
pub const SQLITE_INITIAL_MIGRATION: &str = include_str!("../migrations/sqlite/0001_initial.sql");

/// Initial PostgreSQL 16 schema for the authoritative Master server database.
pub const POSTGRES_INITIAL_MIGRATION: &str =
    include_str!("../migrations/postgres/0001_initial.sql");

#[cfg(feature = "sqlite")]
pub mod sqlite {
    use rusqlite::Connection;

    use super::SQLITE_INITIAL_MIGRATION;

    /// Applies the initial SQLite schema and enables foreign-key enforcement.
    pub fn apply_migrations(conn: &Connection) -> Result<(), rusqlite::Error> {
        tracing::debug!("Applying SQLite initial migration");
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        conn.execute_batch(SQLITE_INITIAL_MIGRATION)?;
        conn.execute_batch(include_str!("../migrations/sqlite/0002_accounts.sql"))?;
        conn.execute_batch("CREATE TABLE IF NOT EXISTS legacy_scan_aliases (
            barcode TEXT PRIMARY KEY, product_id TEXT NOT NULL REFERENCES products(id) ON DELETE CASCADE
        );")?;
        let mut stmt = conn.prepare("PRAGMA table_info(sync_outbox)")?;
        let existing_cols: std::collections::HashSet<String> = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<Result<_, _>>()?;
        drop(stmt);
        for (col, ty) in [
            ("actor_id", "TEXT"),
            ("grant_version", "INTEGER"),
            ("auth_json", "TEXT"),
        ] {
            if !existing_cols.contains(col) {
                conn.execute_batch(&format!(
                    "ALTER TABLE sync_outbox ADD COLUMN {col} {ty};"
                ))?;
            }
        }
        let mut prod_stmt = conn.prepare("PRAGMA table_info(products)")?;
        let product_cols: std::collections::HashSet<String> = prod_stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<Result<_, _>>()?;
        drop(prod_stmt);
        if !product_cols.contains("label_text") {
            conn.execute_batch(include_str!(
                "../migrations/sqlite/0003_product_label_text.sql"
            ))?;
        }
        ensure_columns(
            conn,
            "layaway_payments",
            &[
                ("batch_id", "TEXT"),
                ("tendered_cents", "INTEGER NOT NULL DEFAULT 0"),
                ("change_cents", "INTEGER NOT NULL DEFAULT 0"),
            ],
        )?;
        ensure_columns(
            conn,
            "layaways",
            &[
                ("closed_reason", "TEXT"),
                ("closed_at", "TEXT"),
                ("closed_by_cashier_id", "TEXT"),
                ("closed_by_name", "TEXT"),
                ("closed_stock_effect", "TEXT"),
                ("client_phone_snapshot", "TEXT"),
            ],
        )?;
        ensure_columns(
            conn,
            "layaway_items",
            &[("size_snapshot", "TEXT"), ("color_snapshot", "TEXT")],
        )?;
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_layaway_payments_batch_id ON layaway_payments(batch_id);
             CREATE INDEX IF NOT EXISTS idx_layaways_store_status_opened ON layaways(store_id, status, opened_at);",
        )?;
        Ok(())
    }

    fn ensure_columns(
        conn: &Connection,
        table: &str,
        columns: &[(&str, &str)],
    ) -> Result<(), rusqlite::Error> {
        let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let existing_cols: std::collections::HashSet<String> = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<Result<_, _>>()?;
        drop(stmt);
        for (col, def) in columns {
            if !existing_cols.contains(*col) {
                conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {col} {def};"))?;
            }
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use std::collections::HashSet;

        use super::*;

        fn table_columns(conn: &Connection, table: &str) -> HashSet<String> {
            let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})")).unwrap();
            stmt.query_map([], |row| row.get::<_, String>(1))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        }

        fn table_indexes(conn: &Connection, table: &str) -> HashSet<String> {
            let mut stmt = conn.prepare(&format!("PRAGMA index_list({table})")).unwrap();
            stmt.query_map([], |row| row.get::<_, String>(1))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        }

        #[test]
        fn apply_migrations_is_idempotent_and_adds_layaway_columns_and_indexes() {
            let conn = Connection::open_in_memory().unwrap();
            apply_migrations(&conn).unwrap();
            apply_migrations(&conn).unwrap();

            let payment_cols = table_columns(&conn, "layaway_payments");
            for col in ["batch_id", "tendered_cents", "change_cents"] {
                assert!(payment_cols.contains(col), "missing layaway_payments.{col}");
            }

            let layaway_cols = table_columns(&conn, "layaways");
            for col in [
                "closed_reason",
                "closed_at",
                "closed_by_cashier_id",
                "closed_by_name",
                "closed_stock_effect",
                "client_phone_snapshot",
            ] {
                assert!(layaway_cols.contains(col), "missing layaways.{col}");
            }

            let item_cols = table_columns(&conn, "layaway_items");
            for col in ["size_snapshot", "color_snapshot"] {
                assert!(item_cols.contains(col), "missing layaway_items.{col}");
            }

            assert!(table_indexes(&conn, "layaway_payments")
                .contains("idx_layaway_payments_batch_id"));
            assert!(table_indexes(&conn, "layaways")
                .contains("idx_layaways_store_status_opened"));
        }
    }
}

#[cfg(feature = "postgres")]
pub mod postgres {
    use sqlx::PgPool;

    use super::POSTGRES_INITIAL_MIGRATION;

    /// Applies the initial PostgreSQL schema statements using `sqlx::raw_sql`.
    pub async fn apply_migrations(pool: &PgPool) -> Result<(), sqlx::Error> {
        tracing::debug!("Applying PostgreSQL initial migration");
        sqlx::raw_sql(POSTGRES_INITIAL_MIGRATION)
            .execute(pool)
            .await?;
        sqlx::raw_sql(include_str!("../migrations/postgres/0002_accounts.sql")).execute(pool).await?;
        sqlx::raw_sql(include_str!(
            "../migrations/postgres/0003_product_label_text.sql"
        ))
        .execute(pool)
        .await?;
        sqlx::raw_sql(include_str!(
            "../migrations/postgres/0004_layaway_payments_and_lifecycle.sql"
        ))
        .execute(pool)
        .await?;
        Ok(())
    }
}
