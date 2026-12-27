//! Shared sales reporting, restock queue DTOs, legacy size normalization, and CSV export.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, SecondsFormat, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::catalog_normalize::OriginType;
use crate::fabric_color::extract_wash_group;
use crate::Money;

/// Supported aggregation levels for Master sales reports.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SalesGroupBy {
    Category,
    ProductColor,
    ProductColorSize,
    SkuDetail,
    BySale,
    Programacion,
}

/// Normalized net-sales line item before report aggregation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawSaleLine {
    pub tx_id: String,
    pub source_type: SaleSourceType,
    pub folio: Option<String>,
    pub store_id: String,
    pub store_name: String,
    pub occurred_at_utc: Option<String>,
    pub is_readonly_archive: bool,
    pub product_id: Uuid,
    pub barcode: String,
    pub sku: String,
    pub name: String,
    pub department_name: Option<String>,
    pub color: Option<String>,
    pub size: Option<String>,
    pub qty: i64,
    pub revenue_cents: i64,
    #[serde(default)]
    pub origin_type: OriginType,
}

/// Aggregated row in a Master sales report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SalesReportRowDto {
    pub group_key: String,
    pub label: String,
    pub category: Option<String>,
    pub product_name: Option<String>,
    pub color: Option<String>,
    pub size: Option<String>,
    pub barcode: Option<String>,
    pub sku: Option<String>,
    pub net_qty: i64,
    pub net_revenue_cents: i64,
    #[serde(default)]
    pub origin_type: OriginType,
}

/// Per-store sync freshness indicator surfaced in reports and sync responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreFreshnessDto {
    pub store_id: String,
    pub store_code: String,
    pub store_name: String,
    pub last_sync_at: Option<String>,
    pub is_stale: bool,
}

/// Per-branch revenue and piece count for a period or week bucket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchPeriodMetricDto {
    pub store_id: String,
    pub store_code: String,
    pub store_name: String,
    pub revenue_cents: i64,
    pub qty: i64,
}

/// Fixed calendar-day week bucket (1–7, 8–14, 15–21, 22–28, optional 29/29–30/29–31).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FixedWeekBucketDto {
    pub bucket_index: u8,
    pub label: String,
    pub start_day: u32,
    pub end_day: u32,
    pub current_revenue_cents: i64,
    pub current_qty: i64,
    pub prior_year_revenue_cents: i64,
    pub prior_year_qty: i64,
    pub yoy_delta_cents: i64,
    pub yoy_pct: Option<f64>,
    pub by_branch: Vec<BranchPeriodMetricDto>,
}

/// Revenue and unit separation across workshop manufactured, Bastillas services, and resale.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OriginBreakdownDto {
    pub propio_taller_revenue_cents: i64,
    pub manufactured_revenue_cents: i64,
    pub manufactured_qty: i64,
    pub service_bastillas_revenue_cents: i64,
    pub service_bastillas_qty: i64,
    pub resale_revenue_cents: i64,
    pub resale_qty: i64,
}

/// Branch-level YTD progress against prior full year and open layaways.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchYtdProgressDto {
    pub store_id: String,
    pub store_code: String,
    pub store_name: String,
    pub ytd_revenue_cents: i64,
    pub ytd_qty: i64,
    pub prior_year_full_revenue_cents: i64,
    pub prior_year_ytd_revenue_cents: i64,
    pub annual_progress_pct: Option<f64>,
    pub branch_share_pct: f64,
    pub open_layaways_cents: i64,
}

/// Owner executive summary metrics for sales reports.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutiveSummaryDto {
    pub prior_year_period_revenue_cents: i64,
    pub prior_year_period_qty: i64,
    pub yoy_revenue_delta_cents: i64,
    pub yoy_revenue_pct: Option<f64>,
    pub yoy_qty_delta: i64,
    pub yoy_qty_pct: Option<f64>,
    pub ytd_revenue_cents: i64,
    pub ytd_qty: i64,
    pub prior_year_full_revenue_cents: i64,
    pub ytd_annual_progress_pct: Option<f64>,
    pub remaining_to_match_prior_cents: i64,
    pub remaining_days_in_period: u32,
    pub daily_pace_needed_cents: i64,
    pub pace_baseline_label: String,
    pub avg_ticket_cents: i64,
    pub pieces_per_ticket: f64,
    pub open_layaways_total_cents: i64,
    pub branches: Vec<BranchYtdProgressDto>,
    pub origin_breakdown: OriginBreakdownDto,
    pub weekly_buckets: Vec<FixedWeekBucketDto>,
}

// Older servers supplied only a numeric quantity and coalesced absent rows to zero.
fn legacy_stock_known() -> bool {
    true
}

/// Compact per-branch available stock entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchStockMiniDto {
    pub store_id: String,
    pub store_code: String,
    pub store_name: String,
    pub available_qty: i64,
}

/// Branch share of sold quantity and revenue for a Programación row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchShareDto {
    pub store_id: String,
    pub store_code: String,
    pub store_name: String,
    pub qty: i64,
    pub revenue_cents: i64,
    pub share_pct: f64,
}

/// Size curve point joining sold qty with available stock across branches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SizeCurvePointDto {
    pub size: String,
    pub sold_qty: i64,
    pub available_stock_total: i64,
    pub by_branch_stock: Vec<BranchStockMiniDto>,
}

/// Production planning ("Programación") matrix row for manufactured garments only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgramacionRowDto {
    pub group_key: String,
    pub line_label: String,
    pub wash_label: String,
    pub sold_qty: i64,
    pub sold_revenue_cents: i64,
    pub branch_shares: Vec<BranchShareDto>,
    pub available_stock_3_stores: i64,
    pub by_branch_stock: Vec<BranchStockMiniDto>,
    pub weekly_run_rate: f64,
    pub weeks_of_cover: Option<f64>,
    pub size_curve: Vec<SizeCurvePointDto>,
}

/// Stock cross-reference input for `build_programacion_rows`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgramacionStockInput {
    pub store_id: String,
    pub store_code: String,
    pub store_name: String,
    pub category: String,
    pub product_name: String,
    pub color: Option<String>,
    pub size: Option<String>,
    pub origin_type: OriginType,
    pub available_qty: i64,
}

/// Branch aggregate metadata, YTD sales, and open layaways for `build_executive_summary`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchSalesAggregateInput {
    pub store_id: String,
    pub store_code: String,
    pub store_name: String,
    pub ytd_revenue_cents: i64,
    pub ytd_qty: i64,
    pub prior_year_full_revenue_cents: i64,
    pub prior_year_ytd_revenue_cents: i64,
    pub open_layaways_cents: i64,
}

