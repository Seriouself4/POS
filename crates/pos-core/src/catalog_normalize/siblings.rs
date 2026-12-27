//! Conservative matching for size navigation and price previews. Keep the original
//! token order for style/model words, even when washes and sizes move around.
use super::{map_token, strip_accents_lower, title_case, tokenize_normalized, TokenSlot};
use crate::fabric_color::classify_fabric_color;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Size {
    Numeric(u16),
    Letter(usize),
}

const LETTER_SIZES: [&str; 9] = ["XS", "CH", "S", "M", "L", "G", "XL", "XXL", "XXXL"];

impl Size {
    fn parse(raw: &str) -> Option<Self> {
        let value = raw.trim();
        if value.bytes().all(|b| b.is_ascii_digit()) {
            return value.parse().ok().map(Self::Numeric);
        }
        LETTER_SIZES
            .iter()
            .position(|s| value.eq_ignore_ascii_case(s))
            .map(Self::Letter)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SiblingKey {
    department: String,
    style: Vec<String>,
    stretch: bool,
    pub color: String,
    pub size: Size,
}

impl SiblingKey {
    pub fn matches(&self, other: &Self) -> bool {
        self.department == other.department
            && self.style == other.style
            && self.stretch == other.stretch
            && std::mem::discriminant(&self.size) == std::mem::discriminant(&other.size)
    }
}

/// Display the same size used for matching, without changing the saved product.
pub fn sibling_display_size(name: &str, size: &str) -> Option<String> {
    let parsed = parse_name(name, size)?;
    Some(match parsed.size {
        Size::Numeric(number) => number.to_string(),
        Size::Letter(index) => LETTER_SIZES[index].to_owned(),
    })
}

struct ParsedName {
    style: Vec<String>,
    colors: Vec<String>,
    size: Size,
    hs: bool,
    stretch: bool,
}

fn parse_name(name: &str, size: &str) -> Option<ParsedName> {
    let mut hs = false;
    let mut stretch = false;
    // Protect fractions before the general tokenizer strips punctuation.
    let mut tokens = Vec::new();
    for word in name.split_whitespace() {
        if let Some((a, b)) = word.split_once('/') {
            if a.parse::<u16>().is_ok() && b.parse::<u16>().is_ok() {
                tokens.push(word.to_owned());
                continue;
            }
        }
        tokens.extend(tokenize_normalized(word));
    }
    let mut style = Vec::new();
    let mut colors = Vec::new();
    let mut embedded_size = None;
    let mut rest = tokens.as_slice();
    while let Some((token, tail)) = rest.split_first() {
        rest = tail;
        let next = tail.first().map(String::as_str);
        if next == Some("oz") && token.bytes().all(|b| b.is_ascii_digit()) {
            style.push(format!("{token} Oz"));
            rest = &tail[1..];
        } else if matches!(token.as_str(), "l" | "largo") && next == Some("36") {
            style.push("L36\"".into());
            rest = &tail[1..];
        } else if token == "hand" && next == Some("sand") {
            hs = true;
            rest = &tail[1..];
        } else if token == "camp" && style.last().is_some_and(|s| s == "1/2") {
            style.push("Campana".into());
        } else if token == "camp"
            || matches!(
                style.last().map(String::as_str),
                Some("Modelo" | "Model" | "Mod" | "Cod" | "Codigo")
            )
        {
            style.push(title_case(token));
        } else if token.len() >= 3 && token.bytes().all(|b| b.is_ascii_digit()) {
            // Bare catalog numbers (e.g. Jeans 501) identify models. Preserve
            // them even when the name also contains a separate garment size.
            style.push(token.clone());
        } else if let Some(value) = Size::parse(token) {
            if embedded_size.replace(value).is_some() {
                return None;
            }
        } else if let Some(wash) = wash_token(token) {
            colors.push(wash);
        } else {
            let (slot, mapped) = map_token(token);
            match slot {
                TokenSlot::HandSand => hs = true,
                TokenSlot::Drop => {}
                TokenSlot::Size => return None,
                _ if mapped == "Stretch" => stretch = true,
                _ => style.push(mapped),
            }
        }
    }
    if style.is_empty() {
        return None;
    }
    let size = if size.trim().is_empty() {
        embedded_size?
    } else {
        let parsed = Size::parse(size)?;
        if embedded_size.is_some_and(|s| s != parsed) {
            return None;
        }
        parsed
    };
    Some(ParsedName {
        style,
        colors,
        size,
        hs,
        stretch,
    })
}

fn wash_token(token: &str) -> Option<String> {
    let (slot, mapped) = map_token(token);
    match token {
        "oscuro" | "obscuro" => Some("Dark".into()),
        "deslavado" => Some("Acid Wash".into()),
        "marino" | "olivo" | "aqua" | "turquesa" => Some(title_case(token)),
        _ if slot == TokenSlot::Color => Some(mapped),
        _ => None,
    }
}

pub(crate) fn sibling_key(
    name: &str,
    category: &str,
    size: &str,
    color: &str,
) -> Option<SiblingKey> {
    let department = strip_accents_lower(category.split('>').next()?)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if department.is_empty() {
        return None;
    }

    let parsed = parse_name(name, size)?;
    let fabric = classify_fabric_color(Some(color));
    let hs = parsed.hs || fabric.has_hand_sand;
    let mut stretch = parsed.stretch;
    let mut structured = Vec::new();
    for token in tokenize_normalized(color) {
        match token.as_str() {
            "hs" | "hand" | "sand" if hs => continue,
            "stretch" | "str" | "strch" | "strech" | "stetch" | "stre" => stretch = true,
            _ => structured.push(wash_token(&token).unwrap_or_else(|| title_case(&token))),
        }
    }

    let ParsedName {
        style,
        mut colors,
        size,
        ..
    } = parsed;
    // A legacy "stone" field often omits the name's "Dark" modifier.
    // Reject conflicting evidence instead of guessing which field is correct.
    if colors.is_empty() {
        colors = structured;
    } else if !structured.iter().all(|c| colors.contains(c)) {
        if !colors.iter().all(|c| structured.contains(c)) {
            return None;
        }
        colors = structured;
    }
    if hs {
        colors.insert(0, "HS".into());
    }
    let color = if colors.is_empty() {
        fabric.color_tela
    } else {
        colors.join(" ")
    };
    Some(SiblingKey {
        department,
        style,
        stretch,
        color,
        size,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sibling_style_qualifiers_and_aliases() {
        let key = |name| sibling_key(name, " Cabállero  > Moda", "32", "").unwrap();
        let primary = key("Bleách 32 Bomb");
        assert_eq!(primary, key("Bombacho BLEACH 32"));
        for name in [
            "Bleach Bombacho 12 Oz 32",
            "Bleach Bombacho Stretch 32",
            "Bleach Bombacho X20 32",
            "Bleach Bombacho Modelo 4 32",
            "Bleach 32L36 Bombacho",
        ] {
            assert!(!primary.matches(&key(name)), "{name}");
        }
        assert_eq!(
            key("Bombacho 12Oz Bleach 32"),
            key("Bleach 32 Bombacho 12 Oz")
        );
        assert!(key("Vaquero Negro 32").matches(
            &sibling_key("Black 40 Vaquero", "Caballero > Vaquero", "40", "black").unwrap()
        ));
        assert!(!primary.matches(&sibling_key("Bleach Bombacho", "Dama", "32", "").unwrap()));
        assert!(!primary.matches(
            &sibling_key("Bleach Bombacho", "Caballero", "32", "bleach stretch").unwrap()
        ));
    }

    #[test]
    fn sibling_fraction_and_wash_are_preserved() {
        let key = |name| sibling_key(name, "Dama", "15", "stone").unwrap();
        let half = key("1/2 Camp Dark Stone 15");
        assert_eq!(half.color, "Dark Stone");
        assert_eq!(half, key("Dark Stone 15 1/2 Campana"));
        assert_ne!(half.color, key("1/2 Camp Stone 15").color);
        assert!(!half.matches(&key("Campana Dark Stone 15")));
        assert!(!key("Camp Stone 15").matches(&key("Campana Stone 15")));
    }

    #[test]
    fn sibling_display_size_keeps_legacy_model_codes_out_of_inference() {
        for name in [
            "Jeans 501",
            "Jeans 505",
            "Jeans Modelo 22",
            "Jeans Cod 22",
            "Jeans 12 Oz",
            "Jeans 30 32",
        ] {
            assert!(sibling_display_size(name, "").is_none(), "{name}");
            assert!(sibling_key(name, "Caballero", "", "").is_none(), "{name}");
        }
        let key = |name| sibling_key(name, "Caballero", "", "").unwrap();
        assert!(!key("Jeans 501 32").matches(&key("Jeans 505 34")));
        assert!(key("Jeans 501 32").matches(&key("Jeans 501 34")));
        assert_eq!(
            sibling_display_size("Bleach 31 Bombacho", "").as_deref(),
            Some("31")
        );
        assert_eq!(sibling_display_size("Blusa xl", "").as_deref(), Some("XL"));
        assert_eq!(
            sibling_display_size("Jeans 501", "32").as_deref(),
            Some("32")
        );
    }

    #[test]
    fn sibling_sizes_require_consistent_evidence() {
        for (name, size, color) in [
            ("Bombacho", "", ""),
            ("Bombacho 32", "?", ""),
            ("Bombacho 32", "34", ""),
            ("Bombacho 32 34", "32", ""),
            ("Blusa CH, M, L", "M", ""),
            ("Bleach 32", "32", "bleach"),
            ("Stone Bombacho 32", "32", "bleach"),
        ] {
            assert!(
                sibling_key(name, "Caballero", size, color).is_none(),
                "{name}"
            );
        }
        assert_eq!(
            sibling_key("Bleach Bombacho 0", "Caballero", "", "")
                .unwrap()
                .size,
            Size::Numeric(0)
        );
        assert!(Size::parse("9") < Size::parse("11"));
        let letters = ["CH", "S", "M", "L", "G", "XL"].map(|s| Size::parse(s).unwrap());
        assert!(letters.windows(2).all(|w| w[0] < w[1]));
    }
}
