// SPDX-License-Identifier: Apache-2.0

//! `area "NAME" { … }`: a named part of the board with limits of its own.

use synth_ir::Board;

fn lower(body: &str) -> (Board, Vec<String>) {
    let source = format!("board \"m\" {{\n  layers 4\n{body}\n}}\n");
    let parse = synth_parser::parse(&source, "main.synth");
    let mut codes: Vec<String> = parse.diagnostics.iter().map(|d| d.code.clone()).collect();
    let lowered = synth_ir::lower(
        &parse.ast.expect("the source parses to an ast"),
        &synth_registry::Registry::default(),
        "main.synth",
    );
    codes.extend(lowered.diagnostics.iter().map(|d| d.code.clone()));
    (lowered.board.expect("a board"), codes)
}

const SQUARE: &str = "polygon (10mm, 10mm) (20mm, 10mm) (20mm, 20mm) (10mm, 20mm)";

#[test]
fn an_area_reaches_the_board_in_nanometres() {
    let (board, codes) = lower(&format!(
        "area \"underFPGA\" {{ {SQUARE} layers \"F.Cu\", \"In2.Cu\" limits {{ min_clearance 0.1mm min_drill 0.2mm }} }}\narea \"plain\" {{ {SQUARE} }}"
    ));
    assert!(codes.is_empty(), "{codes:?}");
    assert_eq!(board.areas.len(), 2);
    let area = &board.areas[0];
    assert_eq!(area.name, "underFPGA");
    let polygon: Vec<(i64, i64)> = area.polygon.iter().map(|(x, y)| (x.0, y.0)).collect();
    assert_eq!(
        polygon,
        [
            (10_000_000, 10_000_000),
            (20_000_000, 10_000_000),
            (20_000_000, 20_000_000),
            (10_000_000, 20_000_000)
        ]
    );
    assert_eq!(area.layers, ["F.Cu", "In2.Cu"]);
    assert_eq!(area.limits.min_clearance.map(|l| l.0), Some(100_000));
    assert_eq!(area.limits.min_drill.map(|l| l.0), Some(200_000));
    assert_eq!(area.limits.min_via_diameter, None);
    assert!(board.areas[1].limits.is_empty());
    assert!(board.areas[1].layers.is_empty());
    // The board's own limits are untouched by an area's.
    assert!(board.limits.is_empty());
}

#[test]
fn a_second_area_of_one_name_is_an_error_and_the_first_stands() {
    let (board, codes) = lower(&format!(
        "area \"a\" {{ {SQUARE} limits {{ min_drill 0.2mm }} }}\narea \"a\" {{ {SQUARE} limits {{ min_drill 0.25mm }} }}"
    ));
    assert_eq!(codes, ["E-SYNTH-BOARD-018"]);
    assert_eq!(board.areas.len(), 1);
    assert_eq!(board.areas[0].limits.min_drill.map(|l| l.0), Some(200_000));
}

#[test]
fn a_vertex_or_a_limit_that_is_not_a_length_is_reported() {
    let (board, codes) = lower("area \"a\" { polygon (10mm, 10V) (20mm, 10mm) (20mm, 20mm) }");
    assert_eq!(codes.len(), 1, "{codes:?}");
    assert!(board.areas.is_empty());

    // An area the parser found no outline in is left out, and said once.
    let (board, codes) = lower("area \"a\" { limits { min_drill 0.2mm } }");
    assert_eq!(codes, ["E-SYNTH-PARSE-057"]);
    assert!(board.areas.is_empty());

    // A limit of nothing is no limit, as in a `limits` block.
    let (board, codes) = lower(&format!(
        "area \"a\" {{ {SQUARE} limits {{ min_drill 0mm min_clearance 0.1mm }} }}"
    ));
    assert_eq!(codes, ["E-SYNTH-BOARD-017"]);
    assert_eq!(board.areas[0].limits.min_drill, None);
    assert_eq!(
        board.areas[0].limits.min_clearance.map(|l| l.0),
        Some(100_000)
    );
}

/// Copper with any part in an area takes its limits; where two areas both
/// state a limit the later one holds, and a layer the area is not on is
/// outside it.
#[test]
fn the_limits_that_hold_for_a_piece_of_copper_are_those_of_the_areas_it_is_in() {
    let (board, codes) = lower(
        "area \"wide\" { polygon (0mm, 0mm) (30mm, 0mm) (30mm, 30mm) (0mm, 30mm) limits { min_drill 0.25mm min_clearance 0.11mm } }\n\
         area \"inner\" { polygon (10mm, 10mm) (20mm, 10mm) (20mm, 20mm) (10mm, 20mm) layers \"In1.Cu\" limits { min_drill 0.2mm } }\n\
         area \"named only\" { polygon (0mm, 0mm) (30mm, 0mm) (30mm, 30mm) (0mm, 30mm) }",
    );
    assert!(codes.is_empty(), "{codes:?}");
    let nm = |mm: f64| synth_ir::Length::from_mm(mm).0;
    let at = |x: f64, y: f64| (nm(x), nm(y));
    let via = |x: f64, y: f64| board.area_limits_for(at(x, y), at(x, y), 200_000, None);

    // Outside both.
    assert!(via(40.0, 40.0).is_empty());
    // In the wide one only.
    assert_eq!(via(5.0, 5.0).min_drill.map(|l| l.0), Some(250_000));
    // In both: the later area's hole, the wide area's clearance.
    let both = via(15.0, 15.0);
    assert_eq!(both.min_drill.map(|l| l.0), Some(200_000));
    assert_eq!(both.min_clearance.map(|l| l.0), Some(110_000));
    // A via whose edge reaches the area is in it; one a hair further is not.
    assert_eq!(via(30.2, 15.0).min_drill.map(|l| l.0), Some(250_000));
    assert!(via(30.21, 15.0).is_empty());
    // A track on a layer the inner area is not on keeps the wide area's hole.
    let track = |layer| board.area_limits_for(at(12.0, 12.0), at(18.0, 12.0), 50_000, Some(layer));
    assert_eq!(track("F.Cu").min_drill.map(|l| l.0), Some(250_000));
    assert_eq!(track("In1.Cu").min_drill.map(|l| l.0), Some(200_000));
    // A track that only crosses a corner of the area is in it.
    let crossing = board.area_limits_for(at(-1.0, 1.0), at(1.0, -1.0), 0, Some("F.Cu"));
    assert_eq!(crossing.min_drill.map(|l| l.0), Some(250_000));
}
