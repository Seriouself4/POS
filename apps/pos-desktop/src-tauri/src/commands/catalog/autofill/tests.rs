use super::*;
use pos_core::accounts::{Account, Session};
use pos_core::sync::protocol::{SyncEnvelope, SyncEvent};

fn item(size: &str, color: &str, price_cents: i64) -> ProductUpsertInput {
    ProductUpsertInput {
        id: Some(Uuid::new_v4().to_string()),
        sku: None,
        barcode: Uuid::new_v4().to_string(),
        name: format!("Bombacho {color} {size}"),
        category: "Caballero".into(),
        size: size.into(),
        color: color.into(),
        price_cents,
        cost_cents: 100,
        active: true,
        label_text: None,
        origin_type: None,
    }
}

fn sign_in(state: &AppState, grants: &[&str]) {
    let session = Session {
        account: Account {
            id: Uuid::new_v4(),
            username: "ana".into(),
            grants: grants.iter().map(|g| g.to_string()).collect(),
            enabled: true,
            version: 7,
        },
        token: "session".into(),
        event_token: "event-secret".into(),
        expires_at: Utc::now() + chrono::Duration::hours(1),
    };
    let conn = state.conn().unwrap();
    conn.execute("DELETE FROM current_actor", []).unwrap();
    conn.execute(
        "INSERT INTO current_actor(session, nonce, offline, device) VALUES(?1,'test',0,'test')",
        [serde_json::to_string(&session).unwrap()],
    )
    .unwrap();
}

fn fixture() -> (AppState, AutofillInput) {
    let state = AppState::open_in_memory().unwrap();
    {
        let conn = state.conn().unwrap();
        let store = Uuid::new_v4().to_string();
        conn.execute(
            "INSERT INTO stores(id, code, name, role, created_at, updated_at)
             VALUES (?1,'TEST','Test','master','2026-01-01','2026-01-01')",
            [&store],
        )
        .unwrap();
        crate::db::set_setting(&conn, "active_store_id", &store).unwrap();
        conn.execute(
            "INSERT INTO departments(id,name,updated_at) VALUES (?1,'Caballero','2026-01-01')",
            [Uuid::new_v4().to_string()],
        )
        .unwrap();
    }
    let mut primary = item("46", "Bleach", 60900);
    let smaller = item("44", "Bleach", 56900);
    let alternate = item("42", "Stone", 52900);
    let skipped = item("40", "Bleach", 49900);
    for row in [&primary, &smaller, &alternate, &skipped] {
        upsert_product_headless(&state, row.clone()).unwrap();
    }
    state
        .conn()
        .unwrap()
        .execute("DELETE FROM sync_outbox", [])
        .unwrap();
    sign_in(&state, &["prices"]);
    let proposal = |row: ProductUpsertInput, price_cents| PriceProposal {
        product_id: row.id.unwrap(),
        expected_name: row.name,
        expected_size: row.size,
        expected_color: row.color,
        expected_price_cents: row.price_cents,
        price_cents,
    };
    primary.price_cents += 2000;
    (
        state,
        AutofillInput {
            primary,
            expected_price_cents: 60900,
            siblings: vec![proposal(smaller, 58900), proposal(alternate, 54001)],
        },
    )
}

