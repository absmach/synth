// SPDX-License-Identifier: Apache-2.0

//! Keyword search over a loaded [`Registry`], shared by the CLI
//! (`synth part search`) and the MCP server (`synth_search_registry`).
//!
//! The query is tokenized: every whitespace-separated token must match
//! somewhere in the part's id, kind, description, manufacturer part
//! number or LCSC number, so `32.768 crystal`, `thermistor temperature`
//! and `usb c connector` behave the way an agent typing them expects —
//! the old single-substring match required the whole phrase to appear
//! verbatim. Separators (`_`, `-`, `/`) are normalized to spaces, and a
//! token also matches against a separator-free compaction of the
//! haystack, so `32.768khz` finds a description that says `32.768 kHz`.
//!
//! Results are ranked deterministically (exact LCSC/MPN/id match first,
//! then id-prefix, then substring hits) with the part id as tie-break,
//! so the same query always returns the same truncated page — registry
//! iteration order is hash order and must never leak into output.

use crate::part::Part;
use crate::registry::Registry;

/// Normalize a kind filter: lowercase, singularize a trailing `s`, and
/// map a few agent spellings onto the registry's kind vocabulary
/// (`microcontroller` → `mcu`, `oscillator` → `crystal`).
#[must_use]
pub fn normalize_kind(kind: &str) -> String {
    let lowered = kind.trim().to_lowercase();
    // Singularize one trailing plural marker: `-es` after s/x/z/ch/sh
    // (`switches` → `switch`, `classes` → `class`), otherwise a single
    // trailing `s` that is not part of a double `s` (`diodes` → `diode`,
    // `glass` stays `glass`). Stripping every trailing `s` broke both
    // `switches` (→ `switche`) and double-`s` kinds.
    let singular: &str = if lowered.len() > 3 && lowered.ends_with("es") {
        let stem = &lowered[..lowered.len() - 2];
        if stem.ends_with(['s', 'x', 'z']) || stem.ends_with("ch") || stem.ends_with("sh") {
            stem
        } else {
            &lowered[..lowered.len() - 1]
        }
    } else if lowered.len() > 3 && lowered.ends_with('s') && !lowered.ends_with("ss") {
        &lowered[..lowered.len() - 1]
    } else {
        &lowered
    };
    match singular {
        "microcontroller" => "mcu".to_string(),
        "oscillator" => "crystal".to_string(),
        other => other.to_string(),
    }
}

fn normalize_separators(text: &str) -> String {
    text.chars()
        .map(|c| {
            if matches!(c, '_' | '-' | '/') {
                ' '
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect()
}

fn compact(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn tokenize(query: &str) -> Vec<String> {
    normalize_separators(query)
        .split_whitespace()
        .map(ToString::to_string)
        .collect()
}

/// Search `registry` for parts matching every token of `query`
/// (empty query matches everything) restricted to `kind_filter`
/// (empty matches every kind). Ranked best-first; see module docs.
#[must_use]
pub fn search<'a>(registry: &'a Registry, query: &str, kind_filter: &str) -> Vec<&'a Part> {
    let kind_wanted = normalize_kind(kind_filter);
    let tokens = tokenize(query);
    let query_compact = compact(query);

    let mut scored: Vec<(i64, &Part)> = Vec::new();
    for (_id, part) in registry.iter() {
        if !kind_wanted.is_empty() && normalize_kind(&part.kind) != kind_wanted {
            continue;
        }
        let haystack = normalize_separators(&format!(
            "{} {} {} {} {}",
            part.id.as_str(),
            part.kind,
            part.description.as_deref().unwrap_or(""),
            part.mpn.as_deref().unwrap_or(""),
            part.lcsc_pn.as_deref().unwrap_or("")
        ));
        let haystack_compact = compact(&haystack);
        let matches = tokens.iter().all(|token| {
            // An all-punctuation token (`+`, `.`) compacts to "" and
            // `contains("")` is always true — it must match literally
            // or not at all, never match the whole registry.
            let token_compact = compact(token);
            haystack.contains(token.as_str())
                || (!token_compact.is_empty() && haystack_compact.contains(&token_compact))
        });
        if matches {
            scored.push((score(part, &tokens, &query_compact), part));
        }
    }
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.id.as_str().cmp(b.1.id.as_str()))
    });
    scored.into_iter().map(|(_, part)| part).collect()
}

