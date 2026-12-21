use chrono::Utc;
use rusqlite::{params, Connection};
use uuid::Uuid;

use crate::db::{
    active_store_id, enqueue_outbox, ensure_default_cashier, AppState, CorteClosedDto,
    CorteSummaryDto,
};

fn compute_corte_summary(
    conn: &Connection,
    store_id: &str,
    date_prefix: &str,
) -> Result<CorteSummaryDto, String> {
    let like_prefix = format!("{date_prefix}%");

    let (sales_count, sales_total_cents): (i64, i64) = conn
        .query_row(
            "SELECT COUNT(*), COALESCE(SUM(total_cents), 0)
             FROM sales_tickets
             WHERE store_id = ?1
               AND is_readonly_archive = 0
               AND status = 'completed'
               AND sold_at LIKE ?2",
            params![store_id, like_prefix],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| e.to_string())?;

    let cash_cents: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(smp.amount_cents), 0)
             FROM sales_mixed_payments smp
             JOIN sales_tickets st ON st.id = smp.ticket_id
             WHERE st.store_id = ?1
               AND st.is_readonly_archive = 0
               AND st.status = 'completed'
               AND smp.payment_method = 'cash'
               AND st.sold_at LIKE ?2",
            params![store_id, like_prefix],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;

    let card_cents: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(smp.amount_cents), 0)
             FROM sales_mixed_payments smp
             JOIN sales_tickets st ON st.id = smp.ticket_id
             WHERE st.store_id = ?1
               AND st.is_readonly_archive = 0
               AND st.status = 'completed'
               AND smp.payment_method = 'card'
               AND st.sold_at LIKE ?2",
            params![store_id, like_prefix],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;

    let transfer_cents: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(smp.amount_cents), 0)
             FROM sales_mixed_payments smp
             JOIN sales_tickets st ON st.id = smp.ticket_id
             WHERE st.store_id = ?1
               AND st.is_readonly_archive = 0
               AND st.status = 'completed'
               AND smp.payment_method = 'transfer'
               AND st.sold_at LIKE ?2",
            params![store_id, like_prefix],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;

    let voucher_cents: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(smp.amount_cents), 0)
             FROM sales_mixed_payments smp
             JOIN sales_tickets st ON st.id = smp.ticket_id
             WHERE st.store_id = ?1
               AND st.is_readonly_archive = 0
               AND st.status = 'completed'
               AND smp.payment_method = 'voucher'
               AND st.sold_at LIKE ?2",
            params![store_id, like_prefix],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;

    let layaway_deposits_cents: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(lp.amount_cents), 0)
             FROM layaway_payments lp
             JOIN layaways l ON l.id = lp.layaway_id
             WHERE l.store_id = ?1
               AND lp.paid_at LIKE ?2",
            params![store_id, like_prefix],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;

    let layaway_cash_cents: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(lp.amount_cents), 0)
             FROM layaway_payments lp
             JOIN layaways l ON l.id = lp.layaway_id
             WHERE l.store_id = ?1
               AND LOWER(lp.payment_method) = 'cash'
               AND lp.paid_at LIKE ?2",
            params![store_id, like_prefix],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;

    let exchanges_net_cents: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(difference_cents), 0)
             FROM exchanges
             WHERE store_id = ?1
               AND created_at LIKE ?2",
            params![store_id, like_prefix],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;

    let expected_drawer_cents = cash_cents + layaway_cash_cents;

    Ok(CorteSummaryDto {
        date: date_prefix.to_string(),
        sales_count,
        sales_total_cents,
        cash_cents,
        card_cents,
        transfer_cents,
        voucher_cents,
        layaway_deposits_cents,
        exchanges_net_cents,
        expected_drawer_cents,
    })
}

pub fn get_corte_summary_headless(
    state: &AppState,
    date_iso: Option<String>,
) -> Result<CorteSummaryDto, String> {
    let conn = state.conn()?;
    let store_id = active_store_id(&conn)?;
    let date_prefix = date_iso
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(10).collect::<String>())
        .unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
    compute_corte_summary(&conn, &store_id, &date_prefix)
}

pub fn close_corte_headless(
    state: &AppState,
    counted_cash_cents: i64,
    notes: Option<String>,
    cashier_name: String,
) -> Result<CorteClosedDto, String> {
    if counted_cash_cents < 0 {
        return Err("Counted cash cannot be negative".to_string());
    }
    let mut conn = state.conn()?;
    let store_id = active_store_id(&conn)?;
    let date_prefix = Utc::now().format("%Y-%m-%d").to_string();
    let summary = compute_corte_summary(&conn, &store_id, &date_prefix)?;
    let difference_cents = counted_cash_cents - summary.expected_drawer_cents;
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
         ) VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7, ?8, ?9, 0, 0, ?10, ?11, ?12, 0, ?13)",
        params![
            id,
            store_id,
            cashier_id,
            opened_at,
            closed_at,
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

#[tauri::command]
pub async fn get_corte_summary(
    state: tauri::State<'_, AppState>,
    date_iso: Option<String>,
    cashier_nonce: Option<String>,
) -> Result<CorteSummaryDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "corte").await?;
    get_corte_summary_headless(&state, date_iso)
}

#[tauri::command]
pub async fn close_corte(
    state: tauri::State<'_, AppState>,
    counted_cash_cents: i64,
    notes: Option<String>,
    cashier_name: String,
    cashier_nonce: Option<String>,
) -> Result<CorteClosedDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "corte").await?;
    close_corte_headless(&state, counted_cash_cents, notes, cashier_name)
}
