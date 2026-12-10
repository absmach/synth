// SPDX-License-Identifier: Apache-2.0

//! How far a resistor's, capacitor's or inductor's value may be from what is
//! marked on it.
//!
//! A board is built from parts as they come, not as they are marked: a 10 µF
//! capacitor of ±20 % holds anything from 8 to 12 µF. A board that only works
//! with every part at its marked value works on the bench and fails in a
//! batch. [`value_range`] gives each part's range, so a simulation can try the
//! board at its extremes.
//!
//! The range is the first of these that says:
//!
//! 1. the design: a `Tolerance` property (`1%`, `±5 %`, `+80%/-20%`), or a
//!    percent in the value (`10k 1%`);
//! 2. the part number: the tolerance letter of a Yageo or Panasonic chip
//!    resistor ([`mpn_tolerance`]);
//! 3. the part in the library: its `value_tolerance_pct`;
//! 4. an assumption by kind ([`ASSUMED_PCT`]), marked as one, for a generic
//!    part whose tolerance depends on what is bought.
//!
//! [`stated`] gives only the first three, for a check that must never assume.

use serde::{Deserialize, Serialize};

use crate::Component;

/// Percent either way assumed for a part that states no tolerance: what is
/// commonly sold for each kind when nothing tighter is asked for.
pub const ASSUMED_PCT: [(&str, f64); 3] =
    [("resistor", 5.0), ("capacitor", 20.0), ("inductor", 20.0)];

/// How far a part's value may be below and above its marked value.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ValueRange {
    /// Percent below the marked value.
    pub low_pct: f64,
    /// Percent above the marked value.
    pub high_pct: f64,
    /// Where the range comes from.
    pub from: RangeSource,
}

impl ValueRange {
    fn either_way(pct: f64, from: RangeSource) -> Self {
        Self {
            low_pct: pct,
            high_pct: pct,
            from,
        }
    }

    /// The larger of the two sides, as a fraction: `0.05` for ±5 %.
    #[must_use]
    pub fn widest(&self) -> f64 {
        self.low_pct.max(self.high_pct) / 100.0
    }
}

/// Where a part's [`ValueRange`] comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RangeSource {
    /// The design states it.
    Design,
    /// The tolerance letter of the part number.
    PartNumber,
    /// The part's entry in the library.
    Part,
    /// Nothing states it: the kind's usual tolerance is assumed.
    Assumed,
}

/// The part's kind: the library's when it has an entry, else the design's.
fn kind(component: &Component) -> &str {
    component
        .part
        .as_ref()
        .map_or(component.kind.as_str(), |part| part.kind.as_str())
}

/// The range of a resistor, capacitor or inductor, assumed by kind when
/// nothing states it. `None` for any other part.
#[must_use]
pub fn value_range(component: &Component) -> Option<ValueRange> {
    stated(component).or_else(|| {
        let kind = kind(component);
        ASSUMED_PCT
            .iter()
            .find(|(assumed, _)| *assumed == kind)
            .map(|(_, pct)| ValueRange::either_way(*pct, RangeSource::Assumed))
    })
}

/// The range the design, the part number or the library states, or `None`.
#[must_use]
pub fn stated(component: &Component) -> Option<ValueRange> {
    if let Some((low, high)) = component
        .properties
        .get("Tolerance")
        .and_then(|t| parse_range(t))
    {
        return Some(ValueRange {
            low_pct: low * 100.0,
            high_pct: high * 100.0,
            from: RangeSource::Design,
        });
    }
    if let Some(t) = component
        .value
        .as_deref()
        .and_then(|v| split_value_tolerance(v).1)
    {
        return Some(ValueRange::either_way(t * 100.0, RangeSource::Design));
    }
    let mpn = component
        .properties
        .get("mpn")
        .map(String::as_str)
        .or_else(|| component.part.as_ref().and_then(|p| p.mpn.as_deref()));
    if kind(component) == "resistor"
        && let Some(t) = mpn.and_then(mpn_tolerance)
    {
        return Some(ValueRange::either_way(t * 100.0, RangeSource::PartNumber));
    }
    component
        .part
        .as_ref()
        .and_then(|part| part.operating_conditions.as_ref())
        .and_then(|op| op.value_tolerance_pct)
        .filter(|pct| *pct > 0.0 && *pct < 100.0)
        .map(|pct| ValueRange::either_way(pct, RangeSource::Part))
}

/// Parse a percent tolerance such as `1%`, `0.1 %` or `±5%` into a fraction.
/// Anything without a percent sign, or not in (0, 100), is `None`.
#[must_use]
pub fn parse_tolerance(input: &str) -> Option<f64> {
    let s = input.trim();
    let s = s
        .strip_prefix("+/-")
        .unwrap_or(s)
        .trim_start_matches(['±', '+'])
        .trim();
    let number = s.strip_suffix('%')?.trim();
    let pct: f64 = number.parse().ok()?;
    (pct > 0.0 && pct < 100.0).then_some(pct / 100.0)
}

/// Parse a tolerance into the fractions below and above the marked value:
/// `5%` and `±5 %` are the same either way, `+80%/-20%` (or `-20/+80%`,
/// `+80% -20%`) is 20 % below and 80 % above. `None` when it is not one of
/// these, or a side is not in [0, 100).
#[must_use]
pub fn parse_range(input: &str) -> Option<(f64, f64)> {
    if let Some(t) = parse_tolerance(input) {
        return Some((t, t));
    }
    let s = input.trim();
    if !s.contains('%') {
        return None;
    }
    let mut low = None;
    let mut high = None;
    for part in s
        .split(['/', ' ', ','])
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        let number = part.trim_end_matches('%').trim();
        let (sign, digits) = number.split_at(number.chars().next()?.len_utf8());
        let pct: f64 = digits.trim().parse().ok()?;
        if !(0.0..100.0).contains(&pct) {
            return None;
        }
        match sign {
            "+" => high = Some(pct / 100.0),
            "-" | "−" => low = Some(pct / 100.0),
            _ => return None,
        }
    }
    Some((low?, high?))
}

