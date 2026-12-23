use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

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

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StockFilter {
    #[default]
    All,
    InStock,
    ZeroStock,
    LowStock,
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
    pub stock_qty: i64,
    pub apartados_qty: i64,
    pub reserved_un_deducted_qty: i64,
    pub available_qty: i64,
    pub min_stock: i64,
    pub store_id: String,
    pub store_name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InventoryTotals {
    pub sku_count: usize,
    pub stock_qty: i64,
    pub apartados_qty: i64,
    pub reserved_un_deducted_qty: i64,
    pub available_qty: i64,
}
impl InventoryTotals {
    fn add(&mut self, item: &InventoryItem) {
        self.sku_count += 1;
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

pub fn aggregate_inventory(
    mut items: Vec<InventoryItem>,
    query: &InventorySummaryQuery,
    store_id: String,
    store_name: String,
    offline_fallback: bool,
) -> InventorySummaryResponse {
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
    items.sort_by(|a, b| a.product_id.cmp(&b.product_id));
    for mut item in items {
        if item.store_id != store_id {
            continue;
        }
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
        item.available_qty = item
            .stock_qty
            .saturating_sub(item.reserved_un_deducted_qty)
            .max(0);
        let stock_matches = match query.stock_filter {
            StockFilter::All => true,
            StockFilter::InStock => item.stock_qty > 0,
            StockFilter::ZeroStock => item.stock_qty <= 0,
            StockFilter::LowStock => item.stock_qty <= item.min_stock,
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
    InventorySummaryResponse {
        store_id,
        store_name,
        offline_fallback,
        group_by: query.group_by,
        totals,
        rows: groups.into_values().collect(),
    }
}

pub fn inventory_summary_to_csv(report: &InventorySummaryResponse) -> String {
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
                item.stock_qty.to_string(),
                item.apartados_qty.to_string(),
                item.reserved_un_deducted_qty.to_string(),
                item.available_qty.to_string(),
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
}
