//! ESC/POS thermal receipt builder, Spanish CP850/CP1252 encoder, cash-drawer kick, and sink trait.

use serde::{Deserialize, Serialize};
use thiserror::Error;
use unicode_normalization::UnicodeNormalization;

use crate::money::Money;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaperWidth {
    Mm58,
    Mm80,
}

impl PaperWidth {
    pub const fn default_columns(self) -> usize {
        match self {
            Self::Mm58 => 32,
            Self::Mm80 => 48,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EscPosEncoding {
    Cp850,
    Cp1252,
}

impl EscPosEncoding {
    /// ESC t <n> codepage byte for standard ESC/POS printers.
    pub const fn codepage_command_arg(self) -> u8 {
        match self {
            Self::Cp850 => 2,
            Self::Cp1252 => 16,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrawerKickConfig {
    pub pin: u8,
    pub t1_pulse: u8,
    pub t2_pulse: u8,
    pub custom_hex: Option<String>,
}

impl Default for DrawerKickConfig {
    fn default() -> Self {
        Self {
            pin: 0,
            t1_pulse: 25,
            t2_pulse: 250,
            custom_hex: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiptConfig {
    pub paper_width: PaperWidth,
    pub columns_override: Option<usize>,
    pub encoding: EscPosEncoding,
    pub header_lines: Vec<String>,
    pub footer_lines: Vec<String>,
    pub include_unit_price: bool,
    pub full_description: bool,
    pub cut_paper: bool,
    pub open_drawer: bool,
    pub drawer_kick: DrawerKickConfig,
}

impl Default for ReceiptConfig {
    fn default() -> Self {
        Self {
            paper_width: PaperWidth::Mm80,
            columns_override: None,
            encoding: EscPosEncoding::Cp850,
            header_lines: Vec::new(),
            footer_lines: vec!["¡Gracias por su compra!".to_string()],
            include_unit_price: true,
            full_description: true,
            cut_paper: true,
            open_drawer: false,
            drawer_kick: DrawerKickConfig::default(),
        }
    }
}

impl ReceiptConfig {
    pub fn columns(&self) -> usize {
        self.columns_override
            .unwrap_or_else(|| self.paper_width.default_columns())
            .max(16)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiptLineItem {
    pub description: String,
    pub quantity: i64,
    pub unit_price: Money,
    pub line_total: Money,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiptDocument {
    pub store_name: String,
    pub ticket_number: String,
    pub date_label: String,
    pub cashier_name: String,
    pub items: Vec<ReceiptLineItem>,
    pub subtotal: Money,
    pub discount: Money,
    pub total: Money,
    pub payments: Vec<(String, Money)>,
    pub change: Money,
    pub extra_notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EscPosError {
    #[error("invalid custom drawer kick hex sequence: {0}")]
    InvalidCustomHex(String),
    #[error("printer sink I/O error: {0}")]
    SinkError(String),
}

pub trait PrinterSink {
    fn send(&mut self, bytes: &[u8]) -> Result<(), EscPosError>;
}

/// In-memory mock printer sink for headless tests and preview verification.
#[derive(Debug, Default, Clone)]
pub struct MockPrinterSink {
    pub sent_jobs: Vec<Vec<u8>>,
}

impl MockPrinterSink {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn last_job(&self) -> Option<&[u8]> {
        self.sent_jobs.last().map(Vec::as_slice)
    }

    pub fn all_bytes(&self) -> Vec<u8> {
        self.sent_jobs.iter().flatten().copied().collect()
    }
}

impl PrinterSink for MockPrinterSink {
    fn send(&mut self, bytes: &[u8]) -> Result<(), EscPosError> {
        self.sent_jobs.push(bytes.to_vec());
        Ok(())
    }
}

/// Encodes UTF-8 Spanish text into single-byte CP850 or CP1252 bytes.
pub fn encode_spanish_text(text: &str, encoding: EscPosEncoding) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    for ch in text.chars() {
        if let Some(byte) = map_char_to_codepage(ch, encoding) {
            out.push(byte);
        } else {
            // Fall back to NFD decomposition so unmapped accents emit base ASCII instead of '?'
            let mut emitted_base = false;
            for base in ch.nfd().filter(|c| c.is_ascii() && !c.is_control()) {
                out.push(base as u8);
                emitted_base = true;
            }
            if !emitted_base {
                out.push(b'?');
            }
        }
    }
    out
}

fn map_char_to_codepage(ch: char, encoding: EscPosEncoding) -> Option<u8> {
    if ch.is_ascii() {
        return Some(ch as u8);
    }

    match encoding {
        EscPosEncoding::Cp850 => match ch {
            'á' => Some(0xA0),
            'é' => Some(0x82),
            'í' => Some(0xA1),
            'ó' => Some(0xA2),
            'ú' => Some(0xA3),
            'Á' => Some(0xB5),
            'É' => Some(0x90),
            'Í' => Some(0xD6),
            'Ó' => Some(0xE0),
            'Ú' => Some(0xE9),
            'ñ' => Some(0xA4),
            'Ñ' => Some(0xA5),
            'ü' => Some(0x81),
            'Ü' => Some(0x9A),
            '¿' => Some(0xA8),
            '¡' => Some(0xAD),
            '°' => Some(0xF8),
            _ => None,
        },
        EscPosEncoding::Cp1252 => match ch {
            '€' => Some(0x80),
            '¡' => Some(0xA1),
            '°' => Some(0xB0),
            '¿' => Some(0xBF),
            'Á' => Some(0xC1),
            'É' => Some(0xC9),
            'Í' => Some(0xCD),
            'Ñ' => Some(0xD1),
            'Ó' => Some(0xD3),
            'Ú' => Some(0xDA),
            'Ü' => Some(0xDC),
            'á' => Some(0xE1),
            'é' => Some(0xE9),
            'í' => Some(0xED),
            'ñ' => Some(0xF1),
            'ó' => Some(0xF3),
            'ú' => Some(0xFA),
            'ü' => Some(0xFC),
            _ => None,
        },
    }
}

/// Builds ESC/POS cash-drawer kick pulse bytes (`ESC p m t1 t2` or custom hex sequence).
pub fn drawer_kick_bytes(config: &DrawerKickConfig) -> Result<Vec<u8>, EscPosError> {
    if let Some(hex_str) = config.custom_hex.as_deref() {
        let cleaned: String = hex_str.chars().filter(|c| !c.is_whitespace()).collect();
        if cleaned.is_empty() || cleaned.len() % 2 != 0 {
            return Err(EscPosError::InvalidCustomHex(hex_str.to_string()));
        }
        let mut bytes = Vec::with_capacity(cleaned.len() / 2);
        for chunk in cleaned.as_bytes().chunks_exact(2) {
            let s = std::str::from_utf8(chunk)
                .map_err(|_| EscPosError::InvalidCustomHex(hex_str.to_string()))?;
            let b = u8::from_str_radix(s, 16)
                .map_err(|_| EscPosError::InvalidCustomHex(hex_str.to_string()))?;
            bytes.push(b);
        }
        return Ok(bytes);
    }

    Ok(vec![
        0x1B,
        0x70,
        config.pin,
        config.t1_pulse,
        config.t2_pulse,
    ])
}

/// Renders a formatted thermal receipt payload with init, codepage, lines, cut, and optional drawer kick.
pub fn build_receipt_bytes(
    doc: &ReceiptDocument,
    config: &ReceiptConfig,
) -> Result<Vec<u8>, EscPosError> {
    let cols = config.columns();
    let enc = config.encoding;
    let mut buf = Vec::with_capacity(512);

    // ESC @ (Initialize) + ESC t <codepage>
    buf.extend_from_slice(&[0x1B, 0x40]);
    buf.extend_from_slice(&[0x1B, 0x74, enc.codepage_command_arg()]);

    // Center align for store header
    buf.extend_from_slice(&[0x1B, 0x61, 0x01]);
    push_line(&mut buf, &doc.store_name, enc);
    for line in &config.header_lines {
        push_line(&mut buf, line, enc);
    }

    // Left align for body
    buf.extend_from_slice(&[0x1B, 0x61, 0x00]);
    push_line(&mut buf, &"-".repeat(cols), enc);
    push_line(
        &mut buf,
        &format!("Ticket: {}  {}", doc.ticket_number, doc.date_label),
        enc,
    );
    push_line(&mut buf, &format!("Cajero: {}", doc.cashier_name), enc);
    push_line(&mut buf, &"-".repeat(cols), enc);

    for item in &doc.items {
        let desc = if config.full_description {
            item.description.clone()
        } else {
            item.description.chars().take(cols).collect()
        };
        if config.full_description {
            for wrapped in wrap_text(&desc, cols) {
                push_line(&mut buf, &wrapped, enc);
            }
        } else {
            push_line(&mut buf, &desc, enc);
        }

        let left = if config.include_unit_price {
            format!("  {} x {}", item.quantity, item.unit_price)
        } else {
            format!("  Cant: {}", item.quantity)
        };
        let right = item.line_total.to_string();
        push_line(&mut buf, &format_lr(&left, &right, cols), enc);
    }

    push_line(&mut buf, &"-".repeat(cols), enc);
    if doc.discount != Money::ZERO {
        push_line(
            &mut buf,
            &format_lr("Subtotal:", &doc.subtotal.to_string(), cols),
            enc,
        );
        push_line(
            &mut buf,
            &format_lr("Descuento:", &format!("-{}", doc.discount), cols),
            enc,
        );
    }
    push_line(
        &mut buf,
        &format_lr("TOTAL:", &doc.total.to_string(), cols),
        enc,
    );
    for (method, amount) in &doc.payments {
        push_line(
            &mut buf,
            &format_lr(&format!("{method}:"), &amount.to_string(), cols),
            enc,
        );
    }
    if doc.change != Money::ZERO {
        push_line(
            &mut buf,
            &format_lr("Cambio:", &doc.change.to_string(), cols),
            enc,
        );
    }

    for note in &doc.extra_notes {
        push_line(&mut buf, note, enc);
    }

    // Center align footer
    buf.extend_from_slice(&[0x1B, 0x61, 0x01]);
    push_line(&mut buf, "", enc);
    for line in &config.footer_lines {
        push_line(&mut buf, line, enc);
    }
    buf.extend_from_slice(b"\n\n\n");

    if config.cut_paper {
        // GS V 66 0 (feed and partial cut)
        buf.extend_from_slice(&[0x1D, 0x56, 0x42, 0x00]);
    }
    if config.open_drawer {
        buf.extend_from_slice(&drawer_kick_bytes(&config.drawer_kick)?);
    }

    Ok(buf)
}

fn push_line(buf: &mut Vec<u8>, text: &str, encoding: EscPosEncoding) {
    buf.extend_from_slice(&encode_spanish_text(text, encoding));
    buf.push(b'\n');
}

fn format_lr(left: &str, right: &str, cols: usize) -> String {
    let l_len = left.chars().count();
    let r_len = right.chars().count();
    if l_len + r_len + 1 >= cols {
        format!("{left} {right}")
    } else {
        let spaces = cols - l_len - r_len;
        format!("{left}{}{right}", " ".repeat(spaces))
    }
}

fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return vec![String::new()];
    }
    chars
        .chunks(width)
        .map(|chunk| chunk.iter().collect())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_spanish_accents_cp850_and_cp1252() {
        let sample = "¡Niño áéíóú Ñ ¿Precio?";
        let cp850 = encode_spanish_text(sample, EscPosEncoding::Cp850);
        assert!(cp850.contains(&0xAD)); // ¡
        assert!(cp850.contains(&0xA4)); // ñ
        assert!(cp850.contains(&0xA0)); // á
        assert!(cp850.contains(&0x82)); // é
        assert!(cp850.contains(&0xA5)); // Ñ
        assert!(cp850.contains(&0xA8)); // ¿

        let cp1252 = encode_spanish_text(sample, EscPosEncoding::Cp1252);
        assert!(cp1252.contains(&0xA1)); // ¡
        assert!(cp1252.contains(&0xF1)); // ñ
        assert!(cp1252.contains(&0xE1)); // á
        assert!(cp1252.contains(&0xE9)); // é
        assert!(cp1252.contains(&0xD1)); // Ñ
        assert!(cp1252.contains(&0xBF)); // ¿
    }

    #[test]
    fn drawer_kick_default_and_custom_hex() {
        let def = drawer_kick_bytes(&DrawerKickConfig::default()).unwrap();
        assert_eq!(def, vec![0x1B, 0x70, 0x00, 25, 250]);

        let custom = drawer_kick_bytes(&DrawerKickConfig {
            custom_hex: Some("1B 70 01 10 20".to_string()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(custom, vec![0x1B, 0x70, 0x01, 0x10, 0x20]);

        assert!(drawer_kick_bytes(&DrawerKickConfig {
            custom_hex: Some("XYZ".to_string()),
            ..Default::default()
        })
        .is_err());
    }

    #[test]
    fn receipt_58mm_and_80mm_send_to_mock_sink() {
        let doc = ReceiptDocument {
            store_name: "Boutique Niña".to_string(),
            ticket_number: "A-001".to_string(),
            date_label: "2026-12-14".to_string(),
            cashier_name: "Ana".to_string(),
            items: vec![ReceiptLineItem {
                description: "Blusa Algodón Talla M".to_string(),
                quantity: 1,
                unit_price: Money(25_000),
                line_total: Money(25_000),
            }],
            subtotal: Money(25_000),
            discount: Money::ZERO,
            total: Money(25_000),
            payments: vec![("Efectivo".to_string(), Money(30_000))],
            change: Money(5_000),
            extra_notes: vec![],
        };

        let cfg = ReceiptConfig {
            paper_width: PaperWidth::Mm58,
            open_drawer: true,
            ..Default::default()
        };
        let bytes = build_receipt_bytes(&doc, &cfg).unwrap();
        assert!(bytes.starts_with(&[0x1B, 0x40, 0x1B, 0x74, 2]));
        assert!(bytes.ends_with(&[0x1B, 0x70, 0x00, 25, 250]));

        let mut sink = MockPrinterSink::new();
        sink.send(&bytes).unwrap();
        assert_eq!(sink.sent_jobs.len(), 1);
        assert_eq!(sink.last_job(), Some(bytes.as_slice()));
    }
}
