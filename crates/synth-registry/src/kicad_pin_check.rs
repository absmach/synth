// SPDX-License-Identifier: Apache-2.0

//! Registry-load-time invariant: every pin number declared by a
//! `Part` with a `kicad_symbol` mapping must also exist in the
//! referenced KiCad stock symbol.
//!
//! Why: the schematic export and the (future) PCB export both emit
//! `(lib_id ...)` references pointing at KiCad's bundled library.
//! If the registry says `gnd` is pin 4 but KiCad's symbol puts GND
//! on pin 7, the schematic wires connect to a different physical
//! pad than the layout expects. Caught at fab time → catastrophic.
//! Caught at registry-load → trivial to fix.
//!
//! Implementation note: we don't parse KiCad's full s-expression
//! grammar. We scan the library text for `(symbol "<name>"`,
//! extract the balanced-paren block, follow `(extends "<parent>")`
//! when present, and collect every `(number "X" ...)`. ~80 LOC vs
//! a real parser.
//!
//! Graceful degradation: if KiCad isn't installed locally (CI
//! containers, fresh dev machines), `kicad_pin_numbers` returns
//! `None` and the verifier skips silently. The schematic export
//! falls back to a synthesized rectangle in that case too, so the
//! pipeline stays usable.
//!
//! # Declared names against symbol names
//!
//! Pad numbers prove a pad exists, not that it is the right one, so
//! `qualify` also compares each declared pin *name* against the names the
//! symbol prints. Three spellings can describe one pad, and only the
//! first two count as agreement:
//!
//! 1. equality after normalization (case, punctuation and KiCad's
//!    overbar markers stripped — `~{RESET}` and `reset` are the same);
//! 2. membership in one synonym group, for the names KiCad's own
//!    libraries spell differently from a datasheet. The groups are
//!    deliberately small and closed:
//!    - positive supply: `vdd` / `vcc` / `v` (for `V+`)
//!    - ground: `vss` / `gnd` / `ground`
//!    - I²C data: `sda` / `sdi`; I²C clock: `scl` / `sck`
//!    - regulator input: `vin` / `in`; output: `vout` / `out`
//!    - op-amp rails: `vcc_pos` / `v`, `vcc_neg` / `v`
//!    - diode terminals: `anode` / `a`, `cathode` / `k`
//!    - transistor terminals: `gate` / `g`, `drain` / `d`,
//!      `source` / `s`, `base` / `b`, `collector` / `c`,
//!      `emitter` / `e`
//!    - repeated pins: a `base<index>` (KiCad stacks `GND_1`, `GND_2`…
//!      or the part writes `gnd_2` for its second ground) matches the
//!      bare base name;
//!    - connector pads: `p3` and `pin3` are the same pad.
//!
//!    Extending a group is how a newly reviewed part's spelling is
//!    accommodated; anything outside the table is *not* silently
//!    accepted — it is reported (`E-SYNTH-QUAL-017`) so a name nobody
//!    can verify stays visible instead of passing.
//! 3. nothing else. A declared name matching no pad of the symbol, by
//!    spelling or by synonym, cannot be verified and is reported.

use std::collections::{BTreeMap, BTreeSet};

use crate::capability::ElectricalType;
use std::path::PathBuf;
use std::sync::OnceLock;

/// Resolve the bundled-symbol directory by checking, in order:
///
/// 1. `KICAD_SYMBOL_DIR` env var (CI / custom installs).
/// 2. `/usr/share/kicad/symbols` (Linux distro default).
/// 3. `/Applications/KiCad/KiCad.app/Contents/SharedSupport/symbols`
///    (macOS).
fn bundled_dir() -> Option<PathBuf> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        if let Ok(env) = std::env::var("KICAD_SYMBOL_DIR") {
            let p = PathBuf::from(env);
            if p.is_dir() {
                return Some(p);
            }
        }
        for candidate in [
            "/usr/share/kicad/symbols",
            "/Applications/KiCad/KiCad.app/Contents/SharedSupport/symbols",
        ] {
            let p = PathBuf::from(candidate);
            if p.is_dir() {
                return Some(p);
            }
        }
        None
    })
    .clone()
}

