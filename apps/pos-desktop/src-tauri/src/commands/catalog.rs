use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter, types::Value};
use uuid::Uuid;

use crate::db::{
    AppState, ProductStockDto, ProductStoreStockDto, ProductUpsertInput, StoreDto,
    active_store_id, active_store_role, enqueue_outbox, ensure_default_department,
};

fn strip_leading_zeros_if_numeric(s: &str) -> Option<&str> {
    if s.is_empty() || !s.starts_with('0') || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let trimmed = s.trim_start_matches('0');
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn numeric_canonical_barcode(s: &str) -> Option<&str> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let trimmed = s.trim_start_matches('0');
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

const PRODUCT_STOCK_SELECT: &str = "SELECT
    p.id,
    COALESCE(p.sku, '') AS sku,
    p.barcode,
    p.name,
    COALESCE(d.name, 'General') AS category,
    COALESCE(p.size, '') AS size,
    COALESCE(p.color, '') AS color,
    p.price_cents,
    p.cost_cents,
    p.is_active,
    COALESCE(si.quantity, 0) AS stock_qty,
    COALESCE((
        SELECT SUM(li.quantity)
        FROM layaway_items li
        JOIN layaways l ON l.id = li.layaway_id
        WHERE li.product_id = p.id
          AND l.store_id = ?1
          AND l.status = 'open'
    ), 0) AS apartados_qty
 FROM products p
 LEFT JOIN departments d ON d.id = p.department_id AND d.deleted_at IS NULL
 LEFT JOIN store_inventory si ON si.product_id = p.id AND si.store_id = ?1";

fn map_product_stock_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProductStockDto> {
    let active_int: i64 = r.get(9)?;
    Ok(ProductStockDto {
        id: r.get(0)?,
        sku: r.get(1)?,
        barcode: r.get(2)?,
        name: r.get(3)?,
        category: r.get(4)?,
        size: r.get(5)?,
        color: r.get(6)?,
        price_cents: r.get(7)?,
        cost_cents: r.get(8)?,
        active: active_int != 0,
        stock_qty: r.get(10)?,
        apartados_qty: r.get(11)?,
    })
}

pub fn find_product_by_barcode(
    conn: &Connection,
    store_id: &str,
    barcode: &str,
) -> Result<Option<ProductStockDto>, String> {
    let trimmed = barcode.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }

    let exact_sql = format!(
        "{PRODUCT_STOCK_SELECT}
         WHERE p.barcode = ?2
         ORDER BY p.is_active DESC
         LIMIT 1"
    );
    if let Some(found) = conn
        .query_row(&exact_sql, params![store_id, trimmed], map_product_stock_row)
        .optional()
        .map_err(|e| e.to_string())?
    {
        return Ok(Some(found));
    }

    if let Some(stripped) = numeric_canonical_barcode(trimmed) {
        let fallback_sql = format!(
            "{PRODUCT_STOCK_SELECT}
             WHERE p.barcode = ?2 OR (p.barcode GLOB '[0-9]*' AND LTRIM(p.barcode, '0') = ?2)
             ORDER BY p.is_active DESC
             LIMIT 1"
        );
        return conn
            .query_row(&fallback_sql, params![store_id, stripped], map_product_stock_row)
            .optional()
            .map_err(|e| e.to_string());
    }

    Ok(None)
}

