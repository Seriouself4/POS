//! Legacy customer/credit reconciliation, zero-balance pruning, age bucketing, and `layaway-review.csv`.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use pos_core::Money;
use serde::{Deserialize, Serialize};

/// Age classification for active-balance legacy layaways.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LayawayAgeBucket {
    #[serde(rename = "<=60d")]
    Le60d,
    #[serde(rename = "61-365d")]
    Days61To365,
    #[serde(rename = ">365d")]
    Gt365d,
    #[serde(rename = "no-open-ticket")]
    NoOpenTicket,
}

impl LayawayAgeBucket {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Le60d => "<=60d",
            Self::Days61To365 => "61-365d",
            Self::Gt365d => ">365d",
            Self::NoOpenTicket => "no-open-ticket",
        }
    }
}

/// Human-reviewable decision in `layaway-review.csv`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LayawayAction {
    Import,
    WriteOff,
}

impl LayawayAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Import => "IMPORT",
            Self::WriteOff => "WRITE_OFF",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "IMPORT" => Ok(Self::Import),
            "WRITE_OFF" => Ok(Self::WriteOff),
            other => anyhow::bail!("invalid layaway review action '{other}' (expected IMPORT or WRITE_OFF)"),
        }
    }
}

/// Legacy customer credit/layaway record extracted from Firebird (`CLIENTES` / `CLIENTESV2_CREDITO`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LegacyLayawayAccount {
    pub store_code: String,
    pub legacy_client_id: i64,
    pub full_name: String,
    pub phone: Option<String>,
    pub address: Option<String>,
    pub notes: Option<String>,
    /// Authoritative legacy balance as `f64` from the detected epoch (`DSALDOACTUAL` or `SALDO_ACTUAL`).
    pub authoritative_balance_raw: f64,
    /// Open credit tickets (`FORMA_PAGO = 'c'` / `PAGADO_EN IS NULL`).
    pub open_credit_tickets: Vec<LegacyCreditTicket>,
    /// Unified abono history (both `CLIENTE_ID` and `CLIENTESV2_CREDITO_ID` via `OLD_CLIENTE_ID`).
    pub abonos: Vec<LegacyAbono>,
}

/// Open credit ticket attached to a legacy customer account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyCreditTicket {
    pub ticket_id: i64,
    pub folio: String,
    pub sold_at: DateTime<Utc>,
    pub credit_amount_cents: Money,
    pub items: Vec<LegacyCreditTicketItem>,
}

/// Line item belonging to an open legacy credit ticket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyCreditTicketItem {
    pub barcode: String,
    pub product_name: String,
    pub quantity: i64,
    pub unit_price_cents: Money,
    pub line_total_cents: Money,
}

/// Historical partial payment (`ABONOS` row).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyAbono {
    pub abono_id: i64,
    pub amount_cents: Money,
    pub paid_at: DateTime<Utc>,
    pub reference: Option<String>,
}

/// Reconciled active layaway prepared for human review and optional migration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReconciledLayaway {
    pub store_code: String,
    pub legacy_client_id: i64,
    pub full_name: String,
    pub phone: Option<String>,
    pub address: Option<String>,
    pub notes: Option<String>,
    pub total_cents: Money,
    pub paid_cents: Money,
    pub remaining_cents: Money,
    pub stock_already_deducted: bool,
    pub opened_at: DateTime<Utc>,
    pub last_ticket_at: Option<DateTime<Utc>>,
    pub age_days: Option<i64>,
    pub age_bucket: LayawayAgeBucket,
    pub ticket_minus_abono_cents: Money,
    pub reconciles_exact: bool,
    pub action: LayawayAction,
    pub items: Vec<LegacyCreditTicketItem>,
    pub abonos: Vec<LegacyAbono>,
}

/// CSV row representation for `layaway-review.csv`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayawayReviewRow {
    pub store_code: String,
    pub legacy_client_id: i64,
    pub client_name: String,
    pub balance_cents: i64,
    pub balance_decimal: String,
    pub last_ticket_at: String,
    pub age_days: String,
    pub age_bucket: String,
    pub ticket_minus_abono_cents: i64,
    pub reconciles_exact: bool,
    pub abono_count: usize,
    pub stock_already_deducted: bool,
    pub action: String,
}

