//! The adjacent journal survives replacement of the business database. A matching
//! installation ID in the original file prevents a stale journal reopening setup.
use super::config::{self, StoreCredentialsSidecar};
pub mod pairing;
use crate::{
    cashier,
    db::{active_store_id, get_setting, set_setting, AppState},
};
use pos_core::accounts::{verify_password, Session};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DetectedPackageDto {
    pub package_dir: String,
    pub store_code: String,
    pub store_name: String,
    pub store_role: String,
    pub master_api_url: String,
    pub seed_db_name: String,
    pub valid: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SetupStateDto {
    pub stage: String,
    pub staged_store_code: Option<String>,
    pub staged_store_name: Option<String>,
    pub staged_store_role: Option<String>,
    pub staged_master_url: Option<String>,
    pub detected_package: Option<DetectedPackageDto>,
}

#[derive(Debug, Clone, Deserialize)]
struct PendingPackagePointer {
    package_dir: String,
    #[serde(default)]
    expected_store_code: Option<String>,
}

const DEFAULT_PENDING_PACKAGE_POINTER: &str = r"C:\POS\state\pending-package.json";
type Result<T> = std::result::Result<T, String>;
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
const CLOSED: &str = "La configuración inicial está cerrada para esta base de datos.";
fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}
fn journal(path: &Path) -> Result<Connection> {
    let c = Connection::open(sibling(path, ".setup")).map_err(err)?;
    c.execute_batch("PRAGMA synchronous=FULL;
        CREATE TABLE IF NOT EXISTS installation(id INTEGER PRIMARY KEY CHECK(id=1), installation_id TEXT NOT NULL, phase TEXT NOT NULL, profile TEXT, backup TEXT);
        CREATE TABLE IF NOT EXISTS recovery(id INTEGER PRIMARY KEY CHECK(id=1), url TEXT NOT NULL, owner TEXT, verifier TEXT);").map_err(err)?;
    Ok(c)
}
fn phase(j: &Connection) -> Result<String> {
    j.query_row("SELECT phase FROM installation WHERE id=1", [], |r| {
        r.get(0)
    })
    .map_err(err)
}
fn path(c: &Connection) -> Result<PathBuf> {
    c.query_row(
        "SELECT file FROM pragma_database_list WHERE name='main'",
        [],
        |r| r.get::<_, String>(0),
    )
    .map(PathBuf::from)
    .map_err(err)
}
pub fn stage(c: &Connection) -> Result<String> {
    let p = path(c)?;
    if p.as_os_str().is_empty() || !sibling(&p, ".setup").is_file() {
        return Ok("complete".into());
    }
    phase(&journal(&p)?)
}
pub fn blocks_work(state: &AppState) -> Result<bool> {
    Ok(stage(&*state.conn()?)? != "complete")
}
pub fn require_complete(state: &AppState) -> Result<()> {
    if blocks_work(state)? {
        return Err("Completa la configuración inicial.".into());
    }
    Ok(())
}
fn marker(c: &Connection) -> Result<Option<String>> {
    if !c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='initial_installation')",
            [],
            |r| r.get::<_, bool>(0),
        )
        .map_err(err)?
    {
        return Ok(None);
    }
    c.query_row("SELECT id FROM initial_installation", [], |r| r.get(0))
        .optional()
        .map_err(err)
}
fn bind(c: &Connection, id: &str) -> Result<()> {
    c.execute_batch("CREATE TABLE initial_installation(id TEXT PRIMARY KEY)")
        .map_err(err)?;
    c.execute("INSERT INTO initial_installation VALUES(?1)", [id])
        .map_err(err)?;
    Ok(())
}
fn local_path(p: &Path) -> bool {
    std::env::var("POS_DESKTOP_DB_PATH")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .as_deref()
        == Some(p)
}
pub(crate) fn prepare(p: &Path) -> Result<File> {
    let lock = File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(sibling(p, ".lock"))
        .map_err(err)?;
    lock.try_lock()
        .map_err(|_| "Ya hay otra caja usando esta base de datos.")?;
    let j = journal(p)?;
    let exists: bool = j
        .query_row("SELECT EXISTS(SELECT 1 FROM installation)", [], |r| {
            r.get(0)
        })
        .map_err(err)?;
    if !exists {
        let fresh = !p.try_exists().map_err(err)?;
        if fresh && local_path(p) {
            return Err("No se encontró la base de datos de prueba.".into());
        }
        let kind = if fresh {
            "fresh"
        } else if !fresh && local_path(p) {
            "inspect"
        } else {
            "complete"
        };
        j.execute(
            "INSERT INTO installation VALUES(1,?1,?2,NULL,NULL)",
            params![Uuid::new_v4().to_string(), kind],
        )
        .map_err(err)?;
    }
    let (id, kind, backup): (String, String, Option<String>) = j
        .query_row(
            "SELECT installation_id,phase,backup FROM installation",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(err)?;
    if kind == "swapping" {
        let backup = sibling(
            p,
            &format!(
                ".bak-{}",
                Uuid::parse_str(&backup.ok_or(CLOSED)?).map_err(err)?
            ),
        );
        if backup.is_file() {
            if p.is_file() {
                // The new file was fully validated and closed before the rename.
                let c = Connection::open(p).map_err(err)?;
                if get_setting(&c, "installed_bundle")?.as_deref() == Some(&id) {
                    j.execute("UPDATE installation SET phase='installed',profile=NULL", [])
                        .map_err(err)?;
                    return Ok(lock);
                }
                return Err(
                    "Instalación interrumpida. Conserva la copia de respaldo para revisión.".into(),
                );
            }
            fs::rename(backup, p).map_err(err)?;
        }
        j.execute("UPDATE installation SET phase='staged',backup=NULL", [])
            .map_err(err)?;
    }
    if !p.try_exists().map_err(err)? {
        if kind != "fresh" {
            return Err(CLOSED.into());
        }
        let init = Temporary(sibling(p, ".init"));
        let _ = fs::remove_file(&init.0);
        let c = Connection::open(&init.0).map_err(err)?;
        bind(&c, &id)?;
        drop(c);
        fs::rename(&init.0, p).map_err(err)?;
    } else if kind == "fresh" {
        let c = Connection::open(p).map_err(err)?;
        let has_tables:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name IN ('initial_installation','stores'))",[],|r|r.get(0)).map_err(err)?;
        if !has_tables {
            bind(&c, &id)?;
        }
    }
    Ok(lock)
}
fn unused(c: &Connection) -> Result<bool> {
    c.query_row("SELECT NOT EXISTS(SELECT 1 FROM sync_outbox UNION ALL SELECT 1 FROM sales_tickets
        UNION ALL SELECT 1 FROM inventory_movements UNION ALL SELECT 1 FROM cash_movements
        UNION ALL SELECT 1 FROM layaways UNION ALL SELECT 1 FROM clients UNION ALL SELECT 1 FROM products
        UNION ALL SELECT 1 FROM exchanges) AND (SELECT count(*) FROM cashier_accounts)<=1",[],|r|r.get(0)).map_err(err)
}
fn eligible(c: &Connection, j: &Connection) -> Result<String> {
    let kind = phase(j)?;
    if !matches!(kind.as_str(), "fresh" | "staged" | "hardware") {
        return Err(CLOSED.into());
    }
    let id: String = j
        .query_row("SELECT installation_id FROM installation", [], |r| r.get(0))
        .map_err(err)?;
    if marker(c)?.as_ref() != Some(&id)
        || !cashier::Device::load(c)?.local()
        || (kind != "hardware" && !unused(c)?)
    {
        return Err(CLOSED.into());
    }
    Ok(kind)
}
pub(crate) fn resume(state: &AppState) -> Result<()> {
    let c = state.conn()?;
    let j = journal(&state.db_path)?;
    if phase(&j)? == "inspect" {
        let ok=local_path(&state.db_path) && cashier::Device::load(&c)?.local()
            && Uuid::parse_str(&active_store_id(&c)?).is_ok()
            && marker(&c)?.is_none()
            && c.query_row("SELECT NOT EXISTS(SELECT 1 FROM cashier_accounts UNION ALL SELECT 1 FROM sync_outbox UNION ALL SELECT 1 FROM cashier_audit)",[],|r|r.get::<_,bool>(0)).map_err(err)?;
        if ok {
            let id: String = j
                .query_row("SELECT installation_id FROM installation", [], |r| r.get(0))
                .map_err(err)?;
            bind(&c, &id)?;
        }
        j.execute(
            "UPDATE installation SET phase=?1",
            [if ok { "hardware" } else { "complete" }],
        )
        .map_err(err)?;
    }
    if matches!(phase(&j)?.as_str(), "fresh" | "staged" | "hardware") && eligible(&c, &j).is_err() {
        j.execute("UPDATE installation SET phase='complete',profile=NULL", [])
            .map_err(err)?;
    }
    Ok(())
}
pub fn stage_profile(
    state: &AppState,
    json: String,
    key: Option<String>,
    auto: bool,
) -> Result<()> {
    let mut c = state.conn()?;
    let j = journal(&state.db_path)?;
    let kind = eligible(&c, &j)?;
    if auto && (kind != "hardware" || !cashier::status(&c)?.bootstrap) {
        return Err(CLOSED.into());
    }
    let signed = config::verify_profile(&json, key.as_deref())?;
    if kind == "hardware" {
        let tx = c.transaction().map_err(err)?;
        config::apply_profile(&tx, &signed, true)?;
        tx.execute("DELETE FROM initial_installation", [])
            .map_err(err)?;
        tx.commit().map_err(err)?;
        j.execute("UPDATE installation SET phase='complete'", [])
            .map_err(err)?;
    } else {
        j.execute("UPDATE installation SET phase='staged',profile=?1", [json])
            .map_err(err)?;
    }
    Ok(())
}
struct Temporary(PathBuf);
impl Drop for Temporary {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let _ = fs::remove_file(sibling(&self.0, suffix));
        }
    }
}
fn checkpoint(c: &Connection) -> Result<()> {
    let busy: i64 = c
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))
        .map_err(err)?;
    if busy != 0 {
        return Err("La base está en uso.".into());
    }
    c.execute_batch("PRAGMA journal_mode=DELETE;").map_err(err)
}
fn swap(state: &AppState, prepared: &Path, j: &Connection) -> Result<()> {
    let mut live = state.conn()?;
    if eligible(&live, j)? != "staged" {
        return Err(CLOSED.into());
    }
    checkpoint(&live)?;
    let backup_id = Uuid::new_v4().to_string();
    let backup = sibling(&state.db_path, &format!(".bak-{backup_id}"));
    j.execute(
        "UPDATE installation SET phase='swapping',backup=?1",
        [backup_id],
    )
    .map_err(err)?;
    let closed = std::mem::replace(&mut *live, Connection::open_in_memory().map_err(err)?);
    drop(closed);
    let install = (|| -> Result<Connection> {
        fs::rename(&state.db_path, &backup).map_err(err)?;
        fs::rename(prepared, &state.db_path).map_err(err)?;
        let c = reopen(&state.db_path)?;
        j.execute("UPDATE installation SET phase='installed',profile=NULL", [])
            .map_err(err)?;
        Ok(c)
    })();
    match install {
        Ok(c) => {
            *live = c;
            Ok(())
        }
        Err(e) => {
            let mut errs = vec![e];
            if backup.exists() {
                if state.db_path.exists() {
                    if let Err(re) = fs::rename(&state.db_path, prepared) {
                        errs.push(err(re));
                    }
                }
                if let Err(re) = fs::rename(backup, &state.db_path) {
                    errs.push(err(re));
                }
            }
            match reopen(&state.db_path) {
                Ok(c) => {
                    *live = c;
                    if let Err(je) =
                        j.execute("UPDATE installation SET phase='staged',backup=NULL", [])
                    {
                        errs.push(err(je));
                    }
                }
                Err(re) => errs.push(format!("No se pudo reabrir la base: {re}")),
            }
            Err(errs.join(" | "))
        }
    }
}
fn reopen(p: &Path) -> Result<Connection> {
    let c = Connection::open(p).map_err(err)?;
    c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;")
        .map_err(err)?;
    pos_core::db::sqlite::apply_migrations(&c).map_err(err)?;
    crate::db::seed_defaults(&c)?;
    cashier::init(&c)?;
    Ok(c)
}
pub fn install(state: &AppState, base64: Option<String>) -> Result<()> {
    install_bundle(state, base64, None)
}
fn install_bundle(
    state: &AppState,
    base64: Option<String>,
    credentials: Option<String>,
) -> Result<()> {
    let bytes = match base64 {
        Some(data) => Some(config::decode_base64(&data)?),
        None => None,
    };
    install_bundle_bytes(state, bytes, credentials)
}
fn install_bundle_bytes(
    state: &AppState,
    db_bytes: Option<Vec<u8>>,
    _credentials: Option<String>,
) -> Result<()> {
    if state.db_path.as_os_str().is_empty() {
        return Err("Cannot import into in-memory database".into());
    }
    let j = journal(&state.db_path)?;
    let kind = eligible(&*state.conn()?, &j)?;
    if kind == "hardware" && db_bytes.is_none() {
        let mut c = state.conn()?;
        let tx = c.transaction().map_err(err)?;
        tx.execute("DELETE FROM initial_installation", [])
            .map_err(err)?;
        tx.commit().map_err(err)?;
        j.execute("UPDATE installation SET phase='complete'", [])
            .map_err(err)?;
        return Ok(());
    }
    if db_bytes.is_none() { return Err("Se requiere la base inicial verificada.".into()); }
    if kind != "staged" {
        return Err(CLOSED.into());
    }
    let (installation, json): (String, String) = j
        .query_row(
            "SELECT installation_id,profile FROM installation",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(err)?;
    let signed = config::verify_profile(&json, None)?;
    let profile = &signed.payload;
    let tmp = prepare_seed(state,db_bytes.ok_or(CLOSED)?)?;
    let c=reopen(&tmp.0)?;
    let current=active_store_id(&c)?;
    let role = format!("{:?}", profile.store_role).to_lowercase();
    check_store(&c,&current,&profile.store_code,&role)?;
    let url=get_setting(&c,"server_url")?.unwrap_or_default();
    let token=get_setting(&c,"sync_token")?.unwrap_or_default();
    let signed_url = signed
        .payload
        .master_api_url
        .trim()
        .trim_end_matches('/')
        .to_owned();
    config::apply_profile(&c, &signed, false)?;
    if signed_url.is_empty() && !url.trim().is_empty() {
        set_setting(&c, "server_url", url.trim().trim_end_matches('/'))?;
    }
    set_setting(&c, "sync_token", &token)?;
    finalize_seed(state,&j,&c,&installation,&signed_url)?;
    drop(c);
    swap(state,&tmp.0,&j)
}

fn check_store(c:&Connection,current:&str,code:&str,role:&str)->Result<()> {
    if !c.query_row("SELECT EXISTS(SELECT 1 FROM stores WHERE id=?1 AND code=?2 COLLATE NOCASE AND role=?3 AND is_active=1)",params![current,code,role],|r|r.get::<_,bool>(0)).map_err(err)? || Uuid::parse_str(current).is_err() {
        return Err("La sucursal o el rol de la base no coincide con el perfil.".into())
    }
    Ok(())
}

fn prepare_seed(state:&AppState,bytes:Vec<u8>)->Result<Temporary>{
    let tmp = Temporary(sibling(
        &state.db_path,
        &format!(".import-{}", Uuid::new_v4()),
    ));
    {
        if !bytes.starts_with(b"SQLite format 3\0") {
            return Err("Archivo SQLite inválido.".into());
        }
        use std::io::Write;
        File::create_new(&tmp.0)
            .map_err(err)?
            .write_all(&bytes)
            .map_err(err)?;
        let c = Connection::open(&tmp.0).map_err(err)?;
        c.execute_batch("PRAGMA trusted_schema=OFF;").map_err(err)?;
        let ok: String = c
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .map_err(err)?;
        let schema:bool=c.query_row("SELECT COUNT(*)=3 FROM sqlite_schema WHERE type='table' AND name IN ('stores','products','app_settings')",[],|r|r.get(0)).map_err(err)?;
        if ok != "ok" || !schema {
            return Err("Base de datos incompleta o dañada.".into());
        }
    }
    let c = reopen(&tmp.0)?;
    if marker(&c)?.is_some() {
        return Err("La base ya fue utilizada en una instalación.".into());
    }
    if c.query_row("SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_check UNION ALL SELECT 1 FROM sync_outbox UNION ALL SELECT 1 FROM cashier_accounts)",[],|r|r.get::<_,bool>(0)).map_err(err)? {return Err("La base no es una semilla válida.".into())}
    drop(c);
    Ok(tmp)
}

fn finalize_seed(state:&AppState,j:&Connection,c:&Connection,installation:&str,signed_url:&str)->Result<()>{
    let d = cashier::Device::load(&c)?;
    if d.url.is_empty() || d.key.trim().is_empty() {
        return Err("Faltan servidor o credenciales de la sucursal.".into());
    }
    // Only the local bootstrap owner may repair the first credential until the
    // server verifies an account. The original password never leaves this PC.
    let owner: Option<(String, String)> = state
        .conn()?
        .query_row(
            "SELECT username,password_hash FROM cashier_accounts WHERE enabled",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(err)?;
    let trusted = if signed_url.is_empty() {
        d.url.as_str()
    } else {
        signed_url
    };
    set_setting(&c, "server_url", trusted)?;
    j.execute(
        "INSERT OR REPLACE INTO recovery VALUES(1,?1,?2,?3)",
        params![
            trusted,
            owner.as_ref().map(|v| &v.0),
            owner.as_ref().map(|v| &v.1)
        ],
    )
    .map_err(err)?;
    set_setting(&c, "production_enrollment", "true")?;
    set_setting(&c, "installed_bundle", &installation)?;
    c.execute("DELETE FROM cashier_cache", []).map_err(err)?;
    checkpoint(&c)?;
    Ok(())
}
fn sha256_file_hex(path: &Path) -> Result<String> {
    let mut f = File::open(path).map_err(err)?;
    let mut hasher = pos_core::crypto::Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(err)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

fn manifest_expected_hash(manifest: &serde_json::Value, file_name: &str) -> Option<String> {
    let lower = file_name.to_ascii_lowercase();
    if let Some(files) = manifest.get("files") {
        if let Some(obj) = files.as_object() {
            for (k, v) in obj {
                if k.eq_ignore_ascii_case(file_name) {
                    if let Some(s) = v.as_str() {
                        return Some(s.trim().to_owned());
                    }
                    if let Some(s) = v.get("sha256").or_else(|| v.get("hash")).and_then(|x| x.as_str()) {
                        return Some(s.trim().to_owned());
                    }
                }
            }
        } else if let Some(arr) = files.as_array() {
            for entry in arr {
                let entry_name = entry
                    .get("name")
                    .or_else(|| entry.get("path"))
                    .or_else(|| entry.get("file"))
                    .and_then(|x| x.as_str());
                if entry_name.is_some_and(|n| n.eq_ignore_ascii_case(file_name)) {
                    if let Some(s) = entry
                        .get("sha256")
                        .or_else(|| entry.get("hash"))
                        .and_then(|x| x.as_str())
                    {
                        return Some(s.trim().to_owned());
                    }
                }
            }
        }
    }
    if lower == "store-profile.json" {
        if let Some(s) = manifest.get("store_profile_sha256").and_then(|x| x.as_str()) {
            return Some(s.trim().to_owned());
        }
    } else if lower.starts_with("pos-") && lower.ends_with(".db") {
        if let Some(s) = manifest.get("seed_db_sha256").and_then(|x| x.as_str()) {
            return Some(s.trim().to_owned());
        }
    }
    None
}

fn find_seed_db_path(dir: &Path, store_code: &str) -> (String, PathBuf) {
    let exact_name = format!("pos-{store_code}.db");
    let exact_path = dir.join(&exact_name);
    if exact_path.is_file() {
        return (exact_name, exact_path);
    }
    let lower_name = format!("pos-{}.db", store_code.to_ascii_lowercase());
    let lower_path = dir.join(&lower_name);
    (lower_name, lower_path)
}

fn detect_pending_package_pointer() -> Option<PendingPackagePointer> {
    if let Ok(dir) = std::env::var("POS_SETUP_PACKAGE_DIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            return Some(PendingPackagePointer {
                package_dir: trimmed.to_owned(),
                expected_store_code: None,
            });
        }
    }
    let pointer_path = Path::new(DEFAULT_PENDING_PACKAGE_POINTER);
    let raw = fs::read_to_string(pointer_path).ok()?;
    let pointer: PendingPackagePointer = serde_json::from_str(&raw).ok()?;
    let trimmed = pointer.package_dir.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(PendingPackagePointer {
        package_dir: trimmed.to_owned(),
        expected_store_code: pointer
            .expected_store_code
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
    })
}

