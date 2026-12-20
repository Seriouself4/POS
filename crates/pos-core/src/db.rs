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
        Ok(())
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
        Ok(())
    }
}
