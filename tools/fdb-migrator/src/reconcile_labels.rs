//! Legacy barcode GIF/PNG label reconciliation against `products.barcode` / `products.label_text`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use chrono::Utc;
use image::{DynamicImage, RgbaImage};
use pos_core::epl::barcode::normalize_barcode_key;
use pos_core::epl::normalize_and_clamp_label_text;
use rusqlite::{params, Connection};
use rxing::common::{GlobalHistogramBinarizer, HybridBinarizer};
use rxing::{
    BarcodeFormat, BinaryBitmap, DecodeHints, Luma8LuminanceSource, MultiFormatReader, Reader,
};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPoolOptions;
use sqlx::Row;
use zip::ZipArchive;

const QUIET_ZONE_PX: u32 = 16;

/// CLI / programmatic options for `reconcile-labels`.
#[derive(Debug, Clone)]
pub struct ReconcileArgs {
    pub zip_path: Option<PathBuf>,
    pub postgres_url: Option<String>,
    pub sqlite_path: Option<PathBuf>,
    pub out_dir: PathBuf,
    pub apply: bool,
    pub from_csv: Option<PathBuf>,
    pub ocr_cmd: Option<String>,
    pub no_ocr: bool,
    pub overwrite_existing: bool,
}

/// Summary written to `reconcile-summary.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconcileSummary {
    pub total_images: usize,
    pub matched_exact: usize,
    pub matched_normalized: usize,
    pub ambiguous: usize,
    pub dead_code: usize,
    pub unreadable: usize,
    pub ocr_backend: String,
    pub ocr_attempted: usize,
    pub ocr_succeeded: usize,
    pub from_csv: bool,
    pub applied: bool,
    pub updated_rows: usize,
    pub skipped_existing: usize,
    pub skipped_empty_label: usize,
    pub out_dir: PathBuf,
}

#[derive(Debug, Clone)]
struct ProductRow {
    id: String,
    barcode: String,
    name: String,
    size: Option<String>,
    label_text: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MatchStatus {
    MatchedExact,
    MatchedNormalized,
    Ambiguous,
    DeadCode,
    Unreadable,
}

impl MatchStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::MatchedExact => "MATCHED_EXACT",
            Self::MatchedNormalized => "MATCHED_NORMALIZED",
            Self::Ambiguous => "AMBIGUOUS",
            Self::DeadCode => "DEAD_CODE",
            Self::Unreadable => "UNREADABLE",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReconcileRow {
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub decoded_barcode: String,
    #[serde(default)]
    pub symbology: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub match_kind: String,
    #[serde(default)]
    pub product_id: String,
    #[serde(default)]
    pub db_barcode: String,
    #[serde(default)]
    pub product_name: String,
    #[serde(default)]
    pub product_size: String,
    #[serde(default)]
    pub existing_label_text: String,
    #[serde(default)]
    pub proposed_label_text: String,
    #[serde(default)]
    pub ocr_raw: String,
    #[serde(default)]
    pub decode_pass: String,
    #[serde(default)]
    pub notes: String,
}

struct ProductIndex {
    products: Vec<ProductRow>,
    by_id: HashMap<String, usize>,
    by_exact: HashMap<String, Vec<usize>>,
    by_norm: HashMap<String, Vec<usize>>,
}

impl ProductIndex {
    fn build(products: Vec<ProductRow>) -> Self {
        let mut by_id = HashMap::with_capacity(products.len());
        let mut by_exact: HashMap<String, Vec<usize>> = HashMap::new();
        let mut by_norm: HashMap<String, Vec<usize>> = HashMap::new();
        for (idx, p) in products.iter().enumerate() {
            by_id.insert(p.id.clone(), idx);
            let exact = p.barcode.trim().to_string();
            if !exact.is_empty() {
                by_exact.entry(exact).or_default().push(idx);
            }
            let norm = normalize_barcode_key(&p.barcode);
            if !norm.is_empty() {
                by_norm.entry(norm).or_default().push(idx);
            }
        }
        Self {
            products,
            by_id,
            by_exact,
            by_norm,
        }
    }

    fn match_barcode(&self, raw: &str) -> (MatchStatus, Option<&ProductRow>, &'static str, String) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return (
                MatchStatus::Unreadable,
                None,
                "",
                "empty decoded barcode".to_string(),
            );
        }

        if let Some(indices) = self.by_exact.get(trimmed) {
            if indices.len() == 1 {
                return (
                    MatchStatus::MatchedExact,
                    Some(&self.products[indices[0]]),
                    "exact",
                    String::new(),
                );
            }
            return (
                MatchStatus::Ambiguous,
                None,
                "exact",
                format!("{} active products share exact barcode '{trimmed}'", indices.len()),
            );
        }

        let norm = normalize_barcode_key(trimmed);
        if let Some(indices) = self.by_norm.get(&norm) {
            if indices.len() == 1 {
                return (
                    MatchStatus::MatchedNormalized,
                    Some(&self.products[indices[0]]),
                    "normalized",
                    format!("matched via normalized key '{norm}'"),
                );
            }
            return (
                MatchStatus::Ambiguous,
                None,
                "normalized",
                format!(
                    "{} active products share normalized barcode key '{norm}'",
                    indices.len()
                ),
            );
        }

        (
            MatchStatus::DeadCode,
            None,
            "",
            format!("no active product matches barcode '{trimmed}' (key '{norm}')"),
        )
    }
}

