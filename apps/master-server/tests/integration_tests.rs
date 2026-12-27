use std::collections::{HashMap, HashSet};
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::process::Command;

use chrono::{DateTime, Duration, Utc};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use master_server::backup::{restore_backup, verify_backup, BackupConfig, BackupRunResult};
use master_server::routes::admin::{AdminInventoryAdjustResponse, StoreInfo, StoreInventoryRow};
use master_server::routes::reports::CorteSummaryResponseDto;
use master_server::routes::updater::{PlatformRelease, ReleaseManifest, TauriUpdateResponse};
use master_server::routes::{build_router, AppState};
use pos_core::domain::inventory::{
    converge_inventory_deltas, should_apply_price_lww, StoreRole, TEMP_ZERO_STOCK_REASON,
};
use pos_core::money::Money;
use pos_core::reports::{
    ResetRestockQueueResponseDto, RestockQueueResponseDto, SalesGroupBy, SalesReportResponseDto,
};
use pos_core::sync::protocol::{
    MixedPaymentPayload, NextShiftFloatPayload, PriceUpdatePayload, ProductUpsertPayload,
    PullEventsResponse, PushEventStatus, PushEventsRequest, PushEventsResponse,
    SaleCompletedPayload, SaleLinePayload, SyncEnvelope, SyncEvent, SYNC_PROTOCOL_VERSION,
};
use reqwest::StatusCode;
use rusqlite::{params, Connection};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

fn admin_pg_url() -> String {
    std::env::var("TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://postgres@127.0.0.1:55432/postgres".to_string())
}

fn database_url_for(base_url: &str, db_name: &str) -> String {
    if let Some((prefix, _)) = base_url.rsplit_once('/') {
        format!("{prefix}/{db_name}")
    } else {
        format!("{base_url}/{db_name}")
    }
}

struct TestDb {
    admin_url: String,
    db_name: String,
    db_url: String,
    pool: PgPool,
}

impl TestDb {
    async fn create() -> Self {
        let admin_url = admin_pg_url();
        let admin_pool = PgPoolOptions::new()
            .max_connections(2)
            .connect(&admin_url)
            .await
            .expect("connect to admin postgres cluster");

        let db_name = format!("pos_test_{}", Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE \"{db_name}\""))
            .execute(&admin_pool)
            .await
            .expect("create isolated test database");
        admin_pool.close().await;

        let db_url = database_url_for(&admin_url, &db_name);
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .connect(&db_url)
            .await
            .expect("connect to isolated test database");

        pos_core::db::postgres::apply_migrations(&pool)
            .await
            .expect("apply postgres migrations");

        Self {
            admin_url,
            db_name,
            db_url,
            pool,
        }
    }

    async fn drop_db(self) {
        self.pool.close().await;
        drop_database_by_name(&self.admin_url, &self.db_name).await;
    }
}

async fn drop_database_by_name(admin_url: &str, db_name: &str) {
    if let Ok(admin_pool) = PgPoolOptions::new()
        .max_connections(2)
        .connect(admin_url)
        .await
    {
        let _ = sqlx::query(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = $1 AND pid <> pg_backend_pid()",
        )
        .bind(db_name)
        .execute(&admin_pool)
        .await;
        let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS \"{db_name}\""))
            .execute(&admin_pool)
            .await;
        admin_pool.close().await;
    }
}

struct TestServer {
    base_url: String,
    handle: JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn spawn_server(state: AppState) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let addr: SocketAddr = listener.local_addr().expect("local addr");
    let router = build_router(state);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    TestServer {
        base_url: format!("http://{addr}"),
        handle,
    }
}

async fn register_store(
    client: &reqwest::Client,
    base_url: &str,
    admin_token: &str,
    id: Uuid,
    code: &str,
    name: &str,
    role: StoreRole,
    api_token: &str,
) -> StoreInfo {
    let resp = client
        .post(format!("{base_url}/api/v1/admin/stores"))
        .bearer_auth(admin_token)
        .json(&serde_json::json!({
            "id": id,
            "code": code,
            "name": name,
            "role": role,
            "api_token": api_token,
            "is_active": true,
        }))
        .send()
        .await
        .expect("upsert store request");
    assert_eq!(resp.status(), StatusCode::OK);
    resp.json().await.expect("parse StoreInfo")
}

fn init_sqlite_store() -> Connection {
    let conn = Connection::open_in_memory().expect("open sqlite");
    pos_core::db::sqlite::apply_migrations(&conn).expect("apply sqlite migrations");
    conn
}

fn apply_pull_events_to_sqlite(
    conn: &Connection,
    events: &[pos_core::sync::protocol::ServerSyncEvent],
) {
    for server_event in events {
        apply_envelope_to_sqlite(conn, &server_event.envelope);
    }
}

fn apply_envelopes_to_sqlite(conn: &Connection, envelopes: &[SyncEnvelope]) {
    for envelope in envelopes {
        apply_envelope_to_sqlite(conn, envelope);
    }
}

fn apply_envelope_to_sqlite(conn: &Connection, envelope: &SyncEnvelope) {
    match &envelope.event {
        SyncEvent::ProductUpserted(p) => {
            let ts = envelope.occurred_at.to_rfc3339();
            conn.execute(
                "INSERT OR IGNORE INTO stores (id, code, name, role, created_at, updated_at)
                     VALUES (?1, ?1, ?1, 'master', ?2, ?2)",
                params![p.price_updated_by_store_id.to_string(), ts],
            )
            .expect("ensure sqlite store for product");
            conn.execute(
                "INSERT INTO products (
                        id, barcode, sku, name, label_text, cost_cents, price_cents, wholesale_cents,
                        wholesale_min_qty, tracks_inventory, min_stock,
                        price_updated_at, price_updated_by_store_id, is_active,
                        created_at, updated_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?15)
                    ON CONFLICT(id) DO UPDATE SET
                        label_text = excluded.label_text,
                        price_cents = excluded.price_cents,
                        wholesale_cents = excluded.wholesale_cents,
                        price_updated_at = excluded.price_updated_at,
                        price_updated_by_store_id = excluded.price_updated_by_store_id,
                        updated_at = excluded.updated_at",
                params![
                    p.product_id.to_string(),
                    p.barcode,
                    p.sku,
                    p.name,
                    p.label_text,
                    p.cost_cents.0,
                    p.price_cents.0,
                    p.wholesale_cents.0,
                    p.wholesale_min_qty,
                    i32::from(p.tracks_inventory),
                    p.min_stock,
                    p.price_updated_at.to_rfc3339(),
                    p.price_updated_by_store_id.to_string(),
                    i32::from(p.is_active),
                    ts,
                ],
            )
            .expect("upsert sqlite product");
        }
        SyncEvent::PriceUpdated(p) => {
            let changed_at = p.changed_at.to_rfc3339();
            conn.execute(
                "INSERT OR IGNORE INTO stores (id, code, name, role, created_at, updated_at)
                     VALUES (?1, ?1, ?1, 'satellite', ?2, ?2)",
                params![p.changed_by_store_id.to_string(), changed_at],
            )
            .expect("ensure sqlite store for price audit");
            conn.execute(
                "INSERT INTO price_change_audit (
                        id, product_id, old_price_cents, new_price_cents,
                        old_wholesale_cents, new_wholesale_cents,
                        changed_by_store_id, changed_at, event_id
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    Uuid::new_v4().to_string(),
                    p.product_id.to_string(),
                    p.old_price_cents.0,
                    p.new_price_cents.0,
                    p.old_wholesale_cents.0,
                    p.new_wholesale_cents.0,
                    p.changed_by_store_id.to_string(),
                    changed_at,
                    envelope.event_id.to_string(),
                ],
            )
            .expect("insert sqlite price_change_audit");

            let current: Option<(String, Option<String>)> = conn
                    .query_row(
                        "SELECT price_updated_at, price_updated_by_store_id FROM products WHERE id = ?1",
                        params![p.product_id.to_string()],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .ok();
            if let Some((cur_at_raw, cur_store_raw)) = current {
                let cur_at = DateTime::parse_from_rfc3339(&cur_at_raw)
                    .expect("parse sqlite timestamp")
                    .with_timezone(&Utc);
                let cur_store = cur_store_raw
                    .and_then(|s| Uuid::parse_str(&s).ok())
                    .unwrap_or(Uuid::nil());
                if should_apply_price_lww(cur_at, cur_store, p.changed_at, p.changed_by_store_id) {
                    conn.execute(
                        "UPDATE products
                             SET price_cents = ?2, wholesale_cents = ?3,
                                 price_updated_at = ?4, price_updated_by_store_id = ?5
                             WHERE id = ?1",
                        params![
                            p.product_id.to_string(),
                            p.new_price_cents.0,
                            p.new_wholesale_cents.0,
                            p.changed_at.to_rfc3339(),
                            p.changed_by_store_id.to_string(),
                        ],
                    )
                    .expect("update sqlite product price");
                }
            }
        }
        _ => {}
    }
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn base64_decode(input: &str) -> Vec<u8> {
    let val = |c: u8| -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    for chunk in clean.chunks(4) {
        assert_eq!(chunk.len(), 4, "invalid base64 length");
        let a = val(chunk[0]).expect("valid base64 char");
        let b = val(chunk[1]).expect("valid base64 char");
        let c = if chunk[2] == b'=' {
            None
        } else {
            Some(val(chunk[2]).expect("valid base64 char"))
        };
        let d = if chunk[3] == b'=' {
            None
        } else {
            Some(val(chunk[3]).expect("valid base64 char"))
        };
        let n = (a << 18) | (b << 12) | (c.unwrap_or(0) << 6) | d.unwrap_or(0);
        out.push(((n >> 16) & 0xff) as u8);
        if c.is_some() {
            out.push(((n >> 8) & 0xff) as u8);
        }
        if d.is_some() {
            out.push((n & 0xff) as u8);
        }
    }
    out
}

