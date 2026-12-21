use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use pos_core::reports::{
    aggregate_sales_lines, sales_report_to_csv, split_legacy_name_and_size, RawSaleLine,
    ResetRestockQueueResponseDto, RestockQueueItemDto, RestockQueueResponseDto, SalesGroupBy,
    SalesReportResponseDto,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::{get_setting, set_setting, AppState};

const DENIED: &str = "Sesión vencida o sin permiso. Inicia sesión de nuevo.";

const RESTOCK_CUTOFF_SETTING_KEY: &str = "restock_cutoff_utc";
const RESTOCK_PINNED_STORE_SETTING_KEY: &str = "restock_pinned_store_id";
const REMOTE_TIMEOUT_SECS: u64 = 10;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestockPreferencesDto {
    pub pinned_store_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CsvExportResultDto {
    pub filename: String,
    pub saved_path: String,
    pub csv_content: String,
}

fn trim_non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn parse_rfc3339_utc(raw: &str, field: &str) -> Result<DateTime<Utc>, String> {
    DateTime::parse_from_rfc3339(raw.trim())
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| format!("Invalid RFC3339 timestamp for {field}: {e}"))
}

fn parse_product_uuid(id: &str) -> Uuid {
    Uuid::parse_str(id).unwrap_or_else(|_| {
        // Deterministic 128-bit FNV-1a fallback when legacy/test product IDs are not UUIDs.
        let mut h1: u64 = 0xcbf29ce484222325;
        let mut h2: u64 = 0xaf63bd4c8601b7df;
        for &b in id.as_bytes() {
            h1 ^= u64::from(b);
            h1 = h1.wrapping_mul(0x100000001b3);
            h2 ^= u64::from(b).wrapping_add(0x9e);
            h2 = h2.wrapping_mul(0x100000001b3);
        }
        let mut bytes = [0u8; 16];
        bytes[..8].copy_from_slice(&h1.to_be_bytes());
        bytes[8..].copy_from_slice(&h2.to_be_bytes());
        Uuid::from_bytes(bytes)
    })
}

fn sales_group_by_param(group_by: SalesGroupBy) -> &'static str {
    match group_by {
        SalesGroupBy::Category => "category",
        SalesGroupBy::ProductColor => "product_color",
        SalesGroupBy::ProductColorSize => "product_color_size",
        SalesGroupBy::SkuDetail => "sku_detail",
    }
}

fn load_remote_config(conn: &Connection) -> Result<(String, String, Option<String>), String> {
    let server_url = get_setting(conn, "server_url")?.unwrap_or_default();
    let sync_token = get_setting(conn, "sync_token")?.unwrap_or_default();
    let session_token = crate::cashier::current(conn)?
        .map(|s| s.token)
        .filter(|t| !t.is_empty());
    Ok((
        server_url.trim().trim_end_matches('/').to_string(),
        sync_token.trim().to_string(),
        session_token,
    ))
}

