//! Interactive and non-interactive hardware tests (ESC/POS print, drawer kick, barcode scan).

use std::io::{BufRead, Write};
use std::time::Duration;

use anyhow::Result;
use pos_core::domain::inventory::StoreRole;
use pos_core::epl::{render_calibration_label, render_label_epl, LabelData, LabelPrinterConfig};
use pos_core::escpos::{
    build_receipt_bytes, drawer_kick_bytes, DrawerKickConfig, EscPosEncoding, EscPosError,
    MockPrinterSink, PaperWidth, PrinterSink, ReceiptConfig, ReceiptDocument, ReceiptLineItem,
};
use pos_core::money::Money;
use pos_core::profile::ScannerMode;
use serde::{Deserialize, Serialize};

use crate::hardware_probe::HardwareProbeReport;
use crate::legacy_discovery::{parse_drawer_kick, LegacyDiscoveryResult};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WizardTestConfig {
    pub store_name: String,
    pub store_code: String,
    pub store_role: StoreRole,
    pub master_api_url: String,
    pub bearer_token: Option<String>,
    pub printer_name_or_port: String,
    pub receipt_config: ReceiptConfig,
    pub scanner_mode: ScannerMode,
    pub scanner_serial_port: Option<String>,
    pub scanner_baud_rate: Option<u32>,
    pub mock_barcode: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WizardTestReport {
    pub test_print_bytes: Vec<u8>,
    pub drawer_kick_bytes: Vec<u8>,
    pub drawer_confirmed: bool,
    pub scanned_barcode: Option<String>,
    pub test_print_sent: bool,
    pub drawer_kick_sent: bool,
    pub effective_drawer_kick: DrawerKickConfig,
}

/// Sends raw ESC/POS bytes to a serial port (`COM*` / `/dev/tty*`).
pub struct SerialPrinterSink {
    pub port_name: String,
    pub baud_rate: u32,
}

impl PrinterSink for SerialPrinterSink {
    fn send(&mut self, bytes: &[u8]) -> Result<(), EscPosError> {
        let mut port = serialport::new(&self.port_name, self.baud_rate)
            .timeout(Duration::from_secs(3))
            .open()
            .map_err(|e| EscPosError::SinkError(format!("serial open {}: {e}", self.port_name)))?;
        port.write_all(bytes)
            .map_err(|e| EscPosError::SinkError(format!("serial write {}: {e}", self.port_name)))?;
        port.flush()
            .map_err(|e| EscPosError::SinkError(format!("serial flush {}: {e}", self.port_name)))?;
        Ok(())
    }
}

/// Sends raw ESC/POS bytes directly to a Windows Print Spooler queue (`RAW` datatype).
#[cfg(windows)]
pub struct WindowsRawPrinterSink {
    pub printer_name: String,
}

#[cfg(windows)]
impl PrinterSink for WindowsRawPrinterSink {
    fn send(&mut self, bytes: &[u8]) -> Result<(), EscPosError> {
        use windows_sys::Win32::Graphics::Printing::{
            ClosePrinter, EndDocPrinter, EndPagePrinter, OpenPrinterW, PRINTER_HANDLE,
            StartDocPrinterW, StartPagePrinter, WritePrinter, DOC_INFO_1W,
        };

        let name_w: Vec<u16> = self
            .printer_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut handle: PRINTER_HANDLE = unsafe { std::mem::zeroed() };
        let opened = unsafe { OpenPrinterW(name_w.as_ptr(), &mut handle, std::ptr::null()) };
        if opened == 0 {
            return Err(EscPosError::SinkError(format!(
                "OpenPrinterW failed for '{}'",
                self.printer_name
            )));
        }

        let mut doc_name: Vec<u16> = "POS Prueba de impresora"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut datatype: Vec<u16> = "RAW".encode_utf16().chain(std::iter::once(0)).collect();
        let doc_info = DOC_INFO_1W {
            pDocName: doc_name.as_mut_ptr(),
            pOutputFile: std::ptr::null_mut(),
            pDatatype: datatype.as_mut_ptr(),
        };

        let result = (|| -> Result<(), EscPosError> {
            let job_id = unsafe { StartDocPrinterW(handle, 1, &doc_info) };
            if job_id == 0 {
                return Err(EscPosError::SinkError("StartDocPrinterW failed".to_string()));
            }
            if unsafe { StartPagePrinter(handle) } == 0 {
                unsafe { EndDocPrinter(handle) };
                return Err(EscPosError::SinkError("StartPagePrinter failed".to_string()));
            }
            let mut written = 0u32;
            let ok = unsafe {
                WritePrinter(
                    handle,
                    bytes.as_ptr().cast(),
                    bytes.len() as u32,
                    &mut written,
                )
            };
            unsafe {
                EndPagePrinter(handle);
                EndDocPrinter(handle);
            }
            if ok == 0 || written as usize != bytes.len() {
                return Err(EscPosError::SinkError(format!(
                    "WritePrinter wrote {written} of {} bytes",
                    bytes.len()
                )));
            }
            Ok(())
        })();

        unsafe { ClosePrinter(handle) };
        result
    }
}

/// Builds a formatted Spanish ESC/POS test ticket validating `ñ`, accents, width, and cutter.
pub fn build_spanish_test_receipt(
    store_name: &str,
    receipt_config: &ReceiptConfig,
) -> Result<Vec<u8>, EscPosError> {
    let mut cfg = receipt_config.clone();
    // Keep drawer kick separate so step 2 tests the drawer pulse explicitly.
    cfg.open_drawer = false;

    let cols = cfg.columns();
    let ruler_ticks: String = (1..=cols)
        .map(|i| if i % 10 == 0 { '|' } else { '.' })
        .collect();
    let ruler_ones: String = (1..=cols)
        .map(|i| char::from_digit((i % 10) as u32, 10).unwrap_or('0'))
        .collect();

    let doc = ReceiptDocument {
        store_name: store_name.to_string(),
        ticket_number: "PRUEBA-001".to_string(),
        date_label: "2026-12-14 12:00".to_string(),
        cashier_name: "Asistente Migración".to_string(),
        items: vec![
            ReceiptLineItem {
                description: "Blusa Algodón Orgánico — Niña Talla M".to_string(),
                quantity: 1,
                unit_price: Money::from_cents(35_000),
                line_total: Money::from_cents(35_000),
            },
            ReceiptLineItem {
                description: "Pantalón Mezclilla Clásico Caballero 32x32".to_string(),
                quantity: 2,
                unit_price: Money::from_cents(49_500),
                line_total: Money::from_cents(99_000),
            },
        ],
        subtotal: Money::from_cents(134_000),
        discount: Money::ZERO,
        total: Money::from_cents(134_000),
        payments: vec![("Efectivo".to_string(), Money::from_cents(150_000))],
        change: Money::from_cents(16_000),
        extra_notes: vec![
            format!("Regla ancho ({cols} col):"),
            ruler_ticks,
            ruler_ones,
            "Prueba UTF-8->CP850: áéíóú Ññ ¡Precio? ¿OK!".to_string(),
        ],
    };

    build_receipt_bytes(&doc, &cfg)
}

pub fn validate_columns_override(cols: usize) -> Result<usize> {
    anyhow::ensure!(
        (24..=64).contains(&cols),
        "columns_override inválido ({cols}): debe estar entre 24 y 64"
    );
    Ok(cols)
}

fn parse_optional_columns(input: &str) -> Result<Option<usize>> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let parsed: usize = trimmed
        .parse()
        .map_err(|_| anyhow::anyhow!("Número de columnas inválido: '{trimmed}'"))?;
    validate_columns_override(parsed).map(Some)
}

