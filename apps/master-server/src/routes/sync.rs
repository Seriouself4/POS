//! Bidirectional sync push and pull handlers.

use std::collections::{BTreeMap, HashMap};

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use pos_core::catalog_normalize::default_origin_for_category;
use pos_core::domain::inventory::{should_apply_price_lww, validate_event_authority, StoreRole};
use pos_core::money::Money;
use pos_core::reports::StoreFreshnessDto;
use pos_core::sync::protocol::{
    ArchiveCatchupQuery, ArchiveCatchupResponse, ArchiveInventoryRowDto, ArchiveLayawayDto,
    ArchiveLayawayItemDto, ArchiveMixedPaymentDto, ArchiveTicketDto, ArchiveTicketItemDto,
    CashMovementPayload, CorteClosedPayload, DepartmentUpsertPayload, ExchangeCompletedPayload,
    InventoryAdjustedPayload, LayawayOpenedPayload, LayawayPaymentLegPayload,
    LayawayPaymentPayload, NextShiftFloatPayload, PriceUpdatePayload, ProductUpsertPayload,
    PromotionUpsertPayload, PullEventsQuery, PullEventsResponse, PushEventResult, PushEventStatus,
    PushEventsRequest, PushEventsResponse, SaleCompletedPayload, ServerSyncEvent, SyncEnvelope,
    SyncEvent, SYNC_PROTOCOL_VERSION,
};
use serde::Serialize;
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

use crate::auth::{parse_store_role, AuthenticatedStore};
use crate::routes::AppState;

#[derive(Debug, Serialize)]
struct SyncErrorBody {
    error: String,
}

#[derive(Debug)]
pub struct SyncApiError {
    pub status: StatusCode,
    pub message: String,
}

impl SyncApiError {
    fn forbidden(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            message: msg.into(),
        }
    }

    fn bad_request(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: msg.into(),
        }
    }

    fn internal(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: msg.into(),
        }
    }

    fn upgrade_required(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UPGRADE_REQUIRED,
            message: msg.into(),
        }
    }
}

impl IntoResponse for SyncApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(SyncErrorBody {
                error: self.message,
            }),
        )
            .into_response()
    }
}

impl From<sqlx::Error> for SyncApiError {
    fn from(e: sqlx::Error) -> Self {
        Self::internal(format!("sync database error: {e}"))
    }
}
fn validate_layaway_legs(legs: &[LayawayPaymentLegPayload], expected_total: i64) -> bool {
    if expected_total < 0 {
        return false;
    }
    if legs.is_empty() {
        return expected_total == 0;
    }
    let mut sum: i64 = 0;
    for leg in legs {
        let amt = leg.amount_cents.0;
        let tendered = leg.tendered_cents.0;
        let change = leg.change_cents.0;
        if amt <= 0 {
            return false;
        }
        match leg.payment_method.as_str() {
            "cash" => {
                if tendered < amt || change != tendered - amt {
                    return false;
                }
            }
            "card" | "transfer" | "voucher" => {
                if change != 0 || tendered != amt {
                    return false;
                }
            }
            _ => return false,
        }
        let Some(next) = sum.checked_add(amt) else {
            return false;
        };
        sum = next;
    }
    sum == expected_total
}