fn resolve_store_name_sqlite(conn: &Connection, store_id: &str) -> Result<String, String> {
    conn.query_row(
        "SELECT name FROM stores WHERE id = ?1",
        params![store_id],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .map_err(|e| e.to_string())?
    .ok_or_else(|| format!("store {store_id} not found"))
}

fn decode_setting_str(raw: String) -> String {
    serde_json::from_str::<String>(&raw).unwrap_or(raw)
}

fn read_store_restock_cutoff(
    conn: &Connection,
    store_id: &str,
) -> Result<Option<DateTime<Utc>>, String> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value_json FROM app_settings WHERE store_id = ?1 AND key = ?2",
            params![store_id, RESTOCK_CUTOFF_SETTING_KEY],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;

    Ok(raw
        .map(decode_setting_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
        .map(|dt| dt.with_timezone(&Utc)))
}

fn upsert_store_restock_cutoff(
    conn: &Connection,
    store_id: &str,
    cutoff_utc: &str,
) -> Result<(), String> {
    let now = Utc::now().to_rfc3339();
    let value_json = serde_json::to_string(cutoff_utc).map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO app_settings (store_id, key, value_json, updated_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(store_id, key) DO UPDATE
         SET value_json = excluded.value_json,
             updated_at = excluded.updated_at",
        params![store_id, RESTOCK_CUTOFF_SETTING_KEY, value_json, now],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn query_sales_report_sqlite(
    conn: &Connection,
    start_dt: DateTime<Utc>,
    end_dt: DateTime<Utc>,
    store_id: Option<&str>,
    group_by: SalesGroupBy,
    notice: String,
) -> Result<SalesReportResponseDto, String> {
    let store_name = match store_id {
        Some(sid) => resolve_store_name_sqlite(conn, sid)?,
        None => "Todas las sucursales".to_string(),
    };

    let start_str = start_dt.to_rfc3339();
    let end_str = end_dt.to_rfc3339();

    let sql = "
        SELECT
            sti.product_id,
            p.barcode,
            COALESCE(p.sku, '') AS sku,
            p.name,
            d.name AS department_name,
            p.color,
            p.size,
            sti.quantity AS qty,
            sti.line_total_cents AS revenue_cents
        FROM sales_ticket_items sti
        JOIN sales_tickets st ON st.id = sti.ticket_id
        JOIN products p ON p.id = sti.product_id
        LEFT JOIN departments d ON d.id = p.department_id
        WHERE st.status = 'completed'
          AND julianday(st.sold_at) >= julianday(?1)
          AND julianday(st.sold_at) < julianday(?2)
          AND (?3 IS NULL OR st.store_id = ?3)

        UNION ALL

        SELECT
            li.product_id,
            p.barcode,
            COALESCE(p.sku, '') AS sku,
            p.name,
            d.name AS department_name,
            p.color,
            p.size,
            li.quantity AS qty,
            li.line_total_cents AS revenue_cents
        FROM layaway_items li
        JOIN layaways l ON l.id = li.layaway_id
        JOIN products p ON p.id = li.product_id
        LEFT JOIN departments d ON d.id = p.department_id
        WHERE l.status = 'paid'
          AND julianday(COALESCE(l.paid_at, l.updated_at, l.opened_at)) >= julianday(?1)
          AND julianday(COALESCE(l.paid_at, l.updated_at, l.opened_at)) < julianday(?2)
          AND (?3 IS NULL OR l.store_id = ?3)

        UNION ALL

        SELECT
            im.product_id,
            p.barcode,
            COALESCE(p.sku, '') AS sku,
            p.name,
            d.name AS department_name,
            p.color,
            p.size,
            (-im.delta) AS qty,
            ((-im.delta) * p.price_cents) AS revenue_cents
        FROM inventory_movements im
        LEFT JOIN exchanges ex ON ex.id = im.reference_id
        JOIN products p ON p.id = im.product_id
        LEFT JOIN departments d ON d.id = p.department_id
        WHERE im.reason = 'exchange_out'
          AND im.delta < 0
          AND (
              ex.id IS NULL
              OR ex.new_ticket_id IS NULL
              OR NOT EXISTS (
                  SELECT 1 FROM sales_ticket_items sti WHERE sti.ticket_id = ex.new_ticket_id
              )
          )
          AND julianday(COALESCE(ex.created_at, im.created_at)) >= julianday(?1)
          AND julianday(COALESCE(ex.created_at, im.created_at)) < julianday(?2)
          AND (?3 IS NULL OR im.store_id = ?3)

        UNION ALL

        SELECT
            eri.product_id,
            p.barcode,
            COALESCE(p.sku, '') AS sku,
            p.name,
            d.name AS department_name,
            p.color,
            p.size,
            (-eri.quantity) AS qty,
            (-eri.line_total_cents) AS revenue_cents
        FROM exchange_returned_items eri
        JOIN exchanges ex ON ex.id = eri.exchange_id
        JOIN products p ON p.id = eri.product_id
        LEFT JOIN departments d ON d.id = p.department_id
        WHERE julianday(ex.created_at) >= julianday(?1)
          AND julianday(ex.created_at) < julianday(?2)
          AND (?3 IS NULL OR ex.store_id = ?3)
    ";

    let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
    let rows_iter = stmt
        .query_map(params![start_str, end_str, store_id], |r| {
            let pid: String = r.get(0)?;
            Ok(RawSaleLine {
                product_id: parse_product_uuid(&pid),
                barcode: r.get(1)?,
                sku: r.get(2)?,
                name: r.get(3)?,
                department_name: r.get(4)?,
                color: r.get(5)?,
                size: r.get(6)?,
                qty: r.get(7)?,
                revenue_cents: r.get(8)?,
            })
        })
        .map_err(|e| e.to_string())?;

    let mut raw_lines = Vec::new();
    for row in rows_iter {
        raw_lines.push(row.map_err(|e| e.to_string())?);
    }

    let rows = aggregate_sales_lines(raw_lines, group_by);
    let total_net_qty = rows.iter().map(|r| r.net_qty).sum();
    let total_net_revenue_cents = rows.iter().map(|r| r.net_revenue_cents).sum();

    Ok(SalesReportResponseDto {
        start_utc: start_str,
        end_utc: end_str,
        store_id: store_id.map(str::to_string),
        store_name,
        group_by,
        total_net_qty,
        total_net_revenue_cents,
        offline_fallback: true,
        offline_notice: Some(notice),
        rows,
    })
}

fn query_restock_queue_sqlite(
    conn: &Connection,
    store_id: &str,
    today_start_dt: DateTime<Utc>,
    notice: String,
) -> Result<RestockQueueResponseDto, String> {
    let store_name = resolve_store_name_sqlite(conn, store_id)?;
    let persisted_cutoff = read_store_restock_cutoff(conn, store_id)?;
    let effective_cutoff = match persisted_cutoff {
        Some(c) => today_start_dt.max(c),
        None => today_start_dt,
    };
    let cutoff_str = effective_cutoff.to_rfc3339();

    let net_sold_sql = "
        SELECT product_id, SUM(qty) AS net_sold_qty
        FROM (
            SELECT sti.product_id, sti.quantity AS qty
            FROM sales_ticket_items sti
            JOIN sales_tickets st ON st.id = sti.ticket_id
            WHERE st.store_id = ?1
              AND st.status = 'completed'
              AND julianday(st.sold_at) >= julianday(?2)

            UNION ALL

            SELECT li.product_id, li.quantity AS qty
            FROM layaway_items li
            JOIN layaways l ON l.id = li.layaway_id
            WHERE l.store_id = ?1
              AND l.status = 'paid'
              AND julianday(COALESCE(l.paid_at, l.updated_at, l.opened_at)) >= julianday(?2)

            UNION ALL

            SELECT im.product_id, (-im.delta) AS qty
            FROM inventory_movements im
            LEFT JOIN exchanges ex ON ex.id = im.reference_id
            WHERE im.store_id = ?1
              AND im.reason = 'exchange_out'
              AND im.delta < 0
              AND (
                  ex.id IS NULL
                  OR ex.new_ticket_id IS NULL
                  OR NOT EXISTS (
                      SELECT 1 FROM sales_ticket_items sti WHERE sti.ticket_id = ex.new_ticket_id
                  )
              )
              AND julianday(COALESCE(ex.created_at, im.created_at)) >= julianday(?2)

            UNION ALL

            SELECT eri.product_id, (-eri.quantity) AS qty
            FROM exchange_returned_items eri
            JOIN exchanges ex ON ex.id = eri.exchange_id
            WHERE ex.store_id = ?1
              AND julianday(ex.created_at) >= julianday(?2)
        ) sold_lines
        GROUP BY product_id
    ";

    let mut sold_stmt = conn.prepare(net_sold_sql).map_err(|e| e.to_string())?;
    let sold_rows = sold_stmt
        .query_map(params![store_id, cutoff_str], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })
        .map_err(|e| e.to_string())?;

    let mut net_sold_by_product: HashMap<String, i64> = HashMap::new();
    for row in sold_rows {
        let (product_id, qty) = row.map_err(|e| e.to_string())?;
        if qty > 0 {
            net_sold_by_product.insert(product_id, qty);
        }
    }

    if net_sold_by_product.is_empty() {
        return Ok(RestockQueueResponseDto {
            store_id: store_id.to_string(),
            store_name,
            cutoff_utc: cutoff_str,
            refreshed_at_utc: Utc::now().to_rfc3339(),
            total_pending_qty: 0,
            offline_fallback: true,
            offline_notice: Some(notice),
            items: Vec::new(),
        });
    }

    let mut restocked_stmt = conn
        .prepare(
            "SELECT product_id, COALESCE(SUM(delta), 0) AS master_restocked_qty
             FROM inventory_movements
             WHERE store_id = ?1
               AND reason = 'master_adjustment'
               AND delta > 0
               AND julianday(created_at) >= julianday(?2)
             GROUP BY product_id",
        )
        .map_err(|e| e.to_string())?;

    let restocked_rows = restocked_stmt
        .query_map(params![store_id, cutoff_str], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })
        .map_err(|e| e.to_string())?;

    let mut restocked_by_product: HashMap<String, i64> = HashMap::new();
    for row in restocked_rows {
        let (product_id, qty) = row.map_err(|e| e.to_string())?;
        restocked_by_product.insert(product_id, qty);
    }

    let mut meta_stmt = conn
        .prepare(
            "SELECT
                 p.barcode,
                 COALESCE(p.sku, '') AS sku,
                 p.name,
                 d.name AS category,
                 p.color,
                 p.size,
                 COALESCE(si.quantity, 0) AS current_stock_qty
             FROM products p
             LEFT JOIN departments d ON d.id = p.department_id
             LEFT JOIN store_inventory si ON si.store_id = ?1 AND si.product_id = p.id
             WHERE p.id = ?2",
        )
        .map_err(|e| e.to_string())?;

    let mut items = Vec::new();
    for (product_id, net_sold_qty) in net_sold_by_product {
        let master_restocked_qty = restocked_by_product.get(&product_id).copied().unwrap_or(0);
        let pending_qty = (net_sold_qty - master_restocked_qty).max(0);
        if pending_qty <= 0 {
            continue;
        }

        let meta = meta_stmt
            .query_row(params![store_id, product_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, i64>(6)?,
                ))
            })
            .optional()
            .map_err(|e| e.to_string())?;

        let Some((barcode, sku, raw_name, category, color, raw_size, current_stock_qty)) = meta
        else {
            continue;
        };

        let (_clean_name, resolved_size) =
            split_legacy_name_and_size(&raw_name, raw_size.as_deref());

        items.push(RestockQueueItemDto {
            product_id,
            barcode,
            sku,
            name: raw_name.trim().to_string(),
            category: trim_non_empty(category.as_deref()),
            color: trim_non_empty(color.as_deref()),
            size: resolved_size,
            net_sold_qty,
            master_restocked_qty,
            pending_qty,
            current_stock_qty,
        });
    }

    items.sort_by(|a, b| {
        b.pending_qty
            .cmp(&a.pending_qty)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.product_id.cmp(&b.product_id))
    });

    let total_pending_qty = items.iter().map(|i| i.pending_qty).sum();

    Ok(RestockQueueResponseDto {
        store_id: store_id.to_string(),
        store_name,
        cutoff_utc: cutoff_str,
        refreshed_at_utc: Utc::now().to_rfc3339(),
        total_pending_qty,
        offline_fallback: true,
        offline_notice: Some(notice),
        items,
    })
}

