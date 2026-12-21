use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use crate::commands::{MAX_MONEY_CENTS, MAX_QTY};
use crate::db::{
    active_store_id, enqueue_outbox, ensure_default_cashier, next_folio, verify_supervisor_pin_db,
    AppState, CompleteExchangeInput, ExchangeItemInput, ExchangePinVerifyDto, ExchangePreviewDto,
    ExchangePreviewInput, ExchangeResultDto,
};

fn normalize_payment_method(raw: &str) -> Result<&'static str, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "cash" | "efectivo" => Ok("cash"),
        "card" | "tarjeta" => Ok("card"),
        "transfer" | "transferencia" => Ok("transfer"),
        "voucher" | "vale" | "valetodo" => Ok("voucher"),
        "credit_applied" | "credito" => Ok("credit_applied"),
        other => Err(format!("Unsupported payment method: {other}")),
    }
}

fn price_items(
    conn: &Connection,
    store_id: &str,
    items: &[ExchangeItemInput],
    original_ticket_id: Option<&str>,
) -> Result<Vec<(String, i64, i64)>, String> {
    let mut quantities = std::collections::BTreeMap::<String, i64>::new();
    for item in items {
        if item.qty <= 0 || item.qty > MAX_QTY {
            return Err(format!(
                "Exchange item quantity must be between 1 and {MAX_QTY}"
            ));
        }
        let qty = quantities.entry(item.product_id.clone()).or_default();
        *qty = qty.checked_add(item.qty).ok_or("Invalid quantity")?;
    }
    if let Some(ticket) = original_ticket_id {
        let valid: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sales_tickets WHERE id=?1 AND store_id=?2 AND status='completed')",
            params![ticket, store_id], |r| r.get(0),
        ).map_err(|e| e.to_string())?;
        if !valid {
            return Err("Invalid original ticket for this store".into());
        }
    }
    let mut priced = Vec::new();
    for (product_id, mut qty) in quantities {
        if let Some(ticket) = original_ticket_id {
            let mut stmt = conn.prepare(
                "SELECT s.unit_price_cents, SUM(s.quantity) - COALESCE((
                    SELECT SUM(r.quantity) FROM exchange_returned_items r JOIN exchanges e ON e.id=r.exchange_id
                    WHERE e.original_ticket_id=?1 AND r.product_id=?2 AND r.unit_price_cents=s.unit_price_cents
                ),0) FROM sales_ticket_items s WHERE s.ticket_id=?1 AND s.product_id=?2
                GROUP BY s.unit_price_cents ORDER BY s.unit_price_cents"
            ).map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![ticket, product_id], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
                })
                .map_err(|e| e.to_string())?;
            for row in rows {
                let (price, remaining) = row.map_err(|e| e.to_string())?;
                if !(0..=MAX_MONEY_CENTS).contains(&price) {
                    return Err(format!(
                        "Unit price must be between 0 and {MAX_MONEY_CENTS} cents"
                    ));
                }
                let take = qty.min(remaining.max(0));
                if take > 0 {
                    priced.push((product_id.clone(), take, price));
                    qty -= take;
                }
            }
            if qty > 0 {
                return Err("Returned quantity exceeds remaining quantity on the ticket".into());
            }
        } else {
            let unit_price: i64 = conn
                .query_row(
                    "SELECT price_cents FROM products WHERE id=?1",
                    params![product_id],
                    |r| r.get(0),
                )
                .map_err(|_| format!("Product '{}' not found", product_id))?;
            if !(0..=MAX_MONEY_CENTS).contains(&unit_price) {
                return Err(format!(
                    "Unit price must be between 0 and {MAX_MONEY_CENTS} cents"
                ));
            }
            priced.push((product_id, qty, unit_price));
        }
    }
    Ok(priced)
}

fn total(priced: &[(String, i64, i64)]) -> Result<i64, String> {
    priced.iter().try_fold(0i64, |sum, (_, qty, price)| {
        qty.checked_mul(*price)
            .and_then(|value| sum.checked_add(value))
            .ok_or("Invalid exchange total".into())
    })
}

fn requires_pin(conn: &Connection, ticket: Option<&str>) -> Result<bool, String> {
    Ok(ticket.is_none() && !crate::cashier::current(conn)?.is_some_and(|s| s.account.is_admin()))
}

pub fn verify_exchange_pin_headless(
    state: &AppState,
    pin: String,
) -> Result<ExchangePinVerifyDto, String> {
    let conn = state.conn()?;
    match verify_supervisor_pin_db(&conn, &pin)? {
        Some(name) => Ok(ExchangePinVerifyDto {
            valid: true,
            supervisor_name: Some(name),
        }),
        None => Ok(ExchangePinVerifyDto {
            valid: false,
            supervisor_name: None,
        }),
    }
}

