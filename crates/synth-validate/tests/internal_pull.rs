// SPDX-License-Identifier: Apache-2.0

//! A pin the part pulls inside, by its datasheet, may be left open. The BG95's
//! RESET_N is its PWRKEY, held at 1.5 V; leaving it open was refused as a
//! floating reset, and repairs that wired it to a button went in circles.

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

fn about(diags: &[Diagnostic], code: &str, pin: &str) -> bool {
    diags
        .iter()
        .any(|d| d.code == code && d.found.as_deref().is_some_and(|f| f.contains(pin)))
}

const MODEM: &str = r#"board "b" {
  layers 4
  component U1: modem "bg95"
  component R1: resistor "r_generic_0603" value "1k"
  connect U1.tx -> R1.p1
  connect R1.p2 -> U1.gnd
}"#;

#[test]
fn the_bg95_reset_left_open_is_not_a_floating_reset() {
    let diags = validate(MODEM);
    assert!(
        !diags
            .iter()
            .any(|d| d.code.starts_with("E-SYNTH-PARSE") || d.code == "E-SYNTH-COMP-004"),
        "the test board does not lower"
    );
    assert!(
        !about(&diags, "E-SYNTH-RESET-001", "reset_n"),
        "{:?}",
        diags
            .iter()
            .map(|d| (&d.code, &d.found))
            .collect::<Vec<_>>()
    );
    assert!(!about(&diags, "E-SYNTH-CONNECT-008", "reset_n"));
}

#[test]
fn a_reset_with_no_internal_pull_is_still_floating() {
    let registry = {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .canonicalize()
            .unwrap();
        synth_registry::load_dir(&root.join("registry").join("parts")).unwrap()
    };
    // Every other reset pin in the registry keeps the rule: only a datasheet
    // pull lets one float.
    let pulled: Vec<String> = registry
        .iter()
        .flat_map(|(_, part)| {
            part.pins
                .iter()
                .filter(|pin| pin.internal_pull.is_some())
                .map(move |pin| format!("{}.{}", part.id, pin.name))
        })
        .collect();
    assert_eq!(pulled, ["bg95.reset_n"]);
}
