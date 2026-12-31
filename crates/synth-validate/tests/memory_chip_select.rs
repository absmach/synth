// SPDX-License-Identifier: Apache-2.0

//! A memory's chip select must be held high while the controller is in reset.

use std::path::Path;

use synth_diagnostics::Severity;
use synth_validate::run_erc;

fn findings(body: &str) -> Vec<(Severity, String)> {
    let parts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registry/parts");
    let registry = synth_registry::load_dir(&parts).expect("seed registry loads");
    let source = format!(
        "board \"t\" {{\n  layers 2\n  power \"VCC\" 3.3v\n  power \"GND\" 0v\n  component U1: mcu \"atmega328p\"\n  component U2: memory \"w25q128_flash\"\n{body}\n}}\n"
    );
    let parse = synth_parser::parse(&source, "t.synth".to_string());
    assert!(parse.diagnostics.is_empty(), "{:?}", parse.diagnostics);
    let ast = parse.ast.as_ref().expect("source parses");
    let board = synth_ir::lower(ast, &registry, "t.synth")
        .board
        .expect("source lowers");
    run_erc(&board, "t.synth")
        .into_iter()
        .filter(|diagnostic| diagnostic.code == "W-SYNTH-SPI-003")
        .map(|diagnostic| (diagnostic.severity, diagnostic.found.unwrap_or_default()))
        .collect()
}

#[test]
fn a_select_with_no_resistor_is_reported() {
    let found = findings("  connect U1.pb2_ss -> U2.cs");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, Severity::Warning);
    assert!(found[0].1.contains("U2"), "{found:?}");
}

#[test]
fn a_pull_up_clears_it() {
    let found = findings(
        "  component R1: resistor \"r_generic_0603\" value \"10k\"\n  connect U1.pb2_ss -> U2.cs\n  connect U2.cs -> R1.p1\n  connect R1.p2 -> \"VCC\"",
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_pull_down_does_not() {
    let found = findings(
        "  component R1: resistor \"r_generic_0603\" value \"10k\"\n  connect U1.pb2_ss -> U2.cs\n  connect U2.cs -> R1.p1\n  connect R1.p2 -> \"GND\"",
    );
    assert_eq!(found.len(), 1, "{found:?}");
}

#[test]
fn a_pull_up_and_a_pull_down_do_not_guarantee_a_high_level() {
    let found = findings(
        "  component R1: resistor \"r_generic_0603\" value \"10k\"\n  component R2: resistor \"r_generic_0603\" value \"10k\"\n  connect U1.pb2_ss -> U2.cs\n  connect U2.cs -> R1.p1\n  connect R1.p2 -> \"VCC\"\n  connect U2.cs -> R2.p1\n  connect R2.p2 -> \"GND\"",
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, Severity::Warning);
    assert!(found[0].1.contains("not guaranteed high"), "{found:?}");
}

#[test]
fn a_divider_elsewhere_on_the_supply_does_not_undo_a_pull_up() {
    let found = findings(
        "  component R1: resistor \"r_generic_0603\" value \"10k\"\n  component R2: resistor \"r_generic_0603\" value \"10k\"\n  component R3: resistor \"r_generic_0603\" value \"10k\"\n  connect U1.pb2_ss -> U2.cs\n  connect U2.cs -> R1.p1\n  connect R1.p2 -> \"VCC\"\n  connect R2.p1 -> \"VCC\"\n  connect R2.p2 -> R3.p1\n  connect R3.p2 -> \"GND\"",
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_select_tied_to_ground_is_a_choice() {
    assert!(findings("  connect U2.cs -> \"GND\"").is_empty());
}

#[test]
fn a_dedicated_flash_port_holds_its_own_select() {
    assert!(findings("  component U3: mcu \"rp2350\"\n  connect U3.qspi_ss -> U2.cs").is_empty());
}
