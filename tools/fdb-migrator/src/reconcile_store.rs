//! Staggered store catch-up reconciliation (`reconcile-store`).
//!
//! Reconciles a satellite store's legacy Firebird `.FDB` extract into an already-seeded
//! PostgreSQL master database without overwriting Master catalog records or other stores'
//! data, and optionally re-exports an atomic `pos-<store_code>.db` SQLite snapshot.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

mod cutover;
use crate::firebird::{extract_store, StoreExtract};
use crate::layaway_reconcile::{reconcile_layaways, LayawayAction};
use crate::loader::{deterministic_uuid, normalize_movement_type, normalize_payment_method};
pub use cutover::{record_baseline, record_baseline_with_mappings};

/// CLI / library options for `reconcile-store`.
#[derive(Debug, Clone)]
pub struct ReconcileStoreOptions {
    pub store_code: String,
    pub fdb: PathBuf,
    pub source_file: Option<PathBuf>,
    pub postgres_url: String,
    pub export_sqlite_dir: Option<PathBuf>,
    pub server_url: Option<String>,
    pub dry_run: bool,
    pub approval: Option<String>,
}

/// Summary metrics produced by `reconcile_store_extract` and `run_reconcile_store`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReconcileReport {
    pub store_code: String,
    pub store_id: Uuid,
    pub dry_run: bool,
    pub resumed: bool,
    pub approval: String,
    pub last_corte: Option<i64>,
    pub baseline_sha256: String,
    pub source_sha256: String,
    pub previous_ticket: Option<i64>,
    pub previous_corte: Option<i64>,
    pub baseline: cutover::Daily,
    pub daily: cutover::Daily,
    pub gap: cutover::Daily,
    pub stock_deltas: std::collections::BTreeMap<String, i64>,
    pub new_barcodes: Vec<String>,
    pub paid_layaways: usize,
    pub departments_inserted: usize,
    pub products_inserted: usize,
    pub stub_products_created: usize,
    pub sales_tickets_inserted: usize,
    pub cortes_inserted: usize,
    pub cash_movements_inserted: usize,
    pub inventory_updated: usize,
    pub inventory_movements_inserted: usize,
    pub clients_replaced: usize,
    pub layaways_replaced: usize,
    pub archive_revision: i64,
    pub sqlite_path: Option<PathBuf>,
}

/// Run full `reconcile-store` workflow: validate store in PG, extract `.FDB` read-only,
/// reconcile in a PG transaction (rolled back on `dry_run`), and optionally re-export SQLite.
pub async fn run_reconcile_store(opts: &ReconcileStoreOptions) -> Result<ReconcileReport> {
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&opts.postgres_url)
        .await
        .with_context(|| "connecting to PostgreSQL for reconcile-store")?;

    let row = sqlx::query("SELECT id, name, role FROM stores WHERE code = $1")
        .bind(&opts.store_code)
        .fetch_optional(&pool)
        .await
        .context("querying target store in PostgreSQL")?;
    let Some(row) = row else {
        bail!(
            "store '{}' not found in PostgreSQL `stores` table",
            opts.store_code
        );
    };
    let store_name: String = row.get("name");
    let store_role: String = row.get("role");
    if store_role == "master" {
        bail!(
            "refusing to reconcile store '{}' with role='master'",
            opts.store_code
        );
    }

    let work = tempfile::tempdir()?;
    // Keep the format of the hashed copy so extraction restores a backup exactly once.
    let source = work
        .path()
        .join(if crate::firebird::is_firebird_backup(&opts.fdb) {
            "final.fbk"
        } else {
            "final.fdb"
        });
    fs::copy(&opts.fdb, &source)?;
    let raw_hash = crate::loader::sha256_file(&source)?;
    let hash = if let Some(path) = &opts.source_file {
        crate::loader::sha256_file(path)?
    } else {
        raw_hash.clone()
    };
    let extracted = extract_store(&source, &opts.store_code, 1, Some(&store_name))
        .with_context(|| format!("extracting Firebird store '{}'", opts.fdb.display()))?;

    let mut report = reconcile_store_extract(
        &pool,
        &extracted,
        opts.dry_run,
        &hash,
        opts.approval.as_deref(),
    )
    .await?;

    if !opts.dry_run {
        if let Some(ref out_dir) = opts.export_sqlite_dir {
            let sqlite_path =
                export_reconciled_seed(&pool, &report, out_dir, opts.server_url.as_deref()).await?;
            report.sqlite_path = Some(sqlite_path);
        }
    }

    Ok(report)
}

