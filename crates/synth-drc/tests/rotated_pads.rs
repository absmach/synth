//! E-008 judges pad copper where the fab receives it: a placed part's pads turn
//! with it. BUG-007: the pad branch of `check_courtyard_overlap` compared the
//! footprint-local pad offsets, so a rotated part was judged unrotated.
//!
//! Geometry of `r_generic_0603` (pads 0.8 x 0.95 mm at x = ±0.825, courtyard
//! 2.96 x 1.46 mm): R1 at (40, 40) rotation 0, R2 at 2.3 mm from it.
//! - R2 turned 90/270: its pads run along y, 0.6 mm from R1's, and its rotated
//!   courtyard (1.46 mm wide) clears R1's by 0.09 mm. Legal.
//! - R2 turned 180: its pads run along x, so at 2.3 mm along x the pads and the
//!   2.96 mm courtyards both collide; at 2.3 mm along y both clear.

use synth_drc::ManufacturerProfile;
use synth_geometry::{Layer, Point, Rect, Rotation, mm_to_nm};
use synth_ir::Board;
use synth_pcb::Routing;
use synth_place::{ComponentPlacement, Placement};

fn two_resistors() -> Board {
    let registry = synth_registry::load_dir(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("registry")
            .join("parts"),
    )
    .expect("seed registry must load");
    let source = "board \"b\" {\n  layers 2\n  \
                  component R1: resistor \"r_generic_0603\"\n  \
                  component R2: resistor \"r_generic_0603\"\n}\n";
    let parsed = synth_parser::parse(source, "rotated-pads.synth");
    synth_ir::lower(&parsed.ast.expect("ast"), &registry, "rotated-pads.synth")
        .board
        .expect("board")
}

/// The E-008 findings for R1 at (40, 40) turned by `r1_rotation` and R2 at
/// `r2_at` (mm) turned by `r2_rotation`, on an 80 mm board.
fn e008(r1_rotation: Rotation, r2_rotation: Rotation, r2_at: (f64, f64)) -> Vec<String> {
    e008_on(r1_rotation, r2_rotation, r2_at, Layer::Top)
}

/// As [`e008`], with R2 on `r2_layer`.
fn e008_on(
    r1_rotation: Rotation,
    r2_rotation: Rotation,
    r2_at: (f64, f64),
    r2_layer: Layer,
) -> Vec<String> {
    let board = two_resistors();
    let placement = Placement {
        board_outline: Rect::new(Point::new(0, 0), Point::new(mm_to_nm(80.0), mm_to_nm(80.0))),
        components: vec![
            ComponentPlacement {
                id: board.components[0].id,
                center: Point::new(mm_to_nm(40.0), mm_to_nm(40.0)),
                rotation: r1_rotation,
                layer: Layer::Top,
            },
            ComponentPlacement {
                id: board.components[1].id,
                center: Point::new(mm_to_nm(r2_at.0), mm_to_nm(r2_at.1)),
                rotation: r2_rotation,
                layer: r2_layer,
            },
        ],
    };
    synth_drc::check(
        &board,
        &placement,
        &Routing::default(),
        &ManufacturerProfile::jlc_standard(),
    )
    .violations
    .into_iter()
    .filter(|v| v.code == "E-SYNTH-DRC-008")
    .map(|v| v.message)
    .collect()
}

#[test]
fn a_quarter_turned_part_whose_pads_clear_its_neighbour_passes() {
    for rotation in [Rotation::Ninety, Rotation::TwoSeventy] {
        let found = e008(Rotation::Zero, rotation, (42.3, 40.0));
        assert!(
            found.is_empty(),
            "{rotation:?}: R2's pads run along y 0.6 mm from R1's and the \
             courtyards clear; got {found:?}"
        );
    }
}

#[test]
fn a_half_turned_part_clearing_its_neighbour_passes() {
    assert!(e008(Rotation::Zero, Rotation::OneEighty, (40.0, 42.3)).is_empty());
}

#[test]
fn the_same_pitch_turned_onto_a_neighbour_is_still_flagged() {
    for rotation in [Rotation::Ninety, Rotation::TwoSeventy] {
        let found = e008(rotation, rotation, (40.0, 42.3));
        assert!(
            found.iter().any(|m| m.contains("R1 and R2")),
            "{rotation:?}: both parts turned, R2's pads land on R1's; got {found:?}"
        );
    }
}

/// R2 on the bottom side is mirrored about the part's own y axis; a quarter
/// turn must still leave its pads clear of R1's.
#[test]
fn a_quarter_turned_part_on_the_bottom_side_passes() {
    for rotation in [Rotation::Ninety, Rotation::TwoSeventy] {
        let found = e008_on(Rotation::Zero, rotation, (42.3, 40.0), Layer::Bottom);
        assert!(found.is_empty(), "{rotation:?} on the bottom: {found:?}");
    }
}
