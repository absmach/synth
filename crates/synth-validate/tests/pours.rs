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

/// What the parser says about `pour` in a two-layer board, as codes and
/// titles. The parser's recovery after any refused statement can also report
/// the board's closing brace (`E-SYNTH-PARSE-004`); that is not about the
/// pour and is left out.
fn parse_errors(pour: &str) -> Vec<(String, String)> {
    let source = format!("board \"t\" {{\n  layers 2\n  {pour}\n}}");
    synth_parser::parse(&source, "pours.synth")
        .diagnostics
        .iter()
        .filter(|d| d.code != "E-SYNTH-PARSE-004")
        .map(|d| (d.code.clone(), d.title.clone()))
        .collect()
}

#[test]
fn both_forms_of_a_pour_parse() {
    let around = parse_errors(r#"pour "HI" { around R1, R2 layers "F.Cu" margin 0.4mm }"#);
    assert!(around.is_empty(), "{around:?}");
    let polygon = parse_errors(
        r#"pour "HI" { polygon (12.5mm, 30mm) (80mm, 30mm) (80mm, 64mm) (12.5mm, 64mm) layers "F.Cu" }"#,
    );
    assert!(polygon.is_empty(), "{polygon:?}");
}

#[test]
fn a_polygon_pour_reaches_the_board_in_board_coordinates() {
    let registry = synth_registry::load_from_strs(&[("t_res.synth.toml", RESISTOR)])
        .expect("test parts must load");
    let source = r#"board "t" {
  layers 2
  component R1: resistor "t_res" value "10k"
  component R2: resistor "t_res" value "10k"
  net "HI" { R1.p2 R2.p1 }
  pour "HI" { polygon (12.5mm, 30mm) (80mm, 30mm) (80mm, 64.000001mm) layers "B.Cu" }
}"#;
    let parse = synth_parser::parse(source, "pours.synth");
    assert!(parse.diagnostics.is_empty(), "{:?}", parse.diagnostics);
    let lowered = synth_ir::lower(parse.ast.as_ref().unwrap(), &registry, "pours.synth");
    let board = lowered.board.expect("board must lower");
    let pour = &board.pours[0];
    assert!(pour.around.is_empty());
    assert_eq!(pour.layers, ["B.Cu"]);
    // Nanometres, and not shifted to the polygon's own corner as a board
    // outline's vertices are.
    let vertices: Vec<(i64, i64)> = pour.polygon.iter().map(|(x, y)| (x.0, y.0)).collect();
    assert_eq!(
        vertices,
        [
            (12_500_000, 30_000_000),
            (80_000_000, 30_000_000),
            (80_000_000, 64_000_001)
        ]
    );
}

#[test]
fn a_pour_with_both_regions_is_a_parse_error() {
    let errors = parse_errors(
        r#"pour "HI" { around R1 polygon (0mm, 0mm) (4mm, 0mm) (4mm, 4mm) layers "F.Cu" }"#,
    );
    assert_eq!(
        errors,
        [(
            "E-SYNTH-PARSE-056".to_string(),
            "pour gives its region twice".to_string()
        )]
    );
}

#[test]
fn a_pour_with_a_repeated_polygon_is_a_parse_error() {
    let errors = parse_errors(
        r#"pour "HI" { polygon (0mm, 0mm) (4mm, 0mm) (4mm, 4mm) layers "F.Cu" polygon (10mm, 10mm) (12mm, 10mm) (12mm, 12mm) }"#,
    );
    assert_eq!(
        errors,
        [(
            "E-SYNTH-PARSE-056".to_string(),
            "pour repeats its polygon".to_string()
        )]
    );
}

