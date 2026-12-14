// SPDX-License-Identifier: Apache-2.0

use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .unwrap()
}

fn registry_dir() -> PathBuf {
    workspace_root().join("registry").join("parts")
}

fn validate_once(source: &str, filename: &str) -> Vec<synth_diagnostics::Diagnostic> {
    let parse = synth_parser::parse(source, filename.to_string());
    let mut diagnostics = parse.diagnostics;
    if let Some(ast) = parse.ast.as_ref() {
        let loader = synth_ir::MemoryImportLoader::default();
        let resolved = synth_ir::resolve_imports(ast, &loader, filename);
        diagnostics.extend(resolved.diagnostics);
        let registry = synth_registry::load_dir(&registry_dir()).expect("seed registry must load");
        let lowered = synth_ir::lower(&resolved.program, &registry, filename);
        diagnostics.extend(lowered.diagnostics);
        if let Some(board) = lowered.board.as_ref() {
            diagnostics.extend(synth_validate::run_erc(board, filename));
        }
    }
    diagnostics
}

#[test]
fn test_power_domain_clash_emits_power_005() {
    let fixture_path = workspace_root()
        .join("fixtures")
        .join("erc")
        .join("E-SYNTH-POWER-005__domain_mismatch.synth");
    let source = std::fs::read_to_string(&fixture_path).expect("fixture file exists");
    let filename = "E-SYNTH-POWER-005__domain_mismatch.synth";

    let diags = validate_once(&source, filename);
    let power_diag = diags
        .iter()
        .find(|d| d.code == "E-SYNTH-POWER-005")
        .expect("E-SYNTH-POWER-005 diagnostic must be emitted for 5V and 3.3V power output clash");

    assert!(
        power_diag.title.contains("clash") || power_diag.title.contains("mismatch"),
        "Diagnostic title should indicate voltage domain mismatch/clash"
    );
}

#[test]
fn test_level_shifter_prevents_power_005() {
    let fixture_path = workspace_root()
        .join("fixtures")
        .join("erc")
        .join("pass__power_005_level_shifter.synth");
    let source = std::fs::read_to_string(&fixture_path).expect("fixture file exists");
    let filename = "pass__power_005_level_shifter.synth";

    let diags = validate_once(&source, filename);
    let power_005_count = diags
        .iter()
        .filter(|d| d.code == "E-SYNTH-POWER-005")
        .count();
    assert_eq!(
        power_005_count, 0,
        "Level shifter isolated domains should not trigger E-SYNTH-POWER-005"
    );
}

fn logic_board(wiring: &str) -> synth_ir::Board {
    let source = format!(
        r#"board "logic_levels" {{
            layers 2
            component U1: mcu "esp32_c3_mini"
            component U2: modem "bg95"
            power "MCU" 3.3v
            {wiring}
        }}"#
    );
    let file = "logic_levels.synth";
    let parse = synth_parser::parse(&source, file.to_string());
    assert!(parse.diagnostics.is_empty(), "{:?}", parse.diagnostics);
    let registry = synth_registry::load_dir(&registry_dir()).expect("seed registry must load");
    let lowered = synth_ir::lower(&parse.ast.unwrap(), &registry, file);
    assert!(lowered.diagnostics.is_empty(), "{:?}", lowered.diagnostics);
    lowered.board.expect("board lowers")
}

fn mismatches(board: &synth_ir::Board) -> Vec<synth_diagnostics::Diagnostic> {
    synth_validate::run_erc(board, "logic_levels.synth")
        .into_iter()
        .filter(|d| d.code == "E-SYNTH-POWER-005")
        .collect()
}

#[test]
fn esp32_tx_overdrives_bg95_rx() {
    let board = logic_board(
        r#"
        net "MCU" { U1.vdd }
        connect U1.txd0 -> U2.rx
    "#,
    );
    let hits = mismatches(&board);
    assert_eq!(hits.len(), 1, "{hits:?}");
    let msg = hits[0].message.as_deref().unwrap();
    for detail in [
        "U1.txd0",
        "3.3 V",
        "U2.rx",
        "2.09 V",
        "level shifter",
        "txs0108e",
        "<= 1.8 V",
    ] {
        assert!(msg.contains(detail), "{msg}");
    }
}

