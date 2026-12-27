use chrono::{DateTime, Duration, Local, Utc};
use pos_core::accounts::{Account, Session};
use pos_core::domain::inventory::StoreRole;
use pos_core::escpos::{DrawerKickConfig, EscPosEncoding, PaperWidth};
use pos_core::profile::{
    generate_signing_keypair, PrinterProfileConfig, ScannerMode, ScannerProfileConfig,
    SignedStoreProfile, StoreProfile,
};
use pos_core::sync::protocol::{
    PushEventResult, PushEventStatus, PushEventsResponse, SYNC_PROTOCOL_VERSION,
};
use pos_desktop_lib::cashier;
use pos_desktop_lib::commands::{
    catalog::{
        complete_catalog_field_headless, complete_products_headless,
        complete_products_with_stock_scope, find_product_by_barcode,
        generate_product_barcode_headless, get_catalog_parse_vocab_headless,
        get_product_delete_info_headless, list_product_store_inventories_headless,
        list_stores_headless, print_product_label_headless, query_product_stock,
        search_products_headless, soft_delete_product_headless, upsert_product_headless,
    },
    config::{
        build_test_receipt_bytes, decode_base64, get_store_status_headless,
        import_hardware_profile_headless, import_seed_database_headless,
        import_store_credentials_headless, import_store_profile_headless,
        print_label_calibration_test_headless, trigger_sync_headless,
        update_label_printer_config_headless, update_printer_config_headless,
        update_supervisor_pin_headless, update_sync_config_headless,
    },
    corte::{close_corte_headless, get_corte_summary_headless, record_next_shift_float_headless},
    exchanges::{
        complete_exchange_headless, preview_exchange_headless, verify_exchange_pin_headless,
    },
    inventory::{
        adjust_inventory_headless, get_inventory_filter_options_headless, list_inventory_headless,
        quick_add_zero_stock_headless,
    },
    layaways::{
        cancel_layaway_headless, complete_clients_headless, create_client_headless,
        get_layaway_detail_headless, get_overdue_60d_layaways_headless,
        list_active_layaways_headless, list_clients_headless, list_layaways_headless,
        open_layaway_headless, record_layaway_payment_headless, record_layaway_payments_headless,
        return_expired_layaway_headless,
    },
    reports::{
        export_sales_report_csv_headless, get_restock_preferences_headless,
        get_restock_queue_headless, get_sales_report_headless, get_sales_report_with_timezone,
        reset_restock_queue_headless,
        set_restock_pinned_store_headless,
    },
    sales::{
        create_sale_headless, get_sale_detail_headless, list_sales_history_headless,
        reprint_last_receipt_headless, verify_discount_pin_headless,
    },
};
use pos_desktop_lib::db::{
    active_store_id, get_setting, load_label_printer_config, load_printer_config,
    save_label_printer_config, set_setting, AppState, CompleteExchangeInput, CreateSaleInput,
    ExchangeItemInput, ExchangePreviewInput, LabelPrinterConfigDto, OpenLayawayInput,
    PaymentInput, ProductUpsertInput, RecordLayawayPaymentsInput, SaleItemInput, ListLayawaysFilter,
    DEFAULT_STORE_ID, DEFAULT_SUPERVISOR_PIN,
};
use pos_desktop_lib::sync_worker;
use pos_desktop_lib::{resolve_db_path_from_env, resolve_db_path_with};
use rusqlite::{params, Connection};
use std::path::PathBuf;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;

fn install_local_session(
    state: &AppState,
    grants: &[&str],
    version: i64,
    event_token: &str,
) -> (String, String) {
    let conn = state.conn().unwrap();
    let store_id = active_store_id(&conn).unwrap();
    let url = get_setting(&conn, "server_url")
        .unwrap()
        .unwrap_or_default()
        .trim_end_matches('/')
        .to_owned();
    let key = get_setting(&conn, "sync_token")
        .unwrap()
        .unwrap_or_default();
    let device_id = pos_core::crypto::sha256_hex(format!("{store_id}|{url}|{key}").as_bytes());
    let account_id = Uuid::new_v4();
    let nonce = Uuid::new_v4().to_string();
    let session = Session {
        account: Account {
            id: account_id,
            username: "tester".to_string(),
            grants: grants.iter().map(|g| (*g).to_string()).collect(),
            enabled: true,
            version,
        },
        expires_at: chrono::DateTime::<Utc>::MAX_UTC,
        token: String::new(),
        event_token: event_token.to_string(),
    };
    conn.execute("DELETE FROM current_actor", []).unwrap();
    conn.execute(
        "INSERT INTO current_actor (session, nonce, offline, device) VALUES (?1, ?2, 0, ?3)",
        params![serde_json::to_string(&session).unwrap(), nonce, device_id],
    )
    .unwrap();
    (account_id.to_string(), nonce)
}

fn seed_product(state: &AppState, sku: &str, name: &str, price_cents: i64, stock: i64) -> String {
    let prod = upsert_product_headless(
        state,
        ProductUpsertInput {
            id: None,
            sku: Some(sku.to_string()),
            barcode: format!("750{sku}"),
            name: name.to_string(),
            category: "Vestidos".to_string(),
            size: "M".to_string(),
            color: "Azul".to_string(),
            price_cents,
            cost_cents: price_cents / 2,
            active: true,
            label_text: None,
            origin_type: None,
        },
    )
    .expect("upsert_product");
    if stock > 0 {
        adjust_inventory_headless(
            state,
            prod.id.clone(),
            stock,
            "Carga inicial".to_string(),
            None,
        )
        .expect("adjust_inventory");
    }
    prod.id
}

#[test]
fn test_wal_outbox_and_apartados_qty() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("pos_test.sqlite3");
    let state = AppState::open(&db_path).unwrap();

    {
        let conn = state.conn().unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode.to_lowercase(), "wal");
    }

    let prod_id = seed_product(&state, "SKU-001", "Vestido Gala", 50_000, 10);
    let client = create_client_headless(
        &state,
        "Ana Perez".to_string(),
        Some("5511223344".to_string()),
        None,
    )
    .unwrap();

    let lay = open_layaway_headless(
        &state,
        OpenLayawayInput {
            client_id: client.id,
            items: vec![SaleItemInput {
                product_id: prod_id.clone(),
                qty: 2,
                unit_price_cents: 50_000,
                discount_cents: 0,
            }],
            deposit_cents: 20_000,
            payment_method: "cash".to_string(),
            cashier_name: "Maria".to_string(),
            reference: None,
            payments: None,
        },
    )
    .unwrap();
    assert_eq!(lay.balance_cents, 80_000);

    let results = search_products_headless(&state, "Vestido".to_string(), None).unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].stock_qty, 10);
    assert_eq!(results[0].apartados_qty, 2);

    let status = get_store_status_headless(&state).unwrap();
    assert!(status.sync_pending_count >= 4);
}

#[test]
fn test_overdue_60d_layaways_filter() {
    let state = AppState::open_in_memory().unwrap();
    let prod_id = seed_product(&state, "SKU-002", "Blusa Seda", 30_000, 5);
    let client = create_client_headless(&state, "Sofia".to_string(), None, None).unwrap();

    let l_recent = open_layaway_headless(
        &state,
        OpenLayawayInput {
            client_id: client.id.clone(),
            items: vec![SaleItemInput {
                product_id: prod_id.clone(),
                qty: 1,
                unit_price_cents: 30_000,
                discount_cents: 0,
            }],
            deposit_cents: 10_000,
            payment_method: "cash".to_string(),
            cashier_name: "Maria".to_string(),
            reference: None,
            payments: None,
        },
    )
    .unwrap();

    let l_old = open_layaway_headless(
        &state,
        OpenLayawayInput {
            client_id: client.id,
            items: vec![SaleItemInput {
                product_id: prod_id,
                qty: 1,
                unit_price_cents: 30_000,
                discount_cents: 0,
            }],
            deposit_cents: 10_000,
            payment_method: "cash".to_string(),
            cashier_name: "Maria".to_string(),
            reference: None,
            payments: None,
        },
    )
    .unwrap();

    // Backdate l_old by 65 days directly in SQLite
    {
        let conn = state.conn().unwrap();
        let old_ts = (Utc::now() - Duration::days(65)).to_rfc3339();
        conn.execute(
            "UPDATE layaways SET opened_at = ?1 WHERE id = ?2",
            params![old_ts, l_old.id],
        )
        .unwrap();
    }

    let active = list_active_layaways_headless(&state, None).unwrap();
    assert_eq!(active.len(), 2);

    let overdue = get_overdue_60d_layaways_headless(&state).unwrap();
    assert_eq!(overdue.len(), 1);
    assert_eq!(overdue[0].id, l_old.id);
    assert!(overdue[0].is_overdue_60d);
    assert!(overdue[0].days_open >= 64);
    assert_ne!(overdue[0].id, l_recent.id);

    // Completing payment marks layaway paid and clears active list
    let completed = record_layaway_payment_headless(
        &state,
        l_old.id,
        20_000,
        "card".to_string(),
        "Maria".to_string(),
        None,
    )
    .unwrap();
    assert_eq!(completed.status, "paid");
    assert_eq!(completed.balance_cents, 0);
}

#[test]
fn test_pin_gated_no_receipt_exchange() {
    let state = AppState::open_in_memory().unwrap();
    let p_ret = seed_product(&state, "SKU-RET", "Falda Negra", 40_000, 3);
    let p_rep = seed_product(&state, "SKU-REP", "Pantalon Gris", 55_000, 4);

    assert!(
        verify_exchange_pin_headless(&state, DEFAULT_SUPERVISOR_PIN.to_string())
            .unwrap()
            .valid
    );
    assert!(
        !verify_exchange_pin_headless(&state, "9999".to_string())
            .unwrap()
            .valid
    );

    let preview = preview_exchange_headless(
        &state,
        ExchangePreviewInput {
            original_ticket_id: None,
            returned_items: vec![ExchangeItemInput {
                product_id: p_ret.clone(),
                qty: 1,
            }],
            replacement_items: vec![ExchangeItemInput {
                product_id: p_rep.clone(),
                qty: 1,
            }],
        },
    )
    .unwrap();
    assert!(preview.requires_pin);
    assert_eq!(preview.net_due_cents, 15_000);

    // Reject missing or wrong PIN
    let missing_pin = complete_exchange_headless(
        &state,
        CompleteExchangeInput {
            original_ticket_id: None,
            supervisor_pin: None,
            returned_items: vec![ExchangeItemInput {
                product_id: p_ret.clone(),
                qty: 1,
            }],
            replacement_items: vec![ExchangeItemInput {
                product_id: p_rep.clone(),
                qty: 1,
            }],
            extra_payments: vec![PaymentInput {
                method: "cash".to_string(),
                amount_cents: 15_000,
                reference: None,
                tendered_cents: None,
            }],
            cashier_name: "Lucia".to_string(),
        },
    );
    assert!(missing_pin.is_err());

    let ok_res = complete_exchange_headless(
        &state,
        CompleteExchangeInput {
            original_ticket_id: None,
            supervisor_pin: Some(DEFAULT_SUPERVISOR_PIN.to_string()),
            returned_items: vec![ExchangeItemInput {
                product_id: p_ret.clone(),
                qty: 1,
            }],
            replacement_items: vec![ExchangeItemInput {
                product_id: p_rep.clone(),
                qty: 1,
            }],
            extra_payments: vec![PaymentInput {
                method: "cash".to_string(),
                amount_cents: 15_000,
                reference: None,
                tendered_cents: None,
            }],
            cashier_name: "Lucia".to_string(),
        },
    )
    .unwrap();
    assert_eq!(ok_res.net_due_cents, 15_000);
    assert!(ok_res.folio.is_some());

    let inv = list_inventory_headless(&state, None, None).unwrap();
    let ret_stock = inv.iter().find(|i| i.id == p_ret).unwrap().stock_qty;
    let rep_stock = inv.iter().find(|i| i.id == p_rep).unwrap().stock_qty;
    assert_eq!(ret_stock, 4);
    assert_eq!(rep_stock, 3);
}

fn sample_printer_profile() -> PrinterProfileConfig {
    PrinterProfileConfig {
        label_printer_name: None,
        printer_name_or_port: "MOCK".to_string(),
        paper_width: PaperWidth::Mm80,
        columns_override: None,
        encoding: EscPosEncoding::Cp850,
        drawer_kick: DrawerKickConfig::default(),
        header_lines: Vec::new(),
        footer_lines: vec!["Gracias".to_string()],
        include_unit_price: true,
        full_description: true,
    }
}

fn sample_scanner_profile() -> ScannerProfileConfig {
    ScannerProfileConfig {
        mode: ScannerMode::HidKeyboard,
        serial_port: None,
        baud_rate: None,
        suffix: "\r".to_string(),
    }
}

fn import_satellite_profile(state: &AppState, code: &str, name: &str) -> String {
    let sk = generate_signing_keypair();
    let profile = StoreProfile {
        profile_version: 1,
        store_id: Uuid::new_v4(),
        store_code: code.to_string(),
        store_name: name.to_string(),
        store_role: StoreRole::Satellite,
        master_api_url: "http://127.0.0.1:19999".to_string(),
        printer_config: sample_printer_profile(),
        scanner_config: sample_scanner_profile(),
        issued_at: Utc::now(),
    };
    let signed = SignedStoreProfile::sign(profile, &sk).unwrap();
    let vk = signed.public_key_hex.clone();
    let json = serde_json::to_string(&signed).unwrap();
    let status = import_store_profile_headless(state, json, Some(vk)).unwrap();
    assert_eq!(status.role, "satellite");
    status.store_id
}

