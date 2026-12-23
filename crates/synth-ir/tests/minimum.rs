// SPDX-License-Identifier: Apache-2.0

//! `minimum { … }`: the design's own floor for copper.

fn lower(body: &str) -> (synth_ir::Board, Vec<String>) {
    let src = format!("board \"m\" {{\n  layers 4\n{body}\n}}\n");
    let parse = synth_parser::parse(&src, "minimum.synth");
    assert!(!parse.has_errors(), "{:?}", parse.diagnostics);
    let lowered = synth_ir::lower(
        &parse.ast.expect("clean parse yields an ast"),
        &synth_registry::Registry::default(),
        "minimum.synth",
    );
    let codes = lowered.diagnostics.iter().map(|d| d.code.clone()).collect();
    (lowered.board.expect("a board"), codes)
}

#[test]
fn a_class_below_the_minimum_contradicts_the_design() {
    let (_, codes) =
        lower("minimum { via_diameter 0.8mm }\nnetclass \"SIG\" { via_diameter 0.6mm }");
    assert_eq!(codes, ["E-SYNTH-BOARD-014"]);
    let (_, codes) = lower("minimum { trace_width 0.2mm }\nnetclass \"SIG\" { trace_width 0.2mm }");
    assert!(codes.is_empty(), "{codes:?}");
}

#[test]
fn a_via_size_left_open_is_at_least_the_minimum() {
    let (board, codes) = lower(
        "minimum { via_diameter 0.8mm via_drill 0.4mm }\nnetclass \"SIG\" { trace_width 0.2mm }",
    );
    assert!(codes.is_empty(), "{codes:?}");
    let class = &board.netclasses[0];
    let sizes = [class.effective_via_diameter(), class.effective_via_drill()];
    assert_eq!(sizes.map(|size| size.0), [800_000, 400_000]);
}

#[test]
fn a_second_minimum_is_an_error_and_the_first_stands() {
    let (board, codes) = lower("minimum { via_drill 0.4mm }\nminimum { via_drill 0.3mm }");
    assert_eq!(codes, ["E-SYNTH-BOARD-013"]);
    assert_eq!(board.minimum.via_drill.map(|drill| drill.0), Some(400_000));
}

#[test]
fn an_unknown_or_repeated_minimum_is_refused() {
    for body in [
        "minimum { ring 0.1mm }",
        "minimum { clearance 0.2mm clearance 0.3mm }",
    ] {
        let src = format!("board \"m\" {{\n  layers 2\n  {body}\n}}\n");
        assert!(synth_parser::parse(&src, "m.synth").has_errors(), "{body}");
    }
}
