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
use pos_core::escpos::{EscPosEncoding, PaperWidth};
use pos_core::profile::ScannerMode;

use crate::hardware_probe::{probe_hardware, HardwareProbeReport};
use crate::interactive_test::{
    resolve_wizard_config, run_live_hardware_tests, run_mock_hardware_tests, ConfigOverrides,
    WizardTestReport,
};
use crate::legacy_discovery::{discover_legacy_config, LegacyDiscoveryResult};
use crate::profile_export::{sign_and_write_profile, ExportedProfileResult, ProfileExportOptions};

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

    /// Output path for the signed store profile JSON.
    #[arg(long, default_value = "store-profile.json")]
    pub out: PathBuf,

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

/// Executes the full wizard workflow: legacy discovery -> hardware probe -> tests -> signed export.
pub fn run_wizard(cli: WizardCli) -> Result<WizardRunSummary> {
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
    let exported = sign_and_write_profile(export_opts, &cli.out, None)?;

    Ok(WizardRunSummary {
        discovery,
        hardware,
        test_report,
        exported,
    })
}