fn prices(state: &AppState) -> Vec<i64> {
    let conn = state.conn().unwrap();
    let mut stmt = conn
        .prepare("SELECT price_cents FROM products ORDER BY rowid")
        .unwrap();
    stmt.query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn assert_rolled_back(state: &AppState) {
    assert_eq!(prices(state), [60900, 56900, 52900, 49900]);
    let conn = state.conn().unwrap();
    let count: i64 = conn
        .query_row("SELECT count(*) FROM sync_outbox", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn legacy_missing_sku_stays_null_for_price_only_cashier() {
    let (state, input) = fixture();
    let id = input.primary.id.clone().unwrap();
    state
        .conn()
        .unwrap()
        .execute("UPDATE products SET sku = NULL WHERE id = ?1", [&id])
        .unwrap();
    apply(&state, input).unwrap();
    let conn = state.conn().unwrap();
    let saved: (Option<String>, i64) = conn
        .query_row(
            "SELECT sku, price_cents FROM products WHERE id = ?1",
            [&id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(saved, (None, 62900));
}

#[test]
fn applies_checked_rows_and_signs_each_price_change() {
    let (state, input) = fixture();
    let result = apply(&state, input).unwrap();
    assert_eq!(result.updated_count, 2);
    assert_eq!(result.product.price_cents, 62900);
    assert_eq!(prices(&state), [62900, 58900, 54001, 49900]);
    let conn = state.conn().unwrap();
    let mut stmt = conn
        .prepare("SELECT payload_json FROM sync_outbox")
        .unwrap();
    let mut changes = Vec::new();
    for row in stmt.query_map([], |r| r.get::<_, String>(0)).unwrap() {
        let payload: serde_json::Value = serde_json::from_str(&row.unwrap()).unwrap();
        let envelope: SyncEnvelope = serde_json::from_value(payload["v2"].clone()).unwrap();
        assert!(envelope
            .auth
            .as_ref()
            .unwrap()
            .verify("event-secret", &envelope));
        let SyncEvent::PriceUpdated(price) = envelope.event else {
            panic!("expected price change")
        };
        changes.push((price.old_price_cents.0, price.new_price_cents.0));
    }
    changes.sort();
    assert_eq!(changes, [(52900, 54001), (56900, 58900), (60900, 62900)]);
}

#[test]
fn decrease_skips_unchanged_prices_and_unchecked_rows() {
    let (state, mut input) = fixture();
    input.primary.price_cents = 58900;
    input.siblings[0].price_cents = 54900;
    input.siblings[1].price_cents = 52900;
    assert_eq!(apply(&state, input).unwrap().updated_count, 1);
    assert_eq!(prices(&state), [58900, 54900, 52900, 49900]);
    let conn = state.conn().unwrap();
    assert_eq!(
        conn.query_row("SELECT count(*) FROM sync_outbox", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        2
    );
}

#[test]
fn rechecks_edited_family_and_requires_both_grants() {
    let (state, mut input) = fixture();
    let id = input.primary.id.clone().unwrap();
    state
        .conn()
        .unwrap()
        .execute(
            "UPDATE products SET name='Vaquero Bleach 46' WHERE id=?1",
            [&id],
        )
        .unwrap();
    let draft = normalize_product_input(input.primary.clone()).unwrap();
    {
        let conn = state.conn().unwrap();
        assert!(preview(&conn, "", &id, None).unwrap().same_color.is_empty());
        let family = preview(&conn, "", &id, Some(&draft)).unwrap();
        assert_eq!(
            family.previous_id.as_deref(),
            Some(input.siblings[0].product_id.as_str())
        );
        assert_eq!(
            family.other_colors[0].products[0].id,
            input.siblings[1].product_id
        );
    }
    assert!(apply(&state, input.clone()).is_err());
    assert_rolled_back(&state);
    sign_in(&state, &["prices", "catalog"]);
    input.siblings.truncate(1);
    let saved = apply(&state, input).unwrap();
    assert_eq!(saved.product.name, "Bombacho Bleach 46");
    assert_eq!(prices(&state), [62900, 58900, 52900, 49900]);
    let conn = state.conn().unwrap();
    assert_eq!(conn.query_row("SELECT count(*) FROM sync_outbox WHERE event_type='product.upsert' AND auth_json IS NOT NULL", [], |r| r.get::<_,i64>(0)).unwrap(), 1);
    assert_eq!(conn.query_row("SELECT count(*) FROM sync_outbox WHERE event_type='product.price_update' AND auth_json IS NOT NULL", [], |r| r.get::<_,i64>(0)).unwrap(), 2);
}

#[test]
fn rejects_stale_prices_bad_ids_and_invalid_overrides_atomically() {
    let (state, input) = fixture();
    for case in 0..9 {
        let mut attempt = input.clone();
        match case {
            0 => attempt.expected_price_cents += 1,
            1 => attempt.siblings[1].expected_price_cents += 1,
            2 => attempt.siblings[1] = attempt.siblings[0].clone(),
            3 => attempt.siblings[1].product_id = attempt.primary.id.clone().unwrap(),
            4 => attempt.siblings[1].product_id = Uuid::new_v4().to_string(),
            5 => attempt.siblings[1].price_cents = 0,
            6 => attempt.siblings[1].price_cents = crate::commands::MAX_MONEY_CENTS + 1,
            7 => attempt.primary.active = false,
            _ => attempt.primary.name = "Vaquero Bleach 46".into(),
        }
        assert!(apply(&state, attempt).is_err(), "case {case}");
        assert_rolled_back(&state);
    }
    state
        .conn()
        .unwrap()
        .execute("UPDATE products SET is_active=0 WHERE size='42'", [])
        .unwrap();
    assert!(apply(&state, input).is_err());
    assert_rolled_back(&state);
}

#[test]
fn rejects_missing_grants_and_rolls_back_outbox_failure() {
    let (state, input) = fixture();
    for grants in [vec![], vec!["catalog"]] {
        sign_in(&state, &grants);
        assert_eq!(apply(&state, input.clone()).err().unwrap(), DENIED);
        assert_rolled_back(&state);
    }
    sign_in(&state, &["prices"]);
    state
        .conn()
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER fail_last BEFORE INSERT ON sync_outbox
         WHEN (SELECT count(*) FROM sync_outbox) = 2
         BEGIN SELECT RAISE(ABORT, 'outbox failure'); END;",
        )
        .unwrap();
    assert!(apply(&state, input)
        .err()
        .unwrap()
        .contains("outbox failure"));
    assert_rolled_back(&state);
}

#[test]
fn rejects_reclassified_rows_even_if_they_are_still_eligible() {
    for (column, replacement) in [("size", ""), ("color", ""), ("name", "Stone Bombacho 42")] {
        let (state, input) = fixture();
        let id = &input.siblings[1].product_id;
        {
            let conn = state.conn().unwrap();
            conn.execute(
                &format!("UPDATE products SET {column}=?1 WHERE id=?2"),
                params![replacement, id],
            )
            .unwrap();
            let siblings = preview(&conn, "", input.primary.id.as_ref().unwrap(), None).unwrap();
            assert!(siblings
                .other_colors
                .iter()
                .any(|group| group.products.iter().any(|p| &p.id == id)));
            if column == "size" {
                assert_eq!(siblings.inferred_sizes[id], "42");
                assert!(siblings.other_colors[0].products[0].size.is_empty());
            }
        }
        assert_eq!(apply(&state, input).err().unwrap(), STALE);
        assert_rolled_back(&state);
    }
}

#[test]
fn price_only_cashier_cannot_overwrite_concurrent_primary_metadata() {
    let (state, input) = fixture();
    let id = input.primary.id.clone().unwrap();
    state
        .conn()
        .unwrap()
        .execute("UPDATE products SET size='' WHERE id=?1", [&id])
        .unwrap();
    assert_eq!(apply(&state, input).err().unwrap(), DENIED);
    assert_rolled_back(&state);
    assert_eq!(
        state
            .conn()
            .unwrap()
            .query_row("SELECT size FROM products WHERE id=?1", [id], |r| r
                .get::<_, String>(0))
            .unwrap(),
        ""
    );
}