async fn authorize(
    tx: &mut Transaction<'_, Postgres>,
    env: &mut SyncEnvelope,
) -> Result<bool, sqlx::Error> {
    let Some(auth) = env.auth.as_ref() else {
        return Ok(false);
    };
    let store = env.origin_store_id;
    let rows=sqlx::query("SELECT s.event_key,a.grants, s.refreshed_at > now()-interval '2 minutes' AND s.logged_out IS NULL AND s.expires_at>now() AS online
      FROM cashier_sessions s JOIN cashier_accounts a ON a.id=s.account_id
      WHERE a.enabled AND a.version=s.version AND s.account_id=$1 AND s.store_id=$2 AND s.version=$3
      AND (s.logged_out IS NULL OR $4 <= s.logged_out)
      AND $4 BETWEEN s.issued_at-interval '30 seconds' AND least(s.expires_at,now()+interval '30 seconds')
      FOR SHARE OF a,s").bind(auth.actor_id).bind(store).bind(auth.version).bind(env.occurred_at).fetch_all(&mut **tx).await?;
    let Some(row) = rows.iter().find(|r| auth.verify(r.get("event_key"), env)) else {
        return Ok(false);
    };
    let grants: Vec<String> = row.get("grants");
    let account = pos_core::accounts::Account {
        id: auth.actor_id,
        username: String::new(),
        grants,
        enabled: true,
        version: auth.version,
    };
    let allowed = |g: &str| account.allows(g);
    let stamp = |slot: &mut Option<Uuid>| {
        if slot.is_some_and(|id| id != auth.actor_id) {
            return false;
        }
        *slot = Some(auth.actor_id);
        true
    };
    if !matches!(
        env.event,
        SyncEvent::ClientUpserted(_)
            | SyncEvent::LayawayCancelled(_)
            | SyncEvent::SaleCompleted(_)
            | SyncEvent::LayawayOpened(_)
            | SyncEvent::LayawayPaymentRecorded(_)
    ) && !row.get::<bool, _>("online")
    {
        return Ok(false);
    }
    Ok(match &mut env.event {
        SyncEvent::UnverifiableLegacy(_) => false,
        SyncEvent::ProductUpserted(p) => {
            if !allowed("catalog") || p.price_updated_by_store_id != store {
                return Ok(false);
            }
            let current=sqlx::query("SELECT price_cents,wholesale_cents,price_updated_at,price_updated_by_store_id FROM products WHERE id=$1 FOR UPDATE")
                .bind(p.product_id).fetch_optional(&mut **tx).await?;
            match current {
                Some(row) => {
                    let price_changed = p.price_cents.0 != row.get::<i64, _>("price_cents")
                        || p.wholesale_cents.0 != row.get::<i64, _>("wholesale_cents");
                    if price_changed && !allowed("prices") {
                        return Ok(false);
                    }
                    if !price_changed
                        || !should_apply_price_lww(
                            row.get("price_updated_at"),
                            row.get("price_updated_by_store_id"),
                            p.price_updated_at,
                            p.price_updated_by_store_id,
                        )
                    {
                        p.price_cents.0 = row.get("price_cents");
                        p.wholesale_cents.0 = row.get("wholesale_cents");
                        p.price_updated_at = row.get("price_updated_at");
                        p.price_updated_by_store_id = row.get("price_updated_by_store_id");
                    }
                    true
                }
                None => allowed("prices"),
            }
        }
        SyncEvent::DepartmentUpserted(_) | SyncEvent::PromotionUpserted(_) => allowed("catalog"),
        SyncEvent::PriceUpdated(p) => {
            allowed("prices")
                && p.changed_by_store_id == store
                && stamp(&mut p.changed_by_cashier_id)
        }
        SyncEvent::InventoryAdjusted(p) => {
            allowed("adjustments")
                && (p.store_id == store || allowed("stock_other"))
                && p.delta != 0
                && stamp(&mut p.cashier_id)
                && sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM stores WHERE id=$1 AND is_active)",
                )
                .bind(p.store_id)
                .fetch_one(&mut **tx)
                .await?
        }
        SyncEvent::CorteClosed(p) => {
            allowed("corte") && p.store_id == store && stamp(&mut p.cashier_id)
        }
        SyncEvent::CashMovementRecorded(p) => {
            allowed("corte") && p.store_id == store && stamp(&mut p.cashier_id)
        }
        SyncEvent::NextShiftFloatRecorded(p) => {
            allowed("corte")
                && p.store_id == store
                && stamp(&mut p.recorded_by)
                && p.opening_cash_cents.0 >= 0
                && !p.source_corte_date.trim().is_empty()
        }
        SyncEvent::ExchangeCompleted(p) => {
            if !allowed("exchanges")
                || p.store_id != store
                || p.no_receipt != p.original_ticket_id.is_none()
                || (p.no_receipt
                    && !account.is_admin()
                    && p.pin_authorized_by
                        .as_deref()
                        .is_none_or(|name| name.trim().is_empty()))
                || (!p.no_receipt && p.pin_authorized_by.is_some())
                || p.returned_items.is_empty()
                || p.returned_items.iter().any(|i| {
                    i.quantity <= 0
                        || i.unit_price_cents.0 < 0
                        || i.quantity.checked_mul(i.unit_price_cents.0)
                            != Some(i.line_total_cents.0)
                })
                || p.replacement_items.iter().any(|i| {
                    i.quantity <= 0
                        || i.unit_price_cents.0 < 0
                        || i.quantity.checked_mul(i.unit_price_cents.0)
                            != Some(i.line_total_cents.0)
                })
            {
                return Ok(false);
            }
            let returned = p
                .returned_items
                .iter()
                .try_fold(0i64, |n, i| n.checked_add(i.line_total_cents.0));
            let replacement = p
                .replacement_items
                .iter()
                .try_fold(0i64, |n, i| n.checked_add(i.line_total_cents.0));
            if returned != Some(p.returned_total_cents.0)
                || replacement != Some(p.replacement_total_cents.0)
                || p.replacement_total_cents
                    .0
                    .checked_sub(p.returned_total_cents.0)
                    .map(|n| n.max(0))
                    != Some(p.difference_cents.0)
            {
                return Ok(false);
            }
            let expected_settlement = if p.difference_cents.0 > 0 {
                pos_core::domain::exchange::ExchangeSettlementType::ChargeDiff
            } else if p.replacement_total_cents.0 < p.returned_total_cents.0 {
                pos_core::domain::exchange::ExchangeSettlementType::EvenWaivedCredit
            } else {
                pos_core::domain::exchange::ExchangeSettlementType::AppliedToExtraItem
            };
            if p.settlement_type != expected_settlement {
                return Ok(false);
            }
            if let Some(id) = p.new_ticket_id {
                if sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM sales_tickets WHERE id=$1)",
                )
                .bind(id)
                .fetch_one(&mut **tx)
                .await?
                {
                    return Ok(false);
                }
            }
            match (&mut p.replacement_sale, p.new_ticket_id) {
                (Some(sale), Some(id))
                    if sale.ticket_id == id
                        && sale.store_id == store
                        && sale.items == p.replacement_items
                        && sale.total_cents == p.replacement_total_cents =>
                {
                    if !stamp(&mut sale.cashier_id) {
                        return Ok(false);
                    }
                }
                (None, None) if p.replacement_items.is_empty() => {}
                _ => return Ok(false),
            }
            if let Some(id) = p.original_ticket_id {
                if sqlx::query_scalar::<_,Uuid>("SELECT id FROM sales_tickets WHERE id=$1 AND store_id=$2 AND status='completed' FOR UPDATE").bind(id).bind(store).fetch_optional(&mut **tx).await?.is_none(){return Ok(false)}
                let mut quantities = std::collections::BTreeMap::<(Uuid, i64), i64>::new();
                for item in &p.returned_items {
                    let entry = quantities
                        .entry((item.product_id, item.unit_price_cents.0))
                        .or_default();
                    let Some(qty) = entry.checked_add(item.quantity) else {
                        return Ok(false);
                    };
                    *entry = qty;
                }
                for ((product, price), qty) in quantities {
                    let available=sqlx::query_scalar::<_,i64>("SELECT (COALESCE((SELECT SUM(quantity) FROM sales_ticket_items WHERE ticket_id=$1 AND product_id=$2 AND unit_price_cents=$3),0)-COALESCE((SELECT SUM(r.quantity) FROM exchange_returned_items r JOIN exchanges e ON e.id=r.exchange_id WHERE e.original_ticket_id=$1 AND r.product_id=$2 AND r.unit_price_cents=$3),0))::bigint").bind(id).bind(product).bind(price).fetch_one(&mut **tx).await?;
                    if qty > available {
                        return Ok(false);
                    }
                }
            }
            true
        }
        SyncEvent::SaleCompleted(p) => {
            if !allowed("checkout")
                || p.store_id != store
                || !stamp(&mut p.cashier_id)
                || p.items.is_empty()
            {
                return Ok(false);
            }
            let mut sum_gross: i64 = 0;
            let mut sum_discount: i64 = 0;
            for i in &p.items {
                if i.quantity <= 0 || i.unit_price_cents.0 < 0 || i.discount_cents.0 < 0 {
                    return Ok(false);
                }
                let Some(gross) = i.quantity.checked_mul(i.unit_price_cents.0) else {
                    return Ok(false);
                };
                if i.discount_cents.0 > gross || i.line_total_cents.0 != gross - i.discount_cents.0
                {
                    return Ok(false);
                }
                let Some(next_gross) = sum_gross.checked_add(gross) else {
                    return Ok(false);
                };
                let Some(next_discount) = sum_discount.checked_add(i.discount_cents.0) else {
                    return Ok(false);
                };
                sum_gross = next_gross;
                sum_discount = next_discount;
            }
            if p.subtotal_cents.0 != sum_gross
                || p.discount_cents.0 != sum_discount
                || p.total_cents.0 != sum_gross - sum_discount
            {
                return Ok(false);
            }
            if p.discount_cents.0 > 0
                && !account.is_admin()
                && p.discount_authorized_by
                    .as_deref()
                    .is_none_or(|s| s.trim().is_empty())
            {
                return Ok(false);
            }
            true
        }
        SyncEvent::ClientUpserted(p) => {
            (allowed("layaways") || allowed("clients"))
                && p.store_id == store
                && !p.full_name.trim().is_empty()
                && !sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM clients WHERE id=$1 AND (store_id<>$2 OR NOT $3))",
                )
                .bind(p.client_id)
                .bind(store)
                .bind(allowed("clients"))
                .fetch_one(&mut **tx)
                .await?
        }
        SyncEvent::LayawayCancelled(p) => {
            if !allowed("layaways")
                || p.store_id != store
                || !matches!(
                    p.reason.as_deref(),
                    None | Some("cancelled") | Some("expired_return")
                )
            {
                return Ok(false);
            }
            if !stamp(&mut p.cashier_id) {
                return Ok(false);
            }
            let Some(row) = sqlx::query(
                "SELECT status, opened_at, stock_already_deducted FROM layaways WHERE id=$1 AND store_id=$2 FOR UPDATE",
            )
            .bind(p.layaway_id)
            .bind(store)
            .fetch_optional(&mut **tx)
            .await?
            else {
                return Ok(false);
            };
            let status: String = row.get("status");
            let opened_at: DateTime<Utc> = row.get("opened_at");
            if p.reason.as_deref() == Some("expired_return")
                && (env.occurred_at - opened_at).num_days() <= 60
            {
                return Ok(false);
            }
            if status != "open" {
                p.stock_restored = Some(false);
                p.stock_effect = Some("no_stock_change".to_string());
                return Ok(true);
            }
            let stock_already_deducted: bool = row.get("stock_already_deducted");
            let has_items: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM layaway_items WHERE layaway_id=$1)",
            )
            .bind(p.layaway_id)
            .fetch_one(&mut **tx)
            .await?;
            let stock_restored = stock_already_deducted && has_items;
            p.stock_restored = Some(stock_restored);
            p.stock_effect = Some(
                if !has_items {
                    "no_stock_change"
                } else if stock_already_deducted {
                    "restored_deducted_stock"
                } else {
                    "reservation_released"
                }
                .to_string(),
            );
            true
        }
        SyncEvent::LayawayOpened(p) => {
            let payment_valid = if !p.initial_payments.is_empty() {
                validate_layaway_legs(&p.initial_payments, p.initial_payment_cents.0)
            } else {
                p.initial_payment.is_none() || p.initial_payment_cents.0 > 0
            };
            allowed("layaways")
                && p.store_id == store
                && stamp(&mut p.cashier_id)
                && p.initial_payment_cents.0 >= 0
                && p.remaining_cents.0 >= 0
                && p.initial_payment_cents.0.checked_add(p.remaining_cents.0)
                    == Some(p.total_cents.0)
                && payment_valid
                && !p.items.is_empty()
                && p.items.iter().all(|i| i.quantity > 0)
                && !sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM clients WHERE id=$1 AND store_id<>$2)",
                )
                .bind(p.client_id)
                .bind(store)
                .fetch_one(&mut **tx)
                .await?
        }
        SyncEvent::LayawayPaymentRecorded(p) => {
            if !allowed("layaways")
                || p.store_id != store
                || !stamp(&mut p.cashier_id)
                || p.amount_cents.0 <= 0
                || (!p.legs.is_empty() && !validate_layaway_legs(&p.legs, p.amount_cents.0))
            {
                return Ok(false);
            }
            let Some(l)=sqlx::query("SELECT paid_cents, remaining_cents, stock_already_deducted,client_id FROM layaways WHERE id=$1 AND store_id=$2 AND status='open' FOR UPDATE").bind(p.layaway_id).bind(store).fetch_optional(&mut **tx).await? else{return Ok(false)};
            let remaining: i64 = l.get("remaining_cents");
            if p.amount_cents.0 > remaining
                || p.new_remaining_cents.0 != remaining - p.amount_cents.0
                || l.get::<i64, _>("paid_cents").checked_add(p.amount_cents.0)
                    != Some(p.new_paid_cents.0)
            {
                return Ok(false);
            }
            p.client_id = l.get("client_id");
            p.completed = p.new_remaining_cents.0 == 0;
            p.deduct_stock = p.completed && !l.get::<bool, _>("stock_already_deducted");
            p.delete_client=p.completed && !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM layaways WHERE client_id=$1 AND id<>$2 AND status='open')").bind(p.client_id).bind(p.layaway_id).fetch_one(&mut **tx).await?;
            true
        }
    })
}

