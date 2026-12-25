// Disposable server fixture, seeded with matching store and cashier session.
// Run explicitly with POS_SYNC_REHEARSAL_URL pointing to that server.
use chrono::{Duration, Utc};
use pos_core::accounts::{Account, Session};
use pos_desktop_lib::{
    commands::{
        catalog::upsert_product_headless,
        exchanges::complete_exchange_headless,
        inventory::adjust_inventory_headless,
        layaways::{
            create_client_headless, open_layaway_headless, record_layaway_payment_headless,
        },
        sales::create_sale_headless,
    },
    db::{
        set_setting, AppState, CompleteExchangeInput, CreateSaleInput, ExchangeItemInput,
        OpenLayawayInput, PaymentInput, ProductUpsertInput, SaleItemInput,
    },
    sync_worker,
};
use rusqlite::params;
use uuid::Uuid;

const HOST: &str = "d0000000-0000-4000-8000-000000000001";
const SATELLITE: &str = "d0000000-0000-4000-8000-000000000002";
const ACTOR: &str = "a0000000-0000-4000-8000-000000000002";
fn fixture(url: &str, id: &str, key: &str, role: &str) -> AppState {
    let state = AppState::open_in_memory().unwrap();
    {
        let conn = state.conn().unwrap();
        conn.execute("INSERT INTO stores(id,code,name,role,is_active,created_at,updated_at) VALUES (?1,?1,?1,?2,1,?3,?3)",
            params![id,role,Utc::now().to_rfc3339()]).unwrap();
        for (setting, value) in [
            ("active_store_id", id),
            ("store_role", role),
            ("server_url", url),
            ("sync_token", key),
        ] {
            set_setting(&conn, setting, value).unwrap();
        }
    }
    state
}

