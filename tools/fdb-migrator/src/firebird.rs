//! Firebird database, gbak backup and JSON fixture extractor.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use pos_core::Money;
use serde::{Deserialize, Serialize};
use tempfile::TempDir;

use crate::cp1252::decode_cp1252_nfc_trimmed;
use crate::dedup::StoreProductRecord;
use crate::epoch::{detect_epoch, EpochSignals, SchemaEpoch};
use crate::layaway_reconcile::{
    LegacyAbono, LegacyCreditTicket, LegacyCreditTicketItem, LegacyLayawayAccount,
};

#[cfg(not(windows))]
const DEFAULT_FB_LINUX_DIR: &str = "/data/Apps/gemini_cli/brain/3a382756-3053-44f6-9098-334057597aac/scratch/fb25/linux/FirebirdCS-2.5.9.27139-0.amd64/root/opt/firebird";
#[cfg(not(windows))]
const DEFAULT_FB_WIN32_DIR: &str =
    "/data/Apps/gemini_cli/brain/3a382756-3053-44f6-9098-334057597aac/scratch/fb25/win32";

/// Legacy department record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyDepartment {
    pub legacy_id: i64,
    pub name: String,
    pub is_active: bool,
}

/// Legacy historical sales ticket (`VENTATICKETS`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacySalesTicket {
    pub legacy_ticket_id: i64,
    pub ticket_number: String,
    pub subtotal_cents: Money,
    pub discount_cents: Money,
    pub total_cents: Money,
    pub status: String,
    pub sold_at: DateTime<Utc>,
    pub items: Vec<LegacySalesTicketItem>,
    #[serde(default)]
    pub returned_items: Vec<LegacySalesTicketItem>,
    pub payments: Vec<LegacyMixedPayment>,
}

/// Legacy sales ticket line item (`VENTATICKETS_ARTICULOS`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacySalesTicketItem {
    pub barcode: String,
    pub product_name: String,
    pub quantity: i64,
    pub unit_price_cents: Money,
    pub discount_cents: Money,
    pub line_total_cents: Money,
    pub used_wholesale: bool,
}

/// Legacy mixed payment line (`PAGOS_MIXTOS` or fallback from `VENTATICKETS.FORMA_PAGO`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyMixedPayment {
    pub payment_method: String,
    pub amount_cents: Money,
    pub tendered_cents: Money,
    pub change_cents: Money,
    pub reference: Option<String>,
}

/// Legacy register shift / corte (`OPERACIONES`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyCorte {
    pub legacy_corte_id: i64,
    pub opened_at: DateTime<Utc>,
    pub closed_at: Option<DateTime<Utc>>,
    pub opening_cash_cents: Money,
    pub cash_sales_cents: Money,
    pub card_sales_cents: Money,
    pub other_sales_cents: Money,
    pub layaway_payments_cents: Money,
    pub cash_in_cents: Money,
    pub cash_out_cents: Money,
    pub expected_cash_cents: Money,
    pub counted_cash_cents: Money,
    pub difference_cents: Money,
    pub notes: Option<String>,
}

/// Legacy cash drawer movement (`MOVIMIENTOS`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyCashMovement {
    pub legacy_movement_id: i64,
    pub legacy_corte_id: Option<i64>,
    pub movement_type: String,
    pub amount_cents: Money,
    pub reason: String,
    pub created_at: DateTime<Utc>,
}

/// Full normalized extract for a single store (`.FDB`, `.FBK` or `.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoreExtract {
    pub store_code: String,
    pub store_rank: usize,
    pub store_name: String,
    pub epoch: SchemaEpoch,
    pub epoch_signals: EpochSignals,
    #[serde(default)]
    pub departments: Vec<LegacyDepartment>,
    #[serde(default)]
    pub products: Vec<StoreProductRecord>,
    #[serde(default)]
    pub layaway_accounts: Vec<LegacyLayawayAccount>,
    #[serde(default)]
    pub sales_tickets: Vec<LegacySalesTicket>,
    #[serde(default)]
    pub cortes: Vec<LegacyCorte>,
    #[serde(default)]
    pub cash_movements: Vec<LegacyCashMovement>,
    #[serde(default)]
    pub returned_abonos: Vec<LegacyAbono>,
}

#[derive(Debug, Clone)]
struct FirebirdPaths {
    #[cfg(not(windows))]
    linux_dir: PathBuf,
    win32_dir: PathBuf,
}

fn default_win32_dir() -> PathBuf {
    #[cfg(windows)]
    {
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf))
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."))
    }
    #[cfg(not(windows))]
    {
        PathBuf::from(DEFAULT_FB_WIN32_DIR)
    }
}

impl FirebirdPaths {
    fn from_env() -> Self {
        #[cfg(not(windows))]
        let linux_dir = std::env::var_os("POS_FB_LINUX_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_FB_LINUX_DIR));
        let win32_dir = std::env::var_os("POS_FB_WIN32_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(default_win32_dir);
        Self {
            #[cfg(not(windows))]
            linux_dir,
            win32_dir,
        }
    }
}

/// Extracts a store database from a private copy of a database or backup, or a JSON fixture.
pub fn extract_store(
    path: &Path,
    store_code: &str,
    store_rank: usize,
    store_name: Option<&str>,
) -> Result<StoreExtract> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if ext == "json" {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("reading JSON store fixture {}", path.display()))?;
        let mut extract: StoreExtract = serde_json::from_str(&raw)
            .with_context(|| format!("parsing JSON store fixture {}", path.display()))?;
        extract.store_code = store_code.to_string();
        extract.store_rank = store_rank;
        if let Some(name) = store_name {
            extract.store_name = name.to_string();
        }
        for p in &mut extract.products {
            p.store_code = store_code.to_string();
            p.store_rank = store_rank;
        }
        for a in &mut extract.layaway_accounts {
            a.store_code = store_code.to_string();
        }
        return Ok(extract);
    }

    extract_firebird_fdb(
        path,
        store_code,
        store_rank,
        store_name.unwrap_or(store_code),
    )
}

pub(crate) fn is_firebird_backup(src: &Path) -> bool {
    src.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("fbk"))
}

fn copy_readonly_to_temp(src: &Path) -> Result<(TempDir, PathBuf)> {
    let dir = TempDir::new().context("creating temporary Firebird workspace")?;
    let dst = dir.path().join(if is_firebird_backup(src) { "source.fbk" } else { "source.fdb" });
    fs::copy(src, &dst)
        .with_context(|| format!("copying {} to {}", src.display(), dst.display()))?;
    let mut perms = fs::metadata(&dst)
        .with_context(|| format!("reading permissions of {}", dst.display()))?
        .permissions();
    perms.set_readonly(false);
    fs::set_permissions(&dst, perms)
        .with_context(|| format!("clearing read-only flag on {}", dst.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dst, fs::Permissions::from_mode(0o600))
            .with_context(|| format!("setting 0600 permissions on {}", dst.display()))?;
    }
    Ok((dir, dst))
}

