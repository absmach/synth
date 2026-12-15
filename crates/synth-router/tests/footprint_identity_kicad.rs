// SPDX-License-Identifier: Apache-2.0
//! The footprint-identity check against boards KiCad itself wrote.
//!
//! The fixtures were made with KiCad 10's `pcbnew` module: `baseline` holds a
//! SOT-23 (Q1) and a USB-C receptacle (J1). In `moved`, KiCad turned Q1 by 37
//! degrees and flipped it to the bottom with its own flip, and turned J1 a
//! quarter: the same parts, so nothing may be reported. In `mirrored`, Q1 was
//! flipped and its footprint then put back on `F.Cu` by editing the file, as
//! a model writing the board could: a mirror image on the top side, which no
//! real SOT-23 fits. In `flipped`, KiCad turned Q1 a quarter and flipped it
//! left-right, and flipped J1 top-bottom: KiCad's two flip directions.

// Pad coordinates are i64 nanometres, exact in f64 at board scale.
#![allow(clippy::cast_precision_loss)]

use std::path::PathBuf;

use synth_router::footprint_identity::changed_footprints;
use synth_router::pcb_read::PcbBoard;

fn fixture(name: &str) -> PcbBoard {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/footprint_identity")
        .join(format!("{name}.kicad_pcb"));
    let text = std::fs::read_to_string(&path).expect("fixture exists");
    PcbBoard::parse(&text).expect("fixture parses")
}

#[test]
fn parts_kicad_turned_and_flipped_are_the_same_parts() {
    let baseline = fixture("baseline");
    let moved = fixture("moved");
    assert!(
        moved
            .footprints
            .iter()
            .any(|f| f.reference == "Q1" && f.layer == "B.Cu"),
        "the fixture flips Q1 to the bottom"
    );
    assert_eq!(changed_footprints(&baseline, &moved), Vec::<String>::new());
    // Q1 turned a quarter and flipped left-right, J1 flipped top-bottom.
    assert_eq!(
        changed_footprints(&baseline, &fixture("flipped")),
        Vec::<String>::new()
    );
}

#[test]
fn a_part_mirrored_on_the_top_side_is_reported() {
    let reasons = changed_footprints(&fixture("baseline"), &fixture("mirrored"));
    assert_eq!(reasons.len(), 1, "{reasons:?}");
    assert!(reasons[0].starts_with("footprint Q1:"), "{reasons:?}");
    assert!(
        reasons[0].contains("mirrored while it stays"),
        "{reasons:?}"
    );
}

/// Rebuild each pad of `placed` from Synth's own convention, with the side
/// and turn the read-back found, and require it to land on KiCad's pad.
fn assert_frame_reproduces_pads(reference: &str, finished: &str) {
    use synth_geometry::Layer;
    let baseline = fixture("baseline");
    let board = fixture(finished);
    let original = baseline
        .footprints
        .iter()
        .find(|f| f.reference == reference)
        .unwrap();
    let placed = board
        .footprints
        .iter()
        .find(|f| f.reference == reference)
        .unwrap();
    let frame = synth_router::readback::placed_frame(original, placed);
    let rotation = synth_drc::finished::quarter_turn(frame.degrees)
        .unwrap_or_else(|| panic!("{reference} turned {} degrees", frame.degrees));
    let placement = synth_place::ComponentPlacement {
        id: synth_ir::ComponentId(0),
        center: frame.origin,
        rotation,
        layer: if frame.bottom {
            Layer::Bottom
        } else {
            Layer::Top
        },
    };
    assert_eq!(frame.bottom, placed.layer == "B.Cu", "{reference} side");
    for pad in &original.pads {
        // The baseline footprint is at 0 degrees on the top, so its pad
        // offsets are the footprint's local frame.
        let local_mm = (
            (pad.at.x_nm - original.at.x_nm) as f64 / 1e6,
            (pad.at.y_nm - original.at.y_nm) as f64 / 1e6,
        );
        let (dx, dy) = synth_place::footprint_board_offset(local_mm, &placement);
        let (x, y) = (frame.origin.x_nm + dx, frame.origin.y_nm + dy);
        let landed = placed.pads.iter().any(|p| {
            p.number == pad.number && (p.at.x_nm - x).abs() < 5_000 && (p.at.y_nm - y).abs() < 5_000
        });
        assert!(
            landed,
            "{reference} pad {} expected at ({x}, {y})",
            pad.number
        );
    }
}

#[test]
fn the_read_back_frame_reproduces_kicads_flips_in_both_directions() {
    // Q1: turned 90 degrees, then flipped left-right. J1: flipped top-bottom.
    assert_frame_reproduces_pads("Q1", "flipped");
    assert_frame_reproduces_pads("J1", "flipped");
    assert_frame_reproduces_pads("J1", "moved");
}
