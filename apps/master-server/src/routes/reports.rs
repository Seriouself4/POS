//! Master-only admin reporting & live restock ("Por surtir") endpoints.

use std::collections::HashMap;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::{DateTime, NaiveDate, Utc};
use pos_core::reports::{
    split_legacy_name_and_size, RawSaleLine, ReportTimezone, ResetRestockQueueResponseDto,
    RestockQueueItemDto, RestockQueueResponseDto, SaleSourceType, SalesGroupBy,
    SalesReportResponseDto,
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

    let sql = "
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
        LEFT JOIN departments d ON d.id = p.department_id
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
        LEFT JOIN departments d ON d.id = p.department_id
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
        LEFT JOIN departments d ON d.id = p.department_id
        WHERE ex.created_at >= $1
          AND ex.created_at < $2
          AND ($3::UUID IS NULL OR ex.store_id = $3)
    ";

    let raw_rows = sqlx::query(sql)
        .bind(query.start_utc)
        .bind(query.end_utc)
        .bind(query.store_id)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| internal_error("query sales report failed", e))?;

    let mut raw_lines = Vec::with_capacity(raw_rows.len());
    for row in raw_rows {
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
            qty: row
                .try_get("qty")
                .map_err(|e| internal_error("read qty", e))?,
            revenue_cents: row
                .try_get("revenue_cents")
                .map_err(|e| internal_error("read revenue_cents", e))?,
        });
    }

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
    };
    report.populate_sales(
        raw_lines,
        query.start_utc,
        query.end_utc,
        ReportTimezone::new(query.tz_name.as_deref(), query.tz_offset_minutes),
        query.include_approx.unwrap_or(true),
    );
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
             COALESCE(si.quantity, 0)::BIGINT AS current_stock_qty
         FROM products p
         LEFT JOIN departments d ON d.id = p.department_id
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
        let current_stock_qty: i64 = row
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
