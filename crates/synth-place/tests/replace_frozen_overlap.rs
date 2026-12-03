// SPDX-License-Identifier: Apache-2.0

//! RePlAce freezes connectors and mounting holes at their anchors. When a
//! connector's anchor overlaps a hole's, the legalizer cannot move either, so
//! the solve has to slide the connector clear first.

use std::path::{Path, PathBuf};

use synth_geometry::{Rect, mm_to_nm};
use synth_ir::Board;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root")
}

/// The USB-UART board with a declared 76 x 25 mm outline, a tenth over the
/// outline RePlAce fits for it. The connector `J4` and the mounting hole `H3`
/// land on overlapping anchors there.
fn tight_board() -> Board {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tight_usb_uart.synth");
    let source = std::fs::read_to_string(&path).expect("read fixture");
    let file = path.display().to_string();
    let parse = synth_parser::parse(&source, file.clone());
    let ast = parse.ast.as_ref().expect("parse ok");
    let registry = synth_registry::load_dir(&workspace_root().join("registry").join("parts"))
        .expect("registry");
    let loader = synth_ir::FsImportLoader {
        root: workspace_root(),
    };
    let resolved = synth_ir::resolve_imports(ast, &loader, &file);
    synth_ir::lower(&resolved.program, &registry, &file)
        .board
        .expect("board lowered")
}

fn courtyard(board: &Board, placed: &synth_place::ComponentPlacement) -> Rect {
    let (w_mm, h_mm) = board
        .component(placed.id)
        .and_then(|component| component.part.as_ref())
        .map_or((10.0, 10.0), |part| {
            synth_layout::pcb_courtyard_geometry_for_part(part).1
        });
    let (w, h) = (mm_to_nm(w_mm), mm_to_nm(h_mm));
    let (half_w, half_h) = if placed.rotation.swaps_extents() {
        (h / 2, w / 2)
    } else {
        (w / 2, h / 2)
    };
    Rect::from_center_half_extents(placed.center, half_w, half_h)
}

#[test]
fn an_overlapping_connector_and_hole_anchor_is_separated() {
    let board = tight_board();
    assert!(
        synth_place::place(&board).is_err(),
        "the default path no longer fails on this outline; pick a tighter fixture"
    );

    let (placement, fell_back) = synth_place::place_with_replace(&board).expect("replace places");
    assert!(!fell_back, "RePlAce fell back to the default path");

    let rects: Vec<Rect> = placement
        .components
        .iter()
        .map(|placed| courtyard(&board, placed))
        .collect();
    for first in 0..rects.len() {
        for second in (first + 1)..rects.len() {
            assert!(
                !rects[first].intersects(&rects[second]),
                "{:?} overlaps {:?}",
                placement.components[first].id,
                placement.components[second].id
            );
        }
    }
}
