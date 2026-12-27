use chrono::Utc;
use pos_core::escpos::{encode_spanish_text, EscPosEncoding, PaperWidth};
use pos_core::profile::{PrinterProfileConfig, ScannerProfileConfig, SignedStoreProfile};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use uuid::Uuid;

use crate::db::{
    active_store_id, active_store_role, get_setting, hash_pin, load_label_printer_config,
    load_printer_config, save_label_printer_config, set_setting, AppState, LabelPrinterConfigDto,
    StoreStatusDto, SyncResultDto,
};
use crate::hardware::win_spool::{enumerate_local_printers, LocalPrinterInfoDto};
use crate::hardware::{dispatch_label_bytes, PrinterConfig};
use crate::sync_worker;

const FORBIDDEN_UNSIGNED_HARDWARE_KEYS: &[&str] = &[
    "store_id",
    "store_code",
    "store_name",
    "store_role",
    "master_api_url",
    "server_url",
    "sync_token",
    "bearer_token",
    "setup_phase",
    "signature",
];

#[derive(Debug, Deserialize)]
pub struct HardwareProfile {
    #[serde(default)]
    pub profile_version: Option<u32>,
    pub printer_config: PrinterProfileConfig,
    #[serde(default)]
    pub scanner_config: Option<ScannerProfileConfig>,
    #[serde(default)]
    pub label_printer: Option<LabelPrinterConfigDto>,
}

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
    let cleaned: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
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
            "SELECT COUNT(*) FROM sync_outbox WHERE acked_at IS NULL AND event_id NOT IN (SELECT event_id FROM cashier_conflicts)",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    let last_sync_at = get_setting(&conn, "last_sync_at")?.filter(|s| !s.trim().is_empty());
    let last_sync_error = get_setting(&conn, "last_sync_error")?.filter(|s| !s.trim().is_empty());
    let printer = load_printer_config(&conn)?;
    let label = load_label_printer_config(&conn)?;
    let has_sync_token = get_setting(&conn, "sync_token")?.is_some_and(|s| !s.trim().is_empty());

    let restricted = crate::cashier::current(&conn)?.is_some_and(|s| !s.account.is_admin())
        || conn
            .query_row(
                "SELECT COALESCE(MAX(offline),0) FROM current_actor",
                [],
                |r| r.get::<_, bool>(0),
            )
            .map_err(|e| e.to_string())?;
    let (server_url, last_sync_error) = if restricted {
        (
            String::new(),
            last_sync_error.map(|_| "No se pudo sincronizar".into()),
        )
    } else {
        (server_url, last_sync_error)
    };
    Ok(StoreStatusDto {
        store_id,
        store_name,
        role,
        server_url,
        sync_pending_count,
        last_sync_at,
        last_sync_error,
        printer_name: printer.printer_name,
        serial_port: printer.serial_port,
        paper_width: match printer.receipt.paper_width {
            PaperWidth::Mm58 => "mm58".to_string(),
            PaperWidth::Mm80 => "mm80".to_string(),
        },
        columns_override: printer.receipt.columns_override,
        cash_drawer_enabled: printer.cash_drawer_enabled,
        has_sync_token,
        label_printer: LabelPrinterConfigDto {
            label_printer_name: label.label_printer_name,
            width_dots: label.config.width_dots,
            height_dots: label.config.height_dots,
            gap_dots: label.config.gap_dots,
            x_offset_dots: label.config.x_offset_dots,
            y_offset_dots: label.config.y_offset_dots,
            rotation: label.config.rotation,
            darkness: label.config.darkness,
        },
    })
}

pub fn import_store_profile_headless(
    state: &AppState,
    profile_json: String,
    verifying_key_hex: Option<String>,
) -> Result<StoreStatusDto, String> {
    if !state.db_path.as_os_str().is_empty() {
        super::setup::stage_profile(state, profile_json, verifying_key_hex, false)?;
        return get_store_status_headless(state);
    }
    // In-memory fixtures exercise the profile mapping without a filesystem swap.
    let signed = verify_profile(&profile_json, verifying_key_hex.as_deref())?;
    let conn = state.conn()?;
    apply_profile(&conn, &signed, false)?;
    drop(conn);
    get_store_status_headless(state)
}

