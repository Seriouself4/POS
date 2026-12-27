use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Datelike, Duration as ChronoDuration, Utc};
use pos_core::catalog_normalize::OriginType;
use pos_core::reports::{
    build_executive_summary, build_programacion_rows, format_whatsapp_summary,
    sales_report_to_csv, split_legacy_name_and_size, BranchPeriodMetricDto,
    BranchSalesAggregateInput, ProgramacionStockInput, RawSaleLine, ReportTimezone,
    ResetRestockQueueResponseDto, RestockQueueItemDto, RestockQueueResponseDto, SaleSourceType,
    SalesGroupBy, SalesReportResponseDto, StoreFreshnessDto,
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

// Sync sends local prefixed transaction UUIDs as bare UUIDs to Master.
// Keep the report's source namespace while matching the Master's transaction identity.
fn canonical_transaction_id(key: String) -> String {
    let Some((kind, local_id)) = key.split_once(':') else {
        return key;
    };
    let prefix = match kind {
        "sale" => "sale-",
        "layaway" => "lay-",
        "exchange" => "exch-",
        "exchange_mov" => "mov-",
        _ => return key,
    };
    let id = local_id.strip_prefix(prefix).unwrap_or(local_id);
    match Uuid::parse_str(id) {
        Ok(uuid) => format!("{kind}:{uuid}"),
        Err(_) => key,
    }
}

fn sales_group_by_param(group_by: SalesGroupBy) -> &'static str {
    match group_by {
        SalesGroupBy::Category => "category",
        SalesGroupBy::ProductColor => "product_color",
        SalesGroupBy::ProductColorSize => "product_color_size",
        SalesGroupBy::SkuDetail => "sku_detail",
        SalesGroupBy::BySale => "by_sale",
        SalesGroupBy::Programacion => "programacion",
    }
}

fn parse_origin_type(raw: Option<String>) -> OriginType {
    raw.as_deref()
        .and_then(|s| s.parse::<OriginType>().ok())
        .unwrap_or(OriginType::Manufactured)
}

fn shift_year_utc(dt: DateTime<Utc>, delta_years: i32) -> DateTime<Utc> {
    let target_year = dt.year() + delta_years;
    dt.with_year(target_year).unwrap_or_else(|| {
        // Handle Feb 29 -> Feb 28 for non-leap years.
        chrono::NaiveDate::from_ymd_opt(target_year, dt.month(), 28)
            .and_then(|d| d.and_time(dt.time()).into())
            .map(|ndt: chrono::NaiveDateTime| ndt.and_utc())
            .unwrap_or(dt)
    })
}

