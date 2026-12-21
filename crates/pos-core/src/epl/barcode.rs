//! Pure-Rust GS1 UPC-E math, symbology classification, and Code 128 Auto sizing.

use super::EplError;

/// Barcode symbology supported by native EPL2 label rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelSymbology {
    UpcE,
    Code128,
}

/// Expands a 7-digit GS1 UPC-E payload (leading `'0'`, no check digit) into an 11-digit UPC-A body.
pub fn expand_upce_to_upca(seven_digits: &str) -> Result<String, EplError> {
    let b = seven_digits.as_bytes();
    if b.len() != 7 || b[0] != b'0' || !b.iter().all(u8::is_ascii_digit) {
        return Err(EplError::InvalidBarcode(format!(
            "UPC-E payload must be 7 ASCII digits starting with '0', got '{seven_digits}'"
        )));
    }

    let (d1, d2, d3, d4, d5, d6) = (
        b[1] as char,
        b[2] as char,
        b[3] as char,
        b[4] as char,
        b[5] as char,
        b[6] as char,
    );

    let expanded = match b[6] {
        b'0'..=b'2' => format!("0{d1}{d2}{d6}0000{d3}{d4}{d5}"),
        b'3' => format!("0{d1}{d2}{d3}00000{d4}{d5}"),
        b'4' => format!("0{d1}{d2}{d3}{d4}00000{d5}"),
        b'5'..=b'9' => format!("0{d1}{d2}{d3}{d4}{d5}0000{d6}"),
        _ => unreachable!(),
    };
    debug_assert_eq!(expanded.len(), 11);
    Ok(expanded)
}

/// Computes the GS1 Mod-10 check digit for a 7-digit UPC-E payload (leading `'0'`).
pub fn compute_upce_check_digit(seven_digits: &str) -> Result<char, EplError> {
    let upca = expand_upce_to_upca(seven_digits)?;
    let mut odd_sum = 0u32;
    let mut even_sum = 0u32;
    for (idx, byte) in upca.bytes().enumerate() {
        let digit = u32::from(byte - b'0');
        // Positions are 1-indexed from the left; 0-based even index = odd GS1 position.
        if idx % 2 == 0 {
            odd_sum += digit;
        } else {
            even_sum += digit;
        }
    }
    let total = odd_sum * 3 + even_sum;
    let check = (10 - (total % 10)) % 10;
    Ok((b'0' + check as u8) as char)
}

/// Returns `true` iff `code` is an 8-digit UPC-E code starting with `'0'` with a valid check digit.
pub fn is_valid_upce(code: &str) -> bool {
    let b = code.as_bytes();
    if b.len() != 8 || b[0] != b'0' || !b.iter().all(u8::is_ascii_digit) {
        return false;
    }
    compute_upce_check_digit(&code[..7])
        .map(|c| c == b[7] as char)
        .unwrap_or(false)
}

/// Classifies a barcode as `UpcE` or `Code128` while rejecting empty, control, or quote-breaking inputs.
pub fn classify_symbology(barcode: &str) -> Result<LabelSymbology, EplError> {
    let trimmed = barcode.trim();
    if trimmed.is_empty() {
        return Err(EplError::InvalidBarcode("barcode cannot be empty".into()));
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c == '"' || c == '\\')
    {
        return Err(EplError::InvalidBarcode(format!(
            "barcode contains unsupported control or quote character: '{trimmed}'"
        )));
    }
    if is_valid_upce(trimmed) {
        return Ok(LabelSymbology::UpcE);
    }
    if !trimmed.bytes().all(|b| (0x20..=0x7E).contains(&b)) {
        return Err(EplError::InvalidBarcode(format!(
            "Code 128 barcode must use printable ASCII characters: '{trimmed}'"
        )));
    }
    Ok(LabelSymbology::Code128)
}

/// Normalizes a barcode lookup key by trimming whitespace and stripping leading `'0'`s from all-digit codes.
pub fn normalize_barcode_key(barcode: &str) -> String {
    let trimmed = barcode.trim();
    if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        let stripped = trimmed.trim_start_matches('0');
        if stripped.is_empty() {
            "0".to_string()
        } else {
            stripped.to_string()
        }
    } else {
        trimmed.to_string()
    }
}

/// Parses a 1–2 digit numeric garment size (`0..=99`), returning `None` for non-numeric sizes like `"CH"`.
pub fn extract_two_digit_size(size: Option<&str>) -> Option<u8> {
    let trimmed = size?.trim();
    if (1..=2).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        trimmed.parse::<u8>().ok()
    } else {
        None
    }
}

/// Generates the next unused 8-digit UPC-E barcode, embedding a 2-digit numeric size in digits 6–7 when available.
pub fn generate_next_upce<F>(size: Option<&str>, mut is_taken: F) -> Result<String, EplError>
where
    F: FnMut(&str, &str) -> Result<bool, EplError>,
{
    if let Some(sz) = extract_two_digit_size(size) {
        for seq in 1..=9999u32 {
            let seven = format!("0{seq:04}{sz:02}");
            let check = compute_upce_check_digit(&seven)?;
            let candidate = format!("{seven}{check}");
            let key = normalize_barcode_key(&candidate);
            if !is_taken(&candidate, &key)? {
                return Ok(candidate);
            }
        }
        return Err(EplError::BarcodeSpaceExhausted);
    }

    for num in 1..=999_999u32 {
        let seven = format!("0{num:06}");
        let check = compute_upce_check_digit(&seven)?;
        let candidate = format!("{seven}{check}");
        let key = normalize_barcode_key(&candidate);
        if !is_taken(&candidate, &key)? {
            return Ok(candidate);
        }
    }
    Err(EplError::BarcodeSpaceExhausted)
}

/// Returns the minimum module count for Code 128 Auto (B/C optimal switching), including start, check, and stop.
pub fn code128_auto_module_count(data: &str) -> usize {
    let b = data.as_bytes();
    let n = b.len();
    if n == 0 {
        return 0;
    }

    const INF: usize = usize::MAX / 4;
    // dp[i] = min symbols (excluding checksum and stop) to encode b[..i] ending in Code B or Code C.
    let mut dp_b = vec![INF; n + 1];
    let mut dp_c = vec![INF; n + 1];
    dp_b[0] = 1; // Start Code B
    dp_c[0] = 1; // Start Code C

    for i in 0..n {
        if dp_b[i] < INF {
            dp_b[i + 1] = dp_b[i + 1].min(dp_b[i] + 1);
            if i + 2 <= n && b[i].is_ascii_digit() && b[i + 1].is_ascii_digit() {
                // Switch to Code C + digit pair
                dp_c[i + 2] = dp_c[i + 2].min(dp_b[i] + 2);
            }
        }
        if dp_c[i] < INF {
            if i + 2 <= n && b[i].is_ascii_digit() && b[i + 1].is_ascii_digit() {
                dp_c[i + 2] = dp_c[i + 2].min(dp_c[i] + 1);
            }
            // Switch to Code B + single char
            dp_b[i + 1] = dp_b[i + 1].min(dp_c[i] + 2);
        }
    }

    let min_syms = dp_b[n].min(dp_c[n]) + 1; // +1 checksum symbol
    min_syms * 11 + 13 // 13 modules for Stop pattern
}