pub async fn push_events(
    auth: AuthenticatedStore,
    State(state): State<AppState>,
    Json(req): Json<PushEventsRequest>,
) -> Result<Json<PushEventsResponse>, SyncApiError> {
    if req.protocol_version < SYNC_PROTOCOL_VERSION {
        return Err(SyncApiError::upgrade_required(format!(
            "sync protocol version {} is outdated; minimum supported version is {SYNC_PROTOCOL_VERSION}",
            req.protocol_version
        )));
    }
    if req.store_id != auth.store_id {
        return Err(SyncApiError::forbidden(
            "push store_id does not match authenticated store",
        ));
    }

    for envelope in &req.events {
        if envelope.origin_store_id != auth.store_id {
            return Err(SyncApiError::forbidden(
                "event origin_store_id does not match authenticated store",
            ));
        }
        if envelope.origin_role != auth.role {
            return Err(SyncApiError::forbidden(
                "event origin_role does not match authenticated store role",
            ));
        }
        if !matches!(envelope.event, SyncEvent::ExchangeCompleted(_)) {
            if let Err(err) = validate_event_authority(auth.role, &envelope.event) {
                return Err(SyncApiError::forbidden(err.to_string()));
            }
        }
    }

    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|e| SyncApiError::internal(format!("begin tx failed: {e}")))?;

    let mut results = Vec::with_capacity(req.events.len());
    for mut envelope in req.events {
        let actor = envelope.auth.as_ref().map(|a| a.actor_id);
        let version = envelope.auth.as_ref().map(|a| a.version);
        let id = envelope.event_id;
        let existing=sqlx::query_scalar::<_,i64>("SELECT server_seq FROM sync_events WHERE event_id=$1 AND origin_store_id=$2 AND actor_id IS NOT DISTINCT FROM $3").bind(id).bind(auth.store_id).bind(actor).fetch_optional(&mut *tx).await?;
        if existing.is_some() {
            results.push(PushEventResult {
                event_id: id,
                status: PushEventStatus::Duplicate,
                server_seq: existing,
                error: None,
            });
            continue;
        }
        if sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM disputed_events WHERE event_id=$1)",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?
            || !authorize(&mut tx, &mut envelope).await?
        {
            let reason =
                "Evento sin autorización vigente o datos incompatibles. Requiere conciliación.";
            let origin_role_str = match envelope.origin_role {
                StoreRole::Master => "master",
                StoreRole::Satellite => "satellite",
            };
            sqlx::query("INSERT INTO disputed_events(event_id,store_id,claimed_actor,payload,reason,origin_role,occurred_at,grant_version) VALUES($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT DO NOTHING")
            .bind(id).bind(auth.store_id).bind(actor).bind(serde_json::to_value(&envelope.event).unwrap()).bind(reason).bind(origin_role_str).bind(envelope.occurred_at).bind(version).execute(&mut *tx).await?;
            results.push(PushEventResult {
                event_id: id,
                status: PushEventStatus::Quarantined,
                server_seq: None,
                error: Some(reason.into()),
            });
            continue;
        }
        let role_str = match envelope.origin_role {
            StoreRole::Master => "master",
            StoreRole::Satellite => "satellite",
        };
        let event_type = envelope.event.event_type_name();
        let payload_json = serde_json::to_value(&envelope.event)
            .map_err(|e| SyncApiError::bad_request(format!("serialize event failed: {e}")))?;

        let inserted_seq: Option<i64> = sqlx::query_scalar(
            "INSERT INTO sync_events (event_id, origin_store_id, origin_role, event_type, payload_json, occurred_at, actor_id, grant_version)
             VALUES ($1, $2, $3, $4, $5, $6,$7,$8)
             ON CONFLICT (event_id) DO NOTHING
             RETURNING server_seq",
        )
        .bind(envelope.event_id)
        .bind(envelope.origin_store_id)
        .bind(role_str)
        .bind(event_type)
        .bind(&payload_json)
        .bind(envelope.occurred_at)
        .bind(actor).bind(version)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| SyncApiError::internal(format!("insert sync_events failed: {e}")))?;

        if let Some(seq) = inserted_seq {
            apply_event_projection(&mut tx, &envelope)
                .await
                .map_err(|e| SyncApiError::internal(format!("projection failed: {e}")))?;
            results.push(PushEventResult {
                event_id: envelope.event_id,
                status: PushEventStatus::Accepted,
                server_seq: Some(seq),
                error: None,
            });
        } else {
            let existing_seq: Option<i64> =
                sqlx::query_scalar("SELECT server_seq FROM sync_events WHERE event_id = $1 AND origin_store_id=$2 AND actor_id IS NOT DISTINCT FROM $3")
                    .bind(envelope.event_id).bind(auth.store_id).bind(actor)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(|e| SyncApiError::internal(format!("lookup duplicate failed: {e}")))?;
            results.push(PushEventResult {
                event_id: envelope.event_id,
                status: if existing_seq.is_some() {
                    PushEventStatus::Duplicate
                } else {
                    PushEventStatus::Rejected
                },
                server_seq: existing_seq,
                error: if existing_seq.is_some() {
                    None
                } else {
                    Some("Event ID already used by another principal".into())
                },
            });
        }
    }

    sqlx::query("UPDATE stores SET last_sync_at = NOW() WHERE id = $1")
        .bind(auth.store_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| SyncApiError::internal(format!("update last_sync_at failed: {e}")))?;

    tx.commit()
        .await
        .map_err(|e| SyncApiError::internal(format!("commit tx failed: {e}")))?;

    Ok(Json(PushEventsResponse {
        results,
        server_time: Utc::now(),
    }))
}

pub async fn pull_events(
    auth: AuthenticatedStore,
    State(state): State<AppState>,
    Query(query): Query<PullEventsQuery>,
) -> Result<Json<PullEventsResponse>, SyncApiError> {
    if let Some(qid) = query.store_id {
        if qid != auth.store_id {
            return Err(SyncApiError::forbidden(
                "query store_id does not match authenticated store",
            ));
        }
    }

    sqlx::query("UPDATE stores SET last_sync_at = NOW() WHERE id = $1")
        .bind(auth.store_id)
        .execute(&state.pool)
        .await
        .map_err(|e| SyncApiError::internal(format!("update last_sync_at failed: {e}")))?;

    let limit = query.limit.unwrap_or(500).clamp(1, 1000);
    let fetch_limit = limit + 1;

    let rows = sqlx::query(
        "SELECT server_seq, event_id, origin_store_id, origin_role, payload_json, occurred_at, received_at
         FROM sync_events
         WHERE server_seq > $1
           AND (origin_store_id <> $2 OR ($4 AND event_type='inventory_adjusted'))
         ORDER BY server_seq ASC
         LIMIT $3",
    )
    .bind(query.since_seq)
    .bind(auth.store_id)
    .bind(fetch_limit)
    .bind(query.include_local_adjustments)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| SyncApiError::internal(format!("pull query failed: {e}")))?;

    let has_more = rows.len() as i64 > limit;
    let take_count = rows.len().min(limit as usize);

    let mut events = Vec::with_capacity(take_count);
    for row in rows.into_iter().take(take_count) {
        let server_seq: i64 = row
            .try_get("server_seq")
            .map_err(|e| SyncApiError::internal(format!("row server_seq: {e}")))?;
        let event_id: Uuid = row
            .try_get("event_id")
            .map_err(|e| SyncApiError::internal(format!("row event_id: {e}")))?;
        let origin_store_id: Uuid = row
            .try_get("origin_store_id")
            .map_err(|e| SyncApiError::internal(format!("row origin_store_id: {e}")))?;
        let origin_role_str: String = row
            .try_get("origin_role")
            .map_err(|e| SyncApiError::internal(format!("row origin_role: {e}")))?;
        let payload_json: serde_json::Value = row
            .try_get("payload_json")
            .map_err(|e| SyncApiError::internal(format!("row payload_json: {e}")))?;
        let occurred_at: DateTime<Utc> = row
            .try_get("occurred_at")
            .map_err(|e| SyncApiError::internal(format!("row occurred_at: {e}")))?;
        let received_at: DateTime<Utc> = row
            .try_get("received_at")
            .map_err(|e| SyncApiError::internal(format!("row received_at: {e}")))?;

        let origin_role =
            parse_store_role(&origin_role_str).map_err(|e| SyncApiError::internal(e.message))?;
        let event: SyncEvent = serde_json::from_value(payload_json)
            .map_err(|e| SyncApiError::internal(format!("decode payload_json: {e}")))?;

        events.push(ServerSyncEvent {
            server_seq,
            envelope: SyncEnvelope {
                auth: None,
                event_id,
                origin_store_id,
                origin_role,
                occurred_at,
                event,
            },
            received_at,
        });
    }

    // Advance only to a row obtained in this query. A separate MAX query
    // could include events committed after this page was read.
    let latest_seq = events
        .last()
        .map(|e| e.server_seq)
        .unwrap_or(query.since_seq);

    let archive_revisions = load_archive_revisions(&state.pool).await?;
    let store_freshness = load_store_freshness(&state.pool).await?;

    Ok(Json(PullEventsResponse {
        events,
        latest_seq,
        has_more,
        archive_revisions,
        store_freshness,
    }))
}

async fn load_archive_revisions(pool: &sqlx::PgPool) -> Result<BTreeMap<Uuid, i64>, SyncApiError> {
    let rows =
        sqlx::query("SELECT store_id, value_json FROM app_settings WHERE key = 'archive_revision'")
            .fetch_all(pool)
            .await
            .map_err(|e| SyncApiError::internal(format!("archive_revisions query failed: {e}")))?;

    let mut revisions = BTreeMap::new();
    for row in rows {
        let store_id: Uuid = row
            .try_get("store_id")
            .map_err(|e| SyncApiError::internal(format!("archive_revision store_id: {e}")))?;
        let value_json: serde_json::Value = row
            .try_get("value_json")
            .map_err(|e| SyncApiError::internal(format!("archive_revision value_json: {e}")))?;
        if let Some(rev) = value_json.as_i64() {
            revisions.insert(store_id, rev);
        }
    }
    Ok(revisions)
}