/// Split a value string such as `10k 1%` into the value and an optional
/// tolerance. A value with no percent token returns itself and `None`.
#[must_use]
pub fn split_value_tolerance(value: &str) -> (String, Option<f64>) {
    let mut kept = Vec::new();
    let mut tol = None;
    let tokens: Vec<&str> = value.split_whitespace().collect();
    let mut i = 0;
    while i < tokens.len() {
        let token = tokens[i];
        // `1 %` splits the number from its sign.
        if tokens.get(i + 1) == Some(&"%")
            && let Some(t) = parse_tolerance(&format!("{token}%"))
        {
            tol = Some(t);
            i += 2;
            continue;
        }
        if let Some(t) = parse_tolerance(token) {
            tol = Some(t);
        } else {
            kept.push(token);
        }
        i += 1;
    }
    (kept.join(" "), tol)
}

/// The tolerance a chip-resistor MPN encodes, for the series whose code
/// letter is documented: Yageo `RC`/`RT`/`AC`/`AT` (`RC0603FR-0710KL`, the
/// letter after the size) and Panasonic `ERJ`/`ERA` (`ERJ-3EKF1002V`,
/// `ERA-3AEB103V`, the letter before the value code).
#[must_use]
pub fn mpn_tolerance(mpn: &str) -> Option<f64> {
    let upper = mpn.trim().to_ascii_uppercase();
    let letter = |c: char| -> Option<f64> {
        match c {
            'A' => Some(0.0005),
            'B' => Some(0.001),
            'C' => Some(0.0025),
            'D' => Some(0.005),
            'F' => Some(0.01),
            'G' => Some(0.02),
            'J' => Some(0.05),
            _ => None,
        }
    };
    for prefix in ["RC", "RT", "AC", "AT"] {
        if let Some(rest) = upper.strip_prefix(prefix) {
            // Four size digits, then the tolerance letter.
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if digits.len() == 4 {
                return rest.chars().nth(4).and_then(letter);
            }
        }
    }
    for prefix in ["ERJ-", "ERA-"] {
        if let Some(rest) = upper.strip_prefix(prefix) {
            // A size digit, a family code, then the letter before four or
            // five value digits and the packaging letter: `3EKF1002V`.
            let mut body: Vec<char> = rest.chars().collect();
            // Drop the trailing packaging letter, then the letter before the
            // value digits is the tolerance.
            if body.last().is_some_and(char::is_ascii_alphabetic) {
                body.pop();
            }
            let pos = body.iter().rposition(|c| !c.is_ascii_digit())?;
            let digits = body.len() - pos - 1;
            if (3..=5).contains(&digits) {
                return letter(body[pos]);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{component, part, passive_pin};

    fn passive(kind: &str) -> Component {
        component(
            0,
            "X1",
            part(kind, vec![passive_pin("1"), passive_pin("2")]),
        )
    }

    #[test]
    fn tolerances_are_read_in_every_usual_spelling() {
        assert_eq!(parse_range("5%"), Some((0.05, 0.05)));
        assert_eq!(parse_range("±1 %"), Some((0.01, 0.01)));
        assert_eq!(parse_range("+/-10%"), Some((0.1, 0.1)));
        assert_eq!(parse_range("+80%/-20%"), Some((0.2, 0.8)));
        assert_eq!(parse_range("-20/+80%"), Some((0.2, 0.8)));
        assert_eq!(parse_range("+80% -20%"), Some((0.2, 0.8)));
        assert_eq!(parse_range("tight"), None);
        assert_eq!(parse_range("150%"), None);
    }

    #[test]
    /// The design says first, then the part number, then the library; only
    /// when none says is the kind's usual tolerance assumed.
    fn the_range_comes_from_whatever_states_it_first() {
        let mut c = passive("capacitor");
        assert_eq!(
            value_range(&c),
            Some(ValueRange::either_way(20.0, RangeSource::Assumed))
        );
        assert_eq!(stated(&c), None, "an assumption is never stated");

        c.part.as_mut().unwrap().operating_conditions = Some(synth_registry::OperatingConditions {
            value_tolerance_pct: Some(10.0),
            ..Default::default()
        });
        assert_eq!(
            stated(&c),
            Some(ValueRange::either_way(10.0, RangeSource::Part))
        );

        c.value = Some("10uF 5%".into());
        assert_eq!(
            stated(&c),
            Some(ValueRange::either_way(5.0, RangeSource::Design))
        );

        c.properties.insert("Tolerance".into(), "+80%/-20%".into());
        let range = stated(&c).unwrap();
        assert_eq!(
            (range.low_pct, range.high_pct, range.from),
            (20.0, 80.0, RangeSource::Design)
        );
    }

    #[test]
    fn a_resistor_part_number_states_its_tolerance() {
        let mut r = passive("resistor");
        assert_eq!(value_range(&r).map(|v| v.from), Some(RangeSource::Assumed));
        r.properties.insert("mpn".into(), "RC0603FR-0710KL".into());
        let range = stated(&r).unwrap();
        assert_eq!(range.from, RangeSource::PartNumber);
        assert!((range.high_pct - 1.0).abs() < 1e-9);
    }

    #[test]
    fn a_part_with_no_value_has_no_range() {
        assert_eq!(value_range(&passive("led")), None);
    }
}
