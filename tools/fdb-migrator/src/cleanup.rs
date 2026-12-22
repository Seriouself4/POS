//! Opt-in catalog review. Rebuild every proposal from the immutable inspection snapshot.
use crate::{
    dedup::{
        normalize_product_name as norm, CanonicalProduct, DedupOutput, StoreProductRecord as Record,
    },
    loader::PlanSnapshot,
};
mod reviewed;
use anyhow::Result;
use chrono::Months;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) fn spelling(name: &str) -> String {
    name.split_whitespace()
        .map(|w| match w.to_lowercase().as_str() {
            "blich" | "blech" | "blch" | "bleac" => "Bleach",
            "stetch" | "strech" | "strch" | "stretch" => "Stretch",
            "dirthi" | "dirty" | "derty" => "Dirthy",
            "suavisado" | "suabisado" => "Suavizado",
            "skyblue" => "Sky Blue",
            "chamara" => "Chamarra",
            "blak" => "Black",
            "kaki" | "kaqui" | "caqui" => "Khaki",
            "nino" => "Niño",
            "nina" => "Niña",
            "poliester" => "Poliéster",
            "cafe" => "Café",
            "combrero" => "Sombrero",
            _ => w,
        })
        .collect::<Vec<_>>()
        .join(" ")
}
fn category(name: &str, dept: &str) -> Option<String> {
    let d = norm(&spelling(dept.split("(Eliminado").next()?));
    let n = norm(name);
    let words = format!("{n} {d}");
    let has = |list: &str| {
        words
            .split_whitespace()
            .any(|w| list.split_whitespace().any(|x| x == w))
    };
    let top = has(
        "camisa camisas camisola playera playeras sudadera sudaderas blusa blusas chamarra chamarras cham",
    );
    let girl = has("nina ninas");
    let boy = has("nino ninos");
    if girl && boy {
        return None;
    }
    if girl || boy {
        let bottom = has("pantalon pant pants jeans vaq vaquero bermuda short bleach stone");
        return Some(
            match (girl, top || has("vestido vestidos"), bottom) {
                (true, true, _) => "Niña > Arriba y Vestidos",
                (false, true, _) => "Niño > Arriba",
                (true, false, true) => "Niña > Pantalón",
                (false, false, true) => "Niño > Pantalón",
                _ => return None,
            }
            .into(),
        );
    }
    if has("aretes arete collar pulsera cartera cinto cinturon sombrero incienso mochila agua aguas llavero gorra calcetin calcetines accesorios bastillas") {return Some("Accesorios".into())}
    let fashion = has("mom campana elefante elef wide palazzo flare") || words.contains("p e ");
    let female =
        has("dama damas mujer blusa blusas falda faldas vestido vestidos cintura pescador")
            || fashion;
    let male = has("caballero caballeros cab hombre") || (!female && has("bombacho"));
    if male && female && !has("pescador") {
        return None;
    }
    let path = if female && !male {
        if has("blusa blusas") {
            "Blusa"
        } else if has("vestido vestidos falda faldas") {
            "Vestido y Falda"
        } else if has("chamarra chamarras cham") {
            "Chamarra"
        } else if has("pescador short shorts bermuda") {
            "Pescador / Short"
        } else if fashion || has("moda skinny") {
            "Moda"
        } else if has("cintura clasico clasica rigido rigida recto recta bombacho") {
            "Cintura / Clásico"
        } else {
            return None;
        }
    } else {
        if has("camisa camisas camisola") {
            "Camisa"
        } else if has("playera playeras sudadera sudaderas") {
            "Playera"
        } else if has("chamarra chamarras cham") && male {
            "Chamarra"
        } else if has("bermuda pescador") && male {
            "Bermuda"
        } else if has("l36 lgo36") || words.contains("l 36 ") || words.contains("lgo 36 ") {
            "L36"
        } else if has("bombacho") {
            "Bombacho"
        } else if has("poliester") {
            "Poliéster"
        } else if has("moda skinny stretch str") && (male || has("vaquero")) {
            "Moda"
        } else if has("vaquero regular straight")
            || d == "caballero" && !has("juvenil")
            || male && has("clasico recto")
        {
            "Clásico / Vaquero"
        } else {
            return None;
        }
    };
    Some(format!(
        "{} > {path}",
        if female && !male { "Dama" } else { "Caballero" }
    ))
}

fn exclusion(n: &str, price: i64) -> Option<&'static str> {
    let compact = n.replace(' ', "");
    if !compact.is_empty() && compact.chars().all(|c| c.is_ascii_digit()) {
        Some("numeric name")
    } else if compact.starts_with("productocomun")
        || compact.starts_with("diferencia")
        || compact.starts_with("cubreboca")
        || n == "cubre infantil medico"
    {
        Some("excluded product")
    } else if water(n) && price != 1000 {
        Some("water outside $10")
    } else {
        None
    }
}
fn water(n: &str) -> bool {
    matches!(n.split_whitespace().next(), Some("agua" | "aguas"))
}
fn identity(p: &CanonicalProduct) -> String {
    let n = norm(&p.name);
    if n == "aretes" || n == "arete" {
        return format!("aretes {}", p.price_cents.cents());
    }
    if water(&n) {
        return "agua".into();
    }
    if p.size.is_none() {
        return format!("exact|{:?}|{:?}|{n}", p.department_name, p.color);
    }
    let n = n
        .replace("hand sand", "hs")
        .replace("lgo 36", "l36")
        .replace("lgo36", "l36")
        .replace("l 36", "l36");
    let mut words: Vec<_> = n
        .split_whitespace()
        .filter(|w| !matches!(*w, "vaquero" | "pantalon" | "jeans" | "talla" | "caballero"))
        .collect();
    words.sort();
    format!(
        "{:?}|{:?}|{:?}|{}",
        p.department_name,
        p.size,
        p.color,
        words.join(" ")
    )
}

// A size letter is interpreted within its garment family, never from the barcode.
fn numeric_size(raw: &str, dept: &str, name: &str) -> Option<&'static str> {
    let size = raw.to_ascii_uppercase();
    if dept.starts_with("Dama >") && norm(name).contains("bombacho") {
        return match size.as_str() {
            "XS" => Some("3"),
            "S" | "CH" => Some("7"),
            "M" => Some("11"),
            "L" | "G" => Some("15"),
            "XL" | "XG" => Some("19"),
            _ => None,
        };
    }
    if !matches!(
        dept,
        "Caballero > Camisa" | "Caballero > Playera" | "Caballero > Chamarra" | "Dama > Chamarra"
    ) {
        return None;
    }
    match size.as_str() {
        "XS" => Some("34"),
        "S" | "CH" => Some("36"),
        "M" => Some("38"),
        "G" | "L" => Some("40"),
        "XL" | "XG" => Some("42"),
        "2XL" | "XXL" => Some("44"),
        "3XL" => Some("46"),
        _ => None,
    }
}