fn score(part: &Part, tokens: &[String], query_compact: &str) -> i64 {
    let id = part.id.as_str().to_lowercase();
    let mpn = part.mpn.as_deref().unwrap_or("").to_lowercase();
    let lcsc = part.lcsc_pn.as_deref().unwrap_or("").to_lowercase();
    let first = tokens.first().map_or("", String::as_str);
    let mut score = 0;
    if !query_compact.is_empty() && compact(&lcsc) == query_compact {
        score += 100;
    }
    if !tokens.is_empty() && id == first {
        score += 90;
    }
    if !query_compact.is_empty() && !mpn.is_empty() && compact(&mpn) == query_compact {
        score += 85;
    }
    if !first.is_empty() && id.starts_with(first) {
        score += 60;
    }
    if !first.is_empty() && id.contains(first) {
        score += 40;
    }
    if !first.is_empty() && mpn.contains(first) {
        score += 35;
    }
    if !first.is_empty()
        && part
            .description
            .as_deref()
            .unwrap_or("")
            .to_lowercase()
            .contains(first)
    {
        score += 20;
    }
    score
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry() -> Registry {
        crate::embedded_registry().clone()
    }

    #[test]
    fn multi_word_query_matches_across_fields() {
        let reg = registry();
        let hits = search(&reg, "stm32 f103", "");
        assert!(
            hits.iter().any(|p| p.id.as_str() == "stm32f103c8"),
            "stm32 f103 should find the bluepill part: {:?}",
            hits.iter().map(|p| p.id.as_str()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn lcsc_number_is_searchable() {
        let reg = registry();
        // stm32f103c8 carries C8734 in the shipped registry.
        let hits = search(&reg, "C8734", "");
        assert_eq!(hits.first().map(|p| p.id.as_str()), Some("stm32f103c8"));
    }

    #[test]
    fn kind_aliases_and_plurals_match() {
        let reg = registry();
        assert!(!search(&reg, "", "microcontroller").is_empty());
        assert!(!search(&reg, "", "connectors").is_empty());
        assert!(search(&reg, "", "mcu").iter().all(|p| p.kind == "mcu"));
        // `-es` plurals of kinds the registry actually carries.
        assert_eq!(normalize_kind("switches"), "switch");
        assert_eq!(normalize_kind("diodes"), "diode");
        assert_eq!(normalize_kind("classes"), "class");
        assert_eq!(normalize_kind("glass"), "glass");
        assert!(
            search(&reg, "", "switches")
                .iter()
                .all(|p| p.kind == "switch"),
            "switches filter must find switch parts"
        );
        assert!(!search(&reg, "", "switches").is_empty());
    }

    #[test]
    fn punctuation_only_query_does_not_match_everything() {
        let reg = registry();
        let total = reg.iter().count();
        let hits = search(&reg, "+", "");
        assert!(
            hits.len() < total,
            "'+' compacted to empty and matched the whole registry ({} hits)",
            hits.len()
        );
    }

    #[test]
    fn results_are_deterministic() {
        let reg = registry();
        let a: Vec<&str> = search(&reg, "led", "")
            .iter()
            .map(|p| p.id.as_str())
            .collect();
        let b: Vec<&str> = search(&reg, "led", "")
            .iter()
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(a, b);
        assert!(!a.is_empty());
    }

    #[test]
    fn compact_token_matches_spaced_text() {
        // A crystal described as "32.768 kHz" must be found by "32.768khz".
        let reg = registry();
        let spaced = search(&reg, "crystal", "");
        if let Some(part) = spaced.first() {
            let desc = part.description.clone().unwrap_or_default();
            let _ = desc;
        }
        // Direct unit check of the compaction rule via a synthetic query:
        // tokens split on whitespace after separator normalization.
        assert_eq!(tokenize("32.768KHZ crystal"), vec!["32.768khz", "crystal"]);
        assert!(compact("32.768 kHz").contains(&compact("32.768khz")));
    }
}