pub(super) fn verify_profile(
    profile_json: &str,
    verifying_key_hex: Option<&str>,
) -> Result<SignedStoreProfile, String> {
    let signed: SignedStoreProfile =
        serde_json::from_str(&profile_json).map_err(|e| format!("Invalid profile JSON: {e}"))?;

    if let Some(expected_hex) = verifying_key_hex
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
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

    Ok(signed)
}

pub(super) fn apply_profile(
    conn: &Connection,
    signed: &SignedStoreProfile,
    hardware_only: bool,
) -> Result<(), String> {
    let profile = &signed.payload;
    let role_str = format!("{:?}", profile.store_role).to_lowercase();
    let now = Utc::now().to_rfc3339();
    if !hardware_only {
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
    }
    apply_printer_profile(conn, &profile.printer_config, None)?;
    Ok(())
}

fn apply_printer_profile(
    conn: &Connection,
    printer_config: &PrinterProfileConfig,
    label_printer: Option<&LabelPrinterConfigDto>,
) -> Result<(), String> {
    if let Some(lp) = label_printer {
        let mut dto = lp.clone();
        if dto.label_printer_name.trim().is_empty() {
            if let Some(queue) = printer_config
                .label_printer_name
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            {
                dto.label_printer_name = queue.trim().to_string();
            }
        }
        save_label_printer_config(conn, &dto)?;
    } else if let Some(queue) = printer_config.label_printer_name.as_deref() {
        if !queue.trim().is_empty() {
            set_setting(conn, "label_printer_name", queue.trim())?;
        }
    }
    let raw_printer = printer_config.printer_name_or_port.trim();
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

    let dk = &printer_config.drawer_kick;
    let cash_drawer_enabled = !raw_printer.is_empty()
        && match dk.custom_hex.as_deref() {
            Some(hex) => !hex.trim().is_empty(),
            None => dk.t1_pulse > 0 || dk.t2_pulse > 0,
        };

    let columns_override_str = match printer_config.columns_override {
        Some(columns) if (16..=64).contains(&columns) => columns.to_string(),
        Some(columns) => {
            return Err(format!(
                "El ancho de columnas ({columns}) debe estar entre 16 y 64."
            ));
        }
        None => String::new(),
    };

    set_setting(conn, "printer_name", printer_name)?;
    set_setting(conn, "printer_serial_port", printer_serial_port)?;
    set_setting(
        conn,
        "printer_paper_width",
        match printer_config.paper_width {
            PaperWidth::Mm58 => "mm58",
            PaperWidth::Mm80 => "mm80",
        },
    )?;
    set_setting(conn, "printer_columns_override", &columns_override_str)?;
    set_setting(
        conn,
        "printer_encoding",
        match printer_config.encoding {
            EscPosEncoding::Cp850 => "cp850",
            EscPosEncoding::Cp1252 => "cp1252",
        },
    )?;
    set_setting(
        conn,
        "cash_drawer_enabled",
        if cash_drawer_enabled { "true" } else { "false" },
    )?;
    Ok(())
}

pub fn import_hardware_profile_headless(
    state: &AppState,
    profile_json: String,
) -> Result<StoreStatusDto, String> {
    let raw: serde_json::Value =
        serde_json::from_str(&profile_json).map_err(|e| format!("JSON de hardware inválido: {e}"))?;
    let obj = raw
        .as_object()
        .ok_or_else(|| "El perfil de hardware debe ser un objeto JSON.".to_string())?;

    if obj.contains_key("payload") || obj.contains_key("signature_hex") {
        let signed = verify_profile(&profile_json, None)?;
        let conn = state.conn()?;
        apply_profile(&conn, &signed, true)?;
    } else {
        if let Some(bad_key) = FORBIDDEN_UNSIGNED_HARDWARE_KEYS
            .iter()
            .find(|k| obj.contains_key(**k))
        {
            return Err(format!(
                "El perfil de hardware sin firma no puede incluir el campo '{bad_key}'."
            ));
        }
        let hw: HardwareProfile = serde_json::from_value(raw)
            .map_err(|e| format!("Perfil de hardware inválido: {e}"))?;
        let conn = state.conn()?;
        apply_printer_profile(&conn, &hw.printer_config, hw.label_printer.as_ref())?;
    }
    get_store_status_headless(state)
}

