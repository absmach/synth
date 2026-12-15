// SPDX-License-Identifier: Apache-2.0

//! The export fallback follows the same policy as `synth place`: a declared
//! outline is kept and never grown, a hard hint the ladder had to relax is
//! reported as `W-SYNTH-PLACE-004`, and a sidecar still means no fallback.

use std::path::Path;

/// The header's hard `edge: top` makes it wider than this portrait board, so
/// the sweep cannot place it; the ladder places it once the hint is dropped.
const SOURCE: &str = r#"board "ladder_only" {
  layers 2
  outline 40mm x 70mm
  component J1: connector "header_1x20" {
    placement_hint { edge: top priority: hard }
  }
  component U1: mcu "rp2350"
  component C1: capacitor "c_generic_0603"
  component R1: resistor "r_generic_0603"
  connect J1.p1 -> U1.iovdd
  connect U1.gnd -> C1.p2
}
"#;

fn board() -> synth_ir::Board {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root");
    let registry =
        synth_registry::load_dir(&root.join("registry").join("parts")).expect("registry");
    let parsed = synth_parser::parse(SOURCE, "ladder_only.synth");
    synth_ir::lower(&parsed.ast.expect("ast"), &registry, "ladder_only.synth")
        .board
        .expect("board")
}

#[test]
fn a_declared_outline_board_exports_with_a_hard_hint_warning() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sidecars = synth_kicad::Sidecars {
        schematic: None,
        placement: None,

        copper: None,
    };
    let result = synth_kicad::export_with_sidecars(&board(), dir.path(), &sidecars, false)
        .expect("the fallback must place a declared-outline board the sweep cannot");
    let warning = result
        .warnings
        .iter()
        .find(|warning| warning.code == "W-SYNTH-PLACE-004")
        .unwrap_or_else(|| panic!("no hard-hint warning in {:?}", result.warnings));
    let message = warning.message.as_deref().expect("message");
    assert!(message.contains("J1"), "{message}");
    assert!(message.contains("edge: top"), "{message}");
}

#[test]
fn a_sidecar_keeps_the_export_without_a_fallback() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sidecar = dir.path().join("ladder_only.placement.layout.toml");
    std::fs::write(&sidecar, "").expect("write sidecar");
    let sidecars = synth_kicad::Sidecars {
        schematic: None,
        placement: Some(sidecar),

        copper: None,
    };
    if let Ok(result) = synth_kicad::export_with_sidecars(&board(), dir.path(), &sidecars, false) {
        assert!(
            result
                .warnings
                .iter()
                .all(|warning| warning.code != "W-SYNTH-PLACE-004"),
            "a sidecar is the author's floorplan: no ladder, no relaxed-hint warning"
        );
    }
}
