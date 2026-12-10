// SPDX-License-Identifier: Apache-2.0

//! DFM readings: are identical parts in a group oriented alike.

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

#[test]
fn three_leds_with_one_turned_ninety_degrees_have_spread_one() {
    let board = board_from_source(
        r#"board "leds" { layers 2
            group "LEDS" {
                component D1: led "led_green_0603"
                component D2: led "led_green_0603"
                component D3: led "led_green_0603"
            }
        }"#,
        "leds.synth",
    );
    let id = |refdes: &str| {
        board
            .components
            .iter()
            .find(|component| component.refdes == refdes)
            .expect("component")
            .id
    };
    let placed = |refdes: &str, x_mm: f64, rotation: Rotation| ComponentPlacement {
        id: id(refdes),
        center: Point::new(mm_to_nm(x_mm), mm_to_nm(10.0)),
        rotation,
        layer: Layer::Top,
    };
    let placement = Placement {
        board_outline: Rect::new(Point::new(0, 0), Point::new(mm_to_nm(40.0), mm_to_nm(40.0))),
        components: vec![
            placed("D1", 10.0, Rotation::Zero),
            placed("D2", 20.0, Rotation::Zero),
            placed("D3", 30.0, Rotation::Ninety),
        ],
    };
    let before = placement.clone();

    let report = judge(&board, &placement);
    let row = report
        .metrics
        .iter()
        .find(|row| row.key == "orientation_spread")
        .unwrap_or_else(|| panic!("missing orientation_spread: {:?}", report.metrics));

    assert_eq!(row.measured, 1.0, "{report:?}");
    assert_eq!(row.failures, 0);
    assert_eq!(row.limit, None);
    assert_eq!(row.score, None);
    assert_eq!(placement, before);

    // One turned part in a group of three is a reading, not a warning.
    let description = synth_place::describe_placement(&board, &placement);
    assert!(
        !description
            .functional_warnings
            .iter()
            .any(|warning| warning.contains("orientation")),
        "{:?}",
        description.functional_warnings
    );
}

#[test]
fn two_of_four_leds_turned_away_warns() {
    let board = board_from_source(
        r#"board "leds" { layers 2
            group "LEDS" {
                component D1: led "led_green_0603"
                component D2: led "led_green_0603"
                component D3: led "led_green_0603"
                component D4: led "led_green_0603"
            }
        }"#,
        "leds4.synth",
    );
    let placed = |refdes: &str, x_mm: f64, rotation: Rotation| ComponentPlacement {
        id: board
            .components
            .iter()
            .find(|component| component.refdes == refdes)
            .expect("component")
            .id,
        center: Point::new(mm_to_nm(x_mm), mm_to_nm(10.0)),
        rotation,
        layer: Layer::Top,
    };
    let placement = Placement {
        board_outline: Rect::new(Point::new(0, 0), Point::new(mm_to_nm(60.0), mm_to_nm(40.0))),
        components: vec![
            placed("D1", 10.0, Rotation::Zero),
            placed("D2", 20.0, Rotation::Zero),
            placed("D3", 30.0, Rotation::Ninety),
            placed("D4", 40.0, Rotation::Ninety),
        ],
    };

    let description = synth_place::describe_placement(&board, &placement);
    assert!(
        description
            .functional_warnings
            .iter()
            .any(|warning| warning.contains("orientation") && warning.contains('2')),
        "{:?}",
        description.functional_warnings
    );
}
