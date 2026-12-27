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
    #[serde(default)]
    pub cleanup_mode: String,
    #[serde(default)]
    pub cutoff_at: Option<DateTime<Utc>>,
    pub stores: Vec<StoreExtract>,
}

impl PlanSnapshot {
    pub fn effective_cutoff_at(&self) -> DateTime<Utc> {
        self.cutoff_at.unwrap_or(self.generated_at)
    }
}

/// Options controlling `inspect_stores_with_options`.
#[derive(Debug, Clone, Default)]
pub struct InspectOptions {
    pub catalog_cleanup: bool,
    pub cutoff_at: Option<DateTime<Utc>>,
    pub build_commit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputHashEntry {
    pub store_code: String,
    pub path: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreProposedTotals {
    pub store_code: String,
    pub product_count: usize,
    pub stock_units: i64,
    pub layaways_imported: usize,
    pub layaways_written_off: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedTotals {
    pub canonical_products: usize,
    pub active_products: usize,
    pub inactive_products: usize,
    pub total_inventory_rows: usize,
    pub total_stock_units: i64,
    pub layaways_imported: usize,
    pub layaways_written_off: usize,
    pub stores: Vec<StoreProposedTotals>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanManifest {
    pub schema_version: u32,
    pub build_commit: String,
    pub cleanup_mode: String,
    pub policy_version: String,
    pub cutoff_at: DateTime<Utc>,
    pub generated_at: DateTime<Utc>,
    pub input_hashes: Vec<InputHashEntry>,
    pub plan_snapshot_sha256: String,
    pub cleanup_review_sha256: String,
    pub audit_summary_sha256: String,
    pub product_outcomes_sha256: String,
    pub layaway_review_sha256: String,
    pub product_merges_sha256: String,
    pub proposed_totals: ProposedTotals,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalManifest {
    pub schema_version: u32,
    pub build_commit: String,
    pub cleanup_mode: String,
    pub policy_version: String,
    pub cutoff_at: DateTime<Utc>,
    pub input_hashes: Vec<InputHashEntry>,
    pub plan_snapshot_sha256: String,
    pub cleanup_review_sha256: String,
    #[serde(default)]
    pub cleanup_approved_sha256: Option<String>,
}

/// Redacts credentials (userinfo and secret query parameters) from a PostgreSQL connection URL.
pub fn redact_pg_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return "<redacted>".to_string();
    };
    let path_idx = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, suffix) = rest.split_at(path_idx);
    let safe_authority = match authority.rsplit_once('@') {
        Some((_userinfo, host)) => format!("***@{host}"),
        None => authority.to_string(),
    };
    let safe_suffix = if let Some((path, query_and_frag)) = suffix.split_once('?') {
        let (query, frag) = match query_and_frag.split_once('#') {
            Some((q, f)) => (q, Some(f)),
            None => (query_and_frag, None),
        };
        let redacted_q = query
            .split('&')
            .map(|pair| match pair.split_once('=') {
                Some((k, _))
                    if matches!(
                        k.to_ascii_lowercase().as_str(),
                        "password" | "pass" | "sslpassword" | "token" | "user"
                    ) =>
                {
                    format!("{k}=***")
                }
                _ => pair.to_string(),
            })
            .collect::<Vec<_>>()
            .join("&");
        match frag {
            Some(f) => format!("{path}?{redacted_q}#{f}"),
            None => format!("{path}?{redacted_q}"),
        }
    } else {
        suffix.to_string()
    };
    format!("{scheme}://{safe_authority}{safe_suffix}")
}

/// Computes the lowercase hex SHA-256 digest of a file.
pub fn sha256_file(path: &Path) -> Result<String> {
    let bytes =
        fs::read(path).with_context(|| format!("reading {} for SHA-256", path.display()))?;
    Ok(pos_core::crypto::sha256_hex(&bytes))
}

fn cleanup_layaway_actions(
    accounts: &[LegacyLayawayAccount],
    cutoff_at: DateTime<Utc>,
) -> HashMap<(String, i64), LayawayAction> {
    accounts
        .iter()
        .map(|a| {
            let last = a.open_credit_tickets.iter().map(|t| t.sold_at).max();
            let action = if crate::cleanup::expired_layaway_at(last, cutoff_at) {
                LayawayAction::WriteOff
            } else {
                LayawayAction::Import
            };
            ((a.store_code.clone(), a.legacy_client_id), action)
        })
        .collect()
}

fn compute_proposed_totals(
    extracts: &[StoreExtract],
    dedup: &DedupOutput,
    layaway_out: &LayawayReconcileOutput,
) -> ProposedTotals {
    let canonical_products = dedup.canonical_products.len();
    let active_products = dedup
        .canonical_products
        .iter()
        .filter(|p| p.is_active)
        .count();
    let inactive_products = canonical_products - active_products;
    let mut total_inventory_rows = 0usize;
    let mut total_stock_units = 0i64;
    let mut stores = Vec::with_capacity(extracts.len());
    for s in extracts {
        let mut product_count = 0usize;
        let mut stock_units = 0i64;
        for p in &dedup.canonical_products {
            if let Some(&qty) = p.stock_by_store.get(&s.store_code) {
                product_count += 1;
                stock_units = stock_units.saturating_add(qty);
            }
        }
        let layaways_imported = layaway_out
            .active_layaways
            .iter()
            .filter(|l| l.store_code == s.store_code && l.action == LayawayAction::Import)
            .count();
        let layaways_written_off = layaway_out
            .active_layaways
            .iter()
            .filter(|l| l.store_code == s.store_code && l.action == LayawayAction::WriteOff)
            .count();
        total_inventory_rows += product_count;
        total_stock_units = total_stock_units.saturating_add(stock_units);
        stores.push(StoreProposedTotals {
            store_code: s.store_code.clone(),
            product_count,
            stock_units,
            layaways_imported,
            layaways_written_off,
        });
    }
    let layaways_imported = layaway_out
        .active_layaways
        .iter()
        .filter(|l| l.action == LayawayAction::Import)
        .count();
    let layaways_written_off = layaway_out
        .active_layaways
        .iter()
        .filter(|l| l.action == LayawayAction::WriteOff)
        .count();
    ProposedTotals {
        canonical_products,
        active_products,
        inactive_products,
        total_inventory_rows,
        total_stock_units,
        layaways_imported,
        layaways_written_off,
        stores,
    }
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

fn canonical_store_name(code: &str) -> Option<&'static str> {
    match code.trim().to_ascii_lowercase().as_str() {
        "master" | "blanco" => Some("Blanco"),
        "store2" | "gomez" | "gomez_palacio" => Some("Gómez Palacio"),
        "store3" | "carranza" => Some("Carranza"),
        _ => None,
    }
}

fn resolve_store_name(code: &str, raw_name: &str) -> String {
    let trimmed_raw = raw_name.trim();
    let trimmed_code = code.trim();
    if trimmed_raw.is_empty() || trimmed_raw.eq_ignore_ascii_case(trimmed_code) {
        canonical_store_name(trimmed_code)
            .unwrap_or(trimmed_code)
            .to_string()
    } else {
        trimmed_raw.to_string()
    }
}

/// Runs the read-only `inspect` workflow and writes plan CSVs + JSONs to `out_dir`.
pub fn inspect_stores(stores: &[(String, PathBuf)], out_dir: &Path) -> Result<InspectReport> {
    inspect_stores_with_options(stores, out_dir, &InspectOptions::default())
}

/// Runs the read-only `inspect` workflow with explicit cleanup, cutoff, and build commit options.
pub fn inspect_stores_with_options(
    stores: &[(String, PathBuf)],
    out_dir: &Path,
    options: &InspectOptions,
) -> Result<InspectReport> {
    if stores.is_empty() {
        bail!("at least one --store <code:path> must be provided");
    }
    fs::create_dir_all(out_dir)
        .with_context(|| format!("creating inspect output dir {}", out_dir.display()))?;

    let now = Utc::now();
    let cutoff_at = options.cutoff_at.unwrap_or(now);
    let cleanup_mode = if options.catalog_cleanup {
        "catalog_cleanup"
    } else {
        "legacy"
    }
    .to_string();
    let build_commit = options
        .build_commit
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown")
        .to_string();

    let mut extracts = Vec::with_capacity(stores.len());
    let mut input_hashes = Vec::with_capacity(stores.len());
    let mut all_products: Vec<StoreProductRecord> = Vec::new();
    let mut all_accounts: Vec<LegacyLayawayAccount> = Vec::new();
    let mut store_summaries = Vec::with_capacity(stores.len());

    for (rank, (code, path)) in stores.iter().enumerate() {
        let sha256 = sha256_file(path)
            .with_context(|| format!("hashing input for store '{code}' at {}", path.display()))?;
        input_hashes.push(InputHashEntry {
            store_code: code.clone(),
            path: path.display().to_string(),
            sha256,
        });

        let label = canonical_store_name(code).unwrap_or(code.as_str());
        let start = std::time::Instant::now();
        let progress = || -> Result<()> {
            use std::io::Write;
            let mut output = std::io::stdout().lock();
            writeln!(
                output,
                "[{}/{}] {label} ({} s)",
                rank + 1,
                stores.len(),
                start.elapsed().as_secs()
            )?;
            output.flush()?;
            Ok(())
        };
        progress()?;
        let mut extract = std::thread::scope(|scope| {
            let (done, receiver) = std::sync::mpsc::channel::<()>();
            scope.spawn(move || {
                while receiver
                    .recv_timeout(std::time::Duration::from_secs(15))
                    .is_err_and(|err| err == std::sync::mpsc::RecvTimeoutError::Timeout)
                {
                    if progress().is_err() {
                        break;
                    }
                }
            });
            let result = extract_store(path, code, rank, None);
            drop(done);
            result
        })
        .with_context(|| format!("extracting store '{code}' from {}", path.display()))?;
        extract.store_name = resolve_store_name(&extract.store_code, &extract.store_name);
        for product in &mut extract.products {
            crate::variant::enrich(product);
        }
        let store_layaway = if options.catalog_cleanup {
            let store_imports = cleanup_layaway_actions(&extract.layaway_accounts, cutoff_at);
            reconcile_layaways(&extract.layaway_accounts, cutoff_at, Some(&store_imports))
        } else {
            reconcile_layaways(&extract.layaway_accounts, now, None)
        };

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
    let layaway_out: LayawayReconcileOutput = if options.catalog_cleanup {
        let imports = cleanup_layaway_actions(&all_accounts, cutoff_at);
        reconcile_layaways(&all_accounts, cutoff_at, Some(&imports))
    } else {
        reconcile_layaways(&all_accounts, now, None)
    };

    let snapshot = PlanSnapshot {
        generated_at: now,
        cleanup_mode: cleanup_mode.clone(),
        cutoff_at: Some(cutoff_at),
        stores: extracts,
    };

    let (cleanup_dedup, cleanup_review_bytes) = crate::cleanup::propose_at(&snapshot, cutoff_at)?;
    let dedup: DedupOutput = if options.catalog_cleanup {
        cleanup_dedup
    } else {
        deduplicate_products(&all_products, None, now)
    };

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
        overall_layaway_summary: layaway_out.summary.clone(),
        cp1252_samples,
    };

    let cleanup_review_path = out_dir.join("cleanup-review.csv");
    fs::write(&cleanup_review_path, &cleanup_review_bytes)?;
    crate::outcomes::write(out_dir, &crate::outcomes::reconcile(&all_products, &dedup)?)?;
    let merges_path = out_dir.join("product-merges.csv");
    write_product_merges_csv(&merges_path, &dedup.merge_manifest_rows)?;
    let layaway_path = out_dir.join("layaway-review.csv");
    write_layaway_review_csv(&layaway_path, &layaway_out.review_rows)?;

    let summary_path = out_dir.join("audit-summary.json");
    let summary_json = serde_json::to_string_pretty(&audit_summary)?;
    fs::write(&summary_path, summary_json)?;

    let snapshot_path = out_dir.join("plan-snapshot.json");
    let snapshot_json = serde_json::to_string_pretty(&snapshot)?;
    fs::write(&snapshot_path, snapshot_json)?;

    let proposed_totals = compute_proposed_totals(&snapshot.stores, &dedup, &layaway_out);
    let manifest = PlanManifest {
        schema_version: 1,
        build_commit,
        cleanup_mode,
        policy_version: crate::cleanup::POLICY_VERSION.to_string(),
        cutoff_at,
        generated_at: now,
        input_hashes,
        plan_snapshot_sha256: sha256_file(&snapshot_path)?,
        cleanup_review_sha256: sha256_file(&cleanup_review_path)?,
        audit_summary_sha256: sha256_file(&summary_path)?,
        product_outcomes_sha256: sha256_file(&out_dir.join("product-outcomes.csv"))?,
        layaway_review_sha256: sha256_file(&layaway_path)?,
        product_merges_sha256: sha256_file(&merges_path)?,
        proposed_totals,
    };
    let manifest_json = serde_json::to_string_pretty(&manifest)?;
    fs::write(out_dir.join("plan-manifest.json"), manifest_json)?;

    Ok(InspectReport {
        out_dir: out_dir.to_path_buf(),
        audit_summary,
    })
}

#[derive(Debug, Clone, Serialize)]
struct StoreRow {
    id: Uuid,
    code: String,
    name: String,
    role: String,
}

#[derive(Debug, Clone, Serialize)]
struct DepartmentRow {
    id: Uuid,
    name: String,
    origin_type: String,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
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

#[derive(Debug, Clone, Serialize)]
struct InventoryRow {
    store_id: Uuid,
    product_id: Uuid,
    quantity: i64,
    min_stock: i32,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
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

#[derive(Debug, Clone, Serialize)]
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

#[derive(Debug, Clone, Serialize)]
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

#[derive(Debug, Clone, Serialize)]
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

#[derive(Debug, Clone, Serialize)]
struct LayawayPaymentRow {
    id: Uuid,
    layaway_id: Uuid,
    store_id: Uuid,
    amount_cents: i64,
    payment_method: String,
    reference: Option<String>,
    paid_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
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

#[derive(Debug, Clone, Serialize)]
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

#[derive(Debug, Clone, Serialize)]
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

#[derive(Debug, Clone, Serialize)]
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

#[derive(Debug, Clone, Serialize)]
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
            name: resolve_store_name(&s.store_code, &s.store_name),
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
    let cutoff_at = snapshot.effective_cutoff_at();
    // Match the catalog protection cutoff. WriteOff skips the entire account,
    // including clients, line items and payments. Archived tickets load separately.
    let imports = cleanup_layaway_actions(&all_accounts, cutoff_at);
    let layaway_out = reconcile_layaways(
        &all_accounts,
        if cleaned { cutoff_at } else { now },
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

#[path = "recovery.rs"]
pub mod recovery;

async fn load_postgres(
    pool: &PgPool,
    bundle: &MigrationBundle,
    snapshot: &PlanSnapshot,
    binding: &recovery::Binding,
    dir: &Path,
    server_url: &str,
) -> Result<HashMap<Uuid, String>> {
    let now = snapshot.generated_at;
    let has_receipt_table: bool =
        sqlx::query_scalar("SELECT to_regclass('public.initial_import_receipt') IS NOT NULL")
            .fetch_one(pool)
            .await?;
    if has_receipt_table {
        let existing: Option<Uuid> =
            sqlx::query_scalar("SELECT migration_id FROM initial_import_receipt LIMIT 1")
                .fetch_optional(pool)
                .await?;
        if let Some(id) = existing {
            anyhow::bail!(
                "PostgreSQL already has an initial import receipt ({id}); refusing to re-apply"
            );
        }
    }
    pos_core::db::postgres::apply_migrations(pool)
        .await
        .context("applying PostgreSQL migrations")?;

    let mut tx: Transaction<'_, Postgres> = pool.begin().await?;
    recovery::reserve(&mut tx, binding).await?;
    fs::create_dir_all(dir)?;
    for store in &bundle.stores {
        recovery::check_paths(dir, store)?;
        anyhow::ensure!(
            !dir.join(format!("pos-{}.db", store.code)).try_exists()?,
            "existing seed for {}",
            store.code
        );
    }
    let mut store_tokens = HashMap::with_capacity(bundle.stores.len());

    for s in &bundle.stores {
        let token = generate_store_bearer_token();
        let token_hash = pos_core::crypto::sha256_hex(token.as_bytes());
        sqlx::query(
            "INSERT INTO stores (id, code, name, role, api_token_hash, is_active, last_sync_at, created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, TRUE, $6, $6, $6)",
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
        recovery::publish_credential(dir, s, server_url, &token)?;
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

    recovery::record_stores(&mut tx, bundle, snapshot, binding).await?;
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
    populate_seed(&mut conn, target_store, bundle, now, server_url, sync_token)
}

fn populate_seed(
    conn: &mut Connection,
    target_store: &StoreRow,
    bundle: &MigrationBundle,
    now: DateTime<Utc>,
    server_url: &str,
    sync_token: &str,
) -> Result<()> {
    pos_core::db::sqlite::apply_migrations(conn)?;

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
    approval_manifest_path: Option<&Path>,
) -> Result<(PlanSnapshot, MigrationBundle)> {
    let snapshot_path = plan_dir.join("plan-snapshot.json");
    let approved = plan_dir.join("cleanup-approved.csv");
    if approved.exists() && !catalog_cleanup {
        bail!(
            "cleanup-approved.csv exists in {} but --catalog-cleanup was not specified",
            plan_dir.display()
        );
    }

    let manifest_path = plan_dir.join("plan-manifest.json");
    let plan_manifest: Option<PlanManifest> = if manifest_path.exists() {
        let raw = fs::read_to_string(&manifest_path)
            .with_context(|| format!("reading {}", manifest_path.display()))?;
        let parsed: PlanManifest = serde_json::from_str(&raw)
            .with_context(|| format!("parsing {}", manifest_path.display()))?;
        let actual_snapshot_sha = sha256_file(&snapshot_path)?;
        if actual_snapshot_sha != parsed.plan_snapshot_sha256 {
            bail!(
                "plan-snapshot.json SHA-256 mismatch against plan-manifest.json (expected {}, got {})",
                parsed.plan_snapshot_sha256,
                actual_snapshot_sha
            );
        }
        let review_path = plan_dir.join("cleanup-review.csv");
        let actual_review_sha = sha256_file(&review_path)?;
        if actual_review_sha != parsed.cleanup_review_sha256 {
            bail!(
                "cleanup-review.csv SHA-256 mismatch against plan-manifest.json (expected {}, got {})",
                parsed.cleanup_review_sha256,
                actual_review_sha
            );
        }
        if catalog_cleanup {
            let layaways_csv = plan_dir.join("layaway-review.csv");
            if layaways_csv.exists() {
                let actual = sha256_file(&layaways_csv)?;
                if actual != parsed.layaway_review_sha256 {
                    bail!(
                        "legacy CSV edits to layaway-review.csv are rejected in --catalog-cleanup mode"
                    );
                }
            }
            let merges_csv = plan_dir.join("product-merges.csv");
            if merges_csv.exists() {
                let actual = sha256_file(&merges_csv)?;
                if actual != parsed.product_merges_sha256 {
                    bail!(
                        "legacy CSV edits to product-merges.csv are rejected in --catalog-cleanup mode"
                    );
                }
            }
        }
        Some(parsed)
    } else {
        None
    };

    if let Some(approval_path) = approval_manifest_path {
        let Some(ref manifest) = plan_manifest else {
            bail!(
                "approval manifest {} requires plan-manifest.json in {}",
                approval_path.display(),
                plan_dir.display()
            );
        };
        let raw_approval = fs::read_to_string(approval_path).with_context(|| {
            format!("reading approval manifest {}", approval_path.display())
        })?;
        let approval_manifest: ApprovalManifest =
            serde_json::from_str(&raw_approval).with_context(|| {
                format!("parsing approval manifest {}", approval_path.display())
            })?;
        anyhow::ensure!(
            approval_manifest.build_commit == manifest.build_commit,
            "approval manifest build_commit mismatch (expected {}, got {})",
            manifest.build_commit,
            approval_manifest.build_commit
        );
        anyhow::ensure!(
            approval_manifest.cleanup_mode == manifest.cleanup_mode,
            "approval manifest cleanup_mode mismatch (expected {}, got {})",
            manifest.cleanup_mode,
            approval_manifest.cleanup_mode
        );
        anyhow::ensure!(
            approval_manifest.policy_version == manifest.policy_version,
            "approval manifest policy_version mismatch (expected {}, got {})",
            manifest.policy_version,
            approval_manifest.policy_version
        );
        anyhow::ensure!(
            approval_manifest.cutoff_at == manifest.cutoff_at,
            "approval manifest cutoff_at mismatch (expected {}, got {})",
            manifest.cutoff_at,
            approval_manifest.cutoff_at
        );
        anyhow::ensure!(
            approval_manifest.input_hashes == manifest.input_hashes,
            "approval manifest input_hashes mismatch"
        );
        anyhow::ensure!(
            approval_manifest.plan_snapshot_sha256 == manifest.plan_snapshot_sha256,
            "approval manifest plan_snapshot_sha256 mismatch"
        );
        anyhow::ensure!(
            approval_manifest.cleanup_review_sha256 == manifest.cleanup_review_sha256,
            "approval manifest cleanup_review_sha256 mismatch"
        );
        if approved.exists() {
            let expected = approval_manifest
                .cleanup_approved_sha256
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "approval manifest missing required cleanup_approved_sha256 for cleanup-approved.csv"
                    )
                })?;
            let actual = sha256_file(&approved)?;
            anyhow::ensure!(
                actual == expected,
                "cleanup-approved.csv SHA-256 mismatch against approval manifest (expected {expected}, got {actual})"
            );
        } else if approval_manifest
            .cleanup_approved_sha256
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        {
            bail!(
                "approval manifest specifies cleanup_approved_sha256 but cleanup-approved.csv is missing"
            );
        }
    }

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

    let raw_snapshot = fs::read_to_string(&snapshot_path)
        .with_context(|| format!("reading {}", snapshot_path.display()))?;
    if let Some(manifest) = plan_manifest {
        anyhow::ensure!(
            manifest.plan_snapshot_sha256 == pos_core::crypto::sha256_hex(raw_snapshot.as_bytes()),
            "snapshot changed during validation"
        );
    }
    let snapshot: PlanSnapshot = serde_json::from_str(&raw_snapshot)
        .with_context(|| format!("parsing {}", snapshot_path.display()))?;

    let cutoff_at = snapshot.effective_cutoff_at();
    let cleanup = if approved.exists() {
        Some(crate::cleanup::approved_at(
            &snapshot,
            &fs::read(&approved)?,
            cutoff_at,
        )?)
    } else if catalog_cleanup {
        let (catalog, review) = crate::cleanup::propose_at(&snapshot, cutoff_at)?;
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
        if let Some(tokens) = store_tokens {
            if !recovery::credential_path(export_sqlite_dir, store).try_exists()? {
                recovery::publish_credential(
                    export_sqlite_dir,
                    store,
                    server_url,
                    &tokens[&store.id],
                )?;
            }
            recovery::publish_seed(
                &db_path,
                store,
                bundle,
                generated_at,
                server_url,
                sync_token,
            )?;
        } else {
            export_store_sqlite(
                &db_path,
                store,
                bundle,
                generated_at,
                server_url,
                sync_token,
            )?;
        }
        sqlite_files.push(db_path);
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
    apply_plan_with_options(
        plan_dir,
        postgres_url,
        export_sqlite_dir,
        server_url,
        catalog_cleanup,
        None,
    )
    .await
}

pub async fn apply_plan_with_options(
    plan_dir: &Path,
    postgres_url: &str,
    export_sqlite_dir: &Path,
    server_url: &str,
    catalog_cleanup: bool,
    approval_manifest_path: Option<&Path>,
) -> Result<ApplyReport> {
    apply_plan_with_export_option(
        plan_dir,
        postgres_url,
        export_sqlite_dir,
        server_url,
        catalog_cleanup,
        approval_manifest_path,
        false,
    )
    .await
}

pub async fn apply_plan_with_export_option(
    plan_dir: &Path,
    postgres_url: &str,
    export_sqlite_dir: &Path,
    server_url: &str,
    catalog_cleanup: bool,
    approval_manifest_path: Option<&Path>,
    skip_export: bool,
) -> Result<ApplyReport> {
    let binding = recovery::Binding::read(
        plan_dir,
        approval_manifest_path,
        catalog_cleanup,
        server_url,
    )?;
    let (snapshot, bundle) =
        load_snapshot_and_bundle(plan_dir, catalog_cleanup, approval_manifest_path)?;

    anyhow::ensure!(
        binding.digest
            == recovery::Binding::read(
                plan_dir,
                approval_manifest_path,
                catalog_cleanup,
                server_url
            )?
            .digest,
        "receipt conflict: plan changed while loading"
    );
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(postgres_url)
        .await
        .with_context(|| format!("connecting to PostgreSQL {}", redact_pg_url(postgres_url)))?;

    let store_tokens = load_postgres(
        &pool,
        &bundle,
        &snapshot,
        &binding,
        export_sqlite_dir,
        server_url,
    )
    .await?;

    if skip_export {
        crate::outcomes::write(export_sqlite_dir, &bundle.outcomes)?;
        return Ok(ApplyReport {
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
            sqlite_files: Vec::new(),
        });
    }

    let report = export_bundle_sqlite_dir(
        &bundle,
        snapshot.generated_at,
        export_sqlite_dir,
        server_url,
        Some(&store_tokens),
    )?;
    recovery::bind_master(
        &pool,
        &bundle,
        export_sqlite_dir,
        snapshot.generated_at,
        server_url,
        &store_tokens,
    )
    .await?;
    Ok(report)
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
    apply_plan_sqlite_only_with_options(plan_dir, export_sqlite_dir, catalog_cleanup, None)
}

pub fn apply_plan_sqlite_only_with_options(
    plan_dir: &Path,
    export_sqlite_dir: &Path,
    catalog_cleanup: bool,
    approval_manifest_path: Option<&Path>,
) -> Result<ApplyReport> {
    let (snapshot, bundle) =
        load_snapshot_and_bundle(plan_dir, catalog_cleanup, approval_manifest_path)?;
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

    fn write_sample_store_json(path: &Path, cutoff_ref: DateTime<Utc>) -> PathBuf {
        let recent = cutoff_ref - chrono::Duration::days(10);
        let old_layaway = cutoff_ref - chrono::Duration::days(400);
        let fixture = serde_json::json!({
            "store_code": "master",
            "store_rank": 0,
            "store_name": "Tienda Matriz",
            "epoch": "v4/v5-active",
            "epoch_signals": {
                "overall_max_sold_at": null,
                "v4v5_max_sold_at": null,
                "v2_max_abono_at": null,
                "v4v5_max_abono_at": null
            },
            "departments": [
                {
                    "legacy_id": 1,
                    "name": "CABALLERO",
                    "is_active": true
                }
            ],
            "products": [
                {
                    "legacy_id": 1,
                    "store_code": "master",
                    "store_rank": 0,
                    "barcode": "100001",
                    "name": "Pantalon Vaquero 32",
                    "department_name": "CABALLERO",
                    "cost_cents": 10000,
                    "price_cents": 25000,
                    "wholesale_cents": 20000,
                    "tracks_inventory": true,
                    "stock_qty": 5,
                    "min_stock": 1,
                    "is_active": true,
                    "last_sold_at": recent.to_rfc3339(),
                    "last_history_at": recent.to_rfc3339(),
                    "checked_at": recent.to_rfc3339()
                }
            ],
            "layaway_accounts": [
                {
                    "store_code": "master",
                    "legacy_client_id": 10,
                    "full_name": "Cliente Reciente",
                    "phone": null,
                    "address": null,
                    "notes": null,
                    "authoritative_balance_raw": 150.0,
                    "open_credit_tickets": [
                        {
                            "ticket_id": 1,
                            "folio": "T-001",
                            "sold_at": recent.to_rfc3339(),
                            "credit_amount_cents": 15000,
                            "items": [
                                {
                                    "barcode": "100001",
                                    "product_name": "Pantalon Vaquero 32",
                                    "quantity": 1,
                                    "unit_price_cents": 15000,
                                    "line_total_cents": 15000
                                }
                            ]
                        }
                    ],
                    "abonos": []
                },
                {
                    "store_code": "master",
                    "legacy_client_id": 11,
                    "full_name": "Cliente Antiguo",
                    "phone": null,
                    "address": null,
                    "notes": null,
                    "authoritative_balance_raw": 100.0,
                    "open_credit_tickets": [
                        {
                            "ticket_id": 2,
                            "folio": "T-002",
                            "sold_at": old_layaway.to_rfc3339(),
                            "credit_amount_cents": 10000,
                            "items": [
                                {
                                    "barcode": "100001",
                                    "product_name": "Pantalon Vaquero 32",
                                    "quantity": 1,
                                    "unit_price_cents": 10000,
                                    "line_total_cents": 10000
                                }
                            ]
                        }
                    ],
                    "abonos": []
                }
            ],
            "sales_tickets": [],
            "cortes": [],
            "cash_movements": []
        });
        let p = path.join("master.json");
        fs::write(&p, serde_json::to_vec_pretty(&fixture).unwrap()).unwrap();
        p
    }

    fn read_manifest(plan_dir: &Path) -> PlanManifest {
        serde_json::from_str(&fs::read_to_string(plan_dir.join("plan-manifest.json")).unwrap())
            .unwrap()
    }

    fn approval_from_manifest(
        manifest: &PlanManifest,
        cleanup_approved_sha256: Option<String>,
    ) -> ApprovalManifest {
        ApprovalManifest {
            schema_version: manifest.schema_version,
            build_commit: manifest.build_commit.clone(),
            cleanup_mode: manifest.cleanup_mode.clone(),
            policy_version: manifest.policy_version.clone(),
            cutoff_at: manifest.cutoff_at,
            input_hashes: manifest.input_hashes.clone(),
            plan_snapshot_sha256: manifest.plan_snapshot_sha256.clone(),
            cleanup_review_sha256: manifest.cleanup_review_sha256.clone(),
            cleanup_approved_sha256,
        }
    }

    #[test]
    fn redact_pg_url_hides_credentials_and_secret_query_params() {
        assert_eq!(
            redact_pg_url("postgres://admin:s3cr3t@100.64.0.1:5432/pos?sslmode=disable"),
            "postgres://***@100.64.0.1:5432/pos?sslmode=disable"
        );
        assert_eq!(
            redact_pg_url("postgresql://user:p@ss:word@db.internal:5432/pos?password=abc&sslmode=require"),
            "postgresql://***@db.internal:5432/pos?password=***&sslmode=require"
        );
        assert_eq!(redact_pg_url("host=db password=secret"), "<redacted>");
    }

    #[tokio::test]
    async fn import_receipt_recovers_missing_exports_and_checks_legacy_evidence() -> Result<()> {
        let Ok(admin_url) = std::env::var("TEST_DATABASE_URL") else {
            return Ok(());
        };
        let dir = TempDir::new()?;
        let cutoff: DateTime<Utc> = "2026-06-01T00:00:00Z".parse()?;
        let plan = dir.path().join("plan");
        let out = dir.path().join("sqlite");
        let json = write_sample_store_json(dir.path(), cutoff);
        let template = fs::read_to_string(&json)?;
        let mut sources = vec![("master".into(), json)];
        for (rank, code) in [(1, "store2"), (2, "store3")] {
            let file = dir.path().join(format!("{code}.json"));
            let mut fixture: serde_json::Value =
                serde_json::from_str(&template.replace("master", code))?;
            fixture["store_rank"] = rank.into();
            fixture["products"][0]["store_rank"] = rank.into();
            fixture["store_name"] = code.into();
            fs::write(&file, serde_json::to_vec(&fixture)?)?;
            sources.push((code.into(), file));
        }
        inspect_stores_with_options(
            &sources,
            &plan,
            &InspectOptions {
                catalog_cleanup: true,
                cutoff_at: Some(cutoff),
                build_commit: Some("abc1234".into()),
            },
        )?;
        let approval = plan.join("approval-manifest.json");
        fs::write(
            &approval,
            serde_json::to_vec(&approval_from_manifest(&read_manifest(&plan), None))?,
        )?;
        let admin = PgPoolOptions::new().connect(&admin_url).await?;
        let name = format!("receipt_{}", Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE {name}"))
            .execute(&admin)
            .await?;
        let pg = format!("{}/{name}", admin_url.rsplit_once('/').unwrap().0);
        let url = "https://master.test";
        let verify = |recover| {
            recovery::inspect_import(&plan, &pg, &out, url, true, Some(&approval), recover)
        };
        let db = out.join("pos-master.db");
        let sidecar = out.join("store-credentials-master.json");
        apply_plan_with_options(&plan, &pg, &out, url, true, Some(&approval)).await?;
        let pool = PgPoolOptions::new().connect(&pg).await?;
        let first = serde_json::to_value(verify(false).await?)?;
        assert!(first["migration_id"].is_string());
        let credential = fs::read(&sidecar)?;
        assert!(
            apply_plan_with_options(&plan, &pg, &out, url, true, Some(&approval))
                .await
                .is_err()
        );
        assert_eq!(fs::read(&sidecar)?, credential);
        sqlx::query("INSERT INTO sales_tickets(id,store_id,ticket_number,subtotal_cents,total_cents,sold_at)
             SELECT $1,id,'later-sale',100,100,now() FROM stores WHERE role='master'").bind(Uuid::new_v4()).execute(&pool).await?;
        verify(false).await?;
        let saved = fs::read(&db)?;
        {
            let conn = Connection::open(&db)?;
            conn.execute("UPDATE store_inventory SET quantity=quantity+1", [])?;
        }
        assert!(verify(true).await.is_err());
        fs::write(&db, saved)?;
        sqlx::query("UPDATE legacy_cutover SET seed_sha256=NULL")
            .execute(&pool)
            .await?;
        fs::remove_file(&db)?;
        assert_eq!(
            serde_json::to_value(verify(false).await?)?["exports_complete"],
            false
        );
        assert!(!db.exists());
        verify(true).await?;
        fs::remove_file(&sidecar)?;
        verify(true).await?;
        assert_eq!(fs::read(&sidecar)?, credential);
        sqlx::query("DROP TABLE legacy_cutover CASCADE")
            .execute(&pool)
            .await?;
        sqlx::query("DROP TABLE initial_import_receipt")
            .execute(&pool)
            .await?;
        assert_eq!(
            serde_json::to_value(verify(false).await?)?["migration_id"],
            serde_json::Value::Null
        );
        let seed_hashes = || -> Result<Vec<String>> {
            sources
                .iter()
                .map(|(code, _)| sha256_file(&out.join(format!("pos-{code}.db"))))
                .collect()
        };
        let before = seed_hashes()?;
        verify(true).await?;
        verify(true).await?;
        assert_eq!(before, seed_hashes()?);
        let pending: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM legacy_cutover WHERE status='pending' AND seed_sha256 IS NULL",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(pending, 2);
        let bound: bool = sqlx::query_scalar(
            "SELECT seed_sha256 IS NOT NULL FROM legacy_cutover WHERE status='reconciled'",
        )
        .fetch_one(&pool)
        .await?;
        assert!(bound);
        sqlx::query("DELETE FROM legacy_cutover WHERE store_id=(SELECT id FROM stores WHERE code='store2')")
            .execute(&pool).await?;
        assert!(verify(false).await.err().unwrap().to_string().contains("partial cutover"));
        assert!(verify(true).await.is_err());
        sqlx::query("DROP TABLE legacy_cutover CASCADE").execute(&pool).await?;
        fs::remove_file(&sidecar)?;
        assert!(verify(true).await.is_err());
        assert!(!sidecar.exists());
        fs::write(&sidecar, credential)?;
        sqlx::query("DELETE FROM store_inventory")
            .execute(&pool)
            .await?;
        assert!(verify(false).await.is_err());
        pool.close().await;
        sqlx::query(&format!("DROP DATABASE {name} WITH (FORCE)"))
            .execute(&admin)
            .await?;
        Ok(())
    }

    #[test]
    fn unified_inspect_apply_catalog_cleanup_and_manifest_checks() {
        let dir = TempDir::new().unwrap();
        let cutoff: DateTime<Utc> = "2026-06-01T00:00:00Z".parse().unwrap();
        let store_json = write_sample_store_json(dir.path(), cutoff);
        let plan_dir = dir.path().join("plan");
        let export_dir = dir.path().join("sqlite");

        inspect_stores_with_options(
            &[("master".to_string(), store_json)],
            &plan_dir,
            &InspectOptions {
                catalog_cleanup: true,
                cutoff_at: Some(cutoff),
                build_commit: Some("abc1234".to_string()),
            },
        )
        .unwrap();

        let manifest = read_manifest(&plan_dir);
        assert_eq!(manifest.schema_version, 1);
        assert_eq!(manifest.build_commit, "abc1234");
        assert_eq!(manifest.cleanup_mode, "catalog_cleanup");
        assert_eq!(manifest.policy_version, crate::cleanup::POLICY_VERSION);
        assert_eq!(manifest.cutoff_at, cutoff);
        assert_eq!(manifest.proposed_totals.layaways_imported, 1);
        assert_eq!(manifest.proposed_totals.layaways_written_off, 1);

        let approval_path = dir.path().join("approval-manifest.json");
        fs::write(
            &approval_path,
            serde_json::to_vec_pretty(&approval_from_manifest(&manifest, None)).unwrap(),
        )
        .unwrap();

        let report = apply_plan_sqlite_only_with_options(
            &plan_dir,
            &export_dir,
            true,
            Some(&approval_path),
        )
        .unwrap();
        assert_eq!(report.products_loaded, manifest.proposed_totals.canonical_products);
        assert_eq!(report.inventory_rows_loaded, manifest.proposed_totals.total_inventory_rows);
        assert_eq!(report.layaways_imported, manifest.proposed_totals.layaways_imported);
        assert_eq!(report.layaways_written_off, manifest.proposed_totals.layaways_written_off);

        // Approval manifest mismatch rejected
        let mut bad_approval = approval_from_manifest(&manifest, None);
        bad_approval.build_commit = "other".to_string();
        let bad_approval_path = dir.path().join("bad-approval.json");
        fs::write(&bad_approval_path, serde_json::to_vec_pretty(&bad_approval).unwrap()).unwrap();
        let err = apply_plan_sqlite_only_with_options(
            &plan_dir,
            &dir.path().join("out-bad-approval"),
            true,
            Some(&bad_approval_path),
        )
        .unwrap_err();
        assert!(err.to_string().contains("build_commit mismatch"));

        // Unexpected cleanup-approved.csv rejected without --catalog-cleanup
        let approved_csv = plan_dir.join("cleanup-approved.csv");
        fs::copy(plan_dir.join("cleanup-review.csv"), &approved_csv).unwrap();
        let err = apply_plan_sqlite_only_with_options(
            &plan_dir,
            &dir.path().join("out-no-flag"),
            false,
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("--catalog-cleanup"));

        // Missing or wrong cleanup_approved_sha256 rejected
        let err = apply_plan_sqlite_only_with_options(
            &plan_dir,
            &dir.path().join("out-missing-approved-sha"),
            true,
            Some(&approval_path),
        )
        .unwrap_err();
        assert!(err.to_string().contains("cleanup_approved_sha256"));

        let wrong_sha_approval = approval_from_manifest(&manifest, Some("0".repeat(64)));
        fs::write(
            &bad_approval_path,
            serde_json::to_vec_pretty(&wrong_sha_approval).unwrap(),
        )
        .unwrap();
        let err = apply_plan_sqlite_only_with_options(
            &plan_dir,
            &dir.path().join("out-wrong-approved-sha"),
            true,
            Some(&bad_approval_path),
        )
        .unwrap_err();
        assert!(err.to_string().contains("cleanup-approved.csv SHA-256 mismatch"));

        let good_approved_sha = sha256_file(&approved_csv).unwrap();
        let good_sha_approval = approval_from_manifest(&manifest, Some(good_approved_sha));
        fs::write(
            &approval_path,
            serde_json::to_vec_pretty(&good_sha_approval).unwrap(),
        )
        .unwrap();
        apply_plan_sqlite_only_with_options(
            &plan_dir,
            &dir.path().join("out-good-approved"),
            true,
            Some(&approval_path),
        )
        .unwrap();
        fs::remove_file(&approved_csv).unwrap();

        // Modified legacy layaway-review.csv rejected in cleanup mode
        let orig_layaway = fs::read(plan_dir.join("layaway-review.csv")).unwrap();
        fs::write(plan_dir.join("layaway-review.csv"), b"tampered\n").unwrap();
        let err = apply_plan_sqlite_only_with_options(
            &plan_dir,
            &dir.path().join("out-bad-layaway"),
            true,
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("layaway-review.csv"));
        fs::write(plan_dir.join("layaway-review.csv"), orig_layaway).unwrap();

        // Modified legacy product-merges.csv rejected in cleanup mode
        let orig_merges = fs::read(plan_dir.join("product-merges.csv")).unwrap();
        fs::write(plan_dir.join("product-merges.csv"), b"tampered\n").unwrap();
        let err = apply_plan_sqlite_only_with_options(
            &plan_dir,
            &dir.path().join("out-bad-merges"),
            true,
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("product-merges.csv"));
        fs::write(plan_dir.join("product-merges.csv"), orig_merges).unwrap();

        // Tampered cleanup-review.csv rejected
        let orig_review = fs::read(plan_dir.join("cleanup-review.csv")).unwrap();
        fs::write(plan_dir.join("cleanup-review.csv"), b"tampered\n").unwrap();
        let err = apply_plan_sqlite_only_with_options(
            &plan_dir,
            &dir.path().join("out-bad-review"),
            true,
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("cleanup-review.csv SHA-256 mismatch"));
        fs::write(plan_dir.join("cleanup-review.csv"), orig_review).unwrap();

        // Tampered plan-snapshot.json rejected
        fs::write(plan_dir.join("plan-snapshot.json"), b"{}").unwrap();
        let err = apply_plan_sqlite_only_with_options(
            &plan_dir,
            &dir.path().join("out-bad-snapshot"),
            true,
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("plan-snapshot.json SHA-256 mismatch"));
    }

    #[test]
    fn resolve_store_name_maps_canonical_codes_and_preserves_custom_names() {
        assert_eq!(resolve_store_name("master", ""), "Blanco");
        assert_eq!(resolve_store_name("master", "master"), "Blanco");
        assert_eq!(resolve_store_name("blanco", "  "), "Blanco");
        assert_eq!(resolve_store_name("store2", "store2"), "Gómez Palacio");
        assert_eq!(resolve_store_name("store2", "Store2"), "Gómez Palacio");
        assert_eq!(resolve_store_name("gomez", ""), "Gómez Palacio");
        assert_eq!(resolve_store_name("gomez_palacio", "gomez_palacio"), "Gómez Palacio");
        assert_eq!(resolve_store_name("store3", "store3"), "Carranza");
        assert_eq!(resolve_store_name("carranza", ""), "Carranza");
        assert_eq!(resolve_store_name("custom_code", ""), "custom_code");
        assert_eq!(resolve_store_name("custom_code", "custom_code"), "custom_code");
        assert_eq!(resolve_store_name("store2", "Sucursal 2"), "Sucursal 2");
        assert_eq!(resolve_store_name("master", "Tienda Matriz"), "Tienda Matriz");
    }

    #[test]
    fn inspect_and_apply_sqlite_resolves_canonical_store_names_and_preserves_custom() {
        let dir = TempDir::new().unwrap();
        let cutoff: DateTime<Utc> = "2026-06-01T00:00:00Z".parse().unwrap();
        let template_path = write_sample_store_json(dir.path(), cutoff);
        let template = fs::read_to_string(&template_path).unwrap();

        let write_fixture = |file_name: &str, code: &str, rank: usize, raw_name: &str| -> PathBuf {
            let mut fixture: serde_json::Value =
                serde_json::from_str(&template.replace("master", code)).unwrap();
            fixture["store_code"] = code.into();
            fixture["store_rank"] = rank.into();
            fixture["store_name"] = raw_name.into();
            fixture["products"][0]["store_code"] = code.into();
            fixture["products"][0]["store_rank"] = rank.into();
            for acc in fixture["layaway_accounts"].as_array_mut().unwrap() {
                acc["store_code"] = code.into();
            }
            let file = dir.path().join(file_name);
            fs::write(&file, serde_json::to_vec(&fixture).unwrap()).unwrap();
            file
        };

        // 1. Canonical resolution for raw-code and empty store_name values.
        let sources = vec![
            ("master".to_string(), write_fixture("m.json", "master", 0, "master")),
            ("store2".to_string(), write_fixture("s2.json", "store2", 1, "store2")),
            ("store3".to_string(), write_fixture("s3.json", "store3", 2, "")),
        ];
        let plan_dir = dir.path().join("plan-canonical");
        let export_dir = dir.path().join("sqlite-canonical");
        inspect_stores(&sources, &plan_dir).unwrap();

        let expected = [
            ("master", "Blanco"),
            ("store2", "Gómez Palacio"),
            ("store3", "Carranza"),
        ];

        let audit: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(plan_dir.join("audit-summary.json")).unwrap())
                .unwrap();
        for (idx, (code, name)) in expected.iter().enumerate() {
            assert_eq!(audit["stores"][idx]["store_code"], *code);
            assert_eq!(audit["stores"][idx]["store_name"], *name);
        }

        let snapshot: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(plan_dir.join("plan-snapshot.json")).unwrap(),
        )
        .unwrap();
        for (idx, (code, name)) in expected.iter().enumerate() {
            assert_eq!(snapshot["stores"][idx]["store_code"], *code);
            assert_eq!(snapshot["stores"][idx]["store_name"], *name);
        }

        apply_plan_sqlite_only_with_options(&plan_dir, &export_dir, false, None).unwrap();

        for (code, expected_active_name) in expected {
            let conn = Connection::open(export_dir.join(format!("pos-{code}.db"))).unwrap();
            for (row_code, expected_name) in expected {
                let db_name: String = conn
                    .query_row(
                        "SELECT name FROM stores WHERE code = ?1",
                        params![row_code],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(db_name, expected_name);
            }
            let active_name_json: String = conn
                .query_row(
                    "SELECT value_json FROM app_settings WHERE key = 'active_store_name'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let active_name: String = serde_json::from_str(&active_name_json).unwrap();
            assert_eq!(active_name, expected_active_name);
        }

        // 2. Custom fixture store_name is preserved end-to-end.
        let custom_sources = vec![
            (
                "master".to_string(),
                write_fixture("cm.json", "master", 0, "Tienda Matriz"),
            ),
            (
                "store2".to_string(),
                write_fixture("cs2.json", "store2", 1, "Sucursal 2"),
            ),
        ];
        let custom_plan = dir.path().join("plan-custom");
        let custom_export = dir.path().join("sqlite-custom");
        inspect_stores(&custom_sources, &custom_plan).unwrap();
        apply_plan_sqlite_only_with_options(&custom_plan, &custom_export, false, None).unwrap();

        let custom_audit: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(custom_plan.join("audit-summary.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(custom_audit["stores"][0]["store_name"], "Tienda Matriz");
        assert_eq!(custom_audit["stores"][1]["store_name"], "Sucursal 2");

        let conn = Connection::open(custom_export.join("pos-store2.db")).unwrap();
        let db_name: String = conn
            .query_row("SELECT name FROM stores WHERE code = 'store2'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(db_name, "Sucursal 2");
        let active_name_json: String = conn
            .query_row(
                "SELECT value_json FROM app_settings WHERE key = 'active_store_name'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let active_name: String = serde_json::from_str(&active_name_json).unwrap();
        assert_eq!(active_name, "Sucursal 2");
    }

    #[tokio::test]
    async fn pg_reconcile_before_export_verify_and_recover_preserves_upce_and_label_text(
    ) -> Result<()> {
        let Ok(admin_url) = std::env::var("TEST_DATABASE_URL") else {
            return Ok(());
        };
        let dir = TempDir::new()?;
        let cutoff: DateTime<Utc> = "2026-06-01T00:00:00Z".parse()?;
        let plan = dir.path().join("plan");
        let out = dir.path().join("sqlite");
        let json = write_sample_store_json(dir.path(), cutoff);
        let base_template = fs::read_to_string(&json)?;
        let mut master_fixture: serde_json::Value = serde_json::from_str(&base_template)?;
        master_fixture["products"][0]["barcode"] = "230360".into();
        master_fixture["products"][0]["name"] = "BLEACH VAQUERO 36".into();
        fs::write(&json, serde_json::to_vec(&master_fixture)?)?;
        let template = fs::read_to_string(&json)?;
        let mut sources = vec![("master".into(), json)];
        for (rank, code) in [(1, "store2"), (2, "store3")] {
            let file = dir.path().join(format!("{code}.json"));
            let mut fixture: serde_json::Value =
                serde_json::from_str(&template.replace("master", code))?;
            fixture["store_rank"] = rank.into();
            fixture["products"][0]["store_rank"] = rank.into();
            fixture["store_name"] = code.into();
            fs::write(&file, serde_json::to_vec(&fixture)?)?;
            sources.push((code.into(), file));
        }
        inspect_stores_with_options(
            &sources,
            &plan,
            &InspectOptions {
                catalog_cleanup: true,
                cutoff_at: Some(cutoff),
                build_commit: Some("abc1234".into()),
            },
        )?;
        let approval = plan.join("approval-manifest.json");
        fs::write(
            &approval,
            serde_json::to_vec(&approval_from_manifest(&read_manifest(&plan), None))?,
        )?;
        let admin = PgPoolOptions::new().connect(&admin_url).await?;
        let db_name = format!("reconcile_export_{}", Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE {db_name}"))
            .execute(&admin)
            .await?;
        let pg = format!("{}/{db_name}", admin_url.rsplit_once('/').unwrap().0);
        let url = "https://master.test";

        let report =
            apply_plan_with_export_option(&plan, &pg, &out, url, true, Some(&approval), true)
                .await?;
        assert!(report.sqlite_files.is_empty());
        assert!(!out.join("pos-master.db").exists());

        let pool = PgPoolOptions::new().connect(&pg).await?;
        let product_id: String = sqlx::query_scalar(
            "SELECT id::text FROM products WHERE barcode = '230360' AND is_active = TRUE",
        )
        .fetch_one(&pool)
        .await?;

        let csv_path = dir.path().join("reconcile.csv");
        fs::write(
            &csv_path,
            format!(
                "product_id,decoded_barcode,symbology,proposed_label_text\n\
                 {product_id},00230360,UPC_E,BLEACH VAQUERO 36 36\n"
            ),
        )?;
        let summary = crate::reconcile_labels::run(&crate::reconcile_labels::ReconcileArgs {
            zip_path: None,
            postgres_url: Some(pg.clone()),
            sqlite_path: None,
            out_dir: dir.path().join("reconcile-out"),
            from_csv: Some(csv_path),
            apply: true,
            overwrite_existing: false,
            no_ocr: true,
            ocr_cmd: None,
        })
        .await?;
        assert_eq!(summary.restored_upce, 1);
        assert_eq!(summary.updated_rows, 1);

        let exported =
            recovery::export_all_from_pg(&plan, &pg, &out, Some(url), true, Some(&approval))
                .await?;
        assert_eq!(exported.len(), 3);

        let verified = serde_json::to_value(
            recovery::inspect_import(&plan, &pg, &out, url, true, Some(&approval), false).await?,
        )?;
        assert_eq!(verified["exports_complete"], true);

        let store2_db = out.join("pos-store2.db");
        fs::remove_file(&store2_db)?;
        let missing = serde_json::to_value(
            recovery::inspect_import(&plan, &pg, &out, url, true, Some(&approval), false).await?,
        )?;
        assert_eq!(missing["exports_complete"], false);
        assert!(!store2_db.exists());

        let recovered = serde_json::to_value(
            recovery::inspect_import(&plan, &pg, &out, url, true, Some(&approval), true).await?,
        )?;
        assert_eq!(recovered["exports_complete"], true);
        assert!(store2_db.exists());

        for db_path in [out.join("pos-master.db"), store2_db] {
            let conn = Connection::open(&db_path)?;
            let row: (String, String) = conn.query_row(
                "SELECT barcode, label_text FROM products WHERE id = ?1",
                [&product_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            assert_eq!(row.0, "00230360");
            assert_eq!(row.1, "BLEACH VAQUERO 36");
        }

        pool.close().await;
        sqlx::query(&format!("DROP DATABASE {db_name} WITH (FORCE)"))
            .execute(&admin)
            .await?;
        Ok(())
    }
}
