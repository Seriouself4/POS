//! Legacy Windows POS configuration discovery (Registry, INI/CFG/XML, and `PDVDATA.FDB`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use pos_core::escpos::{DrawerKickConfig, EscPosEncoding, PaperWidth};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Legacy Windows Registry hives/subkeys probed for AbarrotesPDV / eleventa / Bambú Code.
pub const REGISTRY_PROBE_TARGETS: &[(&str, &str)] = &[
    ("HKCU", r"Software\Bambú Code"),
    ("HKCU", r"Software\AbarrotesPDV"),
    ("HKCU", r"Software\eleventa"),
    ("HKLM", r"SOFTWARE\WOW6432Node\Bambú Code"),
    ("HKLM", r"SOFTWARE\WOW6432Node\AbarrotesPDV"),
    ("HKLM", r"SOFTWARE\WOW6432Node\eleventa"),
    ("HKLM", r"SOFTWARE\Bambú Code"),
    ("HKLM", r"SOFTWARE\AbarrotesPDV"),
    ("HKLM", r"SOFTWARE\eleventa"),
];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyDiscoveryResult {
    pub source_notes: Vec<String>,
    pub database_path: Option<PathBuf>,
    pub printer_name: Option<String>,
    pub paper_width: Option<PaperWidth>,
    pub encoding: Option<EscPosEncoding>,
    pub drawer_kick: Option<DrawerKickConfig>,
    pub header_lines: Vec<String>,
    pub footer_lines: Vec<String>,
    pub include_unit_price: Option<bool>,
    pub full_description: Option<bool>,
    pub store_name: Option<String>,
}

#[derive(Debug, Error)]
pub enum DiscoveryError {
    #[error("fixture directory does not exist: {0}")]
    MissingFixtureDir(PathBuf),
    #[error("failed to read legacy config file {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid JSON registry fixture {path}: {source}")]
    InvalidRegistryJson {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
}

/// Discovers legacy POS settings from a fixture directory, mock preset, or live OS environment.
pub fn discover_legacy_config(
    fixture_dir: Option<&Path>,
    use_mock: bool,
) -> Result<LegacyDiscoveryResult, DiscoveryError> {
    if let Some(dir) = fixture_dir {
        return discover_from_fixture_dir(dir);
    }

    if use_mock {
        return Ok(mock_discovery_result());
    }

    let mut result = LegacyDiscoveryResult::default();
    probe_live_environment(&mut result);
    Ok(result)
}

/// Returns a deterministic simulated discovery result for `--mock` mode.
pub fn mock_discovery_result() -> LegacyDiscoveryResult {
    LegacyDiscoveryResult {
        source_notes: vec!["mock: simulated eleventa / AbarrotesPDV profile".to_string()],
        database_path: Some(PathBuf::from(r"C:\AbarrotesPDV\PDVDATA.FDB")),
        printer_name: Some("EPSON TM-T20III".to_string()),
        paper_width: Some(PaperWidth::Mm80),
        encoding: Some(EscPosEncoding::Cp850),
        drawer_kick: Some(DrawerKickConfig::default()),
        header_lines: vec![
            "Boutique Moda Centro".to_string(),
            "RFC: BMC010203XYZ - Tel: 55-1234-5678".to_string(),
        ],
        footer_lines: vec![
            "¡Gracias por su compra!".to_string(),
            "Cambios dentro de 15 días con ticket".to_string(),
        ],
        include_unit_price: Some(true),
        full_description: Some(true),
        store_name: Some("Boutique Moda Centro".to_string()),
    }
}

/// Scans a fixture directory (up to depth 3) for mock Registry, `.ini`, `.cfg`, `.xml`, and `PDVDATA.FDB`.
pub fn discover_from_fixture_dir(dir: &Path) -> Result<LegacyDiscoveryResult, DiscoveryError> {
    if !dir.exists() {
        return Err(DiscoveryError::MissingFixtureDir(dir.to_path_buf()));
    }

    let mut files = Vec::new();
    collect_files(dir, 0, 3, &mut files)?;
    files.sort();

    let mut result = LegacyDiscoveryResult::default();
    for path in files {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower_name = name.to_ascii_lowercase();
        if lower_name == "pdvdata.fdb" {
            result.database_path = Some(path.clone());
            result
                .source_notes
                .push(format!("fdb: {}", path.display()));
            continue;
        }

        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();

        match ext.as_str() {
            "json" => {
                let text = read_text_lossy(&path)?;
                parse_registry_json_str(&text, &path, &mut result)?;
                result
                    .source_notes
                    .push(format!("registry-json: {}", path.display()));
            }
            "reg" => {
                let text = read_text_lossy(&path)?;
                parse_reg_export_str(&text, &mut result);
                result
                    .source_notes
                    .push(format!("registry-reg: {}", path.display()));
            }
            "ini" | "cfg" => {
                let text = read_text_lossy(&path)?;
                parse_ini_or_cfg_str(&text, &mut result);
                result
                    .source_notes
                    .push(format!("config-{ext}: {}", path.display()));
            }
            "xml" => {
                let text = read_text_lossy(&path)?;
                parse_xml_str(&text, &mut result);
                result
                    .source_notes
                    .push(format!("config-xml: {}", path.display()));
            }
            _ => {}
        }
    }

    tracing::info!(
        sources = result.source_notes.len(),
        "Completed legacy fixture discovery"
    );
    Ok(result)
}

/// Parses `.ini` / `.cfg` content into `LegacyDiscoveryResult`.
pub fn parse_ini_or_cfg_str(content: &str, result: &mut LegacyDiscoveryResult) {
    let mut section = String::new();
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        let Some((raw_key, raw_val)) = line.split_once('=') else {
            continue;
        };
        let key = raw_key.trim();
        let val = strip_quotes(raw_val.trim());
        let scoped_key = if section.is_empty() {
            key.to_string()
        } else {
            format!("{section}.{key}")
        };
        apply_kv_pair(result, &scoped_key, val);
    }
}