#[derive(Debug, Clone)]
struct LumaImage {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl LumaImage {
    fn from_dynamic(img: &DynamicImage) -> Self {
        let rgba: RgbaImage = img.to_rgba8();
        let (width, height) = rgba.dimensions();
        let mut pixels = Vec::with_capacity((width as usize) * (height as usize));
        for p in rgba.pixels() {
            let [r, g, b, a] = p.0;
            let a_u16 = u16::from(a);
            let inv_a = 255u16 - a_u16;
            // Composite transparent pixels over white before computing BT.601 luma.
            let r_w = (u16::from(r) * a_u16 + 255 * inv_a + 127) / 255;
            let g_w = (u16::from(g) * a_u16 + 255 * inv_a + 127) / 255;
            let b_w = (u16::from(b) * a_u16 + 255 * inv_a + 127) / 255;
            let luma = ((77 * r_w + 150 * g_w + 29 * b_w) >> 8) as u8;
            pixels.push(luma);
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    fn pad_white(&self, pad: u32) -> Self {
        let new_w = self.width + pad * 2;
        let new_h = self.height + pad * 2;
        let mut out = vec![255u8; (new_w as usize) * (new_h as usize)];
        for y in 0..self.height {
            let src_start = (y as usize) * (self.width as usize);
            let src_end = src_start + (self.width as usize);
            let dst_start = ((y + pad) as usize) * (new_w as usize) + (pad as usize);
            out[dst_start..dst_start + (self.width as usize)]
                .copy_from_slice(&self.pixels[src_start..src_end]);
        }
        Self {
            width: new_w,
            height: new_h,
            pixels: out,
        }
    }

    fn upscale_nearest(&self, factor: u32) -> Self {
        let new_w = self.width * factor;
        let new_h = self.height * factor;
        let mut out = vec![255u8; (new_w as usize) * (new_h as usize)];
        for y in 0..new_h {
            let sy = (y / factor) as usize;
            let row_out = (y as usize) * (new_w as usize);
            let row_in = sy * (self.width as usize);
            for x in 0..new_w {
                let sx = (x / factor) as usize;
                out[row_out + (x as usize)] = self.pixels[row_in + sx];
            }
        }
        Self {
            width: new_w,
            height: new_h,
            pixels: out,
        }
    }

    fn binarize_otsu(&self) -> Self {
        let mut hist = [0u64; 256];
        for &px in &self.pixels {
            hist[px as usize] += 1;
        }
        let total = self.pixels.len() as f64;
        if total == 0.0 {
            return self.clone();
        }
        let mut sum_all = 0.0f64;
        for (i, &c) in hist.iter().enumerate() {
            sum_all += (i as f64) * (c as f64);
        }

        let mut sum_b = 0.0f64;
        let mut w_b = 0.0f64;
        let mut max_var = -1.0f64;
        let mut threshold = 127u8;
        for (t, &c) in hist.iter().enumerate() {
            w_b += c as f64;
            if w_b == 0.0 {
                continue;
            }
            let w_f = total - w_b;
            if w_f == 0.0 {
                break;
            }
            sum_b += (t as f64) * (c as f64);
            let m_b = sum_b / w_b;
            let m_f = (sum_all - sum_b) / w_f;
            let between = w_b * w_f * (m_b - m_f) * (m_b - m_f);
            if between > max_var {
                max_var = between;
                threshold = t as u8;
            }
        }

        let pixels = self
            .pixels
            .iter()
            .map(|&px| if px <= threshold { 0 } else { 255 })
            .collect();
        Self {
            width: self.width,
            height: self.height,
            pixels,
        }
    }

    fn rotate_90_cw(&self) -> Self {
        let new_w = self.height;
        let new_h = self.width;
        let mut out = vec![255u8; (new_w as usize) * (new_h as usize)];
        for y in 0..self.height {
            for x in 0..self.width {
                let dst_x = self.height - 1 - y;
                let dst_y = x;
                out[(dst_y as usize) * (new_w as usize) + (dst_x as usize)] =
                    self.pixels[(y as usize) * (self.width as usize) + (x as usize)];
            }
        }
        Self {
            width: new_w,
            height: new_h,
            pixels: out,
        }
    }

    fn save_png(&self, path: &Path) -> Result<()> {
        image::save_buffer_with_format(
            path,
            &self.pixels,
            self.width,
            self.height,
            image::ColorType::L8,
            image::ImageFormat::Png,
        )
        .with_context(|| format!("saving temp OCR PNG {}", path.display()))
    }
}

fn target_hints() -> DecodeHints {
    let formats = HashSet::from([
        BarcodeFormat::UPC_E,
        BarcodeFormat::CODE_128,
        BarcodeFormat::CODE_39,
        BarcodeFormat::UPC_A,
    ]);
    DecodeHints {
        PossibleFormats: Some(formats),
        TryHarder: Some(true),
        ..Default::default()
    }
}

fn try_decode_luma(img: &LumaImage, hints: &DecodeHints) -> Option<(String, String)> {
    let mut reader = MultiFormatReader::default();

    let source_h = Luma8LuminanceSource::new(img.pixels.clone(), img.width, img.height);
    let mut bm_h = BinaryBitmap::new(HybridBinarizer::new(source_h));
    if let Ok(res) = reader.decode_with_hints(&mut bm_h, hints) {
        return Some((
            res.getText().trim().to_string(),
            format!("{:?}", res.getBarcodeFormat()),
        ));
    }

    let source_g = Luma8LuminanceSource::new(img.pixels.clone(), img.width, img.height);
    let mut bm_g = BinaryBitmap::new(GlobalHistogramBinarizer::new(source_g));
    if let Ok(res) = reader.decode_with_hints(&mut bm_g, hints) {
        return Some((
            res.getText().trim().to_string(),
            format!("{:?}", res.getBarcodeFormat()),
        ));
    }

    None
}

/// Decodes a barcode from an image using white-compositing, quiet-zone padding, and multi-pass retries.
fn decode_barcode_multipass(padded: &LumaImage) -> Option<(String, String, &'static str)> {
    if padded.width == 0 || padded.height == 0 {
        return None;
    }
    let hints = target_hints();

    if let Some((text, fmt)) = try_decode_luma(padded, &hints) {
        return Some((text, fmt, "orig"));
    }

    let up2 = padded.upscale_nearest(2);
    if let Some((text, fmt)) = try_decode_luma(&up2, &hints) {
        return Some((text, fmt, "scale_2x"));
    }

    let up3 = padded.upscale_nearest(3);
    if let Some((text, fmt)) = try_decode_luma(&up3, &hints) {
        return Some((text, fmt, "scale_3x"));
    }

    let bin = padded.binarize_otsu();
    if let Some((text, fmt)) = try_decode_luma(&bin, &hints) {
        return Some((text, fmt, "binarized"));
    }

    let bin2 = bin.upscale_nearest(2);
    if let Some((text, fmt)) = try_decode_luma(&bin2, &hints) {
        return Some((text, fmt, "binarized_2x"));
    }

    let r90 = padded.rotate_90_cw();
    if let Some((text, fmt)) = try_decode_luma(&r90, &hints) {
        return Some((text, fmt, "rot_90"));
    }

    let r180 = r90.rotate_90_cw();
    if let Some((text, fmt)) = try_decode_luma(&r180, &hints) {
        return Some((text, fmt, "rot_180"));
    }

    let r270 = r180.rotate_90_cw();
    if let Some((text, fmt)) = try_decode_luma(&r270, &hints) {
        return Some((text, fmt, "rot_270"));
    }

    if let Some((text, fmt, pass)) = try_decode_truncated_stop(&r90, &hints) {
        return Some((text, fmt, pass));
    }

    if let Some((text, fmt, pass)) = try_decode_truncated_stop(padded, &hints) {
        return Some((text, fmt, pass));
    }

    None
}

/// Repairs barcodes clipped inside a known trailing stop pattern (e.g. legacy GIFs cut off at the
/// image edge) and re-validates via `rxing`.
fn try_decode_truncated_stop(
    img: &LumaImage,
    hints: &DecodeHints,
) -> Option<(String, String, &'static str)> {
    const CODE_128_STOP: [u32; 7] = [2, 3, 3, 1, 1, 1, 2];
    const CODE_39_STOP: [u32; 9] = [1, 3, 1, 1, 3, 1, 3, 1, 1];

    if let Some((text, fmt)) = repair_right_truncated_stop(img, &CODE_128_STOP, hints) {
        return Some((text, fmt, "truncated_stop_code128"));
    }
    if let Some((text, fmt)) = repair_right_truncated_stop(img, &CODE_39_STOP, hints) {
        return Some((text, fmt, "truncated_stop_code39"));
    }
    None
}

fn rle_dark_runs(img: &LumaImage, y: u32) -> (usize, Vec<(bool, u32)>) {
    let w = img.width as usize;
    let row = &img.pixels[(y as usize) * w..((y as usize) + 1) * w];
    let mut left = 0usize;
    while left < w && row[left] >= 128 {
        left += 1;
    }
    let mut right = w;
    while right > left && row[right - 1] >= 128 {
        right -= 1;
    }
    let mut runs = Vec::new();
    let mut x = left;
    while x < right {
        let dark = row[x] < 128;
        let start = x;
        while x < right && (row[x] < 128) == dark {
            x += 1;
        }
        runs.push((dark, (x - start) as u32));
    }
    (right, runs)
}

fn repair_right_truncated_stop(
    img: &LumaImage,
    stop_pattern: &[u32],
    hints: &DecodeHints,
) -> Option<(String, String)> {
    let w = img.width as usize;
    let h = img.height as usize;
    if w < 16 || h < 4 {
        return None;
    }

    // Pick the horizontal scanline with the most dark/light transitions (the barcode body).
    let mut best_y = 0usize;
    let mut best_right = 0usize;
    let mut best_runs: Vec<(bool, u32)> = Vec::new();
    for y in 0..h {
        let (right, runs) = rle_dark_runs(img, y as u32);
        if runs.len() > best_runs.len() {
            best_y = y;
            best_right = right;
            best_runs = runs;
        }
    }
    if best_runs.len() < 20 || best_right == 0 {
        return None;
    }

    // Estimate module width in pixels from interior runs (ignore clipped edge run).
    let module_px = best_runs[1..best_runs.len() - 1]
        .iter()
        .map(|&(_, len)| len)
        .min()
        .filter(|&m| m >= 1 && m <= 8)?;

    // Match the trailing runs against a strict prefix (length >= 4) of `stop_pattern`.
    // The final run at the clipped edge may be partially cut off (`1..=expected`).
    let mut matched_tail: Option<Vec<(bool, u32)>> = None;
    for prefix_len in (4..stop_pattern.len()).rev() {
        if prefix_len > best_runs.len() {
            continue;
        }
        let slice = &best_runs[best_runs.len() - prefix_len..];
        let mut ok = true;
        for (i, &(dark, len)) in slice.iter().enumerate() {
            let expected_dark = i % 2 == 0;
            let expected_px = stop_pattern[i] * module_px;
            if dark != expected_dark {
                ok = false;
                break;
            }
            if i + 1 < prefix_len {
                if len != expected_px {
                    ok = false;
                    break;
                }
            } else if len == 0 || len > expected_px {
                ok = false;
                break;
            }
        }
        if ok {
            let mut tail = Vec::new();
            let last_idx = prefix_len - 1;
            let last_dark = last_idx % 2 == 0;
            let remaining = stop_pattern[last_idx] * module_px - slice[last_idx].1;
            if remaining > 0 {
                tail.push((last_dark, remaining));
            }
            for (j, &mods) in stop_pattern.iter().enumerate().skip(prefix_len) {
                tail.push((j % 2 == 0, mods * module_px));
            }
            matched_tail = Some(tail);
            break;
        }
    }
    let tail = matched_tail?;
    let tail_px: usize = tail.iter().map(|&(_, n)| n as usize).sum();
    let new_w = best_right + tail_px + (QUIET_ZONE_PX as usize);

    // Extend the stop pattern only across contiguous barcode rows matching `best_y`.
    let ref_row = &img.pixels[best_y * w..(best_y + 1) * w];
    let row_matches_ref = |y: usize| -> bool {
        let row = &img.pixels[y * w..(y + 1) * w];
        let mut diff = 0usize;
        for x in 0..best_right {
            if (row[x] < 128) != (ref_row[x] < 128) {
                diff += 1;
            }
        }
        diff * 20 <= best_right
    };
    let mut y_start = best_y;
    while y_start > 0 && row_matches_ref(y_start - 1) {
        y_start -= 1;
    }
    let mut y_end = best_y;
    while y_end + 1 < h && row_matches_ref(y_end + 1) {
        y_end += 1;
    }

    let mut out = vec![255u8; new_w * h];
    for y in 0..h {
        let src = &img.pixels[y * w..(y + 1) * w];
        let dst = &mut out[y * new_w..(y + 1) * new_w];
        let copy_len = best_right.min(w);
        dst[..copy_len].copy_from_slice(&src[..copy_len]);
        if y >= y_start && y <= y_end {
            let mut cursor = best_right;
            for &(dark, n) in &tail {
                let val = if dark { 0u8 } else { 255u8 };
                for _ in 0..n {
                    dst[cursor] = val;
                    cursor += 1;
                }
            }
        }
    }

    let repaired = LumaImage {
        width: new_w as u32,
        height: h as u32,
        pixels: out,
    };
    try_decode_luma(&repaired, hints)
}

enum OcrBackend {
    None,
    Tesseract { bin: String },
    Custom { parts: Vec<String> },
}

impl OcrBackend {
    fn label(&self) -> String {
        match self {
            Self::None => "none".to_string(),
            Self::Tesseract { bin } => bin.clone(),
            Self::Custom { parts } => parts.join(" "),
        }
    }
}

fn resolve_ocr_backend(no_ocr: bool, ocr_cmd: Option<&str>) -> OcrBackend {
    if no_ocr {
        return OcrBackend::None;
    }

    if let Some(cmd_str) = ocr_cmd {
        let parts: Vec<String> = cmd_str.split_whitespace().map(str::to_string).collect();
        if parts.is_empty() {
            return OcrBackend::None;
        }
        let bin = &parts[0];
        let is_tesseract = Path::new(bin)
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.to_ascii_lowercase().contains("tesseract"))
            .unwrap_or(false);
        if is_tesseract && parts.len() == 1 {
            if Command::new(bin).arg("--version").output().is_ok() {
                return OcrBackend::Tesseract { bin: bin.clone() };
            }
            tracing::warn!(ocr_cmd = %cmd_str, "configured tesseract binary not executable; skipping OCR");
            return OcrBackend::None;
        }
        return OcrBackend::Custom { parts };
    }

    if Command::new("tesseract")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        OcrBackend::Tesseract {
            bin: "tesseract".to_string(),
        }
    } else {
        OcrBackend::None
    }
}

fn run_ocr(backend: &OcrBackend, padded: &LumaImage) -> Option<String> {
    if matches!(backend, OcrBackend::None) {
        return None;
    }

    let tmp = tempfile::Builder::new()
        .prefix("pos-ocr-")
        .suffix(".png")
        .tempfile()
        .ok()?;
    let upscaled = if padded.height < 200 {
        padded.upscale_nearest(2)
    } else {
        padded.clone()
    };
    upscaled.save_png(tmp.path()).ok()?;

    let raw_output = match backend {
        OcrBackend::None => return None,
        OcrBackend::Tesseract { bin } => {
            let spa_eng = Command::new(bin)
                .arg(tmp.path())
                .arg("stdout")
                .args(["--psm", "6", "-l", "spa+eng"])
                .output()
                .ok();
            let out = match spa_eng {
                Some(o) if o.status.success() => o,
                _ => Command::new(bin)
                    .arg(tmp.path())
                    .arg("stdout")
                    .args(["--psm", "6"])
                    .output()
                    .ok()?,
            };
            if !out.status.success() {
                return None;
            }
            String::from_utf8_lossy(&out.stdout).to_string()
        }
        OcrBackend::Custom { parts } => {
            let mut cmd = Command::new(&parts[0]);
            for arg in &parts[1..] {
                cmd.arg(arg);
            }
            let out = cmd.arg(tmp.path()).output().ok()?;
            if !out.status.success() {
                return None;
            }
            String::from_utf8_lossy(&out.stdout).to_string()
        }
    };

    let cleaned = raw_output
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn is_supported_image_entry(name: &str) -> bool {
    if name.ends_with('/') || name.starts_with("__MACOSX/") || name.contains("/__MACOSX/") {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".gif") || lower.ends_with(".png")
}

async fn load_products(args: &ReconcileArgs) -> Result<Vec<ProductRow>> {
    match (&args.sqlite_path, &args.postgres_url) {
        (Some(sqlite_path), None) => {
            let conn = Connection::open(sqlite_path)
                .with_context(|| format!("opening SQLite DB {}", sqlite_path.display()))?;
            let mut stmt = conn.prepare(
                "SELECT id, barcode, name, size, label_text FROM products WHERE is_active = 1 ORDER BY id",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(ProductRow {
                    id: r.get(0)?,
                    barcode: r.get(1)?,
                    name: r.get(2)?,
                    size: r.get(3)?,
                    label_text: r.get(4)?,
                })
            })?;
            let mut products = Vec::new();
            for row in rows {
                products.push(row?);
            }
            Ok(products)
        }
        (None, Some(pg_url)) => {
            let pool = PgPoolOptions::new()
                .max_connections(2)
                .connect(pg_url)
                .await
                .context("connecting to PostgreSQL")?;
            let rows = sqlx::query(
                "SELECT id::text, barcode, name, size, label_text FROM products WHERE is_active = TRUE ORDER BY id",
            )
            .fetch_all(&pool)
            .await
            .context("querying active PostgreSQL products")?;
            let mut products = Vec::with_capacity(rows.len());
            for r in rows {
                products.push(ProductRow {
                    id: r.try_get(0)?,
                    barcode: r.try_get(1)?,
                    name: r.try_get(2)?,
                    size: r.try_get(3)?,
                    label_text: r.try_get(4)?,
                });
            }
            Ok(products)
        }
        (Some(_), Some(_)) => bail!("specify only one of --sqlite or --postgres-url"),
        (None, None) => bail!("specify either --sqlite or --postgres-url"),
    }
}

fn process_zip_images(
    zip_path: &Path,
    index: &ProductIndex,
    ocr_backend: &OcrBackend,
    summary: &mut ReconcileSummary,
) -> Result<Vec<ReconcileRow>> {
    let file =
        File::open(zip_path).with_context(|| format!("opening zip {}", zip_path.display()))?;
    let mut archive =
        ZipArchive::new(file).with_context(|| format!("reading zip {}", zip_path.display()))?;

    let mut entry_names: Vec<String> = Vec::new();
    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        let name = entry.name().to_string();
        if is_supported_image_entry(&name) {
            entry_names.push(name);
        }
    }
    entry_names.sort();