pub async fn get_sales_report_headless(
    state: &AppState,
    start_utc: String,
    end_utc: String,
    store_id: Option<String>,
    group_by: SalesGroupBy,
) -> Result<SalesReportResponseDto, String> {
    let start_dt = parse_rfc3339_utc(&start_utc, "start_utc")?;
    let end_dt = parse_rfc3339_utc(&end_utc, "end_utc")?;
    if end_dt <= start_dt {
        return Err("end_utc must be strictly greater than start_utc".to_string());
    }
    let normalized_store_id = trim_non_empty(store_id.as_deref());

    let (server_url, sync_token, session_token) = {
        let conn = state.conn()?;
        load_remote_config(&conn)?
    };

    let mut fallback_notice =
        "Modo local sin servidor maestro configurado; mostrando datos locales.".to_string();

    if !server_url.is_empty() {
        let endpoint = format!("{server_url}/api/v1/admin/reports/sales");
        let start_q = start_dt.to_rfc3339();
        let end_q = end_dt.to_rfc3339();
        let mut query_params = vec![
            ("start_utc", start_q.as_str()),
            ("end_utc", end_q.as_str()),
            ("group_by", sales_group_by_param(group_by)),
        ];
        if let Some(sid) = normalized_store_id.as_deref() {
            query_params.push(("store_id", sid));
        }

        let mut req = state
            .http
            .get(&endpoint)
            .query(&query_params)
            .timeout(Duration::from_secs(REMOTE_TIMEOUT_SECS));
        if !sync_token.is_empty() {
            req = req.bearer_auth(&sync_token);
        }
        if let Some(tok) = session_token.as_deref() {
            req = req.header("x-cashier-session", tok);
        }

        match req.send().await {
            Ok(resp) if resp.status().is_success() => {
                return resp
                    .json::<SalesReportResponseDto>()
                    .await
                    .map_err(|e| format!("Invalid master sales report response: {e}"));
            }
            Ok(resp) if resp.status().is_client_error() => {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                return Err(format!("Master sales report rejected ({status}): {body}"));
            }
            Ok(resp) => {
                fallback_notice = format!(
                    "Servidor maestro respondió {}; mostrando datos locales en caché.",
                    resp.status()
                );
            }
            Err(err) => {
                fallback_notice = format!(
                    "Sin conexión con el servidor maestro ({err}); mostrando datos locales en caché."
                );
            }
        }
    }

    let conn = state.conn()?;
    query_sales_report_sqlite(
        &conn,
        start_dt,
        end_dt,
        normalized_store_id.as_deref(),
        group_by,
        fallback_notice,
    )
}

