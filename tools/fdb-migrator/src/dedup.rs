//! Multi-store product deduplication and `product-merges.csv` manifest generation/loading.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use pos_core::Money;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

/// Per-store product record extracted from a legacy database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreProductRecord {
    #[serde(default)]
    pub legacy_id: Option<i64>,
    pub store_code: String,
    /// Precedence rank (`0` = master, `1` = store2, `2` = store3).
    pub store_rank: usize,
    pub barcode: String,
    pub name: String,
    #[serde(default)]
    pub size: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    pub department_name: Option<String>,
    pub cost_cents: Money,
    pub price_cents: Money,
    pub wholesale_cents: Money,
    pub tracks_inventory: bool,
    pub stock_qty: Option<i64>,
    pub min_stock: i64,
    pub is_active: bool,
    pub last_sold_at: Option<DateTime<Utc>>,
    pub last_history_at: Option<DateTime<Utc>>,
    pub checked_at: Option<DateTime<Utc>>,
}

/// Human-reviewable decision in `product-merges.csv`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MergeAction {
    Merge,
    KeepSeparate,
}

impl MergeAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Merge => "MERGE",
            Self::KeepSeparate => "KEEP_SEPARATE",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "MERGE" => Ok(Self::Merge),
            "KEEP_SEPARATE" => Ok(Self::KeepSeparate),
            other => anyhow::bail!("invalid product merge action '{other}' (expected MERGE or KEEP_SEPARATE)"),
        }
    }
}

/// Row written to / read from `product-merges.csv`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProductMergeRow {
    pub match_kind: String,
    pub canonical_barcode: String,
    pub candidate_barcode: String,
    pub winner_store: String,
    pub candidate_store: String,
    pub canonical_name: String,
    pub candidate_name: String,
    pub winner_price_cents: i64,
    pub candidate_price_cents: i64,
    pub winner_last_sold_at: String,
    pub candidate_last_sold_at: String,
    pub similarity_score: String,
    pub action: String,
    pub notes: String,
}

/// Deduplicated canonical catalog item ready for loading into PostgreSQL and SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalProduct {
    pub barcode: String,
    pub name: String,
    #[serde(default)]
    pub size: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    pub department_name: Option<String>,
    pub cost_cents: Money,
    pub price_cents: Money,
    pub wholesale_cents: Money,
    pub tracks_inventory: bool,
    pub min_stock: i64,
    pub is_active: bool,
    pub winner_store_code: String,
    pub price_updated_at: DateTime<Utc>,
    /// Per-store inventory quantities keyed by `store_code`.
    pub stock_by_store: BTreeMap<String, i64>,
    /// Alias barcodes merged into this canonical product (`store_code`, `barcode`).
    #[serde(default)]
    pub sources: Vec<(String, String)>,
    pub merged_barcodes: Vec<(String, String)>,
}

/// Output of multi-store product deduplication.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DedupOutput {
    pub canonical_products: Vec<CanonicalProduct>,
    pub merge_manifest_rows: Vec<ProductMergeRow>,
    pub exact_barcode_overlap_count: usize,
    pub fuzzy_name_candidate_count: usize,
}

type ActivityKey = (
    bool,
    Option<DateTime<Utc>>,
    bool,
    bool,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    Reverse<usize>,
);

#[derive(Debug, Clone)]
struct CanonicalMeta {
    is_active: bool,
    last_sold_at: Option<DateTime<Utc>>,
    last_history_at: Option<DateTime<Utc>>,
    checked_at: Option<DateTime<Utc>>,
    last_activity: Option<DateTime<Utc>>,
    total_stock: i64,
    min_store_rank: usize,
    separated_from_barcode: Option<String>,
}

fn max_opt<T: Ord>(a: Option<T>, b: Option<T>) -> Option<T> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

fn record_activity_key(r: &StoreProductRecord) -> ActivityKey {
    let last_activity = max_opt(r.last_sold_at, r.last_history_at);
    (
        r.is_active,
        last_activity,
        r.stock_qty > Some(0),
        r.barcode.trim().len() >= 6,
        r.last_sold_at,
        r.last_history_at,
        r.checked_at,
        Reverse(r.store_rank),
    )
}

fn canonical_activity_key(prod: &CanonicalProduct, meta: &CanonicalMeta) -> ActivityKey {
    (
        meta.is_active,
        meta.last_activity,
        meta.total_stock > 0,
        prod.barcode.trim().len() >= 6,
        meta.last_sold_at,
        meta.last_history_at,
        meta.checked_at,
        Reverse(meta.min_store_rank),
    )
}

/// Normalizes a product name for cross-store fuzzy matching (NFD accent strip + lowercase alnum tokens).
pub fn normalize_product_name(name: &str) -> String {
    let stripped: String = name
        .nfd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
        .collect();
    let mut out = String::with_capacity(stripped.len());
    let mut prev_space = true;
    for ch in stripped.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
}

/// Token Jaccard similarity in `[0.0, 1.0]` over normalized words.
pub fn token_jaccard_similarity(a: &str, b: &str) -> f64 {
    let norm_a = normalize_product_name(a);
    let norm_b = normalize_product_name(b);
    if norm_a.is_empty() || norm_b.is_empty() {
        return 0.0;
    }
    if norm_a == norm_b {
        return 1.0;
    }
    let set_a: HashSet<&str> = norm_a.split_whitespace().collect();
    let set_b: HashSet<&str> = norm_b.split_whitespace().collect();
    let intersection = set_a.intersection(&set_b).count();
    let union = set_a.union(&set_b).count();
    if union == 0 {
        0.0
    } else {
        intersection as f64 / union as f64
    }
}

fn format_opt_ts(ts: Option<DateTime<Utc>>) -> String {
    ts.map(|t| t.to_rfc3339()).unwrap_or_default()
}

