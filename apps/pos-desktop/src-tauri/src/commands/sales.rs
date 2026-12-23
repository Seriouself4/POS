use chrono::{Local, Utc};
use pos_core::escpos::{receipt_location, ReceiptDocument, ReceiptLineItem};
use pos_core::Money;
use rusqlite::{params, OptionalExtension};
use uuid::Uuid;

use crate::commands::{MAX_MONEY_CENTS, MAX_QTY};
use crate::db::{
    active_store_id, enqueue_outbox, ensure_default_cashier, get_setting, load_printer_config,
    next_folio, verify_supervisor_pin_db, AppState, CreateSaleInput, PaymentInput, ReprintDto,
    SaleDetailDto, SaleDetailItemDto, SaleReceiptDto, SaleReceiptItemDto, SaleSummaryDto,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscountPinVerifyDto {
    pub valid: bool,
    pub authorizer_name: Option<String>,
}

pub fn verify_discount_pin_headless(
    state: &AppState,
    pin: String,
) -> Result<DiscountPinVerifyDto, String> {
    let conn = state.conn()?;
    match verify_supervisor_pin_db(&conn, &pin)? {
        Some(name) => Ok(DiscountPinVerifyDto {
            valid: true,
            authorizer_name: Some(name),
        }),
        None => Ok(DiscountPinVerifyDto {
            valid: false,
            authorizer_name: None,
        }),
    }
}
use crate::hardware::{dispatch_bytes, render_receipt};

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AllocatedPaymentLeg {
    pub method: String,
    pub applied_cents: i64,
    pub tendered_cents: i64,
    pub change_cents: i64,
    pub reference: Option<String>,
}

pub(crate) fn validate_and_allocate_payment_legs(
    payments: &[PaymentInput],
    expected_total: i64,
    allow_credit_applied: bool,
) -> Result<Vec<AllocatedPaymentLeg>, String> {
    if payments.is_empty() {
        return Err("Payment must contain at least one leg".to_string());
    }
    if !(0..=MAX_MONEY_CENTS).contains(&expected_total) {
        return Err(format!(
            "Expected total must be between 0 and {MAX_MONEY_CENTS} cents"
        ));
    }

    struct RawLeg {
        method: &'static str,
        amount_cents: i64,
        tendered_cents: Option<i64>,
        reference: Option<String>,
    }

    let mut raw_legs = Vec::with_capacity(payments.len());
    let mut has_explicit_cash_tendered = false;
    let mut non_cash_sum: i64 = 0;
    let mut gross_sum: i64 = 0;

    for p in payments {
        let method = normalize_payment_method(&p.method)?;
        if method == "credit_applied" && !allow_credit_applied {
            return Err("Unsupported payment method: credit_applied".to_string());
        }
        if p.amount_cents <= 0 || p.amount_cents > MAX_MONEY_CENTS {
            return Err(format!(
                "Payment amount must be between 1 and {MAX_MONEY_CENTS} cents"
            ));
        }
        if let Some(t) = p.tendered_cents {
            if !(0..=MAX_MONEY_CENTS).contains(&t) {
                return Err(format!(
                    "Tendered amount must be between 0 and {MAX_MONEY_CENTS} cents"
                ));
            }
        }
        let reference = p
            .reference
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        if method == "cash" {
            if p.tendered_cents.is_some() {
                has_explicit_cash_tendered = true;
            }
        } else {
            if let Some(t) = p.tendered_cents {
                if t != p.amount_cents {
                    return Err(format!(
                        "Non-cash payment '{method}' tendered ({t}) must equal amount ({})",
                        p.amount_cents
                    ));
                }
            }
            non_cash_sum = non_cash_sum
                .checked_add(p.amount_cents)
                .ok_or_else(|| "Payment total overflow".to_string())?;
        }
        gross_sum = gross_sum
            .checked_add(p.amount_cents)
            .ok_or_else(|| "Payment total overflow".to_string())?;

        raw_legs.push(RawLeg {
            method,
            amount_cents: p.amount_cents,
            tendered_cents: p.tendered_cents,
            reference,
        });
    }

    if non_cash_sum > expected_total {
        return Err(format!(
            "Non-cash payments ({non_cash_sum}) exceed expected total ({expected_total})"
        ));
    }

    let mut out = Vec::with_capacity(raw_legs.len());
    if has_explicit_cash_tendered {
        let mut applied_sum: i64 = 0;
        for leg in raw_legs {
            let (applied_cents, tendered_cents, change_cents) = if leg.method == "cash" {
                let tendered = leg.tendered_cents.unwrap_or(leg.amount_cents);
                if tendered < leg.amount_cents {
                    return Err(format!(
                        "Cash tendered ({tendered}) is less than amount ({})",
                        leg.amount_cents
                    ));
                }
                let change = tendered
                    .checked_sub(leg.amount_cents)
                    .ok_or_else(|| "Change calculation overflow".to_string())?;
                (leg.amount_cents, tendered, change)
            } else {
                (leg.amount_cents, leg.amount_cents, 0)
            };
            applied_sum = applied_sum
                .checked_add(applied_cents)
                .ok_or_else(|| "Payment total overflow".to_string())?;
            out.push(AllocatedPaymentLeg {
                method: leg.method.to_string(),
                applied_cents,
                tendered_cents,
                change_cents,
                reference: leg.reference,
            });
        }
        if applied_sum != expected_total {
            return Err(format!(
                "Applied payment total ({applied_sum}) must equal expected total ({expected_total})"
            ));
        }
    } else {
        if gross_sum < expected_total {
            return Err(format!(
                "Insufficient payment: paid {gross_sum} cents < total {expected_total} cents"
            ));
        }
        let mut remaining_cash_needed = expected_total
            .checked_sub(non_cash_sum)
            .ok_or_else(|| "Payment calculation overflow".to_string())?;
        for leg in raw_legs {
            let (applied_cents, tendered_cents, change_cents) = if leg.method == "cash" {
                let applied = leg.amount_cents.min(remaining_cash_needed);
                if applied <= 0 {
                    return Err(
                        "Monto en efectivo excede el total en una línea innecesaria".to_string(),
                    );
                }
                remaining_cash_needed = remaining_cash_needed
                    .checked_sub(applied)
                    .ok_or_else(|| "Payment calculation overflow".to_string())?;
                let change = leg
                    .amount_cents
                    .checked_sub(applied)
                    .ok_or_else(|| "Change calculation overflow".to_string())?;
                (applied, leg.amount_cents, change)
            } else {
                (leg.amount_cents, leg.amount_cents, 0)
            };
            out.push(AllocatedPaymentLeg {
                method: leg.method.to_string(),
                applied_cents,
                tendered_cents,
                change_cents,
                reference: leg.reference,
            });
        }
        if remaining_cash_needed != 0 {
            return Err(format!(
                "Insufficient cash payment: missing {remaining_cash_needed} cents"
            ));
        }
    }

    Ok(out)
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

    let mut subtotal_total_cents: i64 = 0;
    let mut discount_total_cents: i64 = 0;
    let mut total_cents: i64 = 0;
    let mut requested_by_product = std::collections::BTreeMap::<String, i64>::new();
    for item in &input.items {
        if item.qty <= 0 || item.qty > MAX_QTY {
            return Err(format!("Item quantity must be between 1 and {MAX_QTY}"));
        }
        if item.unit_price_cents < 0 || item.unit_price_cents > MAX_MONEY_CENTS {
            return Err(format!(
                "Unit price must be between 0 and {MAX_MONEY_CENTS} cents"
            ));
        }
        let line_subtotal = item
            .qty
            .checked_mul(item.unit_price_cents)
            .ok_or_else(|| "Item line total overflow".to_string())?;
        if item.discount_cents < 0 || item.discount_cents > line_subtotal {
            return Err(
                "Item discount must be between 0 and the line subtotal".to_string(),
            );
        }
        let line_total = line_subtotal
            .checked_sub(item.discount_cents)
            .ok_or_else(|| "Item line total underflow".to_string())?;
        subtotal_total_cents = subtotal_total_cents
            .checked_add(line_subtotal)
            .ok_or_else(|| "Sale subtotal overflow".to_string())?;
        discount_total_cents = discount_total_cents
            .checked_add(item.discount_cents)
            .ok_or_else(|| "Sale discount overflow".to_string())?;
        total_cents = total_cents
            .checked_add(line_total)
            .ok_or_else(|| "Sale total overflow".to_string())?;
        let acc = requested_by_product
            .entry(item.product_id.clone())
            .or_default();
        *acc = acc
            .checked_add(item.qty)
            .ok_or_else(|| "Item quantity overflow".to_string())?;
    }

    let allocated_legs = validate_and_allocate_payment_legs(&input.payments, total_cents, true)?;
    let has_cash_payment = allocated_legs.iter().any(|l| l.method == "cash");
    let total_change = allocated_legs
        .iter()
        .try_fold(0i64, |acc, l| acc.checked_add(l.change_cents))
        .ok_or_else(|| "Change total overflow".to_string())?;
    let normalized_payments: Vec<PaymentInput> = allocated_legs
        .iter()
        .map(|l| PaymentInput {
            method: l.method.clone(),
            amount_cents: l.applied_cents,
            reference: l.reference.clone(),
            tendered_cents: Some(l.tendered_cents),
        })
        .collect();

    let (ticket_id, folio, created_at, date_label, receipt_items, store_name, printer_cfg) = {
        let mut conn = state.conn()?;
        let discount_authorized_by = if discount_total_cents > 0 {
            if let Some(session) = crate::cashier::current(&conn)?.filter(|s| s.account.is_admin()) {
                Some(session.account.username)
            } else {
                let pin = input
                    .discount_auth_pin
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        "Se requiere autorización de administrador o PIN para aplicar descuentos."
                            .to_string()
                    })?;
                let authorizer = verify_supervisor_pin_db(&conn, pin)?
                    .ok_or_else(|| "PIN de autorización de descuento inválido.".to_string())?;
                Some(authorizer)
            }
        } else {
            None
        };
        let store_id = active_store_id(&conn)?;
        let store_name =
            get_setting(&conn, "active_store_name")?.unwrap_or_else(|| "Tienda".to_string());
        let store_code: String = conn
            .query_row(
                "SELECT code FROM stores WHERE id = ?1",
                params![store_id],
                |r| r.get(0),
            )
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
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'completed', 0, ?8, ?8)",
            params![
                ticket_id,
                store_id,
                folio,
                cashier_id,
                subtotal_total_cents,
                discount_total_cents,
                total_cents,
                created_at
            ],
        )
        .map_err(|e| e.to_string())?;

        for (product_id, requested_qty) in &requested_by_product {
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
            let available_qty =
                crate::commands::catalog::query_available_qty(&tx, &store_id, product_id)?;
            if available_qty < *requested_qty {
                return Err(format!(
                    "Insufficient stock for '{}': available={}, requested={}",
                    product_name, available_qty, requested_qty
                ));
            }
        }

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

            let new_stock = current_stock
                .checked_sub(item.qty)
                .ok_or_else(|| "Stock quantity underflow".to_string())?;
            tx.execute(
                "INSERT INTO store_inventory (store_id, product_id, quantity, min_stock, updated_at)
                 VALUES (?1, ?2, ?3, 0, ?4)
                 ON CONFLICT(store_id, product_id) DO UPDATE SET
                   quantity = excluded.quantity,
                   updated_at = excluded.updated_at",
                params![store_id, item.product_id, new_stock, created_at],
            )
            .map_err(|e| e.to_string())?;

            let line_subtotal = item
                .qty
                .checked_mul(item.unit_price_cents)
                .ok_or_else(|| "Item line total overflow".to_string())?;
            let subtotal_cents = line_subtotal
                .checked_sub(item.discount_cents)
                .ok_or_else(|| "Item line total underflow".to_string())?;
            let line_id = format!("sitem-{}", Uuid::new_v4());
            tx.execute(
                "INSERT INTO sales_ticket_items (
                    id, ticket_id, product_id, barcode_snapshot, product_name_snapshot,
                    quantity, unit_price_cents, discount_cents, line_total_cents, used_wholesale
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0)",
                params![
                    line_id,
                    ticket_id,
                    item.product_id,
                    barcode,
                    product_name,
                    item.qty,
                    item.unit_price_cents,
                    item.discount_cents,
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

        for leg in &allocated_legs {
            let pay_id = format!("spay-{}", Uuid::new_v4());
            tx.execute(
                "INSERT INTO sales_mixed_payments (
                    id, ticket_id, payment_method, amount_cents, tendered_cents, change_cents, reference
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    pay_id,
                    ticket_id,
                    leg.method,
                    leg.applied_cents,
                    leg.tendered_cents,
                    leg.change_cents,
                    leg.reference
                ],
            )
            .map_err(|e| e.to_string())?;

            if leg.method == "cash" {
                let cm_id = format!("cm-{}", Uuid::new_v4());
                tx.execute(
                    "INSERT INTO cash_movements (id, store_id, movement_type, amount_cents, reason, cashier_id, created_at)
                     VALUES (?1, ?2, 'in', ?3, ?4, ?5, ?6)",
                    params![
                        cm_id,
                        store_id,
                        leg.applied_cents,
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
            "subtotalCents": subtotal_total_cents,
            "discountCents": discount_total_cents,
            "discountAuthorizedBy": discount_authorized_by,
            "totalCents": total_cents,
            "items": receipt_items,
            "payments": normalized_payments,
            "createdAt": created_at,
        });
        enqueue_outbox(
            &tx,
            &store_id,
            "sale",
            &ticket_id,
            "insert",
            &outbox_payload,
        )?;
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
        subtotal: Money::from_cents(subtotal_total_cents),
        discount: Money::from_cents(discount_total_cents),
        total: Money::from_cents(total_cents),
        payments: allocated_legs
            .iter()
            .map(|l| {
                (
                    receipt_payment_label(&l.method, l.reference.as_deref()),
                    Money::from_cents(l.tendered_cents),
                )
            })
            .collect(),
        change: Money::from_cents(total_change),
        extra_notes: Vec::new(),
    };

    let open_drawer = printer_cfg.cash_drawer_enabled && has_cash_payment;
    let bytes = render_receipt(&receipt_doc, &printer_cfg.receipt, open_drawer)?;
    if let Ok(mut guard) = state.last_receipt.lock() {
        *guard = Some((
            ticket_id.clone(),
            render_receipt(&receipt_doc, &printer_cfg.receipt, false)?,
        ));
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

    let mut where_parts = vec!["st.store_id = ?1"];
    if !include_arch {
        where_parts.push("st.is_readonly_archive = 0");
    }
    if date_filter.is_some() {
        where_parts.push(
            "COALESCE(substr(datetime(st.sold_at, 'localtime'), 1, 10), substr(st.sold_at, 1, 10)) = ?2",
        );
    }
    let where_clause = if where_parts.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", where_parts.join(" AND "))
    };
    let (order_by, limit_placeholder) = if date_filter.is_some() {
        ("ORDER BY st.sold_at ASC, st.ticket_number ASC", "?3")
    } else {
        ("ORDER BY st.sold_at DESC", "?2")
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
        let rows = stmt
            .query_map(params![active_store_id(&conn)?, d, lim], map_row)
            .map_err(|e| e.to_string())?;
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
    } else {
        let rows = stmt
            .query_map(params![active_store_id(&conn)?, lim], map_row)
            .map_err(|e| e.to_string())?;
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
             WHERE st.id = ?1 AND st.store_id = ?2",
            params![ticket_id, active_store_id(&conn)?],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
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
            "SELECT payment_method, amount_cents, reference, tendered_cents
             FROM sales_mixed_payments
             WHERE ticket_id = ?1",
        )
        .map_err(|e| e.to_string())?;
    let pay_rows = pay_stmt
        .query_map(params![id], |r| {
            let tendered_cents = r.get::<_, Option<i64>>(3)?.filter(|&t| t > 0);
            Ok(PaymentInput {
                method: r.get(0)?,
                amount_cents: r.get(1)?,
                reference: r.get(2)?,
                tendered_cents,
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

#[tauri::command]
pub async fn verify_discount_pin(
    state: tauri::State<'_, AppState>,
    pin: String,
    cashier_nonce: Option<String>,
) -> Result<DiscountPinVerifyDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "checkout").await?;
    verify_discount_pin_headless(&state, pin)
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
    let _lock = crate::cashier::authorize(&state, nonce, "reprint").await?;
    reprint_last_receipt_headless(&state)
}
