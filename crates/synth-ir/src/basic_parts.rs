// SPDX-License-Identifier: Apache-2.0

//! JLCPCB basic parts for generic passives.
//!
//! A generic resistor or MLCC (`r_generic_0603`, `c_generic_0805`, ...) is a
//! value and a package, not an orderable part, so its BOM line had no LCSC
//! number and a JLCPCB assembly order needed one typed in by hand. This module
//! fills that in from [`crate::jlc_basic_passives`], a table generated from
//! JLCPCB's own parts API: a line gets a number only when JLCPCB lists a basic
//! part with exactly that package and value (and, for a capacitor, a rating at
//! least the declared `Voltage` and the declared `Dielectric`). Anything else
//! keeps an empty LCSC cell, as before, so a guess never reaches the BOM.

use std::collections::BTreeMap;

use crate::jlc_basic_passives::BASIC_PASSIVES;

/// One JLCPCB basic part.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BasicPart {
    /// `resistor` or `capacitor`.
    pub kind: &'static str,
    /// Imperial package code, e.g. `0603`.
    pub package: &'static str,
    /// Value in ohms or farads.
    pub value: f64,
    /// LCSC part number, e.g. `C25804`.
    pub lcsc: &'static str,
    /// Manufacturer part number.
    pub mpn: &'static str,
    /// Rated voltage, in volts (0 when JLCPCB lists none).
    pub volts: f64,
    /// Ceramic dielectric (`X7R`, `C0G`, ...), empty for a resistor.
    pub dielectric: &'static str,
}

/// The date the table was read from JLCPCB.
pub use crate::jlc_basic_passives::CHECKED_ON;

/// The JLCPCB basic part for a generic passive, or `None` when there is no
/// exact match.
///
/// `part_id` must name a generic part (`*_generic_*`): a specific part has its
/// own MPN and must not be swapped for a basic one. `footprint` is the part's
/// KiCad footprint (the package is read from it), `value` the instance's
/// `value`, `min_volts` the least rating the part needs, and `properties` its
/// `Dielectric` field.
#[must_use]
pub fn lookup(
    part_id: &str,
    kind: &str,
    footprint: Option<&str>,
    value: Option<&str>,
    min_volts: Option<f64>,
    properties: &BTreeMap<String, String>,
) -> Option<&'static BasicPart> {
    if !part_id.contains("_generic_") {
        return None;
    }
    let kind = match kind {
        "resistor" => "resistor",
        "capacitor" => "capacitor",
        _ => return None,
    };
    let package = package_of(footprint?)?;
    let wanted = parse_value(value?, kind)?;
    let dielectric = properties
        .get("Dielectric")
        .map(|d| d.trim().to_ascii_uppercase().replace("NP0", "C0G"));

    BASIC_PASSIVES
        .iter()
        .filter(|p| p.kind == kind && p.package == package && same_value(p.value, wanted))
        .filter(|p| min_volts.is_none_or(|v| p.volts >= v))
        .filter(|p| {
            dielectric
                .as_deref()
                .is_none_or(|d| p.dielectric.replace("NP0", "C0G") == d)
        })
        // Highest rating first, then the LCSC number, so the choice is
        // deterministic and errs on the side of headroom.
        .max_by(|a, b| {
            a.volts
                .total_cmp(&b.volts)
                .then_with(|| b.lcsc.cmp(a.lcsc))
        })
}

