// SPDX-License-Identifier: Apache-2.0

//! `area "NAME" { … }`: what the validator holds an area to. An area may
//! relax the board's own limits or the default profile's, since it is the
//! owner's statement, and may never undercut a manufacturer the board names.

use synth_diagnostics::{Diagnostic, Severity};
use synth_ir::Board;

fn board(layers: u32, body: &str) -> Board {
    let source = format!("board \"b\" {{\n  layers {layers}\n{body}\n}}\n");
    let parse = synth_parser::parse(&source, "areas.synth");
    assert!(!parse.has_errors(), "{:?}", parse.diagnostics);
    let lowered = synth_ir::lower(
        &parse.ast.expect("an ast"),
        &synth_registry::Registry::default(),
        "areas.synth",
    );
    assert!(lowered.diagnostics.is_empty(), "{:?}", lowered.diagnostics);
    lowered.board.expect("a board")
}

fn found(board: &Board, code: &str) -> Vec<Diagnostic> {
    synth_validate::run_erc(board, "areas.synth")
        .into_iter()
        .filter(|d| d.code == code)
        .collect()
}

const SQUARE: &str = "polygon (10mm, 10mm) (20mm, 10mm) (20mm, 20mm) (10mm, 20mm)";
/// The area of the motivating board: looser than the board around it.
const TIGHT: &str = "limits { min_clearance 0.1mm min_drill 0.2mm min_via_diameter 0.4mm }";

#[test]
fn an_area_may_relax_the_boards_own_limits() {
    let board = board(
        12,
        &format!(
            "limits {{ min_clearance 0.125mm min_drill 0.3mm min_via_diameter 0.4mm min_annular_ring 0.1mm }}\narea \"underFPGA\" {{ {SQUARE} {TIGHT} }}"
        ),
    );
    assert!(found(&board, "E-SYNTH-AREA-002").is_empty());
    assert!(found(&board, "E-SYNTH-AREA-001").is_empty());
}

#[test]
fn an_area_may_relax_the_default_profile() {
    let board = board(12, &format!("area \"underFPGA\" {{ {SQUARE} {TIGHT} }}"));
    assert!(found(&board, "E-SYNTH-AREA-002").is_empty());
}

#[test]
fn an_area_looser_than_a_named_manufacturer_is_an_error() {
    let board = board(
        4,
        &format!(
            "manufacturer \"jlcpcb\"\narea \"underFPGA\" {{ {SQUARE} limits {{ min_clearance 0.05mm min_drill 0.1mm min_trace_width 1mm }} }}"
        ),
    );
    let errors = found(&board, "E-SYNTH-AREA-002");
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].severity, Severity::Error);
    let said = errors[0].found.clone().unwrap_or_default();
    assert!(said.contains("min_clearance 0.050 mm"), "{said}");
    assert!(said.contains("min_drill 0.100 mm"), "{said}");
    // A limit stricter than the manufacturer's is the area's to state.
    assert!(!said.contains("min_trace_width"), "{said}");
}

#[test]
fn an_area_looser_than_a_manufacturer_the_source_defines_and_the_board_names_is_an_error() {
    let fab = "manufacturer \"MyFab\" { min_clearance 0.125mm min_drill 0.3mm min_via_diameter 0.5mm min_annular_ring 0.1mm }";
    let named = board(
        12,
        &format!("{fab}\nmanufacturer \"MyFab\"\narea \"underFPGA\" {{ {SQUARE} {TIGHT} }}"),
    );
    let errors = found(&named, "E-SYNTH-AREA-002");
    assert_eq!(errors.len(), 1, "{errors:?}");
    let said = errors[0].found.clone().unwrap_or_default();
    assert!(
        said.contains("min_drill 0.200 mm (manufacturer 0.300 mm)"),
        "{said}"
    );

    // Defined and not named: the board is not held to it, and nor is the area.
    let unnamed = board(
        12,
        &format!("{fab}\narea \"underFPGA\" {{ {SQUARE} {TIGHT} }}"),
    );
    assert!(found(&unnamed, "E-SYNTH-AREA-002").is_empty());

    // Named, and the area no looser than it: nothing to say.
    let within = board(
        12,
        &format!(
            "{fab}\nmanufacturer \"MyFab\"\narea \"quiet\" {{ {SQUARE} limits {{ min_clearance 0.2mm min_drill 0.3mm }} }}"
        ),
    );
    assert!(found(&within, "E-SYNTH-AREA-002").is_empty());
}

#[test]
fn an_area_on_a_layer_the_board_does_not_have_or_with_no_surface_is_an_error() {
    let board = board(
        4,
        &format!(
            "area \"a\" {{ {SQUARE} layers \"F.Cu\", \"In3.Cu\" }}\narea \"line\" {{ polygon (0mm, 0mm) (5mm, 5mm) (10mm, 10mm) }}\narea \"fine\" {{ {SQUARE} layers \"In2.Cu\" }}"
        ),
    );
    let errors = found(&board, "E-SYNTH-AREA-001");
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(
        errors[0]
            .found
            .as_deref()
            .is_some_and(|f| f.contains("`In3.Cu` in area `a` on a 4-layer board")),
        "{errors:?}"
    );
    assert!(
        errors[1]
            .found
            .as_deref()
            .is_some_and(|f| f.contains("area `line`")),
        "{errors:?}"
    );
}
