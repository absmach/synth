// SPDX-License-Identifier: Apache-2.0

//! Flow readings: do the links between review groups cross, and is a
//! high-speed connector still near the IC at the other end of its pair.

use std::path::{Path, PathBuf};

use synth_geometry::{Layer, Point, Rect, Rotation, mm_to_nm};
use synth_ir::Board;
use synth_place::{ComponentPlacement, Placement, judge};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root")
}

fn board_from_source(source: &str, file: &str) -> Board {
    let file = file.to_string();
    let parse = synth_parser::parse(source, file.clone());
    let registry = synth_registry::load_dir(&workspace_root().join("registry").join("parts"))
        .expect("registry loads");
    synth_ir::lower(parse.ast.as_ref().expect("parse ok"), &registry, &file)
        .board
        .expect("board lowered")
}

fn placed(id: synth_ir::ComponentId, x_mm: f64, y_mm: f64) -> ComponentPlacement {
    ComponentPlacement {
        id,
        center: Point::new(mm_to_nm(x_mm), mm_to_nm(y_mm)),
        rotation: Rotation::Zero,
        layer: Layer::Top,
    }
}

fn row<'a>(report: &'a synth_place::PlacementJudgement, key: &str) -> &'a synth_place::JudgeMetric {
    report
        .metrics
        .iter()
        .find(|row| row.key == key)
        .unwrap_or_else(|| panic!("missing metric {key}: {:?}", report.metrics))
}

/// Four groups on a square, linked A-B, B-C, C-D, D-A.
fn ring_board() -> Board {
    board_from_source(
        r#"board "ring" { layers 2
            group "A" { component R1: resistor "r_generic_0603" value "1k" }
            group "B" { component R2: resistor "r_generic_0603" value "1k" }
            group "C" { component R3: resistor "r_generic_0603" value "1k" }
            group "D" { component R4: resistor "r_generic_0603" value "1k" }
            connect R1.p1 -> R2.p1
            connect R2.p2 -> R3.p1
            connect R3.p2 -> R4.p1
            connect R4.p2 -> R1.p2
        }"#,
        "ring.synth",
    )
}

fn ring_placement(board: &Board, swap_b_and_c: bool) -> Placement {
    let id = |refdes: &str| {
        board
            .components
            .iter()
            .find(|component| component.refdes == refdes)
            .expect("component")
            .id
    };
    let b = if swap_b_and_c {
        (15.0, 15.0)
    } else {
        (15.0, 5.0)
    };
    let c = if swap_b_and_c {
        (15.0, 5.0)
    } else {
        (15.0, 15.0)
    };
    Placement {
        board_outline: Rect::new(Point::new(0, 0), Point::new(mm_to_nm(30.0), mm_to_nm(30.0))),
        components: vec![
            placed(id("R1"), 5.0, 5.0),
            placed(id("R2"), b.0, b.1),
            placed(id("R3"), c.0, c.1),
            placed(id("R4"), 5.0, 15.0),
        ],
    }
}

#[test]
fn two_linked_groups_swapped_cross_once() {
    let board = ring_board();
    let straight = ring_placement(&board, false);
    let swapped = ring_placement(&board, true);
    let before = swapped.clone();

    assert_eq!(
        row(&judge(&board, &straight), "link_crossings").measured,
        0.0
    );

    let report = judge(&board, &swapped);
    assert_eq!(row(&report, "link_crossings").measured, 1.0, "{report:?}");
    assert_eq!(swapped, before, "the judge must not move the placement");
}

/// known_gap: `hs_connector_reach` takes the nearest connector-to-IC pair on
/// a declared pair, so a second, far connector on the same pair is masked.
/// Per-connector reach is the fix if pass-through pairs are ever declared.
#[test]
fn known_gap_a_far_second_connector_is_masked_by_the_nearer_one() {
    let board = board_from_source(
        r#"board "hs_multi" { layers 2
            component J1: connector "usb_c_receptacle"
            component J2: connector "usb_c_receptacle"
            component U1: mcu "rp2350"
            connect J1.dp -> U1.usb_dp as "USB_DP"
            connect J2.dp -> U1.usb_dp as "USB_DP"
            connect J1.dn -> U1.usb_dn as "USB_DN"
            connect J2.dn -> U1.usb_dn as "USB_DN"
            diff_pair USB_DP USB_DN { }
        }"#,
        "hs_multi.synth",
    );
    let id = |refdes: &str| {
        board
            .components
            .iter()
            .find(|component| component.refdes == refdes)
            .expect("component")
            .id
    };
    let placement = Placement {
        board_outline: Rect::new(Point::new(0, 0), Point::new(mm_to_nm(50.0), mm_to_nm(20.0))),
        components: vec![
            placed(id("U1"), 10.0, 10.0),
            placed(id("J1"), 15.0, 10.0),
            placed(id("J2"), 40.0, 10.0),
        ],
    };

    let report = judge(&board, &placement);

    assert_eq!(
        row(&report, "hs_connector_reach").measured,
        5.0,
        "the near connector hides the far one: {report:?}"
    );
}

#[test]
fn a_high_speed_connector_twenty_mm_from_its_ic_reads_twenty_mm() {
    let board = board_from_source(
        r#"board "hs" { layers 2
            component J1: connector "usb_c_receptacle"
            component U1: mcu "rp2350"
            connect J1.dp -> U1.usb_dp as "USB_DP"
            connect J1.dn -> U1.usb_dn as "USB_DN"
            diff_pair USB_DP USB_DN { }
        }"#,
        "hs.synth",
    );
    let id = |refdes: &str| {
        board
            .components
            .iter()
            .find(|component| component.refdes == refdes)
            .expect("component")
            .id
    };
    let placement = Placement {
        board_outline: Rect::new(Point::new(0, 0), Point::new(mm_to_nm(40.0), mm_to_nm(40.0))),
        components: vec![placed(id("J1"), 5.0, 10.0), placed(id("U1"), 25.0, 10.0)],
    };
    let before = placement.clone();

    let report = judge(&board, &placement);

    assert_eq!(
        row(&report, "hs_connector_reach").measured,
        20.0,
        "{report:?}"
    );
    assert_eq!(row(&report, "hs_connector_reach").failures, 0);
    let description = synth_place::describe_placement(&board, &placement);
    assert!(
        description
            .functional_warnings
            .iter()
            .any(|warning| warning.contains("high-speed") && warning.contains("20.0 mm")),
        "{:?}",
        description.functional_warnings
    );
    assert_eq!(placement, before);
}