#[tauri::command]
pub async fn get_sales_report(
    state: tauri::State<'_, AppState>,
    start_utc: String,
    end_utc: String,
    store_id: Option<String>,
    group_by: SalesGroupBy,
    cashier_nonce: Option<String>,
) -> Result<SalesReportResponseDto, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "reports_local").await?;
    let store_id = super::local_scope(&state, "reports")?.or(store_id);
    get_sales_report_headless(&state, start_utc, end_utc, store_id, group_by).await
}

pub async fn get_restock_queue_headless(
    state: &AppState,
    store_id: String,
    today_start_utc: String,
) -> Result<RestockQueueResponseDto, String> {
    let trimmed_store_id = store_id.trim().to_string();
    if trimmed_store_id.is_empty() {
        return Err("store_id is required".to_string());
    }
    let today_start_dt = parse_rfc3339_utc(&today_start_utc, "today_start_utc")?;

    let (server_url, sync_token, session_token) = {
        let conn = state.conn()?;
        load_remote_config(&conn)?
    };

    let mut fallback_notice =
        "Modo local sin servidor maestro configurado; mostrando cola local.".to_string();

    if !server_url.is_empty() {
        let endpoint = format!("{server_url}/api/v1/admin/reports/restock-queue");
        let today_q = today_start_dt.to_rfc3339();
        let mut req = state
            .http
            .get(&endpoint)
            .query(&[
                ("store_id", trimmed_store_id.as_str()),
                ("today_start_utc", today_q.as_str()),
            ])
            .timeout(Duration::from_secs(REMOTE_TIMEOUT_SECS));
        if !sync_token.is_empty() {
            req = req.bearer_auth(&sync_token);
        }
        if let Some(tok) = session_token.as_deref() {
            req = req.header("x-cashier-session", tok);
        }

        match req.send().await {
            Ok(resp) if resp.status().is_success() => {
                return resp
                    .json::<RestockQueueResponseDto>()
                    .await
                    .map_err(|e| format!("Invalid master restock queue response: {e}"));
            }
            Ok(resp) if resp.status().is_client_error() => {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                return Err(format!("Master restock queue rejected ({status}): {body}"));
            }
            Ok(resp) => {
                fallback_notice = format!(
                    "Servidor maestro respondió {}; mostrando cola local en caché.",
                    resp.status()
                );
            }
            Err(err) => {
                fallback_notice = format!(
                    "Sin conexión con el servidor maestro ({err}); mostrando cola local en caché."
                );
            }
        }
    }

    let conn = state.conn()?;
    query_restock_queue_sqlite(&conn, &trimmed_store_id, today_start_dt, fallback_notice)
}

