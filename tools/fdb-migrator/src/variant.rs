//! Conservative, independent extraction of garment attributes. Never rewrite the source name.
use crate::dedup::{is_letter_size, normalize_product_name, StoreProductRecord};
use std::collections::BTreeSet;

fn unique(values: BTreeSet<String>) -> Option<String> {
    (values.len() == 1).then(|| values.into_iter().next().unwrap())
}

fn infer(name: &str) -> (Option<String>, Option<String>) {
    let normalized = normalize_product_name(name);
    let words: Vec<_> = normalized.split_whitespace().collect();
    let trousers = words.iter().any(|w| {
        matches!(
            *w,
            "pantalon"
                | "pants"
                | "jean"
                | "jeans"
                | "mezclilla"
                | "bermuda"
                | "vaquero"
                | "bleach"
                | "stone"
                | "bombacho"
                | "skinny"
                | "cargo"
                | "capri"
        )
    });
    let mut sizes = BTreeSet::new();
    let mut colors = BTreeSet::new();
    let is_length_num = |idx: usize| -> bool {
        let w = words[idx];
        let prev = words.get(idx.wrapping_sub(1)).copied().unwrap_or("");
        w.parse::<u8>().is_ok() && matches!(prev, "l" | "largo")
    };
    let is_length_token = |w: &str| -> bool {
        w.strip_prefix('l')
            .is_some_and(|n| !n.is_empty() && n.len() <= 2 && n.parse::<u8>().is_ok())
    };
    for (i, &word) in words.iter().enumerate() {
        let previous = words.get(i.wrapping_sub(1)).copied().unwrap_or("");
        let next = words.get(i + 1).copied();
        let next_is_length_marker = matches!(next, Some("largo"))
            || next.is_some_and(is_length_token)
            || (next == Some("l") && words.get(i + 2).is_some_and(|w| w.parse::<u8>().is_ok()));
        let marked = matches!(previous, "talla" | "t" | "tamano" | "size");
        let model = matches!(
            previous,
            "modelo" | "mod" | "model" | "no" | "ref" | "codigo" | "largo" | "l"
        );
        let numeric = word.parse::<u8>().ok();
        if !model
            && word
                .strip_prefix('t')
                .is_some_and(|n| n.len() <= 2 && n.parse::<u8>().is_ok())
        {
            sizes.insert(word[1..].to_owned());
        }
        let trailing_waist = trousers
            && (next.is_none()
                || next_is_length_marker
                || matches!(
                    next,
                    Some("bombacho" | "skinny" | "cargo" | "capri" | "bermuda")
                ))
            && matches!(numeric, Some(22..=60))
            && !words[..i]
                .iter()
                .enumerate()
                .any(|(j, w)| w.parse::<u8>().is_ok() && !is_length_num(j));
        if !model
            && !(word == "l" && next.is_some_and(|w| w.parse::<u8>().is_ok()))
            && (marked || next.is_none() || trailing_waist)
            && (is_letter_size(word)
                || (marked && matches!(numeric, Some(0..=99)))
                || trailing_waist)
        {
            sizes.insert(word.to_uppercase());
        }
        let color = match word {
            "black" => "black",
            "kaki" | "kaqui" | "khaky" | "caqui" | "khaki" => "khaki",
            "azul" | "negro" | "negra" | "rojo" | "roja" | "verde" | "blanco" | "blanca"
            | "beige" | "cafe" | "gris" | "rosa" | "amarillo" | "amarilla" | "morado"
            | "morada" | "naranja" | "turquesa" | "vino" | "mostaza" | "camel" | "lila"
            | "guinda" | "hueso" | "coral" => word,
            _ => continue,
        };
        let shade = match next {
            Some("obscuro") => format!("{color} oscuro"),
            Some(
                s @ ("marino" | "claro" | "oscuro" | "militar" | "botella" | "cielo" | "rey"
                | "fuerte" | "pastel" | "palo" | "agua" | "olivo" | "perla" | "rata"),
            ) => format!("{color} {s}"),
            _ => color.to_string(),
        };
        colors.insert(shade);
    }
    (unique(sizes), unique(colors))
}

pub(crate) fn enrich(product: &mut StoreProductRecord) {
    let (size, color) = infer(&product.name);
    if product.size.as_deref().unwrap_or("").trim().is_empty() {
        product.size = size;
    }
    if product.color.as_deref().unwrap_or("").trim().is_empty() {
        product.color = color;
    }
}

#[test]
fn conservative_sizes_and_colors() {
    assert_eq!(
        infer("Pantalón azul marino 32"),
        (Some("32".into()), Some("azul marino".into()))
    );
    assert_eq!(
        infer("Camisa talla XL verde militar"),
        (Some("XL".into()), Some("verde militar".into()))
    );
    assert_eq!(
        infer("Pantalón gris modelo 32"),
        (None, Some("gris".into()))
    );
    assert_eq!(
        infer("Camisa modelo 7853 talla 14"),
        (Some("14".into()), None)
    );
    assert_eq!(infer("Rojo / azul M"), (Some("M".into()), None));
    assert_eq!(infer("Mod. 32"), (None, None));
    assert_eq!(infer(""), (None, None));
    assert_eq!(infer("Pantalon Black 32"), (Some("32".into()), Some("black".into())));
    assert_eq!(infer("Pantalon Kaki Obscuro 34"), (Some("34".into()), Some("khaki oscuro".into())));
    assert_eq!(infer("Pantalon Caqui 34"), (Some("34".into()), Some("khaki".into())));
    assert_eq!(infer("Pantalon Bleach L-36"), (None, None));
    assert_eq!(infer("Pantalon Bleach L 36"), (None, None));
    assert_eq!(infer("Pantalon Bleach L36"), (None, None));
    assert_eq!(infer("L-36 Bleach 36"), (Some("36".into()), None));
    assert_eq!(infer("Pantalon Vaquero 32 L36"), (Some("32".into()), None));
    assert_eq!(infer("Camisa L"), (Some("L".into()), None));
}
