// SPDX-License-Identifier: Apache-2.0

//! A declared outline the first-fit default cannot pack must still reach
//! RePlAce, which packs by density.

use std::fmt::Write as _;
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
    board_from_source(
        &std::fs::read_to_string(&path).expect("read fixture"),
        &path.display().to_string(),
    )
}

fn board_from_source(source: &str, file: &str) -> Board {
    let file = file.to_string();
    let parse = synth_parser::parse(source, file.clone());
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

    // The declared outline is the author's board: the result keeps it, it is
    // not replaced by a fitted one.
    let declared = board.outline.as_ref().expect("declared outline");
    let declared_rect = Rect::new(
        synth_geometry::Point::new(0, 0),
        synth_geometry::Point::new(declared.width.0, declared.height.0),
    );
    assert_eq!(
        placement.board_outline, declared_rect,
        "the declared outline was replaced by a fitted one"
    );

    let rects: Vec<Rect> = placement
        .components
        .iter()
        .map(|placed| courtyard(&board, placed))
        .collect();
    let inset = mm_to_nm(0.5);
    for (placed, rect) in placement.components.iter().zip(&rects) {
        let component = board.component(placed.id).expect("component");
        // Edge connectors and mounting holes may sit on the edge; every other
        // part keeps the copper edge clearance.
        let flush = matches!(component.kind.as_str(), "connector" | "jack")
            && component.placement_hint.as_ref().is_some_and(|hint| {
                hint.priority == synth_ir::PlacementPriority::Hard && hint.edge.is_some()
            });
        let margin = if flush || component.kind == "mounting_hole" {
            0
        } else {
            inset
        };
        assert!(
            rect.min.x_nm >= declared_rect.min.x_nm + margin
                && rect.max.x_nm <= declared_rect.max.x_nm - margin
                && rect.min.y_nm >= declared_rect.min.y_nm + margin
                && rect.max.y_nm <= declared_rect.max.y_nm - margin,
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

/// A declared-outline board with one connector and `probes` test points, enough
/// of them that the top side fills and the placer puts some on the back. 36 on
/// 30 x 20 mm is a count where a side-blind overlap check rejects the result.
fn probe_board(probes: usize, outline: &str) -> Board {
    let mut src = format!(
        "board \"two_sided\" {{\n  layers 2\n  outline {outline}\n  component J1: connector \"header_1x4\" {{ placement_hint {{ edge: left priority: hard }} }}\n"
    );
    for i in 1..=probes {
        let _ = write!(
            src,
            "  component TP{i}: testpoint \"testpoint_pad_1_5\"\n  connect J1.p1 -> TP{i}.p1 as \"N{i}\"\n"
        );
    }
    src += "}\n";
    board_from_source(&src, "two_sided.synth")
}

/// Probes the placer puts on the back may sit under a top part. The solve's
/// final overlap check follows the review's side rule, so a legal two-sided
/// placement on a declared outline is kept, not sent to the fallback.
#[test]
fn a_two_sided_placement_on_a_declared_outline_is_kept() {
    let board = probe_board(36, "30mm x 20mm");
    let (placement, fell_back) = synth_place::place_with_replace(&board).expect("replace places");
    assert!(!fell_back, "a two-sided placement was sent to the fallback");
    assert!(
        placement
            .components
            .iter()
            .any(|placed| placed.layer == synth_geometry::Layer::Bottom),
        "no probe is on the bottom any more; crowd the top side again"
    );
    let declared = board.outline.as_ref().expect("declared outline");
    assert_eq!(
        placement.board_outline,
        Rect::new(
            synth_geometry::Point::new(0, 0),
            synth_geometry::Point::new(declared.width.0, declared.height.0),
        ),
        "the declared outline was replaced"
    );
}

/// An unhinted connector that a net reaches is docked on an edge by the
/// default rules, with its courtyard past the edge. The final edge check must
/// accept that dock, not send the board to the fallback. The estop bench
/// monitor has such a connector (J1) on a declared 60 x 40 mm outline.
#[test]
fn an_unhinted_connector_docked_on_the_edge_is_kept() {
    let path =
        workspace_root().join("qualification/class-d/estop-negative/estop_experimental.synth");
    let board = board_from_source(
        &std::fs::read_to_string(&path).expect("read estop board"),
        &path.display().to_string(),
    );
    let (_, fell_back) = synth_place::place_with_replace(&board).expect("replace places");
    assert!(
        !fell_back,
        "the docked connector sent the board to the fallback"
    );
}
