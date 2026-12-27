use std::io::Write;
use std::time::Duration;

use pos_core::escpos::{EscPosError, PrinterSink};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalPrinterInfoDto {
    pub name: String,
    pub port_name: String,
    pub driver_name: String,
    pub is_default: bool,
    pub suggested_role: String,
    pub suggested_paper_width: Option<String>,
}

pub fn classify_printer_role(name: &str, driver_name: &str) -> &'static str {
    let combined = format!("{name} {driver_name}").to_ascii_lowercase();
    const LABEL_KEYWORDS: &[&str] = &[
        "zebra",
        "zdesigner",
        "gc420",
        "lp2824",
        "gk420",
        "epl",
        "tsc",
        "argox",
        "etiqueta",
    ];
    if LABEL_KEYWORDS.iter().any(|kw| combined.contains(kw)) {
        return "label";
    }
    const RECEIPT_KEYWORDS: &[&str] = &[
        "xprinter",
        "xp-58",
        "xp-80",
        "epson",
        "tm-t",
        "star",
        "bixolon",
        "pos-58",
        "pos-80",
        "thermal",
        "ticket",
        "recibo",
        "generic / text only",
    ];
    if RECEIPT_KEYWORDS.iter().any(|kw| combined.contains(kw)) {
        return "receipt";
    }
    "other"
}

pub fn suggest_paper_width(name: &str, driver_name: &str) -> Option<&'static str> {
    let combined = format!("{name} {driver_name}").to_ascii_lowercase();
    if combined.contains("58") {
        Some("mm58")
    } else if combined.contains("80") {
        Some("mm80")
    } else {
        None
    }
}

