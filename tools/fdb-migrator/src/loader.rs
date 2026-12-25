//! Migration planner (`inspect`) and PostgreSQL/SQLite loader (`apply`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::dedup::{
    deduplicate_products, read_product_merges_csv, write_product_merges_csv, DedupOutput,
    MergeAction, StoreProductRecord,
};
use crate::epoch::EpochSignals;
use crate::firebird::{extract_store, StoreExtract};
use crate::layaway_reconcile::{
    read_layaway_review_csv, reconcile_layaways, write_layaway_review_csv, LayawayAction,
    LayawayReconcileOutput, LayawayReconcileSummary, LegacyLayawayAccount,
};

/// Fixed namespace UUIDv5 for deterministic legacy -> UUID mapping across `inspect` and `apply`.
const MIGRATOR_UUID_NAMESPACE: Uuid = Uuid::from_bytes([
    0x6b, 0xa7, 0xb8, 0x10, 0x9d, 0xad, 0x11, 0xd1, 0x80, 0xb4, 0x00, 0xc0, 0x4f, 0xd4, 0x30, 0xc8,
]);

pub(crate) fn deterministic_uuid(kind: &str, key: &str) -> Uuid {
    let material = format!("{kind}:{key}");
    Uuid::new_v5(&MIGRATOR_UUID_NAMESPACE, material.as_bytes())
}

/// Summary of one store in `audit-summary.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoreAuditSummary {
    pub store_code: String,
    pub store_rank: usize,
    pub store_name: String,
    pub epoch: String,
    pub epoch_signals: EpochSignals,
    pub department_count: usize,
    pub product_count: usize,
    pub sales_ticket_count: usize,
    pub corte_count: usize,
    pub cash_movement_count: usize,
    pub layaway_summary: LayawayReconcileSummary,
}

/// Top-level `audit-summary.json` written by `inspect`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditSummary {
    pub generated_at: DateTime<Utc>,
    pub stores: Vec<StoreAuditSummary>,
    pub canonical_product_count: usize,
    pub exact_barcode_overlap_count: usize,
    pub fuzzy_name_candidate_count: usize,
    pub overall_layaway_summary: LayawayReconcileSummary,
    pub cp1252_samples: Vec<String>,
}

/// Serialized `plan-snapshot.json` consumed by `apply`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanSnapshot {
    pub generated_at: DateTime<Utc>,
    pub stores: Vec<StoreExtract>,
}

/// Summary returned by `inspect_stores`.
#[derive(Debug, Clone)]
pub struct InspectReport {
    pub out_dir: PathBuf,
    pub audit_summary: AuditSummary,
}

/// Per-store bearer credential sidecar written alongside exported SQLite DBs when PostgreSQL is used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreCredentialsSidecar {
    pub store_id: Uuid,
    pub store_code: String,
    pub master_api_url: String,
    pub bearer_token: String,
}

fn generate_store_bearer_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

/// Summary returned by `apply_plan`.
#[derive(Debug, Clone)]
pub struct ApplyReport {
    pub stores_loaded: usize,
    pub departments_loaded: usize,
    pub products_loaded: usize,
    pub stub_products_created: usize,
    pub inventory_rows_loaded: usize,
    pub layaways_imported: usize,
    pub layaways_written_off: usize,
    pub sales_tickets_loaded: usize,
    pub cortes_loaded: usize,
    pub cash_movements_loaded: usize,
    pub sqlite_files: Vec<PathBuf>,
}

/// Parses a `--store <code:path>` CLI argument (supports Windows paths like `master:C:\foo.fdb`).
pub fn parse_store_spec(raw: &str) -> Result<(String, PathBuf)> {
    let Some((code, path)) = raw.split_once(':') else {
        bail!("invalid --store '{raw}'; expected <store_code>:<path>");
    };
    let code = code.trim();
    let path = path.trim();
    if code.is_empty() || path.is_empty() {
        bail!("invalid --store '{raw}'; store_code and path must be non-empty");
    }
    Ok((code.to_string(), PathBuf::from(path)))
}

/// Runs the read-only `inspect` workflow and writes plan CSVs + JSONs to `out_dir`.
pub fn inspect_stores(stores: &[(String, PathBuf)], out_dir: &Path) -> Result<InspectReport> {
    if stores.is_empty() {
        bail!("at least one --store <code:path> must be provided");
    }
    fs::create_dir_all(out_dir)
        .with_context(|| format!("creating inspect output dir {}", out_dir.display()))?;

    let now = Utc::now();
    let mut extracts = Vec::with_capacity(stores.len());
    let mut all_products: Vec<StoreProductRecord> = Vec::new();
    let mut all_accounts: Vec<LegacyLayawayAccount> = Vec::new();
    let mut store_summaries = Vec::with_capacity(stores.len());

    for (rank, (code, path)) in stores.iter().enumerate() {
        let mut extract = extract_store(path, code, rank, None)
            .with_context(|| format!("extracting store '{code}' from {}", path.display()))?;
        for product in &mut extract.products {
            crate::variant::enrich(product);
        }
        let store_layaway = reconcile_layaways(&extract.layaway_accounts, now, None);

        store_summaries.push(StoreAuditSummary {
            store_code: extract.store_code.clone(),
            store_rank: extract.store_rank,
            store_name: extract.store_name.clone(),
            epoch: extract.epoch.as_str().to_string(),
            epoch_signals: extract.epoch_signals,
            department_count: extract.departments.len(),
            product_count: extract.products.len(),
            sales_ticket_count: extract.sales_tickets.len(),
            corte_count: extract.cortes.len(),
            cash_movement_count: extract.cash_movements.len(),
            layaway_summary: store_layaway.summary,
        });

        all_products.extend(extract.products.iter().cloned());
        all_accounts.extend(extract.layaway_accounts.iter().cloned());
        extracts.push(extract);
    }

    crate::outcomes::validate(
        extracts
            .iter()
            .map(|s| (s.store_code.as_str(), s.products.as_slice())),
    )?;
    let dedup: DedupOutput = deduplicate_products(&all_products, None, now);
    let layaway_out: LayawayReconcileOutput = reconcile_layaways(&all_accounts, now, None);

    let cp1252_samples: Vec<String> = dedup
        .canonical_products
        .iter()
        .filter(|p| !p.name.is_ascii())
        .take(25)
        .map(|p| p.name.clone())
        .collect();

    let audit_summary = AuditSummary {
        generated_at: now,
        stores: store_summaries,
        canonical_product_count: dedup.canonical_products.len(),
        exact_barcode_overlap_count: dedup.exact_barcode_overlap_count,
        fuzzy_name_candidate_count: dedup.fuzzy_name_candidate_count,
        overall_layaway_summary: layaway_out.summary,
        cp1252_samples,
    };

    let snapshot = PlanSnapshot {
        generated_at: now,
        stores: extracts,
    };

    fs::write(
        out_dir.join("cleanup-review.csv"),
        crate::cleanup::propose(&snapshot)?.1,
    )?;
    crate::outcomes::write(out_dir, &crate::outcomes::reconcile(&all_products, &dedup)?)?;
    write_product_merges_csv(
        &out_dir.join("product-merges.csv"),
        &dedup.merge_manifest_rows,
    )?;
    write_layaway_review_csv(
        &out_dir.join("layaway-review.csv"),
        &layaway_out.review_rows,
    )?;

    let summary_json = serde_json::to_string_pretty(&audit_summary)?;
    fs::write(out_dir.join("audit-summary.json"), summary_json)?;

    let snapshot_json = serde_json::to_string_pretty(&snapshot)?;
    fs::write(out_dir.join("plan-snapshot.json"), snapshot_json)?;

    Ok(InspectReport {
        out_dir: out_dir.to_path_buf(),
        audit_summary,
    })
}

#[derive(Debug, Clone)]
struct StoreRow {
    id: Uuid,
    code: String,
    name: String,
    role: String,
}