fn normalize_record(item: &mut Record) {
    let mut source = spelling(&item.name);
    if source.to_lowercase().ends_with("pata g") {
        // "Pata G" is a cut used across multiple waist sizes.
        source.truncate(source.len() - 6);
        source.push_str("Wide Leg");
        if item.size.as_deref() == Some("G") {
            item.size = None;
        }
    }
    if let Some(suffix) = source
        .to_lowercase()
        .strip_prefix("camisola")
        .filter(|s| s.parse::<u8>().is_ok())
    {
        source = format!("Camisola {suffix}");
    }
    let mut tokens = source.split_whitespace().peekable();
    let mut words = Vec::new();
    while let Some(w) = tokens.next() {
        match norm(w).as_str() {
            "l36hs" | "hsl36" => words.extend(["HS", "L 36"]),
            "hs" => words.push("HS"),
            "vaq" => words.push("Vaquero"),
            "l36" | "l 36" | "lgo36" | "largo36" | "lgo 36" | "largo 36" => words.push("L 36"),
            "l" | "lgo" | "largo" if tokens.peek() == Some(&"36") => {
                tokens.next();
                words.push("L 36");
            }
            "cam" if tokens.peek().is_some_and(|t| norm(t) == "cab") => words.push("Camisa"),
            "camcab" => words.extend(["Camisa", "Caballero"]),
            "playeera" => words.push("Playera"),
            "plo" => words.push("Polo"),
            "suavvaqstr" | "suavvaqste" => words.extend(["Suavizado", "Vaquero", "Stretch"]),
            "hsbleach" => words.extend(["HS", "Bleach"]),
            "hsbledes" => words.extend(["HS", "Bleach", "Destrucción"]),
            "dest" => words.push("Destrucción"),
            "strr" | "strrcab" => words.push("Stretch"),
            "chamarra" | "chamarrra" => words.push("Chamarra"),
            "forop" => words.push("Forro"),
            "cab" => words.push("Caballero"),
            "dam" => words.push("Dama"),
            "gab" | "gav" | "gabardina" => words.push("Gabardina"),
            "bom" => words.push("Bombacho"),
            "cham" => words.push("Chamarra"),
            "borr" | "borrr" => words.push("Borrega"),
            "camisola" => words.push("Camisola"),
            "apli" | "aplic" | "aplicacion" => words.push("Aplicación"),
            "stone suav" => words.push("Stone/Suavizado"),
            "suav" | "suavizado" => words.push("Suavizado"),
            "khaki" | "kakhi" => words.push("Khaki"),
            "str" | "strch" | "stretch" => words.push("Stretch"),
            _ => words.push(w),
        }
    }
    let black_stretch = words.iter().any(|w| w.eq_ignore_ascii_case("black"))
        && words
            .iter()
            .any(|w| matches!(norm(w).as_str(), "moda" | "str" | "stretch" | "cvstr"));
    if black_stretch {
        words.retain(|w| !matches!(norm(w).as_str(), "moda" | "str" | "stretch" | "cvstr"));
        let i = words
            .iter()
            .position(|w| w.eq_ignore_ascii_case("black"))
            .unwrap();
        words[i] = "Black";
        words.insert(i + 1, "Str");
    }
    // Keep the inseam next to the waist, after the wash.
    if let Some(i) = words.iter().position(|w| *w == "L 36") {
        if words
            .last()
            .is_some_and(|w| w.trim_start_matches(['t', 'T']).parse::<u8>().is_ok())
        {
            words.remove(i);
            words.insert(words.len() - 1, "L 36");
        }
    }
    item.name = words.join(" ");
    let old = item
        .department_name
        .as_deref()
        .unwrap_or_default()
        .to_owned();
    let mut dept = category(&item.name, &old);
    let n = norm(&item.name);
    if !n.contains("nin") && !norm(&old).contains("nin") && !n.contains("dama") {
        if n.split_whitespace()
            .any(|w| matches!(w, "playera" | "polo"))
            && !n.contains("camisa")
        {
            dept = Some("Caballero > Playera".into());
        }
        if n.split_whitespace()
            .any(|w| matches!(w, "camisola" | "camisa"))
        {
            dept = Some("Caballero > Camisa".into());
        }
        if n.contains("l 36") && !norm(&old).contains("dama") {
            dept = Some("Caballero > L36".into());
        }
    }
    let gab = words.contains(&"Gabardina");
    if gab
        && (dept
            .as_deref()
            .is_some_and(|d| d.starts_with("Caballero >"))
            || norm(&old).contains("gabardina")
                && !norm(&old).contains("dama")
                && !norm(&old).contains("nin"))
    {
        dept = Some("Caballero > Moda".into());
    }
    if black_stretch || words.contains(&"Chaleco") || words.contains(&"HS") {
        if black_stretch && dept.as_deref() == Some("Caballero > Clásico / Vaquero") {
            dept = Some("Caballero > Moda".into());
        }
        if item.size.is_none() && (black_stretch || words.contains(&"Chaleco")) {
            item.size = words
                .last()
                .filter(|w| w.parse::<u8>().is_ok() && **w != "L 36")
                .map(|s| s.to_string());
        }
        if words.contains(&"HS") && item.color.is_some() {
            let c = item.color.as_mut().unwrap();
            if !c.split_whitespace().any(|w| w == "hs") {
                c.push_str(" hs");
            }
        }
    }
    crate::variant::enrich(item);
    if item.size.is_none()
        && dept
            .as_deref()
            .is_some_and(|d| d.starts_with("Caballero >") || d.starts_with("Dama >"))
    {
        if let Some(last) = words
            .last()
            .filter(|w| w.parse::<u8>().is_ok_and(|n| (1..=60).contains(&n)))
        {
            if !words.iter().any(|w| {
                matches!(
                    norm(w).as_str(),
                    "modelo" | "mod" | "codigo" | "ref" | "largo"
                ) || w.parse::<u8>().is_ok() && w != last
            }) {
                item.size = Some(last.to_string());
            }
        }
    }
    if item.size.is_none()
        && item.color.is_some()
        && words.len() > 1
        && !words
            .iter()
            .any(|w| matches!(norm(w).as_str(), "modelo" | "codigo" | "ref" | "mod"))
    {
        if let Some(last) = words
            .last()
            .filter(|w| w.parse::<u8>().is_ok_and(|v| (1..=60).contains(&v)))
        {
            if words[..words.len() - 1]
                .iter()
                .all(|w| w.parse::<u8>().is_err())
            {
                item.size = Some(last.to_string());
            }
        }
    }
    let mut display = Vec::new();
    for w in words {
        if matches!(norm(w).as_str(), "caballero" | "dama" | "joven" | "juvenil") {
            if display
                .last()
                .is_some_and(|v: &String| v.eq_ignore_ascii_case("de"))
            {
                display.pop();
            }
            continue;
        }
        if gab && matches!(norm(w).as_str(), "stretch" | "moda") {
            continue;
        }
        if let Some(v) = w
            .strip_prefix(['T', 't'])
            .filter(|v| v.parse::<u8>().is_ok() && item.size.as_deref() == Some(*v))
        {
            display.push(v.to_string());
        } else {
            display.push(w.to_owned());
        }
    }
    if let Some(size) = item.size.clone() {
        let numeric = numeric_size(&size, dept.as_deref().unwrap_or_default(), &item.name)
            .map(str::to_owned)
            .or_else(|| size.parse::<u8>().ok().map(|v| v.to_string()));
        if let Some(value) = numeric {
            if let Some(w) = display
                .iter_mut()
                .rev()
                .find(|w| w.eq_ignore_ascii_case(&size))
            {
                *w = value.clone();
            }
            item.size = Some(value);
        }
    }
    if !display.is_empty() {
        item.name = reviewed::simplify(&display.join(" "));
    }
    item.department_name = dept;
}

