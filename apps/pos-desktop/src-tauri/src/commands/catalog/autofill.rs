use super::*;
use pos_core::db::{price::update_price, product_siblings, SiblingDetails};
use rusqlite::Transaction;

const STALE: &str = "El catálogo cambió. Actualiza los productos y vuelve a revisar los precios.";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SiblingsDto {
    color: String,
    previous_id: Option<String>,
    next_id: Option<String>,
    same_color: Vec<ProductStockDto>,
    other_colors: Vec<ColorGroup>,
    inferred_sizes: HashMap<String, String>,
}

#[derive(Serialize)]
struct ColorGroup {
    color: String,
    products: Vec<ProductStockDto>,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct AutofillInput {
    primary: ProductUpsertInput,
    expected_price_cents: i64,
    siblings: Vec<PriceProposal>,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct PriceProposal {
    product_id: String,
    expected_name: String,
    expected_size: String,
    expected_color: String,
    expected_price_cents: i64,
    price_cents: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutofillResult {
    product: ProductStockDto,
    updated_count: usize,
}

fn details(norm: &NormalizedProductInput) -> SiblingDetails<'_> {
    SiblingDetails {
        name: &norm.name,
        category: &norm.category,
        size: &norm.size,
        color: &norm.color,
        active: norm.active,
    }
}

#[tauri::command]
pub async fn get_product_siblings(
    state: tauri::State<'_, AppState>,
    product_id: String,
    edited: Option<ProductUpsertInput>,
    cashier_nonce: Option<String>,
) -> Result<SiblingsDto, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "products_read").await?;
    let edited = edited.map(normalize_product_input).transpose()?;
    let mut conn = state.conn()?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let account = crate::cashier::current(&tx)?.ok_or(DENIED)?.account;
    let scope = if account.allows("stock_local") {
        active_store_id(&tx)?
    } else {
        String::new()
    };
    let result = preview(&tx, &scope, &product_id, edited.as_ref())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(result)
}

fn preview(
    conn: &Connection,
    scope: &str,
    product_id: &str,
    edited: Option<&NormalizedProductInput>,
) -> Result<SiblingsDto, String> {
    let family =
        product_siblings(conn, product_id, edited.map(details)).map_err(|e| e.to_string())?;
    let mut inferred_sizes = HashMap::new();
    let mut hydrate = |ids: Vec<String>| {
        ids.into_iter()
            .map(|id| {
                let product = get_single_product_stock(conn, scope, &id)?;
                if product.size.trim().is_empty() {
                    if let Some(size) = pos_core::catalog_normalize::sibling_display_size(
                        &product.name,
                        &product.size,
                    ) {
                        inferred_sizes.insert(id, size);
                    }
                }
                Ok(product)
            })
            .collect::<Result<Vec<_>, String>>()
    };
    Ok(SiblingsDto {
        color: family.color,
        previous_id: family.previous_id,
        next_id: family.next_id,
        same_color: hydrate(family.same_color)?,
        other_colors: family
            .other_colors
            .into_iter()
            .map(|(color, ids)| {
                Ok(ColorGroup {
                    color,
                    products: hydrate(ids)?,
                })
            })
            .collect::<Result<_, String>>()?,
        inferred_sizes,
    })
}

pub(super) fn change_price(
    tx: &Transaction<'_>,
    store_id: &str,
    now: &str,
    id: &str,
    old: i64,
    new: i64,
) -> Result<(), String> {
    let barcode = update_price(tx, id, old, new, store_id, now)
        .map_err(|e| e.to_string())?
        .ok_or(STALE)?;
    let payload = serde_json::json!({
        "id": id,
        "barcode": barcode,
        "priceCents": new,
        "oldPriceCents": old,
        "priceUpdatedAt": now,
        "priceUpdatedByStoreId": store_id,
    });
    enqueue_outbox(tx, store_id, "product", id, "price_update", &payload)?;
    Ok(())
}

#[tauri::command]
pub async fn apply_product_price_autofill(
    state: tauri::State<'_, AppState>,
    input: AutofillInput,
    cashier_nonce: Option<String>,
) -> Result<AutofillResult, String> {
    let nonce = cashier_nonce.as_deref().ok_or(DENIED)?;
    let _lock = crate::cashier::authorize(&state, nonce, "prices").await?;
    apply(&state, input)
}

fn apply(state: &AppState, input: AutofillInput) -> Result<AutofillResult, String> {
    let norm = normalize_product_input(input.primary)?;
    let id = norm.clean_id.as_deref().ok_or(STALE)?;
    let mut conn = state.conn()?;
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let account = crate::cashier::current(&tx)?.ok_or(DENIED)?.account;
    ensure_upsert_allowed(UpsertKind::PriceOnly, Some(&account))?;
    let existing = find_existing_product(&tx, Some(id), &norm.barcode)?.ok_or(STALE)?;
    if !existing.active
        || !norm.active
        || existing.price_cents != input.expected_price_cents
        || norm.price_cents == existing.price_cents
    {
        return Err(STALE.into());
    }
    let family = product_siblings(&tx, id, Some(details(&norm))).map_err(|e| e.to_string())?;
    let mut eligible: HashSet<_> = family
        .same_color
        .into_iter()
        .chain(family.other_colors.into_iter().flat_map(|(_, ids)| ids))
        .collect();
    let store_id = active_store_id(&tx)?;
    let now = Utc::now().to_rfc3339();
    save_product(&tx, &store_id, &now, &norm, Some(&existing), Some(&account))?;
    let mut updated_count = 0;
    for row in input.siblings {
        if !eligible.remove(&row.product_id) {
            return Err(STALE.into());
        }
        if !(1..=crate::commands::MAX_MONEY_CENTS).contains(&row.price_cents) {
            return Err("El precio propuesto debe ser positivo y estar dentro del límite.".into());
        }
        let current = find_existing_product(&tx, Some(&row.product_id), "")?.ok_or(STALE)?;
        if current.price_cents != row.expected_price_cents
            || current.name != row.expected_name
            || current.size != row.expected_size
            || current.color != row.expected_color
        {
            return Err(STALE.into());
        }
        if row.price_cents == row.expected_price_cents {
            continue;
        }
        change_price(
            &tx,
            &store_id,
            &now,
            &row.product_id,
            row.expected_price_cents,
            row.price_cents,
        )?;
        updated_count += 1;
    }
    let scope = if account.allows("stock_local") {
        &store_id
    } else {
        ""
    };
    let product = get_single_product_stock(&tx, scope, id)?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(AutofillResult {
        product,
        updated_count,
    })
}

#[cfg(test)]
mod tests;