#[tokio::test]
async fn test_satellite_rejects_master_inventory_and_catalog_mutations() {
    let state = AppState::open_in_memory().unwrap();
    let prod_id = seed_product(&state, "SKU-SAT", "Saco Beige", 80_000, 5);
    let sat_store_id = import_satellite_profile(&state, "SAT-02", "Sucursal Norte");

    // Headless inventory/catalog mutations now succeed on Satellite (role parity)
    let adjusted =
        adjust_inventory_headless(&state, prod_id.clone(), 5, "Test".to_string(), None).unwrap();
    // seed_product populated DEFAULT_STORE_ID before import_satellite_profile switched active_store_id to sat_store_id (starting at 0).
    assert_eq!(adjusted.stock_qty, 5);

    let created = upsert_product_headless(
        &state,
        ProductUpsertInput {
            id: None,
            sku: Some("SKU-ALLOWED".to_string()),
            barcode: "123".to_string(),
            name: "Allowed".to_string(),
            category: "General".to_string(),
            size: "S".to_string(),
            color: "Rojo".to_string(),
            price_cents: 1000,
            cost_cents: 500,
            active: true,
            label_text: None,
            origin_type: None,
        },
    )
    .unwrap();
    assert_eq!(created.barcode, "123");

    // Non-price metadata edits succeed on Satellite
    let meta_edited = upsert_product_headless(
        &state,
        ProductUpsertInput {
            id: Some(prod_id.clone()),
            sku: Some("SKU-SAT".to_string()),
            barcode: "750SKU-SAT".to_string(),
            name: "Saco Editado".to_string(),
            category: "Vestidos".to_string(),
            size: "M".to_string(),
            color: "Azul".to_string(),
            price_cents: 80_000,
            cost_cents: 40_000,
            active: true,
            label_text: None,
            origin_type: None,
        },
    )
    .unwrap();
    assert_eq!(meta_edited.name, "Saco Editado");

    // Price updates succeed and stamp price_updated_by_store_id
    let price_updated = upsert_product_headless(
        &state,
        ProductUpsertInput {
            id: Some(prod_id.clone()),
            sku: Some("SKU-SAT".to_string()),
            barcode: "750SKU-SAT".to_string(),
            name: "Saco Editado".to_string(),
            category: "Vestidos".to_string(),
            size: "M".to_string(),
            color: "Azul".to_string(),
            price_cents: 85_000,
            cost_cents: 40_000,
            active: true,
            label_text: None,
            origin_type: None,
        },
    )
    .unwrap();
    assert_eq!(price_updated.price_cents, 85_000);

    {
        let conn = state.conn().unwrap();
        let (updated_at, updated_by): (Option<String>, Option<String>) = conn
            .query_row(
                "SELECT price_updated_at, price_updated_by_store_id FROM products WHERE id = ?1",
                params![prod_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(updated_at.as_deref().is_some_and(|s| !s.is_empty()));
        assert_eq!(updated_by.as_deref(), Some(sat_store_id.as_str()));
    }

    // Satellite with a configured remote server fails closed when refresh cannot succeed
    let (_, remote_nonce) =
        install_local_session(&state, &["catalog", "adjustments", "prices"], 1, "");
    assert!(cashier::authorize(&state, &remote_nonce, "catalog")
        .await
        .is_err());

    // Clear server_url/sync_token so local (no-server) grant parity is exercised on both roles
    {
        let conn = state.conn().unwrap();
        set_setting(&conn, "server_url", "").unwrap();
        set_setting(&conn, "sync_token", "").unwrap();
    }

    // Host/satellite grant parity via cashier::authorize
    let host_state = AppState::open_in_memory().unwrap();
    for s in [&state, &host_state] {
        let (_, unauth_nonce) = install_local_session(s, &["checkout"], 1, "");
        assert!(cashier::authorize(s, &unauth_nonce, "catalog")
            .await
            .is_err());
        assert!(cashier::authorize(s, &unauth_nonce, "adjustments")
            .await
            .is_err());
        assert!(cashier::authorize(s, &unauth_nonce, "prices")
            .await
            .is_err());

        let (_, auth_nonce) =
            install_local_session(s, &["catalog", "adjustments", "prices"], 1, "");
        assert!(cashier::authorize(s, &auth_nonce, "catalog").await.is_ok());
        assert!(cashier::authorize(s, &auth_nonce, "adjustments")
            .await
            .is_ok());
        assert!(cashier::authorize(s, &auth_nonce, "prices").await.is_ok());
    }
}

#[test]
fn test_catalog_only_upsert_preserves_price_updated_at() {
    let state = AppState::open_in_memory().unwrap();
    let prod_id = seed_product(&state, "SKU-CAT-ONLY", "Blusa Original", 50_000, 3);
    let old_ts = "2024-01-15T10:00:00+00:00";
    let old_store = Uuid::new_v4().to_string();
    {
        let conn = state.conn().unwrap();
        conn.execute(
            "INSERT INTO stores (id, code, name, role, is_active, created_at, updated_at)
             VALUES (?1, 'OLD-01', 'Tienda Previa', 'satellite', 1, ?2, ?2)",
            params![old_store, old_ts],
        )
        .unwrap();
        conn.execute(
            "UPDATE products SET price_updated_at = ?2, price_updated_by_store_id = ?3 WHERE id = ?1",
            params![prod_id, old_ts, old_store],
        )
        .unwrap();
    }

    let updated = upsert_product_headless(
        &state,
        ProductUpsertInput {
            id: Some(prod_id.clone()),
            sku: Some("SKU-CAT-ONLY".to_string()),
            barcode: "750SKU-CAT-ONLY".to_string(),
            name: "Blusa Metadata Nueva".to_string(),
            category: "General".to_string(),
            size: "M".to_string(),
            color: "Blanco".to_string(),
            price_cents: 50_000,
            cost_cents: 25_000,
            active: true,
            label_text: None,
            origin_type: None,
        },
    )
    .unwrap();
    assert_eq!(updated.name, "Blusa Metadata Nueva");
    let conn = state.conn().unwrap();
    let (ts, by): (String, String) = conn
        .query_row(
            "SELECT price_updated_at, price_updated_by_store_id FROM products WHERE id = ?1",
            params![prod_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(ts, old_ts);
    assert_eq!(by, old_store);
}

#[test]
fn test_ed25519_import_store_profile_valid_and_tampered() {
    let state = AppState::open_in_memory().unwrap();
    let sk = generate_signing_keypair();
    let store_id = Uuid::new_v4();
    let profile = StoreProfile {
        profile_version: 1,
        store_id,
        store_code: "M-99".to_string(),
        store_name: "Boutique Centro".to_string(),
        store_role: StoreRole::Master,
        master_api_url: "https://pos.local".to_string(),
        printer_config: PrinterProfileConfig {
            label_printer_name: Some("Zebra EPL2".into()),
            ..sample_printer_profile()
        },
        scanner_config: sample_scanner_profile(),
        issued_at: Utc::now(),
    };
    let mut signed = SignedStoreProfile::sign(profile, &sk).unwrap();
    let vk = signed.public_key_hex.clone();
    let valid_json = serde_json::to_string(&signed).unwrap();
    let status = import_store_profile_headless(&state, valid_json, Some(vk.clone())).unwrap();
    assert_eq!(status.store_id, store_id.to_string());
    assert_eq!(status.store_name, "Boutique Centro");
    assert_eq!(status.role, "master");

    assert_eq!(
        load_label_printer_config(&state.conn().unwrap()).unwrap().label_printer_name,
        "Zebra EPL2"
    );

    // Tamper with payload after signing
    signed.payload.store_name = "Hacked Store".to_string();
    let tampered_json = serde_json::to_string(&signed).unwrap();
    let err = import_store_profile_headless(&state, tampered_json, Some(vk));
    assert!(err.is_err());
}

#[test]
fn test_mock_printer_receipt_reprint_and_drawer_bytes() {
    let state = AppState::open_in_memory().unwrap();
    update_printer_config_headless(&state, "MOCK".to_string(), None, true, None, None).unwrap();
    {
        let conn = state.conn().unwrap();
        let loaded = load_printer_config(&conn).unwrap();
        assert_eq!(loaded.receipt, pos_core::escpos::ReceiptConfig::default());
    }
    let prod_id = seed_product(&state, "SKU-PRT", "Zapato Piel", 95_000, 6);

    let receipt = create_sale_headless(
        &state,
        CreateSaleInput {
            items: vec![SaleItemInput {
                product_id: prod_id,
                qty: 1,
                unit_price_cents: 95_000,
                discount_cents: 0,
            }],
            payments: vec![PaymentInput {
                method: "cash".to_string(),
                amount_cents: 95_000,
                reference: None,
                tendered_cents: None,
            }],
            cashier_name: "Elena".to_string(),
            print_receipt: Some(true),
            discount_auth_pin: None,
        },
    )
    .unwrap();
    assert!(receipt.printed);
    assert_eq!(state.mock_printer.recorded_jobs().len(), 1);
    let first_bytes = state.mock_printer.last_job().unwrap();
    let contains = |needle: &[u8]| first_bytes.windows(needle.len()).any(|w| w == needle);
    assert!(contains(b"Folio"));
    assert!(contains(b"Total"));
    assert!(contains(b"\x1d\x76\x30"));
    assert!(contains(b"\x1b\x70"));
    let date_label = DateTime::parse_from_rfc3339(&receipt.created_at)
        .unwrap()
        .with_timezone(&Local)
        .format("%d/%m/%Y %I:%M %p")
        .to_string();
    assert!(contains(date_label.as_bytes()));

    let reprint = reprint_last_receipt_headless(&state).unwrap();
    assert!(reprint.reprinted);
    assert_eq!(reprint.ticket_id, Some(receipt.ticket_id));
    assert_eq!(state.mock_printer.recorded_jobs().len(), 2);
    let reprinted = state.mock_printer.last_job().unwrap();
    assert!(!reprinted.windows(2).any(|w| w == [0x1b, 0x70]));
    assert!(reprinted.windows(5).any(|w| w == b"Folio"));
}

#[tokio::test]
async fn test_offline_sync_worker_and_corte_summary() {
    let state = AppState::open_in_memory().unwrap();
    let prod_id = seed_product(&state, "SKU-CORTE", "Camisa Lino", 45_000, 10);

    create_sale_headless(
        &state,
        CreateSaleInput {
            items: vec![SaleItemInput {
                product_id: prod_id,
                qty: 2,
                unit_price_cents: 45_000,
                discount_cents: 0,
            }],
            payments: vec![
                PaymentInput {
                    method: "cash".to_string(),
                    amount_cents: 50_000,
                    reference: None,
                    tendered_cents: None,
                },
                PaymentInput {
                    method: "card".to_string(),
                    amount_cents: 40_000,
                    reference: None,
                    tendered_cents: None,
                },
            ],
            cashier_name: "Carlos".to_string(),
            print_receipt: Some(false),
            discount_auth_pin: None,
        },
    )
    .unwrap();

    let history = list_sales_history_headless(&state, Some(10), Some(false), None).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].item_count, 2);

    let summary = get_corte_summary_headless(&state, None).unwrap();
    assert_eq!(summary.sales_count, 1);
    assert_eq!(summary.sales_total_cents, 90_000);
    assert_eq!(summary.cash_cents, 50_000);
    assert_eq!(summary.card_cents, 40_000);
    assert_eq!(summary.expected_drawer_cents, 50_000);

    let closed = close_corte_headless(
        &state,
        49_500,
        Some("Faltante 5".into()),
        "Carlos".into(),
        None,
    )
    .unwrap();
    assert_eq!(closed.difference_cents, -500);

    // Offline trigger_sync must succeed gracefully without losing pending outbox events
    let sync_res = trigger_sync_headless(&state).await.unwrap();
    assert_eq!(sync_res.pushed, 0);
    assert!(sync_res.error.is_some());
    assert!(
        get_store_status_headless(&state)
            .unwrap()
            .sync_pending_count
            > 0
    );
}

#[test]
fn test_upsert_product_without_sku_and_barcode_lookup() {
    let state = AppState::open_in_memory().unwrap();

    let created = upsert_product_headless(
        &state,
        ProductUpsertInput {
            id: None,
            sku: None,
            barcode: "750999888777".to_string(),
            name: "Bolso Piel".to_string(),
            category: "Accesorios".to_string(),
            size: "U".to_string(),
            color: "Cafe".to_string(),
            price_cents: 65_000,
            cost_cents: 30_000,
            active: true,
            label_text: None,
            origin_type: None,
        },
    )
    .unwrap();
    assert_eq!(created.sku, "750999888777");
    assert_eq!(created.barcode, "750999888777");

    let updated = upsert_product_headless(
        &state,
        ProductUpsertInput {
            id: None,
            sku: None,
            barcode: "750999888777".to_string(),
            name: "Bolso Piel Premium".to_string(),
            category: "Accesorios".to_string(),
            size: "U".to_string(),
            color: "Negro".to_string(),
            price_cents: 72_000,
            cost_cents: 32_000,
            active: true,
            label_text: None,
            origin_type: None,
        },
    )
    .unwrap();
    assert_eq!(updated.id, created.id);
    assert_eq!(updated.sku, "750999888777");
    assert_eq!(updated.name, "Bolso Piel Premium");
    assert_eq!(updated.color, "Negro");
    assert_eq!(updated.price_cents, 72_000);
}

#[test]
fn test_cross_store_inventory_and_store_listing() {
    let state = AppState::open_in_memory().unwrap();
    let prod_id = seed_product(&state, "SKU-CROSS", "Sueter Tejido", 48_000, 4);

    let sat_id = Uuid::new_v4().to_string();
    {
        let conn = state.conn().unwrap();
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO stores (id, code, name, role, is_active, created_at, updated_at)
             VALUES (?1, 'SAT-03', 'Sucursal Sur', 'satellite', 1, ?2, ?2)",
            params![sat_id, now],
        )
        .unwrap();
    }

    let stores = list_stores_headless(&state).unwrap();
    assert_eq!(stores.len(), 2);
    assert_eq!(stores[0].role, "master");
    assert!(stores
        .iter()
        .any(|s| s.id == sat_id && s.role == "satellite"));

    let sat_adj = adjust_inventory_headless(
        &state,
        prod_id.clone(),
        7,
        "Asignacion sucursal".to_string(),
        Some(sat_id.clone()),
    )
    .unwrap();
    assert_eq!(sat_adj.stock_qty, 7);

    let sat_inv = list_inventory_headless(&state, None, Some(sat_id.clone())).unwrap();
    assert_eq!(
        sat_inv.iter().find(|i| i.id == prod_id).unwrap().stock_qty,
        7
    );

    let per_store = list_product_store_inventories_headless(&state, prod_id).unwrap();
    assert_eq!(per_store.len(), 2);
    let master_row = per_store.iter().find(|s| s.role == "master").unwrap();
    let sat_row = per_store.iter().find(|s| s.store_id == sat_id).unwrap();
    assert_eq!(master_row.stock_qty, 4);
    assert_eq!(sat_row.stock_qty, 7);
}

#[test]
fn test_sale_payment_references_voucher_receipt_and_corte() {
    let state = AppState::open_in_memory().unwrap();
    update_printer_config_headless(&state, "MOCK".to_string(), None, true, None, None).unwrap();
    let prod_id = seed_product(&state, "SKU-VALE", "Abrigo Lana", 60_000, 5);

    let receipt = create_sale_headless(
        &state,
        CreateSaleInput {
            items: vec![SaleItemInput {
                product_id: prod_id,
                qty: 1,
                unit_price_cents: 60_000,
                discount_cents: 0,
            }],
            payments: vec![
                PaymentInput {
                    method: "card".to_string(),
                    amount_cents: 40_000,
                    reference: Some("AUTH-1234".to_string()),
                    tendered_cents: None,
                },
                PaymentInput {
                    method: "voucher".to_string(),
                    amount_cents: 20_000,
                    reference: Some("VALE-9988".to_string()),
                    tendered_cents: None,
                },
            ],
            cashier_name: "Diana".to_string(),
            print_receipt: Some(true),
            discount_auth_pin: None,
        },
    )
    .unwrap();
    assert!(receipt.printed);

    let job_bytes = state.mock_printer.last_job().unwrap();
    let job_text = String::from_utf8_lossy(&job_bytes);
    assert!(job_text.contains("VALETODO"));
    assert!(job_text.contains("VALE-9988"));
    assert!(job_text.contains("AUTH-1234"));

    let detail = get_sale_detail_headless(&state, receipt.ticket_id).unwrap();
    assert_eq!(detail.payments.len(), 2);
    assert_eq!(
        detail
            .payments
            .iter()
            .find(|p| p.method == "card")
            .unwrap()
            .reference
            .as_deref(),
        Some("AUTH-1234")
    );
    assert_eq!(
        detail
            .payments
            .iter()
            .find(|p| p.method == "voucher")
            .unwrap()
            .reference
            .as_deref(),
        Some("VALE-9988")
    );

    let corte = get_corte_summary_headless(&state, None).unwrap();
    assert_eq!(corte.card_cents, 40_000);
    assert_eq!(corte.voucher_cents, 20_000);
    assert_eq!(corte.sales_total_cents, 60_000);
}

#[test]
fn test_sales_history_date_filter_chronological_and_detail() {
    let state = AppState::open_in_memory().unwrap();
    let prod_id = seed_product(&state, "SKU-HIST", "Chamarra", 35_000, 10);

    let mut ticket_ids = Vec::new();
    for cashier in ["Cajero1", "Cajero2", "Cajero3"] {
        let res = create_sale_headless(
            &state,
            CreateSaleInput {
                items: vec![SaleItemInput {
                    product_id: prod_id.clone(),
                    qty: 1,
                    unit_price_cents: 35_000,
                    discount_cents: 0,
                }],
                payments: vec![PaymentInput {
                    method: "cash".to_string(),
                    amount_cents: 35_000,
                    reference: None,
                    tendered_cents: None,
                }],
                cashier_name: cashier.to_string(),
                print_receipt: Some(false),
                discount_auth_pin: None,
            },
        )
        .unwrap();
        ticket_ids.push(res.ticket_id);
    }

    let target_date: String = {
        let conn = state.conn().unwrap();
        conn.execute(
            "UPDATE sales_tickets SET sold_at = ?1 WHERE id = ?2",
            params!["2026-05-10T18:00:00Z", ticket_ids[0]],
        )
        .unwrap();
        conn.execute(
            "UPDATE sales_tickets SET sold_at = ?1 WHERE id = ?2",
            params!["2026-05-10T14:00:00Z", ticket_ids[1]],
        )
        .unwrap();
        conn.execute(
            "UPDATE sales_tickets SET sold_at = ?1 WHERE id = ?2",
            params!["2026-05-09T16:00:00Z", ticket_ids[2]],
        )
        .unwrap();
        conn.query_row(
            "SELECT substr(datetime('2026-05-10T14:00:00Z', 'localtime'), 1, 10)",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };

    let filtered =
        list_sales_history_headless(&state, Some(50), Some(false), Some(target_date)).unwrap();
    assert_eq!(filtered.len(), 2);
    // Chronological ASC order: 14:00 (ticket_ids[1]) before 18:00 (ticket_ids[0])
    assert_eq!(filtered[0].ticket_id, ticket_ids[1]);
    assert_eq!(filtered[1].ticket_id, ticket_ids[0]);

    let detail = get_sale_detail_headless(&state, filtered[0].ticket_id.clone()).unwrap();
    assert_eq!(detail.cashier_name, "Cajero2");
    assert_eq!(detail.total_cents, 35_000);
    assert_eq!(detail.items.len(), 1);
    assert_eq!(detail.items[0].product_id, prod_id);
    assert_eq!(detail.items[0].qty, 1);
    assert_eq!(detail.payments.len(), 1);
}

#[test]
fn test_layaway_cancel_restores_stock_and_payoff_saves_ref_and_deletes_client() {
    let state = AppState::open_in_memory().unwrap();
    let prod_id = seed_product(&state, "SKU-LAY", "Botin Cuero", 30_000, 5);

    // 1) Cancel layaway restores stock
    let client_cancel =
        create_client_headless(&state, "Cliente Cancel".to_string(), None, None).unwrap();
    let lay_cancel = open_layaway_headless(
        &state,
        OpenLayawayInput {
            client_id: client_cancel.id,
            items: vec![SaleItemInput {
                product_id: prod_id.clone(),
                qty: 2,
                unit_price_cents: 30_000,
                discount_cents: 0,
            }],
            deposit_cents: 10_000,
            payment_method: "cash".to_string(),
            cashier_name: "Maria".to_string(),
            reference: None,
            payments: None,
        },
    )
    .unwrap();

    let inv_mid = list_inventory_headless(&state, None, None).unwrap();
    let row_mid = inv_mid.iter().find(|i| i.id == prod_id).unwrap();
    assert_eq!(row_mid.stock_qty, 5);
    assert_eq!(row_mid.apartados_qty, 2);

    let cancelled = cancel_layaway_headless(&state, lay_cancel.id.clone()).unwrap();
    assert_eq!(cancelled.status, "cancelled");

    let inv_after_cancel = list_inventory_headless(&state, None, None).unwrap();
    let row_after = inv_after_cancel.iter().find(|i| i.id == prod_id).unwrap();
    assert_eq!(row_after.stock_qty, 5);
    assert_eq!(row_after.apartados_qty, 0);

    // 2) Layaway payment saves reference and deletes client on final payoff
    let client_pay =
        create_client_headless(&state, "Cliente Payoff".to_string(), None, None).unwrap();
    let lay_pay = open_layaway_headless(
        &state,
        OpenLayawayInput {
            client_id: client_pay.id.clone(),
            items: vec![SaleItemInput {
                product_id: prod_id.clone(),
                qty: 1,
                unit_price_cents: 30_000,
                discount_cents: 0,
            }],
            deposit_cents: 10_000,
            payment_method: "card".to_string(),
            cashier_name: "Maria".to_string(),
            reference: Some("DEP-01".to_string()),
            payments: None,
        },
    )
    .unwrap();

    let paid = record_layaway_payment_headless(
        &state,
        lay_pay.id.clone(),
        20_000,
        "voucher".to_string(),
        "Maria".to_string(),
        Some("PAY-777".to_string()),
    )
    .unwrap();
    assert_eq!(paid.status, "paid");
    assert_eq!(paid.balance_cents, 0);

    let conn = state.conn().unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT reference FROM layaway_payments WHERE layaway_id = ?1 ORDER BY paid_at ASC",
        )
        .unwrap();
    let refs: Vec<Option<String>> = stmt
        .query_map(params![lay_pay.id], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert_eq!(
        refs,
        vec![Some("DEP-01".to_string()), Some("PAY-777".to_string())]
    );

    let client_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM clients WHERE id = ?1",
            params![client_pay.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(client_count, 0);
}

#[test]
fn inventory_negative_stock_accepts_partial_recovery_only() {
    let state = AppState::open_in_memory().unwrap();
    let product = seed_product(&state, "NEG", "Ajuste", 100, 1);
    state.conn().unwrap().execute(
        "UPDATE store_inventory SET quantity = -5 WHERE product_id = ?1",
        params![product],
    ).unwrap();
    let adjust = |qty| adjust_inventory_headless(&state, product.clone(), qty, "Manual".into(), None);
    assert!(adjust(-1).is_err());
    let partial = adjust(2).unwrap();
    assert_eq!(partial.stock_qty, -3);
    assert_eq!(partial.available_qty, 0);
    assert!(partial.stock_known);
    assert_eq!(adjust(3).unwrap().stock_qty, 0);
    assert!(adjust(-1).is_err());
}

#[test]
fn test_quick_add_zero_stock_on_satellite() {
    let state = AppState::open_in_memory().unwrap();
    let prod_id = seed_product(&state, "SKU-ZERO", "Gorra Negra", 15_000, 0);
    import_satellite_profile(&state, "SAT-04", "Sucursal Oeste");

    // Quick-add succeeds on Satellite when stock is 0
    let added = quick_add_zero_stock_headless(&state, prod_id.clone(), 3).unwrap();
    assert_eq!(added.stock_qty, 3);

    // Quick-add is rejected once stock > 0
    let non_zero_err = quick_add_zero_stock_headless(&state, prod_id.clone(), 2);
    assert!(non_zero_err.is_err());

    // Standard adjust_inventory is no longer rejected by machine role on Satellite
    let adjusted =
        adjust_inventory_headless(&state, prod_id, 2, "Manual".to_string(), None).unwrap();
    assert_eq!(adjusted.stock_qty, 5);
}

#[test]
fn test_resolve_db_path_precedence_and_env() {
    let app_dir = Some(PathBuf::from("/tmp/app-data"));

    // 1) Pure precedence checks
    assert_eq!(
        resolve_db_path_with(
            Some("  /tmp/custom/override.sqlite3  "),
            Some("/tmp/data-dir"),
            app_dir.clone(),
        ),
        PathBuf::from("/tmp/custom/override.sqlite3")
    );
    assert_eq!(
        resolve_db_path_with(Some("   "), Some(" /tmp/data-dir "), app_dir.clone()),
        PathBuf::from("/tmp/data-dir/pos-desktop.sqlite3")
    );
    assert_eq!(
        resolve_db_path_with(None, Some(""), app_dir),
        PathBuf::from("/tmp/app-data/pos-desktop.sqlite3")
    );
    assert_eq!(
        resolve_db_path_with(None, None, None),
        PathBuf::from("pos-desktop.sqlite3")
    );

    // 2) Single-threaded env var check with cleanup
    let prev_db = std::env::var_os("POS_DESKTOP_DB_PATH");
    let prev_dir = std::env::var_os("POS_DESKTOP_DATA_DIR");

    std::env::set_var("POS_DESKTOP_DATA_DIR", "/tmp/env-data-dir");
    std::env::set_var("POS_DESKTOP_DB_PATH", "/tmp/env-explicit.sqlite3");
    assert_eq!(
        resolve_db_path_from_env(Some(PathBuf::from("/tmp/fallback"))),
        PathBuf::from("/tmp/env-explicit.sqlite3")
    );

    std::env::remove_var("POS_DESKTOP_DB_PATH");
    assert_eq!(
        resolve_db_path_from_env(Some(PathBuf::from("/tmp/fallback"))),
        PathBuf::from("/tmp/env-data-dir/pos-desktop.sqlite3")
    );

    std::env::remove_var("POS_DESKTOP_DATA_DIR");
    assert_eq!(
        resolve_db_path_from_env(Some(PathBuf::from("/tmp/fallback"))),
        PathBuf::from("/tmp/fallback/pos-desktop.sqlite3")
    );

    match prev_db {
        Some(v) => std::env::set_var("POS_DESKTOP_DB_PATH", v),
        None => std::env::remove_var("POS_DESKTOP_DB_PATH"),
    }
    match prev_dir {
        Some(v) => std::env::set_var("POS_DESKTOP_DATA_DIR", v),
        None => std::env::remove_var("POS_DESKTOP_DATA_DIR"),
    }
}

#[test]
fn test_opening_migrated_db_without_app_settings_keeps_migrated_store() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("migrated_master.sqlite3");
    let migrated_store_id = Uuid::new_v4().to_string();

    {
        let conn = Connection::open(&db_path).unwrap();
        pos_core::db::sqlite::apply_migrations(&conn).unwrap();
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO stores (id, code, name, role, is_active, created_at, updated_at)
             VALUES (?1, 'master', 'Boutique Migrada', 'master', 1, ?2, ?2)",
            params![migrated_store_id, now],
        )
        .unwrap();
    }

    let state = AppState::open(&db_path).unwrap();
    let status = get_store_status_headless(&state).unwrap();
    assert_eq!(status.store_id, migrated_store_id);
    assert_eq!(status.store_name, "Boutique Migrada");
    assert_eq!(status.role, "master");

    let stores = list_stores_headless(&state).unwrap();
    assert_eq!(stores.len(), 1);
    assert_eq!(stores[0].id, migrated_store_id);
}

#[test]
fn test_import_profile_reuses_migrated_store_by_code_and_applies_printer_config() {
    let conn = Connection::open_in_memory().unwrap();
    let migrated_store_id = Uuid::new_v4().to_string();
    let prod_id = Uuid::new_v4().to_string();

    {
        pos_core::db::sqlite::apply_migrations(&conn).unwrap();
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO stores (id, code, name, role, is_active, created_at, updated_at)
             VALUES (?1, 'master', 'Matriz Legacy', 'master', 1, ?2, ?2)",
            params![migrated_store_id, now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO products (id, sku, barcode, name, size, color, price_cents, cost_cents, price_updated_at, price_updated_by_store_id, is_active, created_at, updated_at)
             VALUES (?1, 'SKU-MIG', '750MIG01', 'Vestido Migrado', 'M', 'Rojo', 45000, 20000, ?3, ?2, 1, ?3, ?3)",
            params![prod_id, migrated_store_id, now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO store_inventory (store_id, product_id, quantity, min_stock, updated_at)
             VALUES (?1, ?2, 12, 2, ?3)",
            params![migrated_store_id, prod_id, now],
        )
        .unwrap();
    }

    let state = AppState::from_connection(conn).unwrap();
    let sk = generate_signing_keypair();
    let mut printer_cfg = sample_printer_profile();
    printer_cfg.printer_name_or_port = "COM3".to_string();
    printer_cfg.paper_width = PaperWidth::Mm58;
    printer_cfg.columns_override = Some(30);
    printer_cfg.encoding = EscPosEncoding::Cp1252;
    printer_cfg.drawer_kick = DrawerKickConfig {
        pin: 0,
        t1_pulse: 25,
        t2_pulse: 250,
        custom_hex: None,
    };

    let profile = StoreProfile {
        profile_version: 1,
        store_id: Uuid::new_v4(), // Different UUID from migrated store
        store_code: "master".to_string(),
        store_name: "Matriz Portable".to_string(),
        store_role: StoreRole::Master,
        master_api_url: "".to_string(),
        printer_config: printer_cfg,
        scanner_config: sample_scanner_profile(),
        issued_at: Utc::now(),
    };
    let signed = SignedStoreProfile::sign(profile, &sk).unwrap();
    let vk = signed.public_key_hex.clone();
    let json = serde_json::to_string(&signed).unwrap();

    let status = import_store_profile_headless(&state, json, Some(vk)).unwrap();
    assert_eq!(status.store_id, migrated_store_id);
    assert_eq!(status.store_name, "Matriz Portable");
    assert_eq!(status.server_url, "");
    assert_eq!(status.printer_name, "COM3");
    assert!(status.cash_drawer_enabled);

    let stores = list_stores_headless(&state).unwrap();
    assert_eq!(stores.len(), 1);
    assert_eq!(stores[0].id, migrated_store_id);

    // Migrated product and inventory remain visible under the reused store ID
    let inv = list_inventory_headless(&state, None, None).unwrap();
    let item = inv.iter().find(|i| i.id == prod_id).unwrap();
    assert_eq!(item.stock_qty, 12);

    // Serial port persisted for COM3, and empty custom_hex / zero pulses disable cash drawer
    {
        let conn = state.conn().unwrap();
        let loaded = load_printer_config(&conn).unwrap();
        assert_eq!(loaded.printer_name, "COM3");
        assert_eq!(loaded.serial_port.as_deref(), Some("COM3"));
        assert!(loaded.cash_drawer_enabled);
        assert_eq!(loaded.receipt.paper_width, PaperWidth::Mm58);
        assert_eq!(loaded.receipt.columns_override, Some(30));
        assert_eq!(loaded.receipt.encoding, EscPosEncoding::Cp1252);
        assert_eq!(
            get_setting(&conn, "printer_serial_port")
                .unwrap()
                .as_deref(),
            Some("COM3")
        );
    }

    // Switching the connection to the mock printer preserves the imported format.
    update_printer_config_headless(
        &state,
        "MOCK".to_string(),
        None,
        true,
        None,
        Some(30),
    )
    .unwrap();
    let sale = create_sale_headless(
        &state,
        CreateSaleInput {
            items: vec![SaleItemInput {
                product_id: prod_id.clone(),
                qty: 1,
                unit_price_cents: 45_000,
                discount_cents: 0,
            }],
            payments: vec![PaymentInput {
                method: "card".to_string(),
                amount_cents: 45_000,
                reference: Some("ABC-123".to_string()),
                tendered_cents: None,
            }],
            cashier_name: "Elena".to_string(),
            print_receipt: Some(true),
            discount_auth_pin: None,
        },
    )
    .unwrap();
    assert!(sale.printed);
    let bytes = state.mock_printer.last_job().unwrap();
    assert!(bytes.starts_with(&[0x1b, 0x40, 0x1b, 0x74, 16]));
    assert!(bytes.windows(7).any(|w| w == b"ABC-123"));

    let mut disabled_printer_cfg = sample_printer_profile();
    disabled_printer_cfg.printer_name_or_port = "EPSON TM-T20III".to_string();
    disabled_printer_cfg.drawer_kick = DrawerKickConfig {
        pin: 0,
        t1_pulse: 0,
        t2_pulse: 0,
        custom_hex: Some("".to_string()),
    };
    let profile2 = StoreProfile {
        profile_version: 1,
        store_id: Uuid::new_v4(),
        store_code: "MASTER".to_string(),
        store_name: "Matriz Portable".to_string(),
        store_role: StoreRole::Master,
        master_api_url: "".to_string(),
        printer_config: disabled_printer_cfg,
        scanner_config: sample_scanner_profile(),
        issued_at: Utc::now(),
    };
    let signed2 = SignedStoreProfile::sign(profile2, &sk).unwrap();
    let vk2 = signed2.public_key_hex.clone();
    let status2 =
        import_store_profile_headless(&state, serde_json::to_string(&signed2).unwrap(), Some(vk2))
            .unwrap();
    assert_eq!(status2.store_id, migrated_store_id);
    assert_eq!(status2.printer_name, "EPSON TM-T20III");
    assert!(!status2.cash_drawer_enabled);

    let conn = state.conn().unwrap();
    let loaded = load_printer_config(&conn).unwrap();
    assert_eq!(loaded.receipt, pos_core::escpos::ReceiptConfig::default());
    assert_eq!(
        get_setting(&conn, "printer_serial_port")
            .unwrap()
            .as_deref(),
        Some("")
    );
}

fn encode_base64_for_test(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(((input.len() + 2) / 3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = if chunk.len() > 1 {
            chunk[1] as usize
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            chunk[2] as usize
        } else {
            0
        };
        out.push(TABLE[b0 >> 2] as char);
        out.push(TABLE[((b0 & 0x03) << 4) | (b1 >> 4)] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((b1 & 0x0f) << 2) | (b2 >> 6)] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[b2 & 0x3f] as char
        } else {
            '='
        });
    }
    out
}

#[test]
fn test_decode_base64_valid_whitespace_and_invalid() {
    assert_eq!(decode_base64("SGVsbG8=").unwrap(), b"Hello");
    assert_eq!(decode_base64("SGVs\n bG8h\r\n").unwrap(), b"Hello!");
    assert_eq!(decode_base64("YQ==").unwrap(), b"a");
    assert!(decode_base64("").is_err());
    assert!(decode_base64("abc").is_err());
    assert!(decode_base64("SGVs*G8=").is_err());
    assert!(decode_base64("=GVsbG8=").is_err());
}

#[test]
fn test_import_store_profile_preserves_existing_master_url_when_empty() {
    let state = AppState::open_in_memory().unwrap();
    {
        let conn = state.conn().unwrap();
        set_setting(&conn, "server_url", "https://100.64.0.10:8443").unwrap();
    }

    let sk = generate_signing_keypair();
    let profile = StoreProfile {
        profile_version: 1,
        store_id: Uuid::new_v4(),
        store_code: "SAT-01".to_string(),
        store_name: "Sucursal Preserva URL".to_string(),
        store_role: StoreRole::Satellite,
        master_api_url: "   ".to_string(),
        printer_config: sample_printer_profile(),
        scanner_config: sample_scanner_profile(),
        issued_at: Utc::now(),
    };
    let signed = SignedStoreProfile::sign(profile, &sk).unwrap();
    let status =
        import_store_profile_headless(&state, serde_json::to_string(&signed).unwrap(), None)
            .unwrap();
    assert_eq!(status.server_url, "https://100.64.0.10:8443");
}

#[test]
fn test_import_seed_database_swaps_creates_backup_and_rejects_invalid() {
    let mem_state = AppState::open_in_memory().unwrap();
    let mem_err = import_seed_database_headless(&mem_state, "U1FMaXRl".to_string()).unwrap_err();
    assert!(mem_err.contains("in-memory"));

    let dir = tempdir().unwrap();
    let live_db = dir.path().join("live.sqlite3");
    let state = AppState::open(&live_db).unwrap();

    use pos_desktop_lib::commands::setup::{self, stage_profile};
    assert_eq!(setup::stage(&state.conn().unwrap()).unwrap(), "fresh");
    let signed = SignedStoreProfile::sign(
        StoreProfile {
            profile_version: 1,
            store_id: Uuid::new_v4(),
            store_code: "SEED-01".into(),
            store_name: "Tienda Semilla".into(),
            store_role: StoreRole::Master,
            master_api_url: "http://127.0.0.1:18888".into(),
            printer_config: sample_printer_profile(),
            scanner_config: sample_scanner_profile(),
            issued_at: Utc::now(),
        },
        &generate_signing_keypair(),
    )
    .unwrap();
    let json = serde_json::to_string(&signed).unwrap();
    stage_profile(&state, json.clone(), None, false).unwrap();
    assert_eq!(
        get_store_status_headless(&state).unwrap().store_id,
        DEFAULT_STORE_ID
    );
    assert!(AppState::open(&live_db).is_err());
    drop(state);
    let state = AppState::open(&live_db).unwrap();
    assert_eq!(setup::stage(&state.conn().unwrap()).unwrap(), "staged");

    // Reject non-SQLite bytes
    assert!(
        import_seed_database_headless(&state, encode_base64_for_test(b"not a sqlite file"))
            .is_err()
    );

    // Reject SQLite DB missing required tables
    let empty_sqlite_path = dir.path().join("empty_schema.sqlite3");
    {
        let conn = Connection::open(&empty_sqlite_path).unwrap();
        conn.execute("CREATE TABLE dummy (id INTEGER PRIMARY KEY)", [])
            .unwrap();
    }
    let empty_bytes = std::fs::read(&empty_sqlite_path).unwrap();
    assert!(import_seed_database_headless(&state, encode_base64_for_test(&empty_bytes)).is_err());

    // Build valid seed SQLite DB
    let seed_db_path = dir.path().join("seed_source.sqlite3");
    let seed_store_id = Uuid::new_v4().to_string();
    let seed_prod_id = Uuid::new_v4().to_string();
    {
        let conn = Connection::open(&seed_db_path).unwrap();
        pos_core::db::sqlite::apply_migrations(&conn).unwrap();
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO stores (id, code, name, role, is_active, created_at, updated_at)
             VALUES (?1, 'SEED-01', 'Tienda Semilla', 'master', 1, ?2, ?2)",
            params![seed_store_id, now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO products (id, sku, barcode, name, size, color, price_cents, cost_cents, price_updated_at, price_updated_by_store_id, is_active, created_at, updated_at)
             VALUES (?1, 'SKU-SEED', '750SEED1', 'Blusa Semilla', 'M', 'Blanco', 35000, 15000, ?3, ?2, 1, ?3, ?3)",
            params![seed_prod_id, seed_store_id, now],
        )
        .unwrap();
        pos_desktop_lib::db::set_setting(&conn, "active_store_id", &seed_store_id).unwrap();
        pos_desktop_lib::db::set_setting(&conn, "sync_token", "test-seed-token").unwrap();
    }
    let seed_bytes = std::fs::read(&seed_db_path).unwrap();
    let status =
        import_seed_database_headless(&state, encode_base64_for_test(&seed_bytes)).unwrap();

    assert_eq!(setup::stage(&state.conn().unwrap()).unwrap(), "installed");
    assert!(stage_profile(&state, json, None, false).is_err());
    assert!(import_seed_database_headless(&state, encode_base64_for_test(&seed_bytes)).is_err());
    assert!(pos_desktop_lib::cashier::current(&state.conn().unwrap())
        .unwrap()
        .is_none());
    assert!(status.has_sync_token);
    assert_eq!(status.store_id, seed_store_id);
    assert_eq!(status.store_name, "Tienda Semilla");

    let backups: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("live.sqlite3.bak-")
        })
        .collect();
    assert_eq!(backups.len(), 1);

    let products = search_products_headless(&state, "750SEED1".to_string(), None).unwrap();
    assert_eq!(products.len(), 1);
    assert_eq!(products[0].id, seed_prod_id);
}

