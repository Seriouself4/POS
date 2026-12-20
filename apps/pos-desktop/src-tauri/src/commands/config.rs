use std::path::PathBuf;

use chrono::Utc;
use pos_core::escpos::{EscPosEncoding, PaperWidth};
use pos_core::profile::SignedStoreProfile;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::Deserialize;
use uuid::Uuid;

use crate::db::{
    AppState, DEFAULT_STORE_ID, StoreStatusDto, SyncResultDto, active_store_id, active_store_role,
    get_setting, hash_pin, load_printer_config, seed_defaults, set_setting,
    verify_supervisor_pin_db,
};
use crate::sync_worker;

#[derive(Debug, Deserialize)]
pub struct StoreCredentialsSidecar {
    pub store_id: Uuid,
    #[serde(default)]
    pub store_code: String,
    #[serde(default)]
    pub master_api_url: String,
    pub bearer_token: String,
}

pub fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let cleaned: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if cleaned.is_empty() || cleaned.len() % 4 != 0 {
        return Err("Invalid base64 payload length".to_string());
    }
    let mut out = Vec::with_capacity((cleaned.len() / 4) * 3);
    for (idx, chunk) in cleaned.chunks_exact(4).enumerate() {
        let is_last = idx + 1 == cleaned.len() / 4;
        let mut vals = [0u8; 4];
        let mut pad = 0usize;
        for (i, &b) in chunk.iter().enumerate() {
            if b == b'=' {
                if !is_last || i < 2 || (i == 2 && chunk[3] != b'=') {
                    return Err("Invalid base64 padding".to_string());
                }
                pad += 1;
                vals[i] = 0;
            } else {
                vals[i] = match b {
                    b'A'..=b'Z' => b - b'A',
                    b'a'..=b'z' => b - b'a' + 26,
                    b'0'..=b'9' => b - b'0' + 52,
                    b'+' => 62,
                    b'/' => 63,
                    _ => return Err("Invalid base64 character".to_string()),
                };
            }
        }
        out.push((vals[0] << 2) | (vals[1] >> 4));
        if pad < 2 {
            out.push((vals[1] << 4) | (vals[2] >> 2));
        }
        if pad < 1 {
            out.push((vals[2] << 6) | vals[3]);
        }
    }
    Ok(out)
}

pub fn get_store_status_headless(state: &AppState) -> Result<StoreStatusDto, String> {
    let conn = state.conn()?;
    let store_id = active_store_id(&conn)?;
    let role = active_store_role(&conn)?;
    let store_name = get_setting(&conn, "active_store_name")?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            conn.query_row(
                "SELECT name FROM stores WHERE id = ?1",
                params![store_id],
                |r| r.get(0),
            )
            .unwrap_or_else(|_| "Tienda".to_string())
        });
    let server_url = get_setting(&conn, "server_url")?.unwrap_or_default();
    let sync_pending_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sync_outbox WHERE acked_at IS NULL",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    let last_sync_at = get_setting(&conn, "last_sync_at")?.filter(|s| !s.trim().is_empty());
    let last_sync_error = get_setting(&conn, "last_sync_error")?.filter(|s| !s.trim().is_empty());
    let printer = load_printer_config(&conn)?;
    let has_sync_token = get_setting(&conn, "sync_token")?.is_some_and(|s| !s.trim().is_empty());
    let products_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM products", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    let sales_tickets_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM sales_tickets", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    let is_default_empty_db =
        store_id == DEFAULT_STORE_ID && products_count == 0 && sales_tickets_count == 0;

    Ok(StoreStatusDto {
        store_id,
        store_name,
        role,
        server_url,
        sync_pending_count,
        last_sync_at,
        last_sync_error,
        printer_name: printer.printer_name,
        cash_drawer_enabled: printer.cash_drawer_enabled,
        has_sync_token,
        is_default_empty_db,
    })
}

