//! Decisions from the three-shop merchandise review. Match source descriptions
//! before merging stores, so shorthand in one store can be filled by another.
use super::{norm, Record};
use pos_core::Money;

pub(super) enum Decision {
    Keep,
    Drop(&'static str),
    Ordinary,
}

pub(super) fn simplify(name: &str) -> String {
    let mut words = name.split_whitespace().peekable();
    let normalized = norm(name);
    let cargo = normalized.split_whitespace().any(|w| w == "cargo");
    let seasonal = normalized.split_whitespace().any(|w| w == "chamarra");
    let mut result = Vec::new();
    while let Some(w) = words.next() {
        let token = norm(w);
        if token == "wide" && words.peek().is_some_and(|t| norm(t) == "leg") {
            words.next();
            result.push("Pata de Elefante");
        } else if token == "wideleg" || token == "wide leg" {
            result.push("Pata de Elefante");
        } else if cargo && token == "fs" || seasonal && token.starts_with("destr") {
            continue;
        } else {
            result.push(w)
        }
    }
    result.join(" ")
}

fn sized(rows: &[Record]) -> Option<String> {
    let size = |r: &Record| r.size.as_deref().and_then(|s| s.parse::<u8>().ok());
    rows.iter()
        .filter(|r| super::shop(&r.store_code).eq_ignore_ascii_case("blanco"))
        .find_map(size)
        .or_else(|| rows.iter().find_map(size))
        .map(|s| s.to_string())
}

fn set(
    rows: &mut [Record],
    name: &str,
    dept: &str,
    size: Option<&str>,
    color: Option<&str>,
    pesos: Option<i64>,
) -> Decision {
    for r in rows {
        r.name = name.into();
        r.department_name = Some(dept.into());
        r.size = size.map(String::from);
        r.color = color.map(String::from);
        if let Some(price) = pesos {
            r.price_cents = Money::from_cents(price * 100);
        }
    }
    Decision::Keep
}

pub(super) fn pescador(rows: &[Record]) -> bool {
    rows.iter().any(|r| norm(&r.name) == "pescador bleach 25")
}

pub(super) fn discontinued_tier(r: &Record) -> bool {
    let n = norm(&r.name);
    let d = norm(r.department_name.as_deref().unwrap_or(""));
    match r.price_cents.cents() {
        69900 => n
            .split_whitespace()
            .any(|w| matches!(w, "vestido" | "vestidos")),
        59900 => n
            .split_whitespace()
            .any(|w| matches!(w, "palazzo" | "palazo" | "palaso")),
        12900 | 14900 => {
            n.contains("playera")
                && (n.contains("nino") || n.contains("infantil") || d.contains("nino"))
        }
        _ => false,
    }
}

pub(super) fn decide(raw: &[&Record], rows: &mut [Record]) -> Decision {
    use Decision::*;
    let code = raw[0].barcode.as_str();
    let names: Vec<_> = raw.iter().map(|r| norm(&r.name)).collect();
    let has = |text: &str| names.iter().any(|n| n == text);
    let contains = |text: &str| names.iter().any(|n| n.contains(text));
    let size = sized(rows);
    let women = "Dama > Moda";
    let boys = "Niño > Arriba";
    if code == "2704003" || code == "4602293" {
        return Drop("reviewed discontinuation");
    }
    if contains("unicornio") && contains("playera") || contains("saco dama unitalla") {
        return Drop("reviewed clearance");
    }
    if (contains("vestido") && (contains("tallas s m y l") || contains("tallas s m yl")))
        || contains("vestido s m y l")
        || contains("vestido s y l")
        || contains("palazzo short y faldas")
    {
        return Drop("grouped price lookup");
    }
    if names.iter().all(|n| {
        matches!(
            n.as_str(),
            "vestido" | "vestido dama" | "vestido juv" | "vestido varios" | "vestidos"
        ) || n.chars().all(|c| c.is_ascii_digit())
    }) && contains("vestido")
    {
        return Drop("generic price lookup");
    }
    if raw
        .iter()
        .all(|r| matches!(r.price_cents.cents(), 12900 | 14900))
        && raw.iter().any(|r| {
            let label = norm(&format!(
                "{} {}",
                r.name,
                r.department_name.as_deref().unwrap_or("")
            ));
            label.contains("playera") && (label.contains("nino") || label.contains("infantil"))
        })
    {
        return Drop("discontinued boys shirt tier");
    }
    if raw.iter().all(|r| r.price_cents.cents() == 59900)
        && (contains("palazzo") || contains("palazo") || contains("palaso"))
        || raw.iter().all(|r| r.price_cents.cents() == 69900) && contains("vestido")
    {
        return Drop("discontinued price tier");
    }
    if raw.iter().all(|r| discontinued_tier(r)) {
        return Drop("discontinued price tier");
    }
    let mom = raw.iter().zip(&names).any(|(r, n)| {
        let dept = norm(r.department_name.as_deref().unwrap_or(""));
        n.split_whitespace().any(|w| {
            w == "mom"
                || w.starts_with("momst")
                || w.starts_with("momhs")
                || w.starts_with("momblea")
        }) || (n.contains("rigido")
            && n.contains("stone")
            && (n.contains("dama") || dept.contains("dama")))
    });
    if mom {
        let name = size
            .as_ref()
            .map(|s| format!("Mom {s}"))
            .unwrap_or_else(|| "Mom".into());
        return set(
            rows,
            &name,
            "Dama > Cintura / Clásico",
            size.as_deref(),
            None,
            Some(499),
        );
    }
    if has("hs destruccion rigido 38") || has("hand sand destruccion rigido 38") {
        return set(
            rows,
            "Hand Sand Rígido 38",
            "Caballero > Clásico / Vaquero",
            Some("38"),
            None,
            Some(509),
        );
    }
    if pescador(rows) {
        return set(
            rows,
            "Pescador Bleach 25",
            "Dama > Pescador / Short",
            Some("25"),
            Some("bleach"),
            None,
        );
    }
    if has("camisa lino 40") {
        return set(
            rows,
            "Camisa Lino 40",
            "Caballero > Camisa",
            Some("40"),
            None,
            Some(609),
        );
    }
    if has("chamarra forro franela 38") {
        return set(
            rows,
            "Chamarra Forro Franela 38",
            "Caballero > Chamarra",
            Some("38"),
            None,
            Some(1499),
        );
    }
    if has("camisa nino bordada") {
        return set(rows, "Camisa Niño Bordada", boys, None, None, Some(599));
    }
    if has("camisa infantil vaquera lisa") || has("camisa vaquera nino lisa") {
        return set(rows, "Camisa Vaquera Niño", boys, None, None, Some(449));
    }
    if has("wide leg 3") && contains("elefante bleach 3") {
        return set(
            rows,
            "Pata de Elefante Bleach 3",
            women,
            Some("3"),
            Some("bleach"),
            None,
        );
    }
    if has("hs bleach tubo 13") || has("hs bleach tubo 21") {
        let s = if has("hs bleach tubo 13") { "13" } else { "21" };
        return set(
            rows,
            &format!("Hand Sand Bleach Tubo {s}"),
            women,
            Some(s),
            Some("bleach hs"),
            Some(499),
        );
    }
    if has("hs stone cargo fs 9") {
        return set(
            rows,
            "HS Stone Cargo 9",
            women,
            Some("9"),
            Some("stone hs"),
            Some(749),
        );
    }
    if rows.iter().any(|r| norm(&r.name) == "chamarra moda 40") && contains("dest") {
        return set(
            rows,
            "Chamarra Moda 40",
            "Caballero > Chamarra",
            Some("40"),
            None,
            Some(1199),
        );
    }
    Ordinary
}
