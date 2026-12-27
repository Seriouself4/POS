use super::*;
use pos_core::crypto::sha256_hex;
use serde_json::json;

const STATE_DIR: &str = r"C:\POS\state";
const DENIED: &str = "No se pudo validar la vinculación. Reintenta o solicita otro código en Blanco.";

#[derive(Serialize)]
pub struct SessionInfo {
    session_id: String,
    blanco: bool,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct Receipt {
    store_id: Uuid,
    store_code: String,
    store_name: String,
    revision: i64,
    digest: String,
}

struct EnrollEnv {
    state_dir: PathBuf,
    #[cfg(test)]
    endpoint_override: Option<String>,
}

impl EnrollEnv {
    fn production() -> Self {
        Self {
            state_dir: PathBuf::from(STATE_DIR),
            #[cfg(test)]
            endpoint_override: None,
        }
    }

    fn blanco_dir(&self) -> PathBuf {
        self.state_dir.join("Blanco")
    }

    async fn post(
        &self,
        secret: Uuid,
        action: &str,
        code: Option<String>,
        receipt: Option<&Receipt>,
    ) -> Result<reqwest::Response> {
        let timeout = std::time::Duration::from_secs(if action == "download" { 300 } else { 15 });
        #[cfg(test)]
        let (url, https_only) = if let Some(url) = &self.endpoint_override {
            (url.clone(), false)
        } else {
            let origin = fs::read_to_string(self.state_dir.join("enrollment-origin.txt")).map_err(
                |_| "Falta el servidor HTTPS de Blanco. Ejecuta la preparación como administrador.",
            )?;
            (endpoint(&origin)?, true)
        };
        #[cfg(not(test))]
        let (url, https_only) = {
            let origin = fs::read_to_string(self.state_dir.join("enrollment-origin.txt")).map_err(
                |_| "Falta el servidor HTTPS de Blanco. Ejecuta la preparación como administrador.",
            )?;
            (endpoint(&origin)?, true)
        };
        let client = reqwest::Client::builder()
            .no_proxy()
            .https_only(https_only)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(timeout)
            .build()
            .map_err(err)?;
        client
            .post(url)
            .json(&json!({
                "secret": secret,
                "action": action,
                "code": code,
                "revision": receipt.map(|r| r.revision),
                "digest": receipt.map(|r| &r.digest)
            }))
            .send()
            .await
            .map_err(|_| DENIED.to_owned())
    }

    async fn request(
        &self,
        secret: Uuid,
        action: &str,
        code: Option<String>,
        receipt: Option<&Receipt>,
    ) -> Result<reqwest::Response> {
        let reply = self.post(secret, action, code, receipt).await?;
        if !reply.status().is_success() {
            return Err(DENIED.into());
        }
        Ok(reply)
    }
}

fn ensure_pairing_table(j: &Connection) -> Result<()> {
    j.execute_batch(
        "CREATE TABLE IF NOT EXISTS pairing(
            id INTEGER PRIMARY KEY CHECK(id=1),
            secret TEXT NOT NULL,
            receipt TEXT,
            pending_activation INTEGER NOT NULL DEFAULT 0
        );",
    )
    .map_err(err)?;
    let has_pending: bool = j
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('pairing') WHERE name='pending_activation')",
            [],
            |r| r.get(0),
        )
        .map_err(err)?;
    if !has_pending {
        j.execute_batch(
            "ALTER TABLE pairing ADD COLUMN pending_activation INTEGER NOT NULL DEFAULT 0;",
        )
        .map_err(err)?;
    }
    Ok(())
}

fn context(state: &AppState) -> Result<(Connection, Uuid)> {
    let j = journal(&state.db_path)?;
    if !matches!(eligible(&*state.conn()?, &j)?.as_str(), "fresh" | "staged") {
        return Err(CLOSED.into());
    }
    ensure_pairing_table(&j)?;
    j.execute(
        "INSERT OR IGNORE INTO pairing(id,secret,receipt,pending_activation) VALUES(1,?1,NULL,0)",
        [Uuid::new_v4().to_string()],
    )
    .map_err(err)?;
    let secret: String = j
        .query_row("SELECT secret FROM pairing WHERE id=1", [], |r| r.get(0))
        .map_err(err)?;
    Ok((j, Uuid::parse_str(&secret).map_err(err)?))
}