/// Pin facts for one KiCad stock symbol, computed in a single pass
/// over its library file: numbers, electrical types and printed names.
///
/// Cached per `lib_id` for the life of the process. Registry loading
/// validates every part against its symbol, and each part asks for all
/// three views; without the cache that re-read and re-scanned whole
/// multi-megabyte `.kicad_sym` files (Device alone is 2.4 MB) three
/// times per part — hundreds of redundant reads per `validate`. The
/// retained facts are a few small maps per distinct symbol actually
/// referenced, far smaller than the library texts they replace.
pub(crate) struct PinFacts {
    pub(crate) numbers: Option<BTreeSet<String>>,
    pub(crate) types: Option<BTreeMap<String, BTreeSet<String>>>,
    pub(crate) names: Option<BTreeMap<String, BTreeSet<String>>>,
}

fn pin_facts_uncached(lib_id: &str) -> Option<std::sync::Arc<PinFacts>> {
    let (lib_name, sym_name) = lib_id.split_once(':')?;
    let dir = bundled_dir()?;
    let lib_path = dir.join(format!("{lib_name}.kicad_sym"));
    let text = std::fs::read_to_string(&lib_path).ok()?;
    // Extract the symbol (and its `extends` chain) once and collect all
    // three views from the same blocks: each collector used to re-find
    // and re-extract the block from the multi-megabyte library text.
    let blocks = chain_blocks(&text, sym_name, 0);
    let found = !blocks.is_empty();
    let mut numbers = BTreeSet::new();
    collect_pin_numbers_from_blocks(&blocks, &mut numbers);
    let numbers = (found && !numbers.is_empty()).then_some(numbers);
    let mut types = BTreeMap::new();
    collect_pin_types_from_blocks(&blocks, &mut types);
    let types = (found && !types.is_empty()).then_some(types);
    let mut names = BTreeMap::new();
    collect_pin_names_from_blocks(&blocks, &mut names);
    let names = (found && !names.is_empty()).then_some(names);
    if numbers.is_none() && types.is_none() && names.is_none() {
        return None;
    }
    Some(std::sync::Arc::new(PinFacts {
        numbers,
        types,
        names,
    }))
}

/// Cached [`PinFacts`] for `lib_id`, or `None` when the library or
/// symbol cannot be located.
pub(crate) fn pin_facts(lib_id: &str) -> Option<std::sync::Arc<PinFacts>> {
    static CACHE: OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, Option<std::sync::Arc<PinFacts>>>>,
    > = OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    {
        let guard = cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(hit) = guard.get(lib_id) {
            return hit.clone();
        }
    }
    // Compute outside the lock: concurrent callers may duplicate the
    // work for one symbol, but never block each other on file IO.
    let computed = pin_facts_uncached(lib_id);
    let mut guard = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard
        .entry(lib_id.to_string())
        .or_insert_with(|| computed.clone());
    guard.get(lib_id).cloned().unwrap_or(computed)
}

/// Return the set of pin numbers declared by the named KiCad stock
/// symbol, following `(extends ...)` chains. `None` means the
/// library can't be located or the symbol doesn't exist — caller
/// treats either as "skip the check".
pub fn kicad_pin_numbers(lib_id: &str) -> Option<BTreeSet<String>> {
    pin_facts(lib_id)?.numbers.clone()
}

/// The symbol block for `sym_name` plus the blocks it transitively
/// `extends`, in subclass-first order. Chains are capped the way the
/// collectors always were: `extends` hops in KiCad practice are 1–2,
/// and a longer chain is a cycle or a parsing mishap, so blocks past
/// depth 4 are not followed.
fn chain_blocks(text: &str, sym_name: &str, depth: u32) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut curr = sym_name.to_string();
    let mut depth = depth;
    while depth <= 4 {
        let Some(block) = extract_symbol(text, &curr) else {
            break;
        };
        let parent = extends_target(&block);
        blocks.push(block);
        match parent {
            Some(target) => {
                curr = target;
                depth += 1;
            }
            None => break,
        }
    }
    blocks
}

