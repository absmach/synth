// SPDX-License-Identifier: Apache-2.0

//! Exported artifacts carry the design's UTF-8 value text verbatim, without
//! Latin-1 mojibake.

use std::fs;
use std::path::Path;

fn board() -> synth_ir::Board {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root");
    let registry =
        synth_registry::load_dir(&root.join("registry").join("parts")).expect("registry");
    let src = "board \"utf8_µF\" {
    layers 2
    component C1: capacitor \"c_generic_0805\" value \"10µF 1kΩ 😀\"
    component R1: resistor \"r_generic_0805\" value \"1k\"
    connect C1.p1 -> R1.p1
}
";
    let parse = synth_parser::parse(src, "utf8.synth");
    assert!(
        !parse.has_errors(),
        "parser diagnostics: {:?}",
        parse.diagnostics
    );
    let lowered = synth_ir::lower(&parse.ast.expect("ast"), &registry, "utf8.synth");
    assert!(
        !lowered.has_errors(),
        "lowering diagnostics: {:?}",
        lowered.diagnostics
    );
    lowered.board.expect("board")
}

#[test]
fn exported_bom_and_schematic_keep_utf8_values_verbatim() {
    let dir = tempfile::tempdir().expect("tempdir");
    let result = synth_kicad::export(&board(), dir.path()).expect("export");

    let bom = fs::read_to_string(&result.bom_path).expect("bom");
    assert!(bom.contains("C1,10µF 1kΩ 😀,"), "{bom}");
    assert!(bom.contains("R1,1k,"), "{bom}");
    assert!(!bom.contains("Âµ"), "{bom}");

    let schematic = fs::read_to_string(&result.schematic_path).expect("schematic");
    assert!(schematic.contains("10µF 1kΩ 😀"), "{schematic}");
    assert!(schematic.contains("\"1k\""), "{schematic}");
    assert!(!schematic.contains("Âµ"), "{schematic}");
}
