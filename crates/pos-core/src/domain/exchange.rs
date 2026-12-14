//! Clothing exchange (`Cambios`) calculation and PIN-gated authorization rules.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::money::Money;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExchangeCreditOption {
    EvenExchangeWaiveCredit,
    ApplyCreditToExtraItem,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExchangeCalculation {
    ChargeDifference(Money),
    EvenExchange,
    CustomerCredit {
        credit: Money,
        options: [ExchangeCreditOption; 2],
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExchangeSettlementType {
    ChargeDiff,
    EvenWaivedCredit,
    AppliedToExtraItem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExchangeSettlementMode {
    Standard,
    WaiveCreditEvenExchange,
    ApplyCreditToExtraItem,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExchangeSettlement {
    pub settlement_type: ExchangeSettlementType,
    pub returned_total: Money,
    pub new_total: Money,
    pub amount_due: Money,
    pub waived_credit: Money,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ExchangeError {
    #[error("exchange amount cannot be negative: {0}")]
    NegativeAmount(Money),
    #[error("customer credit of {credit} requires selecting even-waive or apply-to-extra-item")]
    CreditChoiceRequired { credit: Money },
    #[error("remaining customer credit of {remaining_credit} must be applied or waived")]
    RemainingCreditMustBeResolved { remaining_credit: Money },
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ExchangeAuthError {
    #[error("no-receipt exchange requires an admin or authorized cashier PIN")]
    MissingSupervisorPin,
    #[error("invalid or unauthorized supervisor PIN for no-receipt exchange")]
    InvalidOrUnauthorizedPin,
}

/// Authorized cashier record used to verify supervisor PINs for no-receipt exchanges.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CashierPinAuthority {
    pub identity: String,
    pub pin: String,
    pub is_admin: bool,
    pub can_authorize_no_receipt: bool,
    pub is_active: bool,
}

/// Computes the price difference between returned garments and replacement garments.
pub fn calculate_exchange(
    returned_total: Money,
    new_total: Money,
) -> Result<ExchangeCalculation, ExchangeError> {
    if returned_total.cents() < 0 {
        return Err(ExchangeError::NegativeAmount(returned_total));
    }
    if new_total.cents() < 0 {
        return Err(ExchangeError::NegativeAmount(new_total));
    }

    let diff = new_total - returned_total;
    if diff.cents() > 0 {
        Ok(ExchangeCalculation::ChargeDifference(diff))
    } else if diff.cents() == 0 {
        Ok(ExchangeCalculation::EvenExchange)
    } else {
        Ok(ExchangeCalculation::CustomerCredit {
            credit: -diff,
            options: [
                ExchangeCreditOption::EvenExchangeWaiveCredit,
                ExchangeCreditOption::ApplyCreditToExtraItem,
            ],
        })
    }
}

/// Resolves an exchange settlement guaranteeing zero negative cash refunds.
pub fn apply_exchange_with_extra_items(
    returned_total: Money,
    replacement_and_extra_total: Money,
    mode: ExchangeSettlementMode,
) -> Result<ExchangeSettlement, ExchangeError> {
    if returned_total.cents() < 0 {
        return Err(ExchangeError::NegativeAmount(returned_total));
    }
    if replacement_and_extra_total.cents() < 0 {
        return Err(ExchangeError::NegativeAmount(replacement_and_extra_total));
    }

    let diff = replacement_and_extra_total - returned_total;
    if diff.cents() > 0 {
        let settlement_type = match mode {
            ExchangeSettlementMode::ApplyCreditToExtraItem => {
                ExchangeSettlementType::AppliedToExtraItem
            }
            ExchangeSettlementMode::Standard | ExchangeSettlementMode::WaiveCreditEvenExchange => {
                ExchangeSettlementType::ChargeDiff
            }
        };
        return Ok(ExchangeSettlement {
            settlement_type,
            returned_total,
            new_total: replacement_and_extra_total,
            amount_due: diff,
            waived_credit: Money::ZERO,
        });
    }

    if diff.cents() == 0 {
        let settlement_type = match mode {
            ExchangeSettlementMode::ApplyCreditToExtraItem => {
                ExchangeSettlementType::AppliedToExtraItem
            }
            ExchangeSettlementMode::Standard | ExchangeSettlementMode::WaiveCreditEvenExchange => {
                ExchangeSettlementType::EvenWaivedCredit
            }
        };
        return Ok(ExchangeSettlement {
            settlement_type,
            returned_total,
            new_total: replacement_and_extra_total,
            amount_due: Money::ZERO,
            waived_credit: Money::ZERO,
        });
    }

    let credit = -diff;
    match mode {
        ExchangeSettlementMode::WaiveCreditEvenExchange => Ok(ExchangeSettlement {
            settlement_type: ExchangeSettlementType::EvenWaivedCredit,
            returned_total,
            new_total: replacement_and_extra_total,
            amount_due: Money::ZERO,
            waived_credit: credit,
        }),
        ExchangeSettlementMode::Standard => Err(ExchangeError::CreditChoiceRequired { credit }),
        ExchangeSettlementMode::ApplyCreditToExtraItem => {
            Err(ExchangeError::RemainingCreditMustBeResolved {
                remaining_credit: credit,
            })
        }
    }
}

/// Validates recorded authorization identity on a persisted/synced exchange event.
///
/// Ticket-linked exchanges (`no_receipt == false`) proceed normally.
/// No-receipt exchanges (`no_receipt == true`) require a non-empty `pin_authorized_by`.
pub fn validate_exchange_authorization(
    no_receipt: bool,
    pin_authorized_by: Option<&str>,
) -> Result<(), ExchangeAuthError> {
    if !no_receipt {
        return Ok(());
    }
    match pin_authorized_by.map(str::trim) {
        Some(authorizer) if !authorizer.is_empty() => Ok(()),
        _ => Err(ExchangeAuthError::MissingSupervisorPin),
    }
}

/// Validates an interactive supervisor PIN for no-receipt exchanges against active cashiers.
pub fn authorize_exchange_pin(
    no_receipt: bool,
    entered_pin: Option<&str>,
    cashiers: &[CashierPinAuthority],
) -> Result<Option<String>, ExchangeAuthError> {
    if !no_receipt {
        return Ok(None);
    }

    let pin = match entered_pin.map(str::trim) {
        Some(p) if !p.is_empty() => p,
        _ => return Err(ExchangeAuthError::MissingSupervisorPin),
    };

    let matched = cashiers.iter().find(|c| {
        c.is_active && (c.is_admin || c.can_authorize_no_receipt) && c.pin == pin
    });

    match matched {
        Some(authorizer) => Ok(Some(authorizer.identity.clone())),
        None => Err(ExchangeAuthError::InvalidOrUnauthorizedPin),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exchange_three_settlement_branches() {
        // 1. Pricier replacement -> charge_diff
        let pricier = calculate_exchange(Money(30_000), Money(45_000)).unwrap();
        assert_eq!(pricier, ExchangeCalculation::ChargeDifference(Money(15_000)));
        let s1 = apply_exchange_with_extra_items(
            Money(30_000),
            Money(45_000),
            ExchangeSettlementMode::Standard,
        )
        .unwrap();
        assert_eq!(s1.settlement_type, ExchangeSettlementType::ChargeDiff);
        assert_eq!(s1.amount_due, Money(15_000));
        assert_eq!(s1.waived_credit, Money::ZERO);

        // 2. Cheaper replacement waived as even exchange -> even_waived_credit
        let cheaper = calculate_exchange(Money(40_000), Money(28_000)).unwrap();
        assert_eq!(
            cheaper,
            ExchangeCalculation::CustomerCredit {
                credit: Money(12_000),
                options: [
                    ExchangeCreditOption::EvenExchangeWaiveCredit,
                    ExchangeCreditOption::ApplyCreditToExtraItem
                ]
            }
        );
        let s2 = apply_exchange_with_extra_items(
            Money(40_000),
            Money(28_000),
            ExchangeSettlementMode::WaiveCreditEvenExchange,
        )
        .unwrap();
        assert_eq!(s2.settlement_type, ExchangeSettlementType::EvenWaivedCredit);
        assert_eq!(s2.amount_due, Money::ZERO);
        assert_eq!(s2.waived_credit, Money(12_000));

        // 3. Cheaper replacement + extra item -> applied_to_extra_item
        let s3 = apply_exchange_with_extra_items(
            Money(40_000),
            Money(48_000),
            ExchangeSettlementMode::ApplyCreditToExtraItem,
        )
        .unwrap();
        assert_eq!(s3.settlement_type, ExchangeSettlementType::AppliedToExtraItem);
        assert_eq!(s3.amount_due, Money(8_000));
        assert_eq!(s3.waived_credit, Money::ZERO);
    }

    #[test]
    fn no_receipt_exchange_requires_valid_authorized_pin() {
        let cashiers = [
            CashierPinAuthority {
                identity: "cajero1".to_string(),
                pin: "1111".to_string(),
                is_admin: false,
                can_authorize_no_receipt: false,
                is_active: true,
            },
            CashierPinAuthority {
                identity: "encargada".to_string(),
                pin: "2222".to_string(),
                is_admin: false,
                can_authorize_no_receipt: true,
                is_active: true,
            },
            CashierPinAuthority {
                identity: "admin".to_string(),
                pin: "9999".to_string(),
                is_admin: true,
                can_authorize_no_receipt: false,
                is_active: true,
            },
        ];

        // Ticket-linked proceeds normally without PIN
        assert_eq!(authorize_exchange_pin(false, None, &cashiers).unwrap(), None);
        assert!(validate_exchange_authorization(false, None).is_ok());

        // No-receipt rejects missing/empty PIN
        assert_eq!(
            authorize_exchange_pin(true, None, &cashiers),
            Err(ExchangeAuthError::MissingSupervisorPin)
        );
        assert_eq!(
            validate_exchange_authorization(true, Some("  ")),
            Err(ExchangeAuthError::MissingSupervisorPin)
        );

        // No-receipt rejects unauthorized cashier PIN or wrong PIN
        assert_eq!(
            authorize_exchange_pin(true, Some("1111"), &cashiers),
            Err(ExchangeAuthError::InvalidOrUnauthorizedPin)
        );
        assert_eq!(
            authorize_exchange_pin(true, Some("0000"), &cashiers),
            Err(ExchangeAuthError::InvalidOrUnauthorizedPin)
        );

        // Allows authorized cashier and admin PINs
        assert_eq!(
            authorize_exchange_pin(true, Some("2222"), &cashiers).unwrap(),
            Some("encargada".to_string())
        );
        assert_eq!(
            authorize_exchange_pin(true, Some("9999"), &cashiers).unwrap(),
            Some("admin".to_string())
        );
        assert!(validate_exchange_authorization(true, Some("admin")).is_ok());
    }
}