/// Walk the symbol blocks accumulating pin numbers.
fn collect_pin_numbers_from_blocks(blocks: &[String], out: &mut BTreeSet<String>) {
    for block in blocks {
        let mut pos = 0;
        while let Some(idx) = block[pos..].find("(number ") {
            let absolute = pos + idx + "(number ".len();
            if let Some(quote_start) = block[absolute..].find('"') {
                let abs_quote = absolute + quote_start + 1;
                if let Some(quote_end) = block[abs_quote..].find('"') {
                    out.insert(block[abs_quote..abs_quote + quote_end].to_string());
                }
            }
            pos = absolute;
        }
    }
}

/// Walk the symbol block accumulating pin numbers. Returns `true`
/// when the symbol was located (even if it has no pins of its own
/// and only `extends` another).
#[cfg(test)]
fn collect_pin_numbers(text: &str, sym_name: &str, out: &mut BTreeSet<String>, depth: u32) -> bool {
    if depth > 4 {
        return false;
    }
    let blocks = chain_blocks(text, sym_name, depth);
    let found = !blocks.is_empty();
    collect_pin_numbers_from_blocks(&blocks, out);
    found
}

fn extract_symbol(text: &str, name: &str) -> Option<String> {
    let needle = format!("(symbol \"{name}\"");
    let start = text.find(&needle)?;
    let mut depth = 0_i32;
    let bytes = text.as_bytes();
    let mut end = start;
    for (i, b) in bytes.iter().enumerate().skip(start) {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    end = i + 1;
                    break;
                }
            }
            _ => {}
        }
    }
    if depth != 0 {
        return None;
    }
    Some(text[start..end].to_string())
}

fn extends_target(block: &str) -> Option<String> {
    let key = "(extends \"";
    let start = block.find(key)?;
    let after = &block[start + key.len()..];
    let end = after.find('"')?;
    Some(after[..end].to_string())
}

/// Accumulate each pin number in the named symbol together with the KiCad
/// electrical types carried by the pin(s) bearing that number, following
/// `(extends ...)` chains. A number can map to several types: KiCad stacks
/// repeated grounds and thermal pads under one number, marking one
/// `power_in` and the rest `passive`.
fn collect_pin_types_from_blocks(blocks: &[String], out: &mut BTreeMap<String, BTreeSet<String>>) {
    for block in blocks {
        // `(pin <electrical_type> <graphic_style> ... (number "N" ...))`. Taking
        // the whole pin by paren balance keeps the number with its own type.
        for pin in pin_blocks(block) {
            let after = &pin["(pin ".len()..];
            let Some(kind_end) = after.find(char::is_whitespace) else {
                continue;
            };
            if let Some(number) = first_quoted_after(pin, "(number ") {
                out.entry(number)
                    .or_default()
                    .insert(after[..kind_end].to_string());
            }
        }
    }
}

#[cfg(test)]
fn collect_pin_types(
    text: &str,
    sym_name: &str,
    out: &mut BTreeMap<String, BTreeSet<String>>,
    depth: u32,
) -> bool {
    if depth > 4 {
        return false;
    }
    let blocks = chain_blocks(text, sym_name, depth);
    let found = !blocks.is_empty();
    collect_pin_types_from_blocks(&blocks, out);
    found
}

fn first_quoted_after(block: &str, key: &str) -> Option<String> {
    let at = block.find(key)? + key.len();
    let open = block[at..].find('"')? + at + 1;
    let close = block[open..].find('"')? + open;
    Some(block[open..close].to_string())
}

