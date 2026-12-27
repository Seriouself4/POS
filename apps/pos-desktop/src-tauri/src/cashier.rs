//! Sessions live only on the native side. The WebView receives a generation
//! nonce, never device credentials, offline verifiers or event keys.
use crate::db::{active_store_id, get_setting, AppState};
use chrono::{DateTime, Utc};
use pos_core::accounts::*;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use tauri::State;
use uuid::Uuid;

type Result<T> = std::result::Result<T, String>;
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
const DENIED: &str = "Sesión vencida o sin permiso. Inicia sesión de nuevo.";
const OFFLINE: &str = "Esta acción requiere conexión con el servidor.";
pub fn init(c: &Connection) -> Result<()> {
    c.execute_batch("CREATE TEMP TABLE IF NOT EXISTS current_actor(session TEXT, nonce TEXT, offline INTEGER, device TEXT);
 CREATE TABLE IF NOT EXISTS cashier_cache(device TEXT, username TEXT COLLATE NOCASE, lease BLOB NOT NULL, PRIMARY KEY(device,username));
 CREATE TABLE IF NOT EXISTS cashier_clock(id INTEGER PRIMARY KEY, last_seen INTEGER);
 CREATE TABLE IF NOT EXISTS cashier_audit(at TEXT, store_id TEXT, actor TEXT, action TEXT, target TEXT);
 CREATE TABLE IF NOT EXISTS cashier_conflicts(event_id TEXT PRIMARY KEY, reason TEXT);").map_err(err)
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingConflictDto {
    pub event_id: String,
    pub reason: String,
    pub store_id: Option<String>,
    pub actor_id: Option<String>,
    pub event_type: Option<String>,
    pub occurred_at: Option<String>,
}
#[derive(Debug, Clone)]
pub struct ActorContext {
    pub actor_id: Option<String>,
    pub grant_version: Option<i64>,
    pub event_token: String,
}
pub fn actor_context(c: &Connection) -> Result<Option<ActorContext>> {
    Ok(current(c)?.map(|s| ActorContext {
        actor_id: Some(s.account.id.to_string()),
        grant_version: Some(s.account.version),
        event_token: s.event_token,
    }))
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub(crate) setup_stage: String,
    pub(crate) anonymous_enrollment: bool,
    pub(crate) bootstrap: bool,
    pub(crate) offline: bool,
    pub(crate) expires_at: Option<DateTime<Utc>>,
    pub(crate) account: Option<Account>,
    pub(crate) is_admin: bool,
    pub(crate) conflicts: i64,
    pub(crate) nonce: Option<String>,
}
pub(crate) struct Device {
    pub(crate) url: String,
    pub(crate) key: String,
    pub(crate) id: String,
    enrolled: bool,
}
impl Device {
    pub(crate) fn load(c: &Connection) -> Result<Self> {
        let url = get_setting(c, "server_url")?
            .unwrap_or_default()
            .trim_end_matches('/')
            .to_owned();
        let key = get_setting(c, "sync_token")?.unwrap_or_default();
        let id =
            pos_core::crypto::sha256_hex(format!("{}|{url}|{key}", active_store_id(c)?).as_bytes());
        let enrolled = get_setting(c, "production_enrollment")?.as_deref() == Some("true");
        Ok(Self {
            url,
            key,
            id,
            enrolled,
        })
    }
    pub(crate) fn local(&self) -> bool {
        !self.enrolled && self.url.is_empty() && self.key.is_empty()
    }
    pub(crate) fn can_enroll_anonymously(&self, c: &Connection, stage: &str) -> Result<bool> {
        if !self.local() || !matches!(stage, "fresh" | "staged") {
            return Ok(false);
        }
        no_accounts(c)
    }
    fn request(&self, s: &AppState, path: &str) -> Result<reqwest::RequestBuilder> {
        if self.key.is_empty() || self.url.is_empty() {
            return Err("Falta configurar la credencial de la tienda.".into());
        }
        Ok(s.http
            .post(format!("{}/api/v1/accounts{path}", self.url))
            .bearer_auth(&self.key))
    }
}
pub fn current(c: &Connection) -> Result<Option<Session>> {
    let raw: Option<String> = c
        .query_row("SELECT session FROM current_actor", [], |r| r.get(0))
        .optional()
        .map_err(err)?;
    raw.map(|v| serde_json::from_str(&v).map_err(err))
        .transpose()
}
pub(crate) fn clear(c: &Connection) -> Result<()> {
    c.execute("DELETE FROM current_actor", []).map_err(err)?;
    Ok(())
}
fn clock(c: &Connection) -> Result<()> {
    let now = Utc::now().timestamp();
    if c.execute("INSERT INTO cashier_clock VALUES(1,?1) ON CONFLICT(id) DO UPDATE SET last_seen=?1 WHERE last_seen<=?1",[now]).map_err(err)?==0{
 clear(c)?;return Err("Revisa la fecha y hora del equipo.".into())
 }
    Ok(())
}
fn no_accounts(c: &Connection) -> Result<bool> {
    c.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM cashier_accounts)",
        [],
        |r| r.get(0),
    )
    .map_err(err)
}
pub(crate) fn status(c: &Connection) -> Result<Status> {
    let d = Device::load(c)?;
    let setup_stage = crate::commands::setup::stage(c)?;
    let anonymous_enrollment = d.can_enroll_anonymously(c, &setup_stage)?;
    let bootstrap =
        d.local() && !matches!(setup_stage.as_str(), "fresh" | "staged") && no_accounts(c)?;
    if d.local()
        && !bootstrap
        && !anonymous_enrollment
        && !local_list(c)?.iter().any(Account::is_admin)
    {
        return Err(
            "No hay un administrador completo. Se requiere resolución explícita del propietario."
                .into(),
        );
    }
    let conflicts = c
        .query_row("SELECT COUNT(*) FROM cashier_conflicts", [], |r| r.get(0))
        .map_err(err)?;
    if !d.local() {
        clock(c)?;
    }
    if let Some(s) = current(c)? {
        let (nonce, offline, id): (String, bool, String) = c
            .query_row("SELECT nonce,offline,device FROM current_actor", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(err)?;
        let unchanged = !d.local() || bootstrap || local_list(c)?.iter().any(|a| *a == s.account);
        if id == d.id && unchanged && s.account.enabled && s.expires_at > Utc::now() {
            let is_admin = s.account.is_admin();
            return Ok(Status {
                setup_stage,
                anonymous_enrollment,
                bootstrap,
                offline,
                expires_at: (!d.local()).then_some(s.expires_at),
                account: Some(s.account),
                is_admin,
                conflicts,
                nonce: Some(nonce),
            });
        }
        clear(c)?;
    }
    Ok(Status {
        setup_stage,
        anonymous_enrollment,
        bootstrap,
        offline: false,
        expires_at: None,
        account: None,
        is_admin: false,
        conflicts,
        nonce: None,
    })
}
fn save_local(
    c: &mut Connection,
    input: SaveAccount,
    actor: Option<Uuid>,
    expected_version: Option<i64>,
) -> Result<Account> {
    input.validate()?;
    let hash = input.password.as_deref().map(hash_password).transpose()?;
    let tx = c
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(err)?;
    let id = input.id.unwrap_or_else(Uuid::new_v4);
    let grants = serde_json::to_string(&input.grants).map_err(err)?;
    let previous = local_list(&tx)?.into_iter().find(|a| a.id == id);
    if input.id.is_some()
        && (expected_version.is_none() || previous.as_ref().map(|a| a.version) != expected_version)
    {
        return Err("La cuenta cambió. Actualiza la lista.".into());
    }
    validate_admin_write(&input.grants, previous.as_ref())?;
    if actor.is_none()
        && tx
            .query_row("SELECT EXISTS(SELECT 1 FROM cashier_accounts)", [], |r| {
                r.get::<_, bool>(0)
            })
            .map_err(err)?
    {
        return Err(DENIED.into());
    }
    if let Some(actor) = actor {
        if !local_list(&tx)?
            .iter()
            .any(|a| a.id == actor && a.allows("accounts"))
        {
            return Err(DENIED.into());
        }
    }
    if input.id.is_some() {
        let old = previous.ok_or(DENIED)?;
        let old_hash: String = tx
            .query_row(
                "SELECT password_hash FROM cashier_accounts WHERE id=?1",
                [id.to_string()],
                |r| r.get(0),
            )
            .map_err(err)?;
        let mut old_grants = old.grants.clone();
        old_grants.sort();
        let mut new_grants = input.grants.clone();
        new_grants.sort();
        if old.username == input.username
            && old.enabled == input.enabled
            && old_grants == new_grants
            && input
                .password
                .as_deref()
                .is_none_or(|p| verify_password(p, &old_hash))
        {
            return Ok(old);
        }
        if tx.execute("UPDATE cashier_accounts SET username=?2,password_hash=coalesce(?3,password_hash),grants=?4,enabled=?5,version=version+1 WHERE id=?1",params![id.to_string(),input.username,hash,grants,input.enabled]).map_err(err)?!=1{return Err(DENIED.into())}
    } else {
        tx.execute(
            "INSERT INTO cashier_accounts VALUES(?1,?2,?3,?4,?5,1)",
            params![id.to_string(), input.username, hash, grants, input.enabled],
        )
        .map_err(|_| "No se pudo crear la cuenta. Revisa el usuario.")?;
    }
    let list = local_list(&tx)?;
    if !list.iter().any(Account::is_admin) {
        return Err("Debe quedar al menos un administrador activo.".into());
    }
    tx.execute(
        "INSERT INTO cashier_audit VALUES(?1,?2,?3,'accounts',?4)",
        params![
            Utc::now().to_rfc3339(),
            active_store_id(&tx)?,
            actor.unwrap_or(id).to_string(),
            id.to_string()
        ],
    )
    .map_err(err)?;
    if input.id.is_none() {
        tx.execute(
            "INSERT INTO cashier_audit VALUES(?1,?2,?3,'policy_2_created',?4)",
            params![
                Utc::now().to_rfc3339(),
                active_store_id(&tx)?,
                actor.unwrap_or(id).to_string(),
                id.to_string()
            ],
        )
        .map_err(err)?;
    }
    tx.commit().map_err(err)?;
    list.into_iter()
        .find(|a| a.id == id)
        .ok_or_else(|| DENIED.into())
}
fn local_list(c: &Connection) -> Result<Vec<Account>> {
    let mut q = c
        .prepare(
            "SELECT id,username,grants,enabled,version FROM cashier_accounts ORDER BY username",
        )
        .map_err(err)?;
    let mut rows = q.query([]).map_err(err)?;
    let mut out = Vec::new();
    while let Some(r) = rows.next().map_err(err)? {
        out.push(Account {
            id: r.get::<_, String>(0).map_err(err)?.parse().map_err(err)?,
            username: r.get(1).map_err(err)?,
            grants: serde_json::from_str(&r.get::<_, String>(2).map_err(err)?).map_err(err)?,
            enabled: r.get(3).map_err(err)?,
            version: r.get(4).map_err(err)?,
        });
    }
    Ok(out)
}
fn activate(c: &Connection, s: Session, offline: bool, d: &Device) -> Result<Status> {
    clear(c)?;
    c.execute(
        "INSERT INTO current_actor VALUES(?1,?2,?3,?4)",
        params![
            serde_json::to_string(&s).map_err(err)?,
            Uuid::new_v4().to_string(),
            offline,
            d.id
        ],
    )
    .map_err(err)?;
    status(c)
}
fn local(c: &Connection, a: Account, d: &Device) -> Result<Status> {
    activate(
        c,
        Session {
            account: a,
            expires_at: DateTime::<Utc>::MAX_UTC,
            token: String::new(),
            event_token: String::new(),
        },
        false,
        d,
    )
}
#[derive(Serialize, Deserialize)]
struct Lease {
    session: Session,
    verifier: String,
    device: String,
}
fn cache(c: &Connection, d: &Device, s: &Session, verifier: String) -> Result<()> {
    let lease = Lease {
        session: s.clone(),
        verifier,
        device: d.id.clone(),
    };
    let data = protect(&serde_json::to_vec(&lease).map_err(err)?, false)?;
    c.execute(
        "INSERT OR REPLACE INTO cashier_cache VALUES(?1,?2,?3)",
        params![d.id, s.account.username, data],
    )
    .map_err(err)?;
    Ok(())
}
fn cached(c: &Connection, d: &Device, name: &str) -> Result<Lease> {
    let data: Vec<u8> = c
        .query_row(
            "SELECT lease FROM cashier_cache WHERE device=?1 AND username=?2",
            params![d.id, name],
            |r| r.get(0),
        )
        .map_err(|_| "Conéctate para iniciar sesión en este equipo.")?;
    let lease: Lease = serde_json::from_slice(&protect(&data, true)?).map_err(err)?;
    if lease.device != d.id
        || !lease.session.account.username.eq_ignore_ascii_case(name)
        || lease.session.expires_at <= Utc::now()
    {
        return Err(DENIED.into());
    }
    Ok(lease)
}
fn invalidate_account_cache(c: &Connection, d: &Device, account: Uuid) -> Result<()> {
    let mut stmt = c
        .prepare("SELECT username,lease FROM cashier_cache WHERE device=?1")
        .map_err(err)?;
    let rows = stmt
        .query_map([&d.id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
        })
        .map_err(err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(err)?;
    drop(stmt);
    for (name, data) in rows {
        let lease = protect(&data, true)
            .ok()
            .and_then(|raw| serde_json::from_slice::<Lease>(&raw).ok());
        if lease.is_none_or(|l| l.session.account.id == account) {
            c.execute(
                "DELETE FROM cashier_cache WHERE device=?1 AND username=?2",
                params![d.id, name],
            )
            .map_err(err)?;
        }
    }
    Ok(())
}
#[cfg(windows)]
fn protect(data: &[u8], decrypt: bool) -> Result<Vec<u8>> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        },
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // DPAPI allocates output for the signed-in Windows user. Copy before freeing it.
    unsafe {
        let ok = if decrypt {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null_mut(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptProtectData(
                &input,
                null(),
                null(),
                null_mut(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return Err(DENIED.into());
        }
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData.cast());
        Ok(bytes)
    }
}
#[cfg(not(windows))]
fn protect(_data: &[u8], _: bool) -> Result<Vec<u8>> {
    Err("El acceso de producción sin conexión requiere Windows.".into())
}
#[tauri::command]
pub async fn cashier_status(state: State<'_, AppState>) -> Result<Status> {
    let _lock = state.gate.lock().await;
    status(&*state.conn()?)
}
#[tauri::command]
pub async fn cashier_bootstrap(
    state: State<'_, AppState>,
    username: String,
    password: String,
) -> Result<Status> {
    let _lock = state.gate.lock().await;
    if state.updater.is_applying() {
        return Err("Actualización en curso. Espera un momento.".into());
    }
    *state.last_receipt.lock().map_err(err)? = None;
    let mut c = state.conn()?;
    let d = Device::load(&c)?;
    if !d.local()
        || matches!(
            crate::commands::setup::stage(&c)?.as_str(),
            "fresh" | "staged"
        )
    {
        return Err(DENIED.into());
    }
    let a = save_local(
        &mut c,
        SaveAccount {
            id: None,
            username,
            password: Some(password),
            grants: GRANTS.iter().map(|s| s.to_string()).collect(),
            enabled: true,
        },
        None,
        None,
    )?;
    local(&c, a, &d)
}
#[tauri::command]
pub async fn cashier_login(
    state: State<'_, AppState>,
    username: String,
    password: String,
) -> Result<Status> {
    let _lock = state.gate.lock().await;
    if state.updater.is_applying() {
        return Err("Actualización en curso. Espera un momento.".into());
    }
    *state.last_receipt.lock().map_err(err)? = None;
    let d = {
        let c = state.conn()?;
        clear(&c)?;
        let d = Device::load(&c)?;
        if d.local() {
            let hash: String = c
                .query_row(
                    "SELECT password_hash FROM cashier_accounts WHERE username=?1 AND enabled",
                    [&username],
                    |r| r.get(0),
                )
                .map_err(|_| DENIED)?;
            if !verify_password(&password, &hash) {
                return Err(DENIED.into());
            }
            let a = local_list(&c)?
                .into_iter()
                .find(|a| a.username.eq_ignore_ascii_case(&username))
                .ok_or(DENIED)?;
            return local(&c, a, &d);
        }
        clock(&c)?;
        d
    };
    match d
        .request(&state, "/login")?
        .header("x-account-policy", ACCOUNT_POLICY_VERSION.to_string())
        .json(&serde_json::json!({"username":username,"password":password}))
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {
            let s: Session = resp.json().await.map_err(err)?;
            let status = {
                let c = state.conn()?;
                if cfg!(windows) {
                    cache(&c, &d, &s, hash_password(&password)?)?;
                }
                crate::commands::setup::enrolled(&c)?;
                activate(&c, s, false, &d)?
            };
            crate::commands::setup::pairing::flush_pending_activation(&state.db_path).await;
            Ok(status)
        }
        Ok(_) => {
            state
                .conn()?
                .execute(
                    "DELETE FROM cashier_cache WHERE device=?1 AND username=?2",
                    params![d.id, username],
                )
                .map_err(err)?;
            Err(DENIED.into())
        }
        Err(_) => {
            let c = state.conn()?;
            let l = cached(&c, &d, &username)?;
            if !verify_password(&password, &l.verifier) {
                return Err(DENIED.into());
            }
            activate(&c, l.session, true, &d)
        }
    }
}
pub async fn refresh(state: &AppState) -> Result<()> {
    let (d, s) = {
        let c = state.conn()?;
        let d = Device::load(&c)?;
        if d.local() || status(&c)?.account.is_none() {
            return Ok(());
        }
        (d, current(&c)?.ok_or(DENIED)?)
    };
    let resp = d
        .request(state, "/refresh")?
        .header("x-account-policy", ACCOUNT_POLICY_VERSION.to_string())
        .header("x-cashier-session", &s.token)
        .send()
        .await;
    match resp {
        Err(_) => {
            state
                .conn()?
                .execute("UPDATE current_actor SET offline=1", [])
                .map_err(err)?;
        }
        Ok(r) if r.status().is_success() => {
            let next: Session = r.json().await.map_err(err)?;
            let c = state.conn()?;
            if next.account != s.account {
                clear(&c)?;
                c.execute(
                    "DELETE FROM cashier_cache WHERE device=?1 AND username=?2",
                    params![d.id, s.account.username],
                )
                .map_err(err)?;
                return Err(DENIED.into());
            }
            if cfg!(windows) {
                let l = cached(&c, &d, &s.account.username)?;
                cache(&c, &d, &next, l.verifier)?;
            }
            c.execute(
                "UPDATE current_actor SET session=?1,offline=0",
                [serde_json::to_string(&next).map_err(err)?],
            )
            .map_err(err)?;
        }
        Ok(_) => {
            let c = state.conn()?;
            clear(&c)?;
            c.execute(
                "DELETE FROM cashier_cache WHERE device=?1 AND username=?2",
                params![d.id, s.account.username],
            )
            .map_err(err)?;
            return Err(DENIED.into());
        }
    }
    Ok(())
}
pub async fn authorize<'a>(
    state: &'a AppState,
    nonce: &str,
    grant: &str,
) -> Result<tokio::sync::MutexGuard<'a, ()>> {
    let lock = state.gate.lock().await;
    let st = status(&*state.conn()?)?;
    if st.nonce.as_deref() != Some(nonce) {
        return Err(DENIED.into());
    }
    let a = st.account.ok_or(DENIED)?;
    if !grant.is_empty() && !grant.split('|').any(|g| a.allows(g)) {
        return Err(DENIED.into());
    }
    if crate::commands::setup::blocks_work(state)? && !matches!(grant, "" | "admin") {
        return Err("Completa la configuración inicial.".into());
    }
    if !grant.split('|').any(|g| {
        g.is_empty()
            || (a.allows(g)
                && matches!(
                    g,
                    "checkout" | "layaways" | "clients" | "products_read" | "stock_local"
                ))
    }) {
        refresh(state).await?;
        let next = status(&*state.conn()?)?;
        if next.offline {
            return Err(OFFLINE.into());
        }
        if next.nonce.as_deref() != Some(nonce)
            || !next
                .account
                .is_some_and(|a| grant.split('|').any(|g| a.allows(g)))
        {
            return Err(DENIED.into());
        }
    }
    Ok(lock)
}
#[tauri::command]
pub async fn cashier_logout(state: State<'_, AppState>, cashier_nonce: String) -> Result<Status> {
    let _lock = authorize(&state, &cashier_nonce, "").await?;
    let c = state.conn()?;
    clear(&c)?;
    *state.last_receipt.lock().map_err(err)? = None;
    status(&c)
}
#[tauri::command]
pub async fn cashier_list(
    state: State<'_, AppState>,
    cashier_nonce: String,
) -> Result<Vec<Account>> {
    let _lock = authorize(&state, &cashier_nonce, "accounts").await?;
    let d = Device::load(&*state.conn()?)?;
    if d.local() {
        return local_list(&*state.conn()?);
    }
    let s = current(&*state.conn()?)?.ok_or(DENIED)?;
    state
        .http
        .get(format!("{}/api/v1/accounts", d.url))
        .bearer_auth(d.key)
        .header("x-cashier-session", s.token)
        .send()
        .await
        .map_err(err)?
        .error_for_status()
        .map_err(err)?
        .json()
        .await
        .map_err(err)
}
#[tauri::command]
pub async fn cashier_save(
    state: State<'_, AppState>,
    cashier_nonce: String,
    input: SaveAccount,
    version: Option<i64>,
) -> Result<()> {
    let _lock = authorize(&state, &cashier_nonce, "accounts").await?;
    let d = Device::load(&*state.conn()?)?;
    let s = current(&*state.conn()?)?.ok_or(DENIED)?;
    let changed = if d.local() {
        let mut c = state.conn()?;
        save_local(&mut c, input, Some(s.account.id), version)?
    } else {
        d.request(&state, "")?
            .header("x-cashier-session", s.token)
            .header("x-account-policy", ACCOUNT_POLICY_VERSION.to_string())
            .json(&{
                let mut body = serde_json::to_value(&input).map_err(err)?;
                body["version"] = serde_json::json!(version);
                body
            })
            .send()
            .await
            .map_err(err)?
            .error_for_status()
            .map_err(|_| {
                "No se pudo guardar. Revisa el usuario y conserva un administrador activo."
            })?
            .json::<Account>()
            .await
            .map_err(err)?
    };
    let c = state.conn()?;
    if version != Some(changed.version) {
        invalidate_account_cache(&c, &d, changed.id)?;
        if changed.id == s.account.id {
            clear(&c)?;
        }
    }
    Ok(())
}
fn local_review_candidates(c: &Connection) -> Result<Vec<Account>> {
    let mut candidates = Vec::new();
    for account in local_list(c)?.into_iter().filter(Account::review_candidate) {
        let reviewed: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM cashier_audit WHERE target=?1 AND (action LIKE 'policy_2_review_%' OR action='policy_2_created'))",
            [account.id.to_string()], |r| r.get(0),
        ).map_err(err)?;
        if !reviewed {
            candidates.push(account);
        }
    }
    Ok(candidates)
}

