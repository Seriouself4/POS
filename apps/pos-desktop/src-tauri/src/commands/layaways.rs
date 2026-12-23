use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use rusqlite::{params, params_from_iter, types::Value, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::commands::catalog::query_available_qty;
use crate::commands::sales::validate_and_allocate_payment_legs;
use crate::completion::{matches_word_boundary, prefix_from_pairs, normalize_text};
use crate::db::{
    active_store_id, enqueue_outbox, ensure_default_cashier, next_folio, AppState, ClientDto,
    LayawayDetailDto, LayawayDto, LayawayItemDto, LayawayPaymentRecordDto, ListLayawaysFilter,
    OpenLayawayInput, PaymentInput, RecordLayawayPaymentsInput,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientCompletionResultDto {
    pub items: Vec<ClientDto>,
    pub total_matches: usize,
    pub truncated: bool,
    pub common_prefix: Option<String>,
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
            "SELECT
                li.product_id,
                li.product_name_snapshot,
                li.barcode_snapshot,
                li.quantity,
                li.unit_price_cents,
                li.size_snapshot,
                li.color_snapshot
             FROM layaway_items li
             WHERE li.layaway_id = ?1
             ORDER BY li.id ASC",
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
                size_snapshot: r.get(5)?,
                color_snapshot: r.get(6)?,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut items = Vec::new();
    for row in rows {
        items.push(row.map_err(|e| e.to_string())?);
    }
    Ok(items)
}

fn map_layaway_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<LayawayDto> {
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
        closed_reason: r.get(10)?,
        closed_at: r.get(11)?,
        closed_by_name: r.get(12)?,
        closed_stock_effect: r.get(13)?,
        items: Vec::new(),
    })
}

fn fetch_layaway_by_id(conn: &Connection, layaway_id: &str) -> Result<LayawayDto, String> {
    let row = conn
        .query_row(
            "SELECT
                l.id,
                l.ticket_number,
                COALESCE(l.client_id, ''),
                COALESCE(c.full_name, l.client_name_snapshot),
                COALESCE(c.phone, l.client_phone_snapshot),
                l.opened_at,
                l.total_cents,
                l.paid_cents,
                l.remaining_cents,
                l.status,
                l.closed_reason,
                l.closed_at,
                l.closed_by_name,
                l.closed_stock_effect
             FROM layaways l
             LEFT JOIN clients c ON c.id = l.client_id
             WHERE l.id = ?1",
            params![layaway_id],
            map_layaway_row,
        )
        .map_err(|e| format!("Layaway '{layaway_id}' not found: {e}"))?;

    let items = fetch_layaway_items(conn, &row.id)?;
    Ok(LayawayDto { items, ..row })
}

fn is_blank(opt: &Option<String>) -> bool {
    opt.as_deref().map(str::trim).unwrap_or("").is_empty()
}

