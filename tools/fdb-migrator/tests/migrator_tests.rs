use std::collections::HashMap;
use std::fs;
use std::path::Path;

use chrono::{DateTime, Duration, TimeZone, Utc};
use pos_core::Money;
use rusqlite::Connection;
use sqlx::postgres::PgPoolOptions;
use sqlx::Row;
use tempfile::TempDir;

use fdb_migrator::cp1252::decode_cp1252_nfc;
use fdb_migrator::dedup::{
    deduplicate_products, read_product_merges_csv, write_product_merges_csv, MergeAction,
    ProductMergeRow, StoreProductRecord,
};
use fdb_migrator::epoch::{detect_epoch, EpochSignals, SchemaEpoch};
use fdb_migrator::firebird::{
    LegacyCashMovement, LegacyCorte, LegacyDepartment, LegacyMixedPayment, LegacySalesTicket,
    LegacySalesTicketItem, StoreExtract,
};
use fdb_migrator::layaway_reconcile::{
    read_layaway_review_csv, reconcile_layaways, write_layaway_review_csv, LayawayAction,
    LayawayAgeBucket, LayawayReviewRow, LegacyAbono, LegacyCreditTicket, LegacyCreditTicketItem,
    LegacyLayawayAccount,
};
use fdb_migrator::loader::{apply_plan, apply_plan_sqlite_only, inspect_stores};

fn ts(y: i32, m: u32, d: u32, h: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, d, h, 0, 0).unwrap()
}

fn prod_rec(
    store_code: &str,
    store_rank: usize,
    barcode: &str,
    name: &str,
    dept: Option<&str>,
    price_cents: i64,
    stock_qty: i64,
    last_sold_at: Option<DateTime<Utc>>,
) -> StoreProductRecord {
    StoreProductRecord {
        legacy_id: None,
        size: None,
        color: None,
        store_code: store_code.to_string(),
        store_rank,
        barcode: barcode.to_string(),
        name: name.to_string(),
        department_name: dept.map(ToString::to_string),
        cost_cents: Money::from_cents(price_cents / 2),
        price_cents: Money::from_cents(price_cents),
        wholesale_cents: Money::from_cents(price_cents * 9 / 10),
        tracks_inventory: true,
        stock_qty: Some(stock_qty),
        min_stock: 1,
        is_active: true,
        last_sold_at,
        last_history_at: None,
        checked_at: None,
    }
}

#[test]
fn cp1252_decodes_mexican_spanish_strings_to_nfc() {
    assert_eq!(decode_cp1252_nfc(b"ni\xf1a"), "niña");
    assert_eq!(decode_cp1252_nfc(b"dama r\xedgido"), "dama rígido");
    assert_eq!(
        decode_cp1252_nfc(b"Cubrebocas M\xe9dico"),
        "Cubrebocas Médico"
    );
}

#[test]
fn epoch_detection_handles_v2_downgrade_and_v4v5_active() {
    let v2 = EpochSignals {
        overall_max_sold_at: Some(ts(2026, 12, 13, 18)),
        v4v5_max_sold_at: Some(ts(2022, 9, 18, 20)),
        v2_max_abono_at: Some(ts(2026, 12, 8, 12)),
        v4v5_max_abono_at: Some(ts(2022, 9, 17, 12)),
    };
    assert_eq!(detect_epoch(&v2), SchemaEpoch::V2xActive);

    let v4 = EpochSignals {
        overall_max_sold_at: Some(ts(2026, 12, 13, 18)),
        v4v5_max_sold_at: Some(ts(2026, 12, 13, 18)),
        v2_max_abono_at: None,
        v4v5_max_abono_at: Some(ts(2026, 12, 13, 18)),
    };
    assert_eq!(detect_epoch(&v4), SchemaEpoch::V4V5Active);
}

#[test]
fn dedup_winner_and_product_merges_csv_override() {
    let now = ts(2026, 12, 13, 12);
    let records = vec![
        prod_rec("master", 0, "7501001", "Zapatilla niña", Some("Calzado"), 15000, 10, Some(ts(2026, 12, 1, 10))),
        prod_rec("store2", 1, "7501001", "Zapatilla niña", Some("Calzado"), 18000, 5, Some(ts(2026, 12, 10, 10))),
        prod_rec("master", 0, "10001", "Cubrebocas Médico", Some("Salud"), 2500, 20, Some(ts(2026, 12, 5, 10))),
        prod_rec("store2", 1, "90001", "Cubrebocas Medico", Some("Salud"), 2600, 7, None),
    ];

    let initial = deduplicate_products(&records, None, now);
    assert_eq!(initial.canonical_products.len(), 3);
    let zapatilla = initial
        .canonical_products
        .iter()
        .find(|p| p.barcode == "7501001")
        .unwrap();
    assert_eq!(zapatilla.winner_store_code, "store2");
    assert_eq!(zapatilla.price_cents, Money::from_cents(18000));

    let dir = TempDir::new().unwrap();
    let csv_path = dir.path().join("product-merges.csv");
    write_product_merges_csv(&csv_path, &initial.merge_manifest_rows).unwrap();

    // Flip fuzzy_name row from KEEP_SEPARATE -> MERGE
    let mut rdr = csv::Reader::from_path(&csv_path).unwrap();
    let mut rows: Vec<ProductMergeRow> = rdr.deserialize().map(|r| r.unwrap()).collect();
    for row in &mut rows {
        if row.match_kind == "fuzzy_name" {
            row.action = "MERGE".to_string();
        }
    }
    write_product_merges_csv(&csv_path, &rows).unwrap();

    let overrides = read_product_merges_csv(&csv_path).unwrap();
    let applied = deduplicate_products(&records, Some(&overrides), now);
    assert_eq!(applied.canonical_products.len(), 2);
    let merged = applied
        .canonical_products
        .iter()
        .find(|p| p.barcode == "10001" || p.barcode == "90001")
        .unwrap();
    assert_eq!(merged.stock_by_store.get("master"), Some(&20));
    assert_eq!(merged.stock_by_store.get("store2"), Some(&7));
}

