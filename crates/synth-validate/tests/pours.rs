// SPDX-License-Identifier: Apache-2.0

//! `pour` blocks: `E-SYNTH-POUR-001` when a pour names something the exporter
//! could not place it round. The parts are defined here, so the tests do not
//! depend on registry data.

use synth_diagnostics::Diagnostic;

const RESISTOR: &str = r#"
id = "t_res"
kind = "resistor"

[[pins]]
name = "p1"
number = "1"
electrical_type = "passive"

[[pins]]
name = "p2"
number = "2"
electrical_type = "passive"
"#;

/// R1 and R2 share `HI`; R3 is on `LO` only. `pours` is spliced in.
fn run(pours: &str) -> Vec<Diagnostic> {
    let registry = synth_registry::load_from_strs(&[("t_res.synth.toml", RESISTOR)])
        .expect("test parts must load");
    let src = format!(
        r#"board "t" {{
  layers 4
  component R1: resistor "t_res" value "10k"
  component R2: resistor "t_res" value "10k"
  component R3: resistor "t_res" value "10k"
  net "HI" {{ R1.p2 R2.p1 }}
  net "LO" {{ R1.p1 R3.p1 }}
  net "RET" {{ R2.p2 R3.p2 }}
{pours}
}}"#
    );
    let filename = "pours.synth".to_string();
    let parse = synth_parser::parse(&src, filename.clone());
    assert!(
        parse
            .diagnostics
            .iter()
            .all(|d| !d.code.starts_with("E-SYNTH-PARSE")),
        "{:?}",
        parse.diagnostics
    );
    let ast = parse.ast.as_ref().expect("source must parse");
    let lowered = synth_ir::lower(ast, &registry, &filename);
    let board = lowered.board.as_ref().expect("board must lower");
    synth_validate::run_erc(board, &filename)
        .into_iter()
        .filter(|d| d.code == "E-SYNTH-POUR-001")
        .collect()
}

fn titles(diagnostics: &[Diagnostic]) -> Vec<&str> {
    diagnostics.iter().map(|d| d.title.as_str()).collect()
}

#[test]
fn a_pour_round_parts_on_its_net_is_clean() {
    let d = run(r#"  pour "HI" { around R1, R2 layers "F.Cu", "In1.Cu" margin 0.4mm }"#);
    assert!(d.is_empty(), "{d:?}");
}

#[test]
fn a_pour_on_an_undeclared_net_is_refused() {
    let d = run(r#"  pour "NOPE" { around R1 }"#);
    assert_eq!(
        titles(&d),
        ["pour names a net the design does not declare"],
        "{d:?}"
    );
}

#[test]
fn a_pour_round_a_missing_part_is_refused() {
    let d = run(r#"  pour "HI" { around R1, R9 }"#);
    assert_eq!(
        titles(&d),
        ["pour names a part the design does not declare"],
        "{d:?}"
    );
}

#[test]
fn a_pour_round_a_part_off_its_net_is_refused() {
    let d = run(r#"  pour "HI" { around R1, R3 }"#);
    assert_eq!(
        titles(&d),
        ["pour names a part with no pin on its net"],
        "{d:?}"
    );
}

#[test]
fn a_pour_on_a_layer_the_board_lacks_is_refused() {
    let d = run(r#"  pour "HI" { around R1, R2 layers "In3.Cu" }"#);
    assert_eq!(
        titles(&d),
        ["pour names a layer that is not copper on this board"],
        "{d:?}"
    );
}

#[test]
fn a_pour_with_no_around_is_a_parse_error() {
    let parse = synth_parser::parse(
        "board \"t\" {\n  layers 2\n  pour \"HI\" { layers \"F.Cu\" }\n}",
        "pours.synth",
    );
    assert!(
        parse
            .diagnostics
            .iter()
            .any(|d| d.code == "E-SYNTH-PARSE-056"),
        "{:?}",
        parse.diagnostics
    );
}