#[test]
fn translated_uart_is_isolated() {
    let board = logic_board(
        r#"
        component U3: level_shifter "txs0108e"
        net "MCU" { U1.vdd, U3.vccb }
        net "IO" { U2.vdd_ext, U3.vcca, U3.oe }
        connect U1.txd0 -> U3.b1
        connect U3.a1 -> U2.rx
    "#,
    );
    assert!(mismatches(&board).is_empty());
}

#[test]
fn bg95_tx_to_esp32_rx_does_not_drive_in_reverse() {
    let board = logic_board(
        r#"
        net "MCU" { U1.vdd }
        connect U2.tx -> U1.rxd0
    "#,
    );
    assert!(mismatches(&board).is_empty());
}

#[test]
fn floating_mcu_supply_has_no_assumed_logic_level() {
    let board = logic_board("connect U1.txd0 -> U2.rx");
    assert!(mismatches(&board).is_empty());
}

#[test]
fn highest_driver_wins_for_each_overstressed_pin() {
    let board = logic_board(
        r#"
        net "MCU" { U1.vdd }
        net "shared" { U1.io2, U2.gpio1_pad25, U2.ap_ready }
    "#,
    );
    let hits = mismatches(&board);
    assert_eq!(hits.len(), 2, "{hits:?}");
    for receiver in ["U2.gpio1_pad25", "U2.ap_ready"] {
        assert!(hits.iter().any(|d| {
            d.message
                .as_ref()
                .is_some_and(|msg| msg.contains("U1.io2") && msg.contains(receiver))
        }));
    }
}

fn mcu_pin<'a>(board: &'a mut synth_ir::Board, name: &str) -> &'a mut synth_registry::Pin {
    let mcu = &mut board.components[0];
    let (pin, _) = mcu.find_pin(name).unwrap();
    &mut mcu.part.as_mut().unwrap().pins[pin.0 as usize]
}

#[test]
fn open_drain_outputs_do_not_set_the_logic_high() {
    use synth_registry::ElectricalType;
    let mut board = logic_board(
        r#"
        net "MCU" { U1.vdd }
        connect U1.io2 -> U2.rx
    "#,
    );
    for (kind, expected) in [
        (ElectricalType::OpenDrainLow, 0),
        (ElectricalType::OpenDrainHigh, 0),
        (ElectricalType::ThreeStatable, 1),
        (ElectricalType::Output, 1),
    ] {
        mcu_pin(&mut board, "io2").electrical_type = kind;
        assert_eq!(mismatches(&board).len(), expected, "{kind:?}");
    }
}

#[test]
fn every_supply_must_be_known_and_agree_unless_pin_has_its_own_level() {
    use synth_registry::ElectricalType;
    let mut board = logic_board(
        r#"
        net "MCU" { U1.vdd }
        power "OTHER" 1.8v
        net "OTHER" { U1.io2 }
        connect U1.txd0 -> U2.rx
    "#,
    );
    mcu_pin(&mut board, "io2").electrical_type = ElectricalType::PowerInput;
    assert!(mismatches(&board).is_empty());
    let other = board
        .nets
        .iter()
        .position(|net| net.name == "OTHER")
        .unwrap();
    board.nets[other].voltage = None;
    assert!(mismatches(&board).is_empty());
    board.nets[other].voltage = Some(synth_ir::Voltage::from_v(3.3));
    assert_eq!(mismatches(&board).len(), 1);
    mcu_pin(&mut board, "txd0").voltage_max_v = Some(5.0);
    assert!(mismatches(&board).is_empty());
    board.nets[other].voltage = Some(synth_ir::Voltage::from_v(1.8));
    mcu_pin(&mut board, "txd0").voltage_nominal_v = Some(3.3);
    assert_eq!(mismatches(&board).len(), 1);
}

#[test]
fn overvoltage_must_exceed_the_margin() {
    let mut board = logic_board("connect U1.txd0 -> U2.rx");
    mcu_pin(&mut board, "txd0").voltage_nominal_v = Some(2.39);
    assert!(mismatches(&board).is_empty());
    mcu_pin(&mut board, "txd0").voltage_nominal_v = Some(2.391);
    assert_eq!(mismatches(&board).len(), 1);
}