#[test]
fn a_pour_with_neither_region_says_so() {
    let errors = parse_errors(r#"pour "HI" { layers "F.Cu" }"#);
    assert_eq!(
        errors,
        [(
            "E-SYNTH-PARSE-056".to_string(),
            "pour names no region to fill".to_string()
        )]
    );
}

#[test]
fn a_pour_polygon_of_two_vertices_is_a_parse_error() {
    // One error, for the polygon: the rest of the block is not read as board
    // statements and reported a second time.
    let errors = parse_errors(r#"pour "HI" { polygon (0mm, 0mm) (4mm, 0mm) layers "F.Cu" }"#);
    assert_eq!(
        errors,
        [(
            "E-SYNTH-PARSE-055".to_string(),
            "a pour polygon needs at least three vertices".to_string()
        )]
    );
}

#[test]
fn a_polygon_pour_takes_no_margin_and_needs_its_layers() {
    let margin = parse_errors(
        r#"pour "HI" { polygon (0mm, 0mm) (4mm, 0mm) (4mm, 4mm) layers "F.Cu" margin 1mm }"#,
    );
    assert_eq!(margin.len(), 1, "{margin:?}");
    assert_eq!(margin[0].1, "pour gives a margin to a polygon");
    let layers = parse_errors(r#"pour "HI" { polygon (0mm, 0mm) (4mm, 0mm) (4mm, 4mm) }"#);
    assert_eq!(layers.len(), 1, "{layers:?}");
    assert_eq!(layers[0].1, "pour gives a polygon and no layer");
}

#[test]
fn a_polygon_pour_on_the_board_is_clean() {
    let d = run(r#"  outline 40mm x 20mm
  pour "HI" { polygon (5mm, 5mm) (30mm, 5mm) (30mm, 15mm) (5mm, 15mm) layers "In1.Cu", "In2.Cu" }"#);
    assert!(d.is_empty(), "{d:?}");
}

#[test]
fn a_polygon_pour_on_a_layer_the_board_lacks_is_refused() {
    let d = run(r#"  pour "HI" { polygon (5mm, 5mm) (30mm, 5mm) (30mm, 15mm) layers "In5.Cu" }"#);
    assert_eq!(
        titles(&d),
        ["pour names a layer that is not copper on this board"],
        "{d:?}"
    );
}

#[test]
fn a_polygon_pour_on_an_undeclared_net_is_refused() {
    let d = run(r#"  pour "NOPE" { polygon (5mm, 5mm) (30mm, 5mm) (30mm, 15mm) layers "F.Cu" }"#);
    assert_eq!(
        titles(&d),
        ["pour names a net the design does not declare"],
        "{d:?}"
    );
}

#[test]
fn a_polygon_pour_wholly_outside_the_board_is_refused() {
    let d = run(r#"  outline 40mm x 20mm
  pour "HI" { polygon (50mm, 5mm) (60mm, 5mm) (60mm, 15mm) (50mm, 15mm) layers "F.Cu" }"#);
    assert_eq!(
        titles(&d),
        ["pour polygon lies outside the board outline"],
        "{d:?}"
    );
}

#[test]
fn a_polygon_pour_partly_outside_the_board_is_kept() {
    // Over the right edge, and one exactly on the outline: both have copper
    // on the board.
    let d = run(r#"  outline 40mm x 20mm
  pour "HI" { polygon (30mm, 5mm) (60mm, 5mm) (60mm, 15mm) (30mm, 15mm) layers "F.Cu" }
  pour "LO" { polygon (0mm, 0mm) (40mm, 0mm) (40mm, 20mm) (0mm, 20mm) layers "B.Cu" }
  pour "RET" { polygon (-5mm, -5mm) (45mm, -5mm) (45mm, 25mm) (-5mm, 25mm) layers "In1.Cu" }"#);
    assert!(d.is_empty(), "{d:?}");
}

#[test]
fn a_polygon_pour_with_no_area_is_refused() {
    let line = run(r#"  pour "HI" { polygon (0mm, 0mm) (4mm, 0mm) (8mm, 0mm) layers "F.Cu" }"#);
    assert_eq!(titles(&line), ["pour polygon encloses no area"], "{line:?}");
    let repeated = run(r#"  pour "HI" { polygon (0mm, 0mm) (4mm, 0mm) (4mm, 0mm) layers "F.Cu" }"#);
    assert_eq!(
        titles(&repeated),
        ["pour polygon has fewer than three distinct vertices"],
        "{repeated:?}"
    );
}

#[test]
fn a_self_crossing_polygon_with_nonzero_area_is_refused() {
    let diagnostics =
        run(r#"  pour "HI" { polygon (0mm, 0mm) (4mm, 0mm) (0mm, 3mm) (3mm, 3mm) layers "F.Cu" }"#);
    assert_eq!(
        titles(&diagnostics),
        ["pour polygon crosses itself"],
        "{diagnostics:?}"
    );
}