/// Parses `.reg` Windows Registry export text (filtered to target legacy POS hives).
pub fn parse_reg_export_str(content: &str, result: &mut LegacyDiscoveryResult) {
    let mut active_key_relevant = false;
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with("Windows Registry") {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let key_path = &line[1..line.len() - 1];
            active_key_relevant = is_target_registry_path(key_path);
            continue;
        }
        if !active_key_relevant {
            continue;
        }
        let Some((raw_k, raw_v)) = line.split_once('=') else {
            continue;
        };
        let key = strip_quotes(raw_k.trim());
        let val = decode_reg_value(raw_v.trim());
        apply_kv_pair(result, key, &val);
    }
}

/// Parses a mock Registry JSON fixture (`{ "HKCU\\Software\\eleventa": { "Impresora": "..." } }`).
pub fn parse_registry_json_str(
    content: &str,
    path: &Path,
    result: &mut LegacyDiscoveryResult,
) -> Result<(), DiscoveryError> {
    let map: BTreeMap<String, BTreeMap<String, serde_json::Value>> =
        serde_json::from_str(content).map_err(|source| DiscoveryError::InvalidRegistryJson {
            path: path.to_path_buf(),
            source,
        })?;

    for (reg_path, values) in map {
        if !is_target_registry_path(&reg_path) {
            continue;
        }
        for (k, v) in values {
            let val_str = match v {
                serde_json::Value::String(s) => s,
                serde_json::Value::Bool(b) => b.to_string(),
                serde_json::Value::Number(n) => n.to_string(),
                other => other.to_string(),
            };
            apply_kv_pair(result, &k, &val_str);
        }
    }
    Ok(())
}