#[tauri::command]
pub async fn cashier_review_candidates(
    state: State<'_, AppState>,
    cashier_nonce: String,
) -> Result<Vec<Account>> {
    let _lock = authorize(&state, &cashier_nonce, "admin").await?;
    let (d, session) = {
        let c = state.conn()?;
        let d = Device::load(&c)?;
        if d.local() {
            return local_review_candidates(&c);
        }
        (d, current(&c)?.ok_or(DENIED)?)
    };
    state
        .http
        .get(format!("{}/api/v1/accounts/review", d.url))
        .bearer_auth(d.key)
        .header("x-cashier-session", session.token)
        .header("x-account-policy", ACCOUNT_POLICY_VERSION.to_string())
        .send()
        .await
        .map_err(err)?
        .error_for_status()
        .map_err(err)?
        .json()
        .await
        .map_err(err)
}

fn review_local(c: &mut Connection, input: AccountReview, actor: Uuid) -> Result<()> {
    let tx = c
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(err)?;
    if !local_list(&tx)?
        .iter()
        .any(|a| a.id == actor && a.is_admin())
    {
        return Err(DENIED.into());
    }
    let target = local_review_candidates(&tx)?
        .into_iter()
        .find(|a| a.id == input.id && a.version == input.version)
        .ok_or("La cuenta cambió o ya fue revisada")?;
    if input.standard {
        if !target.standard_candidate() {
            return Err(DENIED.into());
        }
        tx.execute(
            "UPDATE cashier_accounts SET grants=?2, version=version+1 WHERE id=?1",
            params![
                target.id.to_string(),
                serde_json::to_string(ROUTINE_GRANTS).map_err(err)?
            ],
        )
        .map_err(err)?;
    }
    tx.execute(
        "INSERT INTO cashier_audit VALUES(?1,?2,?3,?4,?5)",
        params![
            Utc::now().to_rfc3339(),
            active_store_id(&tx)?,
            actor.to_string(),
            input.audit_action(),
            target.id.to_string()
        ],
    )
    .map_err(err)?;
    tx.commit().map_err(err)
}

