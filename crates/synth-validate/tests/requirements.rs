// SPDX-License-Identifier: Apache-2.0

//! A board is held to its `requirements` block (ADR 0003): each line is met
//! only on evidence, a violation blocks, and the brief is complete only when
//! nothing is missing or assumed.

use std::path::{Path, PathBuf};

use synth_diagnostics::Diagnostic;
use synth_ir::Length;
use synth_validate::requirements::{Line, Report, Status, assess};

fn registry() -> synth_registry::Registry {
    let root: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .unwrap();
    synth_registry::load_dir(&root.join("registry").join("parts")).expect("registry must load")
}

/// A two-resistor board with `body` in it; every part rated for `ambient`.
fn lower(body: &str, ambient: Option<(f64, f64)>) -> (Option<synth_ir::Board>, Vec<Diagnostic>) {
    let source = format!(
        r#"board "brief" {{
  {body}
  component R1: resistor "r_generic_0603" value "10k"
  component R2: resistor "r_generic_0603" value "10k"
  connect R1.p1 -> R2.p1
  connect R1.p2 -> R2.p2
}}
"#
    );
    let parse = synth_parser::parse(&source, "brief.synth".to_string());
    let mut diagnostics = parse.diagnostics;
    let Some(ast) = parse.ast.as_ref() else {
        return (None, diagnostics);
    };
    let lowered = synth_ir::lower(ast, &registry(), "brief.synth");
    diagnostics.extend(lowered.diagnostics);
    let mut board = lowered.board;
    if let (Some(board), Some((min, max))) = (board.as_mut(), ambient) {
        for component in &mut board.components {
            if let Some(part) = component.part.as_mut() {
                let conditions = part.operating_conditions.get_or_insert_default();
                conditions.ambient_min_c = Some(min);
                conditions.ambient_max_c = Some(max);
            }
        }
    }
    (board, diagnostics)
}

fn judge(body: &str, ambient: Option<(f64, f64)>) -> (Report, Vec<Diagnostic>) {
    let (board, diagnostics) = lower(body, ambient);
    assert!(
        diagnostics.is_empty(),
        "the source must lower clean: {diagnostics:?}"
    );
    assess(&board.expect("board must lower"), "brief.synth", None)
}

fn line<'a>(report: &'a Report, keyword: &str) -> &'a Line {
    report
        .lines
        .iter()
        .find(|l| l.requirement.starts_with(keyword))
        .unwrap_or_else(|| panic!("no `{keyword}` line in {report:?}"))
}

fn codes(diagnostics: &[Diagnostic]) -> Vec<&str> {
    diagnostics.iter().map(|d| d.code.as_str()).collect()
}

const FULL: &str = r#"
  layers 2
  outline 45mm x 25mm
  requirements {
    supply usb 4.75V to 5.25V
    ambient -20C to 70C
    size 50mm x 30mm
    layers 2
    must "ESD protection on the USB data lines"
  }
"#;

#[test]
fn a_board_without_the_block_states_nothing() {
    let (report, diagnostics) = judge("layers 2", None);
    assert!(!report.stated);
    assert!(!report.complete);
    assert!(report.lines.is_empty());
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
}

#[test]
fn a_met_board_is_met_on_evidence_only() {
    let (report, diagnostics) = judge(FULL, Some((-55.0, 155.0)));
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(line(&report, "ambient").status, Status::Met);
    assert_eq!(line(&report, "size").status, Status::Met);
    assert_eq!(line(&report, "layers").status, Status::Met);
    // No check reads these yet, so they are never reported as met.
    assert_eq!(line(&report, "supply").status, Status::Unverified);
    assert_eq!(line(&report, "must").status, Status::Unverified);
    assert_eq!(
        line(&report, "supply").requirement,
        "supply usb 4.75V to 5.25V"
    );
    assert!(report.complete, "{report:?}");
}

#[test]
fn an_assumed_or_missing_line_keeps_the_brief_open() {
    let body = r"
  layers 2
  requirements {
    supply battery 3.0V to 4.2V
    ambient -20C to 70C assumed
  }
";
    let (report, _) = judge(body, None);
    assert!(!report.complete);
    assert!(
        report.missing.is_empty(),
        "a size is optional: {:?}",
        report.missing
    );
    assert_eq!(report.assumed, ["ambient"]);
    assert!(line(&report, "ambient").assumed);
}