pub fn preview_exchange_headless(
    state: &AppState,
    input: ExchangePreviewInput,
) -> Result<ExchangePreviewDto, String> {
    if input.returned_items.is_empty() {
        return Err("Exchange requires at least one returned item".to_string());
    }
    let conn = state.conn()?;
    let orig_id = input
        .original_ticket_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let store_id = active_store_id(&conn)?;
    let return_credit_cents = total(&price_items(
        &conn,
        &store_id,
        &input.returned_items,
        orig_id,
    )?)?;
    let replacement_total_cents = total(&price_items(
        &conn,
        &store_id,
        &input.replacement_items,
        None,
    )?)?;
    let net_due_cents = (replacement_total_cents - return_credit_cents).max(0);

    Ok(ExchangePreviewDto {
        requires_pin: requires_pin(&conn, orig_id)?,
        return_credit_cents,
        replacement_total_cents,
        net_due_cents,
    })
}

pub fn complete_exchange_headless(
    state: &AppState,
    input: CompleteExchangeInput,
) -> Result<ExchangeResultDto, String> {
    if input.returned_items.is_empty() {
        return Err("Exchange requires at least one returned item".to_string());
    }

    let mut conn = state.conn()?;
    let store_id = active_store_id(&conn)?;
    let orig_id = input
        .original_ticket_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let mut pin_authorized_by: Option<String> = None;
    if requires_pin(&tx, orig_id.as_deref())? {
        let pin = input
            .supervisor_pin
            .as_deref()
            .ok_or_else(|| "Supervisor PIN required for exchange without receipt".to_string())?;
        let supervisor = verify_supervisor_pin_db(&tx, pin)?
            .ok_or_else(|| "Invalid supervisor PIN".to_string())?;
        pin_authorized_by = Some(supervisor);
    }

    let returned = price_items(&tx, &store_id, &input.returned_items, orig_id.as_deref())?;
    let return_credit_cents = total(&returned)?;
    let replacement_total_cents = total(&price_items(
        &tx,
        &store_id,
        &input.replacement_items,
        None,
    )?)?;
    let net_due_cents = (replacement_total_cents - return_credit_cents).max(0);

    let mut extra_paid: i64 = 0;
    for p in &input.extra_payments {
        if !(1..=MAX_MONEY_CENTS).contains(&p.amount_cents) {
            return Err(format!(
                "Extra payment amount must be between 1 and {MAX_MONEY_CENTS} cents"
            ));
        }
        extra_paid = extra_paid
            .checked_add(p.amount_cents)
            .ok_or_else(|| "Extra payment total overflow".to_string())?;
    }
    if extra_paid < net_due_cents {
        return Err(format!(
            "Insufficient extra payment: paid {extra_paid} < net_due {net_due_cents}"
        ));
    }

    let settlement_type = if net_due_cents > 0 {
        "charge_diff"
    } else if replacement_total_cents < return_credit_cents {
        "even_waived_credit"
    } else {
        "applied_to_extra_item"
    };

    let now = Utc::now().to_rfc3339();
    let exchange_id = format!("exch-{}", Uuid::new_v4());
    let mut replacement_ticket_id: Option<String> = None;
    let mut folio: Option<String> = None;

    let actor = crate::cashier::current(&tx)?;
    let cashier_name = actor
        .as_ref()
        .map(|s| s.account.username.as_str())
        .unwrap_or(&input.cashier_name);
    let cashier_id = ensure_default_cashier(&tx, cashier_name, &store_id)?;

    if !input.replacement_items.is_empty() {
        let mut requested_by_product = std::collections::BTreeMap::<String, i64>::new();
        for item in &input.replacement_items {
            let acc = requested_by_product
                .entry(item.product_id.clone())
                .or_default();
            *acc = acc
                .checked_add(item.qty)
                .ok_or_else(|| "Replacement item quantity overflow".to_string())?;
        }
        for (product_id, needed_qty) in &requested_by_product {
            let product_name: String = tx
                .query_row(
                    "SELECT name FROM products WHERE id = ?1",
                    params![product_id],
                    |r| r.get(0),
                )
                .map_err(|_| format!("Product '{product_id}' not found"))?;
            let available_qty =
                crate::commands::catalog::query_available_qty(&tx, &store_id, product_id)?;
            if available_qty < *needed_qty {
                return Err(format!(
                    "Insufficient replacement stock for '{}': available={available_qty}, requested={needed_qty}",
                    product_name
                ));
            }
        }

        let new_tid = format!("sale-{}", Uuid::new_v4());
        let new_folio = next_folio(&tx, "CMB", "sales_tickets", "ticket_number")?;
        tx.execute(
            "INSERT INTO sales_tickets (
                id, store_id, ticket_number, cashier_id, subtotal_cents, discount_cents,
                total_cents, status, is_readonly_archive, sold_at, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, 0, ?5, 'completed', 0, ?6, ?6)",
            params![
                new_tid,
                store_id,
                new_folio,
                cashier_id,
                replacement_total_cents,
                now
            ],
        )
        .map_err(|e| e.to_string())?;

        for item in &input.replacement_items {
            let (unit_price, barcode, product_name): (i64, String, String) = tx
                .query_row(
                    "SELECT price_cents, barcode, name FROM products WHERE id = ?1",
                    params![item.product_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .map_err(|_| format!("Product '{}' not found", item.product_id))?;

            let current_stock: i64 = tx
                .query_row(
                    "SELECT quantity FROM store_inventory WHERE store_id = ?1 AND product_id = ?2",
                    params![store_id, item.product_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?
                .unwrap_or(0);
            if current_stock < item.qty {
                return Err(format!(
                    "Insufficient replacement stock for '{}': quantity={current_stock}, requested={}",
                    item.product_id, item.qty
                ));
            }
            let new_stock = current_stock - item.qty;
            tx.execute(
                "INSERT INTO store_inventory (store_id, product_id, quantity, min_stock, updated_at)
                 VALUES (?1, ?2, ?3, 0, ?4)
                 ON CONFLICT(store_id, product_id) DO UPDATE SET
                   quantity = excluded.quantity,
                   updated_at = excluded.updated_at",
                params![store_id, item.product_id, new_stock, now],
            )
            .map_err(|e| e.to_string())?;

            let line_total_cents = unit_price
                .checked_mul(item.qty)
                .ok_or_else(|| "Exchange replacement line total overflow".to_string())?;
            let line_id = format!("sitem-{}", Uuid::new_v4());
            tx.execute(
                "INSERT INTO sales_ticket_items (
                    id, ticket_id, product_id, barcode_snapshot, product_name_snapshot,
                    quantity, unit_price_cents, discount_cents, line_total_cents, used_wholesale
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8, 0)",
                params![
                    line_id,
                    new_tid,
                    item.product_id,
                    barcode,
                    product_name,
                    item.qty,
                    unit_price,
                    line_total_cents
                ],
            )
            .map_err(|e| e.to_string())?;

            let mov_id = format!("mov-{}", Uuid::new_v4());
            let event_id = format!("ev-{}", Uuid::new_v4());
            tx.execute(
                "INSERT INTO inventory_movements (
                    id, event_id, store_id, product_id, delta, reason,
                    reference_id, authorized_by_store_id, cashier_id, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, 'exchange_out', ?6, ?3, ?7, ?8)",
                params![
                    mov_id,
                    event_id,
                    store_id,
                    item.product_id,
                    -item.qty,
                    exchange_id,
                    cashier_id,
                    now
                ],
            )
            .map_err(|e| e.to_string())?;
        }

        if return_credit_cents > 0 {
            let applied = return_credit_cents.min(replacement_total_cents);
            if applied > 0 {
                let cp_id = format!("spay-{}", Uuid::new_v4());
                tx.execute(
                    "INSERT INTO sales_mixed_payments (id, ticket_id, payment_method, amount_cents)
                     VALUES (?1, ?2, 'credit_applied', ?3)",
                    params![cp_id, new_tid, applied],
                )
                .map_err(|e| e.to_string())?;
            }
        }
        for p in &input.extra_payments {
            let method = normalize_payment_method(&p.method)?;
            let ref_trimmed = p
                .reference
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let ep_id = format!("spay-{}", Uuid::new_v4());
            tx.execute(
                "INSERT INTO sales_mixed_payments (id, ticket_id, payment_method, amount_cents, reference)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![ep_id, new_tid, method, p.amount_cents, ref_trimmed],
            )
            .map_err(|e| e.to_string())?;
            if method == "cash" {
                let cm_id = format!("cm-{}", Uuid::new_v4());
                tx.execute(
                    "INSERT INTO cash_movements (id, store_id, movement_type, amount_cents, reason, cashier_id, created_at)
                     VALUES (?1, ?2, 'in', ?3, ?4, ?5, ?6)",
                    params![
                        cm_id,
                        store_id,
                        p.amount_cents,
                        format!("Cambio {new_folio}"),
                        cashier_id,
                        now
                    ],
                )
                .map_err(|e| e.to_string())?;
            }
        }

        replacement_ticket_id = Some(new_tid);
        folio = Some(new_folio);
    }

    tx.execute(
        "INSERT INTO exchanges (
            id, store_id, original_ticket_id, new_ticket_id, cashier_id,
            no_receipt, pin_authorized_by, returned_total_cents, replacement_total_cents,
            difference_cents, settlement_type, created_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            exchange_id,
            store_id,
            orig_id,
            replacement_ticket_id,
            cashier_id,
            if orig_id.is_none() { 1 } else { 0 },
            pin_authorized_by,
            return_credit_cents,
            replacement_total_cents,
            net_due_cents,
            settlement_type,
            now
        ],
    )
    .map_err(|e| e.to_string())?;

    for (product_id, qty, unit_price) in returned {
        let (barcode, product_name): (String, String) = tx
            .query_row(
                "SELECT barcode, name FROM products WHERE id = ?1",
                params![product_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|_| format!("Product '{}' not found", product_id))?;

        let line_total_cents = unit_price
            .checked_mul(qty)
            .ok_or_else(|| "Exchange returned line total overflow".to_string())?;
        let ret_id = format!("exret-{}", Uuid::new_v4());
        tx.execute(
            "INSERT INTO exchange_returned_items (
                id, exchange_id, product_id, barcode_snapshot, product_name_snapshot,
                quantity, unit_price_cents, line_total_cents
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                ret_id,
                exchange_id,
                product_id,
                barcode,
                product_name,
                qty,
                unit_price,
                line_total_cents
            ],
        )
        .map_err(|e| e.to_string())?;

        let current_stock: i64 = tx
            .query_row(
                "SELECT quantity FROM store_inventory WHERE store_id = ?1 AND product_id = ?2",
                params![store_id, product_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .unwrap_or(0);
        tx.execute(
            "INSERT INTO store_inventory (store_id, product_id, quantity, min_stock, updated_at)
             VALUES (?1, ?2, ?3, 0, ?4)
             ON CONFLICT(store_id, product_id) DO UPDATE SET
               quantity = excluded.quantity,
               updated_at = excluded.updated_at",
            params![store_id, product_id, current_stock + qty, now],
        )
        .map_err(|e| e.to_string())?;

        let mov_id = format!("mov-{}", Uuid::new_v4());
        let event_id = format!("ev-{}", Uuid::new_v4());
        tx.execute(
            "INSERT INTO inventory_movements (
                id, event_id, store_id, product_id, delta, reason,
                reference_id, authorized_by_store_id, cashier_id, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, 'exchange_in', ?6, ?3, ?7, ?8)",
            params![
                mov_id,
                event_id,
                store_id,
                product_id,
                qty,
                exchange_id,
                cashier_id,
                now
            ],
        )
        .map_err(|e| e.to_string())?;
    }

    let payload = serde_json::json!({
        "exchangeId": exchange_id,
        "storeId": store_id,
        "originalTicketId": orig_id,
        "folio": folio,
        "returnCreditCents": return_credit_cents,
        "replacementTotalCents": replacement_total_cents,
        "netDueCents": net_due_cents,
        "settlementType": settlement_type,
        "createdAt": now,
    });
    enqueue_outbox(&tx, &store_id, "exchange", &exchange_id, "insert", &payload)?;
    tx.commit().map_err(|e| e.to_string())?;

    Ok(ExchangeResultDto {
        exchange_id,
        folio: folio.clone(),
        created_at: Some(now),
        return_credit_cents,
        replacement_total_cents,
        net_due_cents,
    })
}

#[tauri::command]
pub async fn verify_exchange_pin(
    state: tauri::State<'_, AppState>,
    pin: String,
    cashier_nonce: Option<String>,
) -> Result<ExchangePinVerifyDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "exchanges").await?;
    verify_exchange_pin_headless(&state, pin)
}

#[tauri::command]
pub async fn preview_exchange(
    state: tauri::State<'_, AppState>,
    input: ExchangePreviewInput,
    cashier_nonce: Option<String>,
) -> Result<ExchangePreviewDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "exchanges").await?;
    preview_exchange_headless(&state, input)
}

#[tauri::command]
pub async fn complete_exchange(
    state: tauri::State<'_, AppState>,
    input: CompleteExchangeInput,
    cashier_nonce: Option<String>,
) -> Result<ExchangeResultDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "exchanges").await?;
    complete_exchange_headless(&state, input)
}
