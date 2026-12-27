//! Canonical catalog taxonomy, origin classification, and product name normalization.

use std::collections::HashSet;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

use crate::fabric_color::extract_wash_group;

// Non-SQLite consumers only use the display-size parser.
#[cfg_attr(not(feature = "sqlite"), allow(dead_code))]
pub(crate) mod siblings;
pub use siblings::sibling_display_size;

/// Provenance type of a department or product for margin and analytics separation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OriginType {
    #[default]
    Manufactured,
    Resale,
    Service,
}

impl OriginType {
    /// Returns the canonical snake_case database representation.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Manufactured => "manufactured",
            Self::Resale => "resale",
            Self::Service => "service",
        }
    }

    /// Parses a string into an `OriginType`, accepting case variations.
    pub fn parse(value: &str) -> Option<Self> {
        value.parse().ok()
    }
}

impl FromStr for OriginType {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "manufactured" => Ok(Self::Manufactured),
            "resale" => Ok(Self::Resale),
            "service" => Ok(Self::Service),
            _ => Err(()),
        }
    }
}

/// Output of full catalog item normalization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedCatalogItem {
    pub name: String,
    pub category: String,
    pub origin_type: OriginType,
    pub color: Option<String>,
    pub size: Option<String>,
    pub wash_group: String,
}

/// Complete list of canonical categories in display order.
pub const CANONICAL_CATEGORIES: &[&str] = &[
    // Servicios
    "Servicios > Bastillas",
    // Caballero
    "Caballero > Vaquero",
    "Caballero > Bombacho",
    "Caballero > Stretch",
    "Caballero > L36\"",
    "Caballero > Gabardina",
    "Caballero > Bermuda",
    "Caballero > Bordado",
    "Caballero > Moda",
    "Caballero > Poliéster",
    // Dama
    "Dama > Clásico",
    "Dama > Stretch",
    "Dama > Campana",
    "Dama > Pata de Elefante",
    "Dama > Cargo",
    "Dama > Gabardina",
    "Dama > Bordado",
    "Dama > Pescador / Short",
    "Dama > Moda",
    // Infantil pantalones
    "Niño > Pantalón",
    "Niña > Pantalón",
    // Reventa
    "Reventa > Camisas",
    "Reventa > Playeras / Polos",
    "Reventa > Chamarras",
    "Reventa > Blusas",
    "Reventa > Vestidos y Faldas",
    "Reventa > Infantil Arriba",
    "Reventa > Cintos",
    "Reventa > Botas",
    "Reventa > Accesorios",
];

/// Returns the default `OriginType` for a canonical category name.
pub fn default_origin_for_category(category: &str) -> OriginType {
    let trimmed = category.trim();
    if trimmed.starts_with("Servicios") {
        OriginType::Service
    } else if trimmed.starts_with("Reventa") {
        OriginType::Resale
    } else {
        OriginType::Manufactured
    }
}

fn strip_accents_lower(input: &str) -> String {
    input
        .nfd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .collect()
}

fn tokenize_normalized(input: &str) -> Vec<String> {
    let cleaned: String = strip_accents_lower(input)
        .chars()
        .map(|c| {
            if c.is_alphanumeric() {
                c
            } else {
                ' '
            }
        })
        .collect();

    let mut out = Vec::new();
    for raw in cleaned.split_whitespace() {
        split_glued_token(raw, &mut out);
    }
    out
}