#[test]
fn test_import_store_credentials_match_and_rejects_mismatch_or_empty() {
    let state = AppState::open_in_memory().unwrap();
    let sk = generate_signing_keypair();
    let store_id = Uuid::new_v4();
    let profile = StoreProfile {
        profile_version: 1,
        store_id,
        store_code: "NORTE-01".to_string(),
        store_name: "Sucursal Norte".to_string(),
        store_role: StoreRole::Satellite,
        master_api_url: "https://100.64.0.1:8443".to_string(),
        printer_config: sample_printer_profile(),
        scanner_config: sample_scanner_profile(),
        issued_at: Utc::now(),
    };
    let signed = SignedStoreProfile::sign(profile, &sk).unwrap();
    import_store_profile_headless(&state, serde_json::to_string(&signed).unwrap(), None).unwrap();

    // Reject empty bearer_token
    let empty_token_json = serde_json::json!({
        "store_id": store_id,
        "store_code": "NORTE-01",
        "master_api_url": "https://100.64.0.2:8443",
        "bearer_token": "   "
    })
    .to_string();
    assert!(import_store_credentials_headless(&state, empty_token_json).is_err());

    // Reject mismatched store_id and store_code
    let mismatch_json = serde_json::json!({
        "store_id": Uuid::new_v4(),
        "store_code": "OTRA",
        "master_api_url": "https://100.64.0.2:8443",
        "bearer_token": "tok-abc"
    })
    .to_string();
    assert!(import_store_credentials_headless(&state, mismatch_json).is_err());

    // Valid credentials import
    let valid_json = serde_json::json!({
        "store_id": store_id,
        "store_code": "NORTE-01",
        "master_api_url": "https://100.64.0.9:8443",
        "bearer_token": "tok-secret-123"
    })
    .to_string();
    let status = import_store_credentials_headless(&state, valid_json).unwrap();
    assert!(status.has_sync_token);
    assert_eq!(status.server_url, "https://100.64.0.9:8443");
    let conn = state.conn().unwrap();
    assert_eq!(
        get_setting(&conn, "sync_token").unwrap().as_deref(),
        Some("tok-secret-123")
    );
}

#[test]
fn test_update_sync_config_and_supervisor_pin_and_status_flags() {
    let state = AppState::open_in_memory().unwrap();
    let initial = get_store_status_headless(&state).unwrap();
    assert_eq!(initial.store_id, DEFAULT_STORE_ID);
    assert_eq!(
        pos_desktop_lib::commands::setup::stage(&state.conn().unwrap()).unwrap(),
        "complete"
    );
    assert!(!initial.has_sync_token);

    // Sync config: set URL + token, then update URL while preserving token
    let s1 = update_sync_config_headless(
        &state,
        " https://100.64.0.5:8443 ".to_string(),
        Some("tok-1".to_string()),
    )
    .unwrap();
    assert_eq!(s1.server_url, "https://100.64.0.5:8443");
    assert!(s1.has_sync_token);

    let s2 =
        update_sync_config_headless(&state, "https://100.64.0.6:8443".to_string(), None).unwrap();
    assert_eq!(s2.server_url, "https://100.64.0.6:8443");
    assert!(s2.has_sync_token);
    {
        let conn = state.conn().unwrap();
        assert_eq!(
            get_setting(&conn, "sync_token").unwrap().as_deref(),
            Some("tok-1")
        );
    }

    // Supervisor PIN: mismatching confirmation, too-short new pin, valid update + verify
    assert!(
        update_supervisor_pin_headless(&state, "0000".to_string(), "9876".to_string(), None,)
            .is_err()
    );
    assert!(update_supervisor_pin_headless(
        &state,
        DEFAULT_SUPERVISOR_PIN.to_string(),
        "123".to_string(),
        None,
    )
    .is_err());
    update_supervisor_pin_headless(
        &state,
        "9876".to_string(),
        "9876".to_string(),
        Some("Gerente Sur".to_string()),
    )
    .unwrap();

    assert!(
        !verify_exchange_pin_headless(&state, DEFAULT_SUPERVISOR_PIN.to_string())
            .unwrap()
            .valid
    );
    let verified = verify_exchange_pin_headless(&state, "9876".to_string()).unwrap();
    assert!(verified.valid);
    assert_eq!(verified.supervisor_name.as_deref(), Some("Gerente Sur"));

    // Adding a product does not reopen initial setup
    seed_product(&state, "SKU-FLAG", "Prenda Flag", 10000, 1);
    assert_eq!(
        pos_desktop_lib::commands::setup::stage(&state.conn().unwrap()).unwrap(),
        "complete"
    );
}

#[tokio::test]
async fn test_reports_satellite_rejection_all_commands() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("sat_reports.sqlite3");
    // An existing shop has already completed initial setup.
    drop(Connection::open(&file).unwrap());
    let state = AppState::open(file).unwrap();
    let sat_store_id = Uuid::new_v4().to_string();
    {
        let conn = state.conn().unwrap();
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO stores (id, code, name, role, created_at, updated_at) VALUES (?1, 'SAT-1', 'Sucursal Sur', 'satellite', ?2, ?2)",
            params![sat_store_id, now],
        )
        .unwrap();
        set_setting(&conn, "active_store_id", &sat_store_id).unwrap();
        set_setting(&conn, "store_role", "satellite").unwrap();
    }

    let start = "2026-06-01T00:00:00Z".to_string();
    let end = "2026-06-02T00:00:00Z".to_string();

    // Headless reports/restock commands now succeed on Satellite (host/satellite parity)
    assert!(get_sales_report_headless(
        &state,
        start.clone(),
        end.clone(),
        None,
        pos_core::reports::SalesGroupBy::Category,
    )
    .await
    .is_ok());
    assert!(
        get_restock_queue_headless(&state, sat_store_id.clone(), start.clone())
            .await
            .is_ok()
    );
    assert!(
        reset_restock_queue_headless(&state, sat_store_id.clone(), Some(end.clone()))
            .await
            .is_ok()
    );
    assert!(get_restock_preferences_headless(&state).is_ok());
    assert!(set_restock_pinned_store_headless(&state, Some(sat_store_id)).is_ok());

    let dummy_report = pos_core::reports::SalesReportResponseDto {
        start_utc: start,
        end_utc: end,
        store_id: None,
        store_name: "Todas las sucursales".to_string(),
        group_by: pos_core::reports::SalesGroupBy::Category,
        total_net_qty: 0,
        total_net_revenue_cents: 0,
        offline_fallback: true,
        offline_notice: None,
        rows: Vec::new(),
        individual_sales: Vec::new(),
        heatmap: Default::default(),
        total_sale_transactions: 0,
        approx_timestamp_count: 0,
        missing_timestamp_count: 0,
        resolved_timezone: "UTC".into(),
        executive_summary: None,
        programacion_rows: Vec::new(),
        store_freshness: Vec::new(),
        whatsapp_summary_text: None,
        branch_columns: Vec::new(),
    };
    assert!(export_sales_report_csv_headless(
        &state,
        dummy_report,
        "sat_allowed".to_string(),
        Some(dir.path().to_string_lossy().into_owned()),
    )
    .is_ok());

    // Grants are enforced identically on satellite and master
    let host_state = AppState::open_in_memory().unwrap();
    for s in [&state, &host_state] {
        let (_, unauth_nonce) = install_local_session(s, &["checkout"], 1, "");
        assert!(cashier::authorize(s, &unauth_nonce, "reports")
            .await
            .is_err());
        assert!(cashier::authorize(s, &unauth_nonce, "restock")
            .await
            .is_err());
        assert!(cashier::authorize(s, &unauth_nonce, "restock_reset")
            .await
            .is_err());

        let (_, auth_nonce) =
            install_local_session(s, &["reports", "restock", "restock_reset"], 1, "");
        assert!(cashier::authorize(s, &auth_nonce, "reports").await.is_ok());
        assert!(cashier::authorize(s, &auth_nonce, "restock").await.is_ok());
        assert!(cashier::authorize(s, &auth_nonce, "restock_reset")
            .await
            .is_ok());
    }
}

#[tokio::test]
async fn test_reports_offline_sales_aggregation_and_timestamps() {
    let dir = tempdir().unwrap();
    let state = AppState::open(dir.path().join("master_sales_report.sqlite3")).unwrap();

    // Seed two products: one with legacy trailing size in name, one with explicit size
    let prod_legacy = upsert_product_headless(
        &state,
        ProductUpsertInput {
            id: None,
            sku: Some("PNT-01".to_string()),
            barcode: "7509001".to_string(),
            name: "Pantalón Mezclilla - 32".to_string(),
            category: "Pantalón".to_string(),
            size: "".to_string(),
            color: "Azul".to_string(),
            price_cents: 50_000,
            cost_cents: 25_000,
            active: true,
            label_text: None,
            origin_type: None,
        },
    )
    .unwrap();
    let prod_explicit = upsert_product_headless(
        &state,
        ProductUpsertInput {
            id: None,
            sku: Some("PNT-02".to_string()),
            barcode: "7509002".to_string(),
            name: "Pantalón Mezclilla".to_string(),
            category: "Pantalón".to_string(),
            size: "34".to_string(),
            color: "Azul".to_string(),
            price_cents: 50_000,
            cost_cents: 25_000,
            active: true,
            label_text: None,
            origin_type: None,
        },
    )
    .unwrap();
    let prod_void_only = upsert_product_headless(
        &state,
        ProductUpsertInput {
            id: None,
            sku: Some("VOID-01".to_string()),
            barcode: "7509003".to_string(),
            name: "Blusa Anulada".to_string(),
            category: "Blusas".to_string(),
            size: "M".to_string(),
            color: "Rojo".to_string(),
            price_cents: 20_000,
            cost_cents: 10_000,
            active: true,
            label_text: None,
            origin_type: None,
        },
    )
    .unwrap();

    {
        let conn = state.conn().unwrap();
        // 1) Completed sale with +00:00 and fractional seconds inside [2026-06-10T00:00:00Z, 2026-06-11T00:00:00Z)
        conn.execute(
            "INSERT INTO sales_tickets (id, store_id, ticket_number, subtotal_cents, discount_cents, total_cents, status, sold_at, created_at)
             VALUES ('sale-00000000-0000-0000-0000-000000000001', ?1, 'TK-1', 100000, 0, 100000, 'completed', '2026-06-10T12:00:00.500+00:00', '2026-06-10T12:00:00.500+00:00')",
            params![DEFAULT_STORE_ID],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sales_ticket_items (id, ticket_id, product_id, barcode_snapshot, product_name_snapshot, quantity, unit_price_cents, discount_cents, line_total_cents)
             VALUES ('sti-1', 'sale-00000000-0000-0000-0000-000000000001', ?1, '7509001', 'Pantalón Mezclilla - 32', 2, 50000, 0, 100000)",
            params![prod_legacy.id],
        )
        .unwrap();

        // 2) Voided sale inside window -> must be excluded
        conn.execute(
            "INSERT INTO sales_tickets (id, store_id, ticket_number, subtotal_cents, discount_cents, total_cents, status, sold_at, created_at)
             VALUES ('t-void-1', ?1, 'TK-2', 20000, 0, 20000, 'voided', '2026-06-10T13:00:00Z', '2026-06-10T13:00:00Z')",
            params![DEFAULT_STORE_ID],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sales_ticket_items (id, ticket_id, product_id, barcode_snapshot, product_name_snapshot, quantity, unit_price_cents, discount_cents, line_total_cents)
             VALUES ('sti-void', 't-void-1', ?1, '7509003', 'Blusa Anulada', 1, 20000, 0, 20000)",
            params![prod_void_only.id],
        )
        .unwrap();

        // 3) Paid layaway inside window (Z timestamp) -> included (+1 qty, +50000 cents)
        conn.execute(
            "INSERT INTO layaways (id, store_id, client_name_snapshot, status, total_cents, paid_cents, remaining_cents, opened_at, paid_at, updated_at)
             VALUES ('lay-00000000-0000-0000-0000-000000000002', ?1, 'Cliente 1', 'paid', 50000, 50000, 0, '2026-06-09T10:00:00Z', '2026-06-10T15:30:00Z', '2026-06-10T15:30:00Z')",
            params![DEFAULT_STORE_ID],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO layaway_items (id, layaway_id, product_id, barcode_snapshot, product_name_snapshot, quantity, unit_price_cents, line_total_cents)
             VALUES ('li-1', 'lay-00000000-0000-0000-0000-000000000002', ?1, '7509002', 'Pantalón Mezclilla', 1, 50000, 50000)",
            params![prod_explicit.id],
        )
        .unwrap();

        // 4) Exchange with linked new_ticket_id that HAS sales_ticket_items -> anti-double-count:
        //    new_ticket contributes +1 via sales_ticket_items, exchange_out movement MUST NOT double count,
        //    and exchange_returned_items contributes -1. Net effect of exchange = 0!
        conn.execute(
            "INSERT INTO sales_tickets (id, store_id, ticket_number, subtotal_cents, discount_cents, total_cents, status, sold_at, created_at)
             VALUES ('t-ex-new', ?1, 'TK-EX', 50000, 0, 50000, 'completed', '2026-06-10T16:00:00.123456Z', '2026-06-10T16:00:00.123456Z')",
            params![DEFAULT_STORE_ID],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sales_ticket_items (id, ticket_id, product_id, barcode_snapshot, product_name_snapshot, quantity, unit_price_cents, discount_cents, line_total_cents)
             VALUES ('sti-ex-new', 't-ex-new', ?1, '7509002', 'Pantalón Mezclilla', 1, 50000, 0, 50000)",
            params![prod_explicit.id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO exchanges (id, store_id, original_ticket_id, new_ticket_id, returned_total_cents, replacement_total_cents, settlement_type, difference_cents, created_at)
             VALUES ('exch-00000000-0000-0000-0000-000000000003', ?1, 'sale-00000000-0000-0000-0000-000000000001', 't-ex-new', 50000, 50000, 'even_waived_credit', 0, '2026-06-10T16:00:00.123456Z')",
            params![DEFAULT_STORE_ID],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO exchange_returned_items (id, exchange_id, product_id, barcode_snapshot, product_name_snapshot, quantity, unit_price_cents, line_total_cents)
             VALUES ('eri-1', 'exch-00000000-0000-0000-0000-000000000003', ?1, '7509001', 'Pantalón Mezclilla - 32', 1, 50000, 50000)",
            params![prod_legacy.id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO inventory_movements (id, event_id, store_id, product_id, delta, reason, reference_id, authorized_by_store_id, created_at)
             VALUES ('mv-ex-out', 'ev-ex-out', ?1, ?2, -1, 'exchange_out', 'exch-00000000-0000-0000-0000-000000000003', ?1, '2026-06-10T16:00:00.123456Z')",
            params![DEFAULT_STORE_ID, prod_explicit.id],
        )
        .unwrap();

        // 5) Out-of-bounds sale exactly at end_utc -> exclusive upper bound, must be excluded
        conn.execute(
            "INSERT INTO sales_tickets (id, store_id, ticket_number, subtotal_cents, discount_cents, total_cents, status, sold_at, created_at)
             VALUES ('t-after', ?1, 'TK-AFTER', 50000, 0, 50000, 'completed', '2026-06-11T00:00:00Z', '2026-06-11T00:00:00Z')",
            params![DEFAULT_STORE_ID],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sales_ticket_items (id, ticket_id, product_id, barcode_snapshot, product_name_snapshot, quantity, unit_price_cents, discount_cents, line_total_cents)
             VALUES ('sti-after', 't-after', ?1, '7509002', 'Pantalón Mezclilla', 1, 50000, 0, 50000)",
            params![prod_explicit.id],
        )
        .unwrap();
    }

    // Query with +00:00 start and Z end, grouped by ProductColor -> legacy "Pantalón Mezclilla - 32" + "Pantalón Mezclilla" merge!
    let report_pc = get_sales_report_headless(
        &state,
        "2026-06-10T00:00:00+00:00".to_string(),
        "2026-06-11T00:00:00Z".to_string(),
        None,
        pos_core::reports::SalesGroupBy::ProductColor,
    )
    .await
    .unwrap();

    assert!(report_pc.offline_fallback);
    assert!(report_pc.offline_notice.is_some());
    assert_eq!(report_pc.store_id, None);
    // Net: 2 (sale-00000000-0000-0000-0000-000000000001) + 1 (lay-00000000-0000-0000-0000-000000000002) + 1 (t-ex-new) - 1 (eri-1) = 3
    assert_eq!(report_pc.total_net_qty, 3);
    assert_eq!(report_pc.total_net_revenue_cents, 150_000);
    assert_eq!(report_pc.rows.len(), 1);
    assert_eq!(
        report_pc.rows[0].product_name.as_deref(),
        Some("Pantalón Mezclilla")
    );
    assert_eq!(report_pc.rows[0].color.as_deref(), Some("Azul"));

    let other_store_err = get_sales_report_headless(
        &state,
        "2026-06-10T00:00:00Z".into(),
        "2026-06-11T00:00:00Z".into(),
        Some("another-store".into()),
        pos_core::reports::SalesGroupBy::BySale,
    )
    .await
    .unwrap_err();
    assert!(other_store_err.contains("another-store"));

    let individual = get_sales_report_headless(
        &state,
        "2026-06-10T00:00:00Z".into(),
        "2026-06-11T00:00:00Z".into(),
        None,
        pos_core::reports::SalesGroupBy::BySale,
    )
    .await
    .unwrap();
    assert_eq!(individual.store_id, None);
    assert_eq!(individual.total_net_qty, report_pc.total_net_qty);
    assert_eq!(individual.individual_sales, report_pc.individual_sales);
    for key in [
        "sale:00000000-0000-0000-0000-000000000001",
        "layaway:00000000-0000-0000-0000-000000000002",
        "exchange:00000000-0000-0000-0000-000000000003",
    ] {
        assert!(individual.individual_sales.iter().any(|row| row.tx_id == key));
    }

    assert_eq!(individual.heatmap.cells.iter().map(|c| c.revenue_cents).sum::<i64>(), report_pc.total_net_revenue_cents);
    assert_eq!(individual.heatmap.cells.iter().map(|c| c.sales_count).sum::<i64>(), individual.total_sale_transactions);
    let csv = pos_core::reports::sales_report_to_csv(&individual);
    assert!(csv.contains("ID transacción"));
    for row in &individual.individual_sales {
        assert!(csv.contains(&row.tx_id));
    }

    // Fractional boundaries retain submillisecond precision on SQLite.
    let boundary = get_sales_report_headless(
        &state,
        "2026-06-10T16:00:00.123455Z".into(),
        "2026-06-10T16:00:00.123456Z".into(),
        None,
        pos_core::reports::SalesGroupBy::BySale,
    ).await.unwrap();
    assert!(boundary.individual_sales.is_empty());
    let boundary = get_sales_report_headless(
        &state,
        "2026-06-10T16:00:00.123456Z".into(),
        "2026-06-10T16:00:00.123457Z".into(),
        None,
        pos_core::reports::SalesGroupBy::BySale,
    ).await.unwrap();
    assert_eq!(boundary.individual_sales.len(), 2);

    // Also verify Category CSV export with BOM, accents, and RFC-4180 quoting
    let mut report_cat = get_sales_report_headless(
        &state,
        "2026-06-10T00:00:00Z".to_string(),
        "2026-06-11T00:00:00Z".to_string(),
        Some(DEFAULT_STORE_ID.to_string()),
        pos_core::reports::SalesGroupBy::Category,
    )
    .await
    .unwrap();
    report_cat.rows.push(pos_core::reports::SalesReportRowDto {
        group_key: "quoted".to_string(),
        label: "Ropa, \"Especial\"".to_string(),
        category: Some("Ropa, \"Especial\"".to_string()),
        product_name: None,
        color: None,
        size: None,
        barcode: None,
        sku: None,
        net_qty: 1,
        net_revenue_cents: 10_000,
        origin_type: pos_core::catalog_normalize::OriginType::default(),
    });

    let export = export_sales_report_csv_headless(
        &state,
        report_cat,
        "ventas_junio".to_string(),
        Some(dir.path().join("csv_out").to_string_lossy().into_owned()),
    )
    .unwrap();

    assert_eq!(export.filename, "ventas_junio.csv");
    let written = std::fs::read(&export.saved_path).unwrap();
    assert!(written.starts_with(&[0xEF, 0xBB, 0xBF]));
    let text = String::from_utf8(written[3..].to_vec()).unwrap();
    assert!(text.contains("Categoría,Cantidad neta,Venta neta (MXN)\r\n"));
    assert!(text.contains("Pantalón,3,1500.00\r\n"));
    assert!(text.contains("\"Ropa, \"\"Especial\"\"\",1,100.00\r\n"));

    // Imported Firebird clocks carry a UTC suffix. 07:00 must not become 01:00.
    for (clock, hour) in [("07:00", 7), ("00:00", 0), ("23:59", 23), ("24:00", 24)] {
        let stored = if hour == 24 {
            "2026-06-11T00:00:00Z".to_string()
        } else {
            format!("2026-06-10T{clock}:00Z")
        };
        state.conn().unwrap().execute(
            "UPDATE sales_tickets SET sold_at=?1, is_readonly_archive=1 WHERE ticket_number='TK-1'",
            params![stored],
        ).unwrap();
        let local = get_sales_report_with_timezone(
            &state,
            "2026-06-10T06:00:00Z".into(),
            "2026-06-11T06:00:00Z".into(),
            None,
            pos_core::reports::SalesGroupBy::BySale,
            Some("America/Monterrey".into()),
            None,
            true,
        ).await.unwrap();
        // The live ticket at UTC midnight still belongs to the prior local evening.
        assert!(local.individual_sales.iter().any(|row| row.folio.as_deref() == Some("TK-AFTER") && row.local_hour == Some(18)));
        let ticket = local.individual_sales.iter().find(|row| row.folio.as_deref() == Some("TK-1"));
        if hour == 24 {
            assert!(ticket.is_none());
            assert_eq!(local.total_net_qty, 2);
        } else {
            assert_eq!(ticket.unwrap().local_hour, Some(hour));
            assert_eq!(local.heatmap.cells[2 * 24 + hour as usize].approx_count, 1);
            assert_eq!(local.total_net_qty, 4);
            assert!(pos_core::reports::sales_report_to_csv(&local).contains(&format!(",{clock}:00,")));
        }
    }

    // A reports_local-only actor remains strictly pinned to the local store offline.
    install_local_session(&state, &["reports_local"], 1, "");
    let pinned_other = get_sales_report_headless(
        &state,
        "2026-06-10T00:00:00Z".into(),
        "2026-06-11T00:00:00Z".into(),
        Some("another-store".into()),
        pos_core::reports::SalesGroupBy::BySale,
    )
    .await
    .unwrap();
    assert!(pinned_other.offline_fallback);
    assert_eq!(pinned_other.store_id.as_deref(), Some(DEFAULT_STORE_ID));

    let pinned_all = get_sales_report_headless(
        &state,
        "2026-06-10T00:00:00Z".into(),
        "2026-06-11T00:00:00Z".into(),
        None,
        pos_core::reports::SalesGroupBy::BySale,
    )
    .await
    .unwrap();
    assert!(pinned_all.offline_fallback);
    assert_eq!(pinned_all.store_id.as_deref(), Some(DEFAULT_STORE_ID));
}

#[tokio::test]
async fn test_reports_offline_session_skips_remote_and_rejects_wrong_scope() {
    use pos_core::reports::SalesGroupBy;
    let state = AppState::open_in_memory().unwrap();
    let start = "2026-06-10T00:00:00Z".to_string();
    let end = "2026-06-11T00:00:00Z".to_string();
    let mut response = get_sales_report_headless(
        &state, start.clone(), end.clone(), None, SalesGroupBy::BySale,
    ).await.unwrap();
    response.store_id = Some("other-store".into());
    let body = serde_json::to_string(&response).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    {
        let conn = state.conn().unwrap();
        set_setting(&conn, "server_url", &format!("http://{addr}")).unwrap();
    }
    install_local_session(&state, &["reports_local"], 1, "");
    {
        let conn = state.conn().unwrap();
        conn.execute("UPDATE current_actor SET offline=1", []).unwrap();
    }
    let report = get_sales_report_headless(
        &state, start.clone(), end.clone(), Some("other-store".into()), SalesGroupBy::BySale,
    ).await.unwrap();
    assert!(report.offline_fallback);
    assert_eq!(report.store_id.as_deref(), Some(DEFAULT_STORE_ID));
    assert!(tokio::time::timeout(std::time::Duration::from_millis(50), listener.accept()).await.is_err());

    {
        let conn = state.conn().unwrap();
        conn.execute("UPDATE current_actor SET offline=0", []).unwrap();
    }
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = [0u8; 4096];
        let n = stream.read(&mut request).await.unwrap();
        let request = String::from_utf8_lossy(&request[..n]);
        assert!(request.contains("store_id=store-master-001"));
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(), body,
        );
        stream.write_all(response.as_bytes()).await.unwrap();
    });
    let err = get_sales_report_headless(
        &state, start, end, Some("other-store".into()), SalesGroupBy::BySale,
    ).await.unwrap_err();
    assert!(err.contains("fuera del alcance"));
    server.await.unwrap();
}

