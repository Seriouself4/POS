use std::collections::HashSet;

use chrono::Utc;
use pos_core::epl::barcode::{
    classify_symbology, generate_next_upce, normalize_barcode_key, LabelSymbology,
};
use pos_core::epl::{
    effective_label_text, format_label_price, normalize_and_clamp_label_text, render_label_epl,
    LabelData,
};
use rusqlite::{params, params_from_iter, types::Value, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::{
    active_store_id, enqueue_outbox, ensure_default_department, load_label_printer_config,
    AppState, ProductStockDto, ProductStoreStockDto, ProductUpsertInput, StoreDto,
};
use crate::hardware::dispatch_label_bytes;

const DENIED: &str = "Sesión vencida o sin permiso. Inicia sesión de nuevo.";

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
    ), 0) AS apartados_qty,
    CASE WHEN si.quantity IS NOT NULL THEN 1 ELSE 0 END AS stock_known,
    p.label_text
 FROM products p
 LEFT JOIN departments d ON d.id = p.department_id AND d.deleted_at IS NULL
 LEFT JOIN store_inventory si ON si.product_id = p.id AND si.store_id = ?1";

fn map_product_stock_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProductStockDto> {
    let active_int: i64 = r.get(9)?;
    let stock_known_int: i64 = r.get(12)?;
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
        stock_known: stock_known_int != 0,
        label_text: r.get(13)?,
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
         WHERE p.is_active = 1 AND p.barcode = ?2
         LIMIT 1"
    );
    if let Some(found) = conn
        .query_row(
            &exact_sql,
            params![store_id, trimmed],
            map_product_stock_row,
        )
        .optional()
        .map_err(|e| e.to_string())?
    {
        return Ok(Some(found));
    }

    if let Some(stripped) = numeric_canonical_barcode(trimmed) {
        let fallback_sql = format!(
            "{PRODUCT_STOCK_SELECT}
             WHERE p.is_active = 1
               AND p.barcode GLOB '[0-9]*'
               AND NOT p.barcode GLOB '*[^0-9]*'
               AND LTRIM(p.barcode, '0') = ?2
             LIMIT 2"
        );
        let mut stmt = conn.prepare(&fallback_sql).map_err(|e| e.to_string())?;
        let mut rows = stmt
            .query_map(params![store_id, stripped], map_product_stock_row)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        return Ok(if rows.len() == 1 { rows.pop() } else { None });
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
    let like = format!("%{}%", trimmed.to_lowercase());
    let stripped_like = strip_leading_zeros_if_numeric(trimmed).map(|s| format!("%{s}%"));
    let active_clause = if active_only {
        "AND p.is_active = 1"
    } else {
        ""
    };
    let filter_clause = if trimmed.is_empty() {
        ""
    } else if stripped_like.is_some() {
        "AND (COALESCE(p.sku, '') LIKE ?2 OR p.barcode LIKE ?2 OR p.barcode LIKE ?4 OR p.name LIKE ?2 OR COALESCE(d.name, '') LIKE ?2 OR LOWER(COALESCE(p.size, '')) LIKE ?2 OR LOWER(COALESCE(p.color, '')) LIKE ?2)"
    } else {
        "AND (COALESCE(p.sku, '') LIKE ?2 OR p.barcode LIKE ?2 OR p.name LIKE ?2 OR COALESCE(d.name, '') LIKE ?2 OR LOWER(COALESCE(p.size, '')) LIKE ?2 OR LOWER(COALESCE(p.color, '')) LIKE ?2)"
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
    stores_for(state, None)
}
fn stores_for(state: &AppState, scope: Option<String>) -> Result<Vec<StoreDto>, String> {
    let conn = state.conn()?;
    let mut stmt = conn
        .prepare(
            "SELECT id, code, name, role, is_active
             FROM stores
             WHERE is_active = 1 AND (?1 IS NULL OR id=?1)
             ORDER BY CASE WHEN role = 'master' THEN 0 ELSE 1 END, name ASC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![scope], |r| {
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
    product_store_inventories_for(state, product_id, None)
}

fn product_store_inventories_for(
    state: &AppState,
    product_id: String,
    scope: Option<String>,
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
             WHERE s.is_active = 1 AND (?2 IS NULL OR s.id = ?2)
             ORDER BY CASE WHEN s.role = 'master' THEN 0 ELSE 1 END, s.name ASC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![product_id, scope], |r| {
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
    label_text: Option<String>,
    category: String,
    size: String,
    color: String,
    price_cents: i64,
    cost_cents: i64,
    active: bool,
    price_updated_at: String,
    price_updated_by_store_id: String,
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
        p.price_cents,
        p.cost_cents,
        p.is_active,
        COALESCE(p.price_updated_at, ''),
        COALESCE(p.price_updated_by_store_id, ''),
        p.label_text
     FROM products p
     LEFT JOIN departments d ON d.id = p.department_id AND d.deleted_at IS NULL";

    let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<ExistingProductRow> {
        let active_int: i64 = r.get(9)?;
        Ok(ExistingProductRow {
            id: r.get(0)?,
            sku: r.get(1)?,
            barcode: r.get(2)?,
            name: r.get(3)?,
            label_text: r.get(12)?,
            category: r.get(4)?,
            size: r.get(5)?,
            color: r.get(6)?,
            price_cents: r.get(7)?,
            cost_cents: r.get(8)?,
            active: active_int != 0,
            price_updated_at: r.get(10)?,
            price_updated_by_store_id: r.get(11)?,
        })
    };

    if let Some(id) = id_opt {
        conn.query_row(
            &format!("{base_sql} WHERE p.id = ?1 LIMIT 1"),
            params![id],
            map_row,
        )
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

struct NormalizedProductInput {
    clean_id: Option<String>,
    sku: String,
    barcode: String,
    name: String,
    label_text: Option<String>,
    category: String,
    size: String,
    color: String,
    price_cents: i64,
    cost_cents: i64,
    active: bool,
}

fn normalize_product_input(input: ProductUpsertInput) -> Result<NormalizedProductInput, String> {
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
    let size = input.size.trim().to_string();
    let color = input.color.trim().to_string();
    let category = if input.category.trim().is_empty() {
        "General".to_string()
    } else {
        input.category.trim().to_string()
    };
    let label_text = input
        .label_text
        .as_deref()
        .map(normalize_and_clamp_label_text)
        .filter(|s| !s.is_empty());
    let clean_id = input
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Ok(NormalizedProductInput {
        clean_id,
        sku,
        barcode,
        name,
        label_text,
        category,
        size,
        color,
        price_cents: input.price_cents,
        cost_cents: input.cost_cents,
        active: input.active,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UpsertKind {
    NoChange,
    PriceOnly,
    CatalogOnly,
    NewOrBoth,
}

fn classify_upsert(
    existing: Option<&ExistingProductRow>,
    norm: &NormalizedProductInput,
) -> UpsertKind {
    let Some(existing) = existing else {
        return UpsertKind::NewOrBoth;
    };
    let metadata_changed = existing.sku.trim() != norm.sku
        || existing.barcode.trim() != norm.barcode
        || existing.name.trim() != norm.name
        || existing.label_text.as_deref() != norm.label_text.as_deref()
        || existing.category.trim() != norm.category
        || existing.size.trim() != norm.size
        || existing.color.trim() != norm.color
        || existing.cost_cents != norm.cost_cents
        || existing.active != norm.active;
    let price_changed = existing.price_cents != norm.price_cents;
    match (metadata_changed, price_changed) {
        (false, false) => UpsertKind::NoChange,
        (false, true) => UpsertKind::PriceOnly,
        (true, false) => UpsertKind::CatalogOnly,
        (true, true) => UpsertKind::NewOrBoth,
    }
}

fn ensure_upsert_allowed(
    kind: UpsertKind,
    account: Option<&pos_core::accounts::Account>,
) -> Result<(), String> {
    let Some(account) = account else {
        return Ok(());
    };
    let ok = match kind {
        UpsertKind::NoChange => account.allows("catalog") || account.allows("prices"),
        UpsertKind::PriceOnly => account.allows("prices"),
        UpsertKind::CatalogOnly => account.allows("catalog"),
        UpsertKind::NewOrBoth => account.allows("catalog") && account.allows("prices"),
    };
    if ok {
        Ok(())
    } else {
        Err(DENIED.into())
    }
}

fn upsert_product_with_account(
    state: &AppState,
    norm: NormalizedProductInput,
    account: Option<&pos_core::accounts::Account>,
) -> Result<ProductStockDto, String> {
    let mut conn = state.conn()?;
    let store_id = active_store_id(&conn)?;
    let now = Utc::now().to_rfc3339();
    let tx = conn.transaction().map_err(|e| e.to_string())?;

    let existing = find_existing_product(&tx, norm.clean_id.as_deref(), &norm.barcode)?;
    let kind = classify_upsert(existing.as_ref(), &norm);
    ensure_upsert_allowed(kind, account)?;

    if kind == UpsertKind::NoChange {
        let existing_id = existing.expect("NoChange requires existing product").id;
        tx.commit().map_err(|e| e.to_string())?;
        return get_single_product_stock(&conn, &store_id, &existing_id);
    }

    if kind == UpsertKind::PriceOnly {
        let existing = existing.expect("PriceOnly requires existing product");
        tx.execute(
            "UPDATE products
             SET price_cents = ?2,
                 price_updated_at = ?3,
                 price_updated_by_store_id = ?4,
                 updated_at = ?3
             WHERE id = ?1",
            params![existing.id, norm.price_cents, now, store_id],
        )
        .map_err(|e| e.to_string())?;

        let payload = serde_json::json!({
            "id": existing.id,
            "barcode": norm.barcode,
            "priceCents": norm.price_cents,
            "oldPriceCents": existing.price_cents,
            "priceUpdatedAt": now,
            "priceUpdatedByStoreId": store_id,
        });
        enqueue_outbox(
            &tx,
            &store_id,
            "product",
            &existing.id,
            "price_update",
            &payload,
        )?;
        tx.commit().map_err(|e| e.to_string())?;
        return get_single_product_stock(&conn, &store_id, &existing.id);
    }

    let is_new = existing.is_none();
    let (product_id, price_updated_at, price_updated_by_store_id) = match existing {
        Some(row) if kind == UpsertKind::CatalogOnly => (
            row.id,
            if row.price_updated_at.trim().is_empty() {
                now.clone()
            } else {
                row.price_updated_at
            },
            if row.price_updated_by_store_id.trim().is_empty() {
                store_id.clone()
            } else {
                row.price_updated_by_store_id
            },
        ),
        Some(row) => (row.id, now.clone(), store_id.clone()),
        None => (
            norm.clean_id
                .clone()
                .unwrap_or_else(|| format!("prod-{}", Uuid::new_v4())),
            now.clone(),
            store_id.clone(),
        ),
    };

    let dept_id = ensure_default_department(&tx, &norm.category)?;
    let is_active_int: i64 = if norm.active { 1 } else { 0 };
    tx.execute(
        "INSERT INTO products (
            id, department_id, sku, barcode, name, label_text, size, color,
            price_cents, cost_cents, price_updated_at, price_updated_by_store_id,
            is_active, created_at, updated_at
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?14)
         ON CONFLICT(id) DO UPDATE SET
           department_id = excluded.department_id,
           sku = excluded.sku,
           barcode = excluded.barcode,
           name = excluded.name,
           label_text = excluded.label_text,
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
            norm.sku,
            norm.barcode,
            norm.name,
            norm.label_text,
            norm.size,
            norm.color,
            norm.price_cents,
            norm.cost_cents,
            price_updated_at,
            price_updated_by_store_id,
            is_active_int,
            now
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
        "sku": norm.sku,
        "barcode": norm.barcode,
        "name": norm.name,
        "labelText": norm.label_text,
        "category": norm.category,
        "size": norm.size,
        "color": norm.color,
        "priceCents": norm.price_cents,
        "costCents": norm.cost_cents,
        "priceUpdatedAt": price_updated_at,
        "priceUpdatedByStoreId": price_updated_by_store_id,
        "active": norm.active,
    });
    enqueue_outbox(&tx, &store_id, "product", &product_id, "upsert", &payload)?;
    tx.commit().map_err(|e| e.to_string())?;

    get_single_product_stock(&conn, &store_id, &product_id)
}

pub fn upsert_product_headless(
    state: &AppState,
    input: ProductUpsertInput,
) -> Result<ProductStockDto, String> {
    let norm = normalize_product_input(input)?;
    upsert_product_with_account(state, norm, None)
}

#[tauri::command]
pub async fn list_stores(
    state: tauri::State<'_, AppState>,
    cashier_nonce: Option<String>,
) -> Result<Vec<StoreDto>, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock =
        crate::cashier::authorize(&state, nonce, "stock_local|reports_local|restock").await?;
    let scope = if super::local_scope(&state, "reports")?.is_none()
        || super::local_scope(&state, "stock_other")?.is_none()
    {
        // Broad selectors must be refreshed before disclosing the directory.
        crate::cashier::refresh(&state).await?;
        if super::local_scope(&state, "reports")?.is_none() {
            None
        } else {
            super::local_scope(&state, "stock_other")?
        }
    } else {
        Some(active_store_id(&*state.conn()?)?)
    };
    stores_for(&state, scope)
}

#[tauri::command]
pub async fn list_product_store_inventories(
    state: tauri::State<'_, AppState>,
    product_id: String,
    cashier_nonce: Option<String>,
) -> Result<Vec<ProductStoreStockDto>, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "stock_other").await?;
    let scope = super::local_scope(&state, "stock_other")?;
    product_store_inventories_for(&state, product_id, scope)
}

#[tauri::command]
pub async fn search_products(
    state: tauri::State<'_, AppState>,
    query: String,
    limit: Option<i64>,
    cashier_nonce: Option<String>,
) -> Result<Vec<ProductStockDto>, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "products_read").await?;
    let conn = state.conn()?;
    let account = crate::cashier::current(&conn)?.ok_or(DENIED)?.account;
    // A catalog-only reader has no stock scope. Never join its rows to inventory.
    let scope = if account.allows("stock_local") {
        active_store_id(&conn)?
    } else {
        String::new()
    };
    query_product_stock(
        &conn,
        &scope,
        &query,
        limit.unwrap_or(50).clamp(1, 500),
        true,
    )
}

#[tauri::command]
pub async fn upsert_product(
    state: tauri::State<'_, AppState>,
    input: ProductUpsertInput,
    cashier_nonce: Option<String>,
) -> Result<ProductStockDto, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "catalog|prices").await?;
    let norm = normalize_product_input(input)?;
    let account = {
        let conn = state.conn()?;
        crate::cashier::current(&conn)?
            .map(|s| s.account)
            .ok_or(DENIED)?
    };
    upsert_product_with_account(&state, norm, Some(&account))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeneratedBarcodeDto {
    pub barcode: String,
    pub symbology: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintLabelResultDto {
    pub copies: u16,
    pub symbology: String,
    pub printer_name: String,
    pub effective_label_text: String,
    pub formatted_price: String,
}

pub fn generate_product_barcode_headless(
    state: &AppState,
    size: Option<String>,
) -> Result<GeneratedBarcodeDto, String> {
    let conn = state.conn()?;
    let mut exact = HashSet::new();
    let mut normalized = HashSet::new();
    let mut stmt = conn
        .prepare("SELECT barcode FROM products")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    for row in rows {
        let raw = row.map_err(|e| e.to_string())?;
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            exact.insert(trimmed.to_string());
            let key = normalize_barcode_key(trimmed);
            if !key.is_empty() {
                normalized.insert(key);
            }
        }
    }
    let barcode = generate_next_upce(size.as_deref(), |upce, key| {
        let upce_norm = normalize_barcode_key(upce);
        let key_norm = normalize_barcode_key(key);
        Ok(exact.contains(upce)
            || exact.contains(key)
            || normalized.contains(&upce_norm)
            || normalized.contains(&key_norm))
    })
    .map_err(|e| e.to_string())?;
    Ok(GeneratedBarcodeDto {
        barcode,
        symbology: "upc_e".to_string(),
    })
}

pub fn print_product_label_headless(
    state: &AppState,
    product_id: String,
    copies: u16,
) -> Result<PrintLabelResultDto, String> {
    if !(1..=100).contains(&copies) {
        return Err("La cantidad de etiquetas debe ser entre 1 y 100.".to_string());
    }
    let (data, cfg) = {
        let conn = state.conn()?;
        let row: (String, String, Option<String>, Option<String>, i64) = conn
            .query_row(
                "SELECT barcode, name, label_text, size, price_cents FROM products WHERE id = ?1 LIMIT 1",
                params![product_id.trim()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "Producto no encontrado.".to_string())?;
        let cfg = load_label_printer_config(&conn)?;
        (
            LabelData {
                barcode: row.0,
                product_name: row.1,
                label_text: row.2,
                size: row.3,
                price_cents: row.4,
            },
            cfg,
        )
    };
    let symbology = match classify_symbology(&data.barcode).map_err(|e| e.to_string())? {
        LabelSymbology::UpcE => "upc_e",
        LabelSymbology::Code128 => "code128",
    };
    let bytes = render_label_epl(&data, &cfg.config, copies).map_err(|e| e.to_string())?;
    dispatch_label_bytes(&cfg, &state.mock_label_printer, &bytes)?;
    let effective = effective_label_text(
        data.label_text.as_deref(),
        &data.product_name,
        data.size.as_deref(),
    );
    Ok(PrintLabelResultDto {
        copies,
        symbology: symbology.to_string(),
        printer_name: cfg.label_printer_name,
        effective_label_text: effective,
        formatted_price: format_label_price(data.price_cents),
    })
}

#[tauri::command]
pub async fn generate_product_barcode(
    state: tauri::State<'_, AppState>,
    size: Option<String>,
    cashier_nonce: Option<String>,
) -> Result<GeneratedBarcodeDto, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "catalog").await?;
    generate_product_barcode_headless(&state, size)
}

