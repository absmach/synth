//! Footprint copies that carry part of their part's turn.
//!
//! A placement holds quarter turns only. A part imported at another angle is
//! placed at the nearest one, and its own footprint copy is turned by the
//! rest, so that Synth has every pad where the board has it. The copy says by
//! how much, and what leaves Synth, the board file and the assembly files,
//! has the part's real angle.

use crate::pcb::{add_footprint_angle_to_pads, balanced_close};
use crate::project_import::turn_footprint_body;

/// How the property that holds the turn begins.
const MARK: &str = "(property \"Synth turn\" \"";

/// `body`, turned by `degrees` in the footprint's own frame, with a note of it.
pub(crate) fn mark(body: &str, degrees: f64) -> String {
    format!(
        "\t{MARK}{degrees}\" (at 0 0 0) (layer \"F.Fab\") (hide yes))\n{}",
        body.trim_start_matches('\n')
    )
}

/// The turn noted in a footprint, in degrees, or 0.
pub(crate) fn turn_of(body: &str) -> f64 {
    find(body).map_or(0.0, |(_, _, degrees)| degrees)
}

/// The footprint as it was before it was turned, without the note, and the
/// turn it had.
pub(crate) fn undone(body: &str) -> (String, f64) {
    let Some((start, end, degrees)) = find(body) else {
        return (body.to_string(), 0.0);
    };
    let body = format!("{}{}", body[..start].trim_end(), &body[end..]);
    let body = turn_footprint_body(&body, -degrees);
    (add_footprint_angle_to_pads(&body, -degrees), degrees)
}

/// A point of a footprint after the footprint is turned by `degrees`.
pub(crate) fn turned((x, y): (f64, f64), degrees: f64) -> (f64, f64) {
    if degrees == 0.0 {
        return (x, y);
    }
    let (sin, cos) = degrees.to_radians().sin_cos();
    (x * cos + y * sin, -x * sin + y * cos)
}

fn find(body: &str) -> Option<(usize, usize, f64)> {
    let start = body.find(MARK)?;
    let end = balanced_close(body, start)?;
    let value = &body[start + MARK.len()..end];
    let degrees = value[..value.find('"')?].parse().ok()?;
    Some((start, end, degrees))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_marked_copy_is_turned_back_to_what_it_was() {
        let plain =
            "\t(pad \"1\" smd rect (at 1 2 90) (size 1 2))\n\t(fp_line (start 0 1) (end 3 4))";
        let copy = add_footprint_angle_to_pads(&turn_footprint_body(plain, 30.0), 30.0);
        let copy = mark(&copy, 30.0);
        assert!((turn_of(&copy) - 30.0).abs() < 1e-9);
        let (back, degrees) = undone(&copy);
        assert!((degrees - 30.0).abs() < 1e-9);
        assert_eq!(back.trim(), plain.trim());
    }

    #[test]
    fn an_unmarked_footprint_is_left_alone() {
        let plain = "(footprint \"R\"\n\t(pad \"1\" smd rect (at 1 2) (size 1 2)))";
        assert_eq!(undone(plain), (plain.to_string(), 0.0));
    }
}