#[tokio::test]
#[ignore = "requires explicitly seeded disposable HTTP server"]
async fn desktop_push_pull_ack_round_trip() {
    let url = std::env::var("POS_SYNC_REHEARSAL_URL").expect("fixture URL");
    let host = fixture(&url, HOST, "sync-fixture", "master");
    let satellite = fixture(&url, SATELLITE, "sync-fixture2", "satellite");
    {
        let conn = host.conn().unwrap();
        let session = Session {
            account: Account {
                id: Uuid::parse_str(ACTOR).unwrap(),
                username: "fixture".into(),
                grants: [
                    "catalog",
                    "prices",
                    "checkout",
                    "exchanges",
                    "adjustments",
                    "layaways",
                ]
                .into_iter()
                .map(str::to_owned)
                .collect(),
                enabled: true,
                version: 1,
            },
            token: "fixture-session".into(),
            event_token: pos_core::crypto::sha256_hex(b"sync:fixture-session"),
            expires_at: Utc::now() + Duration::hours(23),
        };
        let device = pos_core::crypto::sha256_hex(format!("{HOST}|{url}|sync-fixture").as_bytes());
        conn.execute(
            "INSERT INTO current_actor(session,nonce,offline,device) VALUES (?1,'fixture',0,?2)",
            params![serde_json::to_string(&session).unwrap(), device],
        )
        .unwrap();
    }
    let sku = Uuid::new_v4().simple().to_string();
    let product = upsert_product_headless(
        &host,
        ProductUpsertInput {
            id: None,
            sku: Some(sku.clone()),
            barcode: sku,
            name: "Fixture shoe".into(),
            category: "Fixtures".into(),
            size: "M".into(),
            color: "Black".into(),
            price_cents: 100,
            cost_cents: 25,
            active: true,
            label_text: None,
            origin_type: None,
        },
    )
    .unwrap();
    adjust_inventory_headless(&host, product.id.clone(), 5, "fixture".into(), None).unwrap();
    let sale = create_sale_headless(
        &host,
        CreateSaleInput {
            items: vec![SaleItemInput {
                product_id: product.id.clone(),
                qty: 2,
                unit_price_cents: 100,
                discount_cents: 0,
            }],
            payments: vec![PaymentInput {
                method: "cash".into(),
                amount_cents: 200,
                reference: None,
                tendered_cents: None,
            }],
            cashier_name: "fixture".into(),
            print_receipt: Some(false),
            discount_auth_pin: None,
        },
    )
    .unwrap();
    let ticket = sale.ticket_id;
    complete_exchange_headless(
        &host,
        CompleteExchangeInput {
            original_ticket_id: Some(ticket),
            supervisor_pin: None,
            returned_items: vec![ExchangeItemInput {
                product_id: product.id.clone(),
                qty: 1,
            }],
            replacement_items: vec![ExchangeItemInput {
                product_id: product.id.clone(),
                qty: 1,
            }],
            extra_payments: vec![],
            cashier_name: "fixture".into(),
        },
    )
    .unwrap();
    let client = create_client_headless(&host, "Partial deposit".into(), None, None).unwrap();
    let lay = open_layaway_headless(
        &host,
        OpenLayawayInput {
            client_id: client.id,
            items: vec![SaleItemInput {
                product_id: product.id.clone(),
                qty: 1,
                unit_price_cents: 100,
                discount_cents: 0,
            }],
            deposit_cents: 40,
            payment_method: "card".into(),
            cashier_name: "fixture".into(),
            reference: Some("DEPOSIT".into()),
            payments: None,
        },
    )
    .unwrap();
    record_layaway_payment_headless(
        &host,
        lay.id,
        60,
        "cash".into(),
        "fixture".into(),
        Some("PAYOFF".into()),
    )
    .unwrap();
    let full_client = create_client_headless(&host, "Full deposit".into(), None, None).unwrap();
    open_layaway_headless(
        &host,
        OpenLayawayInput {
            client_id: full_client.id,
            items: vec![SaleItemInput {
                product_id: product.id.clone(),
                qty: 1,
                unit_price_cents: 100,
                discount_cents: 0,
            }],
            deposit_cents: 100,
            payment_method: "card".into(),
            cashier_name: "fixture".into(),
            reference: Some("FULL".into()),
            payments: None,
        },
    )
    .unwrap();
    let pushed = sync_worker::sync_once(&host).await.unwrap();
    assert!(pushed.error.is_none(), "{pushed:?}");
    assert_eq!(pushed.pushed, 9);
    let pending: i64 = host
        .conn()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM sync_outbox WHERE acked_at IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(pending, 0);
    let pulled = sync_worker::sync_once(&satellite).await.unwrap();
    assert!(pulled.error.is_none(), "{pulled:?}");
    assert_eq!(pulled.pulled, 9);
    let qty:i64=satellite.conn().unwrap().query_row("SELECT i.quantity FROM store_inventory i JOIN products p ON p.id=i.product_id WHERE i.store_id=?1 AND p.name='Fixture shoe' ORDER BY p.created_at DESC LIMIT 1",[HOST],|r|r.get(0)).unwrap();
    assert_eq!(qty, 1);
    let wire_id = product.id.strip_prefix("prod-").unwrap_or(&product.id);
    let response=host.http.post(format!("{url}/api/v1/admin/inventory/adjust"))
        .bearer_auth("sync-fixture").header("x-cashier-session","fixture-session")
        .json(&serde_json::json!({"target_store_id":HOST,"product_id":wire_id,"delta":2,"reason":"fixture direct"}))
        .send().await.unwrap();
    assert!(
        response.status().is_success(),
        "{}",
        response.text().await.unwrap()
    );
    assert_eq!(sync_worker::sync_once(&host).await.unwrap().pulled, 1);
    assert_eq!(sync_worker::sync_once(&satellite).await.unwrap().pulled, 1);
    let host_qty: i64 = host
        .conn()
        .unwrap()
        .query_row(
            "SELECT quantity FROM store_inventory WHERE store_id=?1 AND product_id=?2",
            params![HOST, product.id],
            |r| r.get(0),
        )
        .unwrap();
    let satellite_qty: i64 = satellite
        .conn()
        .unwrap()
        .query_row(
            "SELECT quantity FROM store_inventory WHERE store_id=?1 AND product_id=?2",
            params![HOST, wire_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!((host_qty, satellite_qty), (3, 3));
    assert_eq!(sync_worker::sync_once(&host).await.unwrap().pushed, 0);
    assert_eq!(sync_worker::sync_once(&satellite).await.unwrap().pulled, 0);
}

#[test]
fn exchange_preview_and_completion_check_remaining_receipt_quantity() {
    use pos_desktop_lib::{
        commands::exchanges::preview_exchange_headless,
        db::{ExchangePreviewInput, DEFAULT_SUPERVISOR_PIN},
    };
    let state = AppState::open_in_memory().unwrap();
    let product = upsert_product_headless(
        &state,
        ProductUpsertInput {
            id: None,
            sku: Some("receipt".into()),
            barcode: "receipt".into(),
            name: "Fixture".into(),
            category: "Fixture".into(),
            size: "M".into(),
            color: "Black".into(),
            price_cents: 100,
            cost_cents: 25,
            active: true,
            label_text: None,
            origin_type: None,
        },
    )
    .unwrap();
    adjust_inventory_headless(&state, product.id.clone(), 5, "fixture".into(), None).unwrap();
    let sale = create_sale_headless(
        &state,
        CreateSaleInput {
            items: vec![SaleItemInput {
                product_id: product.id.clone(),
                qty: 2,
                unit_price_cents: 100,
                discount_cents: 0,
            }],
            payments: vec![PaymentInput {
                method: "cash".into(),
                amount_cents: 200,
                reference: None,
                tendered_cents: None,
            }],
            cashier_name: "fixture".into(),
            print_receipt: Some(false),
            discount_auth_pin: None,
        },
    )
    .unwrap();
    let item = ExchangeItemInput {
        product_id: product.id.clone(),
        qty: 1,
    };
    let preview = |ticket: Option<String>, items: Vec<ExchangeItemInput>| {
        preview_exchange_headless(
            &state,
            ExchangePreviewInput {
                original_ticket_id: ticket,
                returned_items: items,
                replacement_items: vec![],
            },
        )
    };
    let complete = |ticket: Option<String>, items: Vec<ExchangeItemInput>, pin: Option<String>| {
        complete_exchange_headless(
            &state,
            CompleteExchangeInput {
                original_ticket_id: ticket,
                returned_items: items,
                replacement_items: vec![],
                supervisor_pin: pin,
                extra_payments: vec![],
                cashier_name: "submitted".into(),
            },
        )
    };
    assert!(preview(Some("missing".into()), vec![item.clone()]).is_err());
    assert!(complete(
        Some("missing".into()),
        vec![item.clone()],
        Some(DEFAULT_SUPERVISOR_PIN.into())
    )
    .is_err());
    assert!(preview(Some(sale.ticket_id.clone()), vec![item.clone(); 3]).is_err());
    assert!(
        !preview(Some(sale.ticket_id.clone()), vec![item.clone()])
            .unwrap()
            .requires_pin
    );
    complete(Some(sale.ticket_id.clone()), vec![item.clone(); 2], None).unwrap();
    assert!(complete(Some(sale.ticket_id.clone()), vec![item.clone()], None).is_err());
    assert!(preview(None, vec![item.clone()]).unwrap().requires_pin);
    assert!(complete(None, vec![item.clone()], Some("wrong".into())).is_err());
    {
        let conn = state.conn().unwrap();
        let session = Session {
            account: Account {
                id: Uuid::new_v4(),
                username: "admin".into(),
                grants: pos_core::accounts::GRANTS
                    .iter()
                    .map(|s| s.to_string())
                    .collect(),
                enabled: true,
                version: 1,
            },
            token: String::new(),
            event_token: "fixture".into(),
            expires_at: Utc::now() + Duration::hours(1),
        };
        conn.execute("INSERT INTO current_actor(session,nonce,offline,device) VALUES (?1,'fixture',0,'fixture')",[serde_json::to_string(&session).unwrap()]).unwrap();
    }
    assert!(!preview(None, vec![item.clone()]).unwrap().requires_pin);
    complete(None, vec![item], None).unwrap();
}
