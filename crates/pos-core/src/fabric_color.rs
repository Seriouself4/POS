use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FabricColorClassification {
    pub color_tela: String,
    pub has_hand_sand: bool,
}

pub fn normalize_color(value: &str) -> String {
    value
        .nfd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn classify_fabric_color(raw_color: Option<&str>) -> FabricColorClassification {
    let normalized = normalize_color(raw_color.unwrap_or_default());
    let tokens: Vec<_> = normalized.split_whitespace().collect();
    let contains = |choices: &[&str]| tokens.iter().any(|token| choices.contains(token));
    let has_hand_sand =
        contains(&["hs", "handsand"]) || tokens.windows(2).any(|pair| pair == ["hand", "sand"]);
    let stretch = contains(&["str", "stretch", "strech", "stetch", "strch"]);
    let indigo = normalized.contains("sky blue") || contains(&[
        "skyblue",
        "bleach",
        "blich",
        "blech",
        "blch",
        "bleac",
        "dirthy",
        "dirty",
        "dirthi",
        "derty",
        "suav",
        "suavizado",
        "suavisado",
        "suabisado",
        "suvizado",
        "stone",
        "indigo",
    ]);
    let other = contains(&[
        "khaki", "kaki", "kaqui", "khaky", "caqui", "green", "verde", "rojo", "red", "cafe",
        "marron", "brown", "gris", "gray", "grey", "beige", "vino", "rosa", "amarillo", "naranja",
        "morado", "camel", "arena", "mostaza", "oxido", "militar", "crema", "hueso", "guinda",
        "tinto", "olivo", "coral", "aqua", "turquesa", "lila",
    ]);
    let color_tela = if normalized.is_empty() {
        "Sin color".into()
    } else if contains(&["black", "negro", "negra"]) {
        "Black".into()
    } else if contains(&["white", "blanco", "blanca"]) {
        "White".into()
    } else if indigo && !other {
        if stretch { "Stretch indigo" } else { "Indigo" }.into()
    } else {
        tokens
            .iter()
            .map(|token| {
                let mut chars = token.chars();
                chars.next().unwrap().to_uppercase().collect::<String>() + chars.as_str()
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    FabricColorClassification {
        color_tela,
        has_hand_sand,
    }
}

/// Extracts a reporting wash group label from `raw_color` and/or `product_name`.
pub fn extract_wash_group(raw_color: Option<&str>, product_name: &str) -> String {
    let color_norm = normalize_color(raw_color.unwrap_or_default());
    let name_norm = normalize_color(product_name);
    let color_tokens: Vec<&str> = color_norm.split_whitespace().collect();
    let name_tokens: Vec<&str> = name_norm.split_whitespace().collect();

    let has_hs_in = |tokens: &[&str]| {
        tokens
            .iter()
            .any(|t| matches!(*t, "hs" | "handsand" | "hsstone" | "hsbleach" | "hssuav" | "hssuavizado"))
            || tokens.windows(2).any(|p| p == ["hand", "sand"])
    };
    let has_hs = has_hs_in(&color_tokens) || has_hs_in(&name_tokens);

    let detect = |norm: &str, tokens: &[&str]| -> Option<&'static str> {
        let has = |choices: &[&str]| tokens.iter().any(|t| choices.contains(t));
        if norm.contains("acid wash") || has(&["acid", "deslavado"]) {
            return Some("Acid Wash");
        }
        if norm.contains("dark stone")
            || norm.contains("stone dark")
            || norm.contains("stone obscuro")
            || norm.contains("stone oscuro")
        {
            return Some("Dark Stone");
        }
        if norm.contains("sky blue") || has(&["skyblue"]) {
            return Some("Sky Blue");
        }
        if has(&["dirthy", "dirty", "dirthi", "derty"]) {
            return Some("Dirthy");
        }
        if has(&["bleach", "blich", "blech", "blch", "bleac", "hsbleach"]) {
            return Some(if has_hs { "HS Bleach" } else { "Bleach" });
        }
        if has(&["stone", "ston", "damstone", "hsstone"]) {
            return Some(if has_hs { "HS Stone" } else { "Stone" });
        }
        if has(&[
            "suavizado",
            "suav",
            "suavisado",
            "suabisado",
            "suvizado",
            "siavizado",
            "hssuav",
            "hssuavizado",
        ]) {
            return Some(if has_hs { "HS Suavizado" } else { "Suavizado" });
        }
        if has(&["black", "negro", "negra"]) {
            return Some("Black");
        }
        if has(&["indigo", "azul", "mezclilla"]) {
            return Some("Indigo");
        }
        if has(&[
            "khaki", "kaki", "kaqui", "khaky", "caqui", "beige", "arena", "camel", "crema", "hueso",
        ]) {
            return Some("Khaki / Beige");
        }
        None
    };

    detect(&color_norm, &color_tokens)
        .or_else(|| detect(&name_norm, &name_tokens))
        .unwrap_or("Otro")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_colors() {
        for (input, expected) in [
            ("BLEACH\t\nAZUL", "Indigo"),
            ("dirthi", "Indigo"),
            ("suavisado", "Indigo"),
            ("str bleach hs", "Stretch indigo"),
            ("HS suav str", "Stretch indigo"),
            ("stone_str hand-sand", "Stretch indigo"),
            ("negro", "Black"),
            ("blanca", "White"),
            ("Khaki Suavizado Obscuro", "Khaki Suavizado Obscuro"),
            (" GREEN ", "Green"),
            ("", "Sin color"),
        ] {
            assert_eq!(classify_fabric_color(Some(input)).color_tela, expected);
        }
        assert!(classify_fabric_color(Some("stone_str hand-sand")).has_hand_sand);
    }

    #[test]
    fn wash_group_extraction() {
        assert_eq!(extract_wash_group(Some("Bleach"), "Bleach Vaquero 32"), "Bleach");
        assert_eq!(extract_wash_group(Some("HS Bleach"), "HS Bleach 32"), "HS Bleach");
        assert_eq!(extract_wash_group(None, "Damstone 34"), "Stone");
        assert_eq!(extract_wash_group(Some("Stone"), "HS Stone Vaquero 32"), "HS Stone");
        assert_eq!(extract_wash_group(Some("Dark Stone"), "Vaquero 32"), "Dark Stone");
        assert_eq!(extract_wash_group(None, "Siavizado Vaquero 32"), "Suavizado");
        assert_eq!(
            extract_wash_group(None, "HS Suavizado Vaquero 12 Oz 40"),
            "HS Suavizado"
        );
        assert_eq!(extract_wash_group(Some("dirthi"), "Vaquero 32"), "Dirthy");
        assert_eq!(extract_wash_group(Some("acid wash"), "Vaquero"), "Acid Wash");
        assert_eq!(extract_wash_group(Some("sky blue"), "Vaquero"), "Sky Blue");
        assert_eq!(extract_wash_group(Some("negro"), "Vaquero"), "Black");
        assert_eq!(extract_wash_group(Some("indigo"), "Vaquero"), "Indigo");
        assert_eq!(extract_wash_group(Some("khaki"), "Gabardina"), "Khaki / Beige");
        assert_eq!(extract_wash_group(None, "Chamarra"), "Otro");
    }
}
