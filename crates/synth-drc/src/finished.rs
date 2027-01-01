// SPDX-License-Identifier: Apache-2.0
//! The placement rules for a finished board that Synth did not lay out.
//!
//! A board a model (or a person) placed and routed in KiCad comes back as a
//! `.kicad_pcb`. Reading its parts back into a [`Placement`] lets it face the
//! same placement rules as a board Synth's own placer made: connectors facing
//! out of their edge and seated at the right depth, parts reached from
//! outside the product on an edge, module antennas at the edge, courtyards
//! apart, the EMC placement rules. Two more rules only a finished board needs:
//! the board fits the outline the design declares, and a part sits on the
//! bottom only when the design asks for double-sided assembly.
//!
//! The read-back itself (which side, which turn, from the pads) lives with the
//! footprint-identity check in `synth-router`; this module takes its result.

use synth_geometry::{Layer, Rotation};
use synth_ir::{Board, ProcessRequirement};
use synth_place::Placement;

use crate::Violation;

/// How much a finished board may exceed its declared outline, in mm: a fab's
/// edge rounding, not a bigger board.
pub const OUTLINE_TOLERANCE_MM: f64 = 0.1;

/// A finished board's placement, read back from its file.
#[derive(Debug, Clone, PartialEq)]
pub struct FinishedPlacement {
    /// Every part that sits at a quarter turn, as Synth's placement rules
    /// read it. The outline is the bounding box of the board's `Edge.Cuts`.
    pub placement: Placement,
    /// Parts turned by an angle that is not a quarter turn, with the angle in
    /// degrees. The rules that read a part's orientation cannot judge them,
    /// so they are absent from [`Self::placement`] and reported here.
    pub off_quarter: Vec<(String, f64)>,
    /// Parts whose courtyard the board's own file draws, so that KiCad's
    /// check of that file judges them.
    pub drawn_courtyards: std::collections::BTreeSet<String>,
}

/// Every placement finding on a finished board.
#[must_use]
pub fn check_finished_placement(board: &Board, finished: &FinishedPlacement) -> Vec<Violation> {
    let placement = &finished.placement;
    let mut violations = Vec::new();
    violations.extend(check_courtyards(board, finished));
    violations.extend(crate::rules::check_connector_orientation(board, placement));
    violations.extend(crate::rules::check_connector_depth(board, placement));
    violations.extend(crate::rules::check_edge_mount(board, placement));
    violations.extend(crate::rules::check_antenna_edge(board, placement));
    violations.extend(crate::emc::check_emc_placement(board, placement));
    violations.extend(check_off_quarter(board, &finished.off_quarter));
    violations.extend(check_bottom_side(board, placement));
    violations.extend(check_outline_size(board, placement));
    violations
}

/// Courtyards that meet, and pins that come through under a part on the other
/// side. Code: `E-SYNTH-DRC-008`.
///
/// Where the board's file draws both courtyards, KiCad judges them beside this,
/// on one side (`courtyards_overlap`) and through the board (`pth_inside_courtyard`
/// and `npth_inside_courtyard`), by their true shapes and with the design's
/// `override`s; the boxes round them, compared here, would only add overlaps
/// that are not there. A courtyard nobody gives is no ground to fault anything, and pads
/// that touch are KiCad's to find, which knows their nets and shapes.
fn check_courtyards(board: &Board, finished: &FinishedPlacement) -> Vec<Violation> {
    let known = |c: &synth_ir::Component| {
        c.part
            .as_ref()
            .is_some_and(|part| synth_layout::known_courtyard(part).is_some())
    };
    let drawn = |c: &synth_ir::Component| finished.drawn_courtyards.contains(&c.refdes);
    crate::rules::check_courtyards(board, &finished.placement, |a, b, _| {
        known(a) && known(b) && !(drawn(a) && drawn(b))
    })
}