async fn load_store_freshness(pool: &sqlx::PgPool) -> Result<Vec<StoreFreshnessDto>, SyncApiError> {
    let rows = sqlx::query(
        "SELECT id, code, name, last_sync_at,
                (last_sync_at IS NULL OR last_sync_at < NOW() - INTERVAL '2 hours') AS is_stale
         FROM stores
         WHERE is_active = TRUE
         ORDER BY code ASC",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| SyncApiError::internal(format!("store_freshness query failed: {e}")))?;

    let mut freshness = Vec::with_capacity(rows.len());
    for row in rows {
        let store_id: Uuid = row
            .try_get("id")
            .map_err(|e| SyncApiError::internal(format!("freshness store id: {e}")))?;
        let store_code: String = row
            .try_get("code")
            .map_err(|e| SyncApiError::internal(format!("freshness store code: {e}")))?;
        let store_name: String = row
            .try_get("name")
            .map_err(|e| SyncApiError::internal(format!("freshness store name: {e}")))?;
        let last_sync_at: Option<DateTime<Utc>> = row
            .try_get("last_sync_at")
            .map_err(|e| SyncApiError::internal(format!("freshness last_sync_at: {e}")))?;
        let is_stale: bool = row
            .try_get("is_stale")
            .map_err(|e| SyncApiError::internal(format!("freshness is_stale: {e}")))?;
        freshness.push(StoreFreshnessDto {
            store_id: store_id.to_string(),
            store_code,
            store_name,
            last_sync_at: last_sync_at.map(|ts| ts.to_rfc3339()),
            is_stale,
        });
    }
    Ok(freshness)
}

pub async fn archive_catchup(
    _auth: AuthenticatedStore,
    State(state): State<AppState>,
    Query(query): Query<ArchiveCatchupQuery>,
) -> Result<Json<ArchiveCatchupResponse>, SyncApiError> {
    if query.cursor_sold_at.is_some() != query.cursor_ticket_id.is_some() {
        return Err(SyncApiError::bad_request(
            "cursor_sold_at and cursor_ticket_id must be provided together",
        ));
    }

    let limit = query.limit.unwrap_or(500).clamp(1, 2000);
    let fetch_limit = limit + 1;

    let revision: i64 = sqlx::query_scalar::<_, serde_json::Value>(
        "SELECT value_json FROM app_settings WHERE store_id = $1 AND key = 'archive_revision'",
    )
    .bind(query.store_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| SyncApiError::internal(format!("archive_revision lookup failed: {e}")))?
    .and_then(|v| v.as_i64())
    .unwrap_or(0);

    let ticket_rows =
        match (query.cursor_sold_at, query.cursor_ticket_id) {
            (Some(cursor_sold_at), Some(cursor_ticket_id)) => sqlx::query(
                "SELECT id, store_id, ticket_number, subtotal_cents, discount_cents, total_cents,
                        sold_at, status, is_readonly_archive
                 FROM sales_tickets
                 WHERE store_id = $1 AND (sold_at, id) > ($2, $3)
                 ORDER BY sold_at ASC, id ASC
                 LIMIT $4",
            )
            .bind(query.store_id)
            .bind(cursor_sold_at)
            .bind(cursor_ticket_id)
            .bind(fetch_limit)
            .fetch_all(&state.pool)
            .await,
            _ => sqlx::query(
                "SELECT id, store_id, ticket_number, subtotal_cents, discount_cents, total_cents,
                        sold_at, status, is_readonly_archive
                 FROM sales_tickets
                 WHERE store_id = $1
                 ORDER BY sold_at ASC, id ASC
                 LIMIT $2",
            )
            .bind(query.store_id)
            .bind(fetch_limit)
            .fetch_all(&state.pool)
            .await,
        }
        .map_err(|e| SyncApiError::internal(format!("archive tickets query failed: {e}")))?;

    let has_more = ticket_rows.len() as i64 > limit;
    let take_count = ticket_rows.len().min(limit as usize);
    let ticket_rows: Vec<_> = ticket_rows.into_iter().take(take_count).collect();

    let mut ticket_ids = Vec::with_capacity(ticket_rows.len());
    for row in &ticket_rows {
        let id: Uuid = row
            .try_get("id")
            .map_err(|e| SyncApiError::internal(format!("ticket id: {e}")))?;
        ticket_ids.push(id);
    }

    let mut items_by_ticket: HashMap<Uuid, Vec<ArchiveTicketItemDto>> = HashMap::new();
    let mut payments_by_ticket: HashMap<Uuid, Vec<ArchiveMixedPaymentDto>> = HashMap::new();
    if !ticket_ids.is_empty() {
        let item_rows = sqlx::query(
            "SELECT ticket_id, product_id, barcode_snapshot, product_name_snapshot,
                    quantity, unit_price_cents, discount_cents, line_total_cents
             FROM sales_ticket_items
             WHERE ticket_id = ANY($1)
             ORDER BY id ASC",
        )
        .bind(&ticket_ids)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| SyncApiError::internal(format!("archive ticket items query failed: {e}")))?;
        for row in item_rows {
            let ticket_id: Uuid = row
                .try_get("ticket_id")
                .map_err(|e| SyncApiError::internal(format!("item ticket_id: {e}")))?;
            items_by_ticket
                .entry(ticket_id)
                .or_default()
                .push(ArchiveTicketItemDto {
                    product_id: row
                        .try_get("product_id")
                        .map_err(|e| SyncApiError::internal(format!("item product_id: {e}")))?,
                    barcode_snapshot: row
                        .try_get("barcode_snapshot")
                        .map_err(|e| SyncApiError::internal(format!("item barcode: {e}")))?,
                    product_name_snapshot: row
                        .try_get("product_name_snapshot")
                        .map_err(|e| SyncApiError::internal(format!("item product_name: {e}")))?,
                    quantity: row
                        .try_get("quantity")
                        .map_err(|e| SyncApiError::internal(format!("item quantity: {e}")))?,
                    unit_price_cents: Money(
                        row.try_get("unit_price_cents")
                            .map_err(|e| SyncApiError::internal(format!("item unit_price: {e}")))?,
                    ),
                    discount_cents: Money(
                        row.try_get("discount_cents")
                            .map_err(|e| SyncApiError::internal(format!("item discount: {e}")))?,
                    ),
                    line_total_cents: Money(
                        row.try_get("line_total_cents")
                            .map_err(|e| SyncApiError::internal(format!("item line_total: {e}")))?,
                    ),
                });
        }

        let payment_rows = sqlx::query(
            "SELECT ticket_id, payment_method, amount_cents, tendered_cents, change_cents, reference
             FROM sales_mixed_payments
             WHERE ticket_id = ANY($1)
             ORDER BY id ASC",
        )
        .bind(&ticket_ids)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| SyncApiError::internal(format!("archive payments query failed: {e}")))?;
        for row in payment_rows {
            let ticket_id: Uuid = row
                .try_get("ticket_id")
                .map_err(|e| SyncApiError::internal(format!("payment ticket_id: {e}")))?;
            payments_by_ticket
                .entry(ticket_id)
                .or_default()
                .push(ArchiveMixedPaymentDto {
                    payment_method: row
                        .try_get("payment_method")
                        .map_err(|e| SyncApiError::internal(format!("payment method: {e}")))?,
                    amount_cents: Money(
                        row.try_get("amount_cents")
                            .map_err(|e| SyncApiError::internal(format!("payment amount: {e}")))?,
                    ),
                    tendered_cents: Money(
                        row.try_get("tendered_cents").map_err(|e| {
                            SyncApiError::internal(format!("payment tendered: {e}"))
                        })?,
                    ),
                    change_cents: Money(
                        row.try_get("change_cents")
                            .map_err(|e| SyncApiError::internal(format!("payment change: {e}")))?,
                    ),
                    reference: row
                        .try_get("reference")
                        .map_err(|e| SyncApiError::internal(format!("payment reference: {e}")))?,
                });
        }
    }

    let mut tickets = Vec::with_capacity(ticket_rows.len());
    for row in &ticket_rows {
        let ticket_id: Uuid = row
            .try_get("id")
            .map_err(|e| SyncApiError::internal(format!("ticket id: {e}")))?;
        tickets.push(ArchiveTicketDto {
            ticket_id,
            store_id: row
                .try_get("store_id")
                .map_err(|e| SyncApiError::internal(format!("ticket store_id: {e}")))?,
            ticket_number: row
                .try_get("ticket_number")
                .map_err(|e| SyncApiError::internal(format!("ticket number: {e}")))?,
            subtotal_cents: Money(
                row.try_get("subtotal_cents")
                    .map_err(|e| SyncApiError::internal(format!("ticket subtotal: {e}")))?,
            ),
            discount_cents: Money(
                row.try_get("discount_cents")
                    .map_err(|e| SyncApiError::internal(format!("ticket discount: {e}")))?,
            ),
            total_cents: Money(
                row.try_get("total_cents")
                    .map_err(|e| SyncApiError::internal(format!("ticket total: {e}")))?,
            ),
            sold_at: row
                .try_get("sold_at")
                .map_err(|e| SyncApiError::internal(format!("ticket sold_at: {e}")))?,
            voided: row.get::<String, _>("status") == "voided",
            is_readonly_archive: row
                .try_get("is_readonly_archive")
                .map_err(|e| SyncApiError::internal(format!("ticket archive flag: {e}")))?,
            items: items_by_ticket.remove(&ticket_id).unwrap_or_default(),
            payments: payments_by_ticket.remove(&ticket_id).unwrap_or_default(),
        });
    }

    let (next_cursor_sold_at, next_cursor_ticket_id) = if has_more {
        tickets
            .last()
            .map(|t| (Some(t.sold_at), Some(t.ticket_id)))
            .unwrap_or((None, None))
    } else {
        (None, None)
    };

    let include_snapshot = !has_more || query.include_snapshot == Some(true);
    let (inventory, layaways) = if include_snapshot {
        let inv_rows = sqlx::query(
            "SELECT si.store_id, si.product_id, si.quantity AS stock_qty,
                    COALESCE(holds.reserved, 0)::bigint AS reserved_qty, si.updated_at
             FROM store_inventory si
             LEFT JOIN (
                 SELECT li.product_id,
                        SUM(CASE WHEN NOT l.stock_already_deducted THEN li.quantity ELSE 0 END) AS reserved
                 FROM layaway_items li
                 JOIN layaways l ON l.id = li.layaway_id
                 WHERE l.status = 'open' AND l.store_id = $1
                 GROUP BY li.product_id
             ) holds ON holds.product_id = si.product_id
             WHERE si.store_id = $1
             ORDER BY si.product_id ASC",
        )
        .bind(query.store_id)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| SyncApiError::internal(format!("archive inventory query failed: {e}")))?;

        let mut inventory = Vec::with_capacity(inv_rows.len());
        for row in inv_rows {
            inventory.push(ArchiveInventoryRowDto {
                store_id: row
                    .try_get("store_id")
                    .map_err(|e| SyncApiError::internal(format!("inv store_id: {e}")))?,
                product_id: row
                    .try_get("product_id")
                    .map_err(|e| SyncApiError::internal(format!("inv product_id: {e}")))?,
                stock_qty: row
                    .try_get("stock_qty")
                    .map_err(|e| SyncApiError::internal(format!("inv stock_qty: {e}")))?,
                reserved_qty: row
                    .try_get("reserved_qty")
                    .map_err(|e| SyncApiError::internal(format!("inv reserved_qty: {e}")))?,
                updated_at: row
                    .try_get("updated_at")
                    .map_err(|e| SyncApiError::internal(format!("inv updated_at: {e}")))?,
            });
        }

        let layaway_rows = sqlx::query(
            "SELECT l.id, l.store_id, l.client_id, l.client_name_snapshot,
                    COALESCE(l.client_phone_snapshot, c.phone) AS client_phone,
                    l.ticket_number, l.status, l.total_cents, l.paid_cents, l.remaining_cents,
                    l.stock_already_deducted, l.opened_at, l.updated_at
             FROM layaways l
             LEFT JOIN clients c ON c.id = l.client_id
             WHERE l.store_id = $1 AND l.status IN ('open', 'paid')
             ORDER BY l.opened_at ASC, l.id ASC",
        )
        .bind(query.store_id)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| SyncApiError::internal(format!("archive layaways query failed: {e}")))?;

        let mut layaway_ids = Vec::with_capacity(layaway_rows.len());
        for row in &layaway_rows {
            let id: Uuid = row
                .try_get("id")
                .map_err(|e| SyncApiError::internal(format!("layaway id: {e}")))?;
            layaway_ids.push(id);
        }

        let mut layaway_items_map: HashMap<Uuid, Vec<ArchiveLayawayItemDto>> = HashMap::new();
        if !layaway_ids.is_empty() {
            let li_rows = sqlx::query(
                "SELECT layaway_id, product_id, barcode_snapshot, product_name_snapshot,
                        quantity, unit_price_cents, line_total_cents, size_snapshot, color_snapshot
                 FROM layaway_items
                 WHERE layaway_id = ANY($1)
                 ORDER BY id ASC",
            )
            .bind(&layaway_ids)
            .fetch_all(&state.pool)
            .await
            .map_err(|e| {
                SyncApiError::internal(format!("archive layaway items query failed: {e}"))
            })?;
            for row in li_rows {
                let layaway_id: Uuid = row
                    .try_get("layaway_id")
                    .map_err(|e| SyncApiError::internal(format!("li layaway_id: {e}")))?;
                layaway_items_map
                    .entry(layaway_id)
                    .or_default()
                    .push(ArchiveLayawayItemDto {
                        product_id: row
                            .try_get("product_id")
                            .map_err(|e| SyncApiError::internal(format!("li product_id: {e}")))?,
                        barcode_snapshot: row
                            .try_get("barcode_snapshot")
                            .map_err(|e| SyncApiError::internal(format!("li barcode: {e}")))?,
                        product_name_snapshot: row
                            .try_get("product_name_snapshot")
                            .map_err(|e| SyncApiError::internal(format!("li product_name: {e}")))?,
                        quantity: row
                            .try_get("quantity")
                            .map_err(|e| SyncApiError::internal(format!("li quantity: {e}")))?,
                        unit_price_cents: Money(
                            row.try_get("unit_price_cents").map_err(|e| {
                                SyncApiError::internal(format!("li unit_price: {e}"))
                            })?,
                        ),
                        line_total_cents: Money(
                            row.try_get("line_total_cents").map_err(|e| {
                                SyncApiError::internal(format!("li line_total: {e}"))
                            })?,
                        ),
                        size_snapshot: row
                            .try_get("size_snapshot")
                            .map_err(|e| SyncApiError::internal(format!("li size: {e}")))?,
                        color_snapshot: row
                            .try_get("color_snapshot")
                            .map_err(|e| SyncApiError::internal(format!("li color: {e}")))?,
                    });
            }
        }

        let mut layaways = Vec::with_capacity(layaway_rows.len());
        for row in layaway_rows {
            let layaway_id: Uuid = row
                .try_get("id")
                .map_err(|e| SyncApiError::internal(format!("layaway id: {e}")))?;
            let client_id: Option<Uuid> = row
                .try_get("client_id")
                .map_err(|e| SyncApiError::internal(format!("layaway client_id: {e}")))?;
            layaways.push(ArchiveLayawayDto {
                layaway_id,
                store_id: row
                    .try_get("store_id")
                    .map_err(|e| SyncApiError::internal(format!("layaway store_id: {e}")))?,
                client_id: client_id.unwrap_or_else(Uuid::nil),
                client_name_snapshot: row
                    .try_get("client_name_snapshot")
                    .map_err(|e| SyncApiError::internal(format!("layaway client_name: {e}")))?,
                client_phone: row
                    .try_get("client_phone")
                    .map_err(|e| SyncApiError::internal(format!("layaway client_phone: {e}")))?,
                ticket_number: row
                    .try_get("ticket_number")
                    .map_err(|e| SyncApiError::internal(format!("layaway ticket_number: {e}")))?,
                status: row
                    .try_get("status")
                    .map_err(|e| SyncApiError::internal(format!("layaway status: {e}")))?,
                total_cents: Money(
                    row.try_get("total_cents")
                        .map_err(|e| SyncApiError::internal(format!("layaway total: {e}")))?,
                ),
                paid_cents: Money(
                    row.try_get("paid_cents")
                        .map_err(|e| SyncApiError::internal(format!("layaway paid: {e}")))?,
                ),
                remaining_cents: Money(
                    row.try_get("remaining_cents")
                        .map_err(|e| SyncApiError::internal(format!("layaway remaining: {e}")))?,
                ),
                stock_already_deducted: row
                    .try_get("stock_already_deducted")
                    .map_err(|e| SyncApiError::internal(format!("layaway stock flag: {e}")))?,
                opened_at: row
                    .try_get("opened_at")
                    .map_err(|e| SyncApiError::internal(format!("layaway opened_at: {e}")))?,
                updated_at: row
                    .try_get("updated_at")
                    .map_err(|e| SyncApiError::internal(format!("layaway updated_at: {e}")))?,
                items: layaway_items_map.remove(&layaway_id).unwrap_or_default(),
            });
        }

        (inventory, layaways)
    } else {
        (Vec::new(), Vec::new())
    };

    // A final legacy export can introduce barcodes that never appeared in the live event log.
    let mut product_ids: Vec<_> = tickets
        .iter()
        .flat_map(|t| t.items.iter().map(|i| i.product_id))
        .collect();
    product_ids.extend(inventory.iter().map(|i| i.product_id));
    product_ids.extend(
        layaways
            .iter()
            .flat_map(|l| l.items.iter().map(|i| i.product_id)),
    );
    let products = sqlx::query_scalar::<_, sqlx::types::Json<ProductUpsertPayload>>(
        "SELECT to_jsonb(p) || jsonb_build_object('product_id', p.id, 'department_name', d.name)
         FROM products p LEFT JOIN departments d ON d.id=p.department_id
         WHERE p.id = ANY($1)",
    )
    .bind(product_ids)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| SyncApiError::internal(format!("archive catalog lookup failed: {e}")))?
    .into_iter()
    .map(|p| p.0)
    .collect();

    Ok(Json(ArchiveCatchupResponse {
        store_id: query.store_id,
        revision,
        has_more,
        next_cursor_sold_at,
        next_cursor_ticket_id,
        tickets,
        products,
        inventory,
        layaways,
    }))
}

