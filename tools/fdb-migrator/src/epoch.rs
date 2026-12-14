//! Dual schema epoch detection (`v2.x-active` vs `v4/v5-active`) for legacy `.FDB` databases.

use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Active schema epoch detected in a legacy *Abarrotes PDV* / *eleventa* database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SchemaEpoch {
    #[serde(rename = "v2.x-active")]
    V2xActive,
    #[serde(rename = "v4/v5-active")]
    V4V5Active,
}

impl SchemaEpoch {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::V2xActive => "v2.x-active",
            Self::V4V5Active => "v4/v5-active",
        }
    }
}

impl fmt::Display for SchemaEpoch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Timestamps used to determine whether a store is actively running v2.x or v4/v5.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EpochSignals {
    pub overall_max_sold_at: Option<DateTime<Utc>>,
    pub v4v5_max_sold_at: Option<DateTime<Utc>>,
    pub v2_max_abono_at: Option<DateTime<Utc>>,
    pub v4v5_max_abono_at: Option<DateTime<Utc>>,
}

/// Detects the active schema epoch by comparing v4/v5 activity timestamps against overall activity.
///
/// If v4/v5 max ticket timestamp trails `overall_max_sold_at` (e.g. a store that upgraded to
/// eleventa v4/v5 and downgraded back to Abarrotes PDV v2.x), the database is `v2.x-active`.
pub fn detect_epoch(signals: &EpochSignals) -> SchemaEpoch {
    match (signals.overall_max_sold_at, signals.v4v5_max_sold_at) {
        (Some(overall), Some(v4v5)) => {
            if v4v5 < overall {
                SchemaEpoch::V2xActive
            } else {
                SchemaEpoch::V4V5Active
            }
        }
        (Some(_), None) => SchemaEpoch::V2xActive,
        (None, Some(_)) => SchemaEpoch::V4V5Active,
        (None, None) => match (signals.v2_max_abono_at, signals.v4v5_max_abono_at) {
            (Some(v2), Some(v4v5)) if v4v5 >= v2 => SchemaEpoch::V4V5Active,
            (None, Some(_)) => SchemaEpoch::V4V5Active,
            _ => SchemaEpoch::V2xActive,
        },
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    #[test]
    fn downgraded_store_detects_v2x_active() {
        let signals = EpochSignals {
            overall_max_sold_at: Some(Utc.with_ymd_and_hms(2026, 12, 13, 18, 0, 0).unwrap()),
            v4v5_max_sold_at: Some(Utc.with_ymd_and_hms(2022, 9, 18, 20, 0, 0).unwrap()),
            v2_max_abono_at: Some(Utc.with_ymd_and_hms(2026, 12, 8, 12, 0, 0).unwrap()),
            v4v5_max_abono_at: Some(Utc.with_ymd_and_hms(2022, 9, 17, 12, 0, 0).unwrap()),
        };
        assert_eq!(detect_epoch(&signals), SchemaEpoch::V2xActive);
    }

    #[test]
    fn upgraded_store_detects_v4v5_active() {
        let ts = Utc.with_ymd_and_hms(2026, 12, 13, 18, 0, 0).unwrap();
        let signals = EpochSignals {
            overall_max_sold_at: Some(ts),
            v4v5_max_sold_at: Some(ts),
            v2_max_abono_at: None,
            v4v5_max_abono_at: Some(ts),
        };
        assert_eq!(detect_epoch(&signals), SchemaEpoch::V4V5Active);
    }
}
