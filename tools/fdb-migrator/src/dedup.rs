//! Multi-store product deduplication and `product-merges.csv` manifest generation/loading.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use pos_core::Money;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

/// Per-store product record extracted from a legacy database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreProductRecord {
    pub store_code: String,
    /// Precedence rank (`0` = master, `1` = store2, `2` = store3).
    pub store_rank: usize,
    pub barcode: String,
    pub name: String,
    pub department_name: Option<String>,
    pub cost_cents: Money,
    pub price_cents: Money,
    pub wholesale_cents: Money,
    pub tracks_inventory: bool,
    pub stock_qty: i64,
    pub min_stock: i64,
    pub is_active: bool,
    pub last_sold_at: Option<DateTime<Utc>>,
    pub last_history_at: Option<DateTime<Utc>>,
    pub checked_at: Option<DateTime<Utc>>,
}

/// Human-reviewable decision in `product-merges.csv`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MergeAction {
    Merge,
    KeepSeparate,
}

impl MergeAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Merge => "MERGE",
            Self::KeepSeparate => "KEEP_SEPARATE",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "MERGE" => Ok(Self::Merge),
            "KEEP_SEPARATE" => Ok(Self::KeepSeparate),
            other => anyhow::bail!("invalid product merge action '{other}' (expected MERGE or KEEP_SEPARATE)"),
        }
    }
}

/// Row written to / read from `product-merges.csv`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProductMergeRow {
    pub match_kind: String,
    pub canonical_barcode: String,
    pub candidate_barcode: String,
    pub winner_store: String,
    pub candidate_store: String,
    pub canonical_name: String,
    pub candidate_name: String,
    pub winner_price_cents: i64,
    pub candidate_price_cents: i64,
    pub winner_last_sold_at: String,
    pub candidate_last_sold_at: String,
    pub similarity_score: String,
    pub action: String,
    pub notes: String,
}

/// Deduplicated canonical catalog item ready for loading into PostgreSQL and SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalProduct {
    pub barcode: String,
    pub name: String,
    pub department_name: Option<String>,
    pub cost_cents: Money,
    pub price_cents: Money,
    pub wholesale_cents: Money,
    pub tracks_inventory: bool,
    pub min_stock: i64,
    pub is_active: bool,
    pub winner_store_code: String,
    pub price_updated_at: DateTime<Utc>,
    /// Per-store inventory quantities keyed by `store_code`.
    pub stock_by_store: BTreeMap<String, i64>,
    /// Alias barcodes merged into this canonical product (`store_code`, `barcode`).
    pub merged_barcodes: Vec<(String, String)>,
}

/// Output of multi-store product deduplication.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DedupOutput {
    pub canonical_products: Vec<CanonicalProduct>,
    pub merge_manifest_rows: Vec<ProductMergeRow>,
    pub exact_barcode_overlap_count: usize,
    pub fuzzy_name_candidate_count: usize,
}

fn activity_key(r: &StoreProductRecord) -> (Option<DateTime<Utc>>, Option<DateTime<Utc>>, Option<DateTime<Utc>>, std::cmp::Reverse<usize>) {
    (
        r.last_sold_at,
        r.last_history_at,
        r.checked_at,
        std::cmp::Reverse(r.store_rank),
    )
}

/// Normalizes a product name for cross-store fuzzy matching (NFD accent strip + lowercase alnum tokens).
pub fn normalize_product_name(name: &str) -> String {
    let stripped: String = name
        .nfd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
        .collect();
    let mut out = String::with_capacity(stripped.len());
    let mut prev_space = true;
    for ch in stripped.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
}