fn split_glued_token(token: &str, out: &mut Vec<String>) {
    let bytes = token.as_bytes();

    // e.g. 33l36 -> l36, 33
    if bytes.len() == 5
        && bytes[0].is_ascii_digit()
        && bytes[1].is_ascii_digit()
        && bytes[2] == b'l'
        && bytes[3] == b'3'
        && bytes[4] == b'6'
    {
        out.push("l36".to_string());
        out.push(token[..2].to_string());
        return;
    }

    // e.g. l3633 -> l36, 33
    if bytes.len() == 5
        && bytes[0] == b'l'
        && bytes[1] == b'3'
        && bytes[2] == b'6'
        && bytes[3].is_ascii_digit()
        && bytes[4].is_ascii_digit()
    {
        out.push("l36".to_string());
        out.push(token[3..].to_string());
        return;
    }

    // e.g. 12oz -> 12, oz
    if token.len() > 2 && token.ends_with("oz") {
        let num = &token[..token.len() - 2];
        if num.chars().all(|c| c.is_ascii_digit()) {
            out.push(num.to_string());
            out.push("oz".to_string());
            return;
        }
    }

    // Known glued prefixes
    if token == "aschamarra" {
        out.push("chamarra".to_string());
        return;
    }
    if token == "damstone" {
        out.push("stone".to_string());
        return;
    }
    if token == "handsand" {
        out.push("hs".to_string());
        return;
    }
    if token == "skyblue" {
        out.push("sky".to_string());
        out.push("blue".to_string());
        return;
    }
    if token == "hsstone" {
        out.push("hs".to_string());
        out.push("stone".to_string());
        return;
    }
    if token == "hsbleach" {
        out.push("hs".to_string());
        out.push("bleach".to_string());
        return;
    }
    if token == "hssuav" || token == "hssuavizado" {
        out.push("hs".to_string());
        out.push("suavizado".to_string());
        return;
    }

    for prefix in ["as", "dam", "cab"] {
        if let Some(rest) = token.strip_prefix(prefix) {
            if matches!(
                rest,
                "chamarra"
                    | "chamarras"
                    | "camisa"
                    | "camisas"
                    | "playera"
                    | "playeras"
                    | "blusa"
                    | "blusas"
                    | "vestido"
                    | "vestidos"
                    | "falda"
                    | "faldas"
                    | "cinto"
                    | "cintos"
                    | "bota"
                    | "botas"
                    | "stone"
                    | "bleach"
                    | "suavizado"
                    | "dirthy"
                    | "vaquero"
                    | "bombacho"
            ) {
                if prefix == "dam" {
                    // Preserve gender hint only via original string check when classifying.
                }
                out.push(rest.to_string());
                return;
            }
        }
    }

    out.push(token.to_string());
}

fn has_any(tokens: &[String], choices: &[&str]) -> bool {
    tokens.iter().any(|t| choices.contains(&t.as_str()))
}

fn has_phrase(tokens: &[String], phrase: &[&str]) -> bool {
    if phrase.is_empty() || tokens.len() < phrase.len() {
        return false;
    }
    tokens
        .windows(phrase.len())
        .any(|w| w.iter().zip(phrase.iter()).all(|(a, b)| a == b))
}

fn has_kids_marker(tokens: &[String]) -> bool {
    has_any(
        tokens,
        &[
            "nino", "nina", "ninos", "ninas", "infantil", "juvenil", "bebe", "jr", "junior",
            "escolar",
        ],
    )
}

fn has_nina_marker(tokens: &[String]) -> bool {
    has_any(tokens, &["nina", "ninas"])
}

fn is_resale_top_keyword(tokens: &[String]) -> bool {
    has_any(
        tokens,
        &[
            "camisa",
            "camisas",
            "camisola",
            "camisolas",
            "guayabera",
            "playera",
            "playeras",
            "polo",
            "polos",
            "tshirt",
            "chamarra",
            "chamarras",
            "chaqueta",
            "sudadera",
            "sueter",
            "chaleco",
            "abrigo",
            "saco",
            "blusa",
            "blusas",
            "top",
            "crop",
            "crops",
            "camison",
        ],
    )
}