fn endpoint(value: &str) -> Result<String> {
    let url = reqwest::Url::parse(value.trim()).map_err(|_| DENIED)?;
    if url.scheme() != "https"
        || !url
            .host_str()
            .is_some_and(|host| host.ends_with(".ts.net"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Se requiere el origen HTTPS privado de Blanco.".into());
    }
    url.join("/api/v1/enroll")
        .map(|url| url.to_string())
        .map_err(err)
}

async fn flush_pending_activation_with(db_path: &Path, env: &EnrollEnv) -> bool {
    if db_path.as_os_str().is_empty() || !sibling(db_path, ".setup").is_file() {
        return false;
    }
    let pending = (|| -> Option<(Uuid, Receipt)> {
        let j = journal(db_path).ok()?;
        let has_table: bool = j
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='pairing')",
                [],
                |r| r.get(0),
            )
            .ok()?;
        if !has_table {
            return None;
        }
        if !matches!(phase(&j).ok()?.as_str(), "installed" | "complete") {
            return None;
        }
        ensure_pairing_table(&j).ok()?;
        let (secret, receipt_json, pending_activation): (String, Option<String>, i64) = j
            .query_row(
                "SELECT secret,receipt,pending_activation FROM pairing WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .ok()??;
        if pending_activation != 1 {
            return None;
        }
        let secret = Uuid::parse_str(&secret).ok()?;
        let receipt = serde_json::from_str::<Receipt>(&receipt_json?).ok()?;
        Some((secret, receipt))
    })();

    let Some((secret, receipt)) = pending else {
        return false;
    };

    let Ok(reply) = env.post(secret, "activate", None, Some(&receipt)).await else {
        return false;
    };
    if reply.status().is_success() || reply.status() == reqwest::StatusCode::CONFLICT {
        if let Ok(j) = journal(db_path) {
            let _ = j.execute(
                "DELETE FROM pairing WHERE id=1 AND secret=?1 AND pending_activation=1",
                [secret.to_string()],
            );
        }
        return true;
    }
    false
}

pub async fn flush_pending_activation(db_path: &Path) {
    let _ = flush_pending_activation_with(db_path, &EnrollEnv::production()).await;
}

async fn session_info_with(state: &AppState, env: &EnrollEnv) -> Result<SessionInfo> {
    flush_pending_activation_with(&state.db_path, env).await;
    let (_, secret) = context(state)?;
    Ok(SessionInfo {
        session_id: sha256_hex(secret.to_string().as_bytes()),
        blanco: env.blanco_dir().join("sha256.txt").is_file(),
    })
}

