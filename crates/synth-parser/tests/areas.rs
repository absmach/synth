// SPDX-License-Identifier: Apache-2.0

//! `area "NAME" { polygon …  layers …  limits { … } }`: limits that hold
//! inside a named part of the board.

use synth_ast::{AreaStmt, StatementAst};
use synth_parser::parse;

fn body(statements: &str) -> (Vec<StatementAst>, Vec<String>) {
    let source = format!("board \"b\" {{\n  layers 4\n  {statements}\n}}\n");
    let parsed = parse(&source, "areas.synth".to_string());
    let codes = parsed.diagnostics.iter().map(|d| d.code.clone()).collect();
    let statements = parsed.ast.map_or_else(Vec::new, |ast| ast.board.statements);
    (statements, codes)
}

fn areas(statements: Vec<StatementAst>) -> Vec<AreaStmt> {
    statements
        .into_iter()
        .filter_map(|s| match s {
            StatementAst::Area(area) => Some(area),
            _ => None,
        })
        .collect()
}

fn literal(value: Option<&synth_ast::ValueWithUnit>) -> Option<String> {
    value.map(|v| format!("{}{}", v.literal, v.unit.as_str()))
}

const SQUARE: &str = "polygon (10mm, 10mm) (20mm, 10mm) (20mm, 20mm) (10mm, 20mm)";

#[test]
fn an_area_with_its_polygon_layers_and_limits_reaches_the_ast() {
    let (statements, codes) = body(&format!(
        "area \"underFPGA\" {{\n    {SQUARE}\n    layers \"F.Cu\", \"In2.Cu\"\n    limits {{ min_clearance 0.1mm  min_drill 0.2mm  min_via_diameter 0.4mm }}\n  }}"
    ));
    assert!(codes.is_empty(), "{codes:?}");
    let areas = areas(statements);
    assert_eq!(areas.len(), 1);
    let area = &areas[0];
    assert_eq!(area.name, "underFPGA");
    let points: Vec<(String, String)> = area
        .points
        .iter()
        .map(|(x, y)| (x.literal.clone(), y.literal.clone()))
        .collect();
    assert_eq!(
        points,
        [("10", "10"), ("20", "10"), ("20", "20"), ("10", "20")]
            .map(|(x, y)| (x.to_string(), y.to_string()))
    );
    assert_eq!(area.layers, ["F.Cu", "In2.Cu"]);
    let limits = area.limits.as_ref().expect("the area states limits");
    assert_eq!(literal(limits.min_clearance.as_ref()), Some("0.1mm".into()));
    assert_eq!(literal(limits.min_drill.as_ref()), Some("0.2mm".into()));
    assert_eq!(
        literal(limits.min_via_diameter.as_ref()),
        Some("0.4mm".into())
    );
    assert_eq!(limits.min_trace_width, None);
}

#[test]
fn layers_and_limits_are_optional_and_the_parts_come_in_any_order() {
    let (statements, codes) = body(&format!(
        "area \"a place\" {{ {SQUARE} }}\n  area \"other\" {{ limits {{ min_trace_width 0.09mm }} {SQUARE} }}"
    ));
    assert!(codes.is_empty(), "{codes:?}");
    let areas = areas(statements);
    assert_eq!(areas.len(), 2);
    assert_eq!(areas[0].name, "a place");
    assert!(areas[0].layers.is_empty());
    assert!(areas[0].limits.is_none());
    assert_eq!(areas[1].points.len(), 4);
    assert!(areas[1].limits.is_some());
}

#[test]
fn every_area_limit_is_accepted_and_a_board_only_limit_is_not() {
    for name in AreaStmt::LIMIT_NAMES {
        let (statements, codes) = body(&format!(
            "area \"a\" {{ {SQUARE} limits {{ {name} 0.1mm }} }}"
        ));
        assert!(codes.is_empty(), "{name}: {codes:?}");
        assert_eq!(areas(statements).len(), 1, "{name}");
    }
    for name in [
        "min_pth_annular_ring",
        "min_hole_clearance",
        "min_edge_clearance",
    ] {
        let (statements, codes) = body(&format!(
            "area \"a\" {{ {SQUARE} limits {{ {name} 0.1mm min_drill 0.2mm }} }}"
        ));
        assert_eq!(codes, ["E-SYNTH-PARSE-012"], "{name}");
        // The limit it may state still lands.
        let areas = areas(statements);
        let limits = areas[0].limits.as_ref().expect("limits");
        assert_eq!(literal(limits.min_drill.as_ref()), Some("0.2mm".into()));
    }
}

#[test]
fn an_area_without_a_polygon_or_with_an_unknown_part_is_reported() {
    // Reported once, with the rest of the board still read: the statement
    // is kept without an outline and lowering leaves it out.
    let (statements, codes) = body("area \"a\" { limits { min_drill 0.2mm } }\n  layers 2");
    assert_eq!(codes, ["E-SYNTH-PARSE-057"]);
    assert_eq!(statements.len(), 3);
    assert!(areas(statements)[0].points.is_empty());

    // Too few vertices is the one message every polygon gives, and the
    // block is left whole: `layers 2` after it is still the board's.
    let (statements, codes) =
        body("area \"a\" { polygon (0mm, 0mm) (1mm, 0mm) layers \"F.Cu\" }\n  layers 2");
    assert_eq!(codes, ["E-SYNTH-PARSE-055"]);
    assert!(areas(statements).is_empty());

    let (statements, codes) = body(&format!("area \"a\" {{ {SQUARE} radius 3mm }}"));
    assert!(
        codes.contains(&"E-SYNTH-PARSE-057".to_string()),
        "{codes:?}"
    );
    assert_eq!(areas(statements).len(), 1);

    let (_, codes) = body(&format!("area underFPGA {{ {SQUARE} }}"));
    assert!(
        codes.contains(&"E-SYNTH-PARSE-057".to_string()),
        "{codes:?}"
    );

    let (statements, codes) = body(&format!(
        "area \"a\" {{ {SQUARE} polygon (0mm, 0mm) (1mm, 0mm) (1mm, 1mm) }}"
    ));
    assert_eq!(codes, ["E-SYNTH-PARSE-057"]);
    assert_eq!(areas(statements)[0].points.len(), 4);
}

/// `area` is a word only where a statement starts: a net or a part may still
/// be called that.
#[test]
fn area_stays_usable_as_a_name() {
    let (_, codes) = body("net area { }");
    assert!(
        !codes.contains(&"E-SYNTH-PARSE-057".to_string()),
        "{codes:?}"
    );
}