#[tokio::test]
async fn test_reports_pinned_store_and_offline_restock_queue() {
    let dir = tempdir().unwrap();
    let state = AppState::open(dir.path().join("master_restock.sqlite3")).unwrap();

    assert_eq!(
        get_restock_preferences_headless(&state)
            .unwrap()
            .pinned_store_id,
        None
    );

    let prefs =
        set_restock_pinned_store_headless(&state, Some(DEFAULT_STORE_ID.to_string())).unwrap();
    assert_eq!(prefs.pinned_store_id.as_deref(), Some(DEFAULT_STORE_ID));
    assert_eq!(
        get_restock_preferences_headless(&state)
            .unwrap()
            .pinned_store_id
            .as_deref(),
        Some(DEFAULT_STORE_ID)
    );

    let prod_id = seed_product(&state, "RST-01", "Camisa Lino - M", 35_000, 10);
    let now = Utc::now();
    let initial_seed_at = (now - Duration::days(2)).to_rfc3339();
    let today_start = (now - Duration::hours(3)).to_rfc3339();
    let sale_at = (now - Duration::hours(2)).to_rfc3339();
    let restock_at = (now - Duration::hours(1)).to_rfc3339();
    let reset_cutoff = (now - Duration::minutes(10)).to_rfc3339();
    {
        let conn = state.conn().unwrap();
        // Backdate initial stock load so it precedes today's restock window.
        conn.execute(
            "UPDATE inventory_movements SET created_at = ?1 WHERE store_id = ?2 AND product_id = ?3",
            params![initial_seed_at, DEFAULT_STORE_ID, prod_id],
        )
        .unwrap();
        // Sold 4 units within today's window
        conn.execute(
            "INSERT INTO sales_tickets (id, store_id, ticket_number, subtotal_cents, discount_cents, total_cents, status, sold_at, created_at)
             VALUES ('t-rst-1', ?1, 'TK-R1', 140000, 0, 140000, 'completed', ?2, ?2)",
            params![DEFAULT_STORE_ID, sale_at],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sales_ticket_items (id, ticket_id, product_id, barcode_snapshot, product_name_snapshot, quantity, unit_price_cents, discount_cents, line_total_cents)
             VALUES ('sti-rst-1', 't-rst-1', ?1, '750RST-01', 'Camisa Lino - M', 4, 35000, 0, 140000)",
            params![prod_id],
        )
        .unwrap();
        // Master restocked 1 unit after the sale -> pending should be 3
        conn.execute(
            "INSERT INTO inventory_movements (id, event_id, store_id, product_id, delta, reason, reference_id, authorized_by_store_id, created_at)
             VALUES ('mv-rst-1', 'ev-rst-1', ?1, ?2, 1, 'master_adjustment', NULL, ?1, ?3)",
            params![DEFAULT_STORE_ID, prod_id, restock_at],
        )
        .unwrap();
    }

    let queue =
        get_restock_queue_headless(&state, DEFAULT_STORE_ID.to_string(), today_start.clone())
            .await
            .unwrap();
    assert!(queue.offline_fallback);
    assert_eq!(queue.total_pending_qty, 3);
    assert_eq!(queue.items.len(), 1);
    assert_eq!(queue.items[0].net_sold_qty, 4);
    assert_eq!(queue.items[0].master_restocked_qty, 1);
    assert_eq!(queue.items[0].pending_qty, 3);
    assert!(queue.items[0].stock_known);
    state.conn().unwrap().execute(
        "DELETE FROM store_inventory WHERE product_id = ?1",
        params![prod_id],
    ).unwrap();
    let missing = get_restock_queue_headless(&state, DEFAULT_STORE_ID.to_string(), today_start.clone())
        .await
        .unwrap();
    assert!(!missing.items[0].stock_known);
    assert_eq!(missing.total_pending_qty, 3);

    // Reset queue cutoff past the sale & restock timestamps -> queue becomes empty
    let reset = reset_restock_queue_headless(
        &state,
        DEFAULT_STORE_ID.to_string(),
        Some(reset_cutoff.clone()),
    )
    .await
    .unwrap();
    assert!(reset.offline_fallback);
    assert_eq!(reset.cutoff_utc, reset_cutoff);

    let queue_after = get_restock_queue_headless(&state, DEFAULT_STORE_ID.to_string(), today_start)
        .await
        .unwrap();
    assert_eq!(queue_after.total_pending_qty, 0);
    assert!(queue_after.items.is_empty());

    // Clearing pinned store resets preference to None
    let cleared = set_restock_pinned_store_headless(&state, None).unwrap();
    assert_eq!(cleared.pinned_store_id, None);
}

#[test]
fn test_barcode_lookup_exact_first_and_ambiguous_fallback() {
    let state = AppState::open_in_memory().unwrap();
    let conn = state.conn().unwrap();
    let now = Utc::now().to_rfc3339();
    // Insert directly via SQL because upsert_product_headless deduplicates leading-zero numeric barcodes.
    for (sku, barcode) in [
        ("EXACT-PAD", "02862004"),
        ("EXACT-PLAIN", "2862004"),
        ("SINGLE-PAD", "00771122"),
        ("AMB-1", "0554433"),
        ("AMB-2", "00554433"),
    ] {
        let id = format!("prod-{sku}");
        let name = format!("Item {sku}");
        conn.execute(
            "INSERT INTO products (
                id, barcode, sku, name, size, color,
                cost_cents, price_cents, is_active,
                price_updated_at, price_updated_by_store_id, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, 'M', 'Negro', 5000, 10000, 1, ?5, ?6, ?5, ?5)",
            rusqlite::params![id, barcode, sku, name, now, DEFAULT_STORE_ID],
        )
        .unwrap();
    }
    // Exact match wins even when another row shares the numeric canonical form
    let exact = find_product_by_barcode(&conn, DEFAULT_STORE_ID, "02862004")
        .unwrap()
        .expect("exact match for 02862004");
    assert_eq!(exact.barcode, "02862004");

    // Single zero-stripped numeric canonical match succeeds via LIMIT 2
    let single = find_product_by_barcode(&conn, DEFAULT_STORE_ID, "771122")
        .unwrap()
        .expect("single canonical match for 771122");
    assert_eq!(single.barcode, "00771122");

    // Ambiguous 2-row canonical match returns None
    assert!(find_product_by_barcode(&conn, DEFAULT_STORE_ID, "554433")
        .unwrap()
        .is_none());
}

#[test]
fn test_query_product_stock_size_color_and_stock_known() {
    let state = AppState::open_in_memory().unwrap();
    let unknown_prod = upsert_product_headless(
        &state,
        ProductUpsertInput {
            id: None,
            sku: Some("SKU-UNK".to_string()),
            barcode: "900001".to_string(),
            name: "Blusa Lino".to_string(),
            category: "Blusas".to_string(),
            size: "XXL".to_string(),
            color: "Turquesa".to_string(),
            price_cents: 25_000,
            cost_cents: 10_000,
            active: true,
            label_text: None,
            origin_type: None,
        },
    )
    .unwrap();
    let zero_prod = upsert_product_headless(
        &state,
        ProductUpsertInput {
            id: None,
            sku: Some("SKU-ZRO".to_string()),
            barcode: "900002".to_string(),
            name: "Pantalón Mezclilla".to_string(),
            category: "Pantalones".to_string(),
            size: "CH".to_string(),
            color: "Índigo".to_string(),
            price_cents: 30_000,
            cost_cents: 12_000,
            active: true,
            label_text: None,
            origin_type: None,
        },
    )
    .unwrap();

    let conn = state.conn().unwrap();
    conn.execute(
        "DELETE FROM store_inventory WHERE product_id = ?1",
        params![unknown_prod.id],
    )
    .unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO store_inventory (store_id, product_id, quantity, min_stock, updated_at)
         VALUES (?1, ?2, 0, 0, ?3)",
        params![DEFAULT_STORE_ID, zero_prod.id, Utc::now().to_rfc3339()],
    )
    .unwrap();

    // Filter by size (case-insensitive) and confirm stock_known == false when no stock row
    let by_size = query_product_stock(&conn, DEFAULT_STORE_ID, "xxl", 10, true).unwrap();
    assert_eq!(by_size.len(), 1);
    assert_eq!(by_size[0].id, unknown_prod.id);
    assert_eq!(by_size[0].stock_qty, 0);
    assert!(!by_size[0].stock_known);

    // Filter by color (case-insensitive)
    let by_color = query_product_stock(&conn, DEFAULT_STORE_ID, "turquesa", 10, true).unwrap();
    assert_eq!(by_color.len(), 1);
    assert_eq!(by_color[0].id, unknown_prod.id);

    // Explicit 0 stock row reports stock_known == true
    let zero_res = query_product_stock(&conn, DEFAULT_STORE_ID, "900002", 10, true).unwrap();
    assert_eq!(zero_res.len(), 1);
    assert_eq!(zero_res[0].id, zero_prod.id);
    assert_eq!(zero_res[0].stock_qty, 0);
    assert!(zero_res[0].stock_known);
}

fn use_wire_store(state: &AppState) {
    let conn = state.conn().unwrap();
    let id = Uuid::new_v4().to_string();
    conn.execute("INSERT INTO stores(id,code,name,role,is_active,created_at,updated_at) VALUES (?1,?1,'Wire store','master',1,?2,?2)",params![id,Utc::now().to_rfc3339()]).unwrap();
    set_setting(&conn, "active_store_id", &id).unwrap();
}

#[test]
fn test_outbox_persists_actor_grant_version_and_hmac_auth_json() {
    let state = AppState::open_in_memory().unwrap();
    use_wire_store(&state);
    let (actor_id, _nonce) = install_local_session(&state, &["catalog"], 3, "hmac-secret-key");

    upsert_product_headless(
        &state,
        ProductUpsertInput {
            id: None,
            sku: Some("SKU-AUTH".to_string()),
            barcode: "750999888".to_string(),
            name: "Chamarra Auth".to_string(),
            category: "Abrigos".to_string(),
            size: "G".to_string(),
            color: "Negro".to_string(),
            price_cents: 90_000,
            cost_cents: 45_000,
            active: true,
            label_text: None,
            origin_type: None,
        },
    )
    .unwrap();

    let conn = state.conn().unwrap();
    let (stored_actor, stored_ver, stored_auth, payload): (Option<String>, Option<i64>, Option<String>, String) = conn
        .query_row(
            "SELECT actor_id, grant_version, auth_json, payload_json FROM sync_outbox ORDER BY seq DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?,r.get(3)?)),
        )
        .unwrap();
    assert_eq!(stored_actor.as_deref(), Some(actor_id.as_str()));
    assert_eq!(stored_ver, Some(3));
    let auth_val: serde_json::Value =
        serde_json::from_str(stored_auth.as_deref().expect("auth_json present")).unwrap();
    assert_eq!(auth_val["actorId"].as_str(), Some(actor_id.as_str()));
    assert_eq!(auth_val["version"].as_i64(), Some(3));
    let token = auth_val["token"].as_str().expect("HMAC token in auth_json");
    let raw: serde_json::Value = serde_json::from_str(&payload).unwrap();
    let typed: pos_core::sync::protocol::SyncEnvelope =
        serde_json::from_value(raw["v2"].clone()).unwrap();
    assert!(typed
        .auth
        .as_ref()
        .unwrap()
        .verify("hmac-secret-key", &typed));
    assert_eq!(token.len(), 64);
    assert!(token.chars().all(|c| c.is_ascii_hexdigit()));
}

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> (String, String) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut chunk).await.unwrap();
        if n == 0 {
            break buf.len();
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let headers = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let content_len = headers
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while buf.len() < header_end + content_len {
        let n = stream.read(&mut chunk).await.unwrap();
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body = String::from_utf8_lossy(&buf[header_end..]).to_string();
    (headers, body)
}

#[tokio::test]
async fn test_sync_once_v2_quarantined_and_426_upgrade_required() {
    // 1) Quarantined item persisted to cashier_conflicts and acked from outbox
    let state = AppState::open_in_memory().unwrap();
    use_wire_store(&state);
    upsert_product_headless(
        &state,
        ProductUpsertInput {
            id: None,
            sku: Some("SKU-Q".to_string()),
            barcode: "750111222".to_string(),
            name: "Gorra Quarantined".to_string(),
            category: "Accesorios".to_string(),
            size: "U".to_string(),
            color: "Gris".to_string(),
            price_cents: 12_000,
            cost_cents: 5_000,
            active: true,
            label_text: None,
            origin_type: None,
        },
    )
    .unwrap();
    let event_id: String = {
        let conn = state.conn().unwrap();
        conn.query_row("SELECT event_id FROM sync_outbox LIMIT 1", [], |r| r.get(0))
            .unwrap()
    };
    let event_uuid = Uuid::parse_str(&event_id).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let mut captured_protocol = None;
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (headers, body) = read_http_request(&mut stream).await;
            let first_line = headers.lines().next().unwrap_or("");
            let resp_body = if first_line.starts_with("POST /api/v1/sync/push") {
                let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
                captured_protocol = parsed["protocol_version"].as_u64();
                let reply = PushEventsResponse {
                    results: vec![PushEventResult {
                        event_id: event_uuid,
                        status: PushEventStatus::Quarantined,
                        server_seq: None,
                        error: Some("Sin permiso de catálogo".to_string()),
                    }],
                    server_time: Utc::now(),
                };
                serde_json::to_string(&reply).unwrap()
            } else {
                r#"{"events":[],"latest_seq":0,"has_more":false}"#.to_string()
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                resp_body.len()
            );
            stream.write_all(resp.as_bytes()).await.unwrap();
        }
        captured_protocol
    });

    {
        let conn = state.conn().unwrap();
        set_setting(&conn, "server_url", &format!("http://{addr}")).unwrap();
        set_setting(&conn, "sync_token", "test-sync-token").unwrap();
    }
    let res = sync_worker::sync_once(&state).await.unwrap();
    assert!(res.error.is_none());
    assert_eq!(server.await.unwrap(), Some(SYNC_PROTOCOL_VERSION as u64));

    {
        let conn = state.conn().unwrap();
        let reason: String = conn
            .query_row(
                "SELECT reason FROM cashier_conflicts WHERE event_id = ?1",
                params![event_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(reason, "Sin permiso de catálogo");
        let acked_at: Option<String> = conn
            .query_row(
                "SELECT acked_at FROM sync_outbox WHERE event_id = ?1",
                params![event_id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(acked_at.is_some());
    }

    // 2) HTTP 426 returns Spanish upgrade-required error without dropping outbox rows
    let state_426 = AppState::open_in_memory().unwrap();
    use_wire_store(&state_426);
    upsert_product_headless(
        &state_426,
        ProductUpsertInput {
            id: None,
            sku: Some("SKU-426".to_string()),
            barcode: "750333444".to_string(),
            name: "Bufanda Upgrade".to_string(),
            category: "Accesorios".to_string(),
            size: "U".to_string(),
            color: "Rojo".to_string(),
            price_cents: 18_000,
            cost_cents: 8_000,
            active: true,
            label_text: None,
            origin_type: None,
        },
    )
    .unwrap();
    let listener_426 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_426 = listener_426.local_addr().unwrap();
    let server_426 = tokio::spawn(async move {
        let (mut stream, _) = listener_426.accept().await.unwrap();
        let _ = read_http_request(&mut stream).await;
        let resp =
            "HTTP/1.1 426 Upgrade Required\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        stream.write_all(resp.as_bytes()).await.unwrap();
    });
    {
        let conn = state_426.conn().unwrap();
        set_setting(&conn, "server_url", &format!("http://{addr_426}")).unwrap();
        set_setting(&conn, "sync_token", "test-sync-token").unwrap();
    }
    let res_426 = sync_worker::sync_once(&state_426).await.unwrap();
    server_426.await.unwrap();
    assert_eq!(
        res_426.error.as_deref(),
        Some("Versión de sincronización desactualizada (protocolo v2 requerido).")
    );
    let pending: i64 = state_426
        .conn()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM sync_outbox WHERE acked_at IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(pending >= 1);
}

#[tokio::test]
async fn test_non_uuid_legacy_outbox_event_quarantined_without_stalling_batch() {
    let state = AppState::open_in_memory().unwrap();
    use_wire_store(&state);
    let legacy_id = "legacy-non-uuid-event";
    let valid_event_id: String = {
        upsert_product_headless(
            &state,
            ProductUpsertInput {
                id: None,
                sku: Some("SKU-LEGACY-OK".to_string()),
                barcode: "750998877".to_string(),
                name: "Bufanda OK".to_string(),
                category: "Accesorios".to_string(),
                size: "U".to_string(),
                color: "Azul".to_string(),
                price_cents: 15_000,
                cost_cents: 6_000,
                active: true,
                label_text: None,
                origin_type: None,
            },
        )
        .unwrap();
        let conn = state.conn().unwrap();
        let valid_id: String = conn
            .query_row(
                "SELECT event_id FROM sync_outbox ORDER BY seq DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        conn.execute(
            "INSERT INTO sync_outbox (event_id, event_type, payload_json, created_at)
             VALUES (?1, 'product_upsert', '{}', ?2)",
            params![legacy_id, Utc::now().to_rfc3339()],
        )
        .unwrap();
        valid_id
    };

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let valid_uuid = Uuid::parse_str(&valid_event_id).unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let _ = read_http_request(&mut stream).await;
        let body = serde_json::to_string(&PushEventsResponse {
            results: vec![PushEventResult {
                event_id: valid_uuid,
                status: PushEventStatus::Accepted,
                server_seq: Some(1),
                error: None,
            }],
            server_time: Utc::now(),
        })
        .unwrap();
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream.write_all(resp.as_bytes()).await.unwrap();
        let (mut stream, _) = listener.accept().await.unwrap();
        let _ = read_http_request(&mut stream).await;
        let pull = r#"{"events":[],"latest_seq":1,"has_more":false}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            pull.len(),
            pull
        );
        stream.write_all(resp.as_bytes()).await.unwrap();
    });

    {
        let conn = state.conn().unwrap();
        set_setting(&conn, "server_url", &format!("http://{addr}")).unwrap();
        set_setting(&conn, "sync_token", "test-sync-token").unwrap();
    }
    let res = sync_worker::sync_once(&state).await.unwrap();
    server.await.unwrap();
    assert!(
        res.error.is_none(),
        "unexpected sync error: {:?}",
        res.error
    );
    assert_eq!(res.pushed, 1);

    let (quarantined, valid_acked): (i64, bool) = {
        let conn = state.conn().unwrap();
        let q: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM cashier_conflicts WHERE event_id = ?1",
                params![legacy_id],
                |r| r.get(0),
            )
            .unwrap();
        let acked: bool = conn
            .query_row(
                "SELECT acked_at IS NOT NULL FROM sync_outbox WHERE event_id = ?1",
                params![valid_event_id],
                |r| r.get(0),
            )
            .unwrap();
        (q, acked)
    };
    assert_eq!(quarantined, 1);
    assert!(valid_acked);
    assert_eq!(
        get_store_status_headless(&state)
            .unwrap()
            .sync_pending_count,
        0
    );
}

