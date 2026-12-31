// SPDX-License-Identifier: Apache-2.0

//! A hand-authored placement sidecar rotation the layout model cannot express
//! must be refused at load, never silently treated as 0°.

#![cfg(unix)]

use std::path::PathBuf;

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "synth_sidecar_rotation_{name}_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

const SOURCE: &str = r#"board "side" {
  layers 2
  component R1: resistor "r_generic_0603" value "10k"
  component R2: resistor "r_generic_0603" value "10k"
}
"#;

#[test]
fn unsupported_sidecar_rotation_is_refused_with_a_diagnostic() {
    let dir = scratch("unsupported");
    let design = dir.join("side.synth");
    std::fs::write(&design, SOURCE).expect("write design");
    let sidecar = dir.join("side.placement.layout.toml");
    std::fs::write(
        &sidecar,
        r#"schema_version = 2
fit_sheet = false
forced_net_labels = []

[components.R1]
dx = 0.0
dy = 0.0
priority = "hard"
rotation = 45
source = "imported"
x = 5.0
y = 5.0
"#,
    )
    .expect("write sidecar");

    let output = registry_isolation::synth()
        .arg("export-kicad")
        .arg(&design)
        .arg("--out")
        .arg(dir.join("out"))
        .arg("--allow-incomplete")
        .output()
        .expect("run synth export-kicad");

    assert!(
        !output.status.success(),
        "an unsupported sidecar rotation must fail the export:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    for expected in ["side.placement.layout.toml", "R1", "45", "0, 90, 180, 270"] {
        assert!(
            stderr.contains(expected),
            "the diagnostic must name {expected}: {stderr}"
        );
    }
    assert!(
        !dir.join("out/side.synth.kicad_pcb").exists() && !dir.join("out/side.kicad_pcb").exists(),
        "a refused sidecar must not write a board"
    );
}