fn all_active_stores_archived(conn: &Connection) -> Result<bool, String> {
    let mut stmt = conn
        .prepare("SELECT id FROM stores WHERE is_active = 1")
        .map_err(|e| e.to_string())?;
    let store_ids = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    if store_ids.is_empty() {
        return Ok(false);
    }
    for sid in store_ids {
        let key = format!("archive_rev:{sid}");
        let rev: Option<i64> = conn
            .query_row(
                "SELECT value FROM sync_state WHERE key = ?1",
                params![key],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .and_then(|v| v.trim().parse::<i64>().ok());
        if rev.unwrap_or(0) < 1 {
            return Ok(false);
        }
    }
    Ok(true)
}

fn load_store_freshness_sqlite(
    conn: &Connection,
    store_id: Option<&str>,
) -> Result<Vec<StoreFreshnessDto>, String> {
    let stale_cutoff = Utc::now() - ChronoDuration::hours(2);
    let mut stmt = conn
        .prepare(
            "SELECT id, code, name, last_sync_at
             FROM stores
             WHERE is_active = 1
               AND (?1 IS NULL OR id = ?1)
             ORDER BY code ASC, name ASC, id ASC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![store_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })
        .map_err(|e| e.to_string())?;

    let mut out = Vec::new();
    for row in rows {
        let (sid, code, name, last_sync_at) = row.map_err(|e| e.to_string())?;
        let is_stale = match last_sync_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
            .map(|dt| dt.with_timezone(&Utc))
        {
            Some(ts) => ts < stale_cutoff,
            None => true,
        };
        out.push(StoreFreshnessDto {
            store_id: sid,
            store_code: code,
            store_name: name,
            last_sync_at,
            is_stale,
        });
    }
    Ok(out)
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

const SALES_LINES_SQL: &str = "
        SELECT
            sti.product_id,
            p.barcode,
            COALESCE(p.sku, '') AS sku,
            p.name,
            d.name AS department_name,
            p.color,
            p.size,
            sti.quantity AS qty,
            sti.line_total_cents AS revenue_cents,
            'sale:' || st.id AS tx_id,
            CASE WHEN st.is_readonly_archive THEN 'archive_sale' ELSE 'sale' END AS source_type,
            st.ticket_number AS folio,
            st.store_id,
            s.name AS store_name,
            st.sold_at AS occurred_at_utc,
            st.is_readonly_archive AS is_readonly_archive,
            COALESCE(p.origin_type, d.origin_type, 'manufactured') AS origin_type
        FROM sales_tickets st
        JOIN sales_ticket_items sti ON sti.ticket_id = st.id
        JOIN products p ON p.id = sti.product_id
        JOIN stores s ON s.id = st.store_id
        LEFT JOIN departments d ON d.id = p.department_id AND d.deleted_at IS NULL
        WHERE st.status = 'completed'
          AND st.sold_at >= ?1
          AND st.sold_at < ?2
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
            li.line_total_cents AS revenue_cents,
            'layaway:' || l.id AS tx_id,
            'layaway_payoff' AS source_type,
            l.ticket_number AS folio,
            l.store_id,
            s.name AS store_name,
            COALESCE(l.paid_at, l.updated_at, l.opened_at) AS occurred_at_utc,
            l.is_readonly_archive AS is_readonly_archive,
            COALESCE(p.origin_type, d.origin_type, 'manufactured') AS origin_type
        FROM layaway_items li
        JOIN layaways l ON l.id = li.layaway_id
        JOIN products p ON p.id = li.product_id
        JOIN stores s ON s.id = l.store_id
        LEFT JOIN departments d ON d.id = p.department_id AND d.deleted_at IS NULL
        WHERE l.status = 'paid'
          AND COALESCE(l.paid_at, l.updated_at, l.opened_at) >= ?1
          AND COALESCE(l.paid_at, l.updated_at, l.opened_at) < ?2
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
            ((-im.delta) * p.price_cents) AS revenue_cents,
            COALESCE('exchange:' || ex.id, 'exchange_mov:' || im.id) AS tx_id,
            'exchange_adjustment' AS source_type,
            NULL AS folio,
            im.store_id,
            s.name AS store_name,
            COALESCE(ex.created_at, im.created_at) AS occurred_at_utc,
            0 AS is_readonly_archive,
            COALESCE(p.origin_type, d.origin_type, 'manufactured') AS origin_type
        FROM inventory_movements im
        LEFT JOIN exchanges ex ON ex.id = im.reference_id AND ex.store_id = im.store_id
        JOIN products p ON p.id = im.product_id
        JOIN stores s ON s.id = im.store_id
        LEFT JOIN departments d ON d.id = p.department_id AND d.deleted_at IS NULL
        WHERE im.reason = 'exchange_out'
          AND im.delta < 0
          AND (
              ex.id IS NULL
              OR ex.new_ticket_id IS NULL
              OR NOT EXISTS (
                  SELECT 1 FROM sales_ticket_items sti WHERE sti.ticket_id = ex.new_ticket_id
              )
          )
          AND COALESCE(ex.created_at, im.created_at) >= ?1
          AND COALESCE(ex.created_at, im.created_at) < ?2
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
            (-eri.line_total_cents) AS revenue_cents,
            'exchange:' || ex.id AS tx_id,
            'exchange_adjustment' AS source_type,
            NULL AS folio,
            ex.store_id,
            s.name AS store_name,
            ex.created_at AS occurred_at_utc,
            0 AS is_readonly_archive,
            COALESCE(p.origin_type, d.origin_type, 'manufactured') AS origin_type
        FROM exchange_returned_items eri
        JOIN exchanges ex ON ex.id = eri.exchange_id
        JOIN products p ON p.id = eri.product_id
        JOIN stores s ON s.id = ex.store_id
        LEFT JOIN departments d ON d.id = p.department_id AND d.deleted_at IS NULL
        WHERE ex.created_at >= ?1
          AND ex.created_at < ?2
          AND (?3 IS NULL OR ex.store_id = ?3)
    ";

fn fetch_raw_sale_lines_sqlite(
    conn: &Connection,
    start_dt: DateTime<Utc>,
    end_dt: DateTime<Utc>,
    store_id: Option<&str>,
    timezone: ReportTimezone,
    include_approx: bool,
) -> Result<Vec<RawSaleLine>, String> {
    let pad_start = (start_dt - ChronoDuration::hours(24)).to_rfc3339();
    let pad_end = (end_dt + ChronoDuration::hours(24)).to_rfc3339();

    let mut stmt = conn.prepare(SALES_LINES_SQL).map_err(|e| e.to_string())?;
    let rows_iter = stmt
        .query_map(params![pad_start, pad_end, store_id], |r| {
            let pid: String = r.get(0)?;
            Ok(RawSaleLine {
                tx_id: canonical_transaction_id(r.get(9)?),
                source_type: match r.get::<_, String>(10)?.as_str() {
                    "sale" => SaleSourceType::Sale,
                    "archive_sale" => SaleSourceType::ArchiveSale,
                    "layaway_payoff" => SaleSourceType::LayawayPayoff,
                    _ => SaleSourceType::ExchangeAdjustment,
                },
                folio: r.get(11)?,
                store_id: r.get(12)?,
                store_name: r.get(13)?,
                occurred_at_utc: r.get(14)?,
                is_readonly_archive: r.get(15)?,
                product_id: parse_product_uuid(&pid),
                barcode: r.get(1)?,
                sku: r.get(2)?,
                name: r.get(3)?,
                department_name: r.get(4)?,
                color: r.get(5)?,
                size: r.get(6)?,
                qty: r.get(7)?,
                revenue_cents: r.get(8)?,
                origin_type: parse_origin_type(r.get(16)?),
            })
        })
        .map_err(|e| e.to_string())?;

    let mut raw_lines = Vec::new();
    for row in rows_iter {
        let line = row.map_err(|e| e.to_string())?;
        if !include_approx && line.is_readonly_archive {
            continue;
        }
        if line.source_type == SaleSourceType::ArchiveSale {
            if let Some(stored) = line
                .occurred_at_utc
                .as_deref()
                .and_then(|raw| DateTime::parse_from_rfc3339(raw.trim()).ok())
            {
                let Some(instant) = timezone.ticket_instant(stored.with_timezone(&Utc)) else {
                    let local_start = timezone.local(start_dt).naive_local();
                    let local_end = timezone.local(end_dt).naive_local();
                    if !(local_start..local_end).contains(&stored.naive_utc()) {
                        continue;
                    }
                    raw_lines.push(line);
                    continue;
                };
                if instant < start_dt || instant >= end_dt {
                    continue;
                }
            }
        } else if let Some(timestamp) = line
            .occurred_at_utc
            .as_deref()
            .and_then(|raw| DateTime::parse_from_rfc3339(raw.trim()).ok())
            .map(|dt| dt.with_timezone(&Utc))
        {
            if timestamp < start_dt || timestamp >= end_dt {
                continue;
            }
        }
        raw_lines.push(line);
    }
    Ok(raw_lines)
}

fn load_programacion_stock_sqlite(
    conn: &Connection,
    store_id: Option<&str>,
) -> Result<Vec<ProgramacionStockInput>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT s.id, s.code, s.name,
                    COALESCE(d.name, 'General') AS category,
                    p.name, p.color, p.size,
                    COALESCE(p.origin_type, d.origin_type, 'manufactured') AS origin_type,
                    COALESCE(si.quantity, 0) - COALESCE(holds.reserved, 0) AS available_qty
             FROM store_inventory si
             JOIN stores s ON s.id = si.store_id AND s.is_active = 1
             JOIN products p ON p.id = si.product_id AND p.is_active = 1
             LEFT JOIN departments d ON d.id = p.department_id AND d.deleted_at IS NULL
             LEFT JOIN (
                 SELECT l.store_id, li.product_id,
                        SUM(CASE WHEN l.stock_already_deducted = 0 THEN li.quantity ELSE 0 END) AS reserved
                 FROM layaway_items li
                 JOIN layaways l ON l.id = li.layaway_id
                 WHERE l.status = 'open'
                 GROUP BY l.store_id, li.product_id
             ) holds ON holds.store_id = si.store_id AND holds.product_id = si.product_id
             WHERE (?1 IS NULL OR si.store_id = ?1)",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![store_id], |r| {
            Ok(ProgramacionStockInput {
                store_id: r.get(0)?,
                store_code: r.get(1)?,
                store_name: r.get(2)?,
                category: r.get(3)?,
                product_name: r.get(4)?,
                color: r.get(5)?,
                size: r.get(6)?,
                origin_type: parse_origin_type(r.get(7)?),
                available_qty: r.get(8)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

fn query_sales_report_sqlite(
    conn: &Connection,
    start_dt: DateTime<Utc>,
    end_dt: DateTime<Utc>,
    store_id: Option<&str>,
    group_by: SalesGroupBy,
    notice: String,
    timezone: ReportTimezone,
    include_approx: bool,
) -> Result<SalesReportResponseDto, String> {
    let store_name = match store_id {
        Some(sid) => resolve_store_name_sqlite(conn, sid)?,
        None => "Todas las sucursales".to_string(),
    };

    let start_str = start_dt.to_rfc3339();
    let end_str = end_dt.to_rfc3339();

    let raw_lines =
        fetch_raw_sale_lines_sqlite(conn, start_dt, end_dt, store_id, timezone, include_approx)?;
    let store_freshness = load_store_freshness_sqlite(conn, store_id)?;

    let mut branch_totals: HashMap<String, (i64, i64)> = HashMap::new();
    for line in &raw_lines {
        let entry = branch_totals.entry(line.store_id.clone()).or_insert((0, 0));
        entry.0 += line.revenue_cents;
        entry.1 += line.qty;
    }
    let branch_columns: Vec<BranchPeriodMetricDto> = store_freshness
        .iter()
        .map(|s| {
            let (revenue_cents, qty) = branch_totals.get(&s.store_id).copied().unwrap_or((0, 0));
            BranchPeriodMetricDto {
                store_id: s.store_id.clone(),
                store_code: s.store_code.clone(),
                store_name: s.store_name.clone(),
                revenue_cents,
                qty,
            }
        })
        .collect();

    let prior_start = shift_year_utc(start_dt, -1);
    let prior_end = shift_year_utc(end_dt, -1);
    let prior_year_lines = fetch_raw_sale_lines_sqlite(
        conn,
        prior_start,
        prior_end,
        store_id,
        timezone,
        include_approx,
    )?;

    let end_local = timezone.local(end_dt - ChronoDuration::seconds(1));
    let start_local = timezone.local(start_dt);
    let current_year = end_local.year();
    let ytd_start = chrono::NaiveDate::from_ymd_opt(current_year, 1, 1)
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map(|ndt| ndt.and_utc())
        .unwrap_or(start_dt);
    let prior_year_start = shift_year_utc(ytd_start, -1);
    let prior_ytd_end = shift_year_utc(end_dt, -1);

    let ytd_lines =
        fetch_raw_sale_lines_sqlite(conn, ytd_start, end_dt, store_id, timezone, include_approx)?;
    let prior_full_lines = fetch_raw_sale_lines_sqlite(
        conn,
        prior_year_start,
        ytd_start,
        store_id,
        timezone,
        include_approx,
    )?;
    let prior_ytd_lines = fetch_raw_sale_lines_sqlite(
        conn,
        prior_year_start,
        prior_ytd_end,
        store_id,
        timezone,
        include_approx,
    )?;

    let mut ytd_by_store: HashMap<String, (i64, i64)> = HashMap::new();
    for line in &ytd_lines {
        let e = ytd_by_store.entry(line.store_id.clone()).or_insert((0, 0));
        e.0 += line.revenue_cents;
        e.1 += line.qty;
    }
    let mut prior_full_by_store: HashMap<String, i64> = HashMap::new();
    for line in &prior_full_lines {
        *prior_full_by_store
            .entry(line.store_id.clone())
            .or_insert(0) += line.revenue_cents;
    }
    let mut prior_ytd_by_store: HashMap<String, i64> = HashMap::new();
    for line in &prior_ytd_lines {
        *prior_ytd_by_store
            .entry(line.store_id.clone())
            .or_insert(0) += line.revenue_cents;
    }
    let mut open_layaways_by_store: HashMap<String, i64> = HashMap::new();
    {
        let mut lay_stmt = conn
            .prepare(
                "SELECT store_id, COALESCE(SUM(remaining_cents), 0)
                 FROM layaways
                 WHERE status = 'open'
                   AND (?1 IS NULL OR store_id = ?1)
                 GROUP BY store_id",
            )
            .map_err(|e| e.to_string())?;
        let lay_rows = lay_stmt
            .query_map(params![store_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })
            .map_err(|e| e.to_string())?;
        for row in lay_rows {
            let (sid, cents) = row.map_err(|e| e.to_string())?;
            open_layaways_by_store.insert(sid, cents);
        }
    }

    let branch_agg_inputs: Vec<BranchSalesAggregateInput> = store_freshness
        .iter()
        .map(|s| {
            let (ytd_revenue_cents, ytd_qty) =
                ytd_by_store.get(&s.store_id).copied().unwrap_or((0, 0));
            BranchSalesAggregateInput {
                store_id: s.store_id.clone(),
                store_code: s.store_code.clone(),
                store_name: s.store_name.clone(),
                ytd_revenue_cents,
                ytd_qty,
                prior_year_full_revenue_cents: prior_full_by_store
                    .get(&s.store_id)
                    .copied()
                    .unwrap_or(0),
                prior_year_ytd_revenue_cents: prior_ytd_by_store
                    .get(&s.store_id)
                    .copied()
                    .unwrap_or(0),
                open_layaways_cents: open_layaways_by_store
                    .get(&s.store_id)
                    .copied()
                    .unwrap_or(0),
            }
        })
        .collect();

    let current_month_year = if start_local.year() == end_local.year()
        && start_local.month() == end_local.month()
    {
        Some((start_local.year(), start_local.month()))
    } else {
        None
    };
    let now = Utc::now();
    let remaining_days_in_period = if end_dt > now {
        (end_dt - now).num_days().max(0) as u32
    } else {
        0
    };

    let programacion_rows = if group_by == SalesGroupBy::Programacion {
        let stock_inputs = load_programacion_stock_sqlite(conn, store_id)?;
        let store_tuples: Vec<(String, String, String)> = store_freshness
            .iter()
            .map(|s| {
                (
                    s.store_id.clone(),
                    s.store_code.clone(),
                    s.store_name.clone(),
                )
            })
            .collect();
        let period_weeks = ((end_dt - start_dt).num_seconds() as f64 / (7.0 * 86_400.0)).max(1.0 / 7.0);
        build_programacion_rows(&raw_lines, &stock_inputs, &store_tuples, period_weeks)
    } else {
        Vec::new()
    };

    let mut report = SalesReportResponseDto {
        start_utc: start_str,
        end_utc: end_str,
        store_id: store_id.map(str::to_string),
        store_name,
        group_by,
        total_net_qty: 0,
        total_net_revenue_cents: 0,
        offline_fallback: true,
        offline_notice: Some(notice),
        rows: Vec::new(),
        individual_sales: Vec::new(),
        heatmap: Default::default(),
        total_sale_transactions: 0,
        approx_timestamp_count: 0,
        missing_timestamp_count: 0,
        resolved_timezone: String::new(),
        executive_summary: None,
        programacion_rows,
        store_freshness,
        whatsapp_summary_text: None,
        branch_columns,
    };
    let lines_for_exec = raw_lines.clone();
    report.populate_sales(raw_lines, start_dt, end_dt, timezone, include_approx);
    report.executive_summary = Some(build_executive_summary(
        &lines_for_exec,
        &prior_year_lines,
        branch_agg_inputs,
        current_month_year,
        timezone,
        "año anterior",
        remaining_days_in_period,
        report.total_sale_transactions,
        report.total_net_revenue_cents,
        report.total_net_qty,
    ));
    let period_label = format!(
        "{} al {}",
        start_local.format("%Y-%m-%d"),
        end_local.format("%Y-%m-%d")
    );
    report.whatsapp_summary_text = Some(format_whatsapp_summary(&report, &period_label));
    Ok(report)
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
    let pad_cutoff_str = (effective_cutoff - ChronoDuration::hours(24)).to_rfc3339();

    let net_sold_sql = "
        SELECT sti.product_id, sti.quantity AS qty, st.sold_at AS occurred_at_utc
        FROM sales_tickets st
        JOIN sales_ticket_items sti ON sti.ticket_id = st.id
        WHERE st.store_id = ?1
          AND st.status = 'completed'
          AND st.sold_at >= ?2

        UNION ALL

        SELECT li.product_id, li.quantity AS qty, COALESCE(l.paid_at, l.updated_at, l.opened_at) AS occurred_at_utc
        FROM layaway_items li
        JOIN layaways l ON l.id = li.layaway_id
        WHERE l.store_id = ?1
          AND l.status = 'paid'
          AND COALESCE(l.paid_at, l.updated_at, l.opened_at) >= ?2

        UNION ALL

        SELECT im.product_id, (-im.delta) AS qty, COALESCE(ex.created_at, im.created_at) AS occurred_at_utc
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
          AND COALESCE(ex.created_at, im.created_at) >= ?2

        UNION ALL

        SELECT eri.product_id, (-eri.quantity) AS qty, ex.created_at AS occurred_at_utc
        FROM exchange_returned_items eri
        JOIN exchanges ex ON ex.id = eri.exchange_id
        WHERE ex.store_id = ?1
          AND ex.created_at >= ?2
    ";

    let mut sold_stmt = conn.prepare(net_sold_sql).map_err(|e| e.to_string())?;
    let sold_rows = sold_stmt
        .query_map(params![store_id, pad_cutoff_str], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })
        .map_err(|e| e.to_string())?;

    let mut raw_sold_totals: HashMap<String, i64> = HashMap::new();
    for row in sold_rows {
        let (product_id, qty, occurred_at_utc) = row.map_err(|e| e.to_string())?;
        if let Some(ts) = occurred_at_utc
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
            .map(|dt| dt.with_timezone(&Utc))
        {
            if ts < effective_cutoff {
                continue;
            }
        }
        *raw_sold_totals.entry(product_id).or_insert(0) += qty;
    }
    let net_sold_by_product: HashMap<String, i64> = raw_sold_totals
        .into_iter()
        .filter(|(_, qty)| *qty > 0)
        .collect();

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
            "SELECT product_id, delta, created_at
             FROM inventory_movements
             WHERE store_id = ?1
               AND reason = 'master_adjustment'
               AND delta > 0
               AND created_at >= ?2",
        )
        .map_err(|e| e.to_string())?;

    let restocked_rows = restocked_stmt
        .query_map(params![store_id, pad_cutoff_str], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })
        .map_err(|e| e.to_string())?;

    let mut restocked_by_product: HashMap<String, i64> = HashMap::new();
    for row in restocked_rows {
        let (product_id, qty, created_at) = row.map_err(|e| e.to_string())?;
        if let Some(ts) = created_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
            .map(|dt| dt.with_timezone(&Utc))
        {
            if ts < effective_cutoff {
                continue;
            }
        }
        *restocked_by_product.entry(product_id).or_insert(0) += qty;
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
                 si.quantity AS current_stock_qty
             FROM products p
             LEFT JOIN departments d ON d.id = p.department_id AND d.deleted_at IS NULL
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
                    r.get::<_, Option<i64>>(6)?,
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
            stock_known: current_stock_qty.is_some(),
            current_stock_qty: current_stock_qty.unwrap_or_default(),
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
    get_sales_report_with_timezone(state, start_utc, end_utc, store_id, group_by, None, Some(0), true)
        .await
}

pub async fn get_sales_report_with_timezone(
    state: &AppState,
    start_utc: String,
    end_utc: String,
    store_id: Option<String>,
    group_by: SalesGroupBy,
    tz_name: Option<String>,
    tz_offset_minutes: Option<i32>,
    include_approx: bool,
) -> Result<SalesReportResponseDto, String> {
    let start_dt = parse_rfc3339_utc(&start_utc, "start_utc")?;
    let end_dt = parse_rfc3339_utc(&end_utc, "end_utc")?;
    if end_dt <= start_dt {
        return Err("end_utc must be strictly greater than start_utc".to_string());
    }
    let normalized_store_id = trim_non_empty(store_id.as_deref());
    let tz_offset_minutes =
        tz_offset_minutes.unwrap_or_else(|| chrono::Local::now().offset().local_minus_utc() / 60);
    let timezone = ReportTimezone::new(tz_name.as_deref(), Some(tz_offset_minutes));

    let (server_url, sync_token, session_token, session_offline, local_scope, serve_closed_local) = {
        let conn = state.conn()?;
        let (url, token, session_token) = load_remote_config(&conn)?;
        let session_offline = conn
            .query_row("SELECT offline FROM current_actor", [], |r| {
                r.get::<_, bool>(0)
            })
            .optional()
            .map_err(|e| e.to_string())?
            .unwrap_or(false);
        let local_only =
            crate::cashier::current(&conn)?.is_some_and(|s| !s.account.allows("reports"));
        let local_scope = if local_only {
            Some(crate::db::active_store_id(&conn)?)
        } else {
            None
        };
        let today_start_utc = Utc::now()
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .map(|ndt| ndt.and_utc())
            .unwrap_or_else(Utc::now);
        let serve_closed_local =
            end_dt <= today_start_utc && all_active_stores_archived(&conn).unwrap_or(false);
        (
            url,
            token,
            session_token,
            session_offline,
            local_scope,
            serve_closed_local,
        )
    };
    let normalized_store_id = local_scope.or(normalized_store_id);

    let mut fallback_notice = if serve_closed_local {
        "Periodo histórico cerrado servido desde el archivo local.".to_string()
    } else if session_offline {
        "Sesión sin conexión; mostrando datos locales.".to_string()
    } else {
        "Modo local sin servidor maestro configurado; mostrando datos locales.".to_string()
    };

    if !serve_closed_local && !session_offline && !server_url.is_empty() {
        let endpoint = format!("{server_url}/api/v1/admin/reports/sales");
        let start_q = start_dt.to_rfc3339();
        let end_q = end_dt.to_rfc3339();
        let mut query_params = vec![
            ("start_utc", start_q.as_str()),
            ("end_utc", end_q.as_str()),
            ("group_by", sales_group_by_param(group_by)),
            ("include_approx", if include_approx { "true" } else { "false" }),
        ];
        let offset = tz_offset_minutes.to_string();
        query_params.push(("tz_offset_minutes", offset.as_str()));
        if let Some(name) = tz_name.as_deref() {
            query_params.push(("tz_name", name));
        }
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
                let report = resp
                    .json::<SalesReportResponseDto>()
                    .await
                    .map_err(|e| format!("Invalid master sales report response: {e}"))?;
                if !include_approx && report.approx_timestamp_count != 0 {
                    return Err("El servidor no aplicó el filtro de horas aproximadas.".into());
                }
                if let Some(expected) = normalized_store_id.as_deref() {
                    if report.store_id.as_deref() != Some(expected)
                        || report
                            .individual_sales
                            .iter()
                            .any(|row| row.store_id != expected)
                    {
                        return Err("El reporte del servidor contiene una sucursal fuera del alcance autorizado.".to_string());
                    }
                }
                return Ok(report);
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
        timezone,
        include_approx,
    )
}

#[tauri::command]
pub async fn get_sales_report(
    state: tauri::State<'_, AppState>,
    start_utc: String,
    end_utc: String,
    store_id: Option<String>,
    group_by: SalesGroupBy,
    tz_name: Option<String>,
    tz_offset_minutes: Option<i32>,
    include_approx: Option<bool>,
    cashier_nonce: Option<String>,
) -> Result<SalesReportResponseDto, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "reports_local").await?;
    let store_id = super::local_scope(&state, "reports")?.or(store_id);
    get_sales_report_with_timezone(
        &state,
        start_utc,
        end_utc,
        store_id,
        group_by,
        tz_name,
        tz_offset_minutes,
        include_approx.unwrap_or(true),
    )
    .await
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

/// Re-authorize and re-query at export time, but never save a different
/// store scope when connectivity changes after the preview.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportScope {
    store_id: Option<String>,
    offline_fallback: bool,
}

