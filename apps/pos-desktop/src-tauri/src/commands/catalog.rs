use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::Utc;
use pos_core::catalog_normalize::OriginType;
use pos_core::epl::barcode::{
    classify_symbology, generate_next_upce, normalize_barcode_key, LabelSymbology,
};
use pos_core::epl::{
    effective_label_text, format_label_price, normalize_and_clamp_label_text, render_label_epl,
    LabelData,
};
use pos_core::search::{numeric_canonical_barcode, score_doc, MatchScore, ParsedQuery, SearchDoc, SearchMode};
use rusqlite::{params, params_from_iter, types::Value, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::completion::{
    matches_word_boundary, prefix_from_pairs,
    normalize_text,
};
use crate::db::{
    active_store_id, enqueue_outbox, ensure_default_department, load_label_printer_config,
    AppState, ProductStockDto, ProductStoreStockDto, ProductUpsertInput, StoreDto,
};
use crate::hardware::dispatch_label_bytes;

const DENIED: &str = "Sesión vencida o sin permiso. Inicia sesión de nuevo.";

const MODEL_MARKER_WORDS: &[&str] = &["modelo", "mod", "model", "no", "ref"];
const MODEL_STOP_WORDS: &[&str] = &[
    "pantalon", "camisa", "blusa", "playera", "vestido", "falda", "short",
    "chamarra", "sueter", "sudadera", "saco", "jeans", "mezclilla", "stretch",
    "manga", "larga", "corta", "dama", "caballero", "nino", "nina", "unisex",
    "juvenil", "talla", "color", "de", "la", "el", "con", "para", "en", "y",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductCompletionResultDto {
    pub items: Vec<ProductStockDto>,
    pub total_matches: usize,
    pub truncated: bool,
    pub exact_barcode_match: Option<ProductStockDto>,
    pub common_prefix: Option<String>,
    pub unique_product: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldCompletionResultDto {
    pub items: Vec<String>,
    pub total_matches: usize,
    pub truncated: bool,
    pub common_prefix: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogParseVocabDto {
    pub colors: Vec<String>,
    pub sizes: Vec<String>,
    pub models: Vec<String>,
}

fn tokenize_alnum(input: &str) -> Vec<String> {
    normalize_text(input)
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn is_length_token(tok: &str) -> bool {
    tok == "largo"
        || (tok.starts_with('l')
            && (2..=3).contains(&tok.len())
            && tok[1..].bytes().all(|b| b.is_ascii_digit()))
}

fn is_excluded_model_token(tok: &str, color_tokens: &HashSet<String>) -> bool {
    tok.is_empty()
        || color_tokens.contains(tok)
        || is_length_token(tok)
        || MODEL_STOP_WORDS.contains(&tok)
        || MODEL_MARKER_WORDS.contains(&tok)
}

const PRODUCT_STOCK_SELECT: &str = "SELECT
    p.id,
    COALESCE(p.sku, '') AS sku,
    p.barcode,
    p.name,
    COALESCE(d.name, 'General') AS category,
    COALESCE(p.size, '') AS size,
    COALESCE(p.color, '') AS color,
    p.price_cents,
    p.cost_cents,
    p.is_active,
    COALESCE(si.quantity, 0) AS stock_qty,
    COALESCE((
        SELECT SUM(li.quantity)
        FROM layaway_items li
        JOIN layaways l ON l.id = li.layaway_id
        WHERE li.product_id = p.id
          AND l.store_id = ?1
          AND l.status = 'open'
    ), 0) AS apartados_qty,
    COALESCE((
        SELECT SUM(li.quantity)
        FROM layaway_items li
        JOIN layaways l ON l.id = li.layaway_id
        WHERE li.product_id = p.id
          AND l.store_id = ?1
          AND l.status = 'open'
          AND l.stock_already_deducted = 0
    ), 0) AS reserved_un_deducted_qty,
    CASE WHEN si.quantity IS NOT NULL THEN 1 ELSE 0 END AS stock_known,
    p.label_text,
    p.origin_type
 FROM products p
 LEFT JOIN departments d ON d.id = p.department_id AND d.deleted_at IS NULL
 LEFT JOIN store_inventory si ON si.product_id = p.id AND si.store_id = ?1";

pub fn query_available_qty(
    conn: &Connection,
    store_id: &str,
    product_id: &str,
) -> Result<i64, String> {
    let stock_qty: i64 = conn
        .query_row(
            "SELECT COALESCE(quantity, 0)
             FROM store_inventory
             WHERE store_id = ?1 AND product_id = ?2",
            params![store_id, product_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .unwrap_or(0);
    let reserved_un_deducted_qty: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(li.quantity), 0)
             FROM layaway_items li
             JOIN layaways l ON l.id = li.layaway_id
             WHERE l.store_id = ?1
               AND l.status = 'open'
               AND l.stock_already_deducted = 0
               AND li.product_id = ?2",
            params![store_id, product_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    Ok(stock_qty.saturating_sub(reserved_un_deducted_qty).max(0))
}

fn map_product_stock_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProductStockDto> {
    let active_int: i64 = r.get(9)?;
    let stock_qty: i64 = r.get(10)?;
    let apartados_qty: i64 = r.get(11)?;
    let reserved_un_deducted_qty: i64 = r.get(12)?;
    let stock_known_int: i64 = r.get(13)?;
    let available_qty = stock_qty.saturating_sub(reserved_un_deducted_qty).max(0);
    Ok(ProductStockDto {
        id: r.get(0)?,
        sku: r.get(1)?,
        barcode: r.get(2)?,
        name: r.get(3)?,
        category: r.get(4)?,
        size: r.get(5)?,
        color: r.get(6)?,
        price_cents: r.get(7)?,
        cost_cents: r.get(8)?,
        active: active_int != 0,
        stock_qty,
        apartados_qty,
        reserved_un_deducted_qty,
        available_qty,
        stock_known: stock_known_int != 0,
        label_text: r.get(14)?,
        origin_type: r
            .get::<_, Option<String>>(15)?
            .and_then(|s| OriginType::parse(&s)),
    })
}

pub fn find_product_by_barcode(
    conn: &Connection,
    store_id: &str,
    barcode: &str,
) -> Result<Option<ProductStockDto>, String> {
    let trimmed = barcode.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }

    let exact_sql = format!(
        "{PRODUCT_STOCK_SELECT}
         WHERE p.is_active = 1 AND p.id = COALESCE(
              (SELECT product_id FROM legacy_scan_aliases WHERE barcode = ?2),
              (SELECT id FROM products WHERE barcode = ?2))
         LIMIT 1"
    );
    if let Some(found) = conn
        .query_row(
            &exact_sql,
            params![store_id, trimmed],
            map_product_stock_row,
        )
        .optional()
        .map_err(|e| e.to_string())?
    {
        return Ok(Some(found));
    }

    if let Some(stripped) = numeric_canonical_barcode(trimmed) {
        let fallback_sql = format!(
            "{PRODUCT_STOCK_SELECT}
             WHERE p.is_active = 1
               AND p.id IN (
                 SELECT id FROM products WHERE barcode GLOB '[0-9]*'
                  AND barcode NOT GLOB '*[^0-9]*' AND LTRIM(barcode, '0') = ?2
                  AND barcode NOT IN (SELECT barcode FROM legacy_scan_aliases)
                 UNION SELECT product_id FROM legacy_scan_aliases WHERE barcode GLOB '[0-9]*'
                  AND barcode NOT GLOB '*[^0-9]*' AND LTRIM(barcode, '0') = ?2)
             LIMIT 2"
        );
        let mut stmt = conn.prepare(&fallback_sql).map_err(|e| e.to_string())?;
        let mut rows = stmt
            .query_map(params![store_id, stripped], map_product_stock_row)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        return Ok(if rows.len() == 1 { rows.pop() } else { None });
    }

    Ok(None)
}

pub(crate) struct CachedProduct {
    pub id: String,
    pub sku: String,
    pub barcode: String,
    pub name: String,
    pub category: String,
    pub size: String,
    pub color: String,
    pub price_cents: i64,
    pub cost_cents: i64,
    pub active: bool,
    pub label_text: Option<String>,
    pub origin_type: Option<OriginType>,
    pub doc: SearchDoc,
}

pub(crate) struct CatalogSearchCache {
    version_key: (u64, i64),
    pub entries: Vec<CachedProduct>,
    pub active_indices: Vec<usize>,
    pub exact_barcode_idx: HashMap<String, usize>,
    pub canonical_num_idx: HashMap<String, Option<usize>>,
    pub all_exact_barcode_idx: HashMap<String, usize>,
    pub all_canonical_num_idx: HashMap<String, Option<usize>>,
}

fn cache_version_key(conn: &Connection) -> Result<(u64, i64), String> {
    let data_version: i64 = conn
        .query_row("PRAGMA data_version", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    Ok((conn.total_changes(), data_version))
}

fn insert_canonical_idx(map: &mut HashMap<String, Option<usize>>, key: &str, idx: usize) {
    map.entry(key.to_string())
        .and_modify(|slot| {
            if *slot != Some(idx) {
                *slot = None;
            }
        })
        .or_insert(Some(idx));
}

impl CatalogSearchCache {
    fn build(conn: &Connection) -> Result<Self, String> {
        let version_key = cache_version_key(conn)?;
        let mut aliases_by_product: HashMap<String, Vec<String>> = HashMap::new();
        let mut alias_stmt = conn
            .prepare("SELECT product_id, barcode FROM legacy_scan_aliases ORDER BY barcode ASC")
            .map_err(|e| e.to_string())?;
        let alias_rows = alias_stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| e.to_string())?;
        for row in alias_rows {
            let (product_id, barcode) = row.map_err(|e| e.to_string())?;
            let trimmed = barcode.trim();
            if !trimmed.is_empty() {
                aliases_by_product
                    .entry(product_id)
                    .or_default()
                    .push(trimmed.to_string());
            }
        }

        let mut stmt = conn
            .prepare(
                "SELECT
                    p.id,
                    COALESCE(p.sku, ''),
                    p.barcode,
                    p.name,
                    COALESCE(d.name, 'General'),
                    COALESCE(p.size, ''),
                    COALESCE(p.color, ''),
                    p.price_cents,
                    p.cost_cents,
                    p.is_active,
                    p.label_text,
                    p.origin_type
                 FROM products p
                 LEFT JOIN departments d ON d.id = p.department_id AND d.deleted_at IS NULL
                 ORDER BY p.name ASC, p.id ASC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                let id: String = r.get(0)?;
                let sku: String = r.get(1)?;
                let barcode: String = r.get(2)?;
                let name: String = r.get(3)?;
                let category: String = r.get(4)?;
                let size: String = r.get(5)?;
                let color: String = r.get(6)?;
                let price_cents: i64 = r.get(7)?;
                let cost_cents: i64 = r.get(8)?;
                let active_int: i64 = r.get(9)?;
                let label_text: Option<String> = r.get(10)?;
                let origin_type: Option<OriginType> = r
                    .get::<_, Option<String>>(11)?
                    .and_then(|s| OriginType::parse(&s));
                Ok((
                    id,
                    sku,
                    barcode,
                    name,
                    category,
                    size,
                    color,
                    price_cents,
                    cost_cents,
                    active_int != 0,
                    label_text,
                    origin_type,
                ))
            })
            .map_err(|e| e.to_string())?;

        let mut entries = Vec::new();
        let mut active_indices = Vec::new();
        for row in rows {
            let (id, sku, barcode, name, category, size, color, price_cents, cost_cents, active, label_text, origin_type) =
                row.map_err(|e| e.to_string())?;
            let aliases = aliases_by_product.remove(&id).unwrap_or_default();
            let doc = SearchDoc::new(&barcode, &sku, &name, &category, &size, &color, aliases);
            let idx = entries.len();
            if active {
                active_indices.push(idx);
            }
            entries.push(CachedProduct {
                id,
                sku,
                barcode,
                name,
                category,
                size,
                color,
                price_cents,
                cost_cents,
                active,
                label_text,
                origin_type,
                doc,
            });
        }

        // Exact maps: insert products.barcode first, then legacy_scan_aliases so aliases take precedence.
        // For all_*, insert inactive entries before active ones so active wins on ties while aliases still win.
        let mut exact_barcode_idx = HashMap::new();
        let mut canonical_num_idx = HashMap::new();
        let mut all_exact_barcode_idx = HashMap::new();
        let mut all_canonical_num_idx = HashMap::new();

        for (idx, entry) in entries.iter().enumerate() {
            if !entry.active {
                let raw = entry.barcode.trim();
                if !raw.is_empty() {
                    all_exact_barcode_idx.insert(raw.to_string(), idx);
                }
            }
        }
        for &idx in &active_indices {
            let raw = entries[idx].barcode.trim();
            if !raw.is_empty() {
                exact_barcode_idx.insert(raw.to_string(), idx);
                all_exact_barcode_idx.insert(raw.to_string(), idx);
            }
        }
        for (idx, entry) in entries.iter().enumerate() {
            if !entry.active {
                for alias in &entry.doc.alias_barcodes {
                    all_exact_barcode_idx.insert(alias.clone(), idx);
                }
            }
        }
        for &idx in &active_indices {
            for alias in &entries[idx].doc.alias_barcodes {
                exact_barcode_idx.insert(alias.clone(), idx);
                all_exact_barcode_idx.insert(alias.clone(), idx);
            }
        }

        for (idx, entry) in entries.iter().enumerate() {
            if let Some(canon) = entry.doc.canonical_barcode.as_deref() {
                insert_canonical_idx(&mut all_canonical_num_idx, canon, idx);
                if entry.active {
                    insert_canonical_idx(&mut canonical_num_idx, canon, idx);
                }
            }
            for canon in &entry.doc.canonical_alias_barcodes {
                insert_canonical_idx(&mut all_canonical_num_idx, canon, idx);
                if entry.active {
                    insert_canonical_idx(&mut canonical_num_idx, canon, idx);
                }
            }
        }

        Ok(Self {
            version_key,
            entries,
            active_indices,
            exact_barcode_idx,
            canonical_num_idx,
            all_exact_barcode_idx,
            all_canonical_num_idx,
        })
    }

    fn resolve_exact(&self, q: &ParsedQuery, active_only: bool) -> Option<usize> {
        if q.raw_trimmed.is_empty() {
            return None;
        }
        let (exact_map, canon_map) = if active_only {
            (&self.exact_barcode_idx, &self.canonical_num_idx)
        } else {
            (&self.all_exact_barcode_idx, &self.all_canonical_num_idx)
        };
        exact_map.get(&q.raw_trimmed).copied().or_else(|| {
            q.canonical_num
                .as_deref()
                .and_then(|qn| canon_map.get(qn).copied().flatten())
        })
    }
}

fn with_search_cache<R>(
    state: &AppState,
    conn: &Connection,
    f: impl FnOnce(&CatalogSearchCache) -> Result<R, String>,
) -> Result<R, String> {
    let key = cache_version_key(conn)?;
    let mut guard = state
        .search_cache
        .lock()
        .map_err(|_| "Search cache mutex poisoned".to_string())?;
    let needs_rebuild = match guard.as_ref() {
        Some(cache) => cache.version_key != key,
        None => true,
    };
    if needs_rebuild {
        *guard = Some(CatalogSearchCache::build(conn)?);
    }
    f(guard.as_ref().expect("search cache initialized"))
}

fn dto_from_cached(
    entry: &CachedProduct,
    stock_qty: i64,
    apartados_qty: i64,
    reserved_un_deducted_qty: i64,
    stock_known: bool,
) -> ProductStockDto {
    let available_qty = stock_qty.saturating_sub(reserved_un_deducted_qty).max(0);
    ProductStockDto {
        id: entry.id.clone(),
        sku: entry.sku.clone(),
        barcode: entry.barcode.clone(),
        name: entry.name.clone(),
        category: entry.category.clone(),
        size: entry.size.clone(),
        color: entry.color.clone(),
        price_cents: entry.price_cents,
        cost_cents: entry.cost_cents,
        active: entry.active,
        stock_qty,
        apartados_qty,
        reserved_un_deducted_qty,
        available_qty,
        stock_known,
        label_text: entry.label_text.clone(),
        origin_type: entry.origin_type,
    }
}

fn hydrate_product_stocks(
    conn: &Connection,
    store_id: &str,
    entries: &[&CachedProduct],
    allow_stock: bool,
) -> Result<Vec<ProductStockDto>, String> {
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    if !allow_stock || store_id.is_empty() {
        return Ok(entries
            .iter()
            .map(|e| dto_from_cached(e, 0, 0, 0, false))
            .collect());
    }

    let mut seen = HashSet::with_capacity(entries.len());
    let mut ids: Vec<&str> = Vec::with_capacity(entries.len());
    for entry in entries {
        if seen.insert(entry.id.as_str()) {
            ids.push(entry.id.as_str());
        }
    }

    let mut stock_map: HashMap<String, i64> = HashMap::with_capacity(ids.len());
    let mut holds_map: HashMap<String, (i64, i64)> = HashMap::new();

    if ids.len() <= 64 {
        let placeholders: String = (0..ids.len())
            .map(|i| format!("?{}", i + 2))
            .collect::<Vec<_>>()
            .join(", ");

        let stock_sql = format!(
            "SELECT product_id, quantity
             FROM store_inventory
             WHERE store_id = ?1 AND product_id IN ({placeholders})"
        );
        let mut stock_params = Vec::with_capacity(ids.len() + 1);
        stock_params.push(Value::from(store_id.to_string()));
        for &id in &ids {
            stock_params.push(Value::from(id.to_string()));
        }
        let mut stock_stmt = conn.prepare(&stock_sql).map_err(|e| e.to_string())?;
        let stock_rows = stock_stmt
            .query_map(params_from_iter(stock_params), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })
            .map_err(|e| e.to_string())?;
        for row in stock_rows {
            let (pid, qty) = row.map_err(|e| e.to_string())?;
            stock_map.insert(pid, qty);
        }

        let holds_sql = format!(
            "SELECT li.product_id,
                    SUM(li.quantity),
                    SUM(CASE WHEN l.stock_already_deducted = 0 THEN li.quantity ELSE 0 END)
             FROM layaway_items li
             JOIN layaways l ON l.id = li.layaway_id
             WHERE l.store_id = ?1 AND l.status = 'open' AND li.product_id IN ({placeholders})
             GROUP BY li.product_id"
        );
        let mut holds_params = Vec::with_capacity(ids.len() + 1);
        holds_params.push(Value::from(store_id.to_string()));
        for &id in &ids {
            holds_params.push(Value::from(id.to_string()));
        }
        let mut holds_stmt = conn.prepare(&holds_sql).map_err(|e| e.to_string())?;
        let holds_rows = holds_stmt
            .query_map(params_from_iter(holds_params), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        for row in holds_rows {
            let (pid, apartados, reserved) = row.map_err(|e| e.to_string())?;
            holds_map.insert(pid, (apartados, reserved));
        }
    } else {
        let mut stock_stmt = conn
            .prepare(
                "SELECT product_id, quantity
                 FROM store_inventory
                 WHERE store_id = ?1",
            )
            .map_err(|e| e.to_string())?;
        let stock_rows = stock_stmt
            .query_map(params![store_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })
            .map_err(|e| e.to_string())?;
        for row in stock_rows {
            let (pid, qty) = row.map_err(|e| e.to_string())?;
            if seen.contains(pid.as_str()) {
                stock_map.insert(pid, qty);
            }
        }

        let mut holds_stmt = conn
            .prepare(
                "SELECT li.product_id,
                        SUM(li.quantity),
                        SUM(CASE WHEN l.stock_already_deducted = 0 THEN li.quantity ELSE 0 END)
                 FROM layaway_items li
                 JOIN layaways l ON l.id = li.layaway_id
                 WHERE l.store_id = ?1 AND l.status = 'open'
                 GROUP BY li.product_id",
            )
            .map_err(|e| e.to_string())?;
        let holds_rows = holds_stmt
            .query_map(params![store_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        for row in holds_rows {
            let (pid, apartados, reserved) = row.map_err(|e| e.to_string())?;
            if seen.contains(pid.as_str()) {
                holds_map.insert(pid, (apartados, reserved));
            }
        }
    }

    Ok(entries
        .iter()
        .map(|e| {
            let (stock_qty, stock_known) = match stock_map.get(e.id.as_str()) {
                Some(&qty) => (qty, true),
                None => (0, false),
            };
            let (apartados_qty, reserved_un_deducted_qty) = holds_map
                .get(e.id.as_str())
                .copied()
                .unwrap_or((0, 0));
            dto_from_cached(e, stock_qty, apartados_qty, reserved_un_deducted_qty, stock_known)
        })
        .collect())
}

fn score_and_sort_indices(
    cache: &CatalogSearchCache,
    q: &ParsedQuery,
    mode: SearchMode,
    active_only: bool,
    exact_idx: Option<usize>,
) -> Vec<(MatchScore, usize)> {
    let mut scored: Vec<(MatchScore, usize)> = Vec::new();
    if active_only {
        for &idx in &cache.active_indices {
            let entry = &cache.entries[idx];
            if let Some(score) = score_doc(&entry.doc, q, mode, exact_idx == Some(idx)) {
                scored.push((score, idx));
            }
        }
    } else {
        for (idx, entry) in cache.entries.iter().enumerate() {
            if let Some(score) = score_doc(&entry.doc, q, mode, exact_idx == Some(idx)) {
                scored.push((score, idx));
            }
        }
    }
    scored.sort_by(|a, b| {
        let ea = &cache.entries[a.1];
        let eb = &cache.entries[b.1];
        a.0.cmp(&b.0)
            .then_with(|| ea.doc.norm_name.cmp(&eb.doc.norm_name))
            .then_with(|| ea.name.cmp(&eb.name))
            .then_with(|| ea.barcode.cmp(&eb.barcode))
    });
    scored
}

fn query_product_stock_from_cache(
    conn: &Connection,
    cache: &CatalogSearchCache,
    store_id: &str,
    query: &str,
    limit: i64,
    active_only: bool,
) -> Result<Vec<ProductStockDto>, String> {
    let lim = limit.max(0) as usize;
    if lim == 0 {
        return Ok(Vec::new());
    }
    let q = ParsedQuery::parse(query);
    if q.norm_query.is_empty() {
        let selected: Vec<&CachedProduct> = if active_only {
            cache
                .active_indices
                .iter()
                .take(lim)
                .map(|&idx| &cache.entries[idx])
                .collect()
        } else {
            cache.entries.iter().take(lim).collect()
        };
        return hydrate_product_stocks(conn, store_id, &selected, true);
    }

    let exact_idx = cache.resolve_exact(&q, active_only);
    let scored = score_and_sort_indices(cache, &q, SearchMode::InventoryQuery, active_only, exact_idx);
    let selected: Vec<&CachedProduct> = scored
        .into_iter()
        .take(lim)
        .map(|(_, idx)| &cache.entries[idx])
        .collect();
    hydrate_product_stocks(conn, store_id, &selected, true)
}

pub fn query_product_stock_from_state(
    state: &AppState,
    store_id: &str,
    query: &str,
    limit: i64,
    active_only: bool,
) -> Result<Vec<ProductStockDto>, String> {
    let conn = state.conn()?;
    with_search_cache(state, &conn, |cache| {
        query_product_stock_from_cache(&conn, cache, store_id, query, limit, active_only)
    })
}

pub fn query_product_stock(
    conn: &Connection,
    store_id: &str,
    query: &str,
    limit: i64,
    active_only: bool,
) -> Result<Vec<ProductStockDto>, String> {
    let cache = CatalogSearchCache::build(conn)?;
    query_product_stock_from_cache(conn, &cache, store_id, query, limit, active_only)
}

pub fn get_single_product_stock(
    conn: &Connection,
    store_id: &str,
    product_id: &str,
) -> Result<ProductStockDto, String> {
    let sql = format!(
        "{PRODUCT_STOCK_SELECT}
         WHERE p.id = ?2"
    );
    conn.query_row(&sql, params![store_id, product_id], map_product_stock_row)
        .map_err(|e| format!("Product '{product_id}' not found: {e}"))
}

pub fn list_stores_headless(state: &AppState) -> Result<Vec<StoreDto>, String> {
    stores_for(state, None)
}
fn stores_for(state: &AppState, scope: Option<String>) -> Result<Vec<StoreDto>, String> {
    let conn = state.conn()?;
    let mut stmt = conn
        .prepare(
            "SELECT id, code, name, role, is_active
             FROM stores
             WHERE is_active = 1 AND (?1 IS NULL OR id=?1)
             ORDER BY CASE WHEN role = 'master' THEN 0 ELSE 1 END, name ASC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![scope], |r| {
            let is_active_int: i64 = r.get(4)?;
            Ok(StoreDto {
                id: r.get(0)?,
                code: r.get(1)?,
                name: r.get(2)?,
                role: r.get(3)?,
                is_active: is_active_int != 0,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| e.to_string())?);
    }
    Ok(out)
}

pub fn list_product_store_inventories_headless(
    state: &AppState,
    product_id: String,
) -> Result<Vec<ProductStoreStockDto>, String> {
    product_store_inventories_for(state, product_id, None)
}

fn product_store_inventories_for(
    state: &AppState,
    product_id: String,
    scope: Option<String>,
) -> Result<Vec<ProductStoreStockDto>, String> {
    let conn = state.conn()?;
    let exists: Option<String> = conn
        .query_row(
            "SELECT id FROM products WHERE id = ?1",
            params![product_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if exists.is_none() {
        return Err(format!("Product '{product_id}' not found"));
    }

    let mut stmt = conn
        .prepare(
            "SELECT
                s.id,
                s.code,
                s.name,
                s.role,
                si.quantity AS stock_qty,
                COALESCE((
                    SELECT SUM(li.quantity)
                    FROM layaway_items li
                    JOIN layaways l ON l.id = li.layaway_id
                    WHERE li.product_id = ?1
                      AND l.store_id = s.id
                      AND l.status = 'open'
                ), 0) AS apartados_qty,
                COALESCE((
                    SELECT SUM(li.quantity)
                    FROM layaway_items li
                    JOIN layaways l ON l.id = li.layaway_id
                    WHERE li.product_id = ?1
                      AND l.store_id = s.id
                      AND l.status = 'open'
                      AND l.stock_already_deducted = 0
                ), 0) AS reserved_un_deducted_qty
             FROM stores s
             LEFT JOIN store_inventory si
               ON si.store_id = s.id AND si.product_id = ?1
             WHERE s.is_active = 1 AND (?2 IS NULL OR s.id = ?2)
             ORDER BY CASE WHEN s.role = 'master' THEN 0 ELSE 1 END, s.name ASC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![product_id, scope], |r| {
            let physical: Option<i64> = r.get(4)?;
            let stock_qty = physical.unwrap_or_default();
            let apartados_qty: i64 = r.get(5)?;
            let reserved_un_deducted_qty: i64 = r.get(6)?;
            let available_qty = stock_qty.saturating_sub(reserved_un_deducted_qty).max(0);
            Ok(ProductStoreStockDto {
                store_id: r.get(0)?,
                store_code: r.get(1)?,
                store_name: r.get(2)?,
                role: r.get(3)?,
                stock_known: physical.is_some(),
                stock_qty,
                apartados_qty,
                reserved_un_deducted_qty,
                available_qty,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| e.to_string())?);
    }
    Ok(out)
}

pub fn search_products_headless(
    state: &AppState,
    query: String,
    limit: Option<i64>,
) -> Result<Vec<ProductStockDto>, String> {
    let store_id = {
        let conn = state.conn()?;
        active_store_id(&conn)?
    };
    let lim = limit.unwrap_or(50).clamp(1, 500);
    query_product_stock_from_state(state, &store_id, &query, lim, true)
}

pub fn complete_products_with_stock_scope(
    state: &AppState,
    query: &str,
    mode: &str,
    limit: Option<i64>,
    allow_stock: bool,
) -> Result<ProductCompletionResultDto, String> {
    let mode = mode.trim();
    let search_mode = match mode {
        "sale_search" => SearchMode::SaleSearch,
        "barcode_or_name" => SearchMode::BarcodeOrName,
        "description" => SearchMode::Description,
        _ => return Err(format!("Modo de búsqueda inválido: {mode}")),
    };

    let conn = state.conn()?;
    // A catalog-only reader has no stock scope. Never join its rows to inventory.
    let scope = if allow_stock {
        active_store_id(&conn)?
    } else {
        String::new()
    };
    let lim = limit.unwrap_or(25).clamp(1, 500) as usize;
    let q = ParsedQuery::parse(query);

    with_search_cache(state, &conn, |cache| {
        if q.norm_query.is_empty() {
            let total_matches = cache.active_indices.len();
            let truncated = total_matches > lim;
            let unique_product = total_matches == 1;
            let selected: Vec<&CachedProduct> = cache
                .active_indices
                .iter()
                .take(lim)
                .map(|&idx| &cache.entries[idx])
                .collect();
            let items = hydrate_product_stocks(&conn, &scope, &selected, allow_stock)?;
            return Ok(ProductCompletionResultDto {
                items,
                total_matches,
                truncated,
                exact_barcode_match: None,
                common_prefix: None,
                unique_product,
            });
        }

        let exact_idx = cache.resolve_exact(&q, true);
        let scored = score_and_sort_indices(cache, &q, search_mode, true, exact_idx);

        // Compute the prefix across every match, including those beyond the display limit.
        let entries = scored.iter().map(|&(_, idx)| &cache.entries[idx]);
        let barcode_prefix = if mode == "description" {
            None
        } else {
            let barcodes = entries.clone().flat_map(|entry| {
                let doc = &entry.doc;
                std::iter::once((entry.barcode.as_str(), doc.norm_barcode.as_str())).chain(
                    doc.alias_barcodes
                        .iter()
                        .zip(&doc.norm_alias_barcodes)
                        .map(|(alias, norm)| (alias.as_str(), norm.as_str())),
                )
            });
            prefix_from_pairs(barcodes, &q.norm_query)
        };
        let common_prefix = barcode_prefix.or_else(|| {
            let names = entries.map(|entry| (entry.name.as_str(), entry.doc.norm_name.as_str()));
            prefix_from_pairs(names, &q.norm_query)
        });

        let total_matches = scored.len();
        let truncated = total_matches > lim;
        let unique_product = total_matches == 1;

        let mut to_hydrate: Vec<&CachedProduct> = scored
            .iter()
            .take(lim)
            .map(|&(_, idx)| &cache.entries[idx])
            .collect();
        let exact_in_top_pos = exact_idx.and_then(|ex| {
            scored
                .iter()
                .take(lim)
                .position(|&(_, idx)| idx == ex)
        });
        let append_exact = exact_idx.is_some() && exact_in_top_pos.is_none();
        if append_exact {
            to_hydrate.push(&cache.entries[exact_idx.unwrap()]);
        }

        let mut hydrated = hydrate_product_stocks(&conn, &scope, &to_hydrate, allow_stock)?;
        let exact_barcode_match = if append_exact {
            hydrated.pop()
        } else {
            exact_in_top_pos.map(|pos| hydrated[pos].clone())
        };

        Ok(ProductCompletionResultDto {
            items: hydrated,
            total_matches,
            truncated,
            exact_barcode_match,
            common_prefix,
            unique_product,
        })
    })
}

pub fn complete_products_headless(
    state: &AppState,
    query: String,
    mode: String,
    limit: Option<i64>,
) -> Result<ProductCompletionResultDto, String> {
    complete_products_with_stock_scope(state, &query, &mode, limit, true)
}

fn load_canonical_field_values(conn: &Connection, field: &str) -> Result<BTreeMap<String, String>, String> {
    let sql = match field {
        "color" => {
            "SELECT TRIM(color) AS val, MAX(is_active) AS has_active, COUNT(*) AS cnt
             FROM products
             WHERE color IS NOT NULL AND TRIM(color) != ''
             GROUP BY TRIM(color)
             ORDER BY has_active DESC, cnt DESC, val ASC"
        }
        "size" => {
            "SELECT TRIM(size) AS val, MAX(is_active) AS has_active, COUNT(*) AS cnt
             FROM products
             WHERE size IS NOT NULL AND TRIM(size) != ''
             GROUP BY TRIM(size)
             ORDER BY has_active DESC, cnt DESC, val ASC"
        }
        "category" => {
            "SELECT TRIM(d.name) AS val, MAX(COALESCE(p.is_active, 0)) AS has_active, COUNT(p.id) AS cnt
             FROM departments d
             LEFT JOIN products p ON p.department_id = d.id
             WHERE d.deleted_at IS NULL AND TRIM(d.name) != ''
             GROUP BY d.id, TRIM(d.name)
             ORDER BY has_active DESC, cnt DESC, val ASC"
        }
        other => return Err(format!("Campo de catálogo inválido: {other}")),
    };

    let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?;

    // SQL puts the preferred spelling first. Keep it in normalized key order.
    let mut values = BTreeMap::new();
    for row in rows {
        let val = row.map_err(|e| e.to_string())?;
        let norm = normalize_text(&val);
        if !norm.is_empty() {
            values.entry(norm).or_insert(val);
        }
    }
    Ok(values)
}

pub fn complete_catalog_field_headless(
    state: &AppState,
    field: String,
    query: String,
    limit: Option<i64>,
) -> Result<FieldCompletionResultDto, String> {
    let conn = state.conn()?;
    let values = load_canonical_field_values(&conn, field.trim())?;
    let lim = limit.unwrap_or(25).clamp(1, 500) as usize;
    let norm_query = normalize_text(&query);

    let mut scored = Vec::new();
    for (norm, val) in values {
        let rank = if norm_query.is_empty() || norm == norm_query {
            0
        } else if norm.starts_with(&norm_query) {
            1
        } else if matches_word_boundary(&norm, &norm_query) {
            2
        } else if norm.contains(&norm_query) {
            3
        } else {
            continue;
        };
        scored.push((rank, norm, val));
    }
    // Stable sort preserves normalized order within each rank.
    scored.sort_by_key(|entry| entry.0);
    let common_prefix = if norm_query.is_empty() {
        None
    } else {
        let pairs = scored
            .iter()
            .map(|(_, norm, val)| (val.as_str(), norm.as_str()));
        prefix_from_pairs(pairs, &norm_query)
    };
    let total_matches = scored.len();
    let truncated = total_matches > lim;
    let items = scored.into_iter().take(lim).map(|(_, _, v)| v).collect();

    Ok(FieldCompletionResultDto {
        items,
        total_matches,
        truncated,
        common_prefix,
    })
}

pub fn get_catalog_parse_vocab_headless(state: &AppState) -> Result<CatalogParseVocabDto, String> {
    let conn = state.conn()?;
    let colors: Vec<_> = load_canonical_field_values(&conn, "color")?.into_values().collect();
    let sizes: Vec<_> = load_canonical_field_values(&conn, "size")?.into_values().collect();

    let mut color_tokens: HashSet<String> = HashSet::new();
    for color in &colors {
        for tok in tokenize_alnum(color) {
            color_tokens.insert(tok);
        }
    }

    let mut models_set: BTreeSet<String> = BTreeSet::new();

    // (1) product_groups.base_description / name
    let mut group_stmt = conn
        .prepare("SELECT name, COALESCE(base_description, '') FROM product_groups")
        .map_err(|e| e.to_string())?;
    let group_rows = group_stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(|e| e.to_string())?;
    for row in group_rows {
        let (group_name, base_desc) = row.map_err(|e| e.to_string())?;
        for text in [group_name, base_desc] {
            let tokens = tokenize_alnum(&text);
            let valid = tokens
                .into_iter()
                .filter(|t| !is_excluded_model_token(t, &color_tokens));
            models_set.extend(valid);
        }
    }

    // (2) tokens after modelo|mod|model|no|ref in products.name
    // (3) tokens in products.name of rows with distinct non-empty size
    let mut prod_stmt = conn
        .prepare("SELECT name, COALESCE(size, '') FROM products")
        .map_err(|e| e.to_string())?;
    let prod_rows = prod_stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(|e| e.to_string())?;
    for row in prod_rows {
        let (name, size) = row.map_err(|e| e.to_string())?;
        let name_tokens = tokenize_alnum(&name);
        for pair in name_tokens.windows(2) {
            if MODEL_MARKER_WORDS.contains(&pair[0].as_str())
                && !is_excluded_model_token(&pair[1], &color_tokens)
            {
                models_set.insert(pair[1].clone());
            }
        }
        let size_tokens: HashSet<String> = tokenize_alnum(&size).into_iter().collect();
        if !size_tokens.is_empty() {
            for tok in name_tokens {
                if !size_tokens.contains(&tok) && !is_excluded_model_token(&tok, &color_tokens) {
                    models_set.insert(tok);
                }
            }
        }
    }

    Ok(CatalogParseVocabDto {
        colors,
        sizes,
        models: models_set.into_iter().collect(),
    })
}

struct ExistingProductRow {
    id: String,
    sku: String,
    barcode: String,
    name: String,
    label_text: Option<String>,
    category: String,
    size: String,
    color: String,
    price_cents: i64,
    cost_cents: i64,
    active: bool,
    origin_type: Option<OriginType>,
    price_updated_at: String,
    price_updated_by_store_id: String,
}

fn find_existing_product(
    conn: &Connection,
    id_opt: Option<&str>,
    barcode: &str,
) -> Result<Option<ExistingProductRow>, String> {
    let base_sql = "SELECT
        p.id,
        COALESCE(p.sku, ''),
        p.barcode,
        p.name,
        COALESCE(d.name, 'General'),
        COALESCE(p.size, ''),
        COALESCE(p.color, ''),
        p.price_cents,
        p.cost_cents,
        p.is_active,
        COALESCE(p.price_updated_at, ''),
        COALESCE(p.price_updated_by_store_id, ''),
        p.label_text,
        p.origin_type
     FROM products p
     LEFT JOIN departments d ON d.id = p.department_id AND d.deleted_at IS NULL";

    let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<ExistingProductRow> {
        let active_int: i64 = r.get(9)?;
        Ok(ExistingProductRow {
            id: r.get(0)?,
            sku: r.get(1)?,
            barcode: r.get(2)?,
            name: r.get(3)?,
            label_text: r.get(12)?,
            category: r.get(4)?,
            size: r.get(5)?,
            color: r.get(6)?,
            price_cents: r.get(7)?,
            cost_cents: r.get(8)?,
            active: active_int != 0,
            origin_type: r
                .get::<_, Option<String>>(13)?
                .and_then(|s| OriginType::parse(&s)),
            price_updated_at: r.get(10)?,
            price_updated_by_store_id: r.get(11)?,
        })
    };

    if let Some(id) = id_opt {
        conn.query_row(
            &format!("{base_sql} WHERE p.id = ?1 LIMIT 1"),
            params![id],
            map_row,
        )
        .optional()
        .map_err(|e| e.to_string())
    } else {
        if let Some(found) = conn
            .query_row(
                &format!("{base_sql} WHERE p.barcode = ?1 LIMIT 1"),
                params![barcode],
                map_row,
            )
            .optional()
            .map_err(|e| e.to_string())?
        {
            return Ok(Some(found));
        }

        if let Some(stripped) = numeric_canonical_barcode(barcode.trim()) {
            return conn
                .query_row(
                    &format!(
                        "{base_sql} WHERE p.barcode = ?1 OR (p.barcode GLOB '[0-9]*' AND LTRIM(p.barcode, '0') = ?1) ORDER BY p.is_active DESC LIMIT 1"
                    ),
                    params![stripped],
                    map_row,
                )
                .optional()
                .map_err(|e| e.to_string());
        }

        Ok(None)
    }
}

struct NormalizedProductInput {
    clean_id: Option<String>,
    sku: String,
    barcode: String,
    name: String,
    label_text: Option<String>,
    category: String,
    size: String,
    color: String,
    price_cents: i64,
    cost_cents: i64,
    active: bool,
    origin_type: Option<OriginType>,
}

fn normalize_product_input(input: ProductUpsertInput) -> Result<NormalizedProductInput, String> {
    let barcode = input.barcode.trim().to_string();
    let name = input.name.trim().to_string();
    if barcode.is_empty() || name.is_empty() {
        return Err("Barcode and product name are required".to_string());
    }
    let price_cents = super::validate_money_range(input.price_cents, "El precio")?;
    let cost_cents = super::validate_money_range(input.cost_cents, "El costo")?;
    let sku = input
        .sku
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| barcode.clone());
    let size = input.size.trim().to_string();
    let color = input.color.trim().to_string();
    let category = if input.category.trim().is_empty() {
        "General".to_string()
    } else {
        input.category.trim().to_string()
    };
    let label_text = input
        .label_text
        .as_deref()
        .map(normalize_and_clamp_label_text)
        .filter(|s| !s.is_empty());
    let clean_id = input
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Ok(NormalizedProductInput {
        clean_id,
        sku,
        barcode,
        name,
        label_text,
        category,
        size,
        color,
        price_cents,
        cost_cents,
        active: input.active,
        origin_type: input.origin_type,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UpsertKind {
    NoChange,
    PriceOnly,
    CatalogOnly,
    NewOrBoth,
}

fn classify_upsert(
    existing: Option<&ExistingProductRow>,
    norm: &NormalizedProductInput,
) -> UpsertKind {
    let Some(existing) = existing else {
        return UpsertKind::NewOrBoth;
    };
    // Imported rows can lack a SKU. Compare the same barcode fallback used
    // by normalize_product_input without writing it during a price-only edit.
    let saved_sku = match existing.sku.trim() {
        "" => existing.barcode.trim(),
        sku => sku,
    };
    let metadata_changed = saved_sku != norm.sku
        || existing.barcode.trim() != norm.barcode
        || existing.name.trim() != norm.name
        || existing.label_text.as_deref() != norm.label_text.as_deref()
        || existing.category.trim() != norm.category
        || existing.size.trim() != norm.size
        || existing.color.trim() != norm.color
        || existing.cost_cents != norm.cost_cents
        || existing.active != norm.active
        || existing.origin_type != norm.origin_type;
    let price_changed = existing.price_cents != norm.price_cents;
    match (metadata_changed, price_changed) {
        (false, false) => UpsertKind::NoChange,
        (false, true) => UpsertKind::PriceOnly,
        (true, false) => UpsertKind::CatalogOnly,
        (true, true) => UpsertKind::NewOrBoth,
    }
}

fn ensure_upsert_allowed(
    kind: UpsertKind,
    account: Option<&pos_core::accounts::Account>,
) -> Result<(), String> {
    let Some(account) = account else {
        return Ok(());
    };
    let ok = match kind {
        UpsertKind::NoChange => account.allows("catalog") || account.allows("prices"),
        UpsertKind::PriceOnly => account.allows("prices"),
        UpsertKind::CatalogOnly => account.allows("catalog"),
        UpsertKind::NewOrBoth => account.allows("catalog") && account.allows("prices"),
    };
    if ok {
        Ok(())
    } else {
        Err(DENIED.into())
    }
}

fn upsert_product_with_account(
    state: &AppState,
    norm: NormalizedProductInput,
    account: Option<&pos_core::accounts::Account>,
) -> Result<ProductStockDto, String> {
    let mut conn = state.conn()?;
    let store_id = active_store_id(&conn)?;
    let now = Utc::now().to_rfc3339();
    let tx = conn.transaction().map_err(|e| e.to_string())?;

    let existing = find_existing_product(&tx, norm.clean_id.as_deref(), &norm.barcode)?;
    let id = save_product(&tx, &store_id, &now, &norm, existing.as_ref(), account)?;
    let product = get_single_product_stock(&tx, &store_id, &id)?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(product)
}

fn save_product(
    tx: &rusqlite::Transaction<'_>,
    store_id: &str,
    now: &str,
    norm: &NormalizedProductInput,
    existing: Option<&ExistingProductRow>,
    account: Option<&pos_core::accounts::Account>,
) -> Result<String, String> {
    let kind = classify_upsert(existing, norm);
    ensure_upsert_allowed(kind, account)?;
    if let Some(row) = existing {
        if kind == UpsertKind::NoChange {
            return Ok(row.id.clone());
        }
        if kind == UpsertKind::PriceOnly {
            autofill::change_price(
                tx, store_id, now, &row.id, row.price_cents, norm.price_cents,
            )?;
            return Ok(row.id.clone());
        }
    }

    let is_new = existing.is_none();
    let product_id = norm
        .clean_id
        .clone()
        .or_else(|| existing.map(|row| row.id.clone()))
        .unwrap_or_else(|| format!("prod-{}", Uuid::new_v4()));
    let mut price_updated_at = now;
    let mut price_updated_by_store_id = store_id;
    if let Some(row) = existing {
        if !row.price_updated_at.trim().is_empty() {
            price_updated_at = &row.price_updated_at;
        }
        if !row.price_updated_by_store_id.trim().is_empty() {
            price_updated_by_store_id = &row.price_updated_by_store_id;
        }
    }
    // For combined edits the metadata write preserves the old price until
    // change_price performs the same checked update as a price-only edit.
    let initial_price = existing.map_or(norm.price_cents, |row| row.price_cents);

    let dept_id = ensure_default_department(tx, &norm.category)?;
    let is_active_int: i64 = if norm.active { 1 } else { 0 };
    let origin_type_str = norm.origin_type.map(|o| o.as_str());
    tx.execute(
        "INSERT INTO products (
            id, department_id, sku, barcode, name, label_text, size, color,
            price_cents, cost_cents, price_updated_at, price_updated_by_store_id,
            is_active, origin_type, created_at, updated_at
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?15)
         ON CONFLICT(id) DO UPDATE SET
           department_id = excluded.department_id,
           sku = excluded.sku,
           barcode = excluded.barcode,
           name = excluded.name,
           label_text = excluded.label_text,
           size = excluded.size,
           color = excluded.color,
           price_cents = excluded.price_cents,
           cost_cents = excluded.cost_cents,
           price_updated_at = excluded.price_updated_at,
           price_updated_by_store_id = excluded.price_updated_by_store_id,
           is_active = excluded.is_active,
           origin_type = excluded.origin_type,
           updated_at = excluded.updated_at",
        params![
            product_id,
            dept_id,
            norm.sku,
            norm.barcode,
            norm.name,
            norm.label_text,
            norm.size,
            norm.color,
            initial_price,
            norm.cost_cents,
            price_updated_at,
            price_updated_by_store_id,
            is_active_int,
            origin_type_str,
            now
        ],
    )
    .map_err(|e| e.to_string())?;

    if is_new {
        tx.execute(
            "INSERT OR IGNORE INTO store_inventory (store_id, product_id, quantity, min_stock, updated_at)
             VALUES (?1, ?2, 0, 0, ?3)",
            params![store_id, product_id, now],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT OR IGNORE INTO store_inventory (store_id, product_id, quantity, min_stock, updated_at)
             SELECT id, ?1, 0, 0, ?2 FROM stores",
            params![product_id, now],
        )
        .map_err(|e| e.to_string())?;
    }

    if let Some(row) = existing {
        if kind == UpsertKind::NewOrBoth {
            autofill::change_price(
                tx, store_id, now, &row.id, row.price_cents, norm.price_cents,
            )?;
            price_updated_at = now;
            price_updated_by_store_id = store_id;
        }
    }

    let payload = serde_json::json!({
        "id": product_id,
        "sku": norm.sku,
        "barcode": norm.barcode,
        "name": norm.name,
        "labelText": norm.label_text,
        "category": norm.category,
        "size": norm.size,
        "color": norm.color,
        "priceCents": norm.price_cents,
        "costCents": norm.cost_cents,
        "priceUpdatedAt": price_updated_at,
        "priceUpdatedByStoreId": price_updated_by_store_id,
        "active": norm.active,
        "originType": norm.origin_type,
    });
    enqueue_outbox(tx, store_id, "product", &product_id, "upsert", &payload)?;
    Ok(product_id)
}

pub mod autofill;

pub fn upsert_product_headless(
    state: &AppState,
    input: ProductUpsertInput,
) -> Result<ProductStockDto, String> {
    let norm = normalize_product_input(input)?;
    upsert_product_with_account(state, norm, None)
}

#[tauri::command]
pub async fn list_stores(
    state: tauri::State<'_, AppState>,
    cashier_nonce: Option<String>,
) -> Result<Vec<StoreDto>, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock =
        crate::cashier::authorize(&state, nonce, "stock_local|reports_local|restock").await?;
    let scope = if super::local_scope(&state, "reports")?.is_none()
        || super::local_scope(&state, "stock_other")?.is_none()
    {
        // Broad selectors must be refreshed before disclosing the directory.
        crate::cashier::refresh(&state).await?;
        if super::local_scope(&state, "reports")?.is_none() {
            None
        } else {
            super::local_scope(&state, "stock_other")?
        }
    } else {
        Some(active_store_id(&*state.conn()?)?)
    };
    stores_for(&state, scope)
}

#[tauri::command]
pub async fn list_product_store_inventories(
    state: tauri::State<'_, AppState>,
    product_id: String,
    cashier_nonce: Option<String>,
) -> Result<Vec<ProductStoreStockDto>, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "stock_other").await?;
    let scope = super::local_scope(&state, "stock_other")?;
    product_store_inventories_for(&state, product_id, scope)
}

#[tauri::command]
pub async fn search_products(
    state: tauri::State<'_, AppState>,
    query: String,
    limit: Option<i64>,
    cashier_nonce: Option<String>,
) -> Result<Vec<ProductStockDto>, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "products_read").await?;
    // A catalog-only reader has no stock scope. Never join its rows to inventory.
    let scope = {
        let conn = state.conn()?;
        let account = crate::cashier::current(&conn)?.ok_or(DENIED)?.account;
        if account.allows("stock_local") {
            active_store_id(&conn)?
        } else {
            String::new()
        }
    };
    query_product_stock_from_state(
        &state,
        &scope,
        &query,
        limit.unwrap_or(50).clamp(1, 500),
        true,
    )
}

#[tauri::command]
pub async fn complete_products(
    state: tauri::State<'_, AppState>,
    query: String,
    mode: String,
    limit: Option<i64>,
    cashier_nonce: Option<String>,
) -> Result<ProductCompletionResultDto, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "products_read").await?;
    let allow_stock = {
        let conn = state.conn()?;
        crate::cashier::current(&conn)?
            .ok_or(DENIED)?
            .account
            .allows("stock_local")
    };
    complete_products_with_stock_scope(&state, &query, &mode, limit, allow_stock)
}

#[tauri::command]
pub async fn complete_catalog_field(
    state: tauri::State<'_, AppState>,
    field: String,
    query: String,
    limit: Option<i64>,
    cashier_nonce: Option<String>,
) -> Result<FieldCompletionResultDto, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "products_read").await?;
    complete_catalog_field_headless(&state, field, query, limit)
}

#[tauri::command]
pub async fn get_catalog_parse_vocab(
    state: tauri::State<'_, AppState>,
    cashier_nonce: Option<String>,
) -> Result<CatalogParseVocabDto, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "products_read").await?;
    get_catalog_parse_vocab_headless(&state)
}

#[tauri::command]
pub async fn upsert_product(
    state: tauri::State<'_, AppState>,
    input: ProductUpsertInput,
    cashier_nonce: Option<String>,
) -> Result<ProductStockDto, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "catalog|prices").await?;
    let norm = normalize_product_input(input)?;
    let account = {
        let conn = state.conn()?;
        crate::cashier::current(&conn)?
            .map(|s| s.account)
            .ok_or(DENIED)?
    };
    upsert_product_with_account(&state, norm, Some(&account))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeneratedBarcodeDto {
    pub barcode: String,
    pub symbology: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintLabelResultDto {
    pub copies: u16,
    pub symbology: String,
    pub printer_name: String,
    pub effective_label_text: String,
    pub formatted_price: String,
}

pub fn generate_product_barcode_headless(
    state: &AppState,
    size: Option<String>,
) -> Result<GeneratedBarcodeDto, String> {
    let conn = state.conn()?;
    let mut exact = HashSet::new();
    let mut normalized = HashSet::new();
    let mut stmt = conn
        .prepare("SELECT barcode FROM products")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    for row in rows {
        let raw = row.map_err(|e| e.to_string())?;
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            exact.insert(trimmed.to_string());
            let key = normalize_barcode_key(trimmed);
            if !key.is_empty() {
                normalized.insert(key);
            }
        }
    }
    let barcode = generate_next_upce(size.as_deref(), |upce, key| {
        let upce_norm = normalize_barcode_key(upce);
        let key_norm = normalize_barcode_key(key);
        Ok(exact.contains(upce)
            || exact.contains(key)
            || normalized.contains(&upce_norm)
            || normalized.contains(&key_norm))
    })
    .map_err(|e| e.to_string())?;
    Ok(GeneratedBarcodeDto {
        barcode,
        symbology: "upc_e".to_string(),
    })
}