pub fn sort_local_printers(printers: &mut [LocalPrinterInfoDto]) {
    fn role_rank(role: &str) -> u8 {
        match role {
            "receipt" => 0,
            "label" => 1,
            _ => 2,
        }
    }
    printers.sort_by(|a, b| {
        (!a.is_default)
            .cmp(&(!b.is_default))
            .then_with(|| role_rank(&a.suggested_role).cmp(&role_rank(&b.suggested_role)))
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
            .then_with(|| {
                a.port_name
                    .to_ascii_lowercase()
                    .cmp(&b.port_name.to_ascii_lowercase())
            })
    });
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

#[cfg(windows)]
fn get_default_printer_name() -> Option<String> {
    use windows_sys::Win32::Graphics::Printing::GetDefaultPrinterW;

    let mut needed: u32 = 0;
    unsafe {
        GetDefaultPrinterW(std::ptr::null_mut(), &mut needed);
    }
    if needed == 0 {
        return None;
    }
    let mut buf = vec![0u16; needed as usize];
    let ok = unsafe { GetDefaultPrinterW(buf.as_mut_ptr(), &mut needed) };
    if ok == 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let name = String::from_utf16_lossy(&buf[..end]).trim().to_string();
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

#[cfg(windows)]
pub fn enumerate_local_printers() -> Result<Vec<LocalPrinterInfoDto>, String> {
    use windows_sys::Win32::Graphics::Printing::{
        EnumPrintersW, PRINTER_ENUM_CONNECTIONS, PRINTER_ENUM_LOCAL, PRINTER_INFO_2W,
    };

    const PRINTER_ATTRIBUTE_DEFAULT: u32 = 0x0000_0004;

    let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
    let mut needed: u32 = 0;
    let mut returned: u32 = 0;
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

    let default_name = get_default_printer_name();
    let infos = unsafe {
        std::slice::from_raw_parts(buffer.as_ptr().cast::<PRINTER_INFO_2W>(), returned as usize)
    };

    let mut printers = Vec::with_capacity(infos.len());
    for info in infos {
        let name = wide_ptr_to_string(info.pPrinterName);
        if name.trim().is_empty() {
            continue;
        }
        let port_name = wide_ptr_to_string(info.pPortName);
        let driver_name = wide_ptr_to_string(info.pDriverName);
        let is_default = default_name
            .as_deref()
            .map(|d| d.eq_ignore_ascii_case(&name))
            .unwrap_or_else(|| (info.Attributes & PRINTER_ATTRIBUTE_DEFAULT) != 0);
        let suggested_role = classify_printer_role(&name, &driver_name).to_string();
        let suggested_paper_width = suggest_paper_width(&name, &driver_name).map(str::to_string);

        printers.push(LocalPrinterInfoDto {
            name,
            port_name,
            driver_name,
            is_default,
            suggested_role,
            suggested_paper_width,
        });
    }

    sort_local_printers(&mut printers);
    Ok(printers)
}

#[cfg(not(windows))]
pub fn enumerate_local_printers() -> Result<Vec<LocalPrinterInfoDto>, String> {
    Ok(Vec::new())
}

/// Sends raw ESC/POS bytes to a Windows printer queue via WinSpool (`OpenPrinterW`/`WritePrinter`).
#[cfg(windows)]
pub struct WinSpoolSink {
    printer_name: String,
    doc_name: String,
}

#[cfg(windows)]
impl WinSpoolSink {
    pub fn new(printer_name: impl Into<String>) -> Self {
        Self::with_doc_name(printer_name, "POS Receipt")
    }

    pub fn with_doc_name(printer_name: impl Into<String>, doc_name: impl Into<String>) -> Self {
        Self {
            printer_name: printer_name.into(),
            doc_name: doc_name.into(),
        }
    }
}

#[cfg(windows)]
impl PrinterSink for WinSpoolSink {
    fn send(&mut self, bytes: &[u8]) -> Result<(), EscPosError> {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::Graphics::Printing::{
            ClosePrinter, EndDocPrinter, EndPagePrinter, OpenPrinterW, StartDocPrinterW,
            StartPagePrinter, WritePrinter, DOC_INFO_1W,
        };

        let wide_name: Vec<u16> = OsStr::new(&self.printer_name)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut handle: HANDLE = null_mut();
        let ok = unsafe { OpenPrinterW(wide_name.as_ptr(), &mut handle, null()) };
        if ok == 0 || handle.is_null() {
            return Err(EscPosError::SinkError(format!(
                "OpenPrinterW failed for '{}'",
                self.printer_name
            )));
        }

        let mut doc_name: Vec<u16> = OsStr::new(&self.doc_name)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut datatype: Vec<u16> = OsStr::new("RAW")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let doc_info = DOC_INFO_1W {
            pDocName: doc_name.as_mut_ptr(),
            pOutputFile: null_mut(),
            pDatatype: datatype.as_mut_ptr(),
        };

        let job = unsafe { StartDocPrinterW(handle, 1, &doc_info) };
        if job == 0 {
            unsafe { ClosePrinter(handle) };
            return Err(EscPosError::SinkError(
                "StartDocPrinterW failed".to_string(),
            ));
        }

        let page_ok = unsafe { StartPagePrinter(handle) };
        if page_ok == 0 {
            unsafe {
                EndDocPrinter(handle);
                ClosePrinter(handle);
            }
            return Err(EscPosError::SinkError(
                "StartPagePrinter failed".to_string(),
            ));
        }

        let mut written: u32 = 0;
        let write_ok = unsafe {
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
            ClosePrinter(handle);
        }

        if write_ok == 0 || written as usize != bytes.len() {
            return Err(EscPosError::SinkError(
                "WritePrinter failed or wrote partial bytes".to_string(),
            ));
        }
        Ok(())
    }
}

/// Non-Windows stub for WinSpoolSink so cross-platform compilation stays clean.
#[cfg(not(windows))]
pub struct WinSpoolSink {
    printer_name: String,
    doc_name: String,
}

#[cfg(not(windows))]
impl WinSpoolSink {
    pub fn new(printer_name: impl Into<String>) -> Self {
        Self::with_doc_name(printer_name, "POS Receipt")
    }

    pub fn with_doc_name(printer_name: impl Into<String>, doc_name: impl Into<String>) -> Self {
        Self {
            printer_name: printer_name.into(),
            doc_name: doc_name.into(),
        }
    }
}

#[cfg(not(windows))]
impl PrinterSink for WinSpoolSink {
    fn send(&mut self, _bytes: &[u8]) -> Result<(), EscPosError> {
        Err(EscPosError::SinkError(format!(
            "WinSpool is only supported on Windows (printer '{}', doc '{}')",
            self.printer_name, self.doc_name
        )))
    }
}

/// Serial COM port helper for ESC/POS printers or cash drawer kick cables.
pub struct SerialPrinterSink {
    port_name: String,
    baud_rate: u32,
}

impl SerialPrinterSink {
    pub fn new(port_name: impl Into<String>, baud_rate: u32) -> Self {
        Self {
            port_name: port_name.into(),
            baud_rate,
        }
    }
}

impl PrinterSink for SerialPrinterSink {
    fn send(&mut self, bytes: &[u8]) -> Result<(), EscPosError> {
        let mut port = serialport::new(&self.port_name, self.baud_rate)
            .timeout(Duration::from_millis(1500))
            .open()
            .map_err(|e| {
                EscPosError::SinkError(format!(
                    "Failed to open serial port '{}': {e}",
                    self.port_name
                ))
            })?;
        port.write_all(bytes).map_err(|e| {
            EscPosError::SinkError(format!(
                "Failed writing to serial port '{}': {e}",
                self.port_name
            ))
        })?;
        let _ = port.flush();
        Ok(())
    }
}