/// A part that must face a board edge, turned so that it cannot.
fn check_off_quarter(board: &Board, off_quarter: &[(String, f64)]) -> Vec<Violation> {
    let mut violations = Vec::new();
    for (refdes, degrees) in off_quarter {
        let Some(dims) = board
            .components
            .iter()
            .find(|c| &c.refdes == refdes)
            .and_then(|c| c.part.as_ref())
            .and_then(|p| p.footprint_dimensions.as_ref())
        else {
            continue;
        };
        let (code, what) = if dims.edge_mount {
            (
                "E-SYNTH-DRC-031",
                "its opening cannot face out of a board edge",
            )
        } else if dims.antenna_face.is_some() {
            (
                "E-SYNTH-DRC-032",
                "its antenna end cannot meet a board edge",
            )
        } else {
            continue;
        };
        violations.push(Violation {
            code: code.to_string(),
            message: format!(
                "{refdes} is turned {degrees:.1} degrees, not a quarter turn, so {what}"
            ),
            witness: Vec::new(),
            nets: Vec::new(),
            components: vec![refdes.clone()],
            pos_mm: None,
            suggested_override: None,
        });
    }
    violations
}

/// A part on the bottom of a board whose design did not ask for double-sided
/// assembly. A single-pad footprint (a test point) is the exception: it has
/// nothing to assemble. Code: `E-SYNTH-PLACE-009`.
fn check_bottom_side(board: &Board, placement: &Placement) -> Vec<Violation> {
    if board
        .required_processes
        .contains(&ProcessRequirement::DoubleSidedAssembly)
    {
        return Vec::new();
    }
    placement
        .components
        .iter()
        .filter(|p| p.layer == Layer::Bottom)
        .filter_map(|p| board.component(p.id))
        .filter(|c| c.part.as_ref().is_none_or(|part| part.pins.len() > 1))
        .map(|c| Violation {
            code: "E-SYNTH-PLACE-009".to_string(),
            message: format!(
                "{} is on the bottom of the board, but the design does not ask for \
                 double-sided assembly; move it to the top, or declare \
                 `requires double_sided_assembly` if the board is meant to be built that way",
                c.refdes
            ),
            witness: Vec::new(),
            nets: Vec::new(),
            components: vec![c.refdes.clone()],
            pos_mm: None,
            suggested_override: None,
        })
        .collect()
}

/// A board larger than the outline its design declares. Code:
/// `E-SYNTH-BOARD-006`.
fn check_outline_size(board: &Board, placement: &Placement) -> Vec<Violation> {
    let Some(outline) = board.outline.as_ref() else {
        return Vec::new();
    };
    let rect = placement.board_outline;
    let width = synth_geometry::nm_to_mm(rect.max.x_nm - rect.min.x_nm);
    let height = synth_geometry::nm_to_mm(rect.max.y_nm - rect.min.y_nm);
    let (limit_w, limit_h) = (outline.width.to_mm(), outline.height.to_mm());
    if width <= limit_w + OUTLINE_TOLERANCE_MM && height <= limit_h + OUTLINE_TOLERANCE_MM {
        return Vec::new();
    }
    vec![Violation {
        code: "E-SYNTH-BOARD-006".to_string(),
        message: format!(
            "the board is {width:.2} x {height:.2} mm, larger than the {limit_w:.2} x {limit_h:.2} mm \
             outline the design declares"
        ),
        witness: Vec::new(),
        nets: Vec::new(),
        components: Vec::new(),
        pos_mm: None,
        suggested_override: None,
    }]
}