#[tauri::command]
pub async fn print_product_label(
    state: tauri::State<'_, AppState>,
    product_id: String,
    copies: u16,
    cashier_nonce: Option<String>,
) -> Result<PrintLabelResultDto, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "products_read").await?;
    print_product_label_headless(&state, product_id, copies)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{ProductUpsertInput, DEFAULT_STORE_ID};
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
                label_text: None,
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
    fn product_store_inventories_respects_local_scope() {
        let state = AppState::open_in_memory().unwrap();
        let prod = upsert_test_product(&state, "750SCOPE01", "Playera Scope");
        let other_store = Uuid::new_v4().to_string();
        {
            let conn = state.conn().unwrap();
            let now = Utc::now().to_rfc3339();
            conn.execute(
                "INSERT INTO stores (id, code, name, role, is_active, created_at, updated_at)
                 VALUES (?1, 'SAT-SCOPE', 'Sucursal Scope', 'satellite', 1, ?2, ?2)",
                params![other_store, now],
            )
            .unwrap();
        }
        let all = product_store_inventories_for(&state, prod.id.clone(), None).unwrap();
        assert_eq!(all.len(), 2);
        let scoped =
            product_store_inventories_for(&state, prod.id, Some(DEFAULT_STORE_ID.to_string()))
                .unwrap();
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].store_id, DEFAULT_STORE_ID);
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

        let search_res =
            search_products_headless(&state, "00350325".to_string(), Some(10)).unwrap();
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
