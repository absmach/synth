// SPDX-License-Identifier: Apache-2.0

//! Which manufacturing limits a board is held to, and where they come from:
//! a manufacturer it names, else the limits it states, else the default
//! profile. `ManufacturerProfile::resolve_for_board` decides it for every
//! consumer; these tests hold it to the order.

use synth_diagnostics::Diagnostic;
use synth_drc::{LimitsSource, ManufacturerProfile};
use synth_ir::{Board, MemoryImportLoader};

fn board_with(main: &str, files: &[(&str, &str)]) -> Board {
    let parse = synth_parser::parse(main, "limits.synth");
    assert!(!parse.has_errors(), "{:?}", parse.diagnostics);
    let mut loader = MemoryImportLoader::new();
    for (path, content) in files {
        loader.insert(*path, *content);
    }
    let resolved = synth_ir::resolve_imports(&parse.ast.expect("an ast"), &loader, "limits.synth");
    assert!(
        resolved.diagnostics.is_empty(),
        "{:?}",
        resolved.diagnostics
    );
    let lowered = synth_ir::lower(
        &resolved.program,
        &synth_registry::Registry::default(),
        "limits.synth",
    );
    assert!(lowered.diagnostics.is_empty(), "{:?}", lowered.diagnostics);
    lowered.board.expect("a board")
}

fn board(layers: u32, body: &str) -> Board {
    board_with(
        &format!("board \"b\" {{\n  layers {layers}\n{body}\n}}\n"),
        &[],
    )
}

fn found(board: &Board, code: &str) -> Vec<Diagnostic> {
    synth_validate::run_erc(board, "limits.synth")
        .into_iter()
        .filter(|d| d.code == code)
        .collect()
}

/// The limits of the motivating board: some looser than `jlc-standard` on
/// twelve layers (via, ring), some stricter (clearance, track, hole).
const OWN: &str = "limits { min_trace_width 0.1mm min_clearance 0.125mm min_via_diameter 0.4mm min_drill 0.3mm min_annular_ring 0.1mm }";

#[test]
fn with_no_manufacturer_and_no_limits_the_default_profile_holds() {
    let board = board(12, "");
    let (profile, source) = ManufacturerProfile::resolve_for_board(&board);
    assert_eq!(profile, ManufacturerProfile::for_layers("", 12));
    assert_eq!(profile.name, "jlc-standard");
    assert_eq!(
        source,
        LimitsSource::DefaultProfile {
            profile: "jlc-standard".into()
        }
    );
    assert!(
        source
            .to_string()
            .contains("default profile `jlc-standard`")
    );
}

#[test]
fn with_no_manufacturer_the_boards_own_limits_hold_stricter_or_looser() {
    let board = board(12, OWN);
    let default = ManufacturerProfile::for_layers("", 12);
    let (profile, source) = ManufacturerProfile::resolve_for_board(&board);

    // Looser than the default, and used all the same.
    assert_eq!(profile.min_annular_ring_nm, 100_000);
    assert!(profile.min_annular_ring_nm < default.min_annular_ring_nm);
    // Stricter than the default.
    assert_eq!(profile.min_trace_width_nm, 100_000);
    assert_eq!(profile.min_copper_clearance_nm, 125_000);
    assert_eq!(profile.min_drill_diameter_nm, 300_000);
    assert!(profile.min_copper_clearance_nm > default.min_copper_clearance_nm);
    // All three of via, hole and ring are stated and disagree: the hole and
    // its ring hold, as KiCad checks each on its own.
    assert_eq!(profile.min_via_diameter_nm(), 500_000);

    // What the board does not state is the default's.
    assert_eq!(profile.min_copper_to_edge_nm, default.min_copper_to_edge_nm);
    assert_eq!(
        profile.min_drill_to_copper_nm,
        default.min_drill_to_copper_nm
    );
    assert_eq!(profile.pth_annular_ring_nm(), default.pth_annular_ring_nm());
    assert_eq!(profile.via_in_pad, default.via_in_pad);
    assert_eq!(profile.min_silk_width_nm, default.min_silk_width_nm);

    assert_eq!(profile.name, "design limits over jlc-standard");
    assert_eq!(
        source,
        LimitsSource::DesignLimits {
            default_profile: "jlc-standard".into(),
            defaulted: vec![
                "min_pth_annular_ring".into(),
                "min_hole_clearance".into(),
                "min_edge_clearance".into()
            ],
        }
    );
    let said = source.to_string();
    assert!(said.contains("the design's own limits"), "{said}");
    assert!(said.contains("min_edge_clearance"), "{said}");
    // Nothing to report: the board named no manufacturer.
    assert!(found(&board, "W-SYNTH-PROCESS-002").is_empty());
}