    let mut rows = Vec::with_capacity(entry_names.len());
    for entry_name in entry_names {
        summary.total_images += 1;
        let mut entry = archive
            .by_name(&entry_name)
            .with_context(|| format!("reading zip entry '{entry_name}'"))?;
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf)?;

        let img = match image::load_from_memory(&buf) {
            Ok(i) => i,
            Err(err) => {
                summary.unreadable += 1;
                rows.push(ReconcileRow {
                    filename: entry_name,
                    status: MatchStatus::Unreadable.as_str().to_string(),
                    notes: format!("image decode failed: {err}"),
                    ..Default::default()
                });
                continue;
            }
        };

        let luma = LumaImage::from_dynamic(&img);
        if luma.width == 0 || luma.height == 0 {
            summary.unreadable += 1;
            rows.push(ReconcileRow {
                filename: entry_name,
                status: MatchStatus::Unreadable.as_str().to_string(),
                notes: "image has zero width or height".to_string(),
                ..Default::default()
            });
            continue;
        }
        let padded = luma.pad_white(QUIET_ZONE_PX);

        let ocr_raw = if !matches!(ocr_backend, OcrBackend::None) {
            summary.ocr_attempted += 1;
            match run_ocr(ocr_backend, &padded) {
                Some(txt) => {
                    summary.ocr_succeeded += 1;
                    txt
                }
                None => String::new(),
            }
        } else {
            String::new()
        };
        let proposed_label_text = if ocr_raw.is_empty() {
            String::new()
        } else {
            normalize_and_clamp_label_text(&ocr_raw)
        };

