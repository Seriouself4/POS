use std::time::Duration;

use chrono::Utc;
use pos_core::sync::protocol::{
    PushEventStatus, PushEventsResponse, SYNC_PROTOCOL_VERSION,
};
use reqwest::StatusCode;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::db::{AppState, SyncResultDto, active_store_id, get_setting, set_setting};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PushItem {
    id: String,
    store_id: String,
    entity_type: String,
    entity_id: String,
    operation: String,
    payload: serde_json::Value,
    created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    actor_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    grant_version: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    auth: Option<serde_json::Value>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PushRequest {
    #[serde(rename = "protocol_version")]
    protocol_version: u32,
    store_id: String,
    events: Vec<PushItem>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PushResponse {
    #[serde(default)]
    accepted_ids: Vec<String>,
    #[serde(default)]
    acked: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PullEvent {
    seq: i64,
    #[serde(default)]
    entity_type: String,
    #[serde(default)]
    entity_id: String,
    #[serde(default)]
    operation: String,
    #[serde(default)]
    payload: serde_json::Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PullResponse {
    #[serde(default)]
    events: Vec<PullEvent>,
    #[serde(default)]
    next_seq: Option<i64>,
}

pub async fn sync_once(state: &AppState) -> Result<SyncResultDto, String> {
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
                 WHERE acked_at IS NULL
                 ORDER BY seq ASC
                 LIMIT 100",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                let event_id: String = r.get(0)?;
                let event_type: String = r.get(1)?;
                let payload_str: String = r.get(2)?;
                let created_at: String = r.get(3)?;
                let actor_id: Option<String> = r.get(4)?;
                let grant_version: Option<i64> = r.get(5)?;
                let auth_json: Option<String> = r.get(6)?;
                let auth: Option<serde_json::Value> =
                    auth_json.and_then(|s| serde_json::from_str(&s).ok());
                let parsed_json: serde_json::Value = serde_json::from_str(&payload_str)
                    .unwrap_or_else(|_| serde_json::Value::String(payload_str));
                let (fallback_entity_type, fallback_op) = event_type
                    .split_once('.')
                    .unwrap_or((event_type.as_str(), "upsert"));
                let item_store_id = parsed_json
                    .get("storeId")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| store_id.clone());
                let entity_type = parsed_json
                    .get("entityType")
                    .and_then(|v| v.as_str())
                    .unwrap_or(fallback_entity_type)
                    .to_string();
                let entity_id = parsed_json
                    .get("entityId")
                    .and_then(|v| v.as_str())
                    .or_else(|| parsed_json.get("id").and_then(|v| v.as_str()))
                    .unwrap_or(event_id.as_str())
                    .to_string();
                let operation = parsed_json
                    .get("operation")
                    .and_then(|v| v.as_str())
                    .unwrap_or(fallback_op)
                    .to_string();
                let payload = parsed_json
                    .get("payload")
                    .cloned()
                    .unwrap_or(parsed_json);
                Ok(PushItem {
                    id: event_id,
                    store_id: item_store_id,
                    entity_type,
                    entity_id,
                    operation,
                    payload,
                    created_at,
                    actor_id,
                    grant_version,
                    auth,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row.map_err(|e| e.to_string())?);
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
        let all_ids: Vec<String> = pending_items.iter().map(|i| i.id.clone()).collect();
        let req_body = PushRequest {
            protocol_version: SYNC_PROTOCOL_VERSION,
            store_id: store_id.clone(),
            events: pending_items,
        };
        let push_url = format!("{base_url}/api/v1/sync/push");
        let mut req = state.http.post(&push_url).json(&req_body);
        if !sync_token.trim().is_empty() {
            req = req.bearer_auth(sync_token.trim());
        }
        match req.send().await {
            Ok(resp) if resp.status().is_success() => {
                let raw_body: serde_json::Value = resp
                    .json()
                    .await
                    .unwrap_or(serde_json::Value::Object(serde_json::Map::new()));
                let v2_parsed = serde_json::from_value::<PushEventsResponse>(raw_body.clone())
                    .ok()
                    .filter(|r| !r.results.is_empty());
                let now = Utc::now().to_rfc3339();
                let conn = state.conn()?;
                if let Some(parsed) = v2_parsed {
                    let mut rejected_errors = Vec::new();
                    for res in parsed.results {
                        let event_id = res.event_id.to_string();
                        match res.status {
                            PushEventStatus::Accepted | PushEventStatus::Duplicate => {
                                conn.execute(
                                    "UPDATE sync_outbox SET acked_at = ?1 WHERE event_id = ?2",
                                    params![now, event_id],
                                )
                                .map_err(|e| e.to_string())?;
                                pushed_count += 1;
                            }
                            PushEventStatus::Quarantined => {
                                let reason = res
                                    .error
                                    .unwrap_or_else(|| "Requiere conciliación.".to_string());
                                conn.execute(
                                    "INSERT OR REPLACE INTO cashier_conflicts (event_id, reason) VALUES (?1, ?2)",
                                    params![event_id, reason],
                                )
                                .map_err(|e| e.to_string())?;
                                conn.execute(
                                    "UPDATE sync_outbox SET acked_at = ?1 WHERE event_id = ?2",
                                    params![now, event_id],
                                )
                                .map_err(|e| e.to_string())?;
                            }
                            PushEventStatus::Rejected => {
                                rejected_errors.push(
                                    res.error
                                        .unwrap_or_else(|| format!("Evento rechazado: {event_id}")),
                                );
                            }
                        }
                    }
                    if !rejected_errors.is_empty() {
                        let msg = rejected_errors.join("; ");
                        let _ = set_setting(&conn, "last_sync_error", &msg);
                        push_error = Some(msg);
                    }
                } else {
                    let parsed: PushResponse = serde_json::from_value(raw_body).unwrap_or(
                        PushResponse {
                            accepted_ids: Vec::new(),
                            acked: None,
                        },
                    );
                    let ack_ids = if parsed.accepted_ids.is_empty() {
                        all_ids
                    } else {
                        parsed.accepted_ids
                    };
                    pushed_count = parsed.acked.unwrap_or(ack_ids.len() as i64);
                    for id in &ack_ids {
                        conn.execute(
                            "UPDATE sync_outbox SET acked_at = ?1 WHERE event_id = ?2",
                            params![now, id],
                        )
                        .map_err(|e| e.to_string())?;
                    }
                }
            }
            Ok(resp) if resp.status() == StatusCode::UPGRADE_REQUIRED => {
                let err_msg =
                    "Versión de sincronización desactualizada (protocolo v2 requerido)."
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
        "{base_url}/api/v1/sync/pull?since_seq={since_seq}&limit=100&store_id={store_id}"
    );
    let mut pull_req = state.http.get(&pull_url);
    if !sync_token.trim().is_empty() {
        pull_req = pull_req.bearer_auth(sync_token.trim());
    }

    let mut pulled_count: i64 = 0;
    match pull_req.send().await {
        Ok(resp) if resp.status().is_success() => {
            let pull_body: PullResponse = resp.json().await.unwrap_or(PullResponse {
                events: Vec::new(),
                next_seq: None,
            });
            let mut max_seq = since_seq;
            let now = Utc::now().to_rfc3339();
            let conn = state.conn()?;
            for ev in &pull_body.events {
                if ev.seq > max_seq {
                    max_seq = ev.seq;
                }
                apply_pulled_event(&conn, &store_id, ev)?;
                pulled_count += 1;
            }
            if let Some(ns) = pull_body.next_seq {
                if ns > max_seq {
                    max_seq = ns;
                }
            }
            conn.execute(
                "INSERT INTO sync_state (key, value, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET
                   value = excluded.value,
                   updated_at = excluded.updated_at",
                params![sync_state_key, max_seq.to_string(), now],
            )
            .map_err(|e| e.to_string())?;
            set_setting(&conn, "last_sync_at", &now)?;
            let err_str = push_error.as_deref().unwrap_or("");
            set_setting(&conn, "last_sync_error", err_str)?;
            Ok(SyncResultDto {
                pushed: pushed_count,
                pulled: pulled_count,
                last_sync_at: Some(now),
                error: push_error,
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

fn apply_pulled_event(
    conn: &rusqlite::Connection,
    active_store: &str,
    ev: &PullEvent,
) -> Result<(), String> {
    let now = Utc::now().to_rfc3339();
    match ev.entity_type.as_str() {
        "department" => {
            if let Some(name) = ev.payload.get("name").and_then(|v| v.as_str()) {
                let deleted_at = ev.payload.get("deletedAt").and_then(|v| v.as_str());
                let _ = conn.execute(
                    "INSERT INTO departments (id, name, updated_at, deleted_at)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(id) DO UPDATE SET
                       name = excluded.name,
                       updated_at = excluded.updated_at,
                       deleted_at = excluded.deleted_at",
                    params![ev.entity_id, name, now, deleted_at],
                );
            }
        }
        "product" => {
            if let (Some(sku), Some(name)) = (
                ev.payload.get("sku").and_then(|v| v.as_str()),
                ev.payload.get("name").and_then(|v| v.as_str()),
            ) {
                let barcode = ev
                    .payload
                    .get("barcode")
                    .and_then(|v| v.as_str())
                    .unwrap_or(sku);
                let size = ev.payload.get("size").and_then(|v| v.as_str()).unwrap_or("");
                let color = ev.payload.get("color").and_then(|v| v.as_str()).unwrap_or("");
                let price_cents = ev
                    .payload
                    .get("priceCents")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                let cost_cents = ev
                    .payload
                    .get("costCents")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                let is_active = if ev
                    .payload
                    .get("active")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true)
                {
                    1
                } else {
                    0
                };
                let dept_id: String = conn
                    .query_row("SELECT id FROM departments LIMIT 1", [], |r| r.get(0))
                    .optional()
                    .map_err(|e| e.to_string())?
                    .unwrap_or_else(|| "dept-default".to_string());
                if dept_id == "dept-default" {
                    let _ = conn.execute(
                        "INSERT OR IGNORE INTO departments (id, name, updated_at, deleted_at)
                         VALUES ('dept-default', 'General', ?1, NULL)",
                        params![now],
                    );
                }
                let price_updated_at = ev
                    .payload
                    .get("priceUpdatedAt")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&now);
                let candidate_store_id = ev
                    .payload
                    .get("priceUpdatedByStoreId")
                    .or_else(|| ev.payload.get("storeId"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(active_store);
                let store_exists: bool = conn
                    .query_row(
                        "SELECT 1 FROM stores WHERE id = ?1 LIMIT 1",
                        params![candidate_store_id],
                        |_| Ok(true),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?
                    .unwrap_or(false);
                let price_updated_by_store_id = if store_exists {
                    candidate_store_id
                } else {
                    active_store
                };
                let _ = conn.execute(
                    "INSERT INTO products (
                        id, department_id, sku, barcode, name, size, color,
                        price_cents, cost_cents, price_updated_at, price_updated_by_store_id,
                        is_active, created_at, updated_at
                     )
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?13)
                     ON CONFLICT(id) DO UPDATE SET
                       sku = excluded.sku,
                       barcode = excluded.barcode,
                       name = excluded.name,
                       size = excluded.size,
                       color = excluded.color,
                       price_cents = excluded.price_cents,
                       cost_cents = excluded.cost_cents,
                       price_updated_at = excluded.price_updated_at,
                       price_updated_by_store_id = excluded.price_updated_by_store_id,
                       is_active = excluded.is_active,
                       updated_at = excluded.updated_at",
                    params![
                        ev.entity_id,
                        dept_id,
                        sku,
                        barcode,
                        name,
                        size,
                        color,
                        price_cents,
                        cost_cents,
                        price_updated_at,
                        price_updated_by_store_id,
                        is_active,
                        now
                    ],
                );
            }
        }
        "sales_ticket_archive" if ev.operation == "upsert" => {
            if let Some(ticket_number) = ev
                .payload
                .get("ticketNumber")
                .or_else(|| ev.payload.get("folio"))
                .and_then(|v| v.as_str())
            {
                let store_id = ev
                    .payload
                    .get("storeId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("remote");
                let total_cents = ev
                    .payload
                    .get("totalCents")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                let discount_cents = ev
                    .payload
                    .get("discountCents")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                let subtotal_cents = ev
                    .payload
                    .get("subtotalCents")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(total_cents + discount_cents);
                let sold_at = ev
                    .payload
                    .get("soldAt")
                    .or_else(|| ev.payload.get("createdAt"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(&now);
                let _ = conn.execute(
                    "INSERT OR IGNORE INTO stores (id, code, name, role, is_active, created_at, updated_at)
                     VALUES (?1, ?1, ?1, 'satellite', 1, ?2, ?2)",
                    params![store_id, now],
                );
                let _ = conn.execute(
                    "INSERT OR IGNORE INTO sales_tickets (
                        id, store_id, ticket_number, cashier_id, subtotal_cents, discount_cents,
                        total_cents, status, is_readonly_archive, sold_at, created_at
                     )
                     VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6, 'completed', 1, ?7, ?8)",
                    params![
                        ev.entity_id,
                        store_id,
                        ticket_number,
                        subtotal_cents,
                        discount_cents,
                        total_cents,
                        sold_at,
                        now
                    ],
                );
            }
        }
        _ => {}
    }
    Ok(())
}

pub fn spawn_sync_worker(state: AppState) {
    tauri::async_runtime::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(5));
        loop {
            interval.tick().await;
            let _ = sync_once(&state).await;
        }
    });
}