fn load_manifest(dir: &Path) -> Result<Option<serde_json::Value>> {
    let manifest_path = dir.join("return-package-manifest.json");
    if !manifest_path.is_file() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("No se pudo leer return-package-manifest.json: {e}"))?;
    let val: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|e| format!("Manifiesto return-package-manifest.json inválido: {e}"))?;
    Ok(Some(val))
}

fn inspect_package_dir(
    package_dir: &str,
    expected_store_code: Option<&str>,
) -> DetectedPackageDto {
    let mut dto = DetectedPackageDto {
        package_dir: package_dir.to_owned(),
        store_code: String::new(),
        store_name: String::new(),
        store_role: String::new(),
        master_api_url: String::new(),
        seed_db_name: String::new(),
        valid: false,
        error: None,
    };
    let dir = Path::new(package_dir);
    if !dir.is_dir() {
        dto.error = Some("No se encontró la carpeta del paquete de configuración.".into());
        return dto;
    }
    let profile_path = dir.join("store-profile.json");
    let profile_bytes = match fs::read(&profile_path) {
        Ok(b) => b,
        Err(e) => {
            dto.error = Some(format!("No se encontró store-profile.json: {e}"));
            return dto;
        }
    };
    let profile_json = match std::str::from_utf8(&profile_bytes) {
        Ok(s) => s,
        Err(_) => {
            dto.error = Some("store-profile.json no es UTF-8 válido.".into());
            return dto;
        }
    };
    let signed = match config::verify_profile(profile_json, None) {
        Ok(s) => s,
        Err(e) => {
            dto.error = Some(e);
            return dto;
        }
    };
    let p = &signed.payload;
    dto.store_code = p.store_code.clone();
    dto.store_name = p.store_name.clone();
    dto.store_role = format!("{:?}", p.store_role).to_lowercase();
    dto.master_api_url = p.master_api_url.clone();
    let (seed_name, seed_path) = find_seed_db_path(dir, &p.store_code);
    dto.seed_db_name = seed_name.clone();

    if let Some(expected) = expected_store_code
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !p.store_code.eq_ignore_ascii_case(expected) {
            dto.error = Some(format!(
                "El paquete corresponde a la sucursal '{}', pero se esperaba '{}'.",
                p.store_code, expected
            ));
            return dto;
        }
    }

    if !seed_path.is_file() {
        dto.error = Some(format!(
            "No se encontró la base de datos inicial '{seed_name}'."
        ));
        return dto;
    }

    match load_manifest(dir) {
        Ok(Some(manifest)) => {
            if let Some(expected_hash) = manifest_expected_hash(&manifest, "store-profile.json") {
                let actual = pos_core::crypto::sha256_hex(&profile_bytes);
                if !actual.eq_ignore_ascii_case(&expected_hash) {
                    dto.error = Some(
                        "El hash SHA-256 de store-profile.json no coincide con el manifiesto."
                            .into(),
                    );
                    return dto;
                }
            }
            if let Some(expected_hash) = manifest_expected_hash(&manifest, &seed_name) {
                match sha256_file_hex(&seed_path) {
                    Ok(actual) if actual.eq_ignore_ascii_case(&expected_hash) => {}
                    Ok(_) => {
                        dto.error = Some(format!(
                            "El hash SHA-256 de '{seed_name}' no coincide con el manifiesto."
                        ));
                        return dto;
                    }
                    Err(e) => {
                        dto.error = Some(format!("No se pudo verificar '{seed_name}': {e}"));
                        return dto;
                    }
                }
            }
        }
        Ok(None) => {}
        Err(e) => {
            dto.error = Some(e);
            return dto;
        }
    }

    dto.valid = true;
    dto
}

