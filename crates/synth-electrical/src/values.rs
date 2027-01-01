// SPDX-License-Identifier: Apache-2.0

//! Reading component values the way a source writes them.
//!
//! A resistor's value may put its multiplier where the decimal point goes
//! (`4k7` is 4.7 kohm, `100R` is 100 ohm), and a capacitor's too (`4u7` is
//! 4.7 uF). A voltage or power rating is read from a property such as
//! `voltage "16V"` or `power_rating "1/10W"`. Anything else reads as `None`:
//! a value Synth cannot read is reported, never guessed.

/// A number with an optional fraction written after a unit letter:
/// `("4", 'k', "7")` is 4.7 with multiplier k.
fn number(whole: &str, fraction: &str) -> Option<f64> {
    if fraction.is_empty() {
        whole.parse().ok()
    } else if whole.contains('.') {
        None
    } else {
        format!("{whole}.{fraction}").parse().ok()
    }
}

/// Where a number found at `pos` of `chars` starts: at a decimal point just
/// before it when that point follows no digit, so `.1uF` reads as 0.1 uF.
/// `None` when the digit is inside a number that starts earlier.
fn number_start(chars: &[(usize, char)], pos: usize) -> Option<usize> {
    let before = |i: usize| i.checked_sub(1).map(|j| chars[j].1);
    match before(pos) {
        Some(c) if c.is_ascii_digit() => None,
        Some('.') => match before(pos - 1) {
            Some(c) if c.is_ascii_digit() => None,
            _ => Some(chars[pos - 1].0),
        },
        _ => Some(chars[pos].0),
    }
}

/// The leading run of digits and at most one decimal point.
fn digits(text: &str) -> (&str, &str) {
    let mut seen_point = false;
    let end = text
        .char_indices()
        .find(|&(_, c)| {
            if c == '.' && !seen_point {
                seen_point = true;
                false
            } else {
                !c.is_ascii_digit()
            }
        })
        .map_or(text.len(), |(i, _)| i);
    (&text[..end], &text[end..])
}

/// A resistance in ohms: `330`, `4.7k`, `4k7`, `1M`, `100R`, `10k 1%`,
/// `2.2kohm`, `.47R`. `0R` and `0` are a 0 ohm link. `None` when the value
/// does not start with one.
pub fn resistance(value: &str) -> Option<f64> {
    let text = value.trim();
    let (whole, rest) = digits(text);
    if whole.is_empty() || whole == "." {
        return None;
    }
    let mut chars = rest.chars();
    let (multiplier, after) = match chars.next() {
        Some('k' | 'K') => (1e3, chars.as_str()),
        Some('M') => (1e6, chars.as_str()),
        Some('m') => (1e-3, chars.as_str()),
        Some('R' | 'r') => (1.0, chars.as_str()),
        _ => (1.0, rest),
    };
    let (fraction, tail) = digits(after);
    if fraction.contains('.') {
        return None;
    }
    let unit = tail.trim_start();
    let lower = unit.to_ascii_lowercase();
    let unit_len = if lower.starts_with("ohms") {
        4
    } else if lower.starts_with("ohm") {
        3
    } else if unit.starts_with('\u{3a9}') {
        '\u{3a9}'.len_utf8()
    } else {
        0
    };
    let tail = if unit_len == 0 {
        tail
    } else {
        &unit[unit_len..]
    };
    // What follows must be a separator: `10k 1%`, `10k,` or nothing.
    if !(tail.is_empty() || tail.starts_with([' ', ','])) {
        return None;
    }
    let ohms = number(whole, fraction)? * multiplier;
    (ohms >= 0.0 && ohms.is_finite()).then_some(ohms)
}

/// A capacitance in farads, found anywhere in the value: `100nF`,
/// `10uF 25V`, `4u7`, `2n2`, `1p5`, `.1uF`.
pub fn capacitance(value: &str) -> Option<f64> {
    let chars: Vec<(usize, char)> = value.char_indices().collect();
    for (pos, &(_, c)) in chars.iter().enumerate() {
        if !c.is_ascii_digit() {
            continue;
        }
        let Some(start) = number_start(&chars, pos) else {
            continue;
        };
        let (whole, rest) = digits(&value[start..]);
        let rest = rest.trim_start();
        let mut chars = rest.chars();
        let multiplier = match chars.next() {
            Some('p' | 'P') => 1e-12,
            Some('n' | 'N') => 1e-9,
            Some('u' | 'U' | '\u{b5}' | '\u{3bc}') => 1e-6,
            Some('m' | 'M') => 1e-3,
            _ => continue,
        };
        let (fraction, _) = digits(chars.as_str());
        if let Some(n) = number(whole, fraction) {
            return Some(n * multiplier);
        }
    }
    None
}