pub async fn apply_event_projection(
    tx: &mut Transaction<'_, Postgres>,
    envelope: &SyncEnvelope,
) -> Result<(), sqlx::Error> {
    match &envelope.event {
        SyncEvent::ProductUpserted(p) => project_product_upserted(tx, p).await,
        SyncEvent::PriceUpdated(p) => project_price_updated(tx, envelope.event_id, p).await,
        SyncEvent::DepartmentUpserted(p) => project_department_upserted(tx, p).await,
        SyncEvent::PromotionUpserted(p) => project_promotion_upserted(tx, p).await,
        SyncEvent::SaleCompleted(p) => {
            project_sale_completed(tx, envelope.event_id, envelope.origin_store_id, p).await
        }
        SyncEvent::ExchangeCompleted(p) => {
            project_exchange_completed(tx, envelope.event_id, envelope.origin_store_id, p).await
        }
        SyncEvent::ClientUpserted(p) => {
            sqlx::query("INSERT INTO clients(id,store_id,full_name,phone,notes) VALUES($1,$2,$3,$4,$5) ON CONFLICT(id) DO UPDATE SET full_name=excluded.full_name,phone=excluded.phone,notes=excluded.notes,updated_at=now() WHERE clients.store_id=excluded.store_id")
                .bind(p.client_id).bind(p.store_id).bind(&p.full_name).bind(&p.phone).bind(&p.notes).execute(&mut **tx).await?;
            Ok(())
        }
        SyncEvent::LayawayCancelled(p) => {
            let items = sqlx::query(
                "SELECT product_id, quantity FROM layaway_items WHERE layaway_id=$1 ORDER BY id",
            )
            .bind(p.layaway_id)
            .fetch_all(&mut **tx)
            .await?;
            let closed_reason = p.reason.as_deref().unwrap_or("cancelled");
            let closed_by_cashier_id = p
                .cashier_id
                .or_else(|| envelope.auth.as_ref().map(|a| a.actor_id));
            let has_items = !items.is_empty();
            let restore = sqlx::query_scalar::<_, bool>(
                "UPDATE layaways
                 SET status='cancelled',
                     closed_reason=$4,
                     closed_at=$3,
                     closed_by_cashier_id=$5,
                     closed_by_name=$6,
                     closed_stock_effect=CASE
                         WHEN NOT $7 THEN 'no_stock_change'
                         WHEN stock_already_deducted THEN 'restored_deducted_stock'
                         ELSE 'reservation_released'
                     END,
                     updated_at=$3
                 WHERE id=$1 AND store_id=$2 AND status='open'
                 RETURNING stock_already_deducted",
            )
            .bind(p.layaway_id)
            .bind(p.store_id)
            .bind(p.cancelled_at)
            .bind(closed_reason)
            .bind(closed_by_cashier_id)
            .bind(&p.cashier_name)
            .bind(has_items)
            .fetch_optional(&mut **tx)
            .await?;
            if restore == Some(true) {
                for (i, item) in items.iter().enumerate() {
                    apply_inventory_delta_row(
                        tx,
                        Uuid::new_v5(&envelope.event_id, format!("cancel:{i}").as_bytes()),
                        p.store_id,
                        envelope.origin_store_id,
                        item.get("product_id"),
                        item.get("quantity"),
                        "layaway_cancelled",
                        Some(p.layaway_id),
                        envelope.auth.as_ref().map(|a| a.actor_id),
                    )
                    .await?;
                }
            }
            Ok(())
        }
        SyncEvent::LayawayOpened(p) => project_layaway_opened(tx, envelope.event_id, p).await,
        SyncEvent::LayawayPaymentRecorded(p) => {
            project_layaway_payment(tx, envelope.event_id, envelope.origin_store_id, p).await
        }
        SyncEvent::InventoryAdjusted(p) => {
            project_inventory_adjusted(tx, envelope.event_id, envelope.origin_store_id, p).await
        }
        SyncEvent::CorteClosed(p) => project_corte_closed(tx, p).await,
        SyncEvent::CashMovementRecorded(p) => project_cash_movement(tx, p).await,
        SyncEvent::NextShiftFloatRecorded(p) => project_next_shift_float(tx, p).await,
        SyncEvent::UnverifiableLegacy(_) => Ok(()),
    }
}