/// Parses simple XML configuration files (elements and attributes) into `LegacyDiscoveryResult`.
pub fn parse_xml_str(content: &str, result: &mut LegacyDiscoveryResult) {
    let mut stack: Vec<String> = Vec::new();
    let mut pos = 0;
    let bytes = content.as_bytes();

    while pos < bytes.len() {
        let Some(lt_rel) = content[pos..].find('<') else {
            break;
        };
        let text_segment = content[pos..pos + lt_rel].trim();
        if !text_segment.is_empty() {
            if let Some(tag) = stack.last() {
                let scoped = stack.join(".");
                let unescaped = unescape_xml(text_segment);
                apply_kv_pair(result, &scoped, &unescaped);
                if scoped != *tag {
                    apply_kv_pair(result, tag, &unescaped);
                }
            }
        }

        let tag_start = pos + lt_rel + 1;
        let Some(gt_rel) = content[tag_start..].find('>') else {
            break;
        };
        let raw_tag = content[tag_start..tag_start + gt_rel].trim();
        pos = tag_start + gt_rel + 1;

        if raw_tag.starts_with('?') || raw_tag.starts_with('!') {
            continue;
        }
        if let Some(closing) = raw_tag.strip_prefix('/') {
            let closing_name = closing.trim();
            if let Some(idx) = stack.iter().rposition(|t| t == closing_name) {
                stack.truncate(idx);
            }
            continue;
        }

        let self_closing = raw_tag.ends_with('/');
        let tag_body = raw_tag.trim_end_matches('/').trim();
        let mut parts = tag_body.splitn(2, char::is_whitespace);
        let tag_name = parts.next().unwrap_or("").trim().to_string();
        if tag_name.is_empty() {
            continue;
        }

        if let Some(attrs) = parts.next() {
            for (attr_k, attr_v) in parse_xml_attributes(attrs) {
                let scoped = format!("{tag_name}.{attr_k}");
                apply_kv_pair(result, &scoped, &unescape_xml(&attr_v));
            }
        }

        if !self_closing {
            stack.push(tag_name);
        }
    }
}

/// Applies a single legacy key/value pair into `LegacyDiscoveryResult`.
pub fn apply_kv_pair(result: &mut LegacyDiscoveryResult, raw_key: &str, raw_value: &str) {
    let value = raw_value.trim();
    if value.is_empty() {
        return;
    }

    let leaf_key = raw_key
        .rsplit(['.', '\\', '/'])
        .next()
        .unwrap_or(raw_key);
    let norm = normalize_key(leaf_key);
    let scoped_norm = normalize_key(raw_key);

    if matches_any(
        &norm,
        &[
            "rutabd",
            "databasepath",
            "dbpath",
            "pdvdata",
            "pdvdatapath",
            "fdbpath",
            "rutadatos",
            "archivobd",
            "conexionbd",
        ],
    ) {
        result.database_path = Some(PathBuf::from(value));
    } else if matches_any(
        &norm,
        &[
            "impresora",
            "impresoratickets",
            "impresorapredeterminada",
            "printer",
            "printername",
            "ticketprinter",
            "nombreimpresora",
            "puertoimpresora",
        ],
    ) {
        result.printer_name = Some(value.to_string());
    } else if matches_any(
        &norm,
        &[
            "anchopapel",
            "ancho",
            "paperwidth",
            "tamanopapel",
            "columnas",
            "anchoticket",
        ],
    ) {
        if let Some(pw) = parse_paper_width(value) {
            result.paper_width = Some(pw);
        }
    } else if matches_any(&norm, &["codificacion", "encoding", "codepage", "paginacodigos"]) {
        if let Some(enc) = parse_encoding(value) {
            result.encoding = Some(enc);
        }
    } else if matches_any(
        &norm,
        &[
            "cajonhex",
            "drawerkickhex",
            "drawerkick",
            "codigocajon",
            "aperturacajon",
            "pulsocajon",
            "cajon",
        ],
    ) {
        if let Some(kick) = parse_drawer_kick(value) {
            result.drawer_kick = Some(kick);
        }
    } else if is_header_key(&norm, &scoped_norm) {
        push_unique_lines(&mut result.header_lines, value);
    } else if is_footer_key(&norm, &scoped_norm) {
        push_unique_lines(&mut result.footer_lines, value);
    } else if matches_any(
        &norm,
        &[
            "includeunitprice",
            "incluirpreciounitario",
            "preciounitario",
            "mostrarpreciounitario",
            "imprimepreciounitario",
        ],
    ) {
        if let Some(b) = parse_bool(value) {
            result.include_unit_price = Some(b);
        }
    } else if matches_any(
        &norm,
        &[
            "fulldescription",
            "descripcioncompleta",
            "mostrardescripcioncompleta",
            "imprimirdescripcioncompleta",
        ],
    ) {
        if let Some(b) = parse_bool(value) {
            result.full_description = Some(b);
        }
    } else if matches_any(
        &norm,
        &["nombretienda", "storename", "tienda", "razonsocial", "negocio"],
    ) {
        result.store_name = Some(value.to_string());
    }
}

