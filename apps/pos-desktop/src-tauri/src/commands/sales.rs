use chrono::{Local, Utc};
use pos_core::Money;
use pos_core::escpos::{ReceiptDocument, ReceiptLineItem, receipt_location};
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

use crate::db::{
    AppState, CreateSaleInput, DrawerOpenedDto, PaymentInput, ReprintDto, SaleDetailDto,
    SaleDetailItemDto, SaleReceiptDto, SaleReceiptItemDto, SaleSummaryDto, active_store_id,
    enqueue_outbox, ensure_default_cashier, get_setting, load_printer_config, next_folio,
};
use crate::hardware::{dispatch_bytes, render_drawer_kick, render_receipt};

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

pub fn receipt_payment_label(method: &str, reference: Option<&str>) -> String {
    let base = match method {
        "cash" => "Efectivo",
        "card" => "Tarjeta",
        "transfer" => "Transferencia",
        "voucher" => "VALETODO",
        "credit_applied" => "Crédito",
        other => other,
    };
    match reference.map(str::trim).filter(|s| !s.is_empty()) {
        Some(r) => format!("{base} (Ref: {r})"),
        None => base.to_string(),
    }
}

pub fn create_sale_headless(
    state: &AppState,
    input: CreateSaleInput,
) -> Result<SaleReceiptDto, String> {
    if input.items.is_empty() {
        return Err("Sale must contain at least one item".to_string());
    }
    if input.payments.is_empty() {
        return Err("Sale must contain at least one payment".to_string());
    }

    let mut total_cents: i64 = 0;
    for item in &input.items {
        if item.qty <= 0 {
            return Err("Item quantity must be greater than zero".to_string());
        }
        if item.unit_price_cents < 0 {
            return Err("Unit price cannot be negative".to_string());
        }
        total_cents += item.qty * item.unit_price_cents;
    }

    let mut paid_cents: i64 = 0;
    let mut normalized_payments = Vec::with_capacity(input.payments.len());
    let mut has_cash_payment = false;
    for p in &input.payments {
        if p.amount_cents <= 0 {
            return Err("Payment amount must be greater than zero".to_string());
        }
        let method = normalize_payment_method(&p.method)?;
        if method == "cash" {
            has_cash_payment = true;
        }
        paid_cents += p.amount_cents;
        let reference = p
            .reference
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        normalized_payments.push(PaymentInput {
            method: method.to_string(),
            amount_cents: p.amount_cents,
            reference,
        });
    }

    if paid_cents < total_cents {
        return Err(format!(
            "Insufficient payment: paid {paid_cents} cents < total {total_cents} cents"
        ));
    }

    let mut remaining_change = paid_cents - total_cents;
    let mut payment_changes = vec![0_i64; normalized_payments.len()];
    for (idx, p) in normalized_payments.iter().enumerate() {
        if p.method == "cash" && remaining_change > 0 {
            let c = remaining_change.min(p.amount_cents);
            payment_changes[idx] = c;
            remaining_change -= c;
        }
    }
    if remaining_change > 0 {
        if let Some(last) = payment_changes.last_mut() {
            *last += remaining_change;
        }
    }

    let (ticket_id, folio, created_at, date_label, receipt_items, store_name, printer_cfg) = {
        let mut conn = state.conn()?;
        let store_id = active_store_id(&conn)?;
        let store_name = get_setting(&conn, "active_store_name")?
            .unwrap_or_else(|| "Tienda".to_string());
        let store_code: String = conn
            .query_row("SELECT code FROM stores WHERE id = ?1", params![store_id], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        let store_name = receipt_location(&store_name, &store_code).to_owned();
        let printer_cfg = load_printer_config(&conn)?;
        let folio = next_folio(&conn, "VTA", "sales_tickets", "ticket_number")?;
        let ticket_id = format!("sale-{}", Uuid::new_v4());
        let sold_at = Utc::now();
        let created_at = sold_at.to_rfc3339();
        let date_label = sold_at
            .with_timezone(&Local)
            .format("%d/%m/%Y %I:%M %p")
            .to_string();

        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let cashier_id = ensure_default_cashier(&tx, &input.cashier_name, &store_id)?;

        tx.execute(
            "INSERT INTO sales_tickets (
                id, store_id, ticket_number, cashier_id, subtotal_cents, discount_cents,
                total_cents, status, is_readonly_archive, sold_at, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, 0, ?5, 'completed', 0, ?6, ?6)",
            params![ticket_id, store_id, folio, cashier_id, total_cents, created_at],
        )
        .map_err(|e| e.to_string())?;

        let mut receipt_items = Vec::with_capacity(input.items.len());
        for item in &input.items {
            let (product_name, barcode): (String, String) = tx
                .query_row(
                    "SELECT name, barcode FROM products WHERE id = ?1",
                    params![item.product_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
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
                    "Insufficient stock for '{}': quantity={}, requested={}",
                    product_name, current_stock, item.qty
                ));
            }

            let new_stock = current_stock - item.qty;
            tx.execute(
                "INSERT INTO store_inventory (store_id, product_id, quantity, min_stock, updated_at)
                 VALUES (?1, ?2, ?3, 0, ?4)
                 ON CONFLICT(store_id, product_id) DO UPDATE SET
                   quantity = excluded.quantity,
                   updated_at = excluded.updated_at",
                params![store_id, item.product_id, new_stock, created_at],
            )
            .map_err(|e| e.to_string())?;

            let subtotal_cents = item.qty * item.unit_price_cents;
            let line_id = format!("sitem-{}", Uuid::new_v4());
            tx.execute(
                "INSERT INTO sales_ticket_items (
                    id, ticket_id, product_id, barcode_snapshot, product_name_snapshot,
                    quantity, unit_price_cents, discount_cents, line_total_cents, used_wholesale
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8, 0)",
                params![
                    line_id,
                    ticket_id,
                    item.product_id,
                    barcode,
                    product_name,
                    item.qty,
                    item.unit_price_cents,
                    subtotal_cents
                ],
            )
            .map_err(|e| e.to_string())?;

            let mov_id = format!("mov-{}", Uuid::new_v4());
            let event_id = format!("ev-{}", Uuid::new_v4());
            tx.execute(
                "INSERT INTO inventory_movements (
                    id, event_id, store_id, product_id, delta, reason,
                    reference_id, authorized_by_store_id, cashier_id, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, 'sale', ?6, ?3, ?7, ?8)",
                params![
                    mov_id,
                    event_id,
                    store_id,
                    item.product_id,
                    -item.qty,
                    ticket_id,
                    cashier_id,
                    created_at
                ],
            )
            .map_err(|e| e.to_string())?;

            receipt_items.push(SaleReceiptItemDto {
                product_id: item.product_id.clone(),
                product_name,
                qty: item.qty,
                unit_price_cents: item.unit_price_cents,
                subtotal_cents,
            });
        }

        for (p, change_cents) in normalized_payments.iter().zip(payment_changes.iter()) {
            let pay_id = format!("spay-{}", Uuid::new_v4());
            tx.execute(
                "INSERT INTO sales_mixed_payments (
                    id, ticket_id, payment_method, amount_cents, tendered_cents, change_cents, reference
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    pay_id,
                    ticket_id,
                    p.method,
                    p.amount_cents,
                    p.amount_cents,
                    change_cents,
                    p.reference
                ],
            )
            .map_err(|e| e.to_string())?;

            if p.method == "cash" {
                let cm_id = format!("cm-{}", Uuid::new_v4());
                tx.execute(
                    "INSERT INTO cash_movements (id, store_id, movement_type, amount_cents, reason, cashier_id, created_at)
                     VALUES (?1, ?2, 'in', ?3, ?4, ?5, ?6)",
                    params![
                        cm_id,
                        store_id,
                        p.amount_cents,
                        format!("Venta {folio}"),
                        cashier_id,
                        created_at
                    ],
                )
                .map_err(|e| e.to_string())?;
            }
        }

        let outbox_payload = serde_json::json!({
            "ticketId": ticket_id,
            "folio": folio,
            "storeId": store_id,
            "cashierName": input.cashier_name,
            "totalCents": total_cents,
            "items": receipt_items,
            "payments": normalized_payments,
            "createdAt": created_at,
        });
        enqueue_outbox(&tx, &store_id, "sale", &ticket_id, "insert", &outbox_payload)?;
        tx.commit().map_err(|e| e.to_string())?;

        (
            ticket_id,
            folio,
            created_at,
            date_label,
            receipt_items,
            store_name,
            printer_cfg,
        )
    };

    let receipt_doc = ReceiptDocument {
        store_name,
        ticket_number: folio.clone(),
        date_label,
        cashier_name: input.cashier_name.clone(),
        items: receipt_items
            .iter()
            .map(|it| ReceiptLineItem {
                description: it.product_name.clone(),
                quantity: it.qty,
                unit_price: Money::from_cents(it.unit_price_cents),
                line_total: Money::from_cents(it.subtotal_cents),
            })
            .collect(),
        subtotal: Money::from_cents(total_cents),
        discount: Money::ZERO,
        total: Money::from_cents(total_cents),
        payments: normalized_payments
            .iter()
            .map(|p| {
                (
                    receipt_payment_label(&p.method, p.reference.as_deref()),
                    Money::from_cents(p.amount_cents),
                )
            })
            .collect(),
        change: Money::from_cents(paid_cents - total_cents),
        extra_notes: Vec::new(),
    };

    let open_drawer = printer_cfg.cash_drawer_enabled && has_cash_payment;
    let bytes = render_receipt(&receipt_doc, &printer_cfg.receipt, open_drawer)?;
    if let Ok(mut guard) = state.last_receipt.lock() {
        *guard = Some((ticket_id.clone(), bytes.clone()));
    }

    let should_print = input.print_receipt.unwrap_or(true);
    let printed = if should_print {
        dispatch_bytes(&printer_cfg, &state.mock_printer, &bytes).is_ok()
    } else {
        false
    };

    Ok(SaleReceiptDto {
        ticket_id,
        folio,
        created_at,
        total_cents,
        payments: normalized_payments,
        items: receipt_items,
        printed,
    })
}

