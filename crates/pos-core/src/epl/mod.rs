//! Native EPL2 label builder for 50x25 mm rolls (203 dpi, 400x200 dots) on ZDesigner GC420t.

pub mod barcode;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::escpos::{encode_spanish_text, EscPosEncoding};

use self::barcode::{classify_symbology, code128_auto_module_count, LabelSymbology};

pub const DEFAULT_LABEL_WIDTH_DOTS: u16 = 400;
pub const DEFAULT_LABEL_HEIGHT_DOTS: u16 = 200;
pub const DEFAULT_LABEL_GAP_DOTS: u16 = 24;
pub const MAX_LABEL_TEXT_CHARS: usize = 80;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EplError {
    #[error("invalid barcode: {0}")]
    InvalidBarcode(String),
    #[error("invalid copy count {0}: must be between 1 and 100")]
    InvalidCopies(u16),
    #[error("invalid rotation {0}: must be 0, 1, 2, or 3")]
    InvalidRotation(u8),
    #[error("invalid darkness {0}: must be between 0 and 15")]
    InvalidDarkness(u8),
    #[error("no available UPC-E barcode left in range")]
    BarcodeSpaceExhausted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelPrinterConfig {
    pub width_dots: u16,
    pub height_dots: u16,
    pub gap_dots: u16,
    pub x_offset_dots: i16,
    pub y_offset_dots: i16,
    pub rotation: u8,
    pub darkness: u8,
}

impl Default for LabelPrinterConfig {
    fn default() -> Self {
        Self {
            width_dots: DEFAULT_LABEL_WIDTH_DOTS,
            height_dots: DEFAULT_LABEL_HEIGHT_DOTS,
            gap_dots: DEFAULT_LABEL_GAP_DOTS,
            x_offset_dots: 0,
            y_offset_dots: 0,
            rotation: 2,
            darkness: 10,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelData {
    pub barcode: String,
    pub label_text: Option<String>,
    pub product_name: String,
    pub size: Option<String>,
    pub price_cents: i64,
}

/// Formats price in centavos for labels: whole pesos (`$320`, `$1,250`, `$9,999`) or `$125.50`.
pub fn format_label_price(price_cents: i64) -> String {
    let sign = if price_cents < 0 { "-" } else { "" };
    let abs = price_cents.unsigned_abs();
    let whole = abs / 100;
    let frac = abs % 100;

    let digits = whole.to_string();
    let mut whole_fmt = String::with_capacity(digits.len() + digits.len() / 3);
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (digits.len() - idx) % 3 == 0 {
            whole_fmt.push(',');
        }
        whole_fmt.push(ch);
    }

    if frac == 0 {
        format!("{sign}${whole_fmt}")
    } else {
        format!("{sign}${whole_fmt}.{frac:02}")
    }
}

fn normalize_label_whitespace(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || c == '"' || c == '\\' {
                ' '
            } else {
                c
            }
        })
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Collapses whitespace, removes control/quote characters, and clamps to `MAX_LABEL_TEXT_CHARS`.
pub fn normalize_and_clamp_label_text(raw: &str) -> String {
    normalize_label_whitespace(raw)
        .chars()
        .take(MAX_LABEL_TEXT_CHARS)
        .collect::<String>()
        .trim_end()
        .to_string()
}

/// Returns normalized `label_text` if non-empty, else an uppercase `<=80`-char fallback deduplicating trailing `size`.
pub fn effective_label_text(label_text: Option<&str>, name: &str, size: Option<&str>) -> String {
    if let Some(raw) = label_text {
        let normalized = normalize_and_clamp_label_text(raw);
        if !normalized.is_empty() {
            return normalized;
        }
    }

    let clean_name = normalize_label_whitespace(name).to_uppercase();
    let clean_size = size
        .map(|s| normalize_label_whitespace(s).to_uppercase())
        .unwrap_or_default();

    if clean_size.is_empty() {
        return clean_name
            .chars()
            .take(MAX_LABEL_TEXT_CHARS)
            .collect::<String>()
            .trim_end()
            .to_string();
    }

    if clean_name.is_empty() || clean_name == clean_size {
        return clean_size
            .chars()
            .take(MAX_LABEL_TEXT_CHARS)
            .collect::<String>()
            .trim_end()
            .to_string();
    }

    let size_suffix = format!(" {clean_size}");
    let suffix_len = size_suffix.chars().count();
    if suffix_len >= MAX_LABEL_TEXT_CHARS {
        return clean_size
            .chars()
            .take(MAX_LABEL_TEXT_CHARS)
            .collect::<String>()
            .trim_end()
            .to_string();
    }

    // Match barcodeSvg.ts: strip an already-present trailing size before clamping so it is never doubled.
    let base = if clean_name.ends_with(&size_suffix) {
        let prefix_chars = clean_name.chars().count() - suffix_len;
        clean_name
            .chars()
            .take(prefix_chars)
            .collect::<String>()
            .trim_end()
            .to_string()
    } else {
        clean_name
    };

    let max_name_len = MAX_LABEL_TEXT_CHARS - suffix_len;
    let truncated_name: String = base
        .chars()
        .take(max_name_len)
        .collect::<String>()
        .trim_end()
        .to_string();
    if truncated_name.is_empty() {
        clean_size
            .chars()
            .take(MAX_LABEL_TEXT_CHARS)
            .collect::<String>()
            .trim_end()
            .to_string()
    } else {
        format!("{truncated_name}{size_suffix}")
    }
}

/// Encodes text to Windows-1252 bytes suitable for EPL2 `I8,A,001` quoted string payloads.
pub fn encode_epl_cp1252(text: &str) -> Vec<u8> {
    let raw = encode_spanish_text(text, EscPosEncoding::Cp1252);
    let mut out = Vec::with_capacity(raw.len());
    for byte in raw {
        match byte {
            b'"' | b'\\' => {
                out.push(b'\\');
                out.push(byte);
            }
            b'\r' | b'\n' => {}
            _ => out.push(byte),
        }
    }
    out
}

fn transform_point(cfg: &LabelPrinterConfig, x: i32, y: i32) -> (i32, i32) {
    let ox = x + i32::from(cfg.x_offset_dots);
    let oy = y + i32::from(cfg.y_offset_dots);
    let w = i32::from(cfg.width_dots);
    let h = i32::from(cfg.height_dots);
    let (rx, ry) = match cfg.rotation {
        0 => (ox, oy),
        1 => (w - oy, ox),
        2 => (w - ox, h - oy),
        3 => (oy, h - ox),
        _ => (ox, oy),
    };
    (rx.max(0), ry.max(0))
}

fn push_line_box(buf: &mut Vec<u8>, cfg: &LabelPrinterConfig, x: i32, y: i32, w: i32, h: i32) {
    let (rx, ry, rw, rh) = match cfg.rotation {
        0 => (
            (x + i32::from(cfg.x_offset_dots)).max(0),
            (y + i32::from(cfg.y_offset_dots)).max(0),
            w,
            h,
        ),
        1 => (
            (i32::from(cfg.width_dots) - (y + h) - i32::from(cfg.y_offset_dots)).max(0),
            (x + i32::from(cfg.x_offset_dots)).max(0),
            h,
            w,
        ),
        2 => (
            (i32::from(cfg.width_dots) - (x + w) - i32::from(cfg.x_offset_dots)).max(0),
            (i32::from(cfg.height_dots) - (y + h) - i32::from(cfg.y_offset_dots)).max(0),
            w,
            h,
        ),
        3 => (
            (y + i32::from(cfg.y_offset_dots)).max(0),
            (i32::from(cfg.height_dots) - (x + w) - i32::from(cfg.x_offset_dots)).max(0),
            h,
            w,
        ),
        _ => (x.max(0), y.max(0), w, h),
    };
    buf.extend_from_slice(format!("LO{rx},{ry},{rw},{rh}\n").as_bytes());
}

fn push_text(
    buf: &mut Vec<u8>,
    cfg: &LabelPrinterConfig,
    x: i32,
    y: i32,
    font: u8,
    h_mul: u8,
    v_mul: u8,
    text: &str,
) {
    let (rx, ry) = transform_point(cfg, x, y);
    buf.extend_from_slice(format!("A{rx},{ry},{},{font},{h_mul},{v_mul},N,\"", cfg.rotation).as_bytes());
    buf.extend_from_slice(&encode_epl_cp1252(text));
    buf.extend_from_slice(b"\"\n");
}

#[allow(clippy::too_many_arguments)]
fn push_barcode(
    buf: &mut Vec<u8>,
    cfg: &LabelPrinterConfig,
    x: i32,
    y: i32,
    symbology: &str,
    narrow: i32,
    wide: i32,
    height: i32,
    data: &str,
) {
    let (rx, ry) = transform_point(cfg, x, y);
    buf.extend_from_slice(
        format!(
            "B{rx},{ry},{},{symbology},{narrow},{wide},{height},N,\"{data}\"\n",
            cfg.rotation
        )
        .as_bytes(),
    );
}

fn push_frame_header(buf: &mut Vec<u8>, cfg: &LabelPrinterConfig) {
    // Do not emit R0,0 or ZT unconditionally: preserve existing GC420t driver/test compatibility
    // unless physical verification proves firmware coordinate state drift requires resetting them.
    buf.extend_from_slice(
        format!(
            "N\nI8,A,001\nD{}\nq{}\nQ{},{}\n",
            cfg.darkness, cfg.width_dots, cfg.height_dots, cfg.gap_dots
        )
        .as_bytes(),
    );
}

fn validate_config(cfg: &LabelPrinterConfig) -> Result<(), EplError> {
    if cfg.rotation > 3 {
        return Err(EplError::InvalidRotation(cfg.rotation));
    }
    if cfg.darkness > 15 {
        return Err(EplError::InvalidDarkness(cfg.darkness));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdaptiveTextLine {
    pub text: String,
    pub y: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdaptiveDescLayout {
    pub font: u8,
    pub char_width: i32,
    pub char_height: i32,
    pub max_chars_per_line: usize,
    pub lines: Vec<AdaptiveTextLine>,
}

fn wrap_into_two_lines(text: &str, max_chars: usize) -> Option<[String; 2]> {
    let mut line1 = String::new();
    let mut words = text.split_whitespace().peekable();
    while let Some(&word) = words.peek() {
        let word_len = word.chars().count();
        let next_len = if line1.is_empty() {
            word_len
        } else {
            line1.chars().count() + 1 + word_len
        };
        if next_len <= max_chars {
            if !line1.is_empty() {
                line1.push(' ');
            }
            line1.push_str(word);
            words.next();
        } else {
            break;
        }
    }
    if line1.is_empty() {
        return None;
    }
    let line2 = words.collect::<Vec<_>>().join(" ");
    if line2.is_empty() || line2.chars().count() > max_chars {
        return None;
    }
    Some([line1, line2])
}

fn hard_split_two_lines(text: &str, max_chars: usize) -> [String; 2] {
    let chars: Vec<char> = text.chars().collect();
    let split = max_chars.min(chars.len());
    let l1: String = chars[..split].iter().collect::<String>().trim_end().to_string();
    let l2: String = chars[split..]
        .iter()
        .take(max_chars)
        .collect::<String>()
        .trim_start()
        .to_string();
    [l1, l2]
}

/// Computes the 5-tier adaptive 50x25 mm header layout strictly within `y = 14..47` (safe above `y=49` divider).
pub fn compute_adaptive_desc_layout(text: &str) -> AdaptiveDescLayout {
    let text_len = text.chars().count();
    if text_len <= 26 {
        return AdaptiveDescLayout {
            font: 4,
            char_width: 14,
            char_height: 24,
            max_chars_per_line: 26,
            lines: vec![AdaptiveTextLine {
                text: text.to_string(),
                y: 18,
            }],
        };
    }
    if text_len <= 30 {
        return AdaptiveDescLayout {
            font: 3,
            char_width: 12,
            char_height: 20,
            max_chars_per_line: 30,
            lines: vec![AdaptiveTextLine {
                text: text.to_string(),
                y: 20,
            }],
        };
    }
    if text_len <= 36 {
        return AdaptiveDescLayout {
            font: 2,
            char_width: 10,
            char_height: 16,
            max_chars_per_line: 36,
            lines: vec![AdaptiveTextLine {
                text: text.to_string(),
                y: 22,
            }],
        };
    }
    if text_len <= 72 {
        if let Some([l1, l2]) = wrap_into_two_lines(text, 36) {
            return AdaptiveDescLayout {
                font: 2,
                char_width: 10,
                char_height: 16,
                max_chars_per_line: 36,
                lines: vec![
                    AdaptiveTextLine { text: l1, y: 14 },
                    AdaptiveTextLine { text: l2, y: 31 },
                ],
            };
        }
    }
    let [l1, l2] = wrap_into_two_lines(text, 44).unwrap_or_else(|| hard_split_two_lines(text, 44));
    let mut lines = vec![AdaptiveTextLine { text: l1, y: 16 }];
    if !l2.is_empty() {
        lines.push(AdaptiveTextLine { text: l2, y: 30 });
    }
    AdaptiveDescLayout {
        font: 1,
        char_width: 8,
        char_height: 12,
        max_chars_per_line: 44,
        lines,
    }
}

/// Renders a complete EPL2 print job for a single 50x25 mm product label (`copies` in `1..=100`).
pub fn render_label_epl(
    data: &LabelData,
    cfg: &LabelPrinterConfig,
    copies: u16,
) -> Result<Vec<u8>, EplError> {
    if !(1..=100).contains(&copies) {
        return Err(EplError::InvalidCopies(copies));
    }
    validate_config(cfg)?;
    let barcode = data.barcode.trim();
    let symbology = classify_symbology(barcode)?;

    let text = effective_label_text(
        data.label_text.as_deref(),
        &data.product_name,
        data.size.as_deref(),
    );
    let desc_layout = compute_adaptive_desc_layout(&text);
    let price = format_label_price(data.price_cents);
    let price_len = price.chars().count() as i32;

    let mut buf = Vec::with_capacity(256);
    push_frame_header(&mut buf, cfg);

    match symbology {
        LabelSymbology::UpcE => {
            // 5-tier adaptive description centered within 16..372 (cx=194) inside y=14..47
            for line in &desc_layout.lines {
                let line_len = line.text.chars().count() as i32;
                let desc_x = (194 - (line_len * desc_layout.char_width) / 2).max(16);
                push_text(
                    &mut buf,
                    cfg,
                    desc_x,
                    line.y,
                    desc_layout.font,
                    1,
                    1,
                    &line.text,
                );
            }

            // Hairline divider spanning safe margin 16..372
            push_line_box(&mut buf, cfg, 16, 49, 356, 2);

            // UPC-E barcode (first 7 digits; narrow=4 -> 204 dots wide, x=32..236, y=54..158)
            push_barcode(&mut buf, cfg, 32, 54, "UE0", 4, 4, 104, &barcode[..7]);

            // A1 human-readable digits centered under bars at cx=134, y=162..186
            let hri = format!("{} {} {}", &barcode[0..1], &barcode[1..7], &barcode[7..8]);
            let hri_x = (134 - (hri.len() as i32 * 14) / 2).max(16);
            push_text(&mut buf, cfg, hri_x, 162, 4, 1, 1, &hri);

            // A2 plain black-on-white price right-aligned to x=372, y=54 (min x=242; compact fallback for >=7 chars)
            let (price_font, h_mul, v_mul, price_char_w) = if price_len <= 5 {
                (3, 2, 3, 24)
            } else if price_len == 6 {
                (2, 2, 3, 20)
            } else if price_len <= 8 {
                (1, 2, 3, 16)
            } else {
                (2, 1, 2, 10)
            };
            let price_x = (372 - price_len * price_char_w).max(242);
            push_text(&mut buf, cfg, price_x, 54, price_font, h_mul, v_mul, &price);
        }
        LabelSymbology::Code128 => {
            // 5-tier adaptive description left-aligned at x=16 within y=14..47
            for line in &desc_layout.lines {
                push_text(
                    &mut buf,
                    cfg,
                    16,
                    line.y,
                    desc_layout.font,
                    1,
                    1,
                    &line.text,
                );
            }

            // Price left-aligned at x=16, y=48 (Font 3 2x2)
            push_text(&mut buf, cfg, 16, 48, 3, 2, 2, &price);

            // Centered Code 128 Auto barcode within 16..372 (cx=194) at y=92, h=70
            let modules = code128_auto_module_count(barcode) as i32;
            let narrow = if modules * 3 + 48 <= 356 {
                3
            } else if modules * 2 + 32 <= 356 {
                2
            } else {
                1
            };
            let bx = (194 - (modules * narrow) / 2).max(16);
            push_barcode(&mut buf, cfg, bx, 92, "1", narrow, narrow * 2, 70, barcode);

            // HRI centered within 16..372 (cx=194) at y=166
            let bc_len = barcode.len() as i32;
            let (hri_font, hri_char_w) = if bc_len > 30 {
                (2, 10)
            } else if bc_len > 26 {
                (3, 12)
            } else {
                (4, 14)
            };
            let hri_x = (194 - (bc_len * hri_char_w) / 2).max(16);
            push_text(&mut buf, cfg, hri_x, 166, hri_font, 1, 1, barcode);
        }
    }

    buf.extend_from_slice(format!("P{copies}\n").as_bytes());
    Ok(buf)
}

/// Renders an offset-aware perimeter border, crosshair ticks, config diagnostics, sample price, and sample UPC-E.
pub fn render_calibration_label(cfg: &LabelPrinterConfig) -> Vec<u8> {
    let w = i32::from(cfg.width_dots);
    let h = i32::from(cfg.height_dots);
    let mid_x = w / 2;
    let mid_y = h / 2;
    let inset = 16;
    let thickness = 2;
    let inner_w = (w - inset * 2).max(4);
    let inner_h = (h - inset * 2).max(4);
    let right = (w - inset - thickness).max(inset);
    let bottom = (h - inset - thickness).max(inset);
    let tick_len = 12;

    let mut buf = Vec::with_capacity(256);
    push_frame_header(&mut buf, cfg);
    push_line_box(&mut buf, cfg, inset, inset, inner_w, thickness);
    push_line_box(&mut buf, cfg, inset, bottom, inner_w, thickness);
    push_line_box(&mut buf, cfg, inset, inset, thickness, inner_h);
    push_line_box(&mut buf, cfg, right, inset, thickness, inner_h);
    push_line_box(&mut buf, cfg, mid_x, inset, thickness, tick_len);
    push_line_box(
        &mut buf,
        cfg,
        mid_x,
        (h - inset - tick_len).max(inset),
        thickness,
        tick_len,
    );
    push_line_box(&mut buf, cfg, inset, mid_y, tick_len, thickness);
    push_line_box(
        &mut buf,
        cfg,
        (w - inset - tick_len).max(inset),
        mid_y,
        tick_len,
        thickness,
    );

    let info1 = format!(
        "q{} Q{},{} D{}",
        cfg.width_dots, cfg.height_dots, cfg.gap_dots, cfg.darkness
    );
    let info2 = format!(
        "X{} Y{} R{}",
        cfg.x_offset_dots, cfg.y_offset_dots, cfg.rotation
    );
    push_text(&mut buf, cfg, 24, 22, 2, 1, 1, &info1);
    push_text(&mut buf, cfg, 24, 40, 2, 1, 1, &info2);
    let sample_price = "$1,250";
    let sample_price_x = (372 - sample_price.len() as i32 * 24).max(24);
    push_text(&mut buf, cfg, sample_price_x, 26, 3, 2, 2, sample_price);
    push_barcode(&mut buf, cfg, 32, 74, "UE0", 3, 3, 86, "0100032");
    buf.extend_from_slice(b"P1\n");
    buf
}

#[cfg(test)]
mod tests {
    use super::barcode::*;
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn upce_check_digit_matches_legacy_samples() {
        assert_eq!(compute_upce_check_digit("0028536").unwrap(), '0');
        assert_eq!(compute_upce_check_digit("0288420").unwrap(), '0');
        assert_eq!(compute_upce_check_digit("0100032").unwrap(), '8');
        assert!(is_valid_upce("00285360"));
        assert!(is_valid_upce("02884200"));
        assert!(is_valid_upce("01000328"));
        assert!(!is_valid_upce("00285361"));
        assert!(!is_valid_upce("10285360"));
    }

    #[test]
    fn upce_expansion_covers_all_gs1_rules() {
        assert_eq!(expand_upce_to_upca("0288420").unwrap(), "02800000842");
        assert_eq!(expand_upce_to_upca("0100032").unwrap(), "01020000003");
        assert_eq!(expand_upce_to_upca("0123453").unwrap(), "01230000045");
        assert_eq!(expand_upce_to_upca("0123454").unwrap(), "01234000005");
        assert_eq!(expand_upce_to_upca("0028536").unwrap(), "00285300006");
        assert!(expand_upce_to_upca("1234567").is_err());
        assert!(expand_upce_to_upca("012345").is_err());
    }

    #[test]
    fn symbology_and_normalization_work() {
        assert_eq!(classify_symbology("00285360").unwrap(), LabelSymbology::UpcE);
        assert_eq!(
            classify_symbology("AS070601").unwrap(),
            LabelSymbology::Code128
        );
        assert!(classify_symbology("").is_err());
        assert!(classify_symbology("BAD\"CODE").is_err());
        assert!(classify_symbology("BAD\nCODE").is_err());

        assert_eq!(normalize_barcode_key("00285360"), "285360");
        assert_eq!(normalize_barcode_key("0000"), "0");
        assert_eq!(normalize_barcode_key(" AS070601 "), "AS070601");

        assert_eq!(extract_two_digit_size(Some("36")), Some(36));
        assert_eq!(extract_two_digit_size(Some("8")), Some(8));
        assert_eq!(extract_two_digit_size(Some("CH")), None);
        assert_eq!(extract_two_digit_size(None), None);
    }

    #[test]
    fn generate_next_upce_avoids_exact_and_stripped_collisions() {
        let first_check = compute_upce_check_digit("0000136").unwrap();
        let first = format!("0000136{first_check}");
        let mut taken = HashSet::new();
        taken.insert(normalize_barcode_key(&first)); // leading-zero-stripped collision

        let generated = generate_next_upce(Some("36"), |exact, norm| {
            Ok(taken.contains(exact) || taken.contains(norm))
        })
        .unwrap();
        assert!(generated.starts_with("0000236"));
        assert!(is_valid_upce(&generated));

        let fallback = generate_next_upce(Some("CH"), |_, _| Ok(false)).unwrap();
        assert!(fallback.starts_with("0000001"));
        assert!(is_valid_upce(&fallback));
    }

    #[test]
    fn code128_auto_module_count_matches_as070601() {
        assert_eq!(code128_auto_module_count("AS070601"), 101);
        assert!(101 * 3 + 60 <= 368);
    }

    #[test]
    fn price_text_and_cp1252_helpers_match_spec() {
        assert_eq!(format_label_price(32_000), "$320");
        assert_eq!(format_label_price(125_000), "$1,250");
        assert_eq!(format_label_price(999_900), "$9,999");
        assert_eq!(format_label_price(12_550), "$125.50");

        let clamped = normalize_and_clamp_label_text("  Pantalón \"Niño\"   Extra Largo Modelo 2026 ");
        assert!(clamped.chars().count() <= MAX_LABEL_TEXT_CHARS);
        assert!(!clamped.contains('"'));

        let fallback = effective_label_text(
            None,
            "Pantalón Mezclilla Súper Cómodo Corte Recto",
            Some("36"),
        );
        assert!(fallback.chars().count() <= MAX_LABEL_TEXT_CHARS);
        assert!(fallback.ends_with(" 36"));
        assert_eq!(fallback, fallback.to_uppercase());

        let cp = encode_epl_cp1252("Niño Pantalón");
        assert!(cp.contains(&0xF1)); // ñ
        assert!(cp.contains(&0xF3)); // ó
    }

    #[test]
    fn renders_upce_a1_a2_hybrid_epl() {
        let cfg = LabelPrinterConfig::default();
        assert_eq!(cfg.rotation, 2);
        let sample = LabelData {
            barcode: "01000328".into(),
            label_text: Some("PANTALON NIÑO 32".into()),
            product_name: "Fallback".into(),
            size: Some("32".into()),
            price_cents: 125_000,
        };
        let bytes = render_label_epl(&sample, &cfg, 2).unwrap();
        let s = String::from_utf8_lossy(&bytes);
        assert!(s.starts_with("N\nI8,A,001\nD10\nq400\nQ200,24\n"));
        // Default 180-degree rotation transforms (x, y) -> (400 - x, 200 - y)
        // Divider x=16, y=49, w=356, h=2 -> LO28,149,356,2
        assert!(s.contains("LO28,149,356,2\n"));
        // UPC-E x=32, y=54, h=104 -> B368,146,2,UE0,4,4,104
        assert!(s.contains("B368,146,2,UE0,4,4,104,N,\"0100032\"\n"));
        // HRI cx=134, y=162 -> x=64 -> rx=336, ry=38
        assert!(s.contains("A336,38,2,4,1,1,N,\"0 100032 8\"\n"));
        // "$1,250" has length 6 -> Font 2, 2x3 (20/ch) -> x = 372 - 120 = 252 -> rx = 148, ry = 146
        assert!(s.contains("A148,146,2,2,2,3,N,\"$1,250\"\n"));
        assert!(!s.contains("PRECIO"));
        assert!(s.ends_with("P2\n"));
        assert!(bytes.contains(&0xD1)); // Ñ in CP1252

        // 4-char price "$320" -> length 4 <= 5 -> Font 3, 2x3 (24/ch) -> x = 372 - 96 = 276 -> rx = 124
        let short_price = render_label_epl(
            &LabelData {
                barcode: "00285360".into(),
                label_text: Some("BLUSA DAMA".into()),
                product_name: "Blusa".into(),
                size: None,
                price_cents: 32_000,
            },
            &cfg,
            1,
        )
        .unwrap();
        let sp = String::from_utf8_lossy(&short_price);
        assert!(sp.contains("A124,146,2,3,2,3,N,\"$320\"\n"));

        // Explicit 0-degree rotation remains supported with upright safe coordinates
        let upright_cfg = LabelPrinterConfig {
            rotation: 0,
            ..Default::default()
        };
        let upright = render_label_epl(&sample, &upright_cfg, 2).unwrap();
        let us = String::from_utf8_lossy(&upright);
        assert!(us.contains("LO16,49,356,2\n"));
        assert!(us.contains("B32,54,0,UE0,4,4,104,N,\"0100032\"\n"));
        assert!(us.contains("A64,162,0,4,1,1,N,\"0 100032 8\"\n"));
        assert!(us.contains("A252,54,0,2,2,3,N,\"$1,250\"\n"));
    }

    #[test]
    fn renders_code128_and_rotation_and_calibration() {
        let cfg = LabelPrinterConfig::default();
        let data = LabelData {
            barcode: "AS070601".into(),
            label_text: Some("CHAMARRA AS070601".into()),
            product_name: "Chamarra".into(),
            size: Some("M".into()),
            price_cents: 249_000,
        };
        let bytes = render_label_epl(&data, &cfg, 1).unwrap();
        let s = String::from_utf8_lossy(&bytes);
        // 101 modules -> narrow=3 -> bx=194-151=43 -> rotated 180 deg: (400-43, 200-92) = (357, 108)
        assert!(s.contains("A384,182,2,4,1,1,N,\"CHAMARRA AS070601\"\n"));
        assert!(s.contains("A384,152,2,3,2,2,N,\"$2,490\"\n"));
        assert!(s.contains("B357,108,2,1,3,6,70,N,\"AS070601\"\n"));
        assert!(s.contains("A262,34,2,4,1,1,N,\"AS070601\"\n"));

        // Explicit 0-degree rotation
        let upright_bytes = render_label_epl(
            &data,
            &LabelPrinterConfig {
                rotation: 0,
                ..Default::default()
            },
            1,
        )
        .unwrap();
        let us = String::from_utf8_lossy(&upright_bytes);
        assert!(us.contains("A16,18,0,4,1,1,N,\"CHAMARRA AS070601\"\n"));
        assert!(us.contains("A16,48,0,3,2,2,N,\"$2,490\"\n"));
        assert!(us.contains("B43,92,0,1,3,6,70,N,\"AS070601\"\n"));
        assert!(us.contains("A138,166,0,4,1,1,N,\"AS070601\"\n"));

        // 180-degree rotation + offsets
        let rot_cfg = LabelPrinterConfig {
            rotation: 2,
            x_offset_dots: 4,
            y_offset_dots: -2,
            darkness: 12,
            ..Default::default()
        };
        let rot_bytes = render_label_epl(
            &LabelData {
                barcode: "00285360".into(),
                label_text: Some("TEST".into()),
                product_name: "Test".into(),
                size: None,
                price_cents: 32_000,
            },
            &rot_cfg,
            1,
        )
        .unwrap();
        let rs = String::from_utf8_lossy(&rot_bytes);
        assert!(rs.contains("D12\n"));
        assert!(rs.contains("B364,148,2,UE0,4,4,104,N,\"0028536\"\n"));

        let cal = String::from_utf8_lossy(&render_calibration_label(&rot_cfg)).into_owned();
        assert!(!cal.contains("\nX8,8,2,"));
        // Perimeter bars shifted by x_off=4, y_off=-2 under R2
        assert!(cal.contains("LO12,184,368,2\n"));
        assert!(cal.contains("LO12,18,368,2\n"));
        assert!(cal.contains("LO378,18,2,168\n"));
        assert!(cal.contains("LO12,18,2,168\n"));
        assert!(cal.contains("q400 Q200,24 D12"));
        assert!(cal.contains("X4 Y-2 R2"));
        // "$1,250" right-aligned at x=372 (x=228, y=26) -> rotated + offset: rx=400-232=168, ry=200-24=176
        assert!(cal.contains("A168,176,2,3,2,2,N,\"$1,250\"\n"));
        assert!(cal.contains("B364,128,2,UE0,3,3,86,N,\"0100032\"\n"));
        assert!(cal.ends_with("P1\n"));

        assert!(render_label_epl(
            &LabelData {
                barcode: "00285360".into(),
                label_text: None,
                product_name: "X".into(),
                size: None,
                price_cents: 100,
            },
            &cfg,
            0,
        )
        .is_err());
    }

    #[test]
    fn adaptive_five_tier_layout_covers_up_to_80_chars_above_divider() {
        let cfg = LabelPrinterConfig::default();
        let cases: &[(&str, u8, usize, &[i32])] = &[
            ("BLUSA DAMA M", 4, 1, &[18]),
            ("PANTALON MEZCLILLA CORTE RE", 3, 1, &[20]),
            ("PANTALON MEZCLILLA CORTE RECTO 32", 2, 1, &[22]),
            (
                "PANTALON MEZCLILLA CABALLERO CORTE RECTO TALLA 32 AZUL",
                2,
                2,
                &[14, 31],
            ),
            (
                "PANTALON MEZCLILLA CABALLERO CORTE RECTO STRETCH LAVADO OSCURO TALLA 32 ESPECIAL",
                1,
                2,
                &[16, 30],
            ),
        ];

        for &(label, expected_font, expected_lines, expected_ys) in cases {
            let layout = compute_adaptive_desc_layout(label);
            assert_eq!(layout.font, expected_font, "font for len={} ({label})", label.chars().count());
            assert_eq!(layout.lines.len(), expected_lines, "lines for {label}");
            for (line, &expected_y) in layout.lines.iter().zip(expected_ys) {
                assert_eq!(line.y, expected_y, "y for {label}");
                assert!(
                    line.y + layout.char_height <= 49,
                    "line exceeds divider y=49 for {label}"
                );
            }

            let epl = String::from_utf8_lossy(
                &render_label_epl(
                    &LabelData {
                        barcode: "01000328".into(),
                        label_text: Some(label.into()),
                        product_name: "Fallback".into(),
                        size: Some("32".into()),
                        price_cents: 45_000,
                    },
                    &cfg,
                    1,
                )
                .unwrap(),
            )
            .into_owned();
            assert!(epl.contains(&format!(",2,{expected_font},1,1,N,\"")));
            assert!(epl.contains("$450"));
            assert!(epl.contains("LO28,149,356,2\n"));
        }

        // >80 chars clamps cleanly to 80
        let over_80 = "A".repeat(100);
        assert_eq!(normalize_and_clamp_label_text(&over_80).chars().count(), 80);
        assert_eq!(MAX_LABEL_TEXT_CHARS, 80);
    }

    #[test]
    fn effective_label_text_deduplicates_trailing_size() {
        assert_eq!(
            effective_label_text(None, "BLEACH VAQUERO 36", Some("36")),
            "BLEACH VAQUERO 36"
        );
        // Case-insensitive match and whitespace normalization
        assert_eq!(
            effective_label_text(None, "Bleach  Vaquero   ch", Some("CH")),
            "BLEACH VAQUERO CH"
        );
        // Exact equality name == size
        assert_eq!(effective_label_text(None, "36", Some("36")), "36");
        assert_eq!(effective_label_text(None, "ch", Some("CH")), "CH");
        // Empty name with size
        assert_eq!(effective_label_text(None, "   ", Some("34")), "34");
        // Appends when trailing size is absent
        assert_eq!(
            effective_label_text(None, "BLEACH VAQUERO", Some("36")),
            "BLEACH VAQUERO 36"
        );
        // Does not alter explicit label_text beyond normalization/clamping
        assert_eq!(
            effective_label_text(Some("  Bleach Vaquero 36  "), "Fallback", Some("36")),
            "Bleach Vaquero 36"
        );
        // Deduplicates even when name exceeds MAX_LABEL_TEXT_CHARS
        let long_with_size = format!("{} 36", "X".repeat(82));
        let deduped = effective_label_text(None, &long_with_size, Some("36"));
        assert_eq!(deduped.chars().count(), MAX_LABEL_TEXT_CHARS);
        assert!(deduped.ends_with(" 36"));
        assert!(!deduped.ends_with(" 36 36"));
    }

    #[test]
    fn r2_safe_clearance_for_upce_prices_and_code128() {
        let cfg = LabelPrinterConfig::default(); // rotation=2, 400x200
        // Check 5-char ("$1250" -> 125000 is "$1,250" 6-char; 99900 -> "$999" 4-char; 12500 -> "$125" 4-char; 12050 -> "$120.50" 7-char; 9950 -> "$99.50" 6-char; 1234 -> "$12.34" 6-char; 1000000 -> "$10,000" 7-char)
        let upce_prices = [
            (99_900, "$999"),        // 4 chars
            (99_900, "$999"),
            (1_234_500, "$12,345"),  // 7 chars
            (125_000, "$1,250"),     // 6 chars
            (12_050, "$120.50"),     // 7 chars
            (125_050, "$1,250.50"),  // 9 chars
            (1_000_000, "$10,000"),  // 7 chars
        ];
        // Also test exact 5-char price "$1000" isn't formatted without comma; "$9.50" is 5 chars
        let five_char_price = 950;
        for (cents, expected_str) in std::iter::once((five_char_price, "$9.50")).chain(upce_prices) {
            let epl = String::from_utf8_lossy(
                &render_label_epl(
                    &LabelData {
                        barcode: "01000328".into(),
                        label_text: Some("BLEACH VAQUERO 36".into()),
                        product_name: "Fallback".into(),
                        size: Some("36".into()),
                        price_cents: cents,
                    },
                    &cfg,
                    1,
                )
                .unwrap(),
            )
            .into_owned();
            assert!(epl.contains(&format!("\"{expected_str}\"")), "missing {expected_str} in {epl}");
            for line in epl.lines() {
                if let Some(rest) = line.strip_prefix('A') {
                    let parts: Vec<&str> = rest.split(',').collect();
                    let rx: i32 = parts[0].parse().unwrap();
                    let ry: i32 = parts[1].parse().unwrap();
                    let font: u8 = parts[3].parse().unwrap();
                    let h_mul: i32 = parts[4].parse().unwrap();
                    let char_w = match font {
                        1 => 8 * h_mul,
                        2 => 10 * h_mul,
                        3 => 12 * h_mul,
                        4 => 14 * h_mul,
                        _ => unreachable!(),
                    };
                    if line.contains(&format!("\"{expected_str}\"")) {
                        let rendered_w = expected_str.chars().count() as i32 * char_w;
                        // Logical x <= 372 => R2 right edge rx - rendered_w >= 28; logical x >= 242 => rx <= 158
                        assert!(
                            rx - rendered_w >= 28,
                            "price {expected_str} clips right edge: rx={rx}, w={rendered_w}"
                        );
                        assert!(
                            rx <= 158,
                            "price {expected_str} overlaps barcode area: rx={rx}"
                        );
                    }
                    // Every header/text line keeps top clearance (ry <= 186 for y >= 14)
                    assert!(ry <= 186, "text too close to physical top edge in R2: {line}");
                }
            }
        }

        // Check header top clearance across all 5 tiers and Code 128 right/top clearance
        let c128 = String::from_utf8_lossy(
            &render_label_epl(
                &LabelData {
                    barcode: "AS070601".into(),
                    label_text: Some("CHAMARRA LARGA INVIERNO CON CAPUCHA CABALLERO TALLA XL".into()),
                    product_name: "Chamarra".into(),
                    size: Some("XL".into()),
                    price_cents: 249_000,
                },
                &cfg,
                1,
            )
            .unwrap(),
        )
        .into_owned();
        for line in c128.lines() {
            if let Some(rest) = line.strip_prefix('A') {
                let parts: Vec<&str> = rest.split(',').collect();
                let ry: i32 = parts[1].parse().unwrap();
                assert!(ry <= 186, "Code 128 text too close to top in R2: {line}");
            } else if let Some(rest) = line.strip_prefix('B') {
                let parts: Vec<&str> = rest.split(',').collect();
                let rx: i32 = parts[0].parse().unwrap();
                let narrow: i32 = parts[4].parse().unwrap();
                let modules = code128_auto_module_count("AS070601") as i32;
                assert!(
                    rx - modules * narrow >= 28,
                    "Code 128 barcode clips right edge: rx={rx}, width={}",
                    modules * narrow
                );
            }
        }
    }

    #[test]
    fn calibration_border_and_ticks_shift_with_offsets_and_clamp_sample_price() {
        let base_cfg = LabelPrinterConfig::default();
        let shifted_cfg = LabelPrinterConfig {
            x_offset_dots: -8,
            y_offset_dots: 6,
            ..base_cfg.clone()
        };

        let extract_los = |cfg: &LabelPrinterConfig| -> Vec<(i32, i32, i32, i32)> {
            let s = String::from_utf8_lossy(&render_calibration_label(cfg)).into_owned();
            s.lines()
                .filter_map(|l| l.strip_prefix("LO"))
                .map(|rest| {
                    let p: Vec<i32> = rest.split(',').map(|n| n.parse().unwrap()).collect();
                    (p[0], p[1], p[2], p[3])
                })
                .collect()
        };

        let base_los = extract_los(&base_cfg);
        let shifted_los = extract_los(&shifted_cfg);
        assert_eq!(base_los.len(), 8); // 4 border bars + 4 crosshair ticks
        assert_eq!(shifted_los.len(), 8);
        for (&(bx, by, bw, bh), &(sx, sy, sw, sh)) in base_los.iter().zip(shifted_los.iter()) {
            // In R2, changing x_off by -8 adds +8 to rx, and y_off by +6 subtracts 6 from ry
            assert_eq!(sx, bx + 8);
            assert_eq!(sy, by - 6);
            assert_eq!(sw, bw);
            assert_eq!(sh, bh);
        }

        // Verify "$1,250" stays within logical x <= 372 (R2 right edge >= 28)
        let base_cal = String::from_utf8_lossy(&render_calibration_label(&base_cfg)).into_owned();
        let price_line = base_cal
            .lines()
            .find(|l| l.contains("\"$1,250\""))
            .expect("missing sample price");
        let parts: Vec<&str> = price_line.strip_prefix('A').unwrap().split(',').collect();
        let rx: i32 = parts[0].parse().unwrap();
        let rendered_w = "$1,250".len() as i32 * 24;
        assert_eq!(rx - rendered_w, 28);
    }
}
