//! Store role authority validation, inventory delta convergence, and LWW price tie-breaking.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::domain::exchange::validate_exchange_authorization;
use crate::sync::protocol::SyncEvent;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoreRole {
    Master,
    Satellite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InventoryMovementReason {
    Sale,
    ExchangeIn,
    ExchangeOut,
    LayawayComplete,
    MasterAdjustment,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InventoryDelta {
    pub event_id: Uuid,
    pub store_id: Uuid,
    pub product_id: Uuid,
    pub delta: i64,
    pub reason: InventoryMovementReason,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AuthorityError {
    #[error("no-receipt exchange missing supervisor authorization: {0}")]
    UnauthorizedExchange(String),
}

pub const TEMP_ALLOW_ZERO_STOCK_QUICK_ADD: bool = true;
pub const TEMP_ZERO_STOCK_REASON: &str = "temp_zero_stock_pos_add";

/// Structural validations independent of the actor's server-checked grants.
pub fn validate_event_authority(
    _origin_store_role: StoreRole,
    event: &SyncEvent,
) -> Result<(), AuthorityError> {
    match event {
        SyncEvent::ExchangeCompleted(payload) => {
            validate_exchange_authorization(
                payload.no_receipt,
                payload.pin_authorized_by.as_deref(),
            )
            .map_err(|e| AuthorityError::UnauthorizedExchange(e.to_string()))
        }
        _ => Ok(()),
    }
}

/// Applies a single inventory delta to a stock quantity.
#[inline]
pub const fn apply_inventory_delta(current_qty: i64, delta: i64) -> i64 {
    current_qty + delta
}

/// Idempotently converges a sequence of `(event_id, delta)` movements onto `base_qty`.
///
/// Duplicate `event_id` entries are ignored so outbox retries or replayed sync pulls converge.
pub fn converge_inventory_deltas(
    base_qty: i64,
    applied_event_ids: &mut HashSet<Uuid>,
    movements: &[(Uuid, i64)],
) -> i64 {
    let mut qty = base_qty;
    for &(event_id, delta) in movements {
        if applied_event_ids.insert(event_id) {
            qty = apply_inventory_delta(qty, delta);
        }
    }
    qty
}

/// Last-Write-Wins tie-breaker for bidirectional shared-catalog price updates.
///
/// Newer `price_updated_at` wins; exact timestamp ties break deterministically by `store_id`.
#[inline]
pub fn should_apply_price_lww(
    current_at: DateTime<Utc>,
    current_store_id: Uuid,
    incoming_at: DateTime<Utc>,
    incoming_store_id: Uuid,
) -> bool {
    incoming_at > current_at || (incoming_at == current_at && incoming_store_id > current_store_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::exchange::ExchangeSettlementType;
    use crate::money::Money;
    use crate::sync::protocol::{ExchangeCompletedPayload};

    #[test]
    fn delta_convergence_deduplicates_replayed_events() {
        let e1 = Uuid::new_v4();
        let e2 = Uuid::new_v4();
        let mut seen = HashSet::new();

        let q1 = converge_inventory_deltas(10, &mut seen, &[(e1, -2), (e2, 5), (e1, -2)]);
        assert_eq!(q1, 13);

        let q2 = converge_inventory_deltas(q1, &mut seen, &[(e2, 5)]);
        assert_eq!(q2, 13);
    }

    #[test]
    fn exchange_event_authority_enforces_pin_on_no_receipt() {
        let bad = SyncEvent::ExchangeCompleted(ExchangeCompletedPayload {
            exchange_id: Uuid::new_v4(),
            store_id: Uuid::new_v4(),
            original_ticket_id: None,
            new_ticket_id: None,
            no_receipt: true,
            pin_authorized_by: None,
            returned_total_cents: Money(20_000),
            replacement_total_cents: Money(20_000),
            settlement_type: ExchangeSettlementType::EvenWaivedCredit,
            difference_cents: Money::ZERO,
            returned_items: vec![],
            replacement_items: vec![],
        });
        assert!(matches!(
            validate_event_authority(StoreRole::Satellite, &bad),
            Err(AuthorityError::UnauthorizedExchange(_))
        ));
    }
}