/// Give every generic resistor and MLCC on `board` that has no LCSC number the
/// JLCPCB basic part for its value and package.
///
/// A capacitor needs a rating: the `Voltage` the design declares, or else twice
/// the highest voltage on any of its nets (DC bias takes most of an MLCC's
/// capacitance near its rating). A capacitor on a net whose voltage the
/// compiler cannot infer gets nothing, so an under-rated part is never
/// assigned silently; the line stays as it was, without an LCSC number.
pub fn assign(board: &mut crate::board::Board) {
    let domains = crate::infer_power_domains(board);
    let mut nets_of: std::collections::HashMap<
        crate::board::ComponentId,
        Vec<crate::board::NetId>,
    > = std::collections::HashMap::new();
    for net in &board.nets {
        for endpoint in &net.endpoints {
            nets_of.entry(endpoint.component).or_default().push(net.id);
        }
    }
    let net_volts = |net: crate::board::NetId| -> Option<f64> {
        match domains.get(net)? {
            crate::PowerDomainKind::Rail { max_v, .. } => Some(*max_v),
            crate::PowerDomainKind::Ground => Some(0.0),
            crate::PowerDomainKind::Signal {
                driven_voltage,
                max_tolerant_v,
            } => driven_voltage.or(*max_tolerant_v),
            crate::PowerDomainKind::Unknown => None,
        }
    };
    let mut picks = Vec::new();
    for (index, component) in board.components.iter().enumerate() {
        let Some(part) = component.part.as_ref() else {
            continue;
        };
        if part.lcsc_pn.is_some() {
            continue;
        }
        let min_volts = if part.kind == "capacitor" {
            let declared = component
                .properties
                .get("Voltage")
                .and_then(|v| parse_volts(v));
            match declared {
                Some(volts) => Some(volts),
                None => {
                    let nets = nets_of.get(&component.id).cloned().unwrap_or_default();
                    if nets.is_empty() {
                        continue;
                    }
                    let mut highest = 0.0_f64;
                    let mut known = true;
                    for net in nets {
                        match net_volts(net) {
                            Some(volts) => highest = highest.max(volts),
                            None => known = false,
                        }
                    }
                    if !known {
                        continue;
                    }
                    Some(2.0 * highest)
                }
            }
        } else {
            None
        };
        if let Some(basic) = lookup(
            part.id.as_str(),
            &part.kind,
            part.kicad_footprint.as_deref(),
            component.value.as_deref(),
            min_volts,
            &component.properties,
        ) {
            picks.push((index, basic));
        }
    }
    for (index, basic) in picks {
        if let Some(part) = board.components[index].part.as_mut() {
            part.lcsc_pn = Some(basic.lcsc.to_string());
            if part.mpn.is_none() {
                part.mpn = Some(basic.mpn.to_string());
            }
        }
    }
}

/// `R_0603_1608Metric` / `Capacitor_SMD:C_0805_2012Metric` -> `0603` / `0805`.
fn package_of(footprint: &str) -> Option<&'static str> {
    let name = footprint.rsplit(':').next()?;
    ["0402", "0603", "0805", "1206"]
        .into_iter()
        .find(|code| name.contains(&format!("_{code}_")))
}

fn same_value(a: f64, b: f64) -> bool {
    if a == 0.0 || b == 0.0 {
        return a == b;
    }
    ((a - b) / a.max(b)).abs() < 1e-6
}

/// A resistance or capacitance as a designer writes it: `4.7k`, `4k7`, `330`,
/// `330R`, `0R`, `1M`, `100nF`, `0.1uF`, `10µ`, `22p`.
fn parse_value(text: &str, kind: &str) -> Option<f64> {
    let text = text
        .trim()
        .replace(['Ω', ' '], "")
        .replace("ohm", "")
        .replace("Ohm", "");
    let text = if kind == "capacitor" {
        text.trim_end_matches(['F', 'f']).to_string()
    } else {
        text
    };
    let multiplier = |c: char| -> Option<f64> {
        Some(match c {
            'p' => 1e-12,
            'n' => 1e-9,
            'u' | 'µ' | 'μ' => 1e-6,
            'm' if kind == "capacitor" => 1e-3,
            'R' | 'r' => 1.0,
            'k' | 'K' => 1e3,
            'M' => 1e6,
            _ => return None,
        })
    };
    // A letter in the middle is the decimal point: 4k7, 2R2, 4n7.
    if let Some((index, letter)) = text
        .char_indices()
        .find(|(_, c)| c.is_alphabetic() || *c == 'µ' || *c == 'μ')
    {
        let scale = multiplier(letter)?;
        let whole = &text[..index];
        let rest = &text[index + letter.len_utf8()..];
        if rest.is_empty() {
            return whole.parse::<f64>().ok().map(|v| v * scale);
        }
        if whole.contains('.') || !rest.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        return format!("{whole}.{rest}")
            .parse::<f64>()
            .ok()
            .map(|v| v * scale);
    }
    // No unit letter: ohms for a resistor, farads for a capacitor would be
    // absurd, so a bare capacitor number is not a value we can read.
    if kind == "resistor" {
        text.parse::<f64>().ok()
    } else {
        None
    }
}