#[test]
fn layaway_reconcile_and_csv_override() {
    let now = ts(2026, 12, 13, 12);
    let mk = |id: i64, bal: f64, days: Option<i64>| LegacyLayawayAccount {
        store_code: "master".to_string(),
        legacy_client_id: id,
        full_name: format!("Cliente {id}"),
        phone: None,
        address: None,
        notes: None,
        authoritative_balance_raw: bal,
        open_credit_tickets: days
            .map(|d| {
                vec![LegacyCreditTicket {
                    ticket_id: id * 10,
                    folio: format!("F-{id}"),
                    sold_at: now - Duration::days(d),
                    credit_amount_cents: Money::from_f64(bal),
                    items: vec![],
                }]
            })
            .unwrap_or_default(),
        abonos: vec![],
    };

    let accounts = vec![mk(1, 0.002, Some(5)), mk(2, 150.0, Some(20)), mk(3, 400.0, Some(500))];
    let out = reconcile_layaways(&accounts, now, None);
    assert_eq!(out.summary.pruned_zero_balance, 1);
    assert_eq!(out.summary.active_positive_balance, 2);
    assert_eq!(out.active_layaways[1].age_bucket, LayawayAgeBucket::Gt365d);
    assert_eq!(out.active_layaways[1].action, LayawayAction::WriteOff);

    let dir = TempDir::new().unwrap();
    let csv_path = dir.path().join("layaway-review.csv");
    write_layaway_review_csv(&csv_path, &out.review_rows).unwrap();

    let mut rdr = csv::Reader::from_path(&csv_path).unwrap();
    let mut rows: Vec<LayawayReviewRow> = rdr.deserialize().map(|r| r.unwrap()).collect();
    for r in &mut rows {
        if r.legacy_client_id == 3 {
            r.action = "IMPORT".to_string();
        }
    }
    write_layaway_review_csv(&csv_path, &rows).unwrap();

    let overrides = read_layaway_review_csv(&csv_path).unwrap();
    let re = reconcile_layaways(&accounts, now, Some(&overrides));
    assert_eq!(re.active_layaways[1].action, LayawayAction::Import);
}

fn write_json_fixture(path: &Path, extract: &StoreExtract) {
    let raw = serde_json::to_string_pretty(extract).unwrap();
    fs::write(path, raw).unwrap();
}

