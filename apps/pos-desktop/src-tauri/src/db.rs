use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::Utc;
use pos_core::epl::LabelPrinterConfig;
use pos_core::escpos::{EscPosEncoding, PaperWidth, ReceiptConfig};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::commands::catalog::CatalogSearchCache;
use crate::hardware::{CapturingMockSink, LabelPrinterSettings, PrinterConfig};

pub const DEFAULT_STORE_ID: &str = "store-master-001";
pub const DEFAULT_STORE_NAME: &str = "Tienda Principal";
pub const DEFAULT_SUPERVISOR_PIN: &str = "1234";
pub const DEFAULT_SUPERVISOR_NAME: &str = "Supervisor";

#[derive(Clone)]
pub struct AppState {
    pub gate: Arc<tokio::sync::Mutex<()>>,
    pub db: Arc<Mutex<Connection>>,
    /// Lock order invariant: always lock `state.db` (`state.conn()?`) BEFORE `state.search_cache`.
    pub(crate) search_cache: Arc<Mutex<Option<CatalogSearchCache>>>,
    pub db_path: PathBuf,
    installation_lock: Arc<Mutex<Option<std::fs::File>>>,
    pub updater: Arc<crate::updater::UpdaterManager>,
    pub mock_printer: CapturingMockSink,
    pub mock_label_printer: CapturingMockSink,
    pub last_receipt: Arc<Mutex<Option<(String, Vec<u8>)>>>,
    pub http: reqwest::Client,
}

impl AppState {
    pub fn open(db_path: impl AsRef<Path>) -> Result<Self, String> {
        let path_buf = db_path.as_ref().to_path_buf();
        if let Some(parent) = path_buf.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        let lock = crate::commands::setup::prepare(&path_buf)?;
        let conn = Connection::open(&path_buf).map_err(|e| e.to_string())?;
        let state = Self::from_connection_with_path(conn, path_buf)?;
        *state
            .installation_lock
            .lock()
            .map_err(|_| "Installation lock mutex poisoned".to_string())? = Some(lock);
        crate::commands::setup::resume(&state)?;
        Ok(state)
    }

    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
        Self::from_connection_with_path(conn, PathBuf::new())
    }

    pub fn from_connection(conn: Connection) -> Result<Self, String> {
        Self::from_connection_with_path(conn, PathBuf::new())
    }

    pub fn from_connection_with_path(conn: Connection, db_path: PathBuf) -> Result<Self, String> {
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;\nPRAGMA foreign_keys=ON;\nPRAGMA busy_timeout=5000;",
        )
        .map_err(|e| e.to_string())?;

        pos_core::db::sqlite::apply_migrations(&conn).map_err(|e| e.to_string())?;
        seed_defaults(&conn)?;
        crate::cashier::init(&conn)?;

        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(8))
            .build()
            .map_err(|e| e.to_string())?;
        let app_data_dir = db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let updater = Arc::new(crate::updater::UpdaterManager::default_for_data_dir(
            app_data_dir,
        ));

        Ok(Self {
            db: Arc::new(Mutex::new(conn)),
            search_cache: Arc::new(Mutex::new(None)),
            gate: Arc::new(tokio::sync::Mutex::new(())),
            db_path,
            installation_lock: Arc::new(Mutex::new(None)),
            updater,
            mock_printer: CapturingMockSink::new(),
            mock_label_printer: CapturingMockSink::new(),
            last_receipt: Arc::new(Mutex::new(None)),
            http,
        })
    }

    pub fn release_for_update(&self) -> Result<(), String> {
        if !self.db_path.as_os_str().is_empty() {
            let mut guard = self.conn()?;
            let (busy, _, _): (i64, i64, i64) = guard
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .map_err(|e| e.to_string())?;
            if busy != 0 {
                return Err("db_busy".to_string());
            }
            let placeholder = Connection::open_in_memory().map_err(|e| e.to_string())?;
            *guard = placeholder;
            drop(guard);
        }
        *self
            .installation_lock
            .lock()
            .map_err(|_| "Installation lock mutex poisoned".to_string())? = None;
        Ok(())
    }

    pub fn reopen_after_failed_update(&self) -> Result<(), String> {
        if self.db_path.as_os_str().is_empty() {
            return Ok(());
        }
        let lock = crate::commands::setup::prepare(&self.db_path)?;
        let conn = Connection::open(&self.db_path).map_err(|e| e.to_string())?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;\nPRAGMA foreign_keys=ON;\nPRAGMA busy_timeout=5000;",
        )
        .map_err(|e| e.to_string())?;
        pos_core::db::sqlite::apply_migrations(&conn).map_err(|e| e.to_string())?;
        seed_defaults(&conn)?;
        crate::cashier::init(&conn)?;
        {
            let mut guard = self.conn()?;
            *guard = conn;
        }
        *self
            .search_cache
            .lock()
            .map_err(|_| "Search cache mutex poisoned".to_string())? = None;
        *self
            .installation_lock
            .lock()
            .map_err(|_| "Installation lock mutex poisoned".to_string())? = Some(lock);
        crate::commands::setup::resume(self)?;
        Ok(())
    }

    pub fn conn(&self) -> Result<std::sync::MutexGuard<'_, Connection>, String> {
        self.db
            .lock()
            .map_err(|_| "Database mutex poisoned".to_string())
    }
}

