//! Initial import evidence. Verification never applies migrations or opens a writable seed.
use super::*;
use anyhow::ensure;
use std::io::Write;

pub(super) struct Binding {
    pub snapshot: String,
    pub inputs: Vec<InputHashEntry>,
    pub(super) digest: String,
}

impl Binding {
    pub(super) fn read(
        plan: &Path,
        approval: Option<&Path>,
        cleanup: bool,
        url: &str,
    ) -> Result<Self> {
        let snapshot = sha256_file(&plan.join("plan-snapshot.json"))?;
        let inputs = match approval {
            Some(path) => {
                serde_json::from_slice::<ApprovalManifest>(&fs::read(path)?)?.input_hashes
            }
            None => vec![],
        };
        let approved = plan.join("cleanup-approved.csv");
        let material = serde_json::to_vec(&(
            &snapshot,
            cleanup,
            url,
            approval.map(sha256_file).transpose()?,
            approved
                .try_exists()?
                .then(|| sha256_file(&approved))
                .transpose()?,
        ))?;
        Ok(Self {
            snapshot,
            inputs,
            digest: pos_core::crypto::sha256_hex(&material),
        })
    }
}

pub(super) async fn reserve(tx: &mut Transaction<'_, Postgres>, binding: &Binding) -> Result<()> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS initial_import_receipt(
        singleton boolean PRIMARY KEY CHECK(singleton),
        migration_id uuid NOT NULL UNIQUE, snapshot_sha256 text NOT NULL,
        binding_sha256 text NOT NULL, committed_at timestamptz NOT NULL DEFAULT now())",
    )
    .execute(&mut **tx)
    .await?;
    sqlx::query("LOCK TABLE stores IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut **tx)
        .await?;
    let occupied: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM stores) OR EXISTS(SELECT FROM initial_import_receipt) OR EXISTS(SELECT FROM products) OR EXISTS(SELECT FROM departments) OR EXISTS(SELECT FROM cashiers)")
        .fetch_one(&mut **tx).await?;
    ensure!(
        !occupied,
        "database conflict: initial apply requires an unused target"
    );
    sqlx::query("INSERT INTO initial_import_receipt(singleton,migration_id,snapshot_sha256,binding_sha256) VALUES(true,$1,$2,$3)")
        .bind(Uuid::new_v4()).bind(&binding.snapshot).bind(&binding.digest).execute(&mut **tx).await?;
    Ok(())
}

pub(super) fn credential_path(dir: &Path, store: &StoreRow) -> PathBuf {
    dir.join(format!("store-credentials-{}.json", store.code))
}

pub(super) fn check_paths(dir: &Path, store: &StoreRow) -> Result<()> {
    ensure!(
        !store.code.is_empty()
            && store
                .code
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')),
        "invalid store code"
    );
    for suffix in ["-wal", "-shm", "-journal"] {
        ensure!(
            !dir.join(format!("pos-{}.db{suffix}", store.code))
                .try_exists()?,
            "seed conflict: SQLite side files for {}",
            store.code
        );
    }
    Ok(())
}

