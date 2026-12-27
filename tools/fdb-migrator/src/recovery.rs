//! Initial import evidence. Verification never applies migrations or opens a writable seed.
use super::*;
use anyhow::ensure;
use sqlx::Row;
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProductSnapshotRow {
    id: String,
    barcode: String,
    sku: Option<String>,
    name: String,
    department_id: Option<String>,
    group_id: Option<String>,
    size: Option<String>,
    color: Option<String>,
    cost_cents: i64,
    price_cents: i64,
    wholesale_cents: i64,
    wholesale_min_qty: i32,
    tracks_inventory: i32,
    min_stock: i32,
    price_updated_at: DateTime<Utc>,
    price_updated_by_store_id: String,
    is_active: i32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    origin_type: Option<String>,
    label_text: Option<String>,
}

impl ProductSnapshotRow {
    fn same_immutable_fields(&self, other: &Self) -> bool {
        self.id == other.id
            && self.sku == other.sku
            && self.name == other.name
            && self.department_id == other.department_id
            && self.group_id == other.group_id
            && self.size == other.size
            && self.color == other.color
            && self.cost_cents == other.cost_cents
            && self.price_cents == other.price_cents
            && self.wholesale_cents == other.wholesale_cents
            && self.wholesale_min_qty == other.wholesale_min_qty
            && self.tracks_inventory == other.tracks_inventory
            && self.min_stock == other.min_stock
            && self.price_updated_at == other.price_updated_at
            && self.price_updated_by_store_id == other.price_updated_by_store_id
            && self.is_active == other.is_active
            && self.created_at == other.created_at
            && self.origin_type == other.origin_type
    }
}

struct PgVerifyData {
    products: HashMap<String, ProductSnapshotRow>,
    stores: HashMap<String, (Option<String>, i32, Option<DateTime<Utc>>, DateTime<Utc>, DateTime<Utc>)>,
    sales_tickets: HashSet<(String, String, String, i64, i64)>,
}