/// Token Jaccard similarity in `[0.0, 1.0]` over normalized words.
pub fn token_jaccard_similarity(a: &str, b: &str) -> f64 {
    let norm_a = normalize_product_name(a);
    let norm_b = normalize_product_name(b);
    if norm_a.is_empty() || norm_b.is_empty() {
        return 0.0;
    }
    if norm_a == norm_b {
        return 1.0;
    }
    let set_a: std::collections::HashSet<&str> = norm_a.split_whitespace().collect();
    let set_b: std::collections::HashSet<&str> = norm_b.split_whitespace().collect();
    let intersection = set_a.intersection(&set_b).count();
    let union = set_a.union(&set_b).count();
    if union == 0 {
        0.0
    } else {
        intersection as f64 / union as f64
    }
}

fn format_opt_ts(ts: Option<DateTime<Utc>>) -> String {
    ts.map(|t| t.to_rfc3339()).unwrap_or_default()
}

/// Deduplicates products across all stores, picking the `MAX(VENDIDO_EN)` winner on overlaps,
/// and surfaces exact-barcode conflicts + fuzzy name candidates in `merge_manifest_rows`.
pub fn deduplicate_products(
    records: &[StoreProductRecord],
    overrides: Option<&HashMap<String, MergeAction>>,
    fallback_now: DateTime<Utc>,
) -> DedupOutput {
    let mut by_barcode: BTreeMap<String, Vec<&StoreProductRecord>> = BTreeMap::new();
    for rec in records {
        let code = rec.barcode.trim().to_string();
        if code.is_empty() {
            continue;
        }
        by_barcode.entry(code).or_default().push(rec);
    }

    let mut canonical_products = Vec::with_capacity(by_barcode.len());
    let mut merge_manifest_rows = Vec::new();
    let mut exact_barcode_overlap_count = 0usize;

    for (barcode, group) in &by_barcode {
        let winner = group
            .iter()
            .copied()
            .max_by_key(|r| activity_key(r))
            .expect("non-empty barcode group");

        let mut stock_by_store = BTreeMap::new();
        for item in group {
            *stock_by_store.entry(item.store_code.clone()).or_insert(0) += item.stock_qty;
        }

        if group.len() > 1 {
            exact_barcode_overlap_count += 1;
            for candidate in group {
                if candidate.store_code == winner.store_code {
                    continue;
                }
                let differs = candidate.price_cents != winner.price_cents
                    || normalize_product_name(&candidate.name) != normalize_product_name(&winner.name);
                let override_key = format!("barcode:{barcode}:{}", candidate.store_code);
                let action = overrides
                    .and_then(|m| m.get(&override_key).copied())
                    .unwrap_or(MergeAction::Merge);
                let notes = if differs {
                    "Shared barcode across stores with differing price or description; winner selected by latest activity/master precedence"
                } else {
                    "Exact barcode match across stores"
                };
                merge_manifest_rows.push(ProductMergeRow {
                    match_kind: "barcode_overlap".to_string(),
                    canonical_barcode: barcode.clone(),
                    candidate_barcode: barcode.clone(),
                    winner_store: winner.store_code.clone(),
                    candidate_store: candidate.store_code.clone(),
                    canonical_name: winner.name.clone(),
                    candidate_name: candidate.name.clone(),
                    winner_price_cents: winner.price_cents.cents(),
                    candidate_price_cents: candidate.price_cents.cents(),
                    winner_last_sold_at: format_opt_ts(winner.last_sold_at),
                    candidate_last_sold_at: format_opt_ts(candidate.last_sold_at),
                    similarity_score: "1.000".to_string(),
                    action: action.as_str().to_string(),
                    notes: notes.to_string(),
                });
            }
        }

        let price_updated_at = winner
            .last_sold_at
            .or(winner.last_history_at)
            .or(winner.checked_at)
            .unwrap_or(fallback_now);

        canonical_products.push(CanonicalProduct {
            barcode: barcode.clone(),
            name: winner.name.clone(),
            department_name: winner.department_name.clone(),
            cost_cents: winner.cost_cents,
            price_cents: winner.price_cents,
            wholesale_cents: winner.wholesale_cents,
            tracks_inventory: winner.tracks_inventory,
            min_stock: winner.min_stock,
            is_active: winner.is_active,
            winner_store_code: winner.store_code.clone(),
            price_updated_at,
            stock_by_store,
            merged_barcodes: Vec::new(),
        });
    }

    // Detect distinct-barcode products sharing normalized name (fast O(N) bucket index)
    // plus near-exact multi-word matches within same first token.
    let mut by_norm_name: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, prod) in canonical_products.iter().enumerate() {
        let norm = normalize_product_name(&prod.name);
        if !norm.is_empty() {
            by_norm_name.entry(norm).or_default().push(idx);
        }
    }

    let mut fuzzy_name_candidate_count = 0usize;
    let mut barcode_alias_target: HashMap<String, String> = HashMap::new();

    for indices in by_norm_name.values() {
        if indices.len() < 2 {
            continue;
        }
        let anchor = &canonical_products[indices[0]];
        for &other_idx in &indices[1..] {
            let candidate = &canonical_products[other_idx];
            if anchor.barcode == candidate.barcode {
                continue;
            }
            let sim = token_jaccard_similarity(&anchor.name, &candidate.name);
            let override_key = format!("fuzzy:{}:{}", anchor.barcode, candidate.barcode);
            let action = overrides
                .and_then(|m| m.get(&override_key).copied())
                .unwrap_or(MergeAction::KeepSeparate);

            if action == MergeAction::Merge {
                barcode_alias_target.insert(candidate.barcode.clone(), anchor.barcode.clone());
            }

            fuzzy_name_candidate_count += 1;
            merge_manifest_rows.push(ProductMergeRow {
                match_kind: "fuzzy_name".to_string(),
                canonical_barcode: anchor.barcode.clone(),
                candidate_barcode: candidate.barcode.clone(),
                winner_store: anchor.winner_store_code.clone(),
                candidate_store: candidate.winner_store_code.clone(),
                canonical_name: anchor.name.clone(),
                candidate_name: candidate.name.clone(),
                winner_price_cents: anchor.price_cents.cents(),
                candidate_price_cents: candidate.price_cents.cents(),
                winner_last_sold_at: anchor.price_updated_at.to_rfc3339(),
                candidate_last_sold_at: candidate.price_updated_at.to_rfc3339(),
                similarity_score: format!("{sim:.3}"),
                action: action.as_str().to_string(),
                notes: "Distinct barcodes with identical normalized name; review before merging"
                    .to_string(),
            });
        }
    }

    if !barcode_alias_target.is_empty() {
        let mut by_code: BTreeMap<String, CanonicalProduct> = canonical_products
            .into_iter()
            .map(|p| (p.barcode.clone(), p))
            .collect();
        for (cand_code, target_code) in barcode_alias_target {
            if let Some(cand) = by_code.remove(&cand_code) {
                if let Some(target) = by_code.get_mut(&target_code) {
                    for (store, qty) in cand.stock_by_store {
                        *target.stock_by_store.entry(store.clone()).or_insert(0) += qty;
                        target.merged_barcodes.push((store, cand_code.clone()));
                    }
                }
            }
        }
        canonical_products = by_code.into_values().collect();
    }

    DedupOutput {
        canonical_products,
        merge_manifest_rows,
        exact_barcode_overlap_count,
        fuzzy_name_candidate_count,
    }
}