pub fn list_clients_headless(
    state: &AppState,
    query: Option<String>,
) -> Result<Vec<ClientDto>, String> {
    let conn = state.conn()?;
    let store_id = active_store_id(&conn)?;
    let q = query.unwrap_or_default();
    let trimmed = q.trim();
    let mut out = Vec::new();
    if trimmed.is_empty() {
        let mut stmt = conn
            .prepare(
                "SELECT id, full_name, phone, notes
                 FROM clients
                 WHERE store_id = ?1
                 ORDER BY full_name ASC
                 LIMIT 200",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![store_id], |r| {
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
        let norm_q = normalize_text(trimmed);
        let mut stmt = conn
            .prepare(
                "SELECT id, full_name, phone, notes
                 FROM clients
                 WHERE store_id = ?1
                 ORDER BY full_name ASC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![store_id], |r| {
                Ok(ClientDto {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    phone: r.get(2)?,
                    notes: r.get(3)?,
                })
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let client = row.map_err(|e| e.to_string())?;
            let matched = normalize_text(&client.name).contains(&norm_q)
                || client
                    .phone
                    .as_deref()
                    .is_some_and(|p| normalize_text(p).contains(&norm_q));
            if matched {
                out.push(client);
                if out.len() >= 200 {
                    break;
                }
            }
        }
    }
    Ok(out)
}

pub fn complete_clients_headless(
    state: &AppState,
    query: String,
    limit: Option<i64>,
) -> Result<ClientCompletionResultDto, String> {
    let conn = state.conn()?;
    let store_id = active_store_id(&conn)?;
    let lim = limit.unwrap_or(25).clamp(1, 500) as usize;
    let norm_query = normalize_text(&query);

    let mut stmt = conn
        .prepare(
            "SELECT id, full_name, phone, notes
             FROM clients
             WHERE store_id = ?1
             ORDER BY full_name ASC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![store_id], |r| {
            Ok(ClientDto {
                id: r.get(0)?,
                name: r.get(1)?,
                phone: r.get(2)?,
                notes: r.get(3)?,
            })
        })
        .map_err(|e| e.to_string())?;

    let mut scored: Vec<(u8, String, ClientDto)> = Vec::new();
    for row in rows {
        let client = row.map_err(|e| e.to_string())?;
        let norm_name = normalize_text(&client.name);
        if norm_query.is_empty() {
            scored.push((0, norm_name, client));
            continue;
        }
        let norm_phone = client.phone.as_deref().map(normalize_text).unwrap_or_default();
        let rank = if norm_name == norm_query {
            Some(0)
        } else if norm_name.starts_with(&norm_query) {
            Some(1)
        } else if !norm_phone.is_empty() && norm_phone.starts_with(&norm_query) {
            Some(2)
        } else if matches_word_boundary(&norm_name, &norm_query) {
            Some(3)
        } else if norm_name.contains(&norm_query)
            || (!norm_phone.is_empty() && norm_phone.contains(&norm_query))
        {
            Some(4)
        } else {
            None
        };
        if let Some(r) = rank {
            scored.push((r, norm_name, client));
        }
    }

    scored.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.name.cmp(&b.2.name))
    });

    let common_prefix = if norm_query.is_empty() {
        None
    } else {
        let pairs = scored
            .iter()
            .map(|(_, norm, client)| (client.name.as_str(), norm.as_str()));
        prefix_from_pairs(pairs, &norm_query)
    };
    let total_matches = scored.len();
    let truncated = total_matches > lim;
    let items: Vec<ClientDto> = scored.into_iter().take(lim).map(|(_, _, c)| c).collect();

    Ok(ClientCompletionResultDto {
        items,
        total_matches,
        truncated,
        common_prefix,
    })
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

    let mut ids = Vec::new();
    if trimmed.is_empty() {
        let mut stmt = conn
            .prepare(
                "SELECT l.id
                 FROM layaways l
                 WHERE l.store_id = ?1 AND l.status = 'open'
                 ORDER BY l.opened_at ASC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![store_id], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for r in rows {
            ids.push(r.map_err(|e| e.to_string())?);
        }
    } else {
        let norm_q = normalize_text(trimmed);
        let mut stmt = conn
            .prepare(
                "SELECT l.id, l.ticket_number, l.client_name_snapshot,
                        COALESCE(l.client_phone_snapshot, ''),
                        COALESCE(c.full_name, ''),
                        COALESCE(c.phone, '')
                 FROM layaways l
                 LEFT JOIN clients c ON c.id = l.client_id
                 WHERE l.store_id = ?1 AND l.status = 'open'
                 ORDER BY l.opened_at ASC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![store_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        for r in rows {
            let (id, folio, snap_name, snap_phone, live_name, live_phone) =
                r.map_err(|e| e.to_string())?;
            if normalize_text(&folio).contains(&norm_q)
                || normalize_text(&snap_name).contains(&norm_q)
                || normalize_text(&snap_phone).contains(&norm_q)
                || normalize_text(&live_name).contains(&norm_q)
                || normalize_text(&live_phone).contains(&norm_q)
            {
                ids.push(id);
            }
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

pub fn list_layaways_headless(
    state: &AppState,
    filter: ListLayawaysFilter,
) -> Result<Vec<LayawayDto>, String> {
    let conn = state.conn()?;
    let store_id = active_store_id(&conn)?;

    let status_filter = filter
        .status_filter
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| "all".to_string());

    let mut sql = String::from(
        "SELECT
            l.id,
            l.ticket_number,
            COALESCE(l.client_id, ''),
            COALESCE(c.full_name, l.client_name_snapshot),
            COALESCE(c.phone, l.client_phone_snapshot),
            l.opened_at,
            l.total_cents,
            l.paid_cents,
            l.remaining_cents,
            l.status,
            l.closed_reason,
            l.closed_at,
            l.closed_by_name,
            l.closed_stock_effect,
            l.client_name_snapshot,
            l.client_phone_snapshot,
            c.full_name,
            c.phone
         FROM layaways l
         LEFT JOIN clients c ON c.id = l.client_id
         WHERE l.store_id = ?1",
    );
    let mut bind: Vec<Value> = vec![Value::Text(store_id)];

    match status_filter.as_str() {
        "all" => {}
        "open" | "overdue" => {
            sql.push_str(" AND l.status = 'open'");
        }
        "paid" => {
            sql.push_str(" AND l.status = 'paid'");
        }
        "cancelled" => {
            sql.push_str(" AND l.status = 'cancelled' AND COALESCE(l.closed_reason, 'cancelled') = 'cancelled'");
        }
        "expired_return" => {
            sql.push_str(" AND l.status = 'cancelled' AND l.closed_reason = 'expired_return'");
        }
        "cancelled_all" => {
            sql.push_str(" AND l.status = 'cancelled'");
        }
        other => {
            return Err(format!("Unsupported layaway status filter: {other}"));
        }
    }

    if let Some(df) = filter.date_from.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        bind.push(Value::Text(df.to_string()));
        sql.push_str(&format!(
            " AND COALESCE(substr(datetime(l.opened_at, 'localtime'), 1, 10), substr(l.opened_at, 1, 10)) >= ?{}",
            bind.len()
        ));
    }
    if let Some(dt) = filter.date_to.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        bind.push(Value::Text(dt.to_string()));
        sql.push_str(&format!(
            " AND COALESCE(substr(datetime(l.opened_at, 'localtime'), 1, 10), substr(l.opened_at, 1, 10)) <= ?{}",
            bind.len()
        ));
    }

    sql.push_str(" ORDER BY l.opened_at DESC, l.id DESC");

    let q_norm = filter
        .query
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(normalize_text);

    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params_from_iter(bind), |r| {
            let dto = map_layaway_row(r)?;
            let snap_name: String = r.get(14)?;
            let snap_phone: Option<String> = r.get(15)?;
            let live_name: Option<String> = r.get(16)?;
            let live_phone: Option<String> = r.get(17)?;
            Ok((dto, snap_name, snap_phone, live_name, live_phone))
        })
        .map_err(|e| e.to_string())?;

    let mut out = Vec::new();
    for row in rows {
        let (dto, snap_name, snap_phone, live_name, live_phone) = row.map_err(|e| e.to_string())?;
        if status_filter == "overdue" && !dto.is_overdue_60d {
            continue;
        }
        if let Some(ref q) = q_norm {
            let matched = normalize_text(&dto.folio).contains(q)
                || normalize_text(&snap_name).contains(q)
                || snap_phone
                    .as_deref()
                    .is_some_and(|s| normalize_text(s).contains(q))
                || live_name
                    .as_deref()
                    .is_some_and(|s| normalize_text(s).contains(q))
                || live_phone
                    .as_deref()
                    .is_some_and(|s| normalize_text(s).contains(q));
            if !matched {
                continue;
            }
        }
        let items = fetch_layaway_items(&conn, &dto.id)?;
        out.push(LayawayDto { items, ..dto });
    }
    Ok(out)
}

pub fn get_layaway_detail_headless(
    state: &AppState,
    layaway_id: String,
) -> Result<LayawayDetailDto, String> {
    let conn = state.conn()?;
    let store_id = active_store_id(&conn)?;

    let (row, stock_already_deducted, client_record_deleted) = conn
        .query_row(
            "SELECT
                l.id,
                l.ticket_number,
                COALESCE(l.client_id, ''),
                COALESCE(c.full_name, l.client_name_snapshot),
                COALESCE(c.phone, l.client_phone_snapshot),
                l.opened_at,
                l.total_cents,
                l.paid_cents,
                l.remaining_cents,
                l.status,
                l.closed_reason,
                l.closed_at,
                l.closed_by_name,
                l.closed_stock_effect,
                l.stock_already_deducted,
                c.id
             FROM layaways l
             LEFT JOIN clients c ON c.id = l.client_id
             WHERE l.id = ?1 AND l.store_id = ?2",
            params![layaway_id, store_id],
            |r| {
                let dto = map_layaway_row(r)?;
                let stock_deducted: i64 = r.get(14)?;
                let matched_client_id: Option<String> = r.get(15)?;
                Ok((dto, stock_deducted != 0, matched_client_id.is_none()))
            },
        )
        .map_err(|e| format!("Layaway '{layaway_id}' not found: {e}"))?;

    let items = fetch_layaway_items(&conn, &row.id)?;
    let missing_items_history = items.is_empty();
    let missing_variant_snapshots = items
        .iter()
        .any(|it| is_blank(&it.size_snapshot) || is_blank(&it.color_snapshot));

    let mut stmt = conn
        .prepare(
            "SELECT
                lp.id,
                lp.layaway_id,
                lp.batch_id,
                lp.payment_method,
                lp.amount_cents,
                COALESCE(lp.tendered_cents, lp.amount_cents),
                COALESCE(lp.change_cents, 0),
                lp.reference,
                lp.cashier_id,
                ch.display_name,
                lp.paid_at
             FROM layaway_payments lp
             LEFT JOIN cashiers ch ON ch.id = lp.cashier_id
             WHERE lp.layaway_id = ?1 AND lp.store_id = ?2
             ORDER BY lp.paid_at ASC, lp.id ASC",
        )
        .map_err(|e| e.to_string())?;

    let p_rows = stmt
        .query_map(params![row.id, store_id], |r| {
            Ok(LayawayPaymentRecordDto {
                id: r.get(0)?,
                layaway_id: r.get(1)?,
                batch_id: r.get(2)?,
                method: r.get(3)?,
                amount_cents: r.get(4)?,
                tendered_cents: r.get(5)?,
                change_cents: r.get(6)?,
                reference: r.get(7)?,
                cashier_id: r.get(8)?,
                cashier_name: r.get(9)?,
                paid_at: r.get(10)?,
            })
        })
        .map_err(|e| e.to_string())?;

    let mut payments = Vec::new();
    for p in p_rows {
        payments.push(p.map_err(|e| e.to_string())?);
    }

    Ok(LayawayDetailDto {
        layaway: LayawayDto { items, ..row },
        stock_already_deducted,
        client_record_deleted,
        missing_items_history,
        missing_variant_snapshots,
        payments,
    })
}

pub fn open_layaway_headless(
    state: &AppState,
    input: OpenLayawayInput,
) -> Result<LayawayDto, String> {
    if input.items.is_empty() {
        return Err("Layaway must include at least one item".to_string());
    }

    let mut total_cents: i64 = 0;
    let mut needed_by_product: BTreeMap<&str, i64> = BTreeMap::new();
    for item in &input.items {
        super::validate_qty(item.qty, "La cantidad del artículo")?;
        super::validate_money_range(item.unit_price_cents, "El precio unitario")?;
        let line = item
            .qty
            .checked_mul(item.unit_price_cents)
            .ok_or("El importe del apartado excede el límite permitido.")?;
        total_cents = total_cents
            .checked_add(line)
            .ok_or("El total del apartado excede el límite permitido.")?;
        let entry = needed_by_product.entry(item.product_id.as_str()).or_insert(0);
        *entry = entry
            .checked_add(item.qty)
            .ok_or("Invalid layaway quantity")?;
    }

    let allocated_legs = match input.payments {
        Some(ref legs) if !legs.is_empty() => {
            let mut sum: i64 = 0;
            for leg in legs {
                if leg.amount_cents <= 0 || leg.amount_cents > super::MAX_MONEY_CENTS {
                    return Err(format!(
                        "Payment amount must be between 1 and {} cents",
                        super::MAX_MONEY_CENTS
                    ));
                }
                sum = sum
                    .checked_add(leg.amount_cents)
                    .ok_or_else(|| "Payment total overflow".to_string())?;
            }
            if sum > total_cents {
                return Err("Deposit cannot exceed total layaway amount".to_string());
            }
            validate_and_allocate_payment_legs(legs, sum, false)?
        }
        Some(_) => {
            if input.deposit_cents != 0 {
                return Err(
                    "Conflicting empty payments list with non-zero deposit_cents".to_string(),
                );
            }
            Vec::new()
        }
        None => {
            if input.deposit_cents < 0 {
                return Err("Deposit cannot be negative".to_string());
            }
            if input.deposit_cents > total_cents {
                return Err("Deposit cannot exceed total layaway amount".to_string());
            }
            if input.deposit_cents == 0 {
                Vec::new()
            } else {
                let single = PaymentInput {
                    method: input.payment_method.clone(),
                    amount_cents: input.deposit_cents,
                    reference: input.reference.clone(),
                    tendered_cents: None,
                };
                validate_and_allocate_payment_legs(&[single], input.deposit_cents, false)?
            }
        }
    };

    let deposit_cents: i64 = allocated_legs
        .iter()
        .try_fold(0i64, |acc, leg| acc.checked_add(leg.applied_cents))
        .ok_or_else(|| "Payment total overflow".to_string())?;
    let remaining_cents = total_cents - deposit_cents;
    let status = if remaining_cents == 0 { "paid" } else { "open" };

    let mut conn = state.conn()?;
    let store_id = active_store_id(&conn)?;
    let layaway_id = format!("lay-{}", Uuid::new_v4());
    let now = Utc::now().to_rfc3339();

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let ticket_number = next_folio(&tx, "APA", "layaways", "ticket_number")?;

    let (client_name, client_phone): (String, Option<String>) = tx
        .query_row(
            "SELECT full_name, phone FROM clients WHERE id = ?1 AND store_id = ?2",
            params![input.client_id, store_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Client '{}' not found", input.client_id))?;

    for (product_id, needed_qty) in &needed_by_product {
        let (product_name, is_active): (String, i64) = tx
            .query_row(
                "SELECT name, is_active FROM products WHERE id = ?1",
                params![product_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|_| format!("Product '{product_id}' not found"))?;
        if is_active == 0 {
            return Err(format!("El producto '{product_name}' está desactivado."));
        }
        let available = query_available_qty(&tx, &store_id, product_id)?;
        if available < *needed_qty {
            return Err(format!(
                "Insufficient stock for layaway item '{product_id}': available={available}, requested={needed_qty}"
            ));
        }
    }

    let cashier_id = ensure_default_cashier(&tx, &input.cashier_name, &store_id)?;
    tx.execute(
        "INSERT INTO layaways (
            id, store_id, client_id, client_name_snapshot, client_phone_snapshot, ticket_number, status,
            total_cents, paid_cents, remaining_cents, stock_already_deducted,
            cashier_id, opened_at, paid_at, is_readonly_archive, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, CASE WHEN ?7='paid' THEN 1 ELSE 0 END, ?11, ?12, ?13, 0, ?12)",
        params![
            layaway_id,
            store_id,
            input.client_id,
            client_name,
            client_phone,
            ticket_number,
            status,
            total_cents,
            deposit_cents,
            remaining_cents,
            cashier_id,
            now,
            if status == "paid" { Some(now.clone()) } else { None::<String> }
        ],
    )
    .map_err(|e| e.to_string())?;

    for item in &input.items {
        let (barcode, product_name, size_snapshot, color_snapshot): (
            String,
            String,
            Option<String>,
            Option<String>,
        ) = tx
            .query_row(
                "SELECT barcode, name, size, color FROM products WHERE id = ?1",
                params![item.product_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .map_err(|_| format!("Product '{}' not found", item.product_id))?;

        let line_total_cents = item.qty * item.unit_price_cents;
        let li_id = format!("litem-{}", Uuid::new_v4());
        tx.execute(
            "INSERT INTO layaway_items (
                id, layaway_id, product_id, barcode_snapshot, product_name_snapshot,
                size_snapshot, color_snapshot, quantity, unit_price_cents, line_total_cents
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                li_id,
                layaway_id,
                item.product_id,
                barcode,
                product_name,
                size_snapshot,
                color_snapshot,
                item.qty,
                item.unit_price_cents,
                line_total_cents
            ],
        )
        .map_err(|e| e.to_string())?;

        if status == "paid" {
            let changed = tx
                .execute(
                    "UPDATE store_inventory
                     SET quantity = quantity - ?3,
                         updated_at = ?4
                     WHERE store_id = ?1 AND product_id = ?2 AND quantity >= ?3",
                    params![store_id, item.product_id, item.qty, now],
                )
                .map_err(|e| e.to_string())?;
            if changed == 0 {
                return Err(format!(
                    "Insufficient stock for layaway item '{}'",
                    item.product_id
                ));
            }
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

    let batch_id = if allocated_legs.is_empty() {
        None
    } else {
        Some(Uuid::new_v4().to_string())
    };
    for leg in &allocated_legs {
        let lp_id = format!("lpay-{}", Uuid::new_v4());
        tx.execute(
            "INSERT INTO layaway_payments (
                id, layaway_id, store_id, amount_cents, payment_method, reference,
                batch_id, tendered_cents, change_cents, cashier_id, paid_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                lp_id,
                layaway_id,
                store_id,
                leg.applied_cents,
                leg.method,
                leg.reference,
                batch_id,
                leg.tendered_cents,
                leg.change_cents,
                cashier_id,
                now
            ],
        )
        .map_err(|e| e.to_string())?;

        if leg.method == "cash" {
            let cm_id = format!("cm-{}", Uuid::new_v4());
            tx.execute(
                "INSERT INTO cash_movements (id, store_id, movement_type, amount_cents, reason, cashier_id, created_at)
                 VALUES (?1, ?2, 'layaway_payment', ?3, ?4, ?5, ?6)",
                params![
                    cm_id,
                    store_id,
                    leg.applied_cents,
                    format!("Anticipo apartado {ticket_number}"),
                    cashier_id,
                    now
                ],
            )
            .map_err(|e| e.to_string())?;
        }
    }

    if status == "paid" {
        tx.execute(
            "DELETE FROM clients WHERE id = ?1 AND NOT EXISTS(SELECT 1 FROM layaways WHERE client_id = ?1 AND status = 'open')",
            params![input.client_id],
        )
        .map_err(|e| e.to_string())?;
    }

    let payload = serde_json::json!({
        "layawayId": layaway_id,
        "folio": ticket_number,
        "storeId": store_id,
        "clientId": input.client_id,
        "totalCents": total_cents,
        "depositCents": deposit_cents,
        "batchId": batch_id,
        "status": status,
    });
    enqueue_outbox(&tx, &store_id, "layaway", &layaway_id, "insert", &payload)?;
    tx.commit().map_err(|e| e.to_string())?;

    fetch_layaway_by_id(&conn, &layaway_id)
}

pub fn record_layaway_payments_headless(
    state: &AppState,
    input: RecordLayawayPaymentsInput,
    cashier_name: String,
) -> Result<LayawayDto, String> {
    let mode = input.mode.trim().to_ascii_lowercase();
    if mode != "abono" && mode != "liquidation" {
        return Err(format!("Unsupported layaway payment mode: {}", input.mode));
    }
    if input.payments.is_empty() {
        return Err("Payment must contain at least one leg".to_string());
    }

    let mut payment_sum: i64 = 0;
    for leg in &input.payments {
        if !(1..=super::MAX_MONEY_CENTS).contains(&leg.amount_cents) {
            return Err(format!(
                "Layaway payment amount must be between 1 and {} cents",
                super::MAX_MONEY_CENTS
            ));
        }
        payment_sum = payment_sum
            .checked_add(leg.amount_cents)
            .ok_or_else(|| "Payment total overflow".to_string())?;
    }

    let mut conn = state.conn()?;
    let store_id = active_store_id(&conn)?;
    let now = Utc::now().to_rfc3339();
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;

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
             FROM layaways WHERE id = ?1 AND store_id = ?2",
            params![input.layaway_id, store_id],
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
        .map_err(|_| format!("Layaway '{}' not found", input.layaway_id))?;

    if status != "open" {
        return Err(format!("Layaway is already '{status}'"));
    }
    if let Some(exp) = input.expected_balance_cents {
        if exp != remaining_cents {
            return Err(format!(
                "El saldo del apartado fue actualizado (esperado {exp}, actual {remaining_cents}). Recarga e intenta de nuevo."
            ));
        }
    }

    let expected_total = if mode == "liquidation" {
        if payment_sum != remaining_cents {
            return Err(format!(
                "Liquidation payment ({payment_sum}) must equal remaining balance ({remaining_cents})"
            ));
        }
        remaining_cents
    } else {
        if payment_sum > remaining_cents {
            return Err(format!(
                "Payment {payment_sum} exceeds remaining balance {remaining_cents}"
            ));
        }
        payment_sum
    };

    let allocated_legs = validate_and_allocate_payment_legs(&input.payments, expected_total, false)?;
    let applied_total: i64 = allocated_legs
        .iter()
        .try_fold(0i64, |acc, leg| acc.checked_add(leg.applied_cents))
        .ok_or_else(|| "Payment total overflow".to_string())?;

    let cashier_id = ensure_default_cashier(&tx, &cashier_name, &store_id)?;
    let batch_id = Uuid::new_v4().to_string();
    let mut first_payment_id: Option<String> = None;
    let cash_reason = if mode == "liquidation" {
        format!("Liquidación apartado {ticket_number}")
    } else {
        format!("Abono apartado {ticket_number}")
    };

    for leg in &allocated_legs {
        let lp_id = format!("lpay-{}", Uuid::new_v4());
        tx.execute(
            "INSERT INTO layaway_payments (
                id, layaway_id, store_id, amount_cents, payment_method, reference,
                batch_id, tendered_cents, change_cents, cashier_id, paid_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                lp_id,
                input.layaway_id,
                store_id,
                leg.applied_cents,
                leg.method,
                leg.reference,
                batch_id,
                leg.tendered_cents,
                leg.change_cents,
                cashier_id,
                now
            ],
        )
        .map_err(|e| e.to_string())?;

        if leg.method == "cash" {
            let cm_id = format!("cm-{}", Uuid::new_v4());
            tx.execute(
                "INSERT INTO cash_movements (id, store_id, movement_type, amount_cents, reason, cashier_id, created_at)
                 VALUES (?1, ?2, 'layaway_payment', ?3, ?4, ?5, ?6)",
                params![cm_id, store_id, leg.applied_cents, cash_reason, cashier_id, now],
            )
            .map_err(|e| e.to_string())?;
        }
        if first_payment_id.is_none() {
            first_payment_id = Some(lp_id);
        }
    }

    let first_lp_id = first_payment_id.ok_or("Payment must contain at least one leg")?;
    let new_paid = paid_cents
        .checked_add(applied_total)
        .ok_or_else(|| "Paid total overflow".to_string())?;
    let new_remaining = total_cents
        .checked_sub(new_paid)
        .ok_or_else(|| "Remaining balance overflow".to_string())?;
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
            input.layaway_id,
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
        if stock_already_deducted == 0 {
            let items = fetch_layaway_items(&tx, &input.layaway_id)?;
            for item in items {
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
                        input.layaway_id,
                        cashier_id,
                        now
                    ],
                )
                .map_err(|e| e.to_string())?;
            }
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

    let first_leg = &allocated_legs[0];
    let payload = serde_json::json!({
        "layawayId": input.layaway_id,
        "paymentId": first_lp_id,
        "batchId": batch_id,
        "amountCents": applied_total,
        "paymentMethod": first_leg.method,
        "reference": first_leg.reference,
        "newPaidCents": new_paid,
        "newRemainingCents": new_remaining,
        "status": new_status,
        "mode": mode,
    });
    enqueue_outbox(
        &tx,
        &store_id,
        "layaway_payment",
        &first_lp_id,
        "insert",
        &payload,
    )?;
    tx.commit().map_err(|e| e.to_string())?;

    fetch_layaway_by_id(&conn, &input.layaway_id)
}

pub fn record_layaway_payment_headless(
    state: &AppState,
    layaway_id: String,
    amount_cents: i64,
    payment_method: String,
    cashier_name: String,
    reference: Option<String>,
) -> Result<LayawayDto, String> {
    if !(1..=super::MAX_MONEY_CENTS).contains(&amount_cents) {
        return Err(format!(
            "Layaway payment amount must be between 1 and {} cents",
            super::MAX_MONEY_CENTS
        ));
    }
    record_layaway_payments_headless(
        state,
        RecordLayawayPaymentsInput {
            layaway_id,
            mode: "abono".to_string(),
            payments: vec![PaymentInput {
                method: payment_method,
                amount_cents,
                reference,
                tendered_cents: None,
            }],
            expected_balance_cents: None,
        },
        cashier_name,
    )
}

fn close_layaway_core(
    state: &AppState,
    layaway_id: String,
    closed_reason: &str,
    actor_id: Option<String>,
    actor_name: Option<String>,
) -> Result<LayawayDto, String> {
    let mut conn = state.conn()?;
    let store_id = active_store_id(&conn)?;
    let now = Utc::now().to_rfc3339();
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;

    let (status, stock_already_deducted, layaway_cashier_id, opened_at): (
        String,
        i64,
        Option<String>,
        String,
    ) = tx
        .query_row(
            "SELECT status, stock_already_deducted, cashier_id, opened_at
             FROM layaways WHERE id = ?1 AND store_id = ?2",
            params![layaway_id, store_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .map_err(|_| format!("Layaway '{layaway_id}' not found"))?;

    if status != "open" {
        return Err(format!("Layaway is already '{status}'"));
    }
    if closed_reason == "expired_return" && days_between_now(&opened_at) <= 60 {
        return Err(
            "El apartado debe tener más de 60 días abierto (día 61+) para devolver por vencimiento."
                .to_string(),
        );
    }

    let session_account = crate::cashier::current(&tx)
        .ok()
        .flatten()
        .map(|s| s.account);
    let closed_by_id = actor_id.or_else(|| session_account.as_ref().map(|a| a.id.to_string()));
    let closed_by_name = actor_name.or_else(|| session_account.as_ref().map(|a| a.username.clone()));

    let cashier_id = match layaway_cashier_id {
        Some(id) if !id.is_empty() => id,
        _ => ensure_default_cashier(
            &tx,
            closed_by_name.as_deref().unwrap_or("Sistema"),
            &store_id,
        )?,
    };

    let items = fetch_layaway_items(&tx, &layaway_id)?;
    let closed_stock_effect = if items.is_empty() {
        "no_stock_change"
    } else if stock_already_deducted == 1 {
        "restored_deducted_stock"
    } else {
        "reservation_released"
    };

    tx.execute(
        "UPDATE layaways
         SET status = 'cancelled',
             closed_reason = ?2,
             closed_at = ?3,
             closed_by_cashier_id = ?4,
             closed_by_name = ?5,
             closed_stock_effect = ?6,
             updated_at = ?3
         WHERE id = ?1 AND store_id = ?7",
        params![
            layaway_id,
            closed_reason,
            now,
            closed_by_id,
            closed_by_name,
            closed_stock_effect,
            store_id
        ],
    )
    .map_err(|e| e.to_string())?;

    if stock_already_deducted == 1 {
        for item in &items {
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
                 ) VALUES (?1, ?2, ?3, ?4, ?5, 'layaway_cancelled', ?6, ?3, ?7, ?8)",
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

    let audit_action = if closed_reason == "expired_return" {
        "layaway_expired_return"
    } else {
        "layaway_cancel"
    };
    let audit_actor = closed_by_id.as_deref().unwrap_or(&cashier_id);
    tx.execute(
        "INSERT INTO cashier_audit(at, store_id, actor, action, target) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![now, store_id, audit_actor, audit_action, layaway_id],
    )
    .map_err(|e| e.to_string())?;

    let payload = serde_json::json!({
        "layawayId": layaway_id,
        "status": "cancelled",
        "closedReason": closed_reason,
        "closedStockEffect": closed_stock_effect,
        "stockRestored": stock_already_deducted == 1,
    });
    enqueue_outbox(&tx, &store_id, "layaway", &layaway_id, "cancel", &payload)?;
    tx.commit().map_err(|e| e.to_string())?;

    fetch_layaway_by_id(&conn, &layaway_id)
}

pub fn cancel_layaway_headless(state: &AppState, layaway_id: String) -> Result<LayawayDto, String> {
    close_layaway_core(state, layaway_id, "cancelled", None, None)
}

pub fn return_expired_layaway_headless(
    state: &AppState,
    layaway_id: String,
    actor_id: Option<String>,
    actor_name: Option<String>,
) -> Result<LayawayDto, String> {
    close_layaway_core(state, layaway_id, "expired_return", actor_id, actor_name)
}

fn current_actor(state: &AppState) -> Result<(Option<String>, Option<String>), String> {
    let conn = state.conn()?;
    let account = crate::cashier::current(&conn)?.map(|s| s.account);
    Ok((
        account.as_ref().map(|a| a.id.to_string()),
        account.as_ref().map(|a| a.username.clone()),
    ))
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
pub async fn complete_clients(
    state: tauri::State<'_, AppState>,
    query: String,
    limit: Option<i64>,
    cashier_nonce: Option<String>,
) -> Result<ClientCompletionResultDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "layaways|clients").await?;
    complete_clients_headless(&state, query, limit)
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
pub async fn list_layaways(
    state: tauri::State<'_, AppState>,
    filter: ListLayawaysFilter,
    cashier_nonce: Option<String>,
) -> Result<Vec<LayawayDto>, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "layaways").await?;
    list_layaways_headless(&state, filter)
}

#[tauri::command]
pub async fn get_layaway_detail(
    state: tauri::State<'_, AppState>,
    layaway_id: String,
    cashier_nonce: Option<String>,
) -> Result<LayawayDetailDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "layaways").await?;
    get_layaway_detail_headless(&state, layaway_id)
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
pub async fn record_layaway_payments(
    state: tauri::State<'_, AppState>,
    input: RecordLayawayPaymentsInput,
    cashier_nonce: Option<String>,
) -> Result<LayawayDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "layaways").await?;
    let (_, actor_name) = current_actor(&state)?;
    record_layaway_payments_headless(
        &state,
        input,
        actor_name.unwrap_or_else(|| "Sistema".to_string()),
    )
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
    let (actor_id, actor_name) = current_actor(&state)?;
    close_layaway_core(&state, layaway_id, "cancelled", actor_id, actor_name)
}

#[tauri::command]
pub async fn return_expired_layaway(
    state: tauri::State<'_, AppState>,
    layaway_id: String,
    cashier_nonce: Option<String>,
) -> Result<LayawayDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "layaways").await?;
    let (actor_id, actor_name) = current_actor(&state)?;
    return_expired_layaway_headless(&state, layaway_id, actor_id, actor_name)
}
