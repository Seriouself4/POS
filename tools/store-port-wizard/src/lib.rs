//! Portable store porting wizard for discovering legacy POS config, testing hardware, and exporting signed `store-profile.json`.

pub mod hardware_probe;
pub mod interactive_test;
pub mod legacy_discovery;
pub mod profile_export;

use std::io::{self, BufReader};
use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, ValueEnum};
use pos_core::domain::inventory::StoreRole;
use pos_core::epl::LabelPrinterConfig;
use pos_core::escpos::{EscPosEncoding, PaperWidth};
use pos_core::profile::ScannerMode;

use crate::hardware_probe::{probe_hardware, HardwareProbeReport};
use crate::interactive_test::{
    resolve_hardware_only_config, resolve_wizard_config, run_label_calibration,
    run_live_hardware_tests, run_mock_hardware_tests, validate_columns_override, ConfigOverrides,
    WizardTestConfig, WizardTestReport,
};
use crate::legacy_discovery::{discover_legacy_config, LegacyDiscoveryResult};
use crate::profile_export::{
    build_hardware_profile, sign_and_write_profile, write_hardware_profile, ExportedProfileResult,
    ProfileExportOptions, UnsignedHardwareProfile, UnsignedLabelPrinterConfig,
};

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliStoreRole {
    Master,
    Satellite,
}

