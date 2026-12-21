use chrono::Utc;
use pos_core::domain::inventory::{TEMP_ALLOW_ZERO_STOCK_QUICK_ADD, TEMP_ZERO_STOCK_REASON};
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use crate::commands::catalog::{get_single_product_stock, query_product_stock};
use crate::db::{active_store_id, enqueue_outbox, AppState, ProductStockDto};

const DENIED: &str = "Sesión vencida o sin permiso. Inicia sesión de nuevo.";

fn resolve_target_store_id(conn: &Connection, store_id: Option<String>) -> Result<String, String> {
    let target = match store_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => id.to_string(),
        None => active_store_id(conn)?,
    };
    let exists: Option<String> = conn
        .query_row(
            "SELECT id FROM stores WHERE id = ?1",
            params![target],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if exists.is_none() {
        return Err(format!("Store '{target}' not found"));
    }
    Ok(target)
}

pub fn list_inventory_headless(
    state: &AppState,
    query: Option<String>,
    store_id: Option<String>,
) -> Result<Vec<ProductStockDto>, String> {
    let conn = state.conn()?;
    let target_store_id = resolve_target_store_id(&conn, store_id)?;
    query_product_stock(
        &conn,
        &target_store_id,
        query.as_deref().unwrap_or(""),
        500,
        false,
    )
}