fn classify_resale(tokens: &[String], all_tokens: &[String]) -> Option<(&'static str, OriginType)> {
    // Accessories / footwear / belts first (beat clothing keywords and Vaquero/Bordado)
    if has_any(
        tokens,
        &["cinto", "cintos", "cinturon", "cinturones", "hebilla"],
    ) {
        return Some(("Reventa > Cintos", OriginType::Resale));
    }
    if has_any(
        tokens,
        &[
            "bota", "botas", "botin", "botines", "calzado", "zapato", "zapatos", "tenis",
            "sandalia",
        ],
    ) {
        return Some(("Reventa > Botas", OriginType::Resale));
    }
    if has_any(
        tokens,
        &[
            "sombrero",
            "gorra",
            "gorras",
            "cartera",
            "carteras",
            "mochila",
            "mochilas",
            "bolsa",
            "bolsas",
            "collar",
            "aretes",
            "arete",
            "pulsera",
            "lentes",
            "accesorio",
            "accesorios",
            "bufanda",
            "guante",
            "guantes",
        ],
    ) {
        return Some(("Reventa > Accesorios", OriginType::Resale));
    }

    // Kids tops go to Infantil Arriba before adult top buckets
    if is_resale_top_keyword(tokens) && has_kids_marker(all_tokens) {
        return Some(("Reventa > Infantil Arriba", OriginType::Resale));
    }
    if has_phrase(tokens, &["infantil", "arriba"]) {
        return Some(("Reventa > Infantil Arriba", OriginType::Resale));
    }

    if has_any(
        tokens,
        &[
            "chamarra",
            "chamarras",
            "chaqueta",
            "sudadera",
            "sueter",
            "chaleco",
            "abrigo",
            "saco",
        ],
    ) {
        return Some(("Reventa > Chamarras", OriginType::Resale));
    }
    if has_any(
        tokens,
        &[
            "vestido", "vestidos", "falda", "faldas", "jumpsuit", "enterizo", "overol",
        ],
    ) {
        return Some(("Reventa > Vestidos y Faldas", OriginType::Resale));
    }
    if has_any(tokens, &["blusa", "blusas", "top", "crop", "crops", "camison"]) {
        return Some(("Reventa > Blusas", OriginType::Resale));
    }
    if has_any(tokens, &["playera", "playeras", "polo", "polos", "tshirt"]) {
        return Some(("Reventa > Playeras / Polos", OriginType::Resale));
    }
    if has_any(
        tokens,
        &["camisa", "camisas", "camisola", "camisolas", "guayabera"],
    ) {
        return Some(("Reventa > Camisas", OriginType::Resale));
    }

    None
}

fn has_dama_hint(tokens: &[String], raw_lower: &str) -> bool {
    raw_lower.contains("damstone")
        || has_any(
            tokens,
            &[
                "dama",
                "dam",
                "mujer",
                "femenino",
                "lady",
                "clasico",
                "classico",
                "campana",
                "camp",
                "campan",
                "elefante",
                "cargo",
                "pescador",
                "short",
            ],
        )
}

fn has_cab_hint(tokens: &[String]) -> bool {
    has_any(
        tokens,
        &[
            "caballero",
            "cab",
            "hombre",
            "vaquero",
            "vaq",
            "vaqueri",
            "bomb",
            "bom",
            "bombacho",
            "bermuda",
            "ber",
            "berm",
            "l36",
        ],
    )
}

fn has_denim_or_stretch(tokens: &[String]) -> bool {
    has_any(
        tokens,
        &[
            "vaquero",
            "vaq",
            "vaqueri",
            "mezclilla",
            "denim",
            "stretch",
            "str",
            "stre",
            "strch",
            "strech",
            "stetch",
            "stone",
            "ston",
            "bleach",
            "blich",
            "blech",
            "blch",
            "bleac",
            "suavizado",
            "suav",
            "suavisado",
            "suabisado",
            "suvizado",
            "siavizado",
            "dirthy",
            "dirty",
            "dirthi",
            "derty",
        ],
    )
}

