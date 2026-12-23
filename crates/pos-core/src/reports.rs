//! Shared sales reporting, restock queue DTOs, legacy size normalization, and CSV export.

use std::collections::HashMap;
use std::fmt::Write as _;

use chrono::{DateTime, Datelike, FixedOffset, SecondsFormat, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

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
}

/// Response payload for Master sales reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

    fn local(self, utc: DateTime<Utc>) -> DateTime<FixedOffset> {
        match self {
            Self::Named(tz) => utc.with_timezone(&tz).fixed_offset(),
            Self::Fixed(offset) => utc.with_timezone(&offset),
        }
    }

    // Firebird VENDIDO_EN is a wall clock value stored by the importer with a UTC tag.
    // Only archived tickets have this convention. Migrated payoff times are real instants.
    fn ticket_instant(self, stored: DateTime<Utc>) -> Option<DateTime<Utc>> {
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
        let category = trim_non_empty(line.department_name.as_deref());
        let color = trim_non_empty(line.color.as_deref());
        let (base_name, resolved_size) =
            split_legacy_name_and_size(&line.name, line.size.as_deref());

        let (group_key, template) = match group_by {
            SalesGroupBy::BySale => unreachable!(),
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

    match report.group_by {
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
            push_csv_row(
                &mut out,
                &["Categoría", "Cantidad neta", "Venta neta (MXN)"],
            );
            for row in &report.rows {
                let qty = row.net_qty.to_string();
                let rev = Money::from_cents(row.net_revenue_cents).to_decimal_string();
                push_csv_row(&mut out, &[&row.label, &qty, &rev]);
            }
            let total_qty = report.total_net_qty.to_string();
            let total_rev = Money::from_cents(report.total_net_revenue_cents).to_decimal_string();
            push_csv_row(&mut out, &["Total", &total_qty, &total_rev]);
        }
        SalesGroupBy::ProductColor => {
            push_csv_row(
                &mut out,
                &[
                    "Producto",
                    "Color",
                    "Categoría",
                    "Cantidad neta",
                    "Venta neta (MXN)",
                ],
            );
            for row in &report.rows {
                let product = row.product_name.as_deref().unwrap_or(&row.label);
                let color = row.color.as_deref().unwrap_or("");
                let category = row.category.as_deref().unwrap_or("");
                let qty = row.net_qty.to_string();
                let rev = Money::from_cents(row.net_revenue_cents).to_decimal_string();
                push_csv_row(&mut out, &[product, color, category, &qty, &rev]);
            }
            let total_qty = report.total_net_qty.to_string();
            let total_rev = Money::from_cents(report.total_net_revenue_cents).to_decimal_string();
            push_csv_row(&mut out, &["Total", "", "", &total_qty, &total_rev]);
        }
        SalesGroupBy::ProductColorSize => {
            push_csv_row(
                &mut out,
                &[
                    "Producto",
                    "Color",
                    "Talla",
                    "Categoría",
                    "Cantidad neta",
                    "Venta neta (MXN)",
                ],
            );
            for row in &report.rows {
                let product = row.product_name.as_deref().unwrap_or(&row.label);
                let color = row.color.as_deref().unwrap_or("");
                let size = row.size.as_deref().unwrap_or("");
                let category = row.category.as_deref().unwrap_or("");
                let qty = row.net_qty.to_string();
                let rev = Money::from_cents(row.net_revenue_cents).to_decimal_string();
                push_csv_row(&mut out, &[product, color, size, category, &qty, &rev]);
            }
            let total_qty = report.total_net_qty.to_string();
            let total_rev = Money::from_cents(report.total_net_revenue_cents).to_decimal_string();
            push_csv_row(&mut out, &["Total", "", "", "", &total_qty, &total_rev]);
        }
        SalesGroupBy::SkuDetail => {
            push_csv_row(
                &mut out,
                &[
                    "Código de barras",
                    "SKU",
                    "Producto",
                    "Color",
                    "Talla",
                    "Categoría",
                    "Cantidad neta",
                    "Venta neta (MXN)",
                ],
            );
            for row in &report.rows {
                let barcode = row.barcode.as_deref().unwrap_or("");
                let sku = row.sku.as_deref().unwrap_or("");
                let product = row.product_name.as_deref().unwrap_or(&row.label);
                let color = row.color.as_deref().unwrap_or("");
                let size = row.size.as_deref().unwrap_or("");
                let category = row.category.as_deref().unwrap_or("");
                let qty = row.net_qty.to_string();
                let rev = Money::from_cents(row.net_revenue_cents).to_decimal_string();
                push_csv_row(
                    &mut out,
                    &[barcode, sku, product, color, size, category, &qty, &rev],
                );
            }
            let total_qty = report.total_net_qty.to_string();
            let total_rev = Money::from_cents(report.total_net_revenue_cents).to_decimal_string();
            let mut summary = String::new();
            let _ = write!(&mut summary, "{total_qty}");
            push_csv_row(
                &mut out,
                &["Total", "", "", "", "", "", &summary, &total_rev],
            );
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
}