pub fn list_sales_history_headless(
    state: &AppState,
    limit: Option<i64>,
    include_archive: Option<bool>,
    date_iso: Option<String>,
) -> Result<Vec<SaleSummaryDto>, String> {
    let conn = state.conn()?;
    let lim = limit.unwrap_or(50).clamp(1, 500);
    let include_arch = include_archive.unwrap_or(false);
    let date_filter = date_iso
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(10).collect::<String>());

    let mut where_parts: Vec<&str> = Vec::new();
    if !include_arch {
        where_parts.push("st.is_readonly_archive = 0");
    }
    if date_filter.is_some() {
        where_parts.push(
            "COALESCE(substr(datetime(st.sold_at, 'localtime'), 1, 10), substr(st.sold_at, 1, 10)) = ?1",
        );
    }
    let where_clause = if where_parts.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", where_parts.join(" AND "))
    };
    let (order_by, limit_placeholder) = if date_filter.is_some() {
        ("ORDER BY st.sold_at ASC, st.ticket_number ASC", "?2")
    } else {
        ("ORDER BY st.sold_at DESC", "?1")
    };

    let sql = format!(
        "SELECT
            st.id,
            st.ticket_number,
            st.sold_at,
            st.total_cents,
            COALESCE((SELECT SUM(quantity) FROM sales_ticket_items WHERE ticket_id = st.id), 0) AS item_count,
            st.is_readonly_archive
         FROM sales_tickets st
         {where_clause}
         {order_by}
         LIMIT {limit_placeholder}"
    );

    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<SaleSummaryDto> {
        let arch_int: i64 = r.get(5)?;
        Ok(SaleSummaryDto {
            ticket_id: r.get(0)?,
            folio: r.get(1)?,
            created_at: r.get(2)?,
            total_cents: r.get(3)?,
            item_count: r.get(4)?,
            is_readonly_archive: arch_int != 0,
        })
    };

    let mut out = Vec::new();
    if let Some(d) = date_filter {
        let rows = stmt.query_map(params![d, lim], map_row).map_err(|e| e.to_string())?;
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
    } else {
        let rows = stmt.query_map(params![lim], map_row).map_err(|e| e.to_string())?;
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
    }
    Ok(out)
}

