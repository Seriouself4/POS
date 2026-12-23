use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

/// Normalize text for accent-insensitive, case-insensitive matching:
/// NFD decompose, drop combining marks, lowercase, collapse whitespace runs, and trim.
/// Matches `apps/pos-desktop/src-tauri/src/completion.rs::normalize_text` identically.
pub fn normalize_text(input: &str) -> String {
    if input.is_ascii() {
        let mut out = String::with_capacity(input.len());
        let mut pending_space = false;
        for &b in input.as_bytes() {
            // Include 0x0B (vertical tab) because char::is_whitespace('\x0b') is true
            // while u8::is_ascii_whitespace omits it.
            if matches!(b, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r') {
                if !out.is_empty() {
                    pending_space = true;
                }
                continue;
            }
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            out.push(b.to_ascii_lowercase() as char);
        }
        return out;
    }

    let mut out = String::with_capacity(input.len());
    let mut pending_space = false;
    for ch in input.nfd() {
        if is_combining_mark(ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        for lower in ch.to_lowercase() {
            out.push(lower);
        }
    }
    out
}

/// Return the canonical numeric form of an all-ASCII-digit barcode by stripping leading `'0'`s.
/// Returns `None` if empty, contains any non-ASCII-digit byte, or consists solely of `'0'`s.
pub fn numeric_canonical_barcode(s: &str) -> Option<&str> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let stripped = s.trim_start_matches('0');
    if stripped.is_empty() {
        None
    } else {
        Some(stripped)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchMode {
    SaleSearch,
    BarcodeOrName,
    Description,
    InventoryQuery,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryToken {
    Word(String),
    Inseam(String),
    InseamPrefix(String),
}

#[derive(Debug, Clone)]
pub struct SearchDoc {
    pub raw_barcode: String,
    pub norm_name: String,
    pub norm_barcode: String,
    pub norm_sku: String,
    pub norm_category: String,
    pub norm_size: String,
    pub norm_color: String,
    pub canonical_barcode: Option<String>,
    pub alias_barcodes: Vec<String>,
    pub norm_alias_barcodes: Vec<String>,
    pub canonical_alias_barcodes: Vec<String>,
    pub name_words: Vec<String>,
    pub inseams: Vec<String>,
    pub actual_size: String,
    pub color_words: Vec<String>,
    pub category_words: Vec<String>,
    pub is_standard_line: bool,
}

impl SearchDoc {
    pub fn new(
        barcode: &str,
        sku: &str,
        name: &str,
        category: &str,
        size: &str,
        color: &str,
        alias_barcodes: Vec<String>,
    ) -> Self {
        let raw_barcode = barcode.trim().to_string();
        let norm_name = normalize_text(name);
        let norm_barcode = normalize_text(&raw_barcode);
        let norm_sku = normalize_text(sku);
        let norm_category = normalize_text(category);
        let norm_size = normalize_text(size);
        let norm_color = normalize_text(color);

        let canonical_barcode = numeric_canonical_barcode(&raw_barcode).map(str::to_string);

        let mut trimmed_aliases = Vec::with_capacity(alias_barcodes.len());
        let mut norm_alias_barcodes = Vec::with_capacity(alias_barcodes.len());
        let mut canonical_alias_barcodes = Vec::new();
        for alias in alias_barcodes {
            let trimmed = alias.trim();
            if trimmed.is_empty() {
                continue;
            }
            norm_alias_barcodes.push(normalize_text(trimmed));
            if let Some(canon) = numeric_canonical_barcode(trimmed) {
                canonical_alias_barcodes.push(canon.to_string());
            }
            trimmed_aliases.push(trimmed.to_string());
        }

        let (name_words, mut inseams) = extract_doc_tokens(&norm_name);
        let (category_words, cat_inseams) = extract_doc_tokens(&norm_category);
        for ins in cat_inseams {
            if !inseams.contains(&ins) {
                inseams.push(ins);
            }
        }
        let (color_words, _) = extract_doc_tokens(&norm_color);
        let actual_size = infer_actual_size(&norm_size, &name_words);
        let is_standard_line =
            norm_category.contains("clasico") || norm_category.contains("vaquero");

        Self {
            raw_barcode,
            norm_name,
            norm_barcode,
            norm_sku,
            norm_category,
            norm_size,
            norm_color,
            canonical_barcode,
            alias_barcodes: trimmed_aliases,
            norm_alias_barcodes,
            canonical_alias_barcodes,
            name_words,
            inseams,
            actual_size,
            color_words,
            category_words,
            is_standard_line,
        }
    }

    pub fn is_exact_barcode(&self, raw_trimmed: &str) -> bool {
        if raw_trimmed.is_empty() {
            return false;
        }
        self.raw_barcode.eq_ignore_ascii_case(raw_trimmed)
            || self
                .alias_barcodes
                .iter()
                .any(|a| a.eq_ignore_ascii_case(raw_trimmed))
    }

    pub fn has_canonical_barcode(&self, q_num: &str) -> bool {
        self.canonical_barcode.as_deref() == Some(q_num)
            || self.canonical_alias_barcodes.iter().any(|c| c == q_num)
    }

    pub fn matches_barcode_prefix(&self, norm_query: &str, q_num: Option<&str>) -> bool {
        if norm_query.is_empty() {
            return false;
        }
        if self.norm_barcode.starts_with(norm_query)
            || self
                .norm_alias_barcodes
                .iter()
                .any(|a| a.starts_with(norm_query))
        {
            return true;
        }
        if let Some(qn) = q_num {
            return self
                .canonical_barcode
                .as_deref()
                .is_some_and(|c| c.starts_with(qn))
                || self
                    .canonical_alias_barcodes
                    .iter()
                    .any(|c| c.starts_with(qn));
        }
        false
    }
}

#[derive(Debug, Clone)]
pub struct ParsedQuery {
    pub raw_trimmed: String,
    pub norm_query: String,
    pub trailing_space: bool,
    pub canonical_num: Option<String>,
    pub tokens: Vec<QueryToken>,
    pub has_inseam_token: bool,
    pub size_tokens: Vec<String>,
}

impl ParsedQuery {
    pub fn parse(raw: &str) -> Self {
        let trailing_space = raw.chars().last().is_some_and(char::is_whitespace);
        let raw_trimmed = raw.trim().to_string();
        let norm_query = normalize_text(&raw_trimmed);
        let canonical_num = numeric_canonical_barcode(&raw_trimmed).map(str::to_string);
        let tokens = extract_query_tokens(&norm_query);
        let has_inseam_token = tokens
            .iter()
            .any(|t| matches!(t, QueryToken::Inseam(_) | QueryToken::InseamPrefix(_)));
        let size_tokens = tokens
            .iter()
            .filter_map(|t| match t {
                QueryToken::Word(w) if is_apparel_size_token(w) => Some(w.clone()),
                _ => None,
            })
            .collect();

        Self {
            raw_trimmed,
            norm_query,
            trailing_space,
            canonical_num,
            tokens,
            has_inseam_token,
            size_tokens,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct MatchScore {
    pub tier: u8,
    pub size_match_rank: u8,
    pub unrequested_inseam_rank: u8,
    pub starts_with_first_word: u8,
    pub extra_tokens: usize,
    pub standard_line_rank: u8,
}

#[derive(Debug, Clone, Copy)]
pub struct InventorySearchFields<'a> {
    pub barcode: &'a str,
    pub sku: &'a str,
    pub name: &'a str,
    pub estilo: &'a str,
    pub category: &'a str,
    pub color: &'a str,
    pub color_tela: &'a str,
    pub size: &'a str,
    pub legacy_barcodes: &'a [String],
}

fn is_ascii_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn is_one_or_two_digits(s: &str) -> bool {
    (1..=2).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

fn is_two_digits(s: &str) -> bool {
    s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit())
}

fn is_one_digit(s: &str) -> bool {
    s.len() == 1 && s.as_bytes()[0].is_ascii_digit()
}

fn is_apparel_size_token(s: &str) -> bool {
    is_one_or_two_digits(s)
        || matches!(
            s,
            "xs" | "s" | "ch" | "m" | "g" | "l" | "xl" | "xxl" | "2xl" | "3xl"
        )
}

fn is_inseam_two_digit(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 3 && b[0] == b'l' && b[1].is_ascii_digit() && b[2].is_ascii_digit()
}

fn is_inseam_one_digit(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 2 && b[0] == b'l' && b[1].is_ascii_digit()
}

fn split_embedded_waist_inseam(s: &str) -> Option<(&str, &str)> {
    let b = s.as_bytes();
    if b.len() == 4
        && b[0].is_ascii_digit()
        && b[1] == b'l'
        && b[2].is_ascii_digit()
        && b[3].is_ascii_digit()
    {
        return Some((&s[..1], &s[1..]));
    }
    if b.len() == 5
        && b[0].is_ascii_digit()
        && b[1].is_ascii_digit()
        && b[2] == b'l'
        && b[3].is_ascii_digit()
        && b[4].is_ascii_digit()
    {
        return Some((&s[..2], &s[2..]));
    }
    None
}

fn split_alnum_slices(norm: &str) -> Vec<&str> {
    norm.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect()
}

fn extract_doc_tokens(norm: &str) -> (Vec<String>, Vec<String>) {
    let raw = split_alnum_slices(norm);
    let mut words = Vec::with_capacity(raw.len());
    let mut inseams = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        let tok = raw[i];
        if let Some((waist, inseam)) = split_embedded_waist_inseam(tok) {
            words.push(waist.to_string());
            let ins = inseam.to_string();
            if !inseams.contains(&ins) {
                inseams.push(ins);
            }
            i += 1;
            continue;
        }
        if (tok == "l" || tok == "largo") && i + 1 < raw.len() && is_two_digits(raw[i + 1]) {
            let ins = format!("l{}", raw[i + 1]);
            if !inseams.contains(&ins) {
                inseams.push(ins);
            }
            i += 2;
            continue;
        }
        if is_inseam_two_digit(tok) {
            let ins = tok.to_string();
            if !inseams.contains(&ins) {
                inseams.push(ins);
            }
            i += 1;
            continue;
        }
        if is_ascii_digits(tok) && i + 1 < raw.len() && raw[i + 1] == "oz" {
            words.push(format!("{tok}oz"));
            i += 2;
            continue;
        }
        words.push(tok.to_string());
        i += 1;
    }
    (words, inseams)
}

fn extract_query_tokens(norm: &str) -> Vec<QueryToken> {
    let raw = split_alnum_slices(norm);
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let tok = raw[i];
        if let Some((waist, inseam)) = split_embedded_waist_inseam(tok) {
            out.push(QueryToken::Word(waist.to_string()));
            out.push(QueryToken::Inseam(inseam.to_string()));
            i += 1;
            continue;
        }
        if (tok == "l" || tok == "largo") && i + 1 < raw.len() {
            if is_two_digits(raw[i + 1]) {
                out.push(QueryToken::Inseam(format!("l{}", raw[i + 1])));
                i += 2;
                continue;
            }
            if i + 2 == raw.len() && is_one_digit(raw[i + 1]) {
                out.push(QueryToken::InseamPrefix(format!("l{}", raw[i + 1])));
                i += 2;
                continue;
            }
        }
        if is_inseam_two_digit(tok) {
            out.push(QueryToken::Inseam(tok.to_string()));
            i += 1;
            continue;
        }
        if is_inseam_one_digit(tok) {
            out.push(QueryToken::InseamPrefix(tok.to_string()));
            i += 1;
            continue;
        }
        if is_ascii_digits(tok) && i + 1 < raw.len() && raw[i + 1] == "oz" {
            out.push(QueryToken::Word(format!("{tok}oz")));
            i += 2;
            continue;
        }
        out.push(QueryToken::Word(tok.to_string()));
        i += 1;
    }
    out
}

fn infer_actual_size(norm_size: &str, name_words: &[String]) -> String {
    if !norm_size.is_empty() {
        return norm_size.to_string();
    }
    if let Some(last) = name_words.last() {
        if is_apparel_size_token(last) {
            return last.clone();
        }
    }
    name_words
        .iter()
        .rev()
        .find(|w| is_one_or_two_digits(w))
        .cloned()
        .unwrap_or_default()
}

fn word_boundary_starts_with(norm_field: &str, needle: &str) -> bool {
    if norm_field.is_empty() || needle.is_empty() {
        return false;
    }
    norm_field
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| !w.is_empty() && w.starts_with(needle))
}

fn matches_short_numeric(
    w: &str,
    actual_size: &str,
    fallback_word_groups: &[&[String]],
    allow_prefix: bool,
) -> Option<bool> {
    if actual_size == w {
        return Some(true);
    }
    if actual_size.is_empty()
        && fallback_word_groups
            .iter()
            .any(|group| group.iter().any(|nw| nw == w))
    {
        return Some(true);
    }
    if allow_prefix && w.len() == 1 {
        if actual_size.starts_with(w) {
            return Some(false);
        }
        if actual_size.is_empty()
            && fallback_word_groups.iter().any(|group| {
                group
                    .iter()
                    .any(|nw| is_one_or_two_digits(nw) && nw.starts_with(w))
            })
        {
            return Some(false);
        }
    }
    None
}

fn compute_size_match_rank(doc_actual_size: &str, q: &ParsedQuery) -> u8 {
    if q.size_tokens.is_empty() {
        return 0;
    }
    if q.size_tokens.iter().any(|s| doc_actual_size == s) {
        return 0;
    }
    if !q.trailing_space
        && q.size_tokens
            .iter()
            .any(|s| s.len() == 1 && is_one_or_two_digits(s) && doc_actual_size.starts_with(s))
    {
        return 1;
    }
    2
}

fn compute_starts_with_first_word(name_words: &[String], q: &ParsedQuery) -> u8 {
    let first_word = q.tokens.iter().find_map(|t| match t {
        QueryToken::Word(w) if !is_apparel_size_token(w) => Some(w.as_str()),
        _ => None,
    });
    match (first_word, name_words.first()) {
        (Some(fw), Some(nw)) if nw.starts_with(fw) => 0,
        _ => 1,
    }
}

pub fn score_doc(
    doc: &SearchDoc,
    q: &ParsedQuery,
    mode: SearchMode,
    is_exact_barcode_match: bool,
) -> Option<MatchScore> {
    if q.norm_query.is_empty() {
        return None;
    }

    let allow_code_fields = mode != SearchMode::Description;
    let allow_attr_fields = matches!(mode, SearchMode::SaleSearch | SearchMode::InventoryQuery);

    if allow_code_fields {
        if is_exact_barcode_match {
            return Some(MatchScore {
                tier: 0,
                size_match_rank: 0,
                unrequested_inseam_rank: 0,
                starts_with_first_word: 0,
                extra_tokens: 0,
                standard_line_rank: 0,
            });
        }
        if !doc.norm_sku.is_empty() && doc.norm_sku == q.norm_query {
            return Some(MatchScore {
                tier: 1,
                size_match_rank: 0,
                unrequested_inseam_rank: 0,
                starts_with_first_word: 0,
                extra_tokens: 0,
                standard_line_rank: 0,
            });
        }
        if !q.norm_query.contains(' ')
            && doc.matches_barcode_prefix(&q.norm_query, q.canonical_num.as_deref())
        {
            return Some(MatchScore {
                tier: 2,
                size_match_rank: 0,
                unrequested_inseam_rank: 0,
                starts_with_first_word: 0,
                extra_tokens: 0,
                standard_line_rank: 0,
            });
        }
    }

    let size_match_rank = compute_size_match_rank(&doc.actual_size, q);
    let unrequested_inseam_rank = if q.has_inseam_token || doc.inseams.is_empty() {
        0
    } else {
        1
    };
    let starts_with_first_word = compute_starts_with_first_word(&doc.name_words, q);
    let standard_line_rank = if doc.is_standard_line { 0 } else { 1 };
    let doc_token_count = doc.name_words.len() + doc.inseams.len();

    if q.tokens.is_empty() {
        if doc.norm_name.contains(&q.norm_query) {
            return Some(MatchScore {
                tier: 7,
                size_match_rank,
                unrequested_inseam_rank,
                starts_with_first_word,
                extra_tokens: doc_token_count,
                standard_line_rank,
            });
        }
        return None;
    }

    // Single non-inseam Word token branch (preserves exact/prefix/word-boundary/substring tiers).
    if q.tokens.len() == 1 {
        if let QueryToken::Word(w) = &q.tokens[0] {
            if doc.norm_name == q.norm_query {
                return Some(MatchScore {
                    tier: 3,
                    size_match_rank,
                    unrequested_inseam_rank,
                    starts_with_first_word,
                    extra_tokens: doc_token_count.saturating_sub(1),
                    standard_line_rank,
                });
            }
            if doc.norm_name.starts_with(&q.norm_query) {
                return Some(MatchScore {
                    tier: 4,
                    size_match_rank,
                    unrequested_inseam_rank,
                    starts_with_first_word,
                    extra_tokens: doc_token_count.saturating_sub(1),
                    standard_line_rank,
                });
            }

            if is_one_or_two_digits(w) {
                let allow_prefix = !q.trailing_space && w.len() == 1;
                if matches_short_numeric(w, &doc.actual_size, &[&doc.name_words], allow_prefix)
                    .is_some()
                {
                    return Some(MatchScore {
                        tier: 6,
                        size_match_rank,
                        unrequested_inseam_rank,
                        starts_with_first_word,
                        extra_tokens: doc_token_count.saturating_sub(1),
                        standard_line_rank,
                    });
                }
                if allow_code_fields
                    && (doc.norm_barcode.contains(&q.norm_query)
                        || doc
                            .norm_alias_barcodes
                            .iter()
                            .any(|a| a.contains(&q.norm_query)))
                {
                    return Some(MatchScore {
                        tier: 7,
                        size_match_rank,
                        unrequested_inseam_rank,
                        starts_with_first_word,
                        extra_tokens: doc_token_count,
                        standard_line_rank,
                    });
                }
                return None;
            }

            let wb_name = doc.name_words.iter().any(|nw| nw.starts_with(w.as_str()));
            let wb_code = allow_code_fields
                && (word_boundary_starts_with(&doc.norm_barcode, &q.norm_query)
                    || doc
                        .norm_alias_barcodes
                        .iter()
                        .any(|a| word_boundary_starts_with(a, &q.norm_query))
                    || word_boundary_starts_with(&doc.norm_sku, &q.norm_query));
            let wb_attr = allow_attr_fields
                && (doc.category_words.iter().any(|cw| cw.starts_with(w.as_str()))
                    || doc.color_words.iter().any(|cw| cw.starts_with(w.as_str()))
                    || doc.actual_size.starts_with(w.as_str())
                    || word_boundary_starts_with(&doc.norm_size, &q.norm_query));
            if wb_name || wb_code || wb_attr {
                let matched_primary = usize::from(wb_name || doc.actual_size == *w);
                return Some(MatchScore {
                    tier: 6,
                    size_match_rank,
                    unrequested_inseam_rank,
                    starts_with_first_word,
                    extra_tokens: doc_token_count.saturating_sub(matched_primary),
                    standard_line_rank,
                });
            }

            let sub_name = doc.norm_name.contains(&q.norm_query);
            let sub_code = allow_code_fields
                && (doc.norm_barcode.contains(&q.norm_query)
                    || doc
                        .norm_alias_barcodes
                        .iter()
                        .any(|a| a.contains(&q.norm_query))
                    || doc.norm_sku.contains(&q.norm_query));
            let sub_attr = allow_attr_fields
                && (doc.norm_category.contains(&q.norm_query)
                    || doc.norm_color.contains(&q.norm_query)
                    || doc.norm_size.contains(&q.norm_query));
            if sub_name || sub_code || sub_attr {
                return Some(MatchScore {
                    tier: 7,
                    size_match_rank,
                    unrequested_inseam_rank,
                    starts_with_first_word,
                    extra_tokens: doc_token_count.saturating_sub(usize::from(sub_name)),
                    standard_line_rank,
                });
            }

            return None;
        }
    }

    // Multi-token or inseam query branch: every token must match.
    let mut all_in_primary = true;
    let mut matched_primary_count = 0usize;
    let last_idx = q.tokens.len().saturating_sub(1);

    for (idx, token) in q.tokens.iter().enumerate() {
        match token {
            QueryToken::Inseam(ins) => {
                if doc.inseams.iter().any(|x| x == ins) {
                    matched_primary_count += 1;
                } else {
                    return None;
                }
            }
            QueryToken::InseamPrefix(prefix) => {
                if doc.inseams.iter().any(|x| x.starts_with(prefix.as_str())) {
                    matched_primary_count += 1;
                } else {
                    return None;
                }
            }
            QueryToken::Word(w) => {
                if is_one_or_two_digits(w) {
                    let allow_prefix = idx == last_idx && !q.trailing_space && w.len() == 1;
                    if matches_short_numeric(w, &doc.actual_size, &[&doc.name_words], allow_prefix)
                        .is_some()
                    {
                        matched_primary_count += 1;
                    } else {
                        return None;
                    }
                } else {
                    let in_primary = doc.name_words.iter().any(|nw| nw.starts_with(w.as_str()))
                        || doc.actual_size == *w;
                    if in_primary {
                        matched_primary_count += 1;
                        continue;
                    }
                    let in_attr = allow_attr_fields
                        && (doc.color_words.iter().any(|cw| cw.starts_with(w.as_str()))
                            || doc
                                .category_words
                                .iter()
                                .any(|cw| cw.starts_with(w.as_str())));
                    let in_code = allow_code_fields
                        && w.len() >= 3
                        && (doc.norm_sku.starts_with(w.as_str())
                            || doc.norm_barcode.starts_with(w.as_str())
                            || doc
                                .norm_alias_barcodes
                                .iter()
                                .any(|a| a.starts_with(w.as_str())));
                    if in_attr || in_code {
                        all_in_primary = false;
                    } else {
                        return None;
                    }
                }
            }
        }
    }

    let tier = if doc.norm_name == q.norm_query {
        3
    } else if all_in_primary && doc.norm_name.starts_with(&q.norm_query) {
        4
    } else if all_in_primary {
        5
    } else {
        6
    };

    Some(MatchScore {
        tier,
        size_match_rank,
        unrequested_inseam_rank,
        starts_with_first_word,
        extra_tokens: doc_token_count.saturating_sub(matched_primary_count),
        standard_line_rank,
    })
}

pub fn matches_inventory_item_search(fields: InventorySearchFields<'_>, q: &ParsedQuery) -> bool {
    if q.norm_query.is_empty() {
        return true;
    }

    let raw_barcode = fields.barcode.trim();
    let norm_barcode = normalize_text(raw_barcode);
    let norm_sku = normalize_text(fields.sku);

    if !q.norm_query.contains(' ') {
        if !q.raw_trimmed.is_empty()
            && (raw_barcode.eq_ignore_ascii_case(&q.raw_trimmed)
                || fields
                    .legacy_barcodes
                    .iter()
                    .any(|b| b.trim().eq_ignore_ascii_case(&q.raw_trimmed)))
        {
            return true;
        }
        if !norm_sku.is_empty() && norm_sku.starts_with(&q.norm_query) {
            return true;
        }
        if norm_barcode.starts_with(&q.norm_query) {
            return true;
        }
        if let Some(qn) = q.canonical_num.as_deref() {
            if numeric_canonical_barcode(raw_barcode).is_some_and(|c| c.starts_with(qn))
                || fields
                    .legacy_barcodes
                    .iter()
                    .any(|b| numeric_canonical_barcode(b.trim()).is_some_and(|c| c.starts_with(qn)))
            {
                return true;
            }
        }
        if fields
            .legacy_barcodes
            .iter()
            .any(|b| normalize_text(b.trim()).starts_with(&q.norm_query))
        {
            return true;
        }
    }

    let norm_name = normalize_text(fields.name);
    if q.tokens.is_empty() {
        return norm_name.contains(&q.norm_query);
    }

    let norm_estilo = normalize_text(fields.estilo);
    let norm_category = normalize_text(fields.category);
    let norm_color = normalize_text(fields.color);
    let norm_color_tela = normalize_text(fields.color_tela);
    let norm_size = normalize_text(fields.size);

    let (name_words, mut inseams) = extract_doc_tokens(&norm_name);
    let (estilo_words, estilo_inseams) = extract_doc_tokens(&norm_estilo);
    let (category_words, cat_inseams) = extract_doc_tokens(&norm_category);
    for ins in estilo_inseams.into_iter().chain(cat_inseams) {
        if !inseams.contains(&ins) {
            inseams.push(ins);
        }
    }
    let (color_words, _) = extract_doc_tokens(&norm_color);
    let (color_tela_words, _) = extract_doc_tokens(&norm_color_tela);
    let actual_size = infer_actual_size(&norm_size, &name_words);

    if q.tokens.len() == 1 {
        if let QueryToken::Word(w) = &q.tokens[0] {
            if is_one_or_two_digits(w) {
                let allow_prefix = !q.trailing_space && w.len() == 1;
                if matches_short_numeric(
                    w,
                    &actual_size,
                    &[&name_words, &estilo_words],
                    allow_prefix,
                )
                .is_some()
                {
                    return true;
                }
                return norm_barcode.contains(&q.norm_query)
                    || fields
                        .legacy_barcodes
                        .iter()
                        .any(|b| normalize_text(b.trim()).contains(&q.norm_query));
            }

            return norm_name.contains(&q.norm_query)
                || norm_estilo.contains(&q.norm_query)
                || norm_category.contains(&q.norm_query)
                || norm_color.contains(&q.norm_query)
                || norm_color_tela.contains(&q.norm_query)
                || norm_size.contains(&q.norm_query)
                || norm_sku.contains(&q.norm_query)
                || norm_barcode.contains(&q.norm_query)
                || fields
                    .legacy_barcodes
                    .iter()
                    .any(|b| normalize_text(b.trim()).contains(&q.norm_query));
        }
    }

    let last_idx = q.tokens.len().saturating_sub(1);
    for (idx, token) in q.tokens.iter().enumerate() {
        let matched = match token {
            QueryToken::Inseam(ins) => inseams.iter().any(|x| x == ins),
            QueryToken::InseamPrefix(prefix) => {
                inseams.iter().any(|x| x.starts_with(prefix.as_str()))
            }
            QueryToken::Word(w) if is_one_or_two_digits(w) => {
                let allow_prefix = idx == last_idx && !q.trailing_space && w.len() == 1;
                matches_short_numeric(w, &actual_size, &[&name_words, &estilo_words], allow_prefix)
                    .is_some()
            }
            QueryToken::Word(w) => {
                name_words.iter().any(|nw| nw.starts_with(w.as_str()))
                    || estilo_words.iter().any(|ew| ew.starts_with(w.as_str()))
                    || color_words.iter().any(|cw| cw.starts_with(w.as_str()))
                    || color_tela_words
                        .iter()
                        .any(|cw| cw.starts_with(w.as_str()))
                    || category_words.iter().any(|cw| cw.starts_with(w.as_str()))
                    || actual_size == *w
                    || (w.len() >= 3
                        && (norm_sku.starts_with(w.as_str())
                            || norm_barcode.starts_with(w.as_str())
                            || fields
                                .legacy_barcodes
                                .iter()
                                .any(|b| normalize_text(b.trim()).starts_with(w.as_str()))))
            }
        };
        if !matched {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(barcode: &str, sku: &str, name: &str, cat: &str, size: &str, color: &str) -> SearchDoc {
        SearchDoc::new(barcode, sku, name, cat, size, color, Vec::new())
    }

    fn rank(doc: &SearchDoc, q: &str, mode: SearchMode) -> Option<MatchScore> {
        let parsed = ParsedQuery::parse(q);
        let exact = mode != SearchMode::Description && doc.is_exact_barcode(&parsed.raw_trimmed);
        score_doc(doc, &parsed, mode, exact)
    }

    #[test]
    fn normalize_text_matches_unicode_and_ascii_whitespace() {
        assert_eq!(normalize_text("  Clásico\t\nVaQuErO\x0b  36 "), "clasico vaquero 36");
        assert_eq!(normalize_text("  PLAYERA\t\x0bNiño  "), "playera nino");
        assert_eq!(normalize_text("   "), "");
        assert_eq!(normalize_text("A\u{0301}b\u{0300}  c"), "ab c");
    }

    #[test]
    fn canonical_barcode_strips_leading_zeros_only_for_digits() {
        assert_eq!(numeric_canonical_barcode("00900002"), Some("900002"));
        assert_eq!(numeric_canonical_barcode("900002"), Some("900002"));
        assert_eq!(numeric_canonical_barcode("000"), None);
        assert_eq!(numeric_canonical_barcode(""), None);
        assert_eq!(numeric_canonical_barcode("00AB12"), None);
    }

    #[test]
    fn extracts_inseams_measurements_and_preserves_letter_l() {
        let stone = doc("1", "", "Stone 33L36", "Vaquero", "", "Stone");
        assert_eq!(stone.name_words, vec!["stone", "33"]);
        assert_eq!(stone.inseams, vec!["l36"]);
        assert_eq!(stone.actual_size, "33");

        let oz = doc("2", "", "HS Bleach 12 Oz 40", "Clasico", "", "Bleach HS");
        assert_eq!(oz.name_words, vec!["hs", "bleach", "12oz", "40"]);
        assert!(oz.inseams.is_empty());
        assert_eq!(oz.actual_size, "40");

        let falda = doc("3", "", "Falda Corta Bleach CH, M, L Y L", "Damas", "", "Bleach");
        assert_eq!(
            falda.name_words,
            vec!["falda", "corta", "bleach", "ch", "m", "l", "y", "l"]
        );
        assert!(falda.inseams.is_empty());

        let playera = doc("4", "", "PLAYERA L Y 40", "Damas", "", "Blanco");
        assert_eq!(playera.name_words, vec!["playera", "l", "y", "40"]);
        assert!(playera.inseams.is_empty());
        assert_eq!(playera.actual_size, "40");

        let classic = doc("5", "", "HS Bleach 27 Classic", "Clasico", "", "Bleach");
        assert_eq!(classic.actual_size, "27");

        let no_size = doc("6", "", "Bleach HS", "Moda", "", "Bleach HS");
        assert_eq!(no_size.actual_size, "");
    }

    #[test]
    fn inseam_never_falsely_matches_waist_size() {
        let l36_w30 = doc("750001", "", "Bleach L36 30", "Clásico", "30", "Bleach");
        let l36_w36 = doc("750002", "", "Bleach L36 36", "Clásico", "36", "Bleach");
        let std_w36 = doc("750003", "", "Bleach Vaquero 36", "Vaquero", "36", "Bleach");
        let moda_w36 = doc("750004", "", "Bleach Moda 36", "Moda", "36", "Bleach");

        // Multi-token "bleach 36" excludes L36 waist 30 and ranks std_w36 < moda_w36 < l36_w36
        assert!(rank(&l36_w30, "bleach 36", SearchMode::SaleSearch).is_none());
        let s_std = rank(&std_w36, "bleach 36", SearchMode::SaleSearch).unwrap();
        let s_moda = rank(&moda_w36, "bleach 36", SearchMode::SaleSearch).unwrap();
        let s_l36 = rank(&l36_w36, "bleach 36", SearchMode::SaleSearch).unwrap();
        assert!(s_std < s_moda);
        assert!(s_moda < s_l36);

        // Single-token "36" also excludes L36 waist 30
        assert!(rank(&l36_w30, "36", SearchMode::SaleSearch).is_none());
        assert!(rank(&std_w36, "36", SearchMode::SaleSearch).unwrap()
            < rank(&l36_w36, "36", SearchMode::SaleSearch).unwrap());

        // Explicit inseam queries disambiguate cleanly
        assert!(rank(&l36_w30, "bleach 30 l 36", SearchMode::SaleSearch).is_some());
        assert!(rank(&l36_w36, "bleach 30 l 36", SearchMode::SaleSearch).is_none());
        assert!(rank(&std_w36, "bleach 30 l 36", SearchMode::SaleSearch).is_none());
        assert!(rank(&l36_w36, "bleach l 36 36", SearchMode::SaleSearch).is_some());
        assert!(rank(&l36_w30, "bleach l 36 36", SearchMode::SaleSearch).is_none());

        // InseamPrefix query typing
        assert!(rank(&l36_w30, "bleach l 3", SearchMode::SaleSearch).is_some());
        assert!(rank(&std_w36, "bleach l 3", SearchMode::SaleSearch).is_none());
        assert!(rank(&l36_w30, "bleach l3", SearchMode::SaleSearch).is_some());
    }

    #[test]
    fn supports_color_category_oz_and_trailing_space_rules() {
        let skinny = doc(
            "100",
            "SKN-36",
            "Bleach Hand Sand Skinny 36",
            "Moda",
            "36",
            "Bleach HS",
        );
        let oz38 = doc("101", "", "Bleach 12 Oz 38", "Vaquero", "38", "Bleach");
        let oz36 = doc("102", "", "Bleach 12 Oz 36", "Vaquero", "36", "Bleach");
        let w3 = doc("103", "", "Bleach 3", "Vaquero", "3", "Bleach");

        let hs_score = rank(&skinny, "hs bleach skinny 36", SearchMode::SaleSearch).unwrap();
        assert_eq!(hs_score.tier, 6);
        assert!(rank(&skinny, "hs bleach skinny 36", SearchMode::BarcodeOrName).is_none());
        assert!(rank(&skinny, "hs bleach skinny 36", SearchMode::Description).is_none());

        assert!(rank(&oz38, "bleach 12 oz", SearchMode::SaleSearch).is_some());
        assert!(rank(&oz36, "bleach 12oz vaquero 36", SearchMode::SaleSearch).is_some());
        assert!(rank(&oz38, "bleach 12oz vaquero 36", SearchMode::SaleSearch).is_none());

        // Trailing space stops 1-digit prefix matching
        assert!(rank(&oz38, "bleach 3", SearchMode::SaleSearch).is_some());
        assert!(rank(&oz38, "bleach 3 ", SearchMode::SaleSearch).is_none());
        assert!(rank(&w3, "bleach 3 ", SearchMode::SaleSearch).is_some());

        // Category-extracted inseam
        let cat_ins = doc("104", "", "Pantalon 32", "Vaquero L36", "32", "Bleach");
        assert!(rank(&cat_ins, "pantalon l 36 32", SearchMode::InventoryQuery).is_some());
    }

    #[test]
    fn barcode_and_alias_tiers_and_canonical_matching() {
        let item = SearchDoc::new(
            "00900002",
            "SKU-9",
            "Pantalon Turquesa 30",
            "Clásico",
            "30",
            "Turquesa",
            vec!["ALT-777".into()],
        );
        assert!(item.is_exact_barcode("00900002"));
        assert!(item.is_exact_barcode("alt-777"));
        assert!(item.has_canonical_barcode("900002"));
        assert!(item.matches_barcode_prefix("9000", Some("9000")));

        let q_exact = ParsedQuery::parse("00900002");
        assert_eq!(
            score_doc(&item, &q_exact, SearchMode::SaleSearch, true)
                .unwrap()
                .tier,
            0
        );
        assert!(score_doc(&item, &q_exact, SearchMode::Description, true).is_none());

        let q_canon = ParsedQuery::parse("900002");
        assert_eq!(
            score_doc(&item, &q_canon, SearchMode::SaleSearch, false)
                .unwrap()
                .tier,
            2
        );

        let q_sku = ParsedQuery::parse("sku-9");
        assert_eq!(
            score_doc(&item, &q_sku, SearchMode::SaleSearch, false)
                .unwrap()
                .tier,
            1
        );

        let q_alias = ParsedQuery::parse("ALT-77");
        assert_eq!(
            score_doc(&item, &q_alias, SearchMode::BarcodeOrName, false)
                .unwrap()
                .tier,
            2
        );

        // Single-token numeric 1-2 digit still allows barcode substring at tier 7
        let b_sub = doc("10036", "", "Blusa Roja", "Damas", "M", "Rojo");
        assert_eq!(rank(&b_sub, "36", SearchMode::SaleSearch).unwrap().tier, 7);
        assert!(rank(&b_sub, "36", SearchMode::Description).is_none());
    }

    #[test]
    fn inventory_item_search_handles_legacy_barcodes_estilo_and_color_tela() {
        let legacy = vec!["00900123".to_string()];
        let fields = InventorySearchFields {
            barcode: "750999",
            sku: "VST-32",
            name: "Vaquero L36 30",
            estilo: "Vaquero Clasico",
            category: "Damas > Clásico",
            color: "STR Bleach HS",
            color_tela: "Stretch indigo",
            size: "30",
            legacy_barcodes: &legacy,
        };
        assert!(matches_inventory_item_search(fields, &ParsedQuery::parse("")));
        assert!(matches_inventory_item_search(fields, &ParsedQuery::parse("900123")));
        assert!(matches_inventory_item_search(fields, &ParsedQuery::parse("stretch indigo 30")));
        assert!(matches_inventory_item_search(fields, &ParsedQuery::parse("hs bleach l 36 30")));
        assert!(!matches_inventory_item_search(fields, &ParsedQuery::parse("vaquero 36")));
        assert!(!matches_inventory_item_search(fields, &ParsedQuery::parse("36")));
    }
}
