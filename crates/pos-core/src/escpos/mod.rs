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

/// Resolve customer-facing branch details without changing the store's business identity.
pub fn receipt_location<'a>(name: &'a str, code: &str) -> &'a str {
    const BLANCO: &str = "Blanco 223 Sur, Centro, Torreón";
    const JUAREZ: &str = "Juárez 210 Ote., Gómez Palacio";
    const CARRANZA: &str = "Outlet Carranza 1363 Pte., Torreón";

    let normalized: String = name
        .nfd()
        .filter(char::is_ascii)
        .collect::<String>()
        .to_lowercase();
    if normalized.contains("carranza") || normalized.contains("outlet") {
        return CARRANZA;
    }
    if normalized.contains("gomez palacio") || normalized.contains("juarez") {
        return JUAREZ;
    }
    if normalized.contains("blanco") || normalized.contains("torreon centro") {
        return BLANCO;
    }
    for key in [code, name] {
        let key: String = key.chars().filter(char::is_ascii_alphanumeric).collect();
        match key.to_ascii_lowercase().as_str() {
            "master" | "master01" | "store1" | "tienda1" | "tiendaprincipal" => return BLANCO,
            "store2" | "store02" | "tienda2" | "sucursal2" => return JUAREZ,
            "store3" | "store03" | "tienda3" | "sucursal3" => return CARRANZA,
            _ => {}
        }
    }
    name
}

// Binary PBM (P4) and ESC/POS GS v 0 both pack black pixels MSB first.
// Regenerate from fersal/ad_studio/primitives/logos/fersal_black.svg with:
// rsvg-convert -w 168 -b white fersal_black.svg | magick - -threshold 55% pbm:fersal-168.pbm
// Repeat at 120 dots for narrow rolls. No image decoder is needed on the register.
fn print_logo(buf: &mut Vec<u8>, width: PaperWidth) {
    let (image, header, stride, rows): (&[u8], &[u8], u8, u8) = match width {
        PaperWidth::Mm58 => (include_bytes!("fersal-120.pbm"), b"P4\n120 94\n", 15, 94),
        PaperWidth::Mm80 => (include_bytes!("fersal-168.pbm"), b"P4\n168 131\n", 21, 131),
    };
    let pixels = &image[header.len()..];
    debug_assert!(image.starts_with(header));
    debug_assert_eq!(pixels.len(), usize::from(stride) * usize::from(rows));
    buf.extend_from_slice(&[0x1d, b'v', b'0', 0, stride, 0, rows, 0]);
    buf.extend_from_slice(pixels);
}