/// Reconcile a single `StoreExtract` into PostgreSQL inside a single transaction.
///
/// Existing Master `products` (names, prices, department, origin) are never overwritten.
/// Other stores' rows and `stores.api_token_hash` are never modified.
/// When `dry_run` is true, the transaction is rolled back after computing the diff.
pub async fn reconcile_store_extract(
    pool: &PgPool,
    extracted: &StoreExtract,
    dry_run: bool,
    source_sha256: &str,
    approval: Option<&str>,
) -> Result<ReconcileReport> {
    let mut tx: Transaction<'_, Postgres> = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE")
        .execute(&mut *tx)
        .await?;
    let now = Utc::now();

    let store_row = sqlx::query("SELECT id, name, role FROM stores WHERE code = $1")
        .bind(&extracted.store_code)
        .fetch_optional(&mut *tx)
        .await
        .context("looking up store by code")?;
    let Some(store_row) = store_row else {
        bail!(
            "store '{}' not found in PostgreSQL `stores` table",
            extracted.store_code
        );
    };
    let target_store_id: Uuid = store_row.get("id");
    let store_role: String = store_row.get("role");
    if store_role == "master" {
        bail!(
            "refusing to reconcile store '{}' with role='master'",
            extracted.store_code
        );
    }

    let mut report = ReconcileReport {
        store_code: extracted.store_code.clone(),
        store_id: target_store_id,
        dry_run,
        ..Default::default()
    };

    let Some(receipt) =
        cutover::prepare(&mut tx, extracted, &mut report, source_sha256, approval).await?
    else {
        tx.rollback().await?;
        return Ok(report);
    };
    // Older baselines used the source barcode directly for every product.
    let product_map: HashMap<String, Uuid> = receipt
        .get("product_map")
        .map(|value| serde_json::from_value(value.clone()))
        .transpose()?
        .unwrap_or_default();
    // A merged barcode can be scannable in every store even though only
    // the original store reviewed its stock mapping. Reserve it for scans.
    let scan_aliases = &receipt["scan_aliases"];
    let check_new_barcode = |barcode: &str| -> Result<()> {
        anyhow::ensure!(
            scan_aliases.get(barcode).is_none(),
            "barcode {barcode} conflicts with a reviewed scan alias: review required"
        );
        Ok(())
    };

    // Cleanup may have changed capitalization. The normalized ID can already
    // exist even when the case-sensitive name is new.
    let mut dept_names: Vec<String> = Vec::new();
    let mut seen_dept_lower: HashSet<String> = HashSet::new();
    for d in &extracted.departments {
        let trimmed = d.name.trim();
        if !trimmed.is_empty() && seen_dept_lower.insert(trimmed.to_lowercase()) {
            dept_names.push(trimmed.to_string());
        }
    }
    for p in &extracted.products {
        if let Some(ref raw) = p.department_name {
            let trimmed = raw.trim();
            if !trimmed.is_empty() && seen_dept_lower.insert(trimmed.to_lowercase()) {
                dept_names.push(trimmed.to_string());
            }
        }
    }

    for name in &dept_names {
        let origin = if pos_core::catalog_normalize::CANONICAL_CATEGORIES.contains(&name.as_str()) {
            pos_core::catalog_normalize::default_origin_for_category(name)
        } else {
            pos_core::catalog_normalize::classify_category_and_origin("", Some(name)).1
        };
        let dept_id = deterministic_uuid("department", &name.to_lowercase());
        let res = sqlx::query(
            "INSERT INTO departments (id, name, origin_type, updated_at, deleted_at)
             VALUES ($1, $2, $3, $4, NULL)
             ON CONFLICT DO NOTHING",
        )
        .bind(dept_id)
        .bind(name)
        .bind(origin.as_str())
        .bind(now)
        .execute(&mut *tx)
        .await?;
        report.departments_inserted += res.rows_affected() as usize;
    }

    // Load current department map (case-insensitive) for linking brand-new products.
    let dept_rows = sqlx::query("SELECT id, name, origin_type FROM departments")
        .fetch_all(&mut *tx)
        .await?;
    let mut dept_by_lower: HashMap<String, (Uuid, String)> =
        HashMap::with_capacity(dept_rows.len());
    for r in dept_rows {
        let id: Uuid = r.get("id");
        let name: String = r.get("name");
        let origin_type: String = r.get("origin_type");
        dept_by_lower.insert(name.trim().to_lowercase(), (id, origin_type));
    }

    // 2. Insert ONLY brand-new products (never overwrite existing Master rows).
    for p in &extracted.products {
        let barcode = p.barcode.trim();
        if barcode.is_empty() || product_map.contains_key(barcode) {
            continue;
        }
        check_new_barcode(barcode)?;
        let prod_id = deterministic_uuid("product", barcode);
        let dept_info = p
            .department_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|s| dept_by_lower.get(&s.to_lowercase()));
        let department_id = dept_info.map(|(id, _)| *id);
        let prod_origin = pos_core::catalog_normalize::classify_category_and_origin(
            &p.name,
            p.department_name.as_deref(),
        )
        .1
        .as_str();
        let origin_type = if dept_info.map(|(_, o)| o.as_str()) == Some(prod_origin) {
            None
        } else {
            Some(prod_origin.to_string())
        };
        let min_stock = p.min_stock.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        let price_updated_at = p.checked_at.or(p.last_sold_at).unwrap_or(now);

        let res = sqlx::query(
            "INSERT INTO products (
                id, barcode, name, department_id, origin_type, cost_cents, price_cents,
                wholesale_cents, wholesale_min_qty, tracks_inventory, min_stock,
                price_updated_at, price_updated_by_store_id, is_active, created_at,
                updated_at, size, color
             ) VALUES (
                $1, $2, $3, $4, $5, $6, $7,
                $8, 1, $9, $10,
                $11, $12, $13, $14,
                $14, $15, $16
             )
             ON CONFLICT (barcode) DO NOTHING",
        )
        .bind(prod_id)
        .bind(barcode)
        .bind(&p.name)
        .bind(department_id)
        .bind(&origin_type)
        .bind(p.cost_cents.cents())
        .bind(p.price_cents.cents())
        .bind(p.wholesale_cents.cents())
        .bind(p.tracks_inventory)
        .bind(min_stock)
        .bind(price_updated_at)
        .bind(target_store_id)
        .bind(p.is_active)
        .bind(now)
        .bind(&p.size)
        .bind(&p.color)
        .execute(&mut *tx)
        .await?;
        if res.rows_affected() > 0 {
            report.new_barcodes.push(barcode.to_owned());
            report.products_inserted += 1;
        }
    }

    // Load barcode -> product_id map from PG (source of truth for existing & newly inserted).
    let prod_rows = sqlx::query("SELECT id, barcode, min_stock FROM products")
        .fetch_all(&mut *tx)
        .await?;
    let mut barcode_to_product_id: HashMap<String, Uuid> = HashMap::with_capacity(prod_rows.len());
    let mut catalog = HashMap::with_capacity(prod_rows.len());
    for r in prod_rows {
        let id: Uuid = r.get("id");
        let barcode: String = r.get("barcode");
        catalog.insert(id, (barcode.clone(), r.get::<i32, _>("min_stock")));
        barcode_to_product_id.insert(barcode, id);
    }
    for (barcode, id) in product_map {
        anyhow::ensure!(
            catalog.contains_key(&id),
            "missing reviewed product for {barcode}"
        );
        barcode_to_product_id.insert(barcode, id);
    }

    // Helper closure to resolve a product barcode or create an inactive stub product.
    let mut stubs_to_create: Vec<(Uuid, String, String, i64)> = Vec::new();
    let mut resolve_or_queue_stub =
        |raw_barcode: &str, name: &str, unit_price_cents: i64| -> (Uuid, String) {
            let trimmed = raw_barcode.trim();
            let barcode = if trimmed.is_empty() {
                "UNKNOWN".to_string()
            } else {
                trimmed.to_string()
            };
            if let Some(&id) = barcode_to_product_id.get(&barcode) {
                return (id, barcode);
            }
            let id = deterministic_uuid(
                "product_stub",
                &format!("{}:{barcode}", extracted.store_code),
            );
            let stub_name = if name.trim().is_empty() {
                format!("Producto archivado ({barcode})")
            } else {
                name.trim().to_string()
            };
            barcode_to_product_id.insert(barcode.clone(), id);
            stubs_to_create.push((id, barcode.clone(), stub_name, unit_price_cents.max(0)));
            (id, barcode)
        };

    // Pre-collect resolved items for sales tickets and layaways so stubs are inserted before FKs.
    let mut resolved_sales_items: Vec<Vec<(Uuid, String)>> =
        Vec::with_capacity(extracted.sales_tickets.len());
    for t in &extracted.sales_tickets {
        let mut items = Vec::with_capacity(t.items.len());
        for item in &t.items {
            items.push(resolve_or_queue_stub(
                &item.barcode,
                &item.product_name,
                item.unit_price_cents.cents(),
            ));
        }
        resolved_sales_items.push(items);
    }

    let layaway_out = reconcile_layaways(&extracted.layaway_accounts, now, None);
    let active_layaways: Vec<_> = layaway_out
        .active_layaways
        .into_iter()
        .filter(|l| l.action != LayawayAction::WriteOff)
        .collect();

    let mut resolved_layaway_items: Vec<Vec<(Uuid, String)>> =
        Vec::with_capacity(active_layaways.len());
    for l in &active_layaways {
        let mut items = Vec::with_capacity(l.items.len());
        for item in &l.items {
            items.push(resolve_or_queue_stub(
                &item.barcode,
                &item.product_name,
                item.unit_price_cents.cents(),
            ));
        }
        resolved_layaway_items.push(items);
    }

    for (id, barcode, name, price_cents) in stubs_to_create {
        check_new_barcode(&barcode)?;
        let res = sqlx::query(
            "INSERT INTO products (
                id, barcode, name, department_id, origin_type, cost_cents, price_cents,
                wholesale_cents, wholesale_min_qty, tracks_inventory, min_stock,
                price_updated_at, price_updated_by_store_id, is_active, created_at, updated_at
             ) VALUES (
                $1, $2, $3, NULL, NULL, 0, $4,
                $4, 1, FALSE, 0,
                $5, $6, FALSE, $5, $5
             )
             ON CONFLICT (barcode) DO NOTHING",
        )
        .bind(id)
        .bind(&barcode)
        .bind(&name)
        .bind(price_cents)
        .bind(now)
        .bind(target_store_id)
        .execute(&mut *tx)
        .await?;
        if res.rows_affected() > 0 {
            report.stub_products_created += 1;
        } else {
            // Another row already owned this barcode (shouldn't happen given map load, stay safe).
            let existing_id: Uuid =
                sqlx::query_scalar("SELECT id FROM products WHERE barcode = $1")
                    .bind(&barcode)
                    .fetch_one(&mut *tx)
                    .await?;
            barcode_to_product_id.insert(barcode, existing_id);
        }
    }

    // 3. Append gap sales_tickets / sales_ticket_items / sales_mixed_payments.
    let existing_ticket_rows =
        sqlx::query("SELECT id, ticket_number FROM sales_tickets WHERE store_id = $1")
            .bind(target_store_id)
            .fetch_all(&mut *tx)
            .await?;
    let mut existing_ticket_ids: HashSet<Uuid> = HashSet::with_capacity(existing_ticket_rows.len());
    let mut seen_ticket_numbers: HashSet<String> =
        HashSet::with_capacity(existing_ticket_rows.len());
    for r in existing_ticket_rows {
        existing_ticket_ids.insert(r.get("id"));
        seen_ticket_numbers.insert(r.get("ticket_number"));
    }

    for (t_idx, t) in extracted.sales_tickets.iter().enumerate() {
        let tkey = format!("{}:{}", extracted.store_code, t.legacy_ticket_id);
        let ticket_id = deterministic_uuid("sales_ticket", &tkey);
        if existing_ticket_ids.contains(&ticket_id) {
            continue;
        }

        let mut ticket_number = t.ticket_number.clone();
        if !seen_ticket_numbers.insert(ticket_number.clone()) {
            ticket_number = format!("{}-{}", t.ticket_number, t.legacy_ticket_id);
            while !seen_ticket_numbers.insert(ticket_number.clone()) {
                ticket_number.push_str(&format!("-{}", t.legacy_ticket_id));
            }
        }
        let status = if t.status.eq_ignore_ascii_case("voided") {
            "voided"
        } else {
            "completed"
        };

        let res = sqlx::query(
            "INSERT INTO sales_tickets (
                id, store_id, ticket_number, cashier_id, subtotal_cents, discount_cents,
                total_cents, status, is_readonly_archive, sold_at, created_at
             ) VALUES ($1, $2, $3, NULL, $4, $5, $6, $7, TRUE, $8, $8)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(ticket_id)
        .bind(target_store_id)
        .bind(&ticket_number)
        .bind(t.subtotal_cents.cents())
        .bind(t.discount_cents.cents())
        .bind(t.total_cents.cents())
        .bind(status)
        .bind(t.sold_at)
        .execute(&mut *tx)
        .await?;

        if res.rows_affected() == 0 {
            continue;
        }
        existing_ticket_ids.insert(ticket_id);
        report.sales_tickets_inserted += 1;

        for (item_idx, item) in t.items.iter().enumerate() {
            let (product_id, ref barcode_snapshot) = resolved_sales_items[t_idx][item_idx];
            let item_id = deterministic_uuid("sales_ticket_item", &format!("{tkey}:{item_idx}"));
            sqlx::query(
                "INSERT INTO sales_ticket_items (
                    id, ticket_id, product_id, barcode_snapshot, product_name_snapshot,
                    quantity, unit_price_cents, discount_cents, line_total_cents, used_wholesale
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
                 ON CONFLICT (id) DO NOTHING",
            )
            .bind(item_id)
            .bind(ticket_id)
            .bind(product_id)
            .bind(barcode_snapshot)
            .bind(&item.product_name)
            .bind(item.quantity.max(1))
            .bind(item.unit_price_cents.cents())
            .bind(item.discount_cents.cents())
            .bind(item.line_total_cents.cents())
            .bind(item.used_wholesale)
            .execute(&mut *tx)
            .await?;
        }

        for (pm_idx, pm) in t.payments.iter().enumerate() {
            let pm_id = deterministic_uuid("sales_mixed_payment", &format!("{tkey}:{pm_idx}"));
            sqlx::query(
                "INSERT INTO sales_mixed_payments (
                    id, ticket_id, payment_method, amount_cents, tendered_cents, change_cents, reference
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7)
                 ON CONFLICT (id) DO NOTHING",
            )
            .bind(pm_id)
            .bind(ticket_id)
            .bind(normalize_payment_method(&pm.payment_method))
            .bind(pm.amount_cents.cents())
            .bind(pm.tendered_cents.cents())
            .bind(pm.change_cents.cents())
            .bind(&pm.reference)
            .execute(&mut *tx)
            .await?;
        }
    }

    // 4. Append gap cortes and cash_movements.
    let mut corte_id_by_legacy: HashMap<i64, Uuid> = HashMap::new();
    for c in &extracted.cortes {
        let cid = deterministic_uuid(
            "corte",
            &format!("{}:{}", extracted.store_code, c.legacy_corte_id),
        );
        corte_id_by_legacy.insert(c.legacy_corte_id, cid);
        let res = sqlx::query(
            "INSERT INTO cortes (
                id, store_id, cashier_id, opened_at, closed_at, opening_cash_cents,
                cash_sales_cents, card_sales_cents, other_sales_cents, layaway_payments_cents,
                cash_in_cents, cash_out_cents, expected_cash_cents, counted_cash_cents,
                difference_cents, is_readonly_archive, notes
             ) VALUES (
                $1, $2, NULL, $3, $4, $5,
                $6, $7, $8, $9,
                $10, $11, $12, $13,
                $14, TRUE, $15
             )
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(cid)
        .bind(target_store_id)
        .bind(c.opened_at)
        .bind(c.closed_at)
        .bind(c.opening_cash_cents.cents())
        .bind(c.cash_sales_cents.cents())
        .bind(c.card_sales_cents.cents())
        .bind(c.other_sales_cents.cents())
        .bind(c.layaway_payments_cents.cents())
        .bind(c.cash_in_cents.cents())
        .bind(c.cash_out_cents.cents())
        .bind(c.expected_cash_cents.cents())
        .bind(c.counted_cash_cents.cents())
        .bind(c.difference_cents.cents())
        .bind(&c.notes)
        .execute(&mut *tx)
        .await?;
        report.cortes_inserted += res.rows_affected() as usize;
    }

    for m in &extracted.cash_movements {
        let mid = deterministic_uuid(
            "cash_movement",
            &format!("{}:{}", extracted.store_code, m.legacy_movement_id),
        );
        let corte_id = m
            .legacy_corte_id
            .and_then(|legacy_cid| corte_id_by_legacy.get(&legacy_cid).copied());
        let reason = if m.reason.trim().is_empty() {
            "(migrated)".to_string()
        } else {
            m.reason.trim().to_string()
        };
        let res = sqlx::query(
            "INSERT INTO cash_movements (
                id, store_id, corte_id, movement_type, amount_cents, reason, cashier_id, created_at
             ) VALUES ($1, $2, $3, $4, $5, $6, NULL, $7)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(mid)
        .bind(target_store_id)
        .bind(corte_id)
        .bind(normalize_movement_type(&m.movement_type))
        .bind(m.amount_cents.cents().max(0))
        .bind(&reason)
        .bind(m.created_at)
        .execute(&mut *tx)
        .await?;
        report.cash_movements_inserted += res.rows_affected() as usize;
    }

    // 5. Diff & upsert store_inventory + insert inventory_movements on delta != 0.
    let inv_rows = sqlx::query(
        "SELECT product_id, quantity, min_stock FROM store_inventory WHERE store_id = $1",
    )
    .bind(target_store_id)
    .fetch_all(&mut *tx)
    .await?;
    let mut existing_inv: HashMap<Uuid, (i64, i32)> = HashMap::with_capacity(inv_rows.len());
    for r in inv_rows {
        existing_inv.insert(r.get("product_id"), (r.get("quantity"), r.get("min_stock")));
    }

    // A reviewed merge can contribute multiple signed counts to one shop SKU.
    let mut quantities = HashMap::new();
    let mut unknown = HashSet::new();
    for p in &extracted.products {
        let barcode = p.barcode.trim();
        let product_id = *barcode_to_product_id
            .get(barcode)
            .with_context(|| format!("unresolved inventory barcode {barcode}"))?;
        let Some(new_qty) = p.stock_qty else {
            unknown.insert(product_id);
            continue;
        };
        let (target, default_min) = &catalog[&product_id];
        let (total, min_stock) = quantities.entry(product_id).or_insert((0i64, *default_min));
        *total = total
            .checked_add(new_qty)
            .context("inventory quantity overflow")?;
        if barcode == target {
            *min_stock = p.min_stock.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        }
    }
    for (product_id, (new_qty, min_stock)) in quantities {
        let barcode = &catalog[&product_id].0;
        anyhow::ensure!(
            !unknown.contains(&product_id),
            "partial stock for {barcode}"
        );
        let old_opt = existing_inv.get(&product_id).copied();
        if old_opt == Some((new_qty, min_stock)) {
            continue;
        }
        let old_qty = old_opt.map(|(quantity, _)| quantity).unwrap_or(0);
        let delta = new_qty
            .checked_sub(old_qty)
            .context("inventory delta overflow")?;
        report.stock_deltas.insert(barcode.to_owned(), delta);

        sqlx::query(
            "INSERT INTO store_inventory (store_id, product_id, quantity, min_stock, updated_at)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (store_id, product_id) DO UPDATE
             SET quantity = EXCLUDED.quantity,
                 min_stock = EXCLUDED.min_stock,
                 updated_at = EXCLUDED.updated_at",
        )
        .bind(target_store_id)
        .bind(product_id)
        .bind(new_qty)
        .bind(min_stock)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        existing_inv.insert(product_id, (new_qty, min_stock));
        report.inventory_updated += 1;

        if delta != 0 {
            let mv_id = Uuid::new_v4();
            let ev_id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO inventory_movements (
                    id, event_id, store_id, product_id, delta, reason, reference_id,
                    authorized_by_store_id, cashier_id, created_at
                 ) VALUES ($1, $2, $3, $4, $5, 'master_adjustment', NULL, $6, NULL, $7)",
            )
            .bind(mv_id)
            .bind(ev_id)
            .bind(target_store_id)
            .bind(product_id)
            .bind(delta)
            .bind(target_store_id)
            .bind(now)
            .execute(&mut *tx)
            .await?;
            report.inventory_movements_inserted += 1;
        }
    }

    // 6. Replace layaway_payments / layaway_items / layaways / clients strictly WHERE store_id = target.
    sqlx::query("DELETE FROM layaway_payments WHERE store_id = $1")
        .bind(target_store_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "DELETE FROM layaway_items WHERE layaway_id IN (SELECT id FROM layaways WHERE store_id = $1)",
    )
    .bind(target_store_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM layaways WHERE store_id = $1")
        .bind(target_store_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM clients WHERE store_id = $1")
        .bind(target_store_id)
        .execute(&mut *tx)
        .await?;

    for (l_idx, l) in active_layaways.iter().enumerate() {
        let key = format!("{}:{}", extracted.store_code, l.legacy_client_id);
        let client_id = deterministic_uuid("client", &key);
        sqlx::query(
            "INSERT INTO clients (id, store_id, full_name, phone, address, notes, created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(client_id)
        .bind(target_store_id)
        .bind(&l.full_name)
        .bind(&l.phone)
        .bind(&l.address)
        .bind(&l.notes)
        .bind(l.opened_at)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        report.clients_replaced += 1;

        let layaway_id = deterministic_uuid("layaway", &key);
        let status = if l.remaining_cents.cents() <= 0 {
            "paid"
        } else {
            "open"
        };
        let paid_at = (status == "paid").then_some(now);
        report.paid_layaways += usize::from(status == "paid");
        sqlx::query(
            "INSERT INTO layaways (
                id, store_id, client_id, client_name_snapshot, ticket_number, status,
                total_cents, paid_cents, remaining_cents, stock_already_deducted,
                cashier_id, opened_at, paid_at, is_readonly_archive, updated_at
             ) VALUES (
                $1, $2, $3, $4, $5, $6,
                $7, $8, $9, TRUE,
                NULL, $10, $11, TRUE, $12
             )",
        )
        .bind(layaway_id)
        .bind(target_store_id)
        .bind(client_id)
        .bind(&l.full_name)
        .bind(format!("LEG-{}", l.legacy_client_id))
        .bind(status)
        .bind(l.total_cents.cents())
        .bind(l.paid_cents.cents())
        .bind(l.remaining_cents.cents())
        .bind(l.opened_at)
        .bind(paid_at)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        report.layaways_replaced += 1;

        for (item_idx, item) in l.items.iter().enumerate() {
            let (product_id, ref barcode_snapshot) = resolved_layaway_items[l_idx][item_idx];
            let item_id = deterministic_uuid("layaway_item", &format!("{key}:{item_idx}"));
            sqlx::query(
                "INSERT INTO layaway_items (
                    id, layaway_id, product_id, barcode_snapshot, product_name_snapshot,
                    quantity, unit_price_cents, line_total_cents
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            )
            .bind(item_id)
            .bind(layaway_id)
            .bind(product_id)
            .bind(barcode_snapshot)
            .bind(&item.product_name)
            .bind(item.quantity.max(1))
            .bind(item.unit_price_cents.cents())
            .bind(item.line_total_cents.cents())
            .execute(&mut *tx)
            .await?;
        }

        for (ab_idx, abono) in l.abonos.iter().enumerate() {
            if abono.amount_cents.cents() <= 0 {
                continue;
            }
            let payment_id = deterministic_uuid(
                "layaway_payment",
                &format!("{key}:{}:{ab_idx}", abono.abono_id),
            );
            let method = abono
                .reference
                .as_deref()
                .map(normalize_payment_method)
                .unwrap_or_else(|| "cash".to_string());
            sqlx::query(
                "INSERT INTO layaway_payments (
                    id, layaway_id, store_id, amount_cents, payment_method, reference, cashier_id, paid_at
                 ) VALUES ($1, $2, $3, $4, $5, $6, NULL, $7)",
            )
            .bind(payment_id)
            .bind(layaway_id)
            .bind(target_store_id)
            .bind(abono.amount_cents.cents())
            .bind(method)
            .bind(format!("abono:{}", abono.abono_id))
            .bind(abono.paid_at)
            .execute(&mut *tx)
            .await?;
        }
    }

    // 7. Bump app_settings (target_store_id, 'archive_revision') as JSON integer.
    let current_rev: Option<serde_json::Value> = sqlx::query_scalar(
        "SELECT value_json FROM app_settings WHERE store_id = $1 AND key = 'archive_revision'",
    )
    .bind(target_store_id)
    .fetch_optional(&mut *tx)
    .await?;
    let next_rev = current_rev
        .and_then(|v| v.as_i64())
        .unwrap_or(0)
        .saturating_add(1);
    report.archive_revision = next_rev;

    sqlx::query(
        "INSERT INTO app_settings (store_id, key, value_json, updated_at)
         VALUES ($1, 'archive_revision', $2, $3)
         ON CONFLICT (store_id, key) DO UPDATE
         SET value_json = EXCLUDED.value_json,
             updated_at = EXCLUDED.updated_at",
    )
    .bind(target_store_id)
    .bind(serde_json::json!(next_rev))
    .bind(now)
    .execute(&mut *tx)
    .await?;

    // 8. Touch stores.last_sync_at and updated_at (NEVER touch api_token_hash).
    sqlx::query("UPDATE stores SET last_sync_at = $2, updated_at = $2 WHERE id = $1")
        .bind(target_store_id)
        .bind(now)
        .execute(&mut *tx)
        .await?;

    cutover::verify_pg(&mut tx, target_store_id, &report.daily).await?;
    sqlx::query("UPDATE legacy_cutover SET status='reconciled',seed_sha256=NULL,revision=$2,evidence=$3 WHERE store_id=$1")
      .bind(target_store_id).bind(next_rev).bind(receipt).execute(&mut *tx).await?;
    if dry_run {
        tx.rollback().await?;
    } else {
        tx.commit().await?;
    }

    Ok(report)
}

