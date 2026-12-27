//! Store-local price changes. The caller enqueues the cashier's event before commit.

use rusqlite::{params, OptionalExtension, Transaction};

/// Return the barcode for the outbox payload, or None for a stale or missing row.
pub fn update_price(
    tx: &Transaction<'_>,
    product_id: &str,
    expected_cents: i64,
    price_cents: i64,
    store_id: &str,
    now: &str,
) -> rusqlite::Result<Option<String>> {
    tx.query_row(
        "UPDATE products
         SET price_cents = ?3, price_updated_at = ?4,
             price_updated_by_store_id = ?5, updated_at = ?4
         WHERE id = ?1 AND price_cents = ?2
         RETURNING barcode",
        params![product_id, expected_cents, price_cents, now, store_id],
        |row| row.get(0),
    )
    .optional()
}
