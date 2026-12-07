// SPDX-License-Identifier: Apache-2.0

//! SYN-409 DIN-rail I/O board: the source must validate and carry the
//! declared I/O set, and the placement sidecar must put parts on both sides.
//!
//! Routing is explicitly not asserted here: the committed draft leaves 28
//! nets open (`reports/check.json`), so a routing assertion would either fail
//! CI or silently bless an unrouted board.

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

fn workspace() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root")
}

#[test]
fn din_io_source_validates_and_declares_the_io_set() {
    let root = workspace();
    let source = root.join("qualification/class-d/din-io/din_io.synth");
    let output = registry_isolation::synth()
        .arg("validate")
        .arg(&source)
        .env("SYNTH_REGISTRY", root.join("registry/parts"))
        .output()
        .expect("run synth validate");
    assert!(
        output.status.success(),
        "validate failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let text = std::fs::read_to_string(&source).expect("read source");
    for i in 1..=8 {
        assert!(
            text.contains(&format!("component R_DI{i}_A:")),
            "DI{i} series resistor is missing"
        );
    }
    for i in 1..=4 {
        assert!(
            text.contains(&format!("component Q_DO{i}_P:")),
            "DO{i} P-MOSFET is missing"
        );
    }
    for i in 1..=2 {
        assert!(
            text.contains(&format!("component R_AI{i}_S:")),
            "AI{i} shunt is missing"
        );
    }
    assert!(text.contains("component U5: ic \"thvd1450d\""));
    assert!(text.contains("outline 90mm x 36mm"));

    let sidecar = root.join("qualification/class-d/din-io/din_io.placement.layout.toml");
    let placements = std::fs::read_to_string(sidecar).expect("read placement sidecar");
    let bottom = placements
        .lines()
        .filter(|line| line.trim() == "layer = \"bottom\"")
        .count();
    assert!(
        bottom > 50,
        "the 90 x 36 mm board depends on double-sided placement; found {bottom} bottom parts"
    );
}