fn trunc_pg_micros(dt: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp_micros(dt.timestamp_micros()).unwrap_or(dt)
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum NormVal {
    Null,
    Int(i64),
    Real(u64),
    Text(String),
    Blob(Vec<u8>),
}

fn table_columns(conn: &Connection, schema: &str, table: &str) -> Result<Vec<String>> {
    let sql = format!("PRAGMA {schema}.table_info(\"{table}\")");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
    let mut cols = Vec::new();
    for row in rows {
        cols.push(row?);
    }
    Ok(cols)
}

fn normalize_sqlite_val(col_name: &str, val: rusqlite::types::Value) -> NormVal {
    match val {
        rusqlite::types::Value::Null => NormVal::Null,
        rusqlite::types::Value::Integer(i) => NormVal::Int(i),
        rusqlite::types::Value::Real(f) => {
            NormVal::Real(if f == 0.0 { 0 } else { f.to_bits() })
        }
        rusqlite::types::Value::Text(s) => {
            if col_name.ends_with("_at") {
                if let Ok(dt) = DateTime::parse_from_rfc3339(&s) {
                    let utc = trunc_pg_micros(dt.with_timezone(&Utc));
                    return NormVal::Text(
                        utc.to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
                    );
                }
            }
            NormVal::Text(s)
        }
        rusqlite::types::Value::Blob(b) => NormVal::Blob(b),
    }
}

fn read_normalized_rows(
    conn: &Connection,
    schema: &str,
    table: &str,
    cols: &[String],
) -> Result<Vec<Vec<NormVal>>> {
    let col_list = cols
        .iter()
        .map(|c| format!("\"{}\"", c.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!("SELECT {col_list} FROM \"{schema}\".\"{table}\"");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |r| {
        let mut out = Vec::with_capacity(cols.len());
        for (i, col) in cols.iter().enumerate() {
            let val: rusqlite::types::Value = r.get(i)?;
            out.push(normalize_sqlite_val(col, val));
        }
        Ok(out)
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    out.sort();
    Ok(out)
}

fn parse_rfc3339_utc(raw: &str) -> Result<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(raw)
        .with_context(|| format!("invalid RFC3339 timestamp '{raw}'"))?
        .with_timezone(&Utc))
}

async fn fetch_pg_verify_data(conn: &mut sqlx::PgConnection) -> Result<PgVerifyData> {
    let prod_rows = sqlx::query(
        "SELECT id::text, barcode, sku, name, department_id::text, group_id::text, size, color,
                cost_cents, price_cents, wholesale_cents, wholesale_min_qty, tracks_inventory,
                min_stock, price_updated_at, price_updated_by_store_id::text, is_active,
                created_at, updated_at, origin_type, label_text
         FROM products",
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut products = HashMap::with_capacity(prod_rows.len());
    for r in prod_rows {
        let row = ProductSnapshotRow {
            id: r.get("id"),
            barcode: r.get("barcode"),
            sku: r.get("sku"),
            name: r.get("name"),
            department_id: r.get("department_id"),
            group_id: r.get("group_id"),
            size: r.get("size"),
            color: r.get("color"),
            cost_cents: r.get("cost_cents"),
            price_cents: r.get("price_cents"),
            wholesale_cents: r.get("wholesale_cents"),
            wholesale_min_qty: r.get("wholesale_min_qty"),
            tracks_inventory: i32::from(r.get::<bool, _>("tracks_inventory")),
            min_stock: r.get("min_stock"),
            price_updated_at: trunc_pg_micros(r.get("price_updated_at")),
            price_updated_by_store_id: r.get("price_updated_by_store_id"),
            is_active: i32::from(r.get::<bool, _>("is_active")),
            created_at: trunc_pg_micros(r.get("created_at")),
            updated_at: trunc_pg_micros(r.get("updated_at")),
            origin_type: r.get("origin_type"),
            label_text: r.get("label_text"),
        };
        products.insert(row.id.clone(), row);
    }

    let store_rows = sqlx::query(
        "SELECT id::text, public_key_hex, is_active, last_sync_at, created_at, updated_at FROM stores",
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut stores = HashMap::with_capacity(store_rows.len());
    for r in store_rows {
        stores.insert(
            r.get::<String, _>("id"),
            (
                r.get("public_key_hex"),
                i32::from(r.get::<bool, _>("is_active")),
                r.get::<Option<DateTime<Utc>>, _>("last_sync_at")
                    .map(trunc_pg_micros),
                trunc_pg_micros(r.get("created_at")),
                trunc_pg_micros(r.get("updated_at")),
            ),
        );
    }

    let ticket_rows = sqlx::query(
        "SELECT id::text, store_id::text, ticket_number, subtotal_cents, total_cents FROM sales_tickets",
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut sales_tickets = HashSet::with_capacity(ticket_rows.len());
    for r in ticket_rows {
        sales_tickets.insert((
            r.get("id"),
            r.get("store_id"),
            r.get("ticket_number"),
            r.get("subtotal_cents"),
            r.get("total_cents"),
        ));
    }

    Ok(PgVerifyData {
        products,
        stores,
        sales_tickets,
    })
}

fn read_sqlite_products(conn: &Connection, schema: &str) -> Result<HashMap<String, ProductSnapshotRow>> {
    let sql = format!(
        "SELECT id, barcode, sku, name, department_id, group_id, size, color,
                cost_cents, price_cents, wholesale_cents, wholesale_min_qty, tracks_inventory,
                min_stock, price_updated_at, price_updated_by_store_id, is_active,
                created_at, updated_at, origin_type, label_text
         FROM {schema}.products"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, Option<String>>(6)?,
            r.get::<_, Option<String>>(7)?,
            r.get::<_, i64>(8)?,
            r.get::<_, i64>(9)?,
            r.get::<_, i64>(10)?,
            r.get::<_, i32>(11)?,
            r.get::<_, i32>(12)?,
            r.get::<_, i32>(13)?,
            r.get::<_, String>(14)?,
            r.get::<_, String>(15)?,
            r.get::<_, i32>(16)?,
            r.get::<_, String>(17)?,
            r.get::<_, String>(18)?,
            r.get::<_, Option<String>>(19)?,
            r.get::<_, Option<String>>(20)?,
        ))
    })?;
    let mut out = HashMap::new();
    for item in rows {
        let (
            id,
            barcode,
            sku,
            name,
            department_id,
            group_id,
            size,
            color,
            cost_cents,
            price_cents,
            wholesale_cents,
            wholesale_min_qty,
            tracks_inventory,
            min_stock,
            price_updated_at,
            price_updated_by_store_id,
            is_active,
            created_at,
            updated_at,
            origin_type,
            label_text,
        ) = item?;
        out.insert(
            id.clone(),
            ProductSnapshotRow {
                id,
                barcode,
                sku,
                name,
                department_id,
                group_id,
                size,
                color,
                cost_cents,
                price_cents,
                wholesale_cents,
                wholesale_min_qty,
                tracks_inventory,
                min_stock,
                price_updated_at: trunc_pg_micros(parse_rfc3339_utc(&price_updated_at)?),
                price_updated_by_store_id,
                is_active,
                created_at: trunc_pg_micros(parse_rfc3339_utc(&created_at)?),
                updated_at: trunc_pg_micros(parse_rfc3339_utc(&updated_at)?),
                origin_type,
                label_text,
            },
        );
    }
    Ok(out)
}

fn verify_products_pg(
    conn: &Connection,
    pg: &PgVerifyData,
) -> Result<()> {
    let plan_products = read_sqlite_products(conn, "main")?;
    let seed_products = read_sqlite_products(conn, "seed")?;
    ensure!(
        seed_products.len() == pg.products.len(),
        "unexpected or missing rows in products (seed={} pg={})",
        seed_products.len(),
        pg.products.len()
    );
    ensure!(
        seed_products.len() == plan_products.len(),
        "unexpected or missing rows in products (seed={} plan={})",
        seed_products.len(),
        plan_products.len()
    );
    for (id, seed_row) in &seed_products {
        let pg_row = pg
            .products
            .get(id)
            .with_context(|| format!("unexpected product {id} not in PostgreSQL"))?;
        ensure!(
            seed_row == pg_row,
            "product {id} in seed differs from PostgreSQL"
        );
        let plan_row = plan_products
            .get(id)
            .with_context(|| format!("unexpected product {id} not in plan snapshot"))?;
        ensure!(
            seed_row.same_immutable_fields(plan_row),
            "product {id} has unauthorized non-label change vs plan snapshot"
        );
        let barcode_changed = seed_row.barcode != plan_row.barcode;
        let label_changed = seed_row.label_text != plan_row.label_text;
        if barcode_changed {
            ensure!(
                pos_core::epl::barcode::is_valid_upce(&seed_row.barcode)
                    && pos_core::epl::barcode::normalize_barcode_key(&seed_row.barcode)
                        == pos_core::epl::barcode::normalize_barcode_key(&plan_row.barcode),
                "product {id} barcode diff '{}' -> '{}' is not a valid UPC-E restoration",
                plan_row.barcode,
                seed_row.barcode
            );
        }
        if label_changed {
            ensure!(
                seed_row
                    .label_text
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty()),
                "product {id} label_text diff is empty"
            );
        }
        if !barcode_changed && !label_changed {
            ensure!(
                seed_row.updated_at == plan_row.updated_at,
                "product {id} updated_at changed without barcode or label_text update"
            );
        }
    }
    Ok(())
}

// Use the same exporter in memory so archive selection, settings and row values
// are checked against the reviewed plan and PostgreSQL even for pre-receipt installations.
fn seed_token(
    path: &Path,
    store: &StoreRow,
    bundle: &MigrationBundle,
    at: DateTime<Utc>,
    url: &str,
    pg: Option<&PgVerifyData>,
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
        if let Some(pg_data) = pg {
            match table {
                "products" => {
                    verify_products_pg(&conn, pg_data)?;
                    continue;
                }
                "app_settings" => {
                    let mismatch: bool = conn.query_row(
                        "SELECT EXISTS(SELECT store_id, key, value_json FROM main.app_settings EXCEPT SELECT store_id, key, value_json FROM seed.app_settings)
                         OR EXISTS(SELECT store_id, key, value_json FROM seed.app_settings EXCEPT SELECT store_id, key, value_json FROM main.app_settings)",
                        [],
                        |r| r.get(0),
                    )?;
                    ensure!(!mismatch, "unexpected or missing rows in app_settings");
                    continue;
                }
                "sync_state" => {
                    let key_mismatch: bool = conn.query_row(
                        "SELECT EXISTS(SELECT key FROM main.sync_state EXCEPT SELECT key FROM seed.sync_state)
                         OR EXISTS(SELECT key FROM seed.sync_state EXCEPT SELECT key FROM main.sync_state)",
                        [],
                        |r| r.get(0),
                    )?;
                    ensure!(!key_mismatch, "unexpected or missing keys in sync_state");
                    let mut stmt = conn.prepare("SELECT key, value FROM seed.sync_state")?;
                    let kv_rows = stmt.query_map([], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })?;
                    for kv in kv_rows {
                        let (k, v) = kv?;
                        let parsed: i64 = v
                            .parse()
                            .with_context(|| format!("invalid sync_state integer for {k}: {v}"))?;
                        if k.starts_with("archive_rev:") {
                            ensure!(parsed >= 1, "invalid archive_rev for {k}: {parsed}");
                        } else {
                            ensure!(parsed >= 0, "invalid sync_state for {k}: {parsed}");
                        }
                    }
                    continue;
                }
                "stores" => {
                    let mismatch: bool = conn.query_row(
                        "SELECT EXISTS(SELECT id, code, name, role, is_active FROM main.stores EXCEPT SELECT id, code, name, role, is_active FROM seed.stores)
                         OR EXISTS(SELECT id, code, name, role, is_active FROM seed.stores EXCEPT SELECT id, code, name, role, is_active FROM main.stores)",
                        [],
                        |r| r.get(0),
                    )?;
                    ensure!(!mismatch, "unexpected or missing rows in stores");
                    let mut stmt = conn.prepare(
                        "SELECT id, public_key_hex, is_active, last_sync_at, created_at, updated_at FROM seed.stores",
                    )?;
                    let rows = stmt.query_map([], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, Option<String>>(1)?,
                            r.get::<_, i32>(2)?,
                            r.get::<_, Option<String>>(3)?,
                            r.get::<_, String>(4)?,
                            r.get::<_, String>(5)?,
                        ))
                    })?;
                    for row in rows {
                        let (id, pubkey, is_active, last_sync, created, updated) = row?;
                        let created_dt = trunc_pg_micros(parse_rfc3339_utc(&created)?);
                        let updated_dt = trunc_pg_micros(parse_rfc3339_utc(&updated)?);
                        let last_sync_dt = last_sync
                            .as_deref()
                            .map(parse_rfc3339_utc)
                            .transpose()?
                            .map(trunc_pg_micros);
                        let at_micros = trunc_pg_micros(at);
                        if let Some((pg_pk, pg_active, pg_last, pg_created, pg_updated)) =
                            pg_data.stores.get(&id)
                        {
                            let matches_pg = &pubkey == pg_pk
                                && is_active == *pg_active
                                && &last_sync_dt == pg_last
                                && created_dt == *pg_created
                                && updated_dt == *pg_updated;
                            let matches_plan = pubkey.is_none()
                                && is_active == 1
                                && last_sync_dt == Some(at_micros)
                                && created_dt == at_micros
                                && updated_dt == at_micros;
                            ensure!(
                                matches_pg || matches_plan,
                                "unexpected store metadata for {id}"
                            );
                        } else {
                            anyhow::bail!("unexpected store {id} not in PostgreSQL");
                        }
                    }
                    continue;
                }
                "sales_tickets" => {
                    let cols = table_columns(&conn, "main", table)?;
                    let main_rows = read_normalized_rows(&conn, "main", table, &cols)?;
                    let seed_rows = read_normalized_rows(&conn, "seed", table, &cols)?;
                    let mut main_counts: HashMap<Vec<NormVal>, usize> = HashMap::new();
                    for row in main_rows {
                        *main_counts.entry(row).or_insert(0) += 1;
                    }
                    let mut seed_counts: HashMap<Vec<NormVal>, usize> = HashMap::new();
                    for row in seed_rows {
                        *seed_counts.entry(row).or_insert(0) += 1;
                    }
                    for (row, &count) in &main_counts {
                        let seed_count = seed_counts.get(row).copied().unwrap_or(0);
                        ensure!(
                            seed_count >= count,
                            "unexpected or missing rows in sales_tickets"
                        );
                    }
                    let col_idx = |name: &str| -> Result<usize> {
                        cols.iter()
                            .position(|c| c == name)
                            .with_context(|| format!("missing column {name} in sales_tickets"))
                    };
                    let i_id = col_idx("id")?;
                    let i_store_id = col_idx("store_id")?;
                    let i_ticket_number = col_idx("ticket_number")?;
                    let i_subtotal = col_idx("subtotal_cents")?;
                    let i_total = col_idx("total_cents")?;
                    let as_text = |v: &NormVal, col: &str| -> Result<String> {
                        match v {
                            NormVal::Text(s) => Ok(s.clone()),
                            other => anyhow::bail!(
                                "unexpected non-text value for sales_tickets.{col}: {other:?}"
                            ),
                        }
                    };
                    let as_int = |v: &NormVal, col: &str| -> Result<i64> {
                        match v {
                            NormVal::Int(i) => Ok(*i),
                            other => anyhow::bail!(
                                "unexpected non-int value for sales_tickets.{col}: {other:?}"
                            ),
                        }
                    };
                    for (row, &seed_count) in &seed_counts {
                        let main_count = main_counts.get(row).copied().unwrap_or(0);
                        if seed_count > main_count {
                            let key = (
                                as_text(&row[i_id], "id")?,
                                as_text(&row[i_store_id], "store_id")?,
                                as_text(&row[i_ticket_number], "ticket_number")?,
                                as_int(&row[i_subtotal], "subtotal_cents")?,
                                as_int(&row[i_total], "total_cents")?,
                            );
                            ensure!(
                                pg_data.sales_tickets.contains(&key),
                                "unexpected sales_ticket {} in seed",
                                key.0
                            );
                        }
                    }
                    continue;
                }
                _ => {
                    let cols = table_columns(&conn, "main", table)?;
                    ensure!(
                        read_normalized_rows(&conn, "main", table, &cols)?
                            == read_normalized_rows(&conn, "seed", table, &cols)?,
                        "unexpected or missing rows in {table}"
                    );
                    continue;
                }
            }
        }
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
    let mut conn = pool.acquire().await?;
    let pg_data = fetch_pg_verify_data(&mut conn).await?;
    drop(conn);
    let token = seed_token(&db, master, bundle, at, url, Some(&pg_data))
        .context("seed conflict: master")?;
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

