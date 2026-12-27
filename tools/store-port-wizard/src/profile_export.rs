//! Signed `store-profile.json` export and Ed25519 round-trip verification.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::Utc;
use ed25519_dalek::SigningKey;
use pos_core::domain::inventory::StoreRole;
use pos_core::epl::LabelPrinterConfig;
use pos_core::profile::{
    generate_signing_keypair, PrinterProfileConfig, ScannerProfileConfig, SignedStoreProfile,
    StoreProfile,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::interactive_test::WizardTestConfig;
use crate::interactive_test::WizardTestReport;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileExportOptions {
    pub store_id: Option<Uuid>,
    pub store_code: String,
    pub store_name: String,
    pub store_role: StoreRole,
    pub master_api_url: String,
    pub bearer_token: Option<String>,
    pub printer_config: PrinterProfileConfig,
    pub scanner_config: ScannerProfileConfig,
}

pub const FORBIDDEN_UNSIGNED_HARDWARE_KEYS: &[&str] = &[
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
    "payload",
    "signature_hex",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnsignedLabelPrinterConfig {
    pub label_printer_name: String,
    pub width_dots: u16,
    pub height_dots: u16,
    pub gap_dots: u16,
    pub x_offset_dots: i16,
    pub y_offset_dots: i16,
    pub rotation: u8,
    pub darkness: u8,
}

impl UnsignedLabelPrinterConfig {
    pub fn from_epl(queue: String, cfg: &LabelPrinterConfig) -> Self {
        Self {
            label_printer_name: queue,
            width_dots: cfg.width_dots,
            height_dots: cfg.height_dots,
            gap_dots: cfg.gap_dots,
            x_offset_dots: cfg.x_offset_dots,
            y_offset_dots: cfg.y_offset_dots,
            rotation: cfg.rotation,
            darkness: cfg.darkness,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnsignedHardwareProfile {
    pub profile_version: u32,
    pub printer_config: PrinterProfileConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scanner_config: Option<ScannerProfileConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label_printer: Option<UnsignedLabelPrinterConfig>,
}

/// Builds an unsigned hardware-only profile matching desktop `HardwareProfile` contract.
pub fn build_hardware_profile(
    cfg: &WizardTestConfig,
    report: Option<&WizardTestReport>,
    label_printer: Option<UnsignedLabelPrinterConfig>,
) -> UnsignedHardwareProfile {
    let drawer_kick = report
        .map(|r| r.effective_drawer_kick.clone())
        .unwrap_or_else(|| cfg.receipt_config.drawer_kick.clone());
    let label_printer_name = label_printer
        .as_ref()
        .map(|l| l.label_printer_name.clone());

    UnsignedHardwareProfile {
        profile_version: 1,
        printer_config: PrinterProfileConfig {
            label_printer_name,
            printer_name_or_port: cfg.printer_name_or_port.clone(),
            paper_width: cfg.receipt_config.paper_width,
            columns_override: cfg.receipt_config.columns_override,
            encoding: cfg.receipt_config.encoding,
            drawer_kick,
            header_lines: cfg.receipt_config.header_lines.clone(),
            footer_lines: cfg.receipt_config.footer_lines.clone(),
            include_unit_price: cfg.receipt_config.include_unit_price,
            full_description: cfg.receipt_config.full_description,
        },
        scanner_config: Some(ScannerProfileConfig {
            mode: cfg.scanner_mode,
            serial_port: cfg.scanner_serial_port.clone(),
            baud_rate: cfg.scanner_baud_rate,
            suffix: "\r".to_string(),
        }),
        label_printer,
    }
}

fn assert_no_forbidden_keys(value: &serde_json::Value) -> Result<()> {
    match value {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                anyhow::ensure!(
                    !FORBIDDEN_UNSIGNED_HARDWARE_KEYS.contains(&k.as_str()),
                    "Clave prohibida en hardware-profile.json sin firma: {k}"
                );
                assert_no_forbidden_keys(v)?;
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                assert_no_forbidden_keys(item)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Validates there are no forbidden identity/sync/signature keys and writes `hardware-profile.json`.
pub fn write_hardware_profile(
    profile: &UnsignedHardwareProfile,
    out_path: &Path,
) -> Result<PathBuf> {
    let value = serde_json::to_value(profile)
        .context("failed to serialize UnsignedHardwareProfile")?;
    assert_no_forbidden_keys(&value)?;

    if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create output dir {}", parent.display()))?;
    }

    let json = serde_json::to_string_pretty(&value)
        .context("failed to format UnsignedHardwareProfile")?;
    fs::write(out_path, format!("{json}\n"))
        .with_context(|| format!("failed to write {}", out_path.display()))?;

    tracing::info!(out = %out_path.display(), "Wrote unsigned hardware-profile.json");
    Ok(out_path.to_path_buf())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreCredentialsSidecar {
    pub store_id: Uuid,
    pub store_code: String,
    pub master_api_url: String,
    pub bearer_token: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedProfileResult {
    pub signed_profile: SignedStoreProfile,
    pub profile_path: PathBuf,
    pub credentials_path: Option<PathBuf>,
    pub public_key_hex: String,
}

impl ProfileExportOptions {
    /// Converts wizard test configuration and results into export options.
    pub fn from_wizard(cfg: &WizardTestConfig, report: Option<&WizardTestReport>) -> Self {
        let drawer_kick = report
            .map(|r| r.effective_drawer_kick.clone())
            .unwrap_or_else(|| cfg.receipt_config.drawer_kick.clone());

        Self {
            store_id: None,
            store_code: cfg.store_code.clone(),
            store_name: cfg.store_name.clone(),
            store_role: cfg.store_role,
            master_api_url: cfg.master_api_url.clone(),
            bearer_token: cfg.bearer_token.clone(),
            printer_config: PrinterProfileConfig {
                label_printer_name: None,
                printer_name_or_port: cfg.printer_name_or_port.clone(),
                paper_width: cfg.receipt_config.paper_width,
                columns_override: cfg.receipt_config.columns_override,
                encoding: cfg.receipt_config.encoding,
                drawer_kick,
                header_lines: cfg.receipt_config.header_lines.clone(),
                footer_lines: cfg.receipt_config.footer_lines.clone(),
                include_unit_price: cfg.receipt_config.include_unit_price,
                full_description: cfg.receipt_config.full_description,
            },
            scanner_config: ScannerProfileConfig {
                mode: cfg.scanner_mode,
                serial_port: cfg.scanner_serial_port.clone(),
                baud_rate: cfg.scanner_baud_rate,
                suffix: "\r".to_string(),
            },
        }
    }
}

/// Constructs a versioned `StoreProfile` ready for signing.
pub fn build_store_profile(opts: ProfileExportOptions) -> StoreProfile {
    StoreProfile {
        profile_version: 1,
        store_id: opts.store_id.unwrap_or_else(Uuid::new_v4),
        store_code: opts.store_code,
        store_name: opts.store_name,
        store_role: opts.store_role,
        master_api_url: opts.master_api_url,
        printer_config: opts.printer_config,
        scanner_config: opts.scanner_config,
        issued_at: Utc::now(),
    }
}

/// Signs a `StoreProfile`, writes `store-profile.json`, and verifies round-trip decode + signature.
pub fn sign_and_write_profile(
    opts: ProfileExportOptions,
    out_path: &Path,
    signing_key: Option<&SigningKey>,
) -> Result<ExportedProfileResult> {
    let bearer_token = opts
        .bearer_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let generated_key;
    let key = match signing_key {
        Some(k) => k,
        None => {
            generated_key = generate_signing_keypair();
            &generated_key
        }
    };

    let payload = build_store_profile(opts);
    let signed = SignedStoreProfile::sign(payload, key)
        .context("failed to sign StoreProfile with Ed25519")?;

    if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create output dir {}", parent.display()))?;
    }

    let json = serde_json::to_string_pretty(&signed)
        .context("failed to serialize SignedStoreProfile")?;
    fs::write(out_path, format!("{json}\n"))
        .with_context(|| format!("failed to write {}", out_path.display()))?;

    // Round-trip read + decode + signature verification.
    let verified = load_and_verify_profile(out_path)?;

    let credentials_path = if let Some(token) = bearer_token {
        let cred_path = out_path.with_file_name("store-credentials.json");
        let sidecar = StoreCredentialsSidecar {
            store_id: verified.payload.store_id,
            store_code: verified.payload.store_code.clone(),
            master_api_url: verified.payload.master_api_url.clone(),
            bearer_token: token,
        };
        let cred_json = serde_json::to_string_pretty(&sidecar)?;
        fs::write(&cred_path, format!("{cred_json}\n"))
            .with_context(|| format!("failed to write {}", cred_path.display()))?;
        Some(cred_path)
    } else {
        None
    };

    tracing::info!(
        store_id = %verified.payload.store_id,
        out = %out_path.display(),
        "Signed and verified store-profile.json"
    );

    Ok(ExportedProfileResult {
        public_key_hex: verified.public_key_hex.clone(),
        signed_profile: verified,
        profile_path: out_path.to_path_buf(),
        credentials_path,
    })
}

/// Loads `store-profile.json` from disk and verifies its Ed25519 signature.
pub fn load_and_verify_profile(path: &Path) -> Result<SignedStoreProfile> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read profile {}", path.display()))?;
    let signed: SignedStoreProfile = serde_json::from_str(&raw)
        .with_context(|| format!("failed to decode SignedStoreProfile from {}", path.display()))?;
    signed
        .verify()
        .context("Ed25519 signature verification failed on exported profile")?;
    Ok(signed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pos_core::escpos::{DrawerKickConfig, EscPosEncoding, PaperWidth};
    use pos_core::profile::ScannerMode;
    use tempfile::TempDir;

    #[test]
    fn signs_writes_and_verifies_round_trip_profile() {
        let dir = TempDir::new().unwrap();
        let out_path = dir.path().join("store-profile.json");

        let opts = ProfileExportOptions {
            store_id: Some(Uuid::new_v4()),
            store_code: "sat-centro".to_string(),
            store_name: "Sucursal Centro".to_string(),
            store_role: StoreRole::Satellite,
            master_api_url: "https://master.tailnet.ts.net:8443".to_string(),
            bearer_token: Some("tok-secreto-123".to_string()),
            printer_config: PrinterProfileConfig {
                label_printer_name: None,
                printer_name_or_port: "EPSON TM-T20III".to_string(),
                paper_width: PaperWidth::Mm80,
                columns_override: None,
                encoding: EscPosEncoding::Cp850,
                drawer_kick: DrawerKickConfig::default(),
                header_lines: vec!["Sucursal Centro".to_string()],
                footer_lines: vec!["¡Gracias por su compra!".to_string()],
                include_unit_price: true,
                full_description: true,
            },
            scanner_config: ScannerProfileConfig {
                mode: ScannerMode::HidKeyboard,
                serial_port: None,
                baud_rate: None,
                suffix: "\r".to_string(),
            },
        };

        let exported = sign_and_write_profile(opts, &out_path, None).unwrap();
        assert!(out_path.exists());
        assert_eq!(exported.signed_profile.payload.store_code, "sat-centro");
        assert_eq!(
            exported.signed_profile.payload.store_role,
            StoreRole::Satellite
        );

        let cred_path = exported.credentials_path.unwrap();
        assert!(cred_path.exists());

        let reloaded = load_and_verify_profile(&out_path).unwrap();
        assert_eq!(reloaded, exported.signed_profile);

        // Tamper on disk -> verification must fail.
        let mut tampered = reloaded;
        tampered.payload.store_role = StoreRole::Master;
        fs::write(&out_path, serde_json::to_string_pretty(&tampered).unwrap()).unwrap();
        assert!(load_and_verify_profile(&out_path).is_err());
    }
}