async fn preview_with(
    state: &AppState,
    env: &EnrollEnv,
    code: Option<String>,
) -> Result<Receipt> {
    let (j, secret) = context(state)?;
    let blanco = env.blanco_dir();
    let receipt = if blanco.join("sha256.txt").is_file() {
        let digest = fs::read_to_string(blanco.join("sha256.txt"))
            .map_err(err)?
            .trim()
            .to_owned();
        let seed = blanco.join("seed.sqlite3");
        if sha256_file_hex(&seed)? != digest {
            return Err("La base local de Blanco no coincide con el comprobante.".into());
        }
        let c = Connection::open_with_flags(seed, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(err)?;
        let current = active_store_id(&c)?;
        let (store_code, store_name) = c
            .query_row(
                "SELECT code,name FROM stores WHERE id=?1 AND role='master' AND is_active=1",
                [&current],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(err)?;
        Receipt {
            store_id: Uuid::parse_str(&current).map_err(err)?,
            store_code,
            store_name,
            revision: 0,
            digest,
        }
    } else {
        drop(j);
        let receipt = env
            .request(secret, "preview", code, None)
            .await?
            .json::<Receipt>()
            .await
            .map_err(|_| DENIED)?;
        let j = journal(&state.db_path)?;
        ensure_pairing_table(&j)?;
        j.execute(
            "UPDATE pairing SET receipt=?1 WHERE id=1",
            [serde_json::to_string(&receipt).map_err(err)?],
        )
        .map_err(err)?;
        return Ok(receipt);
    };
    j.execute(
        "UPDATE pairing SET receipt=?1 WHERE id=1",
        [serde_json::to_string(&receipt).map_err(err)?],
    )
    .map_err(err)?;
    Ok(receipt)
}

async fn confirm_with(state: &AppState, env: &EnrollEnv, receipt: Receipt) -> Result<()> {
    let (j, secret) = context(state)?;
    let expected: String = j
        .query_row("SELECT receipt FROM pairing WHERE id=1", [], |r| r.get(0))
        .map_err(err)?;
    if receipt != serde_json::from_str::<Receipt>(&expected).map_err(err)? {
        return Err(DENIED.into());
    }
    let (bytes, key) = if receipt.revision == 0 {
        (
            fs::read(env.blanco_dir().join("seed.sqlite3")).map_err(err)?,
            None,
        )
    } else {
        drop(j);
        let reply = env
            .request(secret, "download", None, Some(&receipt))
            .await?;
        let token = reply
            .headers()
            .get("x-pos-token")
            .and_then(|v| v.to_str().ok())
            .ok_or(DENIED)?
            .to_owned();
        (
            reply.bytes().await.map_err(|_| DENIED)?.to_vec(),
            Some(token),
        )
    };
    if sha256_hex(&bytes) != receipt.digest {
        return Err("La base no coincide con el comprobante.".into());
    }
    let tmp = prepare_seed(state, bytes)?;
    let (j, _) = context(state)?;
    {
        let c = reopen(&tmp.0)?;
        let id = active_store_id(&c)?;
        if id != receipt.store_id.to_string() {
            return Err(DENIED.into());
        }
        check_store(
            &c,
            &id,
            &receipt.store_code,
            if key.is_some() { "satellite" } else { "master" },
        )?;
        if let Some(token) = &key {
            set_setting(&c, "sync_token", token)?;
        }
        let installation: String = j
            .query_row("SELECT installation_id FROM installation", [], |r| r.get(0))
            .map_err(err)?;
        finalize_seed(state, &j, &c, &installation, "")?;
    }
    if key.is_some() {
        j.execute("UPDATE pairing SET pending_activation=1 WHERE id=1", [])
            .map_err(err)?;
    }
    j.execute("UPDATE installation SET phase='staged',profile=NULL", [])
        .map_err(err)?;
    if let Err(e) = swap(state, &tmp.0, &j) {
        if key.is_some() {
            let _ = j.execute("UPDATE pairing SET pending_activation=0 WHERE id=1", []);
        }
        return Err(e);
    }
    if key.is_some() {
        drop(j);
        let _ = flush_pending_activation_with(&state.db_path, env).await;
    } else {
        j.execute("DELETE FROM pairing", []).map_err(err)?;
    }
    Ok(())
}

async fn authorize_enrollment<'a>(
    state: &'a AppState,
    cashier_nonce: Option<&str>,
) -> Result<tokio::sync::MutexGuard<'a, ()>> {
    let lock = state.gate.lock().await;
    let unbootstrapped_enrollment = {
        let c = state.conn()?;
        cashier::Device::load(&c)?.can_enroll_anonymously(&c, &stage(&c)?)?
    };
    if unbootstrapped_enrollment {
        return Ok(lock);
    }
    drop(lock);
    cashier::authorize(state, cashier_nonce.unwrap_or(""), "admin").await
}

#[tauri::command]
pub async fn enrollment_session(
    state: tauri::State<'_, AppState>,
    cashier_nonce: Option<String>,
) -> Result<SessionInfo> {
    let _guard = authorize_enrollment(&state, cashier_nonce.as_deref()).await?;
    session_info_with(&state, &EnrollEnv::production()).await
}