/// Resolves interactive Spanish configuration prompts (or defaults when `non_interactive` is true).
pub fn resolve_wizard_config(
    discovered: &LegacyDiscoveryResult,
    hardware: &HardwareProbeReport,
    overrides: ConfigOverrides,
    non_interactive: bool,
    mut io: Option<(&mut dyn BufRead, &mut dyn Write)>,
) -> Result<WizardTestConfig> {
    let has_store_name_override = overrides.store_name.is_some();
    let has_store_code_override = overrides.store_code.is_some();
    let has_store_role_override = overrides.store_role.is_some();
    let has_master_url_override = overrides
        .master_api_url
        .as_deref()
        .is_some_and(|u| !u.trim().is_empty());
    let default_store_name = overrides
        .store_name
        .or_else(|| discovered.store_name.clone())
        .unwrap_or_else(|| "Boutique Centro".to_string());
    let default_code = overrides
        .store_code
        .unwrap_or_else(|| slugify_store_code(&default_store_name));
    let default_role = if overrides.local_only && overrides.store_role.is_none() {
        StoreRole::Master
    } else {
        overrides.store_role.unwrap_or(StoreRole::Satellite)
    };
    let empty_master_url = overrides.master_api_url.as_deref() == Some("");
    let default_url = if overrides.local_only {
        String::new()
    } else {
        overrides.master_api_url.unwrap_or_default()
    };
    let default_printer = overrides
        .printer
        .or_else(|| preferred_epson(hardware))
        .or_else(|| discovered.printer_name.clone())
        .or_else(|| {
            hardware
                .printers
                .iter()
                .find(|p| p.is_thermal_candidate)
                .or_else(|| hardware.printers.first())
                .map(|p| p.name.clone())
        })
        .unwrap_or_else(|| "EPSON TM-T20III".to_string());

    let paper_width = overrides
        .paper_width
        .or(discovered.paper_width)
        .unwrap_or(PaperWidth::Mm80);
    let columns_override = match overrides.columns_override {
        Some(cols) => Some(validate_columns_override(cols)?),
        None => None,
    };
    let encoding = overrides
        .encoding
        .or(discovered.encoding)
        .unwrap_or(EscPosEncoding::Cp850);
    let drawer_kick = discovered.drawer_kick.clone().unwrap_or_default();
    let header_lines = if discovered.header_lines.is_empty() {
        vec![default_store_name.clone()]
    } else {
        discovered.header_lines.clone()
    };
    let footer_lines = if discovered.footer_lines.is_empty() {
        vec!["¡Gracias por su compra!".to_string()]
    } else {
        discovered.footer_lines.clone()
    };

    let default_scanner_mode = overrides.scanner_mode.unwrap_or_else(|| {
        if overrides.serial_port.is_some() {
            ScannerMode::SerialCom
        } else {
            ScannerMode::HidKeyboard
        }
    });

    if non_interactive || io.is_none() {
        return Ok(WizardTestConfig {
            store_name: default_store_name,
            store_code: default_code,
            store_role: default_role,
            master_api_url: default_url,
            bearer_token: if overrides.local_only {
                None
            } else {
                overrides.bearer_token
            },
            printer_name_or_port: default_printer,
            receipt_config: ReceiptConfig {
                paper_width,
                columns_override,
                encoding,
                header_lines,
                footer_lines,
                include_unit_price: discovered.include_unit_price.unwrap_or(true),
                full_description: discovered.full_description.unwrap_or(true),
                cut_paper: true,
                open_drawer: true,
                drawer_kick,
            },
            scanner_mode: default_scanner_mode,
            scanner_serial_port: overrides.serial_port,
            scanner_baud_rate: Some(9600),
            mock_barcode: overrides.mock_barcode,
        });
    }

    let (reader, writer) = io.take().expect("checked is_some");
    writeln!(writer, "\n=== Asistente de Migración POS (Windows -> Nuevo POS) ===")?;
    if has_store_name_override
        || has_store_code_override
        || has_store_role_override
        || (has_master_url_override && !overrides.local_only)
    {
        writeln!(
            writer,
            "Valores preconfigurados (presione Enter para confirmar o escriba un nuevo valor):"
        )?;
        if has_store_name_override {
            writeln!(writer, "  Nombre de la tienda: {default_store_name}")?;
        }
        if has_store_code_override {
            writeln!(writer, "  Código corto de tienda: {default_code}")?;
        }
        if has_store_role_override {
            writeln!(
                writer,
                "  Rol de la tienda: {}",
                match default_role {
                    StoreRole::Master => "master",
                    StoreRole::Satellite => "satellite",
                }
            )?;
        }
        if has_master_url_override && !overrides.local_only {
            writeln!(writer, "  URL Tailscale del servidor Master: {default_url}")?;
        }
    }
    if !hardware.printers.is_empty() {
        writeln!(writer, "Impresoras detectadas:")?;
        for (idx, p) in hardware.printers.iter().enumerate() {
            writeln!(writer, "  [{}] {} ({})", idx + 1, p.name, p.port_name)?;
        }
    }

    let store_name = prompt_with_default(reader, writer, "Nombre de la tienda", &default_store_name)?;
    let store_code = prompt_with_default(reader, writer, "Código corto de tienda", &default_code)?;
    let role_str = prompt_with_default(
        reader,
        writer,
        "Rol de la tienda (master/satellite)",
        match default_role {
            StoreRole::Master => "master",
            StoreRole::Satellite => "satellite",
        },
    )?;
    let store_role = if role_str.trim().eq_ignore_ascii_case("master") {
        StoreRole::Master
    } else {
        StoreRole::Satellite
    };
    let (master_api_url, bearer_token) = if overrides.local_only || empty_master_url {
        (String::new(), None)
    } else {
        let master_api_url =
            prompt_with_default(reader, writer, "URL Tailscale del servidor Master", &default_url)?;
        let token_input = prompt_with_default(
            reader,
            writer,
            "Token Bearer de tienda (opcional)",
            overrides.bearer_token.as_deref().unwrap_or(""),
        )?;
        let bearer_token = (!token_input.trim().is_empty()).then(|| token_input.trim().to_string());
        (master_api_url, bearer_token)
    };
    let printer_name_or_port = prompt_with_default(
        reader,
        writer,
        "Tickets ESC/POS (número, nombre o COM4)",
        &default_printer,
    )?;
    let printer_name_or_port = resolve_queue(hardware, &printer_name_or_port)?;
    let width_input = prompt_with_default(
        reader,
        writer,
        "Ancho de papel (58 / 80)",
        match paper_width {
            PaperWidth::Mm58 => "58",
            PaperWidth::Mm80 => "80",
        },
    )?;
    let chosen_width = if width_input.trim().contains("58") {
        PaperWidth::Mm58
    } else {
        PaperWidth::Mm80
    };
    let cols_default = columns_override
        .map(|c| c.to_string())
        .unwrap_or_default();
    let cols_input = prompt_with_default(
        reader,
        writer,
        "Columnas por línea (opcional, 24-64; Enter para automático)",
        &cols_default,
    )?;
    let chosen_columns = parse_optional_columns(&cols_input)?;

    Ok(WizardTestConfig {
        store_name,
        store_code,
        store_role,
        master_api_url,
        bearer_token,
        printer_name_or_port,
        receipt_config: ReceiptConfig {
            paper_width: chosen_width,
            columns_override: chosen_columns,
            encoding,
            header_lines,
            footer_lines,
            include_unit_price: discovered.include_unit_price.unwrap_or(true),
            full_description: discovered.full_description.unwrap_or(true),
            cut_paper: true,
            open_drawer: true,
            drawer_kick,
        },
        scanner_mode: default_scanner_mode,
        scanner_serial_port: overrides.serial_port,
        scanner_baud_rate: Some(9600),
        mock_barcode: overrides.mock_barcode,
    })
}