/// Whether a registry pin's declared role can sit on a symbol pin carrying
/// `symbol_types`.
///
/// Only the two contradictions worth blocking a load for:
///
/// * a supply or ground pin landing on a symbol pin that drives or reads a
///   signal — the rail meets an output;
/// * a signal pin landing on a symbol supply pin — the driver meets a rail.
///
/// `passive`, `unspecified` and `free` agree with anything, because KiCad uses
/// them for stacked grounds, exposed pads and crystal terminals alike. A pin
/// the part declares `do_not_connect` is asserting that the pad stays
/// floating, which no symbol type contradicts. And a pin the part declares
/// `passive` is neither a rail nor a driver, so it is neither side of either
/// contradiction: `lmr33640` declares its internal-LDO `VCC` passive on
/// purpose, so that nothing treats a bias pin as a rail to load.
#[must_use]
pub fn roles_agree(declared: ElectricalType, symbol_types: &BTreeSet<String>) -> bool {
    const SYMBOL_SUPPLY: [&str; 2] = ["power_in", "power_out"];
    const AGREES_WITH_ANYTHING: [&str; 3] = ["passive", "unspecified", "free"];

    if matches!(
        declared,
        ElectricalType::DoNotConnect | ElectricalType::Passive
    ) {
        return true;
    }
    if symbol_types
        .iter()
        .any(|t| AGREES_WITH_ANYTHING.contains(&t.as_str()))
    {
        return true;
    }
    let symbol_is_supply = symbol_types
        .iter()
        .any(|t| SYMBOL_SUPPLY.contains(&t.as_str()));
    if declared.is_power() {
        symbol_is_supply
    } else {
        !symbol_is_supply
    }
}

/// Whether the installed KiCad symbol library has `lib_id`, and if not, the
/// names closest to it. `None` when no symbol library is installed here, or
/// when `lib_id` is not of the form `Library:Name`.
pub fn kicad_symbol_lookup(lib_id: &str) -> Option<crate::qualify::NameLookup> {
    use crate::qualify::{NameLookup, nearest_names};
    let (lib_name, sym_name) = lib_id.split_once(':')?;
    let dir = bundled_dir()?;
    let own = library_symbols(&dir.join(format!("{lib_name}.kicad_sym")));
    if own
        .as_ref()
        .is_some_and(|names| names.iter().any(|name| name == sym_name))
    {
        return Some(NameLookup::Found);
    }
    // The same name in another library is the likeliest fix: a part filed
    // under the library it seems to belong in rather than the one KiCad uses.
    let mut nearest: Vec<String> = std::fs::read_dir(&dir)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let library = entry
                .file_name()
                .to_str()?
                .strip_suffix(".kicad_sym")?
                .to_string();
            library_symbols(&entry.path())?
                .iter()
                .any(|name| name == sym_name)
                .then(|| format!("{library}:{sym_name}"))
        })
        .collect();
    nearest.sort();
    if let Some(names) = own {
        nearest.extend(
            nearest_names(sym_name, &names, 3)
                .into_iter()
                .map(|name| format!("{lib_name}:{name}")),
        );
    }
    nearest.truncate(3);
    Some(NameLookup::Absent { nearest })
}

/// Each library file read, and the names it defines.
type SymbolNames = std::collections::HashMap<PathBuf, Option<std::sync::Arc<Vec<String>>>>;

/// The names of the symbols a library file defines (not their units), read
/// once per file. `None` when the file cannot be read.
fn library_symbols(path: &std::path::Path) -> Option<std::sync::Arc<Vec<String>>> {
    static CACHE: OnceLock<std::sync::Mutex<SymbolNames>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    if let Some(hit) = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(path)
    {
        return hit.clone();
    }
    let names = std::fs::read_to_string(path)
        .ok()
        .map(|text| std::sync::Arc::new(top_level_symbols(&text)));
    cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(path.to_path_buf(), names.clone());
    names
}

