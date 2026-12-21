//! Device-bound cashier leases. Never return password verifiers or replicate session secrets.
use super::AppState;
use crate::{
    auth::{AuthRejection, AuthenticatedStore},
    crypto::sha256_hex,
};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    Json,
};
use chrono::{DateTime, Utc};
use pos_core::accounts::*;
use serde::Deserialize;
use sqlx::{postgres::PgRow, PgPool, Postgres, Row, Transaction};
use uuid::Uuid;
type Result<T> = std::result::Result<T, AuthRejection>;
pub(crate) fn denied() -> AuthRejection {
    AuthRejection {
        status: StatusCode::FORBIDDEN,
        message: "Sesión o permisos insuficientes".into(),
    }
}
fn invalid(msg: impl Into<String>) -> AuthRejection {
    AuthRejection {
        status: StatusCode::BAD_REQUEST,
        message: msg.into(),
    }
}
impl From<sqlx::Error> for AuthRejection {
    fn from(e: sqlx::Error) -> Self {
        if e.as_database_error()
            .is_some_and(|e| e.is_unique_violation())
        {
            return invalid("Usuario duplicado");
        }
        AuthRejection {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: "No se pudo consultar la cuenta".into(),
        }
    }
}
fn account(r: &PgRow) -> Account {
    Account {
        id: r.get("id"),
        username: r.get("username"),
        grants: r.get("grants"),
        enabled: r.get("enabled"),
        version: r.get("version"),
    }
}
fn secret(headers: &HeaderMap) -> Result<&str> {
    headers
        .get("x-cashier-session")
        .and_then(|h| h.to_str().ok())
        .ok_or_else(denied)
}
fn hash(token: &str) -> String {
    sha256_hex(token.as_bytes())
}
fn event_token(token: &str) -> String {
    hash(&format!("sync:{token}"))
}
pub(crate) async fn principal(
    pool: &PgPool,
    store: Uuid,
    headers: &HeaderMap,
    grant: &str,
) -> Result<Account> {
    let row=sqlx::query("SELECT a.* FROM cashier_accounts a JOIN cashier_sessions s ON s.account_id=a.id WHERE s.token_hash=$1 AND s.store_id=$2 AND a.version=s.version AND s.logged_out IS NULL AND s.expires_at>now() AND a.enabled")
 .bind(hash(secret(headers)?)).bind(store).fetch_optional(pool).await?.ok_or_else(denied)?;
    let a = account(&row);
    if !grant.split('|').any(|g| a.allows(g)) {
        return Err(denied());
    }
    Ok(a)
}
pub(crate) async fn audit(
    conn: &mut sqlx::PgConnection,
    actor: Option<Uuid>,
    store: Option<Uuid>,
    action: &str,
    target: Option<Uuid>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO cashier_audit(actor_id,store_id,action,target_id) VALUES($1,$2,$3,$4)",
    )
    .bind(actor)
    .bind(store)
    .bind(action)
    .bind(target)
    .execute(conn)
    .await?;
    Ok(())
}
#[derive(Deserialize)]
pub struct Login {
    username: String,
    password: String,
}
pub async fn login(
    store: AuthenticatedStore,
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<Login>,
) -> Result<Json<Session>> {
    let row =
        sqlx::query("SELECT * FROM cashier_accounts WHERE lower(username)=lower($1) AND enabled")
            .bind(input.username.trim())
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(denied)?;
    let a = account(&row);
    let verifier: String = row.get("password_hash");
    if !tokio::task::spawn_blocking(move || verify_password(&input.password, &verifier))
        .await
        .unwrap_or(false)
    {
        return Err(denied());
    }
    if a.grants
        .iter()
        .any(|g| !LEGACY_GRANTS.contains(&g.as_str()))
    {
        require_policy(&headers)?;
    }
    let token = format!("{}{}", Uuid::new_v4(), Uuid::new_v4());
    let event_token = event_token(&token);
    let mut tx = state.pool.begin().await?;
    let expires_at=sqlx::query_scalar("INSERT INTO cashier_sessions(token_hash,event_key,account_id,store_id,version,expires_at) SELECT $1,$2,id,$4,version,now()+interval '24 hours' FROM cashier_accounts WHERE id=$3 AND version=$5 AND enabled FOR SHARE RETURNING expires_at")
 .bind(hash(&token)).bind(&event_token).bind(a.id).bind(store.store_id).bind(a.version).fetch_optional(&mut *tx).await?.ok_or_else(denied)?;
    // Preserve existing transaction foreign keys using the stable, store-independent actor UUID.
    sqlx::query("INSERT INTO cashiers(id,store_id,username,display_name,pin_hash,role,created_at,updated_at) VALUES($1,$2,$3,$4,'!','cashier',now(),now()) ON CONFLICT(id) DO UPDATE SET display_name=excluded.display_name,updated_at=now()")
 .bind(a.id).bind(store.store_id).bind(a.id.to_string()).bind(&a.username).execute(&mut *tx).await?;
    audit(&mut tx, Some(a.id), Some(store.store_id), "login", None).await?;
    tx.commit().await?;
    Ok(Json(Session {
        account: a,
        token,
        event_token,
        expires_at,
    }))
}
pub async fn refresh(
    store: AuthenticatedStore,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Session>> {
    let token = secret(&headers)?.to_owned();
    let mut tx = state.pool.begin().await?;
    let row=sqlx::query("UPDATE cashier_sessions s SET refreshed_at=now(),expires_at=now()+interval '24 hours' FROM cashier_accounts a WHERE s.account_id=a.id AND s.token_hash=$1 AND s.store_id=$2 AND s.version=a.version AND a.enabled AND s.logged_out IS NULL AND s.expires_at>now() RETURNING a.*,s.expires_at")
 .bind(hash(&token)).bind(store.store_id).fetch_optional(&mut *tx).await?.ok_or_else(denied)?;
    let a = account(&row);
    if a.grants
        .iter()
        .any(|g| !LEGACY_GRANTS.contains(&g.as_str()))
    {
        require_policy(&headers)?;
    }
    tx.commit().await?;
    Ok(Json(Session {
        account: a,
        event_token: event_token(&token),
        token,
        expires_at: row.get("expires_at"),
    }))
}
pub async fn logout(
    store: AuthenticatedStore,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>> {
    let mut tx = state.pool.begin().await?;
    let id=sqlx::query_scalar("UPDATE cashier_sessions SET logged_out=now() WHERE token_hash=$1 AND store_id=$2 AND logged_out IS NULL RETURNING account_id").bind(hash(secret(&headers)?)).bind(store.store_id).fetch_optional(&mut *tx).await?.ok_or_else(denied)?;
    audit(&mut tx, Some(id), Some(store.store_id), "logout", None).await?;
    tx.commit().await?;
    Ok(Json(serde_json::json!({})))
}
pub async fn list(
    store: AuthenticatedStore,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Vec<Account>>> {
    principal(&state.pool, store.store_id, &headers, "accounts").await?;
    Ok(Json(
        sqlx::query("SELECT * FROM cashier_accounts ORDER BY username")
            .fetch_all(&state.pool)
            .await?
            .iter()
            .map(account)
            .collect(),
    ))
}
async fn lock(tx: &mut Transaction<'_, Postgres>) -> Result<()> {
    sqlx::query("LOCK TABLE cashier_accounts IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut **tx)
        .await?;
    Ok(())
}
async fn write(tx: &mut Transaction<'_, Postgres>, input: SaveAccount) -> Result<Account> {
    input.validate().map_err(invalid)?;
    let row = if let Some(id) = input.id {
        let existing = sqlx::query("SELECT * FROM cashier_accounts WHERE id=$1")
            .bind(id)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or_else(|| invalid("Usuario desconocido"))?;
        validate_admin_write(&input.grants, Some(&account(&existing))).map_err(invalid)?;
        let existing_username: String = existing.get("username");
        let existing_hash: String = existing.get("password_hash");
        let existing_grants: Vec<String> = existing.get("grants");
        let existing_enabled: bool = existing.get("enabled");
        let mut old_sorted = existing_grants.clone();
        old_sorted.sort();
        let mut new_sorted = input.grants.clone();
        new_sorted.sort();
        let password_changed = match input.password {
            Some(p) => {
                let hash_for_check = existing_hash.clone();
                let p_check = p.clone();
                let same =
                    tokio::task::spawn_blocking(move || verify_password(&p_check, &hash_for_check))
                        .await
                        .map_err(|_| denied())?;
                if same {
                    None
                } else {
                    Some(
                        tokio::task::spawn_blocking(move || hash_password(&p))
                            .await
                            .map_err(|_| denied())?
                            .map_err(invalid)?,
                    )
                }
            }
            None => None,
        };
        if existing_username == input.username
            && existing_enabled == input.enabled
            && old_sorted == new_sorted
            && password_changed.is_none()
        {
            return Ok(account(&existing));
        }
        sqlx::query("UPDATE cashier_accounts SET username=$2,password_hash=coalesce($3,password_hash),grants=$4,enabled=$5,version=version+1 WHERE id=$1 RETURNING *")
   .bind(id).bind(input.username).bind(password_changed).bind(input.grants).bind(input.enabled).fetch_one(&mut **tx).await?
    } else {
        validate_admin_write(&input.grants, None).map_err(invalid)?;
        let p = input
            .password
            .ok_or_else(|| invalid("La contraseña requiere al menos 8 caracteres"))?;
        let password = tokio::task::spawn_blocking(move || hash_password(&p))
            .await
            .map_err(|_| denied())?
            .map_err(invalid)?;
        sqlx::query("INSERT INTO cashier_accounts(id,username,password_hash,grants,enabled) VALUES($1,$2,$3,$4,$5) RETURNING *")
   .bind(Uuid::new_v4()).bind(input.username).bind(password).bind(input.grants).bind(input.enabled).fetch_one(&mut **tx).await?
    };
    if !sqlx::query("SELECT * FROM cashier_accounts WHERE enabled")
        .fetch_all(&mut **tx)
        .await?
        .iter()
        .map(account)
        .any(|a| a.is_admin())
    {
        return Err(invalid(
            "Se requiere al menos un administrador activo con todos los permisos",
        ));
    }
    Ok(account(&row))
}
#[derive(Deserialize)]
pub struct VersionedSave {
    #[serde(flatten)]
    input: SaveAccount,
    version: Option<i64>,
}
pub async fn save(
    store: AuthenticatedStore,
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<VersionedSave>,
) -> Result<Json<Account>> {
    require_policy(&headers)?;
    let VersionedSave { input, version } = input;
    let mut tx = state.pool.begin().await?;
    lock(&mut tx).await?;
    let actor = principal(&state.pool, store.store_id, &headers, "accounts").await?;
    if let Some(id) = input.id {
        let current =
            sqlx::query_scalar::<_, i64>("SELECT version FROM cashier_accounts WHERE id=$1")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?;
        if current.is_none() || current != version {
            return Err(invalid("La cuenta cambió. Actualiza la lista."));
        }
    }
    let action = if input.id.is_some() {
        "update_account"
    } else {
        "create_account"
    };
    let a = write(&mut tx, input).await?;
    audit(
        &mut tx,
        Some(actor.id),
        Some(store.store_id),
        action,
        Some(a.id),
    )
    .await?;
    if action == "create_account" {
        audit(
            &mut tx,
            Some(actor.id),
            Some(store.store_id),
            "policy_2_created",
            Some(a.id),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(Json(a))
}
fn require_policy(headers: &HeaderMap) -> Result<()> {
    if headers
        .get("x-account-policy")
        .and_then(|h| h.to_str().ok())
        != Some("2")
    {
        return Err(invalid("Actualiza el cliente para administrar cuentas"));
    }
    Ok(())
}
pub async fn review_candidates(
    store: AuthenticatedStore,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Vec<Account>>> {
    require_policy(&headers)?;
    principal(&state.pool, store.store_id, &headers, "admin").await?;
    let rows=sqlx::query("SELECT * FROM cashier_accounts a WHERE NOT EXISTS(SELECT 1 FROM cashier_audit WHERE target_id=a.id AND (action LIKE 'policy_2_review_%' OR action='policy_2_created')) ORDER BY username").fetch_all(&state.pool).await?;
    Ok(Json(
        rows.iter()
            .map(account)
            .filter(Account::review_candidate)
            .collect(),
    ))
}
pub async fn review(
    store: AuthenticatedStore,
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<AccountReview>,
) -> Result<Json<Account>> {
    require_policy(&headers)?;
    let mut tx = state.pool.begin().await?;
    lock(&mut tx).await?;
    let actor = principal(&state.pool, store.store_id, &headers, "admin").await?;
    let row = sqlx::query("SELECT * FROM cashier_accounts WHERE id=$1")
        .bind(input.id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(denied)?;
    let mut target = account(&row);
    let reviewed=sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM cashier_audit WHERE target_id=$1 AND (action LIKE 'policy_2_review_%' OR action='policy_2_created'))").bind(input.id).fetch_one(&mut *tx).await?;
    if reviewed
        || target.version != input.version
        || !target.review_candidate()
        || (input.standard && !target.standard_candidate())
    {
        return Err(invalid("La cuenta cambió o ya fue revisada"));
    }
    if input.standard {
        target = account(
            &sqlx::query(
                "UPDATE cashier_accounts SET grants=$2,version=version+1 WHERE id=$1 RETURNING *",
            )
            .bind(input.id)
            .bind(ROUTINE_GRANTS)
            .fetch_one(&mut *tx)
            .await?,
        );
    }
    audit(
        &mut tx,
        Some(actor.id),
        Some(store.store_id),
        &input.audit_action(),
        Some(target.id),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(target))
}
pub async fn bootstrap(pool: &PgPool, username: String, password: String) -> Result<bool> {
    let mut tx = pool.begin().await?;
    lock(&mut tx).await?;
    if sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM cashier_accounts)")
        .fetch_one(&mut *tx)
        .await?
    {
        return Ok(false);
    }
    let a = write(
        &mut tx,
        SaveAccount {
            id: None,
            username,
            password: Some(password),
            enabled: true,
            grants: GRANTS.iter().map(|g| g.to_string()).collect(),
        },
    )
    .await?;
    audit(&mut tx, None, None, "bootstrap", Some(a.id)).await?;
    tx.commit().await?;
    Ok(true)
}
fn default_dismiss() -> String {
    "dismiss".to_string()
}
#[derive(Deserialize)]
pub struct Resolution {
    pub event_id: Uuid,
    pub resolution: String,
    #[serde(default = "default_dismiss")]
    pub action: String,
}
pub async fn disputes(
    store: AuthenticatedStore,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Vec<serde_json::Value>>> {
    principal(&state.pool, store.store_id, &headers, "accounts").await?;
    Ok(Json(sqlx::query_scalar("SELECT to_jsonb(d) FROM disputed_events d WHERE resolved_at IS NULL ORDER BY received_at").fetch_all(&state.pool).await?))
}
pub async fn resolve(
    store: AuthenticatedStore,
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<Resolution>,
) -> Result<Json<serde_json::Value>> {
    let a = principal(&state.pool, store.store_id, &headers, "accounts").await?;
    if input.resolution.trim().is_empty() {
        return Err(invalid("Describa la conciliación"));
    }
    if !matches!(input.action.as_str(), "approve_apply" | "dismiss") {
        return Err(invalid("Acción de conciliación inválida"));
    }
    let mut tx = state.pool.begin().await?;
    let row=sqlx::query("SELECT store_id, claimed_actor, payload, origin_role, occurred_at, grant_version, received_at FROM disputed_events WHERE event_id=$1 AND resolved_at IS NULL FOR UPDATE")
  .bind(input.event_id).fetch_optional(&mut *tx).await?.ok_or_else(||invalid("Conflicto desconocido o ya resuelto"))?;
    let audit_action = if input.action == "approve_apply" {
        let already_applied =
            sqlx::query_scalar::<_, i64>("SELECT server_seq FROM sync_events WHERE event_id=$1")
                .bind(input.event_id)
                .fetch_optional(&mut *tx)
                .await?
                .is_some();
        if !already_applied {
            let origin_store_id: Uuid = row.get("store_id");
            let claimed_actor: Option<Uuid> = row.get("claimed_actor");
            let grant_version: Option<i64> = row.get("grant_version");
            let payload: serde_json::Value = row.get("payload");
            let stored_role: Option<String> = row.get("origin_role");
            let role_str = match stored_role {
                Some(r) => r,
                None => sqlx::query_scalar::<_, String>("SELECT role FROM stores WHERE id=$1")
                    .bind(origin_store_id)
                    .fetch_optional(&mut *tx)
                    .await?
                    .ok_or_else(|| invalid("Tienda de origen desconocida"))?,
            };
            let origin_role = crate::auth::parse_store_role(&role_str)?;
            let occurred_at: DateTime<Utc> = row
                .get::<Option<DateTime<Utc>>, _>("occurred_at")
                .unwrap_or_else(|| row.get("received_at"));
            let mut event: pos_core::sync::protocol::SyncEvent = serde_json::from_value(payload)
                .map_err(|e| invalid(format!("Evento inválido: {e}")))?;
            if let pos_core::sync::protocol::SyncEvent::LayawayPaymentRecorded(ref mut p) = event {
                if p.amount_cents.0 <= 0 {
                    return Err(invalid("Monto de abono inválido"));
                }
                let l=sqlx::query("SELECT paid_cents, remaining_cents, stock_already_deducted, client_id FROM layaways WHERE id=$1 AND store_id=$2 AND status='open' FOR UPDATE")
     .bind(p.layaway_id).bind(origin_store_id).fetch_optional(&mut *tx).await?.ok_or_else(||invalid("Apartado no disponible o cerrado"))?;
                let remaining: i64 = l.get("remaining_cents");
                let paid: i64 = l.get("paid_cents");
                if p.amount_cents.0 > remaining
                    || p.new_remaining_cents.0 != remaining - p.amount_cents.0
                    || paid.checked_add(p.amount_cents.0) != Some(p.new_paid_cents.0)
                {
                    return Err(invalid("Estado de apartado incompatible con el abono"));
                }
                p.client_id = l.get("client_id");
                p.completed = p.new_remaining_cents.0 == 0;
                p.deduct_stock = p.completed && !l.get::<bool, _>("stock_already_deducted");
                p.delete_client=p.completed && !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM layaways WHERE client_id=$1 AND id<>$2 AND status='open')").bind(p.client_id).bind(p.layaway_id).fetch_one(&mut *tx).await?;
            }
            let auth = claimed_actor.map(|actor_id| EventAuth {
                actor_id,
                version: grant_version.unwrap_or(0),
                token: String::new(),
            });
            let envelope = pos_core::sync::protocol::SyncEnvelope {
                auth,
                event_id: input.event_id,
                origin_store_id,
                origin_role,
                occurred_at,
                event,
            };
            let payload_json =
                serde_json::to_value(&envelope.event).map_err(|e| invalid(e.to_string()))?;
            let inserted_seq:Option<i64>=sqlx::query_scalar(
    "INSERT INTO sync_events(event_id,origin_store_id,origin_role,event_type,payload_json,occurred_at,actor_id,grant_version) VALUES($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT(event_id) DO NOTHING RETURNING server_seq"
   )
    .bind(envelope.event_id)
    .bind(envelope.origin_store_id)
    .bind(&role_str)
    .bind(envelope.event.event_type_name())
    .bind(&payload_json)
    .bind(envelope.occurred_at)
    .bind(claimed_actor)
    .bind(grant_version)
    .fetch_optional(&mut *tx)
    .await?;
            if inserted_seq.is_some() {
                crate::routes::sync::apply_event_projection(&mut tx, &envelope).await?;
            }
        }
        "approve_apply"
    } else {
        "dismiss_dispute"
    };
    let at:DateTime<Utc>=sqlx::query_scalar("UPDATE disputed_events SET resolved_by=$1,resolution=$2,resolved_at=now() WHERE event_id=$3 AND resolved_at IS NULL RETURNING resolved_at").bind(a.id).bind(input.resolution).bind(input.event_id).fetch_one(&mut *tx).await?;
    audit(
        &mut tx,
        Some(a.id),
        Some(store.store_id),
        audit_action,
        Some(input.event_id),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(
        serde_json::json!({"resolved_at":at,"action":audit_action}),
    ))
}