pub fn update_printer_config_headless(
    state: &AppState,
    printer_name: String,
    serial_port: Option<String>,
    cash_drawer_enabled: bool,
    paper_width: Option<String>,
    columns_override: Option<u16>,
) -> Result<StoreStatusDto, String> {
    let validated_paper_width = match paper_width.as_deref().map(str::trim) {
        None => None,
        Some("mm58") => Some("mm58"),
        Some("mm80") => Some("mm80"),
        Some(other) => {
            return Err(format!(
                "Ancho de papel inválido ('{other}'): usa 'mm58' o 'mm80'."
            ));
        }
    };
    if let Some(cols) = columns_override {
        if !(24..=64).contains(&cols) {
            return Err(format!(
                "El ancho de columnas ({cols}) debe estar entre 24 y 64."
            ));
        }
    }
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
        if let Some(pw) = validated_paper_width {
            set_setting(&conn, "printer_paper_width", pw)?;
        }
        set_setting(
            &conn,
            "printer_columns_override",
            &columns_override.map(|c| c.to_string()).unwrap_or_default(),
        )?;
    }
    get_store_status_headless(state)
}

pub fn build_test_receipt_bytes(cfg: &PrinterConfig) -> Vec<u8> {
    let cols = cfg.receipt.columns();
    let enc = cfg.receipt.encoding;
    let (paper_label, logo_size) = match cfg.receipt.paper_width {
        PaperWidth::Mm58 => ("58mm", "120x94"),
        PaperWidth::Mm80 => ("80mm", "168x131"),
    };
    let enc_label = match enc {
        EscPosEncoding::Cp850 => "CP850",
        EscPosEncoding::Cp1252 => "CP1252",
    };
    let ruler: String = "1234567890".chars().cycle().take(cols).collect();

    let mut buf = Vec::with_capacity(512);
    buf.extend_from_slice(&[0x1B, b'@', 0x1B, b't', enc.codepage_command_arg()]);
    let lines = [
        "POS - Prueba de ticket".to_string(),
        format!("Papel: {paper_label} | Logo: {logo_size}"),
        format!("Columnas: {cols} | {enc_label}"),
        ruler,
        "Acentos: ÁÉÍÓÚ Ñ ñ $1,234.50".to_string(),
    ];
    for line in lines {
        buf.extend_from_slice(&encode_spanish_text(&line, enc));
        buf.push(b'\n');
    }
    buf.extend_from_slice(b"\n\n\n\n");
    if cfg.receipt.cut_paper {
        buf.extend_from_slice(&[0x1D, 0x56, 0x42, 0x00]);
    }
    buf
}

pub fn update_label_printer_config_headless(
    state: &AppState,
    config: LabelPrinterConfigDto,
) -> Result<StoreStatusDto, String> {
    {
        let conn = state.conn()?;
        save_label_printer_config(&conn, &config)?;
    }
    get_store_status_headless(state)
}

pub fn print_label_calibration_test_headless(state: &AppState) -> Result<(), String> {
    let cfg = {
        let conn = state.conn()?;
        load_label_printer_config(&conn)?
    };
    let bytes = pos_core::epl::render_calibration_label(&cfg.config);
    dispatch_label_bytes(&cfg, &state.mock_label_printer, &bytes)
}

pub fn import_seed_database_headless(
    state: &AppState,
    db_base64: String,
) -> Result<StoreStatusDto, String> {
    super::setup::install(state, Some(db_base64))?;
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
        if !id_matches || (!creds.store_code.trim().is_empty() && !code_matches) {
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
        if let Some(token) = sync_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            set_setting(&conn, "sync_token", token)?;
        }
    }
    get_store_status_headless(state)
}

