use chrono::{DateTime, TimeZone, Utc};
use pos_core::Money;
use rusqlite::Connection;
use sqlx::postgres::PgPoolOptions;
use sqlx::Row;
use tempfile::TempDir;
use uuid::Uuid;

use fdb_migrator::dedup::StoreProductRecord;
use fdb_migrator::epoch::{EpochSignals, SchemaEpoch};
use fdb_migrator::firebird::{
    LegacyCashMovement, LegacyCorte, LegacyDepartment, LegacyMixedPayment, LegacySalesTicket,
    LegacySalesTicketItem, StoreExtract,
};
use fdb_migrator::layaway_reconcile::{
    LegacyAbono, LegacyCreditTicket, LegacyCreditTicketItem, LegacyLayawayAccount,
};
use fdb_migrator::reconcile_store::{
    export_reconciled_seed, export_sqlite_from_pg, reconcile_store_extract, record_baseline,
    record_baseline_with_mappings,
};

fn ts(y: i32, m: u32, d: u32, h: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, d, h, 0, 0).unwrap()
}

fn prod_rec(
    store_code: &str,
    barcode: &str,
    name: &str,
    dept: Option<&str>,
    price_cents: i64,
    stock_qty: i64,
) -> StoreProductRecord {
    StoreProductRecord {
        legacy_id: None,
        size: None,
        color: None,
        store_code: store_code.to_string(),
        store_rank: 1,
        barcode: barcode.to_string(),
        name: name.to_string(),
        department_name: dept.map(ToString::to_string),
        cost_cents: Money::from_cents(price_cents / 2),
        price_cents: Money::from_cents(price_cents),
        wholesale_cents: Money::from_cents(price_cents * 9 / 10),
        tracks_inventory: true,
        stock_qty: Some(stock_qty),
        min_stock: 1,
        is_active: true,
        last_sold_at: Some(ts(2026, 12, 20, 12)),
        last_history_at: None,
        checked_at: None,
    }
}