#[tauri::command]
pub async fn get_restock_queue(
    state: tauri::State<'_, AppState>,
    store_id: String,
    today_start_utc: String,
    cashier_nonce: Option<String>,
) -> Result<RestockQueueResponseDto, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "restock").await?;
    super::check_stock(&state, Some(&store_id))?;
    get_restock_queue_headless(&state, store_id, today_start_utc).await
}

pub async fn reset_restock_queue_headless(
    state: &AppState,
    store_id: String,
    cutoff_utc: Option<String>,
) -> Result<ResetRestockQueueResponseDto, String> {
    let trimmed_store_id = store_id.trim().to_string();
    if trimmed_store_id.is_empty() {
        return Err("store_id is required".to_string());
    }

    let resolved_cutoff = match trim_non_empty(cutoff_utc.as_deref()) {
        Some(raw) => parse_rfc3339_utc(&raw, "cutoff_utc")?,
        None => Utc::now(),
    };
    let cutoff_str = resolved_cutoff.to_rfc3339();

    let (server_url, sync_token, session_token) = {
        let conn = state.conn()?;
        load_remote_config(&conn)?
    };

    let mut fallback_notice =
        "Modo local sin servidor maestro configurado; corte guardado localmente.".to_string();

    if !server_url.is_empty() {
        let endpoint = format!("{server_url}/api/v1/admin/reports/restock-queue/reset");
        let payload = serde_json::json!({
            "storeId": trimmed_store_id,
            "cutoffUtc": cutoff_str,
        });
        let mut req = state
            .http
            .post(&endpoint)
            .json(&payload)
            .timeout(Duration::from_secs(REMOTE_TIMEOUT_SECS));
        if !sync_token.is_empty() {
            req = req.bearer_auth(&sync_token);
        }
        if let Some(tok) = session_token.as_deref() {
            req = req.header("x-cashier-session", tok);
        }

        match req.send().await {
            Ok(resp) if resp.status().is_success() => {
                let result = resp
                    .json::<ResetRestockQueueResponseDto>()
                    .await
                    .map_err(|e| format!("Invalid master restock reset response: {e}"))?;
                if let Ok(conn) = state.conn() {
                    if resolve_store_name_sqlite(&conn, &result.store_id).is_ok() {
                        let _ = upsert_store_restock_cutoff(
                            &conn,
                            &result.store_id,
                            &result.cutoff_utc,
                        );
                    }
                }
                return Ok(result);
            }
            Ok(resp) if resp.status().is_client_error() => {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                return Err(format!("Master restock reset rejected ({status}): {body}"));
            }
            Ok(resp) => {
                fallback_notice = format!(
                    "Servidor maestro respondió {}; corte guardado localmente.",
                    resp.status()
                );
            }
            Err(err) => {
                fallback_notice = format!(
                    "Sin conexión con el servidor maestro ({err}); corte guardado localmente."
                );
            }
        }
    }

    let conn = state.conn()?;
    let _store_name = resolve_store_name_sqlite(&conn, &trimmed_store_id)?;
    upsert_store_restock_cutoff(&conn, &trimmed_store_id, &cutoff_str)?;

    Ok(ResetRestockQueueResponseDto {
        store_id: trimmed_store_id,
        cutoff_utc: cutoff_str,
        offline_fallback: true,
        offline_notice: Some(fallback_notice),
    })
}

