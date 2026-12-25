// SPDX-License-Identifier: Apache-2.0

//! A board's only ground is written as `GND` on its pads whatever the source
//! calls it. The pour has to carry the same name: KiCad joins a pour to pads
//! by net, so a pour under the source's name is a net of its own, touches no
//! pad, and leaves every ground connection open.

use std::path::Path;

const SOURCE: &str = r#"board "pour_name" {
  layers 2
  outline 30mm x 30mm
  component U1: mcu "rp2350"
  component C1: capacitor "c_generic_0603"
  component C2: capacitor "c_generic_0603"
  net "/GND" { U1.gnd, C1.p2, C2.p2 }
  connect U1.iovdd -> C1.p1
}
"#;

#[test]
fn the_ground_pour_is_on_the_net_its_pads_are_on() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root");
    let registry = synth_registry::load_dir(&root.join("registry/parts")).expect("registry");
    let parsed = synth_parser::parse(SOURCE, "pour_name.synth");
    let board = synth_ir::lower(&parsed.ast.expect("ast"), &registry, "pour_name.synth")
        .board
        .expect("board");
    let dir = tempfile::tempdir().expect("tempdir");
    let design = dir.path().join("pour_name.synth");
    std::fs::write(&design, SOURCE).expect("write design");

    let result = synth_kicad::export_for_design(&board, &dir.path().join("out"), &design, None)
        .expect("the board exports");
    let text = std::fs::read_to_string(&result.pcb_path).expect("the board reads");

    let pours: Vec<&str> = text
        .split("(zone\n")
        .skip(1)
        .filter_map(|zone| zone.split("(net_name \"").nth(1))
        .filter_map(|rest| rest.split('"').next())
        .filter(|name| !name.is_empty())
        .collect();
    assert!(!pours.is_empty(), "the board pours its ground: {text}");
    assert!(
        pours.iter().all(|name| *name == "GND"),
        "every ground pour is named as the pads are, got {pours:?}"
    );
}
