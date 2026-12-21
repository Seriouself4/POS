use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use crate::db::{
    active_store_id, enqueue_outbox, ensure_default_cashier, next_folio, AppState, ClientDto,
    LayawayDto, LayawayItemDto, OpenLayawayInput,
};

fn normalize_layaway_payment_method(raw: &str) -> Result<&'static str, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "cash" | "efectivo" => Ok("cash"),
        "card" | "tarjeta" => Ok("card"),
        "transfer" | "transferencia" => Ok("transfer"),
        "voucher" | "vale" | "valetodo" => Ok("voucher"),
        other => Err(format!("Unsupported payment method: {other}")),
    }
}

fn days_between_now(opened_at: &str) -> i64 {
    if let Ok(dt) = DateTime::parse_from_rfc3339(opened_at) {
        let dur = Utc::now().signed_duration_since(dt.with_timezone(&Utc));
        return dur.num_days().max(0);
    }
    0
}

fn fetch_layaway_items(conn: &Connection, layaway_id: &str) -> Result<Vec<LayawayItemDto>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT li.product_id, li.product_name_snapshot, li.barcode_snapshot, li.quantity, li.unit_price_cents
             FROM layaway_items li
             WHERE li.layaway_id = ?1",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![layaway_id], |r| {
            Ok(LayawayItemDto {
                product_id: r.get(0)?,
                product_name: r.get(1)?,
                barcode: r.get(2)?,
                qty: r.get(3)?,
                unit_price_cents: r.get(4)?,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut items = Vec::new();
    for row in rows {
        items.push(row.map_err(|e| e.to_string())?);
    }
    Ok(items)
}

fn fetch_layaway_by_id(conn: &Connection, layaway_id: &str) -> Result<LayawayDto, String> {
    let row = conn
        .query_row(
            "SELECT
                l.id,
                l.ticket_number,
                COALESCE(l.client_id, ''),
                COALESCE(c.full_name, l.client_name_snapshot),
                c.phone,
                l.opened_at,
                l.total_cents,
                l.paid_cents,
                l.remaining_cents,
                l.status
             FROM layaways l
             LEFT JOIN clients c ON c.id = l.client_id
             WHERE l.id = ?1",
            params![layaway_id],
            |r| {
                let opened_at: String = r.get(5)?;
                let days_open = days_between_now(&opened_at);
                Ok(LayawayDto {
                    id: r.get(0)?,
                    folio: r.get(1)?,
                    client_id: r.get(2)?,
                    client_name: r.get(3)?,
                    client_phone: r.get(4)?,
                    created_at: opened_at,
                    days_open,
                    is_overdue_60d: days_open > 60,
                    total_cents: r.get(6)?,
                    paid_cents: r.get(7)?,
                    balance_cents: r.get(8)?,
                    status: r.get(9)?,
                    items: Vec::new(),
                })
            },
        )
        .map_err(|e| format!("Layaway '{layaway_id}' not found: {e}"))?;

    let items = fetch_layaway_items(conn, &row.id)?;
    Ok(LayawayDto { items, ..row })
}

pub fn list_clients_headless(
    state: &AppState,
    query: Option<String>,
) -> Result<Vec<ClientDto>, String> {
    let conn = state.conn()?;
    let q = query.unwrap_or_default();
    let trimmed = q.trim();
    let like = format!("%{trimmed}%");
    let sql = if trimmed.is_empty() {
        "SELECT id, full_name, phone, notes FROM clients WHERE store_id = ?1 ORDER BY full_name ASC LIMIT 200"
    } else {
        "SELECT id, full_name, phone, notes FROM clients
         WHERE store_id=?2 AND (full_name LIKE ?1 OR COALESCE(phone, '') LIKE ?1)
         ORDER BY full_name ASC LIMIT 200"
    };

    let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    if trimmed.is_empty() {
        let rows = stmt
            .query_map(params![active_store_id(&conn)?], |r| {
                Ok(ClientDto {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    phone: r.get(2)?,
                    notes: r.get(3)?,
                })
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
    } else {
        let rows = stmt
            .query_map(params![like, active_store_id(&conn)?], |r| {
                Ok(ClientDto {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    phone: r.get(2)?,
                    notes: r.get(3)?,
                })
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
    }
    Ok(out)
}

pub fn create_client_headless(
    state: &AppState,
    name: String,
    phone: Option<String>,
    notes: Option<String>,
) -> Result<ClientDto, String> {
    if name.trim().is_empty() {
        return Err("Client name is required".to_string());
    }
    let mut conn = state.conn()?;
    let store_id = active_store_id(&conn)?;
    let id = format!("cli-{}", Uuid::new_v4());
    let now = Utc::now().to_rfc3339();
    let tx = conn.transaction().map_err(|e| e.to_string())?;

    tx.execute(
        "INSERT INTO clients (id, store_id, full_name, phone, notes, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
        params![id, store_id, name.trim(), phone, notes, now],
    )
    .map_err(|e| e.to_string())?;

    let payload = serde_json::json!({
        "id": id,
        "storeId": store_id,
        "name": name.trim(),
        "phone": phone,
        "notes": notes,
    });
    enqueue_outbox(&tx, &store_id, "client", &id, "insert", &payload)?;
    tx.commit().map_err(|e| e.to_string())?;

    Ok(ClientDto {
        id,
        name: name.trim().to_string(),
        phone,
        notes,
    })
}

pub fn list_active_layaways_headless(
    state: &AppState,
    query: Option<String>,
) -> Result<Vec<LayawayDto>, String> {
    let conn = state.conn()?;
    let store_id = active_store_id(&conn)?;
    let q = query.unwrap_or_default();
    let trimmed = q.trim();
    let like = format!("%{trimmed}%");

    let sql = if trimmed.is_empty() {
        "SELECT l.id
         FROM layaways l
         WHERE l.store_id = ?1 AND l.status = 'open'
         ORDER BY l.opened_at ASC"
    } else {
        "SELECT l.id
         FROM layaways l
         LEFT JOIN clients c ON c.id = l.client_id
         WHERE l.store_id = ?1 AND l.status = 'open'
           AND (l.ticket_number LIKE ?2 OR l.client_name_snapshot LIKE ?2 OR COALESCE(c.phone, '') LIKE ?2)
         ORDER BY l.opened_at ASC"
    };

    let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
    let mut ids = Vec::new();
    if trimmed.is_empty() {
        let rows = stmt
            .query_map(params![store_id], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for r in rows {
            ids.push(r.map_err(|e| e.to_string())?);
        }
    } else {
        let rows = stmt
            .query_map(params![store_id, like], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for r in rows {
            ids.push(r.map_err(|e| e.to_string())?);
        }
    }

    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        out.push(fetch_layaway_by_id(&conn, &id)?);
    }
    Ok(out)
}

pub fn get_overdue_60d_layaways_headless(state: &AppState) -> Result<Vec<LayawayDto>, String> {
    let active = list_active_layaways_headless(state, None)?;
    Ok(active.into_iter().filter(|l| l.is_overdue_60d).collect())
}

pub fn open_layaway_headless(
    state: &AppState,
    input: OpenLayawayInput,
) -> Result<LayawayDto, String> {
    if input.items.is_empty() {
        return Err("Layaway must include at least one item".to_string());
    }
    if input.deposit_cents < 0 {
        return Err("Deposit cannot be negative".to_string());
    }

    let mut total_cents: i64 = 0;
    for item in &input.items {
        if item.qty <= 0 {
            return Err("Item quantity must be positive".to_string());
        }
        total_cents += item.qty * item.unit_price_cents;
    }
    if input.deposit_cents > total_cents {
        return Err("Deposit cannot exceed total layaway amount".to_string());
    }

    let norm_method = if input.deposit_cents > 0 {
        Some(normalize_layaway_payment_method(&input.payment_method)?)
    } else {
        None
    };
    let ref_trimmed = input
        .reference
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut conn = state.conn()?;
    let store_id = active_store_id(&conn)?;
    let ticket_number = next_folio(&conn, "APA", "layaways", "ticket_number")?;
    let layaway_id = format!("lay-{}", Uuid::new_v4());
    let now = Utc::now().to_rfc3339();
    let remaining_cents = total_cents - input.deposit_cents;
    let status = if remaining_cents == 0 { "paid" } else { "open" };

    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let client_name: String = tx
        .query_row(
            "SELECT full_name FROM clients WHERE id = ?1 AND store_id=?2",
            params![input.client_id, store_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Client '{}' not found", input.client_id))?;

    let cashier_id = ensure_default_cashier(&tx, &input.cashier_name, &store_id)?;
    tx.execute(
        "INSERT INTO layaways (
            id, store_id, client_id, client_name_snapshot, ticket_number, status,
            total_cents, paid_cents, remaining_cents, stock_already_deducted,
            cashier_id, opened_at, paid_at, is_readonly_archive, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, CASE WHEN ?6='paid' THEN 1 ELSE 0 END, ?10, ?11, ?12, 0, ?11)",
        params![
            layaway_id,
            store_id,
            input.client_id,
            client_name,
            ticket_number,
            status,
            total_cents,
            input.deposit_cents,
            remaining_cents,
            cashier_id,
            now,
            if status == "paid" { Some(now.clone()) } else { None::<String> }
        ],
    )
    .map_err(|e| e.to_string())?;

    for item in &input.items {
        let (barcode, product_name): (String, String) = tx
            .query_row(
                "SELECT barcode, name FROM products WHERE id = ?1",
                params![item.product_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|_| format!("Product '{}' not found", item.product_id))?;

        let on_hand: i64 = tx
            .query_row(
                "SELECT quantity FROM store_inventory WHERE store_id = ?1 AND product_id = ?2",
                params![store_id, item.product_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .unwrap_or(0);
        let requested = if status == "paid" {
            item.qty
        } else {
            input
                .items
                .iter()
                .filter(|other| other.product_id == item.product_id)
                .try_fold(0i64, |n, other| n.checked_add(other.qty))
                .ok_or("Invalid layaway quantity")?
        };
        if on_hand < requested {
            return Err(format!(
                "Insufficient stock for layaway item '{}': quantity={on_hand}, requested={}",
                item.product_id, item.qty
            ));
        }

        if status == "paid" {
            tx.execute(
                "UPDATE store_inventory
             SET quantity = quantity - ?3,
                 updated_at = ?4
             WHERE store_id = ?1 AND product_id = ?2",
                params![store_id, item.product_id, item.qty, now],
            )
            .map_err(|e| e.to_string())?;
        }

        let line_total_cents = item.qty * item.unit_price_cents;
        let li_id = format!("litem-{}", Uuid::new_v4());
        tx.execute(
            "INSERT INTO layaway_items (
                id, layaway_id, product_id, barcode_snapshot, product_name_snapshot,
                quantity, unit_price_cents, line_total_cents
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                li_id,
                layaway_id,
                item.product_id,
                barcode,
                product_name,
                item.qty,
                item.unit_price_cents,
                line_total_cents
            ],
        )
        .map_err(|e| e.to_string())?;

        if status == "paid" {
            let mov_id = format!("mov-{}", Uuid::new_v4());
            let event_id = format!("ev-{}", Uuid::new_v4());
            tx.execute(
                "INSERT INTO inventory_movements (
                    id, event_id, store_id, product_id, delta, reason,
                    reference_id, authorized_by_store_id, cashier_id, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, 'layaway_complete', ?6, ?3, ?7, ?8)",
                params![
                    mov_id,
                    event_id,
                    store_id,
                    item.product_id,
                    -item.qty,
                    layaway_id,
                    cashier_id,
                    now
                ],
            )
            .map_err(|e| e.to_string())?;
        }
    }

    if input.deposit_cents > 0 {
        let payment_method = norm_method.unwrap_or("cash");
        let lp_id = format!("lpay-{}", Uuid::new_v4());
        tx.execute(
            "INSERT INTO layaway_payments (
                id, layaway_id, store_id, amount_cents, payment_method, reference, cashier_id, paid_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                lp_id,
                layaway_id,
                store_id,
                input.deposit_cents,
                payment_method,
                ref_trimmed,
                cashier_id,
                now
            ],
        )
        .map_err(|e| e.to_string())?;

        if payment_method == "cash" {
            let cm_id = format!("cm-{}", Uuid::new_v4());
            tx.execute(
                "INSERT INTO cash_movements (id, store_id, movement_type, amount_cents, reason, cashier_id, created_at)
                 VALUES (?1, ?2, 'layaway_payment', ?3, ?4, ?5, ?6)",
                params![
                    cm_id,
                    store_id,
                    input.deposit_cents,
                    format!("Anticipo apartado {ticket_number}"),
                    cashier_id,
                    now
                ],
            )
            .map_err(|e| e.to_string())?;
        }
    }

    let payload = serde_json::json!({
        "layawayId": layaway_id,
        "folio": ticket_number,
        "storeId": store_id,
        "clientId": input.client_id,
        "totalCents": total_cents,
        "depositCents": input.deposit_cents,
        "status": status,
    });
    enqueue_outbox(&tx, &store_id, "layaway", &layaway_id, "insert", &payload)?;
    if status == "paid" {
        tx.execute("DELETE FROM clients WHERE id=?1 AND NOT EXISTS(SELECT 1 FROM layaways WHERE client_id=?1 AND status='open')", params![input.client_id]).map_err(|e|e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())?;

    fetch_layaway_by_id(&conn, &layaway_id)
}

pub fn record_layaway_payment_headless(
    state: &AppState,
    layaway_id: String,
    amount_cents: i64,
    payment_method: String,
    cashier_name: String,
    reference: Option<String>,
) -> Result<LayawayDto, String> {
    if amount_cents <= 0 {
        return Err("Layaway payment amount must be positive".to_string());
    }
    let norm_method = normalize_layaway_payment_method(&payment_method)?;
    let ref_trimmed = reference
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut conn = state.conn()?;
    let store_id = active_store_id(&conn)?;
    let now = Utc::now().to_rfc3339();
    let tx = conn.transaction().map_err(|e| e.to_string())?;

    let (
        total_cents,
        paid_cents,
        remaining_cents,
        status,
        ticket_number,
        stock_already_deducted,
        client_id,
    ): (i64, i64, i64, String, String, i64, Option<String>) = tx
        .query_row(
            "SELECT total_cents, paid_cents, remaining_cents, status, COALESCE(ticket_number, id), stock_already_deducted, client_id
             FROM layaways WHERE id = ?1 AND store_id=?2",
            params![layaway_id, store_id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .map_err(|_| format!("Layaway '{layaway_id}' not found"))?;

    if status != "open" {
        return Err(format!("Layaway is already '{status}'"));
    }
    if amount_cents > remaining_cents {
        return Err(format!(
            "Payment {amount_cents} exceeds remaining balance {remaining_cents}"
        ));
    }

    let cashier_id = ensure_default_cashier(&tx, &cashier_name, &store_id)?;
    let lp_id = format!("lpay-{}", Uuid::new_v4());
    tx.execute(
        "INSERT INTO layaway_payments (
            id, layaway_id, store_id, amount_cents, payment_method, reference, cashier_id, paid_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            lp_id,
            layaway_id,
            store_id,
            amount_cents,
            norm_method,
            ref_trimmed,
            cashier_id,
            now
        ],
    )
    .map_err(|e| e.to_string())?;

    if norm_method == "cash" {
        let cm_id = format!("cm-{}", Uuid::new_v4());
        tx.execute(
            "INSERT INTO cash_movements (id, store_id, movement_type, amount_cents, reason, cashier_id, created_at)
             VALUES (?1, ?2, 'layaway_payment', ?3, ?4, ?5, ?6)",
            params![
                cm_id,
                store_id,
                amount_cents,
                format!("Abono apartado {ticket_number}"),
                cashier_id,
                now
            ],
        )
        .map_err(|e| e.to_string())?;
    }

    let new_paid = paid_cents + amount_cents;
    let new_remaining = total_cents - new_paid;
    let new_status = if new_remaining <= 0 { "paid" } else { "open" };

    tx.execute(
        "UPDATE layaways
         SET paid_cents = ?2,
             remaining_cents = ?3,
             status = ?4,
             paid_at = ?5,
             stock_already_deducted = ?6,
             updated_at = ?7
         WHERE id = ?1",
        params![
            layaway_id,
            new_paid,
            new_remaining,
            new_status,
            if new_status == "paid" {
                Some(now.clone())
            } else {
                None
            },
            if new_status == "paid" {
                1
            } else {
                stock_already_deducted
            },
            now
        ],
    )
    .map_err(|e| e.to_string())?;

    if new_status == "paid" {
        let items = fetch_layaway_items(&tx, &layaway_id)?;
        for item in items {
            let delta = if stock_already_deducted == 0 {
                let changed = tx
                    .execute(
                        "UPDATE store_inventory
                     SET quantity = quantity - ?3, updated_at = ?4
                     WHERE store_id = ?1 AND product_id = ?2 AND quantity >= ?3",
                        params![store_id, item.product_id, item.qty, now],
                    )
                    .map_err(|e| e.to_string())?;
                if changed == 0 {
                    return Err(format!(
                        "Insufficient stock for layaway item {}",
                        item.product_id
                    ));
                }
                -item.qty
            } else {
                0
            };

            let mov_id = format!("mov-{}", Uuid::new_v4());
            let event_id = format!("ev-{}", Uuid::new_v4());
            tx.execute(
                "INSERT INTO inventory_movements (
                    id, event_id, store_id, product_id, delta, reason,
                    reference_id, authorized_by_store_id, cashier_id, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, 'layaway_complete', ?6, ?3, ?7, ?8)",
                params![
                    mov_id,
                    event_id,
                    store_id,
                    item.product_id,
                    delta,
                    layaway_id,
                    cashier_id,
                    now
                ],
            )
            .map_err(|e| e.to_string())?;
        }

        if let Some(cid) = client_id.as_deref().filter(|s| !s.is_empty()) {
            let open_count: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM layaways WHERE client_id = ?1 AND status = 'open'",
                    params![cid],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            if open_count == 0 {
                tx.execute("DELETE FROM clients WHERE id = ?1", params![cid])
                    .map_err(|e| e.to_string())?;
            }
        }
    }

    let payload = serde_json::json!({
        "layawayId": layaway_id,
        "paymentId": lp_id,
        "amountCents": amount_cents,
        "paymentMethod": norm_method,
        "reference": ref_trimmed,
        "newPaidCents": new_paid,
        "newRemainingCents": new_remaining,
        "status": new_status,
    });
    enqueue_outbox(
        &tx,
        &store_id,
        "layaway_payment",
        &lp_id,
        "insert",
        &payload,
    )?;
    tx.commit().map_err(|e| e.to_string())?;

    fetch_layaway_by_id(&conn, &layaway_id)
}

pub fn cancel_layaway_headless(state: &AppState, layaway_id: String) -> Result<LayawayDto, String> {
    let mut conn = state.conn()?;
    let store_id = active_store_id(&conn)?;
    let now = Utc::now().to_rfc3339();
    let tx = conn.transaction().map_err(|e| e.to_string())?;

    let (status, stock_already_deducted, layaway_cashier_id): (String, i64, Option<String>) = tx
        .query_row(
            "SELECT status, stock_already_deducted, cashier_id
             FROM layaways WHERE id = ?1 AND store_id=?2",
            params![layaway_id, store_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(|_| format!("Layaway '{layaway_id}' not found"))?;

    if status != "open" {
        return Err(format!("Layaway is already '{status}'"));
    }

    let cashier_id = match layaway_cashier_id {
        Some(id) if !id.is_empty() => id,
        _ => ensure_default_cashier(&tx, "Sistema", &store_id)?,
    };

    tx.execute(
        "UPDATE layaways
         SET status = 'cancelled',
             updated_at = ?2
         WHERE id = ?1",
        params![layaway_id, now],
    )
    .map_err(|e| e.to_string())?;

    if stock_already_deducted == 1 {
        let items = fetch_layaway_items(&tx, &layaway_id)?;
        for item in items {
            tx.execute(
                "INSERT INTO store_inventory (store_id, product_id, quantity, min_stock, updated_at)
                 VALUES (?1, ?2, ?3, 0, ?4)
                 ON CONFLICT(store_id, product_id) DO UPDATE SET
                   quantity = quantity + excluded.quantity,
                   updated_at = excluded.updated_at",
                params![store_id, item.product_id, item.qty, now],
            )
            .map_err(|e| e.to_string())?;

            let mov_id = format!("mov-{}", Uuid::new_v4());
            let event_id = format!("ev-{}", Uuid::new_v4());
            tx.execute(
                "INSERT INTO inventory_movements (
                    id, event_id, store_id, product_id, delta, reason,
                    reference_id, authorized_by_store_id, cashier_id, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, 'master_adjustment', ?6, ?3, ?7, ?8)",
                params![
                    mov_id,
                    event_id,
                    store_id,
                    item.product_id,
                    item.qty,
                    layaway_id,
                    cashier_id,
                    now
                ],
            )
            .map_err(|e| e.to_string())?;
        }
    }

    let payload = serde_json::json!({
        "layawayId": layaway_id,
        "status": "cancelled",
        "stockRestored": stock_already_deducted == 1,
    });
    enqueue_outbox(&tx, &store_id, "layaway", &layaway_id, "cancel", &payload)?;
    tx.commit().map_err(|e| e.to_string())?;

    fetch_layaway_by_id(&conn, &layaway_id)
}

#[tauri::command]
pub async fn list_clients(
    state: tauri::State<'_, AppState>,
    query: Option<String>,
    cashier_nonce: Option<String>,
) -> Result<Vec<ClientDto>, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "layaways|clients").await?;
    list_clients_headless(&state, query)
}

#[tauri::command]
pub async fn create_client(
    state: tauri::State<'_, AppState>,
    name: String,
    phone: Option<String>,
    notes: Option<String>,
    cashier_nonce: Option<String>,
) -> Result<ClientDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "layaways|clients").await?;
    create_client_headless(&state, name, phone, notes)
}

#[tauri::command]
pub async fn list_active_layaways(
    state: tauri::State<'_, AppState>,
    query: Option<String>,
    cashier_nonce: Option<String>,
) -> Result<Vec<LayawayDto>, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "layaways").await?;
    list_active_layaways_headless(&state, query)
}

#[tauri::command]
pub async fn get_overdue_60d_layaways(
    state: tauri::State<'_, AppState>,
    cashier_nonce: Option<String>,
) -> Result<Vec<LayawayDto>, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "layaways").await?;
    get_overdue_60d_layaways_headless(&state)
}

#[tauri::command]
pub async fn open_layaway(
    state: tauri::State<'_, AppState>,
    input: OpenLayawayInput,
    cashier_nonce: Option<String>,
) -> Result<LayawayDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "layaways").await?;
    open_layaway_headless(&state, input)
}

#[tauri::command]
pub async fn record_layaway_payment(
    state: tauri::State<'_, AppState>,
    layaway_id: String,
    amount_cents: i64,
    payment_method: String,
    cashier_name: String,
    reference: Option<String>,
    cashier_nonce: Option<String>,
) -> Result<LayawayDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "layaways").await?;
    record_layaway_payment_headless(
        &state,
        layaway_id,
        amount_cents,
        payment_method,
        cashier_name,
        reference,
    )
}

#[tauri::command]
pub async fn cancel_layaway(
    state: tauri::State<'_, AppState>,
    layaway_id: String,
    cashier_nonce: Option<String>,
) -> Result<LayawayDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "layaways").await?;
    cancel_layaway_headless(&state, layaway_id)
}