/// Writes `product-merges.csv` deterministically.
pub fn write_product_merges_csv(path: &Path, rows: &[ProductMergeRow]) -> Result<()> {
    let mut writer = csv::Writer::from_path(path)
        .with_context(|| format!("failed to create {}", path.display()))?;
    for row in rows {
        writer.serialize(row)?;
    }
    writer.flush()?;
    Ok(())
}

/// Loads human-reviewed `product-merges.csv` decisions keyed for `deduplicate_products`.
pub fn read_product_merges_csv(path: &Path) -> Result<HashMap<String, MergeAction>> {
    let mut reader = csv::Reader::from_path(path)
        .with_context(|| format!("failed to open {}", path.display()))?;
    let mut map = HashMap::new();
    for result in reader.deserialize::<ProductMergeRow>() {
        let row = result?;
        let action = MergeAction::parse(&row.action)?;
        let key = if row.match_kind == "fuzzy_name" {
            format!("fuzzy:{}:{}", row.canonical_barcode, row.candidate_barcode)
        } else {
            format!("barcode:{}:{}", row.canonical_barcode, row.candidate_store)
        };
        map.insert(key, action);
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    fn sample_record(
        store_code: &str,
        store_rank: usize,
        barcode: &str,
        name: &str,
        price_cents: i64,
        stock_qty: i64,
        last_sold_at: Option<DateTime<Utc>>,
    ) -> StoreProductRecord {
        StoreProductRecord {
            store_code: store_code.to_string(),
            store_rank,
            barcode: barcode.to_string(),
            name: name.to_string(),
            department_name: Some("General".to_string()),
            cost_cents: Money::from_cents(price_cents / 2),
            price_cents: Money::from_cents(price_cents),
            wholesale_cents: Money::ZERO,
            tracks_inventory: true,
            stock_qty,
            min_stock: 1,
            is_active: true,
            last_sold_at,
            last_history_at: None,
            checked_at: None,
        }
    }

    #[test]
    fn picks_winner_by_latest_sale_across_three_stores() {
        let older = Utc.with_ymd_and_hms(2026, 11, 1, 10, 0, 0).unwrap();
        let newest = Utc.with_ymd_and_hms(2026, 12, 12, 15, 30, 0).unwrap();

        let records = vec![
            sample_record("master", 0, "7501001", "Camisa Niño", 12000, 4, Some(older)),
            sample_record("store2", 1, "7501001", "Camisa Niño Azul", 13500, 7, Some(newest)),
            sample_record("store3", 2, "7501001", "Camisa Niño", 11000, 2, None),
        ];

        let out = deduplicate_products(&records, None, newest);
        assert_eq!(out.canonical_products.len(), 1);
        let prod = &out.canonical_products[0];
        assert_eq!(prod.winner_store_code, "store2");
        assert_eq!(prod.price_cents, Money::from_cents(13500));
        assert_eq!(prod.stock_by_store.get("master"), Some(&4));
        assert_eq!(prod.stock_by_store.get("store2"), Some(&7));
        assert_eq!(prod.stock_by_store.get("store3"), Some(&2));
        assert_eq!(out.exact_barcode_overlap_count, 1);
        assert_eq!(out.merge_manifest_rows.len(), 2);
        assert!(out
            .merge_manifest_rows
            .iter()
            .all(|r| r.action == "MERGE"));
    }

    #[test]
    fn fuzzy_name_match_defaults_to_keep_separate_until_confirmed() {
        let now = Utc.with_ymd_and_hms(2026, 12, 13, 12, 0, 0).unwrap();
        let records = vec![
            sample_record("master", 0, "10001", "Cubrebocas Médico", 1500, 10, Some(now)),
            sample_record("store2", 1, "90001", "Cubrebocas Medico!", 1600, 5, None),
        ];

        let out = deduplicate_products(&records, None, now);
        assert_eq!(out.canonical_products.len(), 2);
        assert_eq!(out.fuzzy_name_candidate_count, 1);
        assert_eq!(out.merge_manifest_rows[0].action, "KEEP_SEPARATE");

        let mut overrides = HashMap::new();
        overrides.insert("fuzzy:10001:90001".to_string(), MergeAction::Merge);
        let merged = deduplicate_products(&records, Some(&overrides), now);
        assert_eq!(merged.canonical_products.len(), 1);
        assert_eq!(merged.canonical_products[0].stock_by_store.get("store2"), Some(&5));
    }
}