        let Some((decoded, symbology, pass)) = decode_barcode_multipass(&padded) else {
            summary.unreadable += 1;
            rows.push(ReconcileRow {
                filename: entry_name,
                status: MatchStatus::Unreadable.as_str().to_string(),
                proposed_label_text,
                ocr_raw,
                notes: "no barcode decoded across all passes".to_string(),
                ..Default::default()
            });
            continue;
        };

        let (status, product_opt, match_kind, notes) = index.match_barcode(&decoded);
        match status {
            MatchStatus::MatchedExact => summary.matched_exact += 1,
            MatchStatus::MatchedNormalized => summary.matched_normalized += 1,
            MatchStatus::Ambiguous => summary.ambiguous += 1,
            MatchStatus::DeadCode => summary.dead_code += 1,
            MatchStatus::Unreadable => summary.unreadable += 1,
        }

        let (product_id, db_barcode, product_name, product_size, existing_label_text) =
            if let Some(p) = product_opt {
                (
                    p.id.clone(),
                    p.barcode.clone(),
                    p.name.clone(),
                    p.size.clone().unwrap_or_default(),
                    p.label_text.clone().unwrap_or_default(),
                )
            } else {
                Default::default()
            };

        rows.push(ReconcileRow {
            filename: entry_name,
            decoded_barcode: decoded,
            symbology,
            status: status.as_str().to_string(),
            match_kind: match_kind.to_string(),
            product_id,
            db_barcode,
            product_name,
            product_size,
            existing_label_text,
            proposed_label_text,
            ocr_raw,
            decode_pass: pass.to_string(),
            notes,
        });
    }

    Ok(rows)
}

