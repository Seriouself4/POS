//! Multi-store synchronization event protocol and HTTP push/pull DTOs.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::catalog_normalize::OriginType;
use crate::domain::exchange::ExchangeSettlementType;
use crate::domain::inventory::StoreRole;
use crate::money::Money;
use crate::reports::StoreFreshnessDto;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncEnvelope {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<crate::accounts::EventAuth>,
    pub event_id: Uuid,
    pub origin_store_id: Uuid,
    pub origin_role: StoreRole,
    pub occurred_at: DateTime<Utc>,
    pub event: SyncEvent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum SyncEvent {
    ProductUpserted(ProductUpsertPayload),
    PriceUpdated(PriceUpdatePayload),
    DepartmentUpserted(DepartmentUpsertPayload),
    PromotionUpserted(PromotionUpsertPayload),
    SaleCompleted(SaleCompletedPayload),
    ExchangeCompleted(ExchangeCompletedPayload),
    ClientUpserted(ClientUpsertPayload),
    LayawayCancelled(LayawayCancelledPayload),
    LayawayOpened(LayawayOpenedPayload),
    LayawayPaymentRecorded(LayawayPaymentPayload),
    InventoryAdjusted(InventoryAdjustedPayload),
    CorteClosed(CorteClosedPayload),
    CashMovementRecorded(CashMovementPayload),
    NextShiftFloatRecorded(NextShiftFloatPayload),
    UnverifiableLegacy(serde_json::Value),
}

impl SyncEvent {
    pub fn event_type_name(&self) -> &'static str {
        match self {
            Self::ProductUpserted(_) => "product_upserted",
            Self::PriceUpdated(_) => "price_updated",
            Self::DepartmentUpserted(_) => "department_upserted",
            Self::PromotionUpserted(_) => "promotion_upserted",
            Self::SaleCompleted(_) => "sale_completed",
            Self::ExchangeCompleted(_) => "exchange_completed",
            Self::ClientUpserted(_) => "client_upserted",
            Self::LayawayCancelled(_) => "layaway_cancelled",
            Self::LayawayOpened(_) => "layaway_opened",
            Self::LayawayPaymentRecorded(_) => "layaway_payment_recorded",
            Self::InventoryAdjusted(_) => "inventory_adjusted",
            Self::CorteClosed(_) => "corte_closed",
            Self::CashMovementRecorded(_) => "cash_movement_recorded",
            Self::NextShiftFloatRecorded(_) => "next_shift_float_recorded",
            Self::UnverifiableLegacy(_) => "unverifiable_legacy",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductUpsertPayload {
    pub product_id: Uuid,
    pub barcode: String,
    pub sku: Option<String>,
    pub name: String,
    #[serde(default)]
    pub label_text: Option<String>,
    pub department_id: Option<Uuid>,
    pub department_name: Option<String>,
    pub group_id: Option<Uuid>,
    pub size: Option<String>,
    pub color: Option<String>,
    pub cost_cents: Money,
    pub price_cents: Money,
    pub wholesale_cents: Money,
    pub wholesale_min_qty: i32,
    pub tracks_inventory: bool,
    pub min_stock: i32,
    pub price_updated_at: DateTime<Utc>,
    pub price_updated_by_store_id: Uuid,
    pub is_active: bool,
    #[serde(default)]
    pub origin_type: Option<OriginType>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceUpdatePayload {
    pub product_id: Uuid,
    pub old_price_cents: Money,
    pub new_price_cents: Money,
    pub old_wholesale_cents: Money,
    pub new_wholesale_cents: Money,
    pub changed_by_store_id: Uuid,
    pub changed_by_cashier_id: Option<Uuid>,
    pub changed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepartmentUpsertPayload {
    pub department_id: Uuid,
    pub name: String,
    pub updated_at: DateTime<Utc>,
    pub deleted_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub origin_type: Option<OriginType>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromotionUpsertPayload {
    pub promotion_id: Uuid,
    pub name: String,
    pub promo_type: String,
    pub discount_bps: i32,
    pub discount_cents: Money,
    pub department_id: Option<Uuid>,
    pub product_id: Option<Uuid>,
    pub min_qty: i32,
    pub starts_at: Option<DateTime<Utc>>,
    pub ends_at: Option<DateTime<Utc>>,
    pub is_active: bool,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaleLinePayload {
    pub product_id: Uuid,
    pub barcode_snapshot: String,
    pub product_name_snapshot: String,
    pub quantity: i64,
    pub unit_price_cents: Money,
    pub discount_cents: Money,
    pub line_total_cents: Money,
    pub used_wholesale: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MixedPaymentPayload {
    pub payment_method: String,
    pub amount_cents: Money,
    pub tendered_cents: Money,
    pub change_cents: Money,
    pub reference: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaleCompletedPayload {
    pub ticket_id: Uuid,
    pub store_id: Uuid,
    pub ticket_number: String,
    pub cashier_id: Option<Uuid>,
    pub subtotal_cents: Money,
    pub discount_cents: Money,
    pub total_cents: Money,
    pub sold_at: DateTime<Utc>,
    pub items: Vec<SaleLinePayload>,
    pub payments: Vec<MixedPaymentPayload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discount_authorized_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NextShiftFloatPayload {
    pub store_id: Uuid,
    pub source_corte_id: Uuid,
    pub source_corte_date: String,
    pub opening_cash_cents: Money,
    pub recorded_at: DateTime<Utc>,
    pub recorded_by: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExchangeLinePayload {
    pub product_id: Uuid,
    pub barcode_snapshot: String,
    pub product_name_snapshot: String,
    pub quantity: i64,
    pub unit_price_cents: Money,
    pub line_total_cents: Money,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExchangeCompletedPayload {
    pub exchange_id: Uuid,
    pub store_id: Uuid,
    pub original_ticket_id: Option<Uuid>,
    pub new_ticket_id: Option<Uuid>,
    pub no_receipt: bool,
    pub pin_authorized_by: Option<String>,
    pub returned_total_cents: Money,
    pub replacement_total_cents: Money,
    pub settlement_type: ExchangeSettlementType,
    pub difference_cents: Money,
    pub returned_items: Vec<ExchangeLinePayload>,
    pub replacement_items: Vec<SaleLinePayload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement_sale: Option<SaleCompletedPayload>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayawayPaymentLegPayload {
    pub payment_id: Uuid,
    pub payment_method: String,
    pub amount_cents: Money,
    pub tendered_cents: Money,
    pub change_cents: Money,
    pub reference: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayawayItemPayload {
    pub product_id: Uuid,
    pub barcode_snapshot: String,
    pub product_name_snapshot: String,
    pub quantity: i64,
    pub unit_price_cents: Money,
    pub line_total_cents: Money,
    #[serde(default)]
    pub size_snapshot: Option<String>,
    #[serde(default)]
    pub color_snapshot: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayawayOpenedPayload {
    pub layaway_id: Uuid,
    pub store_id: Uuid,
    pub client_id: Uuid,
    pub client_name_snapshot: String,
    pub client_phone: Option<String>,
    pub ticket_number: Option<String>,
    pub total_cents: Money,
    pub initial_payment_cents: Money,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_payment: Option<LayawayInitialPaymentPayload>,
    #[serde(default)]
    pub initial_payments: Vec<LayawayPaymentLegPayload>,
    #[serde(default)]
    pub client_phone_snapshot: Option<String>,
    pub remaining_cents: Money,
    pub cashier_id: Option<Uuid>,
    pub opened_at: DateTime<Utc>,
    pub items: Vec<LayawayItemPayload>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayawayInitialPaymentPayload {
    pub payment_id: Uuid,
    pub payment_method: String,
    pub reference: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayawayPaymentPayload {
    pub payment_id: Uuid,
    pub layaway_id: Uuid,
    pub store_id: Uuid,
    pub client_id: Option<Uuid>,
    pub amount_cents: Money,
    pub new_paid_cents: Money,
    pub new_remaining_cents: Money,
    pub payment_method: String,
    pub reference: Option<String>,
    pub cashier_id: Option<Uuid>,
    pub paid_at: DateTime<Utc>,
    pub completed: bool,
    pub deduct_stock: bool,
    pub delete_client: bool,
    #[serde(default)]
    pub batch_id: Option<Uuid>,
    #[serde(default)]
    pub legs: Vec<LayawayPaymentLegPayload>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InventoryAdjustedPayload {
    pub store_id: Uuid,
    pub product_id: Uuid,
    pub delta: i64,
    pub reason: String,
    pub cashier_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorteClosedPayload {
    pub corte_id: Uuid,
    pub store_id: Uuid,
    pub cashier_id: Option<Uuid>,
    pub opened_at: DateTime<Utc>,
    pub closed_at: DateTime<Utc>,
    pub opening_cash_cents: Money,
    pub cash_sales_cents: Money,
    pub card_sales_cents: Money,
    pub other_sales_cents: Money,
    pub layaway_payments_cents: Money,
    pub cash_in_cents: Money,
    pub cash_out_cents: Money,
    pub expected_cash_cents: Money,
    pub counted_cash_cents: Money,
    pub difference_cents: Money,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CashMovementPayload {
    pub movement_id: Uuid,
    pub store_id: Uuid,
    pub corte_id: Option<Uuid>,
    pub movement_type: String,
    pub amount_cents: Money,
    pub reason: String,
    pub cashier_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

// --- Push / Pull HTTP DTOs ---

pub const SYNC_PROTOCOL_VERSION: u32 = 2;

fn default_protocol_version() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushEventsRequest {
    #[serde(default = "default_protocol_version")]
    pub protocol_version: u32,
    pub store_id: Uuid,
    pub events: Vec<SyncEnvelope>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushEventStatus {
    Accepted,
    Duplicate,
    Rejected,
    Quarantined,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushEventResult {
    pub event_id: Uuid,
    pub status: PushEventStatus,
    pub server_seq: Option<i64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushEventsResponse {
    pub results: Vec<PushEventResult>,
    pub server_time: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullEventsQuery {
    pub since_seq: i64,
    pub limit: Option<i64>,
    pub store_id: Option<Uuid>,
    #[serde(default)]
    pub include_local_adjustments: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerSyncEvent {
    pub server_seq: i64,
    pub envelope: SyncEnvelope,
    pub received_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullEventsResponse {
    pub events: Vec<ServerSyncEvent>,
    pub latest_seq: i64,
    pub has_more: bool,
    #[serde(default)]
    pub archive_revisions: BTreeMap<Uuid, i64>,
    #[serde(default)]
    pub store_freshness: Vec<StoreFreshnessDto>,
}

// --- Multi-store archive catch-up DTOs ---

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveCatchupQuery {
    pub store_id: Uuid,
    #[serde(default)]
    pub since_revision: i64,
    #[serde(default)]
    pub limit: Option<i64>,
    #[serde(default)]
    pub cursor_sold_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub cursor_ticket_id: Option<Uuid>,
    #[serde(default)]
    pub include_snapshot: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveTicketItemDto {
    pub product_id: Uuid,
    pub barcode_snapshot: String,
    pub product_name_snapshot: String,
    pub quantity: i64,
    pub unit_price_cents: Money,
    pub discount_cents: Money,
    pub line_total_cents: Money,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveMixedPaymentDto {
    pub payment_method: String,
    pub amount_cents: Money,
    pub tendered_cents: Money,
    pub change_cents: Money,
    pub reference: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveTicketDto {
    pub ticket_id: Uuid,
    pub store_id: Uuid,
    pub ticket_number: String,
    pub subtotal_cents: Money,
    pub discount_cents: Money,
    pub total_cents: Money,
    pub sold_at: DateTime<Utc>,
    #[serde(default)]
    pub voided: bool,
    pub is_readonly_archive: bool,
    pub items: Vec<ArchiveTicketItemDto>,
    pub payments: Vec<ArchiveMixedPaymentDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveInventoryRowDto {
    pub store_id: Uuid,
    pub product_id: Uuid,
    pub stock_qty: i64,
    pub reserved_qty: i64,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveLayawayItemDto {
    pub product_id: Uuid,
    pub barcode_snapshot: String,
    pub product_name_snapshot: String,
    pub quantity: i64,
    pub unit_price_cents: Money,
    pub line_total_cents: Money,
    #[serde(default)]
    pub size_snapshot: Option<String>,
    #[serde(default)]
    pub color_snapshot: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveLayawayDto {
    pub layaway_id: Uuid,
    pub store_id: Uuid,
    pub client_id: Uuid,
    pub client_name_snapshot: String,
    pub client_phone: Option<String>,
    pub ticket_number: Option<String>,
    pub status: String,
    pub total_cents: Money,
    pub paid_cents: Money,
    pub remaining_cents: Money,
    pub stock_already_deducted: bool,
    pub opened_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub items: Vec<ArchiveLayawayItemDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveCatchupResponse {
    pub store_id: Uuid,
    pub revision: i64,
    pub has_more: bool,
    #[serde(default)]
    pub next_cursor_sold_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub next_cursor_ticket_id: Option<Uuid>,
    #[serde(default)]
    pub tickets: Vec<ArchiveTicketDto>,
    #[serde(default)]
    pub products: Vec<ProductUpsertPayload>,
    #[serde(default)]
    pub inventory: Vec<ArchiveInventoryRowDto>,
    #[serde(default)]
    pub layaways: Vec<ArchiveLayawayDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientUpsertPayload {
    pub client_id: Uuid,
    pub store_id: Uuid,
    pub full_name: String,
    pub phone: Option<String>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayawayCancelledPayload {
    pub layaway_id: Uuid,
    pub store_id: Uuid,
    pub cancelled_at: DateTime<Utc>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub cashier_id: Option<Uuid>,
    #[serde(default)]
    pub cashier_name: Option<String>,
    #[serde(default)]
    pub stock_effect: Option<String>,
    #[serde(default)]
    pub stock_restored: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_v2_layaway_payloads_deserialize_without_new_fields() {
        let id = Uuid::nil();
        let ts = "2026-01-01T12:00:00Z";

        let opened_json = serde_json::json!({
            "layaway_id": id,
            "store_id": id,
            "client_id": id,
            "client_name_snapshot": "Ana",
            "client_phone": "5551234",
            "ticket_number": "AP-1",
            "total_cents": 20000,
            "initial_payment_cents": 5000,
            "remaining_cents": 15000,
            "cashier_id": id,
            "opened_at": ts,
            "items": [{
                "product_id": id,
                "barcode_snapshot": "123",
                "product_name_snapshot": "Camisa",
                "quantity": 1,
                "unit_price_cents": 20000,
                "line_total_cents": 20000
            }]
        });
        let opened: LayawayOpenedPayload = serde_json::from_value(opened_json).unwrap();
        assert!(opened.initial_payments.is_empty());
        assert_eq!(opened.client_phone_snapshot, None);
        assert_eq!(opened.items[0].size_snapshot, None);
        assert_eq!(opened.items[0].color_snapshot, None);

        let payment_json = serde_json::json!({
            "payment_id": id,
            "layaway_id": id,
            "store_id": id,
            "client_id": id,
            "amount_cents": 5000,
            "new_paid_cents": 10000,
            "new_remaining_cents": 10000,
            "payment_method": "cash",
            "reference": null,
            "cashier_id": id,
            "paid_at": ts,
            "completed": false,
            "deduct_stock": false,
            "delete_client": false
        });
        let payment: LayawayPaymentPayload = serde_json::from_value(payment_json).unwrap();
        assert_eq!(payment.batch_id, None);
        assert!(payment.legs.is_empty());

        let cancelled_json = serde_json::json!({
            "layaway_id": id,
            "store_id": id,
            "cancelled_at": ts
        });
        let cancelled: LayawayCancelledPayload = serde_json::from_value(cancelled_json).unwrap();
        assert_eq!(cancelled.reason, None);
        assert_eq!(cancelled.cashier_id, None);
        assert_eq!(cancelled.cashier_name, None);
        assert_eq!(cancelled.stock_effect, None);
        assert_eq!(cancelled.stock_restored, None);
    }

    #[test]
    fn multi_leg_and_lifecycle_layaway_payloads_round_trip() {
        let now = Utc::now();
        let leg1 = LayawayPaymentLegPayload {
            payment_id: Uuid::new_v4(),
            payment_method: "cash".to_string(),
            amount_cents: Money(3_000),
            tendered_cents: Money(5_000),
            change_cents: Money(2_000),
            reference: None,
        };
        let leg2 = LayawayPaymentLegPayload {
            payment_id: Uuid::new_v4(),
            payment_method: "card".to_string(),
            amount_cents: Money(2_000),
            tendered_cents: Money(2_000),
            change_cents: Money(0),
            reference: Some("AUTH-42".to_string()),
        };

        let opened = LayawayOpenedPayload {
            layaway_id: Uuid::new_v4(),
            store_id: Uuid::new_v4(),
            client_id: Uuid::new_v4(),
            client_name_snapshot: "Luis".to_string(),
            client_phone: Some("555-0101".to_string()),
            ticket_number: Some("AP-42".to_string()),
            total_cents: Money(10_000),
            initial_payment_cents: Money(5_000),
            initial_payment: Some(LayawayInitialPaymentPayload {
                payment_id: leg1.payment_id,
                payment_method: "cash".to_string(),
                reference: None,
            }),
            initial_payments: vec![leg1.clone(), leg2.clone()],
            client_phone_snapshot: Some("555-0101".to_string()),
            remaining_cents: Money(5_000),
            cashier_id: Some(Uuid::new_v4()),
            opened_at: now,
            items: vec![LayawayItemPayload {
                product_id: Uuid::new_v4(),
                barcode_snapshot: "7500001".to_string(),
                product_name_snapshot: "Pantalon".to_string(),
                quantity: 1,
                unit_price_cents: Money(10_000),
                line_total_cents: Money(10_000),
                size_snapshot: Some("32".to_string()),
                color_snapshot: Some("Negro".to_string()),
            }],
        };
        let opened_rt: LayawayOpenedPayload =
            serde_json::from_str(&serde_json::to_string(&opened).unwrap()).unwrap();
        assert_eq!(opened_rt, opened);

        let payment = LayawayPaymentPayload {
            payment_id: leg1.payment_id,
            layaway_id: opened.layaway_id,
            store_id: opened.store_id,
            client_id: Some(opened.client_id),
            amount_cents: Money(5_000),
            new_paid_cents: Money(10_000),
            new_remaining_cents: Money(0),
            payment_method: "mixed".to_string(),
            reference: None,
            cashier_id: opened.cashier_id,
            paid_at: now,
            completed: true,
            deduct_stock: true,
            delete_client: true,
            batch_id: Some(Uuid::new_v4()),
            legs: vec![leg1, leg2],
        };
        let payment_rt: LayawayPaymentPayload =
            serde_json::from_str(&serde_json::to_string(&payment).unwrap()).unwrap();
        assert_eq!(payment_rt, payment);

        let cancelled = LayawayCancelledPayload {
            layaway_id: opened.layaway_id,
            store_id: opened.store_id,
            cancelled_at: now,
            reason: Some("Cliente cancelo".to_string()),
            cashier_id: opened.cashier_id,
            cashier_name: Some("Cajera".to_string()),
            stock_effect: Some("restored".to_string()),
            stock_restored: Some(true),
        };
        let cancelled_rt: LayawayCancelledPayload =
            serde_json::from_str(&serde_json::to_string(&cancelled).unwrap()).unwrap();
        assert_eq!(cancelled_rt, cancelled);
    }

    #[test]
    fn legacy_sale_discount_auth_default_and_next_shift_float_round_trip() {
        let id = Uuid::new_v4();
        let ts = Utc::now();
        let legacy_sale_json = serde_json::json!({
            "ticket_id": id,
            "store_id": id,
            "ticket_number": "T-100",
            "cashier_id": id,
            "subtotal_cents": 10000,
            "discount_cents": 0,
            "total_cents": 10000,
            "sold_at": ts,
            "items": [{
                "product_id": id,
                "barcode_snapshot": "7500001",
                "product_name_snapshot": "Camisa",
                "quantity": 1,
                "unit_price_cents": 10000,
                "discount_cents": 0,
                "line_total_cents": 10000,
                "used_wholesale": false
            }],
            "payments": [{
                "payment_method": "cash",
                "amount_cents": 10000,
                "tendered_cents": 10000,
                "change_cents": 0,
                "reference": null
            }]
        });
        let sale: SaleCompletedPayload = serde_json::from_value(legacy_sale_json).unwrap();
        assert_eq!(sale.discount_authorized_by, None);

        let float_event = SyncEvent::NextShiftFloatRecorded(NextShiftFloatPayload {
            store_id: id,
            source_corte_id: Uuid::new_v4(),
            source_corte_date: "2026-12-22".to_string(),
            opening_cash_cents: Money(50_000),
            recorded_at: ts,
            recorded_by: Some(id),
        });
        assert_eq!(float_event.event_type_name(), "next_shift_float_recorded");
        let rt: SyncEvent =
            serde_json::from_str(&serde_json::to_string(&float_event).unwrap()).unwrap();
        assert_eq!(rt, float_event);
    }

    #[test]
    fn legacy_pull_product_dept_deserialize_and_archive_catchup_roundtrip() {
        let id = Uuid::nil();
        let ts = "2026-01-01T12:00:00Z";

        let prod_json = serde_json::json!({
            "product_id": id,
            "barcode": "7500001",
            "sku": "SKU-1",
            "name": "Jeans",
            "department_id": null,
            "department_name": "Caballero > Vaquero",
            "group_id": null,
            "size": "32",
            "color": "Bleach",
            "cost_cents": 10000,
            "price_cents": 20000,
            "wholesale_cents": 18000,
            "wholesale_min_qty": 3,
            "tracks_inventory": true,
            "min_stock": 1,
            "price_updated_at": ts,
            "price_updated_by_store_id": id,
            "is_active": true
        });
        let prod: ProductUpsertPayload = serde_json::from_value(prod_json).unwrap();
        assert_eq!(prod.origin_type, None);

        let dept_json = serde_json::json!({
            "department_id": id,
            "name": "Servicios > Bastillas",
            "updated_at": ts,
            "deleted_at": null
        });
        let dept: DepartmentUpsertPayload = serde_json::from_value(dept_json).unwrap();
        assert_eq!(dept.origin_type, None);

        let pull_json = serde_json::json!({
            "events": [],
            "latest_seq": 42,
            "has_more": false
        });
        let pull: PullEventsResponse = serde_json::from_value(pull_json).unwrap();
        assert!(pull.archive_revisions.is_empty());
        assert!(pull.store_freshness.is_empty());

        let now = Utc::now();
        let store_id = Uuid::new_v4();
        let product_id = Uuid::new_v4();
        let catchup = ArchiveCatchupResponse {
            store_id,
            revision: 7,
            products: vec![],
            has_more: false,
            next_cursor_sold_at: None,
            next_cursor_ticket_id: None,
            tickets: vec![ArchiveTicketDto {
                ticket_id: Uuid::new_v4(),
                store_id,
                ticket_number: "A-100".into(),
                subtotal_cents: Money(20_000),
                discount_cents: Money(0),
                total_cents: Money(20_000),
                sold_at: now,
                voided: true,
                is_readonly_archive: true,
                items: vec![ArchiveTicketItemDto {
                    product_id,
                    barcode_snapshot: "7500001".into(),
                    product_name_snapshot: "Vaquero 32".into(),
                    quantity: 1,
                    unit_price_cents: Money(20_000),
                    discount_cents: Money(0),
                    line_total_cents: Money(20_000),
                }],
                payments: vec![ArchiveMixedPaymentDto {
                    payment_method: "cash".into(),
                    amount_cents: Money(20_000),
                    tendered_cents: Money(20_000),
                    change_cents: Money(0),
                    reference: None,
                }],
            }],
            inventory: vec![ArchiveInventoryRowDto {
                store_id,
                product_id,
                stock_qty: 5,
                reserved_qty: 1,
                updated_at: now,
            }],
            layaways: vec![ArchiveLayawayDto {
                layaway_id: Uuid::new_v4(),
                store_id,
                client_id: Uuid::new_v4(),
                client_name_snapshot: "Maria".into(),
                client_phone: Some("555".into()),
                ticket_number: Some("AP-9".into()),
                status: "open".into(),
                total_cents: Money(30_000),
                paid_cents: Money(10_000),
                remaining_cents: Money(20_000),
                stock_already_deducted: true,
                opened_at: now,
                updated_at: now,
                items: vec![ArchiveLayawayItemDto {
                    product_id,
                    barcode_snapshot: "7500001".into(),
                    product_name_snapshot: "Vaquero 32".into(),
                    quantity: 1,
                    unit_price_cents: Money(30_000),
                    line_total_cents: Money(30_000),
                    size_snapshot: Some("32".into()),
                    color_snapshot: Some("Bleach".into()),
                }],
            }],
        };
        let rt: ArchiveCatchupResponse =
            serde_json::from_str(&serde_json::to_string(&catchup).unwrap()).unwrap();
        assert_eq!(rt, catchup);
        let mut legacy = serde_json::to_value(&catchup).unwrap();
        legacy.as_object_mut().unwrap().remove("products");
        legacy["tickets"][0]
            .as_object_mut()
            .unwrap()
            .remove("voided");
        let old: ArchiveCatchupResponse = serde_json::from_value(legacy).unwrap();
        assert!(!old.tickets[0].voided);
        assert!(old.products.is_empty());
    }
}
