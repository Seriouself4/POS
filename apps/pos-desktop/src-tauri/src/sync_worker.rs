use std::time::Duration;

use chrono::Utc;
use pos_core::catalog_normalize::default_origin_for_category;
use pos_core::sync::protocol::{
    ArchiveCatchupResponse, ArchiveLayawayDto, ArchiveTicketDto, PullEventsResponse,
    PushEventStatus, PushEventsRequest, PushEventsResponse, SyncEnvelope, SyncEvent,
    SYNC_PROTOCOL_VERSION,
};
use reqwest::StatusCode;
use rusqlite::{params, OptionalExtension};

use crate::db::{active_store_id, get_setting, set_setting, AppState, SyncResultDto};

// Local transactions use prefixed UUIDs for newly created entities, while
// imported entities and the HTTP protocol use plain UUIDs.
fn wire_id(id: &str) -> Result<uuid::Uuid, String> {
    uuid::Uuid::parse_str(id)
        .or_else(|_| {
            let suffix = id.get(id.len().saturating_sub(36)..).unwrap_or(id);
            uuid::Uuid::parse_str(suffix)
        })
        .map_err(|_| format!("Invalid sync UUID: {id}"))
}

fn snapshot_rows(
    conn: &rusqlite::Connection,
    sql: &str,
    id: &str,
) -> Result<Vec<serde_json::Value>, String> {
    use rusqlite::types::ValueRef;
    let mut statement = conn.prepare(sql).map_err(|e| e.to_string())?;
    let columns = statement
        .column_names()
        .iter()
        .map(|s| s.to_string())
        .collect::<Vec<_>>();
    let mut rows = statement.query([id]).map_err(|e| e.to_string())?;
    let mut result = Vec::new();
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let mut object = serde_json::Map::new();
        for (index, name) in columns.iter().enumerate() {
            let value = match row.get_ref(index).map_err(|e| e.to_string())? {
                ValueRef::Null => serde_json::Value::Null,
                ValueRef::Integer(n)
                    if matches!(
                        name.as_str(),
                        "is_active"
                            | "tracks_inventory"
                            | "used_wholesale"
                            | "no_receipt"
                            | "completed"
                            | "deduct_stock"
                            | "delete_client"
                            | "stock_restored"
                    ) =>
                {
                    serde_json::json!(n != 0)
                }
                ValueRef::Integer(n) => serde_json::json!(n),
                ValueRef::Text(bytes) => {
                    let string = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
                    if name.ends_with("_id") {
                        serde_json::json!(wire_id(string)?)
                    } else {
                        serde_json::json!(string)
                    }
                }
                _ => return Err(format!("Unsupported sync field: {name}")),
            };
            object.insert(name.clone(), value);
        }
        result.push(serde_json::Value::Object(object));
    }
    Ok(result)
}

fn snapshot(conn: &rusqlite::Connection, sql: &str, id: &str) -> Result<serde_json::Value, String> {
    snapshot_rows(conn, sql, id)?
        .into_iter()
        .next()
        .ok_or_else(|| format!("Missing sync record: {id}"))
}