fn description_rank(r: &Record) -> (bool, bool, bool, bool, usize, usize) {
    (
        exclusion(&norm(&r.name), r.price_cents.cents()).is_none(),
        r.is_active,
        r.size.is_some(),
        norm(&r.name).contains("camisola"),
        r.name.split_whitespace().count(),
        r.name.len(),
    )
}

fn color_base(c: &str) -> String {
    c.split_whitespace()
        .filter(|w| !matches!(*w, "hs" | "stretch"))
        .map(|w| match w {
            "negro" | "negra" => "black",
            "blanca" | "blanco" => "white",
            _ => w,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// Compare substantive terms after parsing sizes. A shorter label is sufficient
// evidence only if the expanded description accounts for its terms.
fn compatible_names(rows: &[Record]) -> bool {
    let terms: Vec<BTreeSet<String>> = rows
        .iter()
        .map(|r| {
            let n = norm(&r.name);
            n.split_whitespace()
                .filter_map(|w| {
                    let t = w
                        .strip_prefix('t')
                        .filter(|v| v.parse::<u8>().is_ok())
                        .unwrap_or(w);
                    if Some(t) == r.size.as_deref()
                        || matches!(
                            w,
                            "talla"
                                | "de"
                                | "con"
                                | "tipo"
                                | "t"
                                | "c"
                                | "y"
                                | "hs"
                                | "stretch"
                                | "moda"
                        )
                    {
                        return None;
                    }
                    Some(
                        match w {
                            "negra" | "negro" => "black",
                            "classic" | "clasico" => "recto",
                            "bagi" => "baggy",
                            _ => w,
                        }
                        .to_owned(),
                    )
                })
                .collect()
        })
        .collect();
    terms
        .iter()
        .any(|full| !full.is_empty() && terms.iter().all(|t| t.is_subset(full)))
}

// Use explicit garment words rather than trusting old department labels.
// Unknown descriptions alone are insufficient evidence for deactivation.
fn garment(r: &Record) -> Option<&'static str> {
    let n = norm(&r.name);
    let has = |list: &str| {
        n.split_whitespace()
            .any(|w| list.split_whitespace().any(|t| w == t))
    };
    if has("chaleco chal") {
        Some("vest")
    } else if has("camisa camisola") {
        Some("shirt")
    } else if has("playera polo") {
        Some("tee")
    } else if has("chamarra") {
        Some("jacket")
    } else if has("vestido") {
        Some("dress")
    } else if has("falda") {
        Some("skirt")
    } else if has("bota botas") {
        Some("boot")
    } else if has("overol") {
        Some("overalls")
    } else if has("bermuda pescador") {
        Some("shorts")
    } else if has("sombrero") {
        Some("hat")
    } else if has("arete aretes") {
        Some("earrings")
    } else if has("elefante elef skinny mom palazzo vaquero bombacho pantalon")
        || n.contains("p e ")
        || n == "p e"
        || n.contains("wide leg")
    {
        Some("jeans")
    } else if has("bleach stone khaki suavizado dirthy black")
        && r.department_name.as_deref() == Some("Caballero > Bermuda")
    {
        Some("shorts")
    } else if has("bleach stone khaki suavizado dirthy black")
        && (has("stretch str") || r.size.is_some())
    {
        Some("jeans")
    } else {
        None
    }
}

fn unrelated(rows: &[Record]) -> bool {
    let kinds: BTreeSet<_> = rows.iter().filter_map(garment).collect();
    if kinds.len() < 2 {
        return false;
    }
    // A wash on its own is not proof that a shirt or jacket is a pair of jeans.
    if kinds.contains("jeans") && kinds.len() == 2 {
        return rows
            .iter()
            .filter(|r| garment(r) == Some("jeans"))
            .any(|r| {
                let name = norm(&r.name);
                name.split_whitespace().any(|w| {
                    matches!(
                        w,
                        "elefante" | "pantalon" | "skinny" | "bombacho" | "mom" | "str"
                    )
                }) || name == "p e"
                    || name.contains("wide leg")
            });
    }
    true
}

fn dominant_color(rows: &[Record]) -> Option<String> {
    let mut votes = BTreeMap::new();
    for c in rows.iter().filter_map(|r| r.color.as_deref()) {
        *votes.entry(color_base(c)).or_insert(0usize) += 1;
    }
    votes
        .into_iter()
        .find(|(_, count)| *count > rows.len() / 2)
        .map(|(c, _)| c)
}

fn prefer_blanco_size(rows: &mut [Record]) {
    let Some(value) = rows
        .iter()
        .find(|r| shop(&r.store_code).eq_ignore_ascii_case("blanco"))
        .and_then(|r| r.size.clone())
    else {
        return;
    };
    for r in rows {
        let Some(old) = r.size.as_deref() else {
            continue;
        };
        if old == value {
            continue;
        }
        let mut words: Vec<_> = r.name.split_whitespace().collect();
        let Some(i) = (0..words.len())
            .rev()
            .find(|&i| words[i].eq_ignore_ascii_case(old) && (i == 0 || words[i - 1] != "L"))
        else {
            continue;
        };
        words[i] = &value;
        r.name = words.join(" ");
        r.size = Some(value.clone());
    }
}

// Table labels frequently differ even when all shops describe the same garment.
fn reconcile_variants(rows: &[Record], p: &mut CanonicalProduct) -> bool {
    let majority = dominant_color(rows);
    let best = rows
        .iter()
        .max_by_key(|r| {
            (
                majority.is_some() && r.color.as_deref().map(color_base) == majority,
                description_rank(r),
            )
        })
        .unwrap();
    p.name = best.name.clone();
    p.size = best.size.clone();
    let sizes: BTreeSet<_> = rows.iter().filter_map(|r| r.size.as_deref()).collect();
    let colors: BTreeSet<_> = rows
        .iter()
        .filter_map(|r| r.color.as_deref())
        .map(color_base)
        .collect();
    let names: BTreeSet<_> = rows.iter().map(|r| norm(&r.name)).collect();
    let mut paths: BTreeSet<_> = rows
        .iter()
        .filter_map(|r| r.department_name.as_deref())
        .collect();
    let shared_garment =
        garment(&rows[0]).is_some() && rows.iter().all(|r| garment(r) == garment(&rows[0]));
    let compatible = compatible_names(rows)
        || names
            .iter()
            .all(|n| n.contains("wide leg") || n.contains("p e ") || n.ends_with("p e"));
    if paths.len() > 1 && compatible {
        paths.remove("Accesorios");
    }
    let category_majority = rows
        .iter()
        .filter_map(|r| r.department_name.as_deref())
        .find(|d| {
            rows.iter()
                .filter(|r| r.department_name.as_deref() == Some(*d))
                .count()
                > rows.len() / 2
        });
    let mut category_disagreement = paths.len() > 1;
    if paths.len() > 1 && paths.iter().all(|d| d.starts_with("Caballero >")) {
        paths.remove("Caballero > Clásico / Vaquero");
        if paths.contains("Caballero > L36") {
            paths.remove("Caballero > Moda");
        }
        category_disagreement = paths.len() > 1;
    }
    // A matching majority on both wash and category can repair a stale legacy
    // department. Preserve genuine child/adult and distinct cut conflicts.
    if let (Some(path), Some(color)) = (category_majority, majority.as_ref()) {
        let aligned = rows
            .iter()
            .filter(|r| {
                r.department_name.as_deref() == Some(path)
                    && r.color.as_deref().is_some_and(|c| color_base(c) == *color)
            })
            .count();
        let child = paths.iter().any(|d| d.starts_with("Ni"));
        let incompatible_cut =
            paths.contains("Caballero > L36") && paths.contains("Caballero > Bombacho");
        let same_cut = rows.iter().all(|r| norm(&r.name).contains("bombacho"));
        let consistent_size = sizes.len() == 1 && rows.iter().all(|r| r.size.is_some());
        if (aligned > rows.len() / 2 || same_cut)
            && !child
            && !incompatible_cut
            && (shared_garment
                || rows.iter().any(|r| r.size.is_none())
                || same_cut
                || (consistent_size && rows.iter().any(|r| r.color.is_none())))
        {
            category_disagreement = false;
        }
    }
    if category_disagreement
        && (compatible
            || (shared_garment
                && matches!(
                    garment(best),
                    Some("vest" | "tee" | "shirt" | "jacket" | "dress")
                )
                && paths.iter().all(|p| !p.starts_with("Ni"))))
    {
        category_disagreement = false;
    }
    if paths.len() == 1 {
        p.department_name = paths.first().map(|d| d.to_string());
    } else {
        let mut votes = BTreeMap::new();
        for d in rows.iter().filter_map(|r| r.department_name.as_ref()) {
            *votes.entry(d).or_insert(0usize) += 1;
        }
        p.department_name = votes
            .into_iter()
            .find(|(_, n)| *n > rows.len() / 2)
            .map(|(d, _)| d.clone())
            .or_else(|| best.department_name.clone());
    }
    if compatible
        && paths.len() > 1
        && best.department_name.is_some()
        && rows.iter().any(|r| r.size.is_none())
        && best.size.is_some()
    {
        p.department_name = best.department_name.clone();
    }
    if shared_garment
        && garment(best) == Some("vest")
        && best
            .department_name
            .as_deref()
            .is_some_and(|d| d.ends_with("Chamarra"))
    {
        p.department_name = best.department_name.clone();
    }
    if p.size.is_none() && sizes.len() == 1 {
        let size = sizes.first().unwrap().to_string();
        p.name.push_str(&format!(" {size}"));
        p.size = Some(size);
    }
    p.color = best
        .color
        .clone()
        .or_else(|| rows.iter().find_map(|r| r.color.clone()));
    if let Some(c) = p.color.as_mut() {
        for modifier in ["stretch", "hs"] {
            if rows
                .iter()
                .filter_map(|r| r.color.as_deref())
                .any(|s| s.split_whitespace().any(|w| w == modifier))
                && !c.split_whitespace().any(|w| w == modifier)
            {
                c.push(' ');
                c.push_str(modifier);
            }
        }
        *c = c.replace(" hs stretch", " stretch hs");
    }
    let price_variants = names
        .iter()
        .any(|n| matches!(n.as_str(), "arete" | "aretes"))
        && rows
            .iter()
            .map(|r| r.price_cents.cents())
            .collect::<BTreeSet<_>>()
            .len()
            > 1;
    price_variants
        || sizes.len() > 1
        || (colors.len() > 1 && majority.is_none())
        || (names.len() > 1 && category_disagreement)
}

// A generic price lookup may share a code with a much more specific garment.
// Count distinct codes, not shops or tickets. Never let a one-off typo win.
fn generic_label(r: &Record) -> bool {
    matches!(
        norm(&r.name).as_str(),
        "vestido"
            | "falda"
            | "pantalon"
            | "camisa"
            | "chamarra"
            | "playera"
            | "blusa"
            | "chaleco"
            | "saco"
            | "bermuda"
            | "short"
            | "overol"
            | "sombrero"
            | "gorra"
    )
}
fn specific_label(rows: &[Record], counts: &BTreeMap<String, usize>) -> Option<String> {
    let generic = rows
        .iter()
        .filter(|r| generic_label(r))
        .map(|r| counts[&norm(&r.name)])
        .min()?;
    let mut candidates = BTreeSet::new();
    for r in rows.iter().filter(|r| !generic_label(r)) {
        let key = norm(&r.name);
        if !r.is_active
            || key.split_whitespace().count() < 2
            || (r.size.is_none() && r.color.is_none())
            || counts[&key] >= generic
        {
            return None;
        }
        candidates.insert(key);
    }
    if candidates.len() != 1 {
        return None;
    }
    let key = candidates.pop_first()?;
    let confirmed = rows.iter().filter(|r| norm(&r.name) == key).count() > 1;
    (confirmed
        || rows
            .iter()
            .any(|r| norm(&r.name) == key && r.size.is_some() && r.color.is_some()))
    .then_some(key)
}

pub(crate) fn lookup_reference(code: &str, store: &str) -> String {
    format!("{code}-ref-{store}")
}

pub(crate) fn expired_layaway(
    last: Option<chrono::DateTime<chrono::Utc>>,
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    // The anniversary itself is retained, as are accounts without a dated ticket.
    let cutoff = now
        .date_naive()
        .checked_sub_months(Months::new(12))
        .unwrap();
    last.is_some_and(|date| date.date_naive() < cutoff)
}

// Windows bundle IDs are stable even though the source stores use human names.
fn shop(code: &str) -> &str {
    match code {
        "master" => "blanco",
        "store2" => "gomez",
        "store3" => "carranza",
        _ => code,
    }
}

// Reviewed source identities, independent of stock, price, order and generated target IDs.
// A reused barcode or an unreviewed member of the group must not inherit a removal.
fn v5_removal(group: &[&Record]) -> bool {
    use uuid::Uuid;
    static IDS: std::sync::OnceLock<BTreeSet<&str>> = std::sync::OnceLock::new();
    let ids = IDS.get_or_init(|| include_str!("cleanup/v5.txt").lines().collect());
    !group.is_empty()
        && group.iter().all(|r| {
            let key = [
                shop(&r.store_code),
                &r.barcode,
                &r.name,
                r.department_name.as_deref().unwrap_or(""),
            ]
            .join("\0");
            ids.contains(
                Uuid::new_v5(&Uuid::NAMESPACE_URL, key.as_bytes())
                    .to_string()
                    .as_str(),
            )
        })
}

pub fn propose(snapshot: &PlanSnapshot) -> Result<(DedupOutput, Vec<u8>)> {
    let cutoff = snapshot
        .generated_at
        .checked_sub_months(Months::new(60))
        .unwrap();
    let protected: BTreeSet<_> = snapshot
        .stores
        .iter()
        .flat_map(|s| &s.layaway_accounts)
        .filter(|a| {
            a.authoritative_balance_raw > 0.
                && !expired_layaway(
                    a.open_credit_tickets.iter().map(|t| t.sold_at).max(),
                    snapshot.generated_at,
                )
        })
        .flat_map(|a| &a.open_credit_tickets)
        .flat_map(|t| &t.items)
        .map(|i| i.barcode.as_str())
        .collect();
    let mut groups: BTreeMap<&str, Vec<&Record>> = BTreeMap::new();
    for s in &snapshot.stores {
        for r in &s.products {
            groups.entry(&r.barcode).or_default().push(r);
        }
    }
    let mut counts = BTreeMap::new();
    let mut prepared = BTreeMap::new();
    for (&code, group) in &groups {
        let mut records = Vec::new();
        let mut labels = BTreeSet::new();
        for &r in group {
            let mut item = r.clone();
            normalize_record(&mut item);
            labels.insert(norm(&item.name));
            records.push(item);
        }
        for label in labels {
            *counts.entry(label).or_insert(0usize) += 1;
        }
        prepared.insert(code, records);
    }
    let mut products = BTreeMap::new();
    let mut splits = BTreeMap::new();
    let mut reasons = BTreeMap::new();
    let mut identities: BTreeMap<String, Vec<_>> = BTreeMap::new();
    for (&code, group) in &groups {
        let mut records = prepared.remove(code).unwrap();
        let exclude_carranza = reviewed::pescador(&records);
        let decision = reviewed::decide(group, &mut records);
        let confirmed = matches!(decision, reviewed::Decision::Keep);
        let mut retained = Vec::new();
        let exclude = |source: &Record| {
            (exclude_carranza && shop(&source.store_code).eq_ignore_ascii_case("carranza"))
                || reviewed::discontinued_tier(source)
        };
        // A price tier can be obsolete at just one store. Its historical stock
        // must not be moved onto a different item that shares its code.
        if !matches!(decision, reviewed::Decision::Drop(_))
            && !protected.contains(code)
            && group.iter().any(|source| exclude(source))
            && group.iter().any(|source| !exclude(source))
        {
            let mut keep = Vec::new();
            for (&source, record) in group.iter().zip(records) {
                if exclude(source) {
                    let id = lookup_reference(code, &source.store_code);
                    anyhow::ensure!(
                        !groups.contains_key(id.as_str()),
                        "reference collides with {id}"
                    );
                    let mut archived =
                        crate::dedup::combined(&id, &[source], source, snapshot.generated_at);
                    archived.is_active = false;
                    splits.insert((code, source.store_code.as_str()), archived);
                } else {
                    retained.push(source);
                    keep.push(record);
                }
            }
            records = keep;
        }
        let group = if retained.is_empty() {
            group
        } else {
            &retained
        };
        if let reviewed::Decision::Drop(reason) = decision {
            let winner = records.iter().max_by_key(|r| r.last_sold_at).unwrap();
            let mut p = crate::dedup::combined(code, group, winner, snapshot.generated_at);
            if protected.contains(code) {
                reasons.insert(code, "review protected discontinuation");
            } else {
                p.is_active = false;
                reasons.insert(code, reason);
            }
            products.insert(code, p);
            continue;
        }
        let distinct = unrelated(&records);
        if distinct && !matches!(code, "+" | "1") {
            if let Some(label) = specific_label(&records, &counts) {
                let mut sources = Vec::new();
                for (record, source) in records.iter().zip(group) {
                    if norm(&record.name) == label {
                        sources.push(*source);
                        continue;
                    }
                    let id = lookup_reference(code, &record.store_code);
                    anyhow::ensure!(
                        !groups.contains_key(id.as_str()),
                        "reference collides with {id}"
                    );
                    let mut part =
                        crate::dedup::combined(&id, &[*source], record, snapshot.generated_at);
                    // Preserve open layaways and their inventory independently of the scan code.
                    if !protected.contains(code) {
                        part.is_active = false;
                    }
                    splits.insert((code, source.store_code.as_str()), part);
                }
                let best = records
                    .iter()
                    .filter(|r| norm(&r.name) == label)
                    .max_by_key(|r| (r.price_cents.cents(), r.last_sold_at))
                    .unwrap();
                products.insert(
                    code,
                    crate::dedup::combined(code, &sources, best, snapshot.generated_at),
                );
                reasons.insert(code, "prefer specific description");
                continue;
            }
        }
        let mut normalized = records.clone();
        if !distinct {
            prefer_blanco_size(&mut normalized);
        }
        let winner = records
            .iter()
            .max_by_key(|p| {
                (
                    p.is_active,
                    p.last_sold_at,
                    p.price_cents.cents(),
                    std::cmp::Reverse(p.store_rank),
                )
            })
            .unwrap();
        let mut p = crate::dedup::combined(code, group, winner, snapshot.generated_at);
        let placeholder = matches!(code.trim(), "+" | "1");
        let conflict = !placeholder && (distinct || reconcile_variants(&normalized, &mut p));
        if !conflict
            && !placeholder
            && records.len() > 1
            && (compatible_names(&normalized)
                || normalized
                    .iter()
                    .all(|r| garment(r).is_some() && garment(r) == garment(&normalized[0])))
        {
            if let Some(priciest) = records
                .iter()
                .filter(|r| r.is_active)
                .max_by_key(|r| r.price_cents.cents())
            {
                p.price_cents = priciest.price_cents;
                p.winner_store_code = priciest.store_code.clone();
                p.price_updated_at = priciest
                    .last_sold_at
                    .or(priciest.last_history_at)
                    .or(priciest.checked_at)
                    .unwrap_or(snapshot.generated_at);
            }
        }
        let n = norm(&p.name);
        let last = group
            .iter()
            .filter_map(|r| r.last_sold_at.max(r.last_history_at))
            .max();
        // Keep per-shop identities when one code describes incompatible variants.
        let stale = !confirmed
            && last.is_some_and(|t| t < cutoff)
            && group
                .iter()
                .all(|r| r.last_sold_at.or(r.last_history_at).is_some());
        if conflict && group.len() > 1 {
            let earrings = records
                .iter()
                .all(|r| matches!(norm(&r.name).as_str(), "arete" | "aretes"));
            reasons.insert(
                code,
                if earrings {
                    "keep separate earring prices"
                } else {
                    "review conflicting variants"
                },
            );
            for (r, record) in group.iter().zip(&records) {
                let id = if record.store_code == winner.store_code {
                    code.to_owned()
                } else {
                    format!("{code}-{}", record.store_code)
                };
                anyhow::ensure!(
                    id == code || !groups.contains_key(id.as_str()),
                    "conflict suffix collides with {id}"
                );
                let mut part = crate::dedup::combined(&id, &[*r], record, snapshot.generated_at);
                if !protected.contains(code)
                    && (stale || exclusion(&norm(&part.name), part.price_cents.cents()).is_some())
                {
                    part.is_active = false;
                }
                if id == code {
                    products.insert(code, part);
                } else {
                    splits.insert((code, r.store_code.as_str()), part);
                }
            }
            continue;
        }
        let reason = if protected.contains(code) {
            "protected layaway"
        } else if placeholder {
            p.is_active = false;
            "placeholder barcode"
        } else if !p.is_active {
            "already inactive"
        } else if let Some(reason) = exclusion(&n, p.price_cents.cents()) {
            p.is_active = false;
            reason
        } else if stale {
            p.is_active = false;
            "inactive 5 years"
        } else if conflict {
            "review conflicting variants"
        } else if p.department_name.is_none() {
            "review category"
        } else if last.is_none() {
            "review unknown activity"
        } else {
            "keep"
        };
        reasons.insert(code, reason);
        if p.is_active
            && !protected.contains(code)
            && !conflict
            && p.department_name.is_some()
            && (p.size.is_some()
                || n.split_whitespace().count() > 1
                || matches!(n.as_str(), "aretes" | "arete")
                || water(&n))
        {
            identities.entry(identity(&p)).or_default().push(code);
        }
        products.insert(code, p);
    }
    // Keep historical references (including protected layaways) and stock intact.
    // Remove approved codes from the merge pool before selecting a live winner.
    let removed: BTreeSet<_> = groups
        .iter()
        .filter_map(|(&code, rows)| v5_removal(rows).then_some(code))
        .collect();
    for &code in &removed {
        reasons.insert(code, "v5 deactivation");
        products
            .get_mut(code)
            .expect("one product per source code")
            .is_active = false;
    }
    for ((code, _), part) in &mut splits {
        if removed.contains(code) {
            part.is_active = false;
        }
    }
    let mut target = BTreeMap::new();
    for codes in identities.values_mut() {
        codes.retain(|code| !removed.contains(code));
        if codes.is_empty() {
            continue;
        }
        let winner = *codes
            .iter()
            .max_by_key(|&&c| {
                (
                    groups[c].iter().filter_map(|r| r.last_sold_at).max(),
                    products[c].price_cents.cents(),
                    c.len(),
                    c,
                )
            })
            .unwrap();
        for &c in codes.iter() {
            if c != winner {
                let other = products.remove(c).unwrap();
                let p = products.get_mut(winner).unwrap();
                if other.price_cents.cents() > p.price_cents.cents() {
                    p.price_cents = other.price_cents;
                    p.price_updated_at = other.price_updated_at;
                    p.winner_store_code = other.winner_store_code.clone();
                }
                p.sources.extend(other.sources.clone());
                p.merged_barcodes.extend(other.sources);
                for (store, q) in other.stock_by_store {
                    *p.stock_by_store.entry(store).or_default() += q;
                }
                target.insert(c, winner);
                reasons.insert(c, "merge");
            }
        }
    }
    let mut writer = csv::Writer::from_writer(Vec::new());
    writer.write_record([
        "store",
        "barcode",
        "name",
        "department",
        "active",
        "price_cents",
        "stock",
        "positive_stock",
        "last_sale",
        "last_inventory",
        "decision",
        "target",
        "target_name",
        "category",
        "size",
        "color",
        "target_price_cents",
        "target_active",
        "target_store_stock",
        "protected_layaway",
        "inactive_five_years",
    ])?;
    for (c, group) in groups {
        let p = &products[target.get(c).copied().unwrap_or(c)];
        let inactive = group.iter().all(|r| {
            r.last_sold_at
                .max(r.last_history_at)
                .is_some_and(|t| t < cutoff)
        });
        for r in group {
            let p = splits.get(&(c, r.store_code.as_str())).unwrap_or(p);
            writer.serialize((
                (
                    &r.store_code,
                    c,
                    &r.name,
                    &r.department_name,
                    r.is_active,
                    r.price_cents.cents(),
                    r.stock_qty,
                    r.stock_qty > Some(0),
                    r.last_sold_at,
                    r.last_history_at,
                ),
                (
                    if !p.is_active && p.barcode == lookup_reference(c, &r.store_code) {
                        "reviewed store exclusion"
                    } else {
                        reasons[c]
                    },
                    &p.barcode,
                    &p.name,
                    &p.department_name,
                    &p.size,
                    &p.color,
                    p.price_cents.cents(),
                    p.is_active,
                    p.stock_by_store.get(&r.store_code),
                    protected.contains(c),
                    inactive,
                ),
            ))?;
        }
    }
    Ok((
        DedupOutput {
            canonical_products: products.into_values().chain(splits.into_values()).collect(),
            merge_manifest_rows: vec![],
            exact_barcode_overlap_count: 0,
            fuzzy_name_candidate_count: 0,
        },
        writer.into_inner()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn classification_and_exclusions() {
        for (name, dept, expected) in [
            (
                "Vaquero Blich 36",
                "CABALLERO",
                "Caballero > Clásico / Vaquero",
            ),
            ("HS Stone P/E 11", "Dama", "Dama > Moda"),
            (
                "Dirthy 9",
                "dama stetch cintura",
                "Dama > Cintura / Clásico",
            ),
            ("Sudadera", "caballero", "Caballero > Playera"),
            ("Vestido", "niña", "Niña > Arriba y Vestidos"),
            ("Camisa niño", "juvenil camisa", "Niño > Arriba"),
        ] {
            assert_eq!(category(&spelling(name), dept).as_deref(), Some(expected));
        }
        assert_eq!(category("DKCH", "general"), None);
        for name in [
            "12345",
            "Cubre Bocas Azul",
            "Producto Común M",
            "Diferencias",
            "Agua Purificada",
        ] {
            assert!(exclusion(&norm(name), 900).is_some());
        }
        assert_eq!(exclusion("agua purificada", 1000), None);
    }
}

#[cfg(test)]
mod naming_tests {
    use super::*;
    fn product(name: &str, department: &str) -> Record {
        serde_json::from_value(
            serde_json::json!({"store_code":"test","store_rank":0,"barcode":"A",
  "name":name,"department_name":department,"cost_cents":0,"price_cents":100,"wholesale_cents":0,
  "tracks_inventory":true,"min_stock":0,"is_active":true}),
        )
        .unwrap()
    }
    #[test]
    fn reviewed_group_survives_windows_aliases_but_not_barcode_reuse() {
        let mut row = product("Bleach 36", "CABALLERO BERMUDA");
        row.barcode = "4582090".into();
        for shop in ["gomez", "store2", "carranza", "store3"] {
            row.store_code = shop.into();
            assert!(v5_removal(&[&row]));
        }
        let mut changed = row.clone();
        changed.name = "New merchandise".into();
        assert!(!v5_removal(&[&row, &changed]));
        row.store_code = "master".into();
        assert!(!v5_removal(&[&row]));
        assert_eq!(
            include_str!("cleanup/v5.txt")
                .lines()
                .collect::<BTreeSet<_>>()
                .len(),
            105
        );
    }

    #[test]
    fn clean_names() {
        for (name, dept, expected, size) in [
            ("Kaki Largo 36 T34", "Caballero", "Khaki L 36 34", "34"),
            (
                "Negro Gab Stretch Moda 32",
                "Caballero",
                "Negro Gabardina 32",
                "32",
            ),
            (
                "Camisola Cab Franela XL",
                "Caballero Camisa",
                "Camisola Franela 42",
                "42",
            ),
            ("HS Suav Joven 28", "Caballero", "HS Suavizado 28", "28"),
            (
                "Stone Bombacho Dam M",
                "Dama Moda",
                "Stone Bombacho 11",
                "11",
            ),
            ("Camisola38", "Caballero", "Camisola 38", "38"),
        ] {
            let mut r = product(name, dept);
            normalize_record(&mut r);
            assert_eq!(r.name, expected);
            assert_eq!(r.size.as_deref(), Some(size), "{name}");
        }
    }
    #[test]
    fn clearer_size_wins_without_collapsing_contradictions() {
        for (name, conflict) in [
            ("Camisola", false),
            ("Camisola L", false),
            ("Camisola 38", true),
        ] {
            let mut rows = [
                product(name, "Accesorios"),
                product("Camisola Franela 40", "Caballero camisa"),
            ];
            for r in &mut rows {
                normalize_record(r);
            }
            let mut p = crate::dedup::combined("A", &[&rows[0]], &rows[0], chrono::Utc::now());
            assert_eq!(reconcile_variants(&rows, &mut p), conflict);
            assert_eq!(p.name, "Camisola Franela 40");
        }
    }
    #[test]
    fn size_from_blanco_and_majority_wash() {
        let mut rows = [
            product("HS Suav L 36 31", "Lgo. 36"),
            product("L36hs Suav 31", "caballero"),
            product("HS Stone L 36 32", "Caballero vaquero"),
        ];
        rows[1].store_code = "Blanco".into();
        for r in &mut rows {
            normalize_record(r);
        }
        prefer_blanco_size(&mut rows);
        let mut p = crate::dedup::combined("A", &[&rows[0]], &rows[0], chrono::Utc::now());
        assert!(!reconcile_variants(&rows, &mut p));
        assert_eq!(p.name, "HS Suavizado L 36 31");
        assert_eq!(p.size.as_deref(), Some("31"));
        assert_eq!(p.color.as_deref(), Some("suav hs"));
    }

    #[test]
    fn distinguish_unrelated_products_before_size_override() {
        let mut rows = [
            product("Black Moda 40", "caballero"),
            product("Vestido", "Dama"),
        ];
        for r in &mut rows {
            normalize_record(r);
        }
        assert_eq!(rows[0].name, "Black Str 40");
        assert!(unrelated(&rows));
        let mut rows = [
            product("Chaleco /F", "Chamarra Dama"),
            product("Chaleco Sin Forro 42", "Caballero Chamarra"),
        ];
        for r in &mut rows {
            normalize_record(r);
        }
        assert!(!unrelated(&rows));
    }
    #[test]
    fn generic_lookup_needs_a_rarer_specific_label() {
        let mut rows = [
            product("Vestido", "Dama"),
            product("Black Moda 40", "Caballero"),
        ];
        for r in &mut rows {
            normalize_record(r);
        }
        let mut counts =
            BTreeMap::from([("vestido".to_owned(), 12), ("black str 40".to_owned(), 3)]);
        assert_eq!(
            specific_label(&rows, &counts).as_deref(),
            Some("black str 40")
        );
        counts.insert("vestido".into(), 3);
        assert_eq!(specific_label(&rows, &counts), None);
    }
    #[test]
    fn only_remove_dated_layaways_past_anniversary() {
        use chrono::{TimeZone, Utc};
        let now = Utc.with_ymd_and_hms(2024, 3, 1, 12, 0, 0).unwrap();
        assert!(!expired_layaway(None, now));
        assert!(!expired_layaway(
            Some(Utc.with_ymd_and_hms(2023, 3, 1, 0, 0, 0).unwrap()),
            now
        ));
        assert!(expired_layaway(
            Some(Utc.with_ymd_and_hms(2023, 2, 28, 23, 59, 59).unwrap()),
            now
        ));
    }
    #[test]
    fn mom_combines_shops_and_resets_wash_and_price() {
        let mut raw = [
            product("Mom Jean", "Dama"),
            product("HS Bleach Dest 15", "Dama Moda"),
        ];
        raw[0].store_code = "blanco".into();
        raw[1].store_code = "carranza".into();
        let mut rows = raw.clone();
        for r in &mut rows {
            normalize_record(r);
        }
        assert!(matches!(
            reviewed::decide(&[&raw[0], &raw[1]], &mut rows),
            reviewed::Decision::Keep
        ));
        for r in rows {
            assert_eq!(r.name, "Mom 15");
            assert_eq!(r.color, None);
            assert_eq!(r.price_cents.cents(), 49900);
        }
    }

    #[test]
    fn reviewed_terminology_and_clearance() {
        assert_eq!(
            reviewed::simplify("Black Wide Leg 3"),
            "Black Pata de Elefante 3"
        );
        assert_eq!(
            reviewed::simplify("HS Stone Cargo FS 9"),
            "HS Stone Cargo 9"
        );
        assert_eq!(
            reviewed::simplify("Chamarra Moda Destrucción 40"),
            "Chamarra Moda 40"
        );
        let mut r = product("Playera Niño 16", "Niño");
        r.price_cents = pos_core::Money::from_cents(14900);
        assert!(reviewed::discontinued_tier(&r));
        r.price_cents = pos_core::Money::from_cents(29900);
        assert!(!reviewed::discontinued_tier(&r));
    }
}

/// Only a full, current review may request a catalog-only deactivation. Require
/// every source of the target to agree, including cross-store splits and aliases.
pub(crate) fn approved(snapshot: &PlanSnapshot, approval: &[u8]) -> Result<DedupOutput> {
    let (mut plan, review) = propose(snapshot)?;
    if approval == review {
        return Ok(plan);
    }
    let targets = approved_removals(&review, approval)?;
    for p in &mut plan.canonical_products {
        if targets.contains(&p.barcode) {
            p.is_active = false;
        }
    }
    Ok(plan)
}

fn approved_removals(review: &[u8], approval: &[u8]) -> Result<BTreeSet<String>> {
    let mut original = csv::Reader::from_reader(review);
    let mut edited = csv::Reader::from_reader(approval);
    let headers = original.headers()?.clone();
    anyhow::ensure!(
        edited.headers()? == &headers,
        "cleanup approval does not match current inspection"
    );
    let index = |key: &str| {
        headers
            .iter()
            .position(|h| h == key)
            .expect("internal review column")
    };
    let decision = index("decision");
    let active = index("target_active");
    let target = index("target");
    let code = index("barcode");
    let mut by_target = BTreeMap::new();
    let mut by_code = BTreeMap::new();
    let mut edits = edited.records();
    for row in original.records() {
        let row = row?;
        let change = edits
            .next()
            .ok_or_else(|| anyhow::anyhow!("incomplete cleanup approval"))??;
        let remove = &change[decision] == "DEACTIVATE";
        if remove {
            anyhow::ensure!(
                &row[active] == "true"
                    && &change[active] == "false"
                    && row
                        .iter()
                        .zip(change.iter())
                        .enumerate()
                        .all(|(i, (a, b))| i == decision || i == active || a == b),
                "invalid cleanup deactivation for {}",
                &row[code]
            );
        } else {
            anyhow::ensure!(
                row == change,
                "cleanup approval does not match current inspection"
            );
        }
        if &row[active] == "true" {
            for (map, key) in [(&mut by_target, target), (&mut by_code, code)] {
                let prior = map.entry(row[key].to_owned()).or_insert(remove);
                anyhow::ensure!(*prior == remove, "partial deactivation for {}", &row[key]);
            }
        }
    }
    anyhow::ensure!(edits.next().is_none(), "unexpected extra cleanup approvals");
    Ok(by_target
        .into_iter()
        .filter_map(|(k, v)| v.then_some(k))
        .collect())
}

#[test]
fn approval_only_changes_complete_active_targets() {
    let original = b"barcode,target,decision,target_active\na,a,keep,true\nb,a,merge,true\n";
    let approved =
        b"barcode,target,decision,target_active\na,a,DEACTIVATE,false\nb,a,DEACTIVATE,false\n";
    assert_eq!(
        approved_removals(original, approved).unwrap(),
        BTreeSet::from(["a".to_owned()])
    );
    for invalid in [
        "a,a,DEACTIVATE,false\nb,a,merge,true",
        "a,a,keep,false\nb,a,merge,true",
        "a,a,DEACTIVATE,false",
        "a,x,DEACTIVATE,false\nb,a,DEACTIVATE,false",
    ] {
        assert!(approved_removals(
            original,
            format!("barcode,target,decision,target_active\n{invalid}").as_bytes()
        )
        .is_err());
    }
}
