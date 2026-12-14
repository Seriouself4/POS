//! CLI entrypoint for `fdb-migrator` (`inspect` and `apply` subcommands).

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

use fdb_migrator::loader::{apply_plan, apply_plan_sqlite_only, inspect_stores, parse_store_spec};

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
        #[arg(long = "sqlite-only", default_value_t = false, conflicts_with = "postgres_url")]
        sqlite_only: bool,
        /// Directory where `pos-<store_code>.db` SQLite databases will be exported.
        #[arg(long = "export-sqlite-dir")]
        export_sqlite_dir: PathBuf,
        /// Master server URL written to exported SQLite `app_settings` and credential sidecars.
        #[arg(long = "server-url", default_value = "")]
        server_url: String,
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
            export_sqlite_dir,
            server_url,
        } => {
            let report = if sqlite_only {
                apply_plan_sqlite_only(&plan, &export_sqlite_dir)?
            } else {
                apply_plan(
                    &plan,
                    postgres_url
                        .as_deref()
                        .expect("required unless --sqlite-only"),
                    &export_sqlite_dir,
                    &server_url,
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
    }

    Ok(())
}

fn tracing_subscriber_init() {
    // Keep binary dependency-light without requiring tracing-subscriber in Cargo.toml.
}
