// SPDX-License-Identifier: Apache-2.0

//! A declared outline the first-fit default cannot pack must still reach
//! RePlAce, which packs by density.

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

/// The 60 x 32 mm BLDC control board: 61 parts, hard edge hints on the
/// connectors and corner holes, and a declared outline.
fn tight_board() -> Board {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tight_outline_control.synth");
    let source = std::fs::read_to_string(&path).expect("read fixture");
    let file = path.display().to_string();
    let parse = synth_parser::parse(&source, file.clone());
    let ast = parse.ast.as_ref().expect("parse ok");
    let registry = synth_registry::load_dir(&workspace_root().join("registry").join("parts"))
        .expect("registry");
    let registry = synth_registry::load_user_overlay(
        registry,
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/parts"),
        false,
    )
    .expect("fixture parts")
    .registry;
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
fn replace_packs_an_outline_the_first_fit_default_cannot() {
    let board = tight_board();
    assert!(
        synth_place::place(&board).is_err(),
        "the default path no longer fails on this outline; pick a tighter fixture"
    );

    let (placement, fell_back) = synth_place::place_with_replace(&board).expect("replace places");
    assert!(!fell_back, "RePlAce fell back to the default path");

    // The declared outline is 60 x 32 mm. The auto-sized board is 84 x 67 mm,
    // so staying within a tenth of the declared size is what the fix buys.
    let declared = board.outline.as_ref().expect("declared outline");
    let (width, height) = (
        placement.board_outline.width_nm(),
        placement.board_outline.height_nm(),
    );
    assert!(
        width * 10 <= declared.width.0 * 11
            && height * 10 <= declared.height.0 * 11 + mm_to_nm(3.0) * 10,
        "outline {width} x {height} nm is far over the declared {} x {} nm",
        declared.width.0,
        declared.height.0
    );

    let rects: Vec<Rect> = placement
        .components
        .iter()
        .map(|placed| courtyard(&board, placed))
        .collect();
    for (placed, rect) in placement.components.iter().zip(&rects) {
        let outline = placement.board_outline;
        assert!(
            rect.min.x_nm >= outline.min.x_nm
                && rect.max.x_nm <= outline.max.x_nm
                && rect.min.y_nm >= outline.min.y_nm
                && rect.max.y_nm <= outline.max.y_nm,
            "{:?} is outside the declared outline",
            placed.id
        );
    }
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