fn generate_age_keypair(dir: &Path) -> (std::path::PathBuf, String) {
    let identity_path = dir.join("age-identity.txt");
    let output = Command::new("age-keygen")
        .arg("-o")
        .arg(&identity_path)
        .output()
        .expect("run age-keygen");
    assert!(
        output.status.success(),
        "age-keygen failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let contents = fs::read_to_string(&identity_path).expect("read age identity");
    let recipient = contents
        .lines()
        .find_map(|line| line.strip_prefix("# public key: "))
        .expect("extract age public key")
        .trim()
        .to_string();
    (identity_path, recipient)
}

#[tokio::test]
async fn bidirectional_price_sync_and_sqlite_projection() {
    let db = TestDb::create().await;
    let admin_token = "admin-secret-token";
    let server = spawn_server(AppState::new(db.pool.clone()).with_admin_token(admin_token)).await;
    let client = reqwest::Client::new();

    let master_id = Uuid::new_v4();
    let sat2_id = Uuid::new_v4();
    let sat3_id = Uuid::new_v4();
    let master_tok = "tok-master-1";
    let sat2_tok = "tok-sat-2";
    let sat3_tok = "tok-sat-3";

    register_store(
        &client,
        &server.base_url,
        admin_token,
        master_id,
        "S01",
        "Master Store",
        StoreRole::Master,
        master_tok,
    )
    .await;
    register_store(
        &client,
        &server.base_url,
        admin_token,
        sat2_id,
        "S02",
        "Satellite 2",
        StoreRole::Satellite,
        sat2_tok,
    )
    .await;
    register_store(
        &client,
        &server.base_url,
        admin_token,
        sat3_id,
        "S03",
        "Satellite 3",
        StoreRole::Satellite,
        sat3_tok,
    )
    .await;

    let sqlite_master = init_sqlite_store();
    let sqlite_sat2 = init_sqlite_store();
    let sqlite_sat3 = init_sqlite_store();

    let admin = enroll(&db.pool, &server.base_url, master_tok).await;
    let satellite = enroll(&db.pool, &server.base_url, sat2_tok).await;
    let product_id = Uuid::new_v4();
    let t0 = Utc::now() - Duration::minutes(10);
    let t1 = Utc::now() - Duration::minutes(2);
    let t_stale = t0 - Duration::minutes(5);

    // Master creates product
    let push_product = PushEventsRequest {
        protocol_version: SYNC_PROTOCOL_VERSION,
        store_id: master_id,
        events: vec![SyncEnvelope {
            auth: None,
            event_id: Uuid::new_v4(),
            origin_store_id: master_id,
            origin_role: StoreRole::Master,
            occurred_at: Utc::now(),
            event: SyncEvent::ProductUpserted(ProductUpsertPayload {
                product_id,
                barcode: "750100000001".to_string(),
                sku: Some("BLUSA-01".to_string()),
                name: "Blusa Floral".to_string(),
                label_text: None,
                department_id: None,
                department_name: None,
                group_id: None,
                size: Some("M".to_string()),
                color: Some("Azul".to_string()),
                cost_cents: Money(6_000),
                price_cents: Money(10_000),
                wholesale_cents: Money(8_000),
                wholesale_min_qty: 3,
                tracks_inventory: true,
                min_stock: 2,
                price_updated_at: t0,
                price_updated_by_store_id: master_id,
                is_active: true,
                origin_type: None,
            }),
        }],
    };
    let resp = client
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth(master_tok)
        .json(&signed(&admin, &push_product))
        .send()
        .await
        .expect("push product");
    assert_eq!(resp.status(), StatusCode::OK);
    let push_res: PushEventsResponse = resp.json().await.unwrap();
    assert_eq!(push_res.results[0].status, PushEventStatus::Accepted);
    apply_envelopes_to_sqlite(&sqlite_master, &push_product.events);

    // Sat2 pulls product and then pushes a bidirectional PriceUpdated
    let sat2_pull: PullEventsResponse = client
        .get(format!(
            "{}/api/v1/sync/pull?since_seq=0&store_id={sat2_id}",
            server.base_url
        ))
        .bearer_auth(sat2_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    apply_pull_events_to_sqlite(&sqlite_sat2, &sat2_pull.events);

    let price_push = PushEventsRequest {
        protocol_version: SYNC_PROTOCOL_VERSION,
        store_id: sat2_id,
        events: vec![SyncEnvelope {
            auth: None,
            event_id: Uuid::new_v4(),
            origin_store_id: sat2_id,
            origin_role: StoreRole::Satellite,
            occurred_at: Utc::now(),
            event: SyncEvent::PriceUpdated(PriceUpdatePayload {
                product_id,
                old_price_cents: Money(10_000),
                new_price_cents: Money(12_500),
                old_wholesale_cents: Money(8_000),
                new_wholesale_cents: Money(10_500),
                changed_by_store_id: sat2_id,
                changed_by_cashier_id: None,
                changed_at: t1,
            }),
        }],
    };
    let resp = client
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth(sat2_tok)
        .json(&signed(&satellite, &price_push))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Also push an older stale price change from Master to verify LWW keeps 12_500
    let stale_push = PushEventsRequest {
        protocol_version: SYNC_PROTOCOL_VERSION,
        store_id: master_id,
        events: vec![SyncEnvelope {
            auth: None,
            event_id: Uuid::new_v4(),
            origin_store_id: master_id,
            origin_role: StoreRole::Master,
            occurred_at: Utc::now(),
            event: SyncEvent::PriceUpdated(PriceUpdatePayload {
                product_id,
                old_price_cents: Money(10_000),
                new_price_cents: Money(9_000),
                old_wholesale_cents: Money(8_000),
                new_wholesale_cents: Money(7_500),
                changed_by_store_id: master_id,
                changed_by_cashier_id: None,
                changed_at: t_stale,
            }),
        }],
    };
    let stale_resp = client
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth(master_tok)
        .json(&signed(&admin, &stale_push))
        .send()
        .await
        .unwrap();
    assert_eq!(stale_resp.status(), StatusCode::OK);
    apply_envelopes_to_sqlite(&sqlite_master, &stale_push.events);

    // Verify PG price_change_audit and LWW product price
    let audit_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM price_change_audit WHERE product_id = $1")
            .bind(product_id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(audit_count, 2);

    let pg_price: i64 = sqlx::query_scalar("SELECT price_cents FROM products WHERE id = $1")
        .bind(product_id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(pg_price, 12_500);

    // Sat3 and Master pull and update their local SQLite databases
    for (tok, conn) in [(sat3_tok, &sqlite_sat3), (master_tok, &sqlite_master)] {
        let pulled: PullEventsResponse = client
            .get(format!("{}/api/v1/sync/pull?since_seq=0", server.base_url))
            .bearer_auth(tok)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        apply_pull_events_to_sqlite(conn, &pulled.events);

        let local_price: i64 = conn
            .query_row(
                "SELECT price_cents FROM products WHERE id = ?1",
                params![product_id.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(local_price, 12_500);

        let local_audit_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM price_change_audit WHERE product_id = ?1",
                params![product_id.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(local_audit_count, 2);
    }

    db.drop_db().await;
}

#[tokio::test]
async fn cashier_inventory_authority_and_convergence() {
    let db = TestDb::create().await;
    let admin_token = "admin-secret-token";
    let server = spawn_server(AppState::new(db.pool.clone()).with_admin_token(admin_token)).await;
    let client = reqwest::Client::new();

    let master_id = Uuid::new_v4();
    let sat2_id = Uuid::new_v4();
    let master_tok = "tok-master-inv";
    let sat2_tok = "tok-sat2-inv";

    register_store(
        &client,
        &server.base_url,
        admin_token,
        master_id,
        "M01",
        "Master",
        StoreRole::Master,
        master_tok,
    )
    .await;
    register_store(
        &client,
        &server.base_url,
        admin_token,
        sat2_id,
        "S02",
        "Sat 2",
        StoreRole::Satellite,
        sat2_tok,
    )
    .await;

    let admin = enroll(&db.pool, &server.base_url, master_tok).await;
    let satellite = enroll(&db.pool, &server.base_url, sat2_tok).await;
    let product_id = Uuid::new_v4();
    let now = Utc::now();
    let prod_req = PushEventsRequest {
        protocol_version: SYNC_PROTOCOL_VERSION,
        store_id: master_id,
        events: vec![SyncEnvelope {
            auth: None,
            event_id: Uuid::new_v4(),
            origin_store_id: master_id,
            origin_role: StoreRole::Master,
            occurred_at: now,
            event: SyncEvent::ProductUpserted(ProductUpsertPayload {
                product_id,
                barcode: "750200000002".to_string(),
                sku: None,
                name: "Pantalon Mezclilla".to_string(),
                label_text: None,
                department_id: None,
                department_name: None,
                group_id: None,
                size: None,
                color: None,
                cost_cents: Money(15_000),
                price_cents: Money(29_900),
                wholesale_cents: Money(25_000),
                wholesale_min_qty: 2,
                tracks_inventory: true,
                min_stock: 1,
                price_updated_at: now,
                price_updated_by_store_id: master_id,
                is_active: true,
                origin_type: None,
            }),
        }],
    };
    let prod_res = client
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth(master_tok)
        .json(&signed(&admin, &prod_req))
        .send()
        .await
        .unwrap();
    assert_eq!(prod_res.status(), StatusCode::OK);

    // 1. Unsigned adjustments are quarantined
    let illegal_push = PushEventsRequest {
        protocol_version: SYNC_PROTOCOL_VERSION,
        store_id: sat2_id,
        events: vec![SyncEnvelope {
            auth: None,
            event_id: Uuid::new_v4(),
            origin_store_id: sat2_id,
            origin_role: StoreRole::Satellite,
            occurred_at: Utc::now(),
            event: SyncEvent::InventoryAdjusted(
                pos_core::sync::protocol::InventoryAdjustedPayload {
                    store_id: sat2_id,
                    product_id,
                    delta: 10,
                    reason: "Intento no autorizado".to_string(),
                    cashier_id: None,
                },
            ),
        }],
    };
    let forbidden_sync = client
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth(sat2_tok)
        .json(&illegal_push)
        .send()
        .await
        .unwrap();
    assert_eq!(
        forbidden_sync
            .json::<PushEventsResponse>()
            .await
            .unwrap()
            .results[0]
            .status,
        PushEventStatus::Quarantined
    );

    // 1b. Unsigned quick additions are also quarantined
    let bad_zero_stock_push = PushEventsRequest {
        protocol_version: SYNC_PROTOCOL_VERSION,
        store_id: sat2_id,
        events: vec![SyncEnvelope {
            auth: None,
            event_id: Uuid::new_v4(),
            origin_store_id: sat2_id,
            origin_role: StoreRole::Satellite,
            occurred_at: Utc::now(),
            event: SyncEvent::InventoryAdjusted(
                pos_core::sync::protocol::InventoryAdjustedPayload {
                    store_id: sat2_id,
                    product_id,
                    delta: 0,
                    reason: TEMP_ZERO_STOCK_REASON.to_string(),
                    cashier_id: None,
                },
            ),
        }],
    };
    let bad_zero_stock_res = client
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth(sat2_tok)
        .json(&bad_zero_stock_push)
        .send()
        .await
        .unwrap();
    assert_eq!(
        bad_zero_stock_res
            .json::<PushEventsResponse>()
            .await
            .unwrap()
            .results[0]
            .status,
        PushEventStatus::Quarantined
    );

    // 1c. Satellite attempting InventoryAdjusted with TEMP_ZERO_STOCK_REASON and +delta -> 200 OK
    // and visible to Master (cross-store inventory_adjusted pull)
    let temp_quick_add_event_id = Uuid::new_v4();
    let temp_quick_add_push = PushEventsRequest {
        protocol_version: SYNC_PROTOCOL_VERSION,
        store_id: sat2_id,
        events: vec![SyncEnvelope {
            auth: None,
            event_id: temp_quick_add_event_id,
            origin_store_id: sat2_id,
            origin_role: StoreRole::Satellite,
            occurred_at: Utc::now(),
            event: SyncEvent::InventoryAdjusted(
                pos_core::sync::protocol::InventoryAdjustedPayload {
                    store_id: sat2_id,
                    product_id,
                    delta: 2,
                    reason: TEMP_ZERO_STOCK_REASON.to_string(),
                    cashier_id: None,
                },
            ),
        }],
    };
    let temp_quick_add_res = client
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth(sat2_tok)
        .json(&signed(&satellite, &temp_quick_add_push))
        .send()
        .await
        .unwrap();
    assert_eq!(temp_quick_add_res.status(), StatusCode::OK);
    let temp_quick_add_body: PushEventsResponse = temp_quick_add_res.json().await.unwrap();
    assert_eq!(
        temp_quick_add_body.results[0].status,
        PushEventStatus::Accepted
    );

    let master_pulled: PullEventsResponse = client
        .get(format!("{}/api/v1/sync/pull?since_seq=0", server.base_url))
        .bearer_auth(master_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        master_pulled
            .events
            .iter()
            .any(|ev| ev.envelope.event_id == temp_quick_add_event_id),
        "Master should receive satellite inventory_adjusted events via pull"
    );

    // 2. Satellite attempting /api/v1/admin/inventory/adjust -> 403 Forbidden
    let forbidden_admin = client
        .post(format!("{}/api/v1/admin/inventory/adjust", server.base_url))
        .bearer_auth(sat2_tok)
        .json(&serde_json::json!({
            "target_store_id": sat2_id,
            "product_id": product_id,
            "delta": 10,
            "reason": "Unauthorized"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(forbidden_admin.status(), StatusCode::FORBIDDEN);

    // 3. Master adjusts Sat2 inventory (+20) -> 200 OK
    let adjust_resp = client
        .post(format!("{}/api/v1/admin/inventory/adjust", server.base_url))
        .bearer_auth(master_tok)
        .header("x-cashier-session", &admin.token)
        .json(&serde_json::json!({
            "target_store_id": sat2_id,
            "product_id": product_id,
            "delta": 20,
            "reason": "Surtido inicial"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(adjust_resp.status(), StatusCode::OK);
    let adj_body: AdminInventoryAdjustResponse = adjust_resp.json().await.unwrap();
    assert!(adj_body.server_seq > 0);

    // Check both /api/v1/admin/inventory/{store_id} and /api/v1/admin/inventory?store_id=...
    let inv_by_path: Vec<StoreInventoryRow> = client
        .get(format!(
            "{}/api/v1/admin/inventory/{sat2_id}",
            server.base_url
        ))
        .bearer_auth(master_tok)
        .header("x-cashier-session", &admin.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(inv_by_path.len(), 1);
    assert_eq!(inv_by_path[0].quantity, 22);

    let inv_by_query: Vec<StoreInventoryRow> = client
        .get(format!(
            "{}/api/v1/admin/inventory?store_id={sat2_id}",
            server.base_url
        ))
        .bearer_auth(master_tok)
        .header("x-cashier-session", &admin.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(inv_by_query[0].quantity, 22);

    // 4. Sat2 records 2 offline sales (-3 and -2) and pushes them, then converges deltas
    let sale1_id = Uuid::new_v4();
    let sale2_id = Uuid::new_v4();
    let offline_sales = PushEventsRequest {
        protocol_version: SYNC_PROTOCOL_VERSION,
        store_id: sat2_id,
        events: vec![
            SyncEnvelope {
                auth: None,
                event_id: sale1_id,
                origin_store_id: sat2_id,
                origin_role: StoreRole::Satellite,
                occurred_at: Utc::now(),
                event: SyncEvent::SaleCompleted(SaleCompletedPayload {
                    ticket_id: Uuid::new_v4(),
                    store_id: sat2_id,
                    ticket_number: "S02-0001".to_string(),
                    cashier_id: None,
                    subtotal_cents: Money(89_700),
                    discount_cents: Money::ZERO,
                    total_cents: Money(89_700),
                    sold_at: Utc::now(),
                    items: vec![SaleLinePayload {
                        product_id,
                        barcode_snapshot: "750200000002".to_string(),
                        product_name_snapshot: "Pantalon Mezclilla".to_string(),
                        quantity: 3,
                        unit_price_cents: Money(29_900),
                        discount_cents: Money::ZERO,
                        line_total_cents: Money(89_700),
                        used_wholesale: false,
                    }],
                    payments: vec![MixedPaymentPayload {
                        payment_method: "cash".to_string(),
                        amount_cents: Money(89_700),
                        tendered_cents: Money(90_000),
                        change_cents: Money(300),
                        reference: None,
                    }],
                    discount_authorized_by: None,
                }),
            },
            SyncEnvelope {
                auth: None,
                event_id: sale2_id,
                origin_store_id: sat2_id,
                origin_role: StoreRole::Satellite,
                occurred_at: Utc::now(),
                event: SyncEvent::SaleCompleted(SaleCompletedPayload {
                    ticket_id: Uuid::new_v4(),
                    store_id: sat2_id,
                    ticket_number: "S02-0002".to_string(),
                    cashier_id: None,
                    subtotal_cents: Money(59_800),
                    discount_cents: Money::ZERO,
                    total_cents: Money(59_800),
                    sold_at: Utc::now(),
                    items: vec![SaleLinePayload {
                        product_id,
                        barcode_snapshot: "750200000002".to_string(),
                        product_name_snapshot: "Pantalon Mezclilla".to_string(),
                        quantity: 2,
                        unit_price_cents: Money(29_900),
                        discount_cents: Money::ZERO,
                        line_total_cents: Money(59_800),
                        used_wholesale: false,
                    }],
                    payments: vec![MixedPaymentPayload {
                        payment_method: "card".to_string(),
                        amount_cents: Money(59_800),
                        tendered_cents: Money(59_800),
                        change_cents: Money::ZERO,
                        reference: Some("AUTH-42".to_string()),
                    }],
                    discount_authorized_by: None,
                }),
            },
        ],
    };
    let sales_res = client
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth(sat2_tok)
        .json(&signed(&satellite, &offline_sales))
        .send()
        .await
        .unwrap();
    assert_eq!(sales_res.status(), StatusCode::OK);

    // Sat2 pulls all events and converges deltas into SQLite using converge_inventory_deltas
    let pulled: PullEventsResponse = client
        .get(format!("{}/api/v1/sync/pull?since_seq=0", server.base_url))
        .bearer_auth(sat2_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let mut movements = Vec::new();
    movements.push((temp_quick_add_event_id, 2));
    for env in pulled
        .events
        .iter()
        .map(|ev| &ev.envelope)
        .chain(offline_sales.events.iter())
    {
        match &env.event {
            SyncEvent::InventoryAdjusted(p)
                if p.store_id == sat2_id && p.product_id == product_id =>
            {
                movements.push((env.event_id, p.delta));
            }
            SyncEvent::SaleCompleted(p) if p.store_id == sat2_id => {
                for item in &p.items {
                    if item.product_id == product_id {
                        movements.push((env.event_id, -item.quantity));
                    }
                }
            }
            _ => {}
        }
    }

    let sqlite_sat2 = init_sqlite_store();
    apply_pull_events_to_sqlite(&sqlite_sat2, &pulled.events);
    let mut seen_ids = HashSet::new();
    let qty_once = converge_inventory_deltas(0, &mut seen_ids, &movements);
    // Replaying the same events again must remain idempotent
    let qty_replayed = converge_inventory_deltas(qty_once, &mut seen_ids, &movements);
    assert_eq!(qty_once, 17);
    assert_eq!(qty_replayed, 17);

    let now = Utc::now().to_rfc3339();
    sqlite_sat2
        .execute(
            "INSERT OR IGNORE INTO stores (id, code, name, role, created_at, updated_at) VALUES (?1, 'S02', 'Sat 2', 'satellite', ?2, ?2)",
            params![sat2_id.to_string(), now],
        )
        .unwrap();
    sqlite_sat2
        .execute(
            "INSERT INTO store_inventory (store_id, product_id, quantity, updated_at) VALUES (?1, ?2, ?3, ?4)",
            params![sat2_id.to_string(), product_id.to_string(), qty_replayed, now],
        )
        .unwrap();

    let sqlite_qty: i64 = sqlite_sat2
        .query_row(
            "SELECT quantity FROM store_inventory WHERE store_id = ?1 AND product_id = ?2",
            params![sat2_id.to_string(), product_id.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(sqlite_qty, 17);

    let master_inv: Vec<StoreInventoryRow> = client
        .get(format!(
            "{}/api/v1/admin/inventory/{sat2_id}",
            server.base_url
        ))
        .bearer_auth(master_tok)
        .header("x-cashier-session", &admin.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(master_inv[0].quantity, 17);

    db.drop_db().await;
}

#[tokio::test]
async fn signed_tauri_updater_endpoints() {
    let db = TestDb::create().await;
    let updater_dir = TempDir::new().expect("create updater tempdir");
    let artifact_name = "pos-desktop_0.2.0_x64-setup.exe";
    let artifact_bytes = b"fake-nsis-installer-payload-v0.2.0";
    fs::write(updater_dir.path().join(artifact_name), artifact_bytes).unwrap();

    let signing_key = SigningKey::from_bytes(&[42u8; 32]);
    let verifying_key: VerifyingKey = signing_key.verifying_key();
    let sig: Signature = signing_key.sign(artifact_bytes);
    let sig_b64 = base64_encode(&sig.to_bytes());
    fs::write(
        updater_dir.path().join(format!("{artifact_name}.sig")),
        &sig_b64,
    )
    .unwrap();

    let mut platforms = HashMap::new();
    platforms.insert(
        "windows-x86_64".to_string(),
        PlatformRelease {
            filename: artifact_name.to_string(),
            signature: None,
            signature_file: Some(format!("{artifact_name}.sig")),
        },
    );
    let release = ReleaseManifest {
        version: "0.2.0".to_string(),
        notes: "Bugfixes & sync improvements".to_string(),
        pub_date: Utc::now(),
        platforms,
    };
    fs::write(
        updater_dir.path().join("releases.json"),
        serde_json::to_vec_pretty(&release).unwrap(),
    )
    .unwrap();

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let addr: SocketAddr = listener.local_addr().expect("local addr");
    let base_url = format!("http://{addr}");
    let state = AppState::new(db.pool.clone())
        .with_updater_dir(updater_dir.path())
        .with_public_base_url(&base_url);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(state)).await;
    });
    let server = TestServer { base_url, handle };
    let client = reqwest::Client::new();

    // Outdated client gets 200 + signed download URL
    let update_resp = client
        .get(format!(
            "{}/api/v1/updates/windows/x86_64/0.1.0",
            server.base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(update_resp.status(), StatusCode::OK);
    let body: TauriUpdateResponse = update_resp.json().await.unwrap();
    assert_eq!(body.version, "0.2.0");
    assert_eq!(
        body.url,
        format!("{}/api/v1/updates/download/{artifact_name}", server.base_url)
    );

    let downloaded = client.get(&body.url).send().await.unwrap();
    assert_eq!(downloaded.status(), StatusCode::OK);
    let downloaded_bytes = downloaded.bytes().await.unwrap();
    assert_eq!(downloaded_bytes.as_ref(), artifact_bytes);

    // Alias route /api/v1/updates/downloads/{filename} also works
    let alias_downloaded = client
        .get(format!(
            "{}/api/v1/updates/downloads/{artifact_name}",
            server.base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(alias_downloaded.status(), StatusCode::OK);

    let sig_bytes = base64_decode(&body.signature);
    let parsed_sig = Signature::from_slice(&sig_bytes).expect("valid ed25519 signature");
    verifying_key
        .verify_strict(downloaded_bytes.as_ref(), &parsed_sig)
        .expect("signature verifies against downloaded payload");

    // Up-to-date client gets 204 No Content
    let up_to_date = client
        .get(format!(
            "{}/api/v1/updates/windows/x86_64/0.2.0",
            server.base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(up_to_date.status(), StatusCode::NO_CONTENT);

    db.drop_db().await;
}

#[tokio::test]
async fn encrypted_backup_verify_rotate_and_restore() {
    let db = TestDb::create().await;
    let tmp = TempDir::new().expect("create backup tempdir");
    let local_dir = tmp.path().join("local");
    let gdrive_dir = tmp.path().join("gdrive");
    fs::create_dir_all(&local_dir).unwrap();
    fs::create_dir_all(&gdrive_dir).unwrap();

    let (identity_path, recipient) = generate_age_keypair(tmp.path());

    // Seed expired 30+ day old files in both local and gdrive dirs
    for dir in [&local_dir, &gdrive_dir] {
        fs::write(dir.join("pos_master_20200101T000000Z.dump.zst.age"), b"old").unwrap();
        fs::write(
            dir.join("pos_master_20200101T000000Z.dump.zst.age.sha256"),
            b"old",
        )
        .unwrap();
        fs::write(dir.join("pos_master_20200101T000000Z.manifest.json"), b"{}").unwrap();
    }

    let admin_token = "backup-admin-secret";
    let backup_config = BackupConfig {
        database_url: db.db_url.clone(),
        local_dir: local_dir.clone(),
        gdrive_dir: Some(gdrive_dir.clone()),
        age_recipient: recipient,
        retention_days: 30,
        prefix: "pos_master".to_string(),
    };

    let server = spawn_server(
        AppState::new(db.pool.clone())
            .with_admin_token(admin_token)
            .with_backup_config(backup_config),
    )
    .await;
    let client = reqwest::Client::new();

    // Seed data into source DB
    let master_id = Uuid::new_v4();
    let sat2_id = Uuid::new_v4();
    register_store(
        &client,
        &server.base_url,
        admin_token,
        master_id,
        "S01",
        "Master",
        StoreRole::Master,
        "tok-m",
    )
    .await;
    register_store(
        &client,
        &server.base_url,
        admin_token,
        sat2_id,
        "S02",
        "Sat 2",
        StoreRole::Satellite,
        "tok-s2",
    )
    .await;

    let admin = enroll(&db.pool, &server.base_url, "tok-m").await;
    let product_id = Uuid::new_v4();
    let now = Utc::now();
    client
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth("tok-m")
        .json(&signed(
            &admin,
            &PushEventsRequest {
                protocol_version: SYNC_PROTOCOL_VERSION,
                store_id: master_id,
                events: vec![SyncEnvelope {
                    auth: None,
                    event_id: Uuid::new_v4(),
                    origin_store_id: master_id,
                    origin_role: StoreRole::Master,
                    occurred_at: now,
                    event: SyncEvent::ProductUpserted(ProductUpsertPayload {
                        product_id,
                        barcode: "750300000003".to_string(),
                        sku: Some("VEST-03".to_string()),
                        name: "Vestido Largo".to_string(),
                        label_text: None,
                        department_id: None,
                        department_name: None,
                        group_id: None,
                        size: None,
                        color: None,
                        cost_cents: Money(20_000),
                        price_cents: Money(45_000),
                        wholesale_cents: Money(38_000),
                        wholesale_min_qty: 2,
                        tracks_inventory: true,
                        min_stock: 1,
                        price_updated_at: now,
                        price_updated_by_store_id: master_id,
                        is_active: true,
                        origin_type: None,
                    }),
                }],
            },
        ))
        .send()
        .await
        .unwrap();

    client
        .post(format!("{}/api/v1/admin/inventory/adjust", server.base_url))
        .bearer_auth("tok-m")
        .header("x-cashier-session", &admin.token)
        .json(&serde_json::json!({
            "target_store_id": sat2_id,
            "product_id": product_id,
            "delta": 12,
            "reason": "Stock inicial"
        }))
        .send()
        .await
        .unwrap();

    // Trigger backup via /api/v1/admin/backup/run alias
    let backup_resp = client
        .post(format!("{}/api/v1/admin/backup/run", server.base_url))
        .bearer_auth(admin_token)
        .send()
        .await
        .unwrap();
    assert_eq!(backup_resp.status(), StatusCode::OK);
    let run_res: BackupRunResult = backup_resp.json().await.unwrap();

    assert!(run_res.archive_path.exists());
    assert!(run_res.sha256_path.exists());
    assert!(run_res.manifest_path.exists());
    let gdrive_archive = run_res.gdrive_archive_path.clone().expect("gdrive copy");
    assert!(gdrive_archive.exists());
    assert!(gdrive_dir
        .join(format!("{}.sha256", run_res.manifest.archive_filename))
        .exists());
    assert!(gdrive_dir
        .join(run_res.manifest_path.file_name().unwrap())
        .exists());

    // Old 2020 artifacts must be rotated out of both local and gdrive directories
    assert_eq!(run_res.pruned_files, 6);
    assert!(!local_dir
        .join("pos_master_20200101T000000Z.dump.zst.age")
        .exists());
    assert!(!gdrive_dir
        .join("pos_master_20200101T000000Z.dump.zst.age")
        .exists());

    // Verify backup checksum, manifest, age decryption, and zstd integrity
    let verified_sha = verify_backup(
        &run_res.archive_path,
        Some(&run_res.sha256_path),
        Some(&run_res.manifest_path),
        Some(&identity_path),
    )
    .expect("verify backup");
    assert_eq!(verified_sha, run_res.manifest.sha256);

    // Restore into a fresh empty PostgreSQL database and check row-count parity
    let restore_db_name = format!("pos_restore_{}", Uuid::new_v4().simple());
    let admin_pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&db.admin_url)
        .await
        .unwrap();
    sqlx::query(&format!("CREATE DATABASE \"{restore_db_name}\""))
        .execute(&admin_pool)
        .await
        .unwrap();
    admin_pool.close().await;

    let restore_db_url = database_url_for(&db.admin_url, &restore_db_name);
    restore_backup(&run_res.archive_path, &identity_path, &restore_db_url)
        .expect("restore backup into fresh DB");

    let restored_pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&restore_db_url)
        .await
        .unwrap();

    for table in ["stores", "products", "store_inventory", "sync_events"] {
        let src_count: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
            .fetch_one(&db.pool)
            .await
            .unwrap();
        let dst_count: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
            .fetch_one(&restored_pool)
            .await
            .unwrap();
        assert_eq!(
            src_count, dst_count,
            "row-count parity mismatch for {table}"
        );
        assert!(dst_count > 0, "expected non-zero rows in {table}");
    }

    restored_pool.close().await;
    drop_database_by_name(&db.admin_url, &restore_db_name).await;
    db.drop_db().await;
}

#[tokio::test]
async fn test_admin_reports_rejects_satellite_token() {
    let db = TestDb::create().await;
    let admin_token = "master-admin-secret";
    let state = AppState::new(db.pool.clone()).with_admin_token(admin_token);
    let server = spawn_server(state).await;
    let client = reqwest::Client::new();

    let sat_store_id = Uuid::new_v4();
    let sat_token = "satellite-store-token";
    register_store(
        &client,
        &server.base_url,
        admin_token,
        sat_store_id,
        "SUC1",
        "Sucursal Centro",
        StoreRole::Satellite,
        sat_token,
    )
    .await;

    let start = "2026-12-01T00:00:00Z";
    let end = "2026-12-31T00:00:00Z";

    let sales_resp = client
        .get(format!(
            "{}/api/v1/admin/reports/sales?start_utc={start}&end_utc={end}&group_by=category",
            server.base_url
        ))
        .bearer_auth(sat_token)
        .send()
        .await
        .unwrap();
    assert_eq!(sales_resp.status(), StatusCode::FORBIDDEN);

    let queue_resp = client
        .get(format!(
            "{}/api/v1/admin/reports/restock-queue?store_id={sat_store_id}&today_start_utc={start}",
            server.base_url
        ))
        .bearer_auth(sat_token)
        .send()
        .await
        .unwrap();
    assert_eq!(queue_resp.status(), StatusCode::FORBIDDEN);

    let reset_resp = client
        .post(format!(
            "{}/api/v1/admin/reports/restock-queue/reset",
            server.base_url
        ))
        .bearer_auth(sat_token)
        .json(&serde_json::json!({
            "storeId": sat_store_id,
            "cutoffUtc": end,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(reset_resp.status(), StatusCode::FORBIDDEN);

    db.drop_db().await;
}

async fn insert_test_department(pool: &PgPool, id: Uuid, name: &str, ts: DateTime<Utc>) {
    sqlx::query("INSERT INTO departments (id, name, updated_at) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(name)
        .bind(ts)
        .execute(pool)
        .await
        .unwrap();
}

#[allow(clippy::too_many_arguments)]
async fn insert_test_product(
    pool: &PgPool,
    id: Uuid,
    barcode: &str,
    sku: &str,
    name: &str,
    department_id: Option<Uuid>,
    color: Option<&str>,
    size: Option<&str>,
    price_cents: i64,
    store_id: Uuid,
    ts: DateTime<Utc>,
) {
    sqlx::query(
        "INSERT INTO products (
            id, barcode, sku, name, department_id, color, size,
            cost_cents, price_cents, wholesale_cents, wholesale_min_qty,
            tracks_inventory, min_stock, price_updated_at, price_updated_by_store_id, is_active
         ) VALUES ($1, $2, $3, $4, $5, $6, $7, 0, $8, $8, 1, TRUE, 0, $9, $10, TRUE)",
    )
    .bind(id)
    .bind(barcode)
    .bind(sku)
    .bind(name)
    .bind(department_id)
    .bind(color)
    .bind(size)
    .bind(price_cents)
    .bind(ts)
    .bind(store_id)
    .execute(pool)
    .await
    .unwrap();
}

#[allow(clippy::too_many_arguments)]
async fn insert_test_ticket(
    pool: &PgPool,
    ticket_id: Uuid,
    store_id: Uuid,
    ticket_number: &str,
    status: &str,
    is_readonly_archive: bool,
    sold_at: DateTime<Utc>,
    items: &[(Uuid, &str, &str, i64, i64)],
) {
    let total_cents: i64 = items.iter().map(|i| i.3 * i.4).sum();
    sqlx::query(
        "INSERT INTO sales_tickets (
            id, store_id, ticket_number, subtotal_cents, discount_cents, total_cents,
            status, is_readonly_archive, sold_at
         ) VALUES ($1, $2, $3, $4, 0, $4, $5, $6, $7)",
    )
    .bind(ticket_id)
    .bind(store_id)
    .bind(ticket_number)
    .bind(total_cents)
    .bind(status)
    .bind(is_readonly_archive)
    .bind(sold_at)
    .execute(pool)
    .await
    .unwrap();

    for (product_id, barcode, name, qty, unit_price_cents) in items {
        sqlx::query(
            "INSERT INTO sales_ticket_items (
                id, ticket_id, product_id, barcode_snapshot, product_name_snapshot,
                quantity, unit_price_cents, discount_cents, line_total_cents, used_wholesale
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, 0, $8, FALSE)",
        )
        .bind(Uuid::new_v4())
        .bind(ticket_id)
        .bind(product_id)
        .bind(barcode)
        .bind(name)
        .bind(qty)
        .bind(unit_price_cents)
        .bind(qty * unit_price_cents)
        .execute(pool)
        .await
        .unwrap();
    }
}

#[allow(clippy::too_many_arguments)]
async fn insert_test_layaway(
    pool: &PgPool,
    layaway_id: Uuid,
    store_id: Uuid,
    status: &str,
    opened_at: DateTime<Utc>,
    paid_at: Option<DateTime<Utc>>,
    items: &[(Uuid, &str, &str, i64, i64)],
) {
    let total_cents: i64 = items.iter().map(|i| i.3 * i.4).sum();
    let (paid_cents, remaining_cents) = if status == "paid" {
        (total_cents, 0)
    } else {
        (0, total_cents)
    };
    sqlx::query(
        "INSERT INTO layaways (
            id, store_id, client_name_snapshot, status, total_cents, paid_cents,
            remaining_cents, opened_at, paid_at
         ) VALUES ($1, $2, 'Cliente Prueba', $3, $4, $5, $6, $7, $8)",
    )
    .bind(layaway_id)
    .bind(store_id)
    .bind(status)
    .bind(total_cents)
    .bind(paid_cents)
    .bind(remaining_cents)
    .bind(opened_at)
    .bind(paid_at)
    .execute(pool)
    .await
    .unwrap();

    for (product_id, barcode, name, qty, unit_price_cents) in items {
        sqlx::query(
            "INSERT INTO layaway_items (
                id, layaway_id, product_id, barcode_snapshot, product_name_snapshot,
                quantity, unit_price_cents, line_total_cents
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(Uuid::new_v4())
        .bind(layaway_id)
        .bind(product_id)
        .bind(barcode)
        .bind(name)
        .bind(qty)
        .bind(unit_price_cents)
        .bind(qty * unit_price_cents)
        .execute(pool)
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn test_admin_sales_report_periods_net_math_and_groupings() {
    let db = TestDb::create().await;
    let admin_token = "master-admin-secret";
    let state = AppState::new(db.pool.clone()).with_admin_token(admin_token);
    let server = spawn_server(state).await;
    let client = reqwest::Client::new();

    let master_id = Uuid::new_v4();
    let sat_id = Uuid::new_v4();
    register_store(
        &client,
        &server.base_url,
        admin_token,
        master_id,
        "MTR",
        "Matriz",
        StoreRole::Master,
        "mtr-token",
    )
    .await;
    register_store(
        &client,
        &server.base_url,
        admin_token,
        sat_id,
        "SUC2",
        "Sucursal Norte",
        StoreRole::Satellite,
        "sat-token",
    )
    .await;

    let t_2025_april = DateTime::parse_from_rfc3339("2025-04-15T16:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let t_2026_dec_10 = DateTime::parse_from_rfc3339("2026-12-10T14:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let t_2026_dec_14 = DateTime::parse_from_rfc3339("2026-12-14T15:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let t_2026_dec_15 = DateTime::parse_from_rfc3339("2026-12-15T18:00:00Z")
        .unwrap()
        .with_timezone(&Utc);

    let dept_cab = Uuid::new_v4();
    let dept_dam = Uuid::new_v4();
    insert_test_department(&db.pool, dept_cab, "Caballeros", t_2026_dec_10).await;
    insert_test_department(&db.pool, dept_dam, "Damas", t_2026_dec_10).await;

    // Structured product (size = "32") + legacy blank-size product ("Jeans Clásico - 30", size = None) + Damas product
    let prod_jeans_32 = Uuid::new_v4();
    let prod_jeans_30_legacy = Uuid::new_v4();
    let prod_blusa_ch = Uuid::new_v4();

    insert_test_product(
        &db.pool,
        prod_jeans_32,
        "7501001",
        "SKU-J32",
        "Jeans Clásico",
        Some(dept_cab),
        Some("Azul"),
        Some("32"),
        50_000,
        master_id,
        t_2025_april,
    )
    .await;
    insert_test_product(
        &db.pool,
        prod_jeans_30_legacy,
        "7501002",
        "SKU-J30",
        "Jeans Clásico - 30",
        Some(dept_cab),
        Some("Azul"),
        None,
        50_000,
        master_id,
        t_2025_april,
    )
    .await;
    insert_test_product(
        &db.pool,
        prod_blusa_ch,
        "7502001",
        "SKU-BL1",
        "Blusa Floral CH",
        Some(dept_dam),
        Some("Rojo"),
        None,
        30_000,
        master_id,
        t_2025_april,
    )
    .await;

    // 1. Prior-year April 2025 archive ticket at Matriz: 4x Jeans 32 ($200,000 cents)
    insert_test_ticket(
        &db.pool,
        Uuid::new_v4(),
        master_id,
        "ARC-2025-1",
        "completed",
        true,
        t_2025_april,
        &[(prod_jeans_32, "7501001", "Jeans Clásico", 4, 50_000)],
    )
    .await;

    // 2. Dec 10, 2026 at Matriz: 2x Jeans 30 legacy ($100,000) + voided ticket (must be excluded)
    insert_test_ticket(
        &db.pool,
        Uuid::new_v4(),
        master_id,
        "M-100",
        "completed",
        false,
        t_2026_dec_10,
        &[(
            prod_jeans_30_legacy,
            "7501002",
            "Jeans Clásico - 30",
            2,
            50_000,
        )],
    )
    .await;
    insert_test_ticket(
        &db.pool,
        Uuid::new_v4(),
        master_id,
        "M-VOID",
        "voided",
        false,
        t_2026_dec_10,
        &[(prod_blusa_ch, "7502001", "Blusa Floral CH", 10, 30_000)],
    )
    .await;

    // 3. Dec 14, 2026 at Sucursal Norte: Paid layaway (2x Blusa = $60,000), plus Open and Cancelled (must be excluded)
    insert_test_layaway(
        &db.pool,
        Uuid::new_v4(),
        sat_id,
        "paid",
        t_2026_dec_10,
        Some(t_2026_dec_14),
        &[(prod_blusa_ch, "7502001", "Blusa Floral CH", 2, 30_000)],
    )
    .await;
    insert_test_layaway(
        &db.pool,
        Uuid::new_v4(),
        sat_id,
        "open",
        t_2026_dec_14,
        None,
        &[(prod_blusa_ch, "7502001", "Blusa Floral CH", 5, 30_000)],
    )
    .await;
    insert_test_layaway(
        &db.pool,
        Uuid::new_v4(),
        sat_id,
        "cancelled",
        t_2026_dec_14,
        None,
        &[(prod_blusa_ch, "7502001", "Blusa Floral CH", 3, 30_000)],
    )
    .await;

    // 4. Dec 15, 2026 at Matriz:
    //    - Live sale: 3x Jeans 32 ($150,000)
    //    - Exchange WITH new_ticket_id (ticket has 1x Jeans 32 ($50,000) + exchange_out -1): must NOT double-count Jeans 32; returns 1x Blusa (-$30,000)
    //    - Exchange WITHOUT new_ticket_id: returns 1x Jeans 30 (-$50,000), gives out 1x Blusa (+$30,000) via exchange_out
    insert_test_ticket(
        &db.pool,
        Uuid::new_v4(),
        master_id,
        "M-200",
        "completed",
        false,
        t_2026_dec_15,
        &[(prod_jeans_32, "7501001", "Jeans Clásico", 3, 50_000)],
    )
    .await;

    let ex1_new_ticket_id = Uuid::new_v4();
    insert_test_ticket(
        &db.pool,
        ex1_new_ticket_id,
        master_id,
        "M-201-EX",
        "completed",
        false,
        t_2026_dec_15,
        &[(prod_jeans_32, "7501001", "Jeans Clásico", 1, 50_000)],
    )
    .await;
    let ex1_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO exchanges (
            id, store_id, new_ticket_id, returned_total_cents, replacement_total_cents,
            settlement_type, difference_cents, created_at
         ) VALUES ($1, $2, $3, 30000, 50000, 'charge_diff', 20000, $4)",
    )
    .bind(ex1_id)
    .bind(master_id)
    .bind(ex1_new_ticket_id)
    .bind(t_2026_dec_15)
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO exchange_returned_items (
            id, exchange_id, product_id, barcode_snapshot, product_name_snapshot,
            quantity, unit_price_cents, line_total_cents
         ) VALUES ($1, $2, $3, '7502001', 'Blusa Floral CH', 1, 30000, 30000)",
    )
    .bind(Uuid::new_v4())
    .bind(ex1_id)
    .bind(prod_blusa_ch)
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO inventory_movements (
            id, event_id, store_id, product_id, delta, reason, reference_id,
            authorized_by_store_id, created_at
         ) VALUES ($1, $2, $3, $4, -1, 'exchange_out', $5, $3, $6)",
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(master_id)
    .bind(prod_jeans_32)
    .bind(ex1_id)
    .bind(t_2026_dec_15)
    .execute(&db.pool)
    .await
    .unwrap();

    let ex2_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO exchanges (
            id, store_id, new_ticket_id, returned_total_cents, replacement_total_cents,
            settlement_type, difference_cents, created_at
         ) VALUES ($1, $2, NULL, 50000, 30000, 'even_waived_credit', 0, $3)",
    )
    .bind(ex2_id)
    .bind(master_id)
    .bind(t_2026_dec_15 + chrono::Duration::days(7))
    .execute(&db.pool)
    .await
    .unwrap();
    // A later upload must not move either side of the exchange to the following week.
    sqlx::query(
        "INSERT INTO sync_events
         (event_id,origin_store_id,origin_role,event_type,payload_json,occurred_at)
         VALUES ($1,$2,'master','exchange_completed',$3,$4)",
    )
    .bind(Uuid::new_v4())
    .bind(master_id)
    .bind(serde_json::json!({"type": "exchange_completed", "data": {"exchange_id": ex2_id}}))
    .bind(t_2026_dec_15)
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO exchange_returned_items (
            id, exchange_id, product_id, barcode_snapshot, product_name_snapshot,
            quantity, unit_price_cents, line_total_cents
         ) VALUES ($1, $2, $3, '7501002', 'Jeans Clásico - 30', 1, 50000, 50000)",
    )
    .bind(Uuid::new_v4())
    .bind(ex2_id)
    .bind(prod_jeans_30_legacy)
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO inventory_movements (
            id, event_id, store_id, product_id, delta, reason, reference_id,
            authorized_by_store_id, created_at
         ) VALUES ($1, $2, $3, $4, -1, 'exchange_out', $5, $3, $6)",
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(master_id)
    .bind(prod_blusa_ch)
    .bind(ex2_id)
    .bind(t_2026_dec_15)
    .execute(&db.pool)
    .await
    .unwrap();

    let admin = enroll(&db.pool, &server.base_url, "mtr-token").await;
    // Validation checks: 400 on end_utc <= start_utc, 404 on unknown store_id
    let bad_range = client
        .get(format!(
            "{}/api/v1/admin/reports/sales?start_utc=2026-12-15T00:00:00Z&end_utc=2026-12-15T00:00:00Z&group_by=category",
            server.base_url
        ))
        .bearer_auth("mtr-token").header("x-cashier-session",&admin.token)
        .send()
        .await
        .unwrap();
    assert_eq!(bad_range.status(), StatusCode::BAD_REQUEST);

    let unknown_store = client
        .get(format!(
            "{}/api/v1/admin/reports/sales?start_utc=2026-12-15T00:00:00Z&end_utc=2026-12-16T00:00:00Z&store_id={}&group_by=category",
            server.base_url,
            Uuid::new_v4()
        ))
        .bearer_auth("mtr-token").header("x-cashier-session",&admin.token)
        .send()
        .await
        .unwrap();
    assert_eq!(unknown_store.status(), StatusCode::NOT_FOUND);

    // A) Prior-year April 2025 Month query (All stores) -> archived ticket included!
    let april_resp: SalesReportResponseDto = client
        .get(format!(
            "{}/api/v1/admin/reports/sales?start_utc=2025-04-01T00:00:00Z&end_utc=2025-05-01T00:00:00Z&group_by=category",
            server.base_url
        ))
        .bearer_auth("mtr-token").header("x-cashier-session",&admin.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(april_resp.store_name, "Todas las sucursales");
    assert_eq!(april_resp.total_net_qty, 4);
    assert_eq!(april_resp.total_net_revenue_cents, 200_000);
    assert_eq!(april_resp.rows[0].label, "Caballeros");

    assert_eq!(april_resp.approx_timestamp_count, 1);
    let exact_year: SalesReportResponseDto = client
        .get(format!(
            "{}/api/v1/admin/reports/sales?start_utc=2025-01-01T06:00:00Z&end_utc=2026-01-01T06:00:00Z&group_by=category&include_approx=false&tz_name=America%2FMonterrey",
            server.base_url
        ))
        .bearer_auth("mtr-token").header("x-cashier-session", &admin.token)
        .send().await.unwrap().error_for_status().unwrap()
        .json().await.unwrap();
    assert!(exact_year.rows.is_empty() && exact_year.individual_sales.is_empty());
    assert_eq!(exact_year.total_net_qty, 0);
    assert_eq!(exact_year.heatmap.cells.len(), 168);
    assert!(exact_year.heatmap.cells.iter().all(|c| c.sales_count == 0 && c.revenue_cents == 0 && c.units_sold == 0));

    // B) Day period (Dec 15, 2026, All stores, SkuDetail):
    //    - Jeans 32: +3 (M-200) + 1 (M-201-EX, no double-count!) = +4 ($200,000)
    //    - Jeans 30: -1 (-$50,000)
    //    - Blusa CH: -1 (ex1 return) + 1 (ex2 out) = 0 ($0) -> filtered out!
    let day_resp: SalesReportResponseDto = client
        .get(format!(
            "{}/api/v1/admin/reports/sales?start_utc=2026-12-15T00:00:00Z&end_utc=2026-12-16T00:00:00Z&group_by=sku_detail",
            server.base_url
        ))
        .bearer_auth("mtr-token").header("x-cashier-session",&admin.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(day_resp.total_net_qty, 3);
    assert_eq!(day_resp.total_net_revenue_cents, 150_000);
    assert_eq!(day_resp.rows.len(), 2);
    assert_eq!(day_resp.rows[0].sku.as_deref(), Some("SKU-J32"));
    assert_eq!(day_resp.rows[0].net_qty, 4);
    assert_eq!(day_resp.rows[1].sku.as_deref(), Some("SKU-J30"));
    assert_eq!(day_resp.rows[1].size.as_deref(), Some("30"));
    assert_eq!(day_resp.rows[1].net_qty, -1);

    // C) Week period (Dec 14..Dec 21, 2026, All stores, Category):
    //    - Caballeros: +3 (Jeans 32: +4, Jeans 30: -1) = $150,000
    //    - Damas: +2 (paid layaway at Sucursal Norte; ex1 -1 and ex2 +1 cancel) = $60,000
    let week_resp: SalesReportResponseDto = client
        .get(format!(
            "{}/api/v1/admin/reports/sales?start_utc=2026-12-14T00:00:00Z&end_utc=2026-12-21T00:00:00Z&group_by=category",
            server.base_url
        ))
        .bearer_auth("mtr-token").header("x-cashier-session",&admin.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(week_resp.total_net_qty, 5);
    assert_eq!(week_resp.total_net_revenue_cents, 210_000);
    assert_eq!(week_resp.rows.len(), 2);
    assert_eq!(week_resp.rows[0].label, "Caballeros");
    assert_eq!(week_resp.rows[0].net_qty, 3);
    assert_eq!(week_resp.rows[1].label, "Damas");
    assert_eq!(week_resp.rows[1].net_qty, 2);

    for (start, end, expected_count) in [
        ("2026-12-14T14:59:59.999999Z", "2026-12-14T15:00:00Z", 0),
        ("2026-12-14T15:00:00Z", "2026-12-14T15:00:00.000001Z", 1),
    ] {
        let boundary: SalesReportResponseDto = client.get(format!(
            "{}/api/v1/admin/reports/sales?start_utc={start}&end_utc={end}&group_by=by_sale&tz_name=America%2FMonterrey",
            server.base_url
        ))
        .bearer_auth("mtr-token").header("x-cashier-session", &admin.token)
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
        assert_eq!(boundary.individual_sales.len(), expected_count);
        if let Some(row) = boundary.individual_sales.first() {
            assert_eq!(row.source_type, pos_core::reports::SaleSourceType::LayawayPayoff);
            assert_eq!(row.local_weekday, Some(1));
            assert_eq!(row.local_hour, Some(9));
        }
    }

    // D) Month period (Dec 2026, All stores, ProductColor):
    //    - Jeans Clásico - Azul merges Jeans 32 (+4) + Jeans 30 (+2 - 1 = +1) => net 5 ($250,000)
    //    - Blusa Floral - Rojo => net 2 ($60,000)
    let month_pc: SalesReportResponseDto = client
        .get(format!(
            "{}/api/v1/admin/reports/sales?start_utc=2026-12-01T00:00:00Z&end_utc=2027-01-01T00:00:00Z&group_by=product_color",
            server.base_url
        ))
        .bearer_auth("mtr-token").header("x-cashier-session",&admin.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(month_pc.total_net_qty, 7);
    assert_eq!(month_pc.total_net_revenue_cents, 310_000);
    assert_eq!(month_pc.rows.len(), 2);
    assert_eq!(
        month_pc.rows[0].product_name.as_deref(),
        Some("Jeans Clásico")
    );
    assert_eq!(month_pc.rows[0].color.as_deref(), Some("Azul"));
    assert_eq!(month_pc.rows[0].net_qty, 5);

    let individual: SalesReportResponseDto = client
        .get(format!(
            "{}/api/v1/admin/reports/sales?start_utc=2026-12-01T00:00:00Z&end_utc=2027-01-01T00:00:00Z&group_by=by_sale&tz_name=America%2FMonterrey",
            server.base_url
        ))
        .bearer_auth("mtr-token").header("x-cashier-session", &admin.token)
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert!(individual.rows.is_empty());
    assert_eq!(individual.total_net_qty, month_pc.total_net_qty);
    assert_eq!(individual.total_net_revenue_cents, month_pc.total_net_revenue_cents);
    assert_eq!(individual.heatmap.cells.iter().map(|c| c.units_sold).sum::<i64>(), individual.total_net_qty);
    assert_eq!(individual.heatmap.cells.iter().map(|c| c.revenue_cents).sum::<i64>(), individual.total_net_revenue_cents);
    assert_eq!(individual.heatmap.cells.iter().map(|c| c.sales_count).sum::<i64>(), individual.total_sale_transactions);
    assert_eq!(individual.resolved_timezone, "America/Monterrey");
    assert_eq!(april_resp.approx_timestamp_count, 1);

    // E) Year period (2026, single store = Sucursal Norte, ProductColorSize):
    //    - Only paid layaway 2x Blusa Floral CH ($60,000)
    let year_sat: SalesReportResponseDto = client
        .get(format!(
            "{}/api/v1/admin/reports/sales?start_utc=2026-01-01T00:00:00Z&end_utc=2027-01-01T00:00:00Z&store_id={sat_id}&group_by=product_color_size",
            server.base_url
        ))
        .bearer_auth("mtr-token").header("x-cashier-session",&admin.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(year_sat.store_name, "Sucursal Norte");
    assert_eq!(year_sat.group_by, SalesGroupBy::ProductColorSize);
    assert_eq!(year_sat.total_net_qty, 2);
    assert_eq!(year_sat.total_net_revenue_cents, 60_000);
    assert_eq!(year_sat.rows.len(), 1);
    assert_eq!(
        year_sat.rows[0].product_name.as_deref(),
        Some("Blusa Floral")
    );
    assert_eq!(year_sat.rows[0].size.as_deref(), Some("CH"));

    db.drop_db().await;
}

#[tokio::test]
async fn test_admin_restock_queue_deduction_and_cutoff_reset() {
    let db = TestDb::create().await;
    let admin_token = "master-admin-secret";
    let state = AppState::new(db.pool.clone()).with_admin_token(admin_token);
    let server = spawn_server(state).await;
    let client = reqwest::Client::new();

    let store_id = Uuid::new_v4();
    register_store(
        &client,
        &server.base_url,
        admin_token,
        store_id,
        "SUC3",
        "Sucursal Sur",
        StoreRole::Satellite,
        "suc3-token",
    )
    .await;

    let today_start = DateTime::parse_from_rfc3339("2026-12-15T06:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let before_cutoff = today_start - Duration::hours(2);
    let t_sale = today_start + Duration::hours(1);
    let t_layaway = today_start + Duration::hours(2);
    let t_exchange = today_start + Duration::hours(3);
    let t_restock = today_start + Duration::hours(4);

    let dept_id = Uuid::new_v4();
    insert_test_department(&db.pool, dept_id, "Caballeros", today_start).await;

    let prod_a = Uuid::new_v4();
    let prod_b = Uuid::new_v4();
    let prod_c = Uuid::new_v4();
    insert_test_product(
        &db.pool,
        prod_a,
        "7503001",
        "SKU-A",
        "Playera Básica M",
        Some(dept_id),
        Some("Negro"),
        None,
        20_000,
        store_id,
        before_cutoff,
    )
    .await;
    insert_test_product(
        &db.pool,
        prod_b,
        "7503002",
        "SKU-B",
        "Camisa Oxford",
        Some(dept_id),
        Some("Blanco"),
        Some("G"),
        45_000,
        store_id,
        before_cutoff,
    )
    .await;
    insert_test_product(
        &db.pool,
        prod_c,
        "7503003",
        "SKU-C",
        "Pantalón Chino",
        Some(dept_id),
        Some("Beige"),
        Some("32"),
        60_000,
        store_id,
        before_cutoff,
    )
    .await;

    // Seed store_inventory quantities
    for (pid, qty) in [(prod_a, -8_i64), (prod_c, 10_i64)] {
        sqlx::query(
            "INSERT INTO store_inventory (store_id, product_id, quantity) VALUES ($1, $2, $3)",
        )
        .bind(store_id)
        .bind(pid)
        .bind(qty)
        .execute(&db.pool)
        .await
        .unwrap();
    }

    // Sale BEFORE cutoff must be ignored
    insert_test_ticket(
        &db.pool,
        Uuid::new_v4(),
        store_id,
        "OLD-1",
        "completed",
        false,
        before_cutoff,
        &[(prod_c, "7503003", "Pantalón Chino", 5, 60_000)],
    )
    .await;

    // After cutoff:
    // - prod_a: +4 from sales ticket, +1 from exchange_out (no new_ticket_id) => net_sold = 5
    // - prod_b: +3 from paid layaway => net_sold = 3
    // - prod_c: +2 from sales ticket, -1 from exchange_returned_items => net_sold = 1
    insert_test_ticket(
        &db.pool,
        Uuid::new_v4(),
        store_id,
        "NEW-1",
        "completed",
        false,
        t_sale,
        &[
            (prod_a, "7503001", "Playera Básica M", 4, 20_000),
            (prod_c, "7503003", "Pantalón Chino", 2, 60_000),
        ],
    )
    .await;

    insert_test_layaway(
        &db.pool,
        Uuid::new_v4(),
        store_id,
        "paid",
        before_cutoff,
        Some(t_layaway),
        &[(prod_b, "7503002", "Camisa Oxford", 3, 45_000)],
    )
    .await;

    let ex_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO exchanges (
            id, store_id, new_ticket_id, returned_total_cents, replacement_total_cents,
            settlement_type, difference_cents, created_at
         ) VALUES ($1, $2, NULL, 60000, 20000, 'even_waived_credit', 0, $3)",
    )
    .bind(ex_id)
    .bind(store_id)
    .bind(t_exchange)
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO exchange_returned_items (
            id, exchange_id, product_id, barcode_snapshot, product_name_snapshot,
            quantity, unit_price_cents, line_total_cents
         ) VALUES ($1, $2, $3, '7503003', 'Pantalón Chino', 1, 60000, 60000)",
    )
    .bind(Uuid::new_v4())
    .bind(ex_id)
    .bind(prod_c)
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO inventory_movements (
            id, event_id, store_id, product_id, delta, reason, reference_id,
            authorized_by_store_id, created_at
         ) VALUES ($1, $2, $3, $4, -1, 'exchange_out', $5, $3, $6)",
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(store_id)
    .bind(prod_a)
    .bind(ex_id)
    .bind(t_exchange)
    .execute(&db.pool)
    .await
    .unwrap();

    // Master restock adjustments after cutoff:
    // - prod_a: +2 (partial deduction: 5 - 2 = 3 pending)
    // - prod_c: +2 (full deduction: (1 - 2).max(0) = 0 -> excluded from queue)
    sqlx::query(
        "INSERT INTO inventory_movements (
            id, event_id, store_id, product_id, delta, reason, authorized_by_store_id, created_at
         ) VALUES
         ($1, $2, $3, $4, 2, 'master_adjustment', $3, $5),
         ($6, $7, $3, $8, 2, 'master_adjustment', $3, $5)",
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(store_id)
    .bind(prod_a)
    .bind(t_restock)
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(prod_c)
    .execute(&db.pool)
    .await
    .unwrap();
    let admin = enroll(&db.pool, &server.base_url, "suc3-token").await;

    let queue_resp: RestockQueueResponseDto = client
        .get(format!(
            "{}/api/v1/admin/reports/restock-queue?store_id={store_id}&today_start_utc={}",
            server.base_url,
            today_start.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
        ))
        .bearer_auth("suc3-token")
        .header("x-cashier-session", &admin.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    assert_eq!(queue_resp.store_name, "Sucursal Sur");
    assert_eq!(queue_resp.total_pending_qty, 6);
    assert_eq!(queue_resp.items.len(), 2);
    // Both have pending_qty = 3, sorted by name ASC ("Camisa Oxford" < "Playera Básica M")
    assert_eq!(queue_resp.items[0].name, "Camisa Oxford");
    assert_eq!(queue_resp.items[0].net_sold_qty, 3);
    assert_eq!(queue_resp.items[0].master_restocked_qty, 0);
    assert_eq!(queue_resp.items[0].pending_qty, 3);
    assert!(!queue_resp.items[0].stock_known);

    assert_eq!(queue_resp.items[1].name, "Playera Básica M");
    assert_eq!(queue_resp.items[1].size.as_deref(), Some("M"));
    assert_eq!(queue_resp.items[1].net_sold_qty, 5);
    assert_eq!(queue_resp.items[1].master_restocked_qty, 2);
    assert_eq!(queue_resp.items[1].pending_qty, 3);
    assert!(queue_resp.items[1].stock_known);
    assert_eq!(queue_resp.items[1].current_stock_qty, -8);

    // Reset cutoff to t_restock + 1h -> queue becomes empty
    let reset_cutoff = t_restock + Duration::hours(1);
    let reset_resp: ResetRestockQueueResponseDto = client
        .post(format!(
            "{}/api/v1/admin/reports/restock-queue/reset",
            server.base_url
        ))
        .bearer_auth("suc3-token")
        .header("x-cashier-session", &admin.token)
        .json(&serde_json::json!({
            "storeId": store_id,
            "cutoffUtc": reset_cutoff,
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(reset_resp.store_id, store_id.to_string());

    let empty_queue: RestockQueueResponseDto = client
        .get(format!(
            "{}/api/v1/admin/reports/restock-queue?store_id={store_id}&today_start_utc={}",
            server.base_url,
            today_start.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
        ))
        .bearer_auth("suc3-token")
        .header("x-cashier-session", &admin.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(empty_queue.total_pending_qty, 0);
    assert!(empty_queue.items.is_empty());

    // Post-reset sale -> only the new unit appears!
    let post_reset_sale = reset_cutoff + Duration::minutes(10);
    insert_test_ticket(
        &db.pool,
        Uuid::new_v4(),
        store_id,
        "POST-RESET-1",
        "completed",
        false,
        post_reset_sale,
        &[(prod_c, "7503003", "Pantalón Chino", 1, 60_000)],
    )
    .await;

    let post_reset_queue: RestockQueueResponseDto = client
        .get(format!(
            "{}/api/v1/admin/reports/restock-queue?store_id={store_id}&today_start_utc={}",
            server.base_url,
            today_start.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
        ))
        .bearer_auth("suc3-token")
        .header("x-cashier-session", &admin.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(post_reset_queue.total_pending_qty, 1);
    assert_eq!(post_reset_queue.items.len(), 1);
    assert_eq!(post_reset_queue.items[0].sku, "SKU-C");
    assert_eq!(post_reset_queue.items[0].net_sold_qty, 1);
    assert_eq!(post_reset_queue.items[0].master_restocked_qty, 0);
    assert_eq!(post_reset_queue.items[0].pending_qty, 1);

    db.drop_db().await;
}

use pos_core::accounts::{EventAuth, Session};

async fn enroll(pool: &PgPool, url: &str, device: &str) -> Session {
    master_server::routes::accounts::bootstrap(pool, "admin".into(), "test-only".into())
        .await
        .unwrap();
    reqwest::Client::new()
        .post(format!("{url}/api/v1/accounts/login"))
        .bearer_auth(device)
        .header("x-account-policy", "2")
        .json(&serde_json::json!({"username":"admin","password":"test-only"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

fn signed(session: &Session, req: &PushEventsRequest) -> PushEventsRequest {
    let mut req = req.clone();
    for event in &mut req.events {
        event.auth = Some(EventAuth::sign(session, event));
    }
    req
}

async fn login_account(url: &str, device_tok: &str, username: &str, password: &str) -> Session {
    reqwest::Client::new()
        .post(format!("{url}/api/v1/accounts/login"))
        .header("x-account-policy", "2")
        .bearer_auth(device_tok)
        .json(&serde_json::json!({ "username": username, "password": password }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

#[tokio::test]
async fn test_step3_protocol_disputes_actor_dedup_layaway_cancel_and_account_parity() {
    let db = TestDb::create().await;
    let admin_token = "step3-admin-secret";
    let server = spawn_server(AppState::new(db.pool.clone()).with_admin_token(admin_token)).await;
    let client = reqwest::Client::new();

    let master_id = Uuid::new_v4();
    let sat_id = Uuid::new_v4();
    let master_tok = "tok-s3-master";
    let sat_tok = "tok-s3-sat";
    register_store(
        &client,
        &server.base_url,
        admin_token,
        master_id,
        "M3",
        "Master 3",
        StoreRole::Master,
        master_tok,
    )
    .await;
    register_store(
        &client,
        &server.base_url,
        admin_token,
        sat_id,
        "S3",
        "Satellite 3",
        StoreRole::Satellite,
        sat_tok,
    )
    .await;

    let admin_master = enroll(&db.pool, &server.base_url, master_tok).await;
    let admin_sat = login_account(&server.base_url, sat_tok, "admin", "test-only").await;

    let now = Utc::now();
    let product_id = Uuid::new_v4();
    let prod_req = PushEventsRequest {
        protocol_version: SYNC_PROTOCOL_VERSION,
        store_id: master_id,
        events: vec![SyncEnvelope {
            auth: None,
            event_id: Uuid::new_v4(),
            origin_store_id: master_id,
            origin_role: StoreRole::Master,
            occurred_at: now,
            event: SyncEvent::ProductUpserted(ProductUpsertPayload {
                product_id,
                barcode: "750900000001".to_string(),
                sku: Some("S3-01".to_string()),
                name: "Camisa Step 3".to_string(),
                label_text: None,
                department_id: None,
                department_name: None,
                group_id: None,
                size: Some("M".to_string()),
                color: Some("Blanco".to_string()),
                cost_cents: Money(10_000),
                price_cents: Money(20_000),
                wholesale_cents: Money(18_000),
                wholesale_min_qty: 3,
                tracks_inventory: true,
                min_stock: 1,
                price_updated_at: now,
                price_updated_by_store_id: master_id,
                is_active: true,
                origin_type: None,
            }),
        }],
    };

    // 1. Stale protocol v1 rejected (426) vs v2 accepted (200)
    let mut v1_req = prod_req.clone();
    v1_req.protocol_version = 1;
    let v1_resp = client
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth(master_tok)
        .json(&signed(&admin_master, &v1_req))
        .send()
        .await
        .unwrap();
    assert_eq!(v1_resp.status(), StatusCode::UPGRADE_REQUIRED);

    let v2_resp = client
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth(master_tok)
        .json(&signed(&admin_master, &prod_req))
        .send()
        .await
        .unwrap();
    assert_eq!(v2_resp.status(), StatusCode::OK);
    let v2_body: PushEventsResponse = v2_resp.json().await.unwrap();
    assert_eq!(v2_body.results[0].status, PushEventStatus::Accepted);

    // Seed stock = 10 at satellite
    let seed_resp = client
        .post(format!("{}/api/v1/admin/inventory/adjust", server.base_url))
        .bearer_auth(master_tok)
        .header("x-cashier-session", &admin_master.token)
        .json(&serde_json::json!({
            "target_store_id": sat_id,
            "product_id": product_id,
            "delta": 10,
            "reason": "Seed"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(seed_resp.status(), StatusCode::OK);

    // 2. Quarantined events: approve_apply replays exactly once & dismiss does not apply
    let approve_event_id = Uuid::new_v4();
    let dismiss_event_id = Uuid::new_v4();
    let quarantined_req = PushEventsRequest {
        protocol_version: SYNC_PROTOCOL_VERSION,
        store_id: sat_id,
        events: vec![
            SyncEnvelope {
                auth: None,
                event_id: approve_event_id,
                origin_store_id: sat_id,
                origin_role: StoreRole::Satellite,
                occurred_at: Utc::now(),
                event: SyncEvent::SaleCompleted(SaleCompletedPayload {
                    ticket_id: Uuid::new_v4(),
                    store_id: sat_id,
                    ticket_number: "S3-Q-01".to_string(),
                    cashier_id: None,
                    subtotal_cents: Money(40_000),
                    discount_cents: Money::ZERO,
                    total_cents: Money(40_000),
                    sold_at: Utc::now(),
                    items: vec![SaleLinePayload {
                        product_id,
                        barcode_snapshot: "750900000001".to_string(),
                        product_name_snapshot: "Camisa Step 3".to_string(),
                        quantity: 2,
                        unit_price_cents: Money(20_000),
                        discount_cents: Money::ZERO,
                        line_total_cents: Money(40_000),
                        used_wholesale: false,
                    }],
                    payments: vec![MixedPaymentPayload {
                        payment_method: "cash".to_string(),
                        amount_cents: Money(40_000),
                        tendered_cents: Money(40_000),
                        change_cents: Money::ZERO,
                        reference: None,
                    }],
                    discount_authorized_by: None,
                }),
            },
            SyncEnvelope {
                auth: None,
                event_id: dismiss_event_id,
                origin_store_id: sat_id,
                origin_role: StoreRole::Satellite,
                occurred_at: Utc::now(),
                event: SyncEvent::SaleCompleted(SaleCompletedPayload {
                    ticket_id: Uuid::new_v4(),
                    store_id: sat_id,
                    ticket_number: "S3-Q-02".to_string(),
                    cashier_id: None,
                    subtotal_cents: Money(60_000),
                    discount_cents: Money::ZERO,
                    total_cents: Money(60_000),
                    sold_at: Utc::now(),
                    items: vec![SaleLinePayload {
                        product_id,
                        barcode_snapshot: "750900000001".to_string(),
                        product_name_snapshot: "Camisa Step 3".to_string(),
                        quantity: 3,
                        unit_price_cents: Money(20_000),
                        discount_cents: Money::ZERO,
                        line_total_cents: Money(60_000),
                        used_wholesale: false,
                    }],
                    payments: vec![MixedPaymentPayload {
                        payment_method: "cash".to_string(),
                        amount_cents: Money(60_000),
                        tendered_cents: Money(60_000),
                        change_cents: Money::ZERO,
                        reference: None,
                    }],
                    discount_authorized_by: None,
                }),
            },
        ],
    };
    let q_resp: PushEventsResponse = client
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth(sat_tok)
        .json(&quarantined_req)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(q_resp.results[0].status, PushEventStatus::Quarantined);
    assert_eq!(q_resp.results[1].status, PushEventStatus::Quarantined);

    let dispute_rows: Vec<serde_json::Value> = client
        .get(format!("{}/api/v1/accounts/disputes", server.base_url))
        .bearer_auth(master_tok)
        .header("x-cashier-session", &admin_master.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(dispute_rows.len(), 2);

    // approve_apply once -> succeeds and deducts 2 (10 -> 8)
    let approve_resp = client
        .post(format!("{}/api/v1/accounts/disputes", server.base_url))
        .bearer_auth(master_tok)
        .header("x-cashier-session", &admin_master.token)
        .json(&serde_json::json!({
            "event_id": approve_event_id,
            "resolution": "Venta válida offline",
            "action": "approve_apply"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(approve_resp.status(), StatusCode::OK);
    let approve_body: serde_json::Value = approve_resp.json().await.unwrap();
    assert_eq!(approve_body["action"], "approve_apply");

    // Re-approving must fail (already resolved) and NOT deduct again
    let approve_again = client
        .post(format!("{}/api/v1/accounts/disputes", server.base_url))
        .bearer_auth(master_tok)
        .header("x-cashier-session", &admin_master.token)
        .json(&serde_json::json!({
            "event_id": approve_event_id,
            "resolution": "Reintento",
            "action": "approve_apply"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(approve_again.status(), StatusCode::BAD_REQUEST);

    // dismiss -> does not apply and audits dismiss_dispute
    let dismiss_resp = client
        .post(format!("{}/api/v1/accounts/disputes", server.base_url))
        .bearer_auth(master_tok)
        .header("x-cashier-session", &admin_master.token)
        .json(&serde_json::json!({
            "event_id": dismiss_event_id,
            "resolution": "Duplicado descartado",
            "action": "dismiss"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(dismiss_resp.status(), StatusCode::OK);
    let dismiss_body: serde_json::Value = dismiss_resp.json().await.unwrap();
    assert_eq!(dismiss_body["action"], "dismiss_dispute");

    let sat_qty: i64 = sqlx::query_scalar(
        "SELECT quantity FROM store_inventory WHERE store_id = $1 AND product_id = $2",
    )
    .bind(sat_id)
    .bind(product_id)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(sat_qty, 8);

    let approve_audit: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM cashier_audit WHERE action = 'approve_apply' AND target_id = $1",
    )
    .bind(approve_event_id)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(approve_audit, 1);

    let dismiss_audit: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM cashier_audit WHERE action = 'dismiss_dispute' AND target_id = $1",
    )
    .bind(dismiss_event_id)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(dismiss_audit, 1);

    // 3. actor_id IS NOT DISTINCT FROM when actor_id is None vs Some
    let null_actor_event_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO sync_events (event_id, origin_store_id, origin_role, event_type, payload_json, occurred_at, actor_id, grant_version)
         VALUES ($1, $2, 'satellite', 'inventory_adjusted', '{}'::jsonb, now(), NULL, NULL)",
    )
    .bind(null_actor_event_id)
    .bind(sat_id)
    .execute(&db.pool)
    .await
    .unwrap();

    let null_dup_req = PushEventsRequest {
        protocol_version: SYNC_PROTOCOL_VERSION,
        store_id: sat_id,
        events: vec![SyncEnvelope {
            auth: None,
            event_id: null_actor_event_id,
            origin_store_id: sat_id,
            origin_role: StoreRole::Satellite,
            occurred_at: Utc::now(),
            event: SyncEvent::InventoryAdjusted(
                pos_core::sync::protocol::InventoryAdjustedPayload {
                    store_id: sat_id,
                    product_id,
                    delta: 1,
                    reason: "null actor dup".to_string(),
                    cashier_id: None,
                },
            ),
        }],
    };
    let null_dup_res: PushEventsResponse = client
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth(sat_tok)
        .json(&null_dup_req)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(null_dup_res.results[0].status, PushEventStatus::Duplicate);

    let some_actor_event_id = Uuid::new_v4();
    let some_actor_req = PushEventsRequest {
        protocol_version: SYNC_PROTOCOL_VERSION,
        store_id: sat_id,
        events: vec![SyncEnvelope {
            auth: None,
            event_id: some_actor_event_id,
            origin_store_id: sat_id,
            origin_role: StoreRole::Satellite,
            occurred_at: Utc::now(),
            event: SyncEvent::InventoryAdjusted(
                pos_core::sync::protocol::InventoryAdjustedPayload {
                    store_id: sat_id,
                    product_id,
                    delta: 1,
                    reason: "some actor".to_string(),
                    cashier_id: None,
                },
            ),
        }],
    };
    let some_signed = signed(&admin_sat, &some_actor_req);
    let some_first: PushEventsResponse = client
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth(sat_tok)
        .json(&some_signed)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(some_first.results[0].status, PushEventStatus::Accepted);

    let some_second: PushEventsResponse = client
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth(sat_tok)
        .json(&some_signed)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(some_second.results[0].status, PushEventStatus::Duplicate);

    // 4. LayawayCancelled inventory movement reason is "layaway_cancelled"
    let layaway_id = Uuid::new_v4();
    let client_id = Uuid::new_v4();
    let open_layaway_req = PushEventsRequest {
        protocol_version: SYNC_PROTOCOL_VERSION,
        store_id: sat_id,
        events: vec![SyncEnvelope {
            auth: None,
            event_id: Uuid::new_v4(),
            origin_store_id: sat_id,
            origin_role: StoreRole::Satellite,
            occurred_at: Utc::now(),
            event: SyncEvent::LayawayOpened(pos_core::sync::protocol::LayawayOpenedPayload {
                layaway_id,
                store_id: sat_id,
                client_id,
                client_name_snapshot: "Cliente Cancel".to_string(),
                client_phone: None,
                ticket_number: Some("AP-1".to_string()),
                total_cents: Money(20_000),
                initial_payment_cents: Money(5_000),
                initial_payment: None,
                initial_payments: vec![],
                client_phone_snapshot: None,
                remaining_cents: Money(15_000),
                cashier_id: None,
                opened_at: Utc::now(),
                items: vec![pos_core::sync::protocol::LayawayItemPayload {
                    product_id,
                    barcode_snapshot: "750900000001".to_string(),
                    product_name_snapshot: "Camisa Step 3".to_string(),
                    quantity: 1,
                    unit_price_cents: Money(20_000),
                    line_total_cents: Money(20_000),
                    size_snapshot: None,
                    color_snapshot: None,
                }],
            }),
        }],
    };
    let open_res: PushEventsResponse = client
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth(sat_tok)
        .json(&signed(&admin_sat, &open_layaway_req))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(open_res.results[0].status, PushEventStatus::Accepted);

    sqlx::query("UPDATE layaways SET stock_already_deducted = TRUE WHERE id = $1")
        .bind(layaway_id)
        .execute(&db.pool)
        .await
        .unwrap();

    let cancel_req = PushEventsRequest {
        protocol_version: SYNC_PROTOCOL_VERSION,
        store_id: sat_id,
        events: vec![SyncEnvelope {
            auth: None,
            event_id: Uuid::new_v4(),
            origin_store_id: sat_id,
            origin_role: StoreRole::Satellite,
            occurred_at: Utc::now(),
            event: SyncEvent::LayawayCancelled(pos_core::sync::protocol::LayawayCancelledPayload {
                layaway_id,
                store_id: sat_id,
                cancelled_at: Utc::now(),
                reason: Some("cancelled".to_string()),
                cashier_id: None,
                cashier_name: None,
                stock_effect: None,
                stock_restored: None,
            }),
        }],
    };
    let cancel_res: PushEventsResponse = client
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth(sat_tok)
        .json(&signed(&admin_sat, &cancel_req))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cancel_res.results[0].status, PushEventStatus::Accepted);

    let cancel_reason: String =
        sqlx::query_scalar("SELECT reason FROM inventory_movements WHERE reference_id = $1")
            .bind(layaway_id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(cancel_reason, "layaway_cancelled");

    // 5. No-op account update does NOT bump version
    let orig_version = admin_master.account.version;
    let mut reversed_grants = admin_master.account.grants.clone();
    reversed_grants.reverse();
    let noop_res: pos_core::accounts::Account = client
        .post(format!("{}/api/v1/accounts", server.base_url))
        .header("x-account-policy", "2")
        .bearer_auth(master_tok)
        .header("x-cashier-session", &admin_master.token)
        .json(&serde_json::json!({
            "id": admin_master.account.id,
            "version": orig_version,
            "username": "admin",
            "password": "test-only",
            "grants": reversed_grants,
            "enabled": true
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(noop_res.version, orig_version);

    // 6. Last-admin disable/demote fails transactionally
    let disable_res = client
        .post(format!("{}/api/v1/accounts", server.base_url))
        .header("x-account-policy", "2")
        .bearer_auth(master_tok)
        .header("x-cashier-session", &admin_master.token)
        .json(&serde_json::json!({
            "id": admin_master.account.id,
            "version": orig_version,
            "username": "admin",
            "password": null,
            "grants": admin_master.account.grants,
            "enabled": false
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(disable_res.status(), StatusCode::BAD_REQUEST);

    let demote_res = client
        .post(format!("{}/api/v1/accounts", server.base_url))
        .header("x-account-policy", "2")
        .bearer_auth(master_tok)
        .header("x-cashier-session", &admin_master.token)
        .json(&serde_json::json!({
            "id": admin_master.account.id,
            "version": orig_version,
            "username": "admin",
            "password": null,
            "grants": ["checkout"],
            "enabled": true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(demote_res.status(), StatusCode::BAD_REQUEST);

    let still_enabled: bool =
        sqlx::query_scalar("SELECT enabled FROM cashier_accounts WHERE id = $1")
            .bind(admin_master.account.id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert!(still_enabled);

    // 7. Identical account allowed/denied identically across host & satellite
    let limited_created = client
        .post(format!("{}/api/v1/accounts", server.base_url))
        .header("x-account-policy", "2")
        .bearer_auth(master_tok)
        .header("x-cashier-session", &admin_master.token)
        .json(&serde_json::json!({
            "id": null,
            "username": "cajero_limitado",
            "password": "password-123",
            "grants": ["checkout"],
            "enabled": true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(limited_created.status(), StatusCode::OK);

    let lim_master = login_account(
        &server.base_url,
        master_tok,
        "cajero_limitado",
        "password-123",
    )
    .await;
    let lim_sat = login_account(&server.base_url, sat_tok, "cajero_limitado", "password-123").await;

    let report_qs = "start_utc=2026-01-01T00:00:00Z&end_utc=2027-01-01T00:00:00Z&group_by=category";
    let restock_qs = format!("store_id={sat_id}&today_start_utc=2026-01-01T00:00:00Z");

    for (dev_tok, store_id, role, adm_sess, lim_sess) in [
        (
            master_tok,
            master_id,
            StoreRole::Master,
            &admin_master,
            &lim_master,
        ),
        (sat_tok, sat_id, StoreRole::Satellite, &admin_sat, &lim_sat),
    ] {
        // Adjustments
        assert_eq!(
            client
                .post(format!("{}/api/v1/admin/inventory/adjust", server.base_url))
                .bearer_auth(dev_tok)
                .header("x-cashier-session", &lim_sess.token)
                .json(&serde_json::json!({
                    "target_store_id": sat_id,
                    "product_id": product_id,
                    "delta": 1,
                    "reason": "Denied"
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            client
                .post(format!("{}/api/v1/admin/inventory/adjust", server.base_url))
                .bearer_auth(dev_tok)
                .header("x-cashier-session", &adm_sess.token)
                .json(&serde_json::json!({
                    "target_store_id": sat_id,
                    "product_id": product_id,
                    "delta": 1,
                    "reason": "Allowed"
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );

        // Reports
        assert_eq!(
            client
                .get(format!(
                    "{}/api/v1/admin/reports/sales?{report_qs}",
                    server.base_url
                ))
                .bearer_auth(dev_tok)
                .header("x-cashier-session", &lim_sess.token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            client
                .get(format!(
                    "{}/api/v1/admin/reports/sales?{report_qs}",
                    server.base_url
                ))
                .bearer_auth(dev_tok)
                .header("x-cashier-session", &adm_sess.token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );

        // Restock
        assert_eq!(
            client
                .get(format!(
                    "{}/api/v1/admin/reports/restock-queue?{restock_qs}",
                    server.base_url
                ))
                .bearer_auth(dev_tok)
                .header("x-cashier-session", &lim_sess.token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            client
                .get(format!(
                    "{}/api/v1/admin/reports/restock-queue?{restock_qs}",
                    server.base_url
                ))
                .bearer_auth(dev_tok)
                .header("x-cashier-session", &adm_sess.token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );

        // Accounts management
        assert_eq!(
            client
                .get(format!("{}/api/v1/accounts", server.base_url))
                .bearer_auth(dev_tok)
                .header("x-cashier-session", &lim_sess.token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            client
                .get(format!("{}/api/v1/accounts", server.base_url))
                .bearer_auth(dev_tok)
                .header("x-cashier-session", &adm_sess.token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );

        // Price edits via sync push
        let price_req = PushEventsRequest {
            protocol_version: SYNC_PROTOCOL_VERSION,
            store_id,
            events: vec![SyncEnvelope {
                auth: None,
                event_id: Uuid::new_v4(),
                origin_store_id: store_id,
                origin_role: role,
                occurred_at: Utc::now(),
                event: SyncEvent::PriceUpdated(PriceUpdatePayload {
                    product_id,
                    old_price_cents: Money(20_000),
                    new_price_cents: Money(21_000),
                    old_wholesale_cents: Money(18_000),
                    new_wholesale_cents: Money(19_000),
                    changed_by_store_id: store_id,
                    changed_by_cashier_id: None,
                    changed_at: Utc::now(),
                }),
            }],
        };
        let lim_price: PushEventsResponse = client
            .post(format!("{}/api/v1/sync/push", server.base_url))
            .bearer_auth(dev_tok)
            .json(&signed(lim_sess, &price_req))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(lim_price.results[0].status, PushEventStatus::Quarantined);

        let adm_price_req = PushEventsRequest {
            protocol_version: SYNC_PROTOCOL_VERSION,
            store_id,
            events: vec![SyncEnvelope {
                auth: None,
                event_id: Uuid::new_v4(),
                origin_store_id: store_id,
                origin_role: role,
                occurred_at: Utc::now(),
                event: SyncEvent::PriceUpdated(PriceUpdatePayload {
                    product_id,
                    old_price_cents: Money(20_000),
                    new_price_cents: Money(22_000),
                    old_wholesale_cents: Money(18_000),
                    new_wholesale_cents: Money(19_500),
                    changed_by_store_id: store_id,
                    changed_by_cashier_id: None,
                    changed_at: Utc::now(),
                }),
            }],
        };
        let adm_price: PushEventsResponse = client
            .post(format!("{}/api/v1/sync/push", server.base_url))
            .bearer_auth(dev_tok)
            .json(&signed(adm_sess, &adm_price_req))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(adm_price.results[0].status, PushEventStatus::Accepted);
    }

    db.drop_db().await;
}

#[tokio::test]
async fn account_policy_review_legacy_and_pairing() {
    use pos_core::accounts::{hash_password, Account, LEGACY_GRANTS, ROUTINE_GRANTS};
    let db = TestDb::create().await;
    let server =
        spawn_server(AppState::new(db.pool.clone()).with_admin_token("policy-secret")).await;
    let http = reqwest::Client::new();
    let store = Uuid::new_v4();
    register_store(
        &http,
        &server.base_url,
        "policy-secret",
        store,
        "POL",
        "Policy",
        StoreRole::Master,
        "policy-device",
    )
    .await;
    let password = hash_password("password-123").unwrap();
    let legacy_admin = Uuid::new_v4();
    let standard = Uuid::new_v4();
    let custom = Uuid::new_v4();
    let partial = Uuid::new_v4();
    for (id, username, grants, enabled) in [
        (legacy_admin, "admin", LEGACY_GRANTS, true),
        (standard, "standard", &["layaways", "checkout"][..], true),
        (custom, "custom", &["checkout", "layaways"][..], false),
        (partial, "partial", &["accounts", "configuration"][..], true),
    ] {
        sqlx::query("INSERT INTO cashier_accounts(id,username,password_hash,grants,enabled) VALUES($1,$2,$3,$4,$5)")
            .bind(id).bind(username).bind(&password).bind(grants).bind(enabled)
            .execute(&db.pool).await.unwrap();
    }
    let base = format!("{}/api/v1/accounts", server.base_url);
    let legacy: Session = http
        .post(format!("{base}/login"))
        .bearer_auth("policy-device")
        .json(&serde_json::json!({"username":"admin","password":"password-123"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(legacy.account.is_admin());
    let old_standard = login_account(
        &server.base_url,
        "policy-device",
        "standard",
        "password-123",
    )
    .await;
    let partial_session =
        login_account(&server.base_url, "policy-device", "partial", "password-123").await;
    assert_eq!(
        http.get(&base)
            .bearer_auth("policy-device")
            .header("x-cashier-session", &partial_session.token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(http.post(&base).bearer_auth("policy-device").header("x-cashier-session",&legacy.token)
        .json(&serde_json::json!({"id":null,"username":"old-client","password":"password-123","grants":LEGACY_GRANTS,"enabled":true}))
        .send().await.unwrap().status(),StatusCode::BAD_REQUEST);
    let candidates: Vec<Account> = http
        .get(format!("{base}/review"))
        .bearer_auth("policy-device")
        .header("x-cashier-session", &legacy.token)
        .header("x-account-policy", "2")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(candidates.len(), 3);
    let review = |id, standard| {
        http.post(format!("{base}/review"))
            .bearer_auth("policy-device")
            .header("x-cashier-session", &legacy.token)
            .header("x-account-policy", "2")
            .json(&serde_json::json!({"id":id,"version":1,"standard":standard}))
    };
    let changed: Account = review(standard, true)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(changed.version, 2);
    assert!(ROUTINE_GRANTS.iter().all(|g| changed.allows(g)));
    let unchanged: Account = review(custom, false)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(unchanged.version, 1);
    assert!(!unchanged.enabled);
    assert_eq!(
        review(standard, true).send().await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        http.post(format!("{base}/refresh"))
            .bearer_auth("policy-device")
            .header("x-cashier-session", &old_standard.token)
            .header("x-account-policy", "2")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        http.post(format!("{base}/login"))
            .bearer_auth("policy-device")
            .json(&serde_json::json!({"username":"standard","password":"password-123"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    let next = login_account(
        &server.base_url,
        "policy-device",
        "standard",
        "password-123",
    )
    .await;
    assert_eq!(next.account.version, 2);
    assert!(!next.account.allows("admin"));
    assert!(!next.account.allows("reprint"));
    assert_eq!(
        review(custom, true).send().await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    let remaining: Vec<Account> = http
        .get(format!("{base}/review"))
        .bearer_auth("policy-device")
        .header("x-cashier-session", &legacy.token)
        .header("x-account-policy", "2")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        remaining.iter().map(|a| a.id).collect::<Vec<_>>(),
        vec![partial]
    );
    db.drop_db().await;
}

#[tokio::test]
async fn account_policy_report_inventory_and_adjustment_scope() {
    use pos_core::accounts::{hash_password, ROUTINE_GRANTS};
    let db = TestDb::create().await;
    let server =
        spawn_server(AppState::new(db.pool.clone()).with_admin_token("scope-secret")).await;
    let http = reqwest::Client::new();
    let host = Uuid::new_v4();
    let sat = Uuid::new_v4();
    for (id, code, role, token) in [
        (host, "HST", StoreRole::Master, "scope-host"),
        (sat, "SAT", StoreRole::Satellite, "scope-sat"),
    ] {
        register_store(
            &http,
            &server.base_url,
            "scope-secret",
            id,
            code,
            code,
            role,
            token,
        )
        .await;
    }
    let verifier = hash_password("password-123").unwrap();
    for (username, grants) in [
        ("cashier", ROUTINE_GRANTS),
        ("reporter", &["reports", "stock_local"][..]),
        ("adjuster", &["adjustments"][..]),
    ] {
        sqlx::query("INSERT INTO cashier_accounts(id,username,password_hash,grants,enabled) VALUES($1,$2,$3,$4,true)")
            .bind(Uuid::new_v4()).bind(username).bind(&verifier).bind(grants)
            .execute(&db.pool).await.unwrap();
    }
    let now = DateTime::parse_from_rfc3339("2026-12-15T16:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let product = Uuid::new_v4();
    insert_test_product(
        &db.pool,
        product,
        "76000",
        "SKU",
        "Scope",
        None,
        Some("Azul"),
        Some("M"),
        100,
        host,
        now,
    )
    .await;
    for (store, count, qty) in [(host, 41, 2), (sat, 73, 5)] {
        sqlx::query("INSERT INTO store_inventory(store_id,product_id,quantity) VALUES($1,$2,$3)")
            .bind(store)
            .bind(product)
            .bind(count as i64)
            .execute(&db.pool)
            .await
            .unwrap();
        insert_test_ticket(
            &db.pool,
            Uuid::new_v4(),
            store,
            "SCOPE",
            "completed",
            false,
            now,
            &[(product, "76000", "Scope", qty, 100)],
        )
        .await;
    }
    let admin = format!("{}/api/v1/admin", server.base_url);
    let report = format!("{admin}/reports/sales?start_utc=2026-12-01T00:00:00Z&end_utc=2027-01-01T00:00:00Z&group_by=category");
    for (token, local, other, local_revenue, local_qty) in [
        ("scope-host", host, sat, 200, 41),
        ("scope-sat", sat, host, 500, 73),
    ] {
        let cashier = login_account(&server.base_url, token, "cashier", "password-123").await;
        let get = |url: String| {
            http.get(url)
                .bearer_auth(token)
                .header("x-cashier-session", &cashier.token)
        };
        for url in [report.clone(), format!("{report}&store_id={other}")] {
            let result: SalesReportResponseDto = get(url)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(result.total_net_revenue_cents, local_revenue);
            assert_eq!(result.individual_sales.len(), 1);
            assert_eq!(result.individual_sales[0].store_id, local.to_string());
        }
        for url in [
            format!("{admin}/inventory"),
            format!("{admin}/inventory?store_id={other}"),
        ] {
            let result: Vec<StoreInventoryRow> = get(url)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(result.len(), 1);
            assert_eq!(result[0].store_id, local);
            assert_eq!(result[0].quantity, local_qty);
        }
        assert_eq!(
            get(format!("{admin}/inventory/{other}"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        let stores: Vec<StoreInfo> = get(format!("{admin}/stores"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(stores.iter().map(|s| s.id).collect::<Vec<_>>(), vec![local]);
        for target in [local, other] {
            let status=http.post(format!("{admin}/inventory/adjust")).bearer_auth(token).header("x-cashier-session",&cashier.token)
                .json(&serde_json::json!({"target_store_id":target,"product_id":product,"delta":1,"reason":"master_adjustment"}))
                .send().await.unwrap().status();
            assert_eq!(status, StatusCode::FORBIDDEN);
        }
    }
    let reporter = login_account(&server.base_url, "scope-sat", "reporter", "password-123").await;
    let all: SalesReportResponseDto = http
        .get(&report)
        .bearer_auth("scope-sat")
        .header("x-cashier-session", &reporter.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(all.total_net_revenue_cents, 700);
    assert_eq!(all.individual_sales.len(), 2);
    assert_eq!(all.individual_sales[0].folio.as_deref(), Some("SCOPE"));
    assert_eq!(all.individual_sales[1].folio.as_deref(), Some("SCOPE"));
    assert_ne!(all.individual_sales[0].tx_id, all.individual_sales[1].tx_id);
    assert_eq!(all.individual_sales[0].occurred_at_utc, all.individual_sales[1].occurred_at_utc);
    assert!(all.individual_sales[0].store_id < all.individual_sales[1].store_id);
    assert_eq!(
        http.get(format!("{admin}/inventory/{host}"))
            .bearer_auth("scope-sat")
            .header("x-cashier-session", &reporter.token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let adjuster = login_account(&server.base_url, "scope-sat", "adjuster", "password-123").await;
    assert_eq!(http.post(format!("{admin}/inventory/adjust")).bearer_auth("scope-sat").header("x-cashier-session",&adjuster.token)
        .json(&serde_json::json!({"target_store_id":host,"product_id":product,"delta":1,"reason":"master_adjustment"}))
        .send().await.unwrap().status(),StatusCode::OK);
    let qty: i64 = sqlx::query_scalar(
        "SELECT quantity FROM store_inventory WHERE store_id=$1 AND product_id=$2",
    )
    .bind(host)
    .bind(product)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(qty, 42);
    db.drop_db().await;
}

#[tokio::test]
async fn test_post_logout_offline_event_quarantined_in_disputed_events() {
    let db = TestDb::create().await;
    let state = AppState::new(db.pool.clone()).with_admin_token("post-logout-admin");
    let server = spawn_server(state).await;
    let http = reqwest::Client::new();
    let sat_id = Uuid::new_v4();
    register_store(
        &http,
        &server.base_url,
        "post-logout-admin",
        sat_id,
        "SAT-LO",
        "Sucursal Logout",
        StoreRole::Satellite,
        "sat-logout-tok",
    )
    .await;
    let session = enroll(&db.pool, &server.base_url, "sat-logout-tok").await;
    http.post(format!("{}/api/v1/accounts/logout", server.base_url))
        .bearer_auth("sat-logout-tok")
        .header("x-cashier-session", &session.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let logged_out: DateTime<Utc> = sqlx::query_scalar(
        "SELECT logged_out FROM cashier_sessions WHERE account_id = $1 AND store_id = $2 ORDER BY issued_at DESC LIMIT 1",
    )
    .bind(session.account.id)
    .bind(sat_id)
    .fetch_one(&db.pool)
    .await
    .unwrap();

    let event_id = Uuid::new_v4();
    let prod_id = Uuid::new_v4();
    let req = signed(
        &session,
        &PushEventsRequest {
            protocol_version: SYNC_PROTOCOL_VERSION,
            store_id: sat_id,
            events: vec![SyncEnvelope {
                auth: None,
                event_id,
                origin_store_id: sat_id,
                origin_role: StoreRole::Satellite,
                occurred_at: logged_out + Duration::seconds(2),
                event: SyncEvent::ProductUpserted(ProductUpsertPayload {
                    product_id: prod_id,
                    barcode: "750LOGOUT01".to_string(),
                    sku: Some("SKU-LO".to_string()),
                    name: "Producto Post Logout".to_string(),
                    label_text: None,
                    department_id: None,
                    department_name: Some("General".to_string()),
                    group_id: None,
                    size: None,
                    color: None,
                    cost_cents: Money(100),
                    price_cents: Money(200),
                    wholesale_cents: Money(200),
                    wholesale_min_qty: 1,
                    tracks_inventory: true,
                    min_stock: 0,
                    price_updated_at: logged_out + Duration::seconds(2),
                    price_updated_by_store_id: sat_id,
                    is_active: true,
                    origin_type: None,
                }),
            }],
        },
    );
    let resp: PushEventsResponse = http
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth("sat-logout-tok")
        .json(&req)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(resp.results[0].status, PushEventStatus::Quarantined);
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM disputed_events WHERE event_id = $1")
        .bind(event_id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
    db.drop_db().await;
}

#[tokio::test]
async fn product_label_text_syncs_bidirectionally_and_survives_price_update() {
    let db = TestDb::create().await;
    let state = AppState::new(db.pool.clone()).with_admin_token("admin-tok-label");
    let server = spawn_server(state).await;
    let http = reqwest::Client::new();

    let store_a = Uuid::new_v4();
    let store_b = Uuid::new_v4();
    register_store(&http, &server.base_url, "admin-tok-label", store_a, "STORE-A", "Tienda A", StoreRole::Master, "tok-a").await;
    register_store(&http, &server.base_url, "admin-tok-label", store_b, "STORE-B", "Tienda B", StoreRole::Satellite, "tok-b").await;
    let admin = enroll(&db.pool, &server.base_url, "tok-a").await;

    let prod_id = Uuid::new_v4();
    let t0 = Utc::now() - Duration::seconds(10);
    let t1 = Utc::now();

    let upsert = signed(&admin, &PushEventsRequest {
        protocol_version: SYNC_PROTOCOL_VERSION,
        store_id: store_a,
        events: vec![SyncEnvelope {
            auth: None,
            event_id: Uuid::new_v4(),
            origin_store_id: store_a,
            origin_role: StoreRole::Master,
            occurred_at: t0,
            event: SyncEvent::ProductUpserted(ProductUpsertPayload {
                product_id: prod_id,
                barcode: "01000328".to_string(),
                sku: Some("LBL-01".to_string()),
                name: "Pantalón Niño Mezclilla".to_string(),
                label_text: Some("PANTALON NIÑO 32".to_string()),
                department_id: None,
                department_name: None,
                group_id: None,
                size: Some("32".to_string()),
                color: None,
                cost_cents: Money(10_000),
                price_cents: Money(32_000),
                wholesale_cents: Money(28_000),
                wholesale_min_qty: 3,
                tracks_inventory: true,
                min_stock: 1,
                price_updated_at: t0,
                price_updated_by_store_id: store_a,
                is_active: true,
                origin_type: None,
            }),
        }],
    });
    let r: PushEventsResponse = http.post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth("tok-a").json(&upsert).send().await.unwrap().json().await.unwrap();
    assert_eq!(r.results[0].status, PushEventStatus::Accepted);

    let price_upd = signed(&admin, &PushEventsRequest {
        protocol_version: SYNC_PROTOCOL_VERSION,
        store_id: store_a,
        events: vec![SyncEnvelope {
            auth: None,
            event_id: Uuid::new_v4(),
            origin_store_id: store_a,
            origin_role: StoreRole::Master,
            occurred_at: t1,
            event: SyncEvent::PriceUpdated(PriceUpdatePayload {
                product_id: prod_id,
                old_price_cents: Money(32_000),
                new_price_cents: Money(39_900),
                old_wholesale_cents: Money(28_000),
                new_wholesale_cents: Money(35_000),
                changed_by_store_id: store_a,
                changed_by_cashier_id: None,
                changed_at: t1,
            }),
        }],
    });
    let r2: PushEventsResponse = http.post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth("tok-a").json(&price_upd).send().await.unwrap().json().await.unwrap();
    assert_eq!(r2.results[0].status, PushEventStatus::Accepted);

    let pg_label: Option<String> = sqlx::query_scalar("SELECT label_text FROM products WHERE id = $1")
        .bind(prod_id).fetch_one(&db.pool).await.unwrap();
    assert_eq!(pg_label.as_deref(), Some("PANTALON NIÑO 32"));

    let pull: PullEventsResponse = http.get(format!("{}/api/v1/sync/pull?since_seq=0", server.base_url))
        .bearer_auth("tok-b").send().await.unwrap().json().await.unwrap();
    let sqlite_b = init_sqlite_store();
    apply_pull_events_to_sqlite(&sqlite_b, &pull.events);
    let (lbl, price): (Option<String>, i64) = sqlite_b
        .query_row("SELECT label_text, price_cents FROM products WHERE id = ?1", params![prod_id.to_string()], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!(lbl.as_deref(), Some("PANTALON NIÑO 32"));
    assert_eq!(price, 39_900);
    db.drop_db().await;
}

#[tokio::test]
async fn test_layaway_multileg_open_payment_payoff_and_invalid_leg_quarantine() {
    use pos_core::sync::protocol::{
        LayawayItemPayload, LayawayOpenedPayload, LayawayPaymentLegPayload, LayawayPaymentPayload,
    };

    let db = TestDb::create().await;
    let server =
        spawn_server(AppState::new(db.pool.clone()).with_admin_token("admin-tok-ml")).await;
    let http = reqwest::Client::new();

    let store_id = Uuid::new_v4();
    register_store(
        &http,
        &server.base_url,
        "admin-tok-ml",
        store_id,
        "ML-1",
        "Tienda MultiLeg",
        StoreRole::Master,
        "tok-ml",
    )
    .await;
    let admin = enroll(&db.pool, &server.base_url, "tok-ml").await;

    let prod_id = Uuid::new_v4();
    let t0 = Utc::now() - Duration::seconds(5);
    insert_test_product(
        &db.pool,
        prod_id,
        "750111000001",
        "SKU-ML-1",
        "Tenis MultiLeg",
        None,
        Some("Negro"),
        Some("27"),
        20_000,
        store_id,
        t0,
    )
    .await;
    sqlx::query("INSERT INTO store_inventory (store_id, product_id, quantity) VALUES ($1, $2, 10)")
        .bind(store_id)
        .bind(prod_id)
        .execute(&db.pool)
        .await
        .unwrap();

    let layaway_id = Uuid::new_v4();
    let client_id = Uuid::new_v4();
    let open_event_id = Uuid::new_v4();
    let open_leg_cash = Uuid::new_v4();
    let open_leg_card = Uuid::new_v4();
    let opened_at = Utc::now();

    let open_req = signed(
        &admin,
        &PushEventsRequest {
            protocol_version: SYNC_PROTOCOL_VERSION,
            store_id,
            events: vec![SyncEnvelope {
                auth: None,
                event_id: open_event_id,
                origin_store_id: store_id,
                origin_role: StoreRole::Master,
                occurred_at: opened_at,
                event: SyncEvent::LayawayOpened(LayawayOpenedPayload {
                    layaway_id,
                    store_id,
                    client_id,
                    client_name_snapshot: "Ana MultiLeg".to_string(),
                    client_phone: Some("555-0001".to_string()),
                    client_phone_snapshot: Some("555-0002".to_string()),
                    ticket_number: Some("AP-ML-1".to_string()),
                    total_cents: Money(40_000),
                    initial_payment_cents: Money(15_000),
                    initial_payment: None,
                    initial_payments: vec![
                        LayawayPaymentLegPayload {
                            payment_id: open_leg_cash,
                            payment_method: "cash".to_string(),
                            amount_cents: Money(10_000),
                            tendered_cents: Money(12_000),
                            change_cents: Money(2_000),
                            reference: None,
                        },
                        LayawayPaymentLegPayload {
                            payment_id: open_leg_card,
                            payment_method: "card".to_string(),
                            amount_cents: Money(5_000),
                            tendered_cents: Money(5_000),
                            change_cents: Money(0),
                            reference: Some("AUTH-123".to_string()),
                        },
                    ],
                    remaining_cents: Money(25_000),
                    cashier_id: None,
                    opened_at,
                    items: vec![LayawayItemPayload {
                        product_id: prod_id,
                        barcode_snapshot: "750111000001".to_string(),
                        product_name_snapshot: "Tenis MultiLeg".to_string(),
                        quantity: 2,
                        unit_price_cents: Money(20_000),
                        line_total_cents: Money(40_000),
                        size_snapshot: Some("27".to_string()),
                        color_snapshot: Some("Negro".to_string()),
                    }],
                }),
            }],
        },
    );
    let open_res: PushEventsResponse = http
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth("tok-ml")
        .json(&open_req)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(open_res.results[0].status, PushEventStatus::Accepted);

    let phone_snap: Option<String> =
        sqlx::query_scalar("SELECT client_phone_snapshot FROM layaways WHERE id = $1")
            .bind(layaway_id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(phone_snap.as_deref(), Some("555-0002"));

    let (size_snap, color_snap): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT size_snapshot, color_snapshot FROM layaway_items WHERE layaway_id = $1",
    )
    .bind(layaway_id)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(size_snap.as_deref(), Some("27"));
    assert_eq!(color_snap.as_deref(), Some("Negro"));

    let open_legs_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM layaway_payments WHERE layaway_id = $1 AND batch_id = $2",
    )
    .bind(layaway_id)
    .bind(open_event_id)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(open_legs_count, 2);

    // Invalid legs must be quarantined: non-cash change > 0 on LayawayOpened
    let bad_open_card_change = Uuid::new_v4();
    let bad_open_sum = Uuid::new_v4();
    let bad_pay_card_change = Uuid::new_v4();
    let bad_pay_sum = Uuid::new_v4();
    let bad_req = signed(
        &admin,
        &PushEventsRequest {
            protocol_version: SYNC_PROTOCOL_VERSION,
            store_id,
            events: vec![
                SyncEnvelope {
                    auth: None,
                    event_id: bad_open_card_change,
                    origin_store_id: store_id,
                    origin_role: StoreRole::Master,
                    occurred_at: Utc::now(),
                    event: SyncEvent::LayawayOpened(LayawayOpenedPayload {
                        layaway_id: Uuid::new_v4(),
                        store_id,
                        client_id: Uuid::new_v4(),
                        client_name_snapshot: "Bad Card".to_string(),
                        client_phone: None,
                        client_phone_snapshot: None,
                        ticket_number: Some("AP-BAD-1".to_string()),
                        total_cents: Money(10_000),
                        initial_payment_cents: Money(5_000),
                        initial_payment: None,
                        initial_payments: vec![LayawayPaymentLegPayload {
                            payment_id: Uuid::new_v4(),
                            payment_method: "card".to_string(),
                            amount_cents: Money(5_000),
                            tendered_cents: Money(5_500),
                            change_cents: Money(500),
                            reference: Some("BAD".to_string()),
                        }],
                        remaining_cents: Money(5_000),
                        cashier_id: None,
                        opened_at: Utc::now(),
                        items: vec![LayawayItemPayload {
                            product_id: prod_id,
                            barcode_snapshot: "750111000001".to_string(),
                            product_name_snapshot: "Tenis MultiLeg".to_string(),
                            quantity: 1,
                            unit_price_cents: Money(10_000),
                            line_total_cents: Money(10_000),
                            size_snapshot: None,
                            color_snapshot: None,
                        }],
                    }),
                },
                SyncEnvelope {
                    auth: None,
                    event_id: bad_open_sum,
                    origin_store_id: store_id,
                    origin_role: StoreRole::Master,
                    occurred_at: Utc::now(),
                    event: SyncEvent::LayawayOpened(LayawayOpenedPayload {
                        layaway_id: Uuid::new_v4(),
                        store_id,
                        client_id: Uuid::new_v4(),
                        client_name_snapshot: "Bad Sum".to_string(),
                        client_phone: None,
                        client_phone_snapshot: None,
                        ticket_number: Some("AP-BAD-2".to_string()),
                        total_cents: Money(10_000),
                        initial_payment_cents: Money(5_000),
                        initial_payment: None,
                        initial_payments: vec![LayawayPaymentLegPayload {
                            payment_id: Uuid::new_v4(),
                            payment_method: "cash".to_string(),
                            amount_cents: Money(4_000),
                            tendered_cents: Money(4_000),
                            change_cents: Money(0),
                            reference: None,
                        }],
                        remaining_cents: Money(5_000),
                        cashier_id: None,
                        opened_at: Utc::now(),
                        items: vec![LayawayItemPayload {
                            product_id: prod_id,
                            barcode_snapshot: "750111000001".to_string(),
                            product_name_snapshot: "Tenis MultiLeg".to_string(),
                            quantity: 1,
                            unit_price_cents: Money(10_000),
                            line_total_cents: Money(10_000),
                            size_snapshot: None,
                            color_snapshot: None,
                        }],
                    }),
                },
                SyncEnvelope {
                    auth: None,
                    event_id: bad_pay_card_change,
                    origin_store_id: store_id,
                    origin_role: StoreRole::Master,
                    occurred_at: Utc::now(),
                    event: SyncEvent::LayawayPaymentRecorded(LayawayPaymentPayload {
                        payment_id: Uuid::new_v4(),
                        layaway_id,
                        store_id,
                        client_id: Some(client_id),
                        amount_cents: Money(5_000),
                        new_paid_cents: Money(20_000),
                        new_remaining_cents: Money(20_000),
                        payment_method: "mixed".to_string(),
                        reference: None,
                        cashier_id: None,
                        paid_at: Utc::now(),
                        completed: false,
                        deduct_stock: false,
                        delete_client: false,
                        batch_id: Some(Uuid::new_v4()),
                        legs: vec![LayawayPaymentLegPayload {
                            payment_id: Uuid::new_v4(),
                            payment_method: "transfer".to_string(),
                            amount_cents: Money(5_000),
                            tendered_cents: Money(5_100),
                            change_cents: Money(100),
                            reference: Some("SPEI-BAD".to_string()),
                        }],
                    }),
                },
                SyncEnvelope {
                    auth: None,
                    event_id: bad_pay_sum,
                    origin_store_id: store_id,
                    origin_role: StoreRole::Master,
                    occurred_at: Utc::now(),
                    event: SyncEvent::LayawayPaymentRecorded(LayawayPaymentPayload {
                        payment_id: Uuid::new_v4(),
                        layaway_id,
                        store_id,
                        client_id: Some(client_id),
                        amount_cents: Money(5_000),
                        new_paid_cents: Money(20_000),
                        new_remaining_cents: Money(20_000),
                        payment_method: "mixed".to_string(),
                        reference: None,
                        cashier_id: None,
                        paid_at: Utc::now(),
                        completed: false,
                        deduct_stock: false,
                        delete_client: false,
                        batch_id: Some(Uuid::new_v4()),
                        legs: vec![LayawayPaymentLegPayload {
                            payment_id: Uuid::new_v4(),
                            payment_method: "cash".to_string(),
                            amount_cents: Money(4_500),
                            tendered_cents: Money(4_500),
                            change_cents: Money(0),
                            reference: None,
                        }],
                    }),
                },
            ],
        },
    );
    let bad_res: PushEventsResponse = http
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth("tok-ml")
        .json(&bad_req)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    for r in &bad_res.results {
        assert_eq!(r.status, PushEventStatus::Quarantined);
    }

    // Valid multi-leg payoff with explicit batch_id deducts stock once & deletes client
    let batch_id = Uuid::new_v4();
    let pay_event_id = Uuid::new_v4();
    let pay_leg_1 = Uuid::new_v4();
    let pay_leg_2 = Uuid::new_v4();
    let pay_req = signed(
        &admin,
        &PushEventsRequest {
            protocol_version: SYNC_PROTOCOL_VERSION,
            store_id,
            events: vec![SyncEnvelope {
                auth: None,
                event_id: pay_event_id,
                origin_store_id: store_id,
                origin_role: StoreRole::Master,
                occurred_at: Utc::now(),
                event: SyncEvent::LayawayPaymentRecorded(LayawayPaymentPayload {
                    payment_id: pay_leg_1,
                    layaway_id,
                    store_id,
                    client_id: Some(client_id),
                    amount_cents: Money(25_000),
                    new_paid_cents: Money(40_000),
                    new_remaining_cents: Money(0),
                    payment_method: "mixed".to_string(),
                    reference: None,
                    cashier_id: None,
                    paid_at: Utc::now(),
                    completed: true,
                    deduct_stock: true,
                    delete_client: true,
                    batch_id: Some(batch_id),
                    legs: vec![
                        LayawayPaymentLegPayload {
                            payment_id: pay_leg_1,
                            payment_method: "cash".to_string(),
                            amount_cents: Money(15_000),
                            tendered_cents: Money(20_000),
                            change_cents: Money(5_000),
                            reference: None,
                        },
                        LayawayPaymentLegPayload {
                            payment_id: pay_leg_2,
                            payment_method: "transfer".to_string(),
                            amount_cents: Money(10_000),
                            tendered_cents: Money(10_000),
                            change_cents: Money(0),
                            reference: Some("SPEI-OK".to_string()),
                        },
                    ],
                }),
            }],
        },
    );
    let pay_res: PushEventsResponse = http
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth("tok-ml")
        .json(&pay_req)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pay_res.results[0].status, PushEventStatus::Accepted);

    let batch_legs_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM layaway_payments WHERE layaway_id = $1 AND batch_id = $2",
    )
    .bind(layaway_id)
    .bind(batch_id)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(batch_legs_count, 2);

    let stock_after_payoff: i64 = sqlx::query_scalar(
        "SELECT quantity FROM store_inventory WHERE store_id = $1 AND product_id = $2",
    )
    .bind(store_id)
    .bind(prod_id)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(stock_after_payoff, 8);

    // Replay same event_id: Duplicate and stock stays 8
    let replay_res: PushEventsResponse = http
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth("tok-ml")
        .json(&pay_req)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(replay_res.results[0].status, PushEventStatus::Duplicate);

    let stock_after_replay: i64 = sqlx::query_scalar(
        "SELECT quantity FROM store_inventory WHERE store_id = $1 AND product_id = $2",
    )
    .bind(store_id)
    .bind(prod_id)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(stock_after_replay, 8);

    // Client deleted when no other open layaways remain
    let client_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM clients WHERE id = $1)")
            .bind(client_id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert!(!client_exists);

    let (status, stock_deducted): (String, bool) =
        sqlx::query_as("SELECT status, stock_already_deducted FROM layaways WHERE id = $1")
            .bind(layaway_id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(status, "paid");
    assert!(stock_deducted);

    db.drop_db().await;
}

#[tokio::test]
async fn test_layaway_cancelled_expiry_boundaries_stock_restore_idempotency_and_grant() {
    use pos_core::accounts::hash_password;
    use pos_core::sync::protocol::{LayawayCancelledPayload, LayawayItemPayload, LayawayOpenedPayload};

    let db = TestDb::create().await;
    let server =
        spawn_server(AppState::new(db.pool.clone()).with_admin_token("admin-tok-lc")).await;
    let http = reqwest::Client::new();

    let store_id = Uuid::new_v4();
    register_store(
        &http,
        &server.base_url,
        "admin-tok-lc",
        store_id,
        "LC-1",
        "Tienda Cancel",
        StoreRole::Master,
        "tok-lc",
    )
    .await;
    let admin = enroll(&db.pool, &server.base_url, "tok-lc").await;

    // Cashier with ONLY "layaways" grant (no PIN required)
    let verifier = hash_password("layaway-pass").unwrap();
    sqlx::query(
        "INSERT INTO cashier_accounts(id,username,password_hash,grants,enabled) VALUES($1,$2,$3,$4,true)",
    )
    .bind(Uuid::new_v4())
    .bind("apartados_only")
    .bind(&verifier)
    .bind(&["layaways"][..])
    .execute(&db.pool)
    .await
    .unwrap();
    let layaway_cashier = login_account(&server.base_url, "tok-lc", "apartados_only", "layaway-pass").await;

    let prod_migrated = Uuid::new_v4();
    let prod_ordinary = Uuid::new_v4();
    let t0 = Utc::now() - Duration::seconds(5);
    insert_test_product(
        &db.pool,
        prod_migrated,
        "750222000001",
        "SKU-MIG",
        "Migrado",
        None,
        None,
        None,
        15_000,
        store_id,
        t0,
    )
    .await;
    insert_test_product(
        &db.pool,
        prod_ordinary,
        "750222000002",
        "SKU-ORD",
        "Ordinario",
        None,
        None,
        None,
        15_000,
        store_id,
        t0,
    )
    .await;
    // Migrated starts at 8 (2 already deducted from 10); ordinary starts at 10 (un-deducted)
    sqlx::query("INSERT INTO store_inventory (store_id, product_id, quantity) VALUES ($1, $2, 8), ($1, $3, 10)")
        .bind(store_id)
        .bind(prod_migrated)
        .bind(prod_ordinary)
        .execute(&db.pool)
        .await
        .unwrap();

    let layaway_mig = Uuid::new_v4();
    let client_mig = Uuid::new_v4();
    let layaway_ord = Uuid::new_v4();
    let client_ord = Uuid::new_v4();
    let now = Utc::now();

    let open_req = signed(
        &admin,
        &PushEventsRequest {
            protocol_version: SYNC_PROTOCOL_VERSION,
            store_id,
            events: vec![
                SyncEnvelope {
                    auth: None,
                    event_id: Uuid::new_v4(),
                    origin_store_id: store_id,
                    origin_role: StoreRole::Master,
                    occurred_at: now,
                    event: SyncEvent::LayawayOpened(LayawayOpenedPayload {
                        layaway_id: layaway_mig,
                        store_id,
                        client_id: client_mig,
                        client_name_snapshot: "Cliente Migrado".to_string(),
                        client_phone: None,
                        client_phone_snapshot: None,
                        ticket_number: Some("AP-MIG-1".to_string()),
                        total_cents: Money(30_000),
                        initial_payment_cents: Money(10_000),
                        initial_payment: None,
                        initial_payments: vec![],
                        remaining_cents: Money(20_000),
                        cashier_id: None,
                        opened_at: now,
                        items: vec![LayawayItemPayload {
                            product_id: prod_migrated,
                            barcode_snapshot: "750222000001".to_string(),
                            product_name_snapshot: "Migrado".to_string(),
                            quantity: 2,
                            unit_price_cents: Money(15_000),
                            line_total_cents: Money(30_000),
                            size_snapshot: None,
                            color_snapshot: None,
                        }],
                    }),
                },
                SyncEnvelope {
                    auth: None,
                    event_id: Uuid::new_v4(),
                    origin_store_id: store_id,
                    origin_role: StoreRole::Master,
                    occurred_at: now,
                    event: SyncEvent::LayawayOpened(LayawayOpenedPayload {
                        layaway_id: layaway_ord,
                        store_id,
                        client_id: client_ord,
                        client_name_snapshot: "Cliente Ordinario".to_string(),
                        client_phone: None,
                        client_phone_snapshot: None,
                        ticket_number: Some("AP-ORD-1".to_string()),
                        total_cents: Money(30_000),
                        initial_payment_cents: Money(10_000),
                        initial_payment: None,
                        initial_payments: vec![],
                        remaining_cents: Money(20_000),
                        cashier_id: None,
                        opened_at: now,
                        items: vec![LayawayItemPayload {
                            product_id: prod_ordinary,
                            barcode_snapshot: "750222000002".to_string(),
                            product_name_snapshot: "Ordinario".to_string(),
                            quantity: 2,
                            unit_price_cents: Money(15_000),
                            line_total_cents: Money(30_000),
                            size_snapshot: None,
                            color_snapshot: None,
                        }],
                    }),
                },
            ],
        },
    );
    let open_res: PushEventsResponse = http
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth("tok-lc")
        .json(&open_req)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(open_res
        .results
        .iter()
        .all(|r| r.status == PushEventStatus::Accepted));

    // Mark migrated layaway as stock_already_deducted = TRUE and opened 60 days ago
    sqlx::query(
        "UPDATE layaways SET stock_already_deducted = TRUE, opened_at = $2 WHERE id = $1",
    )
    .bind(layaway_mig)
    .bind(now - Duration::days(60))
    .execute(&db.pool)
    .await
    .unwrap();

    // Day 60 expired_return must be rejected (quarantined)
    let cancel_60 = signed(
        &layaway_cashier,
        &PushEventsRequest {
            protocol_version: SYNC_PROTOCOL_VERSION,
            store_id,
            events: vec![SyncEnvelope {
                auth: None,
                event_id: Uuid::new_v4(),
                origin_store_id: store_id,
                origin_role: StoreRole::Master,
                occurred_at: now,
                event: SyncEvent::LayawayCancelled(LayawayCancelledPayload {
                    layaway_id: layaway_mig,
                    store_id,
                    cancelled_at: now,
                    reason: Some("expired_return".to_string()),
                    cashier_id: None,
                    cashier_name: Some("Cajero".to_string()),
                    stock_effect: None,
                    stock_restored: None,
                }),
            }],
        },
    );
    let res_60: PushEventsResponse = http
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth("tok-lc")
        .json(&cancel_60)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(res_60.results[0].status, PushEventStatus::Quarantined);

    // Day 61 expired_return accepted with only "layaways" grant (no PIN)
    sqlx::query("UPDATE layaways SET opened_at = $2 WHERE id = $1")
        .bind(layaway_mig)
        .bind(now - Duration::days(61))
        .execute(&db.pool)
        .await
        .unwrap();

    let cancel_61_event_id = Uuid::new_v4();
    let cancel_61 = signed(
        &layaway_cashier,
        &PushEventsRequest {
            protocol_version: SYNC_PROTOCOL_VERSION,
            store_id,
            events: vec![SyncEnvelope {
                auth: None,
                event_id: cancel_61_event_id,
                origin_store_id: store_id,
                origin_role: StoreRole::Master,
                occurred_at: now,
                event: SyncEvent::LayawayCancelled(LayawayCancelledPayload {
                    layaway_id: layaway_mig,
                    store_id,
                    cancelled_at: now,
                    reason: Some("expired_return".to_string()),
                    cashier_id: None,
                    cashier_name: Some("Cajero".to_string()),
                    stock_effect: None,
                    stock_restored: None,
                }),
            }],
        },
    );
    let res_61: PushEventsResponse = http
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth("tok-lc")
        .json(&cancel_61)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(res_61.results[0].status, PushEventStatus::Accepted);

    let mig_qty_once: i64 = sqlx::query_scalar(
        "SELECT quantity FROM store_inventory WHERE store_id = $1 AND product_id = $2",
    )
    .bind(store_id)
    .bind(prod_migrated)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(mig_qty_once, 10);

    // Replay same event_id AND push a fresh event_id: stock MUST stay 10 (never 12)
    let replay_same: PushEventsResponse = http
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth("tok-lc")
        .json(&cancel_61)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(replay_same.results[0].status, PushEventStatus::Duplicate);

    let cancel_61_dup_event = Uuid::new_v4();
    let cancel_61_dup = signed(
        &layaway_cashier,
        &PushEventsRequest {
            protocol_version: SYNC_PROTOCOL_VERSION,
            store_id,
            events: vec![SyncEnvelope {
                auth: None,
                event_id: cancel_61_dup_event,
                origin_store_id: store_id,
                origin_role: StoreRole::Master,
                occurred_at: now,
                event: SyncEvent::LayawayCancelled(LayawayCancelledPayload {
                    layaway_id: layaway_mig,
                    store_id,
                    cancelled_at: now,
                    reason: Some("expired_return".to_string()),
                    cashier_id: None,
                    cashier_name: Some("Cajero".to_string()),
                    stock_effect: None,
                    stock_restored: None,
                }),
            }],
        },
    );
    let replay_new: PushEventsResponse = http
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth("tok-lc")
        .json(&cancel_61_dup)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(replay_new.results[0].status, PushEventStatus::Accepted);

    let mig_qty_final: i64 = sqlx::query_scalar(
        "SELECT quantity FROM store_inventory WHERE store_id = $1 AND product_id = $2",
    )
    .bind(store_id)
    .bind(prod_migrated)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(mig_qty_final, 10);

    let mig_reason: String =
        sqlx::query_scalar("SELECT reason FROM inventory_movements WHERE reference_id = $1")
            .bind(layaway_mig)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(mig_reason, "layaway_cancelled");

    let mig_effect: String =
        sqlx::query_scalar("SELECT closed_stock_effect FROM layaways WHERE id = $1")
            .bind(layaway_mig)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(mig_effect, "restored_deducted_stock");

    let mig_event_json: serde_json::Value =
        sqlx::query_scalar("SELECT payload_json FROM sync_events WHERE event_id = $1")
            .bind(cancel_61_event_id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(
        mig_event_json["data"]["stock_restored"],
        serde_json::json!(true)
    );
    assert_eq!(
        mig_event_json["data"]["stock_effect"],
        serde_json::json!("restored_deducted_stock")
    );
    let dup_event_json: serde_json::Value =
        sqlx::query_scalar("SELECT payload_json FROM sync_events WHERE event_id = $1")
            .bind(cancel_61_dup_event)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(
        dup_event_json["data"]["stock_restored"],
        serde_json::json!(false)
    );
    assert_eq!(
        dup_event_json["data"]["stock_effect"],
        serde_json::json!("no_stock_change")
    );

    // Ordinary un-deducted layaway cancel does NOT add stock (reservation_released)
    let cancel_ord_event_id = Uuid::new_v4();
    let cancel_ord = signed(
        &layaway_cashier,
        &PushEventsRequest {
            protocol_version: SYNC_PROTOCOL_VERSION,
            store_id,
            events: vec![SyncEnvelope {
                auth: None,
                event_id: cancel_ord_event_id,
                origin_store_id: store_id,
                origin_role: StoreRole::Master,
                occurred_at: now,
                event: SyncEvent::LayawayCancelled(LayawayCancelledPayload {
                    layaway_id: layaway_ord,
                    store_id,
                    cancelled_at: now,
                    reason: Some("cancelled".to_string()),
                    cashier_id: None,
                    cashier_name: Some("Cajero".to_string()),
                    stock_effect: None,
                    stock_restored: None,
                }),
            }],
        },
    );
    let res_ord: PushEventsResponse = http
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth("tok-lc")
        .json(&cancel_ord)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(res_ord.results[0].status, PushEventStatus::Accepted);

    let ord_qty: i64 = sqlx::query_scalar(
        "SELECT quantity FROM store_inventory WHERE store_id = $1 AND product_id = $2",
    )
    .bind(store_id)
    .bind(prod_ordinary)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(ord_qty, 10);

    let ord_mov_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM inventory_movements WHERE reference_id = $1")
            .bind(layaway_ord)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(ord_mov_count, 0);

    let ord_effect: String =
        sqlx::query_scalar("SELECT closed_stock_effect FROM layaways WHERE id = $1")
            .bind(layaway_ord)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(ord_effect, "reservation_released");

    // Client records retained on both expired_return and cancelled
    for cid in [client_mig, client_ord] {
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM clients WHERE id = $1)")
            .bind(cid)
            .fetch_one(&db.pool)
            .await
            .unwrap();
        assert!(exists);
    }

    db.drop_db().await;
}

#[tokio::test]
async fn test_admin_inventory_reports_apartados_reserved_and_available_qty() {
    use master_server::routes::admin::StoreInventoryRow;

    let db = TestDb::create().await;
    let server =
        spawn_server(AppState::new(db.pool.clone()).with_admin_token("admin-tok-inv")).await;
    let http = reqwest::Client::new();

    let store_id = Uuid::new_v4();
    register_store(
        &http,
        &server.base_url,
        "admin-tok-inv",
        store_id,
        "INV-1",
        "Tienda Inv",
        StoreRole::Master,
        "tok-inv",
    )
    .await;
    let admin = enroll(&db.pool, &server.base_url, "tok-inv").await;

    let now = Utc::now();
    let prod_ord = Uuid::new_v4();
    let prod_mig = Uuid::new_v4();
    insert_test_product(
        &db.pool,
        prod_ord,
        "750333000001",
        "SKU-INV-ORD",
        "Ordinario Hold",
        None,
        None,
        None,
        10_000,
        store_id,
        now,
    )
    .await;
    insert_test_product(
        &db.pool,
        prod_mig,
        "750333000002",
        "SKU-INV-MIG",
        "Migrado Hold",
        None,
        None,
        None,
        10_000,
        store_id,
        now,
    )
    .await;
    // Ordinary: 10 on hand, 2 un-deducted reserved -> 8 available
    // Migrated: 8 on hand, 2 deducted apartados, 0 un-deducted -> 8 available
    sqlx::query("INSERT INTO store_inventory (store_id, product_id, quantity) VALUES ($1, $2, 10), ($1, $3, 8)")
        .bind(store_id)
        .bind(prod_ord)
        .bind(prod_mig)
        .execute(&db.pool)
        .await
        .unwrap();

    for (prod_id, deducted) in [(prod_ord, false), (prod_mig, true)] {
        let layaway_id = Uuid::new_v4();
        let client_id = Uuid::new_v4();
        sqlx::query("INSERT INTO clients (id, store_id, full_name) VALUES ($1, $2, 'Cliente Hold')")
            .bind(client_id)
            .bind(store_id)
            .execute(&db.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO layaways (id, store_id, client_id, client_name_snapshot, total_cents, paid_cents, remaining_cents, status, opened_at, stock_already_deducted)
             VALUES ($1, $2, $3, 'Cliente Hold', 20000, 5000, 15000, 'open', $4, $5)",
        )
        .bind(layaway_id)
        .bind(store_id)
        .bind(client_id)
        .bind(now)
        .bind(deducted)
        .execute(&db.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO layaway_items (id, layaway_id, product_id, barcode_snapshot, product_name_snapshot, quantity, unit_price_cents, line_total_cents)
             VALUES ($1, $2, $3, '750', 'Hold', 2, 10000, 20000)",
        )
        .bind(Uuid::new_v4())
        .bind(layaway_id)
        .bind(prod_id)
        .execute(&db.pool)
        .await
        .unwrap();
    }

    for url in [
        format!("{}/api/v1/admin/inventory?store_id={store_id}", server.base_url),
        format!("{}/api/v1/admin/inventory/{store_id}", server.base_url),
    ] {
        let rows: Vec<StoreInventoryRow> = http
            .get(&url)
            .bearer_auth("tok-inv")
            .header("x-cashier-session", &admin.token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(rows.len(), 2);

        let ord = rows.iter().find(|r| r.product_id == prod_ord).unwrap();
        assert_eq!(ord.quantity, 10);
        assert_eq!(ord.apartados_qty, 2);
        assert_eq!(ord.reserved_un_deducted_qty, 2);
        assert_eq!(ord.available_qty, 8);

        let mig = rows.iter().find(|r| r.product_id == prod_mig).unwrap();
        assert_eq!(mig.quantity, 8);
        assert_eq!(mig.apartados_qty, 2);
        assert_eq!(mig.reserved_un_deducted_qty, 0);
        assert_eq!(mig.available_qty, 8);
    }

    // The grouped endpoint uses the same un-deducted reservation semantics and does not cap rows.
    sqlx::query(
        "INSERT INTO products(id,barcode,name,color,price_updated_at,price_updated_by_store_id)
         SELECT gen_random_uuid(), 'fixture-'||n, 'Jeans 32', 'STR BLEACH HS', $1, $2
         FROM generate_series(1,501) n",
    )
    .bind(now)
    .bind(store_id)
    .execute(&db.pool)
    .await
    .unwrap();

    let summary_url = format!("{}/api/v1/admin/reports/inventory", server.base_url);
    let response = http
        .get(&summary_url)
        .bearer_auth("tok-inv")
        .header("x-cashier-session", &admin.token)
        .query(&[("storeId", store_id.to_string()), ("groupBy", "color_tela".into())])
        .send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert!(status.is_success(), "{status}: {body}");
    let summary: pos_core::inventory_report::InventorySummaryResponse = serde_json::from_str(&body).unwrap();
    assert_eq!(summary.totals.sku_count, 503);
    assert!(summary.totals.stock_partial);
    assert_eq!(summary.totals.stock_qty, 18);
    assert_eq!(summary.totals.apartados_qty, 4);
    assert_eq!(summary.totals.reserved_un_deducted_qty, 2);
    assert_eq!(summary.totals.available_qty, 16);
    assert_eq!(summary.rows.iter().find(|g| g.label == "Stretch indigo").unwrap().items.len(), 501);

    let verifier = pos_core::accounts::hash_password("password-123").unwrap();
    sqlx::query("INSERT INTO cashier_accounts(id,username,password_hash,grants,enabled) VALUES($1,$2,$3,$4,true)")
        .bind(Uuid::new_v4()).bind("inventory-cashier").bind(&verifier).bind(&["stock_local"][..])
        .execute(&db.pool).await.unwrap();
    let cashier = login_account(&server.base_url,"tok-inv","inventory-cashier","password-123").await;
    let other_store_id = Uuid::new_v4();
    let rejected = http.get(&summary_url).bearer_auth("tok-inv")
        .header("x-cashier-session", &cashier.token)
        .query(&[("storeId",other_store_id.to_string())])
        .send().await.unwrap();
    assert_eq!(rejected.status(), StatusCode::FORBIDDEN);

    db.drop_db().await;
}

#[tokio::test]
async fn test_discounted_sale_sync_authorization_and_math_quarantine() {
    let db = TestDb::create().await;
    let server =
        spawn_server(AppState::new(db.pool.clone()).with_admin_token("admin-tok-disc")).await;
    let http = reqwest::Client::new();

    let store_id = Uuid::new_v4();
    register_store(
        &http,
        &server.base_url,
        "admin-tok-disc",
        store_id,
        "DISC-1",
        "Tienda Disc",
        StoreRole::Master,
        "tok-disc",
    )
    .await;
    let admin = enroll(&db.pool, &server.base_url, "tok-disc").await;

    let verifier = pos_core::accounts::hash_password("password-123").unwrap();
    sqlx::query("INSERT INTO cashier_accounts(id,username,password_hash,grants,enabled) VALUES($1,$2,$3,$4,true)")
        .bind(Uuid::new_v4())
        .bind("disc-cashier")
        .bind(&verifier)
        .bind(&["checkout"][..])
        .execute(&db.pool)
        .await
        .unwrap();
    let cashier = login_account(&server.base_url, "tok-disc", "disc-cashier", "password-123").await;

    let now = Utc::now();
    let prod_id = Uuid::new_v4();
    insert_test_product(
        &db.pool,
        prod_id,
        "750444000001",
        "SKU-DISC-1",
        "Camisa Disc",
        None,
        None,
        None,
        10_000,
        store_id,
        now,
    )
    .await;
    sqlx::query("INSERT INTO store_inventory (store_id, product_id, quantity) VALUES ($1, $2, 20)")
        .bind(store_id)
        .bind(prod_id)
        .execute(&db.pool)
        .await
        .unwrap();

    let make_sale = |ticket_no: &str,
                     subtotal: i64,
                     discount: i64,
                     total: i64,
                     line_discount: i64,
                     line_total: i64,
                     auth_by: Option<&str>| {
        SyncEnvelope {
            auth: None,
            event_id: Uuid::new_v4(),
            origin_store_id: store_id,
            origin_role: StoreRole::Master,
            occurred_at: now,
            event: SyncEvent::SaleCompleted(SaleCompletedPayload {
                ticket_id: Uuid::new_v4(),
                store_id,
                ticket_number: ticket_no.to_string(),
                cashier_id: None,
                subtotal_cents: Money(subtotal),
                discount_cents: Money(discount),
                total_cents: Money(total),
                sold_at: now,
                items: vec![SaleLinePayload {
                    product_id: prod_id,
                    barcode_snapshot: "750444000001".to_string(),
                    product_name_snapshot: "Camisa Disc".to_string(),
                    quantity: 1,
                    unit_price_cents: Money(10_000),
                    discount_cents: Money(line_discount),
                    line_total_cents: Money(line_total),
                    used_wholesale: false,
                }],
                payments: vec![MixedPaymentPayload {
                    payment_method: "cash".to_string(),
                    amount_cents: Money(total),
                    tendered_cents: Money(total),
                    change_cents: Money::ZERO,
                    reference: None,
                }],
                discount_authorized_by: auth_by.map(str::to_string),
            }),
        }
    };

    let push_one = |sess: &Session, env: SyncEnvelope| {
        let http = http.clone();
        let url = format!("{}/api/v1/sync/push", server.base_url);
        let req = signed(
            sess,
            &PushEventsRequest {
                protocol_version: SYNC_PROTOCOL_VERSION,
                store_id,
                events: vec![env],
            },
        );
        async move {
            http.post(url)
                .bearer_auth("tok-disc")
                .json(&req)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<PushEventsResponse>()
                .await
                .unwrap()
        }
    };

    // 1. Admin direct discount without discount_authorized_by -> Accepted, not quarantined
    let e_admin_ok = make_sale("D-001", 10_000, 1_500, 8_500, 1_500, 8_500, None);
    let id_admin_ok = e_admin_ok.event_id;
    let r = push_one(&admin, e_admin_ok).await;
    assert_eq!(r.results[0].status, PushEventStatus::Accepted);

    // 2. Non-admin discount WITH discount_authorized_by -> Accepted, not quarantined
    let e_cashier_ok = make_sale(
        "D-002",
        10_000,
        1_000,
        9_000,
        1_000,
        9_000,
        Some("Admin Demo"),
    );
    let id_cashier_ok = e_cashier_ok.event_id;
    let r = push_one(&cashier, e_cashier_ok).await;
    assert_eq!(r.results[0].status, PushEventStatus::Accepted);

    // 3. Non-admin discount MISSING discount_authorized_by -> Quarantined
    let e_cashier_missing = make_sale("D-003", 10_000, 1_000, 9_000, 1_000, 9_000, None);
    let id_cashier_missing = e_cashier_missing.event_id;
    let r = push_one(&cashier, e_cashier_missing).await;
    assert_eq!(r.results[0].status, PushEventStatus::Quarantined);

    // 4. Admin discount with tampered math -> Quarantined
    let e_tampered = make_sale("D-004", 10_000, 1_000, 8_000, 1_000, 9_000, None);
    let id_tampered = e_tampered.event_id;
    let r = push_one(&admin, e_tampered).await;
    assert_eq!(r.results[0].status, PushEventStatus::Quarantined);

    for (ev_id, expected) in [
        (id_admin_ok, 0i64),
        (id_cashier_ok, 0i64),
        (id_cashier_missing, 1i64),
        (id_tampered, 1i64),
    ] {
        let cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM disputed_events WHERE event_id = $1")
            .bind(ev_id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
        assert_eq!(cnt, expected, "unexpected disputed_events count for {ev_id}");
    }

    db.drop_db().await;
}

#[tokio::test]
async fn test_next_shift_float_sync_persists_and_lww_rejects_older() {
    let db = TestDb::create().await;
    let server =
        spawn_server(AppState::new(db.pool.clone()).with_admin_token("admin-tok-flt")).await;
    let http = reqwest::Client::new();

    let store_id = Uuid::new_v4();
    register_store(
        &http,
        &server.base_url,
        "admin-tok-flt",
        store_id,
        "FLT-1",
        "Tienda Flt",
        StoreRole::Master,
        "tok-flt",
    )
    .await;
    let admin = enroll(&db.pool, &server.base_url, "tok-flt").await;

    let t_newer = Utc::now();
    let t_older = t_newer - Duration::seconds(30);

    let req_newer = signed(
        &admin,
        &PushEventsRequest {
            protocol_version: SYNC_PROTOCOL_VERSION,
            store_id,
            events: vec![SyncEnvelope {
                auth: None,
                event_id: Uuid::new_v4(),
                origin_store_id: store_id,
                origin_role: StoreRole::Master,
                occurred_at: t_newer,
                event: SyncEvent::NextShiftFloatRecorded(NextShiftFloatPayload {
                    store_id,
                    source_corte_id: Uuid::new_v4(),
                    source_corte_date: "2026-12-22".to_string(),
                    opening_cash_cents: Money(50_000),
                    recorded_at: t_newer,
                    recorded_by: None,
                }),
            }],
        },
    );
    let r1: PushEventsResponse = http
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth("tok-flt")
        .json(&req_newer)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r1.results[0].status, PushEventStatus::Accepted);

    let stored: serde_json::Value = sqlx::query_scalar(
        "SELECT value_json FROM app_settings WHERE store_id = $1 AND key = 'next_shift_opening_cash'",
    )
    .bind(store_id)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(stored["openingCashCents"], 50_000);
    assert_eq!(stored["sourceCorteDate"], "2026-12-22");

    // Older recorded_at must NOT overwrite newer persisted float
    let req_older = signed(
        &admin,
        &PushEventsRequest {
            protocol_version: SYNC_PROTOCOL_VERSION,
            store_id,
            events: vec![SyncEnvelope {
                auth: None,
                event_id: Uuid::new_v4(),
                origin_store_id: store_id,
                origin_role: StoreRole::Master,
                occurred_at: t_older,
                event: SyncEvent::NextShiftFloatRecorded(NextShiftFloatPayload {
                    store_id,
                    source_corte_id: Uuid::new_v4(),
                    source_corte_date: "2026-12-21".to_string(),
                    opening_cash_cents: Money(20_000),
                    recorded_at: t_older,
                    recorded_by: None,
                }),
            }],
        },
    );
    let r2: PushEventsResponse = http
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth("tok-flt")
        .json(&req_older)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r2.results[0].status, PushEventStatus::Accepted);

    let after: serde_json::Value = sqlx::query_scalar(
        "SELECT value_json FROM app_settings WHERE store_id = $1 AND key = 'next_shift_opening_cash'",
    )
    .bind(store_id)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(after["openingCashCents"], 50_000);
    assert_eq!(after["sourceCorteDate"], "2026-12-22");

    db.drop_db().await;
}

#[tokio::test]
async fn test_admin_corte_report_rbac_totals_and_opening_float_carryover() {
    let db = TestDb::create().await;
    let server =
        spawn_server(AppState::new(db.pool.clone()).with_admin_token("admin-tok-cr")).await;
    let http = reqwest::Client::new();

    let store_id = Uuid::new_v4();
    register_store(
        &http,
        &server.base_url,
        "admin-tok-cr",
        store_id,
        "CR-1",
        "Tienda Corte",
        StoreRole::Master,
        "tok-cr",
    )
    .await;
    let admin = enroll(&db.pool, &server.base_url, "tok-cr").await;

    let verifier = pos_core::accounts::hash_password("password-123").unwrap();
    sqlx::query("INSERT INTO cashier_accounts(id,username,password_hash,grants,enabled) VALUES($1,$2,$3,$4,true)")
        .bind(Uuid::new_v4())
        .bind("corte-cashier")
        .bind(&verifier)
        .bind(&["corte"][..])
        .execute(&db.pool)
        .await
        .unwrap();
    let cashier = login_account(&server.base_url, "tok-cr", "corte-cashier", "password-123").await;

    let url = format!("{}/api/v1/admin/reports/corte", server.base_url);
    let rejected = http
        .get(&url)
        .bearer_auth("tok-cr")
        .header("x-cashier-session", &cashier.token)
        .query(&[("store_id", store_id.to_string()), ("date", "2026-12-22".to_string())])
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::FORBIDDEN);

    let sold_at = DateTime::parse_from_rfc3339("2026-12-22T15:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let ticket_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO sales_tickets (id, store_id, ticket_number, subtotal_cents, discount_cents, total_cents, status, is_readonly_archive, sold_at)
         VALUES ($1, $2, 'CR-T1', 15000, 0, 15000, 'completed', FALSE, $3)",
    )
    .bind(ticket_id)
    .bind(store_id)
    .bind(sold_at)
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO sales_mixed_payments (id, ticket_id, payment_method, amount_cents, tendered_cents, change_cents)
         VALUES ($1, $2, 'cash', 10000, 10000, 2000), ($3, $2, 'card', 7000, 0, 0)",
    )
    .bind(Uuid::new_v4())
    .bind(ticket_id)
    .bind(Uuid::new_v4())
    .execute(&db.pool)
    .await
    .unwrap();
    // Archived ticket must be excluded
    sqlx::query(
        "INSERT INTO sales_tickets (id, store_id, ticket_number, subtotal_cents, discount_cents, total_cents, status, is_readonly_archive, sold_at)
         VALUES ($1, $2, 'CR-ARCH', 99000, 0, 99000, 'completed', TRUE, $3)",
    )
    .bind(Uuid::new_v4())
    .bind(store_id)
    .bind(sold_at)
    .execute(&db.pool)
    .await
    .unwrap();

    // Layaway payment
    let client_id = Uuid::new_v4();
    let layaway_id = Uuid::new_v4();
    sqlx::query("INSERT INTO clients (id, store_id, full_name) VALUES ($1, $2, 'Cliente Corte')")
        .bind(client_id)
        .bind(store_id)
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO layaways (id, store_id, client_id, client_name_snapshot, total_cents, paid_cents, remaining_cents, status, opened_at)
         VALUES ($1, $2, $3, 'Cliente Corte', 20000, 5000, 15000, 'open', $4)",
    )
    .bind(layaway_id)
    .bind(store_id)
    .bind(client_id)
    .bind(sold_at)
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO layaway_payments (id, layaway_id, store_id, amount_cents, payment_method, paid_at)
         VALUES ($1, $2, $3, 5000, 'cash', $4)",
    )
    .bind(Uuid::new_v4())
    .bind(layaway_id)
    .bind(store_id)
    .bind(sold_at)
    .execute(&db.pool)
    .await
    .unwrap();

    // Exchange net diff
    sqlx::query(
        "INSERT INTO exchanges (id, store_id, returned_total_cents, replacement_total_cents, settlement_type, difference_cents, created_at)
         VALUES ($1, $2, 10000, 12000, 'charge_diff', 2000, $3)",
    )
    .bind(Uuid::new_v4())
    .bind(store_id)
    .bind(sold_at)
    .execute(&db.pool)
    .await
    .unwrap();

    // Carryover float from prior date
    sqlx::query(
        "INSERT INTO app_settings (store_id, key, value_json, updated_at)
         VALUES ($1, 'next_shift_opening_cash', $2, $3)",
    )
    .bind(store_id)
    .bind(serde_json::json!({
        "sourceCorteDate": "2026-12-21",
        "openingCashCents": 30000
    }))
    .bind(sold_at)
    .execute(&db.pool)
    .await
    .unwrap();

    let dto: CorteSummaryResponseDto = http
        .get(&url)
        .bearer_auth("tok-cr")
        .header("x-cashier-session", &admin.token)
        .query(&[("store_id", store_id.to_string()), ("date", "2026-12-22".to_string())])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();

    assert_eq!(dto.sales_count, 1);
    assert_eq!(dto.sales_total_cents, 15_000);
    assert_eq!(dto.cash_cents, 8_000);
    assert_eq!(dto.card_cents, 7_000);
    assert_eq!(dto.layaway_deposits_cents, 5_000);
    assert_eq!(dto.layaway_cash_cents, 5_000);
    assert_eq!(dto.combined_receipts_cents, 20_000);
    assert_eq!(dto.total_cash_cents, 13_000);
    assert_eq!(dto.exchanges_net_cents, 2_000);
    assert_eq!(dto.opening_cash_cents, 30_000);
    assert_eq!(dto.expected_drawer_cents, 43_000);
    assert_eq!(dto.latest_corte_closed_at, None);

    // Same-day sourceCorteDate must NOT carry over
    let same_day: CorteSummaryResponseDto = http
        .get(&url)
        .bearer_auth("tok-cr")
        .header("x-cashier-session", &admin.token)
        .query(&[("store_id", store_id.to_string()), ("date", "2026-12-21".to_string())])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(same_day.opening_cash_cents, 0);
    assert_eq!(same_day.expected_drawer_cents, 0);

    db.drop_db().await;
}

#[tokio::test]
async fn pairing_is_bound_to_device_revision_and_credential() {
    use master_server::enrollment::{issue, router};
    use pos_core::crypto::sha256_hex;
    let db = TestDb::create().await;
    let store = Uuid::new_v4();
    let secret = Uuid::new_v4();
    let session = sha256_hex(secret.to_string().as_bytes());
    let device_b = Uuid::new_v4();
    let session_b = sha256_hex(device_b.to_string().as_bytes());
    let dir = TempDir::new().unwrap();
    let seed = dir.path().join("seed.db");
    let credentials = dir.path().join("credential.json");
    fs::write(&seed, b"approved").unwrap();
    let digest = sha256_hex(b"approved");
    fs::write(
        &credentials,
        serde_json::json!({
            "store_id": store,
            "store_code": "GP",
            "bearer_token": "private",
            "master_api_url": "https://100.64.0.1:8443"
        })
        .to_string(),
    )
    .unwrap();
    sqlx::query("INSERT INTO stores(id,code,name,role,api_token_hash) VALUES($1,'GP','Gomez','satellite',$2)")
        .bind(store)
        .bind(sha256_hex(b"private"))
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO legacy_cutover VALUES($1,0,'pending',NULL,'{}')")
        .bind(store)
        .execute(&db.pool)
        .await
        .unwrap();
    assert!(issue(&db.pool, "GP", &session, &seed, &credentials).await.is_err());
    sqlx::query("UPDATE legacy_cutover SET revision=1,status='reconciled',seed_sha256=$1 WHERE store_id=$2")
        .bind(&digest)
        .bind(store)
        .execute(&db.pool)
        .await
        .unwrap();

    // Empty optional master_api_url is rejected; omitted or non-empty is accepted.
    let bad_cred = dir.path().join("bad_cred.json");
    fs::write(
        &bad_cred,
        serde_json::json!({
            "store_id": store,
            "store_code": "GP",
            "bearer_token": "private",
            "master_api_url": "   "
        })
        .to_string(),
    )
    .unwrap();
    assert!(issue(&db.pool, "GP", &session, &seed, &bad_cred).await.is_err());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/api/v1/enroll", listener.local_addr().unwrap());
    let app = router(db.pool.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::new();
    let send_raw = |device: Uuid, code: Option<&str>, action: &str, rev: i64, dig: &str, proto: Option<&str>| {
        let mut req = client.post(&url);
        if let Some(p) = proto {
            req = req.header("x-forwarded-proto", p);
        }
        req.json(&serde_json::json!({
            "secret": device,
            "code": code,
            "action": action,
            "revision": rev,
            "digest": dig
        }))
        .send()
    };
    let send = |device: Uuid, code: Option<&str>, action: &str| {
        send_raw(device, code, action, 1, &digest, Some("https"))
    };

    // Missing or non-https x-forwarded-proto -> 403 + cache-control: no-store
    let first = issue(&db.pool, "GP", &session, &seed, &credentials).await.unwrap();
    let resp = send_raw(secret, Some(&first), "preview", 1, &digest, None).await.unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert_eq!(resp.headers()["cache-control"], "no-store");
    let resp = send_raw(secret, Some(&first), "preview", 1, &digest, Some("http")).await.unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert_eq!(resp.headers()["cache-control"], "no-store");

    // Expired unclaimed code is rejected
    sqlx::query("UPDATE device_pairing SET expires_at = now() - interval '1 minute' WHERE store_id=$1")
        .bind(store)
        .execute(&db.pool)
        .await
        .unwrap();
    let resp = send(secret, Some(&first), "preview").await.unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert_eq!(resp.headers()["cache-control"], "no-store");

    // Reissue and verify 5-failure lockout on wrong code
    let first = issue(&db.pool, "GP", &session, &seed, &credentials).await.unwrap();
    for _ in 0..5 {
        let resp = send(secret, Some("wrong"), "preview").await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert_eq!(resp.headers()["cache-control"], "no-store");
    }
    assert_eq!(send(secret, Some(&first), "preview").await.unwrap().status(), StatusCode::FORBIDDEN);

    // Reissue for device A, claim code -> claimed_at set, reusing code rejected
    let code = issue(&db.pool, "GP", &session, &seed, &credentials).await.unwrap();
    assert_eq!(send(Uuid::new_v4(), Some(&code), "preview").await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(send(secret, Some(&first), "preview").await.unwrap().status(), StatusCode::FORBIDDEN);
    let resp = send(secret, Some(&code), "preview").await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()["cache-control"], "no-store");
    let claimed: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT claimed_at FROM device_pairing WHERE store_id=$1")
            .bind(store)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert!(claimed.is_some());
    assert_eq!(send(secret, Some(&code), "preview").await.unwrap().status(), StatusCode::FORBIDDEN);

    // Operator reissue before activation for device B invalidates device A and resets claimed_at
    let code_b = issue(&db.pool, "GP", &session_b, &seed, &credentials).await.unwrap();
    let claimed_after_reissue: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT claimed_at FROM device_pairing WHERE store_id=$1")
            .bind(store)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert!(claimed_after_reissue.is_none());
    assert_eq!(send(secret, None, "preview").await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(send(secret, None, "download").await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(send(secret, None, "activate").await.unwrap().status(), StatusCode::FORBIDDEN);

    // Device B claims code, then expires_at passes -> claimed session resumes preview/download/activate
    let resp = send(device_b, Some(&code_b), "preview").await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()["cache-control"], "no-store");
    sqlx::query("UPDATE device_pairing SET expires_at = now() - interval '1 hour' WHERE store_id=$1")
        .bind(store)
        .execute(&db.pool)
        .await
        .unwrap();

    // Preview resumes past expires_at
    let resp = send(device_b, None, "preview").await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()["cache-control"], "no-store");

    // Bad digest / wrong request revision / tampered seed -> 403
    assert_eq!(
        send_raw(device_b, None, "download", 1, "bad-digest", Some("https"))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send_raw(device_b, None, "download", 99, &digest, Some("https"))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    fs::write(&seed, b"tampered").unwrap();
    assert_eq!(send(device_b, None, "download").await.unwrap().status(), StatusCode::FORBIDDEN);
    fs::write(&seed, b"approved").unwrap();

    // Download resumes past expires_at
    for _ in 0..2 {
        let response = send(device_b, None, "download").await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["cache-control"], "no-store");
        assert_eq!(response.headers()["x-pos-token"], "private");
        assert_eq!(response.bytes().await.unwrap().as_ref(), b"approved");
    }

    // Stale DB revision blocks download and activate
    sqlx::query("UPDATE legacy_cutover SET revision=2 WHERE store_id=$1")
        .bind(store)
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(send(device_b, None, "activate").await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(send(device_b, None, "download").await.unwrap().status(), StatusCode::FORBIDDEN);
    sqlx::query("UPDATE legacy_cutover SET revision=1 WHERE store_id=$1")
        .bind(store)
        .execute(&db.pool)
        .await
        .unwrap();

    // Activate succeeds past expires_at -> 204 NO_CONTENT + cache-control: no-store
    let resp = send(device_b, None, "activate").await.unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    assert_eq!(resp.headers()["cache-control"], "no-store");

    // Once live:
    // - issue() fails
    assert!(issue(&db.pool, "GP", &session_b, &seed, &credentials).await.is_err());
    assert!(issue(&db.pool, "GP", &session, &seed, &credentials).await.is_err());

    // - other device gets 403 on preview/download/activate
    for action in ["preview", "download", "activate"] {
        let resp = send(secret, None, action).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert_eq!(resp.headers()["cache-control"], "no-store");
    }

    // - same device gets 403 on preview/download and bad digest/revision activate
    for action in ["preview", "download"] {
        let resp = send(device_b, None, action).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert_eq!(resp.headers()["cache-control"], "no-store");
    }
    assert_eq!(
        send_raw(device_b, None, "activate", 1, "bad-digest", Some("https"))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send_raw(device_b, None, "activate", 2, &digest, Some("https"))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );

    // - same device duplicate activate with matching (revision, digest) -> 409 CONFLICT + cache-control: no-store
    let resp = send(device_b, None, "activate").await.unwrap();
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    assert_eq!(resp.headers()["cache-control"], "no-store");
    let (status, activated): (String, bool) = sqlx::query_as(
        "SELECT l.status, p.activated FROM legacy_cutover l JOIN device_pairing p ON p.store_id=l.store_id WHERE l.store_id=$1",
    )
    .bind(store)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(status, "live");
    assert!(activated);

    server.abort();
    db.drop_db().await;
}
