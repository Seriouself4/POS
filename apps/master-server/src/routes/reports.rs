//! Master-only admin reporting & live restock ("Por surtir") endpoints.

use std::collections::{BTreeMap, HashMap};

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, Offset, Utc};
use pos_core::catalog_normalize::OriginType;
use pos_core::reports::{
    build_executive_summary, build_programacion_rows, format_whatsapp_summary,
    split_legacy_name_and_size, BranchPeriodMetricDto, BranchSalesAggregateInput,
    ProgramacionStockInput, RawSaleLine, ReportTimezone, ResetRestockQueueResponseDto,
    RestockQueueItemDto, RestockQueueResponseDto, SaleSourceType, SalesGroupBy,
    SalesReportResponseDto, StoreFreshnessDto,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::Row;
use uuid::Uuid;

use crate::auth::AdminPrincipal;
use crate::routes::admin::AdminError;
use crate::routes::AppState;

const RESTOCK_CUTOFF_SETTING_KEY: &str = "restock_cutoff_utc";

fn internal_error(context: &str, err: impl std::fmt::Display) -> AdminError {
    AdminError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: format!("{context}: {err}"),
    }
}

fn trim_non_empty(value: Option<String>) -> Option<String> {
    value
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

async fn resolve_store_name(state: &AppState, store_id: Uuid) -> Result<String, AdminError> {
    let row = sqlx::query("SELECT name FROM stores WHERE id = $1")
        .bind(store_id)
        .fetch_optional(&state.pool)
        .await
        .map_err(|e| internal_error("lookup store failed", e))?;

    match row {
        Some(r) => r
            .try_get::<String, _>("name")
            .map_err(|e| internal_error("read store name failed", e)),
        None => Err(AdminError {
            status: StatusCode::NOT_FOUND,
            message: format!("store {store_id} not found"),
        }),
    }
}

#[derive(Debug, Deserialize)]
pub struct SalesReportQuery {
    pub start_utc: DateTime<Utc>,
    pub end_utc: DateTime<Utc>,
    pub store_id: Option<Uuid>,
    pub group_by: SalesGroupBy,
    pub tz_name: Option<String>,
    pub tz_offset_minutes: Option<i32>,
    pub include_approx: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct RestockQueueQuery {
    pub store_id: Uuid,
    pub today_start_utc: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetRestockQueueRequest {
    #[serde(alias = "store_id")]
    pub store_id: Uuid,
    #[serde(alias = "cutoff_utc")]
    pub cutoff_utc: Option<DateTime<Utc>>,
}

const SALES_LINES_SQL: &str = "
    -- Older exchange projections use server receipt time. Use the first
    -- accepted event for this store and exchange, never a disputed event.
    WITH exchange_times AS (
        SELECT DISTINCT ON (origin_store_id, payload_json #>> '{data,exchange_id}')
            origin_store_id, payload_json #>> '{data,exchange_id}' AS exchange_id, occurred_at
        FROM sync_events
        WHERE event_type = 'exchange_completed'
          AND ($3::UUID IS NULL OR origin_store_id = $3)
        ORDER BY origin_store_id, payload_json #>> '{data,exchange_id}', server_seq
    ), report_exchanges AS (
        SELECT e.id, e.store_id, e.new_ticket_id,
               COALESCE(t.occurred_at, e.created_at) AS created_at
        FROM exchanges e
        LEFT JOIN exchange_times t
          ON t.origin_store_id = e.store_id AND t.exchange_id = e.id::text
        WHERE ($3::UUID IS NULL OR e.store_id = $3)
    )
    SELECT
        sti.product_id,
        p.barcode,
        COALESCE(p.sku, '') AS sku,
        p.name,
        d.name AS department_name,
        p.color,
        p.size,
        COALESCE(p.origin_type, d.origin_type, 'manufactured') AS origin_type,
        sti.quantity::BIGINT AS qty,
        sti.line_total_cents::BIGINT AS revenue_cents,
        'sale:' || st.id AS tx_id,
        CASE WHEN st.is_readonly_archive THEN 'archive_sale' ELSE 'sale' END AS source_type,
        st.ticket_number AS folio,
        st.store_id,
        s.name AS store_name,
        st.sold_at AS occurred_at_utc,
        st.is_readonly_archive AS is_readonly_archive
    FROM sales_ticket_items sti
    JOIN sales_tickets st ON st.id = sti.ticket_id
    JOIN products p ON p.id = sti.product_id
    JOIN stores s ON s.id = st.store_id
    LEFT JOIN departments d ON d.id = p.department_id AND d.deleted_at IS NULL
    WHERE st.status = 'completed'
      AND st.sold_at >= $1::timestamptz - CASE WHEN st.is_readonly_archive THEN interval '24 hours' ELSE interval '0' END
      AND st.sold_at < $2::timestamptz + CASE WHEN st.is_readonly_archive THEN interval '24 hours' ELSE interval '0' END
      AND ($3::UUID IS NULL OR st.store_id = $3)

    UNION ALL

    SELECT
        li.product_id,
        p.barcode,
        COALESCE(p.sku, '') AS sku,
        p.name,
        d.name AS department_name,
        p.color,
        p.size,
        COALESCE(p.origin_type, d.origin_type, 'manufactured') AS origin_type,
        li.quantity::BIGINT AS qty,
        li.line_total_cents::BIGINT AS revenue_cents,
        'layaway:' || l.id AS tx_id,
        'layaway_payoff' AS source_type,
        l.ticket_number AS folio,
        l.store_id,
        s.name AS store_name,
        COALESCE(l.paid_at, l.updated_at, l.opened_at) AS occurred_at_utc,
        l.is_readonly_archive AS is_readonly_archive
    FROM layaway_items li
    JOIN layaways l ON l.id = li.layaway_id
    JOIN products p ON p.id = li.product_id
    JOIN stores s ON s.id = l.store_id
    LEFT JOIN departments d ON d.id = p.department_id AND d.deleted_at IS NULL
    WHERE l.status = 'paid'
      AND COALESCE(l.paid_at, l.updated_at, l.opened_at) >= $1
      AND COALESCE(l.paid_at, l.updated_at, l.opened_at) < $2
      AND ($3::UUID IS NULL OR l.store_id = $3)

    UNION ALL

    SELECT
        im.product_id,
        p.barcode,
        COALESCE(p.sku, '') AS sku,
        p.name,
        d.name AS department_name,
        p.color,
        p.size,
        COALESCE(p.origin_type, d.origin_type, 'manufactured') AS origin_type,
        (-im.delta)::BIGINT AS qty,
        ((-im.delta) * p.price_cents)::BIGINT AS revenue_cents,
        COALESCE('exchange:' || ex.id, 'exchange_mov:' || im.id) AS tx_id,
        'exchange_adjustment' AS source_type,
        NULL AS folio,
        im.store_id,
        s.name AS store_name,
        COALESCE(ex.created_at, im.created_at) AS occurred_at_utc,
        false AS is_readonly_archive
    FROM inventory_movements im
    LEFT JOIN report_exchanges ex ON ex.id = im.reference_id AND ex.store_id = im.store_id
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
      AND COALESCE(ex.created_at, im.created_at) >= $1
      AND COALESCE(ex.created_at, im.created_at) < $2
      AND ($3::UUID IS NULL OR im.store_id = $3)

    UNION ALL

    SELECT
        eri.product_id,
        p.barcode,
        COALESCE(p.sku, '') AS sku,
        p.name,
        d.name AS department_name,
        p.color,
        p.size,
        COALESCE(p.origin_type, d.origin_type, 'manufactured') AS origin_type,
        (-eri.quantity)::BIGINT AS qty,
        (-eri.line_total_cents)::BIGINT AS revenue_cents,
        'exchange:' || ex.id AS tx_id,
        'exchange_adjustment' AS source_type,
        NULL AS folio,
        ex.store_id,
        s.name AS store_name,
        ex.created_at AS occurred_at_utc,
        false AS is_readonly_archive
    FROM exchange_returned_items eri
    JOIN report_exchanges ex ON ex.id = eri.exchange_id
    JOIN products p ON p.id = eri.product_id
    JOIN stores s ON s.id = ex.store_id
    LEFT JOIN departments d ON d.id = p.department_id AND d.deleted_at IS NULL
    WHERE ex.created_at >= $1
      AND ex.created_at < $2
      AND ($3::UUID IS NULL OR ex.store_id = $3)
";

fn shift_utc_year_back(dt: DateTime<Utc>) -> DateTime<Utc> {
    let target_year = dt.year() - 1;
    let month = dt.month();
    let day = if month == 2 && dt.day() == 29 {
        28
    } else {
        dt.day()
    };
    let date = NaiveDate::from_ymd_opt(target_year, month, day)
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(target_year, 2, 28).expect("valid Feb 28"));
    DateTime::<Utc>::from_naive_utc_and_offset(date.and_time(dt.time()), Utc)
}

fn local_midnight_to_utc(date: NaiveDate, offset: FixedOffset) -> DateTime<Utc> {
    let naive = date.and_hms_opt(0, 0, 0).expect("valid midnight");
    DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc)
        - Duration::seconds(i64::from(offset.local_minus_utc()))
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let (next_year, next_month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let next_first = NaiveDate::from_ymd_opt(next_year, next_month, 1).expect("valid date");
    let first = NaiveDate::from_ymd_opt(year, month, 1).expect("valid date");
    (next_first - first).num_days() as u32
}

fn parse_raw_sale_lines(rows: Vec<sqlx::postgres::PgRow>) -> Result<Vec<RawSaleLine>, AdminError> {
    let mut raw_lines = Vec::with_capacity(rows.len());
    for row in rows {
        let origin_raw: Option<String> = row
            .try_get("origin_type")
            .map_err(|e| internal_error("read origin_type", e))?;
        let origin_type = origin_raw
            .as_deref()
            .and_then(OriginType::parse)
            .unwrap_or_default();
        raw_lines.push(RawSaleLine {
            tx_id: row
                .try_get("tx_id")
                .map_err(|e| internal_error("read tx_id", e))?,
            source_type: match row
                .try_get::<String, _>("source_type")
                .map_err(|e| internal_error("read source_type", e))?
                .as_str()
            {
                "sale" => SaleSourceType::Sale,
                "archive_sale" => SaleSourceType::ArchiveSale,
                "layaway_payoff" => SaleSourceType::LayawayPayoff,
                _ => SaleSourceType::ExchangeAdjustment,
            },
            folio: row
                .try_get("folio")
                .map_err(|e| internal_error("read folio", e))?,
            store_id: row
                .try_get::<Uuid, _>("store_id")
                .map_err(|e| internal_error("read store_id", e))?
                .to_string(),
            store_name: row
                .try_get("store_name")
                .map_err(|e| internal_error("read store_name", e))?,
            occurred_at_utc: row
                .try_get::<Option<DateTime<Utc>>, _>("occurred_at_utc")
                .map_err(|e| internal_error("read occurred_at_utc", e))?
                .map(|t| t.to_rfc3339()),
            is_readonly_archive: row
                .try_get("is_readonly_archive")
                .map_err(|e| internal_error("read archive flag", e))?,
            product_id: row
                .try_get("product_id")
                .map_err(|e| internal_error("read product_id", e))?,
            barcode: row
                .try_get("barcode")
                .map_err(|e| internal_error("read barcode", e))?,
            sku: row
                .try_get("sku")
                .map_err(|e| internal_error("read sku", e))?,
            name: row
                .try_get("name")
                .map_err(|e| internal_error("read name", e))?,
            department_name: row
                .try_get("department_name")
                .map_err(|e| internal_error("read department_name", e))?,
            color: row
                .try_get("color")
                .map_err(|e| internal_error("read color", e))?,
            size: row
                .try_get("size")
                .map_err(|e| internal_error("read size", e))?,
            origin_type,
            qty: row
                .try_get("qty")
                .map_err(|e| internal_error("read qty", e))?,
            revenue_cents: row
                .try_get("revenue_cents")
                .map_err(|e| internal_error("read revenue_cents", e))?,
        });
    }
    Ok(raw_lines)
}

fn filter_lines_for_window(
    lines: &[RawSaleLine],
    start_utc: DateTime<Utc>,
    end_utc: DateTime<Utc>,
    tz: ReportTimezone,
    include_approx: bool,
) -> Vec<RawSaleLine> {
    lines
        .iter()
        .filter(|line| {
            let Some(ref raw_ts) = line.occurred_at_utc else {
                return include_approx;
            };
            let Ok(stored) = DateTime::parse_from_rfc3339(raw_ts) else {
                return include_approx;
            };
            let instant = if line.source_type == SaleSourceType::ArchiveSale {
                match tz.ticket_instant(stored.to_utc()) {
                    Some(t) => t,
                    None => {
                        let local_start = tz.local(start_utc).naive_local();
                        let local_end = tz.local(end_utc).naive_local();
                        return (local_start..local_end).contains(&stored.naive_utc());
                    }
                }
            } else {
                stored.to_utc()
            };
            instant >= start_utc && instant < end_utc
        })
        .cloned()
        .collect()
}

/// `GET /api/v1/admin/reports/sales`
pub async fn get_sales_report(
    admin: AdminPrincipal,
    State(state): State<AppState>,
    Query(mut query): Query<SalesReportQuery>,
) -> Result<Json<SalesReportResponseDto>, AdminError> {
    if !admin.account.as_ref().is_some_and(|a| a.allows("reports")) {
        query.store_id = Some(
            admin
                .store
                .as_ref()
                .ok_or_else(|| AdminError {
                    status: StatusCode::FORBIDDEN,
                    message: "Falta la tienda".into(),
                })?
                .store_id,
        );
    }
    if query.end_utc <= query.start_utc {
        return Err(AdminError {
            status: StatusCode::BAD_REQUEST,
            message: "end_utc must be strictly greater than start_utc".to_string(),
        });
    }

    let store_name = match query.store_id {
        Some(sid) => resolve_store_name(&state, sid).await?,
        None => "Todas las sucursales".to_string(),
    };
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| internal_error("acquire audit conn failed", e))?;
    crate::routes::accounts::audit(
        &mut conn,
        admin.actor,
        admin.store.as_ref().map(|s| s.store_id).or(query.store_id),
        "reports_sales",
        query.store_id,
    )
    .await
    .map_err(|e| AdminError {
        status: e.status,
        message: e.message,
    })?;
    drop(conn);

    let tz = ReportTimezone::new(query.tz_name.as_deref(), query.tz_offset_minutes);
    let include_approx = query.include_approx.unwrap_or(true);

    // (a) Active stores + last_sync_at for freshness and store code lookups
    let store_rows = sqlx::query(
        "SELECT id, code, name, last_sync_at,
                (last_sync_at IS NULL OR last_sync_at < NOW() - INTERVAL '2 hours') AS is_stale
         FROM stores
         WHERE is_active = true
         ORDER BY code, name, id",
    )
    .fetch_all(&state.pool)
    .await
    .map_err(|e| internal_error("query store freshness failed", e))?;

    let mut store_freshness = Vec::with_capacity(store_rows.len());
    let mut store_code_by_id = HashMap::with_capacity(store_rows.len());
    let mut active_store_tuples = Vec::with_capacity(store_rows.len());
    for row in store_rows {
        let id: Uuid = row
            .try_get("id")
            .map_err(|e| internal_error("read store id", e))?;
        let code: String = row
            .try_get("code")
            .map_err(|e| internal_error("read store code", e))?;
        let name: String = row
            .try_get("name")
            .map_err(|e| internal_error("read store name", e))?;
        let last_sync_at: Option<DateTime<Utc>> = row
            .try_get("last_sync_at")
            .map_err(|e| internal_error("read last_sync_at", e))?;
        let is_stale: bool = row
            .try_get("is_stale")
            .map_err(|e| internal_error("read is_stale", e))?;
        let id_str = id.to_string();
        store_code_by_id.insert(id_str.clone(), code.clone());
        if query.store_id.is_none_or(|sid| sid == id) {
            active_store_tuples.push((id_str.clone(), code.clone(), name.clone()));
        }
        store_freshness.push(StoreFreshnessDto {
            store_id: id_str,
            store_code: code,
            store_name: name,
            last_sync_at: last_sync_at.map(|ts| ts.to_rfc3339()),
            is_stale,
        });
    }

    // Current period sales lines
    let raw_rows = sqlx::query(SALES_LINES_SQL)
        .bind(query.start_utc)
        .bind(query.end_utc)
        .bind(query.store_id)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| internal_error("query sales report failed", e))?;
    let raw_lines = parse_raw_sale_lines(raw_rows)?;
    let current_filtered =
        filter_lines_for_window(&raw_lines, query.start_utc, query.end_utc, tz, include_approx);

    // (b) Prior-year sales lines (Feb 29 -> 28 safe)
    let prior_start_utc = shift_utc_year_back(query.start_utc);
    let prior_end_utc = shift_utc_year_back(query.end_utc);
    let prior_rows = sqlx::query(SALES_LINES_SQL)
        .bind(prior_start_utc)
        .bind(prior_end_utc)
        .bind(query.store_id)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| internal_error("query prior year sales report failed", e))?;
    let prior_raw_lines = parse_raw_sale_lines(prior_rows)?;
    let prior_filtered = filter_lines_for_window(
        &prior_raw_lines,
        prior_start_utc,
        prior_end_utc,
        tz,
        include_approx,
    );

    // (c) Per-branch Jan-1 YTD, prior-year full, prior-year YTD aggregates + open layaways
    let start_local = tz.local(query.start_utc);
    let end_local = tz.local(query.end_utc);
    let local_offset = end_local.offset().fix();
    let period_end_inc = (end_local - Duration::seconds(1)).date_naive();
    let period_start_date = start_local.date_naive();
    let ref_year = period_end_inc.year();
    let ytd_start_utc = local_midnight_to_utc(
        NaiveDate::from_ymd_opt(ref_year, 1, 1).expect("valid Jan 1"),
        local_offset,
    );
    let ytd_end_utc = query.end_utc;
    let prior_year_full_start_utc = local_midnight_to_utc(
        NaiveDate::from_ymd_opt(ref_year - 1, 1, 1).expect("valid prior Jan 1"),
        local_offset,
    );
    let prior_year_full_end_utc = ytd_start_utc;
    let prior_year_ytd_end_utc = shift_utc_year_back(query.end_utc);

    let branch_agg_sql = "
        WITH exchange_times AS (
            SELECT DISTINCT ON (origin_store_id, payload_json #>> '{data,exchange_id}')
                origin_store_id, payload_json #>> '{data,exchange_id}' AS exchange_id, occurred_at
            FROM sync_events
            WHERE event_type = 'exchange_completed'
              AND ($6::UUID IS NULL OR origin_store_id = $6)
            ORDER BY origin_store_id, payload_json #>> '{data,exchange_id}', server_seq
        ), report_exchanges AS (
            SELECT e.id, e.store_id, e.new_ticket_id,
                   COALESCE(t.occurred_at, e.created_at) AS created_at
            FROM exchanges e
            LEFT JOIN exchange_times t
              ON t.origin_store_id = e.store_id AND t.exchange_id = e.id::text
            WHERE ($6::UUID IS NULL OR e.store_id = $6)
        ), combined_lines AS (
            SELECT st.store_id,
                   sti.quantity::BIGINT AS qty,
                   sti.line_total_cents::BIGINT AS revenue_cents,
                   st.sold_at AS occurred_at_utc
            FROM sales_ticket_items sti
            JOIN sales_tickets st ON st.id = sti.ticket_id
            WHERE st.status = 'completed'
              AND st.sold_at >= $1
              AND st.sold_at < $2
              AND ($6::UUID IS NULL OR st.store_id = $6)

            UNION ALL

            SELECT l.store_id,
                   li.quantity::BIGINT AS qty,
                   li.line_total_cents::BIGINT AS revenue_cents,
                   COALESCE(l.paid_at, l.updated_at, l.opened_at) AS occurred_at_utc
            FROM layaway_items li
            JOIN layaways l ON l.id = li.layaway_id
            WHERE l.status = 'paid'
              AND COALESCE(l.paid_at, l.updated_at, l.opened_at) >= $1
              AND COALESCE(l.paid_at, l.updated_at, l.opened_at) < $2
              AND ($6::UUID IS NULL OR l.store_id = $6)

            UNION ALL

            SELECT im.store_id,
                   (-im.delta)::BIGINT AS qty,
                   ((-im.delta) * p.price_cents)::BIGINT AS revenue_cents,
                   COALESCE(ex.created_at, im.created_at) AS occurred_at_utc
            FROM inventory_movements im
            LEFT JOIN report_exchanges ex ON ex.id = im.reference_id AND ex.store_id = im.store_id
            JOIN products p ON p.id = im.product_id
            WHERE im.reason = 'exchange_out'
              AND im.delta < 0
              AND (
                  ex.id IS NULL
                  OR ex.new_ticket_id IS NULL
                  OR NOT EXISTS (
                      SELECT 1 FROM sales_ticket_items sti WHERE sti.ticket_id = ex.new_ticket_id
                  )
              )
              AND COALESCE(ex.created_at, im.created_at) >= $1
              AND COALESCE(ex.created_at, im.created_at) < $2
              AND ($6::UUID IS NULL OR im.store_id = $6)

            UNION ALL

            SELECT ex.store_id,
                   (-eri.quantity)::BIGINT AS qty,
                   (-eri.line_total_cents)::BIGINT AS revenue_cents,
                   ex.created_at AS occurred_at_utc
            FROM exchange_returned_items eri
            JOIN report_exchanges ex ON ex.id = eri.exchange_id
            WHERE ex.created_at >= $1
              AND ex.created_at < $2
              AND ($6::UUID IS NULL OR ex.store_id = $6)
        ), branch_sales AS (
            SELECT
                store_id,
                COALESCE(SUM(revenue_cents) FILTER (WHERE occurred_at_utc >= $3 AND occurred_at_utc < $2), 0)::BIGINT AS ytd_revenue_cents,
                COALESCE(SUM(qty) FILTER (WHERE occurred_at_utc >= $3 AND occurred_at_utc < $2), 0)::BIGINT AS ytd_qty,
                COALESCE(SUM(revenue_cents) FILTER (WHERE occurred_at_utc >= $1 AND occurred_at_utc < $4), 0)::BIGINT AS prior_year_full_revenue_cents,
                COALESCE(SUM(revenue_cents) FILTER (WHERE occurred_at_utc >= $1 AND occurred_at_utc < $5), 0)::BIGINT AS prior_year_ytd_revenue_cents
            FROM combined_lines
            GROUP BY store_id
        ), open_layaways AS (
            SELECT store_id, COALESCE(SUM(remaining_cents), 0)::BIGINT AS open_layaways_cents
            FROM layaways
            WHERE status = 'open'
              AND ($6::UUID IS NULL OR store_id = $6)
            GROUP BY store_id
        )
        SELECT
            s.id AS store_id,
            s.code AS store_code,
            s.name AS store_name,
            COALESCE(bs.ytd_revenue_cents, 0)::BIGINT AS ytd_revenue_cents,
            COALESCE(bs.ytd_qty, 0)::BIGINT AS ytd_qty,
            COALESCE(bs.prior_year_full_revenue_cents, 0)::BIGINT AS prior_year_full_revenue_cents,
            COALESCE(bs.prior_year_ytd_revenue_cents, 0)::BIGINT AS prior_year_ytd_revenue_cents,
            COALESCE(ol.open_layaways_cents, 0)::BIGINT AS open_layaways_cents
        FROM stores s
        LEFT JOIN branch_sales bs ON bs.store_id = s.id
        LEFT JOIN open_layaways ol ON ol.store_id = s.id
        WHERE ($6::UUID IS NULL AND s.is_active = true) OR s.id = $6
        ORDER BY s.code, s.name, s.id
    ";
    let branch_agg_rows = sqlx::query(branch_agg_sql)
        .bind(prior_year_full_start_utc)
        .bind(ytd_end_utc)
        .bind(ytd_start_utc)
        .bind(prior_year_full_end_utc)
        .bind(prior_year_ytd_end_utc)
        .bind(query.store_id)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| internal_error("query branch sales aggregates failed", e))?;

    let mut branch_inputs = Vec::with_capacity(branch_agg_rows.len());
    for row in branch_agg_rows {
        branch_inputs.push(BranchSalesAggregateInput {
            store_id: row
                .try_get::<Uuid, _>("store_id")
                .map_err(|e| internal_error("read branch store_id", e))?
                .to_string(),
            store_code: row
                .try_get("store_code")
                .map_err(|e| internal_error("read branch store_code", e))?,
            store_name: row
                .try_get("store_name")
                .map_err(|e| internal_error("read branch store_name", e))?,
            ytd_revenue_cents: row
                .try_get("ytd_revenue_cents")
                .map_err(|e| internal_error("read ytd_revenue_cents", e))?,
            ytd_qty: row
                .try_get("ytd_qty")
                .map_err(|e| internal_error("read ytd_qty", e))?,
            prior_year_full_revenue_cents: row
                .try_get("prior_year_full_revenue_cents")
                .map_err(|e| internal_error("read prior_year_full_revenue_cents", e))?,
            prior_year_ytd_revenue_cents: row
                .try_get("prior_year_ytd_revenue_cents")
                .map_err(|e| internal_error("read prior_year_ytd_revenue_cents", e))?,
            open_layaways_cents: row
                .try_get("open_layaways_cents")
                .map_err(|e| internal_error("read open_layaways_cents", e))?,
        });
    }

    // (d) Programacion stock inputs when requested
    let programacion_rows = if query.group_by == SalesGroupBy::Programacion {
        let stock_rows = sqlx::query(
            "SELECT
                 s.id AS store_id,
                 s.code AS store_code,
                 s.name AS store_name,
                 COALESCE(d.name, 'General') AS category,
                 p.name AS product_name,
                 p.color,
                 p.size,
                 COALESCE(p.origin_type, d.origin_type, 'manufactured') AS origin_type,
                 (COALESCE(si.quantity, 0) - COALESCE(holds.reserved, 0))::BIGINT AS available_qty
             FROM products p
             CROSS JOIN stores s
             LEFT JOIN departments d ON d.id = p.department_id AND d.deleted_at IS NULL
             LEFT JOIN store_inventory si ON si.product_id = p.id AND si.store_id = s.id
             LEFT JOIN (
                 SELECT li.product_id, l.store_id,
                        SUM(CASE WHEN NOT l.stock_already_deducted THEN li.quantity ELSE 0 END) AS reserved
                 FROM layaway_items li
                 JOIN layaways l ON l.id = li.layaway_id
                 WHERE l.status = 'open'
                   AND ($1::UUID IS NULL OR l.store_id = $1)
                 GROUP BY li.product_id, l.store_id
             ) holds ON holds.product_id = p.id AND holds.store_id = s.id
             WHERE p.is_active
               AND (($1::UUID IS NULL AND s.is_active) OR s.id = $1)",
        )
        .bind(query.store_id)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| internal_error("query programacion stock failed", e))?;

        let mut stock_inputs = Vec::with_capacity(stock_rows.len());
        for row in stock_rows {
            let origin_raw: Option<String> = row
                .try_get("origin_type")
                .map_err(|e| internal_error("read stock origin_type", e))?;
            stock_inputs.push(ProgramacionStockInput {
                store_id: row
                    .try_get::<Uuid, _>("store_id")
                    .map_err(|e| internal_error("read stock store_id", e))?
                    .to_string(),
                store_code: row
                    .try_get("store_code")
                    .map_err(|e| internal_error("read stock store_code", e))?,
                store_name: row
                    .try_get("store_name")
                    .map_err(|e| internal_error("read stock store_name", e))?,
                category: row
                    .try_get("category")
                    .map_err(|e| internal_error("read stock category", e))?,
                product_name: row
                    .try_get("product_name")
                    .map_err(|e| internal_error("read stock product_name", e))?,
                color: row
                    .try_get("color")
                    .map_err(|e| internal_error("read stock color", e))?,
                size: row
                    .try_get("size")
                    .map_err(|e| internal_error("read stock size", e))?,
                origin_type: origin_raw
                    .as_deref()
                    .and_then(OriginType::parse)
                    .unwrap_or_default(),
                available_qty: row
                    .try_get("available_qty")
                    .map_err(|e| internal_error("read stock available_qty", e))?,
            });
        }

        let period_weeks = ((query.end_utc - query.start_utc).num_seconds() as f64
            / (7.0 * 86_400.0))
            .max(1.0 / 7.0);
        build_programacion_rows(&current_filtered, &stock_inputs, &active_store_tuples, period_weeks)
    } else {
        Vec::new()
    };

    // Per-branch period columns from normalized current lines
    let mut branch_map: BTreeMap<String, BranchPeriodMetricDto> = BTreeMap::new();
    for line in &current_filtered {
        let entry = branch_map
            .entry(line.store_id.clone())
            .or_insert_with(|| BranchPeriodMetricDto {
                store_id: line.store_id.clone(),
                store_code: store_code_by_id
                    .get(&line.store_id)
                    .cloned()
                    .unwrap_or_default(),
                store_name: line.store_name.clone(),
                revenue_cents: 0,
                qty: 0,
            });
        entry.revenue_cents += line.revenue_cents;
        entry.qty += line.qty;
    }
    let mut branch_columns: Vec<BranchPeriodMetricDto> = branch_map.into_values().collect();
    branch_columns.sort_by(|a, b| {
        a.store_code
            .cmp(&b.store_code)
            .then_with(|| a.store_name.cmp(&b.store_name))
            .then_with(|| a.store_id.cmp(&b.store_id))
    });

    let mut report = SalesReportResponseDto {
        start_utc: query.start_utc.to_rfc3339(),
        end_utc: query.end_utc.to_rfc3339(),
        store_id: query.store_id.map(|id| id.to_string()),
        store_name,
        group_by: query.group_by,
        total_net_qty: 0,
        total_net_revenue_cents: 0,
        offline_fallback: false,
        offline_notice: None,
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
    report.populate_sales(raw_lines, query.start_utc, query.end_utc, tz, include_approx);

    let current_month_year = if period_start_date.year() == period_end_inc.year()
        && period_start_date.month() == period_end_inc.month()
    {
        Some((period_end_inc.year(), period_end_inc.month()))
    } else {
        None
    };
    let remaining_days_in_period = if let Some((y, m)) = current_month_year {
        days_in_month(y, m).saturating_sub(period_end_inc.day())
    } else {
        0
    };
    let prior_start_local = tz.local(prior_start_utc).date_naive();
    let prior_end_inc = (tz.local(prior_end_utc) - Duration::seconds(1)).date_naive();
    let prior_period_label = if prior_start_local.year() == prior_end_inc.year()
        && prior_start_local.month() == prior_end_inc.month()
    {
        format!("{:04}-{:02}", prior_start_local.year(), prior_start_local.month())
    } else {
        format!(
            "{} al {}",
            prior_start_local.format("%Y-%m-%d"),
            prior_end_inc.format("%Y-%m-%d")
        )
    };
    let period_label = if period_start_date == period_end_inc {
        period_start_date.format("%Y-%m-%d").to_string()
    } else {
        format!(
            "{} al {}",
            period_start_date.format("%Y-%m-%d"),
            period_end_inc.format("%Y-%m-%d")
        )
    };

    report.executive_summary = Some(build_executive_summary(
        &current_filtered,
        &prior_filtered,
        branch_inputs,
        current_month_year,
        tz,
        &prior_period_label,
        remaining_days_in_period,
        report.total_sale_transactions,
        report.total_net_revenue_cents,
        report.total_net_qty,
    ));
    report.whatsapp_summary_text = Some(format_whatsapp_summary(&report, &period_label));
    Ok(Json(report))
}

