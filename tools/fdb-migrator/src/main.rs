//! CLI entrypoint for `fdb-migrator` (`inspect`, `apply`, and `reconcile-labels` subcommands).

use std::io::Read;
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use clap::{Parser, Subcommand};

use fdb_migrator::loader::{
    apply_plan_sqlite_only_with_options, apply_plan_with_export_option,
    inspect_stores_with_options, parse_store_spec, InspectOptions,
};
use fdb_migrator::reconcile_labels::{self, ReconcileArgs};
use fdb_migrator::reconcile_store::{run_reconcile_store, ReconcileStoreOptions};

#[derive(Debug, Parser)]
#[command(
    name = "fdb-migrator",
    about = "Migrate legacy Firebird .FDB databases and .FBK backups into multi-store PostgreSQL and SQLite POS databases"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Read-only inspection of one or more stores (.FDB, .FBK or .json), writing review CSVs and plan JSONs.
    Inspect {
        /// Store spec in `<store_code>:<path>` form (first store is treated as master).
        #[arg(long = "store", required = true)]
        stores: Vec<String>,
        /// Output directory for `product-merges.csv`, `layaway-review.csv`, `audit-summary.json`, `plan-snapshot.json`.
        #[arg(long = "out")]
        out: PathBuf,
        /// Run unified catalog cleanup proposal and record `catalog_cleanup` mode in the plan manifest.
        #[arg(long)]
        catalog_cleanup: bool,
        /// Optional RFC3339 cutoff timestamp used for product staleness and layaway expiration.
        #[arg(long = "cutoff-at")]
        cutoff_at: Option<String>,
        /// Optional build commit SHA recorded in `plan-manifest.json`.
        #[arg(long = "build-commit")]
        build_commit: Option<String>,
    },
    /// Apply a reviewed inspect plan directory into PostgreSQL and per-store SQLite databases.
    Apply {
        /// Plan directory produced by `inspect`.
        #[arg(long = "plan")]
        plan: PathBuf,
        /// Target PostgreSQL connection URL (falls back to stdin/file/`POS_POSTGRES_URL`/`DATABASE_URL`).
        #[arg(long = "postgres-url", conflicts_with_all = ["sqlite_only", "postgres_url_stdin", "postgres_url_file"])]
        postgres_url: Option<String>,
        /// Read target PostgreSQL connection URL from stdin.
        #[arg(long = "postgres-url-stdin", default_value_t = false, conflicts_with_all = ["sqlite_only", "postgres_url", "postgres_url_file"])]
        postgres_url_stdin: bool,
        /// Read target PostgreSQL connection URL from a file.
        #[arg(long = "postgres-url-file", conflicts_with_all = ["sqlite_only", "postgres_url", "postgres_url_stdin"])]
        postgres_url_file: Option<PathBuf>,
        /// Export SQLite databases only without connecting to PostgreSQL.
        #[arg(
            long = "sqlite-only",
            default_value_t = false,
            conflicts_with_all = ["postgres_url", "postgres_url_stdin", "postgres_url_file"]
        )]
        sqlite_only: bool,
        /// Check a committed import and its exports without changing files or database rows.
        #[arg(long, conflicts_with_all = ["sqlite_only", "recover_exports"], requires = "approval_manifest")]
        verify_import: bool,
        /// Restore missing exports from verified existing credentials or seeds.
        #[arg(long, conflicts_with = "sqlite_only", requires = "approval_manifest")]
        recover_exports: bool,
        /// Use the current cleanup review, including confirmed v5 removals and account cutoffs.
        #[arg(long)]
        catalog_cleanup: bool,
        /// Optional approval manifest binding the apply to the inspected plan and optional approved CSV.
        #[arg(long = "approval-manifest")]
        approval_manifest: Option<PathBuf>,
        /// Directory where `pos-<store_code>.db` SQLite databases will be exported.
        #[arg(long = "export-sqlite-dir")]
        export_sqlite_dir: PathBuf,
        /// Master server URL written to exported SQLite `app_settings` and credential sidecars.
        #[arg(long = "server-url", default_value = "")]
        server_url: String,
        /// Load PostgreSQL and write credential sidecars without exporting SQLite seed databases.
        #[arg(
            long = "skip-export",
            default_value_t = false,
            conflicts_with_all = ["sqlite_only", "verify_import", "recover_exports"]
        )]
        skip_export: bool,
    },
    /// Export per-store SQLite seed databases from PostgreSQL and bind the master seed digest.
    ExportSqlite {
        /// Plan directory produced by `inspect`.
        #[arg(long = "plan")]
        plan: PathBuf,
        /// Target PostgreSQL connection URL (falls back to stdin/file/`POS_POSTGRES_URL`/`DATABASE_URL`).
        #[arg(long = "postgres-url", conflicts_with_all = ["postgres_url_stdin", "postgres_url_file"])]
        postgres_url: Option<String>,
        /// Read target PostgreSQL connection URL from stdin.
        #[arg(long = "postgres-url-stdin", default_value_t = false, conflicts_with_all = ["postgres_url", "postgres_url_file"])]
        postgres_url_stdin: bool,
        /// Read target PostgreSQL connection URL from a file.
        #[arg(long = "postgres-url-file", conflicts_with_all = ["postgres_url", "postgres_url_stdin"])]
        postgres_url_file: Option<PathBuf>,
        /// Directory where `pos-<store_code>.db` SQLite databases will be exported (reads sidecars if present).
        #[arg(long = "export-sqlite-dir")]
        export_sqlite_dir: PathBuf,
        /// Optional master server URL written to exported SQLite `app_settings` (defaults to sidecar `master_api_url`).
        #[arg(long = "server-url")]
        server_url: Option<String>,
        /// Use the current cleanup review, including confirmed v5 removals and account cutoffs.
        #[arg(long)]
        catalog_cleanup: bool,
        /// Optional approval manifest binding the export to the inspected plan and optional approved CSV.
        #[arg(long = "approval-manifest")]
        approval_manifest: Option<PathBuf>,
    },
    /// Reconcile legacy barcode GIF/PNG labels against active products and optionally restore UPC-E and label text.
    ReconcileLabels {
        /// ZIP archive containing legacy `.gif`/`.png` barcode images.
        #[arg(long = "zip", required_unless_present = "from_csv")]
        zip: Option<PathBuf>,
        /// Target PostgreSQL connection URL (falls back to stdin/file/`POS_POSTGRES_URL`/`DATABASE_URL`).
        #[arg(
            long = "postgres-url",
            conflicts_with_all = ["sqlite", "postgres_url_stdin", "postgres_url_file"]
        )]
        postgres_url: Option<String>,
        /// Read target PostgreSQL connection URL from stdin.
        #[arg(
            long = "postgres-url-stdin",
            default_value_t = false,
            conflicts_with_all = ["sqlite", "postgres_url", "postgres_url_file"]
        )]
        postgres_url_stdin: bool,
        /// Read target PostgreSQL connection URL from a file.
        #[arg(
            long = "postgres-url-file",
            conflicts_with_all = ["sqlite", "postgres_url", "postgres_url_stdin"]
        )]
        postgres_url_file: Option<PathBuf>,
        /// Target SQLite database path.
        #[arg(
            long = "sqlite",
            conflicts_with_all = ["postgres_url", "postgres_url_stdin", "postgres_url_file"]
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
    /// Reconcile a staggered-cutover store's `.FDB` or `.FBK` catch-up extract into PostgreSQL and optionally re-export SQLite.
    ReconcileStore {
        /// Store code in PostgreSQL `stores.code`.
        #[arg(long = "store-code")]
        store_code: String,
        /// Path to the store's legacy Firebird `.FDB` database or `.FBK` backup.
        #[arg(long = "fdb")]
        fdb: PathBuf,
        /// Final delivery, before FBK restoration or ZIP extraction.
        #[arg(long)]
        source_file: Option<PathBuf>,
        /// Read the PostgreSQL URL from protected stdin.
        #[arg(long, required=true, action=clap::ArgAction::SetTrue)]
        postgres_url_stdin: bool,
        /// Approval digest from the rollback-only preview.
        #[arg(long)]
        approval: Option<String>,
        /// Directory where `pos-<store_code>.db` SQLite database will be exported (skipped on `--dry-run`).
        #[arg(long = "export-sqlite-dir")]
        export_sqlite_dir: Option<PathBuf>,
        /// Optional master server URL written to exported SQLite `app_settings`.
        #[arg(long = "server-url")]
        server_url: Option<String>,
        /// Run inside a PostgreSQL transaction and roll back without writing changes.
        #[arg(long = "dry-run", default_value_t = false)]
        dry_run: bool,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber_init();
    let cli = Cli::parse();

    match cli.command {
        Commands::Inspect {
            stores,
            out,
            catalog_cleanup,
            cutoff_at,
            build_commit,
        } => {
            let parsed: Vec<(String, PathBuf)> = stores
                .iter()
                .map(|s| parse_store_spec(s))
                .collect::<Result<Vec<_>>>()?;
            let cutoff_at = match cutoff_at {
                Some(raw) => Some(
                    DateTime::parse_from_rfc3339(raw.trim())
                        .with_context(|| format!("invalid RFC3339 --cutoff-at '{raw}'"))?
                        .with_timezone(&Utc),
                ),
                None => None,
            };
            let report = inspect_stores_with_options(
                &parsed,
                &out,
                &InspectOptions {
                    catalog_cleanup,
                    cutoff_at,
                    build_commit,
                },
            )?;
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
            postgres_url_stdin,
            postgres_url_file,
            sqlite_only,
            verify_import,
            recover_exports,
            catalog_cleanup,
            approval_manifest,
            export_sqlite_dir,
            server_url,
            skip_export,
        } => {
            let report = if sqlite_only {
                apply_plan_sqlite_only_with_options(
                    &plan,
                    &export_sqlite_dir,
                    catalog_cleanup,
                    approval_manifest.as_deref(),
                )?
            } else {
                let pg_url = resolve_postgres_url(
                    postgres_url.as_deref(),
                    postgres_url_stdin,
                    postgres_url_file.as_deref(),
                )?;
                if verify_import || recover_exports {
                    let evidence = fdb_migrator::loader::recovery::inspect_import(
                        &plan,
                        &pg_url,
                        &export_sqlite_dir,
                        &server_url,
                        catalog_cleanup,
                        approval_manifest.as_deref(),
                        recover_exports,
                    )
                    .await?;
                    println!("{}", serde_json::to_string(&evidence)?);
                    return Ok(());
                }
                apply_plan_with_export_option(
                    &plan,
                    &pg_url,
                    &export_sqlite_dir,
                    &server_url,
                    catalog_cleanup,
                    approval_manifest.as_deref(),
                    skip_export,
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
        Commands::ExportSqlite {
            plan,
            postgres_url,
            postgres_url_stdin,
            postgres_url_file,
            export_sqlite_dir,
            server_url,
            catalog_cleanup,
            approval_manifest,
        } => {
            let pg_url = resolve_postgres_url(
                postgres_url.as_deref(),
                postgres_url_stdin,
                postgres_url_file.as_deref(),
            )?;
            let paths = fdb_migrator::loader::recovery::export_all_from_pg(
                &plan,
                &pg_url,
                &export_sqlite_dir,
                server_url.as_deref(),
                catalog_cleanup,
                approval_manifest.as_deref(),
            )
            .await?;
            println!("Export SQLite complete (sqlite_dbs: {})", paths.len());
        }
        Commands::ReconcileLabels {
            zip,
            postgres_url,
            postgres_url_stdin,
            postgres_url_file,
            sqlite,
            out_dir,
            apply,
            from_csv,
            ocr_cmd,
            no_ocr,
            overwrite_existing,
        } => {
            let resolved_pg_url = if sqlite.is_some() {
                None
            } else {
                Some(resolve_postgres_url(
                    postgres_url.as_deref(),
                    postgres_url_stdin,
                    postgres_url_file.as_deref(),
                )?)
            };
            let summary = reconcile_labels::run(&ReconcileArgs {
                zip_path: zip,
                postgres_url: resolved_pg_url,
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
            source_file,
            postgres_url_stdin,
            approval,
            export_sqlite_dir,
            server_url,
            dry_run,
        } => {
            let pg_url = resolve_postgres_url(
                None,
                postgres_url_stdin,
                None,
            )?;
            let report = run_reconcile_store(&ReconcileStoreOptions {
                store_code,
                fdb,
                source_file,
                postgres_url: pg_url,
                export_sqlite_dir,
                server_url,
                dry_run,
                approval,
            })
            .await?;
            println!("{}",serde_json::to_string(&report)?);
        }
    }
    Ok(())
}

fn resolve_postgres_url(
    arg: Option<&str>,
    from_stdin: bool,
    from_file: Option<&std::path::Path>,
) -> Result<String> {
    let raw = if let Some(val) = arg {
        val.to_string()
    } else if from_stdin {
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .context("reading PostgreSQL URL from stdin")?;
        buf
    } else if let Some(path) = from_file {
        std::fs::read_to_string(path)
            .with_context(|| format!("reading PostgreSQL URL from {}", path.display()))?
    } else if let Ok(val) = std::env::var("POS_POSTGRES_URL") {
        val
    } else if let Ok(val) = std::env::var("DATABASE_URL") {
        val
    } else {
        bail!(
            "missing PostgreSQL URL; supply --postgres-url, --postgres-url-stdin, --postgres-url-file, POS_POSTGRES_URL, or DATABASE_URL"
        );
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("resolved PostgreSQL URL is empty");
    }
    Ok(trimmed.to_string())
}

fn tracing_subscriber_init() {
    // Keep binary dependency-light without requiring tracing-subscriber in Cargo.toml.
}
