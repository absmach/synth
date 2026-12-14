// SPDX-License-Identifier: Apache-2.0

//! BUG-021: the placer and its keepout counter must read the same circle the
//! exporter writes, whether it is pinned with `at x y` or bound to a component
//! with `anchor "REFDES"`.
//!
//! The circle geometry here is computed from the declaration, not through the
//! placer's resolver, so these tests fail when the resolver ignores a field.

use std::path::{Path, PathBuf};

use synth_geometry::{Point, Rect, mm_to_nm};
use synth_ir::{Board, ComponentId};
use synth_place::Placement;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root")
}

fn load_board(source: &str) -> Board {
    let file = "keepout.synth".to_string();
    let parse = synth_parser::parse(source, file.clone());
    assert!(
        !parse.has_errors(),
        "fixture must parse: {:?}",
        parse.diagnostics
    );
    let registry_dir = workspace_root().join("registry").join("parts");
    let registry = synth_registry::load_dir(&registry_dir).expect("registry loads");
    let board = synth_ir::lower(parse.ast.as_ref().expect("parse ok"), &registry, &file)
        .board
        .expect("board lowered");
    assert!(!board.keepouts.is_empty(), "fixture declares a keepout");
    board
}

/// The courtyard rectangle the validator and the exporter reason about.
fn courtyard_rect(board: &Board, placement: &Placement, id: ComponentId) -> Rect {
    let component = board.component(id).expect("component");
    let placed = placement
        .components
        .iter()
        .find(|placed| placed.id == id)
        .expect("component is placed");
    let (width_mm, height_mm) = component.part.as_ref().map_or_else(
        || synth_place::fallback_courtyard(&component.kind),
        |part| synth_layout::pcb_courtyard_geometry_for_part(part).1,
    );
    let (width_mm, height_mm) = if placed.rotation.swaps_extents() {
        (height_mm, width_mm)
    } else {
        (width_mm, height_mm)
    };
    Rect::from_center_half_extents(
        placed.center,
        mm_to_nm(width_mm) / 2,
        mm_to_nm(height_mm) / 2,
    )
}

/// True when any part of `rect` lies inside the circle.
fn reaches_circle(rect: Rect, centre: Point, radius_nm: i64) -> bool {
    let nearest_x = centre.x_nm.clamp(rect.min.x_nm, rect.max.x_nm);
    let nearest_y = centre.y_nm.clamp(rect.min.y_nm, rect.max.y_nm);
    let dx = i128::from(nearest_x - centre.x_nm);
    let dy = i128::from(nearest_y - centre.y_nm);
    dx * dx + dy * dy < i128::from(radius_nm) * i128::from(radius_nm)
}

/// A declared `at` coordinate is the constraint: the placer must keep every
/// courtyard out of that circle.
#[test]
fn an_explicit_at_keepout_keeps_every_courtyard_out() {
    let board = load_board(
        r#"board "at_r_center" {
  layers 2
  outline 60mm x 30mm
  component R1: resistor "r_generic_0603" value "1k"
  component R2: resistor "r_generic_0603" value "1k"
  net "N" { R1.p1 R2.p1 }
  net "GND" { R1.p2 R2.p2 }
  keepout z { radius 3mm at 34.5mm 19.5mm }
}"#,
    );
    let placement = synth_place::place(&board).expect("placement succeeds");

    let centre = Point::new(mm_to_nm(34.5), mm_to_nm(19.5));
    let radius_nm = mm_to_nm(3.0);
    for component in &board.components {
        let rect = courtyard_rect(&board, &placement, component.id);
        assert!(
            !reaches_circle(rect, centre, radius_nm),
            "`{}` courtyard reaches into the declared keepout at (34.5, 19.5) r 3 mm: {rect:?}",
            component.refdes
        );
    }
    assert_eq!(
        synth_place::keepout_overlap_count(&board, &placement),
        0,
        "the crate's own count must agree with the placement"
    );
}

/// `anchor "U2"` centres the zone on U2, not on the middle of the board: the
/// counter must not invent an overlap the exported zone does not have.
#[test]
fn an_anchored_keepout_is_centred_on_its_anchor() {
    let board = load_board(
        r#"board "anchor_attr" {
  layers 2
  outline 60mm x 30mm
  component U1: mcu "rp2350"
  component U2: connector "header_1x4"
  keepout z { radius 8mm anchor "U2" }
}"#,
    );
    let placement = synth_place::place(&board).expect("placement succeeds");

    let anchor = board
        .components
        .iter()
        .find(|component| component.refdes == "U2")
        .expect("U2 exists");
    let anchor_centre = placement
        .components
        .iter()
        .find(|placed| placed.id == anchor.id)
        .expect("U2 is placed")
        .center;
    for component in &board.components {
        if component.id == anchor.id {
            continue;
        }
        let rect = courtyard_rect(&board, &placement, component.id);
        assert!(
            !reaches_circle(rect, anchor_centre, mm_to_nm(8.0)),
            "`{}` courtyard reaches into the zone anchored to U2 at {anchor_centre:?}: {rect:?}",
            component.refdes
        );
    }
    assert_eq!(
        synth_place::keepout_overlap_count(&board, &placement),
        0,
        "the zone is centred on U2, not on the middle of the board"
    );
}