fn classify_jeans_line(tokens: &[String], is_dama: bool) -> Option<(&'static str, OriginType)> {
    if has_any(tokens, &["bomb", "bom", "bombacho"]) {
        return Some(("Caballero > Bombacho", OriginType::Manufactured));
    }
    if has_any(tokens, &["l36", "largo36"])
        || has_phrase(tokens, &["l", "36"])
        || has_phrase(tokens, &["largo", "36"])
    {
        return Some(("Caballero > L36\"", OriginType::Manufactured));
    }
    if has_phrase(tokens, &["pata", "de", "elefante"])
        || has_phrase(tokens, &["wide", "leg"])
        || has_any(tokens, &["elefante"])
    {
        return Some(("Dama > Pata de Elefante", OriginType::Manufactured));
    }
    if has_any(tokens, &["campana", "camp", "campan"]) {
        return Some(("Dama > Campana", OriginType::Manufactured));
    }
    if has_any(tokens, &["cargo"]) {
        return Some(("Dama > Cargo", OriginType::Manufactured));
    }
    if has_any(tokens, &["pescador"]) || (is_dama && has_any(tokens, &["short"])) {
        return Some(("Dama > Pescador / Short", OriginType::Manufactured));
    }
    if has_any(tokens, &["bermuda", "ber", "berm"]) {
        return Some(("Caballero > Bermuda", OriginType::Manufactured));
    }
    if has_any(tokens, &["gabardina", "gab", "gav"]) {
        let cat = if is_dama {
            "Dama > Gabardina"
        } else {
            "Caballero > Gabardina"
        };
        return Some((cat, OriginType::Manufactured));
    }
    if has_any(tokens, &["bordado", "bordad"]) {
        let cat = if is_dama {
            "Dama > Bordado"
        } else {
            "Caballero > Bordado"
        };
        return Some((cat, OriginType::Manufactured));
    }
    if has_any(tokens, &["stretch", "str", "stre", "strch", "strech", "stetch"]) {
        let cat = if is_dama {
            "Dama > Stretch"
        } else {
            "Caballero > Stretch"
        };
        return Some((cat, OriginType::Manufactured));
    }
    if has_any(tokens, &["poliester", "polyester"]) && !has_denim_or_stretch(tokens) {
        return Some(("Caballero > Poliéster", OriginType::Manufactured));
    }
    if has_any(
        tokens,
        &[
            "vaquero", "vaq", "vaqueri", "clasico", "classico", "cintura",
        ],
    ) {
        let cat = if is_dama {
            "Dama > Clásico"
        } else {
            "Caballero > Vaquero"
        };
        return Some((cat, OriginType::Manufactured));
    }
    None
}

/// Classifies a product into a canonical category and `OriginType`.
///
/// Precedence:
/// 1. Services (`Bastillas`) always beat clothing keywords (e.g. `"Bastillas Vestidos"`).
/// 2. Resale items (belts, boots, accessories, tops, dresses) beat denim/embroidery words.
/// 3. Kids pants (`Niño > Pantalón` / `Niña > Pantalón`).
/// 4. Manufactured jeans lines for Caballero / Dama, defaulting to `{Caballero|Dama} > Moda`.
pub fn classify_category_and_origin(
    raw_name: &str,
    raw_dept: Option<&str>,
) -> (&'static str, OriginType) {
    let dept_str = raw_dept.unwrap_or_default();
    let name_lower = strip_accents_lower(raw_name);
    let dept_lower = strip_accents_lower(dept_str);

    // Exact canonical department match short-circuits only when name doesn't override
    let name_tokens = tokenize_normalized(raw_name);
    let dept_tokens = tokenize_normalized(dept_str);
    let mut all_tokens = Vec::with_capacity(name_tokens.len() + dept_tokens.len());
    all_tokens.extend(name_tokens.iter().cloned());
    all_tokens.extend(dept_tokens.iter().cloned());

    // 1. Services (highest precedence: beats Vestidos, Vaquero, etc.)
    if has_any(&all_tokens, &["bastilla", "bastillas", "bast"]) {
        return ("Servicios > Bastillas", OriginType::Service);
    }

    // 2. Resale (beats Vaquero / Bordado)
    if let Some(res) = classify_resale(&name_tokens, &all_tokens) {
        return res;
    }
    if let Some(res) = classify_resale(&dept_tokens, &all_tokens) {
        return res;
    }

    // 3. Kids pants
    if has_kids_marker(&name_tokens) || has_kids_marker(&dept_tokens) {
        if has_nina_marker(&name_tokens) || has_nina_marker(&dept_tokens) {
            return ("Niña > Pantalón", OriginType::Manufactured);
        }
        return ("Niño > Pantalón", OriginType::Manufactured);
    }

    // 4. Determine gender (name hints override department hints)
    let is_dama = if has_dama_hint(&name_tokens, &name_lower) {
        true
    } else if has_cab_hint(&name_tokens) {
        false
    } else if has_dama_hint(&dept_tokens, &dept_lower) {
        true
    } else {
        false
    };

    // 5. Jeans lines (check product name first, then department)
    if let Some(line) = classify_jeans_line(&name_tokens, is_dama) {
        return line;
    }
    if let Some(line) = classify_jeans_line(&dept_tokens, is_dama) {
        return line;
    }

    // 6. Fallback
    if is_dama {
        ("Dama > Moda", OriginType::Manufactured)
    } else {
        ("Caballero > Moda", OriginType::Manufactured)
    }
}