#[tokio::test]
async fn inspect_and_apply_creates_stubs_loads_postgres_and_exports_three_sqlite_dbs() {
    let tmp = TempDir::new().unwrap();
    let fixtures_dir = tmp.path().join("fixtures");
    let plan_dir = tmp.path().join("plan");
    let sqlite_dir = tmp.path().join("sqlite");
    fs::create_dir_all(&fixtures_dir).unwrap();

    let now = ts(2026, 12, 13, 12);

    let master = StoreExtract {
        store_code: "master".to_string(),
        store_rank: 0,
        store_name: "Matriz".to_string(),
        epoch: SchemaEpoch::V2xActive,
        epoch_signals: EpochSignals {
            overall_max_sold_at: Some(ts(2026, 12, 10, 10)),
            v4v5_max_sold_at: Some(ts(2022, 9, 18, 10)),
            v2_max_abono_at: Some(ts(2026, 12, 8, 10)),
            v4v5_max_abono_at: None,
        },
        departments: vec![
            LegacyDepartment {
                legacy_id: 1,
                name: "Calzado".to_string(),
                is_active: true,
            },
            LegacyDepartment {
                legacy_id: 2,
                name: "Salud".to_string(),
                is_active: true,
            },
        ],
        products: vec![
            prod_rec("master", 0, "7501001", "Zapatilla niña", Some("Calzado"), 15000, 10, Some(ts(2026, 12, 1, 10))),
            prod_rec("master", 0, "10001", "Cubrebocas Médico", Some("Salud"), 2500, 20, Some(ts(2026, 12, 5, 10))),
        ],
        layaway_accounts: vec![
            LegacyLayawayAccount {
                store_code: "master".to_string(),
                legacy_client_id: 1,
                full_name: "Zero Pruned".to_string(),
                phone: None,
                address: None,
                notes: None,
                authoritative_balance_raw: 0.003,
                open_credit_tickets: vec![],
                abonos: vec![],
            },
            LegacyLayawayAccount {
                store_code: "master".to_string(),
                legacy_client_id: 2,
                full_name: "Ana García".to_string(),
                phone: Some("555-0102".to_string()),
                address: None,
                notes: None,
                authoritative_balance_raw: 100.0,
                open_credit_tickets: vec![LegacyCreditTicket {
                    ticket_id: 201,
                    folio: "201".to_string(),
                    sold_at: now - Duration::days(10),
                    credit_amount_cents: Money::from_cents(12000),
                    items: vec![LegacyCreditTicketItem {
                        barcode: "DEL-999".to_string(),
                        product_name: "Bolso dama rígido".to_string(),
                        quantity: 2,
                        unit_price_cents: Money::from_cents(6000),
                        line_total_cents: Money::from_cents(12000),
                    }],
                }],
                abonos: vec![LegacyAbono {
                    abono_id: 501,
                    amount_cents: Money::from_cents(2000),
                    paid_at: now - Duration::days(3),
                    reference: Some("cash".to_string()),
                }],
            },
            LegacyLayawayAccount {
                store_code: "master".to_string(),
                legacy_client_id: 3,
                full_name: "Viejo WriteOff".to_string(),
                phone: None,
                address: None,
                notes: None,
                authoritative_balance_raw: 250.0,
                open_credit_tickets: vec![LegacyCreditTicket {
                    ticket_id: 301,
                    folio: "301".to_string(),
                    sold_at: now - Duration::days(450),
                    credit_amount_cents: Money::from_cents(25000),
                    items: vec![],
                }],
                abonos: vec![],
            },
        ],
        sales_tickets: vec![LegacySalesTicket {
            legacy_ticket_id: 100,
            ticket_number: "100-100".to_string(),
            subtotal_cents: Money::from_cents(3000),
            discount_cents: Money::ZERO,
            total_cents: Money::from_cents(3000),
            status: "completed".to_string(),
            sold_at: ts(2026, 12, 9, 14),
            items: vec![LegacySalesTicketItem {
                barcode: "DEL-888".to_string(),
                product_name: "Artículo Histórico".to_string(),
                quantity: 1,
                unit_price_cents: Money::from_cents(3000),
                discount_cents: Money::ZERO,
                line_total_cents: Money::from_cents(3000),
                used_wholesale: false,
            }],
            returned_items: vec![],
            payments: vec![LegacyMixedPayment {
                payment_method: "cash".to_string(),
                amount_cents: Money::from_cents(3000),
                tendered_cents: Money::from_cents(5000),
                change_cents: Money::from_cents(2000),
                reference: None,
            }],
        }],
        cortes: vec![LegacyCorte {
            legacy_corte_id: 1,
            opened_at: ts(2026, 12, 9, 8),
            closed_at: Some(ts(2026, 12, 9, 20)),
            opening_cash_cents: Money::from_cents(50000),
            cash_sales_cents: Money::from_cents(3000),
            card_sales_cents: Money::ZERO,
            other_sales_cents: Money::ZERO,
            layaway_payments_cents: Money::ZERO,
            cash_in_cents: Money::from_cents(10000),
            cash_out_cents: Money::ZERO,
            expected_cash_cents: Money::from_cents(63000),
            counted_cash_cents: Money::from_cents(63000),
            difference_cents: Money::ZERO,
            notes: Some("Corte histórico".to_string()),
        }],
        cash_movements: vec![LegacyCashMovement {
            legacy_movement_id: 1,
            legacy_corte_id: Some(1),
            movement_type: "in".to_string(),
            amount_cents: Money::from_cents(10000),
            reason: "Fondo extra".to_string(),
            created_at: ts(2026, 12, 9, 9),
        }],
        returned_abonos: vec![],
    };

    let store2 = StoreExtract {
        store_code: "store2".to_string(),
        store_rank: 1,
        store_name: "Sucursal 2".to_string(),
        epoch: SchemaEpoch::V4V5Active,
        epoch_signals: EpochSignals::default(),
        departments: vec![],
        products: vec![
            prod_rec("store2", 1, "7501001", "Zapatilla niña", Some("Calzado"), 18000, 5, Some(ts(2026, 12, 10, 10))),
            prod_rec("store2", 1, "90001", "Cubrebocas Medico", Some("Salud"), 2600, 7, None),
        ],
        layaway_accounts: vec![LegacyLayawayAccount {
            store_code: "store2".to_string(),
            legacy_client_id: 10,
            full_name: "Luis Sin Ticket".to_string(),
            phone: None,
            address: None,
            notes: None,
            authoritative_balance_raw: 50.0,
            open_credit_tickets: vec![],
            abonos: vec![],
        }],
        sales_tickets: vec![],
        cortes: vec![],
        cash_movements: vec![],
        returned_abonos: vec![],
    };

    let store3 = StoreExtract {
        store_code: "store3".to_string(),
        store_rank: 2,
        store_name: "Sucursal 3".to_string(),
        epoch: SchemaEpoch::V2xActive,
        epoch_signals: EpochSignals::default(),
        departments: vec![],
        products: vec![prod_rec(
            "store3",
            2,
            "7503001",
            "Cinturón Piel",
            Some("Calzado"),
            9000,
            3,
            None,
        )],
        layaway_accounts: vec![],
        sales_tickets: vec![LegacySalesTicket {
            legacy_ticket_id: 77,
            ticket_number: "S3-77".to_string(),
            subtotal_cents: Money::from_cents(18000),
            discount_cents: Money::ZERO,
            total_cents: Money::from_cents(18000),
            status: "completed".to_string(),
            sold_at: ts(2026, 12, 11, 15),
            items: vec![LegacySalesTicketItem {
                barcode: "7501001".to_string(),
                product_name: "Zapatilla niña".to_string(),
                quantity: 1,
                unit_price_cents: Money::from_cents(18000),
                discount_cents: Money::ZERO,
                line_total_cents: Money::from_cents(18000),
                used_wholesale: false,
            }],
            returned_items: vec![],
            payments: vec![LegacyMixedPayment {
                payment_method: "card".to_string(),
                amount_cents: Money::from_cents(18000),
                tendered_cents: Money::from_cents(18000),
                change_cents: Money::ZERO,
                reference: Some("AUTH-123".to_string()),
            }],
        }],
        cortes: vec![],
        cash_movements: vec![],
        returned_abonos: vec![],
    };

    let master_json = fixtures_dir.join("master.json");
    let store2_json = fixtures_dir.join("store2.json");
    let store3_json = fixtures_dir.join("store3.json");
    write_json_fixture(&master_json, &master);
    write_json_fixture(&store2_json, &store2);
    write_json_fixture(&store3_json, &store3);

    let inspect_res = inspect_stores(
        &[
            ("master".to_string(), master_json),
            ("store2".to_string(), store2_json),
            ("store3".to_string(), store3_json),
        ],
        &plan_dir,
    )
    .unwrap();
    assert_eq!(inspect_res.audit_summary.stores.len(), 3);
    assert_eq!(inspect_res.audit_summary.canonical_product_count, 4);
    assert_eq!(
        inspect_res
            .audit_summary
            .overall_layaway_summary
            .pruned_zero_balance,
        1
    );

    // Override fuzzy_name in product-merges.csv -> MERGE
    let merges_csv = plan_dir.join("product-merges.csv");
    let mut rdr = csv::Reader::from_path(&merges_csv).unwrap();
    let mut merge_rows: Vec<ProductMergeRow> = rdr.deserialize().map(|r| r.unwrap()).collect();
    for r in &mut merge_rows {
        if r.match_kind == "fuzzy_name" {
            r.action = "MERGE".to_string();
        }
    }
    write_product_merges_csv(&merges_csv, &merge_rows).unwrap();

    let admin_url = std::env::var("TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://postgres@127.0.0.1:55432/postgres".to_string());
    let admin_pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&admin_url)
        .await
        .expect("connect to test postgres cluster");
    let db_name = format!("pos_migrator_{}", uuid::Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin_pool)
        .await
        .unwrap();
    let (base, _) = admin_url.rsplit_once('/').unwrap();
    let test_pg_url = format!("{base}/{db_name}");
    let server_url = "https://master.tailnet.ts.net:8443";
    let apply_res = apply_plan(&plan_dir, &test_pg_url, &sqlite_dir, server_url)
        .await
        .unwrap();
    assert_eq!(apply_res.stores_loaded, 3);
    assert_eq!(apply_res.stub_products_created, 2);
    assert_eq!(apply_res.products_loaded, 5); // 3 canonical (after fuzzy merge) + 2 stubs
    assert_eq!(apply_res.layaways_imported, 2);
    assert_eq!(apply_res.layaways_written_off, 1);
    assert_eq!(apply_res.sales_tickets_loaded, 2);
    assert_eq!(apply_res.cortes_loaded, 1);
    assert_eq!(apply_res.cash_movements_loaded, 1);
    assert_eq!(apply_res.sqlite_files.len(), 3);

    // Verify PostgreSQL state
    let pg = PgPoolOptions::new()
        .max_connections(2)
        .connect(&test_pg_url)
        .await
        .unwrap();

    let winner_price: i64 = sqlx::query("SELECT price_cents FROM products WHERE barcode = '7501001'")
        .fetch_one(&pg)
        .await
        .unwrap()
        .get("price_cents");
    assert_eq!(winner_price, 18000);

    let stub_rows = sqlx::query(
        "SELECT barcode, is_active, tracks_inventory FROM products WHERE barcode IN ('DEL-999', 'DEL-888') ORDER BY barcode",
    )
    .fetch_all(&pg)
    .await
    .unwrap();
    assert_eq!(stub_rows.len(), 2);
    for row in stub_rows {
        assert!(!row.get::<bool, _>("is_active"));
        assert!(!row.get::<bool, _>("tracks_inventory"));
    }

    let inv_reasons = sqlx::query("SELECT DISTINCT reason FROM inventory_movements")
        .fetch_all(&pg)
        .await
        .unwrap();
    assert_eq!(inv_reasons.len(), 1);
    assert_eq!(inv_reasons[0].get::<String, _>("reason"), "master_adjustment");

    let layaway_flags = sqlx::query(
        "SELECT stock_already_deducted, is_readonly_archive FROM layaways",
    )
    .fetch_all(&pg)
    .await
    .unwrap();
    assert_eq!(layaway_flags.len(), 2);
    for row in layaway_flags {
        assert!(row.get::<bool, _>("stock_already_deducted"));
        assert!(row.get::<bool, _>("is_readonly_archive"));
    }

    let ticket_ro: bool = sqlx::query("SELECT BOOL_AND(is_readonly_archive) AS all_ro FROM sales_tickets")
        .fetch_one(&pg)
        .await
        .unwrap()
        .get("all_ro");
    assert!(ticket_ro);

    let corte_ro: bool = sqlx::query("SELECT BOOL_AND(is_readonly_archive) AS all_ro FROM cortes")
        .fetch_one(&pg)
        .await
        .unwrap()
        .get("all_ro");
    assert!(corte_ro);
    pg.close().await;
    sqlx::query(&format!("DROP DATABASE {db_name}"))
        .execute(&admin_pool)
        .await
        .unwrap();
    admin_pool.close().await;

    // Verify all 3 SQLite DBs
    for (code, expected_inv_rows) in [("master", 2_i64), ("store2", 2_i64), ("store3", 1_i64)] {
        let db_path = sqlite_dir.join(format!("pos-{code}.db"));
        assert!(db_path.exists(), "missing {}", db_path.display());
        let conn = Connection::open(&db_path).unwrap();

        let store_id: String = conn
            .query_row(
                "SELECT id FROM stores WHERE code = ?1",
                rusqlite::params![code],
                |r| r.get(0),
            )
            .unwrap();
        let sync_state_key = format!("last_pulled_seq:{store_id}");
        let seq: String = conn
            .query_row(
                "SELECT value FROM sync_state WHERE key = ?1",
                rusqlite::params![sync_state_key],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(seq, "0");

        let cred_path = sqlite_dir.join(format!("store-credentials-{code}.json"));
        assert!(cred_path.exists(), "missing {}", cred_path.display());
        let cred_json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&cred_path).unwrap()).unwrap();
        assert_eq!(cred_json["store_id"], store_id);
        assert_eq!(cred_json["store_code"], code);
        assert_eq!(cred_json["master_api_url"], server_url);
        assert_eq!(cred_json["bearer_token"].as_str().unwrap().len(), 64);

        let prod_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM products", [], |r| r.get(0))
            .unwrap();
        assert_eq!(prod_count, 5);

        let inv_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM store_inventory", [], |r| r.get(0))
            .unwrap();
        // Phase 2a exports all 3 stores' store_inventory rows (2 + 2 + 1 = 5 total).
        assert_eq!(inv_count, 5);
        let local_inv_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM store_inventory WHERE store_id = ?1",
                rusqlite::params![store_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(local_inv_count, expected_inv_rows);

        let ro_tickets: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sales_tickets WHERE is_readonly_archive = 0",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(ro_tickets, 0);

        let bad_layaways: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM layaways WHERE stock_already_deducted = 0 OR is_readonly_archive = 0",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(bad_layaways, 0);
    }

    let _ = HashMap::<String, MergeAction>::new();
}