pub fn print_product_label_headless(
    state: &AppState,
    product_id: String,
    copies: u16,
) -> Result<PrintLabelResultDto, String> {
    if !(1..=100).contains(&copies) {
        return Err("La cantidad de etiquetas debe ser entre 1 y 100.".to_string());
    }
    let (data, cfg) = {
        let conn = state.conn()?;
        let row: (String, String, Option<String>, Option<String>, i64) = conn
            .query_row(
                "SELECT barcode, name, label_text, size, price_cents FROM products WHERE id = ?1 LIMIT 1",
                params![product_id.trim()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "Producto no encontrado.".to_string())?;
        let cfg = load_label_printer_config(&conn)?;
        (
            LabelData {
                barcode: row.0,
                product_name: row.1,
                label_text: row.2,
                size: row.3,
                price_cents: row.4,
            },
            cfg,
        )
    };
    let symbology = match classify_symbology(&data.barcode).map_err(|e| e.to_string())? {
        LabelSymbology::UpcE => "upc_e",
        LabelSymbology::Code128 => "code128",
    };
    let bytes = render_label_epl(&data, &cfg.config, copies).map_err(|e| e.to_string())?;
    dispatch_label_bytes(&cfg, &state.mock_label_printer, &bytes)?;
    let effective = effective_label_text(
        data.label_text.as_deref(),
        &data.product_name,
        data.size.as_deref(),
    );
    Ok(PrintLabelResultDto {
        copies,
        symbology: symbology.to_string(),
        printer_name: cfg.label_printer_name,
        effective_label_text: effective,
        formatted_price: format_label_price(data.price_cents),
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductDeleteInfoDto {
    pub last_transaction_at: Option<String>,
    pub open_layaway_count: i64,
}

pub fn get_product_delete_info_headless(
    state: &AppState,
    product_id: String,
) -> Result<ProductDeleteInfoDto, String> {
    let conn = state.conn()?;
    let pid = product_id.trim();
    if pid.is_empty() {
        return Err("product_id is required".to_string());
    }
    let last_transaction_at: Option<String> = conn
        .query_row(
            "SELECT MAX(ts) FROM (
                SELECT st.sold_at AS ts
                  FROM sales_ticket_items sti
                  JOIN sales_tickets st ON st.id = sti.ticket_id
                 WHERE sti.product_id = ?1
                UNION ALL
                SELECT COALESCE(l.closed_at, l.paid_at, l.opened_at) AS ts
                  FROM layaway_items li
                  JOIN layaways l ON l.id = li.layaway_id
                 WHERE li.product_id = ?1
                UNION ALL
                SELECT lp.paid_at AS ts
                  FROM layaway_items li
                  JOIN layaway_payments lp ON lp.layaway_id = li.layaway_id
                 WHERE li.product_id = ?1
                UNION ALL
                SELECT e.created_at AS ts
                  FROM exchange_returned_items eri
                  JOIN exchanges e ON e.id = eri.exchange_id
                 WHERE eri.product_id = ?1
                UNION ALL
                SELECT im.created_at AS ts
                  FROM inventory_movements im
                 WHERE im.product_id = ?1
            )",
            params![pid],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    let open_layaway_count: i64 = conn
        .query_row(
            "SELECT COUNT(DISTINCT l.id)
               FROM layaways l
               JOIN layaway_items li ON li.layaway_id = l.id
              WHERE li.product_id = ?1
                AND l.status = 'open'",
            params![pid],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    Ok(ProductDeleteInfoDto {
        last_transaction_at,
        open_layaway_count,
    })
}

pub fn soft_delete_product_headless(
    state: &AppState,
    product_id: String,
) -> Result<(), String> {
    let pid = product_id.trim().to_string();
    if pid.is_empty() {
        return Err("product_id is required".to_string());
    }
    let mut conn = state.conn()?;
    let store_id = active_store_id(&conn)?;
    let now = Utc::now().to_rfc3339();
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let exists: Option<i64> = tx
        .query_row(
            "SELECT is_active FROM products WHERE id = ?1",
            params![pid],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if exists.is_none() {
        return Err("Producto no encontrado.".to_string());
    }
    let open_layaway_count: i64 = tx
        .query_row(
            "SELECT COUNT(DISTINCT l.id)
               FROM layaways l
               JOIN layaway_items li ON li.layaway_id = l.id
              WHERE li.product_id = ?1
                AND l.status = 'open'",
            params![pid],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if open_layaway_count > 0 {
        return Err(format!(
            "No se puede eliminar: el producto tiene {open_layaway_count} apartado(s) abierto(s)."
        ));
    }
    tx.execute(
        "UPDATE products SET is_active = 0, updated_at = ?1 WHERE id = ?2",
        params![now, pid],
    )
    .map_err(|e| e.to_string())?;
    let payload = serde_json::json!({
        "id": pid,
        "active": false,
        "updatedAt": now,
    });
    enqueue_outbox(&tx, &store_id, "product", &pid, "upsert", &payload)?;
    tx.commit().map_err(|e| e.to_string())?;
    drop(conn);
    if let Ok(mut guard) = state.search_cache.lock() {
        *guard = None;
    }
    Ok(())
}

#[tauri::command]
pub async fn get_product_delete_info(
    state: tauri::State<'_, AppState>,
    product_id: String,
    cashier_nonce: Option<String>,
) -> Result<ProductDeleteInfoDto, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "catalog").await?;
    get_product_delete_info_headless(&state, product_id)
}

#[tauri::command]
pub async fn soft_delete_product(
    state: tauri::State<'_, AppState>,
    product_id: String,
    cashier_nonce: Option<String>,
) -> Result<(), String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "catalog").await?;
    let offline = {
        let conn = state.conn()?;
        conn.query_row("SELECT offline FROM current_actor", [], |r| {
            r.get::<_, bool>(0)
        })
        .optional()
        .map_err(|e| e.to_string())?
        .unwrap_or(false)
    };
    if offline {
        return Err("Se requiere conexión para eliminar productos.".to_string());
    }
    soft_delete_product_headless(&state, product_id)
}

#[tauri::command]
pub async fn generate_product_barcode(
    state: tauri::State<'_, AppState>,
    size: Option<String>,
    cashier_nonce: Option<String>,
) -> Result<GeneratedBarcodeDto, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "catalog").await?;
    generate_product_barcode_headless(&state, size)
}

#[tauri::command]
pub async fn print_product_label(
    state: tauri::State<'_, AppState>,
    product_id: String,
    copies: u16,
    cashier_nonce: Option<String>,
) -> Result<PrintLabelResultDto, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "products_read").await?;
    print_product_label_headless(&state, product_id, copies)
}