/// Export all per-store SQLite seeds from PostgreSQL using existing sidecar credentials when present,
/// then bind the master seed digest in `legacy_cutover`.
pub async fn export_all_from_pg(
    plan: &Path,
    pg: &str,
    dir: &Path,
    server_url_override: Option<&str>,
    cleanup: bool,
    approval: Option<&Path>,
) -> Result<Vec<PathBuf>> {
    let (snapshot, bundle) = load_snapshot_and_bundle(plan, cleanup, approval)?;
    let pool = PgPoolOptions::new().max_connections(4).connect(pg).await?;
    let mut tokens = HashMap::new();
    let mut exported = Vec::with_capacity(bundle.stores.len());
    let mut master_url = server_url_override.unwrap_or("").to_string();
    for store in &bundle.stores {
        let cred = credential_path(dir, store);
        let mut sidecar_token: Option<String> = None;
        let mut sidecar_url: Option<String> = None;
        if cred.try_exists()? {
            let c: StoreCredentialsSidecar = serde_json::from_slice(&fs::read(&cred)?)
                .context("credential conflict: invalid sidecar")?;
            ensure!(
                c.store_id == store.id && c.store_code == store.code,
                "credential conflict: identity for {}",
                store.code
            );
            sidecar_token = Some(c.bearer_token);
            sidecar_url = Some(c.master_api_url);
        }
        let effective_url = server_url_override
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or(sidecar_url)
            .unwrap_or_default();
        if store.role == "master" && !effective_url.is_empty() {
            master_url = effective_url.clone();
        }
        let path = crate::reconcile_store::export_sqlite_from_pg_with_credentials(
            &pool,
            &store.code,
            dir,
            (!effective_url.is_empty()).then_some(effective_url.as_str()),
            sidecar_token.as_deref(),
        )
        .await?;
        if let Some(tok) = sidecar_token {
            tokens.insert(store.id, tok);
        }
        exported.push(path);
    }
    if let Some(master) = bundle.stores.iter().find(|s| s.role == "master") {
        if tokens.contains_key(&master.id) {
            bind_master(
                &pool,
                &bundle,
                dir,
                snapshot.generated_at,
                &master_url,
                &tokens,
            )
            .await?;
        }
    }
    Ok(exported)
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
    let pg_data = fetch_pg_verify_data(&mut tx).await?;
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
            let bearer = seed_token(&db, store, &bundle, snapshot.generated_at, url, Some(&pg_data))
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
                crate::reconcile_store::export_sqlite_from_pg_with_credentials(
                    &pool,
                    &store.code,
                    dir,
                    Some(url),
                    Some(token.as_str()),
                )
                .await?;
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