pub(crate) fn seed_defaults(conn: &Connection) -> Result<(), String> {
    let store_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM stores", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;

    let now = Utc::now().to_rfc3339();
    let (fallback_id, fallback_name, fallback_role) = if store_count == 0 {
        conn.execute(
            "INSERT INTO stores (id, code, name, role, is_active, created_at, updated_at)
             VALUES (?1, ?2, ?3, 'master', 1, ?4, ?4)",
            params![DEFAULT_STORE_ID, "MASTER-01", DEFAULT_STORE_NAME, now],
        )
        .map_err(|e| e.to_string())?;
        (
            DEFAULT_STORE_ID.to_string(),
            DEFAULT_STORE_NAME.to_string(),
            "master".to_string(),
        )
    } else {
        conn.query_row(
            "SELECT id, name, role FROM stores
             ORDER BY CASE WHEN role = 'master' THEN 0 ELSE 1 END, created_at ASC
             LIMIT 1",
            [],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .map_err(|e| e.to_string())?
    };

    set_setting_if_missing(conn, "active_store_id", &fallback_id)?;
    set_setting_if_missing(conn, "active_store_name", &fallback_name)?;
    set_setting_if_missing(conn, "store_role", &fallback_role)?;
    set_setting_if_missing(conn, "server_url", "")?;
    set_setting_if_missing(conn, "sync_token", "")?;
    set_setting_if_missing(conn, "printer_name", "MOCK")?;
    set_setting_if_missing(conn, "label_printer_name", "MOCK")?;
    set_setting_if_missing(conn, "printer_serial_port", "")?;
    set_setting_if_missing(conn, "cash_drawer_enabled", "true")?;
    set_setting_if_missing(
        conn,
        "supervisor_pin_hash",
        &hash_pin(DEFAULT_SUPERVISOR_PIN),
    )?;
    set_setting_if_missing(conn, "supervisor_name", DEFAULT_SUPERVISOR_NAME)?;
    Ok(())
}

fn decode_setting_value(raw: String) -> String {
    serde_json::from_str::<String>(&raw).unwrap_or(raw)
}

pub fn set_setting_if_missing(conn: &Connection, key: &str, value: &str) -> Result<(), String> {
    if get_setting(conn, key)?.is_none() {
        set_setting(conn, key, value)?;
    }
    Ok(())
}

pub fn set_setting(conn: &Connection, key: &str, value: &str) -> Result<(), String> {
    let now = Utc::now().to_rfc3339();
    let value_json = serde_json::to_string(value).map_err(|e| e.to_string())?;
    let store_id = if key == "active_store_id" {
        let target_exists: Option<String> = conn
            .query_row("SELECT id FROM stores WHERE id = ?1", params![value], |r| {
                r.get(0)
            })
            .optional()
            .map_err(|e| e.to_string())?;
        let resolved = match target_exists {
            Some(id) => id,
            None => active_store_id(conn)?,
        };
        conn.execute(
            "DELETE FROM app_settings WHERE key = 'active_store_id' AND store_id != ?1",
            params![resolved],
        )
        .map_err(|e| e.to_string())?;
        resolved
    } else {
        active_store_id(conn)?
    };

    conn.execute(
        "INSERT INTO app_settings (store_id, key, value_json, updated_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(store_id, key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
        params![store_id, key, value_json, now],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn get_setting(conn: &Connection, key: &str) -> Result<Option<String>, String> {
    if key == "active_store_id" {
        let raw: Option<String> = conn
            .query_row(
                "SELECT value_json FROM app_settings WHERE key = 'active_store_id' ORDER BY rowid DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        return Ok(raw.map(decode_setting_value));
    }

    if let Ok(store_id) = active_store_id(conn) {
        let scoped: Option<String> = conn
            .query_row(
                "SELECT value_json FROM app_settings WHERE store_id = ?1 AND key = ?2",
                params![store_id, key],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if let Some(raw) = scoped {
            return Ok(Some(decode_setting_value(raw)));
        }
    }

    let fallback: Option<String> = conn
        .query_row(
            "SELECT value_json FROM app_settings WHERE key = ?1 ORDER BY rowid DESC LIMIT 1",
            params![key],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    Ok(fallback.map(decode_setting_value))
}

pub fn active_store_id(conn: &Connection) -> Result<String, String> {
    if let Some(id) = get_setting(conn, "active_store_id")? {
        if !id.trim().is_empty() {
            return Ok(id);
        }
    }
    conn.query_row("SELECT id FROM stores LIMIT 1", [], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "No active store configured".to_string())
}

pub fn active_store_role(conn: &Connection) -> Result<String, String> {
    if let Some(role) = get_setting(conn, "store_role")? {
        if !role.trim().is_empty() {
            return Ok(role);
        }
    }
    let store_id = active_store_id(conn)?;
    conn.query_row(
        "SELECT role FROM stores WHERE id = ?1",
        params![store_id],
        |r| r.get(0),
    )
    .optional()
    .map_err(|e| e.to_string())?
    .ok_or_else(|| "Store role not found".to_string())
}

pub fn ensure_master(conn: &Connection) -> Result<(), String> {
    let role = active_store_role(conn)?;
    if role.eq_ignore_ascii_case("satellite") {
        return Err("Operation not allowed on satellite store: master role required".to_string());
    }
    Ok(())
}

pub fn load_printer_config(conn: &Connection) -> Result<PrinterConfig, String> {
    let printer_name = get_setting(conn, "printer_name")?.unwrap_or_else(|| "MOCK".to_string());
    let serial_port = get_setting(conn, "printer_serial_port")?.filter(|s| !s.trim().is_empty());
    let cash_drawer_enabled = get_setting(conn, "cash_drawer_enabled")?
        .map(|v| v == "true" || v == "1")
        .unwrap_or(true);
    let use_mock = printer_name.eq_ignore_ascii_case("MOCK") || printer_name.trim().is_empty();
    let mut receipt = ReceiptConfig::default();
    if get_setting(conn, "printer_paper_width")?.as_deref() == Some("mm58") {
        receipt.paper_width = PaperWidth::Mm58;
    }
    receipt.columns_override = get_setting(conn, "printer_columns_override")?
        .and_then(|value| value.parse::<usize>().ok())
        .map(|columns| columns.clamp(16, 64));
    if get_setting(conn, "printer_encoding")?.as_deref() == Some("cp1252") {
        receipt.encoding = EscPosEncoding::Cp1252;
    }
    Ok(PrinterConfig {
        printer_name,
        serial_port,
        cash_drawer_enabled,
        use_mock,
        receipt,
    })
}

pub fn load_label_printer_config(conn: &Connection) -> Result<LabelPrinterSettings, String> {
    let label_printer_name = get_setting(conn, "label_printer_name")?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "MOCK".to_string());
    let use_mock =
        label_printer_name.eq_ignore_ascii_case("MOCK") || label_printer_name.trim().is_empty();
    let defaults = LabelPrinterConfig::default();
    let parse_u16 = |key: &str, def: u16, min: u16, max: u16| -> Result<u16, String> {
        Ok(get_setting(conn, key)?
            .and_then(|v| v.trim().parse::<u16>().ok())
            .unwrap_or(def)
            .clamp(min, max))
    };
    let parse_i16 = |key: &str, def: i16, min: i16, max: i16| -> Result<i16, String> {
        Ok(get_setting(conn, key)?
            .and_then(|v| v.trim().parse::<i16>().ok())
            .unwrap_or(def)
            .clamp(min, max))
    };
    let parse_u8 = |key: &str, def: u8, min: u8, max: u8| -> Result<u8, String> {
        Ok(get_setting(conn, key)?
            .and_then(|v| v.trim().parse::<u8>().ok())
            .unwrap_or(def)
            .clamp(min, max))
    };
    let config = LabelPrinterConfig {
        width_dots: parse_u16("label_width_dots", defaults.width_dots, 200, 832)?,
        height_dots: parse_u16("label_height_dots", defaults.height_dots, 100, 800)?,
        gap_dots: parse_u16("label_gap_dots", defaults.gap_dots, 0, 100)?,
        x_offset_dots: parse_i16("label_x_offset_dots", defaults.x_offset_dots, -100, 100)?,
        y_offset_dots: parse_i16("label_y_offset_dots", defaults.y_offset_dots, -100, 100)?,
        rotation: parse_u8("label_rotation", defaults.rotation, 0, 3)?,
        darkness: parse_u8("label_darkness", defaults.darkness, 0, 15)?,
    };
    Ok(LabelPrinterSettings {
        label_printer_name,
        use_mock,
        config,
    })
}

pub fn save_label_printer_config(
    conn: &Connection,
    dto: &LabelPrinterConfigDto,
) -> Result<LabelPrinterSettings, String> {
    let clean_name = if dto.label_printer_name.trim().is_empty() {
        "MOCK"
    } else {
        dto.label_printer_name.trim()
    };
    if !(200..=832).contains(&dto.width_dots) {
        return Err(format!(
            "Ancho de etiqueta inválido ({}): debe estar entre 200 y 832 dots.",
            dto.width_dots
        ));
    }
    if !(100..=800).contains(&dto.height_dots) {
        return Err(format!(
            "Alto de etiqueta inválido ({}): debe estar entre 100 y 800 dots.",
            dto.height_dots
        ));
    }
    if !(0..=100).contains(&dto.gap_dots) {
        return Err(format!(
            "Separación de etiqueta inválida ({}): debe estar entre 0 y 100 dots.",
            dto.gap_dots
        ));
    }
    if !(-100..=100).contains(&dto.x_offset_dots) {
        return Err(format!(
            "Desplazamiento X inválido ({}): debe estar entre -100 y 100 dots.",
            dto.x_offset_dots
        ));
    }
    if !(-100..=100).contains(&dto.y_offset_dots) {
        return Err(format!(
            "Desplazamiento Y inválido ({}): debe estar entre -100 y 100 dots.",
            dto.y_offset_dots
        ));
    }
    if !(0..=3).contains(&dto.rotation) {
        return Err(format!(
            "Rotación de etiqueta inválida ({}): debe estar entre 0 y 3.",
            dto.rotation
        ));
    }
    if !(0..=15).contains(&dto.darkness) {
        return Err(format!(
            "Oscuridad de etiqueta inválida ({}): debe estar entre 0 y 15.",
            dto.darkness
        ));
    }
    let width_dots = dto.width_dots;
    let height_dots = dto.height_dots;
    let gap_dots = dto.gap_dots;
    let x_offset_dots = dto.x_offset_dots;
    let y_offset_dots = dto.y_offset_dots;
    let rotation = dto.rotation;
    let darkness = dto.darkness;

    set_setting(conn, "label_printer_name", clean_name)?;
    set_setting(conn, "label_width_dots", &width_dots.to_string())?;
    set_setting(conn, "label_height_dots", &height_dots.to_string())?;
    set_setting(conn, "label_gap_dots", &gap_dots.to_string())?;
    set_setting(conn, "label_x_offset_dots", &x_offset_dots.to_string())?;
    set_setting(conn, "label_y_offset_dots", &y_offset_dots.to_string())?;
    set_setting(conn, "label_rotation", &rotation.to_string())?;
    set_setting(conn, "label_darkness", &darkness.to_string())?;

    load_label_printer_config(conn)
}

pub fn enqueue_outbox(
    tx: &Transaction<'_>,
    store_id: &str,
    entity_type: &str,
    entity_id: &str,
    operation: &str,
    payload: &serde_json::Value,
) -> Result<String, String> {
    let auth = crate::cashier::actor_context(tx)?;
    enqueue_outbox_with_auth(
        tx,
        store_id,
        entity_type,
        entity_id,
        operation,
        payload,
        auth.as_ref(),
    )
}

pub fn enqueue_outbox_with_auth(
    tx: &Transaction<'_>,
    store_id: &str,
    entity_type: &str,
    entity_id: &str,
    operation: &str,
    payload: &serde_json::Value,
    auth: Option<&crate::cashier::ActorContext>,
) -> Result<String, String> {
    let event_id = Uuid::new_v4().to_string();
    let event_type = format!("{entity_type}.{operation}");
    let now = Utc::now().to_rfc3339();
    let actor_id = auth.and_then(|a| a.actor_id.as_deref());
    let grant_version = auth.and_then(|a| a.grant_version);
    let mut envelope = serde_json::json!({
        "storeId": store_id,
        "entityType": entity_type,
        "entityId": entity_id,
        "operation": operation,
        "payload": payload,
    });
    let origin_store = active_store_id(tx)?;
    let origin_role = if active_store_role(tx)?.eq_ignore_ascii_case("satellite") {
        pos_core::domain::inventory::StoreRole::Satellite
    } else {
        pos_core::domain::inventory::StoreRole::Master
    };
    envelope["originStoreId"] = serde_json::json!(origin_store);
    envelope["originRole"] = serde_json::json!(origin_role);
    let mut auth_json = None;
    if let (Ok(origin_store_id), Some(session)) =
        (Uuid::parse_str(&origin_store), crate::cashier::current(tx)?)
    {
        if auth.is_some_and(|a| {
            a.actor_id.as_deref() == Some(session.account.id.to_string().as_str())
                && a.grant_version == Some(session.account.version)
        }) {
            let event =
                crate::sync_worker::snapshot_event(tx, entity_type, operation, entity_id, payload)?;
            let mut typed = pos_core::sync::protocol::SyncEnvelope {
                event_id: Uuid::parse_str(&event_id).map_err(|e| e.to_string())?,
                origin_store_id,
                origin_role,
                occurred_at: now.parse().map_err(|e: chrono::ParseError| e.to_string())?,
                event,
                auth: None,
            };
            let signed = pos_core::accounts::EventAuth::sign(&session, &typed);
            auth_json = Some(serde_json::to_string(&signed).map_err(|e| e.to_string())?);
            typed.auth = Some(signed);
            envelope["v2"] = serde_json::to_value(typed).map_err(|e| e.to_string())?;
        }
    }
    // Standalone installations retain local actor evidence even without a wire UUID.
    if auth_json.is_none() {
        auth_json = actor_id.zip(grant_version).map(|(id, version)| {
            serde_json::json!({"actorId":id,"version":version,"token":""}).to_string()
        });
    }
    let payload_json = serde_json::to_string(&envelope).map_err(|e| e.to_string())?;
    tx.execute(
        "INSERT INTO sync_outbox (event_id, event_type, payload_json, created_at, actor_id, grant_version, auth_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![event_id, event_type, payload_json, now, actor_id, grant_version, auth_json],
    )
    .map_err(|e| e.to_string())?;
    Ok(event_id)
}

/// Constant-time byte comparison to prevent timing side-channels on PIN verification.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let max_len = a.len().max(b.len());
    let mut diff: u8 = (a.len() ^ b.len()) as u8;
    for i in 0..max_len {
        let ba = *a.get(i).unwrap_or(&0);
        let bb = *b.get(i).unwrap_or(&0);
        diff |= ba ^ bb;
    }
    diff == 0
}

pub fn hash_pin(pin: &str) -> String {
    // Pure-Rust SHA-256 digest with fixed domain salt for local supervisor PIN verification.
    let mut input = Vec::with_capacity(pin.len() + 16);
    input.extend_from_slice(b"pos-pin-v1:");
    input.extend_from_slice(pin.as_bytes());
    let digest = sha256_bytes(&input);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn verify_supervisor_pin_db(conn: &Connection, pin: &str) -> Result<Option<String>, String> {
    let stored_hash = get_setting(conn, "supervisor_pin_hash")?
        .unwrap_or_else(|| hash_pin(DEFAULT_SUPERVISOR_PIN));
    let candidate = hash_pin(pin.trim());
    if constant_time_eq(stored_hash.as_bytes(), candidate.as_bytes()) {
        let name = get_setting(conn, "supervisor_name")?
            .unwrap_or_else(|| DEFAULT_SUPERVISOR_NAME.to_string());
        Ok(Some(name))
    } else {
        Ok(None)
    }
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        let delta = [a, b, c, d, e, f, g, hh];
        for i in 0..8 {
            h[i] = h[i].wrapping_add(delta[i]);
        }
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub fn next_folio(
    conn: &Connection,
    prefix: &str,
    table: &str,
    col: &str,
) -> Result<String, String> {
    let sql = format!("SELECT COUNT(*) FROM {table}");
    let count: i64 = conn
        .query_row(&sql, [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    let date_part = Utc::now().format("%Y%m%d");
    let candidate = format!("{prefix}-{date_part}-{:04}", count + 1);
    let check_sql = format!("SELECT 1 FROM {table} WHERE {col} = ?1 LIMIT 1");
    let exists: Option<i64> = conn
        .query_row(&check_sql, params![candidate], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    if exists.is_some() {
        let suffix = Uuid::new_v4().to_string()[..6].to_uppercase();
        Ok(format!("{prefix}-{date_part}-{suffix}"))
    } else {
        Ok(candidate)
    }
}

pub fn ensure_default_department(tx: &Transaction<'_>, category: &str) -> Result<String, String> {
    let clean = if category.trim().is_empty() {
        "General"
    } else {
        category.trim()
    };
    let existing: Option<String> = tx
        .query_row(
            "SELECT id FROM departments WHERE LOWER(name) = LOWER(?1) LIMIT 1",
            params![clean],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let now = Utc::now().to_rfc3339();
    if let Some(id) = existing {
        tx.execute(
            "UPDATE departments SET deleted_at = NULL, updated_at = ?2 WHERE id = ?1 AND deleted_at IS NOT NULL",
            params![id, now],
        )
        .map_err(|e| e.to_string())?;
        return Ok(id);
    }
    let id = format!("dept-{}", Uuid::new_v4());
    tx.execute(
        "INSERT INTO departments (id, name, updated_at, deleted_at)
         VALUES (?1, ?2, ?3, NULL)",
        params![id, clean, now],
    )
    .map_err(|e| e.to_string())?;
    Ok(id)
}

pub fn ensure_default_cashier(
    tx: &Transaction<'_>,
    cashier_name: &str,
    store_id: &str,
) -> Result<String, String> {
    let actor = crate::cashier::current(tx)?;
    let cashier_name = actor
        .as_ref()
        .map(|s| s.account.username.as_str())
        .unwrap_or(cashier_name);
    let clean = if cashier_name.trim().is_empty() {
        "Cajero"
    } else {
        cashier_name.trim()
    };
    let existing: Option<String> = tx
        .query_row(
            "SELECT id FROM cashiers WHERE store_id = ?1 AND LOWER(display_name) = LOWER(?2) LIMIT 1",
            params![store_id, clean],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if let Some(id) = existing {
        return Ok(id);
    }
    let id = format!("cashier-{}", Uuid::new_v4());
    let slug: String = clean
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    let base_username = if slug.is_empty() {
        "cashier".to_string()
    } else {
        slug
    };
    let username_taken: bool = tx
        .query_row(
            "SELECT 1 FROM cashiers WHERE store_id = ?1 AND username = ?2 LIMIT 1",
            params![store_id, base_username],
            |_| Ok(true),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .unwrap_or(false);
    let username = if username_taken {
        format!("{base_username}-{}", &id[8..12])
    } else {
        base_username
    };
    let now = Utc::now().to_rfc3339();
    let pin_hash = hash_pin("");
    tx.execute(
        "INSERT INTO cashiers (
            id, store_id, username, display_name, pin_hash, role,
            can_authorize_no_receipt_exchange, is_active, created_at, updated_at
         )
         VALUES (?1, ?2, ?3, ?4, ?5, 'cashier', 0, 1, ?6, ?6)",
        params![id, store_id, username, clean, pin_hash, now],
    )
    .map_err(|e| e.to_string())?;
    Ok(id)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LabelPrinterConfigDto {
    pub label_printer_name: String,
    pub width_dots: u16,
    pub height_dots: u16,
    pub gap_dots: u16,
    pub x_offset_dots: i16,
    pub y_offset_dots: i16,
    pub rotation: u8,
    pub darkness: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreStatusDto {
    pub store_id: String,
    pub store_name: String,
    pub role: String,
    pub server_url: String,
    pub sync_pending_count: i64,
    pub last_sync_at: Option<String>,
    pub last_sync_error: Option<String>,
    pub printer_name: String,
    pub serial_port: Option<String>,
    pub paper_width: String,
    pub columns_override: Option<usize>,
    pub cash_drawer_enabled: bool,
    pub has_sync_token: bool,
    pub label_printer: LabelPrinterConfigDto,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncResultDto {
    pub pushed: i64,
    pub pulled: i64,
    pub last_sync_at: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductStockDto {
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
    pub stock_qty: i64,
    pub stock_known: bool,
    pub apartados_qty: i64,
    pub reserved_un_deducted_qty: i64,
    pub available_qty: i64,
    #[serde(default)]
    pub label_text: Option<String>,
    #[serde(default)]
    pub origin_type: Option<pos_core::catalog_normalize::OriginType>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductUpsertInput {
    pub id: Option<String>,
    #[serde(default)]
    pub sku: Option<String>,
    pub barcode: String,
    pub name: String,
    pub category: String,
    pub size: String,
    pub color: String,
    pub price_cents: i64,
    pub cost_cents: i64,
    pub active: bool,
    #[serde(default)]
    pub label_text: Option<String>,
    #[serde(default)]
    pub origin_type: Option<pos_core::catalog_normalize::OriginType>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreDto {
    pub id: String,
    pub code: String,
    pub name: String,
    pub role: String,
    pub is_active: bool,
}

fn legacy_store_stock_known() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductStoreStockDto {
    pub store_id: String,
    pub store_code: String,
    pub store_name: String,
    pub role: String,
    #[serde(default = "legacy_store_stock_known")]
    pub stock_known: bool,
    pub stock_qty: i64,
    pub apartados_qty: i64,
    pub reserved_un_deducted_qty: i64,
    pub available_qty: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaleItemInput {
    pub product_id: String,
    pub qty: i64,
    pub unit_price_cents: i64,
    #[serde(default)]
    pub discount_cents: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaymentInput {
    pub method: String,
    pub amount_cents: i64,
    #[serde(default)]
    pub reference: Option<String>,
    #[serde(default)]
    pub tendered_cents: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateSaleInput {
    pub items: Vec<SaleItemInput>,
    pub payments: Vec<PaymentInput>,
    pub cashier_name: String,
    pub print_receipt: Option<bool>,
    #[serde(default)]
    pub discount_auth_pin: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaleReceiptItemDto {
    pub product_id: String,
    pub product_name: String,
    pub qty: i64,
    pub unit_price_cents: i64,
    pub subtotal_cents: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaleReceiptDto {
    pub ticket_id: String,
    pub folio: String,
    pub created_at: String,
    pub total_cents: i64,
    pub payments: Vec<PaymentInput>,
    pub items: Vec<SaleReceiptItemDto>,
    pub printed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaleSummaryDto {
    pub ticket_id: String,
    pub folio: String,
    pub created_at: String,
    pub total_cents: i64,
    pub item_count: i64,
    pub is_readonly_archive: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaleDetailItemDto {
    pub product_id: String,
    pub barcode: String,
    pub name: String,
    pub qty: i64,
    pub unit_price_cents: i64,
    pub line_total_cents: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaleDetailDto {
    pub ticket_id: String,
    pub folio: String,
    pub created_at: String,
    pub cashier_name: String,
    pub total_cents: i64,
    pub is_readonly_archive: bool,
    pub items: Vec<SaleDetailItemDto>,
    pub payments: Vec<PaymentInput>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReprintDto {
    pub reprinted: bool,
    pub ticket_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DrawerOpenedDto {
    pub opened: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExchangePinVerifyDto {
    pub valid: bool,
    pub supervisor_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExchangeItemInput {
    pub product_id: String,
    pub qty: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExchangePreviewInput {
    pub original_ticket_id: Option<String>,
    pub returned_items: Vec<ExchangeItemInput>,
    pub replacement_items: Vec<ExchangeItemInput>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExchangePreviewDto {
    pub requires_pin: bool,
    pub return_credit_cents: i64,
    pub replacement_total_cents: i64,
    pub net_due_cents: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompleteExchangeInput {
    pub original_ticket_id: Option<String>,
    pub supervisor_pin: Option<String>,
    pub returned_items: Vec<ExchangeItemInput>,
    pub replacement_items: Vec<ExchangeItemInput>,
    pub extra_payments: Vec<PaymentInput>,
    pub cashier_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExchangeResultDto {
    pub exchange_id: String,
    pub folio: Option<String>,
    pub created_at: Option<String>,
    pub return_credit_cents: i64,
    pub replacement_total_cents: i64,
    pub net_due_cents: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientDto {
    pub id: String,
    pub name: String,
    pub phone: Option<String>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayawayItemDto {
    pub product_id: String,
    pub product_name: String,
    pub barcode: String,
    pub qty: i64,
    pub unit_price_cents: i64,
    pub size_snapshot: Option<String>,
    pub color_snapshot: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayawayDto {
    pub id: String,
    pub folio: String,
    pub client_id: String,
    pub client_name: String,
    pub client_phone: Option<String>,
    pub created_at: String,
    pub days_open: i64,
    pub is_overdue_60d: bool,
    pub total_cents: i64,
    pub paid_cents: i64,
    pub balance_cents: i64,
    pub status: String,
    pub closed_reason: Option<String>,
    pub closed_at: Option<String>,
    pub closed_by_name: Option<String>,
    pub closed_stock_effect: Option<String>,
    pub items: Vec<LayawayItemDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenLayawayInput {
    pub client_id: String,
    pub items: Vec<SaleItemInput>,
    pub deposit_cents: i64,
    pub payment_method: String,
    #[serde(default)]
    pub reference: Option<String>,
    pub cashier_name: String,
    #[serde(default)]
    pub payments: Option<Vec<PaymentInput>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayawayPaymentRecordDto {
    pub id: String,
    pub layaway_id: String,
    pub batch_id: Option<String>,
    pub method: String,
    pub amount_cents: i64,
    pub tendered_cents: i64,
    pub change_cents: i64,
    pub reference: Option<String>,
    pub cashier_id: Option<String>,
    pub cashier_name: Option<String>,
    pub paid_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayawayDetailDto {
    pub layaway: LayawayDto,
    pub stock_already_deducted: bool,
    pub client_record_deleted: bool,
    pub missing_items_history: bool,
    pub missing_variant_snapshots: bool,
    pub payments: Vec<LayawayPaymentRecordDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListLayawaysFilter {
    #[serde(default)]
    pub status_filter: Option<String>,
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub date_from: Option<String>,
    #[serde(default)]
    pub date_to: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordLayawayPaymentsInput {
    pub layaway_id: String,
    pub mode: String,
    pub payments: Vec<PaymentInput>,
    #[serde(default)]
    pub expected_balance_cents: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CorteSummaryDto {
    #[serde(default)]
    pub store_id: Option<String>,
    #[serde(default)]
    pub store_name: Option<String>,
    pub date: String,
    pub sales_count: i64,
    pub sales_total_cents: i64,
    pub combined_receipts_cents: i64,
    pub cash_cents: i64,
    pub card_cents: i64,
    pub transfer_cents: i64,
    pub voucher_cents: i64,
    pub layaway_deposits_cents: i64,
    pub layaway_cash_cents: i64,
    pub layaway_card_cents: i64,
    pub layaway_transfer_cents: i64,
    pub layaway_voucher_cents: i64,
    pub total_cash_cents: i64,
    pub total_card_cents: i64,
    pub total_transfer_cents: i64,
    pub total_voucher_cents: i64,
    pub exchanges_net_cents: i64,
    #[serde(default)]
    pub opening_cash_cents: i64,
    pub expected_drawer_cents: i64,
    #[serde(default)]
    pub latest_corte_closed_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CorteClosedDto {
    pub id: String,
    pub closed_at: String,
    pub counted_cash_cents: i64,
    pub expected_drawer_cents: i64,
    pub difference_cents: i64,
}