/// Resolves hardware-only configuration without prompting for store identity, URL, or tokens.
pub fn resolve_hardware_only_config(
    discovered: &LegacyDiscoveryResult,
    hardware: &HardwareProbeReport,
    overrides: ConfigOverrides,
    non_interactive: bool,
    mut io: Option<(&mut dyn BufRead, &mut dyn Write)>,
) -> Result<WizardTestConfig> {
    let default_printer = overrides
        .printer
        .or_else(|| preferred_epson(hardware))
        .or_else(|| discovered.printer_name.clone())
        .or_else(|| {
            hardware
                .printers
                .iter()
                .find(|p| p.is_thermal_candidate)
                .or_else(|| hardware.printers.first())
                .map(|p| p.name.clone())
        })
        .unwrap_or_else(|| "EPSON TM-T20III".to_string());

    let paper_width = overrides
        .paper_width
        .or(discovered.paper_width)
        .unwrap_or(PaperWidth::Mm80);
    let columns_override = match overrides.columns_override {
        Some(cols) => Some(validate_columns_override(cols)?),
        None => None,
    };
    let encoding = overrides
        .encoding
        .or(discovered.encoding)
        .unwrap_or(EscPosEncoding::Cp850);
    let drawer_kick = discovered.drawer_kick.clone().unwrap_or_default();
    let header_lines = discovered.header_lines.clone();
    let footer_lines = if discovered.footer_lines.is_empty() {
        vec!["¡Gracias por su compra!".to_string()]
    } else {
        discovered.footer_lines.clone()
    };
    let default_scanner_mode = overrides.scanner_mode.unwrap_or_else(|| {
        if overrides.serial_port.is_some() {
            ScannerMode::SerialCom
        } else {
            ScannerMode::HidKeyboard
        }
    });

    if non_interactive || io.is_none() {
        return Ok(WizardTestConfig {
            store_name: "Prueba Hardware POS".to_string(),
            store_code: String::new(),
            store_role: StoreRole::Satellite,
            master_api_url: String::new(),
            bearer_token: None,
            printer_name_or_port: default_printer,
            receipt_config: ReceiptConfig {
                paper_width,
                columns_override,
                encoding,
                header_lines,
                footer_lines,
                include_unit_price: discovered.include_unit_price.unwrap_or(true),
                full_description: discovered.full_description.unwrap_or(true),
                cut_paper: true,
                open_drawer: true,
                drawer_kick,
            },
            scanner_mode: default_scanner_mode,
            scanner_serial_port: overrides.serial_port,
            scanner_baud_rate: Some(9600),
            mock_barcode: overrides.mock_barcode,
        });
    }

    let (reader, writer) = io.take().expect("checked is_some");
    writeln!(writer, "\n=== Configuración de Hardware POS (Solo Hardware) ===")?;
    if !hardware.printers.is_empty() {
        writeln!(writer, "Impresoras detectadas:")?;
        for (idx, p) in hardware.printers.iter().enumerate() {
            writeln!(writer, "  [{}] {} ({})", idx + 1, p.name, p.port_name)?;
        }
    }

    let printer_input = prompt_with_default(
        reader,
        writer,
        "Tickets ESC/POS (número, nombre o COM4)",
        &default_printer,
    )?;
    let printer_name_or_port = resolve_queue(hardware, &printer_input)?;
    let width_input = prompt_with_default(
        reader,
        writer,
        "Ancho de papel (58 / 80)",
        match paper_width {
            PaperWidth::Mm58 => "58",
            PaperWidth::Mm80 => "80",
        },
    )?;
    let chosen_width = if width_input.trim().contains("58") {
        PaperWidth::Mm58
    } else {
        PaperWidth::Mm80
    };
    let cols_default = columns_override
        .map(|c| c.to_string())
        .unwrap_or_default();
    let cols_input = prompt_with_default(
        reader,
        writer,
        "Columnas por línea (opcional, 24-64; Enter para automático)",
        &cols_default,
    )?;
    let chosen_columns = parse_optional_columns(&cols_input)?;

    Ok(WizardTestConfig {
        store_name: "Prueba Hardware POS".to_string(),
        store_code: String::new(),
        store_role: StoreRole::Satellite,
        master_api_url: String::new(),
        bearer_token: None,
        printer_name_or_port,
        receipt_config: ReceiptConfig {
            paper_width: chosen_width,
            columns_override: chosen_columns,
            encoding,
            header_lines,
            footer_lines,
            include_unit_price: discovered.include_unit_price.unwrap_or(true),
            full_description: discovered.full_description.unwrap_or(true),
            cut_paper: true,
            open_drawer: true,
            drawer_kick,
        },
        scanner_mode: default_scanner_mode,
        scanner_serial_port: overrides.serial_port,
        scanner_baud_rate: Some(9600),
        mock_barcode: overrides.mock_barcode,
    })
}

