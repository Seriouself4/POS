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
use pos_core::epl::{format_label_price, normalize_and_clamp_label_text};
use rusqlite::{params, Connection};
use rxing::common::{GlobalHistogramBinarizer, HybridBinarizer};
use rxing::{
    BarcodeFormat, BinaryBitmap, DecodeHints, Luma8LuminanceSource, MultiFormatReader, Reader,
    ResultPoint,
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
    pub duplicate_conflicts: usize,
    pub dead_code: usize,
    pub unreadable: usize,
    pub ocr_backend: String,
    pub ocr_attempted: usize,
    pub ocr_succeeded: usize,
    pub from_csv: bool,
    pub applied: bool,
    pub updated_rows: usize,
    pub restored_upce: usize,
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
    price_cents: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MatchStatus {
    MatchedExact,
    MatchedNormalized,
    Ambiguous,
    ConflictDuplicateProduct,
    DeadCode,
    Unreadable,
}

impl MatchStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::MatchedExact => "MATCHED_EXACT",
            Self::MatchedNormalized => "MATCHED_NORMALIZED",
            Self::Ambiguous => "AMBIGUOUS",
            Self::ConflictDuplicateProduct => "CONFLICT_DUPLICATE_PRODUCT",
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
    pub db_price_cents: String,
    #[serde(default)]
    pub db_price_display: String,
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

    fn crop_rows(&self, y0: u32, y1: u32) -> Self {
        let start = y0.min(self.height);
        let end = y1.min(self.height);
        if end <= start || self.width == 0 {
            return Self {
                width: self.width,
                height: 0,
                pixels: Vec::new(),
            };
        }
        let w = self.width as usize;
        let pixels = self.pixels[(start as usize) * w..(end as usize) * w].to_vec();
        Self {
            width: self.width,
            height: end - start,
            pixels,
        }
    }

    fn has_dark_pixels(&self, threshold: u8) -> bool {
        self.pixels.iter().any(|&px| px < threshold)
    }

    fn row_transition_count(&self, y: u32) -> usize {
        if y >= self.height || self.width < 2 {
            return 0;
        }
        let w = self.width as usize;
        let row = &self.pixels[(y as usize) * w..((y as usize) + 1) * w];
        let mut transitions = 0usize;
        let mut prev_dark = row[0] < 128;
        for &px in &row[1..] {
            let dark = px < 128;
            if dark != prev_dark {
                transitions += 1;
                prev_dark = dark;
            }
        }
        transitions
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

#[derive(Debug, Clone)]
struct DecodeHit {
    text: String,
    symbology: String,
    pass: &'static str,
    barcode_y_hint: Option<u32>,
}

fn try_decode_luma_with_points(
    img: &LumaImage,
    hints: &DecodeHints,
) -> Option<(String, String, Option<u32>)> {
    let mut reader = MultiFormatReader::default();

    let source_h = Luma8LuminanceSource::new(img.pixels.clone(), img.width, img.height);
    let mut bm_h = BinaryBitmap::new(HybridBinarizer::new(source_h));
    if let Ok(res) = reader.decode_with_hints(&mut bm_h, hints) {
        let min_y = res
            .getPoints()
            .iter()
            .map(|p| p.getY().max(0.0) as u32)
            .min();
        return Some((
            res.getText().trim().to_string(),
            format!("{:?}", res.getBarcodeFormat()),
            min_y,
        ));
    }

    let source_g = Luma8LuminanceSource::new(img.pixels.clone(), img.width, img.height);
    let mut bm_g = BinaryBitmap::new(GlobalHistogramBinarizer::new(source_g));
    if let Ok(res) = reader.decode_with_hints(&mut bm_g, hints) {
        let min_y = res
            .getPoints()
            .iter()
            .map(|p| p.getY().max(0.0) as u32)
            .min();
        return Some((
            res.getText().trim().to_string(),
            format!("{:?}", res.getBarcodeFormat()),
            min_y,
        ));
    }

    None
}

fn try_decode_luma(img: &LumaImage, hints: &DecodeHints) -> Option<(String, String)> {
    try_decode_luma_with_points(img, hints).map(|(text, fmt, _)| (text, fmt))
}

fn untransform_point_y(
    y: Option<u32>,
    pass_scale: u32,
    rot_deg: u16,
    padded_w: u32,
    padded_h: u32,
    luma_h: u32,
) -> Option<u32> {
    // Only un-transform horizontal passes directly; for rotated barcodes rely on transition density.
    if rot_deg != 0 {
        return None;
    }
    let py = y? / pass_scale;
    if py >= padded_h || padded_w == 0 {
        return None;
    }
    let unpadded = py.saturating_sub(QUIET_ZONE_PX);
    Some(unpadded.min(luma_h))
}

fn decode_barcode_multipass_with_hint(
    padded: &LumaImage,
    luma_h: u32,
) -> Option<DecodeHit> {
    if padded.width == 0 || padded.height == 0 {
        return None;
    }
    let hints = target_hints();

    if let Some((text, fmt, py)) = try_decode_luma_with_points(padded, &hints) {
        return Some(DecodeHit {
            text,
            symbology: fmt,
            pass: "orig",
            barcode_y_hint: untransform_point_y(py, 1, 0, padded.width, padded.height, luma_h),
        });
    }

    let up2 = padded.upscale_nearest(2);
    if let Some((text, fmt, py)) = try_decode_luma_with_points(&up2, &hints) {
        return Some(DecodeHit {
            text,
            symbology: fmt,
            pass: "scale_2x",
            barcode_y_hint: untransform_point_y(py, 2, 0, padded.width, padded.height, luma_h),
        });
    }

    let up3 = padded.upscale_nearest(3);
    if let Some((text, fmt, py)) = try_decode_luma_with_points(&up3, &hints) {
        return Some(DecodeHit {
            text,
            symbology: fmt,
            pass: "scale_3x",
            barcode_y_hint: untransform_point_y(py, 3, 0, padded.width, padded.height, luma_h),
        });
    }

    let bin = padded.binarize_otsu();
    if let Some((text, fmt, py)) = try_decode_luma_with_points(&bin, &hints) {
        return Some(DecodeHit {
            text,
            symbology: fmt,
            pass: "binarized",
            barcode_y_hint: untransform_point_y(py, 1, 0, padded.width, padded.height, luma_h),
        });
    }

    let bin2 = bin.upscale_nearest(2);
    if let Some((text, fmt, py)) = try_decode_luma_with_points(&bin2, &hints) {
        return Some(DecodeHit {
            text,
            symbology: fmt,
            pass: "binarized_2x",
            barcode_y_hint: untransform_point_y(py, 2, 0, padded.width, padded.height, luma_h),
        });
    }

    let r90 = padded.rotate_90_cw();
    if let Some((text, fmt, _)) = try_decode_luma_with_points(&r90, &hints) {
        return Some(DecodeHit {
            text,
            symbology: fmt,
            pass: "rot_90",
            barcode_y_hint: None,
        });
    }

    let r180 = r90.rotate_90_cw();
    if let Some((text, fmt, _)) = try_decode_luma_with_points(&r180, &hints) {
        return Some(DecodeHit {
            text,
            symbology: fmt,
            pass: "rot_180",
            barcode_y_hint: None,
        });
    }

    let r270 = r180.rotate_90_cw();
    if let Some((text, fmt, _)) = try_decode_luma_with_points(&r270, &hints) {
        return Some(DecodeHit {
            text,
            symbology: fmt,
            pass: "rot_270",
            barcode_y_hint: None,
        });
    }

    if let Some((text, fmt, pass)) = try_decode_truncated_stop(&r90, &hints) {
        return Some(DecodeHit {
            text,
            symbology: fmt,
            pass,
            barcode_y_hint: None,
        });
    }

    if let Some((text, fmt, pass)) = try_decode_truncated_stop(padded, &hints) {
        return Some(DecodeHit {
            text,
            symbology: fmt,
            pass,
            barcode_y_hint: None,
        });
    }

    None
}

/// Decodes a barcode from an image using white-compositing, quiet-zone padding, and multi-pass retries.
#[cfg(test)]
fn decode_barcode_multipass(padded: &LumaImage) -> Option<(String, String, &'static str)> {
    decode_barcode_multipass_with_hint(padded, padded.height.saturating_sub(QUIET_ZONE_PX * 2))
        .map(|h| (h.text, h.symbology, h.pass))
}

/// Detects the top row (`barcode_y0`) of a horizontal barcode band in unpadded `luma` coordinates.
/// Uses `rxing` y-hint walk-up first, then falls back to horizontal transition density scan
/// (`>= 16` black↔white transitions/row across a contiguous band `>= 12%` of image height).
fn detect_barcode_y0(luma: &LumaImage, rxing_y_hint: Option<u32>) -> Option<u32> {
    const MIN_TRANSITIONS: usize = 16;
    if luma.width == 0 || luma.height < 4 {
        return None;
    }

    if let Some(hint_y) = rxing_y_hint {
        let mut y = hint_y.min(luma.height - 1);
        // Walk upward only if the hint row itself lies inside the high-density barcode band.
        if luma.row_transition_count(y) >= MIN_TRANSITIONS {
            while y > 0 && luma.row_transition_count(y - 1) >= MIN_TRANSITIONS {
                y -= 1;
            }
            return Some(y);
        }
    }

    let min_band_h = ((luma.height as usize) * 12).div_ceil(100).max(4);
    let mut run_start: Option<u32> = None;
    let mut run_len = 0usize;
    for y in 0..luma.height {
        if luma.row_transition_count(y) >= MIN_TRANSITIONS {
            if run_start.is_none() {
                run_start = Some(y);
                run_len = 1;
            } else {
                run_len += 1;
            }
            if run_len >= min_band_h {
                return run_start;
            }
        } else {
            run_start = None;
            run_len = 0;
        }
    }

    rxing_y_hint
}

/// Isolates the upper description text ROI `[0 .. barcode_y0 - 2]` from `luma`.
fn isolate_description_roi(luma: &LumaImage, rxing_y_hint: Option<u32>) -> (LumaImage, Option<u32>) {
    let barcode_y0 = detect_barcode_y0(luma, rxing_y_hint);
    let Some(y0) = barcode_y0 else {
        return (luma.clone(), None);
    };
    let crop_h = y0.saturating_sub(2);
    if crop_h < 4 {
        return (luma.crop_rows(0, 0), Some(y0));
    }
    let cropped = luma.crop_rows(0, crop_h);
    (cropped, Some(y0))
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

#[derive(Debug, Clone)]
struct OcrToken {
    text: String,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    line_key: (i32, i32, i32),
}

fn parse_tesseract_tsv(tsv: &str, scale: u32, pad: u32) -> Vec<OcrToken> {
    let mut tokens = Vec::new();
    let s = scale.max(1) as i32;
    let p = pad as i32;
    for (idx, line) in tsv.lines().enumerate() {
        if idx == 0 && line.starts_with("level\t") {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 12 {
            continue;
        }
        if cols[0] != "5" {
            continue;
        }
        let text = cols[11].trim();
        if text.is_empty() {
            continue;
        }
        let block = cols[2].parse::<i32>().unwrap_or(0);
        let par = cols[3].parse::<i32>().unwrap_or(0);
        let ln = cols[4].parse::<i32>().unwrap_or(0);
        let left = cols[6].parse::<i32>().unwrap_or(0) / s - p;
        let top = cols[7].parse::<i32>().unwrap_or(0) / s - p;
        let width = cols[8].parse::<i32>().unwrap_or(0) / s;
        let height = cols[9].parse::<i32>().unwrap_or(0) / s;
        tokens.push(OcrToken {
            text: text.to_string(),
            left,
            top,
            width,
            height,
            line_key: (block, par, ln),
        });
    }
    tokens
}

fn is_price_token(tok: &str) -> bool {
    let t = tok.trim();
    if t.is_empty() {
        return false;
    }
    if t == "$" {
        return true;
    }
    let no_dollar = t.strip_prefix('$').unwrap_or(t);
    let has_dollar = t.starts_with('$');
    if has_dollar && !no_dollar.is_empty() && no_dollar.chars().all(|c| c.is_ascii_digit() || c == ',' || c == '.') {
        return true;
    }
    // Formatted thousands currency e.g. 1,250 or 1,250.00
    if no_dollar.contains(',') {
        let parts: Vec<&str> = no_dollar.split('.').collect();
        if parts.len() <= 2 && (parts.len() == 1 || (parts[1].len() == 2 && parts[1].chars().all(|c| c.is_ascii_digit()))) {
            let groups: Vec<&str> = parts[0].split(',').collect();
            if groups.len() >= 2
                && !groups[0].is_empty()
                && groups[0].len() <= 3
                && groups[0].chars().all(|c| c.is_ascii_digit())
                && groups[1..].iter().all(|g| g.len() == 3 && g.chars().all(|c| c.is_ascii_digit()))
            {
                return true;
            }
        }
    }
    // Decimal price e.g. 320.00 or 99.50
    if let Some((whole, frac)) = no_dollar.split_once('.') {
        if !whole.is_empty()
            && whole.chars().all(|c| c.is_ascii_digit())
            && frac.len() == 2
            && frac.chars().all(|c| c.is_ascii_digit())
        {
            return true;
        }
    }
    false
}

fn is_hri_token_match(tok: &str, decoded_barcode: &str) -> bool {
    let bc = decoded_barcode.trim();
    if bc.is_empty() {
        return false;
    }
    let clean_tok: String = tok.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    if clean_tok.is_empty() {
        return false;
    }
    let clean_bc: String = bc.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    if clean_tok.eq_ignore_ascii_case(&clean_bc) {
        return true;
    }
    if clean_tok.chars().all(|c| c.is_ascii_digit()) {
        let norm_bc = normalize_barcode_key(&clean_bc);
        if clean_tok.len() >= 5 && (clean_tok == norm_bc || clean_bc.starts_with(&clean_tok)) {
            return true;
        }
        if clean_bc.len() == 8 && clean_tok.len() >= 5 && clean_bc[1..7].contains(&clean_tok) {
            return true;
        }
    }
    false
}

fn filter_hri_digit_runs(tokens: &[&str], decoded_barcode: &str) -> Vec<bool> {
    let mut drop = vec![false; tokens.len()];
    let bc_digits: String = decoded_barcode
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    if bc_digits.is_empty() {
        return drop;
    }
    let norm_bc = normalize_barcode_key(&bc_digits);
    let mut i = 0usize;
    while i < tokens.len() {
        let clean: String = tokens[i]
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect();
        if clean.is_empty() || !clean.chars().all(|c| c.is_ascii_digit()) {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < tokens.len() {
            let cj: String = tokens[j]
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .collect();
            if cj.is_empty() || !cj.chars().all(|c| c.is_ascii_digit()) {
                break;
            }
            j += 1;
        }
        let digit_tokens: Vec<String> = tokens[i..j]
            .iter()
            .map(|t| {
                t.chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .collect::<String>()
            })
            .collect();
        let mut a = 0usize;
        while a < digit_tokens.len() {
            let mut matched_end = None;
            let mut concat = String::new();
            for b in a..digit_tokens.len() {
                concat.push_str(&digit_tokens[b]);
                let norm_concat = normalize_barcode_key(&concat);
                let matches = (concat.len() >= 6
                    && (concat == bc_digits || norm_concat == norm_bc))
                    || (bc_digits.len() == 8
                        && concat.len() >= 6
                        && bc_digits.starts_with(&concat))
                    || (bc_digits.len() == 8 && concat.len() == 6 && bc_digits[1..7] == concat);
                if matches {
                    matched_end = Some(b + 1);
                }
            }
            if let Some(end) = matched_end {
                for d in &mut drop[i + a..i + end] {
                    *d = true;
                }
                a = end;
            } else {
                a += 1;
            }
        }
        i = j;
    }
    drop
}

fn filter_ocr_tokens(
    tokens: &[OcrToken],
    roi_w: i32,
    roi_h: i32,
    decoded_barcode: &str,
) -> (String, String) {
    let raw = tokens
        .iter()
        .map(|t| t.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");

    let in_roi: Vec<&OcrToken> = tokens
        .iter()
        .filter(|t| t.top < roi_h && (t.top + t.height.max(1)) <= roi_h + 2)
        .collect();

    let texts: Vec<&str> = in_roi.iter().map(|t| t.text.as_str()).collect();
    let hri_run_drop = filter_hri_digit_runs(&texts, decoded_barcode);

    // Identify isolated right-edge numeric price stamps.
    let mut kept = Vec::new();
    for (idx, tok) in in_roi.iter().enumerate() {
        if hri_run_drop[idx] || is_price_token(&tok.text) || is_hri_token_match(&tok.text, decoded_barcode) {
            continue;
        }
        let is_pure_digits = tok.text.len() >= 2 && tok.text.chars().all(|c| c.is_ascii_digit());
        if is_pure_digits && roi_w > 0 && tok.left >= (roi_w * 65) / 100 {
            let has_close_left_word = in_roi.iter().enumerate().any(|(other_idx, other)| {
                other_idx != idx
                    && other.line_key == tok.line_key
                    && !is_price_token(&other.text)
                    && other.left + other.width <= tok.left
                    && (tok.left - (other.left + other.width)) < roi_w / 3
            });
            if !has_close_left_word {
                continue;
            }
        }
        kept.push(tok.text.as_str());
    }

    (raw, kept.join(" "))
}

fn filter_plain_ocr_text(raw: &str, decoded_barcode: &str) -> String {
    let parts: Vec<&str> = raw.split_whitespace().collect();
    let hri_run_drop = filter_hri_digit_runs(&parts, decoded_barcode);
    let kept: Vec<&str> = parts
        .iter()
        .enumerate()
        .filter(|(idx, tok)| {
            !hri_run_drop[*idx] && !is_price_token(tok) && !is_hri_token_match(tok, decoded_barcode)
        })
        .map(|(_, tok)| *tok)
        .collect();
    kept.join(" ")
}

enum OcrResult {
    Tsv(Vec<OcrToken>),
    Plain(String),
}

fn run_ocr(backend: &OcrBackend, roi: &LumaImage) -> Option<OcrResult> {
    if matches!(backend, OcrBackend::None) || roi.width == 0 || roi.height == 0 {
        return None;
    }
    if !roi.has_dark_pixels(200) {
        return None;
    }

    let padded = roi.pad_white(QUIET_ZONE_PX);
    let scale = if padded.height < 200 { 2 } else { 1 };
    let ocr_img = if scale > 1 {
        padded.upscale_nearest(scale)
    } else {
        padded
    };

    let tmp = tempfile::Builder::new()
        .prefix("pos-ocr-")
        .suffix(".png")
        .tempfile()
        .ok()?;
    ocr_img.save_png(tmp.path()).ok()?;

    match backend {
        OcrBackend::None => None,
        OcrBackend::Tesseract { bin } => {
            let spa_eng = Command::new(bin)
                .arg(tmp.path())
                .arg("stdout")
                .args(["--psm", "6", "-l", "spa+eng", "tsv"])
                .output()
                .ok();
            let out = match spa_eng {
                Some(o) if o.status.success() => o,
                _ => Command::new(bin)
                    .arg(tmp.path())
                    .arg("stdout")
                    .args(["--psm", "6", "tsv"])
                    .output()
                    .ok()?,
            };
            if !out.status.success() {
                return None;
            }
            let tsv = String::from_utf8_lossy(&out.stdout);
            let tokens = parse_tesseract_tsv(&tsv, scale, QUIET_ZONE_PX);
            if tokens.is_empty() {
                None
            } else {
                Some(OcrResult::Tsv(tokens))
            }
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
            let cleaned = String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            if cleaned.is_empty() {
                None
            } else {
                Some(OcrResult::Plain(cleaned))
            }
        }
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
                "SELECT id, barcode, name, size, label_text, price_cents FROM products WHERE is_active = 1 ORDER BY id",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(ProductRow {
                    id: r.get(0)?,
                    barcode: r.get(1)?,
                    name: r.get(2)?,
                    size: r.get(3)?,
                    label_text: r.get(4)?,
                    price_cents: r.get(5)?,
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
                "SELECT id::text, barcode, name, size, label_text, price_cents FROM products WHERE is_active = TRUE ORDER BY id",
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
                    price_cents: r.try_get(5)?,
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

        let hit_opt = decode_barcode_multipass_with_hint(&padded, luma.height);
        let decoded_for_filter = hit_opt
            .as_ref()
            .map(|h| h.text.as_str())
            .unwrap_or("");
        let y_hint = hit_opt.as_ref().and_then(|h| h.barcode_y_hint);
        let (roi, _barcode_y0) = isolate_description_roi(&luma, y_hint);

        let (ocr_raw, ocr_filtered) = if !matches!(ocr_backend, OcrBackend::None) {
            summary.ocr_attempted += 1;
            match run_ocr(ocr_backend, &roi) {
                Some(OcrResult::Tsv(tokens)) => {
                    let (raw, filtered) = filter_ocr_tokens(
                        &tokens,
                        roi.width as i32,
                        roi.height as i32,
                        decoded_for_filter,
                    );
                    if !filtered.is_empty() {
                        summary.ocr_succeeded += 1;
                    }
                    (raw, filtered)
                }
                Some(OcrResult::Plain(raw)) => {
                    let filtered = filter_plain_ocr_text(&raw, decoded_for_filter);
                    if !filtered.is_empty() {
                        summary.ocr_succeeded += 1;
                    }
                    (raw, filtered)
                }
                None => (String::new(), String::new()),
            }
        } else {
            (String::new(), String::new())
        };
        let proposed_label_text = if ocr_filtered.is_empty() {
            String::new()
        } else {
            normalize_and_clamp_label_text(&ocr_filtered)
        };

        let Some(hit) = hit_opt else {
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
        let (decoded, symbology, pass) = (hit.text, hit.symbology, hit.pass);

        let (status, product_opt, match_kind, notes) = index.match_barcode(&decoded);
        match status {
            MatchStatus::MatchedExact => summary.matched_exact += 1,
            MatchStatus::MatchedNormalized => summary.matched_normalized += 1,
            MatchStatus::Ambiguous => summary.ambiguous += 1,
            MatchStatus::ConflictDuplicateProduct => summary.duplicate_conflicts += 1,
            MatchStatus::DeadCode => summary.dead_code += 1,
            MatchStatus::Unreadable => summary.unreadable += 1,
        }

        let (
            product_id,
            db_barcode,
            db_price_cents,
            db_price_display,
            product_name,
            product_size,
            existing_label_text,
        ) = if let Some(p) = product_opt {
            (
                p.id.clone(),
                p.barcode.clone(),
                p.price_cents.to_string(),
                format_label_price(p.price_cents),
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
            db_price_cents,
            db_price_display,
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
            MatchStatus::ConflictDuplicateProduct => summary.duplicate_conflicts += 1,
            MatchStatus::DeadCode => summary.dead_code += 1,
            MatchStatus::Unreadable => summary.unreadable += 1,
        }

        row.status = status.as_str().to_string();
        row.match_kind = match_kind.to_string();
        row.notes = notes;
        if let Some(p) = product_opt {
            row.product_id = p.id.clone();
            row.db_barcode = p.barcode.clone();
            row.db_price_cents = p.price_cents.to_string();
            row.db_price_display = format_label_price(p.price_cents);
            row.product_name = p.name.clone();
            row.product_size = p.size.clone().unwrap_or_default();
            row.existing_label_text = p.label_text.clone().unwrap_or_default();
        } else {
            row.product_id.clear();
            row.db_barcode.clear();
            row.db_price_cents.clear();
            row.db_price_display.clear();
            row.product_name.clear();
            row.product_size.clear();
            row.existing_label_text.clear();
        }

        rows.push(row);
    }

    Ok(rows)
}

fn detect_duplicate_product_conflicts(
    rows: &mut [ReconcileRow],
    summary: &mut ReconcileSummary,
) {
    let mut by_pid: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (idx, row) in rows.iter().enumerate() {
        if (row.status == MatchStatus::MatchedExact.as_str()
            || row.status == MatchStatus::MatchedNormalized.as_str())
            && !row.product_id.is_empty()
        {
            by_pid.entry(row.product_id.clone()).or_default().push(idx);
        }
    }

    let mut matched_exact = 0usize;
    let mut matched_normalized = 0usize;
    let mut duplicate_conflicts = 0usize;

    for (pid, indices) in by_pid {
        if indices.len() < 2 {
            continue;
        }
        let mut distinct_texts: Vec<String> = Vec::new();
        let mut non_empty_count = 0usize;
        for &idx in &indices {
            let norm = normalize_and_clamp_label_text(&rows[idx].proposed_label_text);
            if !norm.is_empty() {
                non_empty_count += 1;
                if !distinct_texts.contains(&norm) {
                    distinct_texts.push(norm);
                }
            }
        }
        if distinct_texts.len() >= 2 {
            duplicate_conflicts += 1;
            let joined = distinct_texts.join(" | ");
            for &idx in &indices {
                rows[idx].status = MatchStatus::ConflictDuplicateProduct.as_str().to_string();
                let note = format!(
                    "conflicting proposed_label_text for product_id '{pid}': {joined}"
                );
                if rows[idx].notes.is_empty() {
                    rows[idx].notes = note;
                } else {
                    rows[idx].notes = format!("{}; {note}", rows[idx].notes);
                }
            }
        } else if non_empty_count >= 2 {
            let note = format!("duplicate match for product_id '{pid}' deduplicated (identical label_text)");
            for &idx in &indices {
                if rows[idx].notes.is_empty() {
                    rows[idx].notes = note.clone();
                } else {
                    rows[idx].notes = format!("{}; {note}", rows[idx].notes);
                }
            }
        }
    }

    for row in rows.iter() {
        if row.status == MatchStatus::MatchedExact.as_str() {
            matched_exact += 1;
        } else if row.status == MatchStatus::MatchedNormalized.as_str() {
            matched_normalized += 1;
        }
    }
    summary.matched_exact = matched_exact;
    summary.matched_normalized = matched_normalized;
    summary.duplicate_conflicts = duplicate_conflicts;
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

fn is_size_like_token(tok: &str, product_size: &str) -> bool {
    let t = tok.trim();
    if t.is_empty() {
        return false;
    }
    if !product_size.trim().is_empty() && t.eq_ignore_ascii_case(product_size.trim()) {
        return true;
    }
    if t.len() <= 4 && t.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    matches!(
        t.to_ascii_uppercase().as_str(),
        "XXS" | "XS" | "S" | "CH" | "M" | "MD" | "L" | "G" | "GD" | "LG" | "XL" | "XG" | "EG"
            | "XXL" | "2XL" | "3XL" | "4XL" | "UNITALLA" | "UNI"
    )
}

fn sanitize_proposed_label_text(raw: &str, product_size: &str) -> String {
    let normalized = normalize_and_clamp_label_text(raw);
    let mut tokens: Vec<&str> = normalized.split_whitespace().collect();
    while tokens.len() >= 2 {
        let last = tokens[tokens.len() - 1];
        let prev = tokens[tokens.len() - 2];
        if last.eq_ignore_ascii_case(prev) && is_size_like_token(last, product_size) {
            tokens.pop();
        } else {
            break;
        }
    }
    tokens.join(" ")
}

async fn apply_updates(
    index: &ProductIndex,
    args: &ReconcileArgs,
    rows: &[ReconcileRow],
    summary: &mut ReconcileSummary,
) -> Result<()> {
    let mut restores = BTreeMap::new();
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
        // CSV product IDs alone are not proof of a barcode match.
        let code = row.decoded_barcode.trim();
        let key = normalize_barcode_key(code);
        if row.symbology == "UPC_E"
            && pos_core::epl::barcode::is_valid_upce(code)
            && row.db_barcode != code
            && key == normalize_barcode_key(&row.db_barcode)
            && index.by_norm.get(&key).is_some_and(|ids| ids.len() == 1)
        {
            restores.insert(&row.product_id, (&row.db_barcode, code));
        }
        let proposed = sanitize_proposed_label_text(&row.proposed_label_text, &row.product_size);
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

    if pending.is_empty() && restores.is_empty() {
        return Ok(());
    }

    match (&args.sqlite_path, &args.postgres_url) {
        (Some(sqlite_path), None) => {
            let mut conn = Connection::open(sqlite_path)
                .with_context(|| format!("opening SQLite DB {}", sqlite_path.display()))?;
            let tx = conn.transaction()?;
            let now = Utc::now().to_rfc3339();
            for (id, (old, code)) in &restores {
                summary.restored_upce += tx.execute(
                    "UPDATE products SET barcode = ?1, updated_at = ?2 WHERE id = ?3 AND barcode = ?4
                     AND NOT EXISTS (SELECT 1 FROM products WHERE barcode = ?1)
                     AND NOT EXISTS (SELECT 1 FROM legacy_scan_aliases WHERE barcode = ?1 AND product_id <> ?3)",
                    params![code, now, id, old],
                )?;
            }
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
            let has_cutover: bool =
                sqlx::query_scalar("SELECT to_regclass('legacy_cutover') IS NOT NULL")
                    .fetch_one(&mut *tx)
                    .await?;
            let restore_sql = if has_cutover {
                "UPDATE products SET barcode = $1, updated_at = $2 WHERE id = $3::uuid AND barcode = $4
                 AND NOT EXISTS (SELECT 1 FROM products WHERE barcode = $1)
                 AND NOT EXISTS (
                     SELECT 1 FROM legacy_cutover lc
                     WHERE jsonb_typeof(lc.evidence->'scan_aliases') = 'object'
                       AND lc.evidence->'scan_aliases'->>$1 IS NOT NULL
                       AND lower(lc.evidence->'scan_aliases'->>$1) <> lower($3)
                 )"
            } else {
                "UPDATE products SET barcode = $1, updated_at = $2 WHERE id = $3::uuid AND barcode = $4
                 AND NOT EXISTS (SELECT 1 FROM products WHERE barcode = $1)"
            };
            let now = Utc::now();
            for (id, (old, code)) in &restores {
                summary.restored_upce += sqlx::query(restore_sql)
                    .bind(*code)
                    .bind(now)
                    .bind(id.as_str())
                    .bind(old.as_str())
                    .execute(&mut *tx)
                    .await?
                    .rows_affected() as usize;
            }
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

    let mut rows = if let Some(csv_path) = &args.from_csv {
        process_from_csv(csv_path, &index, &mut summary)?
    } else {
        let zip_path = args.zip_path.as_deref().expect("checked above");
        process_zip_images(zip_path, &index, &ocr_backend, &mut summary)?
    };

    detect_duplicate_product_conflicts(&mut rows, &mut summary);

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
                || r.status == MatchStatus::ConflictDuplicateProduct.as_str()
        })
        .collect();

    write_csv(&args.out_dir.join("reconcile-matched.csv"), &matched)?;
    write_csv(&args.out_dir.join("reconcile-dead.csv"), &dead)?;
    write_csv(&args.out_dir.join("reconcile-review.csv"), &review)?;

    if args.apply {
        apply_updates(&index, args, &rows, &mut summary).await?;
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
            "CREATE TABLE legacy_scan_aliases (barcode TEXT PRIMARY KEY, product_id TEXT NOT NULL);
            CREATE TABLE products (
                id TEXT PRIMARY KEY,
                barcode TEXT NOT NULL,
                name TEXT NOT NULL,
                size TEXT,
                label_text TEXT,
                price_cents INTEGER NOT NULL DEFAULT 32000,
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
    async fn restore_only_verified_unique_upce_without_ocr() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("pos.db");
        create_test_sqlite(&db, &[
            ("a", "230360", "Bleach", None, Some("KEEP"), 1),
            ("b", "2884200", "B", None, None, 1),
            ("c", "02884200", "C", None, None, 1),
            ("d", "285361", "D", None, None, 1),
            ("e", "1000328", "E", None, None, 1),
        ]);
        let csv = dir.path().join("review.csv");
        std::fs::write(&csv, "product_id,decoded_barcode,symbology\na,00230360,UPC_E\nb,02884200,UPC_E\nd,00285361,UPC_E\ne,01000328,CODE_128\ne,00285360,UPC_E\n").unwrap();
        let mut args = ReconcileArgs {
            zip_path: None, postgres_url: None, sqlite_path: Some(db.clone()),
            out_dir: dir.path().join("out"), from_csv: Some(csv), apply: false,
            overwrite_existing: false, no_ocr: true, ocr_cmd: None,
        };
        assert_eq!(run(&args).await.unwrap().restored_upce, 0);
        args.apply = true;
        assert_eq!(run(&args).await.unwrap().restored_upce, 1);
        assert_eq!(run(&args).await.unwrap().restored_upce, 0);
        let conn = Connection::open(db).unwrap();
        let value: String = conn.query_row("SELECT barcode || label_text FROM products WHERE id='a'", [], |r| r.get(0)).unwrap();
        assert_eq!(value, "00230360KEEP");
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

    #[tokio::test]
    async fn apply_updates_strips_duplicate_trailing_size_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("pos.db");
        create_test_sqlite(
            &db,
            &[
                ("p1", "230360", "BLEACH VAQUERO 36", Some("36"), None, 1),
                ("p2", "02884200", "BLUSA M", Some("M"), None, 1),
            ],
        );
        let csv = dir.path().join("dup_size.csv");
        std::fs::write(
            &csv,
            "product_id,decoded_barcode,symbology,proposed_label_text\n\
             p1,00230360,UPC_E,BLEACH VAQUERO 36 36\n\
             p2,02884200,UPC_E,BLUSA M M\n",
        )
        .unwrap();
        let summary = run(&ReconcileArgs {
            zip_path: None,
            postgres_url: None,
            sqlite_path: Some(db.clone()),
            out_dir: dir.path().join("out"),
            from_csv: Some(csv),
            apply: true,
            overwrite_existing: false,
            no_ocr: true,
            ocr_cmd: None,
        })
        .await
        .unwrap();
        assert_eq!(summary.restored_upce, 1);
        assert_eq!(summary.updated_rows, 2);
        let conn = Connection::open(db).unwrap();
        let p1: (String, String) = conn
            .query_row("SELECT barcode, label_text FROM products WHERE id='p1'", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        let p2: String = conn
            .query_row("SELECT label_text FROM products WHERE id='p2'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(p1, ("00230360".to_string(), "BLEACH VAQUERO 36".to_string()));
        assert_eq!(p2, "BLUSA M");
    }

    #[tokio::test]
    async fn reconciled_codigos_products_have_valid_upce_and_render_standard_epl2() {
        use pos_core::epl::barcode::{classify_symbology, LabelSymbology};
        use pos_core::epl::{render_label_epl, LabelData, LabelPrinterConfig};

        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("pos.db");
        create_test_sqlite(
            &db,
            &[("p1", "230360", "Bleach Vaquero 36", Some("36"), None, 1)],
        );
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute("UPDATE products SET price_cents = 43900 WHERE id = 'p1'", [])
                .unwrap();
        }
        let csv = dir.path().join("codigos.csv");
        std::fs::write(
            &csv,
            "product_id,decoded_barcode,symbology,proposed_label_text\n\
             p1,00230360,UPC_E,BLEACH VAQUERO 36 36\n",
        )
        .unwrap();

        let summary = run(&ReconcileArgs {
            zip_path: None,
            postgres_url: None,
            sqlite_path: Some(db.clone()),
            out_dir: dir.path().join("out"),
            from_csv: Some(csv),
            apply: true,
            overwrite_existing: false,
            no_ocr: true,
            ocr_cmd: None,
        })
        .await
        .unwrap();
        assert_eq!(summary.restored_upce, 1);
        assert_eq!(summary.updated_rows, 1);

        let conn = Connection::open(&db).unwrap();
        let (barcode, name, size, label_text, price_cents): (
            String,
            String,
            Option<String>,
            Option<String>,
            i64,
        ) = conn
            .query_row(
                "SELECT barcode, name, size, label_text, price_cents FROM products WHERE id = 'p1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();

        assert_eq!(barcode, "00230360");
        assert_eq!(barcode.len(), 8);
        assert!(barcode.starts_with('0'));
        assert!(barcode.bytes().all(|b| b.is_ascii_digit()));
        assert_eq!(classify_symbology(&barcode).unwrap(), LabelSymbology::UpcE);
        assert_eq!(label_text.as_deref(), Some("BLEACH VAQUERO 36"));
        assert!(!label_text.as_deref().unwrap().contains("36 36"));

        let cfg = LabelPrinterConfig::default();
        assert_eq!((cfg.rotation, cfg.darkness), (2, 10));
        let epl_bytes = render_label_epl(
            &LabelData {
                barcode,
                label_text,
                product_name: name,
                size,
                price_cents,
            },
            &cfg,
            1,
        )
        .unwrap();
        let epl = String::from_utf8(epl_bytes).unwrap();
        assert!(epl.contains("B368,146,2,UE0,4,4,104,N,\"0023036\"\n"), "{epl}");
        assert!(epl.contains("\"0 023036 0\"\n"), "{epl}");
        assert!(epl.contains("\"BLEACH VAQUERO 36\"\n"), "{epl}");
        assert!(epl.contains("LO28,149,356,2\n"), "{epl}");
        assert!(epl.contains("\"$439\"\n"), "{epl}");
        assert!(!epl.contains("36 36"), "{epl}");
        assert!(epl.contains("D10\n"), "{epl}");
        assert!(epl.ends_with("P1\n"), "{epl}");
    }

    #[test]
    fn isolates_upper_description_roi_and_filters_price_and_hri_tokens() {
        // Build a synthetic 200x100 image: dark text block at y=10..26, barcode band at y=36..80.
        let mut luma = LumaImage {
            width: 200,
            height: 100,
            pixels: vec![255u8; 200 * 100],
        };
        for y in 10..26 {
            for x in 20..80 {
                luma.pixels[y * 200 + x] = 0;
            }
        }
        for y in 36..80 {
            for x in (10..190).step_by(4) {
                luma.pixels[y * 200 + x] = 0;
                luma.pixels[y * 200 + x + 1] = 0;
            }
        }

        let (roi, barcode_y0) = isolate_description_roi(&luma, Some(55));
        assert_eq!(barcode_y0, Some(36));
        assert_eq!(roi.height, 34); // [0 .. 36 - 2]
        assert!(roi.has_dark_pixels(128));

        // Token filtering removes below-ROI tokens, price stamps, and HRI barcode digits.
        let tsv = "\
level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
5\t1\t1\t1\t1\t1\t20\t12\t40\t12\t95\tPANTALON\n\
5\t1\t1\t1\t1\t2\t64\t12\t28\t12\t95\tDAMA\n\
5\t1\t1\t1\t1\t3\t96\t12\t16\t12\t95\t32\n\
5\t1\t1\t1\t1\t4\t150\t12\t30\t12\t95\t$1,250.00\n\
5\t1\t1\t1\t2\t1\t155\t24\t28\t10\t95\t320\n\
5\t1\t1\t1\t3\t1\t40\t26\t10\t10\t95\t0\n\
5\t1\t1\t1\t3\t2\t52\t26\t42\t10\t95\t028536\n\
5\t1\t1\t1\t3\t3\t96\t26\t10\t10\t95\t0\n\
5\t1\t1\t1\t4\t1\t20\t50\t40\t10\t95\tBELOWROI\n";

        let tokens = parse_tesseract_tsv(tsv, 1, 0);
        let (_raw, filtered) = filter_ocr_tokens(&tokens, 200, 34, "00285360");
        assert_eq!(filtered, "PANTALON DAMA 32");

        // Plain stdout fallback filter
        let plain = filter_plain_ocr_text("BLUSA NIÑA $320 0 028536 0 1,250.00", "00285360");
        assert_eq!(plain, "BLUSA NIÑA");
    }

    #[tokio::test]
    async fn csv_includes_db_prices_and_blocks_duplicate_product_conflicts() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("pos.db");
        let csv_path = dir.path().join("dups.csv");
        let out_dir = dir.path().join("out");

        create_test_sqlite(
            &db_path,
            &[
                ("p1", "00285360", "Pantalon 36", Some("36"), None, 1),
                ("p2", "02884200", "Blusa 42", Some("42"), None, 1),
            ],
        );

        std::fs::write(
            &csv_path,
            "filename,decoded_barcode,product_id,proposed_label_text\n\
             a.gif,00285360,p1,TEXTO UNO\n\
             b.gif,00285360,p1,TEXTO DOS\n\
             c.gif,02884200,p2,IGUAL TEXTO\n\
             d.gif,02884200,p2,  IGUAL TEXTO \n",
        )
        .unwrap();

        let summary = run(&ReconcileArgs {
            zip_path: None,
            postgres_url: None,
            sqlite_path: Some(db_path.clone()),
            out_dir: out_dir.clone(),
            apply: true,
            from_csv: Some(csv_path),
            ocr_cmd: None,
            no_ocr: true,
            overwrite_existing: false,
        })
        .await
        .unwrap();

        assert_eq!(summary.duplicate_conflicts, 1);
        assert_eq!(summary.matched_exact, 2);
        assert_eq!(summary.updated_rows, 1); // only p2 updated; p1 blocked

        let review_csv = std::fs::read_to_string(out_dir.join("reconcile-review.csv")).unwrap();
        assert!(review_csv.contains("CONFLICT_DUPLICATE_PRODUCT"));
        assert!(review_csv.contains("db_price_cents"));
        assert!(review_csv.contains("db_price_display"));
        assert!(review_csv.contains("$320"));

        let matched_csv = std::fs::read_to_string(out_dir.join("reconcile-matched.csv")).unwrap();
        assert!(matched_csv.contains("32000"));
        assert!(matched_csv.contains("$320"));

        let conn = Connection::open(&db_path).unwrap();
        let p1_label: Option<String> = conn
            .query_row("SELECT label_text FROM products WHERE id='p1'", [], |r| r.get(0))
            .unwrap();
        let p2_label: Option<String> = conn
            .query_row("SELECT label_text FROM products WHERE id='p2'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(p1_label, None);
        assert_eq!(p2_label.as_deref(), Some("IGUAL TEXTO"));
    }

    #[tokio::test]
    async fn pg_apply_updates_skips_upce_restore_on_scan_alias_collision() -> Result<()> {
        let Ok(admin_url) = std::env::var("TEST_DATABASE_URL") else {
            return Ok(());
        };
        let admin = PgPoolOptions::new().connect(&admin_url).await?;
        let db_name = format!("reconcile_upce_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE {db_name}"))
            .execute(&admin)
            .await?;
        let pg_url = format!("{}/{db_name}", admin_url.rsplit_once('/').unwrap().0);
        let pool = PgPoolOptions::new().connect(&pg_url).await?;

        sqlx::query(
            "CREATE TABLE products (
                id UUID PRIMARY KEY,
                barcode TEXT NOT NULL,
                name TEXT NOT NULL,
                size TEXT,
                label_text TEXT,
                price_cents BIGINT NOT NULL DEFAULT 32000,
                is_active BOOLEAN NOT NULL DEFAULT TRUE,
                updated_at TIMESTAMPTZ NOT NULL
            )",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "CREATE TABLE legacy_cutover (
                store_id UUID PRIMARY KEY,
                evidence JSONB NOT NULL
            )",
        )
        .execute(&pool)
        .await?;

        let target_id = uuid::Uuid::new_v4();
        let other_id = uuid::Uuid::new_v4();
        let store_id = uuid::Uuid::new_v4();
        sqlx::query(
            "INSERT INTO products (id, barcode, name, size, label_text, is_active, updated_at)
             VALUES ($1, '230360', 'BLEACH VAQUERO 36', '36', NULL, TRUE, now()),
                    ($2, '999999', 'OTRO PRODUCTO', NULL, NULL, TRUE, now())",
        )
        .bind(target_id)
        .bind(other_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO legacy_cutover (store_id, evidence)
             VALUES ($1, jsonb_build_object('scan_aliases', jsonb_build_object('00230360', $2::text)))",
        )
        .bind(store_id)
        .bind(other_id.to_string())
        .execute(&pool)
        .await?;

        let dir = tempfile::tempdir()?;
        let csv_path = dir.path().join("upce.csv");
        std::fs::write(
            &csv_path,
            format!(
                "product_id,decoded_barcode,symbology,proposed_label_text\n\
                 {target_id},00230360,UPC_E,BLEACH VAQUERO 36 36\n"
            ),
        )?;

        let collision_summary = run(&ReconcileArgs {
            zip_path: None,
            postgres_url: Some(pg_url.clone()),
            sqlite_path: None,
            out_dir: dir.path().join("out-collision"),
            from_csv: Some(csv_path.clone()),
            apply: true,
            overwrite_existing: false,
            no_ocr: true,
            ocr_cmd: None,
        })
        .await?;
        assert_eq!(collision_summary.restored_upce, 0);
        assert_eq!(collision_summary.updated_rows, 1);

        let after_collision: (String, Option<String>) =
            sqlx::query_as("SELECT barcode, label_text FROM products WHERE id = $1")
                .bind(target_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(after_collision.0, "230360");
        assert_eq!(after_collision.1.as_deref(), Some("BLEACH VAQUERO 36"));

        // Clear the colliding scan alias and reset label_text to verify non-colliding restore.
        sqlx::query("DELETE FROM legacy_cutover WHERE store_id = $1")
            .bind(store_id)
            .execute(&pool)
            .await?;
        sqlx::query("UPDATE products SET label_text = NULL WHERE id = $1")
            .bind(target_id)
            .execute(&pool)
            .await?;

        let restore_summary = run(&ReconcileArgs {
            zip_path: None,
            postgres_url: Some(pg_url),
            sqlite_path: None,
            out_dir: dir.path().join("out-restore"),
            from_csv: Some(csv_path),
            apply: true,
            overwrite_existing: false,
            no_ocr: true,
            ocr_cmd: None,
        })
        .await?;
        assert_eq!(restore_summary.restored_upce, 1);
        assert_eq!(restore_summary.updated_rows, 1);

        let after_restore: (String, Option<String>) =
            sqlx::query_as("SELECT barcode, label_text FROM products WHERE id = $1")
                .bind(target_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(after_restore.0, "00230360");
        assert_eq!(after_restore.1.as_deref(), Some("BLEACH VAQUERO 36"));

        pool.close().await;
        sqlx::query(&format!("DROP DATABASE {db_name} WITH (FORCE)"))
            .execute(&admin)
            .await?;
        Ok(())
    }
}
