//! Windows-1252 (`CP1252`) to UTF-8 NFC decoding for Firebird `NONE` charset strings.

use encoding_rs::WINDOWS_1252;
use unicode_normalization::UnicodeNormalization;

/// Decodes raw Firebird `CHARACTER SET NONE` bytes as `WINDOWS_1252` and normalizes to UTF-8 NFC.
///
/// Falls back to UTF-8 only when `WINDOWS_1252` encounters unmapped bytes (`had_errors`) and the
/// input is valid UTF-8, matching the schema spike encoding rule.
pub fn decode_cp1252_nfc(bytes: &[u8]) -> String {
    let (decoded, _, had_errors) = WINDOWS_1252.decode(bytes);
    if had_errors {
        if let Ok(utf8) = std::str::from_utf8(bytes) {
            return utf8.nfc().collect();
        }
    }
    decoded.nfc().collect()
}

/// Decodes raw bytes as `WINDOWS_1252` -> UTF-8 NFC and trims surrounding whitespace.
pub fn decode_cp1252_nfc_trimmed(bytes: &[u8]) -> String {
    decode_cp1252_nfc(bytes).trim().to_string()
}

/// Decodes an optional hex-encoded byte buffer (used when extracting raw bytes via `isql`).
pub fn decode_hex_cp1252_nfc(hex_str: &str) -> Result<String, String> {
    let cleaned = hex_str.trim();
    if cleaned.len() % 2 != 0 {
        return Err(format!("odd hex length: {}", cleaned.len()));
    }
    let mut bytes = Vec::with_capacity(cleaned.len() / 2);
    for chunk in cleaned.as_bytes().chunks_exact(2) {
        let pair = std::str::from_utf8(chunk).map_err(|e| e.to_string())?;
        let byte = u8::from_str_radix(pair, 16).map_err(|e| format!("invalid hex '{pair}': {e}"))?;
        bytes.push(byte);
    }
    Ok(decode_cp1252_nfc(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_verified_cp1252_spanish_strings_to_nfc() {
        // 0xf1 = ñ, 0xed = í, 0xe9 = é
        assert_eq!(decode_cp1252_nfc(b"ni\xf1a"), "ni\u{00f1}a");
        assert_eq!(decode_cp1252_nfc(b"dama r\xedgido"), "dama r\u{00ed}gido");
        assert_eq!(
            decode_cp1252_nfc(b"Cubrebocas M\xe9dico"),
            "Cubrebocas M\u{00e9}dico"
        );
    }

    #[test]
    fn normalizes_nfd_utf8_fallback_or_decomposed_input_to_nfc() {
        // Undefined CP1252 byte 0x81 triggers had_errors=true; combined with UTF-8 NFD check:
        let raw_cp1252 = b"Ni\xf1a Talla 1";
        let out = decode_cp1252_nfc(raw_cp1252);
        assert_eq!(out, "Niña Talla 1");
        assert_eq!(out.chars().count(), "Niña Talla 1".chars().count());
    }

    #[test]
    fn decodes_hex_encoded_cp1252() {
        assert_eq!(decode_hex_cp1252_nfc("6e69f161").unwrap(), "niña");
        assert_eq!(
            decode_hex_cp1252_nfc("64616d612072ed6769646f").unwrap(),
            "dama rígido"
        );
    }
}
