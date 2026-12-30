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

/// The one clearance an author may accept is the gap between two pads of one
/// part: the part's own, which no routing changes. Whether the gap is one the
/// manufacturer can make is checked where the finding is raised.
#[test]
fn an_override_accepts_the_gap_between_two_pads_of_one_part() {
    let socket = board(r#"override "clearance" "J1.A4 J1.B8" "the socket's own pads""#);
    assert!(override_for(&socket, "clearance", &["J1.B8", "J1.A4"]).is_some());
    assert!(override_for(&socket, "clearance", &["J1.A4", "J1.B5"]).is_none());
    let diagnostics = reported(&socket);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0].code, "I-SYNTH-OVERRIDE-003");

    // Pads of two parts, one pad twice, and three pads.
    for target in ["J1.A4 H102.1", "J1.A4 J1.A4", "J1.A4 J1.B8 J1.B5"] {
        let other = board(&format!(r#"override "clearance" "{target}" "known""#));
        let diagnostics = reported(&other);
        assert!(
            diagnostics.iter().any(|d| d.code == "E-SYNTH-OVERRIDE-001"),
            "{target}: {diagnostics:?}"
        );
    }

    let gone = board(r#"override "clearance" "J9.A4 J9.B8" "known""#);
    assert!(
        reported(&gone)
            .iter()
            .any(|d| d.code == "W-SYNTH-OVERRIDE-002"),
        "a part the board does not have"
    );
}

/// A solder jumper drawn closed joins its two pads with copper of its own.
/// The author may accept that copper against a pad of the same part, and a
/// track of one of the part's nets bare in the part's own mask window.
#[test]
fn an_override_accepts_a_parts_own_copper_and_mask_window() {
    let source = |statement: &str| {
        board(&format!(
            "{statement}\n  connect J1.p -> H102.p as \"VBUS\""
        ))
    };
    for (code, target, parts) in [
        ("clearance", "J1.1 J1", ["J1", "J1.1"]),
        ("shorting_items", "J1 J1.2", ["J1.2", "J1"]),
        ("solder_mask_bridge", "J1 VBUS", ["VBUS", "J1"]),
    ] {
        let jumper = source(&format!(
            r#"override "{code}" "{target}" "a closed jumper""#
        ));
        assert!(override_for(&jumper, code, &parts).is_some(), "{code}");
        let diagnostics = reported(&jumper);
        assert_eq!(diagnostics.len(), 1, "{code}: {diagnostics:?}");
        assert_eq!(diagnostics[0].code, "I-SYNTH-OVERRIDE-003", "{code}");
    }
    // A pad of another part, two parts, and a net no pad of the part is on.
    for (code, target) in [
        ("shorting_items", "J1.1 H102"),
        ("shorting_items", "J1 H102"),
        ("shorting_items", "J1.1 J1.2"),
        ("solder_mask_bridge", "J1 GND"),
        ("solder_mask_bridge", "J1"),
    ] {
        let other = source(&format!(r#"override "{code}" "{target}" "known""#));
        let diagnostics = reported(&other);
        assert!(
            diagnostics.iter().any(|d| d.code == "E-SYNTH-OVERRIDE-001"),
            "{code} {target}: {diagnostics:?}"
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

/// Copper of the board under a limit the board states for itself may be
/// accepted, down to a size the override names: the limit is the design's
/// own, and the owner keeps it for what is drawn from here on. Every finding
/// such a limit produces can be named.
#[test]
fn copper_under_a_limit_the_board_states_for_itself_may_be_accepted_down_to_a_size() {
    const LIMITS: &str = "limits { min_trace_width 0.15mm min_via_diameter 0.5mm min_drill 0.3mm min_annular_ring 0.1mm min_pth_annular_ring 0.15mm }";
    for (code, limit, size_nm) in [
        ("track_width", "min_trace_width 0.1mm", 100_000),
        ("via_diameter", "min_via_diameter 0.4mm", 400_000),
        ("drill_out_of_range", "min_drill 0.2mm", 200_000),
        ("annular_width", "min_annular_ring 3mil", 76_200),
        ("annular_width", "min_pth_annular_ring 0.08mm", 80_000),
    ] {
        let board = board(&format!(
            "{LIMITS}\n  override \"{code}\" \"{limit}\" \"the board was built with it\""
        ));
        let name = limit.split(' ').next().unwrap();
        assert_eq!(
            synth_validate::limit_override(&board, code, limit),
            Some(Ok((name, size_nm))),
            "{code}"
        );
        let diagnostics = reported(&board);
        assert_eq!(diagnostics.len(), 1, "{code}: {diagnostics:?}");
        assert_eq!(diagnostics[0].code, "I-SYNTH-OVERRIDE-003", "{code}");
        assert_eq!(diagnostics[0].severity, Severity::Info);
        // It is not an override between parts.
        assert!(override_for(&board, code, &[name]).is_none());
    }
}

/// What such an override may not do: stand in for a manufacturer's limit or
/// the default profile's, name another finding's limit, or accept nothing.
#[test]
fn a_limit_override_is_refused_where_the_limit_is_not_the_boards_own() {
    use synth_validate::LimitOverrideRefusal as Refusal;
    let refused = |statements: &str, code: &str, target: &str| {
        let board = board(&format!(
            "{statements}\n  override \"{code}\" \"{target}\" \"known\""
        ));
        let diagnostics = reported(&board);
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code == "E-SYNTH-OVERRIDE-001" && d.severity.is_blocking()),
            "{statements} {target}: {diagnostics:?}"
        );
        assert!(
            !diagnostics.iter().any(|d| d.code == "I-SYNTH-OVERRIDE-003"),
            "{diagnostics:?}"
        );
        synth_validate::limit_override(&board, code, target)
            .expect("a limit finding")
            .expect_err("refused")
    };
    let own = "limits { min_drill 0.3mm }";
    // A named manufacturer's limit is what can be built: never accepted.
    assert_eq!(
        refused(
            &format!("manufacturer \"jlcpcb\"\n  {own}"),
            "drill_out_of_range",
            "min_drill 0.1mm"
        ),
        Refusal::ManufacturerNamed
    );
    assert_eq!(
        refused(
            "manufacturer \"MyFab\" { min_drill 0.3mm }\n  manufacturer \"MyFab\"",
            "drill_out_of_range",
            "min_drill 0.2mm"
        ),
        Refusal::ManufacturerNamed
    );
    // Nor is the default profile's, where the board states no such limit.
    assert_eq!(
        refused("", "drill_out_of_range", "min_drill 0.1mm"),
        Refusal::NotStated { limit: "min_drill" }
    );
    assert_eq!(
        refused(own, "track_width", "min_trace_width 0.05mm"),
        Refusal::NotStated {
            limit: "min_trace_width"
        }
    );
    // The limit named is the one the finding is about, with a size.
    for target in [
        "min_via_diameter 0.2mm",
        "min_drill",
        "0.2mm",
        "min_drill 0.2",
        "J1 H102",
    ] {
        assert_eq!(
            refused(own, "drill_out_of_range", target),
            Refusal::Malformed { limit: "min_drill" },
            "{target}"
        );
    }
    // A size at or over the limit accepts nothing.
    assert_eq!(
        refused(own, "drill_out_of_range", "min_drill 0.3mm"),
        Refusal::NotBelow {
            limit: "min_drill",
            stated_nm: 300_000
        }
    );
}
