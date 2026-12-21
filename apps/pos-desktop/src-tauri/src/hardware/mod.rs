pub mod mock_sink;
pub mod win_spool;

use pos_core::escpos::{
    build_receipt_bytes, drawer_kick_bytes, DrawerKickConfig, PrinterSink, ReceiptConfig,
    ReceiptDocument,
};

pub use mock_sink::CapturingMockSink;
pub use win_spool::{SerialPrinterSink, WinSpoolSink};

#[derive(Clone, Debug)]
pub struct PrinterConfig {
    pub printer_name: String,
    pub serial_port: Option<String>,
    pub cash_drawer_enabled: bool,
    pub use_mock: bool,
    pub receipt: ReceiptConfig,
}

impl Default for PrinterConfig {
    fn default() -> Self {
        Self {
            printer_name: "MOCK".to_string(),
            serial_port: None,
            cash_drawer_enabled: true,
            use_mock: true,
            receipt: ReceiptConfig::default(),
        }
    }
}

pub fn render_receipt(
    doc: &ReceiptDocument,
    receipt_config: &ReceiptConfig,
    open_drawer: bool,
) -> Result<Vec<u8>, String> {
    let mut cfg = receipt_config.clone();
    cfg.open_drawer = open_drawer;
    build_receipt_bytes(doc, &cfg).map_err(|e| e.to_string())
}

pub fn render_drawer_kick() -> Vec<u8> {
    drawer_kick_bytes(&DrawerKickConfig::default()).unwrap_or_else(|_| vec![0x1B, 0x70, 0, 25, 250])
}

pub fn dispatch_bytes(
    cfg: &PrinterConfig,
    mock: &CapturingMockSink,
    bytes: &[u8],
) -> Result<(), String> {
    if cfg.use_mock
        || cfg.printer_name.eq_ignore_ascii_case("MOCK")
        || cfg.printer_name.trim().is_empty()
    {
        let mut sink = mock.clone();
        return sink.send(bytes).map_err(|e| e.to_string());
    }

    if let Some(port) = cfg.serial_port.as_deref().filter(|s| !s.trim().is_empty()) {
        let mut sink = SerialPrinterSink::new(port, 9600);
        return sink.send(bytes).map_err(|e| e.to_string());
    }

    #[cfg(windows)]
    {
        let mut sink = WinSpoolSink::new(&cfg.printer_name);
        return sink.send(bytes).map_err(|e| e.to_string());
    }

    #[cfg(not(windows))]
    {
        // Fallback on Linux desktop when WinSpool printer name is set without serial port:
        // record in mock sink so non-Windows dev environments don't crash on print.
        let mut sink = mock.clone();
        sink.send(bytes).map_err(|e| e.to_string())
    }
}

#[derive(Clone, Debug)]
pub struct LabelPrinterSettings {
    pub label_printer_name: String,
    pub use_mock: bool,
    pub config: pos_core::epl::LabelPrinterConfig,
}

impl Default for LabelPrinterSettings {
    fn default() -> Self {
        Self {
            label_printer_name: "MOCK".to_string(),
            use_mock: true,
            config: pos_core::epl::LabelPrinterConfig::default(),
        }
    }
}

pub fn dispatch_label_bytes(
    cfg: &LabelPrinterSettings,
    mock: &CapturingMockSink,
    bytes: &[u8],
) -> Result<(), String> {
    if cfg.use_mock
        || cfg.label_printer_name.eq_ignore_ascii_case("MOCK")
        || cfg.label_printer_name.trim().is_empty()
    {
        let mut sink = mock.clone();
        return sink.send(bytes).map_err(|e| e.to_string());
    }

    #[cfg(windows)]
    {
        let mut sink = WinSpoolSink::with_doc_name(&cfg.label_printer_name, "POS Barcode Label");
        return sink.send(bytes).map_err(|e| e.to_string());
    }

    #[cfg(not(windows))]
    {
        let mut sink = mock.clone();
        sink.send(bytes).map_err(|e| e.to_string())
    }
}
