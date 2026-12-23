use std::time::Duration;

use chrono::{Local, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use crate::db::{
    active_store_id, enqueue_outbox, ensure_default_cashier, get_setting, set_setting, AppState,
    CorteClosedDto, CorteSummaryDto,
};

const NEXT_SHIFT_FLOAT_KEY: &str = "next_shift_opening_cash";
const REMOTE_TIMEOUT_SECS: u64 = 10;

fn resolve_date_prefix(date_iso: Option<String>) -> String {
    date_iso
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(10).collect::<String>())
        .unwrap_or_else(|| Local::now().format("%Y-%m-%d").to_string())
}

pub(crate) fn resolve_opening_cash_cents(
    conn: &Connection,
    store_id: &str,
    date_prefix: &str,
) -> Result<i64, String> {
    let from_corte: Option<i64> = conn
        .query_row(
            "SELECT opening_cash_cents
             FROM cortes
             WHERE store_id = ?1
               AND COALESCE(substr(datetime(opened_at, 'localtime'), 1, 10), substr(opened_at, 1, 10)) = ?2
             ORDER BY closed_at DESC, rowid DESC
             LIMIT 1",
            params![store_id, date_prefix],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if let Some(cents) = from_corte {
        return Ok(cents);
    }
    if let Some(raw) = get_setting(conn, NEXT_SHIFT_FLOAT_KEY)? {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
            let source_date = val
                .get("sourceCorteDate")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let cents = val
                .get("openingCashCents")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            if !source_date.is_empty() && source_date < date_prefix && cents >= 0 {
                return Ok(cents);
            }
        }
    }
    Ok(0)
}