fn is_header_key(norm: &str, scoped_norm: &str) -> bool {
    norm.starts_with("encabezado")
        || norm.starts_with("header")
        || norm.starts_with("lineaencabezado")
        || norm == "cabecera"
        || (scoped_norm.contains("header") && norm == "line")
        || (scoped_norm.contains("encabezado") && norm == "linea")
}

fn is_footer_key(norm: &str, scoped_norm: &str) -> bool {
    norm.starts_with("pie")
        || norm.starts_with("footer")
        || norm.starts_with("lineapie")
        || norm == "mensajeticket"
        || (scoped_norm.contains("footer") && norm == "line")
        || (scoped_norm.contains("pie") && norm == "linea")
}

fn push_unique_lines(target: &mut Vec<String>, raw: &str) {
    let normalized = raw.replace("\\n", "\n");
    for part in normalized.split(['\n', '|']) {
        let trimmed = part.trim();
        if !trimmed.is_empty() && !target.iter().any(|existing| existing == trimmed) {
            target.push(trimmed.to_string());
        }
    }
}

fn normalize_key(key: &str) -> String {
    key.chars()
        .filter_map(|c| {
            let mapped = match c {
                'á' | 'Á' => 'a',
                'é' | 'É' => 'e',
                'í' | 'Í' => 'i',
                'ó' | 'Ó' => 'o',
                'ú' | 'Ú' | 'ü' | 'Ü' => 'u',
                'ñ' | 'Ñ' => 'n',
                _ => c,
            };
            if mapped.is_ascii_alphanumeric() {
                Some(mapped.to_ascii_lowercase())
            } else {
                None
            }
        })
        .collect()
}

fn matches_any(needle: &str, candidates: &[&str]) -> bool {
    candidates.contains(&needle)
}

fn parse_paper_width(raw: &str) -> Option<PaperWidth> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.contains("58") {
        return Some(PaperWidth::Mm58);
    }
    if lower.contains("80") {
        return Some(PaperWidth::Mm80);
    }
    if let Ok(num) = lower.parse::<u32>() {
        return Some(if num <= 38 || num == 58 {
            PaperWidth::Mm58
        } else {
            PaperWidth::Mm80
        });
    }
    None
}

fn parse_encoding(raw: &str) -> Option<EscPosEncoding> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.contains("1252") || lower.contains("windows") {
        Some(EscPosEncoding::Cp1252)
    } else if lower.contains("850") || lower.contains("dos") || lower.contains("ibm") {
        Some(EscPosEncoding::Cp850)
    } else {
        None
    }
}

pub fn parse_drawer_kick(raw: &str) -> Option<DrawerKickConfig> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(b) = parse_bool(trimmed) {
        return b.then(DrawerKickConfig::default);
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower == "pin0" {
        return Some(DrawerKickConfig::default());
    }
    if lower == "pin1" {
        return Some(DrawerKickConfig {
            pin: 1,
            ..Default::default()
        });
    }

    // Comma-separated decimal byte list e.g. "27,112,0,25,250"
    if trimmed.contains(',') {
        let mut bytes = Vec::new();
        for tok in trimmed.split(',') {
            let b = tok.trim().parse::<u8>().ok()?;
            bytes.push(b);
        }
        return bytes_to_drawer_kick(&bytes);
    }

    // Hex string e.g. "1B 70 00 19 FA" or "0x1B 0x70 0x00 0x19 0xFA"
    let mut hex_clean = String::new();
    for token in trimmed.split_whitespace() {
        let t = token
            .strip_prefix("0x")
            .or_else(|| token.strip_prefix("0X"))
            .unwrap_or(token);
        hex_clean.push_str(t);
    }
    if !hex_clean.is_empty()
        && hex_clean.len() % 2 == 0
        && hex_clean.chars().all(|c| c.is_ascii_hexdigit())
    {
        let mut bytes = Vec::with_capacity(hex_clean.len() / 2);
        for chunk in hex_clean.as_bytes().chunks_exact(2) {
            let s = std::str::from_utf8(chunk).ok()?;
            let b = u8::from_str_radix(s, 16).ok()?;
            bytes.push(b);
        }
        return bytes_to_drawer_kick(&bytes);
    }

    None
}