#[derive(Debug, Clone, Default)]
pub struct ConfigOverrides {
    pub store_name: Option<String>,
    pub store_code: Option<String>,
    pub store_role: Option<StoreRole>,
    pub local_only: bool,
    pub master_api_url: Option<String>,
    pub bearer_token: Option<String>,
    pub printer: Option<String>,
    pub paper_width: Option<PaperWidth>,
    pub columns_override: Option<usize>,
    pub encoding: Option<EscPosEncoding>,
    pub scanner_mode: Option<ScannerMode>,
    pub serial_port: Option<String>,
    pub mock_barcode: Option<String>,
}

/// Runs thermal test print, cash-drawer kick pulse, and barcode capture against `sink`.
pub fn run_hardware_tests<S: PrinterSink>(
    config: &WizardTestConfig,
    sink: &mut S,
    non_interactive: bool,
    mut io: Option<(&mut dyn BufRead, &mut dyn Write)>,
) -> Result<WizardTestReport> {
    let test_print_bytes = build_spanish_test_receipt(&config.store_name, &config.receipt_config)?;
    sink.send(&test_print_bytes)?;

    let mut effective_kick = config.receipt_config.drawer_kick.clone();
    let mut kick_bytes = drawer_kick_bytes(&effective_kick)?;
    sink.send(&kick_bytes)?;

    let mut drawer_confirmed = non_interactive;
    let mut scanned_barcode = if non_interactive {
        Some(
            config
                .mock_barcode
                .clone()
                .unwrap_or_else(|| "7501000001234".to_string()),
        )
    } else {
        None
    };

    if !non_interactive {
        if let Some((reader, writer)) = io.take() {
            writeln!(writer, "\n[1/3] Ticket de prueba enviado ({} bytes).", test_print_bytes.len())?;
            writeln!(
                writer,
                "[2/3] Pulso de cajón enviado ({:02X?}).",
                kick_bytes
            )?;

            let ans = prompt_with_default(reader, writer, "¿Se abrió el cajón de dinero? (s/n)", "s")?;
            if ans.trim().eq_ignore_ascii_case("s") || ans.trim().eq_ignore_ascii_case("si") {
                drawer_confirmed = true;
            } else {
                let alt = prompt_with_default(
                    reader,
                    writer,
                    "Ingrese secuencia hexadecimal alternativa (ej. 1B 70 01 19 FA)",
                    "1B 70 01 19 FA",
                )?;
                if let Some(new_kick) = parse_drawer_kick(&alt) {
                    effective_kick = new_kick;
                    kick_bytes = drawer_kick_bytes(&effective_kick)?;
                    sink.send(&kick_bytes)?;
                    let retry = prompt_with_default(
                        reader,
                        writer,
                        "¿Se abrió con el nuevo pulso? (s/n)",
                        "s",
                    )?;
                    drawer_confirmed = retry.trim().eq_ignore_ascii_case("s");
                }
            }

            let barcode_prompt = match config.scanner_mode {
                ScannerMode::HidKeyboard => {
                    "[3/3] Escanee una etiqueta de prenda y presione Enter (o escriba código):"
                }
                ScannerMode::SerialCom => {
                    "[3/3] Escanee una etiqueta por puerto serial o ingrese código:"
                }
            };
            writeln!(writer, "{barcode_prompt}")?;
            writer.flush()?;
            let mut line = String::new();
            reader.read_line(&mut line)?;
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                scanned_barcode = Some(trimmed.to_string());
            } else if let Some(mock) = config.mock_barcode.as_ref() {
                scanned_barcode = Some(mock.clone());
            }
        }
    }

    Ok(WizardTestReport {
        test_print_bytes,
        drawer_kick_bytes: kick_bytes,
        drawer_confirmed,
        scanned_barcode,
        test_print_sent: true,
        drawer_kick_sent: true,
        effective_drawer_kick: effective_kick,
    })
}

