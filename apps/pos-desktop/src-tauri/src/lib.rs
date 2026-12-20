pub mod cashier;
pub mod commands;
pub mod db;
pub mod hardware;
pub mod sync_worker;

use std::path::PathBuf;

use db::AppState;
use tauri::Manager;

pub fn resolve_db_path_with(
    db_env: Option<&str>,
    data_dir_env: Option<&str>,
    app_data_dir: Option<PathBuf>,
) -> PathBuf {
    if let Some(db_path) = db_env.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(db_path);
    }
    if let Some(data_dir) = data_dir_env.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(data_dir).join("pos-desktop.sqlite3");
    }
    app_data_dir
        .map(|dir| dir.join("pos-desktop.sqlite3"))
        .unwrap_or_else(|| PathBuf::from("pos-desktop.sqlite3"))
}

pub fn resolve_db_path_from_env(app_data_dir: Option<PathBuf>) -> PathBuf {
    let db_env = std::env::var("POS_DESKTOP_DB_PATH").ok();
    let data_dir_env = std::env::var("POS_DESKTOP_DATA_DIR").ok();
    resolve_db_path_with(db_env.as_deref(), data_dir_env.as_deref(), app_data_dir)
}

fn default_db_path(app: &tauri::AppHandle) -> PathBuf {
    resolve_db_path_from_env(app.path().app_data_dir().ok())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let db_path = default_db_path(app.handle());
            let state = AppState::open(db_path)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
            if let Ok(profile_path) = std::env::var("POS_DESKTOP_AUTO_PROFILE") {
                let trimmed = profile_path.trim();
                if !trimmed.is_empty() && std::path::Path::new(trimmed).exists() {
                    let should_apply = state
                        .conn()
                        .ok()
                        .and_then(|conn| db::get_setting(&conn, "printer_name").ok().flatten())
                        .is_some_and(|p| p.trim().eq_ignore_ascii_case("MOCK"));
                    if should_apply {
                        if let Ok(json) = std::fs::read_to_string(trimmed) {
                            if let Err(err) =
                                commands::config::import_store_profile_headless(&state, json, None)
                            {
                                eprintln!("POS_DESKTOP_AUTO_PROFILE ignored ({trimmed}): {err}");
                            }
                        }
                    }
                }
            }
            sync_worker::spawn_sync_worker(state.clone());
            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            cashier::cashier_status, cashier::cashier_login, cashier::cashier_logout, cashier::cashier_bootstrap, cashier::cashier_save, cashier::cashier_list, cashier::cashier_list_conflicts, cashier::cashier_resolve_conflict,
            commands::config::get_store_status,
            commands::config::import_store_profile,
            commands::config::import_seed_database,
            commands::config::import_store_credentials,
            commands::config::update_sync_config,
            commands::config::update_supervisor_pin,
            commands::config::trigger_sync,
            commands::config::update_printer_config,
            commands::catalog::list_stores,
            commands::catalog::list_product_store_inventories,
            commands::catalog::search_products,
            commands::catalog::upsert_product,
            commands::inventory::list_inventory,
            commands::inventory::adjust_inventory,
            commands::inventory::quick_add_zero_stock,
            commands::sales::create_sale,
            commands::sales::list_sales_history,
            commands::sales::get_sale_detail,
            commands::sales::reprint_last_receipt,
            commands::sales::open_cash_drawer,
            commands::exchanges::verify_exchange_pin,
            commands::exchanges::preview_exchange,
            commands::exchanges::complete_exchange,
            commands::layaways::list_clients,
            commands::layaways::create_client,
            commands::layaways::list_active_layaways,
            commands::layaways::get_overdue_60d_layaways,
            commands::layaways::open_layaway,
            commands::layaways::record_layaway_payment,
            commands::layaways::cancel_layaway,
            commands::corte::get_corte_summary,
            commands::corte::close_corte,
            commands::reports::get_sales_report,
            commands::reports::get_restock_queue,
            commands::reports::reset_restock_queue,
            commands::reports::get_restock_preferences,
            commands::reports::set_restock_pinned_store,
            commands::reports::export_sales_report_csv,
        ])
        .run(tauri::generate_context!())
        .expect("error while running pos-desktop tauri application");
}