#[tokio::test]
async fn staggered_catchup_reconcile_is_idempotent_and_preserves_master_and_store3() {
    let admin_url = match std::env::var("TEST_DATABASE_URL") {
        Ok(u) if !u.trim().is_empty() => u,
        _ => {
            eprintln!("skipping reconcile_store_tests: TEST_DATABASE_URL not set");
            return;
        }
    };

    let admin_pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&admin_url)
        .await
        .expect("connect to test postgres cluster");
    let db_name = format!("pos_reconcile_{}", Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin_pool)
        .await
        .unwrap();
    let (base, _) = admin_url.rsplit_once('/').unwrap();
    let test_pg_url = format!("{base}/{db_name}");

    let pg = PgPoolOptions::new()
        .max_connections(4)
        .connect(&test_pg_url)
        .await
        .unwrap();
    pos_core::db::postgres::apply_migrations(&pg).await.unwrap();

    let now = ts(2026, 12, 20, 10);
    let master_id = Uuid::new_v4();
    let store2_id = Uuid::new_v4();
    let store3_id = Uuid::new_v4();
    for (id, code, name, role, token_hash) in [
        (master_id, "master", "Blanco", "master", "hash-master"),
        (store2_id, "store2", "Roja", "satellite", "hash-store2"),
        (store3_id, "store3", "Azul", "satellite", "hash-store3"),
    ] {
        sqlx::query(
            "INSERT INTO stores (id, code, name, role, api_token_hash, is_active, created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, TRUE, $6, $6)",
        )
        .bind(id)
        .bind(code)
        .bind(name)
        .bind(role)
        .bind(token_hash)
        .bind(now)
        .execute(&pg)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO app_settings (store_id, key, value_json, updated_at)
             VALUES ($1, 'archive_revision', '1'::jsonb, $2)",
        )
        .bind(id)
        .bind(now)
        .execute(&pg)
        .await
        .unwrap();
    }

    let dept_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO departments (id, name, origin_type, updated_at)
         VALUES ($1, 'BLUSAS', 'manufactured', $2)",
    )
    .bind(dept_id)
    .bind(now)
    .execute(&pg)
    .await
    .unwrap();

    let existing_prod_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO products (
            id, barcode, name, department_id, origin_type, cost_cents, price_cents,
            wholesale_cents, wholesale_min_qty, tracks_inventory, min_stock,
            price_updated_at, price_updated_by_store_id, is_active, created_at, updated_at
         ) VALUES ($1, 'EXIST-1', 'Nombre Master', $2, NULL, 10000, 20000, 18000, 1, TRUE, 1, $3, $4, TRUE, $3, $3)",
    )
    .bind(existing_prod_id)
    .bind(dept_id)
    .bind(now)
    .bind(master_id)
    .execute(&pg)
    .await
    .unwrap();

    // Seed initial inventory for store2 and store3.
    for (sid, qty) in [(master_id, 10i64), (store2_id, 5i64), (store3_id, 8i64)] {
        sqlx::query(
            "INSERT INTO store_inventory (store_id, product_id, quantity, min_stock, updated_at)
             VALUES ($1, $2, $3, 1, $4)",
        )
        .bind(sid)
        .bind(existing_prod_id)
        .bind(qty)
        .bind(now)
        .execute(&pg)
        .await
        .unwrap();
    }

    // Seed a remote ticket and layaway for store3 that must remain untouched.
    let s3_ticket_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO sales_tickets (id, store_id, ticket_number, subtotal_cents, discount_cents, total_cents, status, is_readonly_archive, sold_at, created_at)
         VALUES ($1, $2, 'S3-1', 20000, 0, 20000, 'completed', TRUE, $3, $3)",
    )
    .bind(s3_ticket_id)
    .bind(store3_id)
    .bind(now)
    .execute(&pg)
    .await
    .unwrap();

    let s3_layaway_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO layaways (id, store_id, client_id, client_name_snapshot, ticket_number, status, total_cents, paid_cents, remaining_cents, stock_already_deducted, opened_at, is_readonly_archive, updated_at)
         VALUES ($1, $2, NULL, 'Cliente Azul', 'LEG-99', 'open', 20000, 5000, 15000, TRUE, $3, TRUE, $3)",
    )
    .bind(s3_layaway_id)
    .bind(store3_id)
    .bind(now)
    .execute(&pg)
    .await
    .unwrap();

    // Build store2 catch-up extract:
    // - Reviewed aliases merge with EXIST-1, with signed counts 3 + 2 - 7 = -2.
    // - Brand-new barcode NEW-1 in new dept CALZADO
    // - Gap sales ticket and layaway referencing those source aliases
    // - Gap corte + cash movement
    // - Open layaway account with abono
    let extract = StoreExtract {
        store_code: "store2".into(),
        store_rank: 1,
        store_name: "Roja".into(),
        epoch: SchemaEpoch::V2xActive,
        epoch_signals: EpochSignals::default(),
        departments: vec![LegacyDepartment {
            legacy_id: 2,
            name: "CALZADO".into(),
            is_active: true,
        }],
        products: vec![
            prod_rec(
                "store2",
                "EXIST-1",
                "Nombre Viejo Store2",
                Some("BLUSAS"),
                15000,
                3,
            ),
            prod_rec("store2", "OLD-A", "Variante A", None, 15000, 2),
            prod_rec("store2", "OLD-B", "Variante B", None, 15000, -7),
            prod_rec("store2", "NEW-1", "Tenis Nuevo", Some("CALZADO"), 35000, 4),
        ],
        layaway_accounts: vec![LegacyLayawayAccount {
            store_code: "store2".into(),
            legacy_client_id: 501,
            full_name: "Maria Perez".into(),
            phone: Some("5551234567".into()),
            address: None,
            notes: None,
            authoritative_balance_raw: 130.0,
            open_credit_tickets: vec![LegacyCreditTicket {
                ticket_id: 77,
                folio: "L-77".into(),
                sold_at: ts(2026, 12, 19, 11),
                credit_amount_cents: Money::from_cents(20000),
                items: vec![LegacyCreditTicketItem {
                    barcode: "OLD-A".into(),
                    product_name: "Nombre Viejo Store2".into(),
                    quantity: 1,
                    unit_price_cents: Money::from_cents(20000),
                    line_total_cents: Money::from_cents(20000),
                }],
            }],
            abonos: vec![LegacyAbono {
                abono_id: 901,
                amount_cents: Money::from_cents(7000),
                paid_at: ts(2026, 12, 20, 11),
                reference: Some("cash".into()),
            }],
        }],
        sales_tickets: vec![LegacySalesTicket {
            legacy_ticket_id: 100,
            ticket_number: "S2-100".into(),
            subtotal_cents: Money::from_cents(20000),
            discount_cents: Money::from_cents(0),
            total_cents: Money::from_cents(20000),
            status: "completed".into(),
            sold_at: ts(2026, 12, 20, 12),
            items: vec![LegacySalesTicketItem {
                barcode: "OLD-B".into(),
                product_name: "Nombre Viejo Store2".into(),
                quantity: 1,
                unit_price_cents: Money::from_cents(20000),
                discount_cents: Money::from_cents(0),
                line_total_cents: Money::from_cents(20000),
                used_wholesale: false,
            }],
            returned_items: vec![],
            payments: vec![LegacyMixedPayment {
                payment_method: "cash".into(),
                amount_cents: Money::from_cents(20000),
                tendered_cents: Money::from_cents(20000),
                change_cents: Money::from_cents(0),
                reference: None,
            }],
        }],
        cortes: vec![LegacyCorte {
            legacy_corte_id: 10,
            opened_at: ts(2026, 12, 20, 9),
            closed_at: Some(ts(2026, 12, 20, 19)),
            opening_cash_cents: Money::from_cents(10000),
            cash_sales_cents: Money::from_cents(20000),
            card_sales_cents: Money::from_cents(0),
            other_sales_cents: Money::from_cents(0),
            layaway_payments_cents: Money::from_cents(7000),
            cash_in_cents: Money::from_cents(0),
            cash_out_cents: Money::from_cents(0),
            expected_cash_cents: Money::from_cents(37000),
            counted_cash_cents: Money::from_cents(37000),
            difference_cents: Money::from_cents(0),
            notes: None,
        }],
        cash_movements: vec![LegacyCashMovement {
            legacy_movement_id: 20,
            legacy_corte_id: Some(10),
            movement_type: "layaway_payment".into(),
            amount_cents: Money::from_cents(7000),
            reason: "Abono Maria".into(),
            created_at: ts(2026, 12, 20, 11),
        }],
        returned_abonos: vec![],
    };

    // Refuse master without allow_master.
    let mut master_extract = extract.clone();
    master_extract.store_code = "master".into();
    assert!(
        reconcile_store_extract(&pg, &master_extract, true, "final", None)
            .await
            .is_err()
    );

    let mut baseline = extract.clone();
    baseline.sales_tickets.clear();
    baseline.cortes.clear();
    baseline.cash_movements.clear();
    let mut tx = pg.begin().await.unwrap();
    let mappings = std::collections::BTreeMap::from([
        ("OLD-A", existing_prod_id),
        ("OLD-B", existing_prod_id),
    ]);
    record_baseline_with_mappings(
        &mut tx, store2_id, &baseline, "initial", &mappings, &mappings,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    // Dry-run must roll back all writes.
    let dry = reconcile_store_extract(&pg, &extract, true, "final", None)
        .await
        .unwrap();
    assert!(dry.dry_run);
    assert_eq!(dry.products_inserted, 1);
    assert_eq!(dry.sales_tickets_inserted, 1);
    let mut partial = extract.clone();
    partial.products[1].stock_qty = None;
    partial.products[1].tracks_inventory = false;
    assert!(
        reconcile_store_extract(&pg, &partial, true, "partial", None)
            .await
            .unwrap_err()
            .to_string()
            .contains("missing baseline stock")
    );
    let new_prod_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM products WHERE barcode = 'NEW-1'")
            .fetch_one(&pg)
            .await
            .unwrap();
    assert_eq!(new_prod_count, 0);

    assert!(
        reconcile_store_extract(&pg, &extract, false, "changed", Some(&dry.approval))
            .await
            .is_err()
    );
    let mut incomplete = extract.clone();
    incomplete.cortes[0].closed_at = None;
    assert!(
        reconcile_store_extract(&pg, &incomplete, true, "unfinished", None)
            .await
            .is_err()
    );
    let mut unbalanced = extract.clone();
    unbalanced.sales_tickets[0].payments.clear();
    assert!(
        reconcile_store_extract(&pg, &unbalanced, true, "missing-payments", None)
            .await
            .is_err()
    );
    let mut missing_lines = extract.clone();
    missing_lines.sales_tickets[0].items[0].line_total_cents = Money::from_cents(19999);
    assert!(
        reconcile_store_extract(&pg, &missing_lines, true, "short-lines", None)
            .await
            .unwrap_err()
            .to_string()
            .contains("line variance")
    );
    let mut invalid_close = extract.clone();
    invalid_close.cortes[0].opened_at = ts(2026, 12, 20, 20);
    assert!(
        reconcile_store_extract(&pg, &invalid_close, true, "backwards", None)
            .await
            .unwrap_err()
            .to_string()
            .contains("inconsistent corte")
    );
    // (a) Balanced gap ticket with returned_items is rejected.
    let mut returned_gap_ticket = extract.clone();
    returned_gap_ticket.sales_tickets[0]
        .returned_items
        .push(LegacySalesTicketItem {
            barcode: "EXIST-1".into(),
            product_name: "Nombre Viejo Store2".into(),
            quantity: 1,
            unit_price_cents: Money::from_cents(20000),
            discount_cents: Money::ZERO,
            line_total_cents: Money::from_cents(20000),
            used_wholesale: false,
        });
    assert!(
        reconcile_store_extract(&pg, &returned_gap_ticket, true, "gap-returned-item", None)
            .await
            .unwrap_err()
            .to_string()
            .contains("returned/refunded items")
    );
    // (c) Gap returned abono is rejected.
    let mut gap_returned_abono = extract.clone();
    gap_returned_abono.returned_abonos.push(LegacyAbono {
        abono_id: 999,
        amount_cents: Money::from_cents(5000),
        paid_at: ts(2026, 12, 20, 12),
        reference: Some("cash".into()),
    });
    assert!(
        reconcile_store_extract(&pg, &gap_returned_abono, true, "gap-returned-abono", None)
            .await
            .unwrap_err()
            .to_string()
            .contains("returned or refunded abono")
    );
    // (d) Negative or refund-type gap cash movement is rejected.
    let mut neg_movement = extract.clone();
    neg_movement.cash_movements.push(LegacyCashMovement {
        legacy_movement_id: 21,
        legacy_corte_id: Some(10),
        movement_type: "out".into(),
        amount_cents: Money::from_cents(-500),
        reason: "Devolucion".into(),
        created_at: ts(2026, 12, 20, 12),
    });
    assert!(
        reconcile_store_extract(&pg, &neg_movement, true, "gap-neg-movement", None)
            .await
            .unwrap_err()
            .to_string()
            .contains("non-positive amount or refund/unknown type")
    );
    let mut refund_type_movement = extract.clone();
    refund_type_movement
        .cash_movements
        .push(LegacyCashMovement {
            legacy_movement_id: 22,
            legacy_corte_id: Some(10),
            movement_type: "unknown:d".into(),
            amount_cents: Money::from_cents(500),
            reason: "Devolucion".into(),
            created_at: ts(2026, 12, 20, 12),
        });
    assert!(reconcile_store_extract(
        &pg,
        &refund_type_movement,
        true,
        "gap-refund-type-movement",
        None
    )
    .await
    .unwrap_err()
    .to_string()
    .contains("non-positive amount or refund/unknown type"));

    // First real run.
    let run1 = reconcile_store_extract(&pg, &extract, false, "final", Some(&dry.approval))
        .await
        .unwrap();
    assert_eq!(run1.departments_inserted, 1);
    assert_eq!(run1.products_inserted, 1);
    assert_eq!(run1.sales_tickets_inserted, 1);
    assert_eq!(run1.cortes_inserted, 1);
    assert_eq!(run1.cash_movements_inserted, 1);
    assert_eq!(run1.inventory_updated, 2);
    assert_eq!(run1.inventory_movements_inserted, 2);
    assert_eq!(run1.clients_replaced, 1);
    assert_eq!(run1.layaways_replaced, 1);
    assert_eq!(run1.archive_revision, 2);
    assert_eq!(run1.stock_deltas["EXIST-1"], -7);
    let stock: i64 = sqlx::query_scalar(
        "SELECT quantity FROM store_inventory WHERE store_id=$1 AND product_id=$2",
    )
    .bind(store2_id)
    .bind(existing_prod_id)
    .fetch_one(&pg)
    .await
    .unwrap();
    assert_eq!(stock, -2);
    for table in ["sales_ticket_items", "layaway_items"] {
        let id: Uuid = sqlx::query_scalar(&format!(
            "SELECT product_id FROM {table} WHERE barcode_snapshot IN ('OLD-A','OLD-B')"
        ))
        .fetch_one(&pg)
        .await
        .unwrap();
        assert_eq!(id, existing_prod_id);
    }

    // Verify Master product name & price NOT overwritten.
    let row = sqlx::query("SELECT name, price_cents FROM products WHERE barcode = 'EXIST-1'")
        .fetch_one(&pg)
        .await
        .unwrap();
    assert_eq!(row.get::<String, _>("name"), "Nombre Master");
    assert_eq!(row.get::<i64, _>("price_cents"), 20000);

    // Verify api_token_hash untouched on all stores.
    for (code, expected_hash) in [
        ("master", "hash-master"),
        ("store2", "hash-store2"),
        ("store3", "hash-store3"),
    ] {
        let h: String = sqlx::query_scalar("SELECT api_token_hash FROM stores WHERE code = $1")
            .bind(code)
            .fetch_one(&pg)
            .await
            .unwrap();
        assert_eq!(h, expected_hash);
    }

    // Verify store3 inventory & ticket & layaway untouched.
    let s3_qty: i64 = sqlx::query_scalar(
        "SELECT quantity FROM store_inventory WHERE store_id = $1 AND product_id = $2",
    )
    .bind(store3_id)
    .bind(existing_prod_id)
    .fetch_one(&pg)
    .await
    .unwrap();
    assert_eq!(s3_qty, 8);

    // Second real run (idempotency).
    let run2 = reconcile_store_extract(&pg, &extract, false, "final", Some(&dry.approval))
        .await
        .unwrap();
    assert_eq!(run2.departments_inserted, 0);
    assert_eq!(run2.products_inserted, 0);
    assert_eq!(run2.sales_tickets_inserted, 0);
    assert_eq!(run2.cortes_inserted, 0);
    assert_eq!(run2.cash_movements_inserted, 0);
    assert_eq!(run2.inventory_updated, 0);
    assert_eq!(run2.inventory_movements_inserted, 0);
    assert_eq!(run2.clients_replaced, 0);
    assert_eq!(run2.layaways_replaced, 0);
    assert_eq!(run2.archive_revision, 2);

    assert!(run2.resumed);
    assert!(run2.resumed);
    assert_eq!(run1.gap, run2.gap);
    let mut altered_stock = extract.clone();
    altered_stock.products[0].stock_qty = Some(400);
    assert!(
        reconcile_store_extract(&pg, &altered_stock, true, "final", None)
            .await
            .unwrap_err()
            .to_string()
            .contains("inconsistent")
    );
    let mut missing_stock = extract.clone();
    missing_stock.products.pop();
    assert!(
        reconcile_store_extract(&pg, &missing_stock, true, "short-stock", None)
            .await
            .unwrap_err()
            .to_string()
            .contains("missing baseline stock")
    );
    let mut changed = extract.clone();
    changed.sales_tickets[0].items[0].quantity += 1;
    assert!(
        reconcile_store_extract(&pg, &changed, true, "changed", None)
            .await
            .is_err()
    );
    // (b) Historical baseline ticket gaining a returned item is rejected.
    let mut retroactive_return = extract.clone();
    retroactive_return.sales_tickets[0]
        .returned_items
        .push(LegacySalesTicketItem {
            barcode: "EXIST-1".into(),
            product_name: "Nombre Viejo Store2".into(),
            quantity: -1,
            unit_price_cents: Money::from_cents(20000),
            discount_cents: Money::ZERO,
            line_total_cents: Money::from_cents(-20000),
            used_wholesale: false,
        });
    assert!(
        reconcile_store_extract(&pg, &retroactive_return, true, "retroactive-return", None)
            .await
            .unwrap_err()
            .to_string()
            .contains("removed or changed ticket")
    );
    let mut truncated = extract.clone();
    truncated.sales_tickets.clear();
    assert!(
        reconcile_store_extract(&pg, &truncated, true, "truncated", None)
            .await
            .is_err()
    );
    let mut overlap = extract.clone();
    // Cleanup and an older satellite can spell the same department differently.
    overlap.departments[0].name = "Calzado".into();
    let mut same_day = extract.sales_tickets[0].clone();
    same_day.legacy_ticket_id += 1;
    let mut card = same_day.payments[0].clone();
    same_day.payments[0].amount_cents = Money::from_cents(8000);
    card.amount_cents = Money::from_cents(12000);
    card.payment_method = "card".into();
    same_day.payments.push(card);
    overlap.sales_tickets.push(same_day);
    let repeated = reconcile_store_extract(&pg, &overlap, true, "overlap", None)
        .await
        .unwrap();
    assert_eq!(repeated.sales_tickets_inserted, 1);
    assert_eq!(repeated.departments_inserted, 0);
    assert_eq!(repeated.inventory_updated, 0);
    assert_eq!(
        serde_json::to_value(&repeated.gap).unwrap()["2026-12-20"]["cents"],
        20000
    );
    // The other branch has no missing days. Its exact initial file is still
    // subject to a final review and the seed is invalidated by later stock changes.
    let store4_id = Uuid::new_v4();
    sqlx::query("INSERT INTO stores (id, code, name, role, api_token_hash, is_active, created_at, updated_at)
        VALUES ($1,'store4','Verde','satellite','hash-store4',TRUE,$2,$2)")
        .bind(store4_id).bind(now).execute(&pg).await.unwrap();
    let mut zero = baseline.clone();
    zero.store_code = "store4".into();
    zero.products.clear();
    zero.departments.clear();
    zero.layaway_accounts.clear();
    zero.cortes = extract.cortes.clone();
    zero.cortes[0].cash_sales_cents = Money::ZERO;
    zero.cortes[0].layaway_payments_cents = Money::ZERO;
    zero.cortes[0].expected_cash_cents = zero.cortes[0].opening_cash_cents;
    zero.cortes[0].counted_cash_cents = zero.cortes[0].opening_cash_cents;
    // Closing a corte after the baseline changes an archived record.
    let mut open = zero.clone();
    open.cortes[0].closed_at = None;
    let mut tx = pg.begin().await.unwrap();
    record_baseline(&mut tx, store4_id, &open, "open")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(reconcile_store_extract(&pg, &zero, true, "closed", None)
        .await
        .unwrap_err()
        .to_string()
        .contains("removed or changed corte 10"));

    // OLD-A was merged in store2. Store4 inherited its scan alias only.
    let mut tx = pg.begin().await.unwrap();
    sqlx::query("DELETE FROM legacy_cutover WHERE store_id=$1")
        .bind(store4_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    record_baseline_with_mappings(
        &mut tx,
        store4_id,
        &zero,
        "zero",
        &Default::default(),
        &mappings,
    )
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO cortes (id,store_id,opened_at,closed_at,opening_cash_cents,
        expected_cash_cents,counted_cash_cents,is_readonly_archive)
        VALUES ($1,$2,$3,$4,10000,10000,10000,TRUE)",
    )
    .bind(Uuid::new_v5(&Uuid::NAMESPACE_DNS, b"corte:store4:10"))
    .bind(store4_id)
    .bind(zero.cortes[0].opened_at)
    .bind(zero.cortes[0].closed_at)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let mut collision = zero.clone();
    collision
        .products
        .push(prod_rec("store4", "OLD-A", "Nuevo", None, 100, 1));
    assert!(
        reconcile_store_extract(&pg, &collision, true, "collision", None)
            .await
            .unwrap_err()
            .to_string()
            .contains("barcode OLD-A conflicts with a reviewed scan alias")
    );

    // Earlier receipts predate both reviewed mapping fields.
    sqlx::query(
        "UPDATE legacy_cutover SET evidence=evidence-'product_map'-'scan_aliases' WHERE store_id=$1",
    )
    .bind(store4_id)
    .execute(&pg)
    .await
    .unwrap();
    assert!(reconcile_store_extract(&pg, &zero, true, "final", None)
        .await
        .is_err());
    let zero_preview = reconcile_store_extract(&pg, &zero, true, "zero", None)
        .await
        .unwrap();
    let zero_apply =
        reconcile_store_extract(&pg, &zero, false, "zero", Some(&zero_preview.approval))
            .await
            .unwrap();
    assert_eq!(zero_apply.sales_tickets_inserted, 0);
    assert!(!zero_apply.resumed);
    let enrollment = TempDir::new().unwrap();
    assert!(
        export_reconciled_seed(&pg, &zero_preview, enrollment.path(), None)
            .await
            .is_err()
    );
    // An in-flight sale on Blanco allocates its sequence before the transaction
    // commits. The exported ticket and sync cursor must both include that sale.
    let mut writer = pg.begin().await.unwrap();
    let master_ticket = Uuid::new_v4();
    sqlx::query("INSERT INTO sales_tickets (id, store_id, ticket_number, subtotal_cents, total_cents, sold_at)
        VALUES ($1,$2,'BLANCO-1',500,500,$3)")
        .bind(master_ticket).bind(master_id).bind(now).execute(&mut *writer).await.unwrap();
    let seq: i64 = sqlx::query_scalar(
        "INSERT INTO sync_events
        (event_id,origin_store_id,origin_role,event_type,payload_json,occurred_at)
        VALUES ($1,$2,'master','SaleCompleted','{}',$3) RETURNING server_seq",
    )
    .bind(Uuid::new_v4())
    .bind(master_id)
    .bind(now)
    .fetch_one(&mut *writer)
    .await
    .unwrap();
    let publish = export_reconciled_seed(&pg, &zero_apply, enrollment.path(), None);
    let commit_sale = async {
        for _ in 0..100 {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pg_locks WHERE relation='sync_events'::regclass
                    AND mode='ShareLock' AND NOT granted)",
            )
            .fetch_one(&pg)
            .await
            .unwrap();
            if waiting {
                writer.commit().await.unwrap();
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("seed failed to wait for in-flight sale");
    };
    let (published, ()) = tokio::join!(publish, commit_sale);
    let seed = published.unwrap();
    {
        let db = Connection::open(&seed).unwrap();
        let cursor: String = db
            .query_row(
                "SELECT value FROM sync_state WHERE key=?1",
                [format!("last_pulled_seq:{store4_id}")],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cursor, seq.to_string());
        let total: i64 = db
            .query_row(
                "SELECT total_cents FROM sales_tickets WHERE id=?1",
                [master_ticket.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(total, 500);
    }
    let digest: String =
        sqlx::query_scalar("SELECT seed_sha256 FROM legacy_cutover WHERE store_id=$1")
            .bind(store4_id)
            .fetch_one(&pg)
            .await
            .unwrap();
    assert_eq!(
        digest,
        pos_core::crypto::sha256_hex(&std::fs::read(&seed).unwrap())
    );
    let retry = reconcile_store_extract(&pg, &zero, false, "zero", Some(&zero_preview.approval))
        .await
        .unwrap();
    assert_eq!(
        export_reconciled_seed(&pg, &retry, enrollment.path(), None)
            .await
            .unwrap(),
        seed
    );
    std::fs::write(&seed, b"corrupt").unwrap();
    assert!(export_reconciled_seed(&pg, &retry, enrollment.path(), None)
        .await
        .is_err());
    let mut refreshed = zero.clone();
    refreshed
        .products
        .push(prod_rec("store4", "EXIST-1", "Nombre", None, 20000, 2));
    let fresh_preview = reconcile_store_extract(&pg, &refreshed, true, "fresh", None)
        .await
        .unwrap();
    let fresh = reconcile_store_extract(
        &pg,
        &refreshed,
        false,
        "fresh",
        Some(&fresh_preview.approval),
    )
    .await
    .unwrap();
    assert!(fresh.archive_revision > zero_apply.archive_revision);
    let digest: Option<String> =
        sqlx::query_scalar("SELECT seed_sha256 FROM legacy_cutover WHERE store_id=$1")
            .bind(store4_id)
            .fetch_one(&pg)
            .await
            .unwrap();
    assert!(digest.is_none());
    assert!(export_reconciled_seed(&pg, &retry, enrollment.path(), None)
        .await
        .is_err());
    export_reconciled_seed(&pg, &fresh, enrollment.path(), None)
        .await
        .unwrap();
    assert!(reconcile_store_extract(&pg, &zero, true, "zero", None)
        .await
        .is_err());
    sqlx::query("UPDATE legacy_cutover SET status='live' WHERE store_id=$1")
        .bind(store2_id)
        .execute(&pg)
        .await
        .unwrap();
    assert!(reconcile_store_extract(&pg, &extract, true, "final", None)
        .await
        .is_err());

    // Re-export SQLite and verify sync_token preservation + FK check + remote isolation.
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("pos-store2.db");
    {
        let conn = Connection::open(&db_path).unwrap();
        pos_core::db::sqlite::apply_migrations(&conn).unwrap();
        conn.execute(
            "INSERT INTO stores (id, code, name, role, is_active, created_at, updated_at) VALUES (?1, 'store2', 'Roja', 'satellite', 1, ?2, ?2)",
            [store2_id.to_string(), now.to_rfc3339()],
        ).unwrap();
        conn.execute(
            "INSERT INTO app_settings (store_id, key, value_json, updated_at) VALUES (?1, 'sync_token', '\"keep-me-token\"', ?2)",
            [store2_id.to_string(), now.to_rfc3339()],
        ).unwrap();
    }

    let exported = export_sqlite_from_pg(&pg, "store2", tmp.path(), Some("https://master.ts.net"))
        .await
        .unwrap();
    assert_eq!(exported, db_path);

    let conn = Connection::open(&exported).unwrap();
    let fk_err: i64 = conn
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(fk_err, 0);
    let alias_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM legacy_scan_aliases WHERE product_id=?1 AND barcode IN ('OLD-A','OLD-B')",
            [existing_prod_id.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(alias_count, 2);

    let preserved_tok: String = conn
        .query_row(
            "SELECT value_json FROM app_settings WHERE key = 'sync_token'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(preserved_tok, "\"keep-me-token\"");

    let rev_val: String = conn
        .query_row(
            "SELECT value FROM sync_state WHERE key = ?1",
            [format!("archive_rev:{store2_id}")],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rev_val, "2");

    let s3_remote_client: Option<String> = conn
        .query_row(
            "SELECT client_id FROM layaways WHERE id = ?1",
            [s3_layaway_id.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(s3_remote_client.is_none());

    let s3_remote_readonly: i64 = conn
        .query_row(
            "SELECT is_readonly_archive FROM sales_tickets WHERE id = ?1",
            [s3_ticket_id.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(s3_remote_readonly, 1);

    drop(pg);
    let _ = sqlx::query(&format!("DROP DATABASE {db_name}"))
        .execute(&admin_pool)
        .await;
}