/// Runs hardware tests using `MockPrinterSink` (useful for `--mock` and tests).
pub fn run_mock_hardware_tests(
    config: &WizardTestConfig,
    non_interactive: bool,
) -> Result<(WizardTestReport, MockPrinterSink)> {
    let mut sink = MockPrinterSink::new();
    let report = run_hardware_tests(config, &mut sink, non_interactive, None)?;
    Ok((report, sink))
}

/// Selects and runs the appropriate live sink based on printer name/port.
pub fn run_live_hardware_tests(
    config: &WizardTestConfig,
    non_interactive: bool,
    io: Option<(&mut dyn BufRead, &mut dyn Write)>,
) -> Result<WizardTestReport> {
    let target = config.printer_name_or_port.trim();
    if is_serial_port_target(target) {
        let mut sink = SerialPrinterSink {
            port_name: target.to_string(),
            baud_rate: 9600,
        };
        return run_hardware_tests(config, &mut sink, non_interactive, io);
    }

    #[cfg(windows)]
    {
        let mut sink = WindowsRawPrinterSink {
            printer_name: target.to_string(),
        };
        return run_hardware_tests(config, &mut sink, non_interactive, io);
    }

    #[cfg(not(windows))]
    {
        let mut sink = MockPrinterSink::new();
        run_hardware_tests(config, &mut sink, non_interactive, io)
    }
}

