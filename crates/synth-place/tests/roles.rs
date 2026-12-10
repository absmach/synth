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
fn a_balun_is_an_rf_part_by_kind() {
    let board = board_from_source(
        r#"board "rf" { layers 2
            component BAL1: balun "balun_2g4"
        }"#,
    );
    let classified = classify(&board);
    let bal = id(&board, "BAL1");

    assert!(classified.has(bal, PartRole::Rf), "{classified:?}");
    assert_eq!(
        classified.evidence(bal, PartRole::Rf),
        Some(RoleEvidence::ByKind)
    );
    assert!(!classified.has(bal, PartRole::Noisy), "{classified:?}");
}

#[test]
fn a_balun_registry_part_declared_as_an_ic_is_still_rf_by_id() {
    // The registry's balun is `kind = "filter"`; the RF classification must
    // come from its id, not from treating every filter as an RF part.
    let board = board_from_source(
        r#"board "rf" { layers 2
            component BAL1: ic "balun_2g4"
        }"#,
    );
    let classified = classify(&board);
    let bal = id(&board, "BAL1");

    assert!(classified.has(bal, PartRole::Rf), "{classified:?}");
    assert_eq!(
        classified.evidence(bal, PartRole::Rf),
        Some(RoleEvidence::ByKind)
    );
}

#[test]
fn a_microcontroller_with_an_rf_feed_pin_is_not_an_rf_part() {
    // The nRF52840 has an `rf_feed` pin, which makes it sensitive by pin. A
    // feed pin is an output into the RF front end, not evidence that the whole
    // part is one: calling it RF would put every ground pad of the MCU under
    // the RF pad rule.
    let board = board_from_source(
        r#"board "nrf" { layers 2
            component U1: mcu "nrf52840"
        }"#,
    );
    let classified = classify(&board);
    let u1 = id(&board, "U1");

    assert!(!classified.has(u1, PartRole::Rf), "{classified:?}");
    assert!(classified.has(u1, PartRole::Sensitive), "{classified:?}");
}

#[test]
fn a_cellular_modem_is_an_rf_part_by_kind() {
    // The BG95 has an `rf_feed` pin, but a feed pin no longer assigns Rf: the
    // modem's kind does. Its ground pads are part of the radio's return, so
    // dropping the by-pin rule must not lose the role.
    let board = board_from_source(
        r#"board "modem" { layers 2
            component U1: modem "bg95"
        }"#,
    );
    let classified = classify(&board);
    let u1 = id(&board, "U1");

    assert!(classified.has(u1, PartRole::Rf), "{classified:?}");
    assert_eq!(
        classified.evidence(u1, PartRole::Rf),
        Some(RoleEvidence::ByKind)
    );
}

#[test]
fn an_emi_filter_is_not_an_rf_part() {
    // A part declared as a filter is not automatically an RF front end: an
    // EMI filter is a passive on a supply, not a balun or an LNA.
    let board = board_from_source(
        r#"board "emi" { layers 2
            component FL1: filter "ferrite_bead_0603" value "600R"
        }"#,
    );
    let classified = classify(&board);
    let fl1 = id(&board, "FL1");

    assert!(!classified.has(fl1, PartRole::Rf), "{classified:?}");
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

const LDO_SOURCE: &str = r#"board "ldo" { layers 2
  component U1: regulator "ams1117_3v3"
  component U2: mcu "stm32g030f6p6"
  component C1: capacitor "c_generic_0805" value "10uF"
  component C2: capacitor "c_generic_0805" value "10uF"
  power "+5V" 5v { U1.vin }
  power "+3V3" 3.3v { U1.vout U2.vdd }
  connect U1.gnd -> C1.p2 as "GND"
  connect U2.vss -> C1.p2
  connect U1.vin -> C1.p1
  connect U1.vout -> C2.p1
}"#;

fn ldo_board_with_load(load_ma: Option<f64>) -> Board {
    let mut board = board_from_source(LDO_SOURCE);
    let load = board
        .components
        .iter_mut()
        .find(|component| component.refdes == "U2")
        .expect("load");
    load.part.as_mut().expect("part").operating_conditions =
        load_ma.map(|max_current_ma| synth_registry::OperatingConditions {
            max_current_ma: Some(max_current_ma),
            ..Default::default()
        });
    board
}

#[test]
fn an_ldo_is_hot_by_load_when_its_rail_draws_current() {
    // (5 V - 3.3 V) x 1 A x 90 C/W = 153 C rise.
    let board = ldo_board_with_load(Some(1000.0));
    let classified = classify(&board);
    let u1 = id(&board, "U1");

    assert!(classified.has(u1, PartRole::Hot), "{classified:?}");
    assert_eq!(
        classified.evidence(u1, PartRole::Hot),
        Some(RoleEvidence::ByLoad)
    );
}

#[test]
fn an_ldo_feeding_a_light_load_is_not_hot() {
    // 1.7 V x 10 mA x 90 C/W = 1.5 C rise, whatever the package rating says.
    let board = ldo_board_with_load(Some(10.0));
    let classified = classify(&board);

    assert!(
        !classified.has(id(&board, "U1"), PartRole::Hot),
        "{classified:?}"
    );
}

#[test]
fn an_ldo_with_no_known_load_gets_an_assumption_not_a_role() {
    let board = ldo_board_with_load(None);
    let classified = classify(&board);

    assert!(
        !classified.has(id(&board, "U1"), PartRole::Hot),
        "{classified:?}"
    );
    assert!(
        classified
            .assumptions
            .iter()
            .any(|note| note.contains("U1") && note.contains("load")),
        "{:?}",
        classified.assumptions
    );
}

#[test]
fn a_downstream_regulators_budget_is_not_counted_as_load() {
    // U2 supplies a rail (power_budget = true), so its 1 A is a budget, not a
    // draw. Nothing else loads the rail: no Hot role, an assumption instead.
    let mut board = ldo_board_with_load(Some(1000.0));
    board
        .components
        .iter_mut()
        .find(|component| component.refdes == "U2")
        .and_then(|component| component.part.as_mut())
        .and_then(|part| part.operating_conditions.as_mut())
        .expect("load")
        .power_budget = Some(true);
    let classified = classify(&board);

    assert!(
        !classified.has(id(&board, "U1"), PartRole::Hot),
        "{classified:?}"
    );
    assert!(
        classified
            .assumptions
            .iter()
            .any(|note| note.contains("U1") && note.contains("load")),
        "{:?}",
        classified.assumptions
    );
}