/// The names of the `(symbol "...")` blocks directly inside a library's
/// `(kicad_symbol_lib ...)`. A unit such as `LM358_1_1` sits one level deeper
/// and is not a name a part can refer to. Quoted text is skipped, since a
/// description may hold parentheses.
fn top_level_symbols(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut depth = 0_u32;
    let mut in_string = false;
    let mut escaped = false;
    for (i, c) in text.char_indices() {
        if in_string {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '(' => {
                depth += 1;
                if depth == 2
                    && let Some(rest) = text[i + 1..].strip_prefix("symbol \"")
                    && let Some(end) = rest.find('"')
                {
                    names.push(rest[..end].to_string());
                }
            }
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    names
}

/// Return each pin number together with the pin name(s) the symbol prints
/// there. Used to say *which* signal a mis-numbered pad actually carries,
/// which is the one fact that makes the diagnostic actionable.
pub fn kicad_pin_names(lib_id: &str) -> Option<BTreeMap<String, BTreeSet<String>>> {
    pin_facts(lib_id)?.names.clone()
}

fn collect_pin_names_from_blocks(blocks: &[String], out: &mut BTreeMap<String, BTreeSet<String>>) {
    for block in blocks {
        for pin in pin_blocks(block) {
            if let (Some(number), Some(name)) = (
                first_quoted_after(pin, "(number "),
                first_quoted_after(pin, "(name "),
            ) {
                out.entry(number).or_default().insert(name);
            }
        }
    }
}

/// Lowercase a pin name to its letters, digits and polarity signs: case,
/// other punctuation and KiCad's overbar markers (`~{...}`) go away, so
/// `~{RESET}` and `reset` compare equal and KiCad's unnamed marker `~`
/// normalizes to the empty string. `+` and `-` are kept, because `V+`/`V-`
/// and `D+`/`D-` are different pads.
#[must_use]
pub fn normalize_pin_name(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '+' || *c == '-')
        .flat_map(char::to_lowercase)
        .collect()
}

/// Names KiCad's libraries spell differently from a datasheet, treated as
/// the same pad when comparing a declared name against a symbol's. The
/// groups are closed on purpose: a name outside the table is reported as
/// unverifiable rather than silently accepted. The module comment lists
/// every group with its reason.
const NAME_SYNONYMS: &[&[&str]] = &[
    &["vdd", "vcc", "v"],
    &["gnd", "vss", "ground"],
    &["sda", "sdi"],
    &["scl", "sck"],
    &["vin", "in"],
    &["vout", "out"],
    &["vcc_pos", "v"],
    &["vcc_neg", "v"],
    // A TVS array's rail pins: the symbol prints VP/VN, the datasheet calls
    // them VCC/GND, and the array's channels are IO1..IO4.
    &["vp", "vcc", "v"],
    &["vn", "gnd", "vss", "ground"],
    &["io1", "ch1"],
    &["io2", "ch2"],
    &["io3", "ch3"],
    &["io4", "ch4"],
    &["anode", "a"],
    &["cathode", "k"],
    &["gate", "g"],
    &["drain", "d"],
    &["source", "s"],
    &["base", "b"],
    &["collector", "c"],
    &["emitter", "e"],
];

/// `base<index>` on one side, bare `base` on the other: the second ground
/// of a part written `gnd_2` against a symbol that calls every ground
/// `GND`, and KiCad's stacked `GND_1` against a part's plain `gnd`.
fn numbered_repeat_matches(declared: &str, symbol: &str) -> bool {
    fn split(name: &str) -> Option<(&str, &str)> {
        let digits_start = name
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(name.len());
        let (base, digits) = name.split_at(digits_start);
        if base.is_empty() || digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Some((base, digits))
    }
    if let Some((base, _)) = split(declared)
        && base == symbol
    {
        return true;
    }
    if let Some((base, _)) = split(symbol)
        && base == declared
    {
        return true;
    }
    false
}

/// Connector pads: the part writes `p3`, the symbol prints `Pin_3`.
fn p_pin_alias_matches(declared: &str, symbol: &str) -> bool {
    let alias = |short: &str, long: &str| -> Option<(String, String)> {
        let digits_of = |name: &str, prefix: &str| -> Option<String> {
            name.strip_prefix(prefix)
                .filter(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
                .map(str::to_string)
        };
        let d = digits_of(short, "p")?;
        let e = digits_of(long, "pin")?;
        Some((d, e))
    };
    alias(declared, symbol).is_some_and(|(a, b)| a == b)
        || alias(symbol, declared).is_some_and(|(a, b)| a == b)
}

/// Whether a declared pin name and a symbol pin name describe the same
/// pad: equality after normalization, or membership in one synonym
/// group, or one of the two structural aliases above. Used **only** to
/// reduce false positives; it never invents a match for a name outside
/// the table, which is what keeps the unverified report meaningful.
#[must_use]
pub fn pin_names_match(declared: &str, symbol: &str) -> bool {
    let declared = normalize_pin_name(declared);
    let symbol = normalize_pin_name(symbol);
    if declared.is_empty() || symbol.is_empty() {
        // KiCad's unnamed marker means "no name to compare".
        return false;
    }
    if declared == symbol {
        return true;
    }
    if NAME_SYNONYMS
        .iter()
        .any(|group| group.contains(&declared.as_str()) && group.contains(&symbol.as_str()))
    {
        return true;
    }
    if numbered_repeat_matches(&declared, &symbol) {
        return true;
    }
    p_pin_alias_matches(&declared, &symbol)
}

/// Split a symbol block into its `(pin ...)` sub-blocks by paren balance.
/// Slices of `block`, not copies: the collectors only read them.
fn pin_blocks(block: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut search = 0;
    while let Some(idx) = block[search..].find("(pin ") {
        let start = search + idx;
        let mut depth = 0_i32;
        let mut end = start;
        for (i, b) in block.as_bytes().iter().enumerate().skip(start) {
            match b {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = i + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        if end <= start {
            break;
        }
        out.push(&block[start..end]);
        search = start + "(pin ".len();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_library_s_own_symbols_are_names() {
        let library = r#"(kicad_symbol_lib (version 20241209)
	(symbol "LM1117DT-3.3" (extends "LM1117DT-ADJ")
		(property "Description" "800mA (SOT-223) \"low\" dropout" (at 0 0 0)))
	(symbol "LM358"
		(symbol "LM358_1_1" (pin power_in line (at 0 0 0) (length 2.54) (name "V+") (number "8")))
		(symbol "LM358_2_1"))
)"#;
        assert_eq!(top_level_symbols(library), ["LM1117DT-3.3", "LM358"]);
    }

    #[test]
    fn polarity_signs_distinguish_two_pads() {
        assert!(pin_names_match("V+", "V+"));
        assert!(!pin_names_match("V+", "V-"));
        assert!(!pin_names_match("D+", "D-"));
        // KiCad's overbar still normalizes away; a sign does not.
        assert!(pin_names_match("~{RESET}", "reset"));
    }

    #[test]
    fn pin_types_are_read_with_their_own_numbers() {
        let text = r#"(kicad_symbol_lib
    (symbol "Thing"
        (symbol "Thing_1_1"
            (pin power_in line (at 0 3.81 270) (length 2.794)
                (name "VDD" (effects (font (size 1.27 1.27))))
                (number "28" (effects (font (size 1.27 1.27))))
            )
            (pin output line (at 0 -3.81 90) (length 2.794)
                (name "TXN" (effects (font (size 1.27 1.27))))
                (number "1" (effects (font (size 1.27 1.27))))
            )
        )
    )
)"#;
        let mut out = BTreeMap::new();
        assert!(collect_pin_types(text, "Thing", &mut out, 0));
        assert_eq!(out["28"], BTreeSet::from(["power_in".to_string()]));
        assert_eq!(out["1"], BTreeSet::from(["output".to_string()]));
    }

    #[test]
    fn a_rail_declared_on_a_signal_pad_does_not_agree() {
        // The w5500 case: `vcc` sat on pad 1, which the symbol drives as TXN.
        let symbol = BTreeSet::from(["output".to_string()]);
        assert!(!roles_agree(ElectricalType::PowerInput, &symbol));
        assert!(!roles_agree(ElectricalType::GroundReference, &symbol));
        // and the converse: a signal pin on a supply pad.
        let supply = BTreeSet::from(["power_in".to_string()]);
        assert!(!roles_agree(ElectricalType::Input, &supply));
        assert!(!roles_agree(ElectricalType::Bidirectional, &supply));
    }

    #[test]
    fn roles_that_do_agree_are_left_alone() {
        let supply = BTreeSet::from(["power_in".to_string()]);
        assert!(roles_agree(ElectricalType::PowerInput, &supply));

        let signal = BTreeSet::from(["bidirectional".to_string()]);
        assert!(roles_agree(ElectricalType::Bidirectional, &signal));

        // KiCad stacks repeated grounds and thermal pads as `passive`, and
        // uses it for crystal terminals too, so it agrees with anything.
        let passive = BTreeSet::from(["passive".to_string()]);
        assert!(roles_agree(ElectricalType::PowerInput, &passive));
        assert!(roles_agree(ElectricalType::Output, &passive));

        // A number carrying several types agrees if any of them does.
        let stacked = BTreeSet::from(["power_in".to_string(), "passive".to_string()]);
        assert!(roles_agree(ElectricalType::PowerInput, &stacked));
    }

    #[test]
    fn a_passive_pin_agrees_with_every_symbol_type() {
        // Passive claims to be neither a rail nor a driver, so a symbol
        // supply pin under it is not a rail meeting a signal.
        for kind in ["power_in", "power_out", "output", "input"] {
            let symbol = BTreeSet::from([kind.to_string()]);
            assert!(
                roles_agree(ElectricalType::Passive, &symbol),
                "passive should agree with {kind}"
            );
        }
    }

    #[test]
    fn a_do_not_connect_pin_agrees_with_every_symbol_type() {
        // The part is asserting the pad stays floating. Nothing the symbol
        // says about it contradicts that.
        for kind in ["power_in", "output", "input", "no_connect"] {
            let symbol = BTreeSet::from([kind.to_string()]);
            assert!(
                roles_agree(ElectricalType::DoNotConnect, &symbol),
                "do_not_connect should agree with {kind}"
            );
        }
    }

    #[test]
    fn synonyms_reduce_false_positives_without_inventing_matches() {
        // The supply and ground spellings the issue calls for.
        assert!(pin_names_match("vdd", "VCC"));
        assert!(pin_names_match("GND", "VSS"));
        // The diode and transistor short forms KiCad's symbols print.
        assert!(pin_names_match("anode", "A"));
        assert!(pin_names_match("K", "cathode"));
        assert!(pin_names_match("gate", "G"));
        // I²C aliases and regulator in/out.
        assert!(pin_names_match("sda", "SDI"));
        assert!(pin_names_match("scl", "SCK"));
        assert!(pin_names_match("vin", "IN"));
        // Repeated rails: a part's `gnd_2` against the symbol's `GND`,
        // and KiCad's stacked `GND_1` against a plain `gnd`.
        assert!(pin_names_match("gnd_2", "GND"));
        assert!(pin_names_match("GND", "gnd_1"));
        // Connector pads: `p3` is the symbol's `Pin_3`.
        assert!(pin_names_match("p1", "Pin_1"));
        assert!(pin_names_match("Pin_2", "p2"));
        // Overbar markers normalize away.
        assert!(pin_names_match("reset", "~{RESET}"));
        // And nothing outside the table invents a match.
        assert!(!pin_names_match("vdd", "VSS"));
        assert!(!pin_names_match("anode", "cathode"));
        assert!(!pin_names_match("p1", "Pin_2"));
        assert!(!pin_names_match("clamp", "K"));
        // The unnamed marker is no name at all.
        assert!(!pin_names_match("vdd", "~"));
        assert!(!pin_names_match("~", "~"));
    }

    #[test]
    fn extract_pins_from_simple_block() {
        let text = r#"(kicad_symbol_lib
    (symbol "R"
        (symbol "R_1_1"
            (pin passive line (at 0 3.81 270) (length 2.794)
                (name "~" (effects (font (size 1.27 1.27))))
                (number "1" (effects (font (size 1.27 1.27))))
            )
            (pin passive line (at 0 -3.81 90) (length 2.794)
                (name "~" (effects (font (size 1.27 1.27))))
                (number "2" (effects (font (size 1.27 1.27))))
            )
        )
    )
)"#;
        let mut out = BTreeSet::new();
        assert!(collect_pin_numbers(text, "R", &mut out, 0));
        assert_eq!(out.iter().cloned().collect::<Vec<_>>(), vec!["1", "2"]);
    }

    #[test]
    fn extracted_set_follows_extends() {
        let text = r#"(kicad_symbol_lib
    (symbol "Base"
        (symbol "Base_1_1"
            (pin passive line (at 0 3.81 270)
                (number "1" (effects (font (size 1.27 1.27))))
            )
        )
    )
    (symbol "Derived"
        (extends "Base")
        (property "Reference" "U")
    )
)"#;
        let mut out = BTreeSet::new();
        assert!(collect_pin_numbers(text, "Derived", &mut out, 0));
        assert_eq!(out.iter().cloned().collect::<Vec<_>>(), vec!["1"]);
    }
}