fn is_serial_port_target(target: &str) -> bool {
    let upper = target.to_ascii_uppercase();
    upper.starts_with("COM") || target.starts_with("/dev/")
}

fn preferred_epson(hardware: &HardwareProbeReport) -> Option<String> {
    hardware.printers.iter().filter(|p| {
        let model = format!("{} {}", p.name, p.driver_name).to_ascii_lowercase();
        model.contains("epson") && (model.contains("tm-") || model.contains("receipt"))
    }).max_by_key(|p| (p.port_name.to_ascii_uppercase().starts_with("USB"), p.is_default))
      .map(|p| p.name.clone())
}

fn resolve_queue(hardware: &HardwareProbeReport, choice: &str) -> Result<String> {
    let choice = choice.trim();
    if let Ok(number) = choice.parse::<usize>() {
        let printer = hardware.printers.get(number.wrapping_sub(1))
            .ok_or_else(|| anyhow::anyhow!("Número de impresora inválido"))?;
        return Ok(printer.name.clone());
    }
    // The port identifies the device in the list, but is not part of the spooler name.
    for p in &hardware.printers {
        if choice.eq_ignore_ascii_case(&p.name)
            || choice.eq_ignore_ascii_case(&format!("{} ({})", p.name, p.port_name))
            || choice.eq_ignore_ascii_case(&format!("{} / {}", p.name, p.port_name))
        {
            return Ok(p.name.clone());
        }
    }
    Ok(choice.to_string())
}

/// Ask explicitly before sending raw EPL2 to a second Windows queue.
pub fn select_label_queue(
    hardware: &HardwareProbeReport,
    reader: &mut dyn BufRead,
    writer: &mut dyn Write,
) -> Result<Option<String>> {
    let preferred = hardware.printers.iter().find(|p| {
        p.port_name.to_ascii_uppercase().starts_with("USB")
            && format!("{} {}", p.name, p.driver_name).to_ascii_uppercase().contains("EPL")
    });
    let choice = prompt_with_default(reader, writer,
        "Imprimir una etiqueta de prueba EPL2 50 x 25 mm (número o nombre, 0 para omitir)",
        preferred.map_or("0", |p| &p.name))?;
    if choice == "0" {
        return Ok(None);
    }
    resolve_queue(hardware, &choice).map(Some)
}

pub fn send_test_label(sink: &mut impl PrinterSink) -> Result<()> {
    let data = LabelData {
        barcode: "00230360".into(),
        label_text: None,
        product_name: "PRUEBA EPL2".into(),
        size: Some("36".into()),
        price_cents: 43900,
    };
    sink.send(&render_label_epl(&data, &LabelPrinterConfig::default(), 1)?)?;
    Ok(())
}

/// Sends a calibration border label plus a sample UPC-E `00230360` label using `cfg`.
pub fn send_calibration_and_test_label(
    sink: &mut impl PrinterSink,
    cfg: &LabelPrinterConfig,
) -> Result<()> {
    sink.send(&render_calibration_label(cfg))?;
    let data = LabelData {
        barcode: "00230360".into(),
        label_text: None,
        product_name: "PRUEBA EPL2".into(),
        size: Some("36".into()),
        price_cents: 43900,
    };
    sink.send(&render_label_epl(&data, cfg, 1)?)?;
    Ok(())
}

/// Sends calibration + sample UPC-E label and optionally loops interactive offset/darkness/rotation tuning.
pub fn run_label_calibration<S: PrinterSink>(
    sink: &mut S,
    mut cfg: LabelPrinterConfig,
    non_interactive: bool,
    mut io: Option<(&mut dyn BufRead, &mut dyn Write)>,
) -> Result<LabelPrinterConfig> {
    send_calibration_and_test_label(sink, &cfg)?;
    if non_interactive {
        return Ok(cfg);
    }
    if let Some((reader, writer)) = io.take() {
        loop {
            writeln!(
                writer,
                "Etiqueta calibración + UPC-E 00230360 enviada (x={}, y={}, densidad={}, rotación={}).",
                cfg.x_offset_dots, cfg.y_offset_dots, cfg.darkness, cfg.rotation
            )?;
            let ok = prompt_with_default(
                reader,
                writer,
                "¿La etiqueta se ve alineada y legible? (s/n)",
                "s",
            )?;
            if ok.trim().eq_ignore_ascii_case("s") || ok.trim().eq_ignore_ascii_case("si") {
                break;
            }
            let x_str = prompt_with_default(
                reader,
                writer,
                "Ajuste horizontal x_offset_dots",
                &cfg.x_offset_dots.to_string(),
            )?;
            let y_str = prompt_with_default(
                reader,
                writer,
                "Ajuste vertical y_offset_dots",
                &cfg.y_offset_dots.to_string(),
            )?;
            let d_str = prompt_with_default(
                reader,
                writer,
                "Densidad darkness (0-15)",
                &cfg.darkness.to_string(),
            )?;
            let r_str = prompt_with_default(
                reader,
                writer,
                "Rotación rotation (0-3)",
                &cfg.rotation.to_string(),
            )?;

            cfg.x_offset_dots = x_str
                .parse()
                .map_err(|_| anyhow::anyhow!("x_offset_dots inválido: '{x_str}'"))?;
            cfg.y_offset_dots = y_str
                .parse()
                .map_err(|_| anyhow::anyhow!("y_offset_dots inválido: '{y_str}'"))?;
            let darkness: u8 = d_str
                .parse()
                .map_err(|_| anyhow::anyhow!("darkness inválido: '{d_str}'"))?;
            anyhow::ensure!(darkness <= 15, "darkness debe estar entre 0 y 15");
            cfg.darkness = darkness;
            let rotation: u8 = r_str
                .parse()
                .map_err(|_| anyhow::anyhow!("rotation inválido: '{r_str}'"))?;
            anyhow::ensure!(rotation <= 3, "rotation debe estar entre 0 y 3");
            cfg.rotation = rotation;

            send_calibration_and_test_label(sink, &cfg)?;
        }
    }
    Ok(cfg)
}