impl ExportScope {
    pub(super) fn check(&self, store: Option<&str>, offline: bool) -> Result<(), String> {
        if self.store_id.as_deref() != store || self.offline_fallback != offline {
            return Err("Cambió la conexión o la sucursal. Actualiza el reporte antes de exportar.".into());
        }
        Ok(())
    }
}

#[test]
fn export_rejects_changed_store_or_connection() {
    let scope = ExportScope { store_id: Some("A".into()), offline_fallback: false };
    assert!(scope.check(Some("A"), false).is_ok());
    assert!(scope.check(Some("B"), false).is_err());
    assert!(scope.check(None, false).is_err());
    assert!(scope.check(Some("A"), true).is_err());
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportQuery {
    start_utc: String,
    end_utc: String,
    store_id: Option<String>,
    group_by: SalesGroupBy,
    tz_name: Option<String>,
    tz_offset_minutes: Option<i32>,
    include_approx: Option<bool>,
}
#[tauri::command]
pub async fn export_sales_report_csv(
    state: tauri::State<'_, AppState>,
    query: ReportQuery,
    expected_scope: ExportScope,
    filename_hint: String,
    cashier_nonce: Option<String>,
) -> Result<CsvExportResultDto, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "reports_local").await?;
    let store_id = super::local_scope(&state, "reports")?.or(query.store_id);
    let report = get_sales_report_with_timezone(
        &state,
        query.start_utc,
        query.end_utc,
        store_id,
        query.group_by,
        query.tz_name,
        query.tz_offset_minutes,
        query.include_approx.unwrap_or(true),
    )
    .await?;
    expected_scope.check(report.store_id.as_deref(), report.offline_fallback)?;
    export_sales_report_csv_headless(&state, report, filename_hint, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed_three_store_fixture() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        pos_core::db::sqlite::apply_migrations(&conn).unwrap();
        let fresh_sync = Utc::now().to_rfc3339();
        let stale_sync = (Utc::now() - ChronoDuration::hours(4)).to_rfc3339();
        conn.execute(
            "INSERT INTO stores (id, code, name, role, is_active, last_sync_at, created_at, updated_at) VALUES
               ('s1', 'BL', 'Blanco', 'master', 1, ?1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
               ('s2', 'MR', 'Morelos', 'satellite', 1, ?2, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
               ('s3', 'CT', 'Centro', 'satellite', 1, NULL, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            params![fresh_sync, stale_sync],
        )
        .unwrap();
        conn.execute_batch(
            "INSERT INTO sync_state (key, value, updated_at) VALUES
               ('archive_rev:s1', '1', '2026-01-01T00:00:00Z'),
               ('archive_rev:s2', '1', '2026-01-01T00:00:00Z'),
               ('archive_rev:s3', '1', '2026-01-01T00:00:00Z');
             INSERT INTO departments (id, name, origin_type, updated_at) VALUES
               ('d_mfg', 'Pantalon', 'manufactured', '2026-01-01T00:00:00Z'),
               ('d_srv', 'Bastillas', 'service', '2026-01-01T00:00:00Z'),
               ('d_res', 'Camisas', 'resale', '2026-01-01T00:00:00Z');
             INSERT INTO products (id, barcode, sku, name, department_id, color, size, price_cents, price_updated_at, price_updated_by_store_id, origin_type, created_at, updated_at) VALUES
               ('p_mfg', 'B1', 'S1', 'Jeans Skinny', 'd_mfg', 'INDIGO', '30', 50000, '2026-01-01T00:00:00Z', 's1', NULL, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
               ('p_srv', 'B2', 'S2', 'Bastilla', 'd_srv', NULL, NULL, 8000, '2026-01-01T00:00:00Z', 's1', NULL, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
               ('p_res', 'B3', 'S3', 'Camisa Reventa', 'd_res', 'BLANCO', 'M', 35000, '2026-01-01T00:00:00Z', 's1', 'resale', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
             INSERT INTO store_inventory (store_id, product_id, quantity, min_stock, updated_at) VALUES
               ('s1', 'p_mfg', 5, 1, '2026-01-01T00:00:00Z'),
               ('s2', 'p_mfg', 2, 1, '2026-01-01T00:00:00Z'),
               ('s3', 'p_mfg', 0, 1, '2026-01-01T00:00:00Z');
             INSERT INTO sales_tickets (id, store_id, ticket_number, subtotal_cents, status, total_cents, sold_at, created_at, is_readonly_archive) VALUES
               ('t1', 's1', 'F1', 50000, 'completed', 50000, '2026-05-10T15:00:00Z', '2026-05-10T15:00:00Z', 0),
               ('t2', 's2', 'F2', 8000, 'completed', 8000, '2026-05-10T16:00:00Z', '2026-05-10T16:00:00Z', 0),
               ('t3', 's3', 'F3', 35000, 'completed', 35000, '2026-05-10T17:00:00Z', '2026-05-10T17:00:00Z', 0),
               ('t_prev', 's1', 'FP', 40000, 'completed', 40000, '2025-05-10T15:00:00Z', '2025-05-10T15:00:00Z', 0);
             INSERT INTO sales_ticket_items (id, ticket_id, product_id, barcode_snapshot, product_name_snapshot, quantity, unit_price_cents, line_total_cents) VALUES
               ('i1', 't1', 'p_mfg', 'B1', 'Jeans Skinny', 1, 50000, 50000),
               ('i2', 't2', 'p_srv', 'B2', 'Bastilla', 1, 8000, 8000),
               ('i3', 't3', 'p_res', 'B3', 'Camisa Reventa', 1, 35000, 35000),
               ('ip', 't_prev', 'p_mfg', 'B1', 'Jeans Skinny', 1, 40000, 40000);",
        )
        .unwrap();
        conn
    }

    #[test]
    fn offline_three_store_consolidation_and_archive_check() {
        let conn = seed_three_store_fixture();
        assert!(all_active_stores_archived(&conn).unwrap());

        let start = DateTime::parse_from_rfc3339("2026-05-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let end = DateTime::parse_from_rfc3339("2026-06-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let tz = ReportTimezone::new(Some("UTC"), Some(0));

        let report = query_sales_report_sqlite(
            &conn,
            start,
            end,
            None,
            SalesGroupBy::Category,
            "local".into(),
            tz,
            true,
        )
        .unwrap();
        assert_eq!(report.branch_columns.len(), 3);
        assert_eq!(report.total_net_revenue_cents, 93000);
        let exec = report.executive_summary.as_ref().expect("executive_summary");
        assert_eq!(exec.origin_breakdown.manufactured_revenue_cents, 50000);
        assert_eq!(exec.origin_breakdown.service_bastillas_revenue_cents, 8000);
        assert_eq!(exec.origin_breakdown.resale_revenue_cents, 35000);
        assert!(report
            .whatsapp_summary_text
            .as_deref()
            .is_some_and(|s| !s.is_empty()));
        assert_eq!(report.store_freshness.len(), 3);
        assert_eq!(
            report
                .store_freshness
                .iter()
                .filter(|s| s.is_stale)
                .count(),
            2
        );

        let prog = query_sales_report_sqlite(
            &conn,
            start,
            end,
            None,
            SalesGroupBy::Programacion,
            "local".into(),
            tz,
            true,
        )
        .unwrap();
        assert_eq!(prog.programacion_rows.len(), 1);
        assert_eq!(prog.programacion_rows[0].available_stock_3_stores, 7);
    }

    #[test]
    fn sales_lines_query_plan_uses_indexes_without_scanning_items() {
        let conn = seed_three_store_fixture();
        let sql = "EXPLAIN QUERY PLAN
            SELECT sti.product_id
            FROM sales_tickets st
            JOIN sales_ticket_items sti ON sti.ticket_id = st.id
            WHERE st.status = 'completed'
              AND st.sold_at >= ?1
              AND st.sold_at < ?2
              AND (?3 IS NULL OR st.store_id = ?3)";
        let mut stmt = conn.prepare(sql).unwrap();
        let details: Vec<String> = stmt
            .query_map(
                params!["2026-05-01T00:00:00Z", "2026-06-01T00:00:00Z", Option::<String>::None],
                |r| r.get::<_, String>(3),
            )
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let joined = details.join(" | ");
        assert!(
            joined.contains("idx_sales_tickets_sold_at")
                || joined.contains("idx_sales_tickets_store_sold"),
            "expected sales_tickets date index, got: {joined}"
        );
        assert!(
            joined.contains("idx_sales_ticket_items_ticket_id"),
            "expected idx_sales_ticket_items_ticket_id, got: {joined}"
        );
        assert!(
            !joined.contains("SCAN sales_ticket_items"),
            "must not full-scan sales_ticket_items, got: {joined}"
        );
    }
}
