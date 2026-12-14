//! Hardware enumeration for printers (Win32 Print Spooler) and serial/USB ports (`serialport`).

use serde::{Deserialize, Serialize};
use serialport::SerialPortType;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredPrinter {
    pub name: String,
    pub port_name: String,
    pub driver_name: String,
    pub is_default: bool,
    pub is_thermal_candidate: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredSerialPort {
    pub port_name: String,
    pub port_type: String,
    pub description: Option<String>,
    pub manufacturer: Option<String>,
    pub vid_pid: Option<String>,
    pub likely_role: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareProbeReport {
    pub printers: Vec<DiscoveredPrinter>,
    pub serial_ports: Vec<DiscoveredSerialPort>,
    pub hid_keyboard_scanner_supported: bool,
    pub mock_mode: bool,
    pub notes: Vec<String>,
}

/// Probes local printers and serial/USB ports (or returns simulated devices when `mock` is true).
pub fn probe_hardware(mock: bool) -> HardwareProbeReport {
    if mock {
        return mock_hardware_report();
    }

    let mut report = HardwareProbeReport {
        hid_keyboard_scanner_supported: true,
        mock_mode: false,
        ..Default::default()
    };

    match enumerate_printers() {
        Ok(printers) => report.printers = printers,
        Err(note) => report.notes.push(note),
    }

    match enumerate_serial_ports() {
        Ok(ports) => report.serial_ports = ports,
        Err(note) => report.notes.push(note),
    }

    report
}

/// Deterministic hardware report for `--mock` mode and automated tests.
pub fn mock_hardware_report() -> HardwareProbeReport {
    HardwareProbeReport {
        printers: vec![
            DiscoveredPrinter {
                name: "EPSON TM-T20III".to_string(),
                port_name: "USB001".to_string(),
                driver_name: "EPSON Advanced Printer Driver".to_string(),
                is_default: true,
                is_thermal_candidate: true,
            },
            DiscoveredPrinter {
                name: "Star TSP100 (58mm)".to_string(),
                port_name: "USB002".to_string(),
                driver_name: "Star TSP100 Cutter".to_string(),
                is_default: false,
                is_thermal_candidate: true,
            },
        ],
        serial_ports: vec![
            DiscoveredSerialPort {
                port_name: "COM3".to_string(),
                port_type: "USB".to_string(),
                description: Some("Honeywell Voyager USB Serial Scanner".to_string()),
                manufacturer: Some("Honeywell".to_string()),
                vid_pid: Some("0C2E:0B6A".to_string()),
                likely_role: "barcode_scanner".to_string(),
            },
            DiscoveredSerialPort {
                port_name: "COM4".to_string(),
                port_type: "USB".to_string(),
                description: Some("USB-SERIAL CH340".to_string()),
                manufacturer: Some("wch.cn".to_string()),
                vid_pid: Some("1A86:7523".to_string()),
                likely_role: "thermal_printer_or_scanner".to_string(),
            },
        ],
        hid_keyboard_scanner_supported: true,
        mock_mode: true,
        notes: vec!["mock: simulated Win32 Print Spooler & COM ports".to_string()],
    }
}

/// Enumerates COM/USB/Bluetooth/PCI serial ports via `serialport`.
pub fn enumerate_serial_ports() -> Result<Vec<DiscoveredSerialPort>, String> {
    let ports =
        serialport::available_ports().map_err(|e| format!("serialport enumeration failed: {e}"))?;
    let mut out = Vec::with_capacity(ports.len());

    for port in ports {
        let (port_type, description, manufacturer, vid_pid) = match port.port_type {
            SerialPortType::UsbPort(info) => (
                "USB".to_string(),
                info.product,
                info.manufacturer,
                Some(format!("{:04X}:{:04X}", info.vid, info.pid)),
            ),
            SerialPortType::PciPort => ("PCI".to_string(), None, None, None),
            SerialPortType::BluetoothPort => ("Bluetooth".to_string(), None, None, None),
            SerialPortType::Unknown => ("Unknown".to_string(), None, None, None),
        };

        let likely_role = classify_serial_role(
            description.as_deref().unwrap_or(""),
            manufacturer.as_deref().unwrap_or(""),
        );

        out.push(DiscoveredSerialPort {
            port_name: port.port_name,
            port_type,
            description,
            manufacturer,
            vid_pid,
            likely_role,
        });
    }

    Ok(out)
}

fn classify_serial_role(description: &str, manufacturer: &str) -> String {
    let combined = format!("{description} {manufacturer}").to_ascii_lowercase();
    if combined.contains("scanner")
        || combined.contains("honeywell")
        || combined.contains("zebra")
        || combined.contains("symbol")
        || combined.contains("datalogic")
    {
        "barcode_scanner".to_string()
    } else if combined.contains("epson")
        || combined.contains("star")
        || combined.contains("bixolon")
        || combined.contains("thermal")
        || combined.contains("pos")
    {
        "thermal_printer".to_string()
    } else {
        "serial_peripheral".to_string()
    }
}

pub fn is_thermal_printer_name(name: &str, driver: &str, port: &str) -> bool {
    let combined = format!("{name} {driver} {port}").to_ascii_lowercase();
    combined.contains("tm-")
        || combined.contains("epson")
        || combined.contains("star")
        || combined.contains("bixolon")
        || combined.contains("xprinter")
        || combined.contains("58")
        || combined.contains("80")
        || combined.contains("pos")
        || combined.contains("ticket")
        || combined.contains("thermal")
        || combined.contains("termica")
}

#[cfg(windows)]
fn enumerate_printers() -> Result<Vec<DiscoveredPrinter>, String> {
    use windows_sys::Win32::Graphics::Printing::{
        EnumPrintersW, PRINTER_ENUM_CONNECTIONS, PRINTER_ENUM_LOCAL, PRINTER_INFO_2W,
    };

    const PRINTER_ATTRIBUTE_DEFAULT: u32 = 0x0000_0004;

    let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
    let mut needed = 0u32;
    let mut returned = 0u32;

    unsafe {
        EnumPrintersW(
            flags,
            std::ptr::null(),
            2,
            std::ptr::null_mut(),
            0,
            &mut needed,
            &mut returned,
        );
    }

    if needed == 0 {
        return Ok(Vec::new());
    }

    let mut buffer = vec![0u8; needed as usize];
    let ok = unsafe {
        EnumPrintersW(
            flags,
            std::ptr::null(),
            2,
            buffer.as_mut_ptr(),
            needed,
            &mut needed,
            &mut returned,
        )
    };
    if ok == 0 {
        return Err("Win32 EnumPrintersW failed".to_string());
    }

    let infos = unsafe {
        std::slice::from_raw_parts(buffer.as_ptr().cast::<PRINTER_INFO_2W>(), returned as usize)
    };

    let mut printers = Vec::with_capacity(infos.len());
    for info in infos {
        let name = wide_ptr_to_string(info.pPrinterName);
        if name.is_empty() {
            continue;
        }
        let port_name = wide_ptr_to_string(info.pPortName);
        let driver_name = wide_ptr_to_string(info.pDriverName);
        let is_default = (info.Attributes & PRINTER_ATTRIBUTE_DEFAULT) != 0;
        let is_thermal_candidate = is_thermal_printer_name(&name, &driver_name, &port_name);

        printers.push(DiscoveredPrinter {
            name,
            port_name,
            driver_name,
            is_default,
            is_thermal_candidate,
        });
    }

    Ok(printers)
}

#[cfg(windows)]
fn wide_ptr_to_string(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    unsafe {
        while *ptr.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    }
}

#[cfg(not(windows))]
fn enumerate_printers() -> Result<Vec<DiscoveredPrinter>, String> {
    Err("Win32 Print Spooler unavailable on non-Windows host (use --mock or --printer)".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_hardware_probe_returns_printers_and_ports() {
        let report = probe_hardware(true);
        assert!(report.mock_mode);
        assert!(report.hid_keyboard_scanner_supported);
        assert_eq!(report.printers.len(), 2);
        assert!(report.printers[0].is_thermal_candidate);
        assert_eq!(report.serial_ports.len(), 2);
        assert_eq!(report.serial_ports[0].likely_role, "barcode_scanner");
    }

    #[test]
    fn thermal_printer_classifier_detects_common_models() {
        assert!(is_thermal_printer_name("EPSON TM-T20III", "APD", "USB001"));
        assert!(!is_thermal_printer_name(
            "Microsoft Print to PDF",
            "MS PDF",
            "PORTPROMPT:"
        ));
    }
}