impl From<CliStoreRole> for StoreRole {
    fn from(value: CliStoreRole) -> Self {
        match value {
            CliStoreRole::Master => Self::Master,
            CliStoreRole::Satellite => Self::Satellite,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliPaperWidth {
    #[value(name = "58")]
    Mm58,
    #[value(name = "80")]
    Mm80,
}

impl From<CliPaperWidth> for PaperWidth {
    fn from(value: CliPaperWidth) -> Self {
        match value {
            CliPaperWidth::Mm58 => Self::Mm58,
            CliPaperWidth::Mm80 => Self::Mm80,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliEncoding {
    Cp850,
    Cp1252,
}

impl From<CliEncoding> for EscPosEncoding {
    fn from(value: CliEncoding) -> Self {
        match value {
            CliEncoding::Cp850 => Self::Cp850,
            CliEncoding::Cp1252 => Self::Cp1252,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliScannerMode {
    Hid,
    Serial,
}

impl From<CliScannerMode> for ScannerMode {
    fn from(value: CliScannerMode) -> Self {
        match value {
            CliScannerMode::Hid => Self::HidKeyboard,
            CliScannerMode::Serial => Self::SerialCom,
        }
    }
}

#[derive(Debug, Clone, Parser)]
#[command(
    name = "store-port-wizard",
    about = "Asistente de migración de tienda Windows (descubrimiento, pruebas ESC/POS y firma store-profile.json)"
)]
pub struct WizardCli {
    /// Use simulated hardware and discovery when no fixture directory is given.
    #[arg(long)]
    pub mock: bool,

    /// Skip interactive Spanish prompts and run with discovered/default values.
    #[arg(long)]
    pub non_interactive: bool,

    /// Directory containing mock Registry (.json/.reg), .ini/.cfg/.xml, and PDVDATA.FDB fixtures.
    #[arg(long)]
    pub fixture_dir: Option<PathBuf>,

    /// Solo probar y exportar perfil de hardware sin firmar (hardware-profile.json).
    #[arg(long = "hardware-only", default_value_t = false)]
    pub hardware_only: bool,

    /// Output path for the profile JSON (default: store-profile.json, or hardware-profile.json with --hardware-only).
    #[arg(long)]
    pub out: Option<PathBuf>,

    #[arg(long)]
    pub store_name: Option<String>,

    #[arg(long)]
    pub store_code: Option<String>,

    #[arg(long, value_enum)]
    pub store_role: Option<CliStoreRole>,

    #[arg(long)]
    pub master_url: Option<String>,

    #[arg(long)]
    pub bearer_token: Option<String>,

    #[arg(long)]
    pub printer: Option<String>,

    /// Cola Windows EPL2 para enviar una etiqueta de prueba de 50 x 25 mm.
    #[arg(long)]
    pub label_printer: Option<String>,

    #[arg(long, value_enum)]
    pub paper_width: Option<CliPaperWidth>,

    /// Ancho manual en columnas (24..=64) para tickets ESC/POS.
    #[arg(long = "columns-override")]
    pub columns_override: Option<usize>,

    #[arg(long, value_enum)]
    pub encoding: Option<CliEncoding>,

    #[arg(long, value_enum)]
    pub scanner_mode: Option<CliScannerMode>,

    #[arg(long)]
    pub serial_port: Option<String>,

    #[arg(long)]
    pub mock_barcode: Option<String>,

    /// Configure store for standalone local operation without a Master server URL or token.
    #[arg(long = "local-only", default_value_t = false)]
    pub local_only: bool,

    /// Explicit store UUID to embed in the signed store profile.
    #[arg(long = "store-id")]
    pub store_id: Option<uuid::Uuid>,
}

#[derive(Debug)]
pub struct WizardRunSummary {
    pub discovery: LegacyDiscoveryResult,
    pub hardware: HardwareProbeReport,
    pub test_report: WizardTestReport,
    pub exported: ExportedProfileResult,
}

#[derive(Debug)]
pub struct HardwareOnlySummary {
    pub discovery: LegacyDiscoveryResult,
    pub hardware: HardwareProbeReport,
    pub test_config: WizardTestConfig,
    pub test_report: WizardTestReport,
    pub profile: UnsignedHardwareProfile,
    pub profile_path: PathBuf,
}

/// Resolves `--out` defaulting to `hardware-profile.json` in `--hardware-only` mode else `store-profile.json`.
pub fn resolved_out_path(cli: &WizardCli) -> PathBuf {
    cli.out.clone().unwrap_or_else(|| {
        PathBuf::from(if cli.hardware_only {
            "hardware-profile.json"
        } else {
            "store-profile.json"
        })
    })
}

/// Executes the unsigned hardware-only workflow: hardware probe -> ESC/POS ruler/drawer/scanner -> optional EPL2 calibration -> `hardware-profile.json`.
pub fn run_hardware_only(cli: WizardCli) -> Result<HardwareOnlySummary> {
    if let Some(cols) = cli.columns_override {
        validate_columns_override(cols)?;
    }
    let out_path = resolved_out_path(&cli);
    let discovery = discover_legacy_config(cli.fixture_dir.as_deref(), cli.mock)?;
    let hardware = probe_hardware(cli.mock);

    let overrides = ConfigOverrides {
        printer: cli.printer,
        paper_width: cli.paper_width.map(Into::into),
        columns_override: cli.columns_override,
        encoding: cli.encoding.map(Into::into),
        scanner_mode: cli.scanner_mode.map(Into::into),
        serial_port: cli.serial_port,
        mock_barcode: cli.mock_barcode,
        ..ConfigOverrides::default()
    };

    let stdin = io::stdin();
    let mut stdin_reader = BufReader::new(stdin.lock());
    let mut stdout = io::stdout();

    let test_cfg = if cli.non_interactive {
        resolve_hardware_only_config(&discovery, &hardware, overrides, true, None)?
    } else {
        resolve_hardware_only_config(
            &discovery,
            &hardware,
            overrides,
            false,
            Some((&mut stdin_reader, &mut stdout)),
        )?
    };

    let test_report = if cli.mock {
        let (report, _sink) = run_mock_hardware_tests(&test_cfg, cli.non_interactive)?;
        report
    } else if cli.non_interactive {
        run_live_hardware_tests(&test_cfg, true, None)?
    } else {
        run_live_hardware_tests(&test_cfg, false, Some((&mut stdin_reader, &mut stdout)))?
    };

    let label_queue = match cli.label_printer {
        Some(queue) => Some(queue),
        None if cli.non_interactive => None,
        None => interactive_test::select_label_queue(&hardware, &mut stdin_reader, &mut stdout)?,
    };

    let label_printer = if let Some(queue) = label_queue {
        anyhow::ensure!(
            !queue.trim().is_empty()
                && !queue
                    .trim()
                    .eq_ignore_ascii_case(test_cfg.printer_name_or_port.trim()),
            "Elija una cola EPL2 distinta de la impresora de tickets"
        );
        let io_arg = if cli.non_interactive {
            None
        } else {
            Some((
                &mut stdin_reader as &mut dyn io::BufRead,
                &mut stdout as &mut dyn io::Write,
            ))
        };
        let calibrated_cfg = if cli.mock {
            let mut sink = pos_core::escpos::MockPrinterSink::new();
            run_label_calibration(
                &mut sink,
                LabelPrinterConfig::default(),
                cli.non_interactive,
                io_arg,
            )?
        } else {
            #[cfg(windows)]
            {
                let mut sink = interactive_test::WindowsRawPrinterSink {
                    printer_name: queue.clone(),
                };
                run_label_calibration(
                    &mut sink,
                    LabelPrinterConfig::default(),
                    cli.non_interactive,
                    io_arg,
                )?
            }
            #[cfg(not(windows))]
            {
                let _ = io_arg;
                anyhow::bail!("La prueba EPL2 requiere Windows o --mock");
            }
        };
        Some(UnsignedLabelPrinterConfig::from_epl(queue, &calibrated_cfg))
    } else {
        None
    };

    let profile = build_hardware_profile(&test_cfg, Some(&test_report), label_printer);
    let profile_path = write_hardware_profile(&profile, &out_path)?;

    Ok(HardwareOnlySummary {
        discovery,
        hardware,
        test_config: test_cfg,
        test_report,
        profile,
        profile_path,
    })
}

/// Executes the full wizard workflow: legacy discovery -> hardware probe -> tests -> signed export.
pub fn run_wizard(cli: WizardCli) -> Result<WizardRunSummary> {
    anyhow::ensure!(
        !cli.hardware_only,
        "Use run_hardware_only cuando --hardware-only esté habilitado"
    );
    if let Some(cols) = cli.columns_override {
        validate_columns_override(cols)?;
    }
    let out_path = resolved_out_path(&cli);
    let discovery = discover_legacy_config(cli.fixture_dir.as_deref(), cli.mock)?;
    let hardware = probe_hardware(cli.mock);

    let overrides = ConfigOverrides {
        store_name: cli.store_name,
        store_code: cli.store_code,
        store_role: cli.store_role.map(Into::into),
        local_only: cli.local_only,
        master_api_url: if cli.local_only {
            Some(String::new())
        } else {
            cli.master_url
        },
        bearer_token: if cli.local_only {
            None
        } else {
            cli.bearer_token
        },
        printer: cli.printer,
        paper_width: cli.paper_width.map(Into::into),
        columns_override: cli.columns_override,
        encoding: cli.encoding.map(Into::into),
        scanner_mode: cli.scanner_mode.map(Into::into),
        serial_port: cli.serial_port,
        mock_barcode: cli.mock_barcode,
    };

    let stdin = io::stdin();
    let mut stdin_reader = BufReader::new(stdin.lock());
    let mut stdout = io::stdout();

    let test_cfg = if cli.non_interactive {
        resolve_wizard_config(&discovery, &hardware, overrides, true, None)?
    } else {
        resolve_wizard_config(
            &discovery,
            &hardware,
            overrides,
            false,
            Some((&mut stdin_reader, &mut stdout)),
        )?
    };

    let label_queue = match cli.label_printer {
        Some(queue) => Some(queue),
        None if cli.non_interactive => None,
        None => interactive_test::select_label_queue(&hardware, &mut stdin_reader, &mut stdout)?,
    };
    if let Some(queue) = &label_queue {
        anyhow::ensure!(!queue.trim().is_empty() && !queue.trim().eq_ignore_ascii_case(test_cfg.printer_name_or_port.trim()),
            "Elija una cola EPL2 distinta de la impresora de tickets");
        if cli.mock {
            interactive_test::send_test_label(&mut pos_core::escpos::MockPrinterSink::new())?;
        } else {
            #[cfg(windows)]
            interactive_test::send_test_label(&mut interactive_test::WindowsRawPrinterSink {
                printer_name: queue.clone(),
            })?;
            #[cfg(not(windows))]
            anyhow::bail!("La prueba EPL2 requiere Windows o --mock");
        }
        println!("Etiqueta de prueba EPL2 enviada a {queue}. Verifique la impresión.");
    }

    let test_report = if cli.mock {
        let (report, _sink) = run_mock_hardware_tests(&test_cfg, cli.non_interactive)?;
        report
    } else if cli.non_interactive {
        run_live_hardware_tests(&test_cfg, true, None)?
    } else {
        run_live_hardware_tests(&test_cfg, false, Some((&mut stdin_reader, &mut stdout)))?
    };

    let mut export_opts = ProfileExportOptions::from_wizard(&test_cfg, Some(&test_report));
    export_opts.printer_config.label_printer_name = label_queue;
    export_opts.store_id = cli.store_id;
    let exported = sign_and_write_profile(export_opts, &out_path, None)?;

    Ok(WizardRunSummary {
        discovery,
        hardware,
        test_report,
        exported,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile_export::FORBIDDEN_UNSIGNED_HARDWARE_KEYS;
    use tempfile::TempDir;

    fn base_cli() -> WizardCli {
        WizardCli {
            mock: true,
            non_interactive: true,
            hardware_only: true,
            fixture_dir: None,
            out: None,
            store_name: None,
            store_code: None,
            store_role: None,
            master_url: None,
            bearer_token: None,
            printer: None,
            label_printer: None,
            paper_width: None,
            columns_override: None,
            encoding: None,
            scanner_mode: None,
            serial_port: None,
            mock_barcode: None,
            local_only: false,
            store_id: None,
        }
    }

    #[test]
    fn resolved_out_path_defaults_by_mode() {
        let mut cli = base_cli();
        assert_eq!(resolved_out_path(&cli), PathBuf::from("hardware-profile.json"));
        cli.hardware_only = false;
        assert_eq!(resolved_out_path(&cli), PathBuf::from("store-profile.json"));
    }

    #[test]
    fn hardware_only_writes_unsigned_profile_without_forbidden_keys() {
        let dir = TempDir::new().unwrap();
        let out_file = dir.path().join("hardware-profile.json");
        let mut cli = base_cli();
        cli.out = Some(out_file.clone());
        cli.paper_width = Some(CliPaperWidth::Mm58);
        cli.columns_override = Some(30);
        cli.label_printer = Some("Zebra GC420t EPL2".to_string());

        let summary = run_hardware_only(cli).unwrap();
        assert!(out_file.exists());
        assert_eq!(summary.profile.profile_version, 1);
        assert_eq!(summary.profile.printer_config.paper_width, PaperWidth::Mm58);
        assert_eq!(summary.profile.printer_config.columns_override, Some(30));

        let label = summary.profile.label_printer.expect("label printer exported");
        assert_eq!(label.label_printer_name, "Zebra GC420t EPL2");
        assert_eq!(label.width_dots, 400);
        assert_eq!(label.height_dots, 200);
        assert_eq!(label.gap_dots, 24);
        assert_eq!(label.rotation, 2);
        assert_eq!(label.darkness, 10);

        let raw = std::fs::read_to_string(&out_file).unwrap();
        let val: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let obj = val.as_object().unwrap();
        for key in FORBIDDEN_UNSIGNED_HARDWARE_KEYS {
            assert!(!obj.contains_key(*key), "forbidden key present: {key}");
        }
        assert!(String::from_utf8_lossy(&summary.test_report.test_print_bytes)
            .contains("Regla ancho (30 col):"));
    }

    #[test]
    fn hardware_only_rejects_out_of_range_columns_override() {
        for bad in [23usize, 65usize] {
            let mut cli = base_cli();
            cli.columns_override = Some(bad);
            assert!(run_hardware_only(cli).is_err());
        }
    }
}