/// Atomically export a per-store SQLite snapshot from PostgreSQL to `out_dir/pos-<store_code>.db`.
/// Preserves any existing `sync_token` found in the target SQLite file's `app_settings`.
pub async fn export_sqlite_from_pg(
    pool: &PgPool,
    store_code: &str,
    out_dir: &Path,
    server_url: Option<&str>,
) -> Result<PathBuf> {
    export_sqlite_from_pg_with_credentials(pool, store_code, out_dir, server_url, None).await
}

/// Atomically export a per-store SQLite snapshot from PostgreSQL, overriding `sync_token`
/// when `sync_token` is `Some` and non-empty (otherwise preserving any existing token).
pub async fn export_sqlite_from_pg_with_credentials(
    pool: &PgPool,
    store_code: &str,
    out_dir: &Path,
    server_url: Option<&str>,
    sync_token: Option<&str>,
) -> Result<PathBuf> {
    export_checked(pool, store_code, out_dir, server_url, None, sync_token).await
}

/// Publish or resume only the revision locked by a committed branch receipt.
pub async fn export_reconciled_seed(
    pool: &PgPool,
    report: &ReconcileReport,
    out_dir: &Path,
    server_url: Option<&str>,
) -> Result<PathBuf> {
    anyhow::ensure!(!report.dry_run, "preview cannot publish an enrollment seed");
    export_checked(
        pool,
        &report.store_code,
        &out_dir.join(report.archive_revision.to_string()),
        server_url,
        Some(report),
        None,
    )
    .await
}

