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

    let result = synth_kicad::export_for_design(&board(), &dir.path().join("out"), &design, None)
        .expect("the board exports");
    let text = std::fs::read_to_string(&result.pcb_path).expect("the board reads");
    assert!(
        text.contains("(zone\n"),
        "the un-routed export still pours its ground plane: {text}"
    );
}

#[test]
fn an_imported_rule_area_with_non_circular_restrictions_is_merged_verbatim() {
    let imported_text = r#"(kicad_pcb
      (version 20240108)
      (generator "pcbnew")
      (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
      (zone (net 0) (net_name "") (layers "F.Cu") (name "pour-only")
        (keepout (tracks allowed) (vias allowed) (pads allowed)
          (copperpour not_allowed) (footprints allowed))
        (polygon (pts (xy 10 10) (xy 20 10) (xy 20 15) (xy 10 15))))
    )"#;
    let imported = synth_drc::pcb_read::PcbBoard::parse(imported_text).expect("imported board");
    let sidecar = synth_kicad::copper::CopperSidecar::from_board(
        &imported,
        &std::collections::BTreeMap::new(),
    );
    assert_eq!(sidecar.rule_areas.len(), 1);

    let target_text = r#"(kicad_pcb
      (version 20240108)
      (generator "pcbnew")
      (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
    )"#;
    let merged = sidecar
        .merge(target_text, &std::collections::BTreeMap::new())
        .expect("sidecar merge");
    let board = synth_drc::pcb_read::PcbBoard::parse(&merged.text).expect("merged board");
    assert_eq!(board.zones.len(), 1);
    let zone = &board.zones[0];
    assert!(zone.rule_area);
    assert_eq!(
        zone.keepout.get("tracks").map(String::as_str),
        Some("allowed")
    );
    assert_eq!(
        zone.keepout.get("vias").map(String::as_str),
        Some("allowed")
    );
    assert_eq!(
        zone.keepout.get("copperpour").map(String::as_str),
        Some("not_allowed")
    );
    assert_eq!(zone.outlines[0].1.len(), 4);
}