/// Maps a legacy or canonical department name to its canonical taxonomy string.
///
/// Returns `None` for empty or generic catch-all names (`GENERAL`, `VARIOS`, `OTROS`, etc.).
pub fn canonicalize_department_name(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let normalized_raw = strip_accents_lower(trimmed);
    for &canonical in CANONICAL_CATEGORIES {
        if strip_accents_lower(canonical) == normalized_raw {
            return Some(canonical);
        }
    }

    let tokens = tokenize_normalized(trimmed);
    if tokens.is_empty() {
        return None;
    }

    if has_any(
        &tokens,
        &[
            "general",
            "varios",
            "otros",
            "otro",
            "sin",
            "default",
            "miscelanea",
            "misc",
            "todos",
        ],
    ) && tokens.len() <= 2
    {
        return None;
    }

    let (cat, _) = classify_category_and_origin("", Some(trimmed));
    // Avoid collapsing unknown arbitrary department names into Caballero > Moda unless
    // they actually mention Caballero/Hombre/Moda.
    if cat == "Caballero > Moda"
        && !has_any(&tokens, &["cab", "caballero", "hombre", "moda", "jean", "jeans"])
    {
        return None;
    }

    Some(cat)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenSlot {
    HandSand,
    Color,
    Style,
    Drop,
    Size,
    Other,
}

fn title_case(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn map_token(token: &str) -> (TokenSlot, String) {
    match token {
        // Hand sand
        "hs" | "handsand" => (TokenSlot::HandSand, "HS".to_string()),

        // Wash / color tokens
        "siavizado" | "suav" | "suavisado" | "suabisado" | "suvizado" | "suavizado" => {
            (TokenSlot::Color, "Suavizado".to_string())
        }
        "blich" | "blech" | "blch" | "bleac" | "bleach" => {
            (TokenSlot::Color, "Bleach".to_string())
        }
        "stone" | "ston" => (TokenSlot::Color, "Stone".to_string()),
        "dirthi" | "derty" | "dirty" | "dirthy" => (TokenSlot::Color, "Dirthy".to_string()),
        "dark" => (TokenSlot::Color, "Dark".to_string()),
        "sky" => (TokenSlot::Color, "Sky".to_string()),
        "blue" => (TokenSlot::Color, "Blue".to_string()),
        "acid" => (TokenSlot::Color, "Acid".to_string()),
        "wash" => (TokenSlot::Color, "Wash".to_string()),
        "indigo" => (TokenSlot::Color, "Indigo".to_string()),
        "black" | "negro" | "negra" => (TokenSlot::Color, "Black".to_string()),
        "white" | "blanco" | "blanca" => (TokenSlot::Color, "White".to_string()),
        "khaki" | "kaki" | "kaqui" | "khaky" | "caqui" => (TokenSlot::Color, "Khaki".to_string()),
        "beige" | "verde" | "green" | "rojo" | "red" | "cafe" | "marron" | "brown" | "gris"
        | "gray" | "grey" | "vino" | "rosa" | "amarillo" | "naranja" | "morado" | "camel"
        | "arena" | "mostaza" | "oxido" | "militar" | "crema" | "hueso" | "guinda" | "tinto"
        | "olivo" | "coral" | "aqua" | "turquesa" | "lila" | "azul" | "obscuro" | "oscuro"
        | "claro" | "medio" => (TokenSlot::Color, title_case(token)),

        // Style / fit / garment tokens
        "bomb" | "bom" | "bombacho" => (TokenSlot::Style, "Bombacho".to_string()),
        "vaqueri" | "vaq" | "vaquero" => (TokenSlot::Style, "Vaquero".to_string()),
        "stre" | "str" | "strch" | "strech" | "stetch" | "stretch" => {
            (TokenSlot::Style, "Stretch".to_string())
        }
        "classico" | "clasico" => (TokenSlot::Style, "Clásico".to_string()),
        "baggi" | "baggy" => (TokenSlot::Style, "Baggy".to_string()),
        "l36" | "largo36" => (TokenSlot::Style, "L36\"".to_string()),
        "camp" | "campan" | "campana" => (TokenSlot::Style, "Campana".to_string()),
        "ber" | "berm" | "bermuda" => (TokenSlot::Style, "Bermuda".to_string()),
        "gab" | "gav" | "gabardina" => (TokenSlot::Style, "Gabardina".to_string()),
        "bordad" | "bordado" => (TokenSlot::Style, "Bordado".to_string()),
        "pescador" => (TokenSlot::Style, "Pescador".to_string()),
        "short" => (TokenSlot::Style, "Short".to_string()),
        "cargo" => (TokenSlot::Style, "Cargo".to_string()),
        "elefante" => (TokenSlot::Style, "Elefante".to_string()),
        "pata" => (TokenSlot::Style, "Pata".to_string()),
        "moda" => (TokenSlot::Style, "Moda".to_string()),
        "bast" | "bastilla" | "bastillas" => (TokenSlot::Style, "Bastillas".to_string()),
        "poliester" | "polyester" => (TokenSlot::Style, "Poliéster".to_string()),
        "pantalon" => (TokenSlot::Style, "Pantalón".to_string()),
        "cinturon" => (TokenSlot::Style, "Cinturón".to_string()),
        "cinto" | "cintos" | "camisa" | "camisas" | "camisola" | "camisolas" | "playera"
        | "playeras" | "polo" | "polos" | "chamarra" | "chamarras" | "blusa" | "blusas"
        | "vestido" | "vestidos" | "falda" | "faldas" | "bota" | "botas" | "sombrero"
        | "cartera" | "mochila" | "bolsa" | "collar" | "aretes" | "guayabera" | "sudadera"
        | "sueter" | "chaleco" | "overol" | "dama" | "caballero" | "nino" | "nina" => {
            let label = match token {
                "nino" => "Niño".to_string(),
                "nina" => "Niña".to_string(),
                _ => title_case(token),
            };
            (TokenSlot::Style, label)
        }

        // Dropped redundant prefixes
        "cab" | "dam" => (TokenSlot::Drop, String::new()),

        // Alpha sizes
        "xs" | "s" | "m" | "l" | "xl" | "xxl" | "xxxl" | "2xl" | "3xl" | "4xl" | "ch" | "md"
        | "gd" | "eg" | "xg" | "unitalla" => (TokenSlot::Size, token.to_ascii_uppercase()),

        other => {
            if is_numeric_size(other) {
                (TokenSlot::Size, other.to_ascii_uppercase())
            } else {
                (TokenSlot::Other, title_case(other))
            }
        }
    }
}

fn is_numeric_size(token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    if token.len() <= 2 && token.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    // e.g. 32x30
    if let Some((a, b)) = token.split_once('x') {
        return !a.is_empty()
            && !b.is_empty()
            && a.len() <= 2
            && b.len() <= 2
            && a.chars().all(|c| c.is_ascii_digit())
            && b.chars().all(|c| c.is_ascii_digit());
    }
    false
}

fn push_unique(target: &mut Vec<String>, seen: &mut HashSet<String>, value: String) {
    if value.is_empty() {
        return;
    }
    let key = value.to_ascii_lowercase();
    if seen.insert(key) {
        target.push(value);
    }
}

/// Normalizes a product name into clean `Color + Estilo + Talla` ordering.
pub fn normalize_product_name(
    raw_name: &str,
    _raw_dept: Option<&str>,
    raw_color: Option<&str>,
    raw_size: Option<&str>,
) -> String {
    let tokens = tokenize_normalized(raw_name);
    if tokens.is_empty() {
        return raw_name.trim().to_string();
    }

    let mut has_hs = false;
    let mut colors = Vec::new();
    let mut styles = Vec::new();
    let mut others = Vec::new();
    let mut oz_tokens = Vec::new();
    let mut sizes = Vec::new();
    let mut seen = HashSet::new();

    let mut i = 0;
    while i < tokens.len() {
        let cur = tokens[i].as_str();
        let next = tokens.get(i + 1).map(String::as_str);

        // Bigram: hand sand -> HS
        if cur == "hand" && next == Some("sand") {
            has_hs = true;
            i += 2;
            continue;
        }
        // Bigram: 12 oz -> "12 Oz"
        if cur.chars().all(|c| c.is_ascii_digit()) && !cur.is_empty() && next == Some("oz") {
            push_unique(&mut oz_tokens, &mut seen, format!("{cur} Oz"));
            i += 2;
            continue;
        }
        // Bigram: l 36 / largo 36 -> L36"
        if (cur == "l" || cur == "largo") && next == Some("36") {
            push_unique(&mut styles, &mut seen, "L36\"".to_string());
            i += 2;
            continue;
        }

        let (slot, mapped) = map_token(cur);
        match slot {
            TokenSlot::HandSand => has_hs = true,
            TokenSlot::Color => push_unique(&mut colors, &mut seen, mapped),
            TokenSlot::Style => push_unique(&mut styles, &mut seen, mapped),
            TokenSlot::Other => push_unique(&mut others, &mut seen, mapped),
            TokenSlot::Size => push_unique(&mut sizes, &mut seen, mapped),
            TokenSlot::Drop => {}
        }
        i += 1;
    }

    // If raw_name had no color/wash tokens, prepend normalized color from raw_color.
    if colors.is_empty() {
        if let Some(color_str) = raw_color.map(str::trim).filter(|s| !s.is_empty()) {
            let color_tokens = tokenize_normalized(color_str);
            let mut j = 0;
            while j < color_tokens.len() {
                if color_tokens[j] == "hand"
                    && color_tokens.get(j + 1).map(String::as_str) == Some("sand")
                {
                    has_hs = true;
                    j += 2;
                    continue;
                }
                let (slot, mapped) = map_token(&color_tokens[j]);
                match slot {
                    TokenSlot::HandSand => has_hs = true,
                    TokenSlot::Color => push_unique(&mut colors, &mut seen, mapped),
                    _ => {}
                }
                j += 1;
            }
        }
    }

    // Append raw_size if no size was extracted from raw_name.
    if sizes.is_empty() {
        if let Some(size_str) = raw_size.map(str::trim).filter(|s| !s.is_empty()) {
            push_unique(&mut sizes, &mut seen, size_str.to_ascii_uppercase());
        }
    }

    // Reassemble: Color (with HS first) + Estilo + Other + Oz + Talla
    let mut parts = Vec::with_capacity(1 + colors.len() + styles.len() + others.len() + oz_tokens.len() + sizes.len());
    if has_hs {
        parts.push("HS".to_string());
    }
    parts.extend(colors);
    parts.extend(styles);
    parts.extend(others);
    parts.extend(oz_tokens);
    parts.extend(sizes);

    let result = parts.join(" ");
    if result.is_empty() {
        raw_name.trim().to_string()
    } else {
        result
    }
}

/// Performs full catalog item normalization: name, category, origin type, color, size, wash group.
pub fn normalize_catalog_item(
    raw_name: &str,
    raw_dept: Option<&str>,
    raw_color: Option<&str>,
    raw_size: Option<&str>,
) -> NormalizedCatalogItem {
    let (category, origin_type) = classify_category_and_origin(raw_name, raw_dept);
    let name = normalize_product_name(raw_name, raw_dept, raw_color, raw_size);
    let wash_group = extract_wash_group(raw_color, &name);

    let color = raw_color
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let size = raw_size
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    NormalizedCatalogItem {
        name,
        category: category.to_string(),
        origin_type,
        color,
        size,
        wash_group,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn required_name_normalizations() {
        let cases = [
            ("Bleach Vaquero 32", "Bleach Vaquero 32"),
            ("vaquero stretch stone 32", "Stone Vaquero Stretch 32"),
            (
                "vaquero suavizado stretch 32",
                "Suavizado Vaquero Stretch 32",
            ),
            (
                "HS Suavizado 12 Oz 40 Vaquero",
                "HS Suavizado Vaquero 12 Oz 40",
            ),
            ("cab bomb stone 34", "Stone Bombacho 34"),
            (
                "HS Suavizado Bomb 12 Oz 32",
                "HS Suavizado Bombacho 12 Oz 32",
            ),
            ("33L36", "L36\" 33"),
            ("L3633", "L36\" 33"),
            ("ASChamarra", "Chamarra"),
            ("Damstone", "Stone"),
            ("Siavizado", "Suavizado"),
            ("Vaqueri", "Vaquero"),
            ("Classico", "Clásico"),
            ("Baggi", "Baggy"),
            ("bombacho", "Bombacho"),
        ];

        for (input, expected) in cases {
            let actual = normalize_product_name(input, None, None, None);
            assert_eq!(actual, expected, "for input {input:?}");
        }
    }

    #[test]
    fn required_category_and_origin_precedence() {
        assert_eq!(
            classify_category_and_origin("Bastillas Vestidos", None),
            ("Servicios > Bastillas", OriginType::Service)
        );
        assert_eq!(
            classify_category_and_origin("Am Cinto Bordado Vaquero", None),
            ("Reventa > Cintos", OriginType::Resale)
        );
        assert_eq!(
            classify_category_and_origin("ASChamarra", None),
            ("Reventa > Chamarras", OriginType::Resale)
        );
        let (cat, origin) =
            classify_category_and_origin("Suavizado Stretch Vaquero Moda 36", Some("Poliéster"));
        assert_eq!(origin, OriginType::Manufactured);
        assert!(
            cat == "Caballero > Stretch" || cat == "Caballero > Vaquero",
            "unexpected category: {cat}"
        );
        assert_eq!(
            classify_category_and_origin("cab bomb stone 34", None),
            ("Caballero > Bombacho", OriginType::Manufactured)
        );
        assert_eq!(
            classify_category_and_origin("33L36", None),
            ("Caballero > L36\"", OriginType::Manufactured)
        );
        assert_eq!(
            classify_category_and_origin("Pantalon Niña Stretch 8", None),
            ("Niña > Pantalón", OriginType::Manufactured)
        );
        assert_eq!(
            classify_category_and_origin("Playera Niño Polo", None),
            ("Reventa > Infantil Arriba", OriginType::Resale)
        );
    }

    #[test]
    fn origin_type_round_trip_and_canonical_departments() {
        for origin in [
            OriginType::Manufactured,
            OriginType::Resale,
            OriginType::Service,
        ] {
            assert_eq!(OriginType::parse(origin.as_str()), Some(origin));
        }
        assert_eq!(
            default_origin_for_category("Servicios > Bastillas"),
            OriginType::Service
        );
        assert_eq!(
            default_origin_for_category("Reventa > Cintos"),
            OriginType::Resale
        );
        assert_eq!(
            default_origin_for_category("Caballero > Vaquero"),
            OriginType::Manufactured
        );
        assert_eq!(
            canonicalize_department_name("CAB BOM"),
            Some("Caballero > Bombacho")
        );
        assert_eq!(
            canonicalize_department_name("Servicios > Bastillas"),
            Some("Servicios > Bastillas")
        );
        assert_eq!(canonicalize_department_name("GENERAL"), None);
    }
}