fn process_from_csv(
    csv_path: &Path,
    index: &ProductIndex,
    summary: &mut ReconcileSummary,
) -> Result<Vec<ReconcileRow>> {
    let mut reader = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .flexible(true)
        .from_path(csv_path)
        .with_context(|| format!("opening CSV {}", csv_path.display()))?;

    let mut rows = Vec::new();
    for result in reader.deserialize::<ReconcileRow>() {
        let mut row = result.with_context(|| format!("parsing row in {}", csv_path.display()))?;
        summary.total_images += 1;

        let proposed = normalize_and_clamp_label_text(&row.proposed_label_text);
        row.proposed_label_text = proposed;

        let trimmed_pid = row.product_id.trim().to_string();
        let (status, product_opt, match_kind, notes) = if !trimmed_pid.is_empty() {
            if let Some(&idx) = index.by_id.get(&trimmed_pid) {
                let p = &index.products[idx];
                let st = if row.decoded_barcode.trim().is_empty() {
                    MatchStatus::MatchedExact
                } else if row.decoded_barcode.trim() == p.barcode.trim() {
                    MatchStatus::MatchedExact
                } else {
                    MatchStatus::MatchedNormalized
                };
                (st, Some(p), "product_id", row.notes.clone())
            } else if !row.decoded_barcode.trim().is_empty() {
                index.match_barcode(&row.decoded_barcode)
            } else {
                (
                    MatchStatus::DeadCode,
                    None,
                    "product_id",
                    format!("product_id '{trimmed_pid}' not found among active products"),
                )
            }
        } else if !row.decoded_barcode.trim().is_empty() {
            index.match_barcode(&row.decoded_barcode)
        } else {
            (
                MatchStatus::Unreadable,
                None,
                "",
                "CSV row has neither product_id nor decoded_barcode".to_string(),
            )
        };

        match status {
            MatchStatus::MatchedExact => summary.matched_exact += 1,
            MatchStatus::MatchedNormalized => summary.matched_normalized += 1,
            MatchStatus::Ambiguous => summary.ambiguous += 1,
            MatchStatus::DeadCode => summary.dead_code += 1,
            MatchStatus::Unreadable => summary.unreadable += 1,
        }

        row.status = status.as_str().to_string();
        row.match_kind = match_kind.to_string();
        row.notes = notes;
        if let Some(p) = product_opt {
            row.product_id = p.id.clone();
            row.db_barcode = p.barcode.clone();
            row.product_name = p.name.clone();
            row.product_size = p.size.clone().unwrap_or_default();
            row.existing_label_text = p.label_text.clone().unwrap_or_default();
        } else {
            row.product_id.clear();
            row.db_barcode.clear();
            row.product_name.clear();
            row.product_size.clear();
            row.existing_label_text.clear();
        }

        rows.push(row);
    }

    Ok(rows)
}