fn sale_snapshot(conn: &rusqlite::Connection, id: &str) -> Result<serde_json::Value, String> {
    let mut data = snapshot(
        conn,
        "SELECT id AS ticket_id,store_id,ticket_number,NULL AS cashier_id,subtotal_cents,discount_cents,total_cents,sold_at FROM sales_tickets WHERE id=?1",
        id,
    )?;
    data["items"] = serde_json::json!(snapshot_rows(
        conn,
        "SELECT product_id,barcode_snapshot,product_name_snapshot,quantity,unit_price_cents,discount_cents,line_total_cents,used_wholesale FROM sales_ticket_items WHERE ticket_id=?1 ORDER BY id",
        id
    )?);
    data["payments"] = serde_json::json!(snapshot_rows(
        conn,
        "SELECT payment_method,amount_cents,tendered_cents,change_cents,reference FROM sales_mixed_payments WHERE ticket_id=?1 ORDER BY id",
        id
    )?);
    if data
        .get("discount_cents")
        .and_then(|v| v.as_i64())
        .unwrap_or(0)
        > 0
    {
        let auth_by = crate::cashier::current(conn)?
            .filter(|s| s.account.is_admin())
            .map(|s| s.account.username)
            .or_else(|| {
                get_setting(conn, "supervisor_name")
                    .ok()
                    .flatten()
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| "admin-pin".to_string());
        data["discount_authorized_by"] = serde_json::json!(auth_by);
    }
    Ok(data)
}

pub(crate) fn snapshot_event(
    conn: &rusqlite::Connection,
    entity: &str,
    operation: &str,
    id: &str,
    payload: &serde_json::Value,
) -> Result<pos_core::sync::protocol::SyncEvent, String> {
    use serde_json::json;
    let (kind, data) = match (entity, operation) {
        ("sale", _) => {
            let mut data = sale_snapshot(conn, id)?;
            if let Some(auth_by) = payload
                .get("discountAuthorizedBy")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                data["discount_authorized_by"] = json!(auth_by);
            }
            ("sale_completed", data)
        }
        ("product", "price_update") => {
            let mut data = snapshot(
                conn,
                "SELECT id AS product_id,price_cents AS old_price_cents,price_cents AS new_price_cents,wholesale_cents AS old_wholesale_cents,wholesale_cents AS new_wholesale_cents,price_updated_by_store_id AS changed_by_store_id,NULL AS changed_by_cashier_id,price_updated_at AS changed_at FROM products WHERE id=?1",
                id,
            )?;
            data["old_price_cents"] = payload["oldPriceCents"].clone();
            ("price_updated", data)
        }
        ("product", _) => (
            "product_upserted",
            snapshot(
                conn,
                "SELECT p.id AS product_id,barcode,sku,p.name,p.label_text,p.department_id,d.name AS department_name,group_id,size,color,cost_cents,price_cents,wholesale_cents,wholesale_min_qty,tracks_inventory,min_stock,price_updated_at,price_updated_by_store_id,p.is_active,p.origin_type FROM products p LEFT JOIN departments d ON d.id=p.department_id WHERE p.id=?1",
                id,
            )?,
        ),
        ("client", _) => (
            "client_upserted",
            snapshot(
                conn,
                "SELECT id AS client_id,store_id,full_name,phone,notes FROM clients WHERE id=?1",
                id,
            )?,
        ),
        ("inventory_movement", _) => (
            "inventory_adjusted",
            snapshot(
                conn,
                "SELECT store_id,product_id,delta,reason,NULL AS cashier_id FROM inventory_movements WHERE id=?1",
                id,
            )?,
        ),
        ("corte", _) => (
            "corte_closed",
            snapshot(
                conn,
                "SELECT id AS corte_id,store_id,NULL AS cashier_id,opened_at,closed_at,opening_cash_cents,cash_sales_cents,card_sales_cents,other_sales_cents,layaway_payments_cents,cash_in_cents,cash_out_cents,expected_cash_cents,counted_cash_cents,difference_cents,notes FROM cortes WHERE id=?1",
                id,
            )?,
        ),
        ("layaway", "cancel") => (
            "layaway_cancelled",
            snapshot(
                conn,
                "SELECT id AS layaway_id,store_id,COALESCE(closed_at,updated_at) AS cancelled_at,closed_reason AS reason,NULLIF(closed_by_cashier_id,'') AS cashier_id,closed_by_name AS cashier_name,closed_stock_effect AS stock_effect,CASE WHEN closed_stock_effect='restored_deducted_stock' THEN 1 ELSE 0 END AS stock_restored FROM layaways WHERE id=?1",
                id,
            )?,
        ),
        ("layaway", _) => {
            let mut data = snapshot(
                conn,
                "SELECT l.id AS layaway_id,l.store_id,l.client_id,client_name_snapshot,c.phone AS client_phone,l.client_phone_snapshot,ticket_number,total_cents,paid_cents AS initial_payment_cents,remaining_cents,NULL AS cashier_id,opened_at FROM layaways l LEFT JOIN clients c ON c.id=l.client_id WHERE l.id=?1",
                id,
            )?;
            data["items"] = json!(snapshot_rows(
                conn,
                "SELECT product_id,barcode_snapshot,product_name_snapshot,size_snapshot,color_snapshot,quantity,unit_price_cents,line_total_cents FROM layaway_items WHERE layaway_id=?1 ORDER BY id",
                id
            )?);
            let first_pay: Option<(String, Option<String>)> = conn
                .query_row(
                    "SELECT id, NULLIF(batch_id, '') FROM layaway_payments WHERE layaway_id=?1 ORDER BY paid_at ASC, id ASC LIMIT 1",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let initial_legs = match first_pay {
                Some((_, Some(batch_id))) => snapshot_rows(
                    conn,
                    "SELECT id AS payment_id,payment_method,amount_cents,tendered_cents,change_cents,reference FROM layaway_payments WHERE batch_id=?1 ORDER BY paid_at ASC, id ASC",
                    &batch_id,
                )?,
                Some((pay_id, None)) => snapshot_rows(
                    conn,
                    "SELECT id AS payment_id,payment_method,amount_cents,tendered_cents,change_cents,reference FROM layaway_payments WHERE id=?1",
                    &pay_id,
                )?,
                None => Vec::new(),
            };
            data["initial_payment"] = initial_legs
                .first()
                .map(|first| {
                    json!({
                        "payment_id": first["payment_id"],
                        "payment_method": first["payment_method"],
                        "reference": first["reference"],
                    })
                })
                .unwrap_or(serde_json::Value::Null);
            data["initial_payments"] = json!(initial_legs);
            ("layaway_opened", data)
        }
        ("layaway_payment", _) => {
            let batch_id: Option<String> = conn
                .query_row(
                    "SELECT NULLIF(batch_id, '') FROM layaway_payments WHERE id=?1",
                    [id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?
                .flatten();
            let (primary_id, legs) = match batch_id.as_deref() {
                Some(bid) => {
                    let rows = snapshot_rows(
                        conn,
                        "SELECT id AS payment_id,payment_method,amount_cents,tendered_cents,change_cents,reference FROM layaway_payments WHERE batch_id=?1 ORDER BY paid_at ASC, id ASC",
                        bid,
                    )?;
                    let first_id = conn
                        .query_row(
                            "SELECT id FROM layaway_payments WHERE batch_id=?1 ORDER BY paid_at ASC, id ASC LIMIT 1",
                            [bid],
                            |r| r.get::<_, String>(0),
                        )
                        .optional()
                        .map_err(|e| e.to_string())?
                        .unwrap_or_else(|| id.to_string());
                    (first_id, rows)
                }
                None => {
                    let rows = snapshot_rows(
                        conn,
                        "SELECT id AS payment_id,payment_method,amount_cents,tendered_cents,change_cents,reference FROM layaway_payments WHERE id=?1",
                        id,
                    )?;
                    (id.to_string(), rows)
                }
            };
            let mut data = snapshot(
                conn,
                "SELECT p.id AS payment_id,p.layaway_id,p.store_id,l.client_id,p.amount_cents,l.paid_cents AS new_paid_cents,l.remaining_cents AS new_remaining_cents,p.payment_method,p.reference,NULL AS cashier_id,p.paid_at,l.remaining_cents=0 AS completed,0 AS deduct_stock,0 AS delete_client,NULLIF(p.batch_id,'') AS batch_id FROM layaway_payments p JOIN layaways l ON l.id=p.layaway_id WHERE p.id=?1",
                &primary_id,
            )?;
            data["legs"] = json!(legs);
            ("layaway_payment_recorded", data)
        }
        ("exchange", _) => {
            let mut data = snapshot(
                conn,
                "SELECT id AS exchange_id,store_id,original_ticket_id,new_ticket_id,no_receipt,pin_authorized_by,returned_total_cents,replacement_total_cents,settlement_type,difference_cents FROM exchanges WHERE id=?1",
                id,
            )?;
            data["returned_items"] = json!(snapshot_rows(
                conn,
                "SELECT product_id,barcode_snapshot,product_name_snapshot,quantity,unit_price_cents,line_total_cents FROM exchange_returned_items WHERE exchange_id=?1 ORDER BY id",
                id
            )?);
            let replacement_id: Option<String> = conn
                .query_row(
                    "SELECT new_ticket_id FROM exchanges WHERE id=?1",
                    [id],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            let replacement = replacement_id
                .as_deref()
                .map(|id| sale_snapshot(conn, id))
                .transpose()?;
            data["replacement_items"] = replacement
                .as_ref()
                .map(|s| s["items"].clone())
                .unwrap_or(json!([]));
            data["replacement_sale"] = replacement.unwrap_or(serde_json::Value::Null);
            ("exchange_completed", data)
        }
        ("store_float", _) => {
            let store_id_str = payload
                .get("storeId")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "Missing storeId in store_float payload".to_string())?;
            let source_corte_id_str = payload
                .get("sourceCorteId")
                .and_then(|v| v.as_str())
                .unwrap_or(id);
            let source_corte_date = payload
                .get("sourceCorteDate")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "Missing sourceCorteDate in store_float payload".to_string())?;
            let opening_cash_cents = payload
                .get("openingCashCents")
                .and_then(|v| v.as_i64())
                .ok_or_else(|| "Missing openingCashCents in store_float payload".to_string())?;
            let recorded_at = payload
                .get("recordedAt")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "Missing recordedAt in store_float payload".to_string())?;
            let recorded_by = payload
                .get("recordedBy")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(wire_id)
                .transpose()?;
            (
                "next_shift_float_recorded",
                json!({
                    "store_id": wire_id(store_id_str)?,
                    "source_corte_id": wire_id(source_corte_id_str)?,
                    "source_corte_date": source_corte_date,
                    "opening_cash_cents": opening_cash_cents,
                    "recorded_at": recorded_at,
                    "recorded_by": recorded_by,
                }),
            )
        }
        _ => {
            return Err(format!(
                "Unsupported sync operation: {entity}.{operation}: {payload}"
            ));
        }
    };
    serde_json::from_value(json!({"type":kind,"data":data})).map_err(|e| e.to_string())
}

pub async fn sync_once(state: &AppState) -> Result<SyncResultDto, String> {
    sync_once_with_app(state, None).await
}

pub async fn sync_once_with_app(
    state: &AppState,
    app_handle: Option<&tauri::AppHandle>,
) -> Result<SyncResultDto, String> {
    let _gate = state.gate.lock().await;
    if crate::commands::setup::blocks_work(state)? {
        return Err("Setup in progress".into());
    }
    let _ = crate::cashier::refresh(state).await;

    let (store_id, server_url, sync_token, sync_state_key, since_seq, last_sync_at, pending_items) = {
        let conn = state.conn()?;
        let store_id = active_store_id(&conn)?;
        let server_url = get_setting(&conn, "server_url")?.unwrap_or_default();
        let sync_token = get_setting(&conn, "sync_token")?.unwrap_or_default();
        let last_sync_at = get_setting(&conn, "last_sync_at")?;
        let sync_state_key = format!("last_pulled_seq:{store_id}");
        let since_seq: i64 = conn
            .query_row(
                "SELECT value FROM sync_state WHERE key = ?1",
                params![sync_state_key],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0);

        let mut stmt = conn
            .prepare(
                "SELECT event_id, event_type, payload_json, created_at, actor_id, grant_version, auth_json
                 FROM sync_outbox
                 WHERE acked_at IS NULL AND NOT EXISTS(SELECT 1 FROM cashier_conflicts c WHERE c.event_id=sync_outbox.event_id)
                 ORDER BY seq ASC
                 LIMIT 100",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<i64>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        let mut items = Vec::new();
        for row in rows {
            if server_url.trim().is_empty() {
                break;
            }
            let (event_id, event_type, payload_str, created_at, actor_id, version, auth_json) =
                row.map_err(|e| e.to_string())?;
            let raw: serde_json::Value = serde_json::from_str(&payload_str)
                .unwrap_or(serde_json::Value::String(payload_str));
            let event = if let Some(v2) = raw.get("v2") {
                serde_json::from_value(v2.clone()).map_err(|e| e.to_string())?
            } else {
                let origin = raw
                    .get("originStoreId")
                    .or_else(|| {
                        raw.get("payload")
                            .and_then(|p| p.get("authorizedByStoreId"))
                    })
                    .or_else(|| raw.get("storeId"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(&store_id);
                let origin_role = raw
                    .get("originRole")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or(
                        if crate::db::active_store_role(&conn)?.eq_ignore_ascii_case("satellite") {
                            pos_core::domain::inventory::StoreRole::Satellite
                        } else {
                            pos_core::domain::inventory::StoreRole::Master
                        },
                    );
                let auth = auth_json
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .or_else(|| {
                        Some(pos_core::accounts::EventAuth {
                            actor_id: actor_id.and_then(|id| uuid::Uuid::parse_str(&id).ok())?,
                            version: version?,
                            token: String::new(),
                        })
                    });
                let Ok(origin_store_id) = wire_id(origin) else {
                    conn.execute("INSERT OR REPLACE INTO cashier_conflicts(event_id,reason) VALUES(?1,?2)",params![event_id,"Evento anterior sin UUID de tienda verificable. Conservado localmente para conciliación."]).map_err(|e|e.to_string())?;
                    continue;
                };
                let Ok(parsed_event_id) = wire_id(&event_id) else {
                    conn.execute("INSERT OR REPLACE INTO cashier_conflicts(event_id,reason) VALUES(?1,?2)",params![event_id,"Evento anterior sin UUID de evento verificable. Conservado localmente para conciliación."]).map_err(|e|e.to_string())?;
                    continue;
                };
                SyncEnvelope {
                    event_id: parsed_event_id,
                    origin_store_id,
                    origin_role,
                    occurred_at: created_at
                        .parse()
                        .map_err(|e: chrono::ParseError| e.to_string())?,
                    auth,
                    event: SyncEvent::UnverifiableLegacy(
                        serde_json::json!({"event_type":event_type,"payload":raw}),
                    ),
                }
            };
            if event.origin_store_id != wire_id(&store_id)? {
                conn.execute("INSERT OR REPLACE INTO cashier_conflicts(event_id,reason) VALUES (?1,?2)",params![event_id,"La tienda original del evento no coincide con la credencial actual. Conservado localmente para conciliación."]).map_err(|e|e.to_string())?;
                continue;
            }
            items.push(event);
        }
        (
            store_id,
            server_url,
            sync_token,
            sync_state_key,
            since_seq,
            last_sync_at,
            items,
        )
    };

    let base_url = server_url.trim().trim_end_matches('/');
    if base_url.is_empty() {
        let msg = "Server URL not configured (offline mode)".to_string();
        if let Ok(conn) = state.conn() {
            let _ = set_setting(&conn, "last_sync_error", &msg);
        }
        return Ok(SyncResultDto {
            pushed: 0,
            pulled: 0,
            last_sync_at,
            error: Some(msg),
        });
    }

    let mut pushed_count: i64 = 0;
    let mut push_error: Option<String> = None;
    if !pending_items.is_empty() {
        let all_ids: Vec<uuid::Uuid> = pending_items.iter().map(|i| i.event_id).collect();
        let req_body = PushEventsRequest {
            protocol_version: SYNC_PROTOCOL_VERSION,
            store_id: wire_id(&store_id)?,
            events: pending_items,
        };
        let push_url = format!("{base_url}/api/v1/sync/push");
        let mut req = state.http.post(&push_url).json(&req_body);
        if !sync_token.trim().is_empty() {
            req = req.bearer_auth(sync_token.trim());
        }
        match req.send().await {
            Ok(resp) if resp.status().is_success() => {
                let parsed: PushEventsResponse = resp.json().await.map_err(|e| e.to_string())?;
                let now = Utc::now().to_rfc3339();
                let mut conn = state.conn()?;
                let tx = conn.transaction().map_err(|e| e.to_string())?;
                let mut seen = std::collections::HashSet::new();
                let mut rejected_errors = Vec::new();
                for res in parsed.results {
                    if !all_ids.contains(&res.event_id) || !seen.insert(res.event_id) {
                        return Err("Invalid acknowledgement event ID".into());
                    }
                    let event_id = res.event_id.to_string();
                    match res.status {
                        PushEventStatus::Accepted | PushEventStatus::Duplicate => {
                            tx.execute(
                                "UPDATE sync_outbox SET acked_at=?1 WHERE event_id=?2",
                                params![now, event_id],
                            )
                            .map_err(|e| e.to_string())?;
                            pushed_count += 1;
                        }
                        PushEventStatus::Quarantined => {
                            let reason = res
                                .error
                                .unwrap_or_else(|| "Requiere conciliación.".to_string());
                            tx.execute("INSERT OR REPLACE INTO cashier_conflicts(event_id,reason) VALUES (?1,?2)",params![event_id,reason]).map_err(|e|e.to_string())?;
                            tx.execute(
                                "UPDATE sync_outbox SET acked_at=?1 WHERE event_id=?2",
                                params![now, event_id],
                            )
                            .map_err(|e| e.to_string())?;
                        }
                        PushEventStatus::Rejected => rejected_errors.push(
                            res.error
                                .unwrap_or_else(|| format!("Evento rechazado: {event_id}")),
                        ),
                    }
                }
                if seen.len() != all_ids.len() {
                    return Err("Missing acknowledgement event IDs".into());
                }
                tx.execute(
                    "UPDATE stores SET last_sync_at = ?1 WHERE id = ?2",
                    params![now, store_id],
                )
                .map_err(|e| e.to_string())?;
                tx.commit().map_err(|e| e.to_string())?;
                if !rejected_errors.is_empty() {
                    push_error = Some(rejected_errors.join("; "));
                }
            }
            Ok(resp) if resp.status() == StatusCode::UPGRADE_REQUIRED => {
                let err_msg = "Versión de sincronización desactualizada (protocolo v2 requerido)."
                    .to_string();
                if let Ok(conn) = state.conn() {
                    let _ = set_setting(&conn, "last_sync_error", &err_msg);
                }
                return Ok(SyncResultDto {
                    pushed: 0,
                    pulled: 0,
                    last_sync_at,
                    error: Some(err_msg),
                });
            }
            Ok(resp) => {
                let err_msg = format!("Sync push HTTP {}", resp.status());
                if let Ok(conn) = state.conn() {
                    let _ = set_setting(&conn, "last_sync_error", &err_msg);
                }
                return Ok(SyncResultDto {
                    pushed: 0,
                    pulled: 0,
                    last_sync_at,
                    error: Some(err_msg),
                });
            }
            Err(e) => {
                let err_msg = format!("Offline/network error during sync push: {e}");
                if let Ok(conn) = state.conn() {
                    let _ = set_setting(&conn, "last_sync_error", &err_msg);
                }
                return Ok(SyncResultDto {
                    pushed: 0,
                    pulled: 0,
                    last_sync_at,
                    error: Some(err_msg),
                });
            }
        }
    }

    let pull_url = format!(
        "{base_url}/api/v1/sync/pull?since_seq={since_seq}&limit=100&store_id={store_id}&include_local_adjustments=true"
    );
    let mut pull_req = state.http.get(&pull_url);
    if !sync_token.trim().is_empty() {
        pull_req = pull_req.bearer_auth(sync_token.trim());
    }

    let mut pulled_count: i64 = 0;
    let mut catalog_updated = false;
    match pull_req.send().await {
        Ok(resp) if resp.status().is_success() => {
            let pull_body: PullEventsResponse = resp.json().await.map_err(|e| e.to_string())?;
            let now = Utc::now().to_rfc3339();
            {
                let mut conn = state.conn()?;
                let tx = conn.transaction().map_err(|e| e.to_string())?;
                for ev in &pull_body.events {
                    let already_local: bool = tx
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM sync_outbox WHERE event_id=?1)",
                            [ev.envelope.event_id.to_string()],
                            |r| r.get(0),
                        )
                        .map_err(|e| e.to_string())?;
                    if already_local {
                        continue;
                    }
                    if apply_typed_pull(&tx, &store_id, ev)? {
                        catalog_updated = true;
                    }
                    pulled_count += 1;
                }
                tx.execute(
                    "INSERT INTO sync_state (key, value, updated_at) VALUES (?1, ?2, ?3)
                     ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at",
                    params![sync_state_key, pull_body.latest_seq.to_string(), now],
                ).map_err(|e|e.to_string())?;
                tx.execute(
                    "UPDATE stores SET last_sync_at = ?1 WHERE id = ?2",
                    params![now, store_id],
                )
                .map_err(|e| e.to_string())?;
                for freshness in &pull_body.store_freshness {
                    if let Some(ref ts) = freshness.last_sync_at {
                        tx.execute(
                            "UPDATE stores SET last_sync_at = ?1 WHERE id = ?2 AND (last_sync_at IS NULL OR ?1 >= last_sync_at)",
                            params![ts, freshness.store_id],
                        )
                        .map_err(|e| e.to_string())?;
                    }
                }
                set_setting(&tx, "last_sync_at", &now)?;
                set_setting(&tx, "last_sync_error", push_error.as_deref().unwrap_or(""))?;
                tx.commit().map_err(|e| e.to_string())?;
                state.updater.notify_reconnect();
            }
            if catalog_updated {
                if let Some(handle) = app_handle {
                    let _ = tauri::Emitter::emit(handle, "catalog:updated", ());
                }
            }
            let mut sync_error = push_error;
            for (target_store_uuid, &master_rev) in &pull_body.archive_revisions {
                let rev_key = format!("archive_rev:{target_store_uuid}");
                let local_rev: i64 = {
                    let conn = state.conn()?;
                    conn.query_row(
                        "SELECT value FROM sync_state WHERE key = ?1",
                        params![rev_key],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?
                    .and_then(|v| v.parse::<i64>().ok())
                    .unwrap_or(0)
                };
                if master_rev > local_rev {
                    if let Err(err) = catch_up_store_archive(
                        state,
                        base_url,
                        &sync_token,
                        &store_id,
                        *target_store_uuid,
                        local_rev,
                        master_rev,
                    )
                    .await
                    {
                        sync_error = Some(match sync_error {
                            Some(prev) => {
                                format!("{prev}; archive catchup {target_store_uuid}: {err}")
                            }
                            None => format!("archive catchup {target_store_uuid}: {err}"),
                        });
                    }
                }
            }
            Ok(SyncResultDto {
                pushed: pushed_count,
                pulled: pulled_count,
                last_sync_at: Some(now),
                error: sync_error,
            })
        }
        Ok(resp) => {
            let err_msg = format!("Sync pull HTTP {}", resp.status());
            if let Ok(conn) = state.conn() {
                let _ = set_setting(&conn, "last_sync_error", &err_msg);
            }
            Ok(SyncResultDto {
                pushed: pushed_count,
                pulled: 0,
                last_sync_at,
                error: Some(err_msg),
            })
        }
        Err(e) => {
            let err_msg = format!("Offline/network error during sync pull: {e}");
            if let Ok(conn) = state.conn() {
                let _ = set_setting(&conn, "last_sync_error", &err_msg);
            }
            Ok(SyncResultDto {
                pushed: pushed_count,
                pulled: 0,
                last_sync_at,
                error: Some(err_msg),
            })
        }
    }
}

fn local_product_id(conn: &rusqlite::Connection, id: uuid::Uuid) -> Result<String, String> {
    let wire = id.to_string();
    conn.query_row(
        "SELECT id FROM products WHERE id=?1 OR id=?2",
        params![wire, format!("prod-{wire}")],
        |r| r.get(0),
    )
    .optional()
    .map(|v| v.unwrap_or(wire))
    .map_err(|e| e.to_string())
}

fn ensure_store(
    conn: &rusqlite::Connection,
    id: uuid::Uuid,
    role: &str,
    now: &str,
) -> Result<(), String> {
    let id = id.to_string();
    conn.execute("INSERT OR IGNORE INTO stores (id,code,name,role,is_active,created_at,updated_at) VALUES(?1,?1,?1,?2,1,?3,?3)",params![id,role,now]).map_err(|e|e.to_string())?;
    Ok(())
}

fn stock_delta(
    conn: &rusqlite::Connection,
    store: uuid::Uuid,
    product: uuid::Uuid,
    delta: i64,
    now: &str,
) -> Result<(), String> {
    let product = local_product_id(conn, product)?;
    conn.execute("INSERT INTO store_inventory(store_id,product_id,quantity,min_stock,updated_at) VALUES (?1,?2,?3,0,?4)
        ON CONFLICT(store_id,product_id) DO UPDATE SET quantity=quantity+excluded.quantity,updated_at=excluded.updated_at",
        params![store.to_string(),product,delta,now]).map_err(|e|e.to_string())?;
    Ok(())
}

fn apply_typed_pull(
    conn: &rusqlite::Connection,
    active_store: &str,
    ev: &pos_core::sync::protocol::ServerSyncEvent,
) -> Result<bool, String> {
    let envelope = &ev.envelope;
    let now = envelope.occurred_at.to_rfc3339();
    let role = match envelope.origin_role {
        pos_core::domain::inventory::StoreRole::Master => "master",
        pos_core::domain::inventory::StoreRole::Satellite => "satellite",
    };
    ensure_store(conn, envelope.origin_store_id, role, &now)?;
    let mut catalog_changed = false;
    match &envelope.event {
        SyncEvent::DepartmentUpserted(p) => {
            let wire = p.department_id.to_string();
            let local = conn
                .query_row(
                    "SELECT id FROM departments WHERE id=?1 OR LOWER(name)=LOWER(?2) ORDER BY id=?1 DESC LIMIT 1",
                    params![wire, p.name],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(|e| e.to_string())?
                .unwrap_or(wire);
            let name_conflict: Option<String> = conn
                .query_row(
                    "SELECT id FROM departments WHERE LOWER(name)=LOWER(?1) AND id<>?2 LIMIT 1",
                    params![p.name, local],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let explicit_origin = p.origin_type.map(|o| o.as_str());
            let insert_origin = p
                .origin_type
                .unwrap_or_else(|| default_origin_for_category(&p.name))
                .as_str();
            if let Some(existing_id) = name_conflict {
                conn.execute(
                    "UPDATE departments SET updated_at=?1, deleted_at=?2, origin_type=COALESCE(?4, origin_type) WHERE id=?3",
                    params![
                        p.updated_at.to_rfc3339(),
                        p.deleted_at.map(|t| t.to_rfc3339()),
                        existing_id,
                        explicit_origin
                    ],
                )
                .map_err(|e| e.to_string())?;
            } else {
                conn.execute("INSERT INTO departments (id,name,updated_at,deleted_at,origin_type) VALUES (?1,?2,?3,?4,?5)
                    ON CONFLICT(id) DO UPDATE SET name=excluded.name,updated_at=excluded.updated_at,deleted_at=excluded.deleted_at,origin_type=COALESCE(?6, departments.origin_type)",
                    params![local,p.name,p.updated_at.to_rfc3339(),p.deleted_at.map(|t|t.to_rfc3339()),insert_origin,explicit_origin]).map_err(|e|e.to_string())?;
            }
            catalog_changed = true;
        }
        SyncEvent::ProductUpserted(p) => {
            upsert_pulled_product(conn, p, role, &now)?;
            catalog_changed = true;
        }
        SyncEvent::PriceUpdated(p) => {
            let id = local_product_id(conn, p.product_id)?;
            apply_price(
                conn,
                &id,
                p.new_price_cents.0,
                p.new_wholesale_cents.0,
                p.changed_at,
                p.changed_by_store_id,
            )?;
            catalog_changed = true;
        }
        SyncEvent::SaleCompleted(p) => {
            apply_sale(conn, p, active_store, &now)?;
        }
        SyncEvent::ExchangeCompleted(p) => {
            if let Some(sale) = &p.replacement_sale {
                apply_sale(conn, sale, active_store, &now)?;
            }
            for item in &p.returned_items {
                stock_delta(conn, p.store_id, item.product_id, item.quantity, &now)?;
            }
        }
        SyncEvent::InventoryAdjusted(p) => {
            ensure_store(conn, p.store_id, "satellite", &now)?;
            stock_delta(conn, p.store_id, p.product_id, p.delta, &now)?;
        }
        // Remote business records are kept on Master. Replicate physical quantities
        // and lightweight readonly archive rows (never overwriting local active layaways).
        SyncEvent::LayawayOpened(p) => {
            let key = format!("remote_layaway:{}", p.layaway_id);
            conn.execute("INSERT INTO sync_state(key,value,updated_at) VALUES (?1,?2,?3) ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at",
                params![key,serde_json::to_string(p).map_err(|e|e.to_string())?,now]).map_err(|e|e.to_string())?;
            if p.store_id.to_string() != active_store {
                let lay_id = p.layaway_id.to_string();
                let store_wire = p.store_id.to_string();
                let paid_at = (p.remaining_cents.0 == 0).then(|| p.opened_at.to_rfc3339());
                let status = if p.remaining_cents.0 == 0 {
                    "paid"
                } else {
                    "open"
                };
                let phone = p
                    .client_phone_snapshot
                    .as_deref()
                    .or(p.client_phone.as_deref());
                let deducted = if p.remaining_cents.0 == 0 { 1i64 } else { 0i64 };
                conn.execute(
                    "INSERT INTO layaways(id,store_id,client_id,client_name_snapshot,client_phone_snapshot,ticket_number,status,total_cents,paid_cents,remaining_cents,stock_already_deducted,cashier_id,opened_at,paid_at,is_readonly_archive,updated_at)
                     VALUES (?1,?2,NULL,?3,?4,?5,?6,?7,?8,?9,?10,NULL,?11,?12,1,?13)
                     ON CONFLICT(id) DO UPDATE SET client_name_snapshot=excluded.client_name_snapshot,client_phone_snapshot=excluded.client_phone_snapshot,ticket_number=excluded.ticket_number,status=excluded.status,total_cents=excluded.total_cents,paid_cents=excluded.paid_cents,remaining_cents=excluded.remaining_cents,stock_already_deducted=excluded.stock_already_deducted,opened_at=excluded.opened_at,paid_at=excluded.paid_at,updated_at=excluded.updated_at
                     WHERE layaways.is_readonly_archive = 1",
                    params![
                        lay_id,
                        store_wire,
                        p.client_name_snapshot,
                        phone,
                        p.ticket_number,
                        status,
                        p.total_cents.0,
                        p.initial_payment_cents.0,
                        p.remaining_cents.0,
                        deducted,
                        p.opened_at.to_rfc3339(),
                        paid_at,
                        now
                    ],
                )
                .map_err(|e| e.to_string())?;
                conn.execute(
                    "DELETE FROM layaway_items WHERE layaway_id=?1 AND EXISTS(SELECT 1 FROM layaways WHERE id=?1 AND is_readonly_archive=1)",
                    [&lay_id],
                )
                .map_err(|e| e.to_string())?;
                for (idx, item) in p.items.iter().enumerate() {
                    let product = local_product_id(conn, item.product_id)?;
                    conn.execute(
                        "INSERT INTO layaway_items(id,layaway_id,product_id,barcode_snapshot,product_name_snapshot,size_snapshot,color_snapshot,quantity,unit_price_cents,line_total_cents)
                         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                        params![
                            format!("{lay_id}:{idx}"),
                            lay_id,
                            product,
                            item.barcode_snapshot,
                            item.product_name_snapshot,
                            item.size_snapshot,
                            item.color_snapshot,
                            item.quantity,
                            item.unit_price_cents.0,
                            item.line_total_cents.0
                        ],
                    )
                    .map_err(|e| e.to_string())?;
                }
            }
            if p.remaining_cents.0 == 0 {
                for item in &p.items {
                    stock_delta(conn, p.store_id, item.product_id, -item.quantity, &now)?;
                }
            }
        }
        SyncEvent::LayawayPaymentRecorded(p) => {
            if p.store_id.to_string() != active_store {
                let is_paid = p.completed || p.new_remaining_cents.0 == 0;
                let status = if is_paid { "paid" } else { "open" };
                let paid_at = is_paid.then(|| p.paid_at.to_rfc3339());
                let deducted = if p.deduct_stock || is_paid {
                    1i64
                } else {
                    0i64
                };
                conn.execute(
                    "UPDATE layaways
                     SET status=?3,paid_cents=?4,remaining_cents=?5,stock_already_deducted=CASE WHEN ?6=1 THEN 1 ELSE stock_already_deducted END,paid_at=COALESCE(?7,paid_at),updated_at=?8
                     WHERE id=?1 AND store_id=?2 AND is_readonly_archive=1",
                    params![
                        p.layaway_id.to_string(),
                        p.store_id.to_string(),
                        status,
                        p.new_paid_cents.0,
                        p.new_remaining_cents.0,
                        deducted,
                        paid_at,
                        now
                    ],
                )
                .map_err(|e| e.to_string())?;
            }
            if p.deduct_stock {
                let key = format!("remote_layaway:{}", p.layaway_id);
                let raw: Option<String> = conn
                    .query_row("SELECT value FROM sync_state WHERE key=?1", [key], |r| {
                        r.get(0)
                    })
                    .optional()
                    .map_err(|e| e.to_string())?;
                if let Some(raw) = raw {
                    let opened: pos_core::sync::protocol::LayawayOpenedPayload =
                        serde_json::from_str(&raw).map_err(|e| e.to_string())?;
                    for item in opened.items {
                        stock_delta(conn, p.store_id, item.product_id, -item.quantity, &now)?;
                    }
                } else {
                    let mut stmt = conn
                        .prepare(
                            "SELECT product_id, quantity FROM layaway_items WHERE layaway_id=?1",
                        )
                        .map_err(|e| e.to_string())?;
                    let rows = stmt
                        .query_map([p.layaway_id.to_string()], |r| {
                            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
                        })
                        .map_err(|e| e.to_string())?;
                    for row in rows {
                        let (product_id, qty) = row.map_err(|e| e.to_string())?;
                        if let Ok(pid) = wire_id(&product_id) {
                            stock_delta(conn, p.store_id, pid, -qty, &now)?;
                        } else {
                            conn.execute(
                                "INSERT INTO store_inventory(store_id,product_id,quantity,min_stock,updated_at) VALUES (?1,?2,?3,0,?4)
                                 ON CONFLICT(store_id,product_id) DO UPDATE SET quantity=quantity+excluded.quantity,updated_at=excluded.updated_at",
                                params![p.store_id.to_string(), product_id, -qty, now],
                            )
                            .map_err(|e| e.to_string())?;
                        }
                    }
                }
            }
        }
        SyncEvent::LayawayCancelled(p) => {
            let marker_key = format!("applied_layaway_cancel:{}", envelope.event_id);
            let already_applied: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sync_state WHERE key=?1)",
                    [&marker_key],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            if !already_applied {
                let layaway_wire = p.layaway_id.to_string();
                let store_wire = p.store_id.to_string();
                let local_layaway_id: Option<String> = conn
                    .query_row(
                        "SELECT id FROM layaways WHERE (id=?1 OR id=?2) AND store_id=?3 LIMIT 1",
                        params![layaway_wire, format!("lay-{layaway_wire}"), store_wire],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                if let Some(ref local_id) = local_layaway_id {
                    conn.execute(
                        "UPDATE layaways SET status='cancelled',closed_reason=?2,closed_at=?3,closed_by_cashier_id=?4,closed_by_name=?5,closed_stock_effect=?6,updated_at=?7 WHERE id=?1",
                        params![
                            local_id,
                            p.reason,
                            p.cancelled_at.to_rfc3339(),
                            p.cashier_id.map(|cid| cid.to_string()),
                            p.cashier_name,
                            p.stock_effect,
                            now
                        ],
                    )
                    .map_err(|e| e.to_string())?;
                }
                if p.stock_restored == Some(true) {
                    ensure_store(conn, p.store_id, role, &now)?;
                    let remote_key = format!("remote_layaway:{}", p.layaway_id);
                    let raw: Option<String> = conn
                        .query_row(
                            "SELECT value FROM sync_state WHERE key=?1",
                            [remote_key],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(|e| e.to_string())?;
                    if let Some(raw) = raw {
                        let opened: pos_core::sync::protocol::LayawayOpenedPayload =
                            serde_json::from_str(&raw).map_err(|e| e.to_string())?;
                        for item in opened.items {
                            stock_delta(conn, p.store_id, item.product_id, item.quantity, &now)?;
                        }
                    } else {
                        let lookup_id = local_layaway_id.as_deref().unwrap_or(&layaway_wire);
                        let mut stmt = conn
                            .prepare(
                                "SELECT product_id, quantity FROM layaway_items WHERE layaway_id=?1",
                            )
                            .map_err(|e| e.to_string())?;
                        let rows = stmt
                            .query_map([lookup_id], |r| {
                                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
                            })
                            .map_err(|e| e.to_string())?;
                        for row in rows {
                            let (product_id, qty) = row.map_err(|e| e.to_string())?;
                            if let Ok(pid) = wire_id(&product_id) {
                                stock_delta(conn, p.store_id, pid, qty, &now)?;
                            } else {
                                conn.execute(
                                    "INSERT INTO store_inventory(store_id,product_id,quantity,min_stock,updated_at) VALUES (?1,?2,?3,0,?4)
                                     ON CONFLICT(store_id,product_id) DO UPDATE SET quantity=quantity+excluded.quantity,updated_at=excluded.updated_at",
                                    params![store_wire, product_id, qty, now],
                                )
                                .map_err(|e| e.to_string())?;
                            }
                        }
                    }
                }
                conn.execute(
                    "INSERT INTO sync_state(key,value,updated_at) VALUES (?1,?2,?3)
                     ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at",
                    params![marker_key, layaway_wire, now],
                )
                .map_err(|e| e.to_string())?;
            }
        }
        SyncEvent::NextShiftFloatRecorded(p) => {
            if p.store_id.to_string() == active_store {
                let incoming_ts = p.recorded_at;
                let incoming_id = p.source_corte_id.to_string();
                let should_apply = match get_setting(conn, "next_shift_opening_cash")? {
                    None => true,
                    Some(raw) => match serde_json::from_str::<serde_json::Value>(&raw) {
                        Ok(existing) => {
                            let existing_ts = existing
                                .get("recordedAt")
                                .and_then(|v| v.as_str())
                                .and_then(|s| s.parse::<chrono::DateTime<Utc>>().ok());
                            let existing_id = existing
                                .get("sourceCorteId")
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            match existing_ts {
                                Some(ts) => {
                                    incoming_ts > ts
                                        || (incoming_ts == ts
                                            && incoming_id.as_str() >= existing_id)
                                }
                                None => true,
                            }
                        }
                        Err(_) => true,
                    },
                };
                if should_apply {
                    let value = serde_json::json!({
                        "storeId": p.store_id.to_string(),
                        "sourceCorteId": incoming_id,
                        "sourceCorteDate": p.source_corte_date,
                        "openingCashCents": p.opening_cash_cents.0,
                        "recordedAt": p.recorded_at.to_rfc3339(),
                        "recordedBy": p.recorded_by.map(|id| id.to_string()),
                    });
                    set_setting(conn, "next_shift_opening_cash", &value.to_string())?;
                }
            }
        }
        _ => {}
    }
    Ok(catalog_changed)
}

fn upsert_pulled_product(
    conn: &rusqlite::Connection,
    p: &pos_core::sync::protocol::ProductUpsertPayload,
    role: &str,
    now: &str,
) -> Result<(), String> {
    let id = local_product_id(conn, p.product_id)?;
    let id = if let Some(existing_id) = if !p.barcode.trim().is_empty() {
        conn.query_row(
            "SELECT id FROM products WHERE barcode=?1 AND id<>?2 LIMIT 1",
            params![p.barcode, id],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
    } else {
        None
    } {
        eprintln!(
            "sync pull: reconciling product barcode collision {} ({} -> {})",
            p.barcode, id, existing_id
        );
        existing_id
    } else {
        id
    };
    let department = if let Some(dept) = p.department_id {
        let dept = dept.to_string();
        let name = p.department_name.as_deref().unwrap_or("General");
        conn.execute(
            "INSERT OR IGNORE INTO departments(id,name,updated_at) VALUES (?1,?2,?3)",
            params![dept, name, now],
        )
        .map_err(|e| e.to_string())?;
        Some(conn.query_row("SELECT id FROM departments WHERE id=?1 OR LOWER(name)=LOWER(?2) ORDER BY id=?1 DESC LIMIT 1",params![dept,name],|r|r.get::<_,String>(0)).map_err(|e|e.to_string())?)
    } else {
        None
    };
    ensure_store(conn, p.price_updated_by_store_id, role, now)?;
    let origin_type = p.origin_type.map(|o| o.as_str());
    conn.execute("INSERT INTO products(id,department_id,sku,barcode,name,label_text,size,color,price_cents,cost_cents,wholesale_cents,wholesale_min_qty,tracks_inventory,min_stock,price_updated_at,price_updated_by_store_id,is_active,origin_type,created_at,updated_at)
                VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?19)
                ON CONFLICT(id) DO UPDATE SET department_id=excluded.department_id,sku=excluded.sku,barcode=excluded.barcode,name=excluded.name,label_text=excluded.label_text,size=excluded.size,color=excluded.color,cost_cents=excluded.cost_cents,wholesale_min_qty=excluded.wholesale_min_qty,tracks_inventory=excluded.tracks_inventory,min_stock=excluded.min_stock,is_active=excluded.is_active,origin_type=COALESCE(excluded.origin_type, products.origin_type),updated_at=excluded.updated_at",
                params![id,department,p.sku,p.barcode,p.name,p.label_text,p.size,p.color,p.price_cents.0,p.cost_cents.0,p.wholesale_cents.0,p.wholesale_min_qty,p.tracks_inventory,p.min_stock,p.price_updated_at.to_rfc3339(),p.price_updated_by_store_id.to_string(),p.is_active,origin_type,now]).map_err(|e|e.to_string())?;
    apply_price(
        conn,
        &id,
        p.price_cents.0,
        p.wholesale_cents.0,
        p.price_updated_at,
        p.price_updated_by_store_id,
    )?;
    Ok(())
}

fn ensure_archive_products(
    conn: &rusqlite::Connection,
    page: &ArchiveCatchupResponse,
    now: &str,
) -> Result<(), String> {
    for p in &page.products {
        let id = local_product_id(conn, p.product_id)?;
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM products WHERE id=?1)",
                [&id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if !exists {
            upsert_pulled_product(conn, p, "satellite", now)?;
        }
    }
    Ok(())
}

fn apply_price(
    conn: &rusqlite::Connection,
    id: &str,
    price: i64,
    wholesale: i64,
    changed: chrono::DateTime<Utc>,
    store: uuid::Uuid,
) -> Result<(), String> {
    let (previous, previous_store): (String, String) = conn
        .query_row(
            "SELECT price_updated_at,price_updated_by_store_id FROM products WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| e.to_string())?;
    let old_time = previous
        .parse::<chrono::DateTime<Utc>>()
        .map_err(|e| e.to_string())?;
    if changed > old_time || (changed == old_time && store.to_string() >= previous_store) {
        conn.execute("UPDATE products SET price_cents=?2,wholesale_cents=?3,price_updated_at=?4,price_updated_by_store_id=?5,updated_at=?4 WHERE id=?1",
            params![id,price,wholesale,changed.to_rfc3339(),store.to_string()]).map_err(|e|e.to_string())?;
    }
    Ok(())
}

fn apply_sale(
    conn: &rusqlite::Connection,
    p: &pos_core::sync::protocol::SaleCompletedPayload,
    _active_store: &str,
    now: &str,
) -> Result<(), String> {
    let inserted=conn.execute("INSERT OR IGNORE INTO sales_tickets(id,store_id,ticket_number,subtotal_cents,discount_cents,total_cents,status,is_readonly_archive,sold_at,created_at) VALUES(?1,?2,?3,?4,?5,?6,'completed',1,?7,?8)",
        params![p.ticket_id.to_string(),p.store_id.to_string(),p.ticket_number,p.subtotal_cents.0,p.discount_cents.0,p.total_cents.0,p.sold_at.to_rfc3339(),now]).map_err(|e|e.to_string())?;
    if inserted == 0 {
        return Ok(());
    }
    for item in &p.items {
        let product = local_product_id(conn, item.product_id)?;
        conn.execute("INSERT INTO sales_ticket_items(id,ticket_id,product_id,barcode_snapshot,product_name_snapshot,quantity,unit_price_cents,discount_cents,line_total_cents,used_wholesale)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",params![uuid::Uuid::new_v4().to_string(),p.ticket_id.to_string(),product,item.barcode_snapshot,item.product_name_snapshot,item.quantity,item.unit_price_cents.0,item.discount_cents.0,item.line_total_cents.0,item.used_wholesale]).map_err(|e|e.to_string())?;
        stock_delta(conn, p.store_id, item.product_id, -item.quantity, now)?;
    }
    for pay in &p.payments {
        conn.execute("INSERT INTO sales_mixed_payments(id,ticket_id,payment_method,amount_cents,tendered_cents,change_cents,reference) VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![uuid::Uuid::new_v4().to_string(),p.ticket_id.to_string(),pay.payment_method,pay.amount_cents.0,pay.tendered_cents.0,pay.change_cents.0,pay.reference]).map_err(|e|e.to_string())?;
    }
    Ok(())
}

async fn catch_up_store_archive(
    state: &AppState,
    base_url: &str,
    sync_token: &str,
    active_store_id: &str,
    target_store_id: uuid::Uuid,
    since_revision: i64,
    expected_revision: i64,
) -> Result<(), String> {
    let url = format!("{base_url}/api/v1/sync/archive-catchup");
    let is_remote = target_store_id.to_string() != active_store_id;
    let mut cursor_sold_at: Option<chrono::DateTime<Utc>> = None;
    let mut cursor_ticket_id: Option<uuid::Uuid> = None;

    loop {
        let mut query = vec![
            ("store_id".to_string(), target_store_id.to_string()),
            ("since_revision".to_string(), since_revision.to_string()),
            ("limit".to_string(), "200".to_string()),
            ("include_snapshot".to_string(), "false".to_string()),
        ];
        if let Some(ts) = cursor_sold_at {
            query.push(("cursor_sold_at".to_string(), ts.to_rfc3339()));
        }
        if let Some(id) = cursor_ticket_id {
            query.push(("cursor_ticket_id".to_string(), id.to_string()));
        }
        let mut req = state.http.get(&url).query(&query);
        if !sync_token.trim().is_empty() {
            req = req.bearer_auth(sync_token.trim());
        }
        let resp = req.send().await.map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status()));
        }
        let page: ArchiveCatchupResponse = resp.json().await.map_err(|e| e.to_string())?;
        if page.revision != expected_revision {
            return Err("Archive changed during catch-up. Retry from the first page.".into());
        }

        let now = Utc::now().to_rfc3339();
        {
            let mut conn = state.conn()?;
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            ensure_store(&tx, target_store_id, "satellite", &now)?;
            ensure_archive_products(&tx, &page, &now)?;
            apply_archive_tickets(&tx, &page.tickets, &now)?;
            tx.commit().map_err(|e| e.to_string())?;
        }

        if !page.has_more {
            break;
        }
        if page.next_cursor_sold_at == cursor_sold_at
            && page.next_cursor_ticket_id == cursor_ticket_id
        {
            return Err("Archive catch-up cursor did not advance".into());
        }
        cursor_sold_at = page.next_cursor_sold_at;
        cursor_ticket_id = page.next_cursor_ticket_id;
    }

    if is_remote {
        let query = vec![
            ("store_id".to_string(), target_store_id.to_string()),
            ("since_revision".to_string(), since_revision.to_string()),
            ("limit".to_string(), "1".to_string()),
            ("include_snapshot".to_string(), "true".to_string()),
        ];
        let mut req = state.http.get(&url).query(&query);
        if !sync_token.trim().is_empty() {
            req = req.bearer_auth(sync_token.trim());
        }
        let resp = req.send().await.map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("snapshot HTTP {}", resp.status()));
        }
        let snap: ArchiveCatchupResponse = resp.json().await.map_err(|e| e.to_string())?;
        if snap.revision != expected_revision {
            return Err(
                "Archive changed before the stock snapshot. Retry from the first page.".into(),
            );
        }
        let now = Utc::now().to_rfc3339();
        let mut conn = state.conn()?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        ensure_store(&tx, target_store_id, "satellite", &now)?;
        ensure_archive_products(&tx, &snap, &now)?;
        apply_archive_tickets(&tx, &snap.tickets, &now)?;
        for inv in &snap.inventory {
            let product = local_product_id(&tx, inv.product_id)?;
            tx.execute(
                "INSERT INTO store_inventory(store_id,product_id,quantity,min_stock,updated_at)
                 VALUES (?1,?2,?3,0,?4)
                 ON CONFLICT(store_id,product_id) DO UPDATE SET quantity=excluded.quantity,updated_at=excluded.updated_at",
                params![inv.store_id.to_string(), product, inv.stock_qty, inv.updated_at.to_rfc3339()],
            )
            .map_err(|e| e.to_string())?;
        }
        apply_archive_layaways(&tx, &snap.layaways, &now)?;
        tx.commit().map_err(|e| e.to_string())?;
    }

    let now = Utc::now().to_rfc3339();
    let conn = state.conn()?;
    let rev_key = format!("archive_rev:{target_store_id}");
    conn.execute(
        "INSERT INTO sync_state (key, value, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
        params![rev_key, expected_revision.to_string(), now],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn apply_archive_tickets(
    conn: &rusqlite::Connection,
    tickets: &[ArchiveTicketDto],
    now: &str,
) -> Result<(), String> {
    for t in tickets {
        let inserted = conn
            .execute(
                "INSERT OR IGNORE INTO sales_tickets(id,store_id,ticket_number,cashier_id,subtotal_cents,discount_cents,total_cents,status,is_readonly_archive,sold_at,created_at)
                 VALUES (?1,?2,?3,NULL,?4,?5,?6,?9,1,?7,?8)",
                params![
                    t.ticket_id.to_string(),
                    t.store_id.to_string(),
                    t.ticket_number,
                    t.subtotal_cents.0,
                    t.discount_cents.0,
                    t.total_cents.0,
                    t.sold_at.to_rfc3339(),
                    now,
                    if t.voided { "voided" } else { "completed" }
                ],
            )
            .map_err(|e| e.to_string())?;
        if inserted == 0 {
            continue;
        }
        for (idx, item) in t.items.iter().enumerate() {
            let product = local_product_id(conn, item.product_id)?;
            conn.execute(
                "INSERT OR IGNORE INTO sales_ticket_items(id,ticket_id,product_id,barcode_snapshot,product_name_snapshot,quantity,unit_price_cents,discount_cents,line_total_cents,used_wholesale)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,0)",
                params![
                    format!("{}:{idx}", t.ticket_id),
                    t.ticket_id.to_string(),
                    product,
                    item.barcode_snapshot,
                    item.product_name_snapshot,
                    item.quantity,
                    item.unit_price_cents.0,
                    item.discount_cents.0,
                    item.line_total_cents.0
                ],
            )
            .map_err(|e| e.to_string())?;
        }
        for (idx, pay) in t.payments.iter().enumerate() {
            conn.execute(
                "INSERT OR IGNORE INTO sales_mixed_payments(id,ticket_id,payment_method,amount_cents,tendered_cents,change_cents,reference)
                 VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![
                    format!("{}:pay:{idx}", t.ticket_id),
                    t.ticket_id.to_string(),
                    pay.payment_method,
                    pay.amount_cents.0,
                    pay.tendered_cents.0,
                    pay.change_cents.0,
                    pay.reference
                ],
            )
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn apply_archive_layaways(
    conn: &rusqlite::Connection,
    layaways: &[ArchiveLayawayDto],
    now: &str,
) -> Result<(), String> {
    for l in layaways {
        let lay_id = l.layaway_id.to_string();
        let paid_at = (l.status == "paid").then(|| l.updated_at.to_rfc3339());
        conn.execute(
            "INSERT INTO layaways(id,store_id,client_id,client_name_snapshot,client_phone_snapshot,ticket_number,status,total_cents,paid_cents,remaining_cents,stock_already_deducted,cashier_id,opened_at,paid_at,is_readonly_archive,updated_at)
             VALUES (?1,?2,NULL,?3,?4,?5,?6,?7,?8,?9,?10,NULL,?11,?12,1,?13)
             ON CONFLICT(id) DO UPDATE SET client_name_snapshot=excluded.client_name_snapshot,client_phone_snapshot=excluded.client_phone_snapshot,ticket_number=excluded.ticket_number,status=excluded.status,total_cents=excluded.total_cents,paid_cents=excluded.paid_cents,remaining_cents=excluded.remaining_cents,stock_already_deducted=excluded.stock_already_deducted,opened_at=excluded.opened_at,paid_at=COALESCE(excluded.paid_at,layaways.paid_at),updated_at=excluded.updated_at
             WHERE layaways.is_readonly_archive = 1",
            params![
                lay_id,
                l.store_id.to_string(),
                l.client_name_snapshot,
                l.client_phone,
                l.ticket_number,
                l.status,
                l.total_cents.0,
                l.paid_cents.0,
                l.remaining_cents.0,
                if l.stock_already_deducted { 1i64 } else { 0i64 },
                l.opened_at.to_rfc3339(),
                paid_at,
                now
            ],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "DELETE FROM layaway_items WHERE layaway_id=?1 AND EXISTS(SELECT 1 FROM layaways WHERE id=?1 AND is_readonly_archive=1)",
            [&lay_id],
        )
        .map_err(|e| e.to_string())?;
        for (idx, item) in l.items.iter().enumerate() {
            let product = local_product_id(conn, item.product_id)?;
            conn.execute(
                "INSERT INTO layaway_items(id,layaway_id,product_id,barcode_snapshot,product_name_snapshot,size_snapshot,color_snapshot,quantity,unit_price_cents,line_total_cents)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![
                    format!("{lay_id}:{idx}"),
                    lay_id,
                    product,
                    item.barcode_snapshot,
                    item.product_name_snapshot,
                    item.size_snapshot,
                    item.color_snapshot,
                    item.quantity,
                    item.unit_price_cents.0,
                    item.line_total_cents.0
                ],
            )
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

pub fn spawn_sync_worker(state: AppState, app_handle: Option<tauri::AppHandle>) {
    let (mut shutdown_rx, _done_guard) = state.updater.register_sync_worker();
    tauri::async_runtime::spawn(async move {
        let _done_guard = _done_guard;
        let mut interval = tokio::time::interval(Duration::from_secs(5));
        loop {
            tokio::select! {
                _ = interval.tick() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                    crate::commands::setup::pairing::flush_pending_activation(&state.db_path).await;
                    if *shutdown_rx.borrow() {
                        break;
                    }
                    let _ = sync_once_with_app(&state, app_handle.as_ref()).await;
                }
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
            }
        }
    });
}
