//! Multi-store synchronization event protocol and HTTP push/pull DTOs.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::exchange::ExchangeSettlementType;
use crate::domain::inventory::StoreRole;
use crate::money::Money;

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
pub struct LayawayItemPayload {
    pub product_id: Uuid,
    pub barcode_snapshot: String,
    pub product_name_snapshot: String,
    pub quantity: i64,
    pub unit_price_cents: Money,
    pub line_total_cents: Money,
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
}
