//! Embedded SQL schema migrations and optional database helpers.

#[cfg(feature = "sqlite")]
pub mod price;

#[cfg(feature = "sqlite")]
mod siblings;
#[cfg(feature = "sqlite")]
pub use siblings::{product_siblings, ProductSiblings, SiblingDetails};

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
        ensure_columns(
            conn,
            "departments",
            &[(
                "origin_type",
                "TEXT NOT NULL DEFAULT 'manufactured' CHECK (origin_type IN ('manufactured', 'resale', 'service'))",
            )],
        )?;
        ensure_columns(
            conn,
            "products",
            &[(
                "origin_type",
                "TEXT CHECK (origin_type IS NULL OR origin_type IN ('manufactured', 'resale', 'service'))",
            )],
        )?;
        ensure_columns(conn, "stores", &[("last_sync_at", "TEXT")])?;
        conn.execute_batch(include_str!(
            "../migrations/sqlite/0005_origin_type_indexes_and_freshness.sql"
        ))?;
        backfill_catalog_normalization_sqlite(conn)?;
        Ok(())
    }

    fn backfill_catalog_normalization_sqlite(conn: &Connection) -> Result<(), rusqlite::Error> {
        use std::collections::HashMap;

        use chrono::Utc;
        use uuid::Uuid;

        use crate::catalog_normalize::{
            canonicalize_department_name, default_origin_for_category, normalize_catalog_item,
        };

        const SENTINEL_KEY: &str = "catalog_norm_v1_applied";

        let already_applied: bool = conn
            .query_row(
                "SELECT 1 FROM sync_state WHERE key = ?1 LIMIT 1",
                [SENTINEL_KEY],
                |_| Ok(true),
            )
            .unwrap_or(false);
        if already_applied {
            return Ok(());
        }

        let prod_count: i64 =
            conn.query_row("SELECT COUNT(*) FROM products", [], |row| row.get(0))?;
        let dept_count: i64 =
            conn.query_row("SELECT COUNT(*) FROM departments", [], |row| row.get(0))?;
        if prod_count == 0 && dept_count == 0 {
            return Ok(());
        }

        let now = Utc::now().to_rfc3339();
        conn.execute_batch("SAVEPOINT catalog_norm_v1;")?;

        let result = (|| -> Result<(), rusqlite::Error> {
            // Load existing departments.
            let mut dept_stmt = conn.prepare("SELECT id, name FROM departments ORDER BY id")?;
            let existing_depts: Vec<(String, String)> = dept_stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<Result<_, _>>()?;
            drop(dept_stmt);

            let mut canonical_ids: HashMap<String, String> = HashMap::new();
            // First pass: preserve exact canonical department names so renames never collide.
            for (id, name) in &existing_depts {
                if let Some(canonical) = canonicalize_department_name(name) {
                    if name == canonical {
                        let origin = default_origin_for_category(canonical).as_str();
                        conn.execute(
                            "UPDATE departments SET origin_type = ?1 WHERE id = ?2",
                            rusqlite::params![origin, id],
                        )?;
                        canonical_ids.insert(canonical.to_string(), id.clone());
                    }
                }
            }

            // Second pass: rename first legacy department per canonical category and merge duplicates.
            for (id, name) in &existing_depts {
                let Some(canonical) = canonicalize_department_name(name) else {
                    continue;
                };
                if name == canonical {
                    continue;
                }
                if let Some(target_id) = canonical_ids.get(canonical).cloned() {
                    if target_id != *id {
                        conn.execute(
                            "UPDATE products SET department_id = ?1 WHERE department_id = ?2",
                            rusqlite::params![target_id, id],
                        )?;
                        conn.execute(
                            "UPDATE product_groups SET department_id = ?1 WHERE department_id = ?2",
                            rusqlite::params![target_id, id],
                        )?;
                        conn.execute(
                            "UPDATE promotions SET department_id = ?1 WHERE department_id = ?2",
                            rusqlite::params![target_id, id],
                        )?;
                        conn.execute("DELETE FROM departments WHERE id = ?1", [id])?;
                    }
                } else {
                    let origin = default_origin_for_category(canonical).as_str();
                    conn.execute(
                        "UPDATE departments SET name = ?1, origin_type = ?2, updated_at = ?3 WHERE id = ?4",
                        rusqlite::params![canonical, origin, now, id],
                    )?;
                    canonical_ids.insert(canonical.to_string(), id.clone());
                }
            }

            // Reload current department id -> name map.
            let mut dept_map_stmt = conn.prepare("SELECT id, name FROM departments")?;
            let dept_names: HashMap<String, String> = dept_map_stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<Result<_, _>>()?;
            drop(dept_map_stmt);
            for (id, name) in &dept_names {
                canonical_ids.entry(name.clone()).or_insert_with(|| id.clone());
            }

            // Reclassify and normalize products without overwriting explicit non-null products.origin_type.
            let mut prod_stmt = conn.prepare(
                "SELECT id, name, department_id, color, size FROM products",
            )?;
            let products: Vec<(String, String, Option<String>, Option<String>, Option<String>)> =
                prod_stmt
                    .query_map([], |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                        ))
                    })?
                    .collect::<Result<_, _>>()?;
            drop(prod_stmt);

            for (prod_id, raw_name, dept_id, raw_color, raw_size) in products {
                let raw_dept = dept_id.as_deref().and_then(|id| dept_names.get(id).map(String::as_str));
                let norm = normalize_catalog_item(
                    &raw_name,
                    raw_dept,
                    raw_color.as_deref(),
                    raw_size.as_deref(),
                );

                let target_dept_id = if let Some(existing_id) = canonical_ids.get(&norm.category) {
                    existing_id.clone()
                } else {
                    let new_id = Uuid::new_v4().to_string();
                    let origin = default_origin_for_category(&norm.category).as_str();
                    conn.execute(
                        "INSERT INTO departments (id, name, origin_type, updated_at) VALUES (?1, ?2, ?3, ?4)",
                        rusqlite::params![new_id, norm.category, origin, now],
                    )?;
                    canonical_ids.insert(norm.category.clone(), new_id.clone());
                    new_id
                };

                if norm.name != raw_name || dept_id.as_deref() != Some(target_dept_id.as_str()) {
                    conn.execute(
                        "UPDATE products SET name = ?1, department_id = ?2, updated_at = ?3 WHERE id = ?4",
                        rusqlite::params![norm.name, target_dept_id, now, prod_id],
                    )?;
                }
            }

            conn.execute(
                "INSERT OR REPLACE INTO sync_state (key, value, updated_at) VALUES (?1, '1', ?2)",
                rusqlite::params![SENTINEL_KEY, now],
            )?;
            Ok(())
        })();

        match result {
            Ok(()) => {
                conn.execute_batch("RELEASE SAVEPOINT catalog_norm_v1;")?;
                Ok(())
            }
            Err(err) => {
                let _ = conn.execute_batch("ROLLBACK TO SAVEPOINT catalog_norm_v1; RELEASE SAVEPOINT catalog_norm_v1;");
                Err(err)
            }
        }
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
        sqlx::raw_sql(include_str!(
            "../migrations/postgres/0005_origin_type_indexes_and_freshness.sql"
        ))
        .execute(pool)
        .await?;
        sqlx::raw_sql(include_str!("../migrations/postgres/0006_legacy_cutover.sql"))
            .execute(pool)
            .await?;
        sqlx::raw_sql(include_str!("../migrations/postgres/0007_pairing.sql"))
            .execute(pool)
            .await?;
        backfill_catalog_normalization_postgres(pool).await?;
        Ok(())
    }

    async fn backfill_catalog_normalization_postgres(pool: &PgPool) -> Result<(), sqlx::Error> {
        use std::collections::HashMap;

        use chrono::Utc;
        use uuid::Uuid;

        use crate::catalog_normalize::{
            canonicalize_department_name, default_origin_for_category, normalize_catalog_item,
        };

        const SENTINEL_KEY: &str = "catalog_norm_v1_applied";

        let already_applied: Option<(i32,)> =
            sqlx::query_as("SELECT 1 FROM app_settings WHERE key = $1 LIMIT 1")
                .bind(SENTINEL_KEY)
                .fetch_optional(pool)
                .await?;
        if already_applied.is_some() {
            return Ok(());
        }

        let (prod_count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM products")
            .fetch_one(pool)
            .await?;
        let (dept_count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM departments")
            .fetch_one(pool)
            .await?;
        if prod_count == 0 && dept_count == 0 {
            return Ok(());
        }

        let now = Utc::now();
        let mut tx = pool.begin().await?;

        let existing_depts: Vec<(Uuid, String)> =
            sqlx::query_as("SELECT id, name FROM departments ORDER BY id")
                .fetch_all(&mut *tx)
                .await?;

        let mut canonical_ids: HashMap<String, Uuid> = HashMap::new();
        for (id, name) in &existing_depts {
            if let Some(canonical) = canonicalize_department_name(name) {
                if name == canonical {
                    let origin = default_origin_for_category(canonical).as_str();
                    sqlx::query("UPDATE departments SET origin_type = $1 WHERE id = $2")
                        .bind(origin)
                        .bind(id)
                        .execute(&mut *tx)
                        .await?;
                    canonical_ids.insert(canonical.to_string(), *id);
                }
            }
        }

        for (id, name) in &existing_depts {
            let Some(canonical) = canonicalize_department_name(name) else {
                continue;
            };
            if name == canonical {
                continue;
            }
            if let Some(target_id) = canonical_ids.get(canonical).copied() {
                if target_id != *id {
                    sqlx::query("UPDATE products SET department_id = $1 WHERE department_id = $2")
                        .bind(target_id)
                        .bind(id)
                        .execute(&mut *tx)
                        .await?;
                    sqlx::query(
                        "UPDATE product_groups SET department_id = $1 WHERE department_id = $2",
                    )
                    .bind(target_id)
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                    sqlx::query("UPDATE promotions SET department_id = $1 WHERE department_id = $2")
                        .bind(target_id)
                        .bind(id)
                        .execute(&mut *tx)
                        .await?;
                    sqlx::query("DELETE FROM departments WHERE id = $1")
                        .bind(id)
                        .execute(&mut *tx)
                        .await?;
                }
            } else {
                let origin = default_origin_for_category(canonical).as_str();
                sqlx::query(
                    "UPDATE departments SET name = $1, origin_type = $2, updated_at = $3 WHERE id = $4",
                )
                .bind(canonical)
                .bind(origin)
                .bind(now)
                .bind(id)
                .execute(&mut *tx)
                .await?;
                canonical_ids.insert(canonical.to_string(), *id);
            }
        }

        let current_depts: Vec<(Uuid, String)> = sqlx::query_as("SELECT id, name FROM departments")
            .fetch_all(&mut *tx)
            .await?;
        let mut dept_names: HashMap<Uuid, String> = HashMap::with_capacity(current_depts.len());
        for (id, name) in current_depts {
            canonical_ids.entry(name.clone()).or_insert(id);
            dept_names.insert(id, name);
        }

        let products: Vec<(Uuid, String, Option<Uuid>, Option<String>, Option<String>)> =
            sqlx::query_as("SELECT id, name, department_id, color, size FROM products")
                .fetch_all(&mut *tx)
                .await?;

        for (prod_id, raw_name, dept_id, raw_color, raw_size) in products {
            let raw_dept = dept_id
                .as_ref()
                .and_then(|id| dept_names.get(id).map(String::as_str));
            let norm = normalize_catalog_item(
                &raw_name,
                raw_dept,
                raw_color.as_deref(),
                raw_size.as_deref(),
            );

            let target_dept_id = if let Some(existing_id) = canonical_ids.get(&norm.category) {
                *existing_id
            } else {
                let new_id = Uuid::new_v4();
                let origin = default_origin_for_category(&norm.category).as_str();
                sqlx::query(
                    "INSERT INTO departments (id, name, origin_type, updated_at) VALUES ($1, $2, $3, $4)",
                )
                .bind(new_id)
                .bind(&norm.category)
                .bind(origin)
                .bind(now)
                .execute(&mut *tx)
                .await?;
                canonical_ids.insert(norm.category.clone(), new_id);
                new_id
            };

            if norm.name != raw_name || dept_id != Some(target_dept_id) {
                sqlx::query(
                    "UPDATE products SET name = $1, department_id = $2, updated_at = $3 WHERE id = $4",
                )
                .bind(&norm.name)
                .bind(target_dept_id)
                .bind(now)
                .bind(prod_id)
                .execute(&mut *tx)
                .await?;
            }
        }

        if let Some((store_id,)) =
            sqlx::query_as::<_, (Uuid,)>("SELECT id FROM stores ORDER BY created_at LIMIT 1")
                .fetch_optional(&mut *tx)
                .await?
        {
            sqlx::query(
                "INSERT INTO app_settings (store_id, key, value_json, updated_at)
                 VALUES ($1, $2, 'true'::jsonb, $3)
                 ON CONFLICT (store_id, key)
                 DO UPDATE SET value_json = EXCLUDED.value_json, updated_at = EXCLUDED.updated_at",
            )
            .bind(store_id)
            .bind(SENTINEL_KEY)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok(())
    }
}
