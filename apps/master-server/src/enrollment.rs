//! Only the loopback listener behind the private HTTPS proxy exposes enrollment.
//! Operators issue grants locally with PostgreSQL access. The displayed session
//! is the hash of a random secret held by the installation journal.
use crate::crypto::{constant_time_eq,sha256_hex,sha256_file};
use axum::{extract::State,http::{HeaderMap,StatusCode},response::{IntoResponse,Response},routing::post,Json,Router};
use sqlx::{PgPool,Row};
use serde::{Serialize,Deserialize};
use uuid::Uuid;
use std::path::Path;

#[derive(Deserialize)]
struct Credential {
    store_id: Uuid,
    store_code: String,
    bearer_token: String,
    #[serde(default)]
    master_api_url: Option<String>,
}

fn token(path:&str,id:Uuid,code:&str,hash:&str)->anyhow::Result<String>{
    let c:Credential=serde_json::from_slice(&std::fs::read(path)?)?;
    anyhow::ensure!(
        c.store_id==id
            && c.store_code==code
            && !c.bearer_token.is_empty()
            && sha256_hex(c.bearer_token.as_bytes())==hash
            && c.master_api_url.as_deref().map_or(true,|u|!u.trim().is_empty()),
        "Credencial de sucursal inválida"
    );
    Ok(c.bearer_token)
}