fn inspect_setup_state_with_pointer(
    state: &AppState,
    pointer: Option<PendingPackagePointer>,
) -> Result<SetupStateDto> {
    let current_stage = stage(&*state.conn()?)?;
    let mut staged_store_code = None;
    let mut staged_store_name = None;
    let mut staged_store_role = None;
    let mut staged_master_url = None;

    if !state.db_path.as_os_str().is_empty() && sibling(&state.db_path, ".setup").is_file() {
        let j = journal(&state.db_path)?;
        let staged_json: Option<String> = j
            .query_row("SELECT profile FROM installation WHERE id=1", [], |r| {
                r.get(0)
            })
            .optional()
            .map_err(err)?
            .flatten();
        if let Some(json) = staged_json {
            if let Ok(signed) = config::verify_profile(&json, None) {
                let p = signed.payload;
                staged_store_code = Some(p.store_code);
                staged_store_name = Some(p.store_name);
                staged_store_role = Some(format!("{:?}", p.store_role).to_lowercase());
                staged_master_url = Some(p.master_api_url);
            }
        }
    }

    let detected_package = if matches!(current_stage.as_str(), "fresh" | "staged") {
        pointer.map(|ptr| {
            inspect_package_dir(&ptr.package_dir, ptr.expected_store_code.as_deref())
        })
    } else {
        None
    };

    Ok(SetupStateDto {
        stage: current_stage,
        staged_store_code,
        staged_store_name,
        staged_store_role,
        staged_master_url,
        detected_package,
    })
}

