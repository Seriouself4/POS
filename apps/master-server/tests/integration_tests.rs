use std::collections::{HashMap, HashSet};
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::process::Command;

use chrono::{DateTime, Duration, Utc};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use master_server::backup::{restore_backup, verify_backup, BackupConfig, BackupRunResult};
use master_server::routes::admin::{AdminInventoryAdjustResponse, StoreInfo, StoreInventoryRow};
use master_server::routes::updater::{PlatformRelease, ReleaseManifest, TauriUpdateResponse};
use master_server::routes::{build_router, AppState};
use pos_core::domain::inventory::{
    converge_inventory_deltas, should_apply_price_lww, StoreRole, TEMP_ZERO_STOCK_REASON,
};
use pos_core::money::Money;
use pos_core::sync::protocol::{
    MixedPaymentPayload, PriceUpdatePayload, ProductUpsertPayload, PullEventsResponse,
    PushEventStatus, PushEventsRequest, PushEventsResponse, SaleCompletedPayload, SaleLinePayload,
    SyncEnvelope, SyncEvent,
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

fn apply_pull_events_to_sqlite(conn: &Connection, events: &[pos_core::sync::protocol::ServerSyncEvent]) {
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
                        id, barcode, sku, name, cost_cents, price_cents, wholesale_cents,
                        wholesale_min_qty, tracks_inventory, min_stock,
                        price_updated_at, price_updated_by_store_id, is_active,
                        created_at, updated_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?14)
                    ON CONFLICT(id) DO UPDATE SET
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
                    if should_apply_price_lww(
                        cur_at,
                        cur_store,
                        p.changed_at,
                        p.changed_by_store_id,
                    ) {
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

    let product_id = Uuid::new_v4();
    let t0 = Utc::now() - Duration::minutes(10);
    let t1 = Utc::now() - Duration::minutes(2);
    let t_stale = t0 - Duration::minutes(5);

    // Master creates product
    let push_product = PushEventsRequest {
        store_id: master_id,
        events: vec![SyncEnvelope {
            event_id: Uuid::new_v4(),
            origin_store_id: master_id,
            origin_role: StoreRole::Master,
            occurred_at: t0,
            event: SyncEvent::ProductUpserted(ProductUpsertPayload {
                product_id,
                barcode: "750100000001".to_string(),
                sku: Some("BLUSA-01".to_string()),
                name: "Blusa Floral".to_string(),
                department_id: None,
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
            }),
        }],
    };
    let resp = client
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth(master_tok)
        .json(&push_product)
        .send()
        .await
        .expect("push product");
    assert_eq!(resp.status(), StatusCode::OK);
    let push_res: PushEventsResponse = resp.json().await.unwrap();
    assert_eq!(push_res.results[0].status, PushEventStatus::Accepted);
    apply_envelopes_to_sqlite(&sqlite_master, &push_product.events);

    // Sat2 pulls product and then pushes a bidirectional PriceUpdated
    let sat2_pull: PullEventsResponse = client
        .get(format!("{}/api/v1/sync/pull?since_seq=0&store_id={sat2_id}", server.base_url))
        .bearer_auth(sat2_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    apply_pull_events_to_sqlite(&sqlite_sat2, &sat2_pull.events);

    let price_push = PushEventsRequest {
        store_id: sat2_id,
        events: vec![SyncEnvelope {
            event_id: Uuid::new_v4(),
            origin_store_id: sat2_id,
            origin_role: StoreRole::Satellite,
            occurred_at: t1,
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
        .json(&price_push)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Also push an older stale price change from Master to verify LWW keeps 12_500
    let stale_push = PushEventsRequest {
        store_id: master_id,
        events: vec![SyncEnvelope {
            event_id: Uuid::new_v4(),
            origin_store_id: master_id,
            origin_role: StoreRole::Master,
            occurred_at: t_stale,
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
        .json(&stale_push)
        .send()
        .await
        .unwrap();
    assert_eq!(stale_resp.status(), StatusCode::OK);
    apply_envelopes_to_sqlite(&sqlite_master, &stale_push.events);

    // Verify PG price_change_audit and LWW product price
    let audit_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM price_change_audit WHERE product_id = $1")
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
async fn master_only_inventory_authority_and_convergence() {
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

    let product_id = Uuid::new_v4();
    let now = Utc::now();
    let prod_req = PushEventsRequest {
        store_id: master_id,
        events: vec![SyncEnvelope {
            event_id: Uuid::new_v4(),
            origin_store_id: master_id,
            origin_role: StoreRole::Master,
            occurred_at: now,
            event: SyncEvent::ProductUpserted(ProductUpsertPayload {
                product_id,
                barcode: "750200000002".to_string(),
                sku: None,
                name: "Pantalon Mezclilla".to_string(),
                department_id: None,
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
            }),
        }],
    };
    let prod_res = client
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth(master_tok)
        .json(&prod_req)
        .send()
        .await
        .unwrap();
    assert_eq!(prod_res.status(), StatusCode::OK);

    // 1. Satellite attempting InventoryAdjusted via /api/v1/sync/push -> 403 Forbidden
    let illegal_push = PushEventsRequest {
        store_id: sat2_id,
        events: vec![SyncEnvelope {
            event_id: Uuid::new_v4(),
            origin_store_id: sat2_id,
            origin_role: StoreRole::Satellite,
            occurred_at: Utc::now(),
            event: SyncEvent::InventoryAdjusted(pos_core::sync::protocol::InventoryAdjustedPayload {
                store_id: sat2_id,
                product_id,
                delta: 10,
                reason: "Intento no autorizado".to_string(),
                cashier_id: None,
            }),
        }],
    };
    let forbidden_sync = client
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth(sat2_tok)
        .json(&illegal_push)
        .send()
        .await
        .unwrap();
    assert_eq!(forbidden_sync.status(), StatusCode::FORBIDDEN);

    // 1b. Satellite attempting InventoryAdjusted with TEMP_ZERO_STOCK_REASON and delta <= 0 -> 403 Forbidden
    let bad_zero_stock_push = PushEventsRequest {
        store_id: sat2_id,
        events: vec![SyncEnvelope {
            event_id: Uuid::new_v4(),
            origin_store_id: sat2_id,
            origin_role: StoreRole::Satellite,
            occurred_at: Utc::now(),
            event: SyncEvent::InventoryAdjusted(pos_core::sync::protocol::InventoryAdjustedPayload {
                store_id: sat2_id,
                product_id,
                delta: 0,
                reason: TEMP_ZERO_STOCK_REASON.to_string(),
                cashier_id: None,
            }),
        }],
    };
    let bad_zero_stock_res = client
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth(sat2_tok)
        .json(&bad_zero_stock_push)
        .send()
        .await
        .unwrap();
    assert_eq!(bad_zero_stock_res.status(), StatusCode::FORBIDDEN);

    // 1c. Satellite attempting InventoryAdjusted with TEMP_ZERO_STOCK_REASON and +delta -> 200 OK
    // and visible to Master (cross-store inventory_adjusted pull)
    let temp_quick_add_event_id = Uuid::new_v4();
    let temp_quick_add_push = PushEventsRequest {
        store_id: sat2_id,
        events: vec![SyncEnvelope {
            event_id: temp_quick_add_event_id,
            origin_store_id: sat2_id,
            origin_role: StoreRole::Satellite,
            occurred_at: Utc::now(),
            event: SyncEvent::InventoryAdjusted(pos_core::sync::protocol::InventoryAdjustedPayload {
                store_id: sat2_id,
                product_id,
                delta: 2,
                reason: TEMP_ZERO_STOCK_REASON.to_string(),
                cashier_id: None,
            }),
        }],
    };
    let temp_quick_add_res = client
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth(sat2_tok)
        .json(&temp_quick_add_push)
        .send()
        .await
        .unwrap();
    assert_eq!(temp_quick_add_res.status(), StatusCode::OK);
    let temp_quick_add_body: PushEventsResponse = temp_quick_add_res.json().await.unwrap();
    assert_eq!(temp_quick_add_body.results[0].status, PushEventStatus::Accepted);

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
        .get(format!("{}/api/v1/admin/inventory/{sat2_id}", server.base_url))
        .bearer_auth(admin_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(inv_by_path.len(), 1);
    assert_eq!(inv_by_path[0].quantity, 22);

    let inv_by_query: Vec<StoreInventoryRow> = client
        .get(format!("{}/api/v1/admin/inventory?store_id={sat2_id}", server.base_url))
        .bearer_auth(admin_token)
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
        store_id: sat2_id,
        events: vec![
            SyncEnvelope {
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
                }),
            },
            SyncEnvelope {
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
                }),
            },
        ],
    };
    let sales_res = client
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth(sat2_tok)
        .json(&offline_sales)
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
            SyncEvent::InventoryAdjusted(p) if p.store_id == sat2_id && p.product_id == product_id => {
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
        .get(format!("{}/api/v1/admin/inventory/{sat2_id}", server.base_url))
        .bearer_auth(admin_token)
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
    fs::write(updater_dir.path().join(format!("{artifact_name}.sig")), &sig_b64).unwrap();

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

    let server = spawn_server(AppState::new(db.pool.clone()).with_updater_dir(updater_dir.path())).await;
    let client = reqwest::Client::new();

    // Outdated client gets 200 + signed download URL
    let update_resp = client
        .get(format!("{}/api/v1/updates/windows/x86_64/0.1.0", server.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(update_resp.status(), StatusCode::OK);
    let body: TauriUpdateResponse = update_resp.json().await.unwrap();
    assert_eq!(body.version, "0.2.0");

    let downloaded = client.get(&body.url).send().await.unwrap();
    assert_eq!(downloaded.status(), StatusCode::OK);
    let downloaded_bytes = downloaded.bytes().await.unwrap();
    assert_eq!(downloaded_bytes.as_ref(), artifact_bytes);

    // Alias route /api/v1/updates/downloads/{filename} also works
    let alias_downloaded = client
        .get(format!("{}/api/v1/updates/downloads/{artifact_name}", server.base_url))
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
        .get(format!("{}/api/v1/updates/windows/x86_64/0.2.0", server.base_url))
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
        fs::write(dir.join("pos_master_20200101T000000Z.dump.zst.age.sha256"), b"old").unwrap();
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

    let product_id = Uuid::new_v4();
    let now = Utc::now();
    client
        .post(format!("{}/api/v1/sync/push", server.base_url))
        .bearer_auth("tok-m")
        .json(&PushEventsRequest {
            store_id: master_id,
            events: vec![SyncEnvelope {
                event_id: Uuid::new_v4(),
                origin_store_id: master_id,
                origin_role: StoreRole::Master,
                occurred_at: now,
                event: SyncEvent::ProductUpserted(ProductUpsertPayload {
                    product_id,
                    barcode: "750300000003".to_string(),
                    sku: Some("VEST-03".to_string()),
                    name: "Vestido Largo".to_string(),
                    department_id: None,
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
                }),
            }],
        })
        .send()
        .await
        .unwrap();

    client
        .post(format!("{}/api/v1/admin/inventory/adjust", server.base_url))
        .bearer_auth(admin_token)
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
    assert!(!local_dir.join("pos_master_20200101T000000Z.dump.zst.age").exists());
    assert!(!gdrive_dir.join("pos_master_20200101T000000Z.dump.zst.age").exists());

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
        assert_eq!(src_count, dst_count, "row-count parity mismatch for {table}");
        assert!(dst_count > 0, "expected non-zero rows in {table}");
    }

    restored_pool.close().await;
    drop_database_by_name(&db.admin_url, &restore_db_name).await;
    db.drop_db().await;
}
