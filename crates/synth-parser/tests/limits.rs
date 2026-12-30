// SPDX-License-Identifier: Apache-2.0

//! `limits { … }` and `manufacturer "…" { … }`: manufacturing limits a design
//! states in source.

use synth_ast::{LimitsBody, StatementAst};
use synth_parser::parse;

fn body(statements: &str) -> (Vec<StatementAst>, Vec<String>) {
    let source = format!("board \"b\" {{\n  layers 4\n  {statements}\n}}\n");
    let parsed = parse(&source, "limits.synth".to_string());
    let codes = parsed.diagnostics.iter().map(|d| d.code.clone()).collect();
    let statements = parsed.ast.map_or_else(Vec::new, |ast| ast.board.statements);
    (statements, codes)
}

fn literal(value: Option<&synth_ast::ValueWithUnit>) -> Option<String> {
    value.map(|v| format!("{}{}", v.literal, v.unit.as_str()))
}

#[test]
fn every_limit_reaches_the_ast() {
    let all = LimitsBody::NAMES
        .iter()
        .enumerate()
        .map(|(i, name)| format!("{name} 0.{}mm", i + 1))
        .collect::<Vec<_>>()
        .join(" ");
    let (statements, codes) = body(&format!("limits {{ {all} }}"));
    assert!(codes.is_empty(), "{codes:?}");
    let mut limits = statements
        .into_iter()
        .find_map(|s| match s {
            StatementAst::Limits(l) => Some(l.body),
            _ => None,
        })
        .expect("a limits statement");
    for (i, name) in LimitsBody::NAMES.iter().enumerate() {
        let slot = limits.slot(name).expect("a known name");
        assert_eq!(
            literal(slot.as_ref()),
            Some(format!("0.{}mm", i + 1)),
            "{name}"
        );
    }
}

#[test]
fn a_manufacturer_with_a_body_is_a_definition_and_without_one_a_selection() {
    let (statements, codes) = body(
        "manufacturer \"MyFab\" { min_via_diameter 0.4mm min_annular_ring 0.1mm }\n  manufacturer \"MyFab\"",
    );
    assert!(codes.is_empty(), "{codes:?}");
    let manufacturers: Vec<_> = statements
        .iter()
        .filter_map(|s| match s {
            StatementAst::Manufacturer(m) => Some(m),
            _ => None,
        })
        .collect();
    assert_eq!(manufacturers.len(), 2);
    let defined = manufacturers[0].limits.as_ref().expect("a definition");
    assert_eq!(manufacturers[0].name, "MyFab");
    assert_eq!(
        literal(defined.min_via_diameter.as_ref()).as_deref(),
        Some("0.4mm")
    );
    assert_eq!(
        literal(defined.min_annular_ring.as_ref()).as_deref(),
        Some("0.1mm")
    );
    assert!(defined.min_drill.is_none());
    assert!(manufacturers[1].limits.is_none(), "the plain form selects");
}

#[test]
fn an_unknown_limit_is_refused_once_and_the_rest_still_read() {
    for block in ["limits", "manufacturer \"MyFab\""] {
        let (statements, codes) = body(&format!(
            "{block} {{ min_ring 0.1mm min_drill 0.2mm }}\n  revision \"A\""
        ));
        assert_eq!(codes, ["E-SYNTH-PARSE-012"], "{block}");
        // The statement after the block is still read.
        assert!(
            statements
                .iter()
                .any(|s| matches!(s, StatementAst::Revision(_))),
            "{block}"
        );
        let read = statements.iter().find_map(|s| match s {
            StatementAst::Limits(l) => Some(l.body.clone()),
            StatementAst::Manufacturer(m) => m.limits.clone(),
            _ => None,
        });
        assert_eq!(
            literal(read.expect("the block").min_drill.as_ref()).as_deref(),
            Some("0.2mm"),
            "{block}"
        );
    }
}

#[test]
fn a_repeated_limit_is_refused_and_the_first_stands() {
    let (statements, codes) = body("limits { min_drill 0.2mm min_drill 0.3mm }");
    assert_eq!(codes, ["E-SYNTH-PARSE-046"]);
    let read = statements.iter().find_map(|s| match s {
        StatementAst::Limits(l) => Some(l.body.clone()),
        _ => None,
    });
    assert_eq!(
        literal(read.expect("the block").min_drill.as_ref()).as_deref(),
        Some("0.2mm")
    );
}

#[test]
fn a_limit_without_a_value_or_a_block_without_a_brace_is_refused() {
    let (_, codes) = body("limits { min_drill }");
    assert_eq!(codes, ["E-SYNTH-PARSE-026"]);
    let (_, codes) = body("limits { min_drill \"small\" }");
    assert!(
        codes.contains(&"E-SYNTH-PARSE-026".to_string()),
        "{codes:?}"
    );
    let (_, codes) = body("limits min_drill 0.2mm");
    assert!(
        codes.contains(&"E-SYNTH-PARSE-003".to_string()),
        "{codes:?}"
    );
}

#[test]
fn limits_stays_usable_as_a_name() {
    let (_, codes) = body("net \"limits\" { }");
    assert!(codes.is_empty(), "{codes:?}");
}