#[tauri::command]
pub async fn cashier_review(
    state: State<'_, AppState>,
    cashier_nonce: String,
    input: AccountReview,
) -> Result<()> {
    let _lock = authorize(&state, &cashier_nonce, "admin").await?;
    let (d, s) = {
        let c = state.conn()?;
        (Device::load(&c)?, current(&c)?.ok_or(DENIED)?)
    };
    let changed = input.standard;
    let target = input.id;
    if d.local() {
        review_local(&mut *state.conn()?, input, s.account.id)?;
    } else {
        d.request(&state, "/review")?
            .header("x-cashier-session", s.token)
            .header("x-account-policy", ACCOUNT_POLICY_VERSION.to_string())
            .json(&input)
            .send()
            .await
            .map_err(err)?
            .error_for_status()
            .map_err(err)?;
    }
    if changed {
        let c = state.conn()?;
        invalidate_account_cache(&c, &d, target)?;
        if target == s.account.id {
            clear(&c)?;
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn cashier_list_conflicts(
    state: State<'_, AppState>,
    cashier_nonce: Option<String>,
) -> Result<Vec<PendingConflictDto>> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = authorize(&state, nonce, "accounts").await?;
    let (d, session_opt, mut by_id) = {
        let c = state.conn()?;
        let d = Device::load(&c)?;
        let s = current(&c)?;
        let mut stmt = c
            .prepare("SELECT event_id, reason FROM cashier_conflicts ORDER BY event_id")
            .map_err(err)?;
        let rows = stmt
            .query_map([], |r| {
                let event_id: String = r.get(0)?;
                let reason: String = r.get(1)?;
                Ok(PendingConflictDto {
                    event_id,
                    reason,
                    store_id: None,
                    actor_id: None,
                    event_type: None,
                    occurred_at: None,
                })
            })
            .map_err(err)?;
        let mut map = std::collections::BTreeMap::new();
        for row in rows {
            let item = row.map_err(err)?;
            map.insert(item.event_id.clone(), item);
        }
        (d, s, map)
    };
    if !d.local() {
        let s = session_opt.ok_or(DENIED)?;
        let server_items: Vec<serde_json::Value> = state
            .http
            .get(format!("{}/api/v1/accounts/disputes", d.url))
            .bearer_auth(&d.key)
            .header("x-cashier-session", s.token)
            .send()
            .await
            .map_err(err)?
            .error_for_status()
            .map_err(err)?
            .json()
            .await
            .map_err(err)?;
        for item in server_items {
            let Some(event_id) = item
                .get("event_id")
                .and_then(|v| v.as_str())
                .map(str::to_string)
            else {
                continue;
            };
            let reason = item
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("Requiere conciliación.")
                .to_string();
            let store_id = item
                .get("store_id")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let actor_id = item
                .get("claimed_actor")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let event_type = item
                .get("payload")
                .and_then(|p| p.get("type"))
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let occurred_at = item
                .get("occurred_at")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            by_id.insert(
                event_id.clone(),
                PendingConflictDto {
                    event_id,
                    reason,
                    store_id,
                    actor_id,
                    event_type,
                    occurred_at,
                },
            );
        }
    }
    Ok(by_id.into_values().collect())
}
#[tauri::command]
pub async fn cashier_resolve_conflict(
    state: State<'_, AppState>,
    event_id: String,
    action: String,
    note: Option<String>,
    cashier_nonce: Option<String>,
) -> Result<()> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = authorize(&state, nonce, "accounts").await?;
    if !matches!(action.as_str(), "approve_apply" | "dismiss") {
        return Err("Acción de conciliación inválida.".into());
    }
    let resolution = note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(if action == "approve_apply" {
            "Aprobado desde POS"
        } else {
            "Descartado desde POS"
        })
        .to_string();
    let (d, s) = {
        let c = state.conn()?;
        (Device::load(&c)?, current(&c)?.ok_or(DENIED)?)
    };
    if !d.local() {
        let event_uuid = Uuid::parse_str(event_id.trim())
            .map_err(|_| "ID de conflicto inválido.".to_string())?;
        d.request(&state, "/disputes")?
            .header("x-cashier-session", s.token)
            .json(&serde_json::json!({
                "event_id": event_uuid,
                "resolution": resolution,
                "action": action,
            }))
            .send()
            .await
            .map_err(err)?
            .error_for_status()
            .map_err(err)?;
    }
    let c = state.conn()?;
    c.execute(
        "DELETE FROM cashier_conflicts WHERE event_id = ?1",
        params![event_id.trim()],
    )
    .map_err(err)?;
    let audit_action = if action == "approve_apply" {
        "approve_apply"
    } else {
        "dismiss_dispute"
    };
    let _ = c.execute(
        "INSERT INTO cashier_audit VALUES(?1,?2,?3,?4,?5)",
        params![
            Utc::now().to_rfc3339(),
            active_store_id(&c)?,
            s.account.id.to_string(),
            audit_action,
            event_id.trim()
        ],
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    const MAPPED_GRANTS: &[&str] = &[
        "catalog",
        "prices",
        "adjustments",
        "reports",
        "restock",
        "restock_reset",
        "checkout",
        "history",
        "layaways",
        "exchanges",
        "corte",
        "configuration",
        "accounts",
    ];

    fn make_account(username: &str, grants: &[&str]) -> Account {
        Account {
            id: Uuid::new_v4(),
            username: username.to_string(),
            grants: grants.iter().map(|g| (*g).to_string()).collect(),
            enabled: true,
            version: 1,
        }
    }

    fn make_session(account: Account, expires_at: DateTime<Utc>) -> Session {
        Session {
            account,
            expires_at,
            token: "sess-tok".to_string(),
            event_token: "evt-tok".to_string(),
        }
    }

    #[test]
    fn local_review_requires_full_admin_and_preserves_custom() {
        let state = AppState::open_in_memory().unwrap();
        let mut c = state.conn().unwrap();
        let admin_id = Uuid::new_v4();
        let preset_id = Uuid::new_v4();
        let custom_id = Uuid::new_v4();
        let partial_id = Uuid::new_v4();
        for (id, name, grants, enabled) in [
            (admin_id, "legacy", LEGACY_GRANTS, true),
            (preset_id, "preset", &["layaways", "checkout"][..], true),
            (custom_id, "custom", &["checkout", "layaways"][..], false),
            (partial_id, "partial", &["accounts"][..], true),
        ] {
            c.execute(
                "INSERT INTO cashier_accounts VALUES(?1,?2,?3,?4,?5,1)",
                params![
                    id.to_string(),
                    name,
                    "unchanged",
                    serde_json::to_string(grants).unwrap(),
                    enabled
                ],
            )
            .unwrap();
        }
        assert_eq!(local_review_candidates(&c).unwrap().len(), 3);
        let standard = AccountReview {
            id: preset_id,
            version: 1,
            standard: true,
        };
        assert!(review_local(&mut c, standard.clone(), partial_id).is_err());
        review_local(&mut c, standard.clone(), admin_id).unwrap();
        assert!(review_local(&mut c, standard, admin_id).is_err());
        review_local(
            &mut c,
            AccountReview {
                id: custom_id,
                version: 1,
                standard: false,
            },
            admin_id,
        )
        .unwrap();
        let list = local_list(&c).unwrap();
        let preset = list.iter().find(|a| a.id == preset_id).unwrap();
        assert_eq!(preset.version, 2);
        assert!(ROUTINE_GRANTS.iter().all(|g| preset.allows(g)));
        let custom = list.iter().find(|a| a.id == custom_id).unwrap();
        assert_eq!(custom.version, 1);
        assert!(!custom.enabled);
        assert_eq!(local_review_candidates(&c).unwrap()[0].id, partial_id);
    }

    #[tokio::test]
    async fn nonce_rejects_missing_forged_stale_and_invalidates_on_switch() {
        let state = AppState::open_in_memory().unwrap();
        let d = Device::load(&*state.conn().unwrap()).unwrap();
        assert!(d.local());

        assert!(authorize(&state, "", "").await.is_err());
        assert!(authorize(&state, "missing", "").await.is_err());

        let st_a = activate(
            &*state.conn().unwrap(),
            make_session(
                make_account("cajera_a", &["checkout"]),
                DateTime::<Utc>::MAX_UTC,
            ),
            false,
            &d,
        )
        .unwrap();
        let nonce_a = st_a.nonce.unwrap();

        assert!(authorize(&state, &nonce_a, "checkout").await.is_ok());
        assert!(authorize(&state, "", "checkout").await.is_err());
        assert!(authorize(&state, "forged-nonce", "checkout").await.is_err());

        let st_b = activate(
            &*state.conn().unwrap(),
            make_session(
                make_account("cajera_b", &["history"]),
                DateTime::<Utc>::MAX_UTC,
            ),
            false,
            &d,
        )
        .unwrap();
        let nonce_b = st_b.nonce.unwrap();
        assert_ne!(nonce_a, nonce_b);
        assert!(authorize(&state, &nonce_a, "checkout").await.is_err());
        assert!(authorize(&state, &nonce_a, "history").await.is_err());
        assert!(authorize(&state, &nonce_b, "history").await.is_ok());
        assert!(authorize(&state, &nonce_b, "checkout").await.is_err());
    }

    #[tokio::test]
    async fn lease_expiry_and_clock_rollback_fail_closed_while_local_persists() {
        let state = AppState::open_in_memory().unwrap();
        {
            let conn = state.conn().unwrap();
            let d = Device::load(&conn).unwrap();
            assert!(d.local());
            conn.execute(
                "INSERT OR REPLACE INTO cashier_clock (id, last_seen) VALUES (1, ?1)",
                [Utc::now().timestamp() + 86_400],
            )
            .unwrap();
            let st = local(&conn, make_account("local_admin", GRANTS), &d).unwrap();
            assert!(st.account.is_some());
            assert!(st.expires_at.is_none());
            let nonce = st.nonce.unwrap();
            drop(conn);
            assert!(authorize(&state, &nonce, "accounts").await.is_ok());
        }

        let state_prod = AppState::open_in_memory().unwrap();
        let d_prod = {
            let conn = state_prod.conn().unwrap();
            crate::db::set_setting(&conn, "server_url", "http://127.0.0.1:9").unwrap();
            crate::db::set_setting(&conn, "sync_token", "prod-device-token").unwrap();
            Device::load(&conn).unwrap()
        };
        assert!(!d_prod.local());

        {
            let conn = state_prod.conn().unwrap();
            let expired = Utc::now() - Duration::hours(25);
            let st = activate(
                &conn,
                make_session(make_account("cajera_exp", &["checkout"]), expired),
                true,
                &d_prod,
            )
            .unwrap();
            assert!(st.account.is_none());
            assert!(st.nonce.is_none());
            assert!(current(&conn).unwrap().is_none());
        }

        let rollback_nonce = {
            let conn = state_prod.conn().unwrap();
            let valid = Utc::now() + Duration::hours(24);
            let st = activate(
                &conn,
                make_session(make_account("cajera_clk", &["checkout"]), valid),
                true,
                &d_prod,
            )
            .unwrap();
            let nonce = st.nonce.unwrap();
            conn.execute(
                "INSERT OR REPLACE INTO cashier_clock (id, last_seen) VALUES (1, ?1)",
                [Utc::now().timestamp() + 3_600],
            )
            .unwrap();
            let err = status(&conn).err().unwrap();
            assert_eq!(err, "Revisa la fecha y hora del equipo.");
            assert!(current(&conn).unwrap().is_none());
            nonce
        };
        assert!(authorize(&state_prod, &rollback_nonce, "checkout")
            .await
            .is_err());
    }

    #[test]
    fn cashier_conflicts_list_and_resolve_round_trip() {
        let state = AppState::open_in_memory().unwrap();
        let conn = state.conn().unwrap();
        let ev1 = Uuid::new_v4().to_string();
        let ev2 = Uuid::new_v4().to_string();
        conn.execute(
            "INSERT INTO cashier_conflicts (event_id, reason) VALUES (?1, ?2)",
            params![ev1, "Permiso revocado"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO cashier_conflicts (event_id, reason) VALUES (?1, ?2)",
            params![ev2, "Evento fuera de vigencia"],
        )
        .unwrap();

        assert_eq!(status(&conn).unwrap().conflicts, 2);

        let mut stmt = conn
            .prepare("SELECT event_id, reason FROM cashier_conflicts ORDER BY event_id")
            .unwrap();
        let listed: Vec<(String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(listed.len(), 2);

        conn.execute(
            "DELETE FROM cashier_conflicts WHERE event_id = ?1",
            params![ev1],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO cashier_audit VALUES(?1,?2,?3,?4,?5)",
            params![
                Utc::now().to_rfc3339(),
                active_store_id(&conn).unwrap(),
                Uuid::new_v4().to_string(),
                "dismiss_dispute",
                ev1
            ],
        )
        .unwrap();

        assert_eq!(status(&conn).unwrap().conflicts, 1);
        let remaining: String = conn
            .query_row("SELECT event_id FROM cashier_conflicts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(remaining, ev2);
        let audit_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM cashier_audit WHERE action = 'dismiss_dispute' AND target = ?1",
                params![ev1],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(audit_count, 1);
    }

    #[tokio::test]
    async fn host_and_satellite_grant_parity_across_all_mapped_grants() {
        for role in ["master", "satellite"] {
            let state = AppState::open_in_memory().unwrap();
            let d = {
                let conn = state.conn().unwrap();
                crate::db::set_setting(&conn, "store_role", role).unwrap();
                Device::load(&conn).unwrap()
            };
            assert!(d.local());

            for &grant in MAPPED_GRANTS {
                let st = local(&*state.conn().unwrap(), make_account("u", &[grant]), &d).unwrap();
                let nonce = st.nonce.unwrap();
                assert!(
                    authorize(&state, &nonce, grant).await.is_ok()
                        == !matches!(grant, "accounts" | "configuration"),
                    "role={role} should allow grant={grant}"
                );
                for &other in MAPPED_GRANTS {
                    if other != grant {
                        assert!(
                            authorize(&state, &nonce, other).await.is_err(),
                            "role={role} with grant={grant} should deny {other}"
                        );
                    }
                }
            }
        }
    }
}