pub fn inspect_setup_state_headless(state: &AppState) -> Result<SetupStateDto> {
    inspect_setup_state_with_pointer(state, detect_pending_package_pointer())
}

pub fn install_verified_package_headless(
    state: &AppState,
    package_dir: &str,
    expected_store_code: Option<&str>,
) -> Result<SetupStateDto> {
    if state.db_path.as_os_str().is_empty() {
        return Err("Cannot import into in-memory database".into());
    }
    let trimmed_dir = package_dir.trim();
    if trimmed_dir.is_empty() {
        return Err("La carpeta del paquete no puede estar vacía.".into());
    }
    let j = journal(&state.db_path)?;
    let kind = eligible(&*state.conn()?, &j)?;
    if !matches!(kind.as_str(), "fresh" | "staged") {
        return Err(CLOSED.into());
    }

    let dto = inspect_package_dir(trimmed_dir, expected_store_code);
    if !dto.valid {
        return Err(dto
            .error
            .unwrap_or_else(|| "El paquete de configuración no es válido.".into()));
    }

    let dir = Path::new(trimmed_dir);
    let profile_bytes = fs::read(dir.join("store-profile.json")).map_err(err)?;
    let profile_json = std::str::from_utf8(&profile_bytes)
        .map_err(|_| "store-profile.json no es UTF-8 válido.")?
        .to_owned();
    let pkg_signed = config::verify_profile(&profile_json, None)?;
    let pkg_profile = &pkg_signed.payload;
    let (seed_name, seed_path) = find_seed_db_path(dir, &pkg_profile.store_code);
    let seed_bytes = fs::read(&seed_path).map_err(err)?;

    // Re-verify manifest hashes against the exact bytes being installed.
    if let Some(manifest) = load_manifest(dir)? {
        if let Some(expected_hash) = manifest_expected_hash(&manifest, "store-profile.json") {
            let actual = pos_core::crypto::sha256_hex(&profile_bytes);
            if !actual.eq_ignore_ascii_case(&expected_hash) {
                return Err(
                    "El hash SHA-256 de store-profile.json no coincide con el manifiesto.".into(),
                );
            }
        }
        if let Some(expected_hash) = manifest_expected_hash(&manifest, &seed_name) {
            let actual = pos_core::crypto::sha256_hex(&seed_bytes);
            if !actual.eq_ignore_ascii_case(&expected_hash) {
                return Err(format!(
                    "El hash SHA-256 de '{seed_name}' no coincide con el manifiesto."
                ));
            }
        }
    }

    if kind == "staged" {
        let staged_json: String = j
            .query_row("SELECT profile FROM installation WHERE id=1", [], |r| {
                r.get(0)
            })
            .map_err(err)?;
        let staged_signed = config::verify_profile(&staged_json, None)?;
        if !staged_signed
            .payload
            .store_code
            .eq_ignore_ascii_case(&pkg_profile.store_code)
            || staged_signed.payload.store_role != pkg_profile.store_role
        {
            return Err(format!(
                "El paquete ('{}' / {:?}) no coincide con el perfil ya verificado ('{}' / {:?}).",
                pkg_profile.store_code,
                pkg_profile.store_role,
                staged_signed.payload.store_code,
                staged_signed.payload.store_role
            ));
        }
    } else {
        stage_profile(state, profile_json, None, false)?;
    }

    // If install_bundle_bytes fails after fresh staging, the journal remains safely at
    // 'staged' matching the verified profile so the operator can resume cleanly.
    install_bundle_bytes(state, Some(seed_bytes), None)?;
    inspect_setup_state_with_pointer(state, None)
}