#[cfg(test)]
mod tests {
    /// Run against disposable exports with POS_SAMPLE_DB and POS_SAMPLE_CODES.
    #[test]
    #[ignore = "requires an exported sample and a newline-delimited barcode file"]
    fn audit_sample_scans() {
        let db = std::env::var("POS_SAMPLE_DB").unwrap();
        let codes = std::fs::read_to_string(std::env::var("POS_SAMPLE_CODES").unwrap()).unwrap();
        let conn = rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let store: String = conn.query_row("SELECT store_id FROM store_inventory LIMIT 1", [], |row| row.get(0)).unwrap();
        for code in codes.lines() {
            let product = find_product_by_barcode(&conn, &store, code).unwrap();
            println!("SCAN {code} {}", product.map(|p|p.barcode).unwrap_or_default());
        }
    }

    use super::*;
    use crate::db::{ProductUpsertInput, DEFAULT_STORE_ID};
    use tempfile::tempdir;

    fn upsert_test_product(state: &AppState, barcode: &str, name: &str) -> ProductStockDto {
        upsert_product_headless(
            state,
            ProductUpsertInput {
                id: None,
                sku: Some(barcode.to_string()),
                barcode: barcode.to_string(),
                name: name.to_string(),
                category: "General".to_string(),
                size: "M".to_string(),
                color: "Negro".to_string(),
                price_cents: 10_000,
                cost_cents: 5_000,
                active: true,
                label_text: None,
                origin_type: None,
            },
        )
        .expect("upsert_product_headless")
    }

