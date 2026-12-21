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