/// Aggregate summary for one store's layaway pruning & reconciliation.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LayawayReconcileSummary {
    pub total_legacy_clients: usize,
    pub pruned_zero_balance: usize,
    pub active_positive_balance: usize,
    pub bucket_le_60d: usize,
    pub bucket_61_365d: usize,
    pub bucket_gt_365d: usize,
    pub bucket_no_open_ticket: usize,
    pub exact_reconciliation_count: usize,
}

/// Output of `reconcile_layaways`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayawayReconcileOutput {
    pub active_layaways: Vec<ReconciledLayaway>,
    pub review_rows: Vec<LayawayReviewRow>,
    pub summary: LayawayReconcileSummary,
}

/// Prunes zero-balance legacy clients (`<= 0.005`), classifies remaining balances into age buckets,
/// and enforces `stock_already_deducted = true` on all migrated open layaways.
pub fn reconcile_layaways(
    accounts: &[LegacyLayawayAccount],
    reference_now: DateTime<Utc>,
    overrides: Option<&HashMap<(String, i64), LayawayAction>>,
) -> LayawayReconcileOutput {
    let mut summary = LayawayReconcileSummary {
        total_legacy_clients: accounts.len(),
        ..Default::default()
    };
    let mut active_layaways = Vec::new();
    let mut review_rows = Vec::new();

    for acct in accounts {
        if acct.authoritative_balance_raw <= 0.005 {
            summary.pruned_zero_balance += 1;
            continue;
        }
        let remaining_cents = Money::from_f64(acct.authoritative_balance_raw);
        if remaining_cents.cents() <= 0 {
            summary.pruned_zero_balance += 1;
            continue;
        }

        summary.active_positive_balance += 1;

        let last_ticket_at = acct.open_credit_tickets.iter().map(|t| t.sold_at).max();
        let earliest_ticket_at = acct.open_credit_tickets.iter().map(|t| t.sold_at).min();

        let (age_days, age_bucket) = match last_ticket_at {
            Some(ts) => {
                let days = (reference_now - ts).num_days().max(0);
                let bucket = if days <= 60 {
                    summary.bucket_le_60d += 1;
                    LayawayAgeBucket::Le60d
                } else if days <= 365 {
                    summary.bucket_61_365d += 1;
                    LayawayAgeBucket::Days61To365
                } else {
                    summary.bucket_gt_365d += 1;
                    LayawayAgeBucket::Gt365d
                };
                (Some(days), bucket)
            }
            None => {
                summary.bucket_no_open_ticket += 1;
                (None, LayawayAgeBucket::NoOpenTicket)
            }
        };

        let open_tickets_sum: i64 = acct
            .open_credit_tickets
            .iter()
            .map(|t| t.credit_amount_cents.cents())
            .sum();
        let abonos_sum: i64 = acct.abonos.iter().map(|a| a.amount_cents.cents()).sum();
        let ticket_minus_abono_cents = Money::from_cents(open_tickets_sum - abonos_sum);
        let reconciles_exact = (ticket_minus_abono_cents.cents() - remaining_cents.cents()).abs() <= 100;
        if reconciles_exact {
            summary.exact_reconciliation_count += 1;
        }

        let default_action = match age_bucket {
            LayawayAgeBucket::Gt365d => LayawayAction::WriteOff,
            LayawayAgeBucket::Le60d
            | LayawayAgeBucket::Days61To365
            | LayawayAgeBucket::NoOpenTicket => LayawayAction::Import,
        };
        let action = overrides
            .and_then(|m| m.get(&(acct.store_code.clone(), acct.legacy_client_id)).copied())
            .unwrap_or(default_action);

        let total_cents = Money::from_cents(remaining_cents.cents() + abonos_sum);
        let paid_cents = Money::from_cents(abonos_sum);
        let opened_at = earliest_ticket_at
            .or_else(|| acct.abonos.iter().map(|a| a.paid_at).min())
            .unwrap_or(reference_now);

        let items: Vec<LegacyCreditTicketItem> = acct
            .open_credit_tickets
            .iter()
            .flat_map(|t| t.items.iter().cloned())
            .collect();

        review_rows.push(LayawayReviewRow {
            store_code: acct.store_code.clone(),
            legacy_client_id: acct.legacy_client_id,
            client_name: acct.full_name.clone(),
            balance_cents: remaining_cents.cents(),
            balance_decimal: remaining_cents.to_decimal_string(),
            last_ticket_at: last_ticket_at.map(|t| t.to_rfc3339()).unwrap_or_default(),
            age_days: age_days.map(|d| d.to_string()).unwrap_or_default(),
            age_bucket: age_bucket.as_str().to_string(),
            ticket_minus_abono_cents: ticket_minus_abono_cents.cents(),
            reconciles_exact,
            abono_count: acct.abonos.len(),
            stock_already_deducted: true,
            action: action.as_str().to_string(),
        });

        active_layaways.push(ReconciledLayaway {
            store_code: acct.store_code.clone(),
            legacy_client_id: acct.legacy_client_id,
            full_name: acct.full_name.clone(),
            phone: acct.phone.clone(),
            address: acct.address.clone(),
            notes: acct.notes.clone(),
            total_cents,
            paid_cents,
            remaining_cents,
            stock_already_deducted: true,
            opened_at,
            last_ticket_at,
            age_days,
            age_bucket,
            ticket_minus_abono_cents,
            reconciles_exact,
            action,
            items,
            abonos: acct.abonos.clone(),
        });
    }

    LayawayReconcileOutput {
        active_layaways,
        review_rows,
        summary,
    }
}