#[test]
fn inspect_and_apply_sqlite_only_exports_master_db_with_app_settings() {
    let tmp = TempDir::new().unwrap();
    let fixtures_dir = tmp.path().join("fixtures");
    let plan_dir = tmp.path().join("plan");
    let sqlite_dir = tmp.path().join("sqlite");
    fs::create_dir_all(&fixtures_dir).unwrap();

    let now = ts(2026, 12, 13, 12);
    let master_name = decode_cp1252_nfc(b"Matriz Ni\xf1o");
    let client_name = decode_cp1252_nfc(b"Ana Garc\xeda");
    let product_name = decode_cp1252_nfc(b"Zapatilla ni\xf1a");

    let master = StoreExtract {
        store_code: "master".to_string(),
        store_rank: 0,
        store_name: master_name.clone(),
        epoch: SchemaEpoch::V2xActive,
        epoch_signals: EpochSignals {
            overall_max_sold_at: Some(ts(2026, 12, 10, 10)),
            v4v5_max_sold_at: None,
            v2_max_abono_at: Some(ts(2026, 12, 8, 10)),
            v4v5_max_abono_at: None,
        },
        departments: vec![LegacyDepartment {
            legacy_id: 1,
            name: "Calzado".to_string(),
            is_active: true,
        }],
        products: vec![prod_rec(
            "master",
            0,
            "7501001",
            &product_name,
            Some("Calzado"),
            15000,
            10,
            Some(ts(2026, 12, 1, 10)),
        )],
        layaway_accounts: vec![
            LegacyLayawayAccount {
                store_code: "master".to_string(),
                legacy_client_id: 1,
                full_name: "Zero Pruned".to_string(),
                phone: None,
                address: None,
                notes: None,
                authoritative_balance_raw: 0.003,
                open_credit_tickets: vec![],
                abonos: vec![],
            },
            LegacyLayawayAccount {
                store_code: "master".to_string(),
                legacy_client_id: 2,
                full_name: client_name.clone(),
                phone: Some("555-0102".to_string()),
                address: None,
                notes: None,
                authoritative_balance_raw: 100.0,
                open_credit_tickets: vec![LegacyCreditTicket {
                    ticket_id: 201,
                    folio: "201".to_string(),
                    sold_at: now - Duration::days(10),
                    credit_amount_cents: Money::from_cents(12000),
                    items: vec![LegacyCreditTicketItem {
                        barcode: "7501001".to_string(),
                        product_name: product_name.clone(),
                        quantity: 1,
                        unit_price_cents: Money::from_cents(12000),
                        line_total_cents: Money::from_cents(12000),
                    }],
                }],
                abonos: vec![LegacyAbono {
                    abono_id: 301,
                    amount_cents: Money::from_cents(2000),
                    paid_at: now - Duration::days(2),
                    reference: Some("cash".to_string()),
                }],
            },
        ],
        sales_tickets: vec![LegacySalesTicket {
            legacy_ticket_id: 501,
            ticket_number: "501-501".to_string(),
            sold_at: now - Duration::days(3),
            subtotal_cents: Money::from_cents(15000),
            discount_cents: Money::ZERO,
            total_cents: Money::from_cents(15000),
            status: "completed".to_string(),
            items: vec![LegacySalesTicketItem {
                barcode: "7501001".to_string(),
                product_name: product_name.clone(),
                quantity: 1,
                unit_price_cents: Money::from_cents(15000),
                discount_cents: Money::ZERO,
                line_total_cents: Money::from_cents(15000),
                used_wholesale: false,
            }],
            returned_items: vec![],
            payments: vec![LegacyMixedPayment {
                payment_method: "cash".to_string(),
                amount_cents: Money::from_cents(15000),
                tendered_cents: Money::from_cents(20000),
                change_cents: Money::from_cents(5000),
                reference: None,
            }],
        }],
        cortes: vec![LegacyCorte {
            legacy_corte_id: 1,
            opened_at: now - Duration::days(3),
            closed_at: Some(now - Duration::days(3) + Duration::hours(8)),
            opening_cash_cents: Money::from_cents(100000),
            cash_sales_cents: Money::from_cents(15000),
            card_sales_cents: Money::ZERO,
            other_sales_cents: Money::ZERO,
            layaway_payments_cents: Money::from_cents(2000),
            cash_in_cents: Money::ZERO,
            cash_out_cents: Money::ZERO,
            expected_cash_cents: Money::from_cents(117000),
            counted_cash_cents: Money::from_cents(117000),
            difference_cents: Money::ZERO,
            notes: Some("Cierre normal".to_string()),
        }],
        cash_movements: vec![LegacyCashMovement {
            legacy_movement_id: 10,
            legacy_corte_id: Some(1),
            movement_type: "in".to_string(),
            amount_cents: Money::from_cents(5000),
            reason: "Fondo".to_string(),
            created_at: now - Duration::days(3),
        }],
        returned_abonos: vec![],
    };

    let master_json = fixtures_dir.join("master.json");
    write_json_fixture(&master_json, &master);

    let inspect_res = inspect_stores(&[("master".to_string(), master_json)], &plan_dir).unwrap();
    assert_eq!(inspect_res.audit_summary.stores.len(), 1);
    assert_eq!(
        inspect_res
            .audit_summary
            .overall_layaway_summary
            .pruned_zero_balance,
        1
    );

    let report = apply_plan_sqlite_only(&plan_dir, &sqlite_dir).unwrap();
    assert_eq!(report.stores_loaded, 1);
    assert_eq!(report.layaways_imported, 1);
    assert_eq!(report.sales_tickets_loaded, 1);
    assert_eq!(report.cortes_loaded, 1);
    assert_eq!(report.sqlite_files.len(), 1);

    let db_path = sqlite_dir.join("pos-master.db");
    assert!(db_path.exists());

    let conn = Connection::open(&db_path).unwrap();

    let (store_id, store_name): (String, String) = conn
        .query_row(
            "SELECT id, name FROM stores WHERE code = 'master'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(store_name, master_name);

    let client_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM clients", [], |r| r.get(0))
        .unwrap();
    assert_eq!(client_count, 1);
    let stored_client_name: String = conn
        .query_row("SELECT full_name FROM clients", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stored_client_name, client_name);

    let (stock_deducted, layaway_ro): (i64, i64) = conn
        .query_row(
            "SELECT stock_already_deducted, is_readonly_archive FROM layaways",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(stock_deducted, 1);
    assert_eq!(layaway_ro, 1);

    let ticket_ro: i64 = conn
        .query_row(
            "SELECT is_readonly_archive FROM sales_tickets",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(ticket_ro, 1);

    let corte_ro: i64 = conn
        .query_row("SELECT is_readonly_archive FROM cortes", [], |r| r.get(0))
        .unwrap();
    assert_eq!(corte_ro, 1);

    let get_setting = |key: &str| -> String {
        conn.query_row(
            "SELECT value_json FROM app_settings WHERE store_id = ?1 AND key = ?2",
            rusqlite::params![store_id, key],
            |r| r.get(0),
        )
        .unwrap()
    };

    assert_eq!(
        get_setting("active_store_id"),
        serde_json::to_string(&store_id).unwrap()
    );
    assert_eq!(
        get_setting("active_store_name"),
        serde_json::to_string(&store_name).unwrap()
    );
    assert_eq!(get_setting("store_role"), "\"master\"");
    assert_eq!(get_setting("server_url"), "\"\"");
    assert_eq!(get_setting("sync_token"), "\"\"");
    let seq_key = format!("last_pulled_seq:{store_id}");
    let seq: String = conn
        .query_row(
            "SELECT value FROM sync_state WHERE key = ?1",
            rusqlite::params![seq_key],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(seq, "0");
    assert!(!sqlite_dir.join("store-credentials-master.json").exists());
}

#[test]
fn reviewed_variant_stock_and_price_decrease_survive_restart() {
    let tmp = TempDir::new().unwrap();
    let fixture = tmp.path().join("store.json");
    let plan = tmp.path().join("plan");
    let db = tmp.path().join("exports");
    let now = ts(2026, 11, 1, 12);
    let mut products = vec![
        prod_rec("shop", 0, "871", "Stone 32", Some("Moda Cargo"), 55000, 0, Some(now - Duration::days(500))),
        prod_rec("shop", 0, "8710328", "Stone 32 Cargo", Some("Moda Cargo"), 41000, 4, Some(now)),
        prod_rec("shop", 0, "009-K", "Pantalón azul marino 32", Some("Moda"), 41000, -2, Some(now)),
        prod_rec("shop", 0, "009-L", "Pantalón azul marino 32", Some("Moda"), 41000, 0, None),
        prod_rec("shop", 0, "009-M", "Pantalón azul marino 32", Some("Moda"), 41000, 0, None),
        prod_rec("shop", 0, "009-N", "Pantalón azul marino 32", Some("Moda"), 41000, 0, None),
    ];
    products[3].size = Some("34".into());
    products[4].color = Some("negro".into());
    products[5].stock_qty = None;
    let store = StoreExtract {
        store_code: "shop".into(),
        store_rank: 0,
        store_name: "Shop".into(),
        epoch: SchemaEpoch::V2xActive,
        epoch_signals: EpochSignals::default(),
        departments: vec![],
        products,
        layaway_accounts: vec![],
        sales_tickets: vec![],
        cortes: vec![],
        cash_movements: vec![],
        returned_abonos: vec![],
    };
    write_json_fixture(&fixture, &store);
    inspect_stores(&[("shop".into(), fixture.clone())],&plan).unwrap();
    apply_plan_sqlite_only(&plan,&db).unwrap();
    assert_eq!(fs::read(plan.join("product-outcomes.csv")).unwrap(), fs::read(db.join("product-outcomes.csv")).unwrap());
    let conn = Connection::open(db.join("pos-shop.db")).unwrap();
    let mut stmt = conn.prepare("SELECT barcode,size,color,price_cents,quantity FROM products p LEFT JOIN store_inventory i ON p.id=i.product_id ORDER BY barcode").unwrap();
    let rows = stmt.query_map([], |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,Option<String>>(2)?,r.get::<_,i64>(3)?,r.get::<_,Option<i64>>(4)?))).unwrap().collect::<Result<Vec<_>,_>>().unwrap();
    assert_eq!(rows,vec![
        ("009-K".into(),"32".into(),Some("azul marino".into()),41000,Some(-2)),
        ("009-L".into(),"34".into(),Some("azul marino".into()),41000,Some(0)),
        ("009-M".into(),"32".into(),Some("negro".into()),41000,Some(0)),
        ("009-N".into(),"32".into(),Some("azul marino".into()),41000,None),
        ("8710328".into(),"32".into(),Some("stone".into()),41000,Some(4)),
    ]);
    assert!(inspect_stores(&[("shop".into(),fixture.clone()),("shop".into(),fixture)], &plan).is_err());
}

#[test]
fn expanded_code_merges_same_dept_style_but_not_distinct_dept_style() {
    let now = ts(2026, 12, 13, 12);
    let mut records = vec![
        prod_rec("shop", 0, "871", "Stone 32", Some("Caballero Bombacho"), 55000, 0, Some(now - Duration::days(300))),
        prod_rec("shop", 0, "8710328", "Stone 32 Bombacho", Some("Caballero Bombacho"), 41000, 4, Some(now)),
        prod_rec("shop", 0, "872", "Stone 32", Some("Caballero"), 55000, 0, Some(now - Duration::days(300))),
        prod_rec("shop", 0, "8720328", "Stone 32", Some("Caballero Bombacho"), 41000, 4, Some(now)),
    ];
    for r in &mut records {
        r.size = Some("32".into());
    }

    let out = deduplicate_products(&records, None, now);
    let codes: Vec<&str> = out.canonical_products.iter().map(|p| p.barcode.as_str()).collect();
    assert!(codes.contains(&"8710328"));
    assert!(!codes.contains(&"871"));
    assert!(codes.contains(&"872"));
    assert!(codes.contains(&"8720328"));
}

#[test]
fn price_decrease_stays_active_and_black_vs_negro_and_sizes_stay_separate() {
    let now = ts(2026, 12, 13, 12);
    let mut records = vec![
        prod_rec("shop", 0, "A100", "Pantalon Bleach 36", Some("Dama"), 50000, 0, Some(now - Duration::days(100))),
        prod_rec("shop", 0, "A200", "Pantalon Bleach 36", Some("Dama"), 39000, 3, Some(now)),
        prod_rec("shop", 0, "B100", "Pantalon Black 32", Some("Dama"), 42000, 2, Some(now)),
        prod_rec("shop", 0, "B200", "Pantalon Negro 32", Some("Dama"), 42000, 2, Some(now)),
        prod_rec("shop", 0, "B300", "Pantalon Negro 34", Some("Dama"), 42000, 2, Some(now)),
    ];
    records[0].size = Some("36".into());
    records[1].size = Some("36".into());
    records[2].size = Some("32".into());
    records[2].color = Some("black".into());
    records[3].size = Some("32".into());
    records[3].color = Some("negro".into());
    records[4].size = Some("34".into());
    records[4].color = Some("negro".into());

    let out = deduplicate_products(&records, None, now);
    assert_eq!(out.canonical_products.len(), 5);
    assert!(out.canonical_products.iter().all(|p| p.is_active));
    let discounted = out.canonical_products.iter().find(|p| p.barcode == "A200").unwrap();
    assert_eq!(discounted.price_cents, Money::from_cents(39000));
    let old = out.canonical_products.iter().find(|p| p.barcode == "A100").unwrap();
    assert_eq!(old.price_cents, Money::from_cents(50000));
}

#[test]
fn cleanup_inventory_keeps_unknown_counts_separate_and_tracks_signed_aliases() {
    use fdb_migrator::loader::PlanSnapshot;
    let now = ts(2026, 12, 24, 12);
    let record = |code, qty, at| {
        prod_rec("store3", 2, code, "Bleach 36", Some("CABALLERO BERMUDA"), 52000, qty, Some(at))
    };
    let mut winner = record("710001", 5, now);
    winner.tracks_inventory = false;
    let alias = record("710002", -2, now - Duration::days(1));
    let mut unknown = record("710003", 0, now - Duration::days(2));
    unknown.stock_qty = None;
    let snapshot = PlanSnapshot {
        generated_at: now,
        cleanup_mode: "catalog_cleanup".into(),
        cutoff_at: None,
        stores: vec![StoreExtract {
            store_code: "store3".into(),
            store_rank: 2,
            store_name: "Carranza".into(),
            epoch: SchemaEpoch::V2xActive,
            epoch_signals: EpochSignals::default(),
            departments: vec![],
            products: vec![winner, alias, unknown],
            layaway_accounts: vec![],
            sales_tickets: vec![],
            cortes: vec![],
            cash_movements: vec![],
            returned_abonos: vec![],
        }],
    };
    let (plan, _) = fdb_migrator::cleanup::propose(&snapshot).unwrap();
    assert_eq!(plan.canonical_products.len(), 2);
    let product = |barcode: &str| {
        plan.canonical_products.iter().find(|p| p.barcode == barcode).unwrap()
    };
    assert!(product("710001").tracks_inventory);
    assert_eq!(product("710001").stock_by_store["store3"], 3);
    assert!(product("710003").stock_by_store.is_empty());
}

#[test]
fn dinventario_null_zero_and_negative_persist_accurately() {
    let tmp = TempDir::new().unwrap();
    let fixture = tmp.path().join("shop.json");
    let plan = tmp.path().join("plan");
    let db_dir = tmp.path().join("exports");

    let mut p_null = prod_rec("shop", 0, "INV-NULL", "Pantalon 32", Some("Moda"), 10000, 0, None);
    p_null.stock_qty = None;
    let p_zero = prod_rec("shop", 0, "INV-ZERO", "Pantalon 34", Some("Moda"), 10000, 0, None);
    let p_neg = prod_rec("shop", 0, "INV-NEG", "Pantalon 36", Some("Moda"), 10000, -3, None);

    let store = StoreExtract {
        store_code: "shop".into(),
        store_rank: 0,
        store_name: "Shop".into(),
        epoch: SchemaEpoch::V2xActive,
        epoch_signals: EpochSignals::default(),
        departments: vec![],
        products: vec![p_null, p_zero, p_neg],
        layaway_accounts: vec![],
        sales_tickets: vec![],
        cortes: vec![],
        cash_movements: vec![],
        returned_abonos: vec![],
    };
    write_json_fixture(&fixture, &store);
    inspect_stores(&[("shop".into(), fixture)], &plan).unwrap();
    apply_plan_sqlite_only(&plan, &db_dir).unwrap();

    let conn = Connection::open(db_dir.join("pos-shop.db")).unwrap();
    let mut stmt = conn
        .prepare("SELECT p.barcode, i.quantity FROM products p LEFT JOIN store_inventory i ON p.id = i.product_id ORDER BY p.barcode")
        .unwrap();
    let rows: Vec<(String, Option<i64>)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        rows,
        vec![
            ("INV-NEG".into(), Some(-3)),
            ("INV-NULL".into(), None),
            ("INV-ZERO".into(), Some(0)),
        ]
    );

    let outcomes = fs::read_to_string(plan.join("product-outcomes.csv")).unwrap();
    assert!(outcomes.contains("INV-NULL"));
    assert!(outcomes.contains("unresolved shop stock"));
}

#[test]
fn split_barcode_ticket_lookup_and_layaway_payoff_rules() {
    use pos_core::domain::layaway::{apply_layaway_payment, Layaway, LayawayStatus};
    use uuid::Uuid;

    let tmp = TempDir::new().unwrap();
    let fixtures = tmp.path().join("fixtures");
    let plan = tmp.path().join("plan");
    let db_dir = tmp.path().join("exports");
    fs::create_dir_all(&fixtures).unwrap();
    let now = ts(2026, 12, 13, 12);

    let mut m_prod = prod_rec("master", 0, "DUP-1", "Pantalon Negro 32", Some("Moda"), 30000, 5, Some(now));
    m_prod.size = Some("32".into());
    m_prod.color = Some("negro".into());

    let mut s_prod = prod_rec("store2", 1, "DUP-1", "Pantalon Negro 34", Some("Moda"), 32000, 2, Some(now));
    s_prod.size = Some("34".into());
    s_prod.color = Some("negro".into());

    let mk_ticket = |id: i64, num: &str, price: i64| LegacySalesTicket {
        legacy_ticket_id: id,
        ticket_number: num.into(),
        subtotal_cents: Money::from_cents(price),
        discount_cents: Money::ZERO,
        total_cents: Money::from_cents(price),
        status: "completed".into(),
        sold_at: now,
        items: vec![LegacySalesTicketItem {
            barcode: "DUP-1".into(),
            product_name: "Pantalon Negro".into(),
            quantity: 1,
            unit_price_cents: Money::from_cents(price),
            discount_cents: Money::ZERO,
            line_total_cents: Money::from_cents(price),
            used_wholesale: false,
        }],
        returned_items: vec![],
        payments: vec![LegacyMixedPayment {
            payment_method: "cash".into(),
            amount_cents: Money::from_cents(price),
            tendered_cents: Money::from_cents(price),
            change_cents: Money::ZERO,
            reference: None,
        }],
    };

    let master = StoreExtract {
        store_code: "master".into(),
        store_rank: 0,
        store_name: "Master".into(),
        epoch: SchemaEpoch::V2xActive,
        epoch_signals: EpochSignals::default(),
        departments: vec![],
        products: vec![m_prod],
        layaway_accounts: vec![],
        sales_tickets: vec![mk_ticket(1, "M-1", 30000)],
        cortes: vec![],
        cash_movements: vec![],
        returned_abonos: vec![],
    };
    let store2 = StoreExtract {
        store_code: "store2".into(),
        store_rank: 1,
        store_name: "Store2".into(),
        epoch: SchemaEpoch::V2xActive,
        epoch_signals: EpochSignals::default(),
        departments: vec![],
        products: vec![s_prod],
        layaway_accounts: vec![],
        sales_tickets: vec![mk_ticket(2, "S-1", 32000)],
        cortes: vec![],
        cash_movements: vec![],
        returned_abonos: vec![],
    };

    let m_json = fixtures.join("master.json");
    let s_json = fixtures.join("store2.json");
    write_json_fixture(&m_json, &master);
    write_json_fixture(&s_json, &store2);
    inspect_stores(&[("master".into(), m_json), ("store2".into(), s_json)], &plan).unwrap();
    apply_plan_sqlite_only(&plan, &db_dir).unwrap();

    let query_tickets = |db_file: &str| -> Vec<(String, String, i64, Option<String>)> {
        let conn = Connection::open(db_dir.join(db_file)).unwrap();
        let mut stmt = conn
            .prepare("SELECT t.ticket_number, p.barcode, t.is_readonly_archive, t.cashier_id FROM sales_tickets t JOIN sales_ticket_items i ON t.id = i.ticket_id JOIN products p ON p.id = i.product_id ORDER BY t.ticket_number")
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    let expected_tickets = vec![
        ("M-1".into(), "DUP-1".into(), 1, None),
        ("S-1".into(), "DUP-1-store2".into(), 1, None),
    ];
    assert_eq!(query_tickets("pos-master.db"), expected_tickets);
    assert_eq!(query_tickets("pos-store2.db"), expected_tickets);

    let mk_layaway = |stock_already_deducted: bool| Layaway {
        id: Uuid::new_v4(),
        store_id: Uuid::new_v4(),
        client_id: Some(Uuid::new_v4()),
        client_name_snapshot: "Cliente Prueba".into(),
        status: LayawayStatus::Open,
        total_cents: Money::from_cents(10000),
        paid_cents: Money::from_cents(4000),
        remaining_cents: Money::from_cents(6000),
        stock_already_deducted,
        opened_at: now - Duration::days(5),
        paid_at: None,
    };

    // Migrated layaway (stock_already_deducted = true)
    let migrated = mk_layaway(true);
    let partial = apply_layaway_payment(&migrated, Money::from_cents(2000), 0).unwrap();
    assert!(!partial.completed);
    assert!(!partial.deduct_stock);
    assert!(!partial.delete_client);

    let still_open = apply_layaway_payment(&migrated, Money::from_cents(6000), 1).unwrap();
    assert!(still_open.completed);
    assert!(!still_open.deduct_stock);
    assert!(!still_open.delete_client);

    let last_migrated = apply_layaway_payment(&migrated, Money::from_cents(6000), 0).unwrap();
    assert!(last_migrated.completed);
    assert_eq!(last_migrated.new_status, LayawayStatus::Paid);
    assert!(!last_migrated.deduct_stock);
    assert!(last_migrated.delete_client);

    // New layaway (stock_already_deducted = false)
    let fresh = mk_layaway(false);
    let fresh_with_other = apply_layaway_payment(&fresh, Money::from_cents(6000), 1).unwrap();
    assert!(fresh_with_other.completed);
    assert!(fresh_with_other.deduct_stock);
    assert!(!fresh_with_other.delete_client);

    let fresh_last = apply_layaway_payment(&fresh, Money::from_cents(6000), 0).unwrap();
    assert!(fresh_last.completed);
    assert!(fresh_last.deduct_stock);
    assert!(fresh_last.delete_client);
}

#[test]
fn windows_cleanup_archives_reviewed_conflicts_and_rejects_stale_review() {
    use fdb_migrator::loader::apply_plan_sqlite_only_with_cleanup;
    let tmp = TempDir::new().unwrap();
    let plan = tmp.path().join("plan");
    let db = tmp.path().join("db");
    let mut inputs = vec![];
    for (rank, (code, name, department)) in [
        ("master", "P Elefante", "- Sin Departamento -"),
        ("store2", "Bleach 36", "CABALLERO BERMUDA"),
        ("store3", "Bleach 36", "CABALLERO BERMUDA"),
    ].into_iter().enumerate() {
        let fixture = tmp.path().join(format!("{code}.json"));
        let store = StoreExtract {
            store_code: code.into(),
            store_rank: rank,
            store_name: code.into(),
            epoch: SchemaEpoch::V2xActive,
            epoch_signals: EpochSignals::default(),
            departments: vec![],
            products: vec![prod_rec(code, rank, "4582090", name, Some(department),
                                    45000, 2, Some(Utc::now()))],
            layaway_accounts: vec![],
            sales_tickets: vec![],
            cortes: vec![],
            cash_movements: vec![],
            returned_abonos: vec![],
        };
        write_json_fixture(&fixture, &store);
        inputs.push((code.to_owned(), fixture));
    }
    inspect_stores(&inputs, &plan).unwrap();
    let review = plan.join("cleanup-review.csv");
    assert_eq!(fs::read_to_string(&review).unwrap().matches("v5 deactivation").count(), 3);
    apply_plan_sqlite_only_with_cleanup(&plan, &db, true).unwrap();
    for (code, _) in inputs {
        let conn = Connection::open(db.join(format!("pos-{code}.db"))).unwrap();
        let counts: (i64, i64) = conn.query_row(
            "SELECT COUNT(*), SUM(is_active) FROM products WHERE barcode LIKE '4582090%'",
            [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(counts, (3, 0));
        let qty: i64 = conn.query_row("SELECT SUM(quantity) FROM store_inventory", [],
            |r| r.get(0)).unwrap();
        // Phase 2a exports all 3 stores' store_inventory rows (2 each = 6 total).
        assert_eq!(qty, 6);
        let local_qty: i64 = conn.query_row(
            "SELECT SUM(i.quantity) FROM store_inventory i JOIN stores s ON s.id = i.store_id WHERE s.code = ?1",
            [&code],
            |r| r.get(0),
        ).unwrap();
        assert_eq!(local_qty, 2);
    }
    fs::write(review, "stale").unwrap();
    assert!(apply_plan_sqlite_only_with_cleanup(&plan, &db, true).is_err());
}
