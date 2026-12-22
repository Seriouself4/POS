//! Reconcile every source identity and shop quantity with its final catalog entry.
use crate::dedup::{DedupOutput, StoreProductRecord};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use uuid::Uuid;

#[derive(Serialize)]
pub(super) struct Outcome {
    pub store: String,
    legacy_id: Option<i64>,
    pub source_barcode: String,
    source_name: String,
    source_size: Option<String>,
    source_color: Option<String>,
    source_price_cents: i64,
    source_active: bool,
    source_stock: Option<i64>,
    pub product_id: Uuid,
    pub target_barcode: String,
    target_name: String,
    target_size: Option<String>,
    target_color: Option<String>,
    target_price_cents: i64,
    target_active: bool,
    target_shop_stock: Option<i64>,
    action: String,
    review_required: bool,
    review_reason: String,
    conflict: bool,
}

pub(super) fn validate<'a>(
    stores: impl Iterator<Item = (&'a str, &'a [StoreProductRecord])>,
) -> Result<()> {
    let mut codes = HashSet::new();
    let mut absolute_stock = 0i64;
    for (store, products) in stores {
        ensure!(
            !store.trim().is_empty() && codes.insert(store),
            "empty or repeated shop: {store}"
        );
        let mut ids = HashSet::new();
        let mut barcodes = HashSet::new();
        for p in products {
            ensure!(
                p.store_code == store,
                "shop mismatch for {store}/{}",
                p.barcode
            );
            if let Some(id) = p.legacy_id {
                ensure!(ids.insert(id), "duplicate inventory source {store}/{id}");
            }
            ensure!(
                !p.barcode.trim().is_empty() && barcodes.insert(p.barcode.trim()),
                "missing or ambiguous barcode at {store}: {:?}, ID {:?}; review source",
                p.barcode,
                p.legacy_id
            );
            absolute_stock = absolute_stock
                .checked_add(
                    p.stock_qty
                        .unwrap_or_default()
                        .checked_abs()
                        .context("invalid inventory quantity")?,
                )
                .context("inventory overflow")?;
        }
    }
    Ok(())
}

pub(super) fn reconcile(
    products: &[StoreProductRecord],
    dedup: &DedupOutput,
) -> Result<Vec<Outcome>> {
    let mut targets = HashMap::new();
    let mut codes = HashSet::new();
    let mut totals = BTreeMap::new();
    for target in &dedup.canonical_products {
        ensure!(
            codes.insert(&target.barcode),
            "colliding target barcode {}",
            target.barcode
        );
        for (store, barcode) in &target.sources {
            ensure!(
                targets
                    .insert((store.as_str(), barcode.as_str()), target)
                    .is_none(),
                "source counted twice: {store}/{barcode}"
            );
        }
    }
    let mut overlap_rows: HashMap<(&str, &str), Vec<&crate::dedup::ProductMergeRow>> =
        HashMap::new();
    let mut fuzzy_rows: HashMap<&str, Vec<&crate::dedup::ProductMergeRow>> = HashMap::new();
    for m in &dedup.merge_manifest_rows {
        if m.match_kind == "barcode_overlap" {
            overlap_rows
                .entry((m.candidate_store.as_str(), m.candidate_barcode.as_str()))
                .or_default()
                .push(m);
            if m.action == "KEEP_SEPARATE" {
                overlap_rows
                    .entry((m.winner_store.as_str(), m.canonical_barcode.as_str()))
                    .or_default()
                    .push(m);
            }
        } else {
            fuzzy_rows
                .entry(m.candidate_barcode.as_str())
                .or_default()
                .push(m);
            if m.action == "KEEP_SEPARATE" {
                fuzzy_rows
                    .entry(m.canonical_barcode.as_str())
                    .or_default()
                    .push(m);
            }
        }
    }
    let mut rows = Vec::with_capacity(products.len());
    for p in products {
        let target = targets
            .remove(&(p.store_code.as_str(), p.barcode.as_str()))
            .with_context(|| format!("unmapped source {}/{}", p.store_code, p.barcode))?;
        let shops = totals.entry(&target.barcode).or_insert_with(BTreeMap::new);
        if let Some(qty) = p.stock_qty {
            *shops.entry(p.store_code.clone()).or_insert(0i64) += qty;
        }
        let target_shop_stock = target.stock_by_store.get(&p.store_code).copied();
        let unresolved_stock = p.stock_qty.is_none() || target_shop_stock.is_none();
        let mut reasons = BTreeSet::new();
        let mut has_keep_separate = false;
        let mut has_merge = p.barcode != target.barcode;
        let mut inspect_row = |m: &crate::dedup::ProductMergeRow| {
            if m.action == "KEEP_SEPARATE" {
                has_keep_separate = true;
                if !m.notes.trim().is_empty() {
                    reasons.insert(m.notes.trim().to_string());
                }
            } else if m.action == "MERGE"
                && m.match_kind == "barcode_overlap"
                && m.candidate_store == p.store_code
            {
                has_merge = true;
            }
        };
        if let Some(list) = overlap_rows.get(&(p.store_code.as_str(), p.barcode.as_str())) {
            for m in list {
                inspect_row(m);
            }
        }
        if let Some(list) = fuzzy_rows.get(p.barcode.as_str()) {
            for m in list {
                inspect_row(m);
            }
        }
        if unresolved_stock {
            reasons.insert("unresolved shop stock (NULL DINVENTARIO)".to_string());
        }
        let action = if p.barcode != target.barcode || (has_merge && !has_keep_separate) {
            "MERGE"
        } else if has_keep_separate {
            "KEEP_SEPARATE"
        } else {
            "KEEP"
        }
        .to_string();
        let conflict = has_keep_separate || unresolved_stock;
        let review_required = conflict;
        let review_reason = if review_required {
            reasons.into_iter().collect::<Vec<_>>().join("; ")
        } else {
            String::new()
        };
        rows.push(Outcome {
            store: p.store_code.clone(),
            legacy_id: p.legacy_id,
            source_barcode: p.barcode.clone(),
            source_name: p.name.clone(),
            source_size: p.size.clone(),
            source_color: p.color.clone(),
            source_price_cents: p.price_cents.cents(),
            source_active: p.is_active,
            source_stock: p.stock_qty,
            product_id: crate::loader::deterministic_uuid("product", &target.barcode),
            target_barcode: target.barcode.clone(),
            target_name: target.name.clone(),
            target_size: target.size.clone(),
            target_color: target.color.clone(),
            target_price_cents: target.price_cents.cents(),
            target_active: target.is_active,
            target_shop_stock,
            action,
            review_required,
            review_reason,
            conflict,
        });
    }
    ensure!(targets.is_empty(), "unexpected product mappings");
    for target in &dedup.canonical_products {
        ensure!(
            totals.get(&target.barcode) == Some(&target.stock_by_store),
            "inventory mismatch: {}",
            target.barcode
        );
    }
    Ok(rows)
}

pub(super) fn write(dir: &Path, rows: &[Outcome]) -> Result<()> {
    let mut writer = csv::Writer::from_path(dir.join("product-outcomes.csv"))?;
    for row in rows {
        writer.serialize(row)?;
    }
    writer.flush()?;
    Ok(())
}