#[test]
fn test_label_text_crud_clamping_diff_classification_and_price_update_preserves() {
    let state = AppState::open_in_memory().unwrap();
    let created = upsert_product_headless(
        &state,
        ProductUpsertInput {
            id: None,
            sku: Some("SKU-LBL-1".to_string()),
            barcode: "750900101".to_string(),
            name: "Playera Algodón".to_string(),
            category: "Playeras".to_string(),
            size: "M".to_string(),
            color: "Blanco".to_string(),
            price_cents: 19_900,
            cost_cents: 8_000,
            active: true,
            label_text: Some("  Playera   con   texto   muy   largo  ".to_string()),
            origin_type: None,
        },
    )
    .unwrap();
    let expected_clamped =
        pos_core::epl::normalize_and_clamp_label_text("  Playera   con   texto   muy   largo  ");
    assert_eq!(created.label_text.as_deref(), Some(expected_clamped.as_str()));

    let price_only = upsert_product_headless(
        &state,
        ProductUpsertInput {
            id: Some(created.id.clone()),
            sku: Some("SKU-LBL-1".to_string()),
            barcode: "750900101".to_string(),
            name: "Playera Algodón".to_string(),
            category: "Playeras".to_string(),
            size: "M".to_string(),
            color: "Blanco".to_string(),
            price_cents: 24_900,
            cost_cents: 8_000,
            active: true,
            label_text: created.label_text.clone(),
            origin_type: None,
        },
    )
    .unwrap();
    assert_eq!(price_only.label_text, created.label_text);
    assert_eq!(price_only.price_cents, 24_900);
    {
        let conn = state.conn().unwrap();
        let event_type: String = conn
            .query_row(
                "SELECT event_type FROM sync_outbox ORDER BY seq DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(event_type, "product.price_update");
    }

    let catalog_only = upsert_product_headless(
        &state,
        ProductUpsertInput {
            id: Some(created.id.clone()),
            sku: Some("SKU-LBL-1".to_string()),
            barcode: "750900101".to_string(),
            name: "Playera Algodón".to_string(),
            category: "Playeras".to_string(),
            size: "M".to_string(),
            color: "Blanco".to_string(),
            price_cents: 24_900,
            cost_cents: 8_000,
            active: true,
            label_text: Some("PLAYERA CORTA".to_string()),
            origin_type: None,
        },
    )
    .unwrap();
    assert_eq!(catalog_only.label_text.as_deref(), Some("PLAYERA CORTA"));
    {
        let conn = state.conn().unwrap();
        let event_type: String = conn
            .query_row(
                "SELECT event_type FROM sync_outbox ORDER BY seq DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(event_type, "product.upsert");
    }

    let cleared = upsert_product_headless(
        &state,
        ProductUpsertInput {
            id: Some(created.id.clone()),
            sku: Some("SKU-LBL-1".to_string()),
            barcode: "750900101".to_string(),
            name: "Playera Algodón".to_string(),
            category: "Playeras".to_string(),
            size: "M".to_string(),
            color: "Blanco".to_string(),
            price_cents: 24_900,
            cost_cents: 8_000,
            active: true,
            label_text: Some("   ".to_string()),
            origin_type: None,
        },
    )
    .unwrap();
    assert_eq!(cleared.label_text, None);
    let found = find_product_by_barcode(&state.conn().unwrap(), DEFAULT_STORE_ID, "750900101")
        .unwrap()
        .unwrap();
    assert_eq!(found.label_text, None);
}

#[tokio::test]
async fn test_label_text_roundtrip_via_sync_snapshot_and_pull() {
    use pos_core::sync::protocol::{PullEventsResponse, ServerSyncEvent, SyncEnvelope};

    let src = AppState::open_in_memory().unwrap();
    use_wire_store(&src);
    install_local_session(&src, &["catalog", "prices"], 1, "hmac-secret-key");
    let prod = upsert_product_headless(
        &src,
        ProductUpsertInput {
            id: None,
            sku: Some("SKU-SYNC-LBL".to_string()),
            barcode: "750900202".to_string(),
            name: "Sudadera Sync".to_string(),
            category: "Sudaderas".to_string(),
            size: "G".to_string(),
            color: "Azul".to_string(),
            price_cents: 45_000,
            cost_cents: 20_000,
            active: true,
            label_text: Some("SUDADERA AZUL".to_string()),
            origin_type: None,
        },
    )
    .unwrap();
    let price_prod = upsert_product_headless(
        &src,
        ProductUpsertInput {
            id: Some(prod.id.clone()),
            sku: Some("SKU-SYNC-LBL".to_string()),
            barcode: "750900202".to_string(),
            name: "Sudadera Sync".to_string(),
            category: "Sudaderas".to_string(),
            size: "G".to_string(),
            color: "Azul".to_string(),
            price_cents: 49_900,
            cost_cents: 20_000,
            active: true,
            label_text: Some("SUDADERA AZUL".to_string()),
            origin_type: None,
        },
    )
    .unwrap();
    assert_eq!(price_prod.label_text.as_deref(), Some("SUDADERA AZUL"));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let mut pushed_envelopes: Vec<SyncEnvelope> = Vec::new();
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (headers, body) = read_http_request(&mut stream).await;
            let first = headers.lines().next().unwrap_or("");
            let resp_body = if first.starts_with("POST /api/v1/sync/push") {
                let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
                let mut results = Vec::new();
                for (i, ev) in parsed["events"].as_array().unwrap().iter().enumerate() {
                    let env: SyncEnvelope = serde_json::from_value(ev.clone()).unwrap();
                    results.push(PushEventResult {
                        event_id: env.event_id,
                        status: PushEventStatus::Accepted,
                        server_seq: Some((i + 1) as i64),
                        error: None,
                    });
                    pushed_envelopes.push(env);
                }
                serde_json::to_string(&PushEventsResponse {
                    results,
                    server_time: Utc::now(),
                })
                .unwrap()
            } else {
                r#"{"events":[],"latest_seq":2,"has_more":false}"#.to_string()
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                resp_body.len()
            );
            stream.write_all(resp.as_bytes()).await.unwrap();
        }
        pushed_envelopes
    });
    {
        let conn = src.conn().unwrap();
        set_setting(&conn, "server_url", &format!("http://{addr}")).unwrap();
        set_setting(&conn, "sync_token", "test-sync-token").unwrap();
    }
    let push_res = sync_worker::sync_once(&src).await.unwrap();
    assert!(push_res.error.is_none(), "{:?}", push_res.error);
    let pushed = server.await.unwrap();
    assert_eq!(pushed.len(), 2);

    let dst = AppState::open_in_memory().unwrap();
    use_wire_store(&dst);
    let pull_events: Vec<ServerSyncEvent> = pushed
        .into_iter()
        .enumerate()
        .map(|(i, env)| ServerSyncEvent {
            server_seq: (i + 1) as i64,
            envelope: env,
            received_at: Utc::now(),
        })
        .collect();
    let pull_payload = serde_json::to_string(&PullEventsResponse {
        events: pull_events,
        latest_seq: 2,
        has_more: false,
        archive_revisions: Default::default(),
        store_freshness: Vec::new(),
    })
    .unwrap();
    let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr2 = listener2.local_addr().unwrap();
    let server2 = tokio::spawn(async move {
        let (mut stream, _) = listener2.accept().await.unwrap();
        let _ = read_http_request(&mut stream).await;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{pull_payload}",
            pull_payload.len()
        );
        stream.write_all(resp.as_bytes()).await.unwrap();
    });
    {
        let conn = dst.conn().unwrap();
        set_setting(&conn, "server_url", &format!("http://{addr2}")).unwrap();
        set_setting(&conn, "sync_token", "test-sync-token").unwrap();
    }
    let pull_res = sync_worker::sync_once(&dst).await.unwrap();
    server2.await.unwrap();
    assert!(pull_res.error.is_none(), "{:?}", pull_res.error);
    assert_eq!(pull_res.pulled, 2);

    let pulled = find_product_by_barcode(&dst.conn().unwrap(), DEFAULT_STORE_ID, "750900202")
        .unwrap()
        .unwrap();
    assert_eq!(pulled.label_text.as_deref(), Some("SUDADERA AZUL"));
    assert_eq!(pulled.price_cents, 49_900);
}

#[test]
fn test_generate_product_barcode_headless_unique_and_collision_safe() {
    let state = AppState::open_in_memory().unwrap();
    let first = generate_product_barcode_headless(&state, Some("38".to_string())).unwrap();
    assert_eq!(first.symbology, "upc_e");
    assert!(pos_core::epl::barcode::is_valid_upce(&first.barcode));

    // Exact collision
    upsert_product_headless(
        &state,
        ProductUpsertInput {
            id: None,
            sku: None,
            barcode: first.barcode.clone(),
            name: "Exacto".to_string(),
            category: "General".to_string(),
            size: "38".to_string(),
            color: "Negro".to_string(),
            price_cents: 10_000,
            cost_cents: 5_000,
            active: true,
            label_text: None,
            origin_type: None,
        },
    )
    .unwrap();
    let second = generate_product_barcode_headless(&state, Some("38".to_string())).unwrap();
    assert_ne!(second.barcode, first.barcode);
    assert!(pos_core::epl::barcode::is_valid_upce(&second.barcode));

    // Normalized (leading-zero stripped) collision
    let normalized = pos_core::epl::barcode::normalize_barcode_key(&second.barcode);
    upsert_product_headless(
        &state,
        ProductUpsertInput {
            id: None,
            sku: None,
            barcode: normalized,
            name: "Normalizado".to_string(),
            category: "General".to_string(),
            size: "38".to_string(),
            color: "Negro".to_string(),
            price_cents: 10_000,
            cost_cents: 5_000,
            active: true,
            label_text: None,
            origin_type: None,
        },
    )
    .unwrap();
    let third = generate_product_barcode_headless(&state, Some("38".to_string())).unwrap();
    assert_ne!(third.barcode, first.barcode);
    assert_ne!(third.barcode, second.barcode);
    assert!(pos_core::epl::barcode::is_valid_upce(&third.barcode));
}

#[tokio::test]
async fn test_print_product_label_headless_validation_grant_and_sink_isolation() {
    let state = AppState::open_in_memory().unwrap();
    let generated = generate_product_barcode_headless(&state, Some("32".to_string())).unwrap();
    let prod = upsert_product_headless(
        &state,
        ProductUpsertInput {
            id: None,
            sku: None,
            barcode: generated.barcode.clone(),
            name: "Pantalón Stretch".to_string(),
            category: "Pantalones".to_string(),
            size: "32".to_string(),
            color: "Negro".to_string(),
            price_cents: 39_900,
            cost_cents: 15_000,
            active: true,
            label_text: Some("PANT STRETCH 32".to_string()),
            origin_type: None,
        },
    )
    .unwrap();

    // Grant check: products_read allowed, catalog alone denied
    let (_id, nonce) = install_local_session(&state, &["products_read"], 1, "evt-tok");
    assert!(cashier::authorize(&state, &nonce, "products_read").await.is_ok());
    assert!(cashier::authorize(&state, &nonce, "printer").await.is_err());

    // Copies bounds rejected
    assert!(print_product_label_headless(&state, prod.id.clone(), 0).is_err());
    assert!(print_product_label_headless(&state, prod.id.clone(), 101).is_err());
    assert!(state.mock_label_printer.recorded_jobs().is_empty());

    let res = print_product_label_headless(&state, prod.id, 3).unwrap();
    assert_eq!(res.copies, 3);
    assert_eq!(res.symbology, "upc_e");
    assert_eq!(res.effective_label_text, "PANT STRETCH 32");
    assert_eq!(state.mock_label_printer.recorded_jobs().len(), 1);
    let epl = String::from_utf8_lossy(&state.mock_label_printer.last_job().unwrap()).to_string();
    assert!(epl.contains("N\n"));
    assert!(epl.contains(",2,UE0,"));
    assert!(epl.contains("P3\n"));
    assert!(epl.contains("PANT STRETCH 32"));
    assert!(state.mock_printer.recorded_jobs().is_empty());
}

#[tokio::test]
async fn test_label_printer_config_persistence_clamping_and_printer_grant() {
    let state = AppState::open_in_memory().unwrap();
    {
        let conn = state.conn().unwrap();
        let initial = load_label_printer_config(&conn).unwrap();
        assert_eq!(initial.config.rotation, 2);

        let err = save_label_printer_config(
            &conn,
            &LabelPrinterConfigDto {
                label_printer_name: "   ".to_string(),
                width_dots: 50,
                height_dots: 9999,
                gap_dots: 500,
                x_offset_dots: -500,
                y_offset_dots: 500,
                rotation: 9,
                darkness: 99,
            },
        )
        .unwrap_err();
        assert!(err.contains("debe estar entre"), "unexpected error: {err}");

        // Legacy out-of-range rows already persisted in SQLite are still clamped on load.
        set_setting(&conn, "label_printer_name", "   ").unwrap();
        set_setting(&conn, "label_width_dots", "50").unwrap();
        set_setting(&conn, "label_height_dots", "9999").unwrap();
        set_setting(&conn, "label_gap_dots", "500").unwrap();
        set_setting(&conn, "label_x_offset_dots", "-500").unwrap();
        set_setting(&conn, "label_y_offset_dots", "500").unwrap();
        set_setting(&conn, "label_rotation", "9").unwrap();
        set_setting(&conn, "label_darkness", "99").unwrap();
        let reloaded = load_label_printer_config(&conn).unwrap();
        assert_eq!(reloaded.label_printer_name, "MOCK");
        assert_eq!(reloaded.config.width_dots, 200);
        assert_eq!(reloaded.config.height_dots, 800);
        assert_eq!(reloaded.config.gap_dots, 100);
        assert_eq!(reloaded.config.x_offset_dots, -100);
        assert_eq!(reloaded.config.y_offset_dots, 100);
        assert_eq!(reloaded.config.rotation, 3);
        assert_eq!(reloaded.config.darkness, 15);
    }

    // "printer" grant required
    let (_id, no_printer_nonce) = install_local_session(&state, &["products_read"], 1, "tok-1");
    assert!(cashier::authorize(&state, &no_printer_nonce, "printer").await.is_err());

    let (_id2, printer_nonce) = install_local_session(&state, &["printer"], 1, "tok-2");
    assert!(cashier::authorize(&state, &printer_nonce, "printer").await.is_ok());

    let status = update_label_printer_config_headless(
        &state,
        LabelPrinterConfigDto {
            label_printer_name: "Zebra-LP2824".to_string(),
            width_dots: 320,
            height_dots: 240,
            gap_dots: 24,
            x_offset_dots: 4,
            y_offset_dots: -6,
            rotation: 0,
            darkness: 8,
        },
    )
    .unwrap();
    assert_eq!(status.label_printer.label_printer_name, "Zebra-LP2824");
    assert_eq!(status.label_printer.width_dots, 320);
    assert_eq!(status.label_printer.height_dots, 240);
    assert_eq!(status.label_printer.x_offset_dots, 4);
    assert_eq!(status.label_printer.y_offset_dots, -6);
    assert_eq!(status.label_printer.rotation, 0);

    print_label_calibration_test_headless(&state).unwrap();
    assert_eq!(state.mock_label_printer.recorded_jobs().len(), 1);
    let cal = String::from_utf8_lossy(&state.mock_label_printer.last_job().unwrap()).to_string();
    assert!(cal.contains("X4 Y-6 R0"));
    assert!(cal.contains("P1\n"));
    assert!(state.mock_printer.recorded_jobs().is_empty());
}

#[test]
fn completions_rank_normalized_values_before_limiting_and_keep_preferred_spelling() {
    let state = AppState::open_in_memory().unwrap();
    for (i, color) in ["Ázul", "Ázul", "azul", "Azabache", "Gris azul", "Tenaz"].iter().enumerate() {
        let id = seed_product(&state, &format!("C-{i}"), color, 1000, 1);
        state.conn().unwrap().execute("UPDATE products SET color=?1 WHERE id=?2", params![color, id]).unwrap();
    }
    let colors = |query: &str, limit| {
        complete_catalog_field_headless(&state, "color".into(), query.into(), Some(limit)).unwrap()
    };
    assert_eq!(colors("", 10).items, ["Azabache", "Ázul", "Gris azul", "Tenaz"]);
    let result = colors("az", 1);
    assert_eq!(result.items, ["Azabache"]);
    assert_eq!(result.total_matches, 4);
    assert!(result.truncated);
    assert_eq!(result.common_prefix.as_deref(), Some("Az"));
    assert_eq!(colors("azul", 10).items, ["Ázul", "Gris azul"]);

    for name in ["Ána López", "Ana María", "Juana"] {
        create_client_headless(&state, name.into(), None, None).unwrap();
    }
    let clients = complete_clients_headless(&state, "ana".into(), Some(1)).unwrap();
    assert_eq!(clients.items[0].name, "Ána López");
    assert_eq!(clients.total_matches, 3);
    assert_eq!(clients.common_prefix.as_deref(), Some("Ána "));
}

#[test]
fn test_complete_products_untruncated_lcp_and_duplicate_names() {
    let state = AppState::open_in_memory().unwrap();
    for i in 1..=8 {
        seed_product(
            &state,
            &format!("BL-{i}"),
            &format!("Bleach Style {i}"),
            10_000,
            5,
        );
    }
    seed_product(&state, "BL-9", "Blusa Satinada Roja", 15_000, 3);

    // Display limit of 8 must not truncate LCP computation across all 9 matches
    let res = complete_products_headless(&state, "Bl".to_string(), "description".to_string(), Some(8))
        .unwrap();
    assert_eq!(res.items.len(), 8);
    assert_eq!(res.total_matches, 9);
    assert!(res.truncated);
    assert_eq!(res.common_prefix.as_deref(), Some("Bl"));
    assert!(!res.unique_product);

    // Duplicate product names with distinct barcodes -> unique_product == false
    seed_product(&state, "DUP-1", "Playera Unica Repetida", 12_000, 2);
    seed_product(&state, "DUP-2", "Playera Unica Repetida", 12_000, 4);
    let dup = complete_products_headless(
        &state,
        "Playera Unica Repetida".to_string(),
        "description".to_string(),
        Some(10),
    )
    .unwrap();
    assert_eq!(dup.total_matches, 2);
    assert!(!dup.unique_product);
}

#[test]
fn test_complete_products_leading_zero_exact_barcode_match() {
    let state = AppState::open_in_memory().unwrap();
    let conn = state.conn().unwrap();
    let now = Utc::now().to_rfc3339();
    for (id, barcode, name) in [
        ("prod-lz-pad", "00123", "Item Con Ceros"),
        ("prod-lz-plain", "123", "Item Sin Ceros"),
    ] {
        conn.execute(
            "INSERT INTO products (
                id, barcode, sku, name, size, color,
                cost_cents, price_cents, is_active,
                price_updated_at, price_updated_by_store_id, created_at, updated_at
             ) VALUES (?1, ?2, ?1, ?3, 'M', 'Negro', 1000, 2000, 1, ?4, ?5, ?4, ?4)",
            params![id, barcode, name, now, DEFAULT_STORE_ID],
        )
        .unwrap();
    }
    drop(conn);

    let padded = complete_products_headless(
        &state,
        "00123".to_string(),
        "barcode_or_name".to_string(),
        Some(10),
    )
    .unwrap();
    assert_eq!(
        padded.exact_barcode_match.as_ref().map(|p| p.barcode.as_str()),
        Some("00123")
    );

    let plain = complete_products_headless(
        &state,
        "123".to_string(),
        "barcode_or_name".to_string(),
        Some(10),
    )
    .unwrap();
    assert_eq!(
        plain.exact_barcode_match.as_ref().map(|p| p.barcode.as_str()),
        Some("123")
    );
}

#[tokio::test]
async fn test_completion_grants_and_stock_local_redaction() {
    let state = AppState::open_in_memory().unwrap();
    let prod_id = seed_product(&state, "SKU-GRT", "Blusa Grant Test", 20_000, 7);
    let _cli = create_client_headless(&state, "Ana López".to_string(), Some("5551234567".to_string()), None)
        .unwrap();

    // products_read required for completion & vocab; without stock_local, stock is redacted
    let (_id1, nonce_read_only) = install_local_session(&state, &["products_read"], 1, "t1");
    assert!(cashier::authorize(&state, &nonce_read_only, "products_read")
        .await
        .is_ok());
    let has_stock_local = {
        let conn = state.conn().unwrap();
        cashier::current(&conn)
            .unwrap()
            .unwrap()
            .account
            .allows("stock_local")
    };
    assert!(!has_stock_local);
    let redacted = complete_products_with_stock_scope(
        &state,
        "Blusa Grant Test",
        "sale_search",
        Some(10),
        has_stock_local,
    )
    .unwrap();
    assert_eq!(redacted.items.len(), 1);
    assert_eq!(redacted.items[0].id, prod_id);
    assert_eq!(redacted.items[0].stock_qty, 0);
    assert!(!redacted.items[0].stock_known);
    assert_eq!(redacted.items[0].apartados_qty, 0);

    let full = complete_products_with_stock_scope(
        &state,
        "Blusa Grant Test",
        "sale_search",
        Some(10),
        true,
    )
    .unwrap();
    assert_eq!(full.items[0].stock_qty, 7);
    assert!(full.items[0].stock_known);

    // Without products_read, completion/vocab grant check fails
    let (_id2, nonce_no_read) = install_local_session(&state, &["sales"], 1, "t2");
    assert!(cashier::authorize(&state, &nonce_no_read, "products_read")
        .await
        .is_err());

    // complete_clients accepts layaways OR clients, rejects when neither is held
    assert!(cashier::authorize(&state, &nonce_no_read, "layaways|clients")
        .await
        .is_err());
    let (_id3, nonce_layaways) = install_local_session(&state, &["layaways"], 1, "t3");
    assert!(cashier::authorize(&state, &nonce_layaways, "layaways|clients")
        .await
        .is_ok());
    let (_id4, nonce_clients) = install_local_session(&state, &["clients"], 1, "t4");
    assert!(cashier::authorize(&state, &nonce_clients, "layaways|clients")
        .await
        .is_ok());

    let clients = complete_clients_headless(&state, "Ana".to_string(), Some(10)).unwrap();
    assert_eq!(clients.total_matches, 1);
    assert_eq!(clients.items[0].name, "Ana López");

    let fields = complete_catalog_field_headless(&state, "color".to_string(), "Az".to_string(), Some(10))
        .unwrap();
    assert_eq!(fields.items, vec!["Azul".to_string()]);
}

