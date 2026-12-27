use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::catalog_normalize::OriginType;
use crate::fabric_color::{classify_fabric_color, normalize_color};
use crate::reports::split_legacy_name_and_size;
use crate::search::{matches_inventory_item_search, InventorySearchFields, ParsedQuery};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InventoryGroupBy {
    #[default]
    ColorTela,
    Color,
    Estilo,
    ColorSize,
    EstiloColorSize,
    SkuDetail,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StockFilter {
    #[default]
    All,
    InStock,
    ZeroStock,
    LowStock,
    WithLayaways,
    #[serde(rename = "no_sales_60d")]
    NoSales60Days,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InventorySummaryQuery {
    pub store_id: Option<String>,
    #[serde(default)]
    pub group_by: InventoryGroupBy,
    pub color_tela: Option<String>,
    pub color: Option<String>,
    pub estilo: Option<String>,
    pub size: Option<String>,
    pub category: Option<String>,
    #[serde(default)]
    pub stock_filter: StockFilter,
    pub search: Option<String>,
    #[serde(default)]
    pub origin_filter: Option<OriginType>,
    #[serde(default)]
    pub all_stores: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchInventoryCellDto {
    pub store_id: String,
    pub store_code: String,
    pub store_name: String,
    #[serde(default)]
    pub stock_missing: bool,
    #[serde(default)]
    pub stock_partial: bool,
    pub stock_qty: i64,
    pub apartados_qty: i64,
    pub available_qty: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InventoryItem {
    pub product_id: String,
    pub sku: Option<String>,
    pub barcode: String,
    #[serde(default)]
    pub legacy_barcodes: Vec<String>,
    pub name: String,
    pub estilo: String,
    pub category: String,
    pub color: String,
    pub color_tela: String,
    pub size: String,
    #[serde(default)]
    pub stock_missing: bool,
    #[serde(default)]
    pub stock_partial: bool,
    pub stock_qty: i64,
    pub apartados_qty: i64,
    pub reserved_un_deducted_qty: i64,
    pub available_qty: i64,
    pub min_stock: i64,
    pub store_id: String,
    pub store_name: String,
    #[serde(default)]
    pub store_code: String,
    #[serde(default)]
    pub origin_type: OriginType,
    #[serde(default)]
    pub last_sold_at: Option<String>,
    #[serde(default)]
    pub days_since_last_sale: Option<i64>,
    #[serde(default)]
    pub branch_stocks: Vec<BranchInventoryCellDto>,
    #[serde(default)]
    pub has_transfer_gap: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InventoryTotals {
    pub sku_count: usize,
    #[serde(default)]
    pub stock_missing: bool,
    #[serde(default)]
    pub stock_partial: bool,
    pub stock_qty: i64,
    pub apartados_qty: i64,
    pub reserved_un_deducted_qty: i64,
    pub available_qty: i64,
}
impl InventoryTotals {
    fn add(&mut self, item: &InventoryItem) {
        self.sku_count += 1;
        if self.sku_count == 1 {
            self.stock_missing = item.stock_missing;
        }
        self.stock_partial |= item.stock_partial || self.stock_missing != item.stock_missing;
        self.stock_missing &= item.stock_missing;
        self.stock_qty += item.stock_qty;
        self.apartados_qty += item.apartados_qty;
        self.reserved_un_deducted_qty += item.reserved_un_deducted_qty;
        self.available_qty += item.available_qty;
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InventoryGroup {
    pub label: String,
    pub totals: InventoryTotals,
    pub items: Vec<InventoryItem>,
    #[serde(default)]
    pub branch_stocks: Vec<BranchInventoryCellDto>,
    #[serde(default)]
    pub has_transfer_gap: bool,
    #[serde(default)]
    pub origin_type: Option<OriginType>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InventorySummaryResponse {
    pub store_id: String,
    pub store_name: String,
    pub offline_fallback: bool,
    pub group_by: InventoryGroupBy,
    pub totals: InventoryTotals,
    pub rows: Vec<InventoryGroup>,
}

fn normalize_opt_filter(filter: &Option<String>) -> Option<String> {
    filter
        .as_ref()
        .map(|f| normalize_color(f))
        .filter(|f| !f.is_empty())
}

fn matches_norm_filter(value: &str, norm_filter: Option<&str>) -> bool {
    norm_filter.is_none_or(|f| normalize_color(value) == f)
}

fn compute_transfer_gap(cells: &[BranchInventoryCellDto]) -> bool {
    if cells.len() < 2 {
        return false;
    }
    let known = cells.iter().filter(|cell| !cell.stock_missing && !cell.stock_partial);
    known.clone().any(|cell| cell.available_qty == 0)
        && known.into_iter().any(|cell| cell.available_qty >= 4)
}

fn origin_label(origin: OriginType) -> &'static str {
    match origin {
        OriginType::Manufactured => "Propio / Taller",
        OriginType::Resale => "Reventa",
        OriginType::Service => "Servicio",
    }
}

pub fn aggregate_inventory(
    mut items: Vec<InventoryItem>,
    query: &InventorySummaryQuery,
    store_id: String,
    store_name: String,
    offline_fallback: bool,
) -> InventorySummaryResponse {
    let is_all_stores = query.all_stores || query.store_id.as_deref() == Some("__all__");
    let mut groups = BTreeMap::<Vec<String>, InventoryGroup>::new();
    let mut totals = InventoryTotals::default();
    let norm_color_tela = normalize_opt_filter(&query.color_tela);
    let norm_color = normalize_opt_filter(&query.color);
    let norm_estilo = normalize_opt_filter(&query.estilo);
    let norm_size = normalize_opt_filter(&query.size);
    let norm_category = normalize_opt_filter(&query.category);
    let parsed_search = query
        .search
        .as_deref()
        .map(ParsedQuery::parse)
        .filter(|q| !q.norm_query.is_empty());

    let prepared_items: Vec<InventoryItem> = if is_all_stores {
        let mut store_map = BTreeMap::<String, (String, String)>::new();
        for item in &items {
            if !item.store_id.is_empty() {
                store_map
                    .entry(item.store_id.clone())
                    .or_insert_with(|| (item.store_code.clone(), item.store_name.clone()));
            }
        }
        let mut stores: Vec<(String, String, String)> = store_map
            .into_iter()
            .map(|(id, (code, name))| (id, code, name))
            .collect();
        stores.sort_by(|a, b| {
            a.1.cmp(&b.1)
                .then_with(|| a.2.cmp(&b.2))
                .then_with(|| a.0.cmp(&b.0))
        });

        let mut merged_by_product = BTreeMap::<String, (InventoryItem, BTreeMap<String, BranchInventoryCellDto>)>::new();
        for mut item in items {
            item.available_qty = item
                .stock_qty
                .saturating_sub(item.reserved_un_deducted_qty)
                .max(0);
            let entry = merged_by_product
                .entry(item.product_id.clone())
                .or_insert_with(|| {
                    let mut base = item.clone();
                    base.store_id = "__all__".into();
                    base.store_code = "ALL".into();
                    base.store_name = store_name.clone();
                    base.stock_qty = 0;
                    base.apartados_qty = 0;
                    base.reserved_un_deducted_qty = 0;
                    base.available_qty = 0;
                    base.last_sold_at = None;
                    base.days_since_last_sale = None;
                    base.branch_stocks = Vec::new();
                    base.has_transfer_gap = false;
                    let mut cells = BTreeMap::new();
                    for (sid, scode, sname) in &stores {
                        cells.insert(
                            sid.clone(),
                            BranchInventoryCellDto {
                                store_id: sid.clone(),
                                store_code: scode.clone(),
                                store_name: sname.clone(),
                                stock_missing: true,
                                stock_partial: false,
                                stock_qty: 0,
                                apartados_qty: 0,
                                available_qty: 0,
                            },
                        );
                    }
                    (base, cells)
                });
            let (base, cells) = entry;
            base.stock_qty += item.stock_qty;
            base.apartados_qty += item.apartados_qty;
            base.reserved_un_deducted_qty += item.reserved_un_deducted_qty;
            base.available_qty += item.available_qty;
            if let Some(ref last) = item.last_sold_at {
                let replace = base
                    .last_sold_at
                    .as_deref()
                    .is_none_or(|cur| last.as_str() > cur);
                if replace {
                    base.last_sold_at = Some(last.clone());
                }
            }
            if let Some(days) = item.days_since_last_sale {
                base.days_since_last_sale = Some(
                    base.days_since_last_sale
                        .map_or(days, |cur| cur.min(days)),
                );
            }
            if let Some(cell) = cells.get_mut(&item.store_id) {
                cell.stock_missing = item.stock_missing;
                cell.stock_qty += item.stock_qty;
                cell.apartados_qty += item.apartados_qty;
                cell.available_qty += item.available_qty;
            }
        }
        merged_by_product
            .into_values()
            .map(|(mut base, cells)| {
                base.branch_stocks = stores
                    .iter()
                    .filter_map(|(sid, _, _)| cells.get(sid).cloned())
                    .collect();
                base.stock_missing = base.branch_stocks.iter().all(|c| c.stock_missing);
                base.stock_partial = !base.stock_missing
                    && base.branch_stocks.iter().any(|c| c.stock_missing);
                base.has_transfer_gap = compute_transfer_gap(&base.branch_stocks);
                base
            })
            .collect()
    } else {
        items.sort_by(|a, b| a.product_id.cmp(&b.product_id));
        items
            .into_iter()
            .filter(|item| item.store_id == store_id)
            .collect()
    };

    for mut item in prepared_items {
        let (base_name, size) = split_legacy_name_and_size(&item.name, Some(&item.size));
        item.size = size.unwrap_or_default();
        item.estilo = if item.estilo.trim().is_empty() {
            base_name
        } else {
            item.estilo.trim().into()
        };
        item.color_tela = classify_fabric_color(Some(&item.color)).color_tela;
        item.color = item.color.split_whitespace().collect::<Vec<_>>().join(" ");
        if item.color.is_empty() {
            item.color = "Sin color".into();
        }
        if !is_all_stores {
            item.available_qty = item
                .stock_qty
                .saturating_sub(item.reserved_un_deducted_qty)
                .max(0);
        }
        if let Some(origin_filter) = query.origin_filter {
            if item.origin_type != origin_filter {
                continue;
            }
        }
        let stock_matches = match query.stock_filter {
            StockFilter::All => true,
            StockFilter::InStock => item.stock_qty > 0,
            StockFilter::ZeroStock => !item.stock_missing && !item.stock_partial && item.stock_qty <= 0,
            StockFilter::LowStock => !item.stock_missing && !item.stock_partial && item.stock_qty <= item.min_stock,
            StockFilter::WithLayaways => item.apartados_qty > 0,
            StockFilter::NoSales60Days => item.days_since_last_sale.is_none_or(|d| d >= 60),
        };
        if !stock_matches
            || !matches_norm_filter(&item.color_tela, norm_color_tela.as_deref())
            || !matches_norm_filter(&item.color, norm_color.as_deref())
            || !matches_norm_filter(&item.estilo, norm_estilo.as_deref())
            || !matches_norm_filter(&item.size, norm_size.as_deref())
            || (!matches_norm_filter(&item.category, norm_category.as_deref())
                && !matches_norm_filter(
                    item.category.split(" > ").next().unwrap_or_default(),
                    norm_category.as_deref(),
                ))
        {
            continue;
        }
        if let Some(ref parsed_q) = parsed_search {
            if !matches_inventory_item_search(
                InventorySearchFields {
                    barcode: &item.barcode,
                    sku: item.sku.as_deref().unwrap_or(""),
                    name: &item.name,
                    estilo: &item.estilo,
                    category: &item.category,
                    color: &item.color,
                    color_tela: &item.color_tela,
                    size: &item.size,
                    legacy_barcodes: &item.legacy_barcodes,
                },
                parsed_q,
            ) {
                continue;
            }
        }
        let fields = match query.group_by {
            InventoryGroupBy::ColorTela => vec![item.color_tela.clone()],
            InventoryGroupBy::Color => vec![item.color.clone()],
            InventoryGroupBy::Estilo => vec![item.estilo.clone()],
            InventoryGroupBy::ColorSize => vec![item.color.clone(), item.size.clone()],
            InventoryGroupBy::EstiloColorSize => {
                vec![item.estilo.clone(), item.color.clone(), item.size.clone()]
            }
            InventoryGroupBy::SkuDetail => vec![
                item.sku.clone().unwrap_or_else(|| item.barcode.clone()),
                item.product_id.clone(),
            ],
        };
        let label = if query.group_by == InventoryGroupBy::SkuDetail {
            fields[0].clone()
        } else {
            fields.join(" / ")
        };
        let key = if query.group_by == InventoryGroupBy::SkuDetail {
            fields
        } else {
            fields
                .iter()
                .map(|field| field.trim().to_lowercase())
                .collect()
        };
        let group = groups.entry(key).or_insert_with(|| InventoryGroup {
            label,
            ..Default::default()
        });
        group.totals.add(&item);
        totals.add(&item);
        group.items.push(item);
    }

    let rows: Vec<InventoryGroup> = groups
        .into_values()
        .map(|mut group| {
            let first_origin = group.items.first().map(|i| i.origin_type);
            group.origin_type = first_origin.filter(|o| group.items.iter().all(|i| i.origin_type == *o));
            if is_all_stores {
                let mut agg_cells: Vec<BranchInventoryCellDto> = Vec::new();
                for item in &group.items {
                    for cell in &item.branch_stocks {
                        if let Some(existing) =
                            agg_cells.iter_mut().find(|c| c.store_id == cell.store_id)
                        {
                            existing.stock_partial |= existing.stock_missing != cell.stock_missing;
                            existing.stock_missing &= cell.stock_missing;
                            existing.stock_qty += cell.stock_qty;
                            existing.apartados_qty += cell.apartados_qty;
                            existing.available_qty += cell.available_qty;
                        } else {
                            agg_cells.push(cell.clone());
                        }
                    }
                }
                group.has_transfer_gap = compute_transfer_gap(&agg_cells);
                group.branch_stocks = agg_cells;
            }
            group
        })
        .collect();

    InventorySummaryResponse {
        store_id: if is_all_stores { "__all__".into() } else { store_id },
        store_name,
        offline_fallback,
        group_by: query.group_by,
        totals,
        rows,
    }
}

pub fn inventory_summary_to_csv(report: &InventorySummaryResponse) -> String {
    let multi_store = report.store_id == "__all__"
        || report
            .rows
            .iter()
            .any(|g| !g.branch_stocks.is_empty() || g.items.iter().any(|i| !i.branch_stocks.is_empty()));

    if multi_store {
        let store_headers: Vec<(String, String)> = report
            .rows
            .iter()
            .flat_map(|g| g.items.iter())
            .find(|i| !i.branch_stocks.is_empty())
            .map(|i| {
                i.branch_stocks
                    .iter()
                    .map(|c| (c.store_id.clone(), c.store_name.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let mut headers = vec![
            "Grupo".to_string(),
            "SKU".to_string(),
            "Código".to_string(),
            "Producto".to_string(),
            "Estilo".to_string(),
            "Categoría".to_string(),
            "Color".to_string(),
            "Talla".to_string(),
        ];
        for (_, name) in &store_headers {
            headers.push(name.clone());
        }
        headers.extend([
            "Total".to_string(),
            "Apartados".to_string(),
            "Origen".to_string(),
            "Brecha traspaso".to_string(),
        ]);
        let mut csv = headers
            .iter()
            .map(|s| format!("\"{}\"", s.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(",");
        csv.push_str("\r\n");

        for group in &report.rows {
            for item in &group.items {
                let mut fields = vec![
                    group.label.clone(),
                    item.sku.clone().unwrap_or_default(),
                    item.barcode.clone(),
                    item.name.clone(),
                    item.estilo.clone(),
                    item.category.clone(),
                    item.color.clone(),
                    item.size.clone(),
                ];
                for (sid, _) in &store_headers {
                    let avail = item
                        .branch_stocks
                        .iter()
                        .find(|c| &c.store_id == sid)
                        .filter(|c| !c.stock_missing)
                        .map(|c| c.available_qty.to_string())
                        .unwrap_or_default();
                    fields.push(avail);
                }
                fields.push(if item.stock_missing {
                    String::new()
                } else if item.stock_partial {
                    format!("{} (parcial)", item.available_qty)
                } else {
                    item.available_qty.to_string()
                });
                fields.push(item.apartados_qty.to_string());
                fields.push(origin_label(item.origin_type).to_string());
                fields.push(if item.has_transfer_gap { "Sí" } else { "No" }.to_string());
                csv.push_str(
                    &fields
                        .iter()
                        .map(|s| format!("\"{}\"", s.replace('"', "\"\"")))
                        .collect::<Vec<_>>()
                        .join(","),
                );
                csv.push_str("\r\n");
            }
        }
        return csv;
    }

    let mut csv = String::from("Sucursal,Grupo,SKU,Código,Producto,Estilo,Categoría,Color,Color tela,Talla,Existencia física,En apartados,Reservado sin deducir,Disponible,Mínimo\r\n");
    for group in &report.rows {
        for item in &group.items {
            let fields = [
                item.store_name.clone(),
                group.label.clone(),
                item.sku.clone().unwrap_or_default(),
                item.barcode.clone(),
                item.name.clone(),
                item.estilo.clone(),
                item.category.clone(),
                item.color.clone(),
                item.color_tela.clone(),
                item.size.clone(),
                if item.stock_missing { String::new() } else { item.stock_qty.to_string() },
                item.apartados_qty.to_string(),
                item.reserved_un_deducted_qty.to_string(),
                if item.stock_missing { String::new() } else { item.available_qty.to_string() },
                item.min_stock.to_string(),
            ];
            csv.push_str(
                &fields
                    .iter()
                    .map(|s| format!("\"{}\"", s.replace('"', "\"\"")))
                    .collect::<Vec<_>>()
                    .join(","),
            );
            csv.push_str("\r\n");
        }
    }
    csv
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unbounded_grouping_and_scope() {
        let items = (0..602)
            .map(|i| InventoryItem {
                product_id: i.to_string(),
                color: "STR bleach HS".into(),
                stock_qty: 3,
                apartados_qty: 2,
                reserved_un_deducted_qty: 1,
                store_id: if i == 601 { "other" } else { "local" }.into(),
                ..Default::default()
            })
            .collect();
        let report = aggregate_inventory(
            items,
            &InventorySummaryQuery::default(),
            "local".into(),
            "Local".into(),
            false,
        );
        assert_eq!(report.rows.len(), 1);
        assert_eq!(report.rows[0].label, "Stretch indigo");
        assert_eq!(report.totals.sku_count, 601);
        assert_eq!(report.totals.stock_qty, 1803);
        assert_eq!(report.totals.available_qty, 1202);
        assert_eq!(inventory_summary_to_csv(&report).lines().count(), 602);
    }

    #[test]
    fn missing_stock_is_distinct_from_negative_and_zero() {
        let items = vec![
            InventoryItem { store_id: "local".into(), product_id: "a".into(), stock_qty: -5, ..Default::default() },
            InventoryItem { store_id: "local".into(), product_id: "b".into(), stock_missing: true, ..Default::default() },
            InventoryItem { store_id: "local".into(), product_id: "c".into(), ..Default::default() },
        ];
        let report = aggregate_inventory(
            items,
            &InventorySummaryQuery {
                stock_filter: StockFilter::ZeroStock,
                ..Default::default()
            },
            "local".into(),
            "Local".into(),
            false,
        );
        assert_eq!(report.totals.sku_count, 2);
        assert_eq!(report.totals.stock_qty, -5);
        assert_eq!(report.totals.available_qty, 0);
        assert!(!compute_transfer_gap(&[
            BranchInventoryCellDto { stock_missing: true, ..Default::default() },
            BranchInventoryCellDto { available_qty: 8, ..Default::default() },
        ]));
    }

    #[test]
    fn all_stores_merge_transfer_gap_and_filters() {
        let items = vec![
            // Gap case: 0 vs 4 -> true
            InventoryItem {
                product_id: "p1".into(),
                name: "Vaquero Bleach 32".into(),
                color: "Bleach".into(),
                size: "32".into(),
                stock_qty: 0,
                apartados_qty: 1,
                store_id: "s1".into(),
                store_code: "BL".into(),
                store_name: "Blanco".into(),
                origin_type: OriginType::Manufactured,
                days_since_last_sale: Some(75),
                ..Default::default()
            },
            InventoryItem {
                product_id: "p1".into(),
                name: "Vaquero Bleach 32".into(),
                color: "Bleach".into(),
                size: "32".into(),
                stock_qty: 4,
                apartados_qty: 0,
                store_id: "s2".into(),
                store_code: "AL".into(),
                store_name: "Allende".into(),
                origin_type: OriginType::Manufactured,
                days_since_last_sale: Some(10),
                ..Default::default()
            },
            // Non-gap case: 0 vs 3 -> false
            InventoryItem {
                product_id: "p2".into(),
                name: "Camisa Negra M".into(),
                color: "Negro".into(),
                size: "M".into(),
                stock_qty: 0,
                store_id: "s1".into(),
                store_code: "BL".into(),
                store_name: "Blanco".into(),
                origin_type: OriginType::Resale,
                days_since_last_sale: Some(90),
                ..Default::default()
            },
            InventoryItem {
                product_id: "p2".into(),
                name: "Camisa Negra M".into(),
                color: "Negro".into(),
                size: "M".into(),
                stock_qty: 3,
                store_id: "s2".into(),
                store_code: "AL".into(),
                store_name: "Allende".into(),
                origin_type: OriginType::Resale,
                days_since_last_sale: Some(90),
                ..Default::default()
            },
        ];

        let report = aggregate_inventory(
            items.clone(),
            &InventorySummaryQuery {
                all_stores: true,
                group_by: InventoryGroupBy::SkuDetail,
                ..Default::default()
            },
            "__all__".into(),
            "Todas las tiendas".into(),
            false,
        );
        assert_eq!(report.rows.len(), 2);
        let p1 = report.rows.iter().find(|g| g.items[0].product_id == "p1").unwrap();
        let p2 = report.rows.iter().find(|g| g.items[0].product_id == "p2").unwrap();
        assert!(p1.has_transfer_gap);
        assert!(p1.items[0].has_transfer_gap);
        assert_eq!(p1.items[0].stock_qty, 4);
        assert_eq!(p1.items[0].days_since_last_sale, Some(10));
        assert!(!p2.has_transfer_gap);
        assert!(!p2.items[0].has_transfer_gap);

        let csv = inventory_summary_to_csv(&report);
        let header = csv.lines().next().unwrap();
        assert!(header.contains("\"Allende\""));
        assert!(header.contains("\"Blanco\""));
        assert!(header.contains("\"Origen\""));
        assert!(header.contains("\"Brecha traspaso\""));

        let layaways = aggregate_inventory(
            items.clone(),
            &InventorySummaryQuery {
                all_stores: true,
                stock_filter: StockFilter::WithLayaways,
                ..Default::default()
            },
            "__all__".into(),
            "Todas las tiendas".into(),
            false,
        );
        assert_eq!(layaways.totals.sku_count, 1);

        let stale = aggregate_inventory(
            items.clone(),
            &InventorySummaryQuery {
                all_stores: true,
                stock_filter: StockFilter::NoSales60Days,
                ..Default::default()
            },
            "__all__".into(),
            "Todas las tiendas".into(),
            false,
        );
        assert_eq!(stale.totals.sku_count, 1);

        let resale = aggregate_inventory(
            items,
            &InventorySummaryQuery {
                all_stores: true,
                origin_filter: Some(OriginType::Resale),
                ..Default::default()
            },
            "__all__".into(),
            "Todas las tiendas".into(),
            false,
        );
        assert_eq!(resale.totals.sku_count, 1);
    }
}