pub(super) fn publish_credential(
    dir: &Path,
    store: &StoreRow,
    url: &str,
    token: &str,
) -> Result<()> {
    let sidecar = StoreCredentialsSidecar {
        store_id: store.id,
        store_code: store.code.clone(),
        master_api_url: url.to_owned(),
        bearer_token: token.to_owned(),
    };
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(&mut tmp, &sidecar)?;
    writeln!(tmp)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(credential_path(dir, store))
        .context("credential conflict: cannot publish sidecar")?;
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

pub(super) fn publish_seed(
    path: &Path,
    store: &StoreRow,
    bundle: &MigrationBundle,
    at: DateTime<Utc>,
    url: &str,
    token: &str,
) -> Result<()> {
    let dir = path.parent().context("seed requires parent directory")?;
    let tmp = tempfile::NamedTempFile::new_in(dir)?.into_temp_path();
    let mut conn = Connection::open(&tmp)?;
    populate_seed(&mut conn, store, bundle, at, url, token)?;
    conn.close().map_err(|(_, err)| err)?;
    fs::File::options().write(true).open(&tmp)?.sync_all()?;
    check_paths(dir, store)?;
    tmp.persist_noclobber(path)?;
    Ok(())
}

#[derive(Serialize)]
pub struct Evidence {
    migration_id: Option<Uuid>,
    plan_snapshot_sha256: String,
    committed: bool,
    exports_complete: bool,
    stores: Vec<Export>,
}

#[derive(Serialize)]
struct Export {
    code: String,
    store_id: Uuid,
    seed: bool,
    credential: bool,
}

// Use the same exporter in memory so archive selection, settings and row values
// are checked against the reviewed plan even for pre-receipt installations.
fn seed_token(
    path: &Path,
    store: &StoreRow,
    bundle: &MigrationBundle,
    at: DateTime<Utc>,
    url: &str,
) -> Result<String> {
    let mut conn = Connection::open_in_memory()?;
    let path = path.canonicalize()?;
    let mut name = path
        .to_str()
        .context("invalid seed path")?
        .replace('\\', "/");
    if let Some(s) = name.strip_prefix("//?/") {
        name = s.to_string();
    }
    #[cfg(windows)]
    if !name.starts_with('/') {
        name.insert(0, '/');
    }
    let uri = format!(
        "file:{}?immutable=1&mode=ro",
        name.replace('%', "%25")
            .replace('?', "%3F")
            .replace('#', "%23")
    );
    conn.execute("ATTACH DATABASE ?1 AS seed", [&uri])?;
    let integrity: String = conn.query_row("PRAGMA seed.integrity_check", [], |r| r.get(0))?;
    ensure!(integrity == "ok", "failed integrity check");
    let raw: String = conn.query_row(
        "SELECT value_json FROM seed.app_settings WHERE store_id=? AND key='sync_token'",
        [store.id.to_string()],
        |r| r.get(0),
    )?;
    let token: String = serde_json::from_str(&raw)?;
    conn.execute_batch("DETACH DATABASE seed")?;
    populate_seed(&mut conn, store, bundle, at, url, &token)?;
    conn.execute("ATTACH DATABASE ?1 AS seed", [&uri])?;
    for table in [
        "stores",
        "departments",
        "products",
        "store_inventory",
        "inventory_movements",
        "clients",
        "layaways",
        "layaway_items",
        "layaway_payments",
        "sales_tickets",
        "sales_ticket_items",
        "sales_mixed_payments",
        "cortes",
        "cash_movements",
        "sync_state",
        "app_settings",
        "sync_outbox",
        "cashiers",
    ] {
        let mismatch:bool = conn.query_row(&format!("SELECT EXISTS(SELECT * FROM main.{table} EXCEPT SELECT * FROM seed.{table}) OR EXISTS(SELECT * FROM seed.{table} EXCEPT SELECT * FROM main.{table})"),[],|r|r.get(0))?;
        ensure!(!mismatch, "unexpected or missing rows in {table}");
    }
    Ok(token)
}

// Ignore later rows and mutable quantities. Every imported key must survive.
// Compare immutable historical amounts too, so equal counts cannot mask a substitution.
async fn baseline(tx: &mut Transaction<'_, Postgres>, bundle: &MigrationBundle) -> Result<()> {
    async fn check<T: Serialize>(
        tx: &mut Transaction<'_, Postgres>,
        table: &str,
        columns: &str,
        rows: &[T],
    ) -> Result<()> {
        for batch in rows.chunks(4096) {
            let sql=format!("SELECT EXISTS(SELECT {columns} FROM jsonb_populate_recordset(NULL::{table},$1) EXCEPT SELECT {columns} FROM {table})");
            let missing: bool = sqlx::query_scalar(&sql)
                .bind(sqlx::types::Json(batch))
                .fetch_one(&mut **tx)
                .await?;
            ensure!(!missing, "baseline conflict: missing or changed {table}");
        }
        Ok(())
    }
    check(tx, "stores", "id,code,name,role", &bundle.stores).await?;
    check(tx, "departments", "id", &bundle.departments).await?;
    check(tx, "products", "id", &bundle.products).await?;
    check(
        tx,
        "store_inventory",
        "store_id,product_id",
        &bundle.inventory,
    )
    .await?;
    check(
        tx,
        "inventory_movements",
        "id,event_id,store_id,product_id,delta,reason",
        &bundle.inventory_movements,
    )
    .await?;
    check(tx, "clients", "id,store_id", &bundle.clients).await?;
    check(
        tx,
        "layaways",
        "id,store_id,ticket_number,total_cents,opened_at",
        &bundle.layaways,
    )
    .await?;
    check(
        tx,
        "layaway_items",
        "id,layaway_id,product_id,quantity,unit_price_cents,line_total_cents",
        &bundle.layaway_items,
    )
    .await?;
    check(
        tx,
        "layaway_payments",
        "id,layaway_id,store_id,amount_cents,payment_method,paid_at",
        &bundle.layaway_payments,
    )
    .await?;
    check(tx,"sales_tickets","id,store_id,ticket_number,subtotal_cents,discount_cents,total_cents,status,is_readonly_archive,sold_at",&bundle.sales_tickets).await?;
    check(
        tx,
        "sales_ticket_items",
        "id,ticket_id,product_id,quantity,unit_price_cents,discount_cents,line_total_cents",
        &bundle.sales_ticket_items,
    )
    .await?;
    check(
        tx,
        "sales_mixed_payments",
        "id,ticket_id,payment_method,amount_cents,tendered_cents,change_cents",
        &bundle.sales_mixed_payments,
    )
    .await?;
    check(
        tx,
        "cortes",
        "id,store_id,opened_at,closed_at,expected_cash_cents,counted_cash_cents,difference_cents",
        &bundle.cortes,
    )
    .await?;
    check(
        tx,
        "cash_movements",
        "id,store_id,corte_id,movement_type,amount_cents",
        &bundle.cash_movements,
    )
    .await
}

// A legacy repair may have stopped after recording the baseline. Never fill in
// missing branches or bind an old seed to a later reconciliation on a retry.
async fn verify_cutover(
    tx: &mut Transaction<'_, Postgres>,
    bundle: &MigrationBundle,
    binding: &Binding,
) -> Result<bool> {
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM legacy_cutover")
        .fetch_one(&mut **tx)
        .await?;
    if count == 0 {
        return Ok(false);
    }
    ensure!(
        count as usize == bundle.stores.len(),
        "receipt conflict: partial cutover"
    );
    for store in &bundle.stores {
        let source = binding.source(&store.code);
        let valid: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM legacy_cutover WHERE store_id=$1 AND revision=0
             AND status=$2 AND evidence->'baseline'->>'source_sha256'=$3
             AND evidence->'baseline'->>'code'=$4 AND ($2='reconciled' OR seed_sha256 IS NULL))",
        )
        .bind(store.id)
        .bind(if store.role == "master" {
            "reconciled"
        } else {
            "pending"
        })
        .bind(source)
        .bind(&store.code)
        .fetch_one(&mut **tx)
        .await?;
        ensure!(
            valid,
            "receipt conflict: changed cutover for {}",
            store.code
        );
    }
    Ok(true)
}