/// Writes `layaway-review.csv`.
pub fn write_layaway_review_csv(path: &Path, rows: &[LayawayReviewRow]) -> Result<()> {
    let mut writer = csv::Writer::from_path(path)
        .with_context(|| format!("failed to create {}", path.display()))?;
    for row in rows {
        writer.serialize(row)?;
    }
    writer.flush()?;
    Ok(())
}

/// Reads human-reviewed `layaway-review.csv` decisions keyed by `(store_code, legacy_client_id)`.
pub fn read_layaway_review_csv(path: &Path) -> Result<HashMap<(String, i64), LayawayAction>> {
    let mut reader = csv::Reader::from_path(path)
        .with_context(|| format!("failed to open {}", path.display()))?;
    let mut map = HashMap::new();
    for result in reader.deserialize::<LayawayReviewRow>() {
        let row = result?;
        let action = LayawayAction::parse(&row.action)?;
        map.insert((row.store_code, row.legacy_client_id), action);
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, TimeZone};

    use super::*;

    fn mk_account(
        id: i64,
        balance: f64,
        ticket_days_ago: Option<i64>,
    ) -> LegacyLayawayAccount {
        let now = Utc.with_ymd_and_hms(2026, 12, 13, 12, 0, 0).unwrap();
        let open_credit_tickets = ticket_days_ago
            .map(|d| {
                vec![LegacyCreditTicket {
                    ticket_id: id * 10,
                    folio: format!("T-{id}"),
                    sold_at: now - Duration::days(d),
                    credit_amount_cents: Money::from_f64(balance),
                    items: vec![],
                }]
            })
            .unwrap_or_default();
        LegacyLayawayAccount {
            store_code: "master".to_string(),
            legacy_client_id: id,
            full_name: format!("Cliente {id}"),
            phone: None,
            address: None,
            notes: None,
            authoritative_balance_raw: balance,
            open_credit_tickets,
            abonos: vec![],
        }
    }

    #[test]
    fn prunes_zero_balances_and_classifies_age_buckets_with_stock_flag() {
        let now = Utc.with_ymd_and_hms(2026, 12, 13, 12, 0, 0).unwrap();
        let accounts = vec![
            mk_account(1, 0.0, Some(10)),
            mk_account(2, 0.004, Some(20)),
            mk_account(3, 250.0, Some(15)),
            mk_account(4, 149.0, Some(200)),
            mk_account(5, 500.0, Some(400)),
            mk_account(6, 300.0, None),
        ];

        let out = reconcile_layaways(&accounts, now, None);
        assert_eq!(out.summary.total_legacy_clients, 6);
        assert_eq!(out.summary.pruned_zero_balance, 2);
        assert_eq!(out.summary.active_positive_balance, 4);
        assert_eq!(out.summary.bucket_le_60d, 1);
        assert_eq!(out.summary.bucket_61_365d, 1);
        assert_eq!(out.summary.bucket_gt_365d, 1);
        assert_eq!(out.summary.bucket_no_open_ticket, 1);
        assert!(out
            .active_layaways
            .iter()
            .all(|l| l.stock_already_deducted));
        assert_eq!(out.active_layaways[0].action, LayawayAction::Import);
        assert_eq!(out.active_layaways[2].action, LayawayAction::WriteOff);
    }
}
