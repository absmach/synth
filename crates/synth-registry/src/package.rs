// SPDX-License-Identifier: Apache-2.0

//! What a package's name says about it: how it mounts, its family, how many
//! pins it has and how wide its body is, read from a distributor's package
//! text (`TSSOP-16`, `SOIC-8-208mil`, `Through Hole,P=2.54mm`) or a KiCad
//! footprint name (`DIP-16_W7.62mm`, `SOIC-8_3.9x4.9mm_P1.27mm`).
//!
//! It is used to tell whether the part a distributor sells under a number is
//! made in the package the part's footprint draws, so it only ever answers
//! "they disagree" when both names say enough: an unknown name is no
//! evidence either way.

/// What a package name says, as far as it says it.
#[derive(Debug, Clone, PartialEq)]
pub struct PackageShape {
    pub through_hole: bool,
    /// A family of packages that share an outline and pitch (`SO` for SOIC
    /// and SOP alike), or a package named by its number (`SOT-223`).
    pub family: Option<String>,
    pub pins: Option<u32>,
    /// The body width of a dual-row package, in mm, when the name gives it.
    pub body_mm: Option<f64>,
    /// The body's outline in mm, shorter side first, when the name gives it
    /// (`LGA-8(2x2.5)`, `QFN-24-1EP_4x4mm`).
    pub outline_mm: Option<(f64, f64)>,
}

/// Families whose names are synonyms for one outline, longest name first so
/// that `HTSSOP` is not read as `TSSOP`.
const FAMILIES: &[(&str, &[&str])] = &[
    ("SO", &["SOIC", "SOP", "SO"]),
    ("TSSOP", &["HTSSOP", "TSSOP"]),
    ("SSOP", &["QSOP", "SSOP"]),
    ("MSOP", &["HVSSOP", "VSSOP", "MSOP"]),
    ("TSOP", &["TSOP-II", "TSOPII", "TSOP"]),
    ("SON", &["WSON", "VSON", "USON", "X2SON", "DFN", "SON"]),
    (
        "QFN",
        &["AQFN", "VQFN", "WQFN", "UQFN", "TQFN", "QFN", "MLF"],
    ),
    ("QFP", &["LQFP", "TQFP", "QFP"]),
    ("LGA", &["LGA"]),
    ("BGA", &["WLCSP", "BGA"]),
    ("DIP", &["PDIP", "DIP"]),
    ("SIP", &["SIP"]),
];

/// Families named by their number, which is not a pin count: `SOT-23`,
/// `SOD-123W`, `TO-220`. `TSOT` is the thin `SOT`, on the same footprint.
const NAMED: &[(&str, &str)] = &[
    ("TSOT", "SOT"),
    ("SOT", "SOT"),
    ("SOD", "SOD"),
    ("SC", "SC"),
    ("TO", "TO"),
];

/// Packages that are other names for one: `SOT-25` is `SOT-23-5`.
const ALIASES: &[(&str, (&str, u32))] = &[("SOT-25", ("SOT-23", 5)), ("SOT-26", ("SOT-23", 6))];

/// `TO` packages that go through the board.
const THROUGH_HOLE_TO: &[&str] = &["TO-92", "TO-126", "TO-220", "TO-247", "TO-3P"];

/// Imperial chip sizes, which name a package on their own (`0603`).
const CHIP_SIZES: &[&str] = &[
    "0201", "0402", "0603", "0805", "1206", "1210", "1812", "2010", "2512",
];

/// Where `name` stands as a word in `text`: not inside a longer word.
fn word(text: &str, name: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut from = 0;
    while let Some(at) = text[from..].find(name) {
        let start = from + at;
        let end = start + name.len();
        let before = start == 0 || !bytes[start - 1].is_ascii_alphabetic();
        let after = end == text.len() || !bytes[end].is_ascii_alphabetic();
        if before && after {
            return Some(end);
        }
        from = start + 1;
    }
    None
}