fn run_isql_raw(paths: &FirebirdPaths, db_path: &Path, sql: &str) -> Result<Vec<u8>> {
    #[cfg(windows)]
    {
        let lock_dir = TempDir::new().context("creating FIREBIRD_LOCK temp dir")?;
        let tmp_dir = TempDir::new().context("creating FIREBIRD_TMP temp dir")?;
        let isql_exe = paths.win32_dir.join("isql.exe");
        // Win32 isql treats piped stdin as interactive, printing banners and
        // SQL>/CON> prompts into the LIST output. A regular file enables batch mode.
        let script_path = tmp_dir.path().join("query.sql");
        fs::write(&script_path, sql).context("writing Firebird query script")?;
        let script = fs::File::open(&script_path).context("opening Firebird query script")?;
        let output = Command::new(&isql_exe)
            .arg("-u")
            .arg("SYSDBA")
            .arg("-p")
            .arg("masterkey")
            .arg("-q")
            .arg(db_path)
            .env("FIREBIRD", &paths.win32_dir)
            .env("FIREBIRD_LOCK", lock_dir.path())
            .env("FIREBIRD_TMP", tmp_dir.path())
            .stdin(script)
            .output()
            .with_context(|| format!("executing {}", isql_exe.display()))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bail!("isql.exe failed ({}): {}", output.status, stderr.trim());
        }
        return Ok(output.stdout);
    }

    #[cfg(not(windows))]
    {
        let lock_dir = TempDir::new().context("creating FIREBIRD_LOCK temp dir")?;
        let tmp_dir = TempDir::new().context("creating FIREBIRD_TMP temp dir")?;
        let isql_bin = paths.linux_dir.join("bin").join("isql");
        let lib_dir = paths.linux_dir.join("lib");
        let mut child = Command::new(&isql_bin)
            .arg("-u")
            .arg("SYSDBA")
            .arg("-p")
            .arg("masterkey")
            .arg("-q")
            .arg(db_path)
            .env("FIREBIRD", &paths.linux_dir)
            .env("LD_LIBRARY_PATH", &lib_dir)
            .env("FIREBIRD_LOCK", lock_dir.path())
            .env("FIREBIRD_TMP", tmp_dir.path())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .with_context(|| format!("spawning {}", isql_bin.display()))?;
        {
            use std::io::Write;
            if let Some(stdin) = child.stdin.as_mut() {
                stdin.write_all(sql.as_bytes())?;
            }
        }
        let output = child.wait_with_output()?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bail!("isql failed ({}): {}", output.status, stderr.trim());
        }
        Ok(output.stdout)
    }
}

#[cfg(not(windows))]
fn convert_ods10_via_wine_gbak(paths: &FirebirdPaths, src_fdb: &Path, work_dir: &Path) -> Result<PathBuf> {
    let fbk_path = work_dir.join("backup.fbk");
    let gbak_exe = paths.win32_dir.join("gbak.exe");

    let wine_out = Command::new("wine")
        .arg(&gbak_exe)
        .arg("-b")
        .arg("-g")
        .arg("-user")
        .arg("SYSDBA")
        .arg("-pass")
        .arg("masterkey")
        .arg(src_fdb)
        .arg(&fbk_path)
        .env("FIREBIRD", &paths.win32_dir)
        .output()
        .with_context(|| format!("running wine {} -b -g", gbak_exe.display()))?;
    if !wine_out.status.success() {
        let stderr = String::from_utf8_lossy(&wine_out.stderr);
        bail!("wine gbak.exe backup failed: {}", stderr.trim());
    }

    restore_backup(paths, &fbk_path, work_dir)
}

fn restore_backup(paths: &FirebirdPaths, fbk_path: &Path, work_dir: &Path) -> Result<PathBuf> {
    let dst_fdb = work_dir.join("restored.fdb");
    #[cfg(windows)]
    let gbak = paths.win32_dir.join("gbak.exe");
    #[cfg(not(windows))]
    let gbak = paths.linux_dir.join("bin").join("gbak");
    let mut command = Command::new(&gbak);
    #[cfg(windows)]
    command.env("FIREBIRD", &paths.win32_dir);
    #[cfg(not(windows))]
    command
        .env("FIREBIRD", &paths.linux_dir)
        .env("LD_LIBRARY_PATH", paths.linux_dir.join("lib"));
    let restore_out = command
        .arg("-c")
        .arg("-user")
        .arg("SYSDBA")
        .arg("-pass")
        .arg("masterkey")
        .arg(fbk_path)
        .arg(&dst_fdb)
        .env("FIREBIRD_LOCK", work_dir)
        .env("FIREBIRD_TMP", work_dir)
        .output()
        .with_context(|| format!("running {} -c", gbak.display()))?;
    if !restore_out.status.success() {
        let stderr = String::from_utf8_lossy(&restore_out.stderr);
        bail!("gbak -c restore failed: {}", stderr.trim());
    }
    Ok(dst_fdb)
}

fn prepare_queryable_fdb(paths: &FirebirdPaths, src: &Path) -> Result<(TempDir, PathBuf)> {
    let (work_dir, copy_path) = copy_readonly_to_temp(src)?;
    if is_firebird_backup(src) {
        let restored = restore_backup(paths, &copy_path, work_dir.path())?;
        return Ok((work_dir, restored));
    }
    let probe = run_isql_raw(
        paths,
        &copy_path,
        "SET HEADING OFF;\nSELECT 1 FROM RDB$DATABASE;\n",
    );
    match probe {
        Ok(_) => Ok((work_dir, copy_path.to_path_buf())),
        Err(err) => {
            #[cfg(not(windows))]
            {
                let msg = err.to_string();
                if msg.contains("unsupported on-disk structure")
                    || msg.contains("ODS")
                    || msg.contains("is not a valid database")
                {
                    let upgraded = convert_ods10_via_wine_gbak(paths, &copy_path, work_dir.path())?;
                    return Ok((work_dir, upgraded));
                }
            }
            Err(err)
        }
    }
}

type RawRow = HashMap<String, Option<Vec<u8>>>;

/// Parses `SET LIST ON;` raw byte stdout into rows keyed by uppercase column name.
fn parse_isql_list_bytes(bytes: &[u8]) -> Vec<RawRow> {
    let mut rows = Vec::new();
    let mut current: RawRow = HashMap::new();

    for raw_line in bytes.split(|&b| b == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if line.iter().all(|b| b.is_ascii_whitespace()) {
            if !current.is_empty() {
                rows.push(std::mem::take(&mut current));
            }
            continue;
        }
        let Some(split_pos) = line.iter().position(|b| b.is_ascii_whitespace()) else {
            continue;
        };
        let key = String::from_utf8_lossy(&line[..split_pos]).trim().to_ascii_uppercase();
        if key.is_empty() {
            continue;
        }
        let mut val_start = split_pos;
        while val_start < line.len() && line[val_start].is_ascii_whitespace() {
            val_start += 1;
        }
        let val_slice = &line[val_start..];
        let trimmed_end = val_slice
            .iter()
            .rposition(|b| !b.is_ascii_whitespace())
            .map(|i| i + 1)
            .unwrap_or(0);
        let val = &val_slice[..trimmed_end];
        if val == b"<null>" {
            current.insert(key, None);
        } else {
            current.insert(key, Some(val.to_vec()));
        }
    }
    if !current.is_empty() {
        rows.push(current);
    }
    rows
}

fn query_rows(paths: &FirebirdPaths, db_path: &Path, sql: &str) -> Result<Vec<RawRow>> {
    let script = format!("SET LIST ON;\n{sql}\n");
    let bytes = run_isql_raw(paths, db_path, &script)?;
    Ok(parse_isql_list_bytes(&bytes))
}

fn row_text(row: &RawRow, col: &str) -> Option<String> {
    row.get(col)
        .and_then(|opt| opt.as_ref())
        .map(|b| decode_cp1252_nfc_trimmed(b))
        .filter(|s| !s.is_empty())
}

fn row_i64(row: &RawRow, col: &str) -> Option<i64> {
    row_text(row, col).and_then(|s| s.parse::<i64>().ok())
}

fn row_f64(row: &RawRow, col: &str) -> Option<f64> {
    row_text(row, col).and_then(|s| s.parse::<f64>().ok())
}

fn ticket_line_prices(row: &RawRow, qty: f64, quantity: i64) -> (Money, Money, Money) {
    let used = row_f64(row, "PRECIO_USADO");
    let final_price = row_f64(row, "PRECIO_FINAL");
    let total = row_f64(row, "TOTAL_ARTICULO");

    // After a downgrade, v2 rows coexist with modern rows in the same table.
    // PRECIO_USADO already includes discounts. Never replace an explicit zero total.
    if row_text(row, "AGREGADO_EN").is_none()
        && total.is_none()
        && final_price.unwrap_or_default() == 0.0
    {
        if let Some(price) = used {
            return (
                Money::from_f64(price),
                Money::from_f64(price * qty),
                Money::ZERO,
            );
        }
    }

    let unit = Money::from_f64(final_price.or(used).unwrap_or_default());
    let line = Money::from_f64(total.unwrap_or_default());
    let gross = unit.cents().saturating_mul(quantity);
    (unit, line, Money::from_cents((gross - line.cents()).max(0)))
}