/// Response payload for Master sales reports.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SalesReportResponseDto {
    pub start_utc: String,
    pub end_utc: String,
    pub store_id: Option<String>,
    pub store_name: String,
    pub group_by: SalesGroupBy,
    pub total_net_qty: i64,
    pub total_net_revenue_cents: i64,
    pub offline_fallback: bool,
    pub offline_notice: Option<String>,
    pub rows: Vec<SalesReportRowDto>,
    pub individual_sales: Vec<IndividualSaleRowDto>,
    pub heatmap: SalesHeatmapDto,
    pub total_sale_transactions: i64,
    pub approx_timestamp_count: i64,
    pub missing_timestamp_count: i64,
    pub resolved_timezone: String,
    #[serde(default)]
    pub executive_summary: Option<ExecutiveSummaryDto>,
    #[serde(default)]
    pub programacion_rows: Vec<ProgramacionRowDto>,
    #[serde(default)]
    pub store_freshness: Vec<StoreFreshnessDto>,
    #[serde(default)]
    pub whatsapp_summary_text: Option<String>,
    #[serde(default)]
    pub branch_columns: Vec<BranchPeriodMetricDto>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SaleSourceType {
    Sale,
    ArchiveSale,
    LayawayPayoff,
    ExchangeAdjustment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimestampPrecision {
    Exact,
    ArchiveApprox,
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndividualSaleRowDto {
    pub tx_id: String,
    pub folio: Option<String>,
    pub source_type: SaleSourceType,
    pub store_id: String,
    pub store_name: String,
    pub occurred_at_utc: Option<String>,
    pub occurred_at_local: Option<String>,
    pub local_date: Option<String>,
    pub local_time: Option<String>,
    pub local_weekday: Option<u8>,
    pub local_hour: Option<u8>,
    pub timestamp_precision: TimestampPrecision,
    pub line_count: i64,
    pub net_qty: i64,
    pub net_revenue_cents: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeatmapCellState {
    OutOfRange,
    Zero,
    Active,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SalesHeatmapCellDto {
    pub weekday: u8,
    pub hour: u8,
    pub state: HeatmapCellState,
    pub sales_count: i64,
    pub revenue_cents: i64,
    pub units_sold: i64,
    pub approx_count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SalesHeatmapDto {
    pub cells: Vec<SalesHeatmapCellDto>,
}

#[derive(Clone, Copy)]
pub enum ReportTimezone {
    Named(Tz),
    Fixed(FixedOffset),
}

impl ReportTimezone {
    pub fn new(name: Option<&str>, offset_minutes: Option<i32>) -> Self {
        if let Some(zone) = name.and_then(|name| name.parse::<Tz>().ok()) {
            return Self::Named(zone);
        }
        let offset = offset_minutes
            .and_then(|m| m.checked_mul(60))
            .and_then(FixedOffset::east_opt)
            .unwrap_or_else(|| FixedOffset::east_opt(0).unwrap());
        Self::Fixed(offset)
    }

    pub fn local(self, utc: DateTime<Utc>) -> DateTime<FixedOffset> {
        match self {
            Self::Named(tz) => utc.with_timezone(&tz).fixed_offset(),
            Self::Fixed(offset) => utc.with_timezone(&offset),
        }
    }

    // Firebird VENDIDO_EN is a wall clock value stored by the importer with a UTC tag.
    // Only archived tickets have this convention. Migrated payoff times are real instants.
    pub fn ticket_instant(self, stored: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let clock = stored.naive_utc();
        match self {
            Self::Named(tz) => tz
                .from_local_datetime(&clock)
                .earliest()
                .map(|t| t.to_utc()),
            Self::Fixed(offset) => offset
                .from_local_datetime(&clock)
                .single()
                .map(|t| t.to_utc()),
        }
    }

    fn name(self) -> String {
        match self {
            Self::Named(tz) => tz.to_string(),
            Self::Fixed(offset) => format!("UTC{offset}"),
        }
    }
}

pub fn individual_sales(
    lines: &[RawSaleLine],
    timezone: ReportTimezone,
) -> Vec<IndividualSaleRowDto> {
    let mut grouped = HashMap::new();
    for line in lines {
        let row = grouped.entry(&line.tx_id).or_insert_with(|| {
            let utc = line
                .occurred_at_utc
                .as_deref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|t| t.with_timezone(&Utc));
            let local = utc.map(|t| timezone.local(t));
            IndividualSaleRowDto {
                tx_id: line.tx_id.clone(),
                folio: trim_non_empty(line.folio.as_deref()),
                source_type: line.source_type,
                store_id: line.store_id.clone(),
                store_name: line.store_name.clone(),
                occurred_at_utc: utc.map(|t| t.to_rfc3339_opts(SecondsFormat::Nanos, true)),
                occurred_at_local: local.map(|t| t.to_rfc3339()),
                local_date: local.map(|t| t.format("%Y-%m-%d").to_string()),
                local_time: local.map(|t| t.format("%H:%M:%S").to_string()),
                local_weekday: local.map(|t| t.weekday().number_from_monday() as u8),
                local_hour: local.map(|t| t.hour() as u8),
                timestamp_precision: match utc {
                    None => TimestampPrecision::Missing,
                    Some(_) if line.is_readonly_archive => TimestampPrecision::ArchiveApprox,
                    Some(_) => TimestampPrecision::Exact,
                },
                line_count: 0,
                net_qty: 0,
                net_revenue_cents: 0,
            }
        });
        row.line_count += 1;
        row.net_qty += line.qty;
        row.net_revenue_cents += line.revenue_cents;
    }
    let mut rows: Vec<_> = grouped.into_values().collect();
    rows.sort_by(|a, b| {
        a.occurred_at_utc
            .is_none()
            .cmp(&b.occurred_at_utc.is_none())
            .then_with(|| a.occurred_at_utc.cmp(&b.occurred_at_utc))
            .then_with(|| a.store_id.cmp(&b.store_id))
            .then_with(|| a.source_type.cmp(&b.source_type))
            .then_with(|| a.folio.is_none().cmp(&b.folio.is_none()))
            .then_with(|| a.folio.cmp(&b.folio))
            .then_with(|| a.tx_id.cmp(&b.tx_id))
    });
    rows
}

pub fn build_sales_heatmap(
    rows: &[IndividualSaleRowDto],
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    timezone: ReportTimezone,
) -> SalesHeatmapDto {
    let mut cells: Vec<_> = (1..=7)
        .flat_map(|weekday| {
            (0..24).map(move |hour| SalesHeatmapCellDto {
                weekday,
                hour,
                state: HeatmapCellState::OutOfRange,
                sales_count: 0,
                revenue_cents: 0,
                units_sold: 0,
                approx_count: 0,
            })
        })
        .collect();
    let mut cursor = start;
    let mut covered = 0;
    while cursor < end && covered < 168 {
        let local = timezone.local(cursor);
        let idx = local.weekday().num_days_from_monday() as usize * 24 + local.hour() as usize;
        if cells[idx].state == HeatmapCellState::OutOfRange {
            cells[idx].state = HeatmapCellState::Zero;
            covered += 1;
        }
        // Visit each minute boundary, including zones with half-hour DST transitions.
        cursor = DateTime::from_timestamp(cursor.timestamp().div_euclid(60) * 60 + 60, 0).unwrap();
    }
    for row in rows {
        if let (Some(day), Some(hour)) = (row.local_weekday, row.local_hour) {
            let cell = &mut cells[(day as usize - 1) * 24 + hour as usize];
            cell.state = HeatmapCellState::Active;
            cell.sales_count += i64::from(row.source_type != SaleSourceType::ExchangeAdjustment);
            cell.revenue_cents += row.net_revenue_cents;
            cell.units_sold += row.net_qty;
            cell.approx_count +=
                i64::from(row.timestamp_precision == TimestampPrecision::ArchiveApprox);
        }
    }
    SalesHeatmapDto { cells }
}

impl SalesReportResponseDto {
    pub fn populate_sales(
        &mut self,
        mut lines: Vec<RawSaleLine>,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        timezone: ReportTimezone,
        include_approx: bool,
    ) {
        // One filter for the table, every grouping, all three metrics and CSV.
        if !include_approx {
            lines.retain(|line| !line.is_readonly_archive);
        }
        // Ticket queries allow a day on either side for legacy local timestamps.
        // Apply the exact half-open period after recovering the instant.
        lines.retain_mut(|line| {
            if line.source_type != SaleSourceType::ArchiveSale {
                return true;
            }
            let Some(stored) = line
                .occurred_at_utc
                .as_deref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            else {
                return true;
            };
            let Some(instant) = timezone.ticket_instant(stored.to_utc()) else {
                // A skipped DST hour has no corresponding instant.
                line.occurred_at_utc = None;
                return (timezone.local(start).naive_local()..timezone.local(end).naive_local())
                    .contains(&stored.naive_utc());
            };
            line.occurred_at_utc = Some(instant.to_rfc3339());
            (start..end).contains(&instant)
        });
        self.individual_sales = individual_sales(&lines, timezone);
        self.total_net_qty = lines.iter().map(|l| l.qty).sum();
        self.total_net_revenue_cents = lines.iter().map(|l| l.revenue_cents).sum();
        self.total_sale_transactions = self
            .individual_sales
            .iter()
            .filter(|r| r.source_type != SaleSourceType::ExchangeAdjustment)
            .count() as i64;
        self.approx_timestamp_count = self
            .individual_sales
            .iter()
            .filter(|r| r.timestamp_precision == TimestampPrecision::ArchiveApprox)
            .count() as i64;
        self.missing_timestamp_count = self
            .individual_sales
            .iter()
            .filter(|r| r.timestamp_precision == TimestampPrecision::Missing)
            .count() as i64;
        self.resolved_timezone = timezone.name();
        self.heatmap = build_sales_heatmap(&self.individual_sales, start, end, timezone);
        self.rows = aggregate_sales_lines(lines, self.group_by);
    }
}

/// Single SKU row in a store's live restock ("Por surtir") queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestockQueueItemDto {
    pub product_id: String,
    pub barcode: String,
    pub sku: String,
    pub name: String,
    pub category: Option<String>,
    pub color: Option<String>,
    pub size: Option<String>,
    pub net_sold_qty: i64,
    pub master_restocked_qty: i64,
    pub pending_qty: i64,
    pub current_stock_qty: i64,
    #[serde(default = "legacy_stock_known")]
    pub stock_known: bool,
}

/// Response payload for a store's live restock ("Por surtir") queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestockQueueResponseDto {
    pub store_id: String,
    pub store_name: String,
    pub cutoff_utc: String,
    pub refreshed_at_utc: String,
    pub total_pending_qty: i64,
    pub offline_fallback: bool,
    pub offline_notice: Option<String>,
    pub items: Vec<RestockQueueItemDto>,
}

/// Response payload when resetting a store's restock queue cutoff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetRestockQueueResponseDto {
    pub store_id: String,
    pub cutoff_utc: String,
    pub offline_fallback: bool,
    pub offline_notice: Option<String>,
}

const LETTER_SIZE_TOKENS: &[&str] = &[
    "XXS", "XS", "S", "M", "L", "XL", "XXL", "XXXL", "2XL", "3XL", "CH", "MD", "GD", "EG", "EEG",
    "UNI", "UNITALLA",
];

fn trim_non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn parse_apparel_number(token: &str) -> Option<u32> {
    if token.is_empty() || token.len() > 2 || !token.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let val = token.parse::<u32>().ok()?;
    (val <= 60).then_some(val)
}

fn parse_waist_x_length(token: &str) -> Option<String> {
    let sep_idx = token.find(['x', 'X', '/'])?;
    let (left, rest) = token.split_at(sep_idx);
    let sep = rest.chars().next()?;
    let right = &rest[sep.len_utf8()..];
    parse_apparel_number(left)?;
    parse_apparel_number(right)?;
    let normalized_sep = if sep == 'x' { 'X' } else { sep };
    Some(format!("{left}{normalized_sep}{right}"))
}

fn is_standard_size_token(token: &str) -> Option<String> {
    let upper = token.to_ascii_uppercase();
    if LETTER_SIZE_TOKENS.contains(&upper.as_str()) {
        return Some(upper);
    }
    if parse_apparel_number(token).is_some() {
        return Some(token.to_string());
    }
    parse_waist_x_length(token)
}

fn strip_talla_prefix_word(before: &str) -> &str {
    let trimmed =
        before.trim_end_matches(|c: char| c.is_whitespace() || c == '-' || c == '/' || c == ':');
    let last_sep = trimmed.rfind(|c: char| c.is_whitespace() || c == '-' || c == '/');
    let (head, word) = match last_sep {
        Some(idx) => {
            let sep_len = trimmed[idx..].chars().next().map_or(1, char::len_utf8);
            (&trimmed[..idx + sep_len], &trimmed[idx + sep_len..])
        }
        None => ("", trimmed),
    };
    if head
        .trim_end_matches(|c: char| c.is_whitespace() || c == '-' || c == '/')
        .is_empty()
    {
        return trimmed;
    }
    if word.eq_ignore_ascii_case("TALLA")
        || word.eq_ignore_ascii_case("T.")
        || word.eq_ignore_ascii_case("T")
    {
        head.trim_end_matches(|c: char| c.is_whitespace() || c == '-' || c == '/')
    } else {
        trimmed
    }
}

fn strip_inline_t_prefix(raw_token: &str) -> Option<(&str, bool)> {
    let bytes = raw_token.as_bytes();
    if bytes.len() >= 3 && (bytes[0] == b'T' || bytes[0] == b't') && bytes[1] == b'.' {
        return Some((&raw_token[2..], true));
    }
    if bytes.len() >= 2 && (bytes[0] == b'T' || bytes[0] == b't') && bytes[1].is_ascii_digit() {
        return Some((&raw_token[1..], false));
    }
    if raw_token.len() > 5
        && raw_token
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("TALLA"))
    {
        let rest = &raw_token[5..];
        if rest.starts_with(':')
            || rest.starts_with('.')
            || rest.starts_with(|c: char| c.is_ascii_digit())
        {
            return Some((rest.trim_start_matches([':', '.']), true));
        }
    }
    None
}