#[test]
fn size_fit_completes_a_brief_and_binds_nothing() {
    let body = r"
  layers 2
  requirements {
    supply battery 3.0V to 4.2V
    ambient -20C to 70C
    size fit
  }
";
    let (report, diagnostics) = judge(body, None);
    assert!(report.complete, "{report:?}");
    assert_eq!(line(&report, "size fit").status, Status::Met);
    assert!(
        !diagnostics
            .iter()
            .any(|d| d.code.starts_with("E-SYNTH-REQ") || d.code == "W-SYNTH-REQ-007"),
        "{diagnostics:?}"
    );
}

#[test]
fn a_size_and_size_fit_are_one_line_too_many() {
    let body = r"
  layers 2
  requirements {
    supply battery 3.0V to 4.2V
    ambient -20C to 70C
    size fit
    size 50mm x 30mm
  }
";
    let (_, diagnostics) = lower(body, None);
    assert!(
        diagnostics.iter().any(|d| d.code == "E-SYNTH-REQ-002"),
        "{:?}",
        diagnostics.iter().map(|d| &d.code).collect::<Vec<_>>()
    );
}

#[test]
fn a_different_layer_count_is_a_violation() {
    let body = "layers 4\n requirements { layers 2 }";
    let (report, diagnostics) = judge(body, None);
    assert_eq!(line(&report, "layers").status, Status::Violated);
    assert_eq!(codes(&diagnostics), ["E-SYNTH-REQ-003"]);
    assert!(
        synth_validate::run_erc(&lower(body, None).0.unwrap(), "brief.synth")
            .iter()
            .any(|d| d.code == "E-SYNTH-REQ-003")
    );
}

#[test]
fn a_part_rated_short_of_the_ambient_is_a_violation() {
    let body = "layers 2\n requirements { ambient -20C to 105C }";
    let (report, diagnostics) = judge(body, Some((-40.0, 85.0)));
    assert_eq!(line(&report, "ambient").status, Status::Violated);
    assert_eq!(codes(&diagnostics), ["E-SYNTH-REQ-006"; 2]);
    assert!(
        diagnostics[0]
            .found
            .as_deref()
            .is_some_and(|f| f.contains("R1 (r_generic_0603) is rated -40C to 85C")),
        "{diagnostics:?}"
    );
}

#[test]
fn a_part_without_a_rating_is_unverified_and_named() {
    let body = "layers 2\n requirements { ambient -20C to 70C }";
    let (report, diagnostics) = judge(body, None);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let ambient = line(&report, "ambient");
    assert_eq!(ambient.status, Status::Unverified);
    assert_eq!(
        ambient.evidence,
        ["2 fitted part(s) have no ambient rating in the registry: r_generic_0603 (R1, R2)"]
    );
}

#[test]
fn a_board_larger_than_the_size_is_a_violation_either_way_round() {
    let body = "layers 2\n outline 25mm x 45mm\n requirements { size 50mm x 30mm }";
    let (report, diagnostics) = judge(body, None);
    assert_eq!(line(&report, "size").status, Status::Met, "{diagnostics:?}");

    let body = "layers 2\n outline 45mm x 35mm\n requirements { size 50mm x 30mm }";
    let (report, diagnostics) = judge(body, None);
    assert_eq!(line(&report, "size").status, Status::Violated);
    assert_eq!(codes(&diagnostics), ["E-SYNTH-REQ-004"]);
}

#[test]
fn the_exported_board_outranks_the_outline() {
    let (board, _) = lower("layers 2\n requirements { size 50mm x 30mm }", None);
    let board = board.unwrap();
    let size = |w: f64, h: f64| {
        Some((
            Length(synth_geometry::mm_to_nm(w)),
            Length(synth_geometry::mm_to_nm(h)),
        ))
    };
    let (report, diagnostics) = assess(&board, "brief.synth", size(30.0, 50.0));
    assert_eq!(line(&report, "size").status, Status::Met);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let (report, diagnostics) = assess(&board, "brief.synth", size(50.0, 31.0));
    assert_eq!(line(&report, "size").status, Status::Violated);
    assert_eq!(codes(&diagnostics), ["E-SYNTH-REQ-004"]);
}

