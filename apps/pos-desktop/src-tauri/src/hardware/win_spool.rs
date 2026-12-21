use std::io::Write;
use std::time::Duration;

use pos_core::escpos::{EscPosError, PrinterSink};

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
