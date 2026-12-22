// SPDX-License-Identifier: Apache-2.0

//! `synth route` starts from the netlist: the board it hands the engine is the
//! un-routed export. An imported project's copper sidecar is not merged there,
//! so its presence must not turn the automatic ground planes off.

mod stub_router;

use std::path::{Path, PathBuf};

/// A ground net with four pads: enough endpoints for the exporter to pour a
/// plane on a board it builds from a netlist.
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

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("synth_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

#[test]
fn routing_a_design_with_a_copper_sidecar_keeps_the_automatic_plane() {
    let dir = scratch("route_imported_copper");
    let registry = repo().join("registry/parts");
    let source = dir.join("plane_test.synth");
    std::fs::write(&source, SOURCE).expect("write source");
    std::fs::write(
        synth_kicad::copper::sidecar_path_for(&source),
        "version = 1\n",
    )
    .expect("write copper sidecar");

    let router = stub_router::install(&dir.join("stub"));
    let run = stub_router::registry_isolation::synth()
        .envs(router.envs())
        .arg("route")
        .arg(&source)
        .arg("--registry")
        .arg(&registry)
        // This machine may lack KiCad's footprint libraries.
        .arg("--force")
        .output()
        .expect("the route command runs");
    let report: serde_json::Value = serde_json::from_slice(&run.stdout).unwrap_or_else(|error| {
        panic!(
            "route printed no report ({error}): {}{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        )
    });
    let baseline = report["artifacts"]["baseline"]
        .as_str()
        .expect("the report names the un-routed baseline");
    let text = std::fs::read_to_string(baseline).expect("the baseline reads");
    let board = synth_drc::pcb_read::PcbBoard::parse(&text).expect("the baseline parses");
    assert!(
        board
            .zones
            .iter()
            .any(|zone| !zone.rule_area && (zone.net.is_some() || zone.net_name.is_some())),
        "the board handed to the router still pours its ground plane: {text}"
    );
}