/// `GET /api/v1/admin/reports/restock-queue`
pub async fn get_restock_queue(
    admin: AdminPrincipal,
    State(state): State<AppState>,
    Query(query): Query<RestockQueueQuery>,
) -> Result<Json<RestockQueueResponseDto>, AdminError> {
    super::admin::restrict_stock(&admin, query.store_id)?;
    let store_name = resolve_store_name(&state, query.store_id).await?;
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| internal_error("acquire audit conn failed", e))?;
    crate::routes::accounts::audit(
        &mut conn,
        admin.actor,
        admin
            .store
            .as_ref()
            .map(|s| s.store_id)
            .or(Some(query.store_id)),
        "reports_restock_queue",
        Some(query.store_id),
    )
    .await
    .map_err(|e| AdminError {
        status: e.status,
        message: e.message,
    })?;
    drop(conn);

    let setting_row =
        sqlx::query("SELECT value_json FROM app_settings WHERE store_id = $1 AND key = $2")
            .bind(query.store_id)
            .bind(RESTOCK_CUTOFF_SETTING_KEY)
            .fetch_optional(&state.pool)
            .await
            .map_err(|e| internal_error("read restock cutoff setting failed", e))?;

    let persisted_cutoff: Option<DateTime<Utc>> = setting_row
        .and_then(|row| row.try_get::<Value, _>("value_json").ok())
        .and_then(|val| val.as_str().map(str::to_string))
        .and_then(|raw| DateTime::parse_from_rfc3339(&raw).ok())
        .map(|dt| dt.with_timezone(&Utc));

    let effective_cutoff = match persisted_cutoff {
        Some(c) => query.today_start_utc.max(c),
        None => query.today_start_utc,
    };

    let net_sold_sql = "
        SELECT product_id, SUM(qty)::BIGINT AS net_sold_qty
        FROM (
            SELECT sti.product_id, sti.quantity::BIGINT AS qty
            FROM sales_ticket_items sti
            JOIN sales_tickets st ON st.id = sti.ticket_id
            WHERE st.store_id = $1
              AND st.status = 'completed'
              AND st.sold_at >= $2

            UNION ALL

            SELECT li.product_id, li.quantity::BIGINT AS qty
            FROM layaway_items li
            JOIN layaways l ON l.id = li.layaway_id
            WHERE l.store_id = $1
              AND l.status = 'paid'
              AND COALESCE(l.paid_at, l.updated_at, l.opened_at) >= $2

            UNION ALL

            SELECT im.product_id, (-im.delta)::BIGINT AS qty
            FROM inventory_movements im
            LEFT JOIN exchanges ex ON ex.id = im.reference_id
            WHERE im.store_id = $1
              AND im.reason = 'exchange_out'
              AND im.delta < 0
              AND (
                  ex.id IS NULL
                  OR ex.new_ticket_id IS NULL
                  OR NOT EXISTS (
                      SELECT 1 FROM sales_ticket_items sti WHERE sti.ticket_id = ex.new_ticket_id
                  )
              )
              AND COALESCE(ex.created_at, im.created_at) >= $2

            UNION ALL

            SELECT eri.product_id, (-eri.quantity)::BIGINT AS qty
            FROM exchange_returned_items eri
            JOIN exchanges ex ON ex.id = eri.exchange_id
            WHERE ex.store_id = $1
              AND ex.created_at >= $2
        ) sold_lines
        GROUP BY product_id
    ";

    let sold_rows = sqlx::query(net_sold_sql)
        .bind(query.store_id)
        .bind(effective_cutoff)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| internal_error("query restock net sold failed", e))?;

    let mut net_sold_by_product: HashMap<Uuid, i64> = HashMap::with_capacity(sold_rows.len());
    for row in sold_rows {
        let product_id: Uuid = row
            .try_get("product_id")
            .map_err(|e| internal_error("read sold product_id", e))?;
        let qty: i64 = row
            .try_get("net_sold_qty")
            .map_err(|e| internal_error("read net_sold_qty", e))?;
        if qty > 0 {
            net_sold_by_product.insert(product_id, qty);
        }
    }

    if net_sold_by_product.is_empty() {
        return Ok(Json(RestockQueueResponseDto {
            store_id: query.store_id.to_string(),
            store_name,
            cutoff_utc: effective_cutoff.to_rfc3339(),
            refreshed_at_utc: Utc::now().to_rfc3339(),
            total_pending_qty: 0,
            offline_fallback: false,
            offline_notice: None,
            items: Vec::new(),
        }));
    }

    let restocked_rows = sqlx::query(
        "SELECT product_id, COALESCE(SUM(delta), 0)::BIGINT AS master_restocked_qty
         FROM inventory_movements
         WHERE store_id = $1
           AND reason = 'master_adjustment'
           AND delta > 0
           AND created_at >= $2
         GROUP BY product_id",
    )
    .bind(query.store_id)
    .bind(effective_cutoff)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| internal_error("query master restock movements failed", e))?;

    let mut restocked_by_product: HashMap<Uuid, i64> = HashMap::with_capacity(restocked_rows.len());
    for row in restocked_rows {
        let product_id: Uuid = row
            .try_get("product_id")
            .map_err(|e| internal_error("read restocked product_id", e))?;
        let qty: i64 = row
            .try_get("master_restocked_qty")
            .map_err(|e| internal_error("read master_restocked_qty", e))?;
        restocked_by_product.insert(product_id, qty);
    }

    let product_ids: Vec<Uuid> = net_sold_by_product.keys().copied().collect();
    let meta_rows = sqlx::query(
        "SELECT
             p.id,
             p.barcode,
             COALESCE(p.sku, '') AS sku,
             p.name,
             d.name AS category,
             p.color,
             p.size,
             si.quantity::BIGINT AS current_stock_qty
         FROM products p
         LEFT JOIN departments d ON d.id = p.department_id AND d.deleted_at IS NULL
         LEFT JOIN store_inventory si ON si.store_id = $1 AND si.product_id = p.id
         WHERE p.id = ANY($2)",
    )
    .bind(query.store_id)
    .bind(&product_ids)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| internal_error("query restock product metadata failed", e))?;

    let mut items = Vec::new();
    for row in meta_rows {
        let product_id: Uuid = row
            .try_get("id")
            .map_err(|e| internal_error("read product id", e))?;
        let net_sold_qty = net_sold_by_product.get(&product_id).copied().unwrap_or(0);
        let master_restocked_qty = restocked_by_product.get(&product_id).copied().unwrap_or(0);
        let pending_qty = (net_sold_qty - master_restocked_qty).max(0);
        if pending_qty <= 0 {
            continue;
        }

        let raw_name: String = row
            .try_get("name")
            .map_err(|e| internal_error("read product name", e))?;
        let raw_size: Option<String> = row
            .try_get("size")
            .map_err(|e| internal_error("read product size", e))?;
        let (_clean_name, resolved_size) =
            split_legacy_name_and_size(&raw_name, raw_size.as_deref());

        let category = trim_non_empty(
            row.try_get("category")
                .map_err(|e| internal_error("read category", e))?,
        );
        let color = trim_non_empty(
            row.try_get("color")
                .map_err(|e| internal_error("read color", e))?,
        );
        let barcode: String = row
            .try_get("barcode")
            .map_err(|e| internal_error("read barcode", e))?;
        let sku: String = row
            .try_get("sku")
            .map_err(|e| internal_error("read sku", e))?;
        let current_stock_qty: Option<i64> = row
            .try_get("current_stock_qty")
            .map_err(|e| internal_error("read current_stock_qty", e))?;

        items.push(RestockQueueItemDto {
            product_id: product_id.to_string(),
            barcode,
            sku,
            name: raw_name.trim().to_string(),
            category,
            color,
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

    Ok(Json(RestockQueueResponseDto {
        store_id: query.store_id.to_string(),
        store_name,
        cutoff_utc: effective_cutoff.to_rfc3339(),
        refreshed_at_utc: Utc::now().to_rfc3339(),
        total_pending_qty,
        offline_fallback: false,
        offline_notice: None,
        items,
    }))
}

/// `POST /api/v1/admin/reports/restock-queue/reset`
pub async fn reset_restock_queue(
    admin: AdminPrincipal,
    State(state): State<AppState>,
    Json(req): Json<ResetRestockQueueRequest>,
) -> Result<Json<ResetRestockQueueResponseDto>, AdminError> {
    super::admin::restrict_stock(&admin, req.store_id)?;
    let _store_name = resolve_store_name(&state, req.store_id).await?;
    let cutoff = req.cutoff_utc.unwrap_or_else(Utc::now);
    let now = Utc::now();

    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|e| internal_error("begin restock reset tx failed", e))?;

    sqlx::query(
        "INSERT INTO app_settings (store_id, key, value_json, updated_at)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (store_id, key) DO UPDATE
         SET value_json = EXCLUDED.value_json,
             updated_at = EXCLUDED.updated_at",
    )
    .bind(req.store_id)
    .bind(RESTOCK_CUTOFF_SETTING_KEY)
    .bind(Value::String(cutoff.to_rfc3339()))
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(|e| internal_error("upsert restock cutoff failed", e))?;

    crate::routes::accounts::audit(
        &mut tx,
        admin.actor,
        admin
            .store
            .as_ref()
            .map(|s| s.store_id)
            .or(Some(req.store_id)),
        "restock_queue_reset",
        Some(req.store_id),
    )
    .await
    .map_err(|e| AdminError {
        status: e.status,
        message: e.message,
    })?;

    tx.commit()
        .await
        .map_err(|e| internal_error("commit restock reset tx failed", e))?;

    Ok(Json(ResetRestockQueueResponseDto {
        store_id: req.store_id.to_string(),
        cutoff_utc: cutoff.to_rfc3339(),
        offline_fallback: false,
        offline_notice: None,
    }))
}

const NEXT_SHIFT_OPENING_CASH_SETTING_KEY: &str = "next_shift_opening_cash";

#[derive(Debug, Deserialize)]
pub struct CorteReportQuery {
    pub store_id: Uuid,
    pub date: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CorteSummaryResponseDto {
    pub store_id: String,
    pub store_name: String,
    pub date: String,
    pub sales_count: i64,
    pub sales_total_cents: i64,
    pub combined_receipts_cents: i64,
    pub cash_cents: i64,
    pub card_cents: i64,
    pub transfer_cents: i64,
    pub voucher_cents: i64,
    pub layaway_deposits_cents: i64,
    pub layaway_cash_cents: i64,
    pub layaway_card_cents: i64,
    pub layaway_transfer_cents: i64,
    pub layaway_voucher_cents: i64,
    pub total_cash_cents: i64,
    pub total_card_cents: i64,
    pub total_transfer_cents: i64,
    pub total_voucher_cents: i64,
    pub exchanges_net_cents: i64,
    pub opening_cash_cents: i64,
    pub expected_drawer_cents: i64,
    pub latest_corte_closed_at: Option<String>,
}

/// `GET /api/v1/admin/reports/corte`
pub async fn get_corte_report(
    admin: AdminPrincipal,
    State(state): State<AppState>,
    Query(query): Query<CorteReportQuery>,
) -> Result<Json<CorteSummaryResponseDto>, AdminError> {
    if !admin.account.as_ref().is_some_and(|a| a.is_admin()) {
        return Err(AdminError {
            status: StatusCode::FORBIDDEN,
            message: "Solo administradores pueden consultar el corte remoto".to_string(),
        });
    }

    let date_str = query.date.trim();
    if date_str.len() != 10 {
        return Err(AdminError {
            status: StatusCode::BAD_REQUEST,
            message: "date must be YYYY-MM-DD".to_string(),
        });
    }
    let parsed_date = NaiveDate::parse_from_str(date_str, "%Y-%m-%d").map_err(|_| AdminError {
        status: StatusCode::BAD_REQUEST,
        message: "date must be YYYY-MM-DD".to_string(),
    })?;
    let next_date = parsed_date.succ_opt().ok_or_else(|| AdminError {
        status: StatusCode::BAD_REQUEST,
        message: "invalid date".to_string(),
    })?;
    let start_utc = parsed_date.and_hms_opt(0, 0, 0).expect("valid").and_utc();
    let end_utc = next_date.and_hms_opt(0, 0, 0).expect("valid").and_utc();

    let store_name = resolve_store_name(&state, query.store_id).await?;

    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| internal_error("acquire audit conn failed", e))?;
    crate::routes::accounts::audit(
        &mut conn,
        admin.actor,
        admin.store.as_ref().map(|s| s.store_id).or(Some(query.store_id)),
        "reports_corte",
        Some(query.store_id),
    )
    .await
    .map_err(|e| AdminError {
        status: e.status,
        message: e.message,
    })?;
    drop(conn);

    let sales_row = sqlx::query(
        "SELECT COUNT(*)::BIGINT AS sales_count, COALESCE(SUM(total_cents), 0)::BIGINT AS sales_total_cents
         FROM sales_tickets
         WHERE store_id = $1
           AND is_readonly_archive = FALSE
           AND status = 'completed'
           AND sold_at >= $2
           AND sold_at < $3",
    )
    .bind(query.store_id)
    .bind(start_utc)
    .bind(end_utc)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| internal_error("query corte sales failed", e))?;

    let sales_count: i64 = sales_row
        .try_get("sales_count")
        .map_err(|e| internal_error("read sales_count", e))?;
    let sales_total_cents: i64 = sales_row
        .try_get("sales_total_cents")
        .map_err(|e| internal_error("read sales_total_cents", e))?;

    let payments_row = sqlx::query(
        "SELECT
             COALESCE(SUM(CASE WHEN LOWER(smp.payment_method) = 'cash' THEN
                 CASE WHEN smp.tendered_cents > 0 AND smp.amount_cents = smp.tendered_cents AND smp.change_cents > 0
                      THEN smp.amount_cents - smp.change_cents
                      ELSE smp.amount_cents
                 END
             ELSE 0 END), 0)::BIGINT AS cash_cents,
             COALESCE(SUM(CASE WHEN LOWER(smp.payment_method) = 'card' THEN smp.amount_cents ELSE 0 END), 0)::BIGINT AS card_cents,
             COALESCE(SUM(CASE WHEN LOWER(smp.payment_method) = 'transfer' THEN smp.amount_cents ELSE 0 END), 0)::BIGINT AS transfer_cents,
             COALESCE(SUM(CASE WHEN LOWER(smp.payment_method) = 'voucher' THEN smp.amount_cents ELSE 0 END), 0)::BIGINT AS voucher_cents
         FROM sales_mixed_payments smp
         JOIN sales_tickets st ON st.id = smp.ticket_id
         WHERE st.store_id = $1
           AND st.is_readonly_archive = FALSE
           AND st.status = 'completed'
           AND st.sold_at >= $2
           AND st.sold_at < $3",
    )
    .bind(query.store_id)
    .bind(start_utc)
    .bind(end_utc)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| internal_error("query corte payments failed", e))?;

    let cash_cents: i64 = payments_row
        .try_get("cash_cents")
        .map_err(|e| internal_error("read cash_cents", e))?;
    let card_cents: i64 = payments_row
        .try_get("card_cents")
        .map_err(|e| internal_error("read card_cents", e))?;
    let transfer_cents: i64 = payments_row
        .try_get("transfer_cents")
        .map_err(|e| internal_error("read transfer_cents", e))?;
    let voucher_cents: i64 = payments_row
        .try_get("voucher_cents")
        .map_err(|e| internal_error("read voucher_cents", e))?;

    let layaway_row = sqlx::query(
        "SELECT
             COALESCE(SUM(lp.amount_cents), 0)::BIGINT AS layaway_deposits_cents,
             COALESCE(SUM(CASE WHEN LOWER(lp.payment_method) = 'cash' THEN lp.amount_cents ELSE 0 END), 0)::BIGINT AS layaway_cash_cents,
             COALESCE(SUM(CASE WHEN LOWER(lp.payment_method) = 'card' THEN lp.amount_cents ELSE 0 END), 0)::BIGINT AS layaway_card_cents,
             COALESCE(SUM(CASE WHEN LOWER(lp.payment_method) = 'transfer' THEN lp.amount_cents ELSE 0 END), 0)::BIGINT AS layaway_transfer_cents,
             COALESCE(SUM(CASE WHEN LOWER(lp.payment_method) = 'voucher' THEN lp.amount_cents ELSE 0 END), 0)::BIGINT AS layaway_voucher_cents
         FROM layaway_payments lp
         JOIN layaways l ON l.id = lp.layaway_id
         WHERE lp.store_id = $1
           AND l.store_id = $1
           AND lp.paid_at >= $2
           AND lp.paid_at < $3",
    )
    .bind(query.store_id)
    .bind(start_utc)
    .bind(end_utc)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| internal_error("query corte layaways failed", e))?;

    let layaway_deposits_cents: i64 = layaway_row
        .try_get("layaway_deposits_cents")
        .map_err(|e| internal_error("read layaway_deposits_cents", e))?;
    let layaway_cash_cents: i64 = layaway_row
        .try_get("layaway_cash_cents")
        .map_err(|e| internal_error("read layaway_cash_cents", e))?;
    let layaway_card_cents: i64 = layaway_row
        .try_get("layaway_card_cents")
        .map_err(|e| internal_error("read layaway_card_cents", e))?;
    let layaway_transfer_cents: i64 = layaway_row
        .try_get("layaway_transfer_cents")
        .map_err(|e| internal_error("read layaway_transfer_cents", e))?;
    let layaway_voucher_cents: i64 = layaway_row
        .try_get("layaway_voucher_cents")
        .map_err(|e| internal_error("read layaway_voucher_cents", e))?;

    let exchanges_net_cents: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(difference_cents), 0)::BIGINT
         FROM exchanges
         WHERE store_id = $1
           AND created_at >= $2
           AND created_at < $3",
    )
    .bind(query.store_id)
    .bind(start_utc)
    .bind(end_utc)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| internal_error("query corte exchanges failed", e))?;

    let existing_corte = sqlx::query(
        "SELECT opening_cash_cents, closed_at
         FROM cortes
         WHERE store_id = $1
           AND COALESCE(closed_at, opened_at) >= $2
           AND COALESCE(closed_at, opened_at) < $3
         ORDER BY closed_at DESC NULLS LAST, opened_at DESC
         LIMIT 1",
    )
    .bind(query.store_id)
    .bind(start_utc)
    .bind(end_utc)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| internal_error("query existing corte failed", e))?;

    let (opening_cash_cents, latest_corte_closed_at) = match existing_corte {
        Some(row) => {
            let opening: i64 = row
                .try_get("opening_cash_cents")
                .map_err(|e| internal_error("read opening_cash_cents", e))?;
            let closed_at: Option<DateTime<Utc>> = row
                .try_get("closed_at")
                .map_err(|e| internal_error("read closed_at", e))?;
            (opening, closed_at.map(|dt| dt.to_rfc3339()))
        }
        None => {
            let float_row = sqlx::query(
                "SELECT value_json FROM app_settings WHERE store_id = $1 AND key = $2",
            )
            .bind(query.store_id)
            .bind(NEXT_SHIFT_OPENING_CASH_SETTING_KEY)
            .fetch_optional(&state.pool)
            .await
            .map_err(|e| internal_error("read next shift float failed", e))?;

            let opening = float_row
                .and_then(|r| r.try_get::<Value, _>("value_json").ok())
                .and_then(|val| {
                    let src_date = val
                        .get("sourceCorteDate")
                        .and_then(Value::as_str)?;
                    if src_date < date_str {
                        val.get("openingCashCents").and_then(Value::as_i64)
                    } else {
                        None
                    }
                })
                .unwrap_or(0);
            (opening, None)
        }
    };

    let combined_receipts_cents = sales_total_cents + layaway_deposits_cents;
    let total_cash_cents = cash_cents + layaway_cash_cents;
    let total_card_cents = card_cents + layaway_card_cents;
    let total_transfer_cents = transfer_cents + layaway_transfer_cents;
    let total_voucher_cents = voucher_cents + layaway_voucher_cents;
    let expected_drawer_cents = opening_cash_cents + total_cash_cents;

    Ok(Json(CorteSummaryResponseDto {
        store_id: query.store_id.to_string(),
        store_name,
        date: date_str.to_string(),
        sales_count,
        sales_total_cents,
        combined_receipts_cents,
        cash_cents,
        card_cents,
        transfer_cents,
        voucher_cents,
        layaway_deposits_cents,
        layaway_cash_cents,
        layaway_card_cents,
        layaway_transfer_cents,
        layaway_voucher_cents,
        total_cash_cents,
        total_card_cents,
        total_transfer_cents,
        total_voucher_cents,
        exchanges_net_cents,
        opening_cash_cents,
        expected_drawer_cents,
        latest_corte_closed_at,
    }))
}
