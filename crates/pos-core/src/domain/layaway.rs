//! Layaway (`Apartados`) domain state machine and 60-day overdue checks.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::money::Money;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayawayStatus {
    Open,
    Paid,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layaway {
    pub id: Uuid,
    pub store_id: Uuid,
    pub client_id: Option<Uuid>,
    pub client_name_snapshot: String,
    pub status: LayawayStatus,
    pub total_cents: Money,
    pub paid_cents: Money,
    pub remaining_cents: Money,
    pub stock_already_deducted: bool,
    pub opened_at: DateTime<Utc>,
    pub paid_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayawayItem {
    pub product_id: Uuid,
    pub quantity: i64,
    pub unit_price_cents: Money,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayawayPaymentOutcome {
    pub new_paid_cents: Money,
    pub new_remaining_cents: Money,
    pub new_status: LayawayStatus,
    pub deduct_stock: bool,
    pub delete_client: bool,
    pub completed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LayawayError {
    #[error("layaway is not open")]
    NotOpen,
    #[error("payment amount must be positive, got {0}")]
    NonPositivePayment(Money),
    #[error("payment {attempted} exceeds remaining layaway balance {remaining}")]
    Overpayment { attempted: Money, remaining: Money },
}

/// Applies a payment to an open layaway without touching inventory on partial payments.
///
/// On final payoff (`new_remaining_cents == 0`), marks `deduct_stock = !stock_already_deducted`
/// and `delete_client = (other_open_layaways_count == 0)`.
pub fn apply_layaway_payment(
    layaway: &Layaway,
    payment: Money,
    other_open_layaways_count: usize,
) -> Result<LayawayPaymentOutcome, LayawayError> {
    if layaway.status != LayawayStatus::Open {
        return Err(LayawayError::NotOpen);
    }
    if payment.cents() <= 0 {
        return Err(LayawayError::NonPositivePayment(payment));
    }
    if payment > layaway.remaining_cents {
        return Err(LayawayError::Overpayment {
            attempted: payment,
            remaining: layaway.remaining_cents,
        });
    }

    let new_paid_cents = layaway.paid_cents + payment;
    let new_remaining_cents = layaway.remaining_cents - payment;
    let completed = new_remaining_cents == Money::ZERO;

    if !completed {
        return Ok(LayawayPaymentOutcome {
            new_paid_cents,
            new_remaining_cents,
            new_status: LayawayStatus::Open,
            deduct_stock: false,
            delete_client: false,
            completed: false,
        });
    }

    Ok(LayawayPaymentOutcome {
        new_paid_cents,
        new_remaining_cents,
        new_status: LayawayStatus::Paid,
        deduct_stock: !layaway.stock_already_deducted,
        delete_client: other_open_layaways_count == 0,
        completed: true,
    })
}

/// Returns `true` when an open layaway has exceeded 60 days since `opened_at`.
pub fn is_overdue_60_days(layaway: &Layaway, now: DateTime<Utc>) -> bool {
    layaway.status == LayawayStatus::Open && (now - layaway.opened_at) > Duration::days(60)
}

/// Computes derived read-only `Apartados: N` reserved units for `product_id`
/// across currently open layaways (inventory remains untouched until payoff).
pub fn derived_layaway_units_count(
    open_layaways: &[(&Layaway, &[LayawayItem])],
    product_id: Uuid,
) -> i64 {
    open_layaways
        .iter()
        .filter(|(layaway, _)| layaway.status == LayawayStatus::Open)
        .flat_map(|(_, items)| items.iter())
        .filter(|item| item.product_id == product_id)
        .map(|item| item.quantity)
        .sum()
}

/// Formats the read-only UI indicator badge for reserved layaway units.
pub fn format_apartados_badge(units: i64) -> String {
    format!("Apartados: {units}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_layaway(stock_already_deducted: bool) -> Layaway {
        Layaway {
            id: Uuid::new_v4(),
            store_id: Uuid::new_v4(),
            client_id: Some(Uuid::new_v4()),
            client_name_snapshot: "María López".to_string(),
            status: LayawayStatus::Open,
            total_cents: Money(100_000),
            paid_cents: Money(20_000),
            remaining_cents: Money(80_000),
            stock_already_deducted,
            opened_at: Utc::now() - Duration::days(10),
            paid_at: None,
        }
    }

    #[test]
    fn partial_payment_leaves_stock_and_client_untouched() {
        let layaway = sample_layaway(false);
        let outcome = apply_layaway_payment(&layaway, Money(30_000), 0).unwrap();
        assert_eq!(outcome.new_paid_cents, Money(50_000));
        assert_eq!(outcome.new_remaining_cents, Money(50_000));
        assert_eq!(outcome.new_status, LayawayStatus::Open);
        assert!(!outcome.deduct_stock);
        assert!(!outcome.delete_client);
        assert!(!outcome.completed);
    }

    #[test]
    fn final_payment_deducts_stock_and_deletes_client_only_when_no_other_open_layaways() {
        let layaway = sample_layaway(false);

        let with_other_open = apply_layaway_payment(&layaway, Money(80_000), 1).unwrap();
        assert!(with_other_open.completed);
        assert!(with_other_open.deduct_stock);
        assert!(!with_other_open.delete_client);

        let no_other_open = apply_layaway_payment(&layaway, Money(80_000), 0).unwrap();
        assert!(no_other_open.completed);
        assert_eq!(no_other_open.new_status, LayawayStatus::Paid);
        assert!(no_other_open.deduct_stock);
        assert!(no_other_open.delete_client);
    }

    #[test]
    fn legacy_migrated_layaway_deletes_client_without_re_deducting_stock() {
        let layaway = sample_layaway(true);
        let outcome = apply_layaway_payment(&layaway, Money(80_000), 0).unwrap();
        assert!(outcome.completed);
        assert!(!outcome.deduct_stock);
        assert!(outcome.delete_client);
    }

    #[test]
    fn rejects_invalid_and_over_payments() {
        let layaway = sample_layaway(false);
        assert!(matches!(
            apply_layaway_payment(&layaway, Money::ZERO, 0),
            Err(LayawayError::NonPositivePayment(_))
        ));
        assert!(matches!(
            apply_layaway_payment(&layaway, Money(80_001), 0),
            Err(LayawayError::Overpayment { .. })
        ));
    }

    #[test]
    fn overdue_60_day_boundary() {
        let now = Utc::now();
        let mut layaway = sample_layaway(false);

        layaway.opened_at = now - Duration::days(59);
        assert!(!is_overdue_60_days(&layaway, now));

        layaway.opened_at = now - Duration::days(60);
        assert!(!is_overdue_60_days(&layaway, now));

        layaway.opened_at = now - Duration::days(61);
        assert!(is_overdue_60_days(&layaway, now));

        layaway.status = LayawayStatus::Paid;
        assert!(!is_overdue_60_days(&layaway, now));
    }

    #[test]
    fn derived_apartados_count_sums_open_only() {
        let prod_a = Uuid::new_v4();
        let prod_b = Uuid::new_v4();
        let mut open_l = sample_layaway(false);
        open_l.status = LayawayStatus::Open;
        let mut paid_l = sample_layaway(false);
        paid_l.status = LayawayStatus::Paid;

        let items_open = [
            LayawayItem {
                product_id: prod_a,
                quantity: 2,
                unit_price_cents: Money(10_000),
            },
            LayawayItem {
                product_id: prod_b,
                quantity: 1,
                unit_price_cents: Money(5_000),
            },
        ];
        let items_paid = [LayawayItem {
            product_id: prod_a,
            quantity: 5,
            unit_price_cents: Money(10_000),
        }];

        let count = derived_layaway_units_count(
            &[(&open_l, &items_open), (&paid_l, &items_paid)],
            prod_a,
        );
        assert_eq!(count, 2);
        assert_eq!(format_apartados_badge(count), "Apartados: 2");
    }
}