#[test]
fn a_smallest_via_states_its_ring_where_no_ring_is_stated() {
    // 0.4 mm over the default 0.2 mm hole leaves a 0.1 mm ring.
    let profile = ManufacturerProfile::for_board(&board(4, "limits { min_via_diameter 0.4mm }"));
    assert_eq!(profile.min_annular_ring_nm, 100_000);
    assert_eq!(profile.min_via_diameter_nm(), 400_000);
    // A larger via than the hole and the default ring need is a floor.
    let profile = ManufacturerProfile::for_board(&board(4, "limits { min_via_diameter 0.8mm }"));
    assert_eq!(profile.min_annular_ring_nm, 125_000);
    assert_eq!(profile.min_via_diameter_nm(), 800_000);
}

#[test]
fn a_named_manufacturer_wins_over_the_boards_limits_and_the_looser_ones_are_named() {
    let board = board(12, &format!("manufacturer \"jlcpcb\"\n{OWN}"));
    let (profile, source) = ManufacturerProfile::resolve_for_board(&board);
    assert_eq!(profile, ManufacturerProfile::for_layers("jlcpcb", 12));
    assert_eq!(
        source,
        LimitsSource::Manufacturer {
            declared: "jlcpcb".into(),
            profile: "jlc-standard".into()
        }
    );

    let warnings = found(&board, "W-SYNTH-PROCESS-002");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    let warning = &warnings[0];
    assert_eq!(warning.severity, synth_diagnostics::Severity::Warning);
    let named = format!("{:?}", warning.found);
    // Looser than JLCPCB's: the via and its ring.
    assert!(
        named.contains("min_via_diameter 0.400 mm (manufacturer 0.450 mm)"),
        "{named}"
    );
    assert!(
        named.contains("min_annular_ring 0.100 mm (manufacturer 0.125 mm)"),
        "{named}"
    );
    // Stricter than JLCPCB's: not named.
    for stricter in ["min_clearance", "min_trace_width", "min_drill"] {
        assert!(!named.contains(stricter), "{stricter} in {named}");
    }
}

#[test]
fn limits_no_looser_than_the_manufacturers_still_give_way_and_say_so() {
    let board = board(4, "manufacturer \"jlcpcb\"\nlimits { min_clearance 0.2mm }");
    let profile = ManufacturerProfile::for_board(&board);
    assert_eq!(profile, ManufacturerProfile::for_layers("jlcpcb", 4));
    let warnings = found(&board, "W-SYNTH-PROCESS-002");
    assert_eq!(warnings.len(), 1);
    assert!(format!("{:?}", warnings[0].found).contains("none of the stated limits is looser"));
}

const FABS: &str = r#"board "fabs" {
  manufacturer "MyFab" { min_via_diameter 0.4mm min_drill 0.2mm min_annular_ring 0.1mm min_clearance 0.15mm }
}"#;

#[test]
fn a_manufacturer_defined_in_an_imported_file_gives_its_limits() {
    let board = board_with(
        "import \"fabs.synth\"\nboard \"main\" {\n  layers 4\n  manufacturer \"MyFab\"\n}\n",
        &[("fabs.synth", FABS)],
    );
    let default = ManufacturerProfile::for_layers("", 4);
    let (profile, source) = ManufacturerProfile::resolve_for_board(&board);
    assert_eq!(profile.min_via_diameter_nm(), 400_000);
    assert_eq!(profile.min_annular_ring_nm, 100_000);
    assert_eq!(profile.min_copper_clearance_nm, 150_000);
    // Left out of the definition: the default profile's.
    assert_eq!(profile.min_trace_width_nm, default.min_trace_width_nm);
    assert_eq!(profile.name, "MyFab over jlc-standard");
    let LimitsSource::DefinedManufacturer {
        name,
        default_profile,
        defaulted,
    } = &source
    else {
        panic!("{source:?}");
    };
    assert_eq!(
        (name.as_str(), default_profile.as_str()),
        ("MyFab", "jlc-standard")
    );
    assert!(
        defaulted.contains(&"min_trace_width".to_string()),
        "{defaulted:?}"
    );
    assert!(
        !defaulted.contains(&"min_drill".to_string()),
        "{defaulted:?}"
    );
    assert!(
        source
            .to_string()
            .contains("`MyFab`, defined in the design")
    );

    // A defined name is a known manufacturer, on any layer count.
    assert!(found(&board, "W-SYNTH-PROCESS-001").is_empty());
    assert!(found(&board, "E-SYNTH-PROCESS-006").is_empty());
    assert!(found(&board, "E-SYNTH-PROCESS-007").is_empty());
}

