// SPDX-License-Identifier: Apache-2.0

//! `override "CODE" "parts" "reason"`: the author of a board accepts one
//! blocking finding of the board check between the parts named. It is the
//! heavier sibling of `waive`, which accepts a warning.

use synth_diagnostics::{Diagnostic, Severity};
use synth_ir::Board;
use synth_validate::{apply_waivers, override_for};

const PART: &str = r#"
id = "override_fixture"
kind = "connector"
description = "A one-pin part to stand two of on a board"

[[pins]]
name = "p"
number = "1"
electrical_type = "passive"
"#;

fn board(statement: &str) -> Board {
    let registry = synth_registry::load_from_strs(&[("override_fixture.synth.toml", PART)])
        .expect("the fixture loads");
    let source = format!(
        "board \"b\" {{\n  layers 2\n  component J1: connector \"override_fixture\"\n  component H102: connector \"override_fixture\"\n  {statement}\n}}"
    );
    let parse = synth_parser::parse(&source, "b.synth".to_string());
    assert!(parse.diagnostics.is_empty(), "{:?}", parse.diagnostics);
    let ast = parse.ast.as_ref().expect("source parses");
    synth_ir::lower(ast, &registry, "b.synth")
        .board
        .expect("source lowers")
}

fn reported(board: &Board) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    apply_waivers(board, "b.synth", &mut diagnostics);
    diagnostics
}

/// One override accepts one finding: that code between those parts, in
/// either order, and nothing else of the same kind. It is reported, so a
/// design with overrides never reads as a plain pass.
#[test]
fn an_override_accepts_one_finding_between_the_parts_it_names() {
    let board =
        board(r#"override "courtyards_overlap" "J1 H102" "the hole sits in the socket's cut-out""#);
    assert!(override_for(&board, "courtyards_overlap", &["H102", "J1"]).is_some());
    assert!(override_for(&board, "courtyards_overlap", &["J1", "J601"]).is_none());
    assert!(override_for(&board, "courtyards_overlap", &["J1"]).is_none());
    assert!(override_for(&board, "pth_inside_courtyard", &["J1", "H102"]).is_none());
    let diagnostics = reported(&board);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0].code, "I-SYNTH-OVERRIDE-003");
    assert_eq!(diagnostics[0].severity, Severity::Info);
}

/// A short, an open connection or a clearance is never the author's to
/// accept.
#[test]
fn an_override_cannot_accept_a_short_or_a_clearance() {
    for code in [
        "shorting_items",
        "unconnected_items",
        "clearance",
        "E-SYNTH-CONNECT-001",
    ] {
        let board = board(&format!(r#"override "{code}" "J1 H102" "known""#));
        assert!(
            override_for(&board, code, &["J1", "H102"]).is_none(),
            "{code}"
        );
        let diagnostics = reported(&board);
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code == "E-SYNTH-OVERRIDE-001" && d.severity == Severity::Error),
            "{code}: {diagnostics:?}"
        );
    }
}

/// `waive` stays what it was: it cannot do an override's work.
#[test]
fn a_waiver_is_not_an_override() {
    let board = board(r#"waive "courtyards_overlap" "J1 H102" "fine""#);
    assert!(override_for(&board, "courtyards_overlap", &["J1", "H102"]).is_none());
}

/// An override needs a reason, and one that names a part the board no
/// longer has is reported, not kept as a dead exception.
#[test]
fn an_override_needs_a_reason_and_parts_that_are_on_the_board() {
    let empty = board(r#"override "courtyards_overlap" "J1 H102" " ""#);
    assert!(override_for(&empty, "courtyards_overlap", &["J1", "H102"]).is_none());
    let diagnostics = reported(&empty);
    assert!(
        diagnostics.iter().any(|d| d.code == "E-SYNTH-WAIVER-003"),
        "{diagnostics:?}"
    );

    let gone = board(r#"override "courtyards_overlap" "J1 H999" "fine""#);
    let diagnostics = reported(&gone);
    assert!(
        diagnostics.iter().any(|d| d.code == "W-SYNTH-OVERRIDE-002"),
        "{diagnostics:?}"
    );
}