    #[test]
    fn product_store_inventories_respects_local_scope() {
        let state = AppState::open_in_memory().unwrap();
        let prod = upsert_test_product(&state, "750SCOPE01", "Playera Scope");
        let other_store = Uuid::new_v4().to_string();
        {
            let conn = state.conn().unwrap();
            let now = Utc::now().to_rfc3339();
            conn.execute(
                "INSERT INTO stores (id, code, name, role, is_active, created_at, updated_at)
                 VALUES (?1, 'SAT-SCOPE', 'Sucursal Scope', 'satellite', 1, ?2, ?2)",
                params![other_store, now],
            )
            .unwrap();
        }
        let all = product_store_inventories_for(&state, prod.id.clone(), None).unwrap();
        assert_eq!(all.len(), 2);
        let scoped =
            product_store_inventories_for(&state, prod.id, Some(DEFAULT_STORE_ID.to_string()))
                .unwrap();
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].store_id, DEFAULT_STORE_ID);
    }

    #[test]
    fn leading_zero_agnostic_barcode_lookup_and_search() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("catalog_barcode_test.sqlite3");
        let state = AppState::open(&db_path).unwrap();

        upsert_test_product(&state, "350325", "Producto 350325");
        upsert_test_product(&state, "1000407", "Producto 1000407");
        upsert_test_product(&state, "10000405", "Producto 10000405");
        upsert_test_product(&state, "AM40338", "Producto AM40338");
        upsert_test_product(&state, "00991234", "Producto 00991234");

        let conn = state.conn().unwrap();
        let p1 = find_product_by_barcode(&conn, DEFAULT_STORE_ID, "00350325")
            .unwrap()
            .expect("00350325 should find 350325");
        assert_eq!(p1.barcode, "350325");

        let p2 = find_product_by_barcode(&conn, DEFAULT_STORE_ID, "01000407")
            .unwrap()
            .expect("01000407 should find 1000407");
        assert_eq!(p2.barcode, "1000407");

        let p3 = find_product_by_barcode(&conn, DEFAULT_STORE_ID, "10000405")
            .unwrap()
            .expect("10000405 should find 10000405");
        assert_eq!(p3.barcode, "10000405");

        let p4 = find_product_by_barcode(&conn, DEFAULT_STORE_ID, "AM40338")
            .unwrap()
            .expect("AM40338 should find AM40338");
        assert_eq!(p4.barcode, "AM40338");

        let p5 = find_product_by_barcode(&conn, DEFAULT_STORE_ID, "991234")
            .unwrap()
            .expect("991234 should find 00991234");
        assert_eq!(p5.barcode, "00991234");

        // Also test reverse direction on 00350325 <-> 350325 in an isolated DB
        drop(conn);
        let dir_rev = tempdir().unwrap();
        let state_rev = AppState::open(dir_rev.path().join("catalog_rev_test.sqlite3")).unwrap();
        upsert_test_product(&state_rev, "00350325", "Producto padded 00350325");
        let conn_rev = state_rev.conn().unwrap();
        let rev = find_product_by_barcode(&conn_rev, DEFAULT_STORE_ID, "350325")
            .unwrap()
            .expect("350325 should find 00350325");
        assert_eq!(rev.barcode, "00350325");
        drop(conn_rev);

        let search_res =
            search_products_headless(&state, "00350325".to_string(), Some(10)).unwrap();
        assert_eq!(search_res.len(), 1);
        assert_eq!(search_res[0].barcode, "350325");

        // find_existing_product avoids duplicating 350325 when upserting 00350325
        let conn = state.conn().unwrap();
        let existing = find_existing_product(&conn, None, "00350325")
            .unwrap()
            .expect("find_existing_product should match 350325 for 00350325");
        assert_eq!(existing.barcode, "350325");
    }
}