fn normalize_department(dept: Option<&str>) -> String {
    let Some(raw) = dept else {
        return String::new();
    };
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = true;
    for ch in raw
        .nfd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
    {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn is_ascii_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn is_letter_size(s: &str) -> bool {
    matches!(
        s,
        "ch" | "xs" | "s" | "m" | "g" | "l" | "xl" | "xg" | "2xl" | "xxl" | "3xl"
    )
}

fn is_size_token(tok: &str) -> bool {
    is_ascii_digits(tok)
        || is_letter_size(tok)
        || matches!(tok, "extra" | "chica" | "med" | "mediana" | "grande")
}

fn damerau_levenshtein(a: &str, b: &str) -> usize {
    let ca: Vec<char> = a.chars().collect();
    let cb: Vec<char> = b.chars().collect();
    let n = ca.len();
    let m = cb.len();
    if n == 0 {
        return m;
    }
    if m == 0 {
        return n;
    }
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in dp.iter_mut().enumerate() {
        row[0] = i;
    }
    for j in 0..=m {
        dp[0][j] = j;
    }
    for i in 1..=n {
        for j in 1..=m {
            let cost = usize::from(ca[i - 1] != cb[j - 1]);
            let mut best = (dp[i - 1][j] + 1)
                .min(dp[i][j - 1] + 1)
                .min(dp[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && ca[i - 1] == cb[j - 2] && ca[i - 2] == cb[j - 1] {
                best = best.min(dp[i - 2][j - 2] + 1);
            }
            dp[i][j] = best;
        }
    }
    dp[n][m]
}

fn map_orthography(tok: &str) -> &str {
    match tok {
        "blich" | "blech" | "blch" | "bleac" => "bleach",
        "dirthy" | "dirthi" | "derty" | "dirty" => "dirty",
        "kaki" | "kaqui" | "khaky" => "khaki",
        "suav" | "suvizado" | "suavisado" | "suabisado" => "suavizado",
        "obscuro" => "oscuro",
        "vaq" | "vaqu" | "baquero" => "vaquero",
        "bomb" | "bombach" | "bombaco" => "bombacho",
        "skiny" | "skini" => "skinny",
        "strch" | "strech" | "strecht" | "stresh" => "stretch",
        "rig" | "rigidos" => "rigido",
        "gab" => "gabardina",
        "chamara" => "chamarra",
        "combrero" => "sombrero",
        "camiza" => "camisa",
        "cheleco" => "chaleco",
        "cab" | "caballeros" => "caballero",
        "dam" | "damas" => "dama",
        "ninos" => "nino",
        "ninas" => "nina",
        "borr" => "borrega",
        other => other,
    }
}

fn is_stopword(tok: &str) -> bool {
    matches!(
        tok,
        "de" | "y" | "el" | "la" | "los" | "las" | "con" | "para" | "en"
    )
}

fn is_protected_dimension(tok: &str) -> bool {
    if tok.bytes().any(|b| b.is_ascii_digit()) {
        return true;
    }
    if tok.starts_with("largo_") || is_letter_size(tok) {
        return true;
    }
    matches!(
        tok,
        // Styles & sleeve cuts
        "vaquero"
            | "bombacho"
            | "pata_elefante"
            | "media_campana"
            | "skinny"
            | "wide_leg"
            | "mom"
            | "recto"
            | "cargo"
            | "bermuda"
            | "capri"
            | "manga_corta"
            | "manga_larga"
            // Colors & washes
            | "bleach"
            | "stone"
            | "suavizado"
            | "dirty"
            | "blanco"
            | "negro"
            | "black"
            | "khaki"
            | "cafe"
            | "verde"
            | "gris"
            | "azul"
            | "beige"
            | "dark"
            | "oscuro"
            | "claro"
            | "rojo"
            | "rosa"
            | "vino"
            | "marino"
            | "mostaza"
            | "camel"
            | "hueso"
            | "oxido"
            | "militar"
            // Fabric & finish
            | "stretch"
            | "rigido"
            | "gabardina"
            | "hand_sand"
            | "piel"
            | "poliester"
            | "borrega"
            | "forro"
            | "sin"
            // Gender
            | "caballero"
            | "dama"
            | "nino"
            | "nina"
            | "juvenil"
    )
}

const KNOWN_VOCAB: &[&str] = &[
    // Styles & cuts
    "vaquero",
    "bombacho",
    "skinny",
    "recto",
    "cargo",
    "bermuda",
    "capri",
    "largo",
    "larga",
    "corto",
    "corta",
    "manga",
    // Colors & washes
    "bleach",
    "stone",
    "suavizado",
    "dirty",
    "blanco",
    "negro",
    "black",
    "khaki",
    "verde",
    "beige",
    "oscuro",
    "claro",
    "marino",
    "mostaza",
    "camel",
    "hueso",
    "oxido",
    "militar",
    // Fabric & finish
    "stretch",
    "rigido",
    "gabardina",
    "poliester",
    "borrega",
    "forro",
    "mezclilla",
    "algodon",
    "lycra",
    "licra",
    // Gender / age
    "caballero",
    "juvenil",
    "infantil",
    "unisex",
    "hombre",
    "mujer",
    // Garment nouns & common clothing terms
    "pantalon",
    "short",
    "blusa",
    "vestido",
    "camisa",
    "camiseta",
    "playera",
    "falda",
    "chamarra",
    "sudadera",
    "sueter",
    "chaleco",
    "sombrero",
    "gorra",
    "gorro",
    "bolsa",
    "bolso",
    "cinturon",
    "cinto",
    "zapato",
    "tenis",
    "sandalia",
    "huarache",
    "overol",
    "conjunto",
    "pijama",
    "traje",
    "pants",
    "leggings",
    "calcetin",
    "boxer",
    "shirt",
    "talla",
];

fn snap_vocab_token(tok: &str) -> String {
    if tok.len() < 5 || !tok.bytes().all(|b| b.is_ascii_alphabetic()) {
        return tok.to_string();
    }
    if KNOWN_VOCAB.contains(&tok) {
        return tok.to_string();
    }
    let mut matched: Option<&str> = None;
    for &term in KNOWN_VOCAB {
        if tok.len().abs_diff(term.len()) > 1 {
            continue;
        }
        if damerau_levenshtein(tok, term) <= 1 {
            if matched.is_some() {
                return tok.to_string();
            }
            matched = Some(term);
        }
    }
    matched.unwrap_or(tok).to_string()
}

fn is_generic_garment_or_gender_or_stopword(tok: &str) -> bool {
    is_stopword(tok)
        || matches!(
            tok,
            "dama"
                | "caballero"
                | "nino"
                | "nina"
                | "juvenil"
                | "bebe"
                | "hombre"
                | "mujer"
                | "unisex"
                | "infantil"
                | "junior"
                | "jr"
                | "pantalon"
                | "pantalones"
                | "short"
                | "shorts"
                | "blusa"
                | "blusas"
                | "vestido"
                | "vestidos"
                | "camisa"
                | "camisas"
                | "camiseta"
                | "camisetas"
                | "playera"
                | "playeras"
                | "falda"
                | "faldas"
                | "chamarra"
                | "chamarras"
                | "sudadera"
                | "sudaderas"
                | "sueter"
                | "sueteres"
                | "chaleco"
                | "chalecos"
                | "saco"
                | "sacos"
                | "traje"
                | "trajes"
                | "pants"
                | "leggin"
                | "leggings"
                | "malla"
                | "mallas"
                | "top"
                | "tops"
                | "overol"
                | "overall"
                | "conjunto"
                | "conjuntos"
                | "pijama"
                | "pijamas"
                | "bata"
                | "batas"
                | "sombrero"
                | "sombreros"
                | "gorra"
                | "gorras"
                | "cinturon"
                | "cinturones"
                | "cinto"
                | "cintos"
                | "calcetin"
                | "calcetines"
                | "calzon"
                | "calzones"
                | "boxer"
                | "boxers"
                | "brasier"
                | "brasiers"
                | "ropa"
                | "prenda"
                | "jeans"
                | "mezclilla"
                | "zapato"
                | "zapatos"
                | "tenis"
                | "bota"
                | "botas"
                | "sandalia"
                | "sandalias"
                | "huarache"
                | "huaraches"
                | "bolsa"
                | "bolsas"
                | "cartera"
                | "carteras"
                | "mochila"
                | "mochilas"
        )
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ClothingSignature {
    dept: String,
    protected_dims: Vec<String>,
    residual_tokens: Vec<String>,
    is_generic: bool,
    has_size_token: bool,
}

fn canonical_clothing_signature(name: &str, dept: Option<&str>) -> ClothingSignature {
    let mut cleaned = String::with_capacity(name.len());
    for ch in name
        .nfd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
    {
        if ch.is_alphanumeric() || ch == '/' || ch == '-' {
            for lc in ch.to_lowercase() {
                cleaned.push(lc);
            }
        } else {
            cleaned.push(' ');
        }
    }

    // Split whitespace; split '-' unless it is an explicit l-<N> or t-<N> token.
    let mut chunks: Vec<&str> = Vec::new();
    for part in cleaned.split_whitespace() {
        let is_lt_dash = part
            .strip_prefix("l-")
            .or_else(|| part.strip_prefix("t-"))
            .is_some_and(is_ascii_digits);
        if is_lt_dash || !part.contains('-') {
            chunks.push(part);
        } else {
            for sub in part.split('-') {
                if !sub.is_empty() {
                    chunks.push(sub);
                }
            }
        }
    }

    // Multi-word & slash/dash phrase canonicalization before splitting residual '/'.
    let mut phrased: Vec<String> = Vec::with_capacity(chunks.len());
    let mut i = 0;
    while i < chunks.len() {
        if i + 2 < chunks.len()
            && chunks[i] == "pata"
            && chunks[i + 1] == "de"
            && chunks[i + 2] == "elefante"
        {
            phrased.push("pata_elefante".to_string());
            i += 3;
            continue;
        }
        if i + 1 < chunks.len() {
            let a = chunks[i];
            let b = chunks[i + 1];
            match (a, b) {
                ("1/2", "campana") | ("media", "campana") => {
                    phrased.push("media_campana".to_string());
                    i += 2;
                    continue;
                }
                ("pata", "elefante") => {
                    phrased.push("pata_elefante".to_string());
                    i += 2;
                    continue;
                }
                ("hand", "sand") => {
                    phrased.push("hand_sand".to_string());
                    i += 2;
                    continue;
                }
                ("wide", "leg") => {
                    phrased.push("wide_leg".to_string());
                    i += 2;
                    continue;
                }
                ("manga", "corta") => {
                    phrased.push("manga_corta".to_string());
                    i += 2;
                    continue;
                }
                ("manga", "larga") => {
                    phrased.push("manga_larga".to_string());
                    i += 2;
                    continue;
                }
                ("largo", n) | ("l", n) if is_ascii_digits(n) => {
                    phrased.push(format!("largo_{n}"));
                    i += 2;
                    continue;
                }
                ("talla", n) | ("t", n) if is_ascii_digits(n) => {
                    phrased.push(n.to_string());
                    i += 2;
                    continue;
                }
                ("talla", sz) if is_letter_size(sz) => {
                    phrased.push(sz.to_string());
                    i += 2;
                    continue;
                }
                (n, "oz") if is_ascii_digits(n) => {
                    phrased.push(format!("{n}oz"));
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }

        let cur = chunks[i];
        match cur {
            "p/elefante" | "p/e" => phrased.push("pata_elefante".to_string()),
            "h/s" | "hs" => phrased.push("hand_sand".to_string()),
            "m/corta" => phrased.push("manga_corta".to_string()),
            "m/larga" => phrased.push("manga_larga".to_string()),
            _ if cur
                .strip_prefix("l-")
                .or_else(|| cur.strip_prefix('l'))
                .is_some_and(is_ascii_digits) =>
            {
                let digits = cur
                    .strip_prefix("l-")
                    .or_else(|| cur.strip_prefix('l'))
                    .expect("checked digits");
                phrased.push(format!("largo_{digits}"));
            }
            _ if cur
                .strip_prefix("t-")
                .or_else(|| cur.strip_prefix('t'))
                .is_some_and(is_ascii_digits) =>
            {
                let digits = cur
                    .strip_prefix("t-")
                    .or_else(|| cur.strip_prefix('t'))
                    .expect("checked digits");
                phrased.push(digits.to_string());
            }
            _ if cur.contains('/') => {
                for sub in cur.split('/') {
                    if !sub.is_empty() {
                        phrased.push(sub.to_string());
                    }
                }
            }
            _ => phrased.push(cur.to_string()),
        }
        i += 1;
    }

    let mut tokens: Vec<String> = Vec::with_capacity(phrased.len());
    for raw_tok in phrased {
        let mapped = map_orthography(&raw_tok);
        if is_stopword(mapped) {
            continue;
        }
        let snapped = if is_protected_dimension(mapped) {
            mapped.to_string()
        } else {
            snap_vocab_token(mapped)
        };
        tokens.push(snapped);
    }

    let is_generic = tokens.is_empty()
        || (tokens.len() == 1 && is_ascii_digits(&tokens[0]))
        || tokens
            .iter()
            .all(|t| is_generic_garment_or_gender_or_stopword(t));
    let has_size_token = tokens.iter().any(|t| is_size_token(t));

    let mut protected_dims = Vec::new();
    let mut residual_tokens = Vec::new();
    for tok in tokens {
        if is_protected_dimension(&tok) {
            protected_dims.push(tok);
        } else {
            residual_tokens.push(tok);
        }
    }
    protected_dims.sort();
    residual_tokens.sort();

    ClothingSignature {
        dept: normalize_department(dept),
        protected_dims,
        residual_tokens,
        is_generic,
        has_size_token,
    }
}

struct UnionFind {
    parent: Vec<usize>,
}

impl UnionFind {
    fn new(len: usize) -> Self {
        Self {
            parent: (0..len).collect(),
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            let p = self.parent[x];
            self.parent[x] = self.parent[p];
            x = p;
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra != rb {
            self.parent[rb] = ra;
        }
    }
}

fn is_alpha_5plus(tok: &str) -> bool {
    tok.len() >= 5 && tok.bytes().all(|b| b.is_ascii_alphabetic())
}

fn one_edit_residual_similarity(a: &[String], b: &[String]) -> Option<f64> {
    if a.len() != b.len() || a.is_empty() {
        return None;
    }
    // Multiset diff of sorted slices
    let mut rem_a = Vec::new();
    let mut rem_b = Vec::new();
    let mut ia = 0;
    let mut ib = 0;
    while ia < a.len() && ib < b.len() {
        match a[ia].cmp(&b[ib]) {
            std::cmp::Ordering::Equal => {
                ia += 1;
                ib += 1;
            }
            std::cmp::Ordering::Less => {
                rem_a.push(&a[ia]);
                ia += 1;
            }
            std::cmp::Ordering::Greater => {
                rem_b.push(&b[ib]);
                ib += 1;
            }
        }
    }
    while ia < a.len() {
        rem_a.push(&a[ia]);
        ia += 1;
    }
    while ib < b.len() {
        rem_b.push(&b[ib]);
        ib += 1;
    }
    if rem_a.len() == 1
        && rem_b.len() == 1
        && is_alpha_5plus(rem_a[0])
        && is_alpha_5plus(rem_b[0])
        && damerau_levenshtein(rem_a[0], rem_b[0]) == 1
    {
        let chars_a: usize = a.iter().map(|t| t.len()).sum();
        let chars_b: usize = b.iter().map(|t| t.len()).sum();
        let denom = chars_a.max(chars_b).max(2) as f64;
        Some((1.0 - (1.0 / denom)).clamp(0.5, 0.999))
    } else {
        None
    }
}

// Legacy style code followed by a three-digit size and one check digit.
// Only consider the department label redundant when the extended code corroborates it.
fn expanded_code(new: &CanonicalProduct, old: &CanonicalProduct) -> bool {
    let Some(size) = old.size.as_deref().and_then(|s| s.parse::<u8>().ok()) else {
        return false;
    };
    is_ascii_digits(&old.barcode) && old.barcode.len() <= 4
        && is_ascii_digits(&new.barcode) && new.barcode.len() == old.barcode.len() + 4
        && new.barcode.starts_with(&format!("{}{:03}", old.barcode, size))
        && new.size == old.size && new.color == old.color
}

fn overlap_default(a: &StoreProductRecord, b: &StoreProductRecord) -> MergeAction {
    if a.size != b.size || a.color != b.color {
        MergeAction::KeepSeparate
    } else {
        MergeAction::Merge
    }
}

fn default_fuzzy_action(
    winner: &CanonicalProduct,
    winner_meta: &CanonicalMeta,
    winner_sig: &ClothingSignature,
    candidate: &CanonicalProduct,
    candidate_meta: &CanonicalMeta,
    is_one_edit_fallback: bool,
) -> (MergeAction, &'static str) {
    if !winner_sig.has_size_token {
        return (
            MergeAction::KeepSeparate,
            "No size token in name; kept separate for review",
        );
    }
    if !winner.is_active || winner.size.is_none() || winner.size != candidate.size
        || winner.color != candidate.color || winner.price_cents.cents() <= 0
        || candidate.price_cents.cents() <= 0 || is_one_edit_fallback
    {
        return (MergeAction::KeepSeparate, "Variant, price or identity uncertain; review before merging");
    }
    if candidate.stock_by_store.values().any(|q| *q != 0)
        || candidate.stock_by_store.len() != candidate.sources.len()
        || winner.stock_by_store.len() != winner.sources.len()
        || !winner.stock_by_store.values().any(|q| *q > 0)
    {
        return (MergeAction::KeepSeparate, "Nonzero or unresolved inventory; reconcile per shop before merging");
    }
    if candidate_meta.last_activity < winner_meta.last_activity
        && winner_meta.last_sold_at > candidate_meta.last_sold_at
        && (winner.price_cents == candidate.price_cents || expanded_code(winner, candidate))
    {
        return (MergeAction::Merge, "Matching variant, zero stock, superseded sales and activity, price confirmed or expanded style/size code");
    }
    (
        MergeAction::KeepSeparate,
        "Distinct barcodes with matching clothing/product signature (co-active or stocked); review before merging",
    )
}

fn build_canonical_entry(
    barcode: String,
    group: &[&StoreProductRecord],
    winner: &StoreProductRecord,
    fallback_now: DateTime<Utc>,
    separated_from_barcode: Option<String>,
) -> (CanonicalProduct, CanonicalMeta) {
    let mut stock_by_store = BTreeMap::new();
    let mut total_stock = 0i64;
    let mut is_active = false;
    let mut last_sold_at = None;
    let mut last_history_at = None;
    let mut checked_at = None;
    let mut min_store_rank = usize::MAX;

    for &item in group {
        if let Some(qty) = item.stock_qty {
            *stock_by_store.entry(item.store_code.clone()).or_insert(0) += qty;
            total_stock += qty;
        }
        is_active |= item.is_active;
        last_sold_at = max_opt(last_sold_at, item.last_sold_at);
        last_history_at = max_opt(last_history_at, item.last_history_at);
        checked_at = max_opt(checked_at, item.checked_at);
        min_store_rank = min_store_rank.min(item.store_rank);
    }

    let price_updated_at = winner
        .last_sold_at
        .or(winner.last_history_at)
        .or(winner.checked_at)
        .unwrap_or(fallback_now);

    let prod = CanonicalProduct {
        barcode,
        name: winner.name.clone(),
        size: winner.size.clone(),
        color: winner.color.clone(),
        department_name: winner.department_name.clone(),
        cost_cents: winner.cost_cents,
        price_cents: winner.price_cents,
        wholesale_cents: winner.wholesale_cents,
        // The latest sale determines the price, not whether another shop tracks stock.
        tracks_inventory: group.iter().any(|item| item.tracks_inventory),
        min_stock: winner.min_stock,
        is_active: winner.is_active,
        winner_store_code: winner.store_code.clone(),
        price_updated_at,
        stock_by_store,
        sources: group.iter().map(|r| (r.store_code.clone(), r.barcode.clone())).collect(),
        merged_barcodes: Vec::new(),
    };
    let meta = CanonicalMeta {
        is_active,
        last_sold_at,
        last_history_at,
        checked_at,
        last_activity: max_opt(last_sold_at, last_history_at),
        total_stock,
        min_store_rank,
        separated_from_barcode,
    };
    (prod, meta)
}

/// Deduplicates products across all stores, picking the `MAX(VENDIDO_EN)` winner on overlaps,
/// and surfaces exact-barcode conflicts + fuzzy name candidates in `merge_manifest_rows`.
pub fn deduplicate_products(
    records: &[StoreProductRecord],
    overrides: Option<&HashMap<String, MergeAction>>,
    fallback_now: DateTime<Utc>,
) -> DedupOutput {
    let mut by_barcode: BTreeMap<String, Vec<&StoreProductRecord>> = BTreeMap::new();
    for rec in records {
        let code = rec.barcode.trim().to_string();
        if code.is_empty() {
            continue;
        }
        by_barcode.entry(code).or_default().push(rec);
    }

    let mut canonical_products = Vec::with_capacity(by_barcode.len());
    let mut canonical_metas = Vec::with_capacity(by_barcode.len());
    let mut merge_manifest_rows = Vec::new();
    let mut exact_barcode_overlap_count = 0usize;

    for (barcode, group) in &by_barcode {
        let winner = group
            .iter()
            .copied()
            .max_by_key(|r| record_activity_key(r))
            .expect("non-empty barcode group");

        let mut merged_records: Vec<&StoreProductRecord> = Vec::new();
        let mut separated_by_store: BTreeMap<String, Vec<&StoreProductRecord>> = BTreeMap::new();

        for &item in group {
            if item.store_code == winner.store_code {
                merged_records.push(item);
                continue;
            }
            let override_key = format!("barcode:{barcode}:{}", item.store_code);
            let action = overrides
                .and_then(|m| m.get(&override_key).copied())
                .unwrap_or_else(|| overlap_default(winner, item));
            if action == MergeAction::KeepSeparate {
                separated_by_store
                    .entry(item.store_code.clone())
                    .or_default()
                    .push(item);
            } else {
                merged_records.push(item);
            }
        }

        if group.len() > 1 {
            exact_barcode_overlap_count += 1;
            for &candidate in group {
                if candidate.store_code == winner.store_code {
                    continue;
                }
                let differs = candidate.price_cents != winner.price_cents
                    || normalize_product_name(&candidate.name)
                        != normalize_product_name(&winner.name);
                let override_key = format!("barcode:{barcode}:{}", candidate.store_code);
                let action = overrides
                    .and_then(|m| m.get(&override_key).copied())
                    .unwrap_or_else(|| overlap_default(winner, candidate));
                let notes = if action == MergeAction::KeepSeparate {
                    "Shared barcode with variant conflict or KEEP_SEPARATE override"
                } else if differs {
                    "Shared barcode across stores with differing price or description; winner selected by latest activity/master precedence"
                } else {
                    "Exact barcode match across stores"
                };
                merge_manifest_rows.push(ProductMergeRow {
                    match_kind: "barcode_overlap".to_string(),
                    canonical_barcode: barcode.clone(),
                    candidate_barcode: barcode.clone(),
                    winner_store: winner.store_code.clone(),
                    candidate_store: candidate.store_code.clone(),
                    canonical_name: winner.name.clone(),
                    candidate_name: candidate.name.clone(),
                    winner_price_cents: winner.price_cents.cents(),
                    candidate_price_cents: candidate.price_cents.cents(),
                    winner_last_sold_at: format_opt_ts(winner.last_sold_at),
                    candidate_last_sold_at: format_opt_ts(candidate.last_sold_at),
                    similarity_score: "1.000".to_string(),
                    action: action.as_str().to_string(),
                    notes: notes.to_string(),
                });
            }
        }

        let (prod, meta) =
            build_canonical_entry(barcode.clone(), &merged_records, winner, fallback_now, None);
        canonical_products.push(prod);
        canonical_metas.push(meta);

        for (store_code, sep_group) in separated_by_store {
            let sep_winner = sep_group
                .iter()
                .copied()
                .max_by_key(|r| record_activity_key(r))
                .expect("non-empty separated group");
            let sep_barcode = format!("{barcode}-{store_code}");
            let (sep_prod, sep_meta) = build_canonical_entry(
                sep_barcode,
                &sep_group,
                sep_winner,
                fallback_now,
                Some(barcode.clone()),
            );
            canonical_products.push(sep_prod);
            canonical_metas.push(sep_meta);
        }
    }

    // Compute canonical clothing signatures and bucket by (dept, protected_dims).
    let mut sigs: Vec<ClothingSignature> = canonical_products
        .iter()
        .map(|p| canonical_clothing_signature(&p.name, p.department_name.as_deref()))
        .collect();

    let by_code: HashMap<_, _> = canonical_products.iter().enumerate()
        .map(|(i, p)| (p.barcode.as_str(), i)).collect();
    for (i, product) in canonical_products.iter().enumerate() {
        if !is_ascii_digits(&product.barcode) || product.barcode.len() <= 4 {
            continue;
        }
        let prefix = &product.barcode[..product.barcode.len()-4];
        let Some(&old) = by_code.get(prefix) else { continue };
        let original = &canonical_products[old];
        if !expanded_code(product, original) || sigs[i].dept != sigs[old].dept {
            continue;
        }
        if let Some(style) = sigs[i].dept.split_whitespace().last() {
            let long = normalize_product_name(&product.name);
            let short = normalize_product_name(&original.name);
            if long == format!("{short} {style}") {
                sigs[old] = canonical_clothing_signature(&product.name, product.department_name.as_deref());
            }
        }
    }

    let mut buckets: BTreeMap<(String, Vec<String>), Vec<usize>> = BTreeMap::new();
    for (idx, sig) in sigs.iter().enumerate() {
        if sig.is_generic {
            continue;
        }
        buckets
            .entry((sig.dept.clone(), sig.protected_dims.clone()))
            .or_default()
            .push(idx);
    }

    let mut fuzzy_name_candidate_count = 0usize;
    let mut barcode_alias_target: HashMap<String, String> = HashMap::new();

    for indices in buckets.values() {
        if indices.len() < 2 {
            continue;
        }

        // Sub-group identical residual_tokens first (exact order-independent multiset match).
        let mut by_residual: BTreeMap<&[String], Vec<usize>> = BTreeMap::new();
        for &idx in indices {
            by_residual
                .entry(sigs[idx].residual_tokens.as_slice())
                .or_default()
                .push(idx);
        }

        let res_groups: Vec<Vec<usize>> = by_residual.into_values().collect();
        let mut uf = UnionFind::new(res_groups.len());

        // Fast O(N * L) 1-edit Damerau-Levenshtein fallback on equal-count residual >=5-char alphabetic tokens.
        if res_groups.len() > 1 {
            let mut drop_one_index: HashMap<(usize, Vec<String>), Vec<(usize, &str)>> =
                HashMap::new();
            for (g_idx, grp) in res_groups.iter().enumerate() {
                let res = &sigs[grp[0]].residual_tokens;
                if res.is_empty() {
                    continue;
                }
                for pos in 0..res.len() {
                    if pos > 0 && res[pos] == res[pos - 1] {
                        continue;
                    }
                    if !is_alpha_5plus(&res[pos]) {
                        continue;
                    }
                    let mut without = Vec::with_capacity(res.len() - 1);
                    without.extend_from_slice(&res[..pos]);
                    without.extend_from_slice(&res[pos + 1..]);
                    drop_one_index
                        .entry((res.len(), without))
                        .or_default()
                        .push((g_idx, res[pos].as_str()));
                }
            }

            for candidates in drop_one_index.values() {
                if candidates.len() < 2 {
                    continue;
                }
                for a_i in 0..candidates.len() {
                    for b_i in (a_i + 1)..candidates.len() {
                        let (g_a, tok_a) = candidates[a_i];
                        let (g_b, tok_b) = candidates[b_i];
                        if g_a == g_b || tok_a.len().abs_diff(tok_b.len()) > 1 {
                            continue;
                        }
                        if damerau_levenshtein(tok_a, tok_b) == 1 {
                            uf.union(g_a, g_b);
                        }
                    }
                }
            }
        }

        let mut components: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (g_idx, grp) in res_groups.iter().enumerate() {
            let root = uf.find(g_idx);
            components.entry(root).or_default().extend_from_slice(grp);
        }

        for mut cluster in components.into_values() {
            if cluster.len() < 2 {
                continue;
            }
            cluster.sort_by_key(|&idx| &canonical_products[idx].barcode);

            let winner_idx = *cluster
                .iter()
                .max_by(|&&a, &&b| {
                    canonical_activity_key(&canonical_products[a], &canonical_metas[a])
                        .cmp(&canonical_activity_key(
                            &canonical_products[b],
                            &canonical_metas[b],
                        ))
                        .then_with(|| {
                            canonical_products[b]
                                .barcode
                                .cmp(&canonical_products[a].barcode)
                        })
                })
                .expect("non-empty cluster");

            let winner = &canonical_products[winner_idx];
            let winner_meta = &canonical_metas[winner_idx];

            for &cand_idx in &cluster {
                if cand_idx == winner_idx {
                    continue;
                }
                let candidate = &canonical_products[cand_idx];
                let candidate_meta = &canonical_metas[cand_idx];
                if winner.barcode == candidate.barcode {
                    continue;
                }
                // Never undo a reviewed split in the second pass.
                if winner_meta.separated_from_barcode.is_some() || candidate_meta.separated_from_barcode.is_some() {
                    continue;
                }

                let (sim, is_one_edit_fallback) =
                    if sigs[winner_idx].residual_tokens == sigs[cand_idx].residual_tokens {
                        (1.0, false)
                    } else if let Some(s) = one_edit_residual_similarity(
                        &sigs[winner_idx].residual_tokens,
                        &sigs[cand_idx].residual_tokens,
                    ) {
                        (s, true)
                    } else {
                        (0.85, true)
                    };

                let (default_action, default_note) = default_fuzzy_action(
                    winner,
                    winner_meta,
                    &sigs[winner_idx],
                    candidate,
                    candidate_meta,
                    is_one_edit_fallback,
                );
                let override_key = format!("fuzzy:{}:{}", winner.barcode, candidate.barcode);
                let action = overrides
                    .and_then(|m| m.get(&override_key).copied())
                    .unwrap_or(default_action);

                if action == MergeAction::Merge {
                    barcode_alias_target.insert(candidate.barcode.clone(), winner.barcode.clone());
                }

                fuzzy_name_candidate_count += 1;
                merge_manifest_rows.push(ProductMergeRow {
                    match_kind: "fuzzy_name".to_string(),
                    canonical_barcode: winner.barcode.clone(),
                    candidate_barcode: candidate.barcode.clone(),
                    winner_store: winner.winner_store_code.clone(),
                    candidate_store: candidate.winner_store_code.clone(),
                    canonical_name: winner.name.clone(),
                    candidate_name: candidate.name.clone(),
                    winner_price_cents: winner.price_cents.cents(),
                    candidate_price_cents: candidate.price_cents.cents(),
                    winner_last_sold_at: format_opt_ts(
                        winner_meta.last_sold_at.or(winner_meta.last_history_at),
                    ),
                    candidate_last_sold_at: format_opt_ts(
                        candidate_meta
                            .last_sold_at
                            .or(candidate_meta.last_history_at),
                    ),
                    similarity_score: format!("{sim:.3}"),
                    action: action.as_str().to_string(),
                    notes: default_note.to_string(),
                });
            }
        }
    }

    if !barcode_alias_target.is_empty() {
        let mut by_code: BTreeMap<String, CanonicalProduct> = canonical_products
            .into_iter()
            .map(|p| (p.barcode.clone(), p))
            .collect();
        for (cand_code, target_code) in barcode_alias_target {
            if let Some(cand) = by_code.remove(&cand_code) {
                if let Some(target) = by_code.get_mut(&target_code) {
                    target.tracks_inventory |= cand.tracks_inventory;
                    target.sources.extend(cand.sources);
                    for (store, qty) in cand.stock_by_store {
                        *target.stock_by_store.entry(store.clone()).or_insert(0) += qty;
                        target.merged_barcodes.push((store, cand_code.clone()));
                    }
                }
            }
        }
        canonical_products = by_code.into_values().collect();
    }

    DedupOutput {
        canonical_products,
        merge_manifest_rows,
        exact_barcode_overlap_count,
        fuzzy_name_candidate_count,
    }
}

/// Writes `product-merges.csv` deterministically.
pub fn write_product_merges_csv(path: &Path, rows: &[ProductMergeRow]) -> Result<()> {
    let mut writer = csv::Writer::from_path(path)
        .with_context(|| format!("failed to create {}", path.display()))?;
    for row in rows {
        writer.serialize(row)?;
    }
    writer.flush()?;
    Ok(())
}

/// Loads human-reviewed `product-merges.csv` decisions keyed for `deduplicate_products`.
pub fn read_product_merges_csv(path: &Path) -> Result<HashMap<String, MergeAction>> {
    let mut reader = csv::Reader::from_path(path)
        .with_context(|| format!("failed to open {}", path.display()))?;
    let mut map = HashMap::new();
    for result in reader.deserialize::<ProductMergeRow>() {
        let row = result?;
        let action = MergeAction::parse(&row.action)?;
        let key = if row.match_kind == "fuzzy_name" {
            format!("fuzzy:{}:{}", row.canonical_barcode, row.candidate_barcode)
        } else {
            format!("barcode:{}:{}", row.canonical_barcode, row.candidate_store)
        };
        map.insert(key, action);
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Duration};

    use super::*;

    fn sample_record(
        store_code: &str,
        store_rank: usize,
        barcode: &str,
        name: &str,
        price_cents: i64,
        stock_qty: i64,
        last_sold_at: Option<DateTime<Utc>>,
    ) -> StoreProductRecord {
        StoreProductRecord {
            legacy_id: None,
            size: name.split_whitespace().last().filter(|w| is_letter_size(&w.to_lowercase())).map(str::to_owned),
            color: None,
            store_code: store_code.to_string(),
            store_rank,
            barcode: barcode.to_string(),
            name: name.to_string(),
            department_name: Some("General".to_string()),
            cost_cents: Money::from_cents(price_cents / 2),
            price_cents: Money::from_cents(price_cents),
            wholesale_cents: Money::ZERO,
            tracks_inventory: true,
            stock_qty: Some(stock_qty),
            min_stock: 1,
            is_active: true,
            last_sold_at,
            last_history_at: None,
            checked_at: None,
        }
    }

    #[test]
    fn inventory_tracking_survives_an_untracked_price_winner() {
        let now = Utc::now();
        let mut winner = sample_record("master", 0, "7501001", "Camisa", 12000, 0, Some(now));
        winner.tracks_inventory = false;
        winner.stock_qty = None;
        let satellite = sample_record("store3", 2, "7501001", "Camisa", 9000, -2, None);
        let merged = deduplicate_products(&[winner.clone(), satellite], None, now);
        assert_eq!(merged.canonical_products.len(), 1);
        let product = &merged.canonical_products[0];
        assert_eq!(product.winner_store_code, "master");
        assert!(product.tracks_inventory);
        assert!(!product.stock_by_store.contains_key("master"));
        assert_eq!(product.stock_by_store["store3"], -2);
        assert!(!deduplicate_products(&[winner], None, now).canonical_products[0].tracks_inventory);
    }

    #[test]
    fn picks_winner_by_latest_sale_across_three_stores() {
        let older = Utc.with_ymd_and_hms(2026, 11, 1, 10, 0, 0).unwrap();
        let newest = Utc.with_ymd_and_hms(2026, 12, 12, 15, 30, 0).unwrap();

        let records = vec![
            sample_record(
                "master",
                0,
                "7501001",
                "Camisa Niño",
                12000,
                4,
                Some(older),
            ),
            sample_record(
                "store2",
                1,
                "7501001",
                "Camisa Niño Azul",
                13500,
                7,
                Some(newest),
            ),
            sample_record("store3", 2, "7501001", "Camisa Niño", 11000, 2, None),
        ];

        let out = deduplicate_products(&records, None, newest);
        assert_eq!(out.canonical_products.len(), 1);
        let prod = &out.canonical_products[0];
        assert_eq!(prod.winner_store_code, "store2");
        assert_eq!(prod.price_cents, Money::from_cents(13500));
        assert_eq!(prod.stock_by_store.get("master"), Some(&4));
        assert_eq!(prod.stock_by_store.get("store2"), Some(&7));
        assert_eq!(prod.stock_by_store.get("store3"), Some(&2));
        assert_eq!(out.exact_barcode_overlap_count, 1);
        assert_eq!(out.merge_manifest_rows.len(), 2);
        assert!(out
            .merge_manifest_rows
            .iter()
            .all(|r| r.action == "MERGE"));
    }

    #[test]
    fn fuzzy_name_match_defaults_to_keep_separate_until_confirmed() {
        let now = Utc.with_ymd_and_hms(2026, 12, 13, 12, 0, 0).unwrap();
        let records = vec![
            sample_record(
                "master",
                0,
                "10001",
                "Cubrebocas Médico",
                1500,
                10,
                Some(now),
            ),
            sample_record("store2", 1, "90001", "Cubrebocas Medico!", 1600, 5, None),
        ];

        let out = deduplicate_products(&records, None, now);
        assert_eq!(out.canonical_products.len(), 2);
        assert_eq!(out.fuzzy_name_candidate_count, 1);
        assert_eq!(out.merge_manifest_rows[0].action, "KEEP_SEPARATE");

        let mut overrides = HashMap::new();
        overrides.insert("fuzzy:10001:90001".to_string(), MergeAction::Merge);
        let merged = deduplicate_products(&records, Some(&overrides), now);
        assert_eq!(merged.canonical_products.len(), 1);
        assert_eq!(
            merged.canonical_products[0].stock_by_store.get("store2"),
            Some(&5)
        );
    }

    #[test]
    fn vaquero_bleach_orthography_and_order_independent_match() {
        let now = Utc.with_ymd_and_hms(2026, 12, 13, 12, 0, 0).unwrap();
        let records = vec![
            sample_record(
                "master",
                0,
                "7501001",
                "Pantalón Vaquero Bleach 32",
                35000,
                5,
                Some(now),
            ),
            sample_record(
                "store2",
                1,
                "7501002",
                "Pantalon Vaqu 32 Blich",
                35000,
                3,
                Some(now),
            ),
            // 1-edit vocab typo ("vaqureo")
            sample_record(
                "store3",
                2,
                "7501003",
                "Vaqureo 32 Pantalon Bleac",
                35000,
                2,
                Some(now),
            ),
        ];

        let out = deduplicate_products(&records, None, now);
        assert_eq!(out.fuzzy_name_candidate_count, 2);
        assert!(out
            .merge_manifest_rows
            .iter()
            .all(|r| r.similarity_score == "1.000" && r.action == "KEEP_SEPARATE"));
    }

    #[test]
    fn styles_distinction_and_phrase_aliases() {
        let now = Utc.with_ymd_and_hms(2026, 12, 13, 12, 0, 0).unwrap();
        let mut records = vec![
            sample_record(
                "master",
                0,
                "7502001",
                "Pantalón 1/2 Campana 30",
                30000,
                4,
                Some(now),
            ),
            sample_record(
                "store2",
                1,
                "7502002",
                "Pantalon Media Campana Talla 30",
                30000,
                4,
                Some(now),
            ),
            sample_record(
                "master",
                0,
                "7502003",
                "Pantalón Pata de Elefante 30",
                30000,
                4,
                Some(now),
            ),
            sample_record(
                "store2",
                1,
                "7502004",
                "Pantalon P/E T-30",
                30000,
                4,
                Some(now),
            ),
            sample_record(
                "master",
                0,
                "7502005",
                "Pantalón Bombacho 32",
                30000,
                4,
                Some(now),
            ),
            sample_record(
                "store2",
                1,
                "7502006",
                "Pantalon Wide Leg 32",
                30000,
                4,
                Some(now),
            ),
            sample_record(
                "store3",
                2,
                "7502007",
                "Pantalon Recto 32",
                30000,
                4,
                Some(now),
            ),
        ];
        for r in &mut records {
            r.department_name = Some("Damas".to_string());
        }

        let out = deduplicate_products(&records, None, now);
        assert_eq!(out.fuzzy_name_candidate_count, 2);
        let pairs: Vec<(&str, &str)> = out
            .merge_manifest_rows
            .iter()
            .map(|r| (r.canonical_barcode.as_str(), r.candidate_barcode.as_str()))
            .collect();
        assert!(pairs.contains(&("7502001", "7502002")));
        assert!(pairs.contains(&("7502003", "7502004")));
    }

    #[test]
    fn colors_and_washes_distinction() {
        let now = Utc.with_ymd_and_hms(2026, 12, 13, 12, 0, 0).unwrap();
        let records = vec![
            sample_record(
                "master",
                0,
                "7503001",
                "Pantalon Khaki Suavizado Obscuro 32",
                30000,
                2,
                Some(now),
            ),
            sample_record(
                "store2",
                1,
                "7503002",
                "Pantalon Kaqui Suav Oscuro 32",
                30000,
                2,
                Some(now),
            ),
            sample_record(
                "master",
                0,
                "7503003",
                "Pantalon Negro 32",
                30000,
                2,
                Some(now),
            ),
            sample_record(
                "store2",
                1,
                "7503004",
                "Pantalon Black 32",
                30000,
                2,
                Some(now),
            ),
            sample_record(
                "master",
                0,
                "7503005",
                "Pantalon Dirty 34",
                30000,
                2,
                Some(now),
            ),
            sample_record(
                "store2",
                1,
                "7503006",
                "Pantalon Dirthy 34",
                30000,
                2,
                Some(now),
            ),
        ];

        let out = deduplicate_products(&records, None, now);
        assert_eq!(out.fuzzy_name_candidate_count, 2);
        assert!(out
            .merge_manifest_rows
            .iter()
            .all(|r| r.canonical_barcode != "7503003" && r.candidate_barcode != "7503004"));
    }

    #[test]
    fn length_l36_vs_standard_and_size_distinction() {
        let now = Utc.with_ymd_and_hms(2026, 12, 13, 12, 0, 0).unwrap();
        let records = vec![
            sample_record(
                "master",
                0,
                "7504001",
                "Pantalon Vaquero 32 L36",
                32000,
                3,
                Some(now),
            ),
            sample_record(
                "store2",
                1,
                "7504002",
                "Pantalon Vaquero T-32 Largo 36",
                32000,
                3,
                Some(now),
            ),
            sample_record(
                "store3",
                2,
                "7504003",
                "Pantalon Vaquero 32",
                32000,
                3,
                Some(now),
            ),
            sample_record(
                "store3",
                2,
                "7504004",
                "Pantalon Vaquero 34",
                32000,
                3,
                Some(now),
            ),
        ];

        let out = deduplicate_products(&records, None, now);
        assert_eq!(out.fuzzy_name_candidate_count, 1);
        assert_eq!(out.merge_manifest_rows[0].canonical_barcode, "7504001");
        assert_eq!(out.merge_manifest_rows[0].candidate_barcode, "7504002");
    }

    #[test]
    fn same_department_guard_and_sin_departamento() {
        let now = Utc.with_ymd_and_hms(2026, 12, 13, 12, 0, 0).unwrap();
        let mut r1 = sample_record(
            "master",
            0,
            "7505001",
            "Pantalon Vaquero 32",
            32000,
            3,
            Some(now),
        );
        r1.department_name = Some("Damas".to_string());
        let mut r2 = sample_record(
            "store2",
            1,
            "7505002",
            "Pantalon Vaquero 32",
            32000,
            3,
            Some(now),
        );
        r2.department_name = Some("Caballeros".to_string());
        let mut r3 = sample_record(
            "store3",
            2,
            "7505003",
            "Pantalon Vaquero 32",
            32000,
            3,
            Some(now),
        );
        r3.department_name = Some("- Sin Departamento -".to_string());
        let mut r4 = sample_record(
            "store2",
            1,
            "7505004",
            "Pantalon Vaquero T32",
            32000,
            3,
            Some(now),
        );
        r4.department_name = Some("- Sin Departamento -".to_string());

        let out = deduplicate_products(&[r1, r2, r3, r4], None, now);
        assert_eq!(out.fuzzy_name_candidate_count, 1);
        assert_eq!(out.merge_manifest_rows[0].canonical_barcode, "7505004");
        assert_eq!(out.merge_manifest_rows[0].candidate_barcode, "7505003");
    }

    #[test]
    fn generic_name_guard_skips_bare_numbers_and_generic_clothing() {
        let now = Utc.with_ymd_and_hms(2026, 12, 13, 12, 0, 0).unwrap();
        let records = vec![
            sample_record("master", 0, "7506001", "38", 10000, 1, Some(now)),
            sample_record("store2", 1, "7506002", "38", 12000, 1, Some(now)),
            sample_record("master", 0, "7506003", "Short Dama", 15000, 2, Some(now)),
            sample_record("store2", 1, "7506004", "Short Dama", 15000, 2, Some(now)),
            sample_record("master", 0, "7506005", "Blusa Niña", 15000, 2, Some(now)),
            sample_record("store2", 1, "7506006", "Blusa Nina", 15000, 2, Some(now)),
            sample_record(
                "master",
                0,
                "7506007",
                "Vestido Dama",
                25000,
                2,
                Some(now),
            ),
            sample_record(
                "store2",
                1,
                "7506008",
                "Vestido Dama",
                25000,
                2,
                Some(now),
            ),
            sample_record("master", 0, "7506009", "Camisa", 20000, 2, Some(now)),
            sample_record("store2", 1, "7506010", "Camisa", 20000, 2, Some(now)),
        ];

        let out = deduplicate_products(&records, None, now);
        assert_eq!(out.fuzzy_name_candidate_count, 0);
        assert_eq!(out.canonical_products.len(), 10);
    }

    #[test]
    fn conservative_supersession_rules_and_one_edit_fallback() {
        let now = Utc.with_ymd_and_hms(2026, 12, 13, 12, 0, 0).unwrap();
        let old_400d = now - Duration::days(400);
        let old_10d = now - Duration::days(10);

        // 1. Stocked inactive candidate -> review
        let mut inactive = sample_record(
            "store2",
            1,
            "7507002",
            "Playera Nautica M",
            20000,
            5,
            Some(now),
        );
        inactive.is_active = false;
        let active = sample_record(
            "master",
            0,
            "7507001",
            "Playera Nautica M",
            20000,
            5,
            Some(now),
        );

        // 2. Short barcode with stock -> review
        let short_old = sample_record(
            "store2",
            1,
            "1234",
            "Chamarra Borrega Nergo M",
            45000,
            3,
            Some(old_10d),
        );
        let long_new = sample_record(
            "master",
            0,
            "7507003",
            "Chamarra Borr Negro M",
            45000,
            3,
            Some(now),
        );

        // 3. Zero-stock older candidate -> MERGE
        let zero_old = sample_record(
            "store2",
            1,
            "7507005",
            "Sudadera Deportiva Azul G",
            30000,
            0,
            Some(old_10d),
        );
        let stocked_new = sample_record(
            "master",
            0,
            "7507004",
            "Sudadera Deportiva Azul G",
            30000,
            4,
            Some(now),
        );

        // 4. >365 days older stocked candidate -> review
        let stale_400 = sample_record(
            "store2",
            1,
            "7507007",
            "Gabardina Clasica Cafe G",
            50000,
            2,
            Some(old_400d),
        );
        let fresh = sample_record(
            "master",
            0,
            "7507006",
            "Gab Clasica Cafe G",
            50000,
            2,
            Some(now),
        );

        // 5. 1-edit residual fallback (cubrebocaz vs cubrebocas) co-active stocked -> KEEP_SEPARATE with < 1.000 score
        let typo_a = sample_record(
            "master",
            0,
            "7507008",
            "Cubrebocas Quirurgico",
            1500,
            5,
            Some(now),
        );
        let typo_b = sample_record(
            "store2",
            1,
            "7507009",
            "Cubrebocaz Quirurgico",
            1500,
            5,
            Some(now),
        );

        let out = deduplicate_products(
            &[
                active,
                inactive,
                long_new,
                short_old,
                stocked_new,
                zero_old,
                fresh,
                stale_400,
                typo_a,
                typo_b,
            ],
            None,
            now,
        );
        assert_eq!(out.fuzzy_name_candidate_count, 5);
        let mut by_cand: HashMap<&str, &ProductMergeRow> = HashMap::new();
        for row in &out.merge_manifest_rows {
            by_cand.insert(row.candidate_barcode.as_str(), row);
        }
        assert_eq!(by_cand["7507002"].action, "KEEP_SEPARATE");
        assert_eq!(by_cand["1234"].action, "KEEP_SEPARATE");
        assert_eq!(by_cand["7507005"].action, "MERGE");
        assert_eq!(by_cand["7507007"].action, "KEEP_SEPARATE");
        assert_eq!(by_cand["7507009"].action, "KEEP_SEPARATE");
        assert_ne!(by_cand["7507009"].similarity_score, "1.000");
    }

    #[test]
    fn activity_winner_and_barcode_overlap_keep_separate_override() {
        let now = Utc.with_ymd_and_hms(2026, 12, 13, 12, 0, 0).unwrap();
        let older = now - Duration::days(5);
        // Same barcode across stores with KEEP_SEPARATE override
        let r1 = sample_record(
            "master",
            0,
            "7508001",
            "Camisa Oxford Blanca M",
            25000,
            4,
            Some(now),
        );
        let r2 = sample_record(
            "store2",
            1,
            "7508001",
            "Camisa Oxford Blanca M",
            28000,
            6,
            Some(older),
        );
        let mut overrides = HashMap::new();
        overrides.insert(
            "barcode:7508001:store2".to_string(),
            MergeAction::KeepSeparate,
        );
        let out = deduplicate_products(&[r1, r2], Some(&overrides), now);
        assert_eq!(out.canonical_products.len(), 2);
        assert_eq!(out.fuzzy_name_candidate_count, 0);
        assert_eq!(out.merge_manifest_rows[0].action, "KEEP_SEPARATE");
        assert_eq!(
            out.canonical_products[0].stock_by_store.get("store2"),
            None
        );
    }

    #[test]
    fn sizeless_product_defaults_to_keep_separate_even_when_zero_stock_and_older() {
        let now = Utc.with_ymd_and_hms(2026, 12, 13, 12, 0, 0).unwrap();
        let older = now - Duration::days(400);
        let winner = sample_record(
            "master",
            0,
            "AM40144",
            "Chamarra Piel Rocker Cab",
            120000,
            2,
            Some(now),
        );
        let candidate_zero = sample_record(
            "store2",
            1,
            "AM40334",
            "Chamarra Piel Rocker Cab",
            120000,
            0,
            Some(older),
        );
        let candidate_neg = sample_record(
            "store2",
            1,
            "AM40336",
            "Chamarra Piel Rocker Cab",
            120000,
            -1,
            Some(older),
        );

        let out = deduplicate_products(&[winner, candidate_zero, candidate_neg], None, now);
        assert_eq!(out.fuzzy_name_candidate_count, 2);
        assert_eq!(out.canonical_products.len(), 3);
        assert!(out
            .merge_manifest_rows
            .iter()
            .all(|r| r.match_kind == "fuzzy_name"
                && r.action == "KEEP_SEPARATE"
                && r.notes == "No size token in name; kept separate for review"));
    }
}

pub(crate) fn combined(code:&str,group:&[&StoreProductRecord],winner:&StoreProductRecord,now:DateTime<Utc>)->CanonicalProduct {
    build_canonical_entry(code.to_owned(),group,winner,now,None).0
}
