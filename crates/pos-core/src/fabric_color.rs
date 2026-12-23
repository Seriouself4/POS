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
}