async fn resolve_existing_cashier(
    tx: &mut Transaction<'_, Postgres>,
    cashier_id: Option<Uuid>,
) -> Result<Option<Uuid>, sqlx::Error> {
    let Some(id) = cashier_id else {
        return Ok(None);
    };
    let exists: Option<Uuid> = sqlx::query_scalar("SELECT id FROM cashiers WHERE id = $1 LIMIT 1")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(exists)
}

async fn apply_inventory_delta_row(
    tx: &mut Transaction<'_, Postgres>,
    movement_event_id: Uuid,
    store_id: Uuid,
    authorized_by_store_id: Uuid,
    product_id: Uuid,
    delta: i64,
    reason: &str,
    reference_id: Option<Uuid>,
    cashier_id: Option<Uuid>,
) -> Result<(), sqlx::Error> {
    let valid_cashier = resolve_existing_cashier(tx, cashier_id).await?;
    let inserted: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO inventory_movements (id, event_id, store_id, product_id, delta, reason, reference_id, authorized_by_store_id, cashier_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
         ON CONFLICT (event_id) DO NOTHING
         RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(movement_event_id)
    .bind(store_id)
    .bind(product_id)
    .bind(delta)
    .bind(reason)
    .bind(reference_id)
    .bind(authorized_by_store_id)
    .bind(valid_cashier)
    .fetch_optional(&mut **tx)
    .await?;

    if inserted.is_some() {
        sqlx::query(
            "INSERT INTO store_inventory (store_id, product_id, quantity)
             VALUES ($1, $2, $3)
             ON CONFLICT (store_id, product_id) DO UPDATE
             SET quantity = store_inventory.quantity + EXCLUDED.quantity,
                 updated_at = NOW()",
        )
        .bind(store_id)
        .bind(product_id)
        .bind(delta)
        .execute(&mut **tx)
        .await?;
    }

    Ok(())
}

async fn project_product_upserted(
    tx: &mut Transaction<'_, Postgres>,
    p: &ProductUpsertPayload,
) -> Result<(), sqlx::Error> {
    let department: Option<Uuid> = if let (Some(id), Some(name)) =
        (p.department_id, p.department_name.as_deref())
    {
        sqlx::query("INSERT INTO departments(id,name,updated_at) VALUES($1,$2,now()) ON CONFLICT DO NOTHING").bind(id).bind(name).execute(&mut **tx).await?;
        Some(
            sqlx::query_scalar(
                "SELECT id FROM departments WHERE id=$1 OR name=$2 ORDER BY id=$1 DESC LIMIT 1",
            )
            .bind(id)
            .bind(name)
            .fetch_one(&mut **tx)
            .await?,
        )
    } else if let Some(id) = p.department_id {
        sqlx::query_scalar("SELECT id FROM departments WHERE id = $1")
            .bind(id)
            .fetch_optional(&mut **tx)
            .await?
    } else {
        None
    };
    sqlx::query(
        "INSERT INTO products (
            id, barcode, sku, name, label_text, department_id, group_id, size, color,
            cost_cents, price_cents, wholesale_cents, wholesale_min_qty,
            tracks_inventory, min_stock, price_updated_at, price_updated_by_store_id, is_active,
            origin_type
         )
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19)
         ON CONFLICT (id) DO UPDATE SET
            barcode = EXCLUDED.barcode,
            sku = EXCLUDED.sku,
            name = EXCLUDED.name,
            label_text = EXCLUDED.label_text,
            department_id = EXCLUDED.department_id,
            group_id = EXCLUDED.group_id,
            size = EXCLUDED.size,
            color = EXCLUDED.color,
            cost_cents = EXCLUDED.cost_cents,
            price_cents = EXCLUDED.price_cents,
            wholesale_cents = EXCLUDED.wholesale_cents,
            wholesale_min_qty = EXCLUDED.wholesale_min_qty,
            tracks_inventory = EXCLUDED.tracks_inventory,
            min_stock = EXCLUDED.min_stock,
            price_updated_at = EXCLUDED.price_updated_at,
            price_updated_by_store_id = EXCLUDED.price_updated_by_store_id,
            is_active = EXCLUDED.is_active,
            origin_type = COALESCE(EXCLUDED.origin_type, products.origin_type),
            updated_at = NOW()",
    )
    .bind(p.product_id)
    .bind(&p.barcode)
    .bind(&p.sku)
    .bind(&p.name)
    .bind(&p.label_text)
    .bind(department)
    .bind(p.group_id)
    .bind(&p.size)
    .bind(&p.color)
    .bind(p.cost_cents.0)
    .bind(p.price_cents.0)
    .bind(p.wholesale_cents.0)
    .bind(p.wholesale_min_qty)
    .bind(p.tracks_inventory)
    .bind(p.min_stock)
    .bind(p.price_updated_at)
    .bind(p.price_updated_by_store_id)
    .bind(p.is_active)
    .bind(p.origin_type.map(|o| o.as_str()))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn project_price_updated(
    tx: &mut Transaction<'_, Postgres>,
    event_id: Uuid,
    p: &PriceUpdatePayload,
) -> Result<(), sqlx::Error> {
    let valid_cashier = resolve_existing_cashier(tx, p.changed_by_cashier_id).await?;

    sqlx::query(
        "INSERT INTO price_change_audit (
            id, product_id, old_price_cents, new_price_cents,
            old_wholesale_cents, new_wholesale_cents,
            changed_by_store_id, changed_by_cashier_id, changed_at, event_id
         )
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
         ON CONFLICT (event_id) DO NOTHING",
    )
    .bind(Uuid::new_v4())
    .bind(p.product_id)
    .bind(p.old_price_cents.0)
    .bind(p.new_price_cents.0)
    .bind(p.old_wholesale_cents.0)
    .bind(p.new_wholesale_cents.0)
    .bind(p.changed_by_store_id)
    .bind(valid_cashier)
    .bind(p.changed_at)
    .bind(event_id)
    .execute(&mut **tx)
    .await?;

    let existing = sqlx::query(
        "SELECT price_updated_at, price_updated_by_store_id FROM products WHERE id = $1",
    )
    .bind(p.product_id)
    .fetch_optional(&mut **tx)
    .await?;

    if let Some(row) = existing {
        let cur_at: DateTime<Utc> = row.try_get("price_updated_at")?;
        let cur_store: Option<Uuid> = row.try_get("price_updated_by_store_id")?;
        let cur_store_id = cur_store.unwrap_or(Uuid::nil());

        if should_apply_price_lww(cur_at, cur_store_id, p.changed_at, p.changed_by_store_id) {
            sqlx::query(
                "UPDATE products
                 SET price_cents = $2,
                     wholesale_cents = $3,
                     price_updated_at = $4,
                     price_updated_by_store_id = $5,
                     updated_at = NOW()
                 WHERE id = $1",
            )
            .bind(p.product_id)
            .bind(p.new_price_cents.0)
            .bind(p.new_wholesale_cents.0)
            .bind(p.changed_at)
            .bind(p.changed_by_store_id)
            .execute(&mut **tx)
            .await?;
        }
    }

    Ok(())
}

