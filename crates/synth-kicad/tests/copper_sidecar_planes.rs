// SPDX-License-Identifier: Apache-2.0

//! A copper sidecar changes what `synth export-kicad` writes. A caller that
//! exports the un-routed baseline — routing from scratch, or a library user
//! who will merge the sidecar itself — must not lose the automatic planes to
//! a sidecar it is not going to use.

use std::path::Path;

const SOURCE: &str = r#"board "plane_test" {
  layers 2
  outline 30mm x 30mm
  component U1: mcu "rp2350"
  component C1: capacitor "c_generic_0603"
  component C2: capacitor "c_generic_0603"
  connect U1.gnd -> C1.p2
  connect U1.gnd -> C2.p2
  connect U1.iovdd -> C1.p1
}
"#;

fn board() -> synth_ir::Board {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root");
    let registry = synth_registry::load_dir(&root.join("registry/parts")).expect("registry");
    let parsed = synth_parser::parse(SOURCE, "plane_test.synth");
    synth_ir::lower(&parsed.ast.expect("ast"), &registry, "plane_test.synth")
        .board
        .expect("board")
}

/// `export_for_design` writes the board a router starts from: it does not
/// merge the sidecar, so the sidecar's presence must not turn the automatic
/// ground plane off.
#[test]
fn an_un_routed_export_keeps_its_planes_what_ever_sidecars_exist() {
    let dir = tempfile::tempdir().expect("tempdir");
    let design = dir.path().join("plane_test.synth");
    std::fs::write(&design, SOURCE).expect("write design");
    std::fs::write(
        synth_kicad::copper::sidecar_path_for(&design),
        "version = 1\n",
    )
    .expect("write copper sidecar");

    let result =
        synth_kicad::export_for_design(&board(), &dir.path().join("out"), &design, None)
            .expect("the board exports");
    let text = std::fs::read_to_string(&result.pcb_path).expect("the board reads");
    assert!(
        text.contains("(zone\n"),
        "the un-routed export still pours its ground plane: {text}"
    );
}
