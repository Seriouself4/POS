use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

use crate::db::{
    AppState, ProductStockDto, ProductStoreStockDto, ProductUpsertInput, StoreDto,
    active_store_id, active_store_role, enqueue_outbox, ensure_default_department,
};

pub fn query_product_stock(
    conn: &Connection,
    store_id: &str,
    query: &str,
    limit: i64,
    active_only: bool,
) -> Result<Vec<ProductStockDto>, String> {
    let trimmed = query.trim();
    let like = format!("%{trimmed}%");
    let active_clause = if active_only {
        "AND p.is_active = 1"
    } else {
        ""
    };
    let filter_clause = if trimmed.is_empty() {
        ""
    } else {
        "AND (COALESCE(p.sku, '') LIKE ?2 OR p.barcode LIKE ?2 OR p.name LIKE ?2 OR COALESCE(d.name, '') LIKE ?2)"
    };

    let sql = format!(
        "SELECT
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
         LEFT JOIN store_inventory si ON si.product_id = p.id AND si.store_id = ?1
         WHERE 1 = 1
           {active_clause}
           {filter_clause}
         ORDER BY p.name ASC
         LIMIT ?3"
    );

    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![store_id, like, limit], |r| {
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
        })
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
    conn.query_row(
        "SELECT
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
         LEFT JOIN store_inventory si ON si.product_id = p.id AND si.store_id = ?1
         WHERE p.id = ?2",
        params![store_id, product_id],
        |r| {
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
        },
    )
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
        conn.query_row(
            &format!("{base_sql} WHERE p.barcode = ?1 LIMIT 1"),
            params![barcode],
            map_row,
        )
        .optional()
        .map_err(|e| e.to_string())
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