fn compute_corte_summary(
    conn: &Connection,
    store_id: &str,
    date_prefix: &str,
) -> Result<CorteSummaryDto, String> {
    let store_name: Option<String> = conn
        .query_row(
            "SELECT name FROM stores WHERE id = ?1",
            params![store_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let latest_corte_closed_at: Option<String> = conn
        .query_row(
            "SELECT closed_at
             FROM cortes
             WHERE store_id = ?1
               AND COALESCE(substr(datetime(opened_at, 'localtime'), 1, 10), substr(opened_at, 1, 10)) = ?2
             ORDER BY closed_at DESC, rowid DESC
             LIMIT 1",
            params![store_id, date_prefix],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;

    let (sales_count, sales_total_cents): (i64, i64) = conn
        .query_row(
            "SELECT COUNT(*), COALESCE(SUM(total_cents), 0)
             FROM sales_tickets
             WHERE store_id = ?1
               AND is_readonly_archive = 0
               AND status = 'completed'
               AND COALESCE(substr(datetime(sold_at, 'localtime'), 1, 10), substr(sold_at, 1, 10)) = ?2",
            params![store_id, date_prefix],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| e.to_string())?;

    let (cash_cents, card_cents, transfer_cents, voucher_cents): (i64, i64, i64, i64) = conn
        .query_row(
            "SELECT
                 COALESCE(SUM(CASE WHEN LOWER(smp.payment_method) = 'cash' THEN
                     CASE WHEN smp.tendered_cents > 0 AND smp.amount_cents = smp.tendered_cents AND smp.change_cents > 0
                          THEN smp.amount_cents - smp.change_cents
                          ELSE smp.amount_cents
                     END
                 ELSE 0 END), 0),
                 COALESCE(SUM(CASE WHEN LOWER(smp.payment_method) = 'card' THEN smp.amount_cents ELSE 0 END), 0),
                 COALESCE(SUM(CASE WHEN LOWER(smp.payment_method) = 'transfer' THEN smp.amount_cents ELSE 0 END), 0),
                 COALESCE(SUM(CASE WHEN LOWER(smp.payment_method) = 'voucher' THEN smp.amount_cents ELSE 0 END), 0)
             FROM sales_mixed_payments smp
             JOIN sales_tickets st ON st.id = smp.ticket_id
             WHERE st.store_id = ?1
               AND st.is_readonly_archive = 0
               AND st.status = 'completed'
               AND COALESCE(substr(datetime(st.sold_at, 'localtime'), 1, 10), substr(st.sold_at, 1, 10)) = ?2",
            params![store_id, date_prefix],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .map_err(|e| e.to_string())?;

    let (
        layaway_deposits_cents,
        layaway_cash_cents,
        layaway_card_cents,
        layaway_transfer_cents,
        layaway_voucher_cents,
    ): (i64, i64, i64, i64, i64) = conn
        .query_row(
            "SELECT
                 COALESCE(SUM(lp.amount_cents), 0),
                 COALESCE(SUM(CASE WHEN LOWER(lp.payment_method) = 'cash' THEN lp.amount_cents ELSE 0 END), 0),
                 COALESCE(SUM(CASE WHEN LOWER(lp.payment_method) = 'card' THEN lp.amount_cents ELSE 0 END), 0),
                 COALESCE(SUM(CASE WHEN LOWER(lp.payment_method) = 'transfer' THEN lp.amount_cents ELSE 0 END), 0),
                 COALESCE(SUM(CASE WHEN LOWER(lp.payment_method) = 'voucher' THEN lp.amount_cents ELSE 0 END), 0)
             FROM layaway_payments lp
             JOIN layaways l ON l.id = lp.layaway_id
             WHERE lp.store_id = ?1
               AND l.store_id = ?1
               AND COALESCE(substr(datetime(lp.paid_at, 'localtime'), 1, 10), substr(lp.paid_at, 1, 10)) = ?2",
            params![store_id, date_prefix],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .map_err(|e| e.to_string())?;

    let exchanges_net_cents: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(difference_cents), 0)
             FROM exchanges
             WHERE store_id = ?1
               AND COALESCE(substr(datetime(created_at, 'localtime'), 1, 10), substr(created_at, 1, 10)) = ?2",
            params![store_id, date_prefix],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;

    let combined_receipts_cents = sales_total_cents + layaway_deposits_cents;
    let total_cash_cents = cash_cents + layaway_cash_cents;
    let total_card_cents = card_cents + layaway_card_cents;
    let total_transfer_cents = transfer_cents + layaway_transfer_cents;
    let total_voucher_cents = voucher_cents + layaway_voucher_cents;
    let opening_cash_cents = resolve_opening_cash_cents(conn, store_id, date_prefix)?;
    let expected_drawer_cents = opening_cash_cents + total_cash_cents;

    Ok(CorteSummaryDto {
        store_id: Some(store_id.to_string()),
        store_name,
        date: date_prefix.to_string(),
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
    })
}

pub fn get_corte_summary_headless(
    state: &AppState,
    date_iso: Option<String>,
) -> Result<CorteSummaryDto, String> {
    let conn = state.conn()?;
    let store_id = active_store_id(&conn)?;
    let date_prefix = resolve_date_prefix(date_iso);
    compute_corte_summary(&conn, &store_id, &date_prefix)
}

pub fn close_corte_headless(
    state: &AppState,
    counted_cash_cents: i64,
    notes: Option<String>,
    cashier_name: String,
    date_iso: Option<String>,
) -> Result<CorteClosedDto, String> {
    if counted_cash_cents < 0 {
        return Err("Counted cash cannot be negative".to_string());
    }
    if counted_cash_cents > crate::commands::MAX_MONEY_CENTS {
        return Err(format!(
            "Counted cash cannot exceed {} cents",
            crate::commands::MAX_MONEY_CENTS
        ));
    }
    let mut conn = state.conn()?;
    let store_id = active_store_id(&conn)?;
    let date_prefix = resolve_date_prefix(date_iso);
    let summary = compute_corte_summary(&conn, &store_id, &date_prefix)?;
    let difference_cents = counted_cash_cents
        .checked_sub(summary.expected_drawer_cents)
        .ok_or_else(|| "Corte difference overflow".to_string())?;
    let id = format!("corte-{}", Uuid::new_v4());
    let closed_at = Utc::now().to_rfc3339();

    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let cashier_id = ensure_default_cashier(&tx, &cashier_name, &store_id)?;

    let opened_at = format!("{}T00:00:00Z", summary.date);
    tx.execute(
        "INSERT INTO cortes (
            id, store_id, cashier_id, opened_at, closed_at,
            opening_cash_cents, cash_sales_cents, card_sales_cents, other_sales_cents,
            layaway_payments_cents, cash_in_cents, cash_out_cents,
            expected_cash_cents, counted_cash_cents, difference_cents,
            is_readonly_archive, notes
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 0, 0, ?11, ?12, ?13, 0, ?14)",
        params![
            id,
            store_id,
            cashier_id,
            opened_at,
            closed_at,
            summary.opening_cash_cents,
            summary.cash_cents,
            summary.card_cents,
            summary.transfer_cents + summary.voucher_cents,
            summary.layaway_deposits_cents,
            summary.expected_drawer_cents,
            counted_cash_cents,
            difference_cents,
            notes
        ],
    )
    .map_err(|e| e.to_string())?;

    let payload = serde_json::json!({
        "corteId": id,
        "storeId": store_id,
        "date": summary.date,
        "openingCashCents": summary.opening_cash_cents,
        "expectedDrawerCents": summary.expected_drawer_cents,
        "countedCashCents": counted_cash_cents,
        "differenceCents": difference_cents,
        "salesTotalCents": summary.sales_total_cents,
        "notes": notes,
        "closedAt": closed_at,
    });
    enqueue_outbox(&tx, &store_id, "corte", &id, "insert", &payload)?;
    tx.commit().map_err(|e| e.to_string())?;

    Ok(CorteClosedDto {
        id,
        closed_at,
        counted_cash_cents,
        expected_drawer_cents: summary.expected_drawer_cents,
        difference_cents,
    })
}

pub fn record_next_shift_float_headless(
    state: &AppState,
    source_corte_id: String,
    source_corte_date: String,
    opening_cash_cents: i64,
) -> Result<(), String> {
    if opening_cash_cents < 0 || opening_cash_cents > crate::commands::MAX_MONEY_CENTS {
        return Err(format!(
            "Opening cash must be between 0 and {} cents",
            crate::commands::MAX_MONEY_CENTS
        ));
    }
    let source_corte_id = source_corte_id.trim().to_string();
    if source_corte_id.is_empty() {
        return Err("source_corte_id is required".to_string());
    }
    let source_corte_date = source_corte_date.trim().chars().take(10).collect::<String>();
    if source_corte_date.len() != 10 {
        return Err("source_corte_date must be YYYY-MM-DD".to_string());
    }
    let mut conn = state.conn()?;
    let store_id = active_store_id(&conn)?;
    let recorded_by = crate::cashier::current(&conn)?.map(|s| s.account.id.to_string());
    let recorded_at = Utc::now().to_rfc3339();
    let payload = serde_json::json!({
        "storeId": store_id,
        "sourceCorteId": source_corte_id,
        "sourceCorteDate": source_corte_date,
        "openingCashCents": opening_cash_cents,
        "recordedAt": recorded_at,
        "recordedBy": recorded_by,
    });
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    set_setting(&tx, NEXT_SHIFT_FLOAT_KEY, &payload.to_string())?;
    enqueue_outbox(
        &tx,
        &store_id,
        "store_float",
        &source_corte_id,
        "upsert",
        &payload,
    )?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub async fn get_corte_summary(
    state: tauri::State<'_, AppState>,
    date_iso: Option<String>,
    store_id: Option<String>,
    cashier_nonce: Option<String>,
) -> Result<CorteSummaryDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "corte").await?;
    let date_prefix = resolve_date_prefix(date_iso);
    let requested_store = store_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let (local_store, is_admin, server_url, sync_token, session_token, session_offline) = {
        let conn = state.conn()?;
        let local_store = active_store_id(&conn)?;
        let session = crate::cashier::current(&conn)?;
        let is_admin = session.as_ref().is_some_and(|s| s.account.is_admin());
        let session_offline = conn
            .query_row("SELECT offline FROM current_actor", [], |r| {
                r.get::<_, bool>(0)
            })
            .optional()
            .map_err(|e| e.to_string())?
            .unwrap_or(false);
        let session_token = session.map(|s| s.token);
        let server_url = get_setting(&conn, "server_url")?
            .unwrap_or_default()
            .trim()
            .trim_end_matches('/')
            .to_string();
        let sync_token = get_setting(&conn, "sync_token")?
            .unwrap_or_default()
            .trim()
            .to_string();
        (
            local_store,
            is_admin,
            server_url,
            sync_token,
            session_token,
            session_offline,
        )
    };
    if let Some(target_store) = requested_store {
        if target_store != local_store {
            if !is_admin {
                return Err("Solo administradores pueden consultar el corte de otra sucursal.".into());
            }
            if session_offline || server_url.is_empty() {
                return Err("Se requiere conexión al servidor maestro para consultar otra sucursal.".into());
            }
            let endpoint = format!("{server_url}/api/v1/admin/reports/corte");
            let mut req = state
                .http
                .get(&endpoint)
                .query(&[("store_id", target_store.as_str()), ("date", date_prefix.as_str())])
                .timeout(Duration::from_secs(REMOTE_TIMEOUT_SECS));
            if !sync_token.is_empty() {
                req = req.bearer_auth(&sync_token);
            }
            if let Some(tok) = session_token.as_deref() {
                req = req.header("x-cashier-session", tok);
            }
            let resp = req
                .send()
                .await
                .map_err(|e| format!("No se pudo consultar el corte remoto: {e}"))?;
            if !resp.status().is_success() {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                return Err(format!("Error al consultar corte remoto ({status}): {body}"));
            }
            return resp
                .json::<CorteSummaryDto>()
                .await
                .map_err(|e| format!("Respuesta inválida del servidor maestro: {e}"));
        }
    }
    let conn = state.conn()?;
    compute_corte_summary(&conn, &local_store, &date_prefix)
}

#[tauri::command]
pub async fn close_corte(
    state: tauri::State<'_, AppState>,
    counted_cash_cents: i64,
    notes: Option<String>,
    cashier_name: String,
    date_iso: Option<String>,
    cashier_nonce: Option<String>,
) -> Result<CorteClosedDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "corte").await?;
    close_corte_headless(&state, counted_cash_cents, notes, cashier_name, date_iso)
}

#[tauri::command]
pub async fn record_next_shift_float(
    state: tauri::State<'_, AppState>,
    source_corte_id: String,
    source_corte_date: String,
    opening_cash_cents: i64,
    cashier_nonce: Option<String>,
) -> Result<(), String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "corte").await?;
    record_next_shift_float_headless(&state, source_corte_id, source_corte_date, opening_cash_cents)
}