impl Binding {
    fn source(&self, code: &str) -> &str {
        self.inputs
            .iter()
            .find(|entry| entry.store_code == code)
            .map(|entry| entry.sha256.as_str())
            .unwrap_or(&self.snapshot)
    }
}

pub(super) async fn record_stores(
    tx: &mut Transaction<'_, Postgres>,
    bundle: &MigrationBundle,
    snapshot: &PlanSnapshot,
    binding: &Binding,
) -> Result<()> {
    let catalog: std::collections::HashSet<_> =
        bundle.products.iter().map(|p| p.barcode.as_str()).collect();
    for (store, extract) in bundle.stores.iter().zip(&snapshot.stores) {
        let source = binding.source(&store.code);
        let mut product_map = std::collections::BTreeMap::new();
        let mut scan_aliases = std::collections::BTreeMap::new();
        for row in &bundle.outcomes {
            let barcode = row.source_barcode.trim();
            if barcode == row.target_barcode {
                continue;
            }
            if row.store == store.code {
                product_map.insert(barcode, row.product_id);
            }
            if bundle.cleaned
                && row.target_barcode != crate::cleanup::lookup_reference(barcode, &row.store)
                && (row.store == store.code || !catalog.contains(barcode))
            {
                scan_aliases.entry(barcode).or_insert(row.product_id);
            }
        }
        crate::reconcile_store::record_baseline_with_mappings(
            tx,
            store.id,
            extract,
            source,
            &product_map,
            &scan_aliases,
        )
        .await?;
    }
    Ok(())
}