#[tauri::command]
pub async fn reset_restock_queue(
    state: tauri::State<'_, AppState>,
    store_id: String,
    cutoff_utc: Option<String>,
    cashier_nonce: Option<String>,
) -> Result<ResetRestockQueueResponseDto, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "restock_reset").await?;
    super::check_stock(&state, Some(&store_id))?;
    reset_restock_queue_headless(&state, store_id, cutoff_utc).await
}

pub fn get_restock_preferences_headless(state: &AppState) -> Result<RestockPreferencesDto, String> {
    let conn = state.conn()?;
    let pinned_store_id = get_setting(&conn, RESTOCK_PINNED_STORE_SETTING_KEY)?
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    Ok(RestockPreferencesDto { pinned_store_id })
}

#[tauri::command]
pub async fn get_restock_preferences(
    state: tauri::State<'_, AppState>,
    cashier_nonce: Option<String>,
) -> Result<RestockPreferencesDto, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "restock").await?;
    let mut prefs = get_restock_preferences_headless(&state)?;
    if super::check_stock(&state, prefs.pinned_store_id.as_deref()).is_err() {
        prefs.pinned_store_id = None;
    }
    Ok(prefs)
}

pub fn set_restock_pinned_store_headless(
    state: &AppState,
    store_id: Option<String>,
) -> Result<RestockPreferencesDto, String> {
    let conn = state.conn()?;
    let normalized = trim_non_empty(store_id.as_deref());
    set_setting(
        &conn,
        RESTOCK_PINNED_STORE_SETTING_KEY,
        normalized.as_deref().unwrap_or(""),
    )?;
    Ok(RestockPreferencesDto {
        pinned_store_id: normalized,
    })
}