fn bytes_to_drawer_kick(bytes: &[u8]) -> Option<DrawerKickConfig> {
    if bytes.is_empty() {
        return None;
    }
    if bytes.len() == 5 && bytes[0] == 0x1B && bytes[1] == 0x70 {
        return Some(DrawerKickConfig {
            pin: bytes[2],
            t1_pulse: bytes[3],
            t2_pulse: bytes[4],
            custom_hex: None,
        });
    }
    let hex = bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ");
    Some(DrawerKickConfig {
        custom_hex: Some(hex),
        ..Default::default()
    })
}

fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "si" | "sí" | "yes" | "s" | "y" | "on" => Some(true),
        "0" | "false" | "no" | "n" | "off" => Some(false),
        _ => None,
    }
}

fn strip_quotes(s: &str) -> &str {
    let trimmed = s.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    }
}

fn decode_reg_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(hex_dword) = trimmed.strip_prefix("dword:") {
        if let Ok(val) = u32::from_str_radix(hex_dword.trim(), 16) {
            return val.to_string();
        }
    }
    strip_quotes(trimmed)
        .replace(r"\\", r"\")
        .replace(r#"\""#, "\"")
}

fn is_target_registry_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.contains("abarrotespdv")
        || lower.contains("eleventa")
        || lower.contains("bambú code")
        || lower.contains("bambu code")
}

fn parse_xml_attributes(attrs: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = attrs.trim();
    while !rest.is_empty() {
        let Some(eq_idx) = rest.find('=') else {
            break;
        };
        let key = rest[..eq_idx].trim().to_string();
        rest = rest[eq_idx + 1..].trim_start();
        let Some(quote) = rest.chars().next().filter(|&c| c == '"' || c == '\'') else {
            break;
        };
        let after_quote = &rest[quote.len_utf8()..];
        let Some(end_idx) = after_quote.find(quote) else {
            break;
        };
        let val = after_quote[..end_idx].to_string();
        out.push((key, val));
        rest = after_quote[end_idx + quote.len_utf8()..].trim_start();
    }
    out
}