#[tauri::command]
pub async fn preview_enrollment(
    state: tauri::State<'_, AppState>,
    cashier_nonce: Option<String>,
    code: Option<String>,
) -> Result<Receipt> {
    let _guard = authorize_enrollment(&state, cashier_nonce.as_deref()).await?;
    preview_with(&state, &EnrollEnv::production(), code).await
}

#[tauri::command]
pub async fn confirm_enrollment(
    state: tauri::State<'_, AppState>,
    cashier_nonce: Option<String>,
    receipt: Receipt,
) -> Result<()> {
    let _guard = authorize_enrollment(&state, cashier_nonce.as_deref()).await?;
    confirm_with(&state, &EnrollEnv::production(), receipt).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    struct MockResponse {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    struct MockEnrollServer {
        url: String,
        requests: Arc<Mutex<Vec<serde_json::Value>>>,
        responses: Arc<Mutex<VecDeque<MockResponse>>>,
    }

    impl MockEnrollServer {
        async fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let requests = Arc::new(Mutex::new(Vec::new()));
            let responses = Arc::new(Mutex::new(VecDeque::<MockResponse>::new()));
            let reqs_bg = Arc::clone(&requests);
            let resps_bg = Arc::clone(&responses);

            tokio::spawn(async move {
                loop {
                    let Ok((mut socket, _)) = listener.accept().await else {
                        break;
                    };
                    let reqs = Arc::clone(&reqs_bg);
                    let resps = Arc::clone(&resps_bg);
                    tokio::spawn(async move {
                        let mut buf = Vec::new();
                        let mut chunk = [0u8; 4096];
                        let header_end;
                        loop {
                            let Ok(n) = socket.read(&mut chunk).await else {
                                return;
                            };
                            if n == 0 {
                                return;
                            }
                            buf.extend_from_slice(&chunk[..n]);
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                header_end = pos + 4;
                                break;
                            }
                        }
                        let headers_str = String::from_utf8_lossy(&buf[..header_end]);
                        let content_len: usize = headers_str
                            .lines()
                            .find_map(|line| {
                                let (k, v) = line.split_once(':')?;
                                k.eq_ignore_ascii_case("content-length")
                                    .then(|| v.trim().parse::<usize>().ok())?
                            })
                            .unwrap_or(0);
                        while buf.len() < header_end + content_len {
                            let Ok(n) = socket.read(&mut chunk).await else {
                                return;
                            };
                            if n == 0 {
                                break;
                            }
                            buf.extend_from_slice(&chunk[..n]);
                        }
                        let body = &buf[header_end..header_end + content_len];
                        if let Ok(json_body) = serde_json::from_slice::<serde_json::Value>(body) {
                            reqs.lock().unwrap().push(json_body);
                        }
                        let resp = resps
                            .lock()
                            .unwrap()
                            .pop_front()
                            .unwrap_or(MockResponse {
                                status: 500,
                                headers: vec![],
                                body: vec![],
                            });
                        let reason = match resp.status {
                            200 => "OK",
                            204 => "No Content",
                            409 => "Conflict",
                            503 => "Service Unavailable",
                            _ => "Error",
                        };
                        let mut raw = format!(
                            "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
                            resp.status,
                            reason,
                            resp.body.len()
                        );
                        for (k, v) in resp.headers {
                            raw.push_str(&format!("{k}: {v}\r\n"));
                        }
                        raw.push_str("\r\n");
                        let _ = socket.write_all(raw.as_bytes()).await;
                        let _ = socket.write_all(&resp.body).await;
                    });
                }
            });

            Self {
                url: format!("http://{addr}/api/v1/enroll"),
                requests,
                responses,
            }
        }

        fn push(&self, status: u16, headers: Vec<(&str, &str)>, body: Vec<u8>) {
            self.responses.lock().unwrap().push_back(MockResponse {
                status,
                headers: headers
                    .into_iter()
                    .map(|(k, v)| (k.to_owned(), v.to_owned()))
                    .collect(),
                body,
            });
        }

        fn env(&self, state_dir: &Path) -> EnrollEnv {
            EnrollEnv {
                state_dir: state_dir.to_path_buf(),
                endpoint_override: Some(self.url.clone()),
            }
        }
    }

    fn build_seed(path: &Path, store_id: Uuid, code: &str, name: &str, role: &str) -> Vec<u8> {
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
        set_setting(&c, "server_url", "https://blanco.pos.ts.net").unwrap();
        if role == "master" {
            set_setting(&c, "sync_token", "blanco-master-token").unwrap();
        }
        drop(c);
        fs::read(path).unwrap()
    }

    fn pairing_count(db_path: &Path) -> i64 {
        let j = journal(db_path).unwrap();
        j.query_row("SELECT COUNT(*) FROM pairing", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn enrollment_requires_explicit_private_https() {
        assert_eq!(
            endpoint("https://blanco.pos.ts.net").unwrap(),
            "https://blanco.pos.ts.net/api/v1/enroll"
        );
        for invalid in [
            "http://blanco.pos.ts.net",
            "https://example.com",
            "https://good.ts.net@evil.org",
            "https://a.ts.net/path",
            "https://a.ts.net?redirect=1",
            "https://a.ts.net#frag",
        ] {
            assert!(endpoint(invalid).is_err());
        }
    }

    #[tokio::test]
    async fn blanco_local_verification_and_existing_install_rejection() {
        let tmp = tempfile::tempdir().unwrap();
        let db_path = tmp.path().join("app").join("pos-desktop.sqlite3");
        let state = AppState::open(db_path.clone()).unwrap();
        let state_dir = tmp.path().join("state");
        let blanco_dir = state_dir.join("Blanco");
        fs::create_dir_all(&blanco_dir).unwrap();

        let store_id = Uuid::new_v4();
        let seed_bytes = build_seed(
            &blanco_dir.join("seed.sqlite3"),
            store_id,
            "BLANCO",
            "Sucursal Blanco",
            "master",
        );
        let digest = sha256_hex(&seed_bytes);
        let env = EnrollEnv {
            state_dir: state_dir.clone(),
            endpoint_override: None,
        };

        // Mismatched checksum is rejected.
        fs::write(blanco_dir.join("sha256.txt"), "0".repeat(64)).unwrap();
        let info = session_info_with(&state, &env).await.unwrap();
        assert!(info.blanco);
        assert!(preview_with(&state, &env, None).await.is_err());

        // Matching checksum verifies locally and installs without HTTP.
        fs::write(blanco_dir.join("sha256.txt"), format!("{digest}\n")).unwrap();
        let receipt = preview_with(&state, &env, None).await.unwrap();
        assert_eq!(receipt.revision, 0);
        assert_eq!(receipt.store_id, store_id);
        assert_eq!(receipt.store_code, "BLANCO");
        assert_eq!(receipt.digest, digest);

        confirm_with(&state, &env, receipt.clone()).await.unwrap();
        assert_eq!(stage(&*state.conn().unwrap()).unwrap(), "installed");
        assert_eq!(
            active_store_id(&*state.conn().unwrap()).unwrap(),
            store_id.to_string()
        );
        assert_eq!(pairing_count(&db_path), 0);

        // Existing installation rejects further enrollment with CLOSED.
        assert_eq!(
            session_info_with(&state, &env).await.err().as_deref(),
            Some(CLOSED)
        );
        assert_eq!(
            preview_with(&state, &env, None).await.err().as_deref(),
            Some(CLOSED)
        );
        assert_eq!(
            confirm_with(&state, &env, receipt).await.err().as_deref(),
            Some(CLOSED)
        );
    }

    #[tokio::test]
    async fn crash_before_swap_resumes_same_secret_without_premature_activation() {
        let tmp = tempfile::tempdir().unwrap();
        let db_path = tmp.path().join("app").join("pos-desktop.sqlite3");
        let state_dir = tmp.path().join("state");
        fs::create_dir_all(&state_dir).unwrap();
        let server = MockEnrollServer::start().await;
        let env = server.env(&state_dir);

        let store_id = Uuid::new_v4();
        let seed_bytes = build_seed(
            &tmp.path().join("sat-seed.sqlite3"),
            store_id,
            "SUC2",
            "Sucursal Norte",
            "satellite",
        );
        let receipt = Receipt {
            store_id,
            store_code: "SUC2".into(),
            store_name: "Sucursal Norte".into(),
            revision: 7,
            digest: sha256_hex(&seed_bytes),
        };

        let first_session_id = {
            let state = AppState::open(db_path.clone()).unwrap();
            let info = session_info_with(&state, &env).await.unwrap();
            assert!(!info.blanco);

            server.push(
                200,
                vec![("Content-Type", "application/json")],
                serde_json::to_vec(&receipt).unwrap(),
            );
            let got = preview_with(&state, &env, Some("abcd-1234".into()))
                .await
                .unwrap();
            assert_eq!(got, receipt);

            // Simulate download failure / crash before swap.
            server.push(503, vec![], vec![]);
            assert!(confirm_with(&state, &env, receipt.clone()).await.is_err());
            assert_eq!(stage(&*state.conn().unwrap()).unwrap(), "fresh");

            // Even if pending_activation=1 had been written before a pre-swap crash,
            // flush must NOT activate while installation phase is still fresh/staged.
            let j = journal(&db_path).unwrap();
            j.execute("UPDATE pairing SET pending_activation=1 WHERE id=1", [])
                .unwrap();
            assert!(!flush_pending_activation_with(&db_path, &env).await);
            assert!(server
                .requests
                .lock()
                .unwrap()
                .iter()
                .all(|r| r["action"] != "activate"));
            info.session_id
        };

        // Reopen AppState after crash and resume with the preserved secret.
        let state = AppState::open(db_path.clone()).unwrap();
        let resumed = session_info_with(&state, &env).await.unwrap();
        assert_eq!(resumed.session_id, first_session_id);

        server.push(
            200,
            vec![("Content-Type", "application/json")],
            serde_json::to_vec(&receipt).unwrap(),
        );
        let got = preview_with(&state, &env, None).await.unwrap();
        assert_eq!(got, receipt);

        server.push(
            200,
            vec![("x-pos-token", "sat-token-xyz")],
            seed_bytes.clone(),
        );
        server.push(204, vec![], vec![]);
        confirm_with(&state, &env, receipt).await.unwrap();

        assert_eq!(stage(&*state.conn().unwrap()).unwrap(), "installed");
        assert_eq!(
            get_setting(&*state.conn().unwrap(), "sync_token")
                .unwrap()
                .as_deref(),
            Some("sat-token-xyz")
        );
        assert_eq!(pairing_count(&db_path), 0);
        let reqs = server.requests.lock().unwrap();
        assert_eq!(reqs.last().unwrap()["action"], "activate");
        assert_eq!(reqs[0]["secret"], reqs.last().unwrap()["secret"]);
    }

    #[tokio::test]
    async fn crash_after_swap_retries_pending_activation_for_204_and_409() {
        for retry_status in [204u16, 409u16] {
            let tmp = tempfile::tempdir().unwrap();
            let db_path = tmp.path().join("app").join("pos-desktop.sqlite3");
            let state_dir = tmp.path().join("state");
            fs::create_dir_all(&state_dir).unwrap();
            let server = MockEnrollServer::start().await;
            let env = server.env(&state_dir);

            let state = AppState::open(db_path.clone()).unwrap();
            // Seed a legacy pairing table without pending_activation to verify ALTER TABLE upgrade.
            {
                let j = journal(&db_path).unwrap();
                j.execute_batch(
                    "CREATE TABLE pairing(id INTEGER PRIMARY KEY CHECK(id=1),secret TEXT NOT NULL,receipt TEXT);",
                )
                .unwrap();
            }

            let store_id = Uuid::new_v4();
            let seed_bytes = build_seed(
                &tmp.path().join("sat-seed.sqlite3"),
                store_id,
                "SUC3",
                "Sucursal Sur",
                "satellite",
            );
            let receipt = Receipt {
                store_id,
                store_code: "SUC3".into(),
                store_name: "Sucursal Sur".into(),
                revision: 12,
                digest: sha256_hex(&seed_bytes),
            };

            server.push(
                200,
                vec![("Content-Type", "application/json")],
                serde_json::to_vec(&receipt).unwrap(),
            );
            let got = preview_with(&state, &env, Some("code-99".into()))
                .await
                .unwrap();
            assert_eq!(got, receipt);

            // Download succeeds, swap commits, then initial activate fails with 503.
            server.push(
                200,
                vec![("x-pos-token", "sat-token-retry")],
                seed_bytes,
            );
            server.push(503, vec![], vec![]);
            confirm_with(&state, &env, receipt.clone()).await.unwrap();

            // Swap already succeeded and pending_activation=1 remains persisted for retry.
            assert_eq!(stage(&*state.conn().unwrap()).unwrap(), "installed");
            assert_eq!(
                active_store_id(&*state.conn().unwrap()).unwrap(),
                store_id.to_string()
            );
            assert_eq!(pairing_count(&db_path), 1);
            let pending_flag: i64 = journal(&db_path)
                .unwrap()
                .query_row(
                    "SELECT pending_activation FROM pairing WHERE id=1",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(pending_flag, 1);

            // Retry receives 204 or 409 -> converges and deletes pairing row.
            server.push(retry_status, vec![], vec![]);
            assert!(flush_pending_activation_with(&db_path, &env).await);
            assert_eq!(pairing_count(&db_path), 0);

            // Subsequent flush is a no-op.
            assert!(!flush_pending_activation_with(&db_path, &env).await);
            let reqs = server.requests.lock().unwrap();
            let activate_calls: Vec<_> = reqs.iter().filter(|r| r["action"] == "activate").collect();
            assert_eq!(activate_calls.len(), 2);
            assert_eq!(activate_calls[0]["revision"], 12);
            assert_eq!(activate_calls[1]["digest"], receipt.digest);
        }
    }

    #[tokio::test]
    async fn enrollment_authorization_allows_unbootstrapped_fresh_and_guards_after_account_or_install()
    {
        let tmp = tempfile::tempdir().unwrap();
        let db_path = tmp.path().join("app").join("pos-desktop.sqlite3");
        let state = AppState::open(db_path.clone()).unwrap();
        assert_eq!(stage(&*state.conn().unwrap()).unwrap(), "fresh");

        // Unbootstrapped fresh production DB allows enrollment without a throwaway local admin.
        let initial = cashier::status(&state.conn().unwrap()).unwrap();
        assert!(initial.anonymous_enrollment);
        drop(authorize_enrollment(&state, None).await.unwrap());

        // Once a local account exists, enrollment requires a valid admin nonce.
        {
            let c = state.conn().unwrap();
            c.execute(
                "INSERT INTO cashier_accounts VALUES(?1,'admin','hash',?2,1,1)",
                params![
                    Uuid::new_v4().to_string(),
                    serde_json::to_string(pos_core::accounts::GRANTS).unwrap()
                ],
            )
            .unwrap();
        }
        drop(state);
        for phase in ["fresh", "staged"] {
            journal(&db_path)
                .unwrap()
                .execute("UPDATE installation SET phase=?1", [phase])
                .unwrap();
            let restarted = AppState::open(db_path.clone()).unwrap();
            let status = cashier::status(&restarted.conn().unwrap()).unwrap();
            assert_eq!(status.setup_stage, phase);
            assert!(!status.bootstrap && !status.anonymous_enrollment);
            assert!(status.account.is_none());
            assert!(authorize_enrollment(&restarted, None).await.is_err());
            assert!(authorize_enrollment(&restarted, Some("forged"))
                .await
                .is_err());
        }

        // Installed / complete DBs with zero local accounts also require authorization.
        let state = AppState::open(db_path.clone()).unwrap();
        {
            let c = state.conn().unwrap();
            c.execute("DELETE FROM cashier_accounts", []).unwrap();
            let j = journal(&db_path).unwrap();
            j.execute("UPDATE installation SET phase='installed'", [])
                .unwrap();
        }
        assert!(authorize_enrollment(&state, None).await.is_err());
    }
}
