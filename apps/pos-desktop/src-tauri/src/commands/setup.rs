//! The adjacent journal survives replacement of the business database. A matching
//! installation ID in the original file prevents a stale journal reopening setup.
use super::config::{self, StoreCredentialsSidecar};
use crate::{
    cashier,
    db::{active_store_id, get_setting, set_setting, AppState},
};
use pos_core::accounts::{verify_password, Session};
use rusqlite::{params, Connection, OptionalExtension};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
};
use uuid::Uuid;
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
    if state.db_path.as_os_str().is_empty() {
        return Err("Cannot import into in-memory database".into());
    }
    let j = journal(&state.db_path)?;
    let kind = eligible(&*state.conn()?, &j)?;
    if kind == "hardware" && base64.is_none() {
        let mut c = state.conn()?;
        let tx = c.transaction().map_err(err)?;
        tx.execute("DELETE FROM initial_installation", [])
            .map_err(err)?;
        tx.commit().map_err(err)?;
        j.execute("UPDATE installation SET phase='complete'", [])
            .map_err(err)?;
        return Ok(());
    }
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
    let tmp = Temporary(sibling(
        &state.db_path,
        &format!(".import-{}", Uuid::new_v4()),
    ));
    let seeded = base64.is_some();
    if let Some(data) = base64 {
        let bytes = config::decode_base64(&data)?;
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
    if seeded && marker(&c)?.is_some() {
        return Err("La base ya fue utilizada en una instalación.".into());
    }
    if c.query_row("SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_check UNION ALL SELECT 1 FROM sync_outbox UNION ALL SELECT 1 FROM cashier_accounts)",[],|r|r.get::<_,bool>(0)).map_err(err)? {return Err("La base no es una semilla válida.".into())}
    let role = format!("{:?}", profile.store_role).to_lowercase();
    let current = active_store_id(&c)?;
    let url = get_setting(&c, "server_url")?.unwrap_or_default();
    let token = get_setting(&c, "sync_token")?.unwrap_or_default();
    if seeded && (!c.query_row("SELECT EXISTS(SELECT 1 FROM stores WHERE id=?1 AND code=?2 COLLATE NOCASE AND role=?3 AND is_active=1)",params![current,profile.store_code,role],|r|r.get::<_,bool>(0)).map_err(err)? || Uuid::parse_str(&current).is_err()) {return Err("La sucursal o el rol de la base no coincide con el perfil.".into())}
    let mut signed = signed;
    let signed_url = signed
        .payload
        .master_api_url
        .trim()
        .trim_end_matches('/')
        .to_owned();
    if !seeded {
        let creds: StoreCredentialsSidecar = serde_json::from_str(
            credentials
                .as_deref()
                .ok_or("Se requieren las credenciales de la sucursal.")?,
        )
        .map_err(err)?;
        if !creds
            .store_code
            .eq_ignore_ascii_case(&signed.payload.store_code)
        {
            return Err("Credenciales de otra sucursal.".into());
        }
        signed.payload.store_id = creds.store_id;
        c.execute(
            "UPDATE stores SET code='UNUSED-BOOTSTRAP',is_active=0 WHERE id=?1",
            [&current],
        )
        .map_err(err)?;
        config::apply_profile(&c, &signed, false)?;
        set_setting(&c, "sync_token", creds.bearer_token.trim())?;
        if signed_url.is_empty() && !creds.master_api_url.trim().is_empty() {
            set_setting(
                &c,
                "server_url",
                creds.master_api_url.trim().trim_end_matches('/'),
            )?;
        }
    } else {
        config::apply_profile(&c, &signed, false)?;
        if signed_url.is_empty() && !url.trim().is_empty() {
            set_setting(&c, "server_url", url.trim().trim_end_matches('/'))?;
        }
        set_setting(&c, "sync_token", &token)?;
    }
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
        signed_url.as_str()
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
    drop(c);
    swap(state, &tmp.0, &j)
}
#[tauri::command]
pub async fn finish_setup(
    state: tauri::State<'_, AppState>,
    cashier_nonce: String,
    credentials_json: Option<String>,
) -> Result<()> {
    let _guard = cashier::authorize(&state, &cashier_nonce, "admin").await?;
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
        "installed" => {
            if !owner.is_some_and(|name| name.eq_ignore_ascii_case(&username))
                || !verifier.is_some_and(|hash| verify_password(&password, &hash))
            {
                return Err("Usa el administrador inicial de este equipo.".into());
            }
        }
        "complete" => {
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
    use super::local_path;
    use std::path::Path;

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
}