fn unescape_xml(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

fn read_text_lossy(path: &Path) -> Result<String, DiscoveryError> {
    let bytes = fs::read(path).map_err(|source| DiscoveryError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return Ok(String::from_utf16_lossy(&units));
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return Ok(String::from_utf16_lossy(&units));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn collect_files(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    out: &mut Vec<PathBuf>,
) -> Result<(), DiscoveryError> {
    if depth > max_depth {
        return Ok(());
    }
    let entries = fs::read_dir(dir).map_err(|source| DiscoveryError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| DiscoveryError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, depth + 1, max_depth, out)?;
        } else if path.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

#[cfg(windows)]
fn probe_live_environment(result: &mut LegacyDiscoveryResult) {
    probe_windows_registry(result);
    probe_windows_directories(result);
}

#[cfg(not(windows))]
fn probe_live_environment(result: &mut LegacyDiscoveryResult) {
    result.source_notes.push(
        "non-windows host: skipped Win32 Registry lookup (use --fixture-dir or --mock)"
            .to_string(),
    );
}

#[cfg(windows)]
fn probe_windows_directories(result: &mut LegacyDiscoveryResult) {
    let mut candidates = vec![PathBuf::from(r"C:\AbarrotesPDV")];
    for var in ["PROGRAMFILES(X86)", "APPDATA", "PROGRAMDATA", "LOCALAPPDATA"] {
        if let Ok(base) = std::env::var(var) {
            let base_path = PathBuf::from(base);
            candidates.push(base_path.join("AbarrotesPDV"));
            candidates.push(base_path.join("eleventa"));
            candidates.push(base_path.join("Bambú Code"));
        }
    }
    for dir in candidates {
        if dir.exists() {
            if let Ok(sub) = discover_from_fixture_dir(&dir) {
                merge_discovery(result, sub);
            }
        }
    }
}

#[cfg(windows)]
fn merge_discovery(dst: &mut LegacyDiscoveryResult, src: LegacyDiscoveryResult) {
    dst.source_notes.extend(src.source_notes);
    if dst.database_path.is_none() {
        dst.database_path = src.database_path;
    }
    if dst.printer_name.is_none() {
        dst.printer_name = src.printer_name;
    }
    if dst.paper_width.is_none() {
        dst.paper_width = src.paper_width;
    }
    if dst.encoding.is_none() {
        dst.encoding = src.encoding;
    }
    if dst.drawer_kick.is_none() {
        dst.drawer_kick = src.drawer_kick;
    }
    for h in src.header_lines {
        if !dst.header_lines.contains(&h) {
            dst.header_lines.push(h);
        }
    }
    for f in src.footer_lines {
        if !dst.footer_lines.contains(&f) {
            dst.footer_lines.push(f);
        }
    }
    if dst.include_unit_price.is_none() {
        dst.include_unit_price = src.include_unit_price;
    }
    if dst.full_description.is_none() {
        dst.full_description = src.full_description;
    }
    if dst.store_name.is_none() {
        dst.store_name = src.store_name;
    }
}

#[cfg(windows)]
fn probe_windows_registry(result: &mut LegacyDiscoveryResult) {
    use windows_sys::Win32::Foundation::{ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD, REG_EXPAND_SZ, REG_SZ,
        RegCloseKey, RegEnumValueW, RegOpenKeyExW,
    };

    for &(hive_name, subkey) in REGISTRY_PROBE_TARGETS {
        let root: HKEY = match hive_name {
            "HKCU" => HKEY_CURRENT_USER,
            "HKLM" => HKEY_LOCAL_MACHINE,
            _ => continue,
        };
        let subkey_w: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
        let mut hkey: HKEY = std::ptr::null_mut();
        let status = unsafe { RegOpenKeyExW(root, subkey_w.as_ptr(), 0, KEY_READ, &mut hkey) };
        if status != ERROR_SUCCESS {
            continue;
        }
        result
            .source_notes
            .push(format!("win32-reg: {hive_name}\\{subkey}"));

        let mut index = 0u32;
        loop {
            let mut name_buf = [0u16; 256];
            let mut name_len = name_buf.len() as u32;
            let mut val_type = 0u32;
            let mut data_buf = [0u8; 2048];
            let mut data_len = data_buf.len() as u32;

            let enum_status = unsafe {
                RegEnumValueW(
                    hkey,
                    index,
                    name_buf.as_mut_ptr(),
                    &mut name_len,
                    std::ptr::null(),
                    &mut val_type,
                    data_buf.as_mut_ptr(),
                    &mut data_len,
                )
            };
            if enum_status == ERROR_NO_MORE_ITEMS {
                break;
            }
            if enum_status == ERROR_SUCCESS {
                let name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
                let val_str = match val_type {
                    t if t == REG_SZ || t == REG_EXPAND_SZ => {
                        let units: Vec<u16> = data_buf[..data_len as usize]
                            .chunks_exact(2)
                            .map(|c| u16::from_le_bytes([c[0], c[1]]))
                            .take_while(|&u| u != 0)
                            .collect();
                        Some(String::from_utf16_lossy(&units))
                    }
                    t if t == REG_DWORD && data_len >= 4 => {
                        let d = u32::from_le_bytes([
                            data_buf[0],
                            data_buf[1],
                            data_buf[2],
                            data_buf[3],
                        ]);
                        Some(d.to_string())
                    }
                    _ => None,
                };
                if let Some(v) = val_str {
                    apply_kv_pair(result, &name, &v);
                }
            }
            index += 1;
        }
        unsafe {
            RegCloseKey(hkey);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pos_core::escpos::drawer_kick_bytes;
    use tempfile::TempDir;

    #[test]
    fn parses_ini_cfg_and_xml_fixtures() {
        let dir = TempDir::new().unwrap();
        fs::write(
            dir.path().join("ticket.ini"),
            r#"
[Ticket]
Impresora = EPSON TM-T88V
AnchoPapel = 58
Encabezado1 = Boutique La Moda
Encabezado2 = Sucursal Norte
Pie = ¡Gracias por su preferencia!|Sin cambios sin ticket
PrecioUnitario = false
DescripcionCompleta = true
Cajon = 1B 70 01 19 FA
"#,
        )
        .unwrap();

        fs::write(
            dir.path().join("config.xml"),
            r#"<Config>
  <DatabasePath>C:\eleventa\PDVDATA.FDB</DatabasePath>
  <Encoding>cp1252</Encoding>
</Config>"#,
        )
        .unwrap();

        let discovered = discover_from_fixture_dir(dir.path()).unwrap();
        assert_eq!(discovered.printer_name.as_deref(), Some("EPSON TM-T88V"));
        assert_eq!(discovered.paper_width, Some(PaperWidth::Mm58));
        assert_eq!(discovered.encoding, Some(EscPosEncoding::Cp1252));
        assert_eq!(discovered.include_unit_price, Some(false));
        assert_eq!(discovered.full_description, Some(true));
        assert_eq!(
            discovered.database_path,
            Some(PathBuf::from(r"C:\eleventa\PDVDATA.FDB"))
        );
        assert_eq!(
            discovered.header_lines,
            vec!["Boutique La Moda", "Sucursal Norte"]
        );
        assert_eq!(
            discovered.footer_lines,
            vec!["¡Gracias por su preferencia!", "Sin cambios sin ticket"]
        );
        let kick = discovered.drawer_kick.as_ref().unwrap();
        assert_eq!(
            drawer_kick_bytes(kick).unwrap(),
            vec![0x1B, 0x70, 0x01, 0x19, 0xFA]
        );
    }

    #[test]
    fn parses_mock_registry_json_and_reg_and_fdb_file() {
        let dir = TempDir::new().unwrap();
        fs::write(
            dir.path().join("registry.json"),
            r#"{
  "HKCU\\Software\\Bambú Code": {
    "Impresora": "Star TSP143",
    "AnchoPapel": 80,
    "NombreTienda": "Boutique Niña",
    "IncluirPrecioUnitario": true
  },
  "HKCU\\Software\\UnrelatedApp": {
    "Impresora": "ShouldBeIgnored"
  }
}"#,
        )
        .unwrap();

        fs::write(
            dir.path().join("legacy.reg"),
            r#"Windows Registry Editor Version 5.00

[HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node\AbarrotesPDV]
"CajonHex"="27,112,0,30,200"
"DescripcionCompleta"=dword:00000001
"#,
        )
        .unwrap();

        let fdb_path = dir.path().join("PDVDATA.FDB");
        fs::write(&fdb_path, b"mock-firebird").unwrap();

        let discovered = discover_from_fixture_dir(dir.path()).unwrap();
        assert_eq!(discovered.printer_name.as_deref(), Some("Star TSP143"));
        assert_eq!(discovered.paper_width, Some(PaperWidth::Mm80));
        assert_eq!(discovered.store_name.as_deref(), Some("Boutique Niña"));
        assert_eq!(discovered.include_unit_price, Some(true));
        assert_eq!(discovered.full_description, Some(true));
        assert_eq!(discovered.database_path.as_deref(), Some(fdb_path.as_path()));
        let kick = discovered.drawer_kick.as_ref().unwrap();
        assert_eq!(
            drawer_kick_bytes(kick).unwrap(),
            vec![27, 112, 0, 30, 200]
        );
    }
}
