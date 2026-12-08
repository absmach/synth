// SPDX-License-Identifier: Apache-2.0

//! `E-SYNTH-POWER-003`: what does and does not supply a power pin. The wrong
//! boards here are from one that was generated for real: its BME680 had the I/O
//! supply on USB data, and one ground pin on nothing but a capacitor.

use std::path::Path;

/// The nets without a source, on a BME680 with `wiring` for the pins that are
/// not connected yet: `vddio` (I/O supply) and `gnd2`.
fn unpowered(wiring: &str) -> Vec<String> {
    let source = format!(
        r#"board "b" {{
  layers 2
  component J1: connector "usb_c_receptacle"
  component J2: connector "header_1x4"
  component U1: regulator "ams1117_3v3"
  component U2: sensor "bme680_lga8"
  component C1: capacitor "c_generic_0603" value "100nF"
  component C2: capacitor "c_generic_0603" value "100nF"
  component R1: resistor "r_generic_0603" value "10"
  connect J1.vbus -> U1.vin
  connect J1.gnd -> U1.gnd
  connect U1.vout -> U2.vdd
  connect U1.gnd -> U2.gnd
  connect U1.vout -> C1.p1
  connect U1.gnd -> C1.p2
  {wiring}
}}"#
    );
    let file = "power_source.synth".to_string();
    let parse = synth_parser::parse(&source, file.clone());
    let ast = parse.ast.as_ref().expect("source must parse");
    let parts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registry/parts");
    let registry = synth_registry::load_dir(&parts).expect("registry must load");
    let lowered = synth_ir::lower(ast, &registry, &file);
    let board = lowered.board.as_ref().expect("board must lower");
    synth_validate::run_erc(board, &file)
        .into_iter()
        .filter(|d| d.code == "E-SYNTH-POWER-003")
        .map(|d| d.found.unwrap_or_default())
        .collect()
}

#[test]
fn a_rail_a_series_resistor_and_a_header_supply_a_pin() {
    let ground = "connect U2.gnd2 -> U1.gnd\n";
    for supply in [
        "connect U1.vout -> U2.vddio",
        "connect J1.vbus -> U2.vddio",
        "connect J2.p1 -> U2.vddio",
        "connect U1.vout -> R1.p1\n connect R1.p2 -> U2.vddio",
    ] {
        let found = unpowered(&format!("{ground}{supply}"));
        assert!(found.is_empty(), "{supply}: {found:?}");
    }
}

#[test]
fn a_signal_pin_of_a_connector_does_not() {
    for pin in ["dp", "dn", "cc1"] {
        let found = unpowered(&format!(
            "connect U2.gnd2 -> U1.gnd\n connect J1.{pin} -> U2.vddio"
        ));
        assert_eq!(found.len(), 1, "{pin}: {found:?}");
        assert!(found[0].contains("vddio"), "{pin}: {found:?}");
    }
}

#[test]
fn a_capacitor_to_a_rail_does_not() {
    let found = unpowered(
        "connect U1.vout -> U2.vddio\n connect U2.vddio -> C2.p1\n connect U2.gnd2 -> C2.p2",
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("gnd2"), "{found:?}");
}