async fn project_department_upserted(
    tx: &mut Transaction<'_, Postgres>,
    p: &DepartmentUpsertPayload,
) -> Result<(), sqlx::Error> {
    let name_conflict: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM departments WHERE LOWER(name) = LOWER($1) AND id <> $2 LIMIT 1",
    )
    .bind(&p.name)
    .bind(p.department_id)
    .fetch_optional(&mut **tx)
    .await?;
    let explicit_origin = p.origin_type.map(|o| o.as_str());
    let insert_origin = p
        .origin_type
        .unwrap_or_else(|| default_origin_for_category(&p.name))
        .as_str();
    if let Some(existing_id) = name_conflict {
        sqlx::query(
            "UPDATE departments
             SET updated_at = $1, deleted_at = $2, origin_type = COALESCE($4, origin_type)
             WHERE id = $3",
        )
        .bind(p.updated_at)
        .bind(p.deleted_at)
        .bind(existing_id)
        .bind(explicit_origin)
        .execute(&mut **tx)
        .await?;
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO departments (id, name, updated_at, deleted_at, origin_type)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (id) DO UPDATE SET
            name = EXCLUDED.name,
            updated_at = EXCLUDED.updated_at,
            deleted_at = EXCLUDED.deleted_at,
            origin_type = COALESCE($6, departments.origin_type)",
    )
    .bind(p.department_id)
    .bind(&p.name)
    .bind(p.updated_at)
    .bind(p.deleted_at)
    .bind(insert_origin)
    .bind(explicit_origin)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn project_promotion_upserted(
    tx: &mut Transaction<'_, Postgres>,
    p: &PromotionUpsertPayload,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO promotions (
            id, name, promo_type, discount_bps, discount_cents,
            department_id, product_id, min_qty, starts_at, ends_at, is_active, updated_at
         )
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)
         ON CONFLICT (id) DO UPDATE SET
            name = EXCLUDED.name,
            promo_type = EXCLUDED.promo_type,
            discount_bps = EXCLUDED.discount_bps,
            discount_cents = EXCLUDED.discount_cents,
            department_id = EXCLUDED.department_id,
            product_id = EXCLUDED.product_id,
            min_qty = EXCLUDED.min_qty,
            starts_at = EXCLUDED.starts_at,
            ends_at = EXCLUDED.ends_at,
            is_active = EXCLUDED.is_active,
            updated_at = EXCLUDED.updated_at",
    )
    .bind(p.promotion_id)
    .bind(&p.name)
    .bind(&p.promo_type)
    .bind(p.discount_bps)
    .bind(p.discount_cents.0)
    .bind(p.department_id)
    .bind(p.product_id)
    .bind(p.min_qty)
    .bind(p.starts_at)
    .bind(p.ends_at)
    .bind(p.is_active)
    .bind(p.updated_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn project_sale_completed(
    tx: &mut Transaction<'_, Postgres>,
    event_id: Uuid,
    origin_store_id: Uuid,
    p: &SaleCompletedPayload,
) -> Result<(), sqlx::Error> {
    let valid_cashier = resolve_existing_cashier(tx, p.cashier_id).await?;
    let inserted: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO sales_tickets (
            id, store_id, ticket_number, cashier_id, subtotal_cents, discount_cents, total_cents, sold_at
         )
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8)
         ON CONFLICT (id) DO NOTHING
         RETURNING id",
    )
    .bind(p.ticket_id)
    .bind(p.store_id)
    .bind(&p.ticket_number)
    .bind(valid_cashier)
    .bind(p.subtotal_cents.0)
    .bind(p.discount_cents.0)
    .bind(p.total_cents.0)
    .bind(p.sold_at)
    .fetch_optional(&mut **tx)
    .await?;

    if inserted.is_some() {
        for (idx, item) in p.items.iter().enumerate() {
            sqlx::query(
                "INSERT INTO sales_ticket_items (
                    id, ticket_id, product_id, barcode_snapshot, product_name_snapshot,
                    quantity, unit_price_cents, discount_cents, line_total_cents, used_wholesale
                 )
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
            )
            .bind(Uuid::new_v4())
            .bind(p.ticket_id)
            .bind(item.product_id)
            .bind(&item.barcode_snapshot)
            .bind(&item.product_name_snapshot)
            .bind(item.quantity)
            .bind(item.unit_price_cents.0)
            .bind(item.discount_cents.0)
            .bind(item.line_total_cents.0)
            .bind(item.used_wholesale)
            .execute(&mut **tx)
            .await?;

            let item_event_id = Uuid::new_v5(
                &event_id,
                format!("sale:{idx}:{}", item.product_id).as_bytes(),
            );
            apply_inventory_delta_row(
                tx,
                item_event_id,
                p.store_id,
                origin_store_id,
                item.product_id,
                -item.quantity,
                "sale",
                Some(p.ticket_id),
                valid_cashier,
            )
            .await?;
        }

        for pay in &p.payments {
            sqlx::query(
                "INSERT INTO sales_mixed_payments (
                    id, ticket_id, payment_method, amount_cents, tendered_cents, change_cents, reference
                 )
                 VALUES ($1,$2,$3,$4,$5,$6,$7)",
            )
            .bind(Uuid::new_v4())
            .bind(p.ticket_id)
            .bind(&pay.payment_method)
            .bind(pay.amount_cents.0)
            .bind(pay.tendered_cents.0)
            .bind(pay.change_cents.0)
            .bind(&pay.reference)
            .execute(&mut **tx)
            .await?;
        }
    }

    Ok(())
}

async fn project_exchange_completed(
    tx: &mut Transaction<'_, Postgres>,
    event_id: Uuid,
    origin_store_id: Uuid,
    p: &ExchangeCompletedPayload,
) -> Result<(), sqlx::Error> {
    if let Some(sale) = &p.replacement_sale {
        project_sale_completed(tx, event_id, origin_store_id, sale).await?;
    }
    let settlement_str = serde_json::to_string(&p.settlement_type)
        .unwrap_or_else(|_| "\"charge_diff\"".to_string())
        .trim_matches('"')
        .to_string();

    let inserted: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO exchanges (
            id, store_id, original_ticket_id, new_ticket_id, no_receipt,
            pin_authorized_by, returned_total_cents, replacement_total_cents,
            settlement_type, difference_cents
         )
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)
         ON CONFLICT (id) DO NOTHING
         RETURNING id",
    )
    .bind(p.exchange_id)
    .bind(p.store_id)
    .bind(p.original_ticket_id)
    .bind(p.new_ticket_id)
    .bind(p.no_receipt)
    .bind(&p.pin_authorized_by)
    .bind(p.returned_total_cents.0)
    .bind(p.replacement_total_cents.0)
    .bind(settlement_str)
    .bind(p.difference_cents.0)
    .fetch_optional(&mut **tx)
    .await?;

    if inserted.is_some() {
        for (idx, item) in p.returned_items.iter().enumerate() {
            sqlx::query(
                "INSERT INTO exchange_returned_items (
                    id, exchange_id, product_id, barcode_snapshot, product_name_snapshot,
                    quantity, unit_price_cents, line_total_cents
                 )
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",
            )
            .bind(Uuid::new_v4())
            .bind(p.exchange_id)
            .bind(item.product_id)
            .bind(&item.barcode_snapshot)
            .bind(&item.product_name_snapshot)
            .bind(item.quantity)
            .bind(item.unit_price_cents.0)
            .bind(item.line_total_cents.0)
            .execute(&mut **tx)
            .await?;

            let item_event_id = Uuid::new_v5(
                &event_id,
                format!("exchange_in:{idx}:{}", item.product_id).as_bytes(),
            );
            apply_inventory_delta_row(
                tx,
                item_event_id,
                p.store_id,
                origin_store_id,
                item.product_id,
                item.quantity,
                "exchange_in",
                Some(p.exchange_id),
                None,
            )
            .await?;
        }
    }

    Ok(())
}