fn try_extract_trailing_size(
    trimmed_name: &str,
    expected: Option<&str>,
) -> Option<(String, String)> {
    let matches_expected = |candidate: &str| -> Option<String> {
        if let Some(exp) = expected {
            if candidate.eq_ignore_ascii_case(exp) {
                return Some(exp.to_string());
            }
            if let Some(norm) = parse_waist_x_length(candidate) {
                if let Some(exp_norm) = parse_waist_x_length(exp) {
                    if norm == exp_norm {
                        return Some(exp.to_string());
                    }
                }
            }
            None
        } else {
            is_standard_size_token(candidate)
        }
    };

    // 1. Check waist x length at the end separated by whitespace or '-' (keeps '/' inside 32/32 intact).
    if let Some(sep_idx) = trimmed_name.rfind(|c: char| c.is_whitespace() || c == '-') {
        let sep_len = trimmed_name[sep_idx..]
            .chars()
            .next()
            .map_or(1, char::len_utf8);
        let raw_tail = &trimmed_name[sep_idx + sep_len..];
        let token_candidate = strip_inline_t_prefix(raw_tail)
            .map(|(t, _)| t)
            .unwrap_or(raw_tail);
        if parse_waist_x_length(token_candidate).is_some() {
            if let Some(resolved) = matches_expected(token_candidate) {
                let base = strip_talla_prefix_word(&trimmed_name[..sep_idx]);
                if !base.is_empty() {
                    return Some((base.to_string(), resolved));
                }
            }
        }
    }

    // 2. Check trailing token separated by whitespace, '-', or '/'.
    let sep_idx = trimmed_name.rfind(|c: char| c.is_whitespace() || c == '-' || c == '/')?;
    let sep_len = trimmed_name[sep_idx..]
        .chars()
        .next()
        .map_or(1, char::len_utf8);
    let raw_tail = &trimmed_name[sep_idx + sep_len..];
    if raw_tail.is_empty() {
        return None;
    }

    let before = strip_talla_prefix_word(&trimmed_name[..sep_idx]);
    if before.is_empty() {
        return None;
    }

    // Try exact raw tail first (handles explicit sizes like "4XL" or "T32").
    if let Some(resolved) = matches_expected(raw_tail) {
        return Some((before.to_string(), resolved));
    }

    // Try inline T/T./TALLA prefix attached to the tail (e.g. "T32", "T.32", "T.M").
    if let Some((stripped_tail, allow_letters)) = strip_inline_t_prefix(raw_tail) {
        if !stripped_tail.is_empty() {
            let valid_inline = allow_letters
                || parse_apparel_number(stripped_tail).is_some()
                || parse_waist_x_length(stripped_tail).is_some();
            if valid_inline {
                if let Some(resolved) = matches_expected(stripped_tail) {
                    return Some((before.to_string(), resolved));
                }
            }
        }
    }

    None
}

/// Splits a trailing size token from a product name while respecting an optional explicit DB size.
///
/// When `explicit_size` is non-empty, it is preserved (trimmed) and any matching trailing size
/// token in `name` (such as ` - 32`, ` T32`, ` XL`, ` TALLA 32`, `/32`) is stripped for clean
/// `product_color` grouping without mutating persisted catalog records.
///
/// When `explicit_size` is blank, deterministic case-insensitive trailing apparel/jean size
/// tokens are extracted into `(cleaned_base_name, extracted_size)`.
pub fn split_legacy_name_and_size(
    name: &str,
    explicit_size: Option<&str>,
) -> (String, Option<String>) {
    let trimmed_name = name.trim();
    if trimmed_name.is_empty() {
        return (String::new(), trim_non_empty(explicit_size));
    }

    if let Some(explicit) = trim_non_empty(explicit_size) {
        if let Some((cleaned, _)) = try_extract_trailing_size(trimmed_name, Some(&explicit)) {
            return (cleaned, Some(explicit));
        }
        return (trimmed_name.to_string(), Some(explicit));
    }

    if let Some((cleaned, extracted)) = try_extract_trailing_size(trimmed_name, None) {
        return (cleaned, Some(extracted));
    }

    (trimmed_name.to_string(), None)
}

fn join_non_empty_parts(parts: &[Option<&str>]) -> String {
    parts
        .iter()
        .flatten()
        .copied()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" - ")
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let (next_year, next_month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    NaiveDate::from_ymd_opt(next_year, next_month, 1)
        .and_then(|d| d.pred_opt())
        .map(|d| d.day())
        .unwrap_or(30)
}

/// Returns fixed calendar-day week buckets for a given `(year, month)`.
///
/// Always emits `1–7`, `8–14`, `15–21`, `22–28`, plus a 5th bucket when `days_in_month > 28`
/// (`"29"`, `"29–30"`, or `"29–31"`).
pub fn fixed_month_week_buckets(year: i32, month: u32) -> Vec<(u8, u32, u32, String)> {
    let dim = days_in_month(year, month);
    let mut buckets = vec![
        (1, 1, 7, "1–7".to_string()),
        (2, 8, 14, "8–14".to_string()),
        (3, 15, 21, "15–21".to_string()),
        (4, 22, 28, "22–28".to_string()),
    ];
    if dim == 29 {
        buckets.push((5, 29, 29, "29".to_string()));
    } else if dim == 30 {
        buckets.push((5, 29, 30, "29–30".to_string()));
    } else if dim >= 31 {
        buckets.push((5, 29, dim, format!("29–{dim}")));
    }
    buckets
}

/// Computes revenue and unit breakdown by origin type.
///
/// `propio_taller_revenue_cents` sums manufactured and Bastillas service revenue,
/// while `manufactured_qty` strictly excludes `OriginType::Service`.
pub fn build_origin_breakdown(lines: &[RawSaleLine]) -> OriginBreakdownDto {
    let mut out = OriginBreakdownDto::default();
    for line in lines {
        match line.origin_type {
            OriginType::Manufactured => {
                out.manufactured_revenue_cents += line.revenue_cents;
                out.manufactured_qty += line.qty;
            }
            OriginType::Service => {
                out.service_bastillas_revenue_cents += line.revenue_cents;
                out.service_bastillas_qty += line.qty;
            }
            OriginType::Resale => {
                out.resale_revenue_cents += line.revenue_cents;
                out.resale_qty += line.qty;
            }
        }
    }
    out.propio_taller_revenue_cents =
        out.manufactured_revenue_cents + out.service_bastillas_revenue_cents;
    out
}

fn pct_change(current: i64, prior: i64) -> Option<f64> {
    if prior > 0 {
        Some(((current - prior) as f64 / prior as f64) * 100.0)
    } else {
        None
    }
}

fn line_local_day(line: &RawSaleLine, tz: ReportTimezone) -> Option<u32> {
    let stored = line
        .occurred_at_utc
        .as_deref()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))?;
    if line.source_type == SaleSourceType::ArchiveSale {
        return Some(tz.ticket_instant(stored).map_or_else(|| stored.day(), |u| tz.local(u).day()));
    }
    Some(tz.local(stored).day())
}

/// Builds the owner executive summary comparing current lines against prior-year lines and YTD targets.
#[allow(clippy::too_many_arguments)]
pub fn build_executive_summary(
    current_lines: &[RawSaleLine],
    prior_year_lines: &[RawSaleLine],
    branches: Vec<BranchSalesAggregateInput>,
    current_month_year: Option<(i32, u32)>,
    tz: ReportTimezone,
    prior_period_label: &str,
    remaining_days_in_period: u32,
    ticket_count: i64,
    total_revenue_cents: i64,
    total_qty: i64,
) -> ExecutiveSummaryDto {
    let prior_year_period_revenue_cents: i64 =
        prior_year_lines.iter().map(|l| l.revenue_cents).sum();
    let prior_year_period_qty: i64 = prior_year_lines.iter().map(|l| l.qty).sum();
    let yoy_revenue_delta_cents = total_revenue_cents - prior_year_period_revenue_cents;
    let yoy_revenue_pct = pct_change(total_revenue_cents, prior_year_period_revenue_cents);
    let yoy_qty_delta = total_qty - prior_year_period_qty;
    let yoy_qty_pct = pct_change(total_qty, prior_year_period_qty);

    let ytd_revenue_cents: i64 = branches.iter().map(|b| b.ytd_revenue_cents).sum();
    let ytd_qty: i64 = branches.iter().map(|b| b.ytd_qty).sum();
    let prior_year_full_revenue_cents: i64 =
        branches.iter().map(|b| b.prior_year_full_revenue_cents).sum();
    let ytd_annual_progress_pct = if prior_year_full_revenue_cents > 0 {
        Some((ytd_revenue_cents as f64 / prior_year_full_revenue_cents as f64) * 100.0)
    } else {
        None
    };

    let raw_remaining = prior_year_period_revenue_cents - total_revenue_cents;
    let remaining_to_match_prior_cents = raw_remaining.max(0);
    let daily_pace_needed_cents =
        if remaining_to_match_prior_cents > 0 && remaining_days_in_period > 0 {
            let days = remaining_days_in_period as i64;
            (remaining_to_match_prior_cents + days - 1) / days
        } else {
            0
        };
    let pace_baseline_label = if remaining_to_match_prior_cents > 0 {
        format!("Falta para igualar {prior_period_label}")
    } else {
        format!("Meta {prior_period_label} superada")
    };

    let avg_ticket_cents = if ticket_count > 0 {
        total_revenue_cents / ticket_count
    } else {
        0
    };
    let pieces_per_ticket = if ticket_count > 0 {
        total_qty as f64 / ticket_count as f64
    } else {
        0.0
    };
    let open_layaways_total_cents: i64 = branches.iter().map(|b| b.open_layaways_cents).sum();

    let branch_meta: BTreeMap<String, (String, String)> = branches
        .iter()
        .map(|b| (b.store_id.clone(), (b.store_code.clone(), b.store_name.clone())))
        .collect();

    let mut branch_dtos: Vec<BranchYtdProgressDto> = branches
        .into_iter()
        .map(|b| {
            let annual_progress_pct = if b.prior_year_full_revenue_cents > 0 {
                Some((b.ytd_revenue_cents as f64 / b.prior_year_full_revenue_cents as f64) * 100.0)
            } else {
                None
            };
            let branch_share_pct = if ytd_revenue_cents > 0 {
                (b.ytd_revenue_cents as f64 / ytd_revenue_cents as f64) * 100.0
            } else {
                0.0
            };
            BranchYtdProgressDto {
                store_id: b.store_id,
                store_code: b.store_code,
                store_name: b.store_name,
                ytd_revenue_cents: b.ytd_revenue_cents,
                ytd_qty: b.ytd_qty,
                prior_year_full_revenue_cents: b.prior_year_full_revenue_cents,
                prior_year_ytd_revenue_cents: b.prior_year_ytd_revenue_cents,
                annual_progress_pct,
                branch_share_pct,
                open_layaways_cents: b.open_layaways_cents,
            }
        })
        .collect();
    branch_dtos.sort_by(|a, b| {
        a.store_code
            .cmp(&b.store_code)
            .then_with(|| a.store_name.cmp(&b.store_name))
            .then_with(|| a.store_id.cmp(&b.store_id))
    });

    let origin_breakdown = build_origin_breakdown(current_lines);

    let weekly_buckets = if let Some((year, month)) = current_month_year {
        let defs = fixed_month_week_buckets(year, month);
        let mut buckets: Vec<FixedWeekBucketDto> = defs
            .into_iter()
            .map(|(bucket_index, start_day, end_day, label)| FixedWeekBucketDto {
                bucket_index,
                label,
                start_day,
                end_day,
                current_revenue_cents: 0,
                current_qty: 0,
                prior_year_revenue_cents: 0,
                prior_year_qty: 0,
                yoy_delta_cents: 0,
                yoy_pct: None,
                by_branch: Vec::new(),
            })
            .collect();
        let mut branch_maps: Vec<BTreeMap<String, BranchPeriodMetricDto>> =
            vec![BTreeMap::new(); buckets.len()];

        for line in current_lines {
            if let Some(day) = line_local_day(line, tz) {
                if let Some(idx) = buckets
                    .iter()
                    .position(|b| day >= b.start_day && day <= b.end_day)
                {
                    buckets[idx].current_revenue_cents += line.revenue_cents;
                    buckets[idx].current_qty += line.qty;
                    let (code, name) = branch_meta
                        .get(&line.store_id)
                        .cloned()
                        .unwrap_or_else(|| (line.store_id.clone(), line.store_name.clone()));
                    let entry = branch_maps[idx]
                        .entry(line.store_id.clone())
                        .or_insert_with(|| BranchPeriodMetricDto {
                            store_id: line.store_id.clone(),
                            store_code: code,
                            store_name: name,
                            revenue_cents: 0,
                            qty: 0,
                        });
                    entry.revenue_cents += line.revenue_cents;
                    entry.qty += line.qty;
                }
            }
        }
        for line in prior_year_lines {
            if let Some(day) = line_local_day(line, tz) {
                if let Some(idx) = buckets
                    .iter()
                    .position(|b| day >= b.start_day && day <= b.end_day)
                {
                    buckets[idx].prior_year_revenue_cents += line.revenue_cents;
                    buckets[idx].prior_year_qty += line.qty;
                }
            }
        }
        for (bucket, map) in buckets.iter_mut().zip(branch_maps.into_iter()) {
            bucket.yoy_delta_cents = bucket.current_revenue_cents - bucket.prior_year_revenue_cents;
            bucket.yoy_pct = pct_change(bucket.current_revenue_cents, bucket.prior_year_revenue_cents);
            let mut by_branch: Vec<BranchPeriodMetricDto> = map.into_values().collect();
            by_branch.sort_by(|a, b| {
                a.store_code
                    .cmp(&b.store_code)
                    .then_with(|| a.store_name.cmp(&b.store_name))
                    .then_with(|| a.store_id.cmp(&b.store_id))
            });
            bucket.by_branch = by_branch;
        }
        buckets
    } else {
        Vec::new()
    };

    ExecutiveSummaryDto {
        prior_year_period_revenue_cents,
        prior_year_period_qty,
        yoy_revenue_delta_cents,
        yoy_revenue_pct,
        yoy_qty_delta,
        yoy_qty_pct,
        ytd_revenue_cents,
        ytd_qty,
        prior_year_full_revenue_cents,
        ytd_annual_progress_pct,
        remaining_to_match_prior_cents,
        remaining_days_in_period,
        daily_pace_needed_cents,
        pace_baseline_label,
        avg_ticket_cents,
        pieces_per_ticket,
        open_layaways_total_cents,
        branches: branch_dtos,
        origin_breakdown,
        weekly_buckets,
    }
}