pub fn query_product_stock(
    conn: &Connection,
    store_id: &str,
    query: &str,
    limit: i64,
    active_only: bool,
) -> Result<Vec<ProductStockDto>, String> {
    let trimmed = query.trim();
    let like = format!("%{trimmed}%");
    let stripped_like = strip_leading_zeros_if_numeric(trimmed).map(|s| format!("%{s}%"));
    let active_clause = if active_only {
        "AND p.is_active = 1"
    } else {
        ""
    };
    let filter_clause = if trimmed.is_empty() {
        ""
    } else if stripped_like.is_some() {
        "AND (COALESCE(p.sku, '') LIKE ?2 OR p.barcode LIKE ?2 OR p.barcode LIKE ?4 OR p.name LIKE ?2 OR COALESCE(d.name, '') LIKE ?2)"
    } else {
        "AND (COALESCE(p.sku, '') LIKE ?2 OR p.barcode LIKE ?2 OR p.name LIKE ?2 OR COALESCE(d.name, '') LIKE ?2)"
    };

    let sql = format!(
        "{PRODUCT_STOCK_SELECT}
         WHERE 1 = 1
           {active_clause}
           {filter_clause}
         ORDER BY p.name ASC
         LIMIT ?3"
    );

    let mut query_params = vec![
        Value::from(store_id.to_string()),
        Value::from(like),
        Value::from(limit),
    ];
    if let Some(slike) = stripped_like {
        query_params.push(Value::from(slike));
    }

    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params_from_iter(query_params), map_product_stock_row)
        .map_err(|e| e.to_string())?;

    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| e.to_string())?);
    }
    Ok(out)
}

pub fn get_single_product_stock(
    conn: &Connection,
    store_id: &str,
    product_id: &str,
) -> Result<ProductStockDto, String> {
    let sql = format!(
        "{PRODUCT_STOCK_SELECT}
         WHERE p.id = ?2"
    );
    conn.query_row(&sql, params![store_id, product_id], map_product_stock_row)
        .map_err(|e| format!("Product '{product_id}' not found: {e}"))
}

pub fn list_stores_headless(state: &AppState) -> Result<Vec<StoreDto>, String> {
    let conn = state.conn()?;
    let mut stmt = conn
        .prepare(
            "SELECT id, code, name, role, is_active
             FROM stores
             WHERE is_active = 1
             ORDER BY CASE WHEN role = 'master' THEN 0 ELSE 1 END, name ASC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            let is_active_int: i64 = r.get(4)?;
            Ok(StoreDto {
                id: r.get(0)?,
                code: r.get(1)?,
                name: r.get(2)?,
                role: r.get(3)?,
                is_active: is_active_int != 0,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| e.to_string())?);
    }
    Ok(out)
}