pub fn update_supervisor_pin_headless(
    state: &AppState,
    confirm_pin: String,
    new_pin: String,
    supervisor_name: Option<String>,
) -> Result<StoreStatusDto, String> {
    {
        let conn = state.conn()?;
        if confirm_pin.trim() != new_pin.trim() {
            return Err("Los PIN no coinciden".to_string());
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
    let _lock = crate::cashier::authorize(&state, nonce, "admin").await?;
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
    let _lock = crate::cashier::authorize(&state, nonce, "admin").await?;
    super::setup::require_complete(&state)?;
    drop(_lock);
    trigger_sync_headless(&state).await
}

#[tauri::command]
pub async fn update_printer_config(
    state: tauri::State<'_, AppState>,
    printer_name: String,
    serial_port: Option<String>,
    cash_drawer_enabled: bool,
    paper_width: Option<String>,
    columns_override: Option<u16>,
    cashier_nonce: Option<String>,
) -> Result<StoreStatusDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "printer").await?;
    update_printer_config_headless(
        &state,
        printer_name,
        serial_port,
        cash_drawer_enabled,
        paper_width,
        columns_override,
    )
}

#[tauri::command]
pub async fn import_hardware_profile(
    state: tauri::State<'_, AppState>,
    profile_json: String,
    cashier_nonce: Option<String>,
) -> Result<StoreStatusDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "printer").await?;
    super::setup::require_complete(&state)?;
    import_hardware_profile_headless(&state, profile_json)
}

#[tauri::command]
pub async fn update_label_printer_config(
    state: tauri::State<'_, AppState>,
    config: LabelPrinterConfigDto,
    cashier_nonce: Option<String>,
) -> Result<StoreStatusDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "printer").await?;
    update_label_printer_config_headless(&state, config)
}

#[tauri::command]
pub async fn print_label_calibration_test(
    state: tauri::State<'_, AppState>,
    cashier_nonce: Option<String>,
) -> Result<(), String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "printer").await?;
    print_label_calibration_test_headless(&state)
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
    let _lock = crate::cashier::authorize(&state, nonce, "admin").await?;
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
    let _lock = crate::cashier::authorize(&state, nonce, "admin").await?;
    super::setup::require_complete(&state)?;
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
    let _lock = crate::cashier::authorize(&state, nonce, "admin").await?;
    super::setup::require_complete(&state)?;
    update_sync_config_headless(&state, server_url, sync_token)
}

#[tauri::command]
pub async fn update_supervisor_pin(
    state: tauri::State<'_, AppState>,
    confirm_pin: String,
    new_pin: String,
    supervisor_name: Option<String>,
    cashier_nonce: Option<String>,
) -> Result<StoreStatusDto, String> {
    let nonce = cashier_nonce
        .as_deref()
        .ok_or("Sesión vencida o sin permiso. Inicia sesión de nuevo.")?;
    let _lock = crate::cashier::authorize(&state, nonce, "admin").await?;
    super::setup::require_complete(&state)?;
    update_supervisor_pin_headless(&state, confirm_pin, new_pin, supervisor_name)
}

#[tauri::command]
pub async fn local_printers(
    state: tauri::State<'_, AppState>,
    cashier_nonce: String,
) -> Result<Vec<LocalPrinterInfoDto>, String> {
    let _guard = crate::cashier::authorize(&state, &cashier_nonce, "printer").await?;
    super::setup::require_complete(&state)?;
    enumerate_local_printers()
}

#[tauri::command]
pub async fn test_receipt_printer(
    state: tauri::State<'_, AppState>,
    cashier_nonce: String,
) -> Result<(), String> {
    let _guard = crate::cashier::authorize(&state, &cashier_nonce, "printer").await?;
    super::setup::require_complete(&state)?;
    let cfg = load_printer_config(&*state.conn()?)?;
    if cfg.use_mock || (!cfg!(windows) && cfg.serial_port.is_none()) {
        return Err("Guarda una impresora física para realizar la prueba.".into());
    }
    let bytes = build_test_receipt_bytes(&cfg);
    crate::hardware::dispatch_bytes(&cfg, &state.mock_printer, &bytes)
}