pub fn import_store_profile_headless(
    state: &AppState,
    profile_json: String,
    verifying_key_hex: Option<String>,
) -> Result<StoreStatusDto, String> {
    let signed: SignedStoreProfile =
        serde_json::from_str(&profile_json).map_err(|e| format!("Invalid profile JSON: {e}"))?;

    if let Some(expected_hex) = verifying_key_hex.as_deref().filter(|s| !s.trim().is_empty()) {
        if !signed
            .public_key_hex
            .eq_ignore_ascii_case(expected_hex.trim())
        {
            return Err("Profile verifying key mismatch".to_string());
        }
    }

    signed
        .verify()
        .map_err(|e| format!("Invalid store profile signature: {e}"))?;

    let profile = &signed.payload;
    let role_str = format!("{:?}", profile.store_role).to_lowercase();
    let now = Utc::now().to_rfc3339();
    {
        let conn = state.conn()?;
        let existing_id: Option<String> = conn
            .query_row(
                "SELECT id FROM stores WHERE LOWER(code) = LOWER(?1) LIMIT 1",
                params![profile.store_code],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;

        let store_id_str = if let Some(id) = existing_id {
            conn.execute(
                "UPDATE stores
                 SET name = ?1, role = ?2, is_active = 1, updated_at = ?3
                 WHERE id = ?4",
                params![profile.store_name, role_str, now, id],
            )
            .map_err(|e| e.to_string())?;
            id
        } else {
            let new_id = profile.store_id.to_string();
            conn.execute(
                "INSERT INTO stores (id, code, name, role, is_active, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, 1, ?5, ?5)
                 ON CONFLICT(id) DO UPDATE SET
                   code = excluded.code,
                   name = excluded.name,
                   role = excluded.role,
                   is_active = 1,
                   updated_at = excluded.updated_at",
                params![
                    new_id,
                    profile.store_code,
                    profile.store_name,
                    role_str,
                    now
                ],
            )
            .map_err(|e| e.to_string())?;
            new_id
        };

        set_setting(&conn, "active_store_id", &store_id_str)?;
        set_setting(&conn, "active_store_name", &profile.store_name)?;
        set_setting(&conn, "store_role", &role_str)?;
        if !profile.master_api_url.trim().is_empty() {
            set_setting(&conn, "server_url", profile.master_api_url.trim())?;
        }

        let raw_printer = profile.printer_config.printer_name_or_port.trim();
        let is_com_port = raw_printer
            .get(..3)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("COM"))
            && !raw_printer[3..].is_empty()
            && raw_printer[3..].bytes().all(|b| b.is_ascii_digit());
        let (printer_name, printer_serial_port) = if is_com_port {
            (raw_printer, raw_printer)
        } else if raw_printer.is_empty() {
            ("MOCK", "")
        } else {
            (raw_printer, "")
        };

        let dk = &profile.printer_config.drawer_kick;
        let cash_drawer_enabled = !raw_printer.is_empty()
            && match dk.custom_hex.as_deref() {
                Some(hex) => !hex.trim().is_empty(),
                None => dk.t1_pulse > 0 || dk.t2_pulse > 0,
            };

        set_setting(&conn, "printer_name", printer_name)?;
        set_setting(&conn, "printer_serial_port", printer_serial_port)?;
        set_setting(
            &conn,
            "printer_paper_width",
            match profile.printer_config.paper_width {
                PaperWidth::Mm58 => "mm58",
                PaperWidth::Mm80 => "mm80",
            },
        )?;
        set_setting(
            &conn,
            "printer_columns_override",
            &profile.printer_config.columns_override
                .map(|columns| columns.clamp(16, 64).to_string())
                .unwrap_or_default(),
        )?;
        set_setting(
            &conn,
            "printer_encoding",
            match profile.printer_config.encoding {
                EscPosEncoding::Cp850 => "cp850",
                EscPosEncoding::Cp1252 => "cp1252",
            },
        )?;
        set_setting(
            &conn,
            "cash_drawer_enabled",
            if cash_drawer_enabled { "true" } else { "false" },
        )?;
    }

    get_store_status_headless(state)
}

pub fn update_printer_config_headless(
    state: &AppState,
    printer_name: String,
    serial_port: Option<String>,
    cash_drawer_enabled: bool,
) -> Result<StoreStatusDto, String> {
    {
        let conn = state.conn()?;
        let clean_name = if printer_name.trim().is_empty() {
            "MOCK"
        } else {
            printer_name.trim()
        };
        set_setting(&conn, "printer_name", clean_name)?;
        set_setting(
            &conn,
            "printer_serial_port",
            serial_port.as_deref().unwrap_or(""),
        )?;
        set_setting(
            &conn,
            "cash_drawer_enabled",
            if cash_drawer_enabled { "true" } else { "false" },
        )?;
    }
    get_store_status_headless(state)
}

