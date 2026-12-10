// SPDX-License-Identifier: Apache-2.0

//! A board that declares an outline and a spacing gets the tuned layout: the
//! declared outline is kept, mounting holes sit on the edge, nothing overlaps
//! and each decoupling capacitor stays near its IC.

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

/// The BLDC control board on a 72 x 42 mm outline with a 1 mm spacing: 61
/// parts, hard edge hints on the connectors and corner holes.
fn tuned_board(outline: &str) -> Board {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tight_outline_control.synth");
    let source = std::fs::read_to_string(&path)
        .expect("read fixture")
        .replace(
            "outline 60mm x 32mm",
            &format!("outline {outline}\n  placement {{ spacing = 1.0mm }}"),
        );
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

fn tuned_placement() -> (Board, synth_place::Placement) {
    placement_on("72mm x 42mm")
}

fn placement_on(outline: &str) -> (Board, synth_place::Placement) {
    let board = tuned_board(outline);
    let (mut placement, fell_back) =
        synth_place::place_with_replace(&board).expect("replace places");
    assert!(!fell_back, "RePlAce fell back to the default path");
    // The export runs these two after the solve, in this order.
    synth_place::finish_outline(&board, &mut placement);
    synth_place::finish_layout(&board, &mut placement);
    (board, placement)
}

#[test]
fn the_declared_outline_is_kept_and_nothing_overlaps() {
    let (board, placement) = tuned_placement();
    let declared = board.outline.as_ref().expect("declared outline");
    assert_eq!(
        (
            placement.board_outline.width_nm(),
            placement.board_outline.height_nm()
        ),
        (declared.width.0, declared.height.0),
        "the outline grew past the declared size"
    );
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

#[test]
fn mounting_holes_sit_on_the_edge() {
    let (board, placement) = tuned_placement();
    let outline = placement.board_outline;
    let limit = mm_to_nm(3.6);
    let mut holes = 0;
    for placed in &placement.components {
        let Some(component) = board.component(placed.id) else {
            continue;
        };
        if component.kind != "mounting_hole" {
            continue;
        }
        holes += 1;
        let edge = (placed.center.x_nm - outline.min.x_nm)
            .min(outline.max.x_nm - placed.center.x_nm)
            .min(placed.center.y_nm - outline.min.y_nm)
            .min(outline.max.y_nm - placed.center.y_nm);
        assert!(
            edge <= limit,
            "{} sits {} nm from the nearest edge",
            component.refdes,
            edge
        );
    }
    assert_eq!(holes, 4, "the fixture has four corner holes");
}

#[test]
fn decoupling_capacitors_stay_near_their_ic() {
    let (board, placement) = tuned_placement();
    let by_id: std::collections::HashMap<_, _> = placement
        .components
        .iter()
        .map(|placed| (placed.id, courtyard(&board, placed)))
        .collect();
    let gap = |a: &Rect, b: &Rect| {
        let dx = (a.min.x_nm - b.max.x_nm).max(b.min.x_nm - a.max.x_nm);
        let dy = (a.min.y_nm - b.max.y_nm).max(b.min.y_nm - a.max.y_nm);
        dx.max(dy)
    };
    let mut checked = 0;
    // A decoupling capacitor sits on a supply net its IC also uses.
    for net in board
        .nets
        .iter()
        .filter(|net| net.name.contains("VDD") || net.name.contains("3V3"))
    {
        let ics: Vec<_> = net
            .endpoints
            .iter()
            .filter(|endpoint| {
                board
                    .component(endpoint.component)
                    .is_some_and(|component| {
                        !matches!(
                            component.kind.as_str(),
                            "resistor" | "capacitor" | "inductor" | "connector" | "mounting_hole"
                        )
                    })
            })
            .map(|endpoint| endpoint.component)
            .collect();
        for endpoint in &net.endpoints {
            let Some(component) = board.component(endpoint.component) else {
                continue;
            };
            if component.kind != "capacitor" || ics.is_empty() {
                continue;
            }
            let nearest = ics
                .iter()
                .map(|ic| gap(&by_id[&endpoint.component], &by_id[ic]))
                .min()
                .expect("an IC on the net");
            checked += 1;
            assert!(
                nearest <= mm_to_nm(5.0),
                "{} is {nearest} nm from the nearest IC on {}",
                component.refdes,
                net.name
            );
        }
    }
    assert!(checked > 0, "no decoupling capacitor was checked");
}

#[test]
fn the_tight_declared_outline_is_held_too() {
    // 64 x 36 mm is the control board's real outline; it must not grow.
    let (board, placement) = placement_on("64mm x 36mm");
    let declared = board.outline.as_ref().expect("declared outline");
    assert_eq!(
        (
            placement.board_outline.width_nm(),
            placement.board_outline.height_nm()
        ),
        (declared.width.0, declared.height.0),
        "the outline grew past the declared size"
    );
}

/// Parts a hard sidecar entry pins keep their origin through the finishing
/// passes: the clusters, the clamp and the levelling must route around them.
#[test]
fn hard_pinned_parts_do_not_move_in_the_finishing_passes() {
    let board = tuned_board("64mm x 36mm");
    let (start, fell_back) = synth_place::place_with_replace(&board).expect("replace places");
    assert!(!fell_back, "RePlAce fell back to the default path");

    let mut free = start.clone();
    synth_place::finish_outline(&board, &mut free);
    synth_place::finish_layout(&board, &mut free);
    let pinned: std::collections::HashSet<_> = start
        .components
        .iter()
        .filter(|before| {
            let kind = board.component(before.id).map_or("", |c| c.kind.as_str());
            !matches!(kind, "connector" | "jack" | "mounting_hole")
                && free
                    .components
                    .iter()
                    .any(|after| after.id == before.id && after.center != before.center)
        })
        .map(|before| before.id)
        .collect();
    assert!(
        pinned.len() >= 5,
        "the unpinned finish should move parts, moved {}",
        pinned.len()
    );

    let mut held = start.clone();
    synth_place::finish_outline_pinned(&board, &mut held, &pinned);
    synth_place::finish_layout_pinned(&board, &mut held, &pinned);
    for before in start.components.iter().filter(|p| pinned.contains(&p.id)) {
        let after = held
            .components
            .iter()
            .find(|p| p.id == before.id)
            .expect("part kept");
        assert_eq!(
            (after.center, after.rotation),
            (before.center, before.rotation),
            "{:?} moved although a hard sidecar entry pins it",
            before.id
        );
    }
}

/// A declared outline is the author's board (an enclosure, a mating stack).
/// When it cannot hold the parts, finishing never grows it: the placement
/// keeps the declared outline, and the check reports the parts outside.
#[test]
fn finishing_never_grows_a_declared_outline_that_cannot_hold_the_parts() {
    let (mut board, mut placement) = tuned_placement();
    // The parts were placed on 72 x 42 mm; declare a board half that size.
    let declared = board.outline.as_mut().expect("declared outline");
    declared.width.0 = mm_to_nm(40.0);
    declared.height.0 = mm_to_nm(20.0);
    synth_place::finish_outline(&board, &mut placement);
    synth_place::finish_layout(&board, &mut placement);
    assert_eq!(
        (
            placement.board_outline.width_nm(),
            placement.board_outline.height_nm()
        ),
        (mm_to_nm(40.0), mm_to_nm(20.0)),
        "the declared outline was replaced"
    );
}

/// Every part the declared-outline check holds to the edge clearance stays
/// inside it: a courtyard never reaches Edge.Cuts. Edge connectors and
/// mounting holes are meant to meet the edge.
#[test]
fn free_parts_keep_clear_of_the_declared_edge() {
    let (board, placement) = tuned_placement();
    let outline = placement.board_outline;
    for placed in &placement.components {
        let Some(component) = board.component(placed.id) else {
            continue;
        };
        if matches!(
            component.kind.as_str(),
            "connector" | "jack" | "mounting_hole"
        ) {
            continue;
        }
        let rect = courtyard(&board, placed);
        // The copper edge clearance the declared-outline check holds a free
        // part to.
        let inset = mm_to_nm(0.5);
        assert!(
            rect.min.x_nm >= outline.min.x_nm + inset
                && rect.min.y_nm >= outline.min.y_nm + inset
                && rect.max.x_nm <= outline.max.x_nm - inset
                && rect.max.y_nm <= outline.max.y_nm - inset,
            "{} reaches the edge: {rect:?} in {outline:?}",
            component.refdes
        );
    }
}