async fn export_checked(
    pool: &PgPool,
    store_code: &str,
    out_dir: &Path,
    server_url: Option<&str>,
    report: Option<&ReconcileReport>,
    sync_token: Option<&str>,
) -> Result<PathBuf> {
    let mut snapshot = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *snapshot)
        .await?;
    // A writer can allocate a sequence before it commits. Drain earlier inserts
    // before taking the first repeatable-read snapshot, then release the table
    // lock before locking the receipt or copying data. The outer snapshot keeps
    // the watermark and all subsequent table reads at that same point in time.
    let mut barrier = sqlx::Acquire::begin(&mut snapshot).await?;
    sqlx::query("LOCK TABLE sync_events IN SHARE MODE")
        .execute(&mut *barrier)
        .await?;
    let max_seq: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(server_seq), 0) FROM sync_events")
        .fetch_one(&mut *barrier)
        .await?;
    barrier.rollback().await?;

    if let Some(r) = report {
        let locked = sqlx::query(
            "SELECT seed_sha256 FROM legacy_cutover c
             JOIN stores s ON s.id=c.store_id
             WHERE c.store_id=$1 AND c.revision=$2 AND c.status='reconciled'
                AND c.evidence->>'approval'=$3 AND s.code=$4 FOR UPDATE OF c",
        )
        .bind(r.store_id)
        .bind(r.archive_revision)
        .bind(&r.approval)
        .bind(store_code)
        .fetch_optional(&mut *snapshot)
        .await?;
        let row = locked.context("stale receipt or live branch")?;
        if let Some(digest) = row.get::<Option<String>, _>("seed_sha256") {
            let path = out_dir.join(format!("pos-{store_code}.db"));
            anyhow::ensure!(
                crate::loader::sha256_file(&path)? == digest,
                "published seed digest mismatch"
            );
            return Ok(path);
        }
        cutover::verify_pg(&mut snapshot, r.store_id, &r.daily).await?;
    }
    fs::create_dir_all(out_dir)
        .with_context(|| format!("creating export dir {}", out_dir.display()))?;
    let final_path = out_dir.join(format!("pos-{store_code}.db"));
    let tmp_path = out_dir.join(format!("pos-{store_code}.db.tmp"));

    // Preserve existing sync_token (and server_url fallback) if final_path already exists.
    let mut preserved_sync_token: Option<String> = None;
    let mut preserved_server_url: Option<String> = None;
    if report.is_none() && final_path.exists() {
        if let Ok(existing_conn) = Connection::open(&final_path) {
            if let Ok(Some(raw)) = existing_conn
                .query_row(
                    "SELECT value_json FROM app_settings WHERE key = 'sync_token' LIMIT 1",
                    [],
                    |r| r.get::<_, String>(0),
                )
                .optional()
            {
                preserved_sync_token = serde_json::from_str::<String>(&raw).ok();
            }
            if let Ok(Some(raw)) = existing_conn
                .query_row(
                    "SELECT value_json FROM app_settings WHERE key = 'server_url' LIMIT 1",
                    [],
                    |r| r.get::<_, String>(0),
                )
                .optional()
            {
                preserved_server_url = serde_json::from_str::<String>(&raw).ok();
            }
        }
    }

    let now = Utc::now();
    let now_str = now.to_rfc3339();

    let store_rows = sqlx::query(
        "SELECT id, code, name, role, public_key_hex, is_active, last_sync_at, created_at, updated_at
         FROM stores ORDER BY code",
    )
    .fetch_all(&mut *snapshot)
    .await?;
    let target_row = store_rows
        .iter()
        .find(|r| r.get::<String, _>("code") == store_code)
        .with_context(|| format!("store '{store_code}' not found in PostgreSQL `stores`"))?;
    let target_store_id: Uuid = target_row.get("id");
    let scan_aliases: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT evidence->'scan_aliases' FROM legacy_cutover WHERE store_id=$1")
            .bind(target_store_id)
            .fetch_optional(&mut *snapshot)
            .await?
            .flatten();
    let target_store_name: String = target_row.get("name");
    let target_store_role: String = target_row.get("role");

    let dept_rows =
        sqlx::query("SELECT id, name, origin_type, updated_at, deleted_at FROM departments")
            .fetch_all(&mut *snapshot)
            .await?;
    let group_rows = sqlx::query(
        "SELECT id, name, department_id, brand, base_description, updated_at FROM product_groups",
    )
    .fetch_all(&mut *snapshot)
    .await?;
    let product_rows = sqlx::query(
        "SELECT id, barcode, sku, name, department_id, group_id, size, color, cost_cents,
                price_cents, wholesale_cents, wholesale_min_qty, tracks_inventory, min_stock,
                price_updated_at, price_updated_by_store_id, is_active, created_at, updated_at,
                origin_type, label_text
         FROM products",
    )
    .fetch_all(&mut *snapshot)
    .await?;
    let promo_rows = sqlx::query(
        "SELECT id, name, promo_type, discount_bps, discount_cents, department_id, product_id,
                min_qty, starts_at, ends_at, is_active, updated_at
         FROM promotions",
    )
    .fetch_all(&mut *snapshot)
    .await?;
    let cashier_rows = sqlx::query(
        "SELECT id, username, password_hash, grants, enabled, version FROM cashier_accounts",
    )
    .fetch_all(&mut *snapshot)
    .await?;
    let inv_rows = sqlx::query(
        "SELECT store_id, product_id, quantity, min_stock, updated_at FROM store_inventory",
    )
    .fetch_all(&mut *snapshot)
    .await?;
    let inv_mv_rows = sqlx::query(
        "SELECT id, event_id, store_id, product_id, delta, reason, reference_id,
                authorized_by_store_id, created_at
         FROM inventory_movements WHERE store_id = $1",
    )
    .bind(target_store_id)
    .fetch_all(&mut *snapshot)
    .await?;
    let client_rows = sqlx::query(
        "SELECT id, store_id, full_name, phone, address, notes, created_at, updated_at
         FROM clients WHERE store_id = $1",
    )
    .bind(target_store_id)
    .fetch_all(&mut *snapshot)
    .await?;
    let layaway_rows = sqlx::query(
        "SELECT id, store_id, client_id, client_name_snapshot, ticket_number, status,
                total_cents, paid_cents, remaining_cents, stock_already_deducted,
                opened_at, paid_at, is_readonly_archive, updated_at,
                closed_reason, closed_at, closed_by_cashier_id, closed_by_name,
                closed_stock_effect, client_phone_snapshot
         FROM layaways
         WHERE store_id = $1 OR status IN ('open', 'paid')",
    )
    .bind(target_store_id)
    .fetch_all(&mut *snapshot)
    .await?;
    let included_layaway_ids: Vec<Uuid> = layaway_rows.iter().map(|r| r.get("id")).collect();
    let layaway_item_rows = sqlx::query(
        "SELECT id, layaway_id, product_id, barcode_snapshot, product_name_snapshot,
                quantity, unit_price_cents, line_total_cents, size_snapshot, color_snapshot
         FROM layaway_items
         WHERE layaway_id = ANY($1)",
    )
    .bind(&included_layaway_ids)
    .fetch_all(&mut *snapshot)
    .await?;
    let layaway_payment_rows = sqlx::query(
        "SELECT id, layaway_id, store_id, amount_cents, payment_method, reference, paid_at,
                batch_id, tendered_cents, change_cents
         FROM layaway_payments WHERE store_id = $1",
    )
    .bind(target_store_id)
    .fetch_all(&mut *snapshot)
    .await?;
    let ticket_rows = sqlx::query(
        "SELECT id, store_id, ticket_number, subtotal_cents, discount_cents, total_cents,
                status, is_readonly_archive, sold_at, created_at
         FROM sales_tickets",
    )
    .fetch_all(&mut *snapshot)
    .await?;
    let ticket_item_rows = sqlx::query(
        "SELECT id, ticket_id, product_id, barcode_snapshot, product_name_snapshot,
                quantity, unit_price_cents, discount_cents, line_total_cents, used_wholesale
         FROM sales_ticket_items",
    )
    .fetch_all(&mut *snapshot)
    .await?;
    let mixed_payment_rows = sqlx::query(
        "SELECT id, ticket_id, payment_method, amount_cents, tendered_cents, change_cents, reference
         FROM sales_mixed_payments",
    )
    .fetch_all(&mut *snapshot)
    .await?;
    let corte_rows = sqlx::query(
        "SELECT id, store_id, opened_at, closed_at, opening_cash_cents, cash_sales_cents,
                card_sales_cents, other_sales_cents, layaway_payments_cents, cash_in_cents,
                cash_out_cents, expected_cash_cents, counted_cash_cents, difference_cents,
                is_readonly_archive, notes
         FROM cortes WHERE store_id = $1",
    )
    .bind(target_store_id)
    .fetch_all(&mut *snapshot)
    .await?;
    let cash_mv_rows = sqlx::query(
        "SELECT id, store_id, corte_id, movement_type, amount_cents, reason, created_at
         FROM cash_movements WHERE store_id = $1",
    )
    .bind(target_store_id)
    .fetch_all(&mut *snapshot)
    .await?;

    let rev_rows =
        sqlx::query("SELECT store_id, value_json FROM app_settings WHERE key = 'archive_revision'")
            .fetch_all(&mut *snapshot)
            .await?;
    let mut rev_by_store: HashMap<Uuid, i64> = HashMap::with_capacity(rev_rows.len());
    for r in rev_rows {
        let sid: Uuid = r.get("store_id");
        let val: serde_json::Value = r.get("value_json");
        rev_by_store.insert(sid, val.as_i64().unwrap_or(1));
    }

    if tmp_path.exists() {
        fs::remove_file(&tmp_path)
            .with_context(|| format!("removing stale temp file {}", tmp_path.display()))?;
    }

    let mut conn = Connection::open(&tmp_path)
        .with_context(|| format!("opening temp SQLite db {}", tmp_path.display()))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    pos_core::db::sqlite::apply_migrations(&conn)
        .with_context(|| format!("applying SQLite migrations to {}", tmp_path.display()))?;

    {
        let tx = conn.transaction()?;

        {
            let mut stmt = tx.prepare(
                "INSERT INTO stores (id, code, name, role, public_key_hex, is_active, last_sync_at, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            )?;
            for r in &store_rows {
                let id: Uuid = r.get("id");
                let is_active: bool = r.get("is_active");
                let last_sync_at: Option<DateTime<Utc>> = r.get("last_sync_at");
                let created_at: DateTime<Utc> = r.get("created_at");
                let updated_at: DateTime<Utc> = r.get("updated_at");
                stmt.execute(params![
                    id.to_string(),
                    r.get::<String, _>("code"),
                    r.get::<String, _>("name"),
                    r.get::<String, _>("role"),
                    r.get::<Option<String>, _>("public_key_hex"),
                    i32::from(is_active),
                    last_sync_at.map(|t| t.to_rfc3339()),
                    created_at.to_rfc3339(),
                    updated_at.to_rfc3339(),
                ])?;
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT INTO departments (id, name, origin_type, updated_at, deleted_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for r in &dept_rows {
                let id: Uuid = r.get("id");
                let updated_at: DateTime<Utc> = r.get("updated_at");
                let deleted_at: Option<DateTime<Utc>> = r.get("deleted_at");
                stmt.execute(params![
                    id.to_string(),
                    r.get::<String, _>("name"),
                    r.get::<String, _>("origin_type"),
                    updated_at.to_rfc3339(),
                    deleted_at.map(|t| t.to_rfc3339()),
                ])?;
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT INTO product_groups (id, name, department_id, brand, base_description, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for r in &group_rows {
                let id: Uuid = r.get("id");
                let department_id: Option<Uuid> = r.get("department_id");
                let updated_at: DateTime<Utc> = r.get("updated_at");
                stmt.execute(params![
                    id.to_string(),
                    r.get::<String, _>("name"),
                    department_id.map(|u| u.to_string()),
                    r.get::<Option<String>, _>("brand"),
                    r.get::<Option<String>, _>("base_description"),
                    updated_at.to_rfc3339(),
                ])?;
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT INTO products (
                    id, barcode, sku, name, department_id, group_id, size, color, cost_cents,
                    price_cents, wholesale_cents, wholesale_min_qty, tracks_inventory, min_stock,
                    price_updated_at, price_updated_by_store_id, is_active, created_at, updated_at,
                    origin_type, label_text
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
            )?;
            for r in &product_rows {
                let id: Uuid = r.get("id");
                let department_id: Option<Uuid> = r.get("department_id");
                let group_id: Option<Uuid> = r.get("group_id");
                let price_updated_at: DateTime<Utc> = r.get("price_updated_at");
                let price_updated_by_store_id: Uuid = r.get("price_updated_by_store_id");
                let created_at: DateTime<Utc> = r.get("created_at");
                let updated_at: DateTime<Utc> = r.get("updated_at");
                stmt.execute(params![
                    id.to_string(),
                    r.get::<String, _>("barcode"),
                    r.get::<Option<String>, _>("sku"),
                    r.get::<String, _>("name"),
                    department_id.map(|u| u.to_string()),
                    group_id.map(|u| u.to_string()),
                    r.get::<Option<String>, _>("size"),
                    r.get::<Option<String>, _>("color"),
                    r.get::<i64, _>("cost_cents"),
                    r.get::<i64, _>("price_cents"),
                    r.get::<i64, _>("wholesale_cents"),
                    r.get::<i32, _>("wholesale_min_qty"),
                    i32::from(r.get::<bool, _>("tracks_inventory")),
                    r.get::<i32, _>("min_stock"),
                    price_updated_at.to_rfc3339(),
                    price_updated_by_store_id.to_string(),
                    i32::from(r.get::<bool, _>("is_active")),
                    created_at.to_rfc3339(),
                    updated_at.to_rfc3339(),
                    r.get::<Option<String>, _>("origin_type"),
                    r.get::<Option<String>, _>("label_text"),
                ])?;
            }
        }

        if let Some(value) = scan_aliases {
            let aliases: HashMap<String, Uuid> = serde_json::from_value(value)?;
            let mut stmt = tx
                .prepare("INSERT INTO legacy_scan_aliases (barcode, product_id) VALUES (?1, ?2)")?;
            for (barcode, id) in aliases {
                stmt.execute(params![barcode, id.to_string()])?;
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT INTO promotions (
                    id, name, promo_type, discount_bps, discount_cents, department_id, product_id,
                    min_qty, starts_at, ends_at, is_active, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            )?;
            for r in &promo_rows {
                let id: Uuid = r.get("id");
                let department_id: Option<Uuid> = r.get("department_id");
                let product_id: Option<Uuid> = r.get("product_id");
                let starts_at: Option<DateTime<Utc>> = r.get("starts_at");
                let ends_at: Option<DateTime<Utc>> = r.get("ends_at");
                let updated_at: DateTime<Utc> = r.get("updated_at");
                stmt.execute(params![
                    id.to_string(),
                    r.get::<String, _>("name"),
                    r.get::<String, _>("promo_type"),
                    r.get::<i32, _>("discount_bps"),
                    r.get::<i64, _>("discount_cents"),
                    department_id.map(|u| u.to_string()),
                    product_id.map(|u| u.to_string()),
                    r.get::<i32, _>("min_qty"),
                    starts_at.map(|t| t.to_rfc3339()),
                    ends_at.map(|t| t.to_rfc3339()),
                    i32::from(r.get::<bool, _>("is_active")),
                    updated_at.to_rfc3339(),
                ])?;
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT INTO cashier_accounts (id, username, password_hash, grants, enabled, version)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for r in &cashier_rows {
                let id: Uuid = r.get("id");
                let grants: Vec<String> = r.get("grants");
                let grants_json = serde_json::to_string(&grants)?;
                stmt.execute(params![
                    id.to_string(),
                    r.get::<String, _>("username"),
                    r.get::<String, _>("password_hash"),
                    grants_json,
                    i32::from(r.get::<bool, _>("enabled")),
                    r.get::<i64, _>("version"),
                ])?;
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT INTO store_inventory (store_id, product_id, quantity, min_stock, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for r in &inv_rows {
                let store_id: Uuid = r.get("store_id");
                let product_id: Uuid = r.get("product_id");
                let updated_at: DateTime<Utc> = r.get("updated_at");
                stmt.execute(params![
                    store_id.to_string(),
                    product_id.to_string(),
                    r.get::<i64, _>("quantity"),
                    r.get::<i32, _>("min_stock"),
                    updated_at.to_rfc3339(),
                ])?;
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT INTO inventory_movements (
                    id, event_id, store_id, product_id, delta, reason, reference_id,
                    authorized_by_store_id, cashier_id, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, ?9)",
            )?;
            for r in &inv_mv_rows {
                let id: Uuid = r.get("id");
                let event_id: Uuid = r.get("event_id");
                let store_id: Uuid = r.get("store_id");
                let product_id: Uuid = r.get("product_id");
                let reference_id: Option<Uuid> = r.get("reference_id");
                let authorized_by_store_id: Uuid = r.get("authorized_by_store_id");
                let created_at: DateTime<Utc> = r.get("created_at");
                stmt.execute(params![
                    id.to_string(),
                    event_id.to_string(),
                    store_id.to_string(),
                    product_id.to_string(),
                    r.get::<i64, _>("delta"),
                    r.get::<String, _>("reason"),
                    reference_id.map(|u| u.to_string()),
                    authorized_by_store_id.to_string(),
                    created_at.to_rfc3339(),
                ])?;
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT INTO clients (id, store_id, full_name, phone, address, notes, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            for r in &client_rows {
                let id: Uuid = r.get("id");
                let store_id: Uuid = r.get("store_id");
                let created_at: DateTime<Utc> = r.get("created_at");
                let updated_at: DateTime<Utc> = r.get("updated_at");
                stmt.execute(params![
                    id.to_string(),
                    store_id.to_string(),
                    r.get::<String, _>("full_name"),
                    r.get::<Option<String>, _>("phone"),
                    r.get::<Option<String>, _>("address"),
                    r.get::<Option<String>, _>("notes"),
                    created_at.to_rfc3339(),
                    updated_at.to_rfc3339(),
                ])?;
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT INTO layaways (
                    id, store_id, client_id, client_name_snapshot, ticket_number, status,
                    total_cents, paid_cents, remaining_cents, stock_already_deducted,
                    cashier_id, opened_at, paid_at, is_readonly_archive, updated_at,
                    closed_reason, closed_at, closed_by_cashier_id, closed_by_name,
                    closed_stock_effect, client_phone_snapshot
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
            )?;
            for r in &layaway_rows {
                let id: Uuid = r.get("id");
                let store_id: Uuid = r.get("store_id");
                let is_local = store_id == target_store_id;
                let client_id: Option<Uuid> = r.get("client_id");
                let opened_at: DateTime<Utc> = r.get("opened_at");
                let paid_at: Option<DateTime<Utc>> = r.get("paid_at");
                let updated_at: DateTime<Utc> = r.get("updated_at");
                let closed_at: Option<DateTime<Utc>> = r.get("closed_at");
                let closed_by_cashier_id: Option<Uuid> = r.get("closed_by_cashier_id");
                let is_readonly_archive = if is_local {
                    i32::from(r.get::<bool, _>("is_readonly_archive"))
                } else {
                    1
                };
                stmt.execute(params![
                    id.to_string(),
                    store_id.to_string(),
                    if is_local {
                        client_id.map(|u| u.to_string())
                    } else {
                        None
                    },
                    r.get::<String, _>("client_name_snapshot"),
                    r.get::<Option<String>, _>("ticket_number"),
                    r.get::<String, _>("status"),
                    r.get::<i64, _>("total_cents"),
                    r.get::<i64, _>("paid_cents"),
                    r.get::<i64, _>("remaining_cents"),
                    i32::from(r.get::<bool, _>("stock_already_deducted")),
                    opened_at.to_rfc3339(),
                    paid_at.map(|t| t.to_rfc3339()),
                    is_readonly_archive,
                    updated_at.to_rfc3339(),
                    r.get::<Option<String>, _>("closed_reason"),
                    closed_at.map(|t| t.to_rfc3339()),
                    if is_local {
                        closed_by_cashier_id.map(|u| u.to_string())
                    } else {
                        None
                    },
                    r.get::<Option<String>, _>("closed_by_name"),
                    r.get::<Option<String>, _>("closed_stock_effect"),
                    r.get::<Option<String>, _>("client_phone_snapshot"),
                ])?;
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT INTO layaway_items (
                    id, layaway_id, product_id, barcode_snapshot, product_name_snapshot,
                    quantity, unit_price_cents, line_total_cents, size_snapshot, color_snapshot
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?;
            for r in &layaway_item_rows {
                let id: Uuid = r.get("id");
                let layaway_id: Uuid = r.get("layaway_id");
                let product_id: Uuid = r.get("product_id");
                stmt.execute(params![
                    id.to_string(),
                    layaway_id.to_string(),
                    product_id.to_string(),
                    r.get::<String, _>("barcode_snapshot"),
                    r.get::<String, _>("product_name_snapshot"),
                    r.get::<i64, _>("quantity"),
                    r.get::<i64, _>("unit_price_cents"),
                    r.get::<i64, _>("line_total_cents"),
                    r.get::<Option<String>, _>("size_snapshot"),
                    r.get::<Option<String>, _>("color_snapshot"),
                ])?;
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT INTO layaway_payments (
                    id, layaway_id, store_id, amount_cents, payment_method, reference,
                    cashier_id, paid_at, batch_id, tendered_cents, change_cents
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?8, ?9, ?10)",
            )?;
            for r in &layaway_payment_rows {
                let id: Uuid = r.get("id");
                let layaway_id: Uuid = r.get("layaway_id");
                let store_id: Uuid = r.get("store_id");
                let paid_at: DateTime<Utc> = r.get("paid_at");
                let batch_id: Option<Uuid> = r.get("batch_id");
                stmt.execute(params![
                    id.to_string(),
                    layaway_id.to_string(),
                    store_id.to_string(),
                    r.get::<i64, _>("amount_cents"),
                    r.get::<String, _>("payment_method"),
                    r.get::<Option<String>, _>("reference"),
                    paid_at.to_rfc3339(),
                    batch_id.map(|u| u.to_string()),
                    r.get::<i64, _>("tendered_cents"),
                    r.get::<i64, _>("change_cents"),
                ])?;
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT INTO sales_tickets (
                    id, store_id, ticket_number, cashier_id, subtotal_cents, discount_cents,
                    total_cents, status, is_readonly_archive, sold_at, created_at
                 ) VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?;
            for r in &ticket_rows {
                let id: Uuid = r.get("id");
                let store_id: Uuid = r.get("store_id");
                let sold_at: DateTime<Utc> = r.get("sold_at");
                let created_at: DateTime<Utc> = r.get("created_at");
                let is_readonly_archive = if store_id == target_store_id {
                    i32::from(r.get::<bool, _>("is_readonly_archive"))
                } else {
                    1
                };
                stmt.execute(params![
                    id.to_string(),
                    store_id.to_string(),
                    r.get::<String, _>("ticket_number"),
                    r.get::<i64, _>("subtotal_cents"),
                    r.get::<i64, _>("discount_cents"),
                    r.get::<i64, _>("total_cents"),
                    r.get::<String, _>("status"),
                    is_readonly_archive,
                    sold_at.to_rfc3339(),
                    created_at.to_rfc3339(),
                ])?;
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT INTO sales_ticket_items (
                    id, ticket_id, product_id, barcode_snapshot, product_name_snapshot,
                    quantity, unit_price_cents, discount_cents, line_total_cents, used_wholesale
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?;
            for r in &ticket_item_rows {
                let id: Uuid = r.get("id");
                let ticket_id: Uuid = r.get("ticket_id");
                let product_id: Uuid = r.get("product_id");
                stmt.execute(params![
                    id.to_string(),
                    ticket_id.to_string(),
                    product_id.to_string(),
                    r.get::<String, _>("barcode_snapshot"),
                    r.get::<String, _>("product_name_snapshot"),
                    r.get::<i64, _>("quantity"),
                    r.get::<i64, _>("unit_price_cents"),
                    r.get::<i64, _>("discount_cents"),
                    r.get::<i64, _>("line_total_cents"),
                    i32::from(r.get::<bool, _>("used_wholesale")),
                ])?;
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT INTO sales_mixed_payments (
                    id, ticket_id, payment_method, amount_cents, tendered_cents, change_cents, reference
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for r in &mixed_payment_rows {
                let id: Uuid = r.get("id");
                let ticket_id: Uuid = r.get("ticket_id");
                stmt.execute(params![
                    id.to_string(),
                    ticket_id.to_string(),
                    r.get::<String, _>("payment_method"),
                    r.get::<i64, _>("amount_cents"),
                    r.get::<i64, _>("tendered_cents"),
                    r.get::<i64, _>("change_cents"),
                    r.get::<Option<String>, _>("reference"),
                ])?;
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT INTO cortes (
                    id, store_id, cashier_id, opened_at, closed_at, opening_cash_cents,
                    cash_sales_cents, card_sales_cents, other_sales_cents, layaway_payments_cents,
                    cash_in_cents, cash_out_cents, expected_cash_cents, counted_cash_cents,
                    difference_cents, is_readonly_archive, notes
                 ) VALUES (?1, ?2, NULL, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            )?;
            for r in &corte_rows {
                let id: Uuid = r.get("id");
                let store_id: Uuid = r.get("store_id");
                let opened_at: DateTime<Utc> = r.get("opened_at");
                let closed_at: Option<DateTime<Utc>> = r.get("closed_at");
                stmt.execute(params![
                    id.to_string(),
                    store_id.to_string(),
                    opened_at.to_rfc3339(),
                    closed_at.map(|t| t.to_rfc3339()),
                    r.get::<i64, _>("opening_cash_cents"),
                    r.get::<i64, _>("cash_sales_cents"),
                    r.get::<i64, _>("card_sales_cents"),
                    r.get::<i64, _>("other_sales_cents"),
                    r.get::<i64, _>("layaway_payments_cents"),
                    r.get::<i64, _>("cash_in_cents"),
                    r.get::<i64, _>("cash_out_cents"),
                    r.get::<i64, _>("expected_cash_cents"),
                    r.get::<i64, _>("counted_cash_cents"),
                    r.get::<i64, _>("difference_cents"),
                    i32::from(r.get::<bool, _>("is_readonly_archive")),
                    r.get::<Option<String>, _>("notes"),
                ])?;
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT INTO cash_movements (
                    id, store_id, corte_id, movement_type, amount_cents, reason, cashier_id, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7)",
            )?;
            for r in &cash_mv_rows {
                let id: Uuid = r.get("id");
                let store_id: Uuid = r.get("store_id");
                let corte_id: Option<Uuid> = r.get("corte_id");
                let created_at: DateTime<Utc> = r.get("created_at");
                stmt.execute(params![
                    id.to_string(),
                    store_id.to_string(),
                    corte_id.map(|u| u.to_string()),
                    r.get::<String, _>("movement_type"),
                    r.get::<i64, _>("amount_cents"),
                    r.get::<String, _>("reason"),
                    created_at.to_rfc3339(),
                ])?;
            }
        }

        // Seed sync_state.
        tx.execute(
            "INSERT OR REPLACE INTO sync_state (key, value, updated_at) VALUES (?1, ?2, ?3)",
            params![
                format!("last_pulled_seq:{target_store_id}"),
                max_seq.to_string(),
                now_str
            ],
        )?;
        for r in &store_rows {
            let sid: Uuid = r.get("id");
            let rev = rev_by_store.get(&sid).copied().unwrap_or(1);
            tx.execute(
                "INSERT OR REPLACE INTO sync_state (key, value, updated_at) VALUES (?1, ?2, ?3)",
                params![format!("archive_rev:{sid}"), rev.to_string(), now_str],
            )?;
        }

        // Seed app_settings (preserving existing sync_token when present).
        let store_id_str = target_store_id.to_string();
        let effective_server_url = server_url
            .map(ToString::to_string)
            .or(preserved_server_url)
            .unwrap_or_default();
        let effective_sync_token = sync_token
            .filter(|t| !t.is_empty())
            .map(ToString::to_string)
            .or(preserved_sync_token)
            .unwrap_or_default();
        let app_settings = [
            ("active_store_id", serde_json::to_string(&store_id_str)?),
            (
                "active_store_name",
                serde_json::to_string(&target_store_name)?,
            ),
            ("store_role", serde_json::to_string(&target_store_role)?),
            ("server_url", serde_json::to_string(&effective_server_url)?),
            ("sync_token", serde_json::to_string(&effective_sync_token)?),
        ];
        {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO app_settings (store_id, key, value_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4)",
            )?;
            for (key, value_json) in app_settings {
                stmt.execute(params![store_id_str, key, value_json, now_str])?;
            }
        }

        tx.commit()?;
    }

    // Assert zero foreign key violations before renaming into place.
    let fk_violations: i64 =
        conn.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })?;
    if fk_violations != 0 {
        drop(conn);
        let _ = fs::remove_file(&tmp_path);
        bail!(
            "exported SQLite {} failed PRAGMA foreign_key_check ({fk_violations} violations)",
            tmp_path.display()
        );
    }
    if let Some(r) = report {
        cutover::verify_sqlite(&conn, r.store_id, &r.daily)?;
    }
    conn.close().map_err(|(_, e)| e)?;
    if let Some(r) = report {
        let digest = crate::loader::sha256_file(&tmp_path)?;
        sqlx::query("UPDATE legacy_cutover SET seed_sha256=$2 WHERE store_id=$1")
            .bind(r.store_id)
            .bind(digest)
            .execute(&mut *snapshot)
            .await?;
    }

    fs::rename(&tmp_path, &final_path).with_context(|| {
        format!(
            "atomically renaming {} to {}",
            tmp_path.display(),
            final_path.display()
        )
    })?;

    snapshot.commit().await?;
    Ok(final_path)
}