/// The digits at `text[at..]`, after one optional `-`.
fn number_after(text: &str, at: usize) -> Option<(u32, usize)> {
    let rest = &text[at..];
    let skip = usize::from(rest.starts_with('-'));
    let digits: String = rest[skip..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    Some((digits.parse().ok()?, at + skip + digits.len()))
}

/// A body width given as `208mil` or, in a KiCad name, as `_5.3x` after the
/// pin count or `_W7.62mm`.
fn body_width(text: &str) -> Option<f64> {
    if let Some(at) = text.find("MIL") {
        let digits: String = text[..at]
            .chars()
            .rev()
            .take_while(char::is_ascii_digit)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        return digits.parse::<f64>().ok().map(|mil| mil * 0.0254);
    }
    let measure = |from: usize| -> Option<f64> {
        let number: String = text[from..]
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        number.parse().ok()
    };
    if let Some(at) = text.find("-W")
        && let Some(width) = measure(at + 2)
    {
        return Some(width);
    }
    // `SOIC-8-3.9X4.9MM`: the first measure after the pin count.
    let at = text.find('X')?;
    let start = text[..at].rfind('-')? + 1;
    measure(start)
}

/// The first `AxB` in `text`, shorter side first. The body comes before an
/// exposed pad in both LCSC's text and KiCad's names.
fn outline(text: &str) -> Option<(f64, f64)> {
    let measure = |c: &char| c.is_ascii_digit() || *c == '.';
    text.match_indices('X').find_map(|(at, _)| {
        let mut left: Vec<char> = text[..at].chars().rev().take_while(measure).collect();
        left.reverse();
        let a: f64 = left.into_iter().collect::<String>().parse().ok()?;
        let b: f64 = text[at + 1..]
            .chars()
            .take_while(measure)
            .collect::<String>()
            .parse()
            .ok()?;
        Some(if a <= b { (a, b) } else { (b, a) })
    })
}

/// What `text` says about a package, or `None` when it names none this knows.
#[must_use]
pub fn package_shape(text: &str) -> Option<PackageShape> {
    let text = text.to_ascii_uppercase().replace(['_', ' '], "-");
    let tht_words = text.contains("THROUGH-HOLE") || text.contains("PLUGIN");
    for (family, names) in FAMILIES {
        for name in *names {
            if let Some(end) = word(&text, name) {
                let pins = number_after(&text, end).map(|(n, _)| n);
                let dual_row = matches!(*family, "SO" | "DIP");
                return Some(PackageShape {
                    through_hole: tht_words || matches!(*family, "DIP" | "SIP"),
                    family: Some((*family).to_string()),
                    pins,
                    body_mm: if dual_row { body_width(&text) } else { None },
                    outline_mm: outline(&text),
                });
            }
        }
    }
    for (name, family) in NAMED {
        let Some(end) = word(&text, name) else {
            continue;
        };
        let rest = &text[end..];
        let skip = usize::from(rest.starts_with('-'));
        let number: String = rest[skip..]
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect();
        if !number.starts_with(|c: char| c.is_ascii_digit()) {
            continue;
        }
        let mut named = format!("{family}-{number}");
        let mut pins = number_after(&text, end + skip + number.len()).map(|(n, _)| n);
        if let Some((_, (alias, count))) = ALIASES.iter().find(|(a, _)| *a == named) {
            named = (*alias).to_string();
            pins = Some(*count);
        }
        return Some(PackageShape {
            through_hole: tht_words || THROUGH_HOLE_TO.contains(&named.as_str()),
            family: Some(named),
            pins,
            body_mm: None,
            outline_mm: None,
        });
    }
    if let Some(size) = CHIP_SIZES.iter().find(|size| {
        text.split(|c: char| !c.is_ascii_digit())
            .any(|token| token == **size)
    }) {
        return Some(PackageShape {
            through_hole: false,
            family: Some(format!("CHIP-{size}")),
            pins: None,
            body_mm: None,
            outline_mm: None,
        });
    }
    tht_words.then_some(PackageShape {
        through_hole: true,
        family: None,
        pins: None,
        body_mm: None,
        outline_mm: None,
    })
}

/// How the package `sold` (a distributor's text) differs from the one the
/// footprint `drawn` is for, or `None` when they agree or either name says
/// too little to tell.
#[must_use]
pub fn package_disagreement(sold: &str, drawn: &str) -> Option<String> {
    let (a, b) = (package_shape(sold)?, package_shape(drawn)?);
    if a.through_hole != b.through_hole {
        let how = |shape: &PackageShape| {
            if shape.through_hole {
                "through-hole"
            } else {
                "surface-mount"
            }
        };
        return Some(format!(
            "it is sold {}, and the footprint is {}",
            how(&a),
            how(&b)
        ));
    }
    if let (Some(x), Some(y)) = (&a.family, &b.family)
        && x != y
    {
        return Some(format!("it is sold as {x}, and the footprint is {y}"));
    }
    if let (Some(x), Some(y)) = (a.pins, b.pins)
        && x != y
    {
        return Some(format!(
            "it is sold with {x} pins, and the footprint has {y}"
        ));
    }
    if let (Some(x), Some(y)) = (a.body_mm, b.body_mm)
        && (x - y).abs() > 0.6
    {
        return Some(format!(
            "it is sold {x:.1} mm wide, and the footprint is {y:.1} mm wide"
        ));
    }
    if let (Some(x), Some(y)) = (a.outline_mm, b.outline_mm)
        && ((x.0 - y.0).abs() > 0.3 || (x.1 - y.1).abs() > 0.3)
    {
        return Some(format!(
            "it is sold {} x {} mm, and the footprint is {} x {} mm",
            x.0, x.1, y.0, y.1
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pairs from the shipped registry and the LCSC records of its parts.
    #[test]
    fn packages_that_are_the_same_agree() {
        for (sold, drawn) in [
            ("SOIC-8", "SOIC-8_3.9x4.9mm_P1.27mm"),
            ("SOP-16", "SOIC-16_3.9x9.9mm_P1.27mm"),
            ("SOT-223", "SOT-223-3_TabPin2"),
            ("SOT-25", "SOT-23-5"),
            ("SOT-23-5", "TSOT-23-5"),
            ("SOT-23", "SOT-23"),
            ("SOD-123W", "Nexperia_CFP3_SOD-123W"),
            ("DIP-28-300mil", "DIP-28_W7.62mm"),
            ("LQFP-48(7x7)", "LQFP-48_7x7mm_P0.5mm"),
            ("TQFN-36-EP(6x6)", "QFN-36-1EP_6x6mm_P0.5mm_EP3.7x3.7mm"),
            (
                "DFN-10-EP(2.6x2.6)",
                "DFN-10-1EP_2.6x2.6mm_P0.5mm_EP1.3x2.2mm",
            ),
            ("USON-10(1x2.5)", "USON-10_2.5x1.0mm_P0.5mm"),
            (
                "LGA-8(2x2.5)",
                "Bosch_LGA-8_2x2.5mm_P0.65mm_ClockwisePinNumbering",
            ),
            ("QFN-60-EP(7x7)", "QFN-60-1EP_7x7mm_P0.4mm_EP3.4x3.4mm"),
            ("TQFP-144(20x20)", "TQFP-144_20x20mm_P0.5mm"),
            ("AQFN-73-EP(7x7)", "Nordic_AQFN-73-1EP_7x7mm_P0.5mm"),
            ("TSOPII-54-10.2mm", "TSOP-II-54_22.2x10.16mm_P0.8mm"),
            ("SOIC-8-208mil", "SOIC-8_5.3x5.3mm_P1.27mm"),
            ("0603", "R_0603_1608Metric"),
            ("1812", "Fuse_1812_4532Metric"),
            ("Through Hole,P=2.54mm", "PinHeader_1x04_P2.54mm_Vertical"),
            ("SMD,25.5x18mm", "ESP32-WROOM-32"),
        ] {
            assert_eq!(package_disagreement(sold, drawn), None, "{sold} / {drawn}");
        }
    }

    /// Mismatches the LCSC numbers of shipped parts had.
    #[test]
    fn packages_that_differ_say_how() {
        assert_eq!(
            package_disagreement("TSSOP-16", "DIP-16_W7.62mm").as_deref(),
            Some("it is sold surface-mount, and the footprint is through-hole")
        );
        assert_eq!(
            package_disagreement("SOIC-28-300mil", "TSSOP-20_4.4x6.5mm_P0.65mm").as_deref(),
            Some("it is sold as SO, and the footprint is TSSOP")
        );
        assert_eq!(
            package_disagreement("SOIC-8-208mil", "SOIC-8_3.9x4.9mm_P1.27mm").as_deref(),
            Some("it is sold 5.3 mm wide, and the footprint is 3.9 mm wide")
        );
        assert_eq!(
            package_disagreement("SOT-23-6", "SOT-23-5").as_deref(),
            Some("it is sold with 6 pins, and the footprint has 5")
        );
        assert_eq!(
            package_disagreement("SOT-89", "SOT-223-3_TabPin2").as_deref(),
            Some("it is sold as SOT-89, and the footprint is SOT-223")
        );
        assert!(package_disagreement("0805", "C_0603_1608Metric").is_some());
        // The shipped BMP280 drew the BME280's footprint.
        assert_eq!(
            package_disagreement(
                "LGA-8(2x2.5)",
                "Bosch_LGA-8_2.5x2.5mm_P0.65mm_ClockwisePinNumbering"
            )
            .as_deref(),
            Some("it is sold 2 x 2.5 mm, and the footprint is 2.5 x 2.5 mm")
        );
    }

    #[test]
    fn a_name_that_says_nothing_is_no_evidence() {
        assert_eq!(package_shape("SMD"), None);
        assert_eq!(package_shape("Relay_SPDT_Omron_G5V-1"), None);
        assert_eq!(package_disagreement("SMD", "SOT-23"), None);
        assert_eq!(
            package_disagreement("CASE-D-7343-31(mm)", "SOT-223-3_TabPin2"),
            None
        );
    }
}