#[test]
fn parts_that_cannot_fit_are_a_violation_before_placement() {
    let (report, diagnostics) = judge("layers 2\n requirements { size 1mm x 1mm }", None);
    assert_eq!(line(&report, "size").status, Status::Violated);
    assert_eq!(codes(&diagnostics), ["E-SYNTH-REQ-004"]);
}

#[test]
fn contradicting_or_empty_requirements_are_errors() {
    let (_, diagnostics) = lower(
        "layers 2\n requirements { ambient 70C to -20C size 50mm x 0mm }",
        None,
    );
    assert_eq!(codes(&diagnostics), ["E-SYNTH-REQ-001"; 2]);

    let (_, diagnostics) = lower(
        "layers 2\n requirements { supply usb 5V supply usb 9V layers 2 layers 4 }",
        None,
    );
    assert_eq!(codes(&diagnostics), ["E-SYNTH-REQ-002"; 2]);
}

#[test]
fn a_malformed_line_does_not_hide_the_rest() {
    let (board, diagnostics) = lower(
        "layers 2\n requirements { voltage usb 5V ambient 70C size 50mm x 30mm }",
        None,
    );
    assert_eq!(
        codes(&diagnostics),
        ["E-SYNTH-PARSE-049", "E-SYNTH-PARSE-050"]
    );
    let requirements = board
        .and_then(|b| b.requirements)
        .expect("the block still lowers");
    assert!(requirements.ambient.is_none());
    assert!(requirements.size.is_some());
}

#[test]
fn a_board_with_no_parts_is_not_rated_for_any_ambient() {
    // A brief judged before the board has parts, as the intake does: no
    // rating was compared, so the line cannot be met.
    let source = r#"board "brief" {
  requirements {
    ambient 0C to 40C
  }
}
"#;
    let parse = synth_parser::parse(source, "brief.synth".to_string());
    let ast = parse.ast.expect("source must parse");
    let lowered = synth_ir::lower(&ast, &registry(), "brief.synth");
    let board = lowered.board.expect("board must lower");
    let (report, diagnostics) = assess(&board, "brief.synth", None);
    let ambient = line(&report, "ambient");
    assert_eq!(ambient.status, Status::Unverified);
    assert_eq!(
        ambient.evidence,
        vec!["the board has no fitted parts to compare yet".to_string()]
    );
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
}

// A size the person must keep to (it has to fit a case) and a size Synth
// guessed are different: the first is a limit, the second a target
// (`size about`), which the board may outgrow with a warning.

#[test]
fn a_size_limit_without_an_outline_lays_the_board_out_within_it() {
    let (board, diagnostics) = lower("layers 2\n requirements { size 50mm x 30mm }", None);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let outline = board
        .unwrap()
        .outline
        .expect("the limit becomes the outline");
    assert_eq!(outline.width, Length(synth_geometry::mm_to_nm(50.0)));
    assert_eq!(outline.height, Length(synth_geometry::mm_to_nm(30.0)));
    assert!(outline.reason.is_some());

    // An outline the board declares is its own and stays.
    let (board, _) = lower(
        "layers 2\n outline 45mm x 25mm\n requirements { size 50mm x 30mm }",
        None,
    );
    let outline = board.unwrap().outline.unwrap();
    assert_eq!(outline.width, Length(synth_geometry::mm_to_nm(45.0)));
    assert!(outline.reason.is_none());
}

#[test]
fn a_size_target_leaves_the_board_to_size_itself() {
    let (board, diagnostics) = lower("layers 2\n requirements { size about 50mm x 30mm }", None);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let board = board.unwrap();
    assert!(board.outline.is_none());
    let size = board.requirements.unwrap().size.unwrap();
    assert!(size.target);
}