#[test]
fn a_defined_manufacturer_wins_over_the_boards_limits_too() {
    let board = board_with(
        "import \"fabs.synth\"\nboard \"main\" {\n  layers 4\n  manufacturer \"MyFab\"\n  limits { min_clearance 0.1mm min_drill 0.3mm }\n}\n",
        &[("fabs.synth", FABS)],
    );
    let profile = ManufacturerProfile::for_board(&board);
    assert_eq!(profile.min_copper_clearance_nm, 150_000);
    assert_eq!(profile.min_drill_diameter_nm, 200_000);
    let warnings = found(&board, "W-SYNTH-PROCESS-002");
    assert_eq!(warnings.len(), 1);
    let named = format!("{:?}", warnings[0].found);
    assert!(
        named.contains("min_clearance 0.100 mm (manufacturer 0.150 mm)"),
        "{named}"
    );
    assert!(!named.contains("min_drill"), "{named}");
}

#[test]
fn a_definition_only_applies_to_a_board_that_names_it() {
    // Defined and not selected: the default profile.
    let board = board_with(
        "import \"fabs.synth\"\nboard \"main\" {\n  layers 4\n}\n",
        &[("fabs.synth", FABS)],
    );
    let (profile, source) = ManufacturerProfile::resolve_for_board(&board);
    assert_eq!(profile, ManufacturerProfile::for_layers("", 4));
    assert!(matches!(source, LimitsSource::DefaultProfile { .. }));
    // A built-in name with definitions in scope is still the built-in.
    let board = board_with(
        "import \"fabs.synth\"\nboard \"main\" {\n  layers 4\n  manufacturer \"pcbway\"\n}\n",
        &[("fabs.synth", FABS)],
    );
    assert_eq!(
        ManufacturerProfile::for_board(&board),
        ManufacturerProfile::for_layers("pcbway", 4)
    );
}

#[test]
fn a_definition_may_not_take_a_built_in_name() {
    for name in ["jlcpcb", "jlc-advanced", "PCBWay", "oshpark"] {
        let board = board(
            4,
            &format!("manufacturer \"{name}\" {{ min_via_diameter 0.4mm }}"),
        );
        let errors = found(&board, "E-SYNTH-PROCESS-007");
        assert_eq!(errors.len(), 1, "{name}");
        assert!(errors[0].severity.is_blocking(), "{name}");
    }
    // A name nobody defines and no profile has is still the old warning.
    let unknown = board(4, "manufacturer \"MyFab\"");
    assert_eq!(found(&unknown, "W-SYNTH-PROCESS-001").len(), 1);
}

#[test]
fn the_designs_minimum_holds_on_top_of_its_limits() {
    let board = board(
        4,
        "limits { min_via_diameter 0.4mm min_drill 0.2mm min_annular_ring 0.1mm }\nminimum { via_diameter 0.6mm trace_width 0.2mm }",
    );
    let profile = ManufacturerProfile::for_board(&board);
    assert_eq!(profile.min_via_diameter_nm(), 600_000);
    assert_eq!(profile.min_trace_width_nm, 200_000);
    assert_eq!(profile.min_annular_ring_nm, 100_000);
}

#[test]
fn a_net_class_via_is_judged_by_the_limits_the_board_is_held_to() {
    let class = "netclass \"SIG\" { via_diameter 0.4mm via_drill 0.2mm }";
    // Under the default ring.
    assert_eq!(found(&board(4, class), "E-SYNTH-PROCESS-003").len(), 1);
    // The board's own limits allow it.
    let own = board(
        4,
        &format!("limits {{ min_via_diameter 0.4mm min_annular_ring 0.1mm }}\n{class}"),
    );
    assert!(found(&own, "E-SYNTH-PROCESS-003").is_empty());
    // Limits that ask for a larger via than the hole and ring need refuse it.
    let larger = board(
        4,
        &format!("limits {{ min_via_diameter 0.6mm min_annular_ring 0.1mm }}\n{class}"),
    );
    let refused = found(&larger, "E-SYNTH-PROCESS-003");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(format!("{:?}", refused[0].expected).contains("0.600 mm"));
}
