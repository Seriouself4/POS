use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Utc};
use pos_core::catalog_normalize::OriginType;
use pos_core::domain::inventory::{TEMP_ALLOW_ZERO_STOCK_QUICK_ADD, TEMP_ZERO_STOCK_REASON};
use pos_core::reports::split_legacy_name_and_size;
use pos_core::search::normalize_text;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::commands::catalog::{get_single_product_stock, query_product_stock_from_state};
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
    let target_store_id = {
        let conn = state.conn()?;
        resolve_target_store_id(&conn, store_id)?
    };
    query_product_stock_from_state(
        state,
        &target_store_id,
        query.as_deref().unwrap_or(""),
        500,
        true,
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
    match delta_qty.checked_abs() {
        Some(abs) if abs <= crate::commands::MAX_DELTA => {}
        _ => {
            return Err(format!(
                "delta_qty magnitude must not exceed {}",
                crate::commands::MAX_DELTA
            ));
        }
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

    let new_qty = current_qty
        .checked_add(delta_qty)
        .ok_or_else(|| "Stock quantity overflow".to_string())?;
    if delta_qty < 0 && new_qty < 0 {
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
    if qty <= 0 || qty > crate::commands::MAX_QTY {
        return Err(format!(
            "qty must be between 1 and {}",
            crate::commands::MAX_QTY
        ));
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

    let new_qty = current_qty
        .checked_add(qty)
        .ok_or_else(|| "Stock quantity overflow".to_string())?;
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

use pos_core::inventory_report::{
    aggregate_inventory, inventory_summary_to_csv, InventoryItem, InventorySummaryQuery,
    InventorySummaryResponse,
};

fn parse_origin_type(raw: Option<String>) -> OriginType {
    raw.as_deref()
        .and_then(|s| s.parse::<OriginType>().ok())
        .unwrap_or(OriginType::Manufactured)
}

fn days_since_rfc3339(raw: Option<&str>, now: DateTime<Utc>) -> Option<i64> {
    let ts = DateTime::parse_from_rfc3339(raw?.trim())
        .ok()?
        .with_timezone(&Utc);
    Some((now - ts).num_days().max(0))
}

pub fn query_inventory_summary_sqlite(
    conn: &Connection,
    query: &InventorySummaryQuery,
    store_id: &str,
    offline_fallback: bool,
) -> Result<InventorySummaryResponse, String> {
    let is_all_stores = query.all_stores || query.store_id.as_deref() == Some("__all__");
    let now = Utc::now();

    let mut aliases_by_product: HashMap<String, Vec<String>> = HashMap::new();
    let mut alias_stmt = conn
        .prepare("SELECT product_id, barcode FROM legacy_scan_aliases ORDER BY barcode ASC")
        .map_err(|e| e.to_string())?;
    let alias_rows = alias_stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(|e| e.to_string())?;
    for row in alias_rows {
        let (product_id, barcode) = row.map_err(|e| e.to_string())?;
        let trimmed = barcode.trim();
        if !trimmed.is_empty() {
            aliases_by_product
                .entry(product_id)
                .or_default()
                .push(trimmed.to_string());
        }
    }

    if is_all_stores {
        let mut stmt = conn
            .prepare(
                "SELECT p.id, p.sku, p.barcode, p.name, COALESCE(pg.name, ''), COALESCE(d.name, 'General'),
                        COALESCE(p.color, ''), COALESCE(p.size, ''), si.quantity,
                        COALESCE(holds.apartados, 0), COALESCE(holds.reserved, 0), COALESCE(si.min_stock, p.min_stock),
                        s.id, s.code, s.name,
                        COALESCE(p.origin_type, d.origin_type, 'manufactured'),
                        sales.last_sold_at
                 FROM stores s
                 CROSS JOIN products p
                 LEFT JOIN product_groups pg ON pg.id = p.group_id
                 LEFT JOIN departments d ON d.id = p.department_id AND d.deleted_at IS NULL
                 LEFT JOIN store_inventory si ON si.product_id = p.id AND si.store_id = s.id
                 LEFT JOIN (
                     SELECT l.store_id, li.product_id, SUM(li.quantity) apartados,
                            SUM(CASE WHEN l.stock_already_deducted = 0 THEN li.quantity ELSE 0 END) reserved
                     FROM layaway_items li JOIN layaways l ON l.id = li.layaway_id
                     WHERE l.status = 'open' GROUP BY l.store_id, li.product_id
                 ) holds ON holds.store_id = s.id AND holds.product_id = p.id
                 LEFT JOIN (
                     SELECT st.store_id, sti.product_id, MAX(st.sold_at) last_sold_at
                     FROM sales_ticket_items sti
                     JOIN sales_tickets st ON st.id = sti.ticket_id
                     WHERE st.status = 'completed'
                     GROUP BY st.store_id, sti.product_id
                 ) sales ON sales.store_id = s.id AND sales.product_id = p.id
                 WHERE s.is_active = 1 AND p.is_active = 1
                 ORDER BY s.code ASC, p.id ASC",
            )
            .map_err(|e| e.to_string())?;
        let items = stmt
            .query_map([], |r| {
                let product_id: String = r.get(0)?;
                let legacy_barcodes = aliases_by_product
                    .get(&product_id)
                    .cloned()
                    .unwrap_or_default();
                let last_sold_at: Option<String> = r.get(16)?;
                let days_since_last_sale = days_since_rfc3339(last_sold_at.as_deref(), now);
                Ok(InventoryItem {
                    product_id,
                    sku: r.get(1)?,
                    barcode: r.get(2)?,
                    name: r.get(3)?,
                    estilo: r.get(4)?,
                    category: r.get(5)?,
                    color: r.get(6)?,
                    size: r.get(7)?,
                    stock_qty: r.get::<_, Option<i64>>(8)?.unwrap_or_default(),
                    stock_missing: matches!(r.get_ref(8)?, rusqlite::types::ValueRef::Null),
                    apartados_qty: r.get(9)?,
                    reserved_un_deducted_qty: r.get(10)?,
                    min_stock: r.get(11)?,
                    store_id: r.get(12)?,
                    store_code: r.get(13)?,
                    store_name: r.get(14)?,
                    origin_type: parse_origin_type(r.get(15)?),
                    last_sold_at,
                    days_since_last_sale,
                    legacy_barcodes,
                    ..Default::default()
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        return Ok(aggregate_inventory(
            items,
            query,
            "__all__".into(),
            "Todas las sucursales".into(),
            offline_fallback,
        ));
    }

    let (store_code, store_name): (String, String) = conn
        .query_row(
            "SELECT code, name FROM stores WHERE id = ?1",
            [store_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| e.to_string())?;

    let mut stmt = conn
        .prepare(
            "SELECT p.id, p.sku, p.barcode, p.name, COALESCE(pg.name, ''), COALESCE(d.name, 'General'),
                    COALESCE(p.color, ''), COALESCE(p.size, ''), si.quantity,
                    COALESCE(holds.apartados, 0), COALESCE(holds.reserved, 0), COALESCE(si.min_stock, p.min_stock),
                    COALESCE(p.origin_type, d.origin_type, 'manufactured'),
                    sales.last_sold_at
             FROM products p
             LEFT JOIN product_groups pg ON pg.id = p.group_id
             LEFT JOIN departments d ON d.id = p.department_id AND d.deleted_at IS NULL
             LEFT JOIN store_inventory si ON si.product_id = p.id AND si.store_id = ?1
             LEFT JOIN (
                 SELECT li.product_id, SUM(li.quantity) apartados,
                        SUM(CASE WHEN l.stock_already_deducted = 0 THEN li.quantity ELSE 0 END) reserved
                 FROM layaway_items li JOIN layaways l ON l.id = li.layaway_id
                 WHERE l.status = 'open' AND l.store_id = ?1 GROUP BY li.product_id
             ) holds ON holds.product_id = p.id
             LEFT JOIN (
                 SELECT sti.product_id, MAX(st.sold_at) last_sold_at
                 FROM sales_ticket_items sti
                 JOIN sales_tickets st ON st.id = sti.ticket_id
                 WHERE st.status = 'completed' AND st.store_id = ?1
                 GROUP BY sti.product_id
             ) sales ON sales.product_id = p.id
             WHERE p.is_active = 1",
        )
        .map_err(|e| e.to_string())?;
    let items = stmt
        .query_map([store_id], |r| {
            let product_id: String = r.get(0)?;
            let legacy_barcodes = aliases_by_product
                .get(&product_id)
                .cloned()
                .unwrap_or_default();
            let last_sold_at: Option<String> = r.get(13)?;
            let days_since_last_sale = days_since_rfc3339(last_sold_at.as_deref(), now);
            Ok(InventoryItem {
                product_id,
                sku: r.get(1)?,
                barcode: r.get(2)?,
                name: r.get(3)?,
                estilo: r.get(4)?,
                category: r.get(5)?,
                color: r.get(6)?,
                size: r.get(7)?,
                stock_qty: r.get::<_, Option<i64>>(8)?.unwrap_or_default(),
                stock_missing: matches!(r.get_ref(8)?, rusqlite::types::ValueRef::Null),
                apartados_qty: r.get(9)?,
                reserved_un_deducted_qty: r.get(10)?,
                min_stock: r.get(11)?,
                store_id: store_id.into(),
                store_code: store_code.clone(),
                store_name: store_name.clone(),
                origin_type: parse_origin_type(r.get(12)?),
                last_sold_at,
                days_since_last_sale,
                legacy_barcodes,
                ..Default::default()
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(aggregate_inventory(
        items,
        query,
        store_id.into(),
        store_name,
        offline_fallback,
    ))
}

async fn inventory_summary_authorized(
    state: &AppState,
    query: InventorySummaryQuery,
) -> Result<InventorySummaryResponse, String> {
    let is_all_stores = query.all_stores || query.store_id.as_deref() == Some("__all__");
    let (local, target, offline, server_url, token, session_token) = {
        let conn = state.conn()?;
        let local = active_store_id(&conn)?;
        let actor = crate::cashier::current(&conn)?.ok_or(DENIED)?;
        let target = if is_all_stores {
            "__all__".to_string()
        } else {
            query
                .store_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&local)
                .to_string()
        };
        if (is_all_stores || target != local) && !actor.account.allows("stock_other") {
            return Err(DENIED.into());
        }
        if !is_all_stores && target == local && !actor.account.allows("stock_local") {
            return Err(DENIED.into());
        }
        let offline: bool = conn
            .query_row("SELECT offline FROM current_actor", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        (
            local,
            target,
            offline,
            crate::db::get_setting(&conn, "server_url")?.unwrap_or_default(),
            crate::db::get_setting(&conn, "sync_token")?.unwrap_or_default(),
            actor.token,
        )
    };
    if (is_all_stores || target != local) && !offline && !server_url.trim().is_empty() {
        if !is_all_stores {
            super::check_stock(state, Some(&target))?;
        }
        let mut remote_query = query.clone();
        remote_query.all_stores = is_all_stores;
        remote_query.store_id = if is_all_stores {
            Some("__all__".into())
        } else {
            Some(target.clone())
        };
        let result = state
            .http
            .get(format!(
                "{}/api/v1/admin/reports/inventory",
                server_url.trim().trim_end_matches('/')
            ))
            .bearer_auth(token.trim())
            .header("x-cashier-session", session_token)
            .query(&remote_query)
            .timeout(std::time::Duration::from_secs(10))
            .send()
            .await;
        match result {
            Ok(response) if response.status().is_success() => {
                let report = response
                    .json::<InventorySummaryResponse>()
                    .await
                    .map_err(|e| e.to_string())?;
                if !is_all_stores
                    && (report.store_id != target
                        || report
                            .rows
                            .iter()
                            .flat_map(|r| &r.items)
                            .any(|i| i.store_id != target))
                {
                    return Err("Respuesta de inventario fuera de alcance".into());
                }
                return Ok(report);
            }
            Ok(response) if !is_all_stores => {
                return Err(format!(
                    "Inventario remoto rechazado ({})",
                    response.status()
                ))
            }
            Ok(_) => {}
            Err(e) if !is_all_stores && !e.is_connect() && !e.is_timeout() => {
                return Err(e.to_string())
            }
            Err(_) => {}
        }
    }
    if is_all_stores {
        let mut fallback_query = query;
        fallback_query.all_stores = true;
        fallback_query.store_id = Some("__all__".into());
        let conn = state.conn()?;
        return query_inventory_summary_sqlite(&conn, &fallback_query, &local, true);
    }
    // Offline fallback is always restricted to the active store and its grant.
    if !super::account(state)?.allows("stock_local") {
        return Err(DENIED.into());
    }
    let conn = state.conn()?;
    query_inventory_summary_sqlite(&conn, &query, &local, offline || target != local)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InventoryFilterOptionsDto {
    pub estilos: Vec<String>,
    pub sizes: Vec<String>,
    pub categories: Vec<String>,
}

fn insert_display_label(map: &mut BTreeMap<String, String>, raw: &str) {
    let label = raw.trim();
    if label.is_empty() {
        return;
    }
    let key = normalize_text(label);
    if key.is_empty() {
        return;
    }
    let score = |s: &str| {
        (
            s.chars().filter(|c| !c.is_ascii()).count(),
            s.chars().filter(|c| c.is_uppercase()).count(),
        )
    };
    map.entry(key)
        .and_modify(|existing| {
            let new_s = score(label);
            let old_s = score(existing);
            if new_s > old_s || (new_s == old_s && label < existing.as_str()) {
                *existing = label.to_string();
            }
        })
        .or_insert_with(|| label.to_string());
}

pub fn get_inventory_filter_options_headless(
    state: &AppState,
) -> Result<InventoryFilterOptionsDto, String> {
    let conn = state.conn()?;
    let mut stmt = conn
        .prepare(
            "SELECT p.name, COALESCE(pg.name, ''), COALESCE(p.size, ''), COALESCE(d.name, 'General')
             FROM products p
             LEFT JOIN product_groups pg ON pg.id = p.group_id
             LEFT JOIN departments d ON d.id = p.department_id AND d.deleted_at IS NULL
             WHERE p.is_active = 1
             ORDER BY p.id ASC",
        )
        .map_err(|e| e.to_string())?;

    let mut estilos: BTreeMap<String, String> = BTreeMap::new();
    let mut sizes: BTreeMap<String, String> = BTreeMap::new();
    let mut categories: BTreeMap<String, String> = BTreeMap::new();

    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })
        .map_err(|e| e.to_string())?;

    for row in rows {
        let (name, pg_name, raw_size, category) = row.map_err(|e| e.to_string())?;
        let trimmed_size = raw_size.trim();
        let (base_name, parsed_size) = split_legacy_name_and_size(
            &name,
            if trimmed_size.is_empty() {
                None
            } else {
                Some(trimmed_size)
            },
        );
        let estilo = if !pg_name.trim().is_empty() {
            pg_name.trim()
        } else {
            base_name.trim()
        };
        insert_display_label(&mut estilos, estilo);
        let size = if !trimmed_size.is_empty() {
            trimmed_size
        } else {
            parsed_size.as_deref().unwrap_or("").trim()
        };
        insert_display_label(&mut sizes, size);
        insert_display_label(&mut categories, &category);
    }

    Ok(InventoryFilterOptionsDto {
        estilos: estilos.into_values().collect(),
        sizes: sizes.into_values().collect(),
        categories: categories.into_values().collect(),
    })
}

#[tauri::command]
pub async fn get_inventory_filter_options(
    state: tauri::State<'_, AppState>,
    cashier_nonce: Option<String>,
) -> Result<InventoryFilterOptionsDto, String> {
    let _lock = crate::cashier::authorize(
        &state,
        cashier_nonce.as_deref().ok_or(DENIED)?,
        "stock_local|stock_other",
    )
    .await?;
    get_inventory_filter_options_headless(&state)
}

#[tauri::command]
pub async fn get_inventory_summary(
    state: tauri::State<'_, AppState>,
    query: InventorySummaryQuery,
    cashier_nonce: Option<String>,
) -> Result<InventorySummaryResponse, String> {
    let _lock = crate::cashier::authorize(
        &state,
        cashier_nonce.as_deref().ok_or(DENIED)?,
        "stock_local|stock_other",
    )
    .await?;
    inventory_summary_authorized(&state, query).await
}

#[tauri::command]
pub async fn export_inventory_summary_csv(
    state: tauri::State<'_, AppState>,
    query: InventorySummaryQuery,
    filename_hint: Option<String>,
    expected_scope: super::reports::ExportScope,
    cashier_nonce: Option<String>,
) -> Result<super::reports::CsvExportResultDto, String> {
    let _lock = crate::cashier::authorize(
        &state,
        cashier_nonce.as_deref().ok_or(DENIED)?,
        "stock_local|stock_other",
    )
    .await?;
    let report = inventory_summary_authorized(&state, query).await?;
    expected_scope.check(Some(&report.store_id), report.offline_fallback)?;
    let csv_content = inventory_summary_to_csv(&report);
    let hint = filename_hint.unwrap_or_else(|| "inventario".into());
    let name: String = hint
        .trim_end_matches(".csv")
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(100)
        .collect();
    let filename = format!("{}-{}.csv", name, Uuid::new_v4());
    let downloads = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|home| std::path::PathBuf::from(home).join("Downloads"));
    let target_dir = downloads
        .filter(|dir| std::fs::create_dir_all(dir).is_ok())
        .unwrap_or_else(|| {
            state
                .db_path
                .parent()
                .unwrap_or(std::path::Path::new("."))
                .join("exports")
        });
    std::fs::create_dir_all(&target_dir).map_err(|e| e.to_string())?;
    let saved_path = target_dir.join(&filename);
    let temp_path = saved_path.with_extension("tmp");
    std::fs::write(&temp_path, &csv_content).map_err(|e| e.to_string())?;
    if let Err(e) = std::fs::rename(&temp_path, &saved_path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(e.to_string());
    }
    Ok(super::reports::CsvExportResultDto {
        filename,
        saved_path: saved_path.to_string_lossy().into_owned(),
        csv_content,
    })
}

#[cfg(test)]
mod summary_tests {
    use super::*;
    #[test]
    fn sqlite_summary_keeps_all_products_and_counts_only_local_reservations() {
        let conn = Connection::open_in_memory().unwrap();
        pos_core::db::sqlite::apply_migrations(&conn).unwrap();
        conn.execute_batch(
            "INSERT INTO stores(id,code,name,role,created_at,updated_at) VALUES
               ('local','L','Local','master','now','now'),('other','O','Other','satellite','now','now');
             WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<501)
             INSERT INTO products(id,barcode,name,color,price_updated_at,price_updated_by_store_id,created_at,updated_at)
                SELECT 'p'||x,'b'||x,'Jeans 32','STR BLEACH HS','now','local','now','now' FROM n;
             INSERT INTO store_inventory(store_id,product_id,quantity,updated_at) VALUES
                ('local','p1',7,'now'),('other','p1',99,'now');
             INSERT INTO layaways(id,store_id,client_name_snapshot,status,total_cents,remaining_cents,stock_already_deducted,opened_at,updated_at) VALUES
                ('l1','local','Fixture','open',100,100,0,'now','now'),
                ('l2','local','Fixture','open',100,100,1,'now','now'),
                ('l3','other','Fixture','open',100,100,0,'now','now'),
                ('l4','local','Fixture','cancelled',100,100,0,'now','now');
             INSERT INTO layaway_items(id,layaway_id,product_id,barcode_snapshot,product_name_snapshot,quantity,unit_price_cents,line_total_cents) VALUES
                ('i1','l1','p1','b1','Jeans 32',2,100,200),
                ('i2','l2','p1','b1','Jeans 32',3,100,300),
                ('i3','l3','p1','b1','Jeans 32',4,100,400),
                ('i4','l4','p1','b1','Jeans 32',5,100,500);"
        ).unwrap();
        let query = InventorySummaryQuery::default();
        let report = query_inventory_summary_sqlite(&conn, &query, "local", false).unwrap();
        assert_eq!(report.totals.sku_count, 501);
        assert_eq!(report.totals.stock_qty, 7);
        assert!(report.totals.stock_partial);
        let items = &report.rows[0].items;
        assert!(!items.iter().find(|i| i.product_id == "p1").unwrap().stock_missing);
        assert!(items.iter().find(|i| i.product_id == "p2").unwrap().stock_missing);
        assert_eq!(report.totals.apartados_qty, 5);
        assert_eq!(report.totals.reserved_un_deducted_qty, 2);
        assert_eq!(report.totals.available_qty, 5);
        assert_eq!(report.rows[0].label, "Stretch indigo");
        let report = query_inventory_summary_sqlite(
            &conn,
            &InventorySummaryQuery {
                size: Some("32".into()),
                stock_filter: pos_core::inventory_report::StockFilter::InStock,
                ..query
            },
            "local",
            false,
        )
        .unwrap();
        assert_eq!(report.totals.sku_count, 1);
    }
}