#[tauri::command]
pub async fn inspect_setup_state(
    state: tauri::State<'_, AppState>,
    cashier_nonce: Option<String>,
) -> Result<SetupStateDto> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _guard = cashier::authorize(&state, nonce, "").await?;
    inspect_setup_state_headless(&state)
}

#[tauri::command]
pub async fn install_verified_package(
    state: tauri::State<'_, AppState>,
    package_dir: String,
    expected_store_code: Option<String>,
    cashier_nonce: Option<String>,
) -> Result<SetupStateDto> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _guard = cashier::authorize(&state, nonce, "admin").await?;
    if !local_path(&state.db_path) {return Err(CLOSED.into());}
    install_verified_package_headless(&state, &package_dir, expected_store_code.as_deref())
}

#[tauri::command]
pub async fn finish_setup(
    state: tauri::State<'_, AppState>,
    cashier_nonce: String,
    credentials_json: Option<String>,
) -> Result<()> {
    let _guard = cashier::authorize(&state, &cashier_nonce, "admin").await?;
    if stage(&*state.conn()?)? != "hardware" { return Err(CLOSED.into()); }
    install_bundle(&state, None, credentials_json)
}

pub(crate) fn enrolled(c: &Connection) -> Result<()> {
    let p = path(c)?;
    if p.as_os_str().is_empty() {
        return Ok(());
    }
    let mut j = journal(&p)?;
    let tx = j.transaction().map_err(err)?;
    tx.execute(
        "INSERT OR REPLACE INTO recovery VALUES(1,?1,NULL,NULL)",
        [cashier::Device::load(c)?.url],
    )
    .map_err(err)?;
    tx.execute(
        "UPDATE installation SET phase='complete' WHERE phase='installed'",
        [],
    )
    .map_err(err)?;
    tx.commit().map_err(err)?;
    set_setting(c, "production_enrollment", "true")
}