fn size_sort_key(size: &str) -> (u8, u32, String) {
    let trimmed = size.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("sin talla") {
        return (2, u32::MAX, String::new());
    }
    let digits: String = trimmed.chars().take_while(|c| c.is_ascii_digit()).collect();
    if !digits.is_empty() {
        if let Ok(n) = digits.parse::<u32>() {
            return (0, n, trimmed.to_ascii_lowercase());
        }
    }
    let alpha_rank = match trimmed.to_ascii_uppercase().as_str() {
        "XXS" => 10,
        "XS" | "ECH" => 20,
        "S" | "CH" => 30,
        "M" | "MD" => 40,
        "L" | "GD" => 50,
        "XL" | "EG" => 60,
        "XXL" | "2XL" | "EEG" => 70,
        "XXXL" | "3XL" => 80,
        "UNI" | "UNITALLA" => 90,
        _ => 100,
    };
    (1, alpha_rank, trimmed.to_ascii_lowercase())
}

/// Builds the Programación production-planning matrix strictly from `OriginType::Manufactured` rows.
pub fn build_programacion_rows(
    lines: &[RawSaleLine],
    stock_inputs: &[ProgramacionStockInput],
    stores: &[(String, String, String)],
    period_weeks: f64,
) -> Vec<ProgramacionRowDto> {
    struct Accum {
        line_label: String,
        wash_label: String,
        sold_qty: i64,
        sold_revenue_cents: i64,
        branch_sales: BTreeMap<String, (i64, i64)>,
        branch_stock: BTreeMap<String, i64>,
        size_sold: BTreeMap<String, i64>,
        size_stock: BTreeMap<String, BTreeMap<String, i64>>,
    }

    let mut groups: BTreeMap<String, Accum> = BTreeMap::new();

    for line in lines {
        if line.origin_type != OriginType::Manufactured {
            continue;
        }
        let line_label = trim_non_empty(line.department_name.as_deref())
            .unwrap_or_else(|| "Sin categoría".to_string());
        let wash_label = extract_wash_group(line.color.as_deref(), &line.name);
        let group_key = format!("{}::{}", line_label.to_lowercase(), wash_label.to_lowercase());
        let (_, size_opt) = split_legacy_name_and_size(&line.name, line.size.as_deref());
        let size_label = size_opt.unwrap_or_else(|| "Sin talla".to_string());

        let acc = groups.entry(group_key).or_insert_with(|| Accum {
            line_label,
            wash_label,
            sold_qty: 0,
            sold_revenue_cents: 0,
            branch_sales: BTreeMap::new(),
            branch_stock: BTreeMap::new(),
            size_sold: BTreeMap::new(),
            size_stock: BTreeMap::new(),
        });
        acc.sold_qty += line.qty;
        acc.sold_revenue_cents += line.revenue_cents;
        let bs = acc.branch_sales.entry(line.store_id.clone()).or_insert((0, 0));
        bs.0 += line.qty;
        bs.1 += line.revenue_cents;
        *acc.size_sold.entry(size_label).or_insert(0) += line.qty;
    }

    for stock in stock_inputs {
        if stock.origin_type != OriginType::Manufactured {
            continue;
        }
        let line_label = trim_non_empty(Some(&stock.category))
            .unwrap_or_else(|| "Sin categoría".to_string());
        let wash_label = extract_wash_group(stock.color.as_deref(), &stock.product_name);
        let group_key = format!("{}::{}", line_label.to_lowercase(), wash_label.to_lowercase());
        let (_, size_opt) =
            split_legacy_name_and_size(&stock.product_name, stock.size.as_deref());
        let size_label = size_opt.unwrap_or_else(|| "Sin talla".to_string());

        let acc = groups.entry(group_key).or_insert_with(|| Accum {
            line_label,
            wash_label,
            sold_qty: 0,
            sold_revenue_cents: 0,
            branch_sales: BTreeMap::new(),
            branch_stock: BTreeMap::new(),
            size_sold: BTreeMap::new(),
            size_stock: BTreeMap::new(),
        });
        let avail = stock.available_qty.max(0);
        *acc.branch_stock.entry(stock.store_id.clone()).or_insert(0) += avail;
        *acc.size_stock
            .entry(size_label)
            .or_default()
            .entry(stock.store_id.clone())
            .or_insert(0) += avail;
    }

    let mut rows: Vec<ProgramacionRowDto> = groups
        .into_iter()
        .filter(|(_, acc)| acc.sold_qty != 0 || acc.sold_revenue_cents != 0 || acc.branch_stock.values().sum::<i64>() > 0)
        .map(|(group_key, acc)| {
            let branch_shares: Vec<BranchShareDto> = stores
                .iter()
                .map(|(id, code, name)| {
                    let (qty, rev) = acc.branch_sales.get(id).copied().unwrap_or((0, 0));
                    let share_pct = if acc.sold_qty > 0 {
                        (qty as f64 / acc.sold_qty as f64) * 100.0
                    } else {
                        0.0
                    };
                    BranchShareDto {
                        store_id: id.clone(),
                        store_code: code.clone(),
                        store_name: name.clone(),
                        qty,
                        revenue_cents: rev,
                        share_pct,
                    }
                })
                .collect();

            let by_branch_stock: Vec<BranchStockMiniDto> = stores
                .iter()
                .map(|(id, code, name)| BranchStockMiniDto {
                    store_id: id.clone(),
                    store_code: code.clone(),
                    store_name: name.clone(),
                    available_qty: acc.branch_stock.get(id).copied().unwrap_or(0),
                })
                .collect();

            let available_stock_3_stores: i64 =
                by_branch_stock.iter().map(|b| b.available_qty).sum();
            let weekly_run_rate = if period_weeks > 0.0 && acc.sold_qty > 0 {
                acc.sold_qty as f64 / period_weeks
            } else {
                0.0
            };
            let weeks_of_cover = if weekly_run_rate > 0.0 {
                Some(available_stock_3_stores as f64 / weekly_run_rate)
            } else {
                None
            };

            let mut all_sizes: Vec<String> = acc
                .size_sold
                .keys()
                .chain(acc.size_stock.keys())
                .cloned()
                .collect();
            all_sizes.sort_by_key(|s| size_sort_key(s));
            all_sizes.dedup();

            let size_curve: Vec<SizeCurvePointDto> = all_sizes
                .into_iter()
                .map(|size| {
                    let sold_qty = acc.size_sold.get(&size).copied().unwrap_or(0);
                    let stock_map = acc.size_stock.get(&size);
                    let sz_branch_stock: Vec<BranchStockMiniDto> = stores
                        .iter()
                        .map(|(id, code, name)| BranchStockMiniDto {
                            store_id: id.clone(),
                            store_code: code.clone(),
                            store_name: name.clone(),
                            available_qty: stock_map
                                .and_then(|m| m.get(id))
                                .copied()
                                .unwrap_or(0),
                        })
                        .collect();
                    let available_stock_total: i64 =
                        sz_branch_stock.iter().map(|b| b.available_qty).sum();
                    SizeCurvePointDto {
                        size,
                        sold_qty,
                        available_stock_total,
                        by_branch_stock: sz_branch_stock,
                    }
                })
                .collect();

            ProgramacionRowDto {
                group_key,
                line_label: acc.line_label,
                wash_label: acc.wash_label,
                sold_qty: acc.sold_qty,
                sold_revenue_cents: acc.sold_revenue_cents,
                branch_shares,
                available_stock_3_stores,
                by_branch_stock,
                weekly_run_rate,
                weeks_of_cover,
                size_curve,
            }
        })
        .collect();

    rows.sort_by(|a, b| {
        b.sold_qty
            .cmp(&a.sold_qty)
            .then_with(|| a.line_label.cmp(&b.line_label))
            .then_with(|| a.wash_label.cmp(&b.wash_label))
    });
    rows
}

fn fmt_mxn(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let abs = cents.unsigned_abs();
    let pesos = abs / 100;
    let rem = abs % 100;
    let digits = pesos.to_string();
    let mut with_commas = String::with_capacity(digits.len() + digits.len() / 3);
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (digits.len() - idx) % 3 == 0 {
            with_commas.push(',');
        }
        with_commas.push(ch);
    }
    format!("{sign}${with_commas}.{rem:02}")
}