#[tauri::command]
pub async fn set_restock_pinned_store(
    state: tauri::State<'_, AppState>,
    store_id: Option<String>,
    cashier_nonce: Option<String>,
) -> Result<RestockPreferencesDto, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "restock").await?;
    super::check_stock(&state, store_id.as_deref())?;
    set_restock_pinned_store_headless(&state, store_id)
}

fn sanitize_csv_filename(hint: &str) -> String {
    let mut cleaned: String = hint
        .trim()
        .chars()
        .map(|ch| match ch {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    cleaned = cleaned.trim_matches([' ', '.']).to_string();
    if cleaned.is_empty() {
        cleaned = "reporte_ventas".to_string();
    }
    if !cleaned.to_ascii_lowercase().ends_with(".csv") {
        cleaned.push_str(".csv");
    }
    cleaned
}

fn resolve_export_dir(db_path: &Path, output_dir: Option<&str>) -> PathBuf {
    if let Some(explicit) = trim_non_empty(output_dir) {
        return PathBuf::from(explicit);
    }
    if let Some(home) = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .filter(|v| !v.is_empty())
    {
        let downloads = PathBuf::from(home).join("Downloads");
        if std::fs::create_dir_all(&downloads).is_ok() {
            return downloads;
        }
    }
    if let Some(parent) = db_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        return parent.join("exports");
    }
    std::env::temp_dir().join("exports")
}

pub fn export_sales_report_csv_headless(
    state: &AppState,
    report: SalesReportResponseDto,
    filename_hint: String,
    output_dir: Option<String>,
) -> Result<CsvExportResultDto, String> {
    let csv_content = sales_report_to_csv(&report);
    let filename = sanitize_csv_filename(&filename_hint);
    let target_dir = resolve_export_dir(&state.db_path, output_dir.as_deref());
    std::fs::create_dir_all(&target_dir).map_err(|e| {
        format!(
            "Failed to create export directory {}: {e}",
            target_dir.display()
        )
    })?;

    let final_path = target_dir.join(&filename);
    let tmp_path = target_dir.join(format!(".{filename}.{}.tmp", Uuid::new_v4()));
    if let Err(e) = std::fs::write(&tmp_path, csv_content.as_bytes()) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!(
            "Failed to write temporary CSV {}: {e}",
            tmp_path.display()
        ));
    }
    if let Err(e) = std::fs::rename(&tmp_path, &final_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!(
            "Failed to finalize CSV {}: {e}",
            final_path.display()
        ));
    }

    Ok(CsvExportResultDto {
        filename,
        saved_path: final_path.to_string_lossy().into_owned(),
        csv_content,
    })
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportQuery {
    start_utc: String,
    end_utc: String,
    store_id: Option<String>,
    group_by: SalesGroupBy,
}
#[tauri::command]
pub async fn export_sales_report_csv(
    state: tauri::State<'_, AppState>,
    query: ReportQuery,
    filename_hint: String,
    cashier_nonce: Option<String>,
) -> Result<CsvExportResultDto, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "reports_local").await?;
    let store_id = super::local_scope(&state, "reports")?.or(query.store_id);
    let report = get_sales_report_headless(
        &state,
        query.start_utc,
        query.end_utc,
        store_id,
        query.group_by,
    )
    .await?;
    export_sales_report_csv_headless(&state, report, filename_hint, None)
}