fn parse_volts(text: &str) -> Option<f64> {
    text.trim()
        .trim_end_matches(['V', 'v'])
        .trim()
        .parse::<f64>()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_read_the_way_designers_write_them() {
        let r = |t| parse_value(t, "resistor");
        let c = |t| parse_value(t, "capacitor");
        assert_eq!(r("4.7k"), Some(4700.0));
        assert_eq!(r("4k7"), Some(4700.0));
        assert_eq!(r("330"), Some(330.0));
        assert_eq!(r("330R"), Some(330.0));
        assert_eq!(r("0R"), Some(0.0));
        assert_eq!(r("1M"), Some(1e6));
        assert!(same_value(c("100nF").unwrap(), 1e-7));
        assert!(same_value(c("0.1uF").unwrap(), 1e-7));
        assert!(same_value(c("10µF").unwrap(), 1e-5));
        assert!(same_value(c("4n7").unwrap(), 4.7e-9));
        assert_eq!(c("100"), None, "a bare number is not a capacitance");
        assert_eq!(r("4k7k"), None);
    }

    #[test]
    fn packages_come_from_the_footprint() {
        assert_eq!(package_of("Resistor_SMD:R_0603_1608Metric"), Some("0603"));
        assert_eq!(package_of("C_0805_2012Metric"), Some("0805"));
        assert_eq!(package_of("Resistor_THT:R_Axial_DIN0207"), None);
    }

    /// The table is generated from JLCPCB; these rows were read back from its
    /// API, so a lookup must return exactly them.
    #[test]
    fn a_generic_passive_gets_its_jlcpcb_basic_part() {
        let r = lookup(
            "r_generic_0603",
            "resistor",
            Some("Resistor_SMD:R_0603_1608Metric"),
            Some("10k"),
            None,
            &BTreeMap::new(),
        )
        .expect("0603 10k is a basic part");
        assert_eq!(r.lcsc, "C25804");
        let c = lookup(
            "c_generic_0603",
            "capacitor",
            Some("Capacitor_SMD:C_0603_1608Metric"),
            Some("100nF"),
            Some(10.0),
            &BTreeMap::new(),
        )
        .expect("0603 100nF is a basic part");
        assert_eq!(c.lcsc, "C14663");
    }

    #[test]
    fn a_specific_part_or_an_unknown_value_gets_nothing() {
        let none = BTreeMap::new();
        assert!(
            lookup(
                "rc0603fr_0710kl",
                "resistor",
                Some("R_0603_1608Metric"),
                Some("10k"),
                None,
                &none
            )
            .is_none(),
            "a specific part keeps its own MPN"
        );
        assert!(
            lookup(
                "r_generic_0603",
                "resistor",
                Some("R_0603_1608Metric"),
                Some("12.34k"),
                None,
                &none
            )
            .is_none(),
            "no basic part, no guess"
        );
        assert!(
            lookup(
                "r_generic_0603",
                "resistor",
                Some("R_0603_1608Metric"),
                None,
                None,
                &none
            )
            .is_none()
        );
    }

    #[test]
    fn a_declared_rating_or_dielectric_is_respected() {
        let picked = lookup(
            "c_generic_0805",
            "capacitor",
            Some("C_0805_2012Metric"),
            Some("10uF"),
            Some(35.0),
            &BTreeMap::new(),
        );
        if let Some(part) = picked {
            assert!(part.volts >= 35.0, "{part:?}");
        }
        assert!(
            lookup(
                "c_generic_0603",
                "capacitor",
                Some("C_0603_1608Metric"),
                Some("100nF"),
                Some(1000.0),
                &BTreeMap::new(),
            )
            .is_none(),
            "no basic part is rated that high"
        );
    }
}