#[test]
fn a_board_larger_than_its_target_is_a_warning_not_a_violation() {
    let body = "layers 2\n outline 45mm x 35mm\n requirements { size about 50mm x 30mm }";
    let (report, diagnostics) = judge(body, None);
    let size = line(&report, "size");
    assert_eq!(size.requirement, "size about 50mm x 30mm");
    assert_eq!(size.status, Status::Met);
    assert_eq!(codes(&diagnostics), ["W-SYNTH-REQ-007"]);

    let (board, _) = lower("layers 2\n requirements { size about 50mm x 30mm }", None);
    let exported = Some((
        Length(synth_geometry::mm_to_nm(83.0)),
        Length(synth_geometry::mm_to_nm(99.0)),
    ));
    let (report, diagnostics) = assess(&board.unwrap(), "brief.synth", exported);
    assert_eq!(line(&report, "size").status, Status::Met);
    assert_eq!(codes(&diagnostics), ["W-SYNTH-REQ-007"]);
}

#[test]
fn parts_that_cannot_fit_a_target_are_a_warning() {
    let (report, diagnostics) = judge("layers 2\n requirements { size about 1mm x 1mm }", None);
    assert_eq!(line(&report, "size").status, Status::Unverified);
    assert_eq!(codes(&diagnostics), ["W-SYNTH-REQ-007"]);
}

#[test]
fn parts_too_dense_for_a_limit_fail_before_placement_and_only_warn_for_a_target() {
    let (board, _) = lower("layers 2", None);
    let courtyards = synth_validate::estimate_board_size(&board.unwrap()).total_courtyard_mm2;
    // A square the courtyards would cover 80% of: under the whole area, past
    // what any placement packs.
    let side = (courtyards / 0.8).sqrt();
    let (report, diagnostics) = judge(
        &format!("layers 2\n requirements {{ size {side:.3}mm x {side:.3}mm }}"),
        None,
    );
    assert_eq!(line(&report, "size").status, Status::Violated);
    assert_eq!(codes(&diagnostics), ["E-SYNTH-REQ-004"]);
    assert!(
        diagnostics[0]
            .found
            .as_deref()
            .unwrap_or("")
            .contains("80%"),
        "{diagnostics:?}"
    );

    let (report, diagnostics) = judge(
        &format!("layers 2\n requirements {{ size about {side:.3}mm x {side:.3}mm }}"),
        None,
    );
    assert_eq!(line(&report, "size").status, Status::Unverified);
    assert_eq!(codes(&diagnostics), ["W-SYNTH-REQ-007"]);
}

#[test]
fn only_unresolved_fitted_components_of_the_requested_kind_make_devices_unknown() {
    let (board, diagnostics) = lower(
        r#"layers 2
           requirements {
               device "resistors" "resistor" "r_generic_0603" 2
           }"#,
        None,
    );
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let mut board = board.expect("board must lower");
    board.components[0].part = None;
    board.components[0].kind = "connector".into();
    let (report, _) = assess(&board, "brief.synth", None);
    assert_eq!(report.system[0].status, "violated");

    board.components[0].kind = "resistor".into();
    let (report, _) = assess(&board, "brief.synth", None);
    assert_eq!(report.system[0].status, "unknown");

    board.components[0].dnp = true;
    let (report, _) = assess(&board, "brief.synth", None);
    assert_eq!(report.system[0].status, "violated");
}

#[test]
fn a_desktop_boot_flash_obligation_is_evaluated_from_the_fitted_system() {
    let source = r#"layers 4
        requirements {
            device "boot flash" "memory" "w25q128_flash" 1
        }"#;
    let (board, diagnostics) = lower(source, None);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let board = board.expect("board lowers");

    let (report, _) = assess(&board, "desktop.synth", None);
    assert_eq!(report.system[0].status, "violated");

    let (board, diagnostics) = lower(
        r#"layers 4
        component U1: memory "w25q128_flash"
        requirements {
            device "boot flash" "memory" "w25q128_flash" 1
        }"#,
        None,
    );
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let (report, _) = assess(&board.expect("board lowers"), "desktop.synth", None);
    assert_eq!(report.system[0].status, "satisfied");
}