#[test]
fn test_catalog_parse_vocab_evidence_based_models() {
    let state = AppState::open_in_memory().unwrap();
    {
        let conn = state.conn().unwrap();
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO product_groups (id, name, base_description, updated_at)
             VALUES ('grp-1', 'Kendra', 'Pantalon Kendra Stretch', ?1)",
            params![now],
        )
        .unwrap();
    }
    upsert_product_headless(
        &state,
        ProductUpsertInput {
            id: None,
            sku: Some("M-1".to_string()),
            barcode: "880001".to_string(),
            name: "Pantalon Mod Z420 Negro".to_string(),
            category: "Pantalones".to_string(),
            size: "M".to_string(),
            color: "Negro".to_string(),
            price_cents: 40_000,
            cost_cents: 20_000,
            active: true,
            label_text: None,
            origin_type: None,
        },
    )
    .unwrap();
    // Row with empty size and no model marker should not pollute models
    upsert_product_headless(
        &state,
        ProductUpsertInput {
            id: None,
            sku: Some("NOISE-1".to_string()),
            barcode: "880002".to_string(),
            name: "Blusa RuidoArbitrario".to_string(),
            category: "Blusas".to_string(),
            size: "".to_string(),
            color: "Blanco".to_string(),
            price_cents: 15_000,
            cost_cents: 7_000,
            active: true,
            label_text: None,
            origin_type: None,
        },
    )
    .unwrap();

    let vocab = get_catalog_parse_vocab_headless(&state).unwrap();
    assert!(vocab.models.contains(&"kendra".to_string()), "{:?}", vocab.models);
    assert!(vocab.models.contains(&"z420".to_string()), "{:?}", vocab.models);
    assert!(!vocab.models.contains(&"ruidoarbitrario".to_string()), "{:?}", vocab.models);
    assert!(!vocab.models.contains(&"pantalon".to_string()), "{:?}", vocab.models);
    assert!(!vocab.models.contains(&"mod".to_string()), "{:?}", vocab.models);
    assert!(!vocab.models.contains(&"negro".to_string()), "{:?}", vocab.models);
    assert!(!vocab.models.contains(&"m".to_string()), "{:?}", vocab.models);
}

#[test]
fn test_numeric_bounds_and_config_range_rejections() {
    use pos_desktop_lib::commands::{MAX_DELTA, MAX_MONEY_CENTS, MAX_QTY};

    let state = AppState::open_in_memory().unwrap();
    let prod_id = seed_product(&state, "SKU-BND", "Camisa Bounds", 10_000, 10);
    let cli = create_client_headless(&state, "Luis Bounds".to_string(), None, None).unwrap();

    // Layaway qty and money bounds
    assert!(open_layaway_headless(
        &state,
        OpenLayawayInput {
            client_id: cli.id.clone(),
            items: vec![SaleItemInput {
                product_id: prod_id.clone(),
                qty: MAX_QTY + 1,
                unit_price_cents: 100,
                discount_cents: 0,
            }],
            deposit_cents: 0,
            payment_method: "cash".to_string(),
            cashier_name: "Cajero".to_string(),
            reference: None,
            payments: None,
        },
    )
    .is_err());
    assert!(open_layaway_headless(
        &state,
        OpenLayawayInput {
            client_id: cli.id.clone(),
            items: vec![SaleItemInput {
                product_id: prod_id.clone(),
                qty: 1,
                unit_price_cents: MAX_MONEY_CENTS + 1,
                discount_cents: 0,
            }],
            deposit_cents: 0,
            payment_method: "cash".to_string(),
            cashier_name: "Cajero".to_string(),
            reference: None,
            payments: None,
        },
    )
    .is_err());
    let valid_lay = open_layaway_headless(
        &state,
        OpenLayawayInput {
            client_id: cli.id,
            items: vec![SaleItemInput {
                product_id: prod_id.clone(),
                qty: 1,
                unit_price_cents: 10_000,
                discount_cents: 0,
            }],
            deposit_cents: 1_000,
            payment_method: "cash".to_string(),
            cashier_name: "Cajero".to_string(),
            reference: None,
            payments: None,
        },
    )
    .unwrap();
    assert!(record_layaway_payment_headless(
        &state,
        valid_lay.id.clone(),
        MAX_MONEY_CENTS + 1,
        "cash".to_string(),
        "Cajero".to_string(),
        None,
    )
    .is_err());
    assert!(record_layaway_payment_headless(
        &state,
        valid_lay.id,
        -100,
        "cash".to_string(),
        "Cajero".to_string(),
        None,
    )
    .is_err());

    // Inventory delta bounds (including overflow on checked_abs)
    assert!(adjust_inventory_headless(&state, prod_id.clone(), MAX_DELTA + 1, "x".into(), None).is_err());
    assert!(adjust_inventory_headless(&state, prod_id.clone(), -(MAX_DELTA + 1), "x".into(), None).is_err());
    assert!(adjust_inventory_headless(&state, prod_id.clone(), i64::MIN, "x".into(), None).is_err());

    // Negative extra_payments rejected before sum even if net sum covers due amount
    let rep_id = seed_product(&state, "SKU-REP", "Camisa Cara", 25_000, 5);
    let sale = create_sale_headless(
        &state,
        CreateSaleInput {
            items: vec![SaleItemInput {
                product_id: prod_id.clone(),
                qty: 1,
                unit_price_cents: 10_000,
                discount_cents: 0,
            }],
            payments: vec![PaymentInput {
                method: "cash".to_string(),
                amount_cents: 10_000,
                reference: None,
                tendered_cents: None,
            }],
            cashier_name: "Cajero".to_string(),
            print_receipt: Some(false),
            discount_auth_pin: None,
        },
    )
    .unwrap();
    let exch_err = complete_exchange_headless(
        &state,
        CompleteExchangeInput {
            original_ticket_id: Some(sale.ticket_id),
            returned_items: vec![ExchangeItemInput {
                product_id: prod_id,
                qty: 1,
            }],
            replacement_items: vec![ExchangeItemInput {
                product_id: rep_id,
                qty: 1,
            }],
            extra_payments: vec![
                PaymentInput {
                    method: "cash".to_string(),
                    amount_cents: 20_000,
                    reference: None,
                    tendered_cents: None,
                },
                PaymentInput {
                    method: "cash".to_string(),
                    amount_cents: -5_000,
                    reference: None,
                    tendered_cents: None,
                },
            ],
            supervisor_pin: Some(DEFAULT_SUPERVISOR_PIN.to_string()),
            cashier_name: "Cajero".to_string(),
        },
    )
    .unwrap_err();
    assert!(exch_err.contains("Extra payment amount"), "{exch_err}");

    // save_label_printer_config rejects out-of-range fields with explicit Spanish errors
    let conn = state.conn().unwrap();
    let base = LabelPrinterConfigDto {
        label_printer_name: "Zebra".to_string(),
        width_dots: 320,
        height_dots: 240,
        gap_dots: 24,
        x_offset_dots: 0,
        y_offset_dots: 0,
        rotation: 0,
        darkness: 8,
    };
    let cases = [
        LabelPrinterConfigDto { width_dots: 50, ..base.clone() },
        LabelPrinterConfigDto { height_dots: 9999, ..base.clone() },
        LabelPrinterConfigDto { gap_dots: 500, ..base.clone() },
        LabelPrinterConfigDto { x_offset_dots: -500, ..base.clone() },
        LabelPrinterConfigDto { y_offset_dots: 500, ..base.clone() },
        LabelPrinterConfigDto { rotation: 9, ..base.clone() },
        LabelPrinterConfigDto { darkness: 99, ..base },
    ];
    for bad in cases {
        let err = save_label_printer_config(&conn, &bad).unwrap_err();
        assert!(
            err.contains("debe estar entre"),
            "expected Spanish range error, got: {err}"
        );
    }
    drop(conn);

    // columns_override outside 16..=64 rejected with Spanish error
    for cols in [15usize, 65usize] {
        let sk = generate_signing_keypair();
        let mut printer = sample_printer_profile();
        printer.columns_override = Some(cols);
        let profile = StoreProfile {
            profile_version: 1,
            store_id: Uuid::new_v4(),
            store_code: "SAT-COL".to_string(),
            store_name: "Sucursal Cols".to_string(),
            store_role: StoreRole::Satellite,
            master_api_url: "http://127.0.0.1:19999".to_string(),
            printer_config: printer,
            scanner_config: sample_scanner_profile(),
            issued_at: Utc::now(),
        };
        let signed = SignedStoreProfile::sign(profile, &sk).unwrap();
        let vk = signed.public_key_hex.clone();
        let json = serde_json::to_string(&signed).unwrap();
        let err = import_store_profile_headless(&state, json, Some(vk)).unwrap_err();
        assert!(
            err.contains("entre 16 y 64"),
            "expected Spanish columns_override error, got: {err}"
        );
    }
}