#[tauri::command]
pub async fn recover_connection(
    state: tauri::State<'_, AppState>,
    username: String,
    password: String,
    credentials_json: String,
) -> Result<()> {
    let _lock = state.gate.lock().await;
    recover(&state, username, password, credentials_json).await
}
async fn recover(state: &AppState, username: String, password: String, json: String) -> Result<()> {
    let creds: StoreCredentialsSidecar = serde_json::from_str(&json).map_err(err)?;
    let (phase, trusted, owner, verifier) = {
        let j = journal(&state.db_path)?;
        let c = state.conn()?;
        let id = active_store_id(&c)?;
        let device = cashier::Device::load(&c)?;
        if device.local()
            || creds.store_id.to_string() != id
            || creds.bearer_token.trim().is_empty()
        {
            return Err(CLOSED.into());
        }
        let prior: Option<(String, Option<String>, Option<String>)> = j
            .query_row("SELECT url,owner,verifier FROM recovery", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()
            .map_err(err)?;
        let (url, owner, hash) = prior.unwrap_or((device.url, None, None));
        (phase(&j)?, url, owner, hash)
    };
    // Never forward a password to an address chosen by the imported JSON.
    if trusted.is_empty() || creds.master_api_url.trim().trim_end_matches('/') != trusted {
        return Err(
            "El servidor no coincide con el último servidor verificado o el perfil inicial.".into(),
        );
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .map_err(err)?;
    client
        .get(format!("{trusted}/api/v1/sync/pull"))
        .query(&[
            ("store_id", creds.store_id.to_string()),
            ("since_seq", "0".into()),
            ("limit", "1".into()),
        ])
        .bearer_auth(creds.bearer_token.trim())
        .send()
        .await
        .map_err(|_| "No hay conexión.")?
        .error_for_status()
        .map_err(|_| "Credencial de tienda no válida.")?
        .json::<pos_core::sync::protocol::PullEventsResponse>()
        .await
        .map_err(err)?;
    match phase.as_str() {
        "installed" if owner.is_some() || verifier.is_some() => {
            if !owner.is_some_and(|name| name.eq_ignore_ascii_case(&username))
                || !verifier.is_some_and(|hash| verify_password(&password, &hash))
            {
                return Err("Usa el administrador inicial de este equipo.".into());
            }
        }
        "installed" | "complete" => {
            let session: Session = client
                .post(format!("{trusted}/api/v1/accounts/login"))
                .header("x-account-policy", "2")
                .bearer_auth(creds.bearer_token.trim())
                .json(&serde_json::json!({"username":username,"password":password}))
                .send()
                .await
                .map_err(|_| "No hay conexión.")?
                .error_for_status()
                .map_err(|_| "Credencial o cuenta no válida.")?
                .json()
                .await
                .map_err(err)?;
            let _ = client
                .post(format!("{trusted}/api/v1/accounts/logout"))
                .bearer_auth(creds.bearer_token.trim())
                .header("x-cashier-session", session.token)
                .send()
                .await;
            if !session.account.is_admin() {
                return Err("Administrador no autorizado.".into());
            }
        }
        _ => return Err(CLOSED.into()),
    }
    let mut c = state.conn()?;
    let tx = c.transaction().map_err(err)?;
    set_setting(&tx, "server_url", &trusted)?;
    set_setting(&tx, "sync_token", creds.bearer_token.trim())?;
    cashier::clear(&tx)?;
    tx.execute("DELETE FROM cashier_cache", []).map_err(err)?;
    tx.commit().map_err(err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use pos_core::domain::inventory::StoreRole;
    use pos_core::escpos::{DrawerKickConfig, EscPosEncoding, PaperWidth};
    use pos_core::profile::{
        generate_signing_keypair, PrinterProfileConfig, ScannerMode, ScannerProfileConfig,
        SignedStoreProfile, StoreProfile,
    };

    fn signed_profile_json(store_code: &str, store_name: &str, role: StoreRole) -> (Uuid, String) {
        let store_id = Uuid::new_v4();
        let profile = StoreProfile {
            profile_version: 1,
            store_id,
            store_code: store_code.to_string(),
            store_name: store_name.to_string(),
            store_role: role,
            master_api_url: "https://100.64.0.1:8443".to_string(),
            printer_config: PrinterProfileConfig {
                label_printer_name: None,
                printer_name_or_port: "MOCK".to_string(),
                paper_width: PaperWidth::Mm80,
                columns_override: Some(42),
                encoding: EscPosEncoding::Cp850,
                drawer_kick: DrawerKickConfig::default(),
                header_lines: vec![store_name.to_string()],
                footer_lines: vec!["Gracias".to_string()],
                include_unit_price: true,
                full_description: true,
            },
            scanner_config: ScannerProfileConfig {
                mode: ScannerMode::HidKeyboard,
                serial_port: None,
                baud_rate: None,
                suffix: "\r".to_string(),
            },
            issued_at: Utc::now(),
        };
        let key = generate_signing_keypair();
        let signed = SignedStoreProfile::sign(profile, &key).unwrap();
        (store_id, serde_json::to_string_pretty(&signed).unwrap())
    }

    fn build_seed_db(path: &Path, store_id: Uuid, code: &str, name: &str, role: &str) -> Vec<u8> {
        let c = Connection::open(path).unwrap();
        c.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA foreign_keys=ON;")
            .unwrap();
        pos_core::db::sqlite::apply_migrations(&c).unwrap();
        let now = Utc::now().to_rfc3339();
        c.execute(
            "INSERT INTO stores (id, code, name, role, is_active, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 1, ?5, ?5)",
            params![store_id.to_string(), code, name, role, now],
        )
        .unwrap();
        crate::db::seed_defaults(&c).unwrap();
        set_setting(&c, "active_store_id", &store_id.to_string()).unwrap();
        set_setting(&c, "active_store_name", name).unwrap();
        set_setting(&c, "store_role", role).unwrap();
        set_setting(&c, "server_url", "https://100.64.0.1:8443").unwrap();
        set_setting(&c, "sync_token", "seed-token-123").unwrap();
        drop(c);
        fs::read(path).unwrap()
    }

    fn write_package(
        dir: &Path,
        profile_json: &str,
        seed_name: &str,
        seed_bytes: &[u8],
        include_manifest: bool,
    ) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("store-profile.json"), profile_json).unwrap();
        fs::write(dir.join(seed_name), seed_bytes).unwrap();
        if include_manifest {
            let manifest = serde_json::json!({
                "files": {
                    "store-profile.json": pos_core::crypto::sha256_hex(profile_json.as_bytes()),
                    seed_name: pos_core::crypto::sha256_hex(seed_bytes),
                }
            });
            fs::write(
                dir.join("return-package-manifest.json"),
                serde_json::to_string_pretty(&manifest).unwrap(),
            )
            .unwrap();
        }
    }

    fn open_fresh_state(dir: &Path) -> AppState {
        AppState::open(dir.join("pos-desktop.sqlite3")).unwrap()
    }

    #[test]
    fn local_path_trims_pos_desktop_db_path_env() {
        let prev = std::env::var_os("POS_DESKTOP_DB_PATH");
        std::env::set_var("POS_DESKTOP_DB_PATH", "  /tmp/pos-local-test.sqlite3  ");
        assert!(local_path(Path::new("/tmp/pos-local-test.sqlite3")));
        assert!(!local_path(Path::new("/tmp/other.sqlite3")));
        match prev {
            Some(v) => std::env::set_var("POS_DESKTOP_DB_PATH", v),
            None => std::env::remove_var("POS_DESKTOP_DB_PATH"),
        }
    }

    #[test]
    fn inspect_setup_state_reports_valid_and_invalid_packages() {
        let tmp = tempfile::tempdir().unwrap();
        let state = open_fresh_state(&tmp.path().join("app"));
        let pkg_dir = tmp.path().join("pkg");
        let (store_id, profile_json) =
            signed_profile_json("blanco", "Sucursal Blanco", StoreRole::Satellite);
        let seed_bytes = build_seed_db(
            &tmp.path().join("seed.db"),
            store_id,
            "blanco",
            "Sucursal Blanco",
            "satellite",
        );
        write_package(&pkg_dir, &profile_json, "pos-blanco.db", &seed_bytes, true);

        let inspected = inspect_setup_state_with_pointer(
            &state,
            Some(PendingPackagePointer {
                package_dir: pkg_dir.to_string_lossy().to_string(),
                expected_store_code: Some("BLANCO".to_string()),
            }),
        )
        .unwrap();
        assert_eq!(inspected.stage, "fresh");
        let pkg = inspected.detected_package.unwrap();
        assert!(pkg.valid, "unexpected error: {:?}", pkg.error);
        assert_eq!(pkg.store_code, "blanco");
        assert_eq!(pkg.store_name, "Sucursal Blanco");
        assert_eq!(pkg.store_role, "satellite");
        assert_eq!(pkg.seed_db_name, "pos-blanco.db");

        // Expected store mismatch marks package invalid
        let mismatch = inspect_setup_state_with_pointer(
            &state,
            Some(PendingPackagePointer {
                package_dir: pkg_dir.to_string_lossy().to_string(),
                expected_store_code: Some("centro".to_string()),
            }),
        )
        .unwrap();
        let pkg = mismatch.detected_package.unwrap();
        assert!(!pkg.valid);
        assert!(pkg.error.unwrap().contains("centro"));
    }

    #[test]
    fn install_verified_package_happy_path() {
        let tmp = tempfile::tempdir().unwrap();
        let state = open_fresh_state(&tmp.path().join("app"));
        let pkg_dir = tmp.path().join("pkg");
        let (store_id, profile_json) =
            signed_profile_json("blanco", "Sucursal Blanco", StoreRole::Satellite);
        let seed_bytes = build_seed_db(
            &tmp.path().join("seed.db"),
            store_id,
            "blanco",
            "Sucursal Blanco",
            "satellite",
        );
        write_package(&pkg_dir, &profile_json, "pos-blanco.db", &seed_bytes, true);

        let after = install_verified_package_headless(
            &state,
            &pkg_dir.to_string_lossy(),
            Some("BLANCO"),
        )
        .unwrap();
        assert_eq!(after.stage, "installed");
        let c = state.conn().unwrap();
        assert_eq!(active_store_id(&c).unwrap(), store_id.to_string());
        assert_eq!(
            get_setting(&c, "production_enrollment").unwrap().as_deref(),
            Some("true")
        );
    }

    #[test]
    fn install_verified_package_rejects_store_mismatch_before_mutation() {
        let tmp = tempfile::tempdir().unwrap();
        let state = open_fresh_state(&tmp.path().join("app"));
        let pkg_dir = tmp.path().join("pkg");
        let (store_id, profile_json) =
            signed_profile_json("blanco", "Sucursal Blanco", StoreRole::Satellite);
        let seed_bytes = build_seed_db(
            &tmp.path().join("seed.db"),
            store_id,
            "blanco",
            "Sucursal Blanco",
            "satellite",
        );
        write_package(&pkg_dir, &profile_json, "pos-blanco.db", &seed_bytes, true);

        let err = install_verified_package_headless(
            &state,
            &pkg_dir.to_string_lossy(),
            Some("matriz"),
        )
        .unwrap_err();
        assert!(err.contains("matriz"), "got: {err}");
        assert_eq!(stage(&*state.conn().unwrap()).unwrap(), "fresh");
    }

    #[test]
    fn install_verified_package_rejects_manifest_hash_tamper() {
        let tmp = tempfile::tempdir().unwrap();
        let state = open_fresh_state(&tmp.path().join("app"));
        let pkg_dir = tmp.path().join("pkg");
        let (store_id, profile_json) =
            signed_profile_json("blanco", "Sucursal Blanco", StoreRole::Satellite);
        let seed_bytes = build_seed_db(
            &tmp.path().join("seed.db"),
            store_id,
            "blanco",
            "Sucursal Blanco",
            "satellite",
        );
        write_package(&pkg_dir, &profile_json, "pos-blanco.db", &seed_bytes, true);
        // Tamper seed DB bytes after manifest creation
        let mut tampered = seed_bytes.clone();
        tampered.push(0x42);
        fs::write(pkg_dir.join("pos-blanco.db"), &tampered).unwrap();

        let err =
            install_verified_package_headless(&state, &pkg_dir.to_string_lossy(), None).unwrap_err();
        assert!(err.contains("SHA-256"), "got: {err}");
        assert_eq!(stage(&*state.conn().unwrap()).unwrap(), "fresh");
    }

    #[test]
    fn install_verified_package_resumes_interrupted_staged_and_rejects_wrong_store() {
        let tmp = tempfile::tempdir().unwrap();
        let state = open_fresh_state(&tmp.path().join("app"));
        let (blanco_id, blanco_profile) =
            signed_profile_json("blanco", "Sucursal Blanco", StoreRole::Satellite);
        let blanco_seed = build_seed_db(
            &tmp.path().join("blanco-seed.db"),
            blanco_id,
            "blanco",
            "Sucursal Blanco",
            "satellite",
        );
        let blanco_dir = tmp.path().join("blanco-pkg");
        write_package(&blanco_dir, &blanco_profile, "pos-blanco.db", &blanco_seed, true);

        let (centro_id, centro_profile) =
            signed_profile_json("centro", "Sucursal Centro", StoreRole::Satellite);
        let centro_seed = build_seed_db(
            &tmp.path().join("centro-seed.db"),
            centro_id,
            "centro",
            "Sucursal Centro",
            "satellite",
        );
        let centro_dir = tmp.path().join("centro-pkg");
        write_package(&centro_dir, &centro_profile, "pos-centro.db", &centro_seed, true);

        // Simulate interrupted setup: already staged as blanco
        stage_profile(&state, blanco_profile, None, false).unwrap();
        let mid = inspect_setup_state_with_pointer(&state, None).unwrap();
        assert_eq!(mid.stage, "staged");
        assert_eq!(mid.staged_store_code.as_deref(), Some("blanco"));
        assert_eq!(mid.staged_store_name.as_deref(), Some("Sucursal Blanco"));

        // Wrong package is rejected without changing staged phase
        let err = install_verified_package_headless(&state, &centro_dir.to_string_lossy(), None)
            .unwrap_err();
        assert!(err.contains("blanco"), "got: {err}");
        assert_eq!(stage(&*state.conn().unwrap()).unwrap(), "staged");

        // Matching package resumes and finishes installation cleanly
        let done = install_verified_package_headless(&state, &blanco_dir.to_string_lossy(), None)
            .unwrap();
        assert_eq!(done.stage, "installed");
    }

    #[test]
    fn install_verified_package_rejects_existing_live_db() {
        let tmp = tempfile::tempdir().unwrap();
        let app_dir = tmp.path().join("live");
        fs::create_dir_all(&app_dir).unwrap();
        let db_path = app_dir.join("pos-desktop.sqlite3");
        // Pre-create an existing live database before AppState::open
        let _ = build_seed_db(&db_path, Uuid::new_v4(), "live", "Live Store", "master");
        let state = AppState::open(db_path).unwrap();
        assert_eq!(stage(&*state.conn().unwrap()).unwrap(), "complete");

        let pkg_dir = tmp.path().join("pkg");
        let (store_id, profile_json) =
            signed_profile_json("blanco", "Sucursal Blanco", StoreRole::Satellite);
        let seed_bytes = build_seed_db(
            &tmp.path().join("seed.db"),
            store_id,
            "blanco",
            "Sucursal Blanco",
            "satellite",
        );
        write_package(&pkg_dir, &profile_json, "pos-blanco.db", &seed_bytes, true);

        let err =
            install_verified_package_headless(&state, &pkg_dir.to_string_lossy(), None).unwrap_err();
        assert_eq!(err, CLOSED);
    }

    #[test]
    fn fresh_and_staged_status_skip_bootstrap_while_hardware_and_complete_keep_it() {
        let tmp = tempfile::tempdir().unwrap();
        let state = open_fresh_state(&tmp.path().join("prod"));
        let st = cashier::status(&*state.conn().unwrap()).unwrap();
        assert_eq!(st.setup_stage, "fresh");
        assert!(!st.bootstrap);
        assert!(st.account.is_none());

        let (_, profile_json) =
            signed_profile_json("blanco", "Sucursal Blanco", StoreRole::Satellite);
        stage_profile(&state, profile_json, None, false).unwrap();
        let st = cashier::status(&*state.conn().unwrap()).unwrap();
        assert_eq!(st.setup_stage, "staged");
        assert!(!st.bootstrap);
        assert!(st.account.is_none());

        // Hardware phase still requires local admin bootstrap.
        {
            let j = journal(&state.db_path).unwrap();
            j.execute("UPDATE installation SET phase='hardware'", [])
                .unwrap();
        }
        let st = cashier::status(&*state.conn().unwrap()).unwrap();
        assert_eq!(st.setup_stage, "hardware");
        assert!(st.bootstrap);
        assert!(st.account.is_none());

        // Complete local DB with 0 accounts also keeps local admin bootstrap.
        {
            let j = journal(&state.db_path).unwrap();
            j.execute("UPDATE installation SET phase='complete'", [])
                .unwrap();
        }
        let st = cashier::status(&*state.conn().unwrap()).unwrap();
        assert_eq!(st.setup_stage, "complete");
        assert!(st.bootstrap);
        assert!(st.account.is_none());
    }

    #[tokio::test]
    async fn recover_in_installed_phase_without_local_owner_verifies_master_admin() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let trusted_url = format!("http://{addr}");
        let store_id = Uuid::new_v4();

        let admin_grants: Vec<String> = pos_core::accounts::GRANTS
            .iter()
            .map(|g| (*g).to_string())
            .collect();
        let admin_session = Session {
            token: "tok-admin".into(),
            event_token: "evt-admin".into(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
            account: pos_core::accounts::Account {
                id: Uuid::new_v4(),
                username: "admin".into(),
                grants: admin_grants,
                enabled: true,
                version: 1,
            },
        };
        let cashier_session = Session {
            token: "tok-cashier".into(),
            event_token: "evt-cashier".into(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
            account: pos_core::accounts::Account {
                id: Uuid::new_v4(),
                username: "cajera".into(),
                grants: vec!["checkout".into()],
                enabled: true,
                version: 1,
            },
        };
        let pull_body = serde_json::to_vec(&serde_json::json!({
            "events": [],
            "latest_seq": 0,
            "has_more": false
        }))
        .unwrap();
        let admin_body = serde_json::to_vec(&admin_session).unwrap();
        let cashier_body = serde_json::to_vec(&cashier_session).unwrap();

        let server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let (status, body) = if req.starts_with("GET /api/v1/sync/pull") {
                    ("200 OK", pull_body.as_slice())
                } else if req.starts_with("POST /api/v1/accounts/login") {
                    if req.contains("\"cajera\"") {
                        ("200 OK", cashier_body.as_slice())
                    } else {
                        ("200 OK", admin_body.as_slice())
                    }
                } else {
                    ("204 No Content", &[][..])
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.write_all(body).await;
            }
        });

        let tmp = tempfile::tempdir().unwrap();
        let state = open_fresh_state(&tmp.path().join("app"));
        {
            let c = state.conn().unwrap();
            let now = Utc::now().to_rfc3339();
            c.execute(
                "INSERT OR REPLACE INTO stores (id, code, name, role, is_active, created_at, updated_at)
                 VALUES (?1, 'BLANCO', 'Blanco', 'master', 1, ?2, ?2)",
                params![store_id.to_string(), now],
            )
            .unwrap();
            set_setting(&c, "active_store_id", &store_id.to_string()).unwrap();
            set_setting(&c, "server_url", &trusted_url).unwrap();
            set_setting(&c, "sync_token", "old-token").unwrap();
            set_setting(&c, "production_enrollment", "true").unwrap();
            let j = journal(&state.db_path).unwrap();
            j.execute("UPDATE installation SET phase='installed'", [])
                .unwrap();
            j.execute(
                "INSERT OR REPLACE INTO recovery VALUES(1,?1,NULL,NULL)",
                [&trusted_url],
            )
            .unwrap();
        }

        let creds_json = serde_json::json!({
            "store_id": store_id,
            "master_api_url": trusted_url,
            "bearer_token": "new-token-456"
        })
        .to_string();

        // Non-admin account is rejected.
        let err = recover(&state, "cajera".into(), "secret".into(), creds_json.clone())
            .await
            .unwrap_err();
        assert!(err.contains("no autorizado"), "got: {err}");

        // Master admin succeeds and updates sync_token.
        recover(&state, "admin".into(), "secret".into(), creds_json)
            .await
            .unwrap();
        assert_eq!(
            get_setting(&*state.conn().unwrap(), "sync_token")
                .unwrap()
                .as_deref(),
            Some("new-token-456")
        );
        server.abort();
    }
}