/// Formats a concise Spanish WhatsApp summary for the store owner.
pub fn format_whatsapp_summary(report: &SalesReportResponseDto, period_label: &str) -> String {
    let mut out = String::new();
    let _ = writeln!(
        &mut out,
        "*FerSal — Resumen {period_label}* ({})",
        report.store_name
    );
    let _ = write!(
        &mut out,
        "Venta total: {} ({} piezas)",
        fmt_mxn(report.total_net_revenue_cents),
        report.total_net_qty
    );
    if let Some(exec) = &report.executive_summary {
        if let Some(pct) = exec.yoy_revenue_pct {
            let sign = if pct >= 0.0 { "+" } else { "" };
            let _ = write!(&mut out, " | YoY: {sign}{pct:.1}%");
        }
        let _ = writeln!(&mut out);

        if !report.branch_columns.is_empty() {
            let _ = writeln!(&mut out, "\n*Por sucursal:*");
            let total_rev = report.total_net_revenue_cents;
            for b in &report.branch_columns {
                let share = if total_rev > 0 {
                    (b.revenue_cents as f64 / total_rev as f64) * 100.0
                } else {
                    0.0
                };
                let _ = writeln!(
                    &mut out,
                    "• {}: {} ({} pzas, {share:.1}%)",
                    b.store_name,
                    fmt_mxn(b.revenue_cents),
                    b.qty
                );
            }
        }

        let ob = &exec.origin_breakdown;
        let _ = writeln!(&mut out, "\n*Origen:*");
        let _ = writeln!(
            &mut out,
            "• Propio / Taller: {} ({} pzas prenda)",
            fmt_mxn(ob.propio_taller_revenue_cents),
            ob.manufactured_qty
        );
        if ob.service_bastillas_revenue_cents != 0 || ob.service_bastillas_qty != 0 {
            let _ = writeln!(
                &mut out,
                "• Bastillas: {} ({} servicios)",
                fmt_mxn(ob.service_bastillas_revenue_cents),
                ob.service_bastillas_qty
            );
        }
        let _ = writeln!(
            &mut out,
            "• Reventa: {} ({} pzas)",
            fmt_mxn(ob.resale_revenue_cents),
            ob.resale_qty
        );

        let _ = write!(
            &mut out,
            "\n*Acumulado año (YTD):* {}",
            fmt_mxn(exec.ytd_revenue_cents)
        );
        if let Some(prog) = exec.ytd_annual_progress_pct {
            let _ = write!(&mut out, " ({prog:.1}% del año anterior)");
        }
        let _ = writeln!(&mut out);

        if exec.remaining_to_match_prior_cents > 0 {
            let _ = writeln!(
                &mut out,
                "{}: {} | Ritmo diario necesario: {}",
                exec.pace_baseline_label,
                fmt_mxn(exec.remaining_to_match_prior_cents),
                fmt_mxn(exec.daily_pace_needed_cents)
            );
        } else {
            let _ = writeln!(&mut out, "{}", exec.pace_baseline_label);
        }

        let _ = writeln!(
            &mut out,
            "Apartados abiertos: {}",
            fmt_mxn(exec.open_layaways_total_cents)
        );
    } else {
        let _ = writeln!(&mut out);
    }
    out.trim_end().to_string()
}

/// Aggregates normalized net-sales lines according to `group_by`, filtering zero-net rows
/// and sorting descending by `net_qty`, then ascending by `label`.
pub fn aggregate_sales_lines(
    lines: Vec<RawSaleLine>,
    group_by: SalesGroupBy,
) -> Vec<SalesReportRowDto> {
    if group_by == SalesGroupBy::BySale {
        return Vec::new();
    }
    let mut grouped: HashMap<String, SalesReportRowDto> = HashMap::new();

    for line in lines {
        if group_by == SalesGroupBy::Programacion && line.origin_type != OriginType::Manufactured {
            continue;
        }
        let category = trim_non_empty(line.department_name.as_deref());
        let color = trim_non_empty(line.color.as_deref());
        let (base_name, resolved_size) =
            split_legacy_name_and_size(&line.name, line.size.as_deref());

        let (group_key, template) = match group_by {
            SalesGroupBy::BySale => unreachable!(),
            SalesGroupBy::Programacion => {
                let line_label = category
                    .clone()
                    .unwrap_or_else(|| "Sin categoría".to_string());
                let wash = extract_wash_group(line.color.as_deref(), &line.name);
                let key = format!("{}::{}", line_label.to_lowercase(), wash.to_lowercase());
                let label = format!("{line_label} — {wash}");
                (
                    key.clone(),
                    SalesReportRowDto {
                        group_key: key,
                        label,
                        category: Some(line_label),
                        product_name: None,
                        color: Some(wash),
                        size: None,
                        barcode: None,
                        sku: None,
                        net_qty: 0,
                        net_revenue_cents: 0,
                        origin_type: OriginType::Manufactured,
                    },
                )
            }
            SalesGroupBy::Category => {
                let key = category
                    .as_deref()
                    .map(str::to_lowercase)
                    .unwrap_or_else(|| "__uncategorized__".to_string());
                let label = category
                    .clone()
                    .unwrap_or_else(|| "Sin categoría".to_string());
                (
                    key.clone(),
                    SalesReportRowDto {
                        group_key: key,
                        label,
                        category,
                        product_name: None,
                        color: None,
                        size: None,
                        barcode: None,
                        sku: None,
                        net_qty: 0,
                        net_revenue_cents: 0,
                        origin_type: line.origin_type,
                    },
                )
            }
            SalesGroupBy::ProductColor => {
                let key = format!(
                    "{}::{}",
                    base_name.to_lowercase(),
                    color.as_deref().map(str::to_lowercase).unwrap_or_default()
                );
                let label = join_non_empty_parts(&[Some(&base_name), color.as_deref()]);
                (
                    key.clone(),
                    SalesReportRowDto {
                        group_key: key,
                        label,
                        category,
                        product_name: Some(base_name),
                        color,
                        size: None,
                        barcode: None,
                        sku: None,
                        net_qty: 0,
                        net_revenue_cents: 0,
                        origin_type: line.origin_type,
                    },
                )
            }
            SalesGroupBy::ProductColorSize => {
                let key = format!(
                    "{}::{}::{}",
                    base_name.to_lowercase(),
                    color.as_deref().map(str::to_lowercase).unwrap_or_default(),
                    resolved_size
                        .as_deref()
                        .map(str::to_lowercase)
                        .unwrap_or_default()
                );
                let label = join_non_empty_parts(&[
                    Some(&base_name),
                    color.as_deref(),
                    resolved_size.as_deref(),
                ]);
                (
                    key.clone(),
                    SalesReportRowDto {
                        group_key: key,
                        label,
                        category,
                        product_name: Some(base_name),
                        color,
                        size: resolved_size,
                        barcode: None,
                        sku: None,
                        net_qty: 0,
                        net_revenue_cents: 0,
                        origin_type: line.origin_type,
                    },
                )
            }
            SalesGroupBy::SkuDetail => {
                let key = line.product_id.to_string();
                let raw_name = line.name.trim().to_string();
                let label = if raw_name.is_empty() {
                    key.clone()
                } else {
                    raw_name.clone()
                };
                (
                    key.clone(),
                    SalesReportRowDto {
                        group_key: key,
                        label,
                        category,
                        product_name: Some(raw_name).filter(|s| !s.is_empty()),
                        color,
                        size: resolved_size,
                        barcode: trim_non_empty(Some(&line.barcode)),
                        sku: trim_non_empty(Some(&line.sku)),
                        net_qty: 0,
                        net_revenue_cents: 0,
                        origin_type: line.origin_type,
                    },
                )
            }
        };

        let entry = grouped.entry(group_key).or_insert(template);
        if entry.category.is_none() {
            entry.category = trim_non_empty(line.department_name.as_deref());
        }
        entry.net_qty += line.qty;
        entry.net_revenue_cents += line.revenue_cents;
    }

    let mut rows: Vec<SalesReportRowDto> = grouped
        .into_values()
        .filter(|row| !(row.net_qty == 0 && row.net_revenue_cents == 0))
        .collect();

    rows.sort_by(|a, b| {
        b.net_qty
            .cmp(&a.net_qty)
            .then_with(|| a.label.cmp(&b.label))
            .then_with(|| a.group_key.cmp(&b.group_key))
    });

    rows
}

fn push_csv_field(out: &mut String, field: &str) {
    let needs_quotes = field.contains([',', '"', '\n', '\r']);
    if !needs_quotes {
        out.push_str(field);
        return;
    }
    out.push('"');
    for ch in field.chars() {
        if ch == '"' {
            out.push_str("\"\"");
        } else {
            out.push(ch);
        }
    }
    out.push('"');
}

fn push_csv_row(out: &mut String, fields: &[&str]) {
    for (idx, field) in fields.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        push_csv_field(out, field);
    }
    out.push_str("\r\n");
}