#[test]
fn test_availability_ordinary_and_migrated_layaway_lifecycle() {
    let state = AppState::open_in_memory().unwrap();
    let prod_ord = seed_product(&state, "SKU-AV-ORD", "Vestido Disp", 20_000, 10);
    let prod_mig = seed_product(&state, "SKU-AV-MIG", "Vestido Mig", 20_000, 8);
    let cli = create_client_headless(&state, "Rosa Disp".into(), Some("5500001111".into()), None)
        .unwrap();

    // Ordinary open layaway (2 held of 10 -> 8 available)
    let lay_ord = open_layaway_headless(
        &state,
        OpenLayawayInput {
            client_id: cli.id.clone(),
            items: vec![SaleItemInput {
                product_id: prod_ord.clone(),
                qty: 2,
                unit_price_cents: 20_000,
                discount_cents: 0,
            }],
            deposit_cents: 5_000,
            payment_method: "cash".into(),
            cashier_name: "Ana".into(),
            reference: None,
            payments: None,
        },
    )
    .unwrap();

    let s1 = search_products_headless(&state, "Vestido Disp".into(), None).unwrap();
    assert_eq!(s1[0].stock_qty, 10);
    assert_eq!(s1[0].apartados_qty, 2);
    assert_eq!(s1[0].reserved_un_deducted_qty, 2);
    assert_eq!(s1[0].available_qty, 8);

    // Selling 9 must fail against available_qty = 8
    let oversell = create_sale_headless(
        &state,
        CreateSaleInput {
            items: vec![SaleItemInput {
                product_id: prod_ord.clone(),
                qty: 9,
                unit_price_cents: 20_000,
                discount_cents: 0,
            }],
            payments: vec![PaymentInput {
                method: "cash".into(),
                amount_cents: 180_000,
                reference: None,
                tendered_cents: None,
            }],
            cashier_name: "Ana".into(),
            print_receipt: Some(false),
            discount_auth_pin: None,
        },
    );
    assert!(oversell.is_err());

    let cancelled_ord = cancel_layaway_headless(&state, lay_ord.id.clone()).unwrap();
    assert_eq!(cancelled_ord.status, "cancelled");
    assert_eq!(
        cancelled_ord.closed_stock_effect.as_deref(),
        Some("reservation_released")
    );
    let s2 = search_products_headless(&state, "Vestido Disp".into(), None).unwrap();
    assert_eq!(s2[0].stock_qty, 10);
    assert_eq!(s2[0].apartados_qty, 0);
    assert_eq!(s2[0].reserved_un_deducted_qty, 0);
    assert_eq!(s2[0].available_qty, 10);

    // Migrated pre-deducted layaway (8 on hand, 2 already deducted -> 8 available, never 6)
    let lay_mig = open_layaway_headless(
        &state,
        OpenLayawayInput {
            client_id: cli.id,
            items: vec![SaleItemInput {
                product_id: prod_mig.clone(),
                qty: 2,
                unit_price_cents: 20_000,
                discount_cents: 0,
            }],
            deposit_cents: 5_000,
            payment_method: "cash".into(),
            cashier_name: "Ana".into(),
            reference: None,
            payments: None,
        },
    )
    .unwrap();
    {
        let conn = state.conn().unwrap();
        conn.execute(
            "UPDATE layaways SET stock_already_deducted = 1 WHERE id = ?1",
            params![lay_mig.id],
        )
        .unwrap();
    }
    let m1 = search_products_headless(&state, "Vestido Mig".into(), None).unwrap();
    assert_eq!(m1[0].stock_qty, 8);
    assert_eq!(m1[0].apartados_qty, 2);
    assert_eq!(m1[0].reserved_un_deducted_qty, 0);
    assert_eq!(m1[0].available_qty, 8);

    let cancelled_mig = cancel_layaway_headless(&state, lay_mig.id.clone()).unwrap();
    assert_eq!(
        cancelled_mig.closed_stock_effect.as_deref(),
        Some("restored_deducted_stock")
    );
    let m2 = search_products_headless(&state, "Vestido Mig".into(), None).unwrap();
    assert_eq!(m2[0].stock_qty, 10);
    assert_eq!(m2[0].available_qty, 10);

    // Second cancel must fail and never inflate stock to 12
    assert!(cancel_layaway_headless(&state, lay_mig.id.clone()).is_err());
    let m3 = search_products_headless(&state, "Vestido Mig".into(), None).unwrap();
    assert_eq!(m3[0].stock_qty, 10);

    let conn = state.conn().unwrap();
    let reason: String = conn
        .query_row(
            "SELECT reason FROM inventory_movements WHERE reference_id = ?1 LIMIT 1",
            params![lay_mig.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(reason, "layaway_cancelled");
}

#[test]
fn test_net_cash_sales_change_and_defensive_corte() {
    let state = AppState::open_in_memory().unwrap();
    let prod = seed_product(&state, "SKU-NETCASH", "Blusa Cash", 50_000, 5);

    let sale = create_sale_headless(
        &state,
        CreateSaleInput {
            items: vec![SaleItemInput {
                product_id: prod,
                qty: 1,
                unit_price_cents: 50_000,
                discount_cents: 0,
            }],
            payments: vec![PaymentInput {
                method: "cash".into(),
                amount_cents: 50_000,
                reference: None,
                tendered_cents: Some(100_000),
            }],
            cashier_name: "Elena".into(),
            print_receipt: Some(false),
            discount_auth_pin: None,
        },
    )
    .unwrap();

    let (applied, tendered, change, cm_amt): (i64, i64, i64, i64) = {
        let conn = state.conn().unwrap();
        let (a, t, c) = conn
            .query_row(
                "SELECT amount_cents, tendered_cents, change_cents FROM sales_mixed_payments WHERE ticket_id = ?1",
                params![sale.ticket_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        let cm = conn
            .query_row(
                "SELECT amount_cents FROM cash_movements WHERE movement_type = 'in' AND reason = ?1 LIMIT 1",
                params![format!("Venta {}", sale.folio)],
                |r| r.get(0),
            )
            .unwrap();
        (a, t, c, cm)
    };
    assert_eq!((applied, tendered, change, cm_amt), (50_000, 100_000, 50_000, 50_000));

    let s1 = get_corte_summary_headless(&state, None).unwrap();
    assert_eq!(s1.cash_cents, 50_000);
    assert_eq!(s1.expected_drawer_cents, 50_000);

    // Defensive Corte net-cash SQL against legacy gross overpayment row
    {
        let conn = state.conn().unwrap();
        conn.execute(
            "UPDATE sales_mixed_payments SET amount_cents = 100_000, tendered_cents = 100_000, change_cents = 50_000 WHERE ticket_id = ?1",
            params![sale.ticket_id],
        )
        .unwrap();
    }
    let s2 = get_corte_summary_headless(&state, None).unwrap();
    assert_eq!(s2.cash_cents, 50_000);
    assert_eq!(s2.expected_drawer_cents, 50_000);
}

#[test]
fn test_mixed_method_layaways_atomic_rollback_stale_balance_and_retry() {
    let state = AppState::open_in_memory().unwrap();
    let prod = seed_product(&state, "SKU-MIXLAY", "Abrigo Mix", 100_000, 5);
    let cli = create_client_headless(&state, "Carmen Mix".into(), Some("5599887766".into()), None)
        .unwrap();

    // Failed second leg on open must roll back completely
    let bad_open = open_layaway_headless(
        &state,
        OpenLayawayInput {
            client_id: cli.id.clone(),
            items: vec![SaleItemInput {
                product_id: prod.clone(),
                qty: 1,
                unit_price_cents: 100_000,
                discount_cents: 0,
            }],
            deposit_cents: 50_000,
            payment_method: "cash".into(),
            cashier_name: "Ana".into(),
            reference: None,
            payments: Some(vec![
                PaymentInput {
                    method: "card".into(),
                    amount_cents: 20_000,
                    reference: Some("AUTH-1".into()),
                    tendered_cents: None,
                },
                PaymentInput {
                    method: "card".into(),
                    amount_cents: 30_000,
                    reference: Some("AUTH-2".into()),
                    tendered_cents: Some(40_000),
                },
            ]),
        },
    );
    assert!(bad_open.is_err());
    {
        let conn = state.conn().unwrap();
        let lay_cnt: i64 = conn
            .query_row("SELECT COUNT(*) FROM layaways", [], |r| r.get(0))
            .unwrap();
        let lp_cnt: i64 = conn
            .query_row("SELECT COUNT(*) FROM layaway_payments", [], |r| r.get(0))
            .unwrap();
        assert_eq!((lay_cnt, lp_cnt), (0, 0));
    }

    // Valid mixed anticipo: $200 card + $300 cash ($500 tendered -> $200 change)
    let lay = open_layaway_headless(
        &state,
        OpenLayawayInput {
            client_id: cli.id,
            items: vec![SaleItemInput {
                product_id: prod.clone(),
                qty: 1,
                unit_price_cents: 100_000,
                discount_cents: 0,
            }],
            deposit_cents: 50_000,
            payment_method: "cash".into(),
            cashier_name: "Ana".into(),
            reference: None,
            payments: Some(vec![
                PaymentInput {
                    method: "card".into(),
                    amount_cents: 20_000,
                    reference: Some("DEP-CARD".into()),
                    tendered_cents: None,
                },
                PaymentInput {
                    method: "cash".into(),
                    amount_cents: 30_000,
                    reference: None,
                    tendered_cents: Some(50_000),
                },
            ]),
        },
    )
    .unwrap();
    assert_eq!(lay.paid_cents, 50_000);
    assert_eq!(lay.balance_cents, 50_000);

    // Abono $250 with $500 cash tender -> $250 applied, $250 change, $250 remaining
    let after_abono = record_layaway_payments_headless(
        &state,
        RecordLayawayPaymentsInput {
            layaway_id: lay.id.clone(),
            mode: "abono".into(),
            payments: vec![PaymentInput {
                method: "cash".into(),
                amount_cents: 25_000,
                reference: None,
                tendered_cents: Some(50_000),
            }],
            expected_balance_cents: Some(50_000),
        },
        "Ana".into(),
    )
    .unwrap();
    assert_eq!(after_abono.balance_cents, 25_000);

    // Stale expected_balance_cents rejected
    let stale = record_layaway_payments_headless(
        &state,
        RecordLayawayPaymentsInput {
            layaway_id: lay.id.clone(),
            mode: "liquidation".into(),
            payments: vec![PaymentInput {
                method: "cash".into(),
                amount_cents: 25_000,
                reference: None,
                tendered_cents: None,
            }],
            expected_balance_cents: Some(50_000),
        },
        "Ana".into(),
    );
    assert!(stale.is_err());

    // Failed second leg on liquidation rolls back
    let bad_liq = record_layaway_payments_headless(
        &state,
        RecordLayawayPaymentsInput {
            layaway_id: lay.id.clone(),
            mode: "liquidation".into(),
            payments: vec![
                PaymentInput {
                    method: "card".into(),
                    amount_cents: 10_000,
                    reference: Some("LIQ-C".into()),
                    tendered_cents: None,
                },
                PaymentInput {
                    method: "cash".into(),
                    amount_cents: 15_000,
                    reference: None,
                    tendered_cents: Some(10_000),
                },
            ],
            expected_balance_cents: Some(25_000),
        },
        "Ana".into(),
    );
    assert!(bad_liq.is_err());
    assert_eq!(
        get_layaway_detail_headless(&state, lay.id.clone())
            .unwrap()
            .layaway
            .balance_cents,
        25_000
    );

    // Clean retry mixed liquidation: $100 card + $150 cash ($200 tendered -> $50 change)
    let paid = record_layaway_payments_headless(
        &state,
        RecordLayawayPaymentsInput {
            layaway_id: lay.id.clone(),
            mode: "liquidation".into(),
            payments: vec![
                PaymentInput {
                    method: "card".into(),
                    amount_cents: 10_000,
                    reference: Some("LIQ-CARD".into()),
                    tendered_cents: None,
                },
                PaymentInput {
                    method: "cash".into(),
                    amount_cents: 15_000,
                    reference: None,
                    tendered_cents: Some(20_000),
                },
            ],
            expected_balance_cents: Some(25_000),
        },
        "Ana".into(),
    )
    .unwrap();
    assert_eq!(paid.status, "paid");
    assert_eq!(paid.balance_cents, 0);

    let detail = get_layaway_detail_headless(&state, lay.id).unwrap();
    assert_eq!(detail.payments.len(), 5);
    assert!(detail.payments.iter().all(|p| p.batch_id.is_some()));
    let inv = search_products_headless(&state, "Abrigo Mix".into(), None).unwrap();
    assert_eq!(inv[0].stock_qty, 4);
}

#[tokio::test]
async fn test_expired_return_day_60_vs_61_and_no_pin_both_roles() {
    let state = AppState::open_in_memory().unwrap();
    let prod = seed_product(&state, "SKU-EXP", "Chamarra Exp", 40_000, 10);
    let cli = create_client_headless(&state, "Laura Exp".into(), None, None).unwrap();

    let lay60 = open_layaway_headless(
        &state,
        OpenLayawayInput {
            client_id: cli.id.clone(),
            items: vec![SaleItemInput {
                product_id: prod.clone(),
                qty: 1,
                unit_price_cents: 40_000,
                discount_cents: 0,
            }],
            deposit_cents: 5_000,
            payment_method: "cash".into(),
            cashier_name: "Ana".into(),
            reference: None,
            payments: None,
        },
    )
    .unwrap();
    let lay61 = open_layaway_headless(
        &state,
        OpenLayawayInput {
            client_id: cli.id,
            items: vec![SaleItemInput {
                product_id: prod,
                qty: 1,
                unit_price_cents: 40_000,
                discount_cents: 0,
            }],
            deposit_cents: 5_000,
            payment_method: "cash".into(),
            cashier_name: "Ana".into(),
            reference: None,
            payments: None,
        },
    )
    .unwrap();
    {
        let conn = state.conn().unwrap();
        conn.execute(
            "UPDATE layaways SET opened_at = ?1 WHERE id = ?2",
            params![(Utc::now() - Duration::days(60)).to_rfc3339(), lay60.id],
        )
        .unwrap();
        conn.execute(
            "UPDATE layaways SET opened_at = ?1 WHERE id = ?2",
            params![(Utc::now() - Duration::days(61)).to_rfc3339(), lay61.id],
        )
        .unwrap();
    }

    // Standard cashier (layaways grant only, no PIN)
    let (_, c_nonce) = install_local_session(&state, &["layaways"], 1, "tok-c");
    assert!(cashier::authorize(&state, &c_nonce, "layaways").await.is_ok());
    assert!(return_expired_layaway_headless(&state, lay60.id.clone(), None, Some("cajero".into())).is_err());
    let ret = return_expired_layaway_headless(&state, lay61.id.clone(), None, Some("cajero".into())).unwrap();
    assert_eq!(ret.status, "cancelled");
    assert_eq!(ret.closed_reason.as_deref(), Some("expired_return"));

    // Admin (all grants, no PIN) can cancel day-60 open layaway
    let (_, a_nonce) = install_local_session(&state, &["layaways", "corte", "adjustments"], 2, "tok-a");
    assert!(cashier::authorize(&state, &a_nonce, "layaways").await.is_ok());
    let cancelled = cancel_layaway_headless(&state, lay60.id.clone()).unwrap();
    assert_eq!(cancelled.status, "cancelled");
    assert_eq!(cancelled.closed_reason.as_deref(), Some("cancelled"));

    let conn = state.conn().unwrap();
    let act: String = conn
        .query_row(
            "SELECT action FROM cashier_audit WHERE target = ?1 ORDER BY rowid DESC LIMIT 1",
            params![lay61.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(act, "layaway_expired_return");
}

#[test]
fn test_client_retention_on_cancel_vs_payoff_single_and_multiple() {
    let state = AppState::open_in_memory().unwrap();
    let prod = seed_product(&state, "SKU-CLILIFE", "Falda Ret", 20_000, 10);

    // 1) Cancel retains client
    let cli_cancel = create_client_headless(&state, "Cli Cancel".into(), None, None).unwrap();
    let lay_c = open_layaway_headless(
        &state,
        OpenLayawayInput {
            client_id: cli_cancel.id.clone(),
            items: vec![SaleItemInput {
                product_id: prod.clone(),
                qty: 1,
                unit_price_cents: 20_000,
                discount_cents: 0,
            }],
            deposit_cents: 5_000,
            payment_method: "cash".into(),
            cashier_name: "Ana".into(),
            reference: None,
            payments: None,
        },
    )
    .unwrap();
    cancel_layaway_headless(&state, lay_c.id).unwrap();
    let exists_after_cancel: i64 = state
        .conn()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM clients WHERE id = ?1",
            params![cli_cancel.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(exists_after_cancel, 1);

    // 2) Multiple open layaways: payoff 1st retains client; payoff 2nd deletes client
    let cli_multi = create_client_headless(&state, "Cli Multi".into(), None, None).unwrap();
    let l1 = open_layaway_headless(
        &state,
        OpenLayawayInput {
            client_id: cli_multi.id.clone(),
            items: vec![SaleItemInput {
                product_id: prod.clone(),
                qty: 1,
                unit_price_cents: 20_000,
                discount_cents: 0,
            }],
            deposit_cents: 5_000,
            payment_method: "cash".into(),
            cashier_name: "Ana".into(),
            reference: None,
            payments: None,
        },
    )
    .unwrap();
    let l2 = open_layaway_headless(
        &state,
        OpenLayawayInput {
            client_id: cli_multi.id.clone(),
            items: vec![SaleItemInput {
                product_id: prod,
                qty: 1,
                unit_price_cents: 20_000,
                discount_cents: 0,
            }],
            deposit_cents: 5_000,
            payment_method: "cash".into(),
            cashier_name: "Ana".into(),
            reference: None,
            payments: None,
        },
    )
    .unwrap();

    record_layaway_payment_headless(&state, l1.id, 15_000, "cash".into(), "Ana".into(), None)
        .unwrap();
    let exists_after_first: i64 = state
        .conn()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM clients WHERE id = ?1",
            params![cli_multi.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(exists_after_first, 1);

    record_layaway_payment_headless(
        &state,
        l2.id.clone(),
        15_000,
        "cash".into(),
        "Ana".into(),
        None,
    )
    .unwrap();
    let exists_after_second: i64 = state
        .conn()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM clients WHERE id = ?1",
            params![cli_multi.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(exists_after_second, 0);

    let detail = get_layaway_detail_headless(&state, l2.id).unwrap();
    assert!(detail.client_record_deleted);
    assert_eq!(detail.layaway.client_name, "Cli Multi");
}

#[test]
fn test_corte_local_midnight_split_dates_multistore_cancelled_and_close_match() {
    let state = AppState::open_in_memory().unwrap();
    let prod = seed_product(&state, "SKU-CORTE2", "Saco Corte", 100_000, 10);
    let cli = create_client_headless(&state, "Cliente Corte".into(), None, None).unwrap();

    // Spec example on day 2026-06-15 local noon: $1,000 sale ($400 cash + $600 card)
    let sale = create_sale_headless(
        &state,
        CreateSaleInput {
            items: vec![SaleItemInput {
                product_id: prod.clone(),
                qty: 1,
                unit_price_cents: 100_000,
                discount_cents: 0,
            }],
            payments: vec![
                PaymentInput {
                    method: "cash".into(),
                    amount_cents: 40_000,
                    reference: None,
                    tendered_cents: None,
                },
                PaymentInput {
                    method: "card".into(),
                    amount_cents: 60_000,
                    reference: Some("C-1".into()),
                    tendered_cents: None,
                },
            ],
            cashier_name: "Ana".into(),
            print_receipt: Some(false),
            discount_auth_pin: None,
        },
    )
    .unwrap();

    // Layaway: $250 cash abono on target day, $100 card payoff on target day, later cancelled? No,
    // use a separate cancelled layaway with $250 cash prior payment on target day!
    let lay_cancel = open_layaway_headless(
        &state,
        OpenLayawayInput {
            client_id: cli.id.clone(),
            items: vec![SaleItemInput {
                product_id: prod.clone(),
                qty: 1,
                unit_price_cents: 100_000,
                discount_cents: 0,
            }],
            deposit_cents: 25_000,
            payment_method: "cash".into(),
            cashier_name: "Ana".into(),
            reference: None,
            payments: None,
        },
    )
    .unwrap();
    cancel_layaway_headless(&state, lay_cancel.id.clone()).unwrap();

    // Second layaway split across dates: $100 card on target day, $150 cash next day
    let lay_split = open_layaway_headless(
        &state,
        OpenLayawayInput {
            client_id: cli.id,
            items: vec![SaleItemInput {
                product_id: prod.clone(),
                qty: 1,
                unit_price_cents: 100_000,
                discount_cents: 0,
            }],
            deposit_cents: 10_000,
            payment_method: "card".into(),
            cashier_name: "Ana".into(),
            reference: Some("S-CARD".into()),
            payments: None,
        },
    )
    .unwrap();
    record_layaway_payment_headless(
        &state,
        lay_split.id.clone(),
        15_000,
        "cash".into(),
        "Ana".into(),
        None,
    )
    .unwrap();

    let (day1_local, day2_local): (String, String) = {
        let conn = state.conn().unwrap();
        let d1: String = conn
            .query_row(
                "SELECT strftime('%Y-%m-%dT%H:%M:%SZ', '2026-06-15 23:59:00', 'utc')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let d2: String = conn
            .query_row(
                "SELECT strftime('%Y-%m-%dT%H:%M:%SZ', '2026-06-16 00:00:00', 'utc')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        conn.execute(
            "UPDATE sales_tickets SET sold_at = ?1 WHERE id = ?2",
            params![d1, sale.ticket_id],
        )
        .unwrap();
        conn.execute(
            "UPDATE layaway_payments SET paid_at = ?1 WHERE layaway_id = ?2",
            params![d1, lay_cancel.id],
        )
        .unwrap();
        conn.execute(
            "UPDATE layaway_payments SET paid_at = ?1 WHERE layaway_id = ?2 AND payment_method = 'card'",
            params![d1, lay_split.id],
        )
        .unwrap();
        conn.execute(
            "UPDATE layaway_payments SET paid_at = ?1 WHERE layaway_id = ?2 AND payment_method = 'cash'",
            params![d2, lay_split.id],
        )
        .unwrap();

        // Multi-store isolation: insert a sale for another store on day 1
        conn.execute(
            "INSERT OR IGNORE INTO stores(id,code,name,role,is_active,created_at,updated_at) VALUES ('other-store','OTH','Otra','satellite',1,?1,?1)",
            params![d1],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sales_tickets(id,store_id,ticket_number,subtotal_cents,total_cents,status,sold_at,created_at,is_readonly_archive) VALUES ('tk-other','other-store','V-OTH',99000,99000,'completed',?1,?1,0)",
            params![d1],
        )
        .unwrap();

        let l1: String = conn
            .query_row("SELECT substr(datetime(?1, 'localtime'), 1, 10)", params![d1], |r| r.get(0))
            .unwrap();
        let l2: String = conn
            .query_row("SELECT substr(datetime(?1, 'localtime'), 1, 10)", params![d2], |r| r.get(0))
            .unwrap();
        assert_eq!(l1, "2026-06-15");
        assert_eq!(l2, "2026-06-16");
        (l1, l2)
    };

    let sum1 = get_corte_summary_headless(&state, Some(day1_local.clone())).unwrap();
    assert_eq!(sum1.sales_total_cents, 100_000);
    assert_eq!(sum1.layaway_deposits_cents, 35_000);
    assert_eq!(sum1.combined_receipts_cents, 135_000);
    assert_eq!(sum1.cash_cents, 40_000);
    assert_eq!(sum1.card_cents, 60_000);
    assert_eq!(sum1.layaway_cash_cents, 25_000);
    assert_eq!(sum1.layaway_card_cents, 10_000);
    assert_eq!(sum1.total_cash_cents, 65_000);
    assert_eq!(sum1.total_card_cents, 70_000);
    assert_eq!(sum1.expected_drawer_cents, 65_000);

    let sum2 = get_corte_summary_headless(&state, Some(day2_local)).unwrap();
    assert_eq!(sum2.sales_total_cents, 0);
    assert_eq!(sum2.layaway_deposits_cents, 15_000);
    assert_eq!(sum2.expected_drawer_cents, 15_000);

    // get_corte_summary matches close_corte for exact date_iso
    let closed1 = close_corte_headless(&state, 65_000, None, "Ana".into(), Some(day1_local)).unwrap();
    assert_eq!(closed1.expected_drawer_cents, sum1.expected_drawer_cents);
    assert_eq!(closed1.difference_cents, 0);
}

fn seed_variant(
    state: &AppState,
    sku: &str,
    barcode: &str,
    name: &str,
    category: &str,
    size: &str,
    color: &str,
    active: bool,
    stock: i64,
) -> String {
    let prod = upsert_product_headless(
        state,
        ProductUpsertInput {
            id: None,
            sku: Some(sku.to_string()),
            barcode: barcode.to_string(),
            name: name.to_string(),
            category: category.to_string(),
            size: size.to_string(),
            color: color.to_string(),
            price_cents: 45_000,
            cost_cents: 22_000,
            active,
            label_text: None,
            origin_type: None,
        },
    )
    .expect("upsert_variant");
    if stock > 0 {
        adjust_inventory_headless(
            state,
            prod.id.clone(),
            stock,
            "Carga inicial".to_string(),
            None,
        )
        .expect("adjust_variant_stock");
    }
    prod.id
}

#[test]
fn test_inventory_excludes_inactive_and_ranks_bleach_inseam_queries() {
    let state = AppState::open_in_memory().unwrap();
    let _std_36 = seed_variant(
        &state,
        "BL-STD-36",
        "7501001",
        "Bleach Vaquero 36",
        "Vaquero",
        "36",
        "Bleach",
        true,
        5,
    );
    let _l36_32 = seed_variant(
        &state,
        "BL-L36-32",
        "7501002",
        "Bleach L 36 32",
        "Clasico",
        "32",
        "Bleach",
        true,
        4,
    );
    let _l36_36 = seed_variant(
        &state,
        "BL-L36-36",
        "7501003",
        "Bleach L 36 36",
        "Clasico",
        "36",
        "Bleach",
        true,
        3,
    );
    let _inactive = seed_variant(
        &state,
        "BL-INACT-36",
        "7501004",
        "Bleach Vaquero 36 Inactivo",
        "Vaquero",
        "36",
        "Bleach",
        false,
        9,
    );

    // Active-only inventory: inactive row excluded
    let all_inv = list_inventory_headless(&state, None, None).unwrap();
    assert!(all_inv.iter().all(|p| p.active));
    assert!(all_inv.iter().all(|p| p.sku != "BL-INACT-36"));
    assert_eq!(all_inv.len(), 3);

    // "bleach 36" ranking: Bleach Vaquero 36 #1, 0 inactive, 0 wrong-waist L 36 32, L 36 36 below standard
    let inv_bleach_36 =
        list_inventory_headless(&state, Some("bleach 36".to_string()), None).unwrap();
    assert!(inv_bleach_36.iter().all(|p| p.active));
    assert!(inv_bleach_36.iter().all(|p| p.sku != "BL-L36-32"));
    assert!(inv_bleach_36.iter().all(|p| p.sku != "BL-INACT-36"));
    assert_eq!(inv_bleach_36[0].name, "Bleach Vaquero 36");
    let pos_std = inv_bleach_36
        .iter()
        .position(|p| p.sku == "BL-STD-36")
        .unwrap();
    let pos_l36_36 = inv_bleach_36
        .iter()
        .position(|p| p.sku == "BL-L36-36")
        .unwrap();
    assert!(pos_std < pos_l36_36);

    // Same contract in search_products_headless
    let search_bleach_36 = search_products_headless(&state, "bleach 36".to_string(), None).unwrap();
    assert_eq!(search_bleach_36[0].name, "Bleach Vaquero 36");
    assert!(search_bleach_36.iter().all(|p| p.sku != "BL-L36-32"));
    assert!(search_bleach_36.iter().all(|p| p.active));

    // Explicit inseam query "bleach l 36" returns L 36 items
    let inseam_only = search_products_headless(&state, "bleach l 36".to_string(), None).unwrap();
    let inseam_skus: Vec<&str> = inseam_only.iter().map(|p| p.sku.as_str()).collect();
    assert!(inseam_skus.contains(&"BL-L36-32"));
    assert!(inseam_skus.contains(&"BL-L36-36"));
    assert!(!inseam_skus.contains(&"BL-STD-36"));
    assert!(inseam_only.iter().all(|p| p.active));

    // Explicit inseam + waist query "bleach l 36 32" prioritizes waist 32 + inseam L36
    let inseam_waist =
        search_products_headless(&state, "bleach l 36 32".to_string(), None).unwrap();
    assert!(!inseam_waist.is_empty());
    assert_eq!(inseam_waist[0].sku, "BL-L36-32");
    assert!(inseam_waist.iter().all(|p| p.sku != "BL-STD-36"));
}

#[test]
fn test_legacy_scan_alias_and_allow_stock_redaction() {
    use pos_core::inventory_report::{InventoryGroupBy, InventorySummaryQuery};
    use pos_desktop_lib::commands::inventory::query_inventory_summary_sqlite;

    let state = AppState::open_in_memory().unwrap();
    let prod_id = seed_variant(
        &state,
        "CANON-1040",
        "7509991040388",
        "Pantalon Mezclilla Canonico",
        "Vaquero",
        "32",
        "Bleach",
        true,
        7,
    );
    let client = create_client_headless(&state, "Cliente Alias".to_string(), None, None).unwrap();
    open_layaway_headless(
        &state,
        OpenLayawayInput {
            client_id: client.id,
            items: vec![SaleItemInput {
                product_id: prod_id.clone(),
                qty: 2,
                unit_price_cents: 45_000,
                discount_cents: 0,
            }],
            deposit_cents: 10_000,
            payment_method: "cash".to_string(),
            cashier_name: "Ana".to_string(),
            reference: None,
            payments: None,
        },
    )
    .unwrap();

    {
        let conn = state.conn().unwrap();
        conn.execute(
            "INSERT INTO legacy_scan_aliases (barcode, product_id) VALUES (?1, ?2)",
            params!["1040388", prod_id],
        )
        .unwrap();
    }

    for alias in ["1040388", "001040388"] {
        // complete_products_with_stock_scope (allow_stock = true)
        let comp = complete_products_with_stock_scope(
            &state,
            alias,
            "barcode_or_name",
            Some(10),
            true,
        )
        .unwrap();
        assert_eq!(
            comp.exact_barcode_match.as_ref().map(|p| p.id.as_str()),
            Some(prod_id.as_str()),
            "exact_barcode_match failed for alias {alias}"
        );
        assert!(comp.items.iter().any(|p| p.id == prod_id));

        // search_products_headless
        let searched = search_products_headless(&state, alias.to_string(), Some(10)).unwrap();
        assert_eq!(searched.len(), 1, "search failed for alias {alias}");
        assert_eq!(searched[0].id, prod_id);
        assert_eq!(searched[0].stock_qty, 7);
        assert_eq!(searched[0].apartados_qty, 2);

        // list_inventory_headless
        let inv = list_inventory_headless(&state, Some(alias.to_string()), None).unwrap();
        assert_eq!(inv.len(), 1, "inventory failed for alias {alias}");
        assert_eq!(inv[0].id, prod_id);

        // query_inventory_summary_sqlite
        {
            let conn = state.conn().unwrap();
            let store_id = active_store_id(&conn).unwrap();
            let summary = query_inventory_summary_sqlite(
                &conn,
                &InventorySummaryQuery {
                    store_id: Some(store_id.clone()),
                    group_by: InventoryGroupBy::SkuDetail,
                    search: Some(alias.to_string()),
                    ..Default::default()
                },
                &store_id,
                false,
            )
            .unwrap();
            assert_eq!(summary.totals.sku_count, 1, "summary failed for alias {alias}");
            assert_eq!(summary.rows[0].items[0].product_id, prod_id);
        }

        // allow_stock = false redaction on both items and exact_barcode_match
        let redacted = complete_products_with_stock_scope(
            &state,
            alias,
            "barcode_or_name",
            Some(10),
            false,
        )
        .unwrap();
        assert!(!redacted.items.is_empty());
        for p in &redacted.items {
            assert_eq!(p.stock_qty, 0);
            assert!(!p.stock_known);
            assert_eq!(p.apartados_qty, 0);
            assert_eq!(p.reserved_un_deducted_qty, 0);
            assert_eq!(p.available_qty, 0);
        }
        let exact = redacted
            .exact_barcode_match
            .expect("expected exact_barcode_match even when stock is redacted");
        assert_eq!(exact.id, prod_id);
        assert_eq!(exact.stock_qty, 0);
        assert!(!exact.stock_known);
        assert_eq!(exact.apartados_qty, 0);
        assert_eq!(exact.reserved_un_deducted_qty, 0);
        assert_eq!(exact.available_qty, 0);
    }
}

#[test]
fn test_search_cache_invalidation_same_and_second_connection() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("cache_invalidation.sqlite3");
    let state = AppState::open(&db_path).unwrap();
    let prod_id = seed_variant(
        &state,
        "CACHE-01",
        "75020001",
        "Chamarra Inicial",
        "Chamarra",
        "M",
        "Negro",
        true,
        4,
    );

    // Warm the cache
    let warm = search_products_headless(&state, "Inicial".to_string(), None).unwrap();
    assert_eq!(warm.len(), 1);
    assert_eq!(warm[0].id, prod_id);

    // 1. Local connection mutation: rename product
    {
        let conn = state.conn().unwrap();
        conn.execute(
            "UPDATE products SET name = 'Chamarra Renombrada' WHERE id = ?1",
            params![prod_id],
        )
        .unwrap();
    }
    assert!(search_products_headless(&state, "Inicial".to_string(), None)
        .unwrap()
        .is_empty());
    let renamed = search_products_headless(&state, "Renombrada".to_string(), None).unwrap();
    assert_eq!(renamed.len(), 1);
    assert_eq!(renamed[0].name, "Chamarra Renombrada");

    // 2. Second connection mutation: add legacy_scan_aliases row (tests PRAGMA data_version)
    let conn2 = Connection::open(&db_path).unwrap();
    conn2
        .execute(
            "INSERT INTO legacy_scan_aliases (barcode, product_id) VALUES ('9988776', ?1)",
            params![prod_id],
        )
        .unwrap();
    let via_alias = complete_products_with_stock_scope(
        &state,
        "009988776",
        "barcode_or_name",
        Some(10),
        true,
    )
    .unwrap();
    assert_eq!(
        via_alias.exact_barcode_match.as_ref().map(|p| p.id.as_str()),
        Some(prod_id.as_str())
    );

    // 3. Second connection mutation: deactivate product
    conn2
        .execute(
            "UPDATE products SET is_active = 0 WHERE id = ?1",
            params![prod_id],
        )
        .unwrap();
    assert!(list_inventory_headless(&state, Some("Renombrada".to_string()), None)
        .unwrap()
        .is_empty());
    assert!(search_products_headless(&state, "9988776".to_string(), None)
        .unwrap()
        .is_empty());
}

#[test]
fn test_clients_and_layaways_search_is_accent_insensitive() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("layaway_accents.sqlite3");
    let state = AppState::open(&db_path).unwrap();
    let prod_id = seed_variant(
        &state,
        "ACC-01",
        "75030001",
        "Jeans Básico 30",
        "Jeans",
        "30",
        "Azul",
        true,
        20,
    );

    // Seed 205 alphabetical clients that sort before "Niño" / "Peña" / "José"
    for i in 0..205 {
        create_client_headless(
            &state,
            format!("AAA Cliente {i:03}"),
            Some(format!("550000{i:04}")),
            None,
        )
        .unwrap();
    }

    let c_nino = create_client_headless(&state, "Carlos Niño".into(), Some("5511110001".into()), None).unwrap();
    let c_pena_tilde = create_client_headless(&state, "Ana Peña".into(), Some("5511110002".into()), None).unwrap();
    let c_pena_plain = create_client_headless(&state, "Luis Pena".into(), Some("5511110003".into()), None).unwrap();
    let c_jose = create_client_headless(&state, "José Martínez".into(), Some("5511110004".into()), None).unwrap();

    for client in [&c_nino, &c_pena_tilde, &c_pena_plain, &c_jose] {
        open_layaway_headless(
            &state,
            OpenLayawayInput {
                client_id: client.id.clone(),
                items: vec![SaleItemInput {
                    product_id: prod_id.clone(),
                    qty: 1,
                    unit_price_cents: 45_000,
                    discount_cents: 0,
                }],
                deposit_cents: 10_000,
                payment_method: "cash".into(),
                reference: None,
                cashier_name: "Ana".into(),
                payments: None,
            },
        )
        .unwrap();
    }

    let check_query = |q: &str, expected_ids: &[&str]| {
        let clients = list_clients_headless(&state, Some(q.into())).unwrap();
        let mut got_c: Vec<&str> = clients.iter().map(|c| c.id.as_str()).collect();
        let mut exp: Vec<&str> = expected_ids.to_vec();
        got_c.sort();
        exp.sort();
        assert_eq!(got_c, exp, "list_clients_headless mismatch for query {q:?}");

        let active = list_active_layaways_headless(&state, Some(q.into())).unwrap();
        let mut got_a: Vec<&str> = active.iter().map(|l| l.client_id.as_str()).collect();
        got_a.sort();
        assert_eq!(got_a, exp, "list_active_layaways_headless mismatch for query {q:?}");

        let all = list_layaways_headless(
            &state,
            ListLayawaysFilter {
                status_filter: Some("all".into()),
                query: Some(q.into()),
                date_from: None,
                date_to: None,
            },
        )
        .unwrap();
        let mut got_l: Vec<&str> = all.iter().map(|l| l.client_id.as_str()).collect();
        got_l.sort();
        assert_eq!(got_l, exp, "list_layaways_headless mismatch for query {q:?}");
    };

    check_query("nino", &[c_nino.id.as_str()]);
    check_query("pena", &[c_pena_tilde.id.as_str(), c_pena_plain.id.as_str()]);
    check_query("peña", &[c_pena_tilde.id.as_str(), c_pena_plain.id.as_str()]);
    check_query("jose", &[c_jose.id.as_str()]);
    check_query("josé", &[c_jose.id.as_str()]);
}

#[test]
fn test_inventory_filter_options_deduplicated_sorted_and_excludes_inactive() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("filter_options.sqlite3");
    let state = AppState::open(&db_path).unwrap();

    // Products with mixed case, accents, trailing legacy sizes, and an inactive product
    let p_grouped = seed_variant(&state, "OPT-1", "75040001", "Pantalón Slim 32", "Pantalón", "", "Azul", true, 5);
    seed_variant(&state, "OPT-2", "75040002", "Pantalon Slim 30", "pantalon", "30", "Negro", true, 2);
    seed_variant(&state, "OPT-3", "75040003", "Blusa Clásica", "Blusa", "CH", "Blanco", true, 1);
    seed_variant(&state, "OPT-4", "75040004", "Chamarra Oculta", "Inactivo", "XG", "Rojo", false, 3);

    {
        let conn = state.conn().unwrap();
        conn.execute(
            "INSERT INTO product_groups (id, name, updated_at) VALUES ('grp-1', 'Estilo Grupo A', 'now')",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE products SET group_id = 'grp-1' WHERE id = ?1",
            params![p_grouped],
        )
        .unwrap();
    }

    let opts = get_inventory_filter_options_headless(&state).unwrap();
    assert_eq!(opts.estilos, vec!["Blusa Clásica", "Estilo Grupo A", "Pantalon Slim"]);
    assert_eq!(opts.sizes, vec!["30", "32", "CH"]);
    assert_eq!(opts.categories, vec!["Blusa", "Pantalón"]);
}

#[test]
fn test_discounted_sale_pin_gate_persistence_and_receipt() {
    let state = AppState::open_in_memory().unwrap();
    let prod_id = seed_product(&state, "DSC-01", "Vestido Descuento", 50_000, 10);
    update_supervisor_pin_headless(
        &state,
        "4321".to_string(),
        "4321".to_string(),
        Some("Gerente".to_string()),
    )
    .unwrap();

    // PIN verification gate
    let bad = verify_discount_pin_headless(&state, "0000".to_string()).unwrap();
    assert!(!bad.valid);
    assert!(bad.authorizer_name.is_none());
    let good = verify_discount_pin_headless(&state, "4321".to_string()).unwrap();
    assert!(good.valid);
    assert_eq!(good.authorizer_name.as_deref(), Some("Gerente"));

    // Non-admin session requires valid PIN
    install_local_session(&state, &["checkout"], 1, "");
    let make_input = |pin: Option<String>| CreateSaleInput {
        items: vec![SaleItemInput {
            product_id: prod_id.clone(),
            qty: 1,
            unit_price_cents: 50_000,
            discount_cents: 5_000,
        }],
        payments: vec![PaymentInput {
            method: "cash".into(),
            amount_cents: 45_000,
            reference: None,
            tendered_cents: Some(50_000),
        }],
        cashier_name: "Ana".into(),
        print_receipt: Some(true),
        discount_auth_pin: pin,
    };
    assert!(create_sale_headless(&state, make_input(None)).is_err());
    assert!(create_sale_headless(&state, make_input(Some("9999".into()))).is_err());

    let receipt = create_sale_headless(&state, make_input(Some("4321".into()))).unwrap();
    assert_eq!(receipt.items[0].unit_price_cents, 50_000);
    assert_eq!(receipt.items[0].subtotal_cents, 45_000);
    assert_eq!(receipt.total_cents, 45_000);

    // Persisted totals + line discount + outbox discountAuthorizedBy
    {
        let conn = state.conn().unwrap();
        let (sub, disc, tot): (i64, i64, i64) = conn
            .query_row(
                "SELECT subtotal_cents, discount_cents, total_cents FROM sales_tickets WHERE id = ?1",
                params![receipt.ticket_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!((sub, disc, tot), (50_000, 5_000, 45_000));
        let line_disc: i64 = conn
            .query_row(
                "SELECT discount_cents FROM sales_ticket_items WHERE ticket_id = ?1",
                params![receipt.ticket_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(line_disc, 5_000);
        let outbox_payload: String = conn
            .query_row(
                "SELECT payload_json FROM sync_outbox WHERE event_type = 'sale.insert' AND json_extract(payload_json, '$.entityId') = ?1 LIMIT 1",
                params![receipt.ticket_id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(outbox_payload.contains("\"discountAuthorizedBy\":\"Gerente\""));
    }

    // ESC/POS receipt includes "Descuento" line
    let jobs = state.mock_printer.recorded_jobs();
    assert!(!jobs.is_empty());
    let text = String::from_utf8_lossy(&jobs[0]);
    assert!(text.contains("Descuento"), "receipt missing Descuento line: {text}");

    // Admin session can apply discount without PIN
    install_local_session(&state, pos_core::accounts::GRANTS, 1, "");
    let admin_sale = create_sale_headless(&state, make_input(None)).unwrap();
    let admin_disc: i64 = state
        .conn()
        .unwrap()
        .query_row(
            "SELECT discount_cents FROM sales_tickets WHERE id = ?1",
            params![admin_sale.ticket_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(admin_disc, 5_000);
    assert_eq!(admin_sale.total_cents, 45_000);
}

#[test]
fn test_product_delete_info_and_soft_delete_guards() {
    let state = AppState::open_in_memory().unwrap();
    let prod_id = seed_product(&state, "DEL-01", "Blusa Borrar", 25_000, 5);
    let client =
        create_client_headless(&state, "Cliente Del".into(), Some("5511002200".into()), None)
            .unwrap();

    // Create a sale and backdate both movement and sale
    let sale = create_sale_headless(
        &state,
        CreateSaleInput {
            items: vec![SaleItemInput {
                product_id: prod_id.clone(),
                qty: 1,
                unit_price_cents: 25_000,
                discount_cents: 0,
            }],
            payments: vec![PaymentInput {
                method: "cash".into(),
                amount_cents: 25_000,
                reference: None,
                tendered_cents: Some(25_000),
            }],
            cashier_name: "Ana".into(),
            print_receipt: Some(false),
            discount_auth_pin: None,
        },
    )
    .unwrap();

    let layaway = open_layaway_headless(
        &state,
        OpenLayawayInput {
            client_id: client.id,
            items: vec![SaleItemInput {
                product_id: prod_id.clone(),
                qty: 1,
                unit_price_cents: 25_000,
                discount_cents: 0,
            }],
            deposit_cents: 5_000,
            payment_method: "cash".into(),
            reference: None,
            cashier_name: "Ana".into(),
            payments: None,
        },
    )
    .unwrap();

    let latest_ts = "2026-07-01T15:30:00Z";
    {
        let conn = state.conn().unwrap();
        conn.execute(
            "UPDATE inventory_movements SET created_at = '2026-06-01T08:00:00Z' WHERE product_id = ?1",
            params![prod_id],
        )
        .unwrap();
        conn.execute(
            "UPDATE sales_tickets SET sold_at = '2026-06-15T10:00:00Z' WHERE id = ?1",
            params![sale.ticket_id],
        )
        .unwrap();
        conn.execute(
            "UPDATE layaways SET opened_at = '2026-06-20T09:00:00Z' WHERE id = ?1",
            params![layaway.id],
        )
        .unwrap();
        conn.execute(
            "UPDATE layaway_payments SET paid_at = ?1 WHERE layaway_id = ?2",
            params![latest_ts, layaway.id],
        )
        .unwrap();
    }

    let info = get_product_delete_info_headless(&state, prod_id.clone()).unwrap();
    assert_eq!(info.last_transaction_at.as_deref(), Some(latest_ts));
    assert_eq!(info.open_layaway_count, 1);

    // Blocked while open layaway exists
    assert!(soft_delete_product_headless(&state, prod_id.clone()).is_err());

    // Close the layaway and retry
    state
        .conn()
        .unwrap()
        .execute(
            "UPDATE layaways SET status = 'cancelled' WHERE id = ?1",
            params![layaway.id],
        )
        .unwrap();
    let info_after = get_product_delete_info_headless(&state, prod_id.clone()).unwrap();
    assert_eq!(info_after.open_layaway_count, 0);

    soft_delete_product_headless(&state, prod_id.clone()).unwrap();
    {
        let conn = state.conn().unwrap();
        let active: i64 = conn
            .query_row(
                "SELECT is_active FROM products WHERE id = ?1",
                params![prod_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(active, 0);
        let outbox_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sync_outbox WHERE event_type = 'product.upsert' AND json_extract(payload_json, '$.entityId') = ?1",
                params![prod_id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(outbox_count >= 1);
    }

    // Inactive product rejected in sales and layaways
    assert!(create_sale_headless(
        &state,
        CreateSaleInput {
            items: vec![SaleItemInput {
                product_id: prod_id.clone(),
                qty: 1,
                unit_price_cents: 25_000,
                discount_cents: 0,
            }],
            payments: vec![PaymentInput {
                method: "cash".into(),
                amount_cents: 25_000,
                reference: None,
                tendered_cents: Some(25_000),
            }],
            cashier_name: "Ana".into(),
            print_receipt: Some(false),
            discount_auth_pin: None,
        },
    )
    .is_err());
    let client2 =
        create_client_headless(&state, "Cliente Del 2".into(), Some("5511002201".into()), None)
            .unwrap();
    assert!(open_layaway_headless(
        &state,
        OpenLayawayInput {
            client_id: client2.id,
            items: vec![SaleItemInput {
                product_id: prod_id,
                qty: 1,
                unit_price_cents: 25_000,
                discount_cents: 0,
            }],
            deposit_cents: 5_000,
            payment_method: "cash".into(),
            reference: None,
            cashier_name: "Ana".into(),
            payments: None,
        },
    )
    .is_err());
}

#[test]
fn test_next_shift_float_carryover_into_expected_drawer() {
    let state = AppState::open_in_memory().unwrap();
    let prod_id = seed_product(&state, "FLT-01", "Camisa Fondo", 30_000, 10);
    let source_corte_id = Uuid::new_v4().to_string();

    record_next_shift_float_headless(
        &state,
        source_corte_id.clone(),
        "2026-06-09".to_string(),
        50_000,
    )
    .unwrap();

    // Same day should NOT carry over its own closing float
    let same_day = get_corte_summary_headless(&state, Some("2026-06-09".to_string())).unwrap();
    assert_eq!(same_day.opening_cash_cents, 0);
    assert_eq!(same_day.expected_drawer_cents, 0);

    // Next day carries over 50_000 into opening & expected drawer without altering sales totals
    let next_day_empty =
        get_corte_summary_headless(&state, Some("2026-06-10".to_string())).unwrap();
    assert_eq!(next_day_empty.opening_cash_cents, 50_000);
    assert_eq!(next_day_empty.sales_total_cents, 0);
    assert_eq!(next_day_empty.expected_drawer_cents, 50_000);

    // Add a 30_000 cash sale on 2026-06-10
    {
        let conn = state.conn().unwrap();
        conn.execute(
            "INSERT INTO sales_tickets (id, store_id, ticket_number, subtotal_cents, discount_cents, total_cents, status, is_readonly_archive, sold_at, created_at)
             VALUES ('sale-flt-1', ?1, 'TK-FLT-1', 30000, 0, 30000, 'completed', 0, '2026-06-10T18:00:00Z', '2026-06-10T18:00:00Z')",
            params![DEFAULT_STORE_ID],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sales_ticket_items (id, ticket_id, product_id, barcode_snapshot, product_name_snapshot, quantity, unit_price_cents, discount_cents, line_total_cents)
             VALUES ('sti-flt-1', 'sale-flt-1', ?1, '750FLT-01', 'Camisa Fondo', 1, 30000, 0, 30000)",
            params![prod_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sales_mixed_payments (id, ticket_id, payment_method, amount_cents, tendered_cents, change_cents)
             VALUES ('smp-flt-1', 'sale-flt-1', 'cash', 30000, 30000, 0)",
            [],
        )
        .unwrap();
    }

    let next_day_with_sale =
        get_corte_summary_headless(&state, Some("2026-06-10".to_string())).unwrap();
    assert_eq!(next_day_with_sale.opening_cash_cents, 50_000);
    assert_eq!(next_day_with_sale.sales_total_cents, 30_000);
    assert_eq!(next_day_with_sale.expected_drawer_cents, 80_000);

    // Outbox event exists for store_float
    let conn = state.conn().unwrap();
    let payload: String = conn
        .query_row(
            "SELECT payload_json FROM sync_outbox WHERE event_type = 'store_float.upsert' AND json_extract(payload_json, '$.entityId') = ?1 LIMIT 1",
            params![source_corte_id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(payload.contains("\"openingCashCents\":50000"));
}

#[test]
fn test_win_spool_classify_suggest_and_sort() {
    use pos_desktop_lib::hardware::win_spool::{
        classify_printer_role, sort_local_printers, suggest_paper_width, LocalPrinterInfoDto,
    };

    assert_eq!(classify_printer_role("ZDesigner GC420t", "ZDesigner"), "label");
    assert_eq!(classify_printer_role("Etiquetas TSC TE200", "TSC"), "label");
    assert_eq!(classify_printer_role("POS-58", "Generic / Text Only"), "receipt");
    assert_eq!(classify_printer_role("EPSON TM-T20II", "EPSON"), "receipt");
    assert_eq!(classify_printer_role("XP-80C", "Xprinter"), "receipt");
    assert_eq!(classify_printer_role("Microsoft Print to PDF", "PDF"), "other");

    assert_eq!(suggest_paper_width("POS-58", "Generic"), Some("mm58"));
    assert_eq!(suggest_paper_width("Receipt", "XP-80C"), Some("mm80"));
    assert_eq!(suggest_paper_width("ZDesigner GC420t", "ZDesigner"), None);

    let mut list = vec![
        LocalPrinterInfoDto {
            name: "PDF".into(),
            port_name: "PORTPROMPT:".into(),
            driver_name: "PDF".into(),
            is_default: false,
            suggested_role: "other".into(),
            suggested_paper_width: None,
        },
        LocalPrinterInfoDto {
            name: "Zebra".into(),
            port_name: "USB002".into(),
            driver_name: "ZDesigner".into(),
            is_default: false,
            suggested_role: "label".into(),
            suggested_paper_width: None,
        },
        LocalPrinterInfoDto {
            name: "XP-80".into(),
            port_name: "USB003".into(),
            driver_name: "Xprinter".into(),
            is_default: false,
            suggested_role: "receipt".into(),
            suggested_paper_width: Some("mm80".into()),
        },
        LocalPrinterInfoDto {
            name: "xp-58".into(),
            port_name: "USB004".into(),
            driver_name: "Xprinter".into(),
            is_default: false,
            suggested_role: "receipt".into(),
            suggested_paper_width: Some("mm58".into()),
        },
        LocalPrinterInfoDto {
            name: "Default PDF".into(),
            port_name: "PORTPROMPT:".into(),
            driver_name: "PDF".into(),
            is_default: true,
            suggested_role: "other".into(),
            suggested_paper_width: None,
        },
    ];
    sort_local_printers(&mut list);
    let names: Vec<&str> = list.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["Default PDF", "xp-58", "XP-80", "Zebra", "PDF"]);

    let json = serde_json::to_value(&list[2]).unwrap();
    assert_eq!(json["portName"], "USB003");
    assert_eq!(json["driverName"], "Xprinter");
    assert_eq!(json["isDefault"], false);
    assert_eq!(json["suggestedRole"], "receipt");
    assert_eq!(json["suggestedPaperWidth"], "mm80");
}

#[test]
fn test_update_printer_config_paper_width_and_columns_validation() {
    let state = AppState::open_in_memory().unwrap();

    // Persist mm58 + 32 cols
    let s1 = update_printer_config_headless(
        &state,
        "POS-58".into(),
        None,
        true,
        Some("mm58".into()),
        Some(32),
    )
    .unwrap();
    assert_eq!(s1.paper_width, "mm58");
    assert_eq!(s1.columns_override, Some(32));

    // None paper_width keeps existing; None columns_override clears
    let s2 = update_printer_config_headless(&state, "POS-58".into(), None, false, None, None)
        .unwrap();
    assert_eq!(s2.paper_width, "mm58");
    assert_eq!(s2.columns_override, None);

    let cfg = load_printer_config(&state.conn().unwrap()).unwrap();
    assert_eq!(cfg.receipt.paper_width, PaperWidth::Mm58);
    assert_eq!(cfg.receipt.columns_override, None);

    // Reject invalid paper_width and out-of-range columns_override
    assert!(update_printer_config_headless(
        &state,
        "POS-58".into(),
        None,
        false,
        Some("mm72".into()),
        None,
    )
    .is_err());
    assert!(update_printer_config_headless(
        &state,
        "POS-58".into(),
        None,
        false,
        None,
        Some(23),
    )
    .is_err());
    assert!(update_printer_config_headless(
        &state,
        "POS-58".into(),
        None,
        false,
        None,
        Some(65),
    )
    .is_err());

    // Persist mm80 + 48 cols
    let s3 = update_printer_config_headless(
        &state,
        "XP-80".into(),
        None,
        true,
        Some("mm80".into()),
        Some(48),
    )
    .unwrap();
    assert_eq!(s3.paper_width, "mm80");
    assert_eq!(s3.columns_override, Some(48));
}

#[test]
fn test_build_test_receipt_bytes_58mm_and_80mm() {
    use pos_desktop_lib::hardware::PrinterConfig;

    let mut cfg58 = PrinterConfig::default();
    cfg58.receipt.paper_width = PaperWidth::Mm58;
    cfg58.receipt.columns_override = Some(32);
    let b58 = build_test_receipt_bytes(&cfg58);
    let t58 = String::from_utf8_lossy(&b58);
    assert!(b58.starts_with(&[0x1B, b'@', 0x1B, b't', EscPosEncoding::Cp850.codepage_command_arg()]));
    assert!(t58.contains("Papel: 58mm | Logo: 120x94"));
    assert!(t58.contains("Columnas: 32 | CP850"));
    assert!(t58.contains("\n12345678901234567890123456789012\n"));
    assert!(b58.ends_with(&[0x1D, 0x56, 0x42, 0x00]));

    let mut cfg80 = PrinterConfig::default();
    cfg80.receipt.paper_width = PaperWidth::Mm80;
    cfg80.receipt.columns_override = Some(48);
    cfg80.receipt.encoding = EscPosEncoding::Cp1252;
    let b80 = build_test_receipt_bytes(&cfg80);
    let t80 = String::from_utf8_lossy(&b80);
    assert!(b80.starts_with(&[0x1B, b'@', 0x1B, b't', EscPosEncoding::Cp1252.codepage_command_arg()]));
    assert!(t80.contains("Papel: 80mm | Logo: 168x131"));
    assert!(t80.contains("Columnas: 48 | CP1252"));
    assert!(t80.contains("\n123456789012345678901234567890123456789012345678\n"));
}

#[tokio::test]
async fn test_import_hardware_profile_validation_isolation_and_gates() {
    use pos_desktop_lib::commands::setup;

    let state = AppState::open_in_memory().unwrap();
    {
        let conn = state.conn().unwrap();
        set_setting(&conn, "server_url", "http://10.0.0.1:8080").unwrap();
        set_setting(&conn, "sync_token", "keep-secret-token").unwrap();
        set_setting(&conn, "active_store_name", "Tienda Original").unwrap();
    }
    let before = get_store_status_headless(&state).unwrap();
    let stage_before = setup::stage(&state.conn().unwrap()).unwrap();

    // Reject unsigned JSON with forbidden keys
    for key in ["store_id", "sync_token", "server_url", "signature"] {
        let mut payload = serde_json::json!({
            "printer_config": sample_printer_profile(),
        });
        payload[key] = serde_json::json!("forbidden");
        let err = import_hardware_profile_headless(&state, payload.to_string()).unwrap_err();
        assert!(err.contains(key), "expected error mentioning '{key}', got: {err}");
    }

    // Accept unsigned hardware-only JSON updating receipt + label printer settings
    let unsigned = serde_json::json!({
        "profile_version": 1,
        "printer_config": {
            "label_printer_name": "ZDesigner GC420t",
            "printer_name_or_port": "POS-58",
            "paper_width": "mm58",
            "columns_override": 32,
            "encoding": "cp1252",
            "drawer_kick": { "pin": 0, "t1_pulse": 25, "t2_pulse": 250, "custom_hex": null },
            "header_lines": [],
            "footer_lines": ["Gracias"],
            "include_unit_price": true,
            "full_description": true
        },
        "label_printer": {
            "labelPrinterName": "ZDesigner LP2824",
            "widthDots": 440,
            "heightDots": 240,
            "gapDots": 24,
            "xOffsetDots": 4,
            "yOffsetDots": -2,
            "rotation": 1,
            "darkness": 10
        }
    });
    let after_unsigned = import_hardware_profile_headless(&state, unsigned.to_string()).unwrap();
    assert_eq!(after_unsigned.printer_name, "POS-58");
    assert_eq!(after_unsigned.paper_width, "mm58");
    assert_eq!(after_unsigned.columns_override, Some(32));
    assert!(after_unsigned.cash_drawer_enabled);
    assert_eq!(after_unsigned.label_printer.label_printer_name, "ZDesigner LP2824");
    assert_eq!(after_unsigned.label_printer.width_dots, 440);
    assert_eq!(after_unsigned.label_printer.darkness, 10);
    assert_eq!(after_unsigned.store_id, before.store_id);
    assert_eq!(after_unsigned.store_name, "Tienda Original");
    assert_eq!(after_unsigned.role, before.role);
    assert_eq!(after_unsigned.server_url, "http://10.0.0.1:8080");
    assert_eq!(
        get_setting(&state.conn().unwrap(), "sync_token").unwrap().as_deref(),
        Some("keep-secret-token")
    );
    assert_eq!(setup::stage(&state.conn().unwrap()).unwrap(), stage_before);

    // Accept signed StoreProfile with hardware_only semantics (identity fields ignored)
    let signed = SignedStoreProfile::sign(
        StoreProfile {
            profile_version: 1,
            store_id: Uuid::new_v4(),
            store_code: "OTHER".into(),
            store_name: "Otra Tienda".into(),
            store_role: StoreRole::Satellite,
            master_api_url: "http://evil.example:9999".into(),
            printer_config: PrinterProfileConfig {
                label_printer_name: Some("TSC TE200".into()),
                printer_name_or_port: "COM4".into(),
                paper_width: PaperWidth::Mm80,
                columns_override: Some(46),
                encoding: EscPosEncoding::Cp850,
                drawer_kick: DrawerKickConfig::default(),
                header_lines: Vec::new(),
                footer_lines: Vec::new(),
                include_unit_price: true,
                full_description: true,
            },
            scanner_config: sample_scanner_profile(),
            issued_at: Utc::now(),
        },
        &generate_signing_keypair(),
    )
    .unwrap();
    let after_signed =
        import_hardware_profile_headless(&state, serde_json::to_string(&signed).unwrap()).unwrap();
    assert_eq!(after_signed.printer_name, "COM4");
    assert_eq!(after_signed.serial_port.as_deref(), Some("COM4"));
    assert_eq!(after_signed.paper_width, "mm80");
    assert_eq!(after_signed.columns_override, Some(46));
    assert_eq!(after_signed.label_printer.label_printer_name, "TSC TE200");
    assert_eq!(after_signed.store_id, before.store_id);
    assert_eq!(after_signed.store_name, "Tienda Original");
    assert_eq!(after_signed.role, before.role);
    assert_eq!(after_signed.server_url, "http://10.0.0.1:8080");
    assert_eq!(
        get_setting(&state.conn().unwrap(), "sync_token").unwrap().as_deref(),
        Some("keep-secret-token")
    );
    assert_eq!(setup::stage(&state.conn().unwrap()).unwrap(), stage_before);

    // Enforce "printer" grant (matches import_hardware_profile command guard)
    let auth_state = AppState::open_in_memory().unwrap();
    let (_, no_grant_nonce) = install_local_session(&auth_state, &["sales"], 1, "tok-no-printer");
    assert!(cashier::authorize(&auth_state, &no_grant_nonce, "printer").await.is_err());
    let (_, grant_nonce) = install_local_session(&auth_state, &["printer"], 1, "tok-printer");
    assert!(cashier::authorize(&auth_state, &grant_nonce, "printer").await.is_ok());

    // Enforce require_complete on non-complete setup state
    let dir = tempdir().unwrap();
    let fresh_db = dir.path().join("fresh.sqlite3");
    let fresh_state = AppState::open(&fresh_db).unwrap();
    assert_eq!(setup::stage(&fresh_state.conn().unwrap()).unwrap(), "fresh");
    assert!(setup::require_complete(&fresh_state).is_err());
}