pub fn import_seed_database_headless(
    state: &AppState,
    db_base64: String,
) -> Result<StoreStatusDto, String> {
    if state.db_path.as_os_str().is_empty() {
        return Err("Cannot import seed database into an in-memory database".to_string());
    }
    let bytes = decode_base64(&db_base64)?;
    if !bytes.starts_with(b"SQLite format 3\0") {
        return Err("Invalid SQLite database header".to_string());
    }

    let epoch = Utc::now().timestamp();
    let tmp_path = state
        .db_path
        .with_extension(format!("import-tmp-{}-{}", epoch, Uuid::new_v4()));
    std::fs::write(&tmp_path, &bytes).map_err(|e| format!("Failed to write temp DB: {e}"))?;

    let validation_res: Result<(), String> = (|| {
        let check_conn = Connection::open_with_flags(&tmp_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| format!("Unreadable SQLite database: {e}"))?;
        let table_count: i64 = check_conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN ('stores', 'products')",
                [],
                |r| r.get(0),
            )
            .map_err(|e| format!("Invalid SQLite schema: {e}"))?;
        if table_count < 2 {
            return Err("Seed database is missing required tables (stores, products)".to_string());
        }
        Ok(())
    })();
    if let Err(err) = validation_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    {
        let mut guard = state.conn()?;
        // Release file lock on state.db_path before replacing files on disk.
        *guard = Connection::open_in_memory().map_err(|e| e.to_string())?;

        for suffix in ["-wal", "-shm"] {
            let sidecar = PathBuf::from(format!("{}{}", state.db_path.display(), suffix));
            if sidecar.exists() {
                let _ = std::fs::remove_file(&sidecar);
            }
        }

        if state.db_path.exists() {
            let bak_path = PathBuf::from(format!("{}.bak-{}", state.db_path.display(), epoch));
            if let Err(err) = std::fs::rename(&state.db_path, &bak_path) {
                let _ = std::fs::remove_file(&tmp_path);
                if let Ok(reopened) = Connection::open(&state.db_path) {
                    *guard = reopened;
                }
                return Err(format!("Failed to backup existing database: {err}"));
            }
        }

        if let Err(err) = std::fs::rename(&tmp_path, &state.db_path) {
            std::fs::copy(&tmp_path, &state.db_path)
                .map_err(|copy_err| format!("Failed to place imported database: {err}; {copy_err}"))?;
            let _ = std::fs::remove_file(&tmp_path);
        }

        let new_conn = Connection::open(&state.db_path).map_err(|e| e.to_string())?;
        new_conn
            .execute_batch(
                "PRAGMA journal_mode=WAL;\nPRAGMA foreign_keys=ON;\nPRAGMA busy_timeout=5000;",
            )
            .map_err(|e| e.to_string())?;
        pos_core::db::sqlite::apply_migrations(&new_conn).map_err(|e| e.to_string())?;
        seed_defaults(&new_conn)?;
        *guard = new_conn;
    }

    get_store_status_headless(state)
}