fn prompt_with_default(
    reader: &mut dyn BufRead,
    writer: &mut dyn Write,
    label: &str,
    default: &str,
) -> Result<String> {
    if default.is_empty() {
        write!(writer, "{label}: ")?;
    } else {
        write!(writer, "{label} [{default}]: ")?;
    }
    writer.flush()?;
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let trimmed = line.trim();
    if trimmed.is_empty() {
        Ok(default.to_string())
    } else {
        Ok(trimmed.to_string())
    }
}

fn slugify_store_code(name: &str) -> String {
    let slug: String = name
        .chars()
        .filter_map(|c| {
            if c.is_ascii_alphanumeric() {
                Some(c.to_ascii_lowercase())
            } else if c.is_whitespace() || c == '-' || c == '_' {
                Some('-')
            } else {
                None
            }
        })
        .collect();
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        "store-1".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware_probe::probe_hardware;
    use crate::legacy_discovery::mock_discovery_result;
    use std::io::Cursor;

    #[test]
    fn usb_epson_and_epl_queues_use_only_windows_names() {
        let mut hardware = HardwareProbeReport::default();
        for (name, port) in [("ZDesigner GC420t (EPL)", "USB001"), ("XP-80C", "LPT1:"),
            ("EPSON TM-T20II Receipt5", "USB002"), ("EPSON TM-T20II Receipt", "ESDPRT001")] {
            hardware.printers.push(crate::hardware_probe::DiscoveredPrinter {
                name: name.into(), port_name: port.into(), driver_name: name.into(),
                is_default: false, is_thermal_candidate: true,
            });
        }
        let name = "EPSON TM-T20II Receipt5";
        assert_eq!(preferred_epson(&hardware).as_deref(), Some(name));
        for input in ["3", "EPSON TM-T20II Receipt5 / USB002", "EPSON TM-T20II Receipt5 (USB002)"] {
            assert_eq!(resolve_queue(&hardware, input).unwrap(), name);
        }
        assert_eq!(select_label_queue(&hardware, &mut Cursor::new("\n"), &mut Vec::new()).unwrap().as_deref(), Some("ZDesigner GC420t (EPL)"));
        assert!(select_label_queue(&hardware, &mut Cursor::new("0\n"), &mut Vec::new()).unwrap().is_none());
    }

    #[test]
    fn label_test_uses_one_native_upce_job() {
        let mut sink = MockPrinterSink::new();
        send_test_label(&mut sink).unwrap();
        assert_eq!(sink.sent_jobs.len(), 1);
        let job = String::from_utf8_lossy(&sink.sent_jobs[0]);
        assert!(job.contains("B368,146,2,UE0,4,4,104,N,\"0023036\""));
        assert!(job.contains("$439"));
        assert!(job.ends_with("P1\n"));
    }

    #[test]
    fn non_interactive_mock_hardware_test_emits_escpos_and_drawer_kick() {
        let discovery = mock_discovery_result();
        let hw = probe_hardware(true);
        let cfg = resolve_wizard_config(&discovery, &hw, ConfigOverrides::default(), true, None)
            .unwrap();

        let (report, sink) = run_mock_hardware_tests(&cfg, true).unwrap();
        assert!(report.test_print_sent);
        assert!(report.drawer_kick_sent);
        assert!(report.drawer_confirmed);
        assert_eq!(report.scanned_barcode.as_deref(), Some("7501000001234"));
        assert_eq!(sink.sent_jobs.len(), 2);
        // Job 0: ESC @ + ESC t 2 (CP850) + Spanish ticket with ñ (0xA4)
        assert!(sink.sent_jobs[0].starts_with(&[0x1B, 0x40, 0x1B, 0x74, 2]));
        assert!(sink.sent_jobs[0].contains(&0xA4));
        // Job 1: Drawer kick ESC p 0 25 250
        assert_eq!(sink.sent_jobs[1], vec![0x1B, 0x70, 0x00, 25, 250]);
    }

    #[test]
    fn interactive_retry_drawer_kick_and_barcode_capture() {
        let discovery = mock_discovery_result();
        let hw = probe_hardware(true);
        let cfg = resolve_wizard_config(&discovery, &hw, ConfigOverrides::default(), true, None)
            .unwrap();

        let simulated_input = b"n\n1B 70 01 10 20\ns\n7509988776655\n";
        let mut reader = Cursor::new(&simulated_input[..]);
        let mut output = Vec::new();
        let mut sink = MockPrinterSink::new();

        let report =
            run_hardware_tests(&cfg, &mut sink, false, Some((&mut reader, &mut output))).unwrap();
        assert!(report.drawer_confirmed);
        assert_eq!(
            report.scanned_barcode.as_deref(),
            Some("7509988776655")
        );
        assert_eq!(report.drawer_kick_bytes, vec![0x1B, 0x70, 0x01, 0x10, 0x20]);
        assert_eq!(sink.sent_jobs.len(), 3);
    }

    #[test]
    fn default_master_url_is_empty_without_override() {
        let discovery = mock_discovery_result();
        let hw = probe_hardware(true);
        let cfg = resolve_wizard_config(&discovery, &hw, ConfigOverrides::default(), true, None)
            .unwrap();
        assert_eq!(cfg.master_api_url, "");
    }

    #[test]
    fn interactive_confirmation_accepts_overrides_and_skips_empty_url() {
        let discovery = mock_discovery_result();
        let hw = probe_hardware(true);
        let overrides = ConfigOverrides {
            store_name: Some("Tienda Norte".to_string()),
            store_code: Some("norte".to_string()),
            store_role: Some(StoreRole::Master),
            master_api_url: Some("https://master.example.ts.net:8443".to_string()),
            ..ConfigOverrides::default()
        };
        let simulated_enter = b"\n\n\n\n\n\n\n";
        let mut reader = Cursor::new(&simulated_enter[..]);
        let mut output = Vec::new();
        let cfg = resolve_wizard_config(
            &discovery,
            &hw,
            overrides,
            false,
            Some((&mut reader, &mut output)),
        )
        .unwrap();
        assert_eq!(cfg.store_name, "Tienda Norte");
        assert_eq!(cfg.store_code, "norte");
        assert_eq!(cfg.store_role, StoreRole::Master);
        assert_eq!(cfg.master_api_url, "https://master.example.ts.net:8443");
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("Valores preconfigurados"));
        assert!(text.contains("Tienda Norte"));
        assert!(text.contains("norte"));
        assert!(text.contains("master"));
        assert!(text.contains("https://master.example.ts.net:8443"));

        let empty_url_overrides = ConfigOverrides {
            master_api_url: Some(String::new()),
            ..ConfigOverrides::default()
        };
        let simulated_no_url = b"\n\n\n\n\n";
        let mut reader = Cursor::new(&simulated_no_url[..]);
        let mut output = Vec::new();
        let cfg_empty = resolve_wizard_config(
            &discovery,
            &hw,
            empty_url_overrides,
            false,
            Some((&mut reader, &mut output)),
        )
        .unwrap();
        assert_eq!(cfg_empty.master_api_url, "");
        assert_eq!(cfg_empty.bearer_token, None);
        let text_empty = String::from_utf8(output).unwrap();
        assert!(!text_empty.contains("URL Tailscale del servidor Master"));
        assert!(!text_empty.contains("Token Bearer"));
    }

    #[test]
    fn width_ruler_receipt_matches_columns_override() {
        let mut cfg = ReceiptConfig::default();
        cfg.paper_width = PaperWidth::Mm58;
        cfg.columns_override = Some(30);
        let bytes = build_spanish_test_receipt("Tienda", &cfg).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("Regla ancho (30 col):"));
        assert!(text.contains(".........|.........|.........|"));
        assert!(text.contains("123456789012345678901234567890"));
    }

    #[test]
    fn label_calibration_emits_border_and_upce_and_applies_adjustments() {
        let mut sink = MockPrinterSink::new();
        let input = b"n\n12\n-6\n13\n0\ns\n";
        let mut reader = Cursor::new(&input[..]);
        let mut out = Vec::new();
        let final_cfg = run_label_calibration(
            &mut sink,
            LabelPrinterConfig::default(),
            false,
            Some((&mut reader, &mut out)),
        )
        .unwrap();
        assert_eq!(final_cfg.x_offset_dots, 12);
        assert_eq!(final_cfg.y_offset_dots, -6);
        assert_eq!(final_cfg.darkness, 13);
        assert_eq!(final_cfg.rotation, 0);
        assert_eq!(sink.sent_jobs.len(), 4);
        let initial_upce = String::from_utf8_lossy(&sink.sent_jobs[1]);
        assert!(initial_upce.contains("B368,146,2,UE0,4,4,104,N,\"0023036\""));
        let tuned_cal = String::from_utf8_lossy(&sink.sent_jobs[2]);
        assert!(tuned_cal.contains("D13\n"));
        let tuned_upce = String::from_utf8_lossy(&sink.sent_jobs[3]);
        assert!(tuned_upce.contains("D13\n"));
        assert!(tuned_upce.contains("0023036"));
    }
}
