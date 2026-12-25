//! CLI entrypoint for `fdb-migrator` (`inspect`, `apply`, and `reconcile-labels` subcommands).

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

use fdb_migrator::loader::{
    apply_plan_sqlite_only_with_cleanup, apply_plan_with_cleanup, inspect_stores, parse_store_spec,
};
use fdb_migrator::reconcile_labels::{self, ReconcileArgs};
use fdb_migrator::reconcile_store::{run_reconcile_store, ReconcileStoreOptions};

#[derive(Debug, Parser)]
#[command(
    name = "fdb-migrator",
    about = "Migrate legacy Firebird .FDB stores into multi-store PostgreSQL and SQLite POS databases"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Read-only inspection of one or more stores (.FDB or .json), writing review CSVs and plan JSONs.
    Inspect {
        /// Store spec in `<store_code>:<path>` form (first store is treated as master).
        #[arg(long = "store", required = true)]
        stores: Vec<String>,
        /// Output directory for `product-merges.csv`, `layaway-review.csv`, `audit-summary.json`, `plan-snapshot.json`.
        #[arg(long = "out")]
        out: PathBuf,
    },
    /// Apply a reviewed inspect plan directory into PostgreSQL and per-store SQLite databases.
    Apply {
        /// Plan directory produced by `inspect`.
        #[arg(long = "plan")]
        plan: PathBuf,
        /// Target PostgreSQL connection URL.
        #[arg(long = "postgres-url", required_unless_present = "sqlite_only")]
        postgres_url: Option<String>,
        /// Export SQLite databases only without connecting to PostgreSQL.
        #[arg(
            long = "sqlite-only",
            default_value_t = false,
            conflicts_with = "postgres_url"
        )]
        sqlite_only: bool,
        /// Use the current cleanup review, including confirmed v5 removals and account cutoffs.
        #[arg(long)]
        catalog_cleanup: bool,
        /// Directory where `pos-<store_code>.db` SQLite databases will be exported.
        #[arg(long = "export-sqlite-dir")]
        export_sqlite_dir: PathBuf,
        /// Master server URL written to exported SQLite `app_settings` and credential sidecars.
        #[arg(long = "server-url", default_value = "")]
        server_url: String,
    },
    /// Reconcile legacy barcode GIF/PNG labels against active products and optionally restore UPC-E and label text.
    ReconcileLabels {
        /// ZIP archive containing legacy `.gif`/`.png` barcode images.
        #[arg(long = "zip", required_unless_present = "from_csv")]
        zip: Option<PathBuf>,
        /// Target PostgreSQL connection URL.
        #[arg(
            long = "postgres-url",
            required_unless_present = "sqlite",
            conflicts_with = "sqlite"
        )]
        postgres_url: Option<String>,
        /// Target SQLite database path.
        #[arg(
            long = "sqlite",
            required_unless_present = "postgres_url",
            conflicts_with = "postgres_url"
        )]
        sqlite: Option<PathBuf>,
        /// Output directory for `reconcile-*.csv` and `reconcile-summary.json`.
        #[arg(long = "out-dir")]
        out_dir: PathBuf,
        /// Restore verified UPC-E leading zeros and apply non-empty label text in a single transaction.
        #[arg(long = "apply", default_value_t = false)]
        apply: bool,
        /// Import a reviewed CSV instead of re-decoding the ZIP archive.
        #[arg(long = "from-csv")]
        from_csv: Option<PathBuf>,
        /// Optional OCR command override (auto-detects `tesseract` when omitted).
        #[arg(long = "ocr-cmd")]
        ocr_cmd: Option<String>,
        /// Skip OCR completely.
        #[arg(long = "no-ocr", default_value_t = false)]
        no_ocr: bool,
        /// Allow `--apply` to overwrite existing non-empty `label_text`.
        #[arg(long = "overwrite-existing", default_value_t = false)]
        overwrite_existing: bool,
    },
    /// Reconcile a staggered-cutover store's `.FDB` catch-up extract into PostgreSQL and optionally re-export SQLite.
    ReconcileStore {
        /// Store code in PostgreSQL `stores.code`.
        #[arg(long = "store-code")]
        store_code: String,
        /// Path to the store's legacy Firebird `.FDB` file.
        #[arg(long = "fdb")]
        fdb: PathBuf,
        /// Target PostgreSQL connection URL.
        #[arg(long = "postgres-url")]
        postgres_url: String,
        /// Directory where `pos-<store_code>.db` SQLite database will be exported (skipped on `--dry-run`).
        #[arg(long = "export-sqlite-dir")]
        export_sqlite_dir: Option<PathBuf>,
        /// Optional master server URL written to exported SQLite `app_settings`.
        #[arg(long = "server-url")]
        server_url: Option<String>,
        /// Run inside a PostgreSQL transaction and roll back without writing changes.
        #[arg(long = "dry-run", default_value_t = false)]
        dry_run: bool,
        /// Allow reconciling a store whose role is `master`.
        #[arg(long = "allow-master", default_value_t = false)]
        allow_master: bool,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber_init();
    let cli = Cli::parse();

    match cli.command {
        Commands::Inspect { stores, out } => {
            let parsed: Vec<(String, PathBuf)> = stores
                .iter()
                .map(|s| parse_store_spec(s))
                .collect::<Result<Vec<_>>>()?;
            let report = inspect_stores(&parsed, &out)?;
            println!(
                "Inspect complete -> {} (stores: {}, canonical_products: {}, active_layaways: {}, pruned_zero: {})",
                report.out_dir.display(),
                report.audit_summary.stores.len(),
                report.audit_summary.canonical_product_count,
                report.audit_summary.overall_layaway_summary.active_positive_balance,
                report.audit_summary.overall_layaway_summary.pruned_zero_balance,
            );
        }
        Commands::Apply {
            plan,
            postgres_url,
            sqlite_only,
            catalog_cleanup,
            export_sqlite_dir,
            server_url,
        } => {
            let report = if sqlite_only {
                apply_plan_sqlite_only_with_cleanup(&plan, &export_sqlite_dir, catalog_cleanup)?
            } else {
                apply_plan_with_cleanup(
                    &plan,
                    postgres_url
                        .as_deref()
                        .expect("required unless --sqlite-only"),
                    &export_sqlite_dir,
                    &server_url,
                    catalog_cleanup,
                )
                .await?
            };
            println!(
                "Apply complete (stores: {}, products: {}, stubs: {}, layaways_imported: {}, written_off: {}, tickets: {}, sqlite_dbs: {})",
                report.stores_loaded,
                report.products_loaded,
                report.stub_products_created,
                report.layaways_imported,
                report.layaways_written_off,
                report.sales_tickets_loaded,
                report.sqlite_files.len(),
            );
        }
        Commands::ReconcileLabels {
            zip,
            postgres_url,
            sqlite,
            out_dir,
            apply,
            from_csv,
            ocr_cmd,
            no_ocr,
            overwrite_existing,
        } => {
            let summary = reconcile_labels::run(&ReconcileArgs {
                zip_path: zip,
                postgres_url,
                sqlite_path: sqlite,
                out_dir,
                apply,
                from_csv,
                ocr_cmd,
                no_ocr,
                overwrite_existing,
            })
            .await?;
            println!(
                "Reconcile complete -> {} (total: {}, exact: {}, normalized: {}, ambiguous: {}, dead: {}, unreadable: {}, applied: {}, updated: {}, restored_upce: {}, skipped_existing: {}, skipped_empty: {}, ocr: {})",
                summary.out_dir.display(),
                summary.total_images,
                summary.matched_exact,
                summary.matched_normalized,
                summary.ambiguous,
                summary.dead_code,
                summary.unreadable,
                summary.applied,
                summary.updated_rows,
                summary.restored_upce,
                summary.skipped_existing,
                summary.skipped_empty_label,
                summary.ocr_backend,
            );
        }
        Commands::ReconcileStore {
            store_code,
            fdb,
            postgres_url,
            export_sqlite_dir,
            server_url,
            dry_run,
            allow_master,
        } => {
            let report = run_reconcile_store(&ReconcileStoreOptions {
                store_code,
                fdb,
                postgres_url,
                export_sqlite_dir,
                server_url,
                dry_run,
                allow_master,
            })
            .await?;
            println!(
                "ReconcileStore {} (store: {}, dry_run: {}, depts_inserted: {}, products_inserted: {}, stubs_created: {}, tickets_inserted: {}, cortes_inserted: {}, cash_movements_inserted: {}, inventory_updated: {}, inventory_movements_inserted: {}, clients_replaced: {}, layaways_replaced: {}, archive_revision: {}, sqlite: {})",
                if report.dry_run { "dry-run complete" } else { "complete" },
                report.store_code,
                report.dry_run,
                report.departments_inserted,
                report.products_inserted,
                report.stub_products_created,
                report.sales_tickets_inserted,
                report.cortes_inserted,
                report.cash_movements_inserted,
                report.inventory_updated,
                report.inventory_movements_inserted,
                report.clients_replaced,
                report.layaways_replaced,
                report.archive_revision,
                report
                    .sqlite_path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "(none)".to_string()),
            );
        }
    }

    Ok(())
}

fn tracing_subscriber_init() {
    // Keep binary dependency-light without requiring tracing-subscriber in Cargo.toml.
}