/// The quarter turn nearest `degrees`, if it is within half a degree of one.
#[must_use]
pub fn quarter_turn(degrees: f64) -> Option<Rotation> {
    let normal = degrees.rem_euclid(360.0);
    let nearest = (normal / 90.0).round() * 90.0;
    if (normal - nearest).abs() > 0.5 {
        return None;
    }
    Some(match nearest as i64 % 360 {
        90 => Rotation::Ninety,
        180 => Rotation::OneEighty,
        270 => Rotation::TwoSeventy,
        _ => Rotation::Zero,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use synth_geometry::{Point, Rect, mm_to_nm};
    use synth_place::ComponentPlacement;

    /// A module with its antenna end 12.75 mm above the origin, a USB-style
    /// connector reached from outside, a two-pin resistor and a one-pin test
    /// point. None names a KiCad footprint, so each courtyard is its declared
    /// body plus margin, centred on the origin.
    const PARTS: [(&str, &str); 4] = [
        (
            "module.synth.toml",
            "id = \"module\"\nkind = \"mcu\"\n\
             [footprint_dimensions]\nwidth_mm = 18.0\nheight_mm = 25.5\n\
             antenna_face = \"top\"\nantenna_plane_offset_mm = 12.75\n\
             [[pins]]\nname = \"gnd\"\nnumber = \"1\"\nelectrical_type = \"power_input\"\n\
             [[pins]]\nname = \"vdd\"\nnumber = \"2\"\nelectrical_type = \"power_input\"\n",
        ),
        (
            "jack.synth.toml",
            "id = \"jack\"\nkind = \"connector\"\n\
             [footprint_dimensions]\nwidth_mm = 9.0\nheight_mm = 7.0\n\
             mating_face = \"bottom\"\nedge_mount = true\n\
             [[pins]]\nname = \"vbus\"\nnumber = \"1\"\nelectrical_type = \"power_input\"\n",
        ),
        (
            "res.synth.toml",
            "id = \"res\"\nkind = \"resistor\"\n\
             [footprint_dimensions]\nwidth_mm = 1.6\nheight_mm = 0.8\n\
             [[pins]]\nname = \"a\"\nnumber = \"1\"\nelectrical_type = \"passive\"\n\
             [[pins]]\nname = \"b\"\nnumber = \"2\"\nelectrical_type = \"passive\"\n",
        ),
        (
            "tp.synth.toml",
            "id = \"tp\"\nkind = \"testpoint\"\n\
             [footprint_dimensions]\nwidth_mm = 1.5\nheight_mm = 1.5\n\
             [[pins]]\nname = \"p\"\nnumber = \"1\"\nelectrical_type = \"passive\"\n",
        ),
    ];

    fn design(extra: &str) -> Board {
        let registry = synth_registry::load_from_strs(&PARTS).expect("test parts load");
        let source = format!(
            "board \"b\" {{\n  layers 2\n{extra}\n  component U1: mcu \"module\"\n  \
             component J1: connector \"jack\"\n  component R1: resistor \"res\"\n  \
             component TP1: testpoint \"tp\"\n}}\n"
        );
        let parsed = synth_parser::parse(&source, "finished.synth");
        synth_ir::lower(&parsed.ast.expect("ast"), &registry, "finished.synth")
            .board
            .expect("board")
    }

    /// A 40 x 40 mm board with every part placed somewhere harmless except
    /// those `moves` names, as `(refdes, centre mm, rotation, layer)`.
    fn finished(board: &Board, moves: &[(&str, (f64, f64), Rotation, Layer)]) -> FinishedPlacement {
        let defaults = [
            ("U1", (20.0, 12.75), Rotation::Zero, Layer::Top),
            ("J1", (20.0, 40.0 - 3.5), Rotation::Zero, Layer::Top),
            ("R1", (10.0, 30.0), Rotation::Zero, Layer::Top),
            ("TP1", (30.0, 30.0), Rotation::Zero, Layer::Top),
        ];
        let components = defaults
            .iter()
            .map(|default| {
                let (refdes, (x, y), rotation, layer) = moves
                    .iter()
                    .find(|m| m.0 == default.0)
                    .copied()
                    .unwrap_or(*default);
                let id = board
                    .components
                    .iter()
                    .find(|c| c.refdes == refdes)
                    .expect("part")
                    .id;
                ComponentPlacement {
                    id,
                    center: Point::new(mm_to_nm(x), mm_to_nm(y)),
                    rotation,
                    layer,
                }
            })
            .collect();
        FinishedPlacement {
            placement: Placement {
                board_outline: Rect::new(
                    Point::new(0, 0),
                    Point::new(mm_to_nm(40.0), mm_to_nm(40.0)),
                ),
                components,
            },
            off_quarter: Vec::new(),
            drawn_courtyards: std::collections::BTreeSet::new(),
        }
    }

    fn codes(violations: &[Violation]) -> Vec<&str> {
        violations.iter().map(|v| v.code.as_str()).collect()
    }

    #[test]
    fn a_well_placed_board_has_no_finding() {
        let board = design("");
        assert_eq!(
            codes(&check_finished_placement(&board, &finished(&board, &[]))),
            Vec::<&str>::new()
        );
    }

    /// R1 and TP1 on one spot of one side.
    fn stacked(board: &Board) -> FinishedPlacement {
        finished(board, &[("TP1", (11.0, 30.0), Rotation::Zero, Layer::Top)])
    }

    #[test]
    fn courtyards_the_file_draws_are_left_to_kicad_and_the_rest_are_judged() {
        let board = design("");
        let mut placed = stacked(&board);
        let meets = vec!["E-SYNTH-DRC-008"];
        assert_eq!(codes(&check_finished_placement(&board, &placed)), meets);
        placed.drawn_courtyards.insert("R1".into());
        assert_eq!(codes(&check_finished_placement(&board, &placed)), meets);
        placed.drawn_courtyards.insert("TP1".into());
        assert!(check_finished_placement(&board, &placed).is_empty());
    }

    #[test]
    fn pins_through_the_board_are_left_to_kicad_where_the_file_draws_both_courtyards() {
        let board = design("  requires double_sided_assembly");
        let under_j1 = ("R1", (20.0, 36.5), Rotation::Zero, Layer::Bottom);
        let mut placed = finished(&board, &[under_j1]);
        placed.drawn_courtyards.insert("J1".into());
        let meets = vec!["E-SYNTH-DRC-008"];
        assert_eq!(codes(&check_finished_placement(&board, &placed)), meets);
        placed.drawn_courtyards.insert("R1".into());
        assert!(check_finished_placement(&board, &placed).is_empty());
    }

    #[test]
    fn a_part_nobody_gives_a_size_for_overlaps_nothing() {
        let mut board = design("");
        let placed = stacked(&board);
        let point = board.components.iter_mut().find(|c| c.refdes == "TP1");
        let part = point.and_then(|c| c.part.as_mut()).expect("part");
        part.footprint_dimensions = None;
        assert!(check_finished_placement(&board, &placed).is_empty());
    }

    #[test]
    fn an_antenna_end_inside_the_board_is_reported() {
        let board = design("");
        let moved = finished(&board, &[("U1", (20.0, 20.0), Rotation::Zero, Layer::Top)]);
        let violations = check_finished_placement(&board, &moved);
        assert_eq!(
            codes(&violations),
            vec!["E-SYNTH-DRC-032"],
            "{violations:?}"
        );
        assert!(
            violations[0].message.contains("7.25 mm inside the Top"),
            "{violations:?}"
        );
    }

    #[test]
    fn an_antenna_turned_or_flipped_to_another_edge_is_judged_there() {
        let board = design("");
        // Turned a half: the antenna end faces the bottom edge.
        let turned = finished(
            &board,
            &[
                ("U1", (20.0, 40.0 - 12.75), Rotation::OneEighty, Layer::Top),
                ("J1", (20.0, 3.5), Rotation::OneEighty, Layer::Top),
            ],
        );
        assert_eq!(
            codes(&check_finished_placement(&board, &turned)),
            Vec::<&str>::new()
        );
        // On the bottom side the footprint is mirrored across x, so the same
        // unturned antenna end faces the bottom edge too.
        let flipped = finished(
            &board,
            &[
                ("U1", (20.0, 40.0 - 12.75), Rotation::Zero, Layer::Bottom),
                ("J1", (20.0, 3.5), Rotation::OneEighty, Layer::Top),
            ],
        );
        let violations = check_finished_placement(&board, &flipped);
        // The module is on the bottom of a single-sided design.
        assert_eq!(
            codes(&violations),
            vec!["E-SYNTH-PLACE-009"],
            "{violations:?}"
        );
    }

    #[test]
    fn a_part_reached_from_outside_in_the_middle_of_the_board_is_reported() {
        let board = design("");
        let moved = finished(&board, &[("J1", (20.0, 26.0), Rotation::Zero, Layer::Top)]);
        let violations = check_finished_placement(&board, &moved);
        assert!(
            codes(&violations).contains(&"E-SYNTH-DRC-031"),
            "{violations:?}"
        );
    }

    #[test]
    fn courtyards_need_a_shared_face_but_drilled_parts_block_both() {
        let board = design("  requires double_sided_assembly");
        let overlaps = |position, layer| {
            let placed = finished(&board, &[("R1", position, Rotation::Zero, layer)]);
            check_finished_placement(&board, &placed)
                .iter()
                .any(|v| v.code == "E-SYNTH-DRC-008")
        };
        // Directly over the module on the same and opposite faces.
        assert!(overlaps((20.0, 12.75), Layer::Top));
        assert!(!overlaps((20.0, 12.75), Layer::Bottom));
        // J1 has no pad data, so keep the placer's conservative connector fallback.
        assert!(overlaps((20.0, 36.5), Layer::Bottom));
    }

    #[test]
    fn a_part_on_the_bottom_needs_double_sided_assembly_but_a_test_point_does_not() {
        let single = design("");
        let moves = [
            ("R1", (10.0, 30.0), Rotation::Zero, Layer::Bottom),
            ("TP1", (30.0, 30.0), Rotation::Zero, Layer::Bottom),
        ];
        let violations = check_finished_placement(&single, &finished(&single, &moves));
        assert_eq!(
            codes(&violations),
            vec!["E-SYNTH-PLACE-009"],
            "{violations:?}"
        );
        assert_eq!(violations[0].components, vec!["R1".to_string()]);
        let double = design("  requires double_sided_assembly");
        let violations = check_finished_placement(&double, &finished(&double, &moves));
        assert_eq!(codes(&violations), Vec::<&str>::new(), "{violations:?}");
    }

    #[test]
    fn a_board_larger_than_its_declared_outline_is_reported() {
        let board = design("  outline 35mm x 40mm");
        let violations = check_finished_placement(&board, &finished(&board, &[]));
        assert_eq!(
            codes(&violations),
            vec!["E-SYNTH-BOARD-006"],
            "{violations:?}"
        );
        let fits = design("  outline 40mm x 40mm");
        assert!(check_finished_placement(&fits, &finished(&fits, &[])).is_empty());
    }

    #[test]
    fn an_edge_part_turned_off_a_quarter_is_reported() {
        let board = design("");
        let mut placed = finished(&board, &[]);
        placed.off_quarter.push(("J1".to_string(), 37.0));
        placed.off_quarter.push(("R1".to_string(), 45.0));
        let violations = check_finished_placement(&board, &placed);
        assert_eq!(
            codes(&violations),
            vec!["E-SYNTH-DRC-031"],
            "{violations:?}"
        );
    }

    #[test]
    fn quarter_turns_are_recognised_within_half_a_degree() {
        assert_eq!(quarter_turn(0.3), Some(Rotation::Zero));
        assert_eq!(quarter_turn(-90.0), Some(Rotation::TwoSeventy));
        assert_eq!(quarter_turn(359.8), Some(Rotation::Zero));
        assert_eq!(quarter_turn(180.4), Some(Rotation::OneEighty));
        assert_eq!(quarter_turn(37.0), None);
    }
}
