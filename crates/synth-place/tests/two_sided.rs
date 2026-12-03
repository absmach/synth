// SPDX-License-Identifier: Apache-2.0

//! Balanced two-sided placement for a board that declares
//! `requires double_sided_assembly` (absmach/synth#540).

use std::fs;
use std::path::{Path, PathBuf};

use synth_geometry::Layer;
use synth_ir::Board;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root")
}

/// The fixture with `requires double_sided_assembly` added to its board block, or
/// as written when `double_sided` is false.
fn load(relative: &str, double_sided: bool) -> Board {
    let path = workspace_root().join(relative);
    let mut source = fs::read_to_string(&path).expect("read fixture");
    if double_sided {
        let start = source.find("board \"").expect("a board block");
        let brace = start + source[start..].find('{').expect("its opening brace");
        source.insert_str(brace + 1, "\n  requires double_sided_assembly\n");
    }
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

const FIXTURE: &str = "qualification/class-b/usb-uart/usb_uart.synth";

#[test]
fn the_requirement_is_read_from_the_source() {
    assert!(synth_place::two_sided::requested(&load(FIXTURE, true)));
    assert!(!synth_place::two_sided::requested(&load(FIXTURE, false)));
}

#[test]
fn a_double_sided_board_uses_both_sides_in_balance() {
    let board = load(FIXTURE, true);
    let placement = synth_place::place(&board).expect("places");
    let bottom = placement
        .components
        .iter()
        .filter(|placed| placed.layer == Layer::Bottom)
        .count();
    let top = placement.components.len() - bottom;
    assert!(
        top > 0 && bottom > 0,
        "{top} on top, {bottom} on the bottom"
    );
    // The split is by area, not by count: the two sides differ by no more than
    // the largest part that is not drilled through the board.
    let (top_mm2, bottom_mm2) = synth_place::two_sided::side_fill(&board, &placement);
    let total = top_mm2 + bottom_mm2;
    assert!(
        (top_mm2 - bottom_mm2).abs() <= 0.25 * total,
        "top {top_mm2:.0} mm2, bottom {bottom_mm2:.0} mm2"
    );
}

#[test]
fn no_two_courtyards_collide_on_a_shared_side() {
    let board = load(FIXTURE, true);
    let placement = synth_place::place(&board).expect("places");
    assert_eq!(
        synth_place::two_sided::overlapping_pairs(&board, &placement),
        Vec::<(String, String)>::new()
    );
}

#[test]
fn every_part_sits_inside_the_outline() {
    let board = load(FIXTURE, true);
    let placement = synth_place::place(&board).expect("places");
    for placed in &placement.components {
        assert!(
            placed.center.x_nm > placement.board_outline.min.x_nm
                && placed.center.x_nm < placement.board_outline.max.x_nm
                && placed.center.y_nm > placement.board_outline.min.y_nm
                && placed.center.y_nm < placement.board_outline.max.y_nm,
            "{placed:?}"
        );
    }
}

#[test]
fn the_same_board_places_the_same_way_every_time() {
    let board = load(FIXTURE, true);
    let first = synth_place::place(&board).expect("places");
    let second = synth_place::place(&board).expect("places");
    assert_eq!(first.components, second.components);
    assert_eq!(first.board_outline, second.board_outline);
}

#[test]
fn a_board_that_does_not_ask_is_not_split_across_the_sides() {
    let board = load(FIXTURE, false);
    let placement = synth_place::place(&board).expect("places");
    let on_bottom = placement
        .components
        .iter()
        .filter(|placed| placed.layer == Layer::Bottom)
        .count();
    let probes = board
        .components
        .iter()
        .filter(|component| component.kind == "testpoint")
        .count();
    assert!(
        on_bottom <= probes,
        "{on_bottom} on the bottom, {probes} test points"
    );
}