/// A voltage in volts written with a `V` that ends a word: `25V`,
/// `100uF 25V`, `6.3 V`, `.5V`. `3V3` is not one: the `V` is a decimal
/// point.
pub fn voltage(value: &str) -> Option<f64> {
    let chars: Vec<(usize, char)> = value.char_indices().collect();
    for (pos, &(_, c)) in chars.iter().enumerate() {
        if !c.is_ascii_digit() {
            continue;
        }
        let Some(start) = number_start(&chars, pos) else {
            continue;
        };
        let (whole, rest) = digits(&value[start..]);
        let rest = rest.trim_start();
        let mut it = rest.chars();
        if !matches!(it.next(), Some('V' | 'v')) {
            continue;
        }
        if it.next().is_some_and(char::is_alphanumeric) {
            continue;
        }
        if let Ok(volts) = whole.parse::<f64>() {
            return Some(volts);
        }
    }
    None
}

/// A power in watts: `0.1W`, `250mW`, `1/10W`.
pub fn power(value: &str) -> Option<f64> {
    let text = value.trim();
    if let Some((a, b)) = text.split_once('/') {
        let a: f64 = a.trim().parse().ok()?;
        let b = b.trim();
        let (den, rest) = digits(b);
        if !rest.trim().eq_ignore_ascii_case("w") {
            return None;
        }
        let den: f64 = den.parse().ok()?;
        return (den > 0.0).then_some(a / den);
    }
    let (whole, rest) = digits(text);
    let n: f64 = whole.parse().ok()?;
    match rest.trim() {
        "W" | "w" => Some(n),
        "mW" | "mw" => Some(n * 1e-3),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Option<f64>, b: f64) -> bool {
        a.is_some_and(|a| (a - b).abs() <= b.abs() * 1e-9)
    }

    #[test]
    fn resistances_read_the_way_the_source_writes_them() {
        assert!(close(resistance("4k7"), 4700.0));
        assert!(close(resistance("44.2k"), 44_200.0));
        assert!(close(resistance("1M"), 1e6));
        assert!(close(resistance("100R"), 100.0));
        assert!(close(resistance("10k 1%"), 10_000.0));
        assert!(close(resistance("330"), 330.0));
        assert!(close(resistance("2.2kohm"), 2200.0));
        assert!(close(resistance("1R5"), 1.5));
        assert_eq!(resistance("abc"), None);
        assert_eq!(resistance("a lot"), None);
        assert_eq!(resistance("600R@100MHz"), None);
        assert!(close(resistance(".47R"), 0.47));
        assert!(close(resistance(".1k"), 100.0));
    }

    #[test]
    fn a_zero_ohm_link_reads_as_zero() {
        assert_eq!(resistance("0R"), Some(0.0));
        assert_eq!(resistance("0"), Some(0.0));
        assert_eq!(resistance("0 ohm"), Some(0.0));
    }

    #[test]
    fn a_leading_decimal_point_is_part_of_the_number() {
        assert!(close(capacitance(".1uF"), 1e-7));
        assert!(close(capacitance("C .47uF 16V"), 4.7e-7));
        assert!(close(voltage(".5V"), 0.5));
        assert!(close(capacitance("0.1uF"), 1e-7));
        assert!(close(capacitance("10uF"), 1e-5));
    }

    #[test]
    fn capacitances_read_with_the_unit_as_the_decimal_point() {
        assert!(close(capacitance("2.2nF"), 2.2e-9));
        assert!(close(capacitance("10uF 25V"), 1e-5));
        assert!(close(capacitance("4u7"), 4.7e-6));
        assert!(close(capacitance("2n2"), 2.2e-9));
        assert!(close(capacitance("1p5"), 1.5e-12));
        assert!(close(capacitance("100nF"), 1e-7));
        assert!(close(capacitance("10uf"), 1e-5));
        assert_eq!(capacitance("ten"), None);
    }

    #[test]
    fn voltages_and_powers_read_from_ratings() {
        assert_eq!(voltage("100uF 25V"), Some(25.0));
        assert_eq!(voltage("6.3V"), Some(6.3));
        assert_eq!(voltage("3V3"), None);
        assert_eq!(voltage("10uF"), None);
        assert!(close(power("1/10W"), 0.1));
        assert!(close(power("250mW"), 0.25));
        assert!(close(power("0.1W"), 0.1));
        assert_eq!(power("lots"), None);
    }
}
