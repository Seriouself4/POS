pub mod cashier;
pub mod commands;
pub mod completion;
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
                    if let Ok(json) = std::fs::read_to_string(trimmed) {
                        if let Err(err) = commands::setup::stage_profile(&state, json, None, true) {
                            eprintln!("Perfil automático omitido: {err}");
                        }
                    }
                }
            }
            sync_worker::spawn_sync_worker(state.clone(), Some(app.handle().clone()));
            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            cashier::cashier_review_candidates,
            cashier::cashier_review,
            cashier::cashier_status,
            cashier::cashier_login,
            cashier::cashier_logout,
            cashier::cashier_bootstrap,
            cashier::cashier_save,
            cashier::cashier_list,
            cashier::cashier_list_conflicts,
            cashier::cashier_resolve_conflict,
            commands::setup::inspect_setup_state,
            commands::setup::install_verified_package,
            commands::setup::finish_setup,
            commands::setup::pairing::enrollment_session,
            commands::setup::pairing::preview_enrollment,
            commands::setup::pairing::confirm_enrollment,
            commands::setup::recover_connection,
            commands::config::get_store_status,
            commands::config::import_store_profile,

            commands::config::import_store_credentials,
            commands::config::update_sync_config,
            commands::config::update_supervisor_pin,
            commands::config::trigger_sync,
            commands::config::update_printer_config,
            commands::config::local_printers,
            commands::config::test_receipt_printer,
            commands::config::update_label_printer_config,
            commands::config::print_label_calibration_test,
            commands::catalog::list_stores,
            commands::catalog::list_product_store_inventories,
            commands::catalog::search_products,
            commands::catalog::complete_products,
            commands::catalog::complete_catalog_field,
            commands::catalog::get_catalog_parse_vocab,
            commands::catalog::upsert_product,
            commands::catalog::get_product_delete_info,
            commands::catalog::soft_delete_product,
            commands::catalog::generate_product_barcode,
            commands::catalog::print_product_label,
            commands::inventory::list_inventory,
            commands::inventory::get_inventory_filter_options,
            commands::inventory::get_inventory_summary,
            commands::inventory::export_inventory_summary_csv,
            commands::inventory::adjust_inventory,
            commands::inventory::quick_add_zero_stock,
            commands::sales::verify_discount_pin,
            commands::sales::create_sale,
            commands::sales::list_sales_history,
            commands::sales::get_sale_detail,
            commands::sales::reprint_last_receipt,
            commands::exchanges::verify_exchange_pin,
            commands::exchanges::preview_exchange,
            commands::exchanges::complete_exchange,
            commands::layaways::list_clients,
            commands::layaways::complete_clients,
            commands::layaways::create_client,
            commands::layaways::list_active_layaways,
            commands::layaways::list_layaways,
            commands::layaways::get_layaway_detail,
            commands::layaways::get_overdue_60d_layaways,
            commands::layaways::open_layaway,
            commands::layaways::record_layaway_payments,
            commands::layaways::record_layaway_payment,
            commands::layaways::cancel_layaway,
            commands::layaways::return_expired_layaway,
            commands::corte::get_corte_summary,
            commands::corte::close_corte,
            commands::corte::record_next_shift_float,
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