pub fn adjust_inventory_headless(
    state: &AppState,
    product_id: String,
    delta_qty: i64,
    reason: String,
    store_id: Option<String>,
) -> Result<ProductStockDto, String> {
    if delta_qty == 0 {
        return Err("delta_qty must be non-zero".to_string());
    }
    let mut conn = state.conn()?;
    let active_id = active_store_id(&conn)?;
    let target_store_id = resolve_target_store_id(&conn, store_id)?;
    let now = Utc::now().to_rfc3339();
    let tx = conn.transaction().map_err(|e| e.to_string())?;

    let exists: Option<String> = tx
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

    let current_qty: i64 = tx
        .query_row(
            "SELECT quantity FROM store_inventory WHERE store_id = ?1 AND product_id = ?2",
            params![target_store_id, product_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .unwrap_or(0);

    let new_qty = current_qty + delta_qty;
    if new_qty < 0 {
        return Err(format!(
            "Insufficient stock: current {current_qty}, delta {delta_qty}"
        ));
    }

    tx.execute(
        "INSERT INTO store_inventory (store_id, product_id, quantity, min_stock, updated_at)
         VALUES (?1, ?2, ?3, 0, ?4)
         ON CONFLICT(store_id, product_id) DO UPDATE SET
           quantity = excluded.quantity,
           updated_at = excluded.updated_at",
        params![target_store_id, product_id, new_qty, now],
    )
    .map_err(|e| e.to_string())?;

    let movement_id = format!("mov-{}", Uuid::new_v4());
    let event_id = Uuid::new_v4().to_string();
    let note = if reason.trim().is_empty() {
        "Ajuste maestro"
    } else {
        reason.trim()
    };
    tx.execute(
        "INSERT INTO inventory_movements (
            id, event_id, store_id, product_id, delta, reason, reference_id,
            authorized_by_store_id, cashier_id, created_at
         )
         VALUES (?1, ?2, ?3, ?4, ?5, 'master_adjustment', NULL, ?6, NULL, ?7)",
        params![
            movement_id,
            event_id,
            target_store_id,
            product_id,
            delta_qty,
            active_id,
            now
        ],
    )
    .map_err(|e| e.to_string())?;

    let payload = serde_json::json!({
        "movementId": movement_id,
        "storeId": target_store_id,
        "authorizedByStoreId": active_id,
        "productId": product_id,
        "deltaQty": delta_qty,
        "newQty": new_qty,
        "reason": "master_adjustment",
        "notes": note,
    });
    enqueue_outbox(
        &tx,
        &target_store_id,
        "inventory_movement",
        &movement_id,
        "insert",
        &payload,
    )?;

    tx.commit().map_err(|e| e.to_string())?;
    get_single_product_stock(&conn, &target_store_id, &product_id)
}

pub fn quick_add_zero_stock_headless(
    state: &AppState,
    product_id: String,
    qty: i64,
) -> Result<ProductStockDto, String> {
    if !TEMP_ALLOW_ZERO_STOCK_QUICK_ADD {
        return Err("Zero-stock quick add is currently disabled".to_string());
    }
    if qty <= 0 {
        return Err("qty must be greater than zero".to_string());
    }

    let mut conn = state.conn()?;
    let store_id = active_store_id(&conn)?;
    let now = Utc::now().to_rfc3339();
    let tx = conn.transaction().map_err(|e| e.to_string())?;

    let exists: Option<String> = tx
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

    let current_qty: i64 = tx
        .query_row(
            "SELECT quantity FROM store_inventory WHERE store_id = ?1 AND product_id = ?2",
            params![store_id, product_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .unwrap_or(0);

    if current_qty > 0 {
        return Err(format!(
            "Quick-add is only allowed when current stock is zero or negative (current: {current_qty})"
        ));
    }

    let new_qty = current_qty + qty;
    tx.execute(
        "INSERT INTO store_inventory (store_id, product_id, quantity, min_stock, updated_at)
         VALUES (?1, ?2, ?3, 0, ?4)
         ON CONFLICT(store_id, product_id) DO UPDATE SET
           quantity = excluded.quantity,
           updated_at = excluded.updated_at",
        params![store_id, product_id, new_qty, now],
    )
    .map_err(|e| e.to_string())?;

    let movement_id = format!("mov-{}", Uuid::new_v4());
    let event_id = Uuid::new_v4().to_string();
    tx.execute(
        "INSERT INTO inventory_movements (
            id, event_id, store_id, product_id, delta, reason, reference_id,
            authorized_by_store_id, cashier_id, created_at
         )
         VALUES (?1, ?2, ?3, ?4, ?5, 'master_adjustment', NULL, ?3, NULL, ?6)",
        params![movement_id, event_id, store_id, product_id, qty, now],
    )
    .map_err(|e| e.to_string())?;

    let payload = serde_json::json!({
        "movementId": movement_id,
        "storeId": store_id,
        "productId": product_id,
        "deltaQty": qty,
        "newQty": new_qty,
        "reason": TEMP_ZERO_STOCK_REASON,
    });
    enqueue_outbox(
        &tx,
        &store_id,
        "inventory_movement",
        &movement_id,
        "insert",
        &payload,
    )?;

    tx.commit().map_err(|e| e.to_string())?;
    get_single_product_stock(&conn, &store_id, &product_id)
}

#[tauri::command]
pub async fn list_inventory(
    state: tauri::State<'_, AppState>,
    query: Option<String>,
    store_id: Option<String>,
    cashier_nonce: Option<String>,
) -> Result<Vec<ProductStockDto>, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let local = active_store_id(&*state.conn()?)?;
    let normalized_store_id = store_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty());
    let grant = if normalized_store_id.is_some_and(|id| id != local) {
        "stock_other"
    } else {
        "stock_local"
    };
    let _lock = crate::cashier::authorize(&state, nonce, grant).await?;
    super::check_stock(&state, normalized_store_id)?;
    list_inventory_headless(&state, query, normalized_store_id.map(str::to_string))
}

#[tauri::command]
pub async fn adjust_inventory(
    state: tauri::State<'_, AppState>,
    product_id: String,
    delta_qty: i64,
    reason: String,
    store_id: Option<String>,
    cashier_nonce: Option<String>,
) -> Result<ProductStockDto, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "adjustments").await?;
    super::check_stock(&state, store_id.as_deref())?;
    adjust_inventory_headless(&state, product_id, delta_qty, reason, store_id)
}

#[tauri::command]
pub async fn quick_add_zero_stock(
    state: tauri::State<'_, AppState>,
    product_id: String,
    qty: i64,
    cashier_nonce: Option<String>,
) -> Result<ProductStockDto, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "adjustments").await?;
    quick_add_zero_stock_headless(&state, product_id, qty)
}
