use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

/// Normalize text for accent-insensitive, case-insensitive matching:
/// NFD decompose, drop combining marks, lowercase, collapse whitespace runs, and trim.
pub fn normalize_text(input: &str) -> String {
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

/// Compute the longest common prefix over all canonical candidates whose
/// `normalize_text` representation starts with `normalized_query`.
///
/// Preserves the canonical casing, accents, and trailing word-boundary space
/// of the first matching candidate without ever slicing mid-UTF-8 character.
pub fn compute_common_prefix(candidates: &[String], normalized_query: &str) -> Option<String> {
    let mut matching: Vec<(&str, String)> = Vec::new();
    for candidate in candidates {
        let norm = normalize_text(candidate);
        if !norm.is_empty() && norm.starts_with(normalized_query) {
            matching.push((candidate.as_str(), norm));
        }
    }
    if matching.is_empty() {
        return None;
    }

    let first_canonical = matching[0].0;
    let mut lcp_chars: Vec<char> = matching[0].1.chars().collect();
    for (_, norm) in &matching[1..] {
        let mut shared = 0;
        for (a, b) in lcp_chars.iter().zip(norm.chars()) {
            if *a == b {
                shared += 1;
            } else {
                break;
            }
        }
        lcp_chars.truncate(shared);
        if lcp_chars.is_empty() {
            return None;
        }
    }

    let mapped = map_normalized_prefix_to_canonical(first_canonical, &lcp_chars);
    if mapped.is_empty() {
        None
    } else {
        Some(mapped)
    }
}

fn map_normalized_prefix_to_canonical(canonical: &str, lcp_chars: &[char]) -> String {
    let mut out = String::new();
    let mut pos = 0;
    let mut started = false;
    let mut in_ws = false;

    for ch in canonical.chars() {
        if ch.is_whitespace() {
            if !started {
                continue;
            }
            if in_ws {
                continue;
            }
            if lcp_chars.get(pos) == Some(&' ') {
                out.push(' ');
                pos += 1;
                in_ws = true;
            } else {
                break;
            }
            continue;
        }

        let piece: Vec<char> = ch
            .nfd()
            .filter(|c| !is_combining_mark(*c))
            .flat_map(|c| c.to_lowercase())
            .collect();

        if piece.is_empty() {
            // Preserve combining marks attached to the last matched base char.
            if started && !in_ws {
                out.push(ch);
            }
            continue;
        }

        if pos + piece.len() > lcp_chars.len() {
            break;
        }
        if lcp_chars[pos..pos + piece.len()] == piece[..] {
            out.push(ch);
            started = true;
            in_ws = false;
            pos += piece.len();
        } else {
            break;
        }
    }

    out
}

/// Returns true if `norm_query` begins at a word boundary in `norm_text`.
pub fn matches_word_boundary(norm_text: &str, norm_query: &str) -> bool {
    if norm_query.is_empty() {
        return false;
    }
    let mut start = 0;
    while let Some(offset) = norm_text[start..].find(norm_query) {
        let abs = start + offset;
        if abs == 0 {
            return true;
        }
        if let Some(prev) = norm_text[..abs].chars().next_back() {
            if !prev.is_alphanumeric() {
                return true;
            }
        }
        let step = norm_text[abs..]
            .chars()
            .next()
            .map(char::len_utf8)
            .unwrap_or(1);
        start = abs + step;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_strips_accents_lowercases_and_collapses_whitespace() {
        assert_eq!(normalize_text("  Café   con\tLeche  "), "cafe con leche");
        assert_eq!(normalize_text("Cafe\u{0301}  Rojo"), "cafe rojo");
        assert_eq!(normalize_text("BLUSA  SATINADA"), "blusa satinada");
    }

    #[test]
    fn common_prefix_handles_untruncated_diverger() {
        let mut items: Vec<String> = (1..=8).map(|i| format!("Bleach Modelo {i}")).collect();
        items.push("Blusa Satinada Roja".to_string());
        assert_eq!(
            compute_common_prefix(&items, "bl"),
            Some("Bl".to_string())
        );
    }

    #[test]
    fn common_prefix_preserves_accents_and_trailing_space() {
        let items = vec![
            "Café   Azul".to_string(),
            "Cafe Negro".to_string(),
            "CAFE ROJO".to_string(),
        ];
        assert_eq!(
            compute_common_prefix(&items, "ca"),
            Some("Café ".to_string())
        );

        let nfd = vec!["Cafe\u{0301} Azul".to_string(), "Cafe Negro".to_string()];
        assert_eq!(
            compute_common_prefix(&nfd, "ca"),
            Some("Cafe\u{0301} ".to_string())
        );
    }

    #[test]
    fn common_prefix_returns_none_when_no_prefix_matches() {
        let items = vec!["Camisa Negra".to_string(), "Pantalon Azul".to_string()];
        assert_eq!(compute_common_prefix(&items, "xyz"), None);
    }
}
