// SPDX-License-Identifier: Apache-2.0

//! A `gpio` pin can be muxed onto any bus, so the bus functions it lists say
//! nothing about a net unless the net's name or a dedicated peer does.

use std::path::Path;

use synth_diagnostics::Diagnostic;

fn validate(body: &str) -> Vec<Diagnostic> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registry/parts");
    let registry = synth_registry::load_dir(&dir).expect("registry must load");
    let src = format!("board \"t\" {{\n  layers 2\n  component U1: mcu \"nrf52840\"\n{body}\n}}");
    let parse = synth_parser::parse(&src, "t.synth".to_string());
    let ast = parse.ast.as_ref().expect("source must parse");
    let board = synth_ir::lower(ast, &registry, "t.synth")
        .board
        .expect("source must lower");
    synth_validate::run_erc_with_config(&board, "t.synth", &synth_validate::ErcConfig::default())
}

/// The value E-SYNTH-VALUE-001 suggests for `R1`.
fn suggested_resistance(body: &str) -> String {
    validate(body)
        .into_iter()
        .filter(|d| d.code == "E-SYNTH-VALUE-001")
        .filter_map(|d| d.message)
        .find(|m| m.contains("R1"))
        .expect("R1 has no value")
}

#[test]
fn an_led_on_a_gpio_pin_gets_a_series_resistor() {
    let message = suggested_resistance(
        r#"  component R1: resistor "r_generic_0603"
  component D1: led "led_red_0603"
  connect U1.p0_13 -> R1.p1
  connect R1.p2 -> D1.anode
  connect D1.cathode -> U1.vss"#,
    );
    assert!(message.contains("\"330R\""), "{message}");
}

#[test]
fn a_named_i2c_net_on_gpio_pins_still_gets_a_bus_pull_up() {
    let message = suggested_resistance(
        r#"  component R1: resistor "r_generic_0603"
  connect U1.p0_13 -> R1.p1 as "I2C_SDA"
  connect R1.p2 -> U1.vdd"#,
    );
    assert!(message.contains("\"4.7k\""), "{message}");
}

#[test]
fn an_unnamed_net_to_an_i2c_sensor_still_gets_a_bus_pull_up() {
    let message = suggested_resistance(
        r#"  component U2: sensor "tmp117_temperature"
  component R1: resistor "r_generic_0603"
  connect U1.p0_13 -> U2.sda
  connect U1.p0_13 -> R1.p1
  connect R1.p2 -> U1.vdd"#,
    );
    assert!(message.contains("\"4.7k\""), "{message}");
}

fn missing_pull_ups(body: &str) -> usize {
    validate(body)
        .iter()
        .filter(|d| d.code == "E-SYNTH-CONNECT-009")
        .count()
}

#[test]
fn a_gpio_pin_does_not_hide_a_missing_open_drain_pull_up() {
    let body = r#"  component U2: sensor "tmp117_temperature"
  connect U2.alert -> U1.p0_13"#;
    assert_eq!(missing_pull_ups(body), 1);
}

#[test]
fn an_i2c_bus_on_gpio_pins_is_not_reported_as_open_drain() {
    // Named, or unnamed with a dedicated peer: E-SYNTH-I2C-002 covers both.
    let body = r#"  component U2: sensor "tmp117_temperature"
  connect U2.alert -> U1.p0_13 as "I2C_SDA"
  connect U2.alert -> U2.sda
  connect U1.p0_15 -> U2.scl
  connect U1.p0_15 -> U2.alert"#;
    assert_eq!(missing_pull_ups(body), 0);
}
