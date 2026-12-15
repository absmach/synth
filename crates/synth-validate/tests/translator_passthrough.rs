// SPDX-License-Identifier: Apache-2.0

//! A level translator channel carries whatever signal it is given. The
//! TXS0108E tags channels 1-2 for I²C and leaves 3-8 untagged, so a modem's
//! UART through it was refused on every channel and no repair could land.

use std::path::Path;

use synth_diagnostics::Diagnostic;

fn validate(src: &str) -> Vec<Diagnostic> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .unwrap();
    let registry = synth_registry::load_dir(&root.join("registry").join("parts")).unwrap();
    let parse = synth_parser::parse(src, "t.synth");
    let ast = parse.ast.as_ref().expect("source parses");
    let lowered = synth_ir::lower(ast, &registry, "t.synth");
    let mut all = parse.diagnostics;
    all.extend(lowered.diagnostics);
    if let Some(board) = lowered.board.as_ref() {
        all.extend(synth_validate::run_erc(board, "t.synth"));
    }
    all
}

fn bus_faults(diags: &[Diagnostic]) -> Vec<String> {
    // The board must lower: a misdeclared part would leave nothing to check.
    assert!(
        !diags
            .iter()
            .any(|d| d.code.starts_with("E-SYNTH-PARSE") || d.code == "E-SYNTH-COMP-004"),
        "the test board does not lower"
    );
    diags
        .iter()
        .filter(|d| matches!(d.code.as_str(), "E-SYNTH-UART-001" | "E-SYNTH-I2C-001"))
        .map(|d| format!("{}: {}", d.code, d.found.clone().unwrap_or_default()))
        .collect()
}

fn board(wiring: &str) -> String {
    format!(
        r#"board "b" {{
  layers 2
  component U1: mcu "esp32_wroom_32"
  component U4: modem "bg95"
  component U5: level_shifter "txs0108e"
{wiring}
}}"#
    )
}

#[test]
fn a_uart_through_an_untagged_translator_channel_is_accepted() {
    let diags = validate(&board(
        "  connect U4.tx -> U5.b3\n  connect U5.a3 -> U1.io3_rx\n  connect U4.rx -> U5.b4\n  connect U5.a4 -> U1.io1_tx",
    ));
    assert_eq!(bus_faults(&diags), Vec::<String>::new());
}

#[test]
fn a_uart_through_an_i2c_tagged_translator_channel_is_accepted() {
    // Channel 1 is tagged i2c_sda: it must not make the modem's TX line an
    // I²C bus.
    let diags = validate(&board(
        "  connect U4.tx -> U5.b1\n  connect U5.a1 -> U1.io3_rx",
    ));
    assert_eq!(bus_faults(&diags), Vec::<String>::new());
}

#[test]
fn a_uart_pin_on_a_plain_gpio_is_still_a_fault() {
    let diags = validate(&board("  connect U4.tx -> U1.io34"));
    let faults = bus_faults(&diags);
    assert!(
        faults
            .iter()
            .any(|f| f.starts_with("E-SYNTH-UART-001") && f.contains("io34")),
        "{faults:?}"
    );
}