#[derive(Debug, Clone)]
struct DepartmentRow {
    id: Uuid,
    name: String,
    origin_type: String,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct ProductRow {
    size: Option<String>,
    color: Option<String>,
    id: Uuid,
    barcode: String,
    name: String,
    department_id: Option<Uuid>,
    origin_type: Option<String>,
    cost_cents: i64,
    price_cents: i64,
    wholesale_cents: i64,
    wholesale_min_qty: i32,
    tracks_inventory: bool,
    min_stock: i32,
    price_updated_at: DateTime<Utc>,
    price_updated_by_store_id: Uuid,
    is_active: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct InventoryRow {
    store_id: Uuid,
    product_id: Uuid,
    quantity: i64,
    min_stock: i32,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct InventoryMovementRow {
    id: Uuid,
    event_id: Uuid,
    store_id: Uuid,
    product_id: Uuid,
    delta: i64,
    reason: String,
    authorized_by_store_id: Uuid,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct ClientRow {
    id: Uuid,
    store_id: Uuid,
    full_name: String,
    phone: Option<String>,
    address: Option<String>,
    notes: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct LayawayRow {
    id: Uuid,
    store_id: Uuid,
    client_id: Uuid,
    client_name_snapshot: String,
    ticket_number: Option<String>,
    status: String,
    total_cents: i64,
    paid_cents: i64,
    remaining_cents: i64,
    stock_already_deducted: bool,
    opened_at: DateTime<Utc>,
    paid_at: Option<DateTime<Utc>>,
    is_readonly_archive: bool,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct LayawayItemRow {
    id: Uuid,
    layaway_id: Uuid,
    store_id: Uuid,
    product_id: Uuid,
    barcode_snapshot: String,
    product_name_snapshot: String,
    quantity: i64,
    unit_price_cents: i64,
    line_total_cents: i64,
}

#[derive(Debug, Clone)]
struct LayawayPaymentRow {
    id: Uuid,
    layaway_id: Uuid,
    store_id: Uuid,
    amount_cents: i64,
    payment_method: String,
    reference: Option<String>,
    paid_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct SalesTicketRow {
    id: Uuid,
    store_id: Uuid,
    ticket_number: String,
    subtotal_cents: i64,
    discount_cents: i64,
    total_cents: i64,
    status: String,
    is_readonly_archive: bool,
    sold_at: DateTime<Utc>,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct SalesTicketItemRow {
    id: Uuid,
    ticket_id: Uuid,
    store_id: Uuid,
    product_id: Uuid,
    barcode_snapshot: String,
    product_name_snapshot: String,
    quantity: i64,
    unit_price_cents: i64,
    discount_cents: i64,
    line_total_cents: i64,
    used_wholesale: bool,
}

#[derive(Debug, Clone)]
struct SalesMixedPaymentRow {
    id: Uuid,
    ticket_id: Uuid,
    store_id: Uuid,
    payment_method: String,
    amount_cents: i64,
    tendered_cents: i64,
    change_cents: i64,
    reference: Option<String>,
}

#[derive(Debug, Clone)]
struct CorteRow {
    id: Uuid,
    store_id: Uuid,
    opened_at: DateTime<Utc>,
    closed_at: Option<DateTime<Utc>>,
    opening_cash_cents: i64,
    cash_sales_cents: i64,
    card_sales_cents: i64,
    other_sales_cents: i64,
    layaway_payments_cents: i64,
    cash_in_cents: i64,
    cash_out_cents: i64,
    expected_cash_cents: i64,
    counted_cash_cents: i64,
    difference_cents: i64,
    is_readonly_archive: bool,
    notes: Option<String>,
}

#[derive(Debug, Clone)]
struct CashMovementRow {
    id: Uuid,
    store_id: Uuid,
    corte_id: Option<Uuid>,
    movement_type: String,
    amount_cents: i64,
    reason: String,
    created_at: DateTime<Utc>,
}

struct MigrationBundle {
    cleaned: bool,
    outcomes: Vec<crate::outcomes::Outcome>,
    stores: Vec<StoreRow>,
    departments: Vec<DepartmentRow>,
    products: Vec<ProductRow>,
    stub_products_created: usize,
    inventory: Vec<InventoryRow>,
    inventory_movements: Vec<InventoryMovementRow>,
    clients: Vec<ClientRow>,
    layaways: Vec<LayawayRow>,
    layaway_items: Vec<LayawayItemRow>,
    layaway_payments: Vec<LayawayPaymentRow>,
    layaways_written_off: usize,
    sales_tickets: Vec<SalesTicketRow>,
    sales_ticket_items: Vec<SalesTicketItemRow>,
    sales_mixed_payments: Vec<SalesMixedPaymentRow>,
    cortes: Vec<CorteRow>,
    cash_movements: Vec<CashMovementRow>,
}

pub(crate) fn normalize_payment_method(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "cash" | "card" | "transfer" | "voucher" | "credit_applied" => {
            raw.trim().to_ascii_lowercase()
        }
        _ => "cash".to_string(),
    }
}

pub(crate) fn normalize_movement_type(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "in" | "out" | "layaway_payment" => raw.trim().to_ascii_lowercase(),
        _ => "in".to_string(),
    }
}

fn build_migration_bundle(
    snapshot: &PlanSnapshot,
    cleanup: Option<DedupOutput>,
    product_overrides: Option<&HashMap<String, MergeAction>>,
    layaway_overrides: Option<&HashMap<(String, i64), LayawayAction>>,
) -> Result<MigrationBundle> {
    if snapshot.stores.is_empty() {
        bail!("plan-snapshot.json contains zero stores");
    }

    let now = snapshot.generated_at;
    let mut stores = Vec::with_capacity(snapshot.stores.len());
    let mut store_id_by_code: HashMap<String, Uuid> = HashMap::new();
    let mut master_store_id: Option<Uuid> = None;

    for s in &snapshot.stores {
        let id = deterministic_uuid("store", &s.store_code);
        let role = if s.store_rank == 0 {
            master_store_id.get_or_insert(id);
            "master"
        } else {
            "satellite"
        };
        store_id_by_code.insert(s.store_code.clone(), id);
        stores.push(StoreRow {
            id,
            code: s.store_code.clone(),
            name: s.store_name.clone(),
            role: role.to_string(),
        });
    }
    let master_store_id = master_store_id.unwrap_or(stores[0].id);

    // Deduplicate products and reconcile layaways with CSV overrides
    let all_products: Vec<StoreProductRecord> = snapshot
        .stores
        .iter()
        .flat_map(|s| s.products.iter().cloned())
        .collect();
    crate::outcomes::validate(
        snapshot
            .stores
            .iter()
            .map(|s| (s.store_code.as_str(), s.products.as_slice())),
    )?;
    let cleaned = cleanup.is_some();
    let dedup =
        cleanup.unwrap_or_else(|| deduplicate_products(&all_products, product_overrides, now));
    let outcomes = crate::outcomes::reconcile(&all_products, &dedup)?;
    let source_ids: HashMap<_, _> = outcomes
        .iter()
        .map(|row| {
            (
                (row.store.as_str(), row.source_barcode.trim()),
                row.product_id,
            )
        })
        .collect();

    let all_accounts: Vec<LegacyLayawayAccount> = snapshot
        .stores
        .iter()
        .flat_map(|s| s.layaway_accounts.iter().cloned())
        .collect();
    // Match the catalog protection cutoff. WriteOff skips the entire account,
    // including clients, line items and payments. Archived tickets load separately.
    let imports: HashMap<_, _> = all_accounts
        .iter()
        .map(|a| {
            let last = a.open_credit_tickets.iter().map(|t| t.sold_at).max();
            let action = if crate::cleanup::expired_layaway(last, now) {
                LayawayAction::WriteOff
            } else {
                LayawayAction::Import
            };
            ((a.store_code.clone(), a.legacy_client_id), action)
        })
        .collect();
    let layaway_out = reconcile_layaways(
        &all_accounts,
        now,
        if cleaned {
            Some(&imports)
        } else {
            layaway_overrides
        },
    );

    // Departments (deduplicated case-insensitively on name to respect UNIQUE(name))
    let mut dept_by_norm: BTreeMap<String, DepartmentRow> = BTreeMap::new();
    let mut dept_id_by_raw_name: HashMap<String, Uuid> = HashMap::new();
    let register_dept = |raw: &str,
                         dept_by_norm: &mut BTreeMap<String, DepartmentRow>,
                         dept_id_by_raw_name: &mut HashMap<String, Uuid>| {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        let key = trimmed.to_lowercase();
        let row = dept_by_norm.entry(key).or_insert_with(|| {
            let origin = if pos_core::catalog_normalize::CANONICAL_CATEGORIES.contains(&trimmed) {
                pos_core::catalog_normalize::default_origin_for_category(trimmed)
            } else {
                pos_core::catalog_normalize::classify_category_and_origin("", Some(trimmed)).1
            };
            DepartmentRow {
                id: deterministic_uuid("department", &trimmed.to_lowercase()),
                name: trimmed.to_string(),
                origin_type: origin.as_str().to_string(),
                updated_at: now,
            }
        });
        dept_id_by_raw_name.insert(trimmed.to_string(), row.id);
    };

    for s in snapshot.stores.iter().filter(|_| !cleaned) {
        for d in &s.departments {
            register_dept(&d.name, &mut dept_by_norm, &mut dept_id_by_raw_name);
        }
    }
    for p in &dedup.canonical_products {
        if let Some(ref dname) = p.department_name {
            register_dept(dname, &mut dept_by_norm, &mut dept_id_by_raw_name);
        }
    }
    let departments: Vec<DepartmentRow> = dept_by_norm.into_values().collect();
    let dept_origin_by_id: HashMap<Uuid, &str> = departments
        .iter()
        .map(|d| (d.id, d.origin_type.as_str()))
        .collect();

    // Canonical products + alias barcode index + initial store inventory
    let mut products = Vec::with_capacity(dedup.canonical_products.len());
    let mut barcode_to_product_id: HashMap<String, Uuid> = HashMap::new();
    let mut inventory = Vec::new();
    let mut inventory_movements = Vec::new();

    for cp in &dedup.canonical_products {
        let prod_id = deterministic_uuid("product", &cp.barcode);
        barcode_to_product_id.insert(cp.barcode.clone(), prod_id);
        for (_, alias_code) in &cp.merged_barcodes {
            barcode_to_product_id
                .entry(alias_code.clone())
                .or_insert(prod_id);
        }

        let department_id = cp
            .department_name
            .as_ref()
            .and_then(|n| dept_id_by_raw_name.get(n.trim()).copied());
        let updated_by_store_id = store_id_by_code
            .get(&cp.winner_store_code)
            .copied()
            .unwrap_or(master_store_id);
        let min_stock = cp.min_stock.clamp(i32::MIN as i64, i32::MAX as i64) as i32;

        let prod_origin = pos_core::catalog_normalize::classify_category_and_origin(
            &cp.name,
            cp.department_name.as_deref(),
        )
        .1
        .as_str();
        let dept_origin = department_id.and_then(|id| dept_origin_by_id.get(&id).copied());
        let origin_type = if dept_origin == Some(prod_origin) {
            None
        } else {
            Some(prod_origin.to_string())
        };

        products.push(ProductRow {
            id: prod_id,
            barcode: cp.barcode.clone(),
            name: cp.name.clone(),
            size: cp.size.clone(),
            color: cp.color.clone(),
            department_id,
            origin_type,
            cost_cents: cp.cost_cents.cents(),
            price_cents: cp.price_cents.cents(),
            wholesale_cents: cp.wholesale_cents.cents(),
            wholesale_min_qty: 1,
            tracks_inventory: cp.tracks_inventory,
            min_stock,
            price_updated_at: cp.price_updated_at,
            price_updated_by_store_id: updated_by_store_id,
            is_active: cp.is_active,
            created_at: now,
            updated_at: now,
        });

        for (store_code, &qty) in &cp.stock_by_store {
            let Some(&store_id) = store_id_by_code.get(store_code) else {
                bail!("unknown inventory store {store_code}");
            };
            inventory.push(InventoryRow {
                store_id,
                product_id: prod_id,
                quantity: qty,
                min_stock,
                updated_at: now,
            });
            inventory_movements.push(InventoryMovementRow {
                id: deterministic_uuid("inv_movement", &format!("{store_code}:{}", cp.barcode)),
                event_id: deterministic_uuid(
                    "inv_movement_event",
                    &format!("{store_code}:{}", cp.barcode),
                ),
                store_id,
                product_id: prod_id,
                delta: qty,
                reason: "master_adjustment".to_string(),
                authorized_by_store_id: master_store_id,
                created_at: now,
            });
        }
    }

    // Helper closure to resolve or create stub inactive product for deleted historical barcodes
    let mut stub_products_created = 0usize;
    let mut resolve_or_stub_product =
        |shop: &str, raw_barcode: &str, fallback_name: &str, unit_price_cents: i64| -> Uuid {
            let barcode = if raw_barcode.trim().is_empty() {
                "UNKNOWN".to_string()
            } else {
                raw_barcode.trim().to_string()
            };
            if let Some(&id) = source_ids.get(&(shop, barcode.as_str())) {
                return id;
            }
            if let Some(&id) = barcode_to_product_id.get(&barcode) {
                return id;
            }
            let id = deterministic_uuid("product", &barcode);
            let name = if fallback_name.trim().is_empty() {
                barcode.clone()
            } else {
                fallback_name.trim().to_string()
            };
            products.push(ProductRow {
                id,
                barcode: barcode.clone(),
                name,
                size: None,
                color: None,
                department_id: None,
                origin_type: None,
                cost_cents: 0,
                price_cents: unit_price_cents,
                wholesale_cents: 0,
                wholesale_min_qty: 1,
                tracks_inventory: false,
                min_stock: 0,
                price_updated_at: now,
                price_updated_by_store_id: master_store_id,
                is_active: false,
                created_at: now,
                updated_at: now,
            });
            barcode_to_product_id.insert(barcode, id);
            stub_products_created += 1;
            id
        };

    // Layaways (only IMPORT actions)
    let mut clients = Vec::new();
    let mut layaways = Vec::new();
    let mut layaway_items = Vec::new();
    let mut layaway_payments = Vec::new();
    let mut layaways_written_off = 0usize;

    for l in &layaway_out.active_layaways {
        if l.action == LayawayAction::WriteOff {
            layaways_written_off += 1;
            continue;
        }
        let Some(&store_id) = store_id_by_code.get(&l.store_code) else {
            continue;
        };
        let key = format!("{}:{}", l.store_code, l.legacy_client_id);
        let client_id = deterministic_uuid("client", &key);
        clients.push(ClientRow {
            id: client_id,
            store_id,
            full_name: l.full_name.clone(),
            phone: l.phone.clone(),
            address: l.address.clone(),
            notes: l.notes.clone(),
            created_at: l.opened_at,
            updated_at: now,
        });

        let layaway_id = deterministic_uuid("layaway", &key);
        let status = if l.remaining_cents.cents() <= 0 {
            "paid"
        } else {
            "open"
        };
        let paid_at = (status == "paid").then_some(now);

        layaways.push(LayawayRow {
            id: layaway_id,
            store_id,
            client_id,
            client_name_snapshot: l.full_name.clone(),
            ticket_number: Some(format!("LEG-{}", l.legacy_client_id)),
            status: status.to_string(),
            total_cents: l.total_cents.cents(),
            paid_cents: l.paid_cents.cents(),
            remaining_cents: l.remaining_cents.cents(),
            stock_already_deducted: true,
            opened_at: l.opened_at,
            paid_at,
            is_readonly_archive: true,
            updated_at: now,
        });

        for (idx, item) in l.items.iter().enumerate() {
            let product_id = resolve_or_stub_product(
                &l.store_code,
                &item.barcode,
                &item.product_name,
                item.unit_price_cents.cents(),
            );
            let barcode_snapshot = if item.barcode.trim().is_empty() {
                "UNKNOWN".to_string()
            } else {
                item.barcode.trim().to_string()
            };
            layaway_items.push(LayawayItemRow {
                id: deterministic_uuid("layaway_item", &format!("{key}:{idx}")),
                layaway_id,
                store_id,
                product_id,
                barcode_snapshot,
                product_name_snapshot: item.product_name.clone(),
                quantity: item.quantity.max(1),
                unit_price_cents: item.unit_price_cents.cents(),
                line_total_cents: item.line_total_cents.cents(),
            });
        }

        for (idx, abono) in l.abonos.iter().enumerate() {
            if abono.amount_cents.cents() <= 0 {
                continue;
            }
            layaway_payments.push(LayawayPaymentRow {
                id: deterministic_uuid(
                    "layaway_payment",
                    &format!("{key}:{}:{idx}", abono.abono_id),
                ),
                layaway_id,
                store_id,
                amount_cents: abono.amount_cents.cents(),
                payment_method: abono
                    .reference
                    .as_deref()
                    .map(normalize_payment_method)
                    .unwrap_or_else(|| "cash".to_string()),
                reference: Some(format!("abono:{}", abono.abono_id)),
                paid_at: abono.paid_at,
            });
        }
    }

    // Sales tickets, cortes, and cash movements per store
    let mut sales_tickets = Vec::new();
    let mut sales_ticket_items = Vec::new();
    let mut sales_mixed_payments = Vec::new();
    let mut cortes = Vec::new();
    let mut cash_movements = Vec::new();
    let mut seen_ticket_numbers: HashSet<(Uuid, String)> = HashSet::new();

    for store in &snapshot.stores {
        let store_id = store_id_by_code[&store.store_code];

        for t in &store.sales_tickets {
            let tkey = format!("{}:{}", store.store_code, t.legacy_ticket_id);
            let ticket_id = deterministic_uuid("sales_ticket", &tkey);
            let mut ticket_number = t.ticket_number.clone();
            if !seen_ticket_numbers.insert((store_id, ticket_number.clone())) {
                ticket_number = format!("{}-{}", t.ticket_number, t.legacy_ticket_id);
                seen_ticket_numbers.insert((store_id, ticket_number.clone()));
            }
            let status = if t.status.eq_ignore_ascii_case("voided") {
                "voided"
            } else {
                "completed"
            };

            sales_tickets.push(SalesTicketRow {
                id: ticket_id,
                store_id,
                ticket_number,
                subtotal_cents: t.subtotal_cents.cents(),
                discount_cents: t.discount_cents.cents(),
                total_cents: t.total_cents.cents(),
                status: status.to_string(),
                is_readonly_archive: true,
                sold_at: t.sold_at,
                created_at: t.sold_at,
            });

            for (idx, item) in t.items.iter().enumerate() {
                let product_id = resolve_or_stub_product(
                    &store.store_code,
                    &item.barcode,
                    &item.product_name,
                    item.unit_price_cents.cents(),
                );
                let barcode_snapshot = if item.barcode.trim().is_empty() {
                    "UNKNOWN".to_string()
                } else {
                    item.barcode.trim().to_string()
                };
                sales_ticket_items.push(SalesTicketItemRow {
                    id: deterministic_uuid("sales_ticket_item", &format!("{tkey}:{idx}")),
                    ticket_id,
                    store_id,
                    product_id,
                    barcode_snapshot,
                    product_name_snapshot: item.product_name.clone(),
                    quantity: item.quantity.max(1),
                    unit_price_cents: item.unit_price_cents.cents(),
                    discount_cents: item.discount_cents.cents(),
                    line_total_cents: item.line_total_cents.cents(),
                    used_wholesale: item.used_wholesale,
                });
            }

            for (idx, pm) in t.payments.iter().enumerate() {
                sales_mixed_payments.push(SalesMixedPaymentRow {
                    id: deterministic_uuid("sales_mixed_payment", &format!("{tkey}:{idx}")),
                    ticket_id,
                    store_id,
                    payment_method: normalize_payment_method(&pm.payment_method),
                    amount_cents: pm.amount_cents.cents(),
                    tendered_cents: pm.tendered_cents.cents(),
                    change_cents: pm.change_cents.cents(),
                    reference: pm.reference.clone(),
                });
            }
        }

        let mut corte_id_by_legacy: HashMap<i64, Uuid> = HashMap::new();
        for c in &store.cortes {
            let cid = deterministic_uuid(
                "corte",
                &format!("{}:{}", store.store_code, c.legacy_corte_id),
            );
            corte_id_by_legacy.insert(c.legacy_corte_id, cid);
            cortes.push(CorteRow {
                id: cid,
                store_id,
                opened_at: c.opened_at,
                closed_at: c.closed_at,
                opening_cash_cents: c.opening_cash_cents.cents(),
                cash_sales_cents: c.cash_sales_cents.cents(),
                card_sales_cents: c.card_sales_cents.cents(),
                other_sales_cents: c.other_sales_cents.cents(),
                layaway_payments_cents: c.layaway_payments_cents.cents(),
                cash_in_cents: c.cash_in_cents.cents(),
                cash_out_cents: c.cash_out_cents.cents(),
                expected_cash_cents: c.expected_cash_cents.cents(),
                counted_cash_cents: c.counted_cash_cents.cents(),
                difference_cents: c.difference_cents.cents(),
                is_readonly_archive: true,
                notes: c.notes.clone(),
            });
        }

        for m in &store.cash_movements {
            let corte_id = m
                .legacy_corte_id
                .and_then(|legacy_cid| corte_id_by_legacy.get(&legacy_cid).copied());
            let reason = if m.reason.trim().is_empty() {
                "(migrated)".to_string()
            } else {
                m.reason.trim().to_string()
            };
            cash_movements.push(CashMovementRow {
                id: deterministic_uuid(
                    "cash_movement",
                    &format!("{}:{}", store.store_code, m.legacy_movement_id),
                ),
                store_id,
                corte_id,
                movement_type: normalize_movement_type(&m.movement_type),
                amount_cents: m.amount_cents.cents().max(0),
                reason,
                created_at: m.created_at,
            });
        }
    }

    Ok(MigrationBundle {
        cleaned,
        outcomes,
        stores,
        departments,
        products,
        stub_products_created,
        inventory,
        inventory_movements,
        clients,
        layaways,
        layaway_items,
        layaway_payments,
        layaways_written_off,
        sales_tickets,
        sales_ticket_items,
        sales_mixed_payments,
        cortes,
        cash_movements,
    })
}

async fn load_postgres(
    pool: &PgPool,
    bundle: &MigrationBundle,
    now: DateTime<Utc>,
) -> Result<HashMap<Uuid, String>> {
    pos_core::db::postgres::apply_migrations(pool)
        .await
        .context("applying PostgreSQL migrations")?;

    let mut tx: Transaction<'_, Postgres> = pool.begin().await?;
    let mut store_tokens = HashMap::with_capacity(bundle.stores.len());

    for s in &bundle.stores {
        let token = generate_store_bearer_token();
        let token_hash = pos_core::crypto::sha256_hex(token.as_bytes());
        sqlx::query(
            "INSERT INTO stores (id, code, name, role, api_token_hash, is_active, last_sync_at, created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, TRUE, $6, $6, $6)
             ON CONFLICT (id) DO UPDATE
             SET api_token_hash = EXCLUDED.api_token_hash,
                 last_sync_at = EXCLUDED.last_sync_at,
                 updated_at = EXCLUDED.updated_at",
        )
        .bind(s.id)
        .bind(&s.code)
        .bind(&s.name)
        .bind(&s.role)
        .bind(&token_hash)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO app_settings (store_id, key, value_json, updated_at)
             VALUES ($1, 'archive_revision', $2, $3)
             ON CONFLICT (store_id, key) DO NOTHING",
        )
        .bind(s.id)
        .bind(serde_json::json!(1))
        .bind(now)
        .execute(&mut *tx)
        .await?;
        store_tokens.insert(s.id, token);
    }

    for d in &bundle.departments {
        sqlx::query(
            "INSERT INTO departments (id, name, origin_type, updated_at, deleted_at)
             VALUES ($1, $2, $3, $4, NULL)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(d.id)
        .bind(&d.name)
        .bind(&d.origin_type)
        .bind(d.updated_at)
        .execute(&mut *tx)
        .await?;
    }

    for p in &bundle.products {
        sqlx::query(
            "INSERT INTO products (
                id, barcode, name, department_id, origin_type, cost_cents, price_cents, wholesale_cents,
                wholesale_min_qty, tracks_inventory, min_stock, price_updated_at,
                price_updated_by_store_id, is_active, created_at, updated_at, size, color
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(p.id)
        .bind(&p.barcode)
        .bind(&p.name)
        .bind(p.department_id)
        .bind(&p.origin_type)
        .bind(p.cost_cents)
        .bind(p.price_cents)
        .bind(p.wholesale_cents)
        .bind(p.wholesale_min_qty)
        .bind(p.tracks_inventory)
        .bind(p.min_stock)
        .bind(p.price_updated_at)
        .bind(p.price_updated_by_store_id)
        .bind(p.is_active)
        .bind(p.created_at)
        .bind(p.updated_at)
        .bind(&p.size)
        .bind(&p.color)
        .execute(&mut *tx)
        .await?;
    }

    for inv in &bundle.inventory {
        sqlx::query(
            "INSERT INTO store_inventory (store_id, product_id, quantity, min_stock, updated_at)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (store_id, product_id) DO NOTHING",
        )
        .bind(inv.store_id)
        .bind(inv.product_id)
        .bind(inv.quantity)
        .bind(inv.min_stock)
        .bind(inv.updated_at)
        .execute(&mut *tx)
        .await?;
    }

    for mv in &bundle.inventory_movements {
        sqlx::query(
            "INSERT INTO inventory_movements (
                id, event_id, store_id, product_id, delta, reason, reference_id,
                authorized_by_store_id, cashier_id, created_at
             ) VALUES ($1, $2, $3, $4, $5, $6, NULL, $7, NULL, $8)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(mv.id)
        .bind(mv.event_id)
        .bind(mv.store_id)
        .bind(mv.product_id)
        .bind(mv.delta)
        .bind(&mv.reason)
        .bind(mv.authorized_by_store_id)
        .bind(mv.created_at)
        .execute(&mut *tx)
        .await?;
    }

    for c in &bundle.clients {
        sqlx::query(
            "INSERT INTO clients (id, store_id, full_name, phone, address, notes, created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(c.id)
        .bind(c.store_id)
        .bind(&c.full_name)
        .bind(&c.phone)
        .bind(&c.address)
        .bind(&c.notes)
        .bind(c.created_at)
        .bind(c.updated_at)
        .execute(&mut *tx)
        .await?;
    }

    for l in &bundle.layaways {
        sqlx::query(
            "INSERT INTO layaways (
                id, store_id, client_id, client_name_snapshot, ticket_number, status,
                total_cents, paid_cents, remaining_cents, stock_already_deducted,
                cashier_id, opened_at, paid_at, is_readonly_archive, updated_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, NULL, $11, $12, $13, $14)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(l.id)
        .bind(l.store_id)
        .bind(l.client_id)
        .bind(&l.client_name_snapshot)
        .bind(&l.ticket_number)
        .bind(&l.status)
        .bind(l.total_cents)
        .bind(l.paid_cents)
        .bind(l.remaining_cents)
        .bind(l.stock_already_deducted)
        .bind(l.opened_at)
        .bind(l.paid_at)
        .bind(l.is_readonly_archive)
        .bind(l.updated_at)
        .execute(&mut *tx)
        .await?;
    }

    for item in &bundle.layaway_items {
        sqlx::query(
            "INSERT INTO layaway_items (
                id, layaway_id, product_id, barcode_snapshot, product_name_snapshot,
                quantity, unit_price_cents, line_total_cents
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(item.id)
        .bind(item.layaway_id)
        .bind(item.product_id)
        .bind(&item.barcode_snapshot)
        .bind(&item.product_name_snapshot)
        .bind(item.quantity)
        .bind(item.unit_price_cents)
        .bind(item.line_total_cents)
        .execute(&mut *tx)
        .await?;
    }

    for lp in &bundle.layaway_payments {
        sqlx::query(
            "INSERT INTO layaway_payments (
                id, layaway_id, store_id, amount_cents, payment_method, reference, cashier_id, paid_at
             ) VALUES ($1, $2, $3, $4, $5, $6, NULL, $7)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(lp.id)
        .bind(lp.layaway_id)
        .bind(lp.store_id)
        .bind(lp.amount_cents)
        .bind(&lp.payment_method)
        .bind(&lp.reference)
        .bind(lp.paid_at)
        .execute(&mut *tx)
        .await?;
    }

    for t in &bundle.sales_tickets {
        sqlx::query(
            "INSERT INTO sales_tickets (
                id, store_id, ticket_number, cashier_id, subtotal_cents, discount_cents,
                total_cents, status, is_readonly_archive, sold_at, created_at
             ) VALUES ($1, $2, $3, NULL, $4, $5, $6, $7, $8, $9, $10)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(t.id)
        .bind(t.store_id)
        .bind(&t.ticket_number)
        .bind(t.subtotal_cents)
        .bind(t.discount_cents)
        .bind(t.total_cents)
        .bind(&t.status)
        .bind(t.is_readonly_archive)
        .bind(t.sold_at)
        .bind(t.created_at)
        .execute(&mut *tx)
        .await?;
    }

    for item in &bundle.sales_ticket_items {
        sqlx::query(
            "INSERT INTO sales_ticket_items (
                id, ticket_id, product_id, barcode_snapshot, product_name_snapshot,
                quantity, unit_price_cents, discount_cents, line_total_cents, used_wholesale
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(item.id)
        .bind(item.ticket_id)
        .bind(item.product_id)
        .bind(&item.barcode_snapshot)
        .bind(&item.product_name_snapshot)
        .bind(item.quantity)
        .bind(item.unit_price_cents)
        .bind(item.discount_cents)
        .bind(item.line_total_cents)
        .bind(item.used_wholesale)
        .execute(&mut *tx)
        .await?;
    }

    for pm in &bundle.sales_mixed_payments {
        sqlx::query(
            "INSERT INTO sales_mixed_payments (
                id, ticket_id, payment_method, amount_cents, tendered_cents, change_cents, reference
             ) VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(pm.id)
        .bind(pm.ticket_id)
        .bind(&pm.payment_method)
        .bind(pm.amount_cents)
        .bind(pm.tendered_cents)
        .bind(pm.change_cents)
        .bind(&pm.reference)
        .execute(&mut *tx)
        .await?;
    }

    for c in &bundle.cortes {
        sqlx::query(
            "INSERT INTO cortes (
                id, store_id, cashier_id, opened_at, closed_at, opening_cash_cents,
                cash_sales_cents, card_sales_cents, other_sales_cents, layaway_payments_cents,
                cash_in_cents, cash_out_cents, expected_cash_cents, counted_cash_cents,
                difference_cents, is_readonly_archive, notes
             ) VALUES ($1, $2, NULL, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(c.id)
        .bind(c.store_id)
        .bind(c.opened_at)
        .bind(c.closed_at)
        .bind(c.opening_cash_cents)
        .bind(c.cash_sales_cents)
        .bind(c.card_sales_cents)
        .bind(c.other_sales_cents)
        .bind(c.layaway_payments_cents)
        .bind(c.cash_in_cents)
        .bind(c.cash_out_cents)
        .bind(c.expected_cash_cents)
        .bind(c.counted_cash_cents)
        .bind(c.difference_cents)
        .bind(c.is_readonly_archive)
        .bind(&c.notes)
        .execute(&mut *tx)
        .await?;
    }

    for m in &bundle.cash_movements {
        sqlx::query(
            "INSERT INTO cash_movements (
                id, store_id, corte_id, movement_type, amount_cents, reason, cashier_id, created_at
             ) VALUES ($1, $2, $3, $4, $5, $6, NULL, $7)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(m.id)
        .bind(m.store_id)
        .bind(m.corte_id)
        .bind(&m.movement_type)
        .bind(m.amount_cents)
        .bind(&m.reason)
        .bind(m.created_at)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(store_tokens)
}

fn export_store_sqlite(
    db_path: &Path,
    target_store: &StoreRow,
    bundle: &MigrationBundle,
    now: DateTime<Utc>,
    server_url: &str,
    sync_token: &str,
) -> Result<()> {
    if db_path.exists() {
        fs::remove_file(db_path)
            .with_context(|| format!("removing pre-existing {}", db_path.display()))?;
    }
    let mut conn = Connection::open(db_path)
        .with_context(|| format!("opening SQLite db {}", db_path.display()))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    pos_core::db::sqlite::apply_migrations(&conn)
        .with_context(|| format!("applying SQLite migrations to {}", db_path.display()))?;

    let tx = conn.transaction()?;
    let now_str = now.to_rfc3339();
    let target_store_id = target_store.id;

    {
        let mut stmt = tx.prepare(
            "INSERT INTO stores (id, code, name, role, is_active, last_sync_at, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 1, ?5, ?5, ?5)",
        )?;
        for s in &bundle.stores {
            stmt.execute(params![s.id.to_string(), s.code, s.name, s.role, now_str,])?;
        }
    }

    {
        let mut stmt = tx.prepare(
            "INSERT INTO departments (id, name, origin_type, updated_at, deleted_at)
             VALUES (?1, ?2, ?3, ?4, NULL)",
        )?;
        for d in &bundle.departments {
            stmt.execute(params![
                d.id.to_string(),
                d.name,
                d.origin_type,
                d.updated_at.to_rfc3339(),
            ])?;
        }
    }

    {
        let mut stmt = tx.prepare(
            "INSERT INTO products (
                id, barcode, name, department_id, origin_type, cost_cents, price_cents, wholesale_cents,
                wholesale_min_qty, tracks_inventory, min_stock, price_updated_at,
                price_updated_by_store_id, is_active, created_at, updated_at, size, color
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
        )?;
        for p in &bundle.products {
            stmt.execute(params![
                p.id.to_string(),
                p.barcode,
                p.name,
                p.department_id.map(|u| u.to_string()),
                p.origin_type,
                p.cost_cents,
                p.price_cents,
                p.wholesale_cents,
                p.wholesale_min_qty,
                i32::from(p.tracks_inventory),
                p.min_stock,
                p.price_updated_at.to_rfc3339(),
                p.price_updated_by_store_id.to_string(),
                i32::from(p.is_active),
                p.created_at.to_rfc3339(),
                p.updated_at.to_rfc3339(),
                p.size,
                p.color,
            ])?;
        }
    }

    if bundle.cleaned {
        // Splits are local to the shop. Merged barcodes work at every shop.
        let codes: HashSet<_> = bundle.products.iter().map(|p| p.barcode.as_str()).collect();
        let mut alias = tx.prepare(
            "INSERT OR IGNORE INTO legacy_scan_aliases (barcode,product_id) VALUES (?1,?2)",
        )?;
        for row in &bundle.outcomes {
            // Generic price lookups retain source history without shadowing the shared scan.
            if row.target_barcode
                == crate::cleanup::lookup_reference(&row.source_barcode, &row.store)
            {
                continue;
            }
            if row.source_barcode != row.target_barcode
                && (row.store == target_store.code || !codes.contains(row.source_barcode.as_str()))
            {
                alias.execute(params![row.source_barcode, row.product_id.to_string()])?;
            }
        }
    }

    {
        let mut stmt = tx.prepare(
            "INSERT INTO store_inventory (store_id, product_id, quantity, min_stock, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for inv in &bundle.inventory {
            stmt.execute(params![
                inv.store_id.to_string(),
                inv.product_id.to_string(),
                inv.quantity,
                inv.min_stock,
                inv.updated_at.to_rfc3339(),
            ])?;
        }
    }

    {
        let mut stmt = tx.prepare(
            "INSERT INTO inventory_movements (
                id, event_id, store_id, product_id, delta, reason, reference_id,
                authorized_by_store_id, cashier_id, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, NULL, ?8)",
        )?;
        for mv in bundle
            .inventory_movements
            .iter()
            .filter(|r| r.store_id == target_store_id)
        {
            stmt.execute(params![
                mv.id.to_string(),
                mv.event_id.to_string(),
                mv.store_id.to_string(),
                mv.product_id.to_string(),
                mv.delta,
                mv.reason,
                mv.authorized_by_store_id.to_string(),
                mv.created_at.to_rfc3339(),
            ])?;
        }
    }

    {
        let mut stmt = tx.prepare(
            "INSERT INTO clients (id, store_id, full_name, phone, address, notes, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?;
        for c in bundle
            .clients
            .iter()
            .filter(|r| r.store_id == target_store_id)
        {
            stmt.execute(params![
                c.id.to_string(),
                c.store_id.to_string(),
                c.full_name,
                c.phone,
                c.address,
                c.notes,
                c.created_at.to_rfc3339(),
                c.updated_at.to_rfc3339(),
            ])?;
        }
    }

    let mut included_layaway_ids = HashSet::new();
    {
        let mut stmt = tx.prepare(
            "INSERT INTO layaways (
                id, store_id, client_id, client_name_snapshot, ticket_number, status,
                total_cents, paid_cents, remaining_cents, stock_already_deducted,
                cashier_id, opened_at, paid_at, is_readonly_archive, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, ?11, ?12, ?13, ?14)",
        )?;
        for l in bundle
            .layaways
            .iter()
            .filter(|r| r.store_id == target_store_id || r.status == "open" || r.status == "paid")
        {
            let is_local = l.store_id == target_store_id;
            included_layaway_ids.insert(l.id);
            stmt.execute(params![
                l.id.to_string(),
                l.store_id.to_string(),
                is_local.then(|| l.client_id.to_string()),
                l.client_name_snapshot,
                l.ticket_number,
                l.status,
                l.total_cents,
                l.paid_cents,
                l.remaining_cents,
                i32::from(l.stock_already_deducted),
                l.opened_at.to_rfc3339(),
                l.paid_at.map(|t| t.to_rfc3339()),
                if is_local {
                    i32::from(l.is_readonly_archive)
                } else {
                    1
                },
                l.updated_at.to_rfc3339(),
            ])?;
        }
    }

    {
        let mut stmt = tx.prepare(
            "INSERT INTO layaway_items (
                id, layaway_id, product_id, barcode_snapshot, product_name_snapshot,
                quantity, unit_price_cents, line_total_cents
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?;
        for item in bundle
            .layaway_items
            .iter()
            .filter(|r| included_layaway_ids.contains(&r.layaway_id))
        {
            stmt.execute(params![
                item.id.to_string(),
                item.layaway_id.to_string(),
                item.product_id.to_string(),
                item.barcode_snapshot,
                item.product_name_snapshot,
                item.quantity,
                item.unit_price_cents,
                item.line_total_cents,
            ])?;
        }
    }

    {
        let mut stmt = tx.prepare(
            "INSERT INTO layaway_payments (
                id, layaway_id, store_id, amount_cents, payment_method, reference, cashier_id, paid_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7)",
        )?;
        for lp in bundle
            .layaway_payments
            .iter()
            .filter(|r| r.store_id == target_store_id)
        {
            stmt.execute(params![
                lp.id.to_string(),
                lp.layaway_id.to_string(),
                lp.store_id.to_string(),
                lp.amount_cents,
                lp.payment_method,
                lp.reference,
                lp.paid_at.to_rfc3339(),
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
        for t in &bundle.sales_tickets {
            stmt.execute(params![
                t.id.to_string(),
                t.store_id.to_string(),
                t.ticket_number,
                t.subtotal_cents,
                t.discount_cents,
                t.total_cents,
                t.status,
                if t.store_id == target_store_id {
                    i32::from(t.is_readonly_archive)
                } else {
                    1
                },
                t.sold_at.to_rfc3339(),
                t.created_at.to_rfc3339(),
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
        for item in &bundle.sales_ticket_items {
            stmt.execute(params![
                item.id.to_string(),
                item.ticket_id.to_string(),
                item.product_id.to_string(),
                item.barcode_snapshot,
                item.product_name_snapshot,
                item.quantity,
                item.unit_price_cents,
                item.discount_cents,
                item.line_total_cents,
                i32::from(item.used_wholesale),
            ])?;
        }
    }

    {
        let mut stmt = tx.prepare(
            "INSERT INTO sales_mixed_payments (
                id, ticket_id, payment_method, amount_cents, tendered_cents, change_cents, reference
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        for pm in &bundle.sales_mixed_payments {
            stmt.execute(params![
                pm.id.to_string(),
                pm.ticket_id.to_string(),
                pm.payment_method,
                pm.amount_cents,
                pm.tendered_cents,
                pm.change_cents,
                pm.reference,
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
        for c in bundle
            .cortes
            .iter()
            .filter(|r| r.store_id == target_store_id)
        {
            stmt.execute(params![
                c.id.to_string(),
                c.store_id.to_string(),
                c.opened_at.to_rfc3339(),
                c.closed_at.map(|t| t.to_rfc3339()),
                c.opening_cash_cents,
                c.cash_sales_cents,
                c.card_sales_cents,
                c.other_sales_cents,
                c.layaway_payments_cents,
                c.cash_in_cents,
                c.cash_out_cents,
                c.expected_cash_cents,
                c.counted_cash_cents,
                c.difference_cents,
                i32::from(c.is_readonly_archive),
                c.notes,
            ])?;
        }
    }

    {
        let mut stmt = tx.prepare(
            "INSERT INTO cash_movements (
                id, store_id, corte_id, movement_type, amount_cents, reason, cashier_id, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7)",
        )?;
        for m in bundle
            .cash_movements
            .iter()
            .filter(|r| r.store_id == target_store_id)
        {
            stmt.execute(params![
                m.id.to_string(),
                m.store_id.to_string(),
                m.corte_id.map(|u| u.to_string()),
                m.movement_type,
                m.amount_cents,
                m.reason,
                m.created_at.to_rfc3339(),
            ])?;
        }
    }

    let sync_state_key = format!("last_pulled_seq:{target_store_id}");
    tx.execute(
        "INSERT OR REPLACE INTO sync_state (key, value, updated_at)
         VALUES (?1, '0', ?2)",
        params![sync_state_key, now_str],
    )?;
    for s in &bundle.stores {
        let rev_key = format!("archive_rev:{}", s.id);
        tx.execute(
            "INSERT OR REPLACE INTO sync_state (key, value, updated_at)
             VALUES (?1, '1', ?2)",
            params![rev_key, now_str],
        )?;
    }

    let store_id_str = target_store_id.to_string();
    let app_settings = [
        ("active_store_id", serde_json::to_string(&store_id_str)?),
        (
            "active_store_name",
            serde_json::to_string(&target_store.name)?,
        ),
        ("store_role", serde_json::to_string(&target_store.role)?),
        ("server_url", serde_json::to_string(server_url)?),
        ("sync_token", serde_json::to_string(sync_token)?),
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
    Ok(())
}

fn load_snapshot_and_bundle(
    plan_dir: &Path,
    catalog_cleanup: bool,
) -> Result<(PlanSnapshot, MigrationBundle)> {
    let snapshot_path = plan_dir.join("plan-snapshot.json");
    let raw_snapshot = fs::read_to_string(&snapshot_path)
        .with_context(|| format!("reading {}", snapshot_path.display()))?;
    let snapshot: PlanSnapshot = serde_json::from_str(&raw_snapshot)
        .with_context(|| format!("parsing {}", snapshot_path.display()))?;

    let merges_csv = plan_dir.join("product-merges.csv");
    let product_overrides = if merges_csv.exists() {
        Some(read_product_merges_csv(&merges_csv)?)
    } else {
        None
    };

    let layaways_csv = plan_dir.join("layaway-review.csv");
    let layaway_overrides = if layaways_csv.exists() {
        Some(read_layaway_review_csv(&layaways_csv)?)
    } else {
        None
    };

    let approved = plan_dir.join("cleanup-approved.csv");
    let cleanup = if approved.exists() {
        Some(crate::cleanup::approved(&snapshot, &fs::read(approved)?)?)
    } else if catalog_cleanup {
        let (catalog, review) = crate::cleanup::propose(&snapshot)?;
        if fs::read(plan_dir.join("cleanup-review.csv"))? != review {
            bail!("cleanup-review.csv changed or is stale; inspect again before applying");
        }
        Some(catalog)
    } else {
        None
    };
    let bundle = build_migration_bundle(
        &snapshot,
        cleanup,
        product_overrides.as_ref(),
        layaway_overrides.as_ref(),
    )?;

    Ok((snapshot, bundle))
}

fn export_bundle_sqlite_dir(
    bundle: &MigrationBundle,
    generated_at: DateTime<Utc>,
    export_sqlite_dir: &Path,
    server_url: &str,
    store_tokens: Option<&HashMap<Uuid, String>>,
) -> Result<ApplyReport> {
    fs::create_dir_all(export_sqlite_dir).with_context(|| {
        format!(
            "creating SQLite export directory {}",
            export_sqlite_dir.display()
        )
    })?;

    let mut sqlite_files = Vec::with_capacity(bundle.stores.len());
    for store in &bundle.stores {
        let filename = format!("pos-{}.db", store.code);
        let db_path = export_sqlite_dir.join(filename);
        let sync_token = store_tokens
            .and_then(|tokens| tokens.get(&store.id))
            .map(String::as_str)
            .unwrap_or("");
        export_store_sqlite(
            &db_path,
            store,
            bundle,
            generated_at,
            server_url,
            sync_token,
        )?;
        sqlite_files.push(db_path);

        if let Some(tokens) = store_tokens {
            if let Some(bearer_token) = tokens.get(&store.id) {
                let sidecar = StoreCredentialsSidecar {
                    store_id: store.id,
                    store_code: store.code.clone(),
                    master_api_url: server_url.to_string(),
                    bearer_token: bearer_token.clone(),
                };
                let cred_path =
                    export_sqlite_dir.join(format!("store-credentials-{}.json", store.code));
                let cred_json = serde_json::to_string_pretty(&sidecar)
                    .context("serializing StoreCredentialsSidecar")?;
                fs::write(&cred_path, format!("{cred_json}\n"))
                    .with_context(|| format!("writing {}", cred_path.display()))?;
            }
        }
    }

    crate::outcomes::write(export_sqlite_dir, &bundle.outcomes)?;
    Ok(ApplyReport {
        stores_loaded: bundle.stores.len(),
        departments_loaded: bundle.departments.len(),
        products_loaded: bundle.products.len(),
        stub_products_created: bundle.stub_products_created,
        inventory_rows_loaded: bundle.inventory.len(),
        layaways_imported: bundle.layaways.len(),
        layaways_written_off: bundle.layaways_written_off,
        sales_tickets_loaded: bundle.sales_tickets.len(),
        cortes_loaded: bundle.cortes.len(),
        cash_movements_loaded: bundle.cash_movements.len(),
        sqlite_files,
    })
}

/// Applies a reviewed `inspect` plan directory into PostgreSQL and per-store SQLite databases.
pub async fn apply_plan(
    plan_dir: &Path,
    postgres_url: &str,
    export_sqlite_dir: &Path,
    server_url: &str,
) -> Result<ApplyReport> {
    apply_plan_with_cleanup(plan_dir, postgres_url, export_sqlite_dir, server_url, false).await
}

pub async fn apply_plan_with_cleanup(
    plan_dir: &Path,
    postgres_url: &str,
    export_sqlite_dir: &Path,
    server_url: &str,
    catalog_cleanup: bool,
) -> Result<ApplyReport> {
    let (snapshot, bundle) = load_snapshot_and_bundle(plan_dir, catalog_cleanup)?;

    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(postgres_url)
        .await
        .with_context(|| format!("connecting to PostgreSQL {postgres_url}"))?;

    let store_tokens = load_postgres(&pool, &bundle, snapshot.generated_at).await?;

    export_bundle_sqlite_dir(
        &bundle,
        snapshot.generated_at,
        export_sqlite_dir,
        server_url,
        Some(&store_tokens),
    )
}

/// Applies a reviewed `inspect` plan directory to per-store SQLite databases only, skipping PostgreSQL.
pub fn apply_plan_sqlite_only(plan_dir: &Path, export_sqlite_dir: &Path) -> Result<ApplyReport> {
    apply_plan_sqlite_only_with_cleanup(plan_dir, export_sqlite_dir, false)
}

pub fn apply_plan_sqlite_only_with_cleanup(
    plan_dir: &Path,
    export_sqlite_dir: &Path,
    catalog_cleanup: bool,
) -> Result<ApplyReport> {
    let (snapshot, bundle) = load_snapshot_and_bundle(plan_dir, catalog_cleanup)?;
    export_bundle_sqlite_dir(&bundle, snapshot.generated_at, export_sqlite_dir, "", None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn sample_bundle_and_dir() -> (TempDir, MigrationBundle, DateTime<Utc>) {
        let dir = TempDir::new().unwrap();
        let now = Utc::now();
        let store_id = deterministic_uuid("store", "master");
        let bundle = MigrationBundle {
            cleaned: false,
            outcomes: vec![],
            stores: vec![StoreRow {
                id: store_id,
                code: "master".to_string(),
                name: "Sucursal Matriz".to_string(),
                role: "master".to_string(),
            }],
            departments: vec![],
            products: vec![],
            stub_products_created: 0,
            inventory: vec![],
            inventory_movements: vec![],
            clients: vec![],
            layaways: vec![],
            layaway_items: vec![],
            layaway_payments: vec![],
            layaways_written_off: 0,
            sales_tickets: vec![],
            sales_ticket_items: vec![],
            sales_mixed_payments: vec![],
            cortes: vec![],
            cash_movements: vec![],
        };
        (dir, bundle, now)
    }

    #[test]
    fn generated_bearer_token_is_64_hex_and_hashes_with_sha256() {
        let t1 = generate_store_bearer_token();
        let t2 = generate_store_bearer_token();
        assert_eq!(t1.len(), 64);
        assert!(t1.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
        assert_ne!(t1, t2);
        let h1 = pos_core::crypto::sha256_hex(t1.as_bytes());
        assert_eq!(h1.len(), 64);
        assert_eq!(h1, pos_core::crypto::sha256_hex(t1.as_bytes()));
    }

    #[test]
    fn export_bundle_with_tokens_writes_settings_sync_state_and_sidecar() {
        let (dir, bundle, now) = sample_bundle_and_dir();
        let store = &bundle.stores[0];
        let token = generate_store_bearer_token();
        let mut tokens = HashMap::new();
        tokens.insert(store.id, token.clone());
        let server_url = "https://master.tailnet.ts.net:8443";

        export_bundle_sqlite_dir(&bundle, now, dir.path(), server_url, Some(&tokens)).unwrap();

        let conn = Connection::open(dir.path().join("pos-master.db")).unwrap();
        let seq_key = format!("last_pulled_seq:{}", store.id);
        let seq: String = conn
            .query_row(
                "SELECT value FROM sync_state WHERE key = ?1",
                params![seq_key],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(seq, "0");

        let get_setting = |key: &str| -> String {
            conn.query_row(
                "SELECT value_json FROM app_settings WHERE store_id = ?1 AND key = ?2",
                params![store.id.to_string(), key],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(
            get_setting("server_url"),
            serde_json::to_string(server_url).unwrap()
        );
        assert_eq!(
            get_setting("sync_token"),
            serde_json::to_string(&token).unwrap()
        );

        let sidecar_path = dir.path().join("store-credentials-master.json");
        assert!(sidecar_path.exists());
        let raw: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&sidecar_path).unwrap()).unwrap();
        assert_eq!(raw["store_id"], store.id.to_string());
        assert_eq!(raw["store_code"], "master");
        assert_eq!(raw["master_api_url"], server_url);
        assert_eq!(raw["bearer_token"], token);
    }

    #[test]
    fn export_bundle_sqlite_only_writes_empty_settings_and_no_sidecar() {
        let (dir, bundle, now) = sample_bundle_and_dir();
        let store = &bundle.stores[0];

        export_bundle_sqlite_dir(&bundle, now, dir.path(), "", None).unwrap();

        assert!(!dir.path().join("store-credentials-master.json").exists());
        let conn = Connection::open(dir.path().join("pos-master.db")).unwrap();
        let get_setting = |key: &str| -> String {
            conn.query_row(
                "SELECT value_json FROM app_settings WHERE store_id = ?1 AND key = ?2",
                params![store.id.to_string(), key],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(get_setting("server_url"), "\"\"");
        assert_eq!(get_setting("sync_token"), "\"\"");
    }

    #[test]
    fn export_bundle_writes_multi_store_archive_with_valid_foreign_keys() {
        let dir = TempDir::new().unwrap();
        let now = Utc::now();
        let master_id = deterministic_uuid("store", "master");
        let negro_id = deterministic_uuid("store", "negro");
        let dept_id = deterministic_uuid("department", "reventa > camisas");
        let prod_id = deterministic_uuid("product", "CAM1");
        let client_negro = deterministic_uuid("client", "negro:1");
        let lay_open = deterministic_uuid("layaway", "negro:1");
        let lay_paid = deterministic_uuid("layaway", "negro:2");
        let lay_cancelled = deterministic_uuid("layaway", "negro:3");
        let ticket_negro = deterministic_uuid("sales_ticket", "negro:1");
        let corte_negro = deterministic_uuid("corte", "negro:1");

        let bundle = MigrationBundle {
            cleaned: false,
            outcomes: vec![],
            stores: vec![
                StoreRow {
                    id: master_id,
                    code: "master".to_string(),
                    name: "Matriz".to_string(),
                    role: "master".to_string(),
                },
                StoreRow {
                    id: negro_id,
                    code: "negro".to_string(),
                    name: "Negro".to_string(),
                    role: "satellite".to_string(),
                },
            ],
            departments: vec![DepartmentRow {
                id: dept_id,
                name: "Reventa > Camisas".to_string(),
                origin_type: "resale".to_string(),
                updated_at: now,
            }],
            products: vec![ProductRow {
                id: prod_id,
                barcode: "CAM1".to_string(),
                name: "Camisa Vaquera".to_string(),
                size: None,
                color: None,
                department_id: Some(dept_id),
                origin_type: None,
                cost_cents: 1000,
                price_cents: 2000,
                wholesale_cents: 1800,
                wholesale_min_qty: 1,
                tracks_inventory: true,
                min_stock: 0,
                price_updated_at: now,
                price_updated_by_store_id: master_id,
                is_active: true,
                created_at: now,
                updated_at: now,
            }],
            stub_products_created: 0,
            inventory: vec![InventoryRow {
                store_id: negro_id,
                product_id: prod_id,
                quantity: 7,
                min_stock: 1,
                updated_at: now,
            }],
            inventory_movements: vec![InventoryMovementRow {
                id: deterministic_uuid("inv_movement", "negro:CAM1"),
                event_id: deterministic_uuid("inv_movement_event", "negro:CAM1"),
                store_id: negro_id,
                product_id: prod_id,
                delta: 7,
                reason: "master_adjustment".to_string(),
                authorized_by_store_id: master_id,
                created_at: now,
            }],
            clients: vec![ClientRow {
                id: client_negro,
                store_id: negro_id,
                full_name: "Cliente Negro".to_string(),
                phone: None,
                address: None,
                notes: None,
                created_at: now,
                updated_at: now,
            }],
            layaways: vec![
                LayawayRow {
                    id: lay_open,
                    store_id: negro_id,
                    client_id: client_negro,
                    client_name_snapshot: "Cliente Abierto".to_string(),
                    ticket_number: Some("LEG-1".to_string()),
                    status: "open".to_string(),
                    total_cents: 2000,
                    paid_cents: 500,
                    remaining_cents: 1500,
                    stock_already_deducted: true,
                    opened_at: now,
                    paid_at: None,
                    is_readonly_archive: false,
                    updated_at: now,
                },
                LayawayRow {
                    id: lay_paid,
                    store_id: negro_id,
                    client_id: client_negro,
                    client_name_snapshot: "Cliente Pagado".to_string(),
                    ticket_number: Some("LEG-2".to_string()),
                    status: "paid".to_string(),
                    total_cents: 2000,
                    paid_cents: 2000,
                    remaining_cents: 0,
                    stock_already_deducted: true,
                    opened_at: now,
                    paid_at: Some(now),
                    is_readonly_archive: false,
                    updated_at: now,
                },
                LayawayRow {
                    id: lay_cancelled,
                    store_id: negro_id,
                    client_id: client_negro,
                    client_name_snapshot: "Cliente Cancelado".to_string(),
                    ticket_number: Some("LEG-3".to_string()),
                    status: "cancelled".to_string(),
                    total_cents: 2000,
                    paid_cents: 0,
                    remaining_cents: 0,
                    stock_already_deducted: true,
                    opened_at: now,
                    paid_at: None,
                    is_readonly_archive: false,
                    updated_at: now,
                },
            ],
            layaway_items: vec![
                LayawayItemRow {
                    id: deterministic_uuid("layaway_item", "negro:1:0"),
                    layaway_id: lay_open,
                    store_id: negro_id,
                    product_id: prod_id,
                    barcode_snapshot: "CAM1".to_string(),
                    product_name_snapshot: "Camisa Vaquera".to_string(),
                    quantity: 1,
                    unit_price_cents: 2000,
                    line_total_cents: 2000,
                },
                LayawayItemRow {
                    id: deterministic_uuid("layaway_item", "negro:3:0"),
                    layaway_id: lay_cancelled,
                    store_id: negro_id,
                    product_id: prod_id,
                    barcode_snapshot: "CAM1".to_string(),
                    product_name_snapshot: "Camisa Vaquera".to_string(),
                    quantity: 1,
                    unit_price_cents: 2000,
                    line_total_cents: 2000,
                },
            ],
            layaway_payments: vec![],
            layaways_written_off: 0,
            sales_tickets: vec![SalesTicketRow {
                id: ticket_negro,
                store_id: negro_id,
                ticket_number: "T-1".to_string(),
                subtotal_cents: 2000,
                discount_cents: 0,
                total_cents: 2000,
                status: "completed".to_string(),
                is_readonly_archive: false,
                sold_at: now,
                created_at: now,
            }],
            sales_ticket_items: vec![SalesTicketItemRow {
                id: deterministic_uuid("sales_ticket_item", "negro:1:0"),
                ticket_id: ticket_negro,
                store_id: negro_id,
                product_id: prod_id,
                barcode_snapshot: "CAM1".to_string(),
                product_name_snapshot: "Camisa Vaquera".to_string(),
                quantity: 1,
                unit_price_cents: 2000,
                discount_cents: 0,
                line_total_cents: 2000,
                used_wholesale: false,
            }],
            sales_mixed_payments: vec![SalesMixedPaymentRow {
                id: deterministic_uuid("sales_mixed_payment", "negro:1:0"),
                ticket_id: ticket_negro,
                store_id: negro_id,
                payment_method: "cash".to_string(),
                amount_cents: 2000,
                tendered_cents: 2000,
                change_cents: 0,
                reference: None,
            }],
            cortes: vec![CorteRow {
                id: corte_negro,
                store_id: negro_id,
                opened_at: now,
                closed_at: Some(now),
                opening_cash_cents: 0,
                cash_sales_cents: 2000,
                card_sales_cents: 0,
                other_sales_cents: 0,
                layaway_payments_cents: 0,
                cash_in_cents: 0,
                cash_out_cents: 0,
                expected_cash_cents: 2000,
                counted_cash_cents: 2000,
                difference_cents: 0,
                is_readonly_archive: true,
                notes: None,
            }],
            cash_movements: vec![CashMovementRow {
                id: deterministic_uuid("cash_movement", "negro:1"),
                store_id: negro_id,
                corte_id: Some(corte_negro),
                movement_type: "in".to_string(),
                amount_cents: 500,
                reason: "fondo".to_string(),
                created_at: now,
            }],
        };

        export_bundle_sqlite_dir(&bundle, now, dir.path(), "", None).unwrap();

        let conn = Connection::open(dir.path().join("pos-master.db")).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        let fk_errors: i64 = conn
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(fk_errors, 0);

        let count = |table: &str| -> i64 {
            conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(count("store_inventory"), 1);
        assert_eq!(count("sales_tickets"), 1);
        assert_eq!(count("sales_ticket_items"), 1);
        assert_eq!(count("sales_mixed_payments"), 1);
        assert_eq!(count("layaways"), 2);
        assert_eq!(count("layaway_items"), 1);
        assert_eq!(count("clients"), 0);
        assert_eq!(count("cortes"), 0);
        assert_eq!(count("cash_movements"), 0);
        assert_eq!(count("inventory_movements"), 0);

        let (cid, cash_id, readonly, snap): (Option<String>, Option<String>, i64, String) = conn
            .query_row(
                "SELECT client_id, cashier_id, is_readonly_archive, client_name_snapshot
                 FROM layaways WHERE id = ?1",
                params![lay_open.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(cid, None);
        assert_eq!(cash_id, None);
        assert_eq!(readonly, 1);
        assert_eq!(snap, "Cliente Abierto");

        let (t_cash_id, t_readonly): (Option<String>, i64) = conn
            .query_row(
                "SELECT cashier_id, is_readonly_archive FROM sales_tickets WHERE id = ?1",
                params![ticket_negro.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(t_cash_id, None);
        assert_eq!(t_readonly, 1);

        let last_sync: Option<String> = conn
            .query_row(
                "SELECT last_sync_at FROM stores WHERE id = ?1",
                params![negro_id.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert!(last_sync.is_some());

        let origin: String = conn
            .query_row(
                "SELECT origin_type FROM departments WHERE id = ?1",
                params![dept_id.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(origin, "resale");

        for sid in [master_id, negro_id] {
            let rev: String = conn
                .query_row(
                    "SELECT value FROM sync_state WHERE key = ?1",
                    params![format!("archive_rev:{sid}")],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(rev, "1");
        }
    }
}