/// Design B: centered brand, line totals next to descriptions, and an enlarged grand total.
pub fn build_receipt_bytes(
    doc: &ReceiptDocument,
    config: &ReceiptConfig,
) -> Result<Vec<u8>, EscPosError> {
    let cols = config.columns();
    let enc = config.encoding;
    let mut buf = Vec::with_capacity(4096);
    const CENTER: &[u8] = b"\x1ba\x01";
    const LEFT: &[u8] = b"\x1ba\x00";
    const BOLD: &[u8] = b"\x1bE\x01";
    const NORMAL: &[u8] = b"\x1bE\x00";

    buf.extend_from_slice(&[0x1b, b'@', 0x1b, b't', enc.codepage_command_arg()]);
    buf.extend_from_slice(CENTER);
    print_logo(&mut buf, config.paper_width);
    buf.extend_from_slice(BOLD);
    push_wrapped(&mut buf, "JEANS FABRICANTES", cols, enc);
    buf.extend_from_slice(NORMAL);
    push_wrapped(&mut buf, &doc.store_name, cols, enc);
    for line in &config.header_lines {
        push_wrapped(&mut buf, line, cols, enc);
    }
    let hours = "Lun a sáb 10:00 a 20:00";
    let sunday = "Dom 10:00 a 15:00";
    let schedule = format!("{hours} | {sunday}");
    if schedule.chars().count() <= cols {
        push_line(&mut buf, &schedule, enc);
    } else {
        push_wrapped(&mut buf, hours, cols, enc);
        push_wrapped(&mut buf, sunday, cols, enc);
    }

    buf.extend_from_slice(LEFT);
    let rule = "-".repeat(cols);
    push_line(&mut buf, &rule, enc);
    buf.extend_from_slice(BOLD);
    push_pair(
        &mut buf,
        &format!("Folio {}", doc.ticket_number),
        &doc.date_label,
        cols,
        enc,
    );
    buf.extend_from_slice(NORMAL);
    push_pair(&mut buf, "Cajero", &doc.cashier_name, cols, enc);
    push_line(&mut buf, &rule, enc);

    let mut count = 0_i128;
    for item in &doc.items {
        count += i128::from(item.quantity);
        let price = receipt_money(item.line_total);
        let description: String = if config.full_description {
            item.description.clone()
        } else {
            item.description.chars().take(cols).collect()
        };
        buf.extend_from_slice(BOLD);
        push_pair(&mut buf, &description, &price, cols, enc);
        buf.extend_from_slice(NORMAL);
        let detail = if config.include_unit_price {
            format!("{} x {}", item.quantity, receipt_money(item.unit_price))
        } else {
            format!("Cant: {}", item.quantity)
        };
        push_wrapped(&mut buf, &detail, cols, enc);
    }
    let noun = if count == 1 {
        "artículo"
    } else {
        "artículos"
    };
    push_wrapped(&mut buf, &format!("{count} {noun}"), cols, enc);
    push_line(&mut buf, &rule, enc);
    if doc.discount != Money::ZERO {
        push_pair(
            &mut buf,
            "Subtotal",
            &receipt_money(doc.subtotal),
            cols,
            enc,
        );
        push_pair(
            &mut buf,
            "Descuento",
            &format!("-{}", receipt_money(doc.discount)),
            cols,
            enc,
        );
    }

    // GS ! double height, and double width when the entire total fits.
    let total = receipt_money(doc.total);
    let double_width = "Total ".len() + total.len() <= cols / 2;
    buf.extend_from_slice(BOLD);
    buf.extend_from_slice(&[0x1d, b'!', if double_width { 0x11 } else { 0x01 }]);
    push_pair(
        &mut buf,
        "Total",
        &total,
        if double_width { cols / 2 } else { cols },
        enc,
    );
    buf.extend_from_slice(b"\x1d!\x00");
    buf.extend_from_slice(NORMAL);
    for (method, amount) in &doc.payments {
        let label = if doc.payments.len() == 1 && method == "Efectivo" {
            "Pagó con"
        } else {
            method
        };
        push_pair(&mut buf, label, &receipt_money(*amount), cols, enc);
    }
    push_pair(&mut buf, "Su cambio", &receipt_money(doc.change), cols, enc);
    for note in &doc.extra_notes {
        push_wrapped(&mut buf, note, cols, enc);
    }

    push_line(&mut buf, &rule, enc);
    buf.extend_from_slice(CENTER);
    for line in &config.footer_lines {
        buf.extend_from_slice(BOLD);
        push_wrapped(&mut buf, line, cols, enc);
        buf.extend_from_slice(NORMAL);
    }
    push_wrapped(&mut buf, "No hay devolución de dinero,", cols, enc);
    push_line(&mut buf, "solo cambios.", enc);
    buf.push(b'\n');
    push_wrapped(&mut buf, "Facebook: FersalFabricantes", cols, enc);
    buf.extend_from_slice(b"\n\n\n");
    if config.cut_paper {
        buf.extend_from_slice(&[0x1D, 0x56, 0x42, 0x00]);
    }
    if config.open_drawer {
        buf.extend_from_slice(&drawer_kick_bytes(&config.drawer_kick)?);
    }
    Ok(buf)
}

fn receipt_money(amount: Money) -> String {
    let mut text = amount.to_string();
    let mut end = text.len() - 3; // Exclude the decimal point and centavos.
    let start = if amount.cents() < 0 { 2 } else { 1 };
    while end > start + 3 {
        end -= 3;
        text.insert(end, ',');
    }
    text
}

fn push_line(buf: &mut Vec<u8>, text: &str, encoding: EscPosEncoding) {
    buf.extend_from_slice(&encode_spanish_text(text, encoding));
    buf.push(b'\n');
}

fn push_wrapped(buf: &mut Vec<u8>, text: &str, cols: usize, enc: EscPosEncoding) {
    for line in wrap_text(text, cols) {
        push_line(buf, &line, enc);
    }
}

// Keep amounts and dates intact, even when a long label consumes the first line.
fn push_pair(buf: &mut Vec<u8>, left: &str, right: &str, cols: usize, enc: EscPosEncoding) {
    let right_len = right.chars().count();
    let available = cols.saturating_sub(right_len + 1);
    if right_len >= cols || (available < cols / 2 && left.chars().count() > available) {
        push_wrapped(buf, left, cols, enc);
        for line in wrap_text(right, cols) {
            push_line(buf, &format!("{line:>cols$}"), enc);
        }
        return;
    }
    let mut lines = wrap_text(left, available.max(1)).into_iter();
    let first = lines.next().unwrap_or_default();
    let width = cols - right_len;
    push_line(buf, &format!("{first:<width$}{right}"), enc);
    for line in lines {
        push_line(buf, &line, enc);
    }
}

fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty() {
            if line.chars().count() + 1 + word.chars().count() > width {
                lines.push(std::mem::take(&mut line));
            } else {
                line.push(' ');
            }
        }
        for ch in word.chars() {
            if line.chars().count() == width {
                lines.push(std::mem::take(&mut line));
            }
            line.push(ch);
        }
    }
    lines.push(line);
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_names_take_precedence_over_generic_store_codes() {
        assert_eq!(
            receipt_location("Tienda", "MASTER-01"),
            "Blanco 223 Sur, Centro, Torreón"
        );
        assert_eq!(
            receipt_location("Tienda", "store2"),
            "Juárez 210 Ote., Gómez Palacio"
        );
        assert_eq!(
            receipt_location("Tienda", "store3"),
            "Outlet Carranza 1363 Pte., Torreón"
        );
        assert_eq!(
            receipt_location("GÓMEZ PALACIO", "master"),
            receipt_location("", "store2")
        );
        assert_eq!(
            receipt_location("Outlet Carranza", "store2"),
            receipt_location("", "store3")
        );
        assert_eq!(receipt_location("Sucursal Norte", "N"), "Sucursal Norte");
    }

    #[test]
    fn highlighted_total_and_logo_for_both_rolls() {
        let doc = ReceiptDocument {
            store_name: receipt_location("", "master").into(),
            ticket_number: "16571".into(),
            date_label: "20/12/2026 03:35 PM".into(),
            cashier_name: "Administrador de la tienda".into(),
            items: vec![ReceiptLineItem {
                description: "KHAKI 32".into(),
                quantity: 1,
                unit_price: Money(49_900),
                line_total: Money(49_900),
            }],
            subtotal: Money(49_900),
            discount: Money::ZERO,
            total: Money(49_900),
            payments: vec![("Efectivo".into(), Money(50_000))],
            change: Money(100),
            extra_notes: vec![],
        };
        for (paper_width, stride, rows) in [(PaperWidth::Mm58, 15, 94), (PaperWidth::Mm80, 21, 131)]
        {
            let config = ReceiptConfig {
                paper_width,
                ..Default::default()
            };
            let job = build_receipt_bytes(&doc, &config).unwrap();
            assert_eq!(&job[8..16], &[0x1d, b'v', b'0', 0, stride, 0, rows, 0]);
            let text = &job[16 + usize::from(stride) * usize::from(rows)..];
            assert!(text.starts_with(b"\x1bE\x01JEANS FABRICANTES"));
            let total = format!(
                "\x1d!\x11Total{:>w$}\n\x1d!\x00",
                "$499.00",
                w = config.columns() / 2 - 5
            );
            for expected in [
                "Blanco 223 Sur, Centro, Torreón",
                "Folio 16571",
                "20/12/2026 03:35 PM",
                "KHAKI 32",
                "1 x $499.00",
                "1 artículo",
                &total,
                "Pagó con",
                "$500.00",
                "Su cambio",
                "$1.00",
                "¡Gracias por su compra!",
                "No hay devolución de dinero,",
                "solo cambios.",
                "Facebook: FersalFabricantes",
            ] {
                let encoded = encode_spanish_text(expected, config.encoding);
                assert!(
                    text.windows(encoded.len()).any(|part| part == encoded),
                    "{expected}"
                );
            }
            assert!(!text
                .windows(4)
                .any(|part| part.eq_ignore_ascii_case(b"www.")));
            assert!(text.ends_with(b"\x1dVB\x00"));
        }
    }

    #[test]
    fn narrow_rows_keep_prices_and_long_references_intact() {
        let mut out = Vec::new();
        let price = receipt_money(Money(145_600));
        assert_eq!(price, "$1,456.00");
        for label in [
            "CAMISA BORDADA MANGA LARGA AZUL MARINO TALLA M",
            "Tarjeta (Ref: ABCDEFGHIJKLMNOPQRSTUVWXYZ)",
        ] {
            push_pair(&mut out, label, &price, 32, EscPosEncoding::Cp850);
        }
        push_pair(
            &mut out,
            "Folio VTA-00016572",
            "20/12/2026 03:35 PM",
            32,
            EscPosEncoding::Cp850,
        );
        let text = String::from_utf8(out).unwrap();
        assert!(text.lines().all(|line| line.len() <= 32));
        assert_eq!(text.matches("$1,456.00").count(), 2);
        assert!(text.contains("20/12/2026 03:35 PM"));
        assert!(text
            .split_whitespace()
            .collect::<String>()
            .contains("ABCDEFGHIJKLMNOPQRSTUVWXYZ"));
    }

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
