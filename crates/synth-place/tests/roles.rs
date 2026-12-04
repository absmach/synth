// SPDX-License-Identifier: Apache-2.0

//! Placement roles: which parts a guide says to keep apart, and why.

use std::path::{Path, PathBuf};

use synth_ir::Board;
use synth_place::roles::{PartRole, RoleEvidence, classify, closest_noise_pair, role_warnings};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root")
}

fn board_from_source(source: &str) -> Board {
    let file = "roles.synth".to_string();
    let parse = synth_parser::parse(source, file.clone());
    let registry = synth_registry::load_dir(&workspace_root().join("registry").join("parts"))
        .expect("registry loads");
    synth_ir::lower(parse.ast.as_ref().expect("parse ok"), &registry, &file)
        .board
        .expect("board lowered")
}

fn role_board() -> Board {
    board_from_source(
        r#"board "roles" { layers 2
            component U1: regulator "lmr38010"
            component U2: sensor "tmp117_temperature"
            component R1: resistor "r_generic_0603" value "10k"
        }"#,
    )
}

fn id(board: &Board, refdes: &str) -> synth_ir::ComponentId {
    board
        .components
        .iter()
        .find(|component| component.refdes == refdes)
        .expect("component")
        .id
}

#[test]
fn a_switch_node_pin_makes_a_regulator_noisy() {
    let board = role_board();
    let classified = classify(&board);
    let u1 = id(&board, "U1");

    assert!(classified.has(u1, PartRole::Noisy), "{classified:?}");
    assert_eq!(
        classified.evidence(u1, PartRole::Noisy),
        Some(RoleEvidence::ByPin)
    );
}

#[test]
fn a_temperature_sensor_is_temperature_and_stress_sensitive() {
    let board = role_board();
    let classified = classify(&board);
    let u2 = id(&board, "U2");

    assert!(
        classified.has(u2, PartRole::TempSensitive),
        "{classified:?}"
    );
    assert!(classified.has(u2, PartRole::StressSensitive));
    assert_eq!(
        classified.evidence(u2, PartRole::TempSensitive),
        Some(RoleEvidence::ByKind)
    );
}

#[test]
fn a_sensor_declared_as_an_ic_still_uses_its_registry_kind() {
    let board = board_from_source(
        r#"board "kind_fallback" { layers 2
            component U2: ic "tmp117_temperature"
        }"#,
    );
    let classified = classify(&board);
    let u2 = id(&board, "U2");

    assert!(
        classified.has(u2, PartRole::TempSensitive),
        "{classified:?}"
    );
    assert_eq!(
        classified.evidence(u2, PartRole::TempSensitive),
        Some(RoleEvidence::ByKind)
    );
}

#[test]
fn a_plain_resistor_has_no_role() {
    let board = role_board();
    let classified = classify(&board);

    assert!(
        classified.roles(id(&board, "R1")).is_empty(),
        "{classified:?}"
    );
}

#[test]
fn an_unresolved_part_gets_an_assumption() {
    let board = board_from_source(
        r#"board "unknown" { layers 2
            component U9: ic "not_a_registry_part"
        }"#,
    );
    let classified = classify(&board);
    let u9 = id(&board, "U9");

    assert!(classified.roles(u9).is_empty());
    assert!(
        classified
            .assumptions
            .iter()
            .any(|line| line.contains("U9")),
        "{classified:?}"
    );
}

#[test]
fn a_noisy_and_a_sensitive_part_in_one_group_are_not_measured_apart() {
    use synth_geometry::{Layer, Point, Rect, Rotation, mm_to_nm};
    use synth_place::{ComponentPlacement, Placement};

    let board = board_from_source(
        r#"board "same_group" { layers 2
            group "POWER" {
                component U1: regulator "lmr38010"
                component U2: opamp "tl072_dual"
            }
        }"#,
    );
    let u1 = id(&board, "U1");
    let u2 = id(&board, "U2");
    let placed = |id| ComponentPlacement {
        id,
        center: Point::new(mm_to_nm(10.0), mm_to_nm(10.0)),
        rotation: Rotation::Zero,
        layer: Layer::Top,
    };
    let placement = Placement {
        board_outline: Rect::new(Point::new(0, 0), Point::new(mm_to_nm(40.0), mm_to_nm(40.0))),
        components: vec![placed(u1), placed(u2)],
    };
    let classified = classify(&board);

    assert!(
        synth_place::roles::closest_noise_pair(&board, &placement, &classified).is_none(),
        "parts inside one declared group are not measured apart"
    );
}

/// known_gap: the guide readings are centre-to-centre, so two large parts
/// can overlap their courtyards without crossing the 5 mm noise threshold.
/// Courtyard clearance is the fix if DRC must catch the physical conflict.
#[test]
fn known_gap_courtyard_overlap_beyond_the_centre_threshold_is_not_a_warning() {
    use synth_geometry::{Layer, Point, Rect, Rotation, mm_to_nm};
    use synth_place::{ComponentPlacement, Placement};

    let board = board_from_source(
        r#"board "overlap_gap" { layers 2
            group "POWER" {
                component U1: regulator "lmr38010"
            }
            group "AFE" {
                component U2: opamp "tl072_dual"
            }
        }"#,
    );
    let placed = |refdes: &str, x_mm: f64| ComponentPlacement {
        id: id(&board, refdes),
        center: Point::new(mm_to_nm(x_mm), mm_to_nm(10.0)),
        rotation: Rotation::Zero,
        layer: Layer::Top,
    };
    let placement = Placement {
        board_outline: Rect::new(Point::new(0, 0), Point::new(mm_to_nm(40.0), mm_to_nm(40.0))),
        components: vec![placed("U1", 10.0), placed("U2", 15.5)],
    };
    let classified = classify(&board);
    let pair = closest_noise_pair(&board, &placement, &classified).expect("pair");

    assert_eq!(pair.distance_mm, 5.5);
    assert!(
        !role_warnings(&board, &placement)
            .iter()
            .any(|warning| warning.code == "W-SYNTH-DRC-026"),
        "the 5 mm centre threshold is quiet at 5.5 mm even though the \
         lmr38010 and tl072 courtyards overlap"
    );
}

#[test]
fn describe_placement_surfaces_the_stress_warning() {
    use synth_geometry::{Layer, Point, Rect, Rotation, mm_to_nm};
    use synth_place::{ComponentPlacement, Placement};

    let board = board_from_source(
        r#"board "stress" { layers 2
            component Y1: crystal "xtal_generic"
            component H1: mounting_hole "mounting_hole_m2_5"
        }"#,
    );
    let placed = |refdes: &str, x_mm: f64| ComponentPlacement {
        id: id(&board, refdes),
        center: Point::new(mm_to_nm(x_mm), mm_to_nm(10.0)),
        rotation: Rotation::Zero,
        layer: Layer::Top,
    };
    let placement = Placement {
        board_outline: Rect::new(Point::new(0, 0), Point::new(mm_to_nm(40.0), mm_to_nm(40.0))),
        components: vec![placed("Y1", 10.0), placed("H1", 11.0)],
    };

    let description = synth_place::describe_placement(&board, &placement);

    assert!(
        description
            .functional_warnings
            .iter()
            .any(|warning| { warning.contains("W-SYNTH-DRC-028") && warning.contains("by kind") }),
        "{:?}",
        description.functional_warnings
    );
}