fn write_csv(path: &Path, rows: &[&ReconcileRow]) -> Result<()> {
    let mut writer = csv::Writer::from_path(path)
        .with_context(|| format!("creating CSV {}", path.display()))?;
    for row in rows {
        writer.serialize(row)?;
    }
    writer.flush()?;
    Ok(())
}

async fn apply_updates(
    args: &ReconcileArgs,
    rows: &[ReconcileRow],
    summary: &mut ReconcileSummary,
) -> Result<()> {
    // Collect final non-empty label_text per product_id in deterministic order.
    let mut pending: BTreeMap<String, (String, String)> = BTreeMap::new(); // id -> (existing, proposed)
    for row in rows {
        if row.status != MatchStatus::MatchedExact.as_str()
            && row.status != MatchStatus::MatchedNormalized.as_str()
        {
            continue;
        }
        if row.product_id.is_empty() {
            continue;
        }
        let proposed = normalize_and_clamp_label_text(&row.proposed_label_text);
        if proposed.is_empty() {
            summary.skipped_empty_label += 1;
            continue;
        }
        let existing_trimmed = row.existing_label_text.trim().to_string();
        if !existing_trimmed.is_empty() && !args.overwrite_existing {
            summary.skipped_existing += 1;
            continue;
        }
        pending.insert(row.product_id.clone(), (existing_trimmed, proposed));
    }

    if pending.is_empty() {
        return Ok(());
    }

    match (&args.sqlite_path, &args.postgres_url) {
        (Some(sqlite_path), None) => {
            let mut conn = Connection::open(sqlite_path)
                .with_context(|| format!("opening SQLite DB {}", sqlite_path.display()))?;
            let tx = conn.transaction()?;
            let now = Utc::now().to_rfc3339();
            for (product_id, (_existing, proposed)) in &pending {
                let changed = tx.execute(
                    "UPDATE products SET label_text = ?1, updated_at = ?2 WHERE id = ?3",
                    params![proposed, now, product_id],
                )?;
                summary.updated_rows += changed;
            }
            tx.commit()?;
        }
        (None, Some(pg_url)) => {
            let pool = PgPoolOptions::new()
                .max_connections(2)
                .connect(pg_url)
                .await
                .context("connecting to PostgreSQL")?;
            let mut tx = pool.begin().await?;
            let now = Utc::now();
            for (product_id, (_existing, proposed)) in &pending {
                let res = sqlx::query(
                    "UPDATE products SET label_text = $1, updated_at = $2 WHERE id = $3::uuid",
                )
                .bind(proposed)
                .bind(now)
                .bind(product_id)
                .execute(&mut *tx)
                .await?;
                summary.updated_rows += res.rows_affected() as usize;
            }
            tx.commit().await?;
        }
        _ => unreachable!("validated in load_products"),
    }

    Ok(())
}

