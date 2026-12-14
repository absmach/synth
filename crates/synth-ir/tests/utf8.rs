// SPDX-License-Identifier: Apache-2.0

//! Non-ASCII string literals stay UTF-8 through parse, lowering, and the
//! JSON dump (`synth dump-ir`), while ASCII values stay unchanged.

use std::path::Path;

fn registry() -> synth_registry::Registry {
    let parts = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("registry")
        .join("parts");
    synth_registry::load_dir(&parts).expect("registry must load")
}

const SOURCE: &str = "board \"utf8_µF\" {
    layers 2
    manufacturer \"µCorp Ω\"
    component C1: capacitor \"c_generic_0805\" value \"10µF 1kΩ 😀\"
    component R1: resistor \"r_generic_0805\" value \"1k\"
    connect C1.p1 -> R1.p1
    notes \"µF Ω é\" {
        \"😀 line\"
    }
}
";

#[test]
fn utf8_string_literals_survive_parse_lower_and_dump() {
    let parse = synth_parser::parse(SOURCE, "utf8.synth");
    assert!(
        !parse.has_errors(),
        "parser diagnostics: {:?}",
        parse.diagnostics
    );
    let ast = parse.ast.expect("ast");
    let lowered = synth_ir::lower(&ast, &registry(), "utf8.synth");
    assert!(
        !lowered.has_errors(),
        "lowering diagnostics: {:?}",
        lowered.diagnostics
    );
    let board = lowered.board.expect("board");

    assert_eq!(board.name, "utf8_µF");
    assert_eq!(board.manufacturer.as_deref(), Some("µCorp Ω"));
    let value = |refdes: &str| {
        board
            .components
            .iter()
            .find(|c| c.refdes == refdes)
            .and_then(|c| c.value.clone())
    };
    assert_eq!(value("C1").as_deref(), Some("10µF 1kΩ 😀"));
    assert_eq!(value("R1").as_deref(), Some("1k"));
    assert_eq!(board.notes[0].title, "µF Ω é");
    assert_eq!(board.notes[0].lines, vec!["😀 line"]);

    let dumped = serde_json::to_string(&board).expect("serialize board");
    assert!(dumped.contains("10µF 1kΩ 😀"), "{dumped}");
    assert!(dumped.contains("µF Ω é"), "{dumped}");
    assert!(!dumped.contains("Âµ"), "{dumped}");
    let round: synth_ir::Board = serde_json::from_str(&dumped).expect("deserialize board");
    let round_value = |refdes: &str| {
        round
            .components
            .iter()
            .find(|c| c.refdes == refdes)
            .and_then(|c| c.value.clone())
    };
    assert_eq!(round_value("C1").as_deref(), Some("10µF 1kΩ 😀"));
    assert_eq!(round_value("R1").as_deref(), Some("1k"));
}