pub(super) async fn bind_master(
    pool: &PgPool,
    bundle: &MigrationBundle,
    dir: &Path,
    at: DateTime<Utc>,
    url: &str,
    tokens: &HashMap<Uuid, String>,
) -> Result<()> {
    let Some(master) = bundle.stores.iter().find(|s| s.role == "master") else {
        return Ok(());
    };
    let db = dir.join(format!("pos-{}.db", master.code));
    check_paths(dir, master)?;
    let digest = sha256_file(&db)?;
    let token = seed_token(&db, master, bundle, at, url).context("seed conflict: master")?;
    ensure!(
        token == tokens[&master.id] && sha256_file(&db)? == digest,
        "seed conflict: master changed"
    );
    let changed=sqlx::query("UPDATE legacy_cutover SET seed_sha256=$2 WHERE store_id=$1 AND revision=0 AND status='reconciled' AND (seed_sha256 IS NULL OR seed_sha256=$2)")
        .bind(master.id).bind(digest).execute(pool).await?.rows_affected();
    ensure!(
        changed == 1,
        "seed conflict: master already bound or activated"
    );
    Ok(())
}

pub async fn inspect_import(
    plan: &Path,
    pg: &str,
    dir: &Path,
    url: &str,
    cleanup: bool,
    approval: Option<&Path>,
    recover: bool,
) -> Result<Evidence> {
    let binding = Binding::read(plan, approval, cleanup, url)?;
    let (snapshot, bundle) = load_snapshot_and_bundle(plan, cleanup, approval)?;
    ensure!(
        binding.digest == Binding::read(plan, approval, cleanup, url)?.digest,
        "receipt conflict: plan changed while loading"
    );
    let pool = PgPoolOptions::new().max_connections(1).connect(pg).await?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let receipt: bool =
        sqlx::query_scalar("SELECT to_regclass('initial_import_receipt') IS NOT NULL")
            .fetch_one(&mut *tx)
            .await?;
    let migration_id = if receipt {
        let (id,digest,snapshot_sha):(Uuid,String,String)=sqlx::query_as("SELECT migration_id,binding_sha256,snapshot_sha256 FROM initial_import_receipt WHERE singleton").fetch_optional(&mut *tx).await?.context("receipt conflict: empty receipt")?;
        ensure!(
            digest == binding.digest && snapshot_sha == binding.snapshot,
            "receipt conflict: approved import differs"
        );
        Some(id)
    } else {
        None
    };
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM stores")
        .fetch_one(&mut *tx)
        .await?;
    ensure!(
        count as usize == bundle.stores.len(),
        "database conflict: store count"
    );
    baseline(&mut tx, &bundle).await?;
    let has_table: bool = sqlx::query_scalar("SELECT to_regclass('legacy_cutover') IS NOT NULL")
        .fetch_one(&mut *tx)
        .await?;
    let recorded = has_table && verify_cutover(&mut tx, &bundle, &binding).await?;
    ensure!(
        recorded || migration_id.is_none(),
        "receipt conflict: missing cutover"
    );
    let bound: Option<String> = if recorded {
        sqlx::query_scalar("SELECT seed_sha256 FROM legacy_cutover JOIN stores ON stores.id=legacy_cutover.store_id WHERE stores.role='master' AND revision=0 AND status='reconciled'").fetch_one(&mut *tx).await.context("seed conflict: missing master baseline or already active")?
    } else {
        None
    };
    let mut stores = vec![];
    let mut tokens = HashMap::new();
    for store in &bundle.stores {
        check_paths(dir, store)?;
        let db = dir.join(format!("pos-{}.db", store.code));
        let cred = credential_path(dir, store);
        let seed = db.try_exists()?;
        let credential = cred.try_exists()?;
        ensure!(
            migration_id.is_some() || seed && credential,
            "missing legacy evidence for {}",
            store.code
        );
        let mut token = None;
        if store.role == "master" && seed {
            if let Some(digest) = &bound {
                ensure!(
                    &sha256_file(&db)? == digest,
                    "seed conflict: changed master digest"
                );
            }
        }
        if credential {
            let c: StoreCredentialsSidecar = serde_json::from_slice(&fs::read(&cred)?)
                .context("credential conflict: invalid sidecar")?;
            ensure!(
                c.store_id == store.id && c.store_code == store.code && c.master_api_url == url,
                "credential conflict: identity for {}",
                store.code
            );
            token = Some(c.bearer_token);
        }
        if seed {
            let bearer = seed_token(&db, store, &bundle, snapshot.generated_at, url)
                .with_context(|| format!("seed conflict: {}", store.code))?;
            ensure!(
                token.as_ref().is_none_or(|t| t == &bearer),
                "credential conflict: seed for {}",
                store.code
            );
            token = Some(bearer);
        }
        let token = token.context("credential conflict: missing seed and credential")?;
        let valid:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM stores WHERE id=$1 AND is_active AND api_token_hash=$2 AND created_at=$3)")
            .bind(store.id).bind(pos_core::crypto::sha256_hex(token.as_bytes())).bind(snapshot.generated_at).fetch_one(&mut *tx).await?;
        ensure!(
            valid && !token.is_empty(),
            "credential conflict: database binding for {}",
            store.code
        );
        tokens.insert(store.id, token);
        stores.push(Export {
            code: store.code.clone(),
            store_id: store.id,
            seed,
            credential,
        });
    }
    tx.commit().await?;
    if recover {
        if migration_id.is_none() {
            let mut legacy = pool.begin().await?;
            sqlx::raw_sql(include_str!(
                "../../../crates/pos-core/migrations/postgres/0006_legacy_cutover.sql"
            ))
            .execute(&mut *legacy)
            .await?;
            sqlx::query("LOCK TABLE legacy_cutover IN SHARE ROW EXCLUSIVE MODE")
                .execute(&mut *legacy)
                .await?;
            if !verify_cutover(&mut legacy, &bundle, &binding).await? {
                record_stores(&mut legacy, &bundle, &snapshot, &binding).await?;
            }
            legacy.commit().await?;
        }
        for (store, export) in bundle.stores.iter().zip(&mut stores) {
            let token = &tokens[&store.id];
            if !export.credential {
                publish_credential(dir, store, url, token)?;
                export.credential = true;
            }
            if !export.seed {
                let db = dir.join(format!("pos-{}.db", store.code));
                publish_seed(&db, store, &bundle, snapshot.generated_at, url, token)?;
                export.seed = true;
            }
        }
        bind_master(&pool, &bundle, dir, snapshot.generated_at, url, &tokens).await?;
    }
    Ok(Evidence {
        migration_id,
        plan_snapshot_sha256: binding.snapshot,
        committed: true,
        exports_complete: stores.iter().all(|s| s.seed && s.credential),
        stores,
    })
}