pub fn list_product_store_inventories_headless(
    state: &AppState,
    product_id: String,
) -> Result<Vec<ProductStoreStockDto>, String> {
    let conn = state.conn()?;
    let exists: Option<String> = conn
        .query_row(
            "SELECT id FROM products WHERE id = ?1",
            params![product_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if exists.is_none() {
        return Err(format!("Product '{product_id}' not found"));
    }

    let mut stmt = conn
        .prepare(
            "SELECT
                s.id,
                s.code,
                s.name,
                s.role,
                COALESCE(si.quantity, 0) AS stock_qty,
                COALESCE((
                    SELECT SUM(li.quantity)
                    FROM layaway_items li
                    JOIN layaways l ON l.id = li.layaway_id
                    WHERE li.product_id = ?1
                      AND l.store_id = s.id
                      AND l.status = 'open'
                ), 0) AS apartados_qty
             FROM stores s
             LEFT JOIN store_inventory si
               ON si.store_id = s.id AND si.product_id = ?1
             WHERE s.is_active = 1
             ORDER BY CASE WHEN s.role = 'master' THEN 0 ELSE 1 END, s.name ASC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![product_id], |r| {
            Ok(ProductStoreStockDto {
                store_id: r.get(0)?,
                store_code: r.get(1)?,
                store_name: r.get(2)?,
                role: r.get(3)?,
                stock_qty: r.get(4)?,
                apartados_qty: r.get(5)?,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| e.to_string())?);
    }
    Ok(out)
}

pub fn search_products_headless(
    state: &AppState,
    query: String,
    limit: Option<i64>,
) -> Result<Vec<ProductStockDto>, String> {
    let conn = state.conn()?;
    let store_id = active_store_id(&conn)?;
    let lim = limit.unwrap_or(50).clamp(1, 500);
    query_product_stock(&conn, &store_id, &query, lim, true)
}

struct ExistingProductRow {
    id: String,
    sku: String,
    barcode: String,
    name: String,
    category: String,
    size: String,
    color: String,
    cost_cents: i64,
    active: bool,
}

fn find_existing_product(
    conn: &Connection,
    id_opt: Option<&str>,
    barcode: &str,
) -> Result<Option<ExistingProductRow>, String> {
    let base_sql = "SELECT
        p.id,
        COALESCE(p.sku, ''),
        p.barcode,
        p.name,
        COALESCE(d.name, 'General'),
        COALESCE(p.size, ''),
        COALESCE(p.color, ''),
        p.cost_cents,
        p.is_active
     FROM products p
     LEFT JOIN departments d ON d.id = p.department_id AND d.deleted_at IS NULL";

    let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<ExistingProductRow> {
        let active_int: i64 = r.get(8)?;
        Ok(ExistingProductRow {
            id: r.get(0)?,
            sku: r.get(1)?,
            barcode: r.get(2)?,
            name: r.get(3)?,
            category: r.get(4)?,
            size: r.get(5)?,
            color: r.get(6)?,
            cost_cents: r.get(7)?,
            active: active_int != 0,
        })
    };

    if let Some(id) = id_opt {
        conn.query_row(&format!("{base_sql} WHERE p.id = ?1 LIMIT 1"), params![id], map_row)
            .optional()
            .map_err(|e| e.to_string())
    } else {
        if let Some(found) = conn
            .query_row(
                &format!("{base_sql} WHERE p.barcode = ?1 LIMIT 1"),
                params![barcode],
                map_row,
            )
            .optional()
            .map_err(|e| e.to_string())?
        {
            return Ok(Some(found));
        }

        if let Some(stripped) = numeric_canonical_barcode(barcode.trim()) {
            return conn
                .query_row(
                    &format!(
                        "{base_sql} WHERE p.barcode = ?1 OR (p.barcode GLOB '[0-9]*' AND LTRIM(p.barcode, '0') = ?1) ORDER BY p.is_active DESC LIMIT 1"
                    ),
                    params![stripped],
                    map_row,
                )
                .optional()
                .map_err(|e| e.to_string());
        }

        Ok(None)
    }
}

pub fn upsert_product_headless(
    state: &AppState,
    input: ProductUpsertInput,
) -> Result<ProductStockDto, String> {
    let barcode = input.barcode.trim().to_string();
    let name = input.name.trim().to_string();
    if barcode.is_empty() || name.is_empty() {
        return Err("Barcode and product name are required".to_string());
    }
    if input.price_cents < 0 || input.cost_cents < 0 {
        return Err("Price and cost must be non-negative".to_string());
    }

    let sku = input
        .sku
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| barcode.clone());
    let input_size = input.size.trim().to_string();
    let input_color = input.color.trim().to_string();
    let input_category = if input.category.trim().is_empty() {
        "General".to_string()
    } else {
        input.category.trim().to_string()
    };

    let mut conn = state.conn()?;
    let store_id = active_store_id(&conn)?;
    let role = active_store_role(&conn)?;
    let is_satellite = role.eq_ignore_ascii_case("satellite");
    let now = Utc::now().to_rfc3339();
    let tx = conn.transaction().map_err(|e| e.to_string())?;

    let clean_id = input
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let existing = find_existing_product(&tx, clean_id, &barcode)?;

    if is_satellite {
        let existing = existing.ok_or_else(|| {
            "Operation not allowed on satellite store: creating new products requires master role"
                .to_string()
        })?;
        let metadata_changed = existing.sku.trim() != sku
            || existing.barcode.trim() != barcode
            || existing.name.trim() != name
            || existing.category.trim() != input_category
            || existing.size.trim() != input_size
            || existing.color.trim() != input_color
            || existing.cost_cents != input.cost_cents
            || existing.active != input.active;
        if metadata_changed {
            return Err(
                "Operation not allowed on satellite store: only price updates are permitted (master role required)"
                    .to_string(),
            );
        }

        tx.execute(
            "UPDATE products
             SET price_cents = ?2,
                 price_updated_at = ?3,
                 price_updated_by_store_id = ?4,
                 updated_at = ?3
             WHERE id = ?1",
            params![existing.id, input.price_cents, now, store_id],
        )
        .map_err(|e| e.to_string())?;

        let payload = serde_json::json!({
            "id": existing.id,
            "barcode": barcode,
            "priceCents": input.price_cents,
            "priceUpdatedAt": now,
            "priceUpdatedByStoreId": store_id,
        });
        enqueue_outbox(&tx, &store_id, "product", &existing.id, "price_update", &payload)?;
        tx.commit().map_err(|e| e.to_string())?;
        return get_single_product_stock(&conn, &store_id, &existing.id);
    }

    let is_new = existing.is_none();
    let product_id = match existing {
        Some(row) => row.id,
        None => clean_id
            .map(str::to_string)
            .unwrap_or_else(|| format!("prod-{}", Uuid::new_v4())),
    };

    let dept_id = ensure_default_department(&tx, &input_category)?;
    let is_active_int: i64 = if input.active { 1 } else { 0 };
    tx.execute(
        "INSERT INTO products (
            id, department_id, sku, barcode, name, size, color,
            price_cents, cost_cents, price_updated_at, price_updated_by_store_id,
            is_active, created_at, updated_at
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?10, ?10)
         ON CONFLICT(id) DO UPDATE SET
           department_id = excluded.department_id,
           sku = excluded.sku,
           barcode = excluded.barcode,
           name = excluded.name,
           size = excluded.size,
           color = excluded.color,
           price_cents = excluded.price_cents,
           cost_cents = excluded.cost_cents,
           price_updated_at = excluded.price_updated_at,
           price_updated_by_store_id = excluded.price_updated_by_store_id,
           is_active = excluded.is_active,
           updated_at = excluded.updated_at",
        params![
            product_id,
            dept_id,
            sku,
            barcode,
            name,
            input_size,
            input_color,
            input.price_cents,
            input.cost_cents,
            now,
            store_id,
            is_active_int
        ],
    )
    .map_err(|e| e.to_string())?;

    if is_new {
        tx.execute(
            "INSERT OR IGNORE INTO store_inventory (store_id, product_id, quantity, min_stock, updated_at)
             VALUES (?1, ?2, 0, 0, ?3)",
            params![store_id, product_id, now],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT OR IGNORE INTO store_inventory (store_id, product_id, quantity, min_stock, updated_at)
             SELECT id, ?1, 0, 0, ?2 FROM stores",
            params![product_id, now],
        )
        .map_err(|e| e.to_string())?;
    }

    let payload = serde_json::json!({
        "id": product_id,
        "sku": sku,
        "barcode": barcode,
        "name": name,
        "category": input_category,
        "size": input_size,
        "color": input_color,
        "priceCents": input.price_cents,
        "costCents": input.cost_cents,
        "priceUpdatedAt": now,
        "priceUpdatedByStoreId": store_id,
        "active": input.active,
    });
    enqueue_outbox(&tx, &store_id, "product", &product_id, "upsert", &payload)?;
    tx.commit().map_err(|e| e.to_string())?;

    get_single_product_stock(&conn, &store_id, &product_id)
}

#[tauri::command]
pub fn list_stores(state: tauri::State<'_, AppState>) -> Result<Vec<StoreDto>, String> {
    list_stores_headless(&state)
}

#[tauri::command]
pub fn list_product_store_inventories(
    state: tauri::State<'_, AppState>,
    product_id: String,
) -> Result<Vec<ProductStoreStockDto>, String> {
    list_product_store_inventories_headless(&state, product_id)
}

#[tauri::command]
pub fn search_products(
    state: tauri::State<'_, AppState>,
    query: String,
    limit: Option<i64>,
) -> Result<Vec<ProductStockDto>, String> {
    search_products_headless(&state, query, limit)
}

#[tauri::command]
pub fn upsert_product(
    state: tauri::State<'_, AppState>,
    input: ProductUpsertInput,
) -> Result<ProductStockDto, String> {
    upsert_product_headless(&state, input)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{DEFAULT_STORE_ID, ProductUpsertInput};
    use tempfile::tempdir;

    fn upsert_test_product(state: &AppState, barcode: &str, name: &str) -> ProductStockDto {
        upsert_product_headless(
            state,
            ProductUpsertInput {
                id: None,
                sku: Some(barcode.to_string()),
                barcode: barcode.to_string(),
                name: name.to_string(),
                category: "General".to_string(),
                size: "M".to_string(),
                color: "Negro".to_string(),
                price_cents: 10_000,
                cost_cents: 5_000,
                active: true,
            },
        )
        .expect("upsert_product_headless")
    }

    #[test]
    fn barcode_helpers_handle_numeric_and_alphanumeric_codes() {
        assert_eq!(strip_leading_zeros_if_numeric("00350325"), Some("350325"));
        assert_eq!(strip_leading_zeros_if_numeric("01000407"), Some("1000407"));
        assert_eq!(strip_leading_zeros_if_numeric("10000405"), None);
        assert_eq!(strip_leading_zeros_if_numeric("AM40338"), None);
        assert_eq!(strip_leading_zeros_if_numeric("0000"), None);
        assert_eq!(strip_leading_zeros_if_numeric(""), None);

        assert_eq!(numeric_canonical_barcode("00350325"), Some("350325"));
        assert_eq!(numeric_canonical_barcode("350325"), Some("350325"));
        assert_eq!(numeric_canonical_barcode("10000405"), Some("10000405"));
        assert_eq!(numeric_canonical_barcode("AM40338"), None);
        assert_eq!(numeric_canonical_barcode("000"), None);
    }

    #[test]
    fn leading_zero_agnostic_barcode_lookup_and_search() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("catalog_barcode_test.sqlite3");
        let state = AppState::open(&db_path).unwrap();

        upsert_test_product(&state, "350325", "Producto 350325");
        upsert_test_product(&state, "1000407", "Producto 1000407");
        upsert_test_product(&state, "10000405", "Producto 10000405");
        upsert_test_product(&state, "AM40338", "Producto AM40338");
        upsert_test_product(&state, "00991234", "Producto 00991234");

        let conn = state.conn().unwrap();
        let p1 = find_product_by_barcode(&conn, DEFAULT_STORE_ID, "00350325")
            .unwrap()
            .expect("00350325 should find 350325");
        assert_eq!(p1.barcode, "350325");

        let p2 = find_product_by_barcode(&conn, DEFAULT_STORE_ID, "01000407")
            .unwrap()
            .expect("01000407 should find 1000407");
        assert_eq!(p2.barcode, "1000407");

        let p3 = find_product_by_barcode(&conn, DEFAULT_STORE_ID, "10000405")
            .unwrap()
            .expect("10000405 should find 10000405");
        assert_eq!(p3.barcode, "10000405");

        let p4 = find_product_by_barcode(&conn, DEFAULT_STORE_ID, "AM40338")
            .unwrap()
            .expect("AM40338 should find AM40338");
        assert_eq!(p4.barcode, "AM40338");

        let p5 = find_product_by_barcode(&conn, DEFAULT_STORE_ID, "991234")
            .unwrap()
            .expect("991234 should find 00991234");
        assert_eq!(p5.barcode, "00991234");

        // Also test reverse direction on 00350325 <-> 350325 in an isolated DB
        drop(conn);
        let dir_rev = tempdir().unwrap();
        let state_rev = AppState::open(dir_rev.path().join("catalog_rev_test.sqlite3")).unwrap();
        upsert_test_product(&state_rev, "00350325", "Producto padded 00350325");
        let conn_rev = state_rev.conn().unwrap();
        let rev = find_product_by_barcode(&conn_rev, DEFAULT_STORE_ID, "350325")
            .unwrap()
            .expect("350325 should find 00350325");
        assert_eq!(rev.barcode, "00350325");
        drop(conn_rev);

        let search_res = search_products_headless(&state, "00350325".to_string(), Some(10)).unwrap();
        assert_eq!(search_res.len(), 1);
        assert_eq!(search_res[0].barcode, "350325");

        // find_existing_product avoids duplicating 350325 when upserting 00350325
        let conn = state.conn().unwrap();
        let existing = find_existing_product(&conn, None, "00350325")
            .unwrap()
            .expect("find_existing_product should match 350325 for 00350325");
        assert_eq!(existing.barcode, "350325");
    }
}