pub fn import_store_credentials_headless(
    state: &AppState,
    credentials_json: String,
) -> Result<StoreStatusDto, String> {
    let creds: StoreCredentialsSidecar = serde_json::from_str(&credentials_json)
        .map_err(|e| format!("Invalid store credentials JSON: {e}"))?;
    let token = creds.bearer_token.trim();
    if token.is_empty() {
        return Err("Credentials bearer_token cannot be empty".to_string());
    }

    {
        let conn = state.conn()?;
        let active_id = active_store_id(&conn)?;
        let active_code: String = conn
            .query_row(
                "SELECT code FROM stores WHERE id = ?1",
                params![active_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .unwrap_or_default();

        let id_matches = active_id == creds.store_id.to_string();
        let code_matches = !creds.store_code.trim().is_empty()
            && active_code.eq_ignore_ascii_case(creds.store_code.trim());
        if !id_matches && !code_matches {
            return Err(format!(
                "Store credentials mismatch: expected active store {} ({}), got {} ({})",
                active_id, active_code, creds.store_id, creds.store_code
            ));
        }

        if !creds.master_api_url.trim().is_empty() {
            set_setting(&conn, "server_url", creds.master_api_url.trim())?;
        }
        set_setting(&conn, "sync_token", token)?;
    }

    get_store_status_headless(state)
}

pub fn update_sync_config_headless(
    state: &AppState,
    server_url: String,
    sync_token: Option<String>,
) -> Result<StoreStatusDto, String> {
    {
        let conn = state.conn()?;
        set_setting(&conn, "server_url", server_url.trim())?;
        if let Some(token) = sync_token.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            set_setting(&conn, "sync_token", token)?;
        }
    }
    get_store_status_headless(state)
}

pub fn update_supervisor_pin_headless(
    state: &AppState,
    current_pin: String,
    new_pin: String,
    supervisor_name: Option<String>,
) -> Result<StoreStatusDto, String> {
    {
        let conn = state.conn()?;
        if verify_supervisor_pin_db(&conn, &current_pin)?.is_none() {
            return Err("PIN de supervisor actual incorrecto".to_string());
        }
        let clean_new = new_pin.trim();
        if clean_new.len() < 4 {
            return Err("El nuevo PIN debe tener al menos 4 caracteres".to_string());
        }
        set_setting(&conn, "supervisor_pin_hash", &hash_pin(clean_new))?;
        if let Some(name) = supervisor_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            set_setting(&conn, "supervisor_name", name)?;
        }
    }
    get_store_status_headless(state)
}

pub async fn trigger_sync_headless(state: &AppState) -> Result<SyncResultDto, String> {
    sync_worker::sync_once(state).await
}

#[tauri::command]
pub async fn get_store_status(
    state: tauri::State<'_, AppState>,
    cashier_nonce: Option<String>,
) -> Result<StoreStatusDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "").await?;
    get_store_status_headless(&state)
}

#[tauri::command]
pub async fn import_store_profile(
    state: tauri::State<'_, AppState>,
    profile_json: String,
    verifying_key_hex: Option<String>,
    cashier_nonce: Option<String>,
) -> Result<StoreStatusDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "configuration").await?;
    import_store_profile_headless(&state, profile_json, verifying_key_hex)
}

#[tauri::command]
pub async fn trigger_sync(
    state: tauri::State<'_, AppState>,
    cashier_nonce: Option<String>,
) -> Result<SyncResultDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "").await?;
    drop(_lock);
    trigger_sync_headless(&state).await
}

#[tauri::command]
pub async fn update_printer_config(
    state: tauri::State<'_, AppState>,
    printer_name: String,
    serial_port: Option<String>,
    cash_drawer_enabled: bool,
    cashier_nonce: Option<String>,
) -> Result<StoreStatusDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "configuration").await?;
    update_printer_config_headless(&state, printer_name, serial_port, cash_drawer_enabled)
}

#[tauri::command]
pub async fn import_seed_database(
    state: tauri::State<'_, AppState>,
    db_base64: String,
    cashier_nonce: Option<String>,
) -> Result<StoreStatusDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "configuration").await?;
    import_seed_database_headless(&state, db_base64)
}

#[tauri::command]
pub async fn import_store_credentials(
    state: tauri::State<'_, AppState>,
    credentials_json: String,
    cashier_nonce: Option<String>,
) -> Result<StoreStatusDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "configuration").await?;
    import_store_credentials_headless(&state, credentials_json)
}

#[tauri::command]
pub async fn update_sync_config(
    state: tauri::State<'_, AppState>,
    server_url: String,
    sync_token: Option<String>,
    cashier_nonce: Option<String>,
) -> Result<StoreStatusDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "configuration").await?;
    update_sync_config_headless(&state, server_url, sync_token)
}

#[tauri::command]
pub async fn update_supervisor_pin(
    state: tauri::State<'_, AppState>,
    current_pin: String,
    new_pin: String,
    supervisor_name: Option<String>,
    cashier_nonce: Option<String>,
) -> Result<StoreStatusDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "configuration").await?;
    update_supervisor_pin_headless(&state, current_pin, new_pin, supervisor_name)
}
