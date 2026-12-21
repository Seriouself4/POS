pub mod catalog;
pub mod config;
pub mod corte;
pub mod exchanges;
pub mod inventory;
pub mod layaways;
pub mod reports;
pub mod sales;
pub mod setup;

use crate::db::{active_store_id, AppState};

pub const MAX_MONEY_CENTS: i64 = 999_999_999;
pub const MAX_QTY: i64 = 100_000;
pub const MAX_DELTA: i64 = 100_000;

pub fn validate_money_range(cents: i64, label: &str) -> Result<i64, String> {
    if !(0..=MAX_MONEY_CENTS).contains(&cents) {
        return Err(format!(
            "{label} debe estar entre 0 y {MAX_MONEY_CENTS} centavos."
        ));
    }
    Ok(cents)
}

pub fn validate_qty(qty: i64, label: &str) -> Result<i64, String> {
    if !(1..=MAX_QTY).contains(&qty) {
        return Err(format!("{label} debe estar entre 1 y {MAX_QTY}."));
    }
    Ok(qty)
}

pub fn validate_delta(delta: i64, label: &str) -> Result<i64, String> {
    if delta == 0 || delta < -MAX_DELTA || delta > MAX_DELTA {
        return Err(format!(
            "{label} debe ser distinto de 0 y estar entre -{MAX_DELTA} y {MAX_DELTA}."
        ));
    }
    Ok(delta)
}

fn account(state: &AppState) -> Result<pos_core::accounts::Account, String> {
    crate::cashier::current(&*state.conn()?)?
        .map(|s| s.account)
        .ok_or_else(|| "Sesión vencida".into())
}

fn local_scope(state: &AppState, broad: &str) -> Result<Option<String>, String> {
    let conn = state.conn()?;
    let user = crate::cashier::current(&conn)?.ok_or("Sesión vencida")?;
    let offline: bool = conn
        .query_row("SELECT offline FROM current_actor", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if !offline && user.account.allows(broad) {
        Ok(None)
    } else {
        active_store_id(&conn).map(Some)
    }
}

fn check_stock(state: &AppState, target: Option<&str>) -> Result<(), String> {
    let target = target.map(str::trim).filter(|id| !id.is_empty());
    if let (Some(local), Some(id)) = (local_scope(state, "stock_other")?, target) {
        if id != local {
            return Err("Sin acceso a otra tienda".into());
        }
    }
    Ok(())
}