async fn project_layaway_opened(
    tx: &mut Transaction<'_, Postgres>,
    event_id: Uuid,
    p: &LayawayOpenedPayload,
) -> Result<(), sqlx::Error> {
    let valid_cashier = resolve_existing_cashier(tx, p.cashier_id).await?;
    sqlx::query(
        "INSERT INTO clients (id, store_id, full_name, phone)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(p.client_id)
    .bind(p.store_id)
    .bind(&p.client_name_snapshot)
    .bind(&p.client_phone)
    .execute(&mut **tx)
    .await?;

    let client_phone_snapshot = p
        .client_phone_snapshot
        .as_deref()
        .or(p.client_phone.as_deref());
    let inserted: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO layaways (
            id, store_id, client_id, client_name_snapshot, client_phone_snapshot, ticket_number,
            total_cents, paid_cents, remaining_cents, status, cashier_id, opened_at, paid_at, stock_already_deducted
         )
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,CASE WHEN $9=0 THEN 'paid' ELSE 'open' END,$10,$11,CASE WHEN $9=0 THEN $11 ELSE NULL END,$9=0)
         ON CONFLICT (id) DO NOTHING
         RETURNING id",
    )
    .bind(p.layaway_id)
    .bind(p.store_id)
    .bind(p.client_id)
    .bind(&p.client_name_snapshot)
    .bind(client_phone_snapshot)
    .bind(&p.ticket_number)
    .bind(p.total_cents.0)
    .bind(p.initial_payment_cents.0)
    .bind(p.remaining_cents.0)
    .bind(valid_cashier)
    .bind(p.opened_at)
    .fetch_optional(&mut **tx)
    .await?;

    if inserted.is_some() {
        for (idx, item) in p.items.iter().enumerate() {
            sqlx::query(
                "INSERT INTO layaway_items (
                    id, layaway_id, product_id, barcode_snapshot, product_name_snapshot,
                    quantity, unit_price_cents, line_total_cents, size_snapshot, color_snapshot
                 )
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
            )
            .bind(Uuid::new_v4())
            .bind(p.layaway_id)
            .bind(item.product_id)
            .bind(&item.barcode_snapshot)
            .bind(&item.product_name_snapshot)
            .bind(item.quantity)
            .bind(item.unit_price_cents.0)
            .bind(item.line_total_cents.0)
            .bind(&item.size_snapshot)
            .bind(&item.color_snapshot)
            .execute(&mut **tx)
            .await?;
            if p.remaining_cents.0 == 0 {
                apply_inventory_delta_row(
                    tx,
                    Uuid::new_v5(&event_id, format!("layaway_open:{idx}").as_bytes()),
                    p.store_id,
                    p.store_id,
                    item.product_id,
                    -item.quantity,
                    "layaway_complete",
                    Some(p.layaway_id),
                    valid_cashier,
                )
                .await?;
            }
        }
        if !p.initial_payments.is_empty() {
            for leg in &p.initial_payments {
                sqlx::query(
                    "INSERT INTO layaway_payments (
                        id, layaway_id, store_id, amount_cents, payment_method, reference,
                        cashier_id, paid_at, batch_id, tendered_cents, change_cents
                     )
                     VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)
                     ON CONFLICT (id) DO NOTHING",
                )
                .bind(leg.payment_id)
                .bind(p.layaway_id)
                .bind(p.store_id)
                .bind(leg.amount_cents.0)
                .bind(&leg.payment_method)
                .bind(&leg.reference)
                .bind(valid_cashier)
                .bind(p.opened_at)
                .bind(Some(event_id))
                .bind(leg.tendered_cents.0)
                .bind(leg.change_cents.0)
                .execute(&mut **tx)
                .await?;
            }
        } else if let Some(pay) = &p.initial_payment {
            sqlx::query(
                "INSERT INTO layaway_payments (
                    id, layaway_id, store_id, amount_cents, payment_method, reference,
                    cashier_id, paid_at, batch_id, tendered_cents, change_cents
                 )
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,0)
                 ON CONFLICT (id) DO NOTHING",
            )
            .bind(pay.payment_id)
            .bind(p.layaway_id)
            .bind(p.store_id)
            .bind(p.initial_payment_cents.0)
            .bind(&pay.payment_method)
            .bind(&pay.reference)
            .bind(valid_cashier)
            .bind(p.opened_at)
            .bind(Some(event_id))
            .bind(p.initial_payment_cents.0)
            .execute(&mut **tx)
            .await?;
        }
        if p.remaining_cents.0 == 0 {
            sqlx::query("DELETE FROM clients WHERE id=$1 AND NOT EXISTS(SELECT 1 FROM layaways WHERE client_id=$1 AND status='open')").bind(p.client_id).execute(&mut **tx).await?;
        }
    }

    Ok(())
}

async fn project_layaway_payment(
    tx: &mut Transaction<'_, Postgres>,
    event_id: Uuid,
    origin_store_id: Uuid,
    p: &LayawayPaymentPayload,
) -> Result<(), sqlx::Error> {
    let valid_cashier = resolve_existing_cashier(tx, p.cashier_id).await?;
    let batch_id = p.batch_id.or(Some(event_id));
    if !p.legs.is_empty() {
        for leg in &p.legs {
            sqlx::query(
                "INSERT INTO layaway_payments (
                    id, layaway_id, store_id, amount_cents, payment_method, reference,
                    cashier_id, paid_at, batch_id, tendered_cents, change_cents
                 )
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)
                 ON CONFLICT (id) DO NOTHING",
            )
            .bind(leg.payment_id)
            .bind(p.layaway_id)
            .bind(p.store_id)
            .bind(leg.amount_cents.0)
            .bind(&leg.payment_method)
            .bind(&leg.reference)
            .bind(valid_cashier)
            .bind(p.paid_at)
            .bind(batch_id)
            .bind(leg.tendered_cents.0)
            .bind(leg.change_cents.0)
            .execute(&mut **tx)
            .await?;
        }
    } else {
        sqlx::query(
            "INSERT INTO layaway_payments (
                id, layaway_id, store_id, amount_cents, payment_method, reference,
                cashier_id, paid_at, batch_id, tendered_cents, change_cents
             )
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,0)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(p.payment_id)
        .bind(p.layaway_id)
        .bind(p.store_id)
        .bind(p.amount_cents.0)
        .bind(&p.payment_method)
        .bind(&p.reference)
        .bind(valid_cashier)
        .bind(p.paid_at)
        .bind(batch_id)
        .bind(p.amount_cents.0)
        .execute(&mut **tx)
        .await?;
    }

    let status = if p.completed { "paid" } else { "open" };
    sqlx::query(
        "UPDATE layaways
         SET paid_cents = $2,
             remaining_cents = $3,
             status = $4,
             stock_already_deducted = stock_already_deducted OR $5,
             paid_at = CASE WHEN $5 THEN $6 ELSE paid_at END,
             updated_at = NOW()
         WHERE id = $1",
    )
    .bind(p.layaway_id)
    .bind(p.new_paid_cents.0)
    .bind(p.new_remaining_cents.0)
    .bind(status)
    .bind(p.completed)
    .bind(p.paid_at)
    .execute(&mut **tx)
    .await?;

    if p.deduct_stock {
        let items =
            sqlx::query("SELECT product_id, quantity FROM layaway_items WHERE layaway_id = $1")
                .bind(p.layaway_id)
                .fetch_all(&mut **tx)
                .await?;

        for (idx, row) in items.iter().enumerate() {
            let product_id: Uuid = row.try_get("product_id")?;
            let quantity: i64 = row.try_get("quantity")?;
            let item_event_id =
                Uuid::new_v5(&event_id, format!("layaway:{idx}:{product_id}").as_bytes());
            apply_inventory_delta_row(
                tx,
                item_event_id,
                p.store_id,
                origin_store_id,
                product_id,
                -quantity,
                "layaway_complete",
                Some(p.layaway_id),
                valid_cashier,
            )
            .await?;
        }
    }

    if p.delete_client {
        if let Some(client_id) = p.client_id {
            sqlx::query("DELETE FROM clients WHERE id = $1 AND NOT EXISTS (SELECT 1 FROM layaways WHERE client_id=$1 AND status='open')")
                .bind(client_id)
                .execute(&mut **tx)
                .await?;
        }
    }

    Ok(())
}

async fn project_inventory_adjusted(
    tx: &mut Transaction<'_, Postgres>,
    event_id: Uuid,
    origin_store_id: Uuid,
    p: &InventoryAdjustedPayload,
) -> Result<(), sqlx::Error> {
    apply_inventory_delta_row(
        tx,
        event_id,
        p.store_id,
        origin_store_id,
        p.product_id,
        p.delta,
        "master_adjustment",
        None,
        p.cashier_id,
    )
    .await
}

async fn project_corte_closed(
    tx: &mut Transaction<'_, Postgres>,
    p: &CorteClosedPayload,
) -> Result<(), sqlx::Error> {
    let valid_cashier = resolve_existing_cashier(tx, p.cashier_id).await?;
    sqlx::query(
        "INSERT INTO cortes (
            id, store_id, cashier_id, opened_at, closed_at,
            opening_cash_cents, cash_sales_cents, card_sales_cents, other_sales_cents,
            layaway_payments_cents, cash_in_cents, cash_out_cents,
            expected_cash_cents, counted_cash_cents, difference_cents, notes
         )
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16)
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(p.corte_id)
    .bind(p.store_id)
    .bind(valid_cashier)
    .bind(p.opened_at)
    .bind(p.closed_at)
    .bind(p.opening_cash_cents.0)
    .bind(p.cash_sales_cents.0)
    .bind(p.card_sales_cents.0)
    .bind(p.other_sales_cents.0)
    .bind(p.layaway_payments_cents.0)
    .bind(p.cash_in_cents.0)
    .bind(p.cash_out_cents.0)
    .bind(p.expected_cash_cents.0)
    .bind(p.counted_cash_cents.0)
    .bind(p.difference_cents.0)
    .bind(&p.notes)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn project_cash_movement(
    tx: &mut Transaction<'_, Postgres>,
    p: &CashMovementPayload,
) -> Result<(), sqlx::Error> {
    let valid_cashier = resolve_existing_cashier(tx, p.cashier_id).await?;
    sqlx::query(
        "INSERT INTO cash_movements (
            id, store_id, corte_id, movement_type, amount_cents, reason, cashier_id, created_at
         )
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8)
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(p.movement_id)
    .bind(p.store_id)
    .bind(p.corte_id)
    .bind(&p.movement_type)
    .bind(p.amount_cents.0)
    .bind(&p.reason)
    .bind(valid_cashier)
    .bind(p.created_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn project_next_shift_float(
    tx: &mut Transaction<'_, Postgres>,
    p: &NextShiftFloatPayload,
) -> Result<(), sqlx::Error> {
    let value = serde_json::json!({
        "sourceCorteId": p.source_corte_id,
        "sourceCorteDate": p.source_corte_date,
        "openingCashCents": p.opening_cash_cents.0,
        "recordedAt": p.recorded_at,
        "recordedBy": p.recorded_by,
    });
    sqlx::query(
        "INSERT INTO app_settings (store_id, key, value_json, updated_at)
         VALUES ($1, 'next_shift_opening_cash', $2, $3)
         ON CONFLICT (store_id, key) DO UPDATE
         SET value_json = EXCLUDED.value_json,
             updated_at = EXCLUDED.updated_at
         WHERE app_settings.updated_at <= EXCLUDED.updated_at",
    )
    .bind(p.store_id)
    .bind(value)
    .bind(p.recorded_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