/// Serializes a sales report into an Excel-friendly UTF-8 BOM CSV string with Spanish headers,
/// RFC-4180 quoting, MXN decimal amounts, and a summary totals row.
pub fn sales_report_to_csv(report: &SalesReportResponseDto) -> String {
    let mut out = String::from("\u{FEFF}");
    let multi_branch = report.store_id.is_none() && report.branch_columns.len() > 1;

    match report.group_by {
        SalesGroupBy::Programacion => {
            let store_names: Vec<String> = if !report.branch_columns.is_empty() {
                report
                    .branch_columns
                    .iter()
                    .map(|b| b.store_name.clone())
                    .collect()
            } else {
                report
                    .programacion_rows
                    .first()
                    .map(|r| r.by_branch_stock.iter().map(|b| b.store_name.clone()).collect())
                    .unwrap_or_default()
            };
            let mut headers: Vec<&str> = vec![
                "Línea",
                "Lavado",
                "Vendido (pzas)",
                "Venta ($)",
                "Disponible (3 tiendas)",
                "Semanas cobertura",
            ];
            for name in &store_names {
                headers.push(name.as_str());
            }
            push_csv_row(&mut out, &headers);
            let mut total_sold: i64 = 0;
            let mut total_rev: i64 = 0;
            let mut total_stock: i64 = 0;
            for row in &report.programacion_rows {
                total_sold += row.sold_qty;
                total_rev += row.sold_revenue_cents;
                total_stock += row.available_stock_3_stores;
                let sold = row.sold_qty.to_string();
                let rev = Money::from_cents(row.sold_revenue_cents).to_decimal_string();
                let avail = row.available_stock_3_stores.to_string();
                let woc = row
                    .weeks_of_cover
                    .map(|w| format!("{w:.1}"))
                    .unwrap_or_default();
                let mut fields: Vec<String> = vec![
                    row.line_label.clone(),
                    row.wash_label.clone(),
                    sold,
                    rev,
                    avail,
                    woc,
                ];
                for name in &store_names {
                    let qty = row
                        .branch_shares
                        .iter()
                        .find(|b| &b.store_name == name)
                        .map(|b| b.qty)
                        .unwrap_or(0);
                    fields.push(qty.to_string());
                }
                let refs: Vec<&str> = fields.iter().map(String::as_str).collect();
                push_csv_row(&mut out, &refs);
            }
            let mut totals = vec![
                "Total".to_string(),
                String::new(),
                total_sold.to_string(),
                Money::from_cents(total_rev).to_decimal_string(),
                total_stock.to_string(),
                String::new(),
            ];
            for name in &store_names {
                let qty = report
                    .branch_columns
                    .iter()
                    .find(|b| &b.store_name == name)
                    .map(|b| b.qty)
                    .unwrap_or(0);
                totals.push(qty.to_string());
            }
            let refs: Vec<&str> = totals.iter().map(String::as_str).collect();
            push_csv_row(&mut out, &refs);
        }
        SalesGroupBy::BySale => {
            push_csv_row(
                &mut out,
                &[
                    "ID transacción",
                    "Folio",
                    "Tipo",
                    "Sucursal",
                    "Fecha local",
                    "Hora local",
                    "Día semana (1-7)",
                    "Hora (0-23)",
                    "Marca temporal local",
                    "Marca temporal UTC",
                    "Precisión hora",
                    "Líneas",
                    "Unidades netas",
                    "Importe neto (MXN)",
                ],
            );
            for row in &report.individual_sales {
                let source = match row.source_type {
                    SaleSourceType::Sale => "sale",
                    SaleSourceType::ArchiveSale => "archive_sale",
                    SaleSourceType::LayawayPayoff => "layaway_payoff",
                    SaleSourceType::ExchangeAdjustment => "exchange_adjustment",
                };
                let precision = match row.timestamp_precision {
                    TimestampPrecision::Exact => "exact",
                    TimestampPrecision::ArchiveApprox => "archive_approx",
                    TimestampPrecision::Missing => "missing",
                };
                push_csv_row(
                    &mut out,
                    &[
                        &row.tx_id,
                        row.folio.as_deref().unwrap_or(""),
                        source,
                        &row.store_name,
                        row.local_date.as_deref().unwrap_or(""),
                        row.local_time.as_deref().unwrap_or(""),
                        &row.local_weekday.map(|v| v.to_string()).unwrap_or_default(),
                        &row.local_hour.map(|v| v.to_string()).unwrap_or_default(),
                        row.occurred_at_local.as_deref().unwrap_or(""),
                        row.occurred_at_utc.as_deref().unwrap_or(""),
                        precision,
                        &row.line_count.to_string(),
                        &row.net_qty.to_string(),
                        &Money::from_cents(row.net_revenue_cents).to_decimal_string(),
                    ],
                );
            }
            push_csv_row(
                &mut out,
                &[
                    "Total",
                    "",
                    "",
                    "",
                    "",
                    "",
                    "",
                    "",
                    "",
                    "",
                    "",
                    "",
                    &report.total_net_qty.to_string(),
                    &Money::from_cents(report.total_net_revenue_cents).to_decimal_string(),
                ],
            );
        }
        SalesGroupBy::Category => {
            let mut headers = vec!["Categoría", "Cantidad neta", "Venta neta (MXN)"];
            if multi_branch {
                for b in &report.branch_columns {
                    headers.push(b.store_name.as_str());
                }
            }
            push_csv_row(&mut out, &headers);
            for row in &report.rows {
                let qty = row.net_qty.to_string();
                let rev = Money::from_cents(row.net_revenue_cents).to_decimal_string();
                let mut fields = vec![row.label.as_str(), qty.as_str(), rev.as_str()];
                if multi_branch {
                    fields.extend(std::iter::repeat_n("", report.branch_columns.len()));
                }
                push_csv_row(&mut out, &fields);
            }
            let total_qty = report.total_net_qty.to_string();
            let total_rev = Money::from_cents(report.total_net_revenue_cents).to_decimal_string();
            let mut totals = vec!["Total".to_string(), total_qty, total_rev];
            if multi_branch {
                for b in &report.branch_columns {
                    totals.push(Money::from_cents(b.revenue_cents).to_decimal_string());
                }
            }
            let refs: Vec<&str> = totals.iter().map(String::as_str).collect();
            push_csv_row(&mut out, &refs);
        }
        SalesGroupBy::ProductColor => {
            let mut headers = vec![
                "Producto",
                "Color",
                "Categoría",
                "Cantidad neta",
                "Venta neta (MXN)",
            ];
            if multi_branch {
                for b in &report.branch_columns {
                    headers.push(b.store_name.as_str());
                }
            }
            push_csv_row(&mut out, &headers);
            for row in &report.rows {
                let product = row.product_name.as_deref().unwrap_or(&row.label);
                let color = row.color.as_deref().unwrap_or("");
                let category = row.category.as_deref().unwrap_or("");
                let qty = row.net_qty.to_string();
                let rev = Money::from_cents(row.net_revenue_cents).to_decimal_string();
                let mut fields = vec![product, color, category, qty.as_str(), rev.as_str()];
                if multi_branch {
                    fields.extend(std::iter::repeat_n("", report.branch_columns.len()));
                }
                push_csv_row(&mut out, &fields);
            }
            let total_qty = report.total_net_qty.to_string();
            let total_rev = Money::from_cents(report.total_net_revenue_cents).to_decimal_string();
            let mut totals = vec!["Total".to_string(), String::new(), String::new(), total_qty, total_rev];
            if multi_branch {
                for b in &report.branch_columns {
                    totals.push(Money::from_cents(b.revenue_cents).to_decimal_string());
                }
            }
            let refs: Vec<&str> = totals.iter().map(String::as_str).collect();
            push_csv_row(&mut out, &refs);
        }
        SalesGroupBy::ProductColorSize => {
            let mut headers = vec![
                "Producto",
                "Color",
                "Talla",
                "Categoría",
                "Cantidad neta",
                "Venta neta (MXN)",
            ];
            if multi_branch {
                for b in &report.branch_columns {
                    headers.push(b.store_name.as_str());
                }
            }
            push_csv_row(&mut out, &headers);
            for row in &report.rows {
                let product = row.product_name.as_deref().unwrap_or(&row.label);
                let color = row.color.as_deref().unwrap_or("");
                let size = row.size.as_deref().unwrap_or("");
                let category = row.category.as_deref().unwrap_or("");
                let qty = row.net_qty.to_string();
                let rev = Money::from_cents(row.net_revenue_cents).to_decimal_string();
                let mut fields = vec![product, color, size, category, qty.as_str(), rev.as_str()];
                if multi_branch {
                    fields.extend(std::iter::repeat_n("", report.branch_columns.len()));
                }
                push_csv_row(&mut out, &fields);
            }
            let total_qty = report.total_net_qty.to_string();
            let total_rev = Money::from_cents(report.total_net_revenue_cents).to_decimal_string();
            let mut totals = vec![
                "Total".to_string(),
                String::new(),
                String::new(),
                String::new(),
                total_qty,
                total_rev,
            ];
            if multi_branch {
                for b in &report.branch_columns {
                    totals.push(Money::from_cents(b.revenue_cents).to_decimal_string());
                }
            }
            let refs: Vec<&str> = totals.iter().map(String::as_str).collect();
            push_csv_row(&mut out, &refs);
        }
        SalesGroupBy::SkuDetail => {
            let mut headers = vec![
                "Código de barras",
                "SKU",
                "Producto",
                "Color",
                "Talla",
                "Categoría",
                "Cantidad neta",
                "Venta neta (MXN)",
            ];
            if multi_branch {
                for b in &report.branch_columns {
                    headers.push(b.store_name.as_str());
                }
            }
            push_csv_row(&mut out, &headers);
            for row in &report.rows {
                let barcode = row.barcode.as_deref().unwrap_or("");
                let sku = row.sku.as_deref().unwrap_or("");
                let product = row.product_name.as_deref().unwrap_or(&row.label);
                let color = row.color.as_deref().unwrap_or("");
                let size = row.size.as_deref().unwrap_or("");
                let category = row.category.as_deref().unwrap_or("");
                let qty = row.net_qty.to_string();
                let rev = Money::from_cents(row.net_revenue_cents).to_decimal_string();
                let mut fields = vec![
                    barcode,
                    sku,
                    product,
                    color,
                    size,
                    category,
                    qty.as_str(),
                    rev.as_str(),
                ];
                if multi_branch {
                    fields.extend(std::iter::repeat_n("", report.branch_columns.len()));
                }
                push_csv_row(&mut out, &fields);
            }
            let total_qty = report.total_net_qty.to_string();
            let total_rev = Money::from_cents(report.total_net_revenue_cents).to_decimal_string();
            let mut summary = String::new();
            let _ = write!(&mut summary, "{total_qty}");
            let mut totals = vec![
                "Total".to_string(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                summary,
                total_rev,
            ];
            if multi_branch {
                for b in &report.branch_columns {
                    totals.push(Money::from_cents(b.revenue_cents).to_decimal_string());
                }
            }
            let refs: Vec<&str> = totals.iter().map(String::as_str).collect();
            push_csv_row(&mut out, &refs);
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_line(
        id: u128,
        name: &str,
        dept: Option<&str>,
        color: Option<&str>,
        size: Option<&str>,
        qty: i64,
        revenue_cents: i64,
    ) -> RawSaleLine {
        RawSaleLine {
            tx_id: format!("sale:{id}"),
            source_type: SaleSourceType::Sale,
            folio: None,
            store_id: Uuid::nil().to_string(),
            store_name: String::new(),
            occurred_at_utc: None,
            is_readonly_archive: false,
            product_id: Uuid::from_u128(id),
            barcode: format!("750000{id:04}"),
            sku: format!("SKU-{id}"),
            name: name.to_string(),
            department_name: dept.map(str::to_string),
            color: color.map(str::to_string),
            size: size.map(str::to_string),
            qty,
            revenue_cents,
            origin_type: OriginType::Manufactured,
        }
    }

    #[test]
    fn individual_sales_group_lines_and_reconcile_heatmap_with_dst() {
        let mut line = sample_line(1, "Jeans", None, None, None, 2, 200);
        line.occurred_at_utc = Some("2026-07-06T04:30:00Z".into());
        let mut adjustment = line.clone();
        adjustment.tx_id = "exchange:1".into();
        adjustment.source_type = SaleSourceType::ExchangeAdjustment;
        adjustment.qty = -1;
        adjustment.revenue_cents = -100;
        let mut archive = line.clone();
        archive.tx_id = "sale:2".into();
        archive.is_readonly_archive = true;
        archive.source_type = SaleSourceType::ArchiveSale;
        let mut missing = line.clone();
        missing.tx_id = "sale:3".into();
        missing.occurred_at_utc = None;
        let zone = ReportTimezone::new(Some("America/New_York"), Some(-300));
        let rows = individual_sales(&[line.clone(), line, adjustment, archive, missing], zone);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].line_count, 2);
        assert_eq!(rows[0].local_hour, Some(0));
        assert_eq!(rows[0].local_weekday, Some(1));
        assert_eq!(
            rows[1].timestamp_precision,
            TimestampPrecision::ArchiveApprox
        );
        assert_eq!(rows[3].timestamp_precision, TimestampPrecision::Missing);
        let start = DateTime::parse_from_rfc3339("2026-07-06T04:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let end = start + chrono::Duration::days(1);
        let heatmap = build_sales_heatmap(&rows, start, end, zone);
        assert_eq!(heatmap.cells[0].sales_count, 2);
        assert_eq!(heatmap.cells[0].units_sold, 5);
        assert_eq!(heatmap.cells[0].revenue_cents, 500);
        assert_eq!(heatmap.cells[0].approx_count, 1);
        assert_eq!(heatmap.cells[1].state, HeatmapCellState::Zero);
        assert_eq!(heatmap.cells[24].state, HeatmapCellState::OutOfRange);
    }

    #[test]
    fn split_legacy_size_numeric_jeans_and_separators() {
        assert_eq!(
            split_legacy_name_and_size("Pantalón Mezclilla 32", None),
            ("Pantalón Mezclilla".to_string(), Some("32".to_string()))
        );
        assert_eq!(
            split_legacy_name_and_size("Pantalón Mezclilla - 34", None),
            ("Pantalón Mezclilla".to_string(), Some("34".to_string()))
        );
        assert_eq!(
            split_legacy_name_and_size("Pantalón Mezclilla T30", None),
            ("Pantalón Mezclilla".to_string(), Some("30".to_string()))
        );
        assert_eq!(
            split_legacy_name_and_size("Pantalón Mezclilla TALLA 36", None),
            ("Pantalón Mezclilla".to_string(), Some("36".to_string()))
        );
        assert_eq!(
            split_legacy_name_and_size("Pantalón Mezclilla T. 28", None),
            ("Pantalón Mezclilla".to_string(), Some("28".to_string()))
        );
        assert_eq!(
            split_legacy_name_and_size("Jeans Dama/7", None),
            ("Jeans Dama".to_string(), Some("7".to_string()))
        );
        assert_eq!(
            split_legacy_name_and_size("Jeans Dama - 15", None),
            ("Jeans Dama".to_string(), Some("15".to_string()))
        );
    }

    #[test]
    fn split_legacy_size_spanish_and_international_letters() {
        assert_eq!(
            split_legacy_name_and_size("Blusa Floral ch", None),
            ("Blusa Floral".to_string(), Some("CH".to_string()))
        );
        assert_eq!(
            split_legacy_name_and_size("Blusa Floral - MD", None),
            ("Blusa Floral".to_string(), Some("MD".to_string()))
        );
        assert_eq!(
            split_legacy_name_and_size("Chamarra Piel TALLA gd", None),
            ("Chamarra Piel".to_string(), Some("GD".to_string()))
        );
        assert_eq!(
            split_legacy_name_and_size("Playera Básica XL", None),
            ("Playera Básica".to_string(), Some("XL".to_string()))
        );
        assert_eq!(
            split_legacy_name_and_size("Playera Básica/2xl", None),
            ("Playera Básica".to_string(), Some("2XL".to_string()))
        );
        assert_eq!(
            split_legacy_name_and_size("Sudadera Unitalla", None),
            ("Sudadera".to_string(), Some("UNITALLA".to_string()))
        );
    }

    #[test]
    fn split_legacy_size_waist_x_length() {
        assert_eq!(
            split_legacy_name_and_size("Jeans Recto 28x30", None),
            ("Jeans Recto".to_string(), Some("28X30".to_string()))
        );
        assert_eq!(
            split_legacy_name_and_size("Jeans Recto - 32/32", None),
            ("Jeans Recto".to_string(), Some("32/32".to_string()))
        );
        assert_eq!(
            split_legacy_name_and_size("Jeans Recto T30X32", None),
            ("Jeans Recto".to_string(), Some("30X32".to_string()))
        );
    }

    #[test]
    fn split_legacy_size_does_not_over_strip() {
        assert_eq!(
            split_legacy_name_and_size("Cinturón Negro", None),
            ("Cinturón Negro".to_string(), None)
        );
        assert_eq!(
            split_legacy_name_and_size("Pantalón Modelo 2024", None),
            ("Pantalón Modelo 2024".to_string(), None)
        );
        assert_eq!(
            split_legacy_name_and_size("Camisa T-Shirt", None),
            ("Camisa T-Shirt".to_string(), None)
        );
        assert_eq!(
            split_legacy_name_and_size("Marca TM", None),
            ("Marca TM".to_string(), None)
        );
        assert_eq!(
            split_legacy_name_and_size("XL", None),
            ("XL".to_string(), None)
        );
    }

    #[test]
    fn split_legacy_size_with_explicit_size_strips_matching_suffix() {
        assert_eq!(
            split_legacy_name_and_size("Pantalón Mezclilla - 32", Some("32")),
            ("Pantalón Mezclilla".to_string(), Some("32".to_string()))
        );
        assert_eq!(
            split_legacy_name_and_size("Pantalón Mezclilla T32", Some("32")),
            ("Pantalón Mezclilla".to_string(), Some("32".to_string()))
        );
        assert_eq!(
            split_legacy_name_and_size("Playera Negra TALLA XL", Some("xl")),
            ("Playera Negra".to_string(), Some("xl".to_string()))
        );
        // Mismatched explicit size is preserved without stripping the non-matching token.
        assert_eq!(
            split_legacy_name_and_size("Pantalón Mezclilla 30", Some("32")),
            ("Pantalón Mezclilla 30".to_string(), Some("32".to_string()))
        );
    }

    #[test]
    fn aggregate_sales_all_four_groupings_and_zero_net_filtering() {
        let lines = vec![
            sample_line(
                1,
                "Jeans Clásico - 30",
                Some("Caballeros"),
                Some("Azul"),
                None,
                3,
                150_000,
            ),
            sample_line(
                2,
                "Jeans Clásico T32",
                Some("Caballeros"),
                Some("Azul"),
                Some("32"),
                2,
                100_000,
            ),
            sample_line(
                3,
                "Jeans Clásico - 34",
                Some("Caballeros"),
                Some("Azul"),
                None,
                -1,
                -50_000,
            ),
            sample_line(
                4,
                "Blusa Seda CH",
                Some("Damas"),
                Some("Rojo"),
                None,
                5,
                200_000,
            ),
            // Net zero after return: should be filtered out.
            sample_line(
                5,
                "Cinturón Negro",
                Some("Accesorios"),
                Some("Negro"),
                None,
                1,
                25_000,
            ),
            sample_line(
                5,
                "Cinturón Negro",
                Some("Accesorios"),
                Some("Negro"),
                None,
                -1,
                -25_000,
            ),
            // Uncategorized item
            sample_line(6, "Gorra Básica", None, None, None, 1, 15_000),
        ];

        // 1. Category
        let by_cat = aggregate_sales_lines(lines.clone(), SalesGroupBy::Category);
        assert_eq!(by_cat.len(), 3);
        assert_eq!(by_cat[0].label, "Damas");
        assert_eq!(by_cat[0].net_qty, 5);
        assert_eq!(by_cat[0].net_revenue_cents, 200_000);
        assert_eq!(by_cat[1].label, "Caballeros");
        assert_eq!(by_cat[1].net_qty, 4);
        assert_eq!(by_cat[1].net_revenue_cents, 200_000);
        assert_eq!(by_cat[2].label, "Sin categoría");
        assert_eq!(by_cat[2].category, None);
        assert_eq!(by_cat[2].net_qty, 1);

        // 2. ProductColor (all 3 Jeans Clásico sizes merge into one row)
        let by_pc = aggregate_sales_lines(lines.clone(), SalesGroupBy::ProductColor);
        assert_eq!(by_pc.len(), 3);
        assert_eq!(by_pc[0].product_name.as_deref(), Some("Blusa Seda"));
        assert_eq!(by_pc[0].net_qty, 5);
        assert_eq!(by_pc[1].product_name.as_deref(), Some("Jeans Clásico"));
        assert_eq!(by_pc[1].color.as_deref(), Some("Azul"));
        assert_eq!(by_pc[1].net_qty, 4);
        assert_eq!(by_pc[1].net_revenue_cents, 200_000);
        assert_eq!(by_pc[2].product_name.as_deref(), Some("Gorra Básica"));

        // 3. ProductColorSize
        let by_pcs = aggregate_sales_lines(lines.clone(), SalesGroupBy::ProductColorSize);
        assert_eq!(by_pcs.len(), 5);
        assert_eq!(by_pcs[0].size.as_deref(), Some("CH"));
        assert_eq!(by_pcs[0].net_qty, 5);
        assert_eq!(by_pcs[1].size.as_deref(), Some("30"));
        assert_eq!(by_pcs[1].net_qty, 3);
        // Sorted by net_qty desc, so -1 row is last
        assert_eq!(by_pcs[4].size.as_deref(), Some("34"));
        assert_eq!(by_pcs[4].net_qty, -1);

        // 4. SkuDetail
        let by_sku = aggregate_sales_lines(lines, SalesGroupBy::SkuDetail);
        assert_eq!(by_sku.len(), 5);
        assert_eq!(by_sku[0].sku.as_deref(), Some("SKU-4"));
        assert_eq!(by_sku[0].barcode.as_deref(), Some("7500000004"));
        assert_eq!(by_sku[0].size.as_deref(), Some("CH"));
        assert_eq!(by_sku[0].net_qty, 5);
    }

    #[test]
    fn sales_report_csv_bom_accents_escaping_and_negatives() {
        let report = SalesReportResponseDto {
            start_utc: "2026-12-01T00:00:00Z".to_string(),
            end_utc: "2026-12-02T00:00:00Z".to_string(),
            store_id: None,
            store_name: "Todas las tiendas".to_string(),
            group_by: SalesGroupBy::ProductColorSize,
            total_net_qty: 1,
            total_net_revenue_cents: -1250,
            offline_fallback: false,
            offline_notice: None,
            individual_sales: Vec::new(),
            heatmap: SalesHeatmapDto::default(),
            total_sale_transactions: 0,
            approx_timestamp_count: 0,
            missing_timestamp_count: 0,
            resolved_timezone: "UTC".into(),
            executive_summary: None,
            programacion_rows: Vec::new(),
            store_freshness: Vec::new(),
            whatsapp_summary_text: None,
            branch_columns: Vec::new(),
            rows: vec![SalesReportRowDto {
                group_key: "pantalon".to_string(),
                label: "Pantalón \"Slim\", Corte".to_string(),
                category: Some("Categoría, Especial".to_string()),
                product_name: Some("Pantalón \"Slim\", Corte".to_string()),
                color: Some("Azul".to_string()),
                size: Some("32".to_string()),
                barcode: None,
                sku: None,
                net_qty: 1,
                net_revenue_cents: -1250,
                origin_type: OriginType::Manufactured,
            }],
        };

        let csv = sales_report_to_csv(&report);
        assert!(csv.starts_with('\u{FEFF}'));
        assert!(csv.as_bytes().starts_with(b"\xEF\xBB\xBF"));

        let without_bom = csv.trim_start_matches('\u{FEFF}');
        let lines: Vec<&str> = without_bom
            .split("\r\n")
            .filter(|l| !l.is_empty())
            .collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(
            lines[0],
            "Producto,Color,Talla,Categoría,Cantidad neta,Venta neta (MXN)"
        );
        assert_eq!(
            lines[1],
            "\"Pantalón \"\"Slim\"\", Corte\",Azul,32,\"Categoría, Especial\",1,-12.50"
        );
        assert_eq!(lines[2], "Total,,,,1,-12.50");
    }

    #[test]
    fn sales_group_by_serde_snake_case_and_dtos_camel_case() {
        let serialized = serde_json::to_string(&SalesGroupBy::ProductColorSize).unwrap();
        assert_eq!(serialized, "\"product_color_size\"");

        let resp = ResetRestockQueueResponseDto {
            store_id: "store-1".to_string(),
            cutoff_utc: "2026-12-15T00:00:00Z".to_string(),
            offline_fallback: true,
            offline_notice: Some("Sin conexión".to_string()),
        };
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"storeId\""));
        assert!(json.contains("\"cutoffUtc\""));
        assert!(json.contains("\"offlineFallback\""));
        assert!(json.contains("\"offlineNotice\""));
    }

    #[test]
    fn fixed_month_week_buckets_handle_28_29_30_and_31_days() {
        let feb26 = fixed_month_week_buckets(2026, 2);
        assert_eq!(feb26.len(), 4);
        assert_eq!(feb26[3], (4, 22, 28, "22–28".to_string()));

        let feb24 = fixed_month_week_buckets(2024, 2);
        assert_eq!(feb24.len(), 5);
        assert_eq!(feb24[4], (5, 29, 29, "29".to_string()));

        let apr26 = fixed_month_week_buckets(2026, 4);
        assert_eq!(apr26.len(), 5);
        assert_eq!(apr26[4], (5, 29, 30, "29–30".to_string()));

        let dec26 = fixed_month_week_buckets(2026, 12);
        assert_eq!(dec26.len(), 5);
        assert_eq!(dec26[4], (5, 29, 31, "29–31".to_string()));
    }

    #[test]
    fn executive_summary_origin_breakdown_pace_and_whatsapp_summary() {
        let tz = ReportTimezone::new(Some("UTC"), Some(0));
        let mut jeans = sample_line(1, "Vaquero Bleach 32", Some("Caballero > Vaquero"), Some("Bleach"), Some("32"), 4, 200_000);
        jeans.store_id = "s1".into();
        jeans.store_name = "Blanco".into();
        jeans.occurred_at_utc = Some("2026-12-03T12:00:00Z".into());

        let mut bastilla = sample_line(2, "Bastillas", Some("Servicios > Bastillas"), None, None, 3, 15_000);
        bastilla.store_id = "s1".into();
        bastilla.store_name = "Blanco".into();
        bastilla.origin_type = OriginType::Service;
        bastilla.occurred_at_utc = Some("2026-12-10T12:00:00Z".into());

        let mut camisa = sample_line(3, "Camisa", Some("Reventa > Camisas"), Some("Negro"), Some("M"), 2, 80_000);
        camisa.store_id = "s2".into();
        camisa.store_name = "Allende".into();
        camisa.origin_type = OriginType::Resale;
        camisa.occurred_at_utc = Some("2026-12-29T12:00:00Z".into());

        let mut prior = sample_line(4, "Vaquero 32", Some("Caballero > Vaquero"), Some("Bleach"), Some("32"), 10, 400_000);
        prior.store_id = "s1".into();
        prior.store_name = "Blanco".into();
        prior.occurred_at_utc = Some("2025-12-05T12:00:00Z".into());

        let branches = vec![
            BranchSalesAggregateInput {
                store_id: "s1".into(),
                store_code: "BL".into(),
                store_name: "Blanco".into(),
                ytd_revenue_cents: 600_000,
                ytd_qty: 20,
                prior_year_full_revenue_cents: 1_000_000,
                prior_year_ytd_revenue_cents: 500_000,
                open_layaways_cents: 50_000,
            },
            BranchSalesAggregateInput {
                store_id: "s2".into(),
                store_code: "AL".into(),
                store_name: "Allende".into(),
                ytd_revenue_cents: 400_000,
                ytd_qty: 10,
                prior_year_full_revenue_cents: 1_000_000,
                prior_year_ytd_revenue_cents: 450_000,
                open_layaways_cents: 25_000,
            },
        ];

        let cur = vec![jeans, bastilla, camisa];
        let exec = build_executive_summary(
            &cur,
            &[prior.clone()],
            branches.clone(),
            Some((2026, 12)),
            tz,
            "dic 2025",
            5,
            3,
            295_000,
            9,
        );
        assert_eq!(exec.origin_breakdown.manufactured_revenue_cents, 200_000);
        assert_eq!(exec.origin_breakdown.manufactured_qty, 4);
        assert_eq!(exec.origin_breakdown.service_bastillas_revenue_cents, 15_000);
        assert_eq!(exec.origin_breakdown.service_bastillas_qty, 3);
        assert_eq!(exec.origin_breakdown.propio_taller_revenue_cents, 215_000);
        assert_eq!(exec.origin_breakdown.resale_revenue_cents, 80_000);
        assert_eq!(exec.origin_breakdown.resale_qty, 2);

        assert_eq!(exec.yoy_revenue_delta_cents, -105_000);
        assert_eq!(exec.remaining_to_match_prior_cents, 105_000);
        assert_eq!(exec.daily_pace_needed_cents, 21_000);
        assert!(exec.pace_baseline_label.contains("Falta para igualar"));
        assert!((exec.ytd_annual_progress_pct.unwrap() - 50.0).abs() < 0.01);
        assert_eq!(exec.open_layaways_total_cents, 75_000);
        assert_eq!(exec.weekly_buckets.len(), 5);
        assert_eq!(exec.weekly_buckets[0].current_revenue_cents, 200_000);
        assert_eq!(exec.weekly_buckets[0].prior_year_revenue_cents, 400_000);
        assert_eq!(exec.weekly_buckets[4].current_revenue_cents, 80_000);

        let met = build_executive_summary(
            &cur,
            &[prior],
            branches,
            Some((2026, 12)),
            tz,
            "dic 2025",
            5,
            3,
            500_000,
            12,
        );
        assert_eq!(met.remaining_to_match_prior_cents, 0);
        assert_eq!(met.daily_pace_needed_cents, 0);
        assert!(met.pace_baseline_label.contains("superada"));

        let report = SalesReportResponseDto {
            start_utc: "2026-12-01T00:00:00Z".into(),
            end_utc: "2027-01-01T00:00:00Z".into(),
            store_id: None,
            store_name: "Todas las tiendas".into(),
            group_by: SalesGroupBy::Category,
            total_net_qty: 9,
            total_net_revenue_cents: 295_000,
            offline_fallback: false,
            offline_notice: None,
            rows: Vec::new(),
            individual_sales: Vec::new(),
            heatmap: SalesHeatmapDto::default(),
            total_sale_transactions: 3,
            approx_timestamp_count: 0,
            missing_timestamp_count: 0,
            resolved_timezone: "UTC".into(),
            executive_summary: Some(exec),
            programacion_rows: Vec::new(),
            store_freshness: Vec::new(),
            whatsapp_summary_text: None,
            branch_columns: vec![
                BranchPeriodMetricDto {
                    store_id: "s1".into(),
                    store_code: "BL".into(),
                    store_name: "Blanco".into(),
                    revenue_cents: 215_000,
                    qty: 7,
                },
                BranchPeriodMetricDto {
                    store_id: "s2".into(),
                    store_code: "AL".into(),
                    store_name: "Allende".into(),
                    revenue_cents: 80_000,
                    qty: 2,
                },
            ],
        };
        let wa = format_whatsapp_summary(&report, "Diciembre 2026");
        assert!(wa.contains("$2,950.00"));
        assert!(wa.contains("9 piezas"));
        assert!(wa.contains("Propio / Taller"));
        assert!(wa.contains("Bastillas"));
        assert!(wa.contains("Reventa"));
        assert!(wa.contains("Apartados abiertos"));
    }

    #[test]
    fn programacion_rows_exclude_service_resale_and_sort_sizes_numerically() {
        let mut l1 = sample_line(1, "Vaquero Bleach 38", Some("Caballero > Vaquero"), Some("Bleach"), Some("38"), 2, 100_000);
        l1.store_id = "s1".into();
        let mut l2 = sample_line(2, "Vaquero Bleach 28", Some("Caballero > Vaquero"), Some("Bleach"), Some("28"), 6, 300_000);
        l2.store_id = "s2".into();
        let mut bastilla = sample_line(3, "Bastillas", Some("Servicios > Bastillas"), None, None, 10, 50_000);
        bastilla.origin_type = OriginType::Service;
        bastilla.store_id = "s1".into();
        let mut camisa = sample_line(4, "Camisa", Some("Reventa > Camisas"), Some("Bleach"), Some("32"), 5, 120_000);
        camisa.origin_type = OriginType::Resale;
        camisa.store_id = "s1".into();

        let stock = vec![
            ProgramacionStockInput {
                store_id: "s1".into(),
                store_code: "BL".into(),
                store_name: "Blanco".into(),
                category: "Caballero > Vaquero".into(),
                product_name: "Vaquero Bleach 38".into(),
                color: Some("Bleach".into()),
                size: Some("38".into()),
                origin_type: OriginType::Manufactured,
                available_qty: 12,
            },
            ProgramacionStockInput {
                store_id: "s2".into(),
                store_code: "AL".into(),
                store_name: "Allende".into(),
                category: "Caballero > Vaquero".into(),
                product_name: "Vaquero Bleach 28".into(),
                color: Some("Bleach".into()),
                size: Some("28".into()),
                origin_type: OriginType::Manufactured,
                available_qty: 4,
            },
            ProgramacionStockInput {
                store_id: "s1".into(),
                store_code: "BL".into(),
                store_name: "Blanco".into(),
                category: "Servicios > Bastillas".into(),
                product_name: "Bastillas".into(),
                color: None,
                size: None,
                origin_type: OriginType::Service,
                available_qty: 99,
            },
        ];
        let stores = vec![
            ("s1".into(), "BL".into(), "Blanco".into()),
            ("s2".into(), "AL".into(), "Allende".into()),
            ("s3".into(), "AC".into(), "Acuña".into()),
        ];

        let rows = build_programacion_rows(&[l1, l2, bastilla, camisa], &stock, &stores, 4.0);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].line_label, "Caballero > Vaquero");
        assert_eq!(rows[0].wash_label, "Bleach");
        assert_eq!(rows[0].sold_qty, 8);
        assert_eq!(rows[0].available_stock_3_stores, 16);
        assert!((rows[0].weekly_run_rate - 2.0).abs() < 0.001);
        assert!((rows[0].weeks_of_cover.unwrap() - 8.0).abs() < 0.001);
        assert!((rows[0].branch_shares[0].share_pct - 25.0).abs() < 0.01);
        assert!((rows[0].branch_shares[1].share_pct - 75.0).abs() < 0.01);
        assert_eq!(rows[0].size_curve.len(), 2);
        assert_eq!(rows[0].size_curve[0].size, "28");
        assert_eq!(rows[0].size_curve[1].size, "38");
        assert_eq!(
            serde_json::to_string(&SalesGroupBy::Programacion).unwrap(),
            "\"programacion\""
        );
    }
}