fn parse_fb_timestamp(raw: &str) -> Option<DateTime<Utc>> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(ndt) = NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f") {
        return Some(DateTime::from_naive_utc_and_offset(ndt, Utc));
    }
    if let Ok(ndt) = NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
        return Some(DateTime::from_naive_utc_and_offset(ndt, Utc));
    }
    if let Ok(nd) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        let ndt = nd.and_hms_opt(0, 0, 0)?;
        return Some(DateTime::from_naive_utc_and_offset(ndt, Utc));
    }
    None
}

fn row_ts(row: &RawRow, col: &str) -> Option<DateTime<Utc>> {
    row_text(row, col).and_then(|s| parse_fb_timestamp(&s))
}

fn is_fb_true(row: &RawRow, col: &str) -> bool {
    matches!(
        row_text(row, col)
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("t" | "true" | "1" | "s" | "y")
    )
}

fn map_payment_method(raw: Option<&str>) -> String {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("t") => "card".to_string(),
        Some("v") => "voucher".to_string(),
        Some("r" | "b") => "transfer".to_string(),
        Some("c") => "credit_applied".to_string(),
        _ => "cash".to_string(),
    }
}

fn map_movement_type(raw: Option<&str>) -> String {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("e") => "in".to_string(),
        Some("s") => "out".to_string(),
        Some("p") => "layaway_payment".to_string(),
        Some(other) if !other.is_empty() => format!("unknown:{other}"),
        _ => "unknown".to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ParsedTicketItem {
    Active {
        ticket_id: i64,
        item: LegacySalesTicketItem,
    },
    Returned {
        ticket_id: i64,
        item: LegacySalesTicketItem,
    },
}

fn parse_ticket_item_row(row: &RawRow) -> Option<ParsedTicketItem> {
    let ticket_id = row_i64(row, "TICKET_ID")?;
    let barcode = row_text(row, "PRODUCTO_CODIGO").unwrap_or_else(|| "UNKNOWN".to_string());
    let product_name = row_text(row, "PRODUCTO_NOMBRE").unwrap_or_else(|| barcode.clone());
    let qty_f = row_f64(row, "CANTIDAD").unwrap_or(1.0);
    let is_returned = is_fb_true(row, "FUE_DEVUELTO") || qty_f <= 0.0;
    let used_wholesale = is_fb_true(row, "USA_MAYOREO");
    if is_returned {
        let quantity = qty_f.round() as i64;
        let (unit_price_cents, line_total_cents, discount_cents) =
            ticket_line_prices(row, qty_f, quantity);
        return Some(ParsedTicketItem::Returned {
            ticket_id,
            item: LegacySalesTicketItem {
                barcode,
                product_name,
                quantity,
                unit_price_cents,
                discount_cents,
                line_total_cents,
                used_wholesale,
            },
        });
    }
    let quantity = (qty_f.round() as i64).max(1);
    let (unit_price_cents, line_total_cents, discount_cents) =
        ticket_line_prices(row, qty_f, quantity);
    Some(ParsedTicketItem::Active {
        ticket_id,
        item: LegacySalesTicketItem {
            barcode,
            product_name,
            quantity,
            unit_price_cents,
            discount_cents,
            line_total_cents,
            used_wholesale,
        },
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ParsedAbono {
    Active {
        client_key: i64,
        abono: LegacyAbono,
    },
    Returned(LegacyAbono),
}

fn parse_abono_row(
    row: &RawRow,
    epoch: SchemaEpoch,
    v2_to_old_client: &HashMap<i64, i64>,
) -> Option<ParsedAbono> {
    let abono_id = row_i64(row, "ID")?;
    let amount_cents = Money::from_f64(row_f64(row, "DMONTO").unwrap_or(0.0));
    let paid_at = match epoch {
        SchemaEpoch::V2xActive => row_ts(row, "DTFECHA").or_else(|| row_ts(row, "PAGADO_EN")),
        SchemaEpoch::V4V5Active => row_ts(row, "PAGADO_EN").or_else(|| row_ts(row, "DTFECHA")),
    }
    .unwrap_or_else(Utc::now);
    let reference = row_text(row, "FORMA_DE_PAGO").map(|m| map_payment_method(Some(&m)));
    let abono = LegacyAbono {
        abono_id,
        amount_cents,
        paid_at,
        reference,
    };
    let is_returned =
        row.get("DEVUELTO_EN").and_then(|o| o.as_ref()).is_some() || amount_cents.cents() <= 0;
    if is_returned {
        return Some(ParsedAbono::Returned(abono));
    }
    let client_key = match epoch {
        SchemaEpoch::V2xActive => row_i64(row, "CLIENTE_ID").or_else(|| {
            row_i64(row, "CLIENTESV2_CREDITO_ID").and_then(|cid| v2_to_old_client.get(&cid).copied())
        }),
        SchemaEpoch::V4V5Active => row_i64(row, "CLIENTESV2_CREDITO_ID").or_else(|| {
            row_i64(row, "CLIENTE_ID").and_then(|old| {
                v2_to_old_client
                    .iter()
                    .find_map(|(&v2, &o)| (o == old).then_some(v2))
            })
        }),
    }?;
    Some(ParsedAbono::Active { client_key, abono })
}

fn parse_movement_row(row: &RawRow) -> Option<LegacyCashMovement> {
    let mid = row_i64(row, "ID")?;
    let amount_cents = Money::from_f64(row_f64(row, "MONTO").unwrap_or(0.0));
    let created_at = row_ts(row, "CUANDO_FUE").unwrap_or_else(Utc::now);
    let reason = row_text(row, "COMENTARIOS").unwrap_or_else(|| "(migrated)".to_string());
    let movement_type = map_movement_type(row_text(row, "TIPO").as_deref());
    Some(LegacyCashMovement {
        legacy_movement_id: mid,
        legacy_corte_id: row_i64(row, "OPERACION_ID"),
        movement_type,
        amount_cents,
        reason,
        created_at,
    })
}

fn product_inventory(row: &RawRow) -> Result<(bool, Option<i64>)> {
    let qty = match row.get("DINVENTARIO") {
        Some(None) => None,
        _ => {
            let value = row_f64(row, "DINVENTARIO")
                .filter(|q| q.is_finite() && q.fract() == 0.0 && q.abs() < i64::MAX as f64)
                .context("DINVENTARIO unreadable or fractional; review before import")?;
            Some(value as i64)
        }
    };
    // v2 has no USA_INVENTARIO. Zero and negative quantities are still recorded balances.
    let tracked = if row.contains_key("USA_INVENTARIO") {
        is_fb_true(row, "USA_INVENTARIO")
    } else {
        qty.is_some()
    };
    Ok((tracked, qty))
}

fn extract_firebird_fdb(
    src: &Path,
    store_code: &str,
    store_rank: usize,
    store_name: &str,
) -> Result<StoreExtract> {
    let paths = FirebirdPaths::from_env();
    let (_work_dir, db_path) = prepare_queryable_fdb(&paths, src)?;

    // Pure v2 backups predate CLIENTESV2 and use CODIGO as the product PK.
    let schema = query_rows(
        &paths,
        &db_path,
        "SELECT RDB$FIELD_NAME AS FIELD_NAME FROM RDB$RELATION_FIELDS
         WHERE RDB$RELATION_NAME = 'PRODUCTOS' AND RDB$FIELD_NAME = 'USA_INVENTARIO'
         UNION ALL
         SELECT RDB$RELATION_NAME FROM RDB$RELATIONS WHERE RDB$RELATION_NAME = 'CLIENTESV2';",
    )?;
    let has_field = |name: &str| schema.iter().any(|row| row_text(row, "FIELD_NAME").as_deref() == Some(name));
    let pure_v2 = !has_field("CLIENTESV2");
    // 1. Epoch detection
    let epoch_rows = query_rows(
        &paths,
        &db_path,
        if pure_v2 { "SELECT (SELECT MAX(CREADO_EN) FROM VENTATICKETS) AS OVERALL_MAX_SOLD_AT, (SELECT MAX(DTFECHA) FROM ABONOS) AS V2_MAX_ABONO_AT FROM RDB$DATABASE;" } else { "SELECT
            (SELECT MAX(CREADO_EN) FROM VENTATICKETS) AS OVERALL_MAX_SOLD_AT,
            (SELECT MAX(CREADO_EN) FROM VENTATICKETS WHERE CLIENTESV2_CREDITO_ID IS NOT NULL) AS V4V5_MAX_SOLD_AT,
            (SELECT MAX(DTFECHA) FROM ABONOS) AS V2_MAX_ABONO_AT,
            (SELECT MAX(PAGADO_EN) FROM ABONOS) AS V4V5_MAX_ABONO_AT
         FROM RDB$DATABASE;" },
    )?;
    let epoch_signals = epoch_rows
        .first()
        .map(|r| EpochSignals {
            overall_max_sold_at: row_ts(r, "OVERALL_MAX_SOLD_AT"),
            v4v5_max_sold_at: row_ts(r, "V4V5_MAX_SOLD_AT"),
            v2_max_abono_at: row_ts(r, "V2_MAX_ABONO_AT"),
            v4v5_max_abono_at: row_ts(r, "V4V5_MAX_ABONO_AT"),
        })
        .unwrap_or_default();
    let epoch = detect_epoch(&epoch_signals);

    // 2. Departments
    let dept_rows = query_rows(
        &paths,
        &db_path,
        "SELECT ID, REPLACE(REPLACE(COALESCE(NOMBRE, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ') AS NOMBRE, ACTIVO FROM DEPARTAMENTOS;",
    )?;
    let mut departments = Vec::with_capacity(dept_rows.len());
    let mut dept_map: HashMap<i64, String> = HashMap::new();
    for r in &dept_rows {
        let Some(id) = row_i64(r, "ID") else {
            continue;
        };
        let Some(name) = row_text(r, "NOMBRE") else {
            continue;
        };
        let is_active = is_fb_true(r, "ACTIVO");
        dept_map.insert(id, name.clone());
        departments.push(LegacyDepartment {
            legacy_id: id,
            name,
            is_active,
        });
    }

    // 3. Product activity timestamps for dedup tie-breaking
    let last_sold_rows = query_rows(
        &paths,
        &db_path,
        if pure_v2 { "SELECT REPLACE(REPLACE(COALESCE(a.PRODUCTO_CODIGO, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ') AS CODIGO,
                MAX(COALESCE(t.VENDIDO_EN, a.PAGADO_EN)) AS LAST_SOLD_AT
         FROM VENTATICKETS_ARTICULOS a
         INNER JOIN VENTATICKETS t ON t.ID = a.TICKET_ID
         WHERE a.PRODUCTO_CODIGO IS NOT NULL
           AND COALESCE(t.ESTA_CANCELADO, 'f') NOT IN ('t', 'T', '1', 's', 'S')
           AND COALESCE(a.FUE_DEVUELTO, 'f') NOT IN ('t', 'T', '1', 's', 'S')
         GROUP BY REPLACE(REPLACE(COALESCE(a.PRODUCTO_CODIGO, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ');" } else { "SELECT REPLACE(REPLACE(COALESCE(a.PRODUCTO_CODIGO, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ') AS CODIGO,
                MAX(COALESCE(t.VENDIDO_EN, a.PAGADO_EN, a.AGREGADO_EN)) AS LAST_SOLD_AT
         FROM VENTATICKETS_ARTICULOS a
         INNER JOIN VENTATICKETS t ON t.ID = a.TICKET_ID
         WHERE a.PRODUCTO_CODIGO IS NOT NULL
           AND COALESCE(t.ESTA_CANCELADO, 'f') NOT IN ('t', 'T', '1', 's', 'S')
           AND COALESCE(a.FUE_DEVUELTO, 'f') NOT IN ('t', 'T', '1', 's', 'S')
         GROUP BY REPLACE(REPLACE(COALESCE(a.PRODUCTO_CODIGO, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ');" },
    )?;
    let mut last_sold_by_barcode: HashMap<String, DateTime<Utc>> = HashMap::new();
    for r in &last_sold_rows {
        if let (Some(code), Some(ts)) = (row_text(r, "CODIGO"), row_ts(r, "LAST_SOLD_AT")) {
            last_sold_by_barcode
                .entry(code)
                .and_modify(|prev| {
                    if ts > *prev {
                        *prev = ts;
                    }
                })
                .or_insert(ts);
        }
    }

    let mut last_hist_by_barcode: HashMap<String, DateTime<Utc>> = HashMap::new();
    let v2_hist_rows = query_rows(
        &paths,
        &db_path,
        "SELECT REPLACE(REPLACE(COALESCE(CODIGO_PRODUCTO, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ') AS CODIGO,
                MAX(CUANDO_FUE) AS LAST_HIST
         FROM HISTORIAL_INVENTARIO
         WHERE CODIGO_PRODUCTO IS NOT NULL
         GROUP BY REPLACE(REPLACE(COALESCE(CODIGO_PRODUCTO, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ');",
    )?;
    for r in &v2_hist_rows {
        if let (Some(code), Some(ts)) = (row_text(r, "CODIGO"), row_ts(r, "LAST_HIST")) {
            last_hist_by_barcode
                .entry(code)
                .and_modify(|prev| {
                    if ts > *prev {
                        *prev = ts;
                    }
                })
                .or_insert(ts);
        }
    }

    // Best-effort v4/v5 ledger merge (ignored on pure v2.x FDBs lacking INVENTARIO_HISTORIAL)
    if let Ok(v4_hist_rows) = query_rows(
        &paths,
        &db_path,
        "SELECT REPLACE(REPLACE(COALESCE(p.CODIGO, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ') AS CODIGO,
                MAX(h.CUANDO_FUE) AS LAST_HIST
         FROM INVENTARIO_HISTORIAL h
         INNER JOIN PRODUCTOS p ON p.ID = h.PRODUCTO_ID
         WHERE h.PRODUCTO_ID IS NOT NULL
           AND p.CODIGO IS NOT NULL
         GROUP BY REPLACE(REPLACE(COALESCE(p.CODIGO, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ');",
    ) {
        for r in &v4_hist_rows {
            if let (Some(code), Some(ts)) = (row_text(r, "CODIGO"), row_ts(r, "LAST_HIST")) {
                last_hist_by_barcode
                    .entry(code)
                    .and_modify(|prev| {
                        if ts > *prev {
                            *prev = ts;
                        }
                    })
                    .or_insert(ts);
            }
        }
    }

    // 4. Products
    let id = if pure_v2 { "" } else { "ID," };
    let deleted = if pure_v2 { "" } else { ", ELIMINADO_EN" };
    let tracking = if has_field("USA_INVENTARIO") { ", USA_INVENTARIO" } else { "" };
    let prod_rows = query_rows(
        &paths,
        &db_path,
        &format!("SELECT {id}
                REPLACE(REPLACE(COALESCE(CODIGO, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ') AS CODIGO,
                REPLACE(REPLACE(COALESCE(DESCRIPCION, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ') AS DESCRIPCION,
                PCOSTO, PVENTA, MAYOREO, DEPT, DINVENTARIO, DINVMINIMO, CHECADO_EN{tracking}{deleted}
         FROM PRODUCTOS
         WHERE CODIGO IS NOT NULL;"),
    )?;
    let mut products = Vec::with_capacity(prod_rows.len());
    for r in &prod_rows {
        let barcode = row_text(r, "CODIGO")
            .with_context(|| format!("{store_code}: empty product code, ID {:?}", row_i64(r, "ID")))?;
        let name = row_text(r, "DESCRIPCION").unwrap_or_else(|| barcode.clone());
        let department_name = row_i64(r, "DEPT").and_then(|d| dept_map.get(&d).cloned());
        let cost_cents = Money::from_f64(row_f64(r, "PCOSTO").unwrap_or(0.0));
        let price_cents = Money::from_f64(row_f64(r, "PVENTA").unwrap_or(0.0));
        let wholesale_cents = Money::from_f64(row_f64(r, "MAYOREO").unwrap_or(0.0));
        let (tracks_inventory, stock_qty) = product_inventory(r)
            .with_context(|| format!("{store_code}/{barcode}: invalid inventory"))?;
        let min_stock = row_f64(r, "DINVMINIMO").unwrap_or(0.0).round() as i64;
        let is_active = r.get("ELIMINADO_EN").and_then(|o| o.as_ref()).is_none();
        let checked_at = row_ts(r, "CHECADO_EN");
        let last_sold_at = last_sold_by_barcode.get(&barcode).copied();
        let last_history_at = last_hist_by_barcode.get(&barcode).copied();

        products.push(StoreProductRecord {
            legacy_id: row_i64(r, "ID"),
            size: None,
            color: None,
            store_code: store_code.to_string(),
            store_rank,
            barcode,
            name,
            department_name,
            cost_cents,
            price_cents,
            wholesale_cents,
            tracks_inventory,
            stock_qty,
            min_stock,
            is_active,
            last_sold_at,
            last_history_at,
            checked_at,
        });
    }

    // 5. Client mapping + abonos + tickets
    let v2_map_rows = if pure_v2 { Vec::new() } else { query_rows(
        &paths,
        &db_path,
        "SELECT ID, OLD_CLIENTE_ID FROM CLIENTESV2 WHERE OLD_CLIENTE_ID IS NOT NULL;",
    )? };
    let mut v2_to_old_client: HashMap<i64, i64> = HashMap::new();
    for r in &v2_map_rows {
        if let (Some(v2_id), Some(old_id)) = (row_i64(r, "ID"), row_i64(r, "OLD_CLIENTE_ID")) {
            v2_to_old_client.insert(v2_id, old_id);
        }
    }

    // All ticket line items grouped by TICKET_ID
    let item_rows = query_rows(
        &paths,
        &db_path,
        if pure_v2 { "SELECT TICKET_ID,
                REPLACE(REPLACE(COALESCE(PRODUCTO_CODIGO, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ') AS PRODUCTO_CODIGO,
                REPLACE(REPLACE(COALESCE(PRODUCTO_NOMBRE, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ') AS PRODUCTO_NOMBRE,
                CANTIDAD, PRECIO_USADO, PRECIO_USADO * CANTIDAD AS TOTAL_ARTICULO, PORCENTAJE_DESCUENTO, USA_MAYOREO, FUE_DEVUELTO
         FROM VENTATICKETS_ARTICULOS;" } else { "SELECT TICKET_ID,
                REPLACE(REPLACE(COALESCE(PRODUCTO_CODIGO, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ') AS PRODUCTO_CODIGO,
                REPLACE(REPLACE(COALESCE(PRODUCTO_NOMBRE, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ') AS PRODUCTO_NOMBRE,
                CANTIDAD, PRECIO_USADO, AGREGADO_EN, PRECIO_FINAL, TOTAL_ARTICULO, PORCENTAJE_DESCUENTO, USA_MAYOREO, FUE_DEVUELTO
         FROM VENTATICKETS_ARTICULOS;" },
    )?;
    let mut items_by_ticket: HashMap<i64, Vec<LegacySalesTicketItem>> = HashMap::new();
    let mut returned_items_by_ticket: HashMap<i64, Vec<LegacySalesTicketItem>> = HashMap::new();
    for r in &item_rows {
        match parse_ticket_item_row(r) {
            Some(ParsedTicketItem::Active { ticket_id, item }) => {
                items_by_ticket.entry(ticket_id).or_default().push(item);
            }
            Some(ParsedTicketItem::Returned { ticket_id, item }) => {
                returned_items_by_ticket
                    .entry(ticket_id)
                    .or_default()
                    .push(item);
            }
            None => {}
        }
    }

    // Mixed payments grouped by TICKET_ID
    let pm_rows = if pure_v2 { Vec::new() } else { query_rows(
        &paths,
        &db_path,
        "SELECT TICKET_ID, FORMA_DE_PAGO, MONTO,
                REPLACE(REPLACE(COALESCE(REFERENCIA, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ') AS REFERENCIA
         FROM PAGOS_MIXTOS
         WHERE TICKET_ID IS NOT NULL;",
    )? };
    let mut pm_by_ticket: HashMap<i64, Vec<LegacyMixedPayment>> = HashMap::new();
    for r in &pm_rows {
        let Some(ticket_id) = row_i64(r, "TICKET_ID") else {
            continue;
        };
        let amount_cents = Money::from_f64(row_f64(r, "MONTO").unwrap_or(0.0));
        let payment_method = map_payment_method(row_text(r, "FORMA_DE_PAGO").as_deref());
        let reference = row_text(r, "REFERENCIA");
        pm_by_ticket
            .entry(ticket_id)
            .or_default()
            .push(LegacyMixedPayment {
                payment_method,
                amount_cents,
                tendered_cents: amount_cents,
                change_cents: Money::ZERO,
                reference,
            });
    }

    // Abonos
    let abono_rows = query_rows(
        &paths,
        &db_path,
        if pure_v2 { "SELECT ID, CLIENTE_ID, DMONTO, DTFECHA FROM ABONOS;" } else { "SELECT ID, CLIENTE_ID, CLIENTESV2_CREDITO_ID, DMONTO, DTFECHA, PAGADO_EN, FORMA_DE_PAGO, DEVUELTO_EN
         FROM ABONOS;" },
    )?;
    let mut abonos_by_client: HashMap<i64, Vec<LegacyAbono>> = HashMap::new();
    let mut returned_abonos: Vec<LegacyAbono> = Vec::new();
    for r in &abono_rows {
        match parse_abono_row(r, epoch, &v2_to_old_client) {
            Some(ParsedAbono::Active { client_key, abono }) => {
                abonos_by_client.entry(client_key).or_default().push(abono);
            }
            Some(ParsedAbono::Returned(abono)) => {
                returned_abonos.push(abono);
            }
            None => {}
        }
    }

    // Tickets (both open credit tickets for layaway reconciliation and historical archive tickets)
    let ticket_rows = query_rows(
        &paths,
        &db_path,
        if pure_v2 { "SELECT ID, FOLIO, CREADO_EN, VENDIDO_EN, PAGADO_EN, SUBTOTAL, TOTAL,
                ESTA_CANCELADO, FORMA_PAGO, PAGO_CON,
                REPLACE(REPLACE(COALESCE(REFERENCIA, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ') AS REFERENCIA,
                CLIENTE_ID
         FROM VENTATICKETS;" } else { "SELECT ID, FOLIO, CREADO_EN, VENDIDO_EN, PAGADO_EN, SUBTOTAL, TOTAL, TOTAL_AHORRADO,
                ESTA_CANCELADO, FORMA_PAGO, PAGO_CON,
                REPLACE(REPLACE(COALESCE(REFERENCIA, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ') AS REFERENCIA,
                CLIENTE_ID, CLIENTESV2_ID, CLIENTESV2_CREDITO_ID
         FROM VENTATICKETS;" },
    )?;
    let mut open_credit_by_client: HashMap<i64, Vec<LegacyCreditTicket>> = HashMap::new();
    let mut sales_tickets = Vec::with_capacity(ticket_rows.len());

    for r in &ticket_rows {
        let Some(ticket_id) = row_i64(r, "ID") else {
            continue;
        };
        let folio = row_i64(r, "FOLIO")
            .map(|f| f.to_string())
            .unwrap_or_else(|| ticket_id.to_string());
        let sold_at = row_ts(r, "VENDIDO_EN")
            .or_else(|| row_ts(r, "CREADO_EN"))
            .unwrap_or_else(Utc::now);
        let is_voided = is_fb_true(r, "ESTA_CANCELADO");
        let forma_pago = row_text(r, "FORMA_PAGO").map(|s| s.to_ascii_lowercase());
        let is_unpaid = r.get("PAGADO_EN").and_then(|o| o.as_ref()).is_none();

        let ticket_items = items_by_ticket.remove(&ticket_id).unwrap_or_default();
        let returned_items = returned_items_by_ticket
            .remove(&ticket_id)
            .unwrap_or_default();

        if !is_voided && forma_pago.as_deref() == Some("c") && is_unpaid {
            let client_key = match epoch {
                SchemaEpoch::V2xActive => row_i64(r, "CLIENTE_ID").or_else(|| {
                    row_i64(r, "CLIENTESV2_ID").and_then(|v2| v2_to_old_client.get(&v2).copied())
                }),
                SchemaEpoch::V4V5Active => row_i64(r, "CLIENTESV2_CREDITO_ID")
                    .or_else(|| row_i64(r, "CLIENTESV2_ID"))
                    .or_else(|| {
                        row_i64(r, "CLIENTE_ID").and_then(|old| {
                            v2_to_old_client
                                .iter()
                                .find_map(|(&v2, &o)| (o == old).then_some(v2))
                        })
                    }),
            };
            if let Some(cid) = client_key {
                let credit_amount_cents = Money::from_f64(row_f64(r, "TOTAL").unwrap_or(0.0));
                let credit_items = ticket_items
                    .iter()
                    .map(|it| LegacyCreditTicketItem {
                        barcode: it.barcode.clone(),
                        product_name: it.product_name.clone(),
                        quantity: it.quantity,
                        unit_price_cents: it.unit_price_cents,
                        line_total_cents: it.line_total_cents,
                    })
                    .collect();
                open_credit_by_client
                    .entry(cid)
                    .or_default()
                    .push(LegacyCreditTicket {
                        ticket_id,
                        folio: folio.clone(),
                        sold_at,
                        credit_amount_cents,
                        items: credit_items,
                    });
            }
        }

        let subtotal_cents = Money::from_f64(row_f64(r, "SUBTOTAL").unwrap_or(0.0));
        let discount_cents = Money::from_f64(row_f64(r, "TOTAL_AHORRADO").unwrap_or(0.0));
        let total_cents = Money::from_f64(row_f64(r, "TOTAL").unwrap_or(0.0));
        let tendered_cents = Money::from_f64(row_f64(r, "PAGO_CON").unwrap_or(0.0));
        let reference = row_text(r, "REFERENCIA");

        let payments = match pm_by_ticket.remove(&ticket_id) {
            Some(list) if !list.is_empty() => list,
            _ => {
                let method = map_payment_method(forma_pago.as_deref());
                let change = Money::from_cents((tendered_cents.cents() - total_cents.cents()).max(0));
                vec![LegacyMixedPayment {
                    payment_method: method,
                    amount_cents: total_cents,
                    tendered_cents: if tendered_cents.cents() > 0 {
                        tendered_cents
                    } else {
                        total_cents
                    },
                    change_cents: change,
                    reference,
                }]
            }
        };

        sales_tickets.push(LegacySalesTicket {
            legacy_ticket_id: ticket_id,
            ticket_number: format!("{folio}-{ticket_id}"),
            subtotal_cents,
            discount_cents,
            total_cents,
            status: if is_voided {
                "voided".to_string()
            } else {
                "completed".to_string()
            },
            sold_at,
            items: ticket_items,
            returned_items,
            payments,
        });
    }

    // Legacy customer accounts according to detected epoch
    let mut layaway_accounts = Vec::new();
    match epoch {
        SchemaEpoch::V2xActive => {
            let client_rows = query_rows(
                &paths,
                &db_path,
                "SELECT NUMERO,
                        REPLACE(REPLACE(COALESCE(NOMBRE, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ') AS NOMBRE,
                        REPLACE(REPLACE(COALESCE(DIRECCION, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ') AS DIRECCION,
                        REPLACE(REPLACE(COALESCE(TELEFONO, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ') AS TELEFONO,
                        DSALDOACTUAL
                 FROM CLIENTES;",
            )?;
            for r in &client_rows {
                let Some(numero) = row_i64(r, "NUMERO") else {
                    continue;
                };
                let full_name = row_text(r, "NOMBRE")
                    .unwrap_or_else(|| format!("Cliente #{numero}"));
                let address = row_text(r, "DIRECCION");
                let phone = row_text(r, "TELEFONO");
                let bal = row_f64(r, "DSALDOACTUAL").unwrap_or(0.0);
                layaway_accounts.push(LegacyLayawayAccount {
                    store_code: store_code.to_string(),
                    legacy_client_id: numero,
                    full_name,
                    phone,
                    address,
                    notes: None,
                    authoritative_balance_raw: bal,
                    open_credit_tickets: open_credit_by_client.remove(&numero).unwrap_or_default(),
                    abonos: abonos_by_client.remove(&numero).unwrap_or_default(),
                });
            }
        }
        SchemaEpoch::V4V5Active => {
            let client_rows = query_rows(
                &paths,
                &db_path,
                "SELECT c.ID,
                        REPLACE(REPLACE(TRIM(COALESCE(c.NOMBRES, '') || ' ' || COALESCE(c.APELLIDOS, '')), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ') AS FULL_NAME,
                        REPLACE(REPLACE(COALESCE(c.TELEFONO, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ') AS TELEFONO,
                        REPLACE(REPLACE(COALESCE(c.DOMICILIO1, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ') AS DOMICILIO1,
                        REPLACE(REPLACE(COALESCE(c.NOTAS, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ') AS NOTAS,
                        cr.SALDO_ACTUAL
                 FROM CLIENTESV2 c
                 JOIN CLIENTESV2_CREDITO cr ON cr.CLIENTESV2_ID = c.ID
                 WHERE cr.ELIMINADO_EN IS NULL;",
            )?;
            for r in &client_rows {
                let Some(cid) = row_i64(r, "ID") else {
                    continue;
                };
                let full_name =
                    row_text(r, "FULL_NAME").unwrap_or_else(|| format!("Cliente #{cid}"));
                let bal = row_f64(r, "SALDO_ACTUAL").unwrap_or(0.0);
                layaway_accounts.push(LegacyLayawayAccount {
                    store_code: store_code.to_string(),
                    legacy_client_id: cid,
                    full_name,
                    phone: row_text(r, "TELEFONO"),
                    address: row_text(r, "DOMICILIO1"),
                    notes: row_text(r, "NOTAS"),
                    authoritative_balance_raw: bal,
                    open_credit_tickets: open_credit_by_client.remove(&cid).unwrap_or_default(),
                    abonos: abonos_by_client.remove(&cid).unwrap_or_default(),
                });
            }
        }
    }

    // 6. Cortes (OPERACIONES)
    let corte_rows = query_rows(
        &paths,
        &db_path,
        "SELECT ID, INICIO_EN, CERRO_EN, DINERO_EN_CAJA, VENTAS, SALIDAS, ENTRADAS, PAGOS,
                INGRESOS_TARJETA, INGRESOS_VALES, INGRESOS_EFECTIVO
         FROM OPERACIONES;",
    )?;
    let mut cortes = Vec::with_capacity(corte_rows.len());
    for r in &corte_rows {
        let Some(cid) = row_i64(r, "ID") else {
            continue;
        };
        let opened_at = row_ts(r, "INICIO_EN").unwrap_or_else(Utc::now);
        let closed_at = row_ts(r, "CERRO_EN");
        let opening_cash_cents = Money::from_f64(row_f64(r, "DINERO_EN_CAJA").unwrap_or(0.0));
        let cash_sales_cents = Money::from_f64(row_f64(r, "INGRESOS_EFECTIVO").unwrap_or(0.0));
        let card_sales_cents = Money::from_f64(row_f64(r, "INGRESOS_TARJETA").unwrap_or(0.0));
        let other_sales_cents = Money::from_f64(row_f64(r, "INGRESOS_VALES").unwrap_or(0.0));
        let layaway_payments_cents = Money::from_f64(row_f64(r, "PAGOS").unwrap_or(0.0));
        let cash_in_cents = Money::from_f64(row_f64(r, "ENTRADAS").unwrap_or(0.0));
        let cash_out_cents = Money::from_f64(row_f64(r, "SALIDAS").unwrap_or(0.0));
        let expected_cash_cents = Money::from_cents(
            opening_cash_cents.cents()
                + cash_sales_cents.cents()
                + layaway_payments_cents.cents()
                + cash_in_cents.cents()
                - cash_out_cents.cents(),
        );
        cortes.push(LegacyCorte {
            legacy_corte_id: cid,
            opened_at,
            closed_at,
            opening_cash_cents,
            cash_sales_cents,
            card_sales_cents,
            other_sales_cents,
            layaway_payments_cents,
            cash_in_cents,
            cash_out_cents,
            expected_cash_cents,
            counted_cash_cents: expected_cash_cents,
            difference_cents: Money::ZERO,
            notes: None,
        });
    }

    // 7. Cash movements (MOVIMIENTOS)
    let mov_rows = query_rows(
        &paths,
        &db_path,
        "SELECT ID, OPERACION_ID, MONTO, CUANDO_FUE,
                REPLACE(REPLACE(COALESCE(COMENTARIOS, ''), ASCII_CHAR(13), ''), ASCII_CHAR(10), ' ') AS COMENTARIOS,
                TIPO
         FROM MOVIMIENTOS;",
    )?;
    let mut cash_movements = Vec::with_capacity(mov_rows.len());
    for r in &mov_rows {
        if let Some(m) = parse_movement_row(r) {
            cash_movements.push(m);
        }
    }

    // Preserve all source identities. Validation reports ambiguous barcodes before loading.
    products.sort_by(|a,b| a.barcode.cmp(&b.barcode));

    Ok(StoreExtract {
        store_code: store_code.to_string(),
        store_rank,
        store_name: store_name.to_string(),
        epoch,
        epoch_signals,
        departments,
        products,
        layaway_accounts,
        sales_tickets,
        cortes,
        cash_movements,
        returned_abonos,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn mixed_schema_prices_follow_each_line_and_preserve_modern_zeroes() {
        let mut row = RawRow::from([
            ("PRECIO_USADO".into(), Some(b"10.125".to_vec())),
            ("PORCENTAJE_DESCUENTO".into(), Some(b"25".to_vec())),
            ("AGREGADO_EN".into(), None),
            ("TOTAL_ARTICULO".into(), None),
            ("PRECIO_FINAL".into(), None),
        ]);
        let prices = |row: &RawRow| {
            let (unit, line, discount) = ticket_line_prices(row, 2.0, 2);
            (unit.cents(), line.cents(), discount.cents())
        };
        // Round after multiplying the effective price, without a second discount.
        assert_eq!(prices(&row), (1013, 2025, 0));
        row.insert("PRECIO_FINAL".into(), Some(b"0".to_vec()));
        assert_eq!(prices(&row), (1013, 2025, 0));
        row.insert("TOTAL_ARTICULO".into(), Some(b"0".to_vec()));
        assert_eq!(prices(&row), (0, 0, 0));
        row.insert("TOTAL_ARTICULO".into(), None);
        row.insert("AGREGADO_EN".into(), Some(b"2022-01-01".to_vec()));
        assert_eq!(prices(&row), (0, 0, 0));
        row.insert("PRECIO_FINAL".into(), Some(b"12".to_vec()));
        row.insert("TOTAL_ARTICULO".into(), Some(b"18".to_vec()));
        assert_eq!(prices(&row), (1200, 1800, 600));
    }

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn windows_batch_list_output_preserves_product_code_and_cp1252_name() {
        let rows = parse_isql_list_bytes(
            b"\r\nID                              42\r\nCODIGO                          00123\r\nDESCRIPCION                     Pantal\xf3n\r\n\r\n\r\n",
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(row_i64(&rows[0], "ID"), Some(42));
        assert_eq!(row_text(&rows[0], "CODIGO").as_deref(), Some("00123"));
        assert_eq!(row_text(&rows[0], "DESCRIPCION").as_deref(), Some("Pantalón"));
    }

    #[test]
    fn list_output_retains_real_products_with_missing_codes() {
        let rows = parse_isql_list_bytes(
            b"\r\nID                              42\r\nCODIGO                          \r\n\r\nID                              43\r\nCODIGO                          <null>\r\n",
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(row_i64(&rows[0], "ID"), Some(42));
        assert_eq!(row_i64(&rows[1], "ID"), Some(43));
        assert_eq!(row_text(&rows[0], "CODIGO"), None);
        assert_eq!(row_text(&rows[1], "CODIGO"), None);
    }

    #[test]
    fn firebird_paths_from_env_resolves_override_and_default() {
        let _guard = ENV_LOCK.lock().expect("env mutex poisoned");
        let prev_win32 = std::env::var_os("POS_FB_WIN32_DIR");
        #[cfg(not(windows))]
        let prev_linux = std::env::var_os("POS_FB_LINUX_DIR");

        std::env::remove_var("POS_FB_WIN32_DIR");
        #[cfg(not(windows))]
        std::env::remove_var("POS_FB_LINUX_DIR");

        let defaulted = FirebirdPaths::from_env();
        assert_eq!(defaulted.win32_dir, default_win32_dir());
        #[cfg(not(windows))]
        assert_eq!(defaulted.linux_dir, PathBuf::from(DEFAULT_FB_LINUX_DIR));
        #[cfg(windows)]
        assert_eq!(
            defaulted.win32_dir,
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(Path::to_path_buf))
                .unwrap()
        );

        let custom_win32 = PathBuf::from("/tmp/custom-fb-win32");
        std::env::set_var("POS_FB_WIN32_DIR", &custom_win32);
        #[cfg(not(windows))]
        let custom_linux = PathBuf::from("/tmp/custom-fb-linux");
        #[cfg(not(windows))]
        std::env::set_var("POS_FB_LINUX_DIR", &custom_linux);

        let overridden = FirebirdPaths::from_env();
        assert_eq!(overridden.win32_dir, custom_win32);
        #[cfg(not(windows))]
        assert_eq!(overridden.linux_dir, custom_linux);

        match prev_win32 {
            Some(v) => std::env::set_var("POS_FB_WIN32_DIR", v),
            None => std::env::remove_var("POS_FB_WIN32_DIR"),
        }
        #[cfg(not(windows))]
        match prev_linux {
            Some(v) => std::env::set_var("POS_FB_LINUX_DIR", v),
            None => std::env::remove_var("POS_FB_LINUX_DIR"),
        }
    }

    #[test]
    fn inventory_preserves_v2_null_zero_and_negative_balances() -> Result<()> {
        let mut row = RawRow::from([("DINVENTARIO".into(), None)]);
        assert_eq!(product_inventory(&row)?, (false, None));
        row.insert("DINVENTARIO".into(), Some(b"0.000".to_vec()));
        assert_eq!(product_inventory(&row)?, (true, Some(0)));
        row.insert("DINVENTARIO".into(), Some(b"-9.00".to_vec()));
        assert_eq!(product_inventory(&row)?, (true, Some(-9)));
        row.insert("USA_INVENTARIO".into(), Some(b"f".to_vec()));
        assert_eq!(product_inventory(&row)?, (false, Some(-9)));
        row.insert("DINVENTARIO".into(), Some(b"1.25".to_vec()));
        assert!(product_inventory(&row).is_err());
        row.remove("DINVENTARIO");
        assert!(product_inventory(&row).is_err());
        Ok(())
    }

    #[test]
    fn inventory_source_copies_are_writable_and_private() -> Result<()> {
        check_source_copy("readonly.fdb", "fdb")?;
        check_source_copy("readonly.FbK", "fbk")
    }

    fn check_source_copy(filename: &str, extension: &str) -> Result<()> {
        let src_dir = TempDir::new()?;
        let src = src_dir.path().join(filename);
        fs::write(&src, b"dummy firebird payload")?;

        let mut src_perms = fs::metadata(&src)?.permissions();
        src_perms.set_readonly(true);
        fs::set_permissions(&src, src_perms)?;
        assert!(fs::metadata(&src)?.permissions().readonly());

        let (_dst_dir, dst) = copy_readonly_to_temp(&src)?;
        assert_eq!(dst.extension().unwrap(), extension);
        assert!(!fs::metadata(&dst)?.permissions().readonly());
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&dst)?;
        assert!(fs::metadata(&src)?.permissions().readonly());

        let mut clear_src_perms = fs::metadata(&src)?.permissions();
        clear_src_perms.set_readonly(false);
        fs::set_permissions(&src, clear_src_perms)?;
        Ok(())
    }

    #[test]
    fn parse_ticket_item_row_captures_fue_devuelto_and_non_positive_qty_as_returned() {
        let returned_flag = RawRow::from([
            ("TICKET_ID".into(), Some(b"10".to_vec())),
            ("PRODUCTO_CODIGO".into(), Some(b"SKU-1".to_vec())),
            ("PRODUCTO_NOMBRE".into(), Some(b"Blusa".to_vec())),
            ("CANTIDAD".into(), Some(b"2".to_vec())),
            ("PRECIO_FINAL".into(), Some(b"150".to_vec())),
            ("TOTAL_ARTICULO".into(), Some(b"300".to_vec())),
            ("AGREGADO_EN".into(), Some(b"2026-12-20 12:00:00".to_vec())),
            ("FUE_DEVUELTO".into(), Some(b"t".to_vec())),
        ]);
        match parse_ticket_item_row(&returned_flag) {
            Some(ParsedTicketItem::Returned { ticket_id, item }) => {
                assert_eq!(ticket_id, 10);
                assert_eq!(item.quantity, 2);
                assert_eq!(item.line_total_cents, Money::from_cents(30000));
            }
            other => panic!("expected returned item, got {other:?}"),
        }

        let neg_qty = RawRow::from([
            ("TICKET_ID".into(), Some(b"11".to_vec())),
            ("PRODUCTO_CODIGO".into(), Some(b"SKU-2".to_vec())),
            ("PRODUCTO_NOMBRE".into(), Some(b"Pantalon".to_vec())),
            ("CANTIDAD".into(), Some(b"-1".to_vec())),
            ("PRECIO_USADO".into(), Some(b"100".to_vec())),
            ("TOTAL_ARTICULO".into(), Some(b"-100".to_vec())),
            ("FUE_DEVUELTO".into(), Some(b"f".to_vec())),
        ]);
        match parse_ticket_item_row(&neg_qty) {
            Some(ParsedTicketItem::Returned { ticket_id, item }) => {
                assert_eq!(ticket_id, 11);
                assert_eq!(item.quantity, -1);
                assert_eq!(item.line_total_cents, Money::from_cents(-10000));
            }
            other => panic!("expected returned item for negative qty, got {other:?}"),
        }

        let zero_qty = RawRow::from([
            ("TICKET_ID".into(), Some(b"12".to_vec())),
            ("PRODUCTO_CODIGO".into(), Some(b"SKU-3".to_vec())),
            ("CANTIDAD".into(), Some(b"0".to_vec())),
            ("PRECIO_USADO".into(), Some(b"50".to_vec())),
            ("TOTAL_ARTICULO".into(), Some(b"0".to_vec())),
            ("FUE_DEVUELTO".into(), Some(b"f".to_vec())),
        ]);
        assert!(matches!(
            parse_ticket_item_row(&zero_qty),
            Some(ParsedTicketItem::Returned { ticket_id: 12, .. })
        ));
    }

    #[test]
    fn parse_abono_row_captures_devuelto_en_and_non_positive_dmonto_without_client_key() {
        let map = HashMap::new();
        let devuelto = RawRow::from([
            ("ID".into(), Some(b"501".to_vec())),
            ("DMONTO".into(), Some(b"70.0".to_vec())),
            ("PAGADO_EN".into(), Some(b"2026-12-20 11:00:00".to_vec())),
            ("DEVUELTO_EN".into(), Some(b"2026-12-20 15:00:00".to_vec())),
        ]);
        match parse_abono_row(&devuelto, SchemaEpoch::V4V5Active, &map) {
            Some(ParsedAbono::Returned(a)) => {
                assert_eq!(a.abono_id, 501);
                assert_eq!(a.amount_cents, Money::from_cents(7000));
            }
            other => panic!("expected returned abono for DEVUELTO_EN, got {other:?}"),
        }

        let neg = RawRow::from([
            ("ID".into(), Some(b"502".to_vec())),
            ("DMONTO".into(), Some(b"-50.0".to_vec())),
            ("DTFECHA".into(), Some(b"2026-12-20 11:00:00".to_vec())),
        ]);
        match parse_abono_row(&neg, SchemaEpoch::V2xActive, &map) {
            Some(ParsedAbono::Returned(a)) => {
                assert_eq!(a.abono_id, 502);
                assert_eq!(a.amount_cents, Money::from_cents(-5000));
            }
            other => panic!("expected returned abono for DMONTO <= 0, got {other:?}"),
        }

        let zero = RawRow::from([
            ("ID".into(), Some(b"503".to_vec())),
            ("DMONTO".into(), Some(b"0".to_vec())),
            ("DTFECHA".into(), Some(b"2026-12-20 11:00:00".to_vec())),
        ]);
        assert!(matches!(
            parse_abono_row(&zero, SchemaEpoch::V2xActive, &map),
            Some(ParsedAbono::Returned(a)) if a.abono_id == 503 && a.amount_cents == Money::ZERO
        ));
    }

    #[test]
    fn parse_movement_row_preserves_negative_monto_and_distinct_unknown_tipo() {
        assert_eq!(map_movement_type(Some("E")), "in");
        assert_eq!(map_movement_type(Some("s")), "out");
        assert_eq!(map_movement_type(Some("p")), "layaway_payment");
        assert_eq!(map_movement_type(Some("D")), "unknown:d");
        assert_eq!(map_movement_type(Some("refund")), "unknown:refund");
        assert_eq!(map_movement_type(None), "unknown");

        let neg_row = RawRow::from([
            ("ID".into(), Some(b"90".to_vec())),
            ("OPERACION_ID".into(), Some(b"10".to_vec())),
            ("MONTO".into(), Some(b"-45.50".to_vec())),
            ("CUANDO_FUE".into(), Some(b"2026-12-20 12:00:00".to_vec())),
            ("COMENTARIOS".into(), Some(b"Devolucion".to_vec())),
            ("TIPO".into(), Some(b"D".to_vec())),
        ]);
        let parsed = parse_movement_row(&neg_row).expect("movement parsed");
        assert_eq!(parsed.legacy_movement_id, 90);
        assert_eq!(parsed.amount_cents, Money::from_cents(-4550));
        assert_eq!(parsed.movement_type, "unknown:d");
    }
}