pub async fn issue(pool:&PgPool,code:&str,session:&str,seed:&Path,credentials:&Path)->anyhow::Result<String>{
    anyhow::ensure!(session.len()==64 && session.bytes().all(|b|b.is_ascii_hexdigit()),"Sesión inválida");
    let digest=sha256_file(seed)?;
    let mut tx=pool.begin().await?;
    let row=sqlx::query("SELECT s.id,s.api_token_hash,l.revision FROM stores s JOIN legacy_cutover l ON l.store_id=s.id
        WHERE s.code=$1 AND s.role='satellite' AND s.is_active AND l.status='reconciled' AND l.revision>0 AND l.seed_sha256=$2
        AND NOT EXISTS(SELECT 1 FROM device_pairing dp WHERE dp.store_id=s.id AND dp.activated) FOR UPDATE OF l")
        .bind(code).bind(&digest).fetch_optional(&mut *tx).await?.ok_or_else(||anyhow::anyhow!("La semilla no coincide con la revisión conciliada pendiente."))?;
    let id:Uuid=row.try_get("id")?;
    let credentials=credentials.canonicalize()?;
    let path=credentials.to_str().ok_or_else(||anyhow::anyhow!("Ruta inválida"))?;
    token(path,id,code,row.try_get("api_token_hash")?)?;
    let secret=Uuid::new_v4().simple().to_string()[..12].to_owned();
    sqlx::query("INSERT INTO device_pairing(store_id,revision,digest,seed_path,credential_path,session_id,code_hash,claimed_at,expires_at)
        VALUES ($1,$2,$3,$4,$5,$6,$7,NULL,now()+interval '15 minutes')
        ON CONFLICT(store_id) DO UPDATE SET revision=excluded.revision,digest=excluded.digest,seed_path=excluded.seed_path,
        credential_path=excluded.credential_path,session_id=excluded.session_id,code_hash=excluded.code_hash,
        claimed_at=NULL,expires_at=excluded.expires_at,failures=0,activated=false")
        .bind(id).bind(row.try_get::<i64,_>("revision")?).bind(digest).bind(seed.canonicalize()?.to_string_lossy().to_string())
        .bind(path).bind(session).bind(sha256_hex(secret.as_bytes())).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(secret)
}

#[derive(Deserialize)]
struct Request {
    secret:Uuid,
    code:Option<String>,
    action:String,
    digest:Option<String>,
    revision:Option<i64>,
}
#[derive(Serialize)]
struct Receipt {
    store_id:Uuid,
    store_code:String,
    store_name:String,
    revision:i64,
    digest:String,
}

pub fn router(pool:PgPool)->Router{
    Router::new().route("/api/v1/enroll",post(enroll)).with_state(pool)
}

async fn enroll(State(pool):State<PgPool>,headers:HeaderMap,Json(req):Json<Request>)->Response{
    let mut response=if headers.get("x-forwarded-proto").and_then(|h|h.to_str().ok())!=Some("https") {
        StatusCode::FORBIDDEN.into_response()
    } else {
        match redeem(&pool,req).await {
            Ok(resp)=>resp,
            Err(_)=>StatusCode::FORBIDDEN.into_response(),
        }
    };
    response.headers_mut().insert("cache-control","no-store".parse().unwrap());
    response
}

async fn redeem(pool:&PgPool,req:Request)->anyhow::Result<Response>{
    let session=sha256_hex(req.secret.to_string().as_bytes());
    let mut tx=pool.begin().await?;
    let row=sqlx::query("SELECT p.*,s.code,s.name,s.api_token_hash FROM device_pairing p JOIN stores s ON s.id=p.store_id
        JOIN legacy_cutover l ON l.store_id=p.store_id AND l.revision=p.revision AND l.seed_sha256=p.digest
        WHERE p.session_id=$1 AND (p.code_hash IS NULL OR p.expires_at>now()) AND p.failures<5 AND s.is_active AND s.role='satellite'
        AND ((l.status='reconciled' AND NOT p.activated) OR (l.status='live' AND p.activated)) FOR UPDATE OF l,p")
        .bind(&session).fetch_one(&mut *tx).await?;
    let receipt=Receipt{store_id:row.try_get("store_id")?,store_code:row.try_get("code")?,store_name:row.try_get("name")?,revision:row.try_get("revision")?,digest:row.try_get("digest")?};
    let activated:bool=row.try_get("activated")?;
    let pending:Option<String>=row.try_get("code_hash")?;
    if let Some(hash)=pending {
        let supplied=sha256_hex(req.code.as_deref().unwrap_or_default().as_bytes());
        if activated || req.action!="preview" || !constant_time_eq(hash.as_bytes(),supplied.as_bytes()){
            sqlx::query("UPDATE device_pairing SET failures=failures+1 WHERE session_id=$1").bind(&session).execute(&mut *tx).await?;
            tx.commit().await?;
            anyhow::bail!("Código inválido");
        }
        sqlx::query("UPDATE device_pairing SET code_hash=NULL,claimed_at=now() WHERE session_id=$1").bind(&session).execute(&mut *tx).await?;
        tx.commit().await?;
        return Ok(Json(receipt).into_response());
    }
    anyhow::ensure!(req.code.is_none(),"Código consumido");
    if activated {
        anyhow::ensure!(
            req.action=="activate" && req.digest.as_ref()==Some(&receipt.digest) && req.revision==Some(receipt.revision),
            "Dispositivo ya activado"
        );
        return Ok(StatusCode::CONFLICT.into_response());
    }
    if req.action=="preview" {return Ok(Json(receipt).into_response())}
    anyhow::ensure!(req.digest.as_ref()==Some(&receipt.digest) && req.revision==Some(receipt.revision),"Revisión inválida");
    match req.action.as_str(){
        "download"=>{
            let bytes=tokio::fs::read(row.try_get::<String,_>("seed_path")?).await?;
            anyhow::ensure!(sha256_hex(&bytes)==receipt.digest,"Semilla inválida");
            let key=token(row.try_get("credential_path")?,receipt.store_id,&receipt.store_code,row.try_get("api_token_hash")?)?;
            Ok(([("x-pos-token",key)],bytes).into_response())
        }
        "activate"=>{
            sqlx::query("UPDATE legacy_cutover SET status='live' WHERE store_id=$1").bind(receipt.store_id).execute(&mut *tx).await?;
            sqlx::query("UPDATE device_pairing SET activated=true WHERE session_id=$1").bind(&session).execute(&mut *tx).await?;
            tx.commit().await?;
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        _=>anyhow::bail!("Acción inválida")
    }
}