/// Runs barcode/label reconciliation, writes CSV + JSON reports, and optionally applies updates.
pub async fn run(args: &ReconcileArgs) -> Result<ReconcileSummary> {
    if args.from_csv.is_none() && args.zip_path.is_none() {
        bail!("specify either --zip or --from-csv");
    }

    let products = load_products(args).await?;
    let index = ProductIndex::build(products);

    let ocr_backend = if args.from_csv.is_some() {
        OcrBackend::None
    } else {
        resolve_ocr_backend(args.no_ocr, args.ocr_cmd.as_deref())
    };

    let mut summary = ReconcileSummary {
        ocr_backend: ocr_backend.label(),
        from_csv: args.from_csv.is_some(),
        applied: args.apply,
        out_dir: args.out_dir.clone(),
        ..Default::default()
    };

    let rows = if let Some(csv_path) = &args.from_csv {
        process_from_csv(csv_path, &index, &mut summary)?
    } else {
        let zip_path = args.zip_path.as_deref().expect("checked above");
        process_zip_images(zip_path, &index, &ocr_backend, &mut summary)?
    };

    std::fs::create_dir_all(&args.out_dir)
        .with_context(|| format!("creating out dir {}", args.out_dir.display()))?;

    let matched: Vec<&ReconcileRow> = rows
        .iter()
        .filter(|r| {
            r.status == MatchStatus::MatchedExact.as_str()
                || r.status == MatchStatus::MatchedNormalized.as_str()
        })
        .collect();
    let dead: Vec<&ReconcileRow> = rows
        .iter()
        .filter(|r| r.status == MatchStatus::DeadCode.as_str())
        .collect();
    let review: Vec<&ReconcileRow> = rows
        .iter()
        .filter(|r| {
            r.status == MatchStatus::Ambiguous.as_str()
                || r.status == MatchStatus::Unreadable.as_str()
        })
        .collect();

    write_csv(&args.out_dir.join("reconcile-matched.csv"), &matched)?;
    write_csv(&args.out_dir.join("reconcile-dead.csv"), &dead)?;
    write_csv(&args.out_dir.join("reconcile-review.csv"), &review)?;

    if args.apply {
        apply_updates(args, &rows, &mut summary).await?;
    }

    let summary_json = serde_json::to_string_pretty(&summary)?;
    std::fs::write(args.out_dir.join("reconcile-summary.json"), summary_json)?;

    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    use image::codecs::gif::GifEncoder;
    use image::{Frame, Rgba};
    use rxing::{MultiFormatWriter, Writer};
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    fn create_test_sqlite(path: &Path, products: &[(&str, &str, &str, Option<&str>, Option<&str>, i64)]) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(
            "CREATE TABLE products (
                id TEXT PRIMARY KEY,
                barcode TEXT NOT NULL,
                name TEXT NOT NULL,
                size TEXT,
                label_text TEXT,
                is_active INTEGER NOT NULL DEFAULT 1,
                updated_at TEXT NOT NULL
            );",
        )
        .unwrap();
        for &(id, barcode, name, size, label_text, is_active) in products {
            conn.execute(
                "INSERT INTO products (id, barcode, name, size, label_text, is_active, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, '2026-01-01T00:00:00Z')",
                params![id, barcode, name, size, label_text, is_active],
            )
            .unwrap();
        }
    }

    fn encode_barcode_gif_bytes(text: &str, format: BarcodeFormat, transparent_bg: bool) -> Vec<u8> {
        let matrix = MultiFormatWriter::default()
            .encode(text, &format, 180, 60)
            .expect("encode barcode");
        let w = matrix.getWidth();
        let h = matrix.getHeight();
        let mut rgba = RgbaImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let px = if matrix.get(x, y) {
                    Rgba([0, 0, 0, 255])
                } else if transparent_bg {
                    Rgba([0, 0, 0, 0])
                } else {
                    Rgba([255, 255, 255, 255])
                };
                rgba.put_pixel(x, y, px);
            }
        }
        let mut bytes = Vec::new();
        {
            let mut enc = GifEncoder::new(&mut bytes);
            enc.encode_frame(Frame::new(rgba)).expect("encode gif");
        }
        bytes
    }

    #[tokio::test]
    async fn synthetic_barcode_gifs_match_exact_normalized_and_skip_macosx() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("pos.db");
        let zip_path = dir.path().join("labels.zip");
        let out_dir = dir.path().join("out");

        create_test_sqlite(
            &db_path,
            &[
                ("p1", "00285360", "Pantalon 36", Some("36"), None, 1),
                ("p2", "2884200", "Blusa 42", Some("42"), Some("EXISTE"), 1),
                ("p3", "AS070601", "Chamarra", Some("M"), None, 1),
                ("p4", "01000328", "Inactivo", None, None, 0),
            ],
        );

        let f = File::create(&zip_path).unwrap();
        let mut zw = ZipWriter::new(f);
        let opts = SimpleFileOptions::default();

        // Transparent UPC-E (exact match to 00285360)
        zw.start_file("00285360.gif", opts).unwrap();
        zw.write_all(&encode_barcode_gif_bytes("00285360", BarcodeFormat::UPC_E, true))
            .unwrap();

        // UPC-E matching leading-zero-stripped DB key 2884200
        zw.start_file("02884200.gif", opts).unwrap();
        zw.write_all(&encode_barcode_gif_bytes("02884200", BarcodeFormat::UPC_E, false))
            .unwrap();

        // Code 128 alphanumeric
        zw.start_file("as70601.gif", opts).unwrap();
        zw.write_all(&encode_barcode_gif_bytes("AS070601", BarcodeFormat::CODE_128, false))
            .unwrap();

        // Dead code (only inactive product matches)
        zw.start_file("dead.gif", opts).unwrap();
        zw.write_all(&encode_barcode_gif_bytes("01000328", BarcodeFormat::UPC_E, false))
            .unwrap();

        // Ignored __MACOSX entry
        zw.start_file("__MACOSX/._00285360.gif", opts).unwrap();
        zw.write_all(b"not a real gif").unwrap();
        zw.finish().unwrap();

        let summary = run(&ReconcileArgs {
            zip_path: Some(zip_path),
            postgres_url: None,
            sqlite_path: Some(db_path),
            out_dir: out_dir.clone(),
            apply: false,
            from_csv: None,
            ocr_cmd: None,
            no_ocr: true,
            overwrite_existing: false,
        })
        .await
        .unwrap();

        assert_eq!(summary.total_images, 4);
        assert_eq!(summary.matched_exact, 2);
        assert_eq!(summary.matched_normalized, 1);
        assert_eq!(summary.dead_code, 1);
        assert_eq!(summary.unreadable, 0);
        assert_eq!(summary.ambiguous, 0);
        assert!(!summary.applied);
        assert!(out_dir.join("reconcile-matched.csv").exists());
        assert!(out_dir.join("reconcile-dead.csv").exists());
        assert!(out_dir.join("reconcile-review.csv").exists());
        assert!(out_dir.join("reconcile-summary.json").exists());
    }

    #[tokio::test]
    async fn from_csv_dry_run_apply_and_overwrite_existing() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("pos.db");
        let csv_path = dir.path().join("reviewed.csv");
        let out_dir = dir.path().join("out");

        create_test_sqlite(
            &db_path,
            &[
                ("p1", "00285360", "Pantalon 36", Some("36"), None, 1),
                ("p2", "2884200", "Blusa 42", Some("42"), Some("KEEP ME"), 1),
            ],
        );

        std::fs::write(
            &csv_path,
            "filename,decoded_barcode,product_id,proposed_label_text\n\
             285.gif,00285360,,  Pantalón \"Niño\"   Extra Largo Modelo 2026 \n\
             288.gif,02884200,,NUEVA ETIQUETA\n",
        )
        .unwrap();

        let expected_clamped =
            normalize_and_clamp_label_text("  Pantalón \"Niño\"   Extra Largo Modelo 2026 ");

        // Dry run does not mutate DB.
        let dry = run(&ReconcileArgs {
            zip_path: None,
            postgres_url: None,
            sqlite_path: Some(db_path.clone()),
            out_dir: out_dir.clone(),
            apply: false,
            from_csv: Some(csv_path.clone()),
            ocr_cmd: None,
            no_ocr: true,
            overwrite_existing: false,
        })
        .await
        .unwrap();
        assert_eq!(dry.matched_exact, 1);
        assert_eq!(dry.matched_normalized, 1);
        assert_eq!(dry.updated_rows, 0);

        let conn = Connection::open(&db_path).unwrap();
        let p1_label: Option<String> = conn
            .query_row("SELECT label_text FROM products WHERE id='p1'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(p1_label, None);

        // Apply without --overwrite-existing updates p1, preserves p2.
        let applied = run(&ReconcileArgs {
            zip_path: None,
            postgres_url: None,
            sqlite_path: Some(db_path.clone()),
            out_dir: out_dir.clone(),
            apply: true,
            from_csv: Some(csv_path.clone()),
            ocr_cmd: None,
            no_ocr: true,
            overwrite_existing: false,
        })
        .await
        .unwrap();
        assert_eq!(applied.updated_rows, 1);
        assert_eq!(applied.skipped_existing, 1);

        let p1_label: Option<String> = conn
            .query_row("SELECT label_text FROM products WHERE id='p1'", [], |r| r.get(0))
            .unwrap();
        let p2_label: Option<String> = conn
            .query_row("SELECT label_text FROM products WHERE id='p2'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(p1_label.as_deref(), Some(expected_clamped.as_str()));
        assert_eq!(p2_label.as_deref(), Some("KEEP ME"));

        // Apply with --overwrite-existing updates both.
        let overwritten = run(&ReconcileArgs {
            zip_path: None,
            postgres_url: None,
            sqlite_path: Some(db_path.clone()),
            out_dir,
            apply: true,
            from_csv: Some(csv_path),
            ocr_cmd: None,
            no_ocr: true,
            overwrite_existing: true,
        })
        .await
        .unwrap();
        assert_eq!(overwritten.updated_rows, 2);
        assert_eq!(overwritten.skipped_existing, 0);

        let p2_label: Option<String> = conn
            .query_row("SELECT label_text FROM products WHERE id='p2'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(p2_label.as_deref(), Some("NUEVA ETIQUETA"));
    }

    #[tokio::test]
    async fn ambiguous_normalized_match_goes_to_review_and_is_not_applied() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("pos.db");
        let csv_path = dir.path().join("amb.csv");
        let out_dir = dir.path().join("out");

        create_test_sqlite(
            &db_path,
            &[
                ("p1", "285360", "A", None, None, 1),
                ("p2", "000285360", "B", None, None, 1),
            ],
        );
        std::fs::write(
            &csv_path,
            "filename,decoded_barcode,product_id,proposed_label_text\n\
             x.gif,0285360,,AMBIGUOUS LABEL\n",
        )
        .unwrap();

        let summary = run(&ReconcileArgs {
            zip_path: None,
            postgres_url: None,
            sqlite_path: Some(db_path.clone()),
            out_dir,
            apply: true,
            from_csv: Some(csv_path),
            ocr_cmd: None,
            no_ocr: true,
            overwrite_existing: true,
        })
        .await
        .unwrap();

        assert_eq!(summary.ambiguous, 1);
        assert_eq!(summary.updated_rows, 0);
    }

    #[test]
    fn decodes_vertical_barcodes_with_truncated_stop_patterns() {
        for (text, format, clip_modules, expected_pass) in [
            ("AS070601", BarcodeFormat::CODE_39, 6usize, "truncated_stop_code39"),
            ("AS70600", BarcodeFormat::CODE_128, 3usize, "truncated_stop_code128"),
        ] {
            let matrix = MultiFormatWriter::default()
                .encode(text, &format, 100, 60)
                .expect("encode barcode");
            let w = matrix.getWidth();
            let h = matrix.getHeight();
            let mid_y = h / 2;
            let mut min_dark_x = w;
            let mut max_dark_x = 0u32;
            for x in 0..w {
                if matrix.get(x, mid_y) {
                    min_dark_x = min_dark_x.min(x);
                    max_dark_x = max_dark_x.max(x);
                }
            }
            // Build 1-module-per-entry scanline; widen rxing's 2:1 Code 39 wide bars to 3:1 to
            // match the legacy GIF generator.
            let mut raw = Vec::with_capacity((max_dark_x + 1 - min_dark_x) as usize);
            for x in min_dark_x..=max_dark_x {
                raw.push(matrix.get(x, mid_y));
            }
            let mut modules = Vec::new();
            let mut i = 0usize;
            while i < raw.len() {
                let dark = raw[i];
                let start = i;
                while i < raw.len() && raw[i] == dark {
                    i += 1;
                }
                let mut len = i - start;
                if format == BarcodeFormat::CODE_39 && len == 2 {
                    len = 3;
                }
                for _ in 0..len {
                    modules.push(dark);
                }
            }
            // Clip the last `clip_modules` inside the stop pattern, scale to 2px/module.
            let kept = modules.len() - clip_modules;
            let bar_h = 60u32;
            let horiz_w = (kept * 2) as u32;
            let mut horiz = LumaImage {
                width: horiz_w,
                height: bar_h,
                pixels: vec![255u8; (horiz_w as usize) * (bar_h as usize)],
            };
            for dx in 0..kept {
                let val = if modules[dx] { 0u8 } else { 255u8 };
                for y in 0..bar_h {
                    let row = (y as usize) * (horiz_w as usize);
                    horiz.pixels[row + dx * 2] = val;
                    horiz.pixels[row + dx * 2 + 1] = val;
                }
            }
            // Rotate 270 CW (so rot_90_cw restores the horizontal orientation with clipped right stop).
            let vert = horiz.rotate_90_cw().rotate_90_cw().rotate_90_cw();
            let padded = vert.pad_white(QUIET_ZONE_PX);
            let decoded = decode_barcode_multipass(&padded)
                .unwrap_or_else(|| panic!("failed to decode clipped {text} ({format:?})"));
            assert_eq!(decoded.0, text);
            assert_eq!(decoded.1, format!("{format:?}"));
            assert_eq!(decoded.2, expected_pass);
        }
    }
}