pub fn get_sale_detail_headless(
    state: &AppState,
    ticket_id: String,
) -> Result<SaleDetailDto, String> {
    let conn = state.conn()?;
    let (id, folio, created_at, cashier_name, total_cents, arch_int): (
        String,
        String,
        String,
        String,
        i64,
        i64,
    ) = conn
        .query_row(
            "SELECT
                st.id,
                st.ticket_number,
                st.sold_at,
                COALESCE(c.display_name, ''),
                st.total_cents,
                st.is_readonly_archive
             FROM sales_tickets st
             LEFT JOIN cashiers c ON c.id = st.cashier_id
             WHERE st.id = ?1",
            params![ticket_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Sale '{ticket_id}' not found"))?;

    let mut item_stmt = conn
        .prepare(
            "SELECT
                COALESCE(product_id, ''),
                barcode_snapshot,
                product_name_snapshot,
                quantity,
                unit_price_cents,
                line_total_cents
             FROM sales_ticket_items
             WHERE ticket_id = ?1",
        )
        .map_err(|e| e.to_string())?;
    let item_rows = item_stmt
        .query_map(params![id], |r| {
            Ok(SaleDetailItemDto {
                product_id: r.get(0)?,
                barcode: r.get(1)?,
                name: r.get(2)?,
                qty: r.get(3)?,
                unit_price_cents: r.get(4)?,
                line_total_cents: r.get(5)?,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut items = Vec::new();
    for row in item_rows {
        items.push(row.map_err(|e| e.to_string())?);
    }

    let mut pay_stmt = conn
        .prepare(
            "SELECT payment_method, amount_cents, reference
             FROM sales_mixed_payments
             WHERE ticket_id = ?1",
        )
        .map_err(|e| e.to_string())?;
    let pay_rows = pay_stmt
        .query_map(params![id], |r| {
            Ok(PaymentInput {
                method: r.get(0)?,
                amount_cents: r.get(1)?,
                reference: r.get(2)?,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut payments = Vec::new();
    for row in pay_rows {
        payments.push(row.map_err(|e| e.to_string())?);
    }

    Ok(SaleDetailDto {
        ticket_id: id,
        folio,
        created_at,
        cashier_name,
        total_cents,
        is_readonly_archive: arch_int != 0,
        items,
        payments,
    })
}

pub fn reprint_last_receipt_headless(state: &AppState) -> Result<ReprintDto, String> {
    let cached = state
        .last_receipt
        .lock()
        .map_err(|_| "Receipt cache poisoned".to_string())?
        .clone();

    let Some((ticket_id, bytes)) = cached else {
        return Ok(ReprintDto {
            reprinted: false,
            ticket_id: None,
        });
    };

    let printer_cfg = {
        let conn = state.conn()?;
        load_printer_config(&conn)?
    };
    dispatch_bytes(&printer_cfg, &state.mock_printer, &bytes)?;

    Ok(ReprintDto {
        reprinted: true,
        ticket_id: Some(ticket_id),
    })
}

pub fn open_cash_drawer_headless(state: &AppState) -> Result<DrawerOpenedDto, String> {
    let printer_cfg = {
        let conn = state.conn()?;
        load_printer_config(&conn)?
    };
    if !printer_cfg.cash_drawer_enabled {
        return Ok(DrawerOpenedDto { opened: false });
    }
    let bytes = render_drawer_kick();
    dispatch_bytes(&printer_cfg, &state.mock_printer, &bytes)?;
    Ok(DrawerOpenedDto { opened: true })
}

#[tauri::command]
pub async fn create_sale(
    state: tauri::State<'_, AppState>,
    input: CreateSaleInput,
    cashier_nonce: Option<String>,
) -> Result<SaleReceiptDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "checkout").await?;
    create_sale_headless(&state, input)
}

#[tauri::command]
pub async fn list_sales_history(
    state: tauri::State<'_, AppState>,
    limit: Option<i64>,
    include_archive: Option<bool>,
    date_iso: Option<String>,
    cashier_nonce: Option<String>,
) -> Result<Vec<SaleSummaryDto>, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "history").await?;
    list_sales_history_headless(&state, limit, include_archive, date_iso)
}

#[tauri::command]
pub async fn get_sale_detail(
    state: tauri::State<'_, AppState>,
    ticket_id: String,
    cashier_nonce: Option<String>,
) -> Result<SaleDetailDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "history").await?;
    get_sale_detail_headless(&state, ticket_id)
}

#[tauri::command]
pub async fn reprint_last_receipt(
    state: tauri::State<'_, AppState>,
    cashier_nonce: Option<String>,
) -> Result<ReprintDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "history").await?;
    reprint_last_receipt_headless(&state)
}

#[tauri::command]
pub async fn open_cash_drawer(
    state: tauri::State<'_, AppState>,
    cashier_nonce: Option<String>,
) -> Result<DrawerOpenedDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "history").await?;
    open_cash_drawer_headless(&state)
}
