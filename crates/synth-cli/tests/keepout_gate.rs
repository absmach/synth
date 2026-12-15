// SPDX-License-Identifier: Apache-2.0

//! A placement that overlaps a declared keepout must fail the placement
//! preflight and refuse the PCB export with `E-SYNTH-PLACE-004`.
//!
//! The sidecar pins both parts, so the overlapping placement is deterministic
//! and the keepout is resolved the way the exporter places it: by name, by
//! `anchor` or by an explicit `at`.

use std::path::PathBuf;

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

const SOURCE: &str = r#"board "keepout_gate" {
  layers 2
  outline 60mm x 30mm
  component R1: resistor "r_generic_0603" value "10k"
  component R2: resistor "r_generic_0603" value "10k"
  connect R1.p1 -> R2.p1
  connect R1.p2 -> R2.p2
  keepout R1 { radius 5mm }
}
"#;

const SIDECAR: &str = r#"schema_version = 2

[components.R1]
x = 20.0
y = 15.0
rotation = 0
source = "human_drag"
priority = "hard"

[components.R2]
x = 23.5
y = 15.0
rotation = 0
source = "human_drag"
priority = "hard"
"#;

fn scratch(label: &str) -> (PathBuf, PathBuf) {
    scratch_with(label, SOURCE)
}

fn scratch_with(label: &str, source: &str) -> (PathBuf, PathBuf) {
    let dir =
        std::env::temp_dir().join(format!("synth_keepout_gate_{label}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let design = dir.join("keepout_gate.synth");
    std::fs::write(&design, source).expect("write design");
    std::fs::write(dir.join("keepout_gate.placement.layout.toml"), SIDECAR).expect("write sidecar");
    (dir, design)
}

#[test]
fn a_placement_inside_a_keepout_fails_the_preflight() {
    let (dir, design) = scratch("preflight");
    let out = registry_isolation::synth()
        .args(["validate", "--format", "json", "--placement-preflight"])
        .arg(&design)
        .output()
        .expect("run synth validate");
    let payload: serde_json::Value = serde_json::from_slice(&out.stdout).expect("validate json");
    let hits: Vec<&serde_json::Value> = payload["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter(|d| d["code"] == "E-SYNTH-PLACE-004")
        .collect();
    assert_eq!(hits.len(), 1, "{payload}");
    assert_eq!(hits[0]["severity"], "error", "{payload}");
    assert_eq!(out.status.code(), Some(1), "{payload}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_placement_inside_a_keepout_refuses_the_pcb_export() {
    let (dir, design) = scratch("export");
    let out_dir = dir.join("out");
    let out = registry_isolation::synth()
        .args([
            "export-kicad",
            "--pcb-only",
            "--force",
            "--allow-incomplete",
            "--out",
        ])
        .arg(&out_dir)
        .arg(&design)
        .args(["--router", "kicad-routing-tools"])
        .args(["--kicad-routing-tools-repo", "/nonexistent/krt"])
        .output()
        .expect("run synth export-kicad");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "stderr:\n{stderr}");
    assert!(stderr.contains("E-SYNTH-PLACE-004"), "stderr:\n{stderr}");
    assert!(
        !out_dir.join("keepout_gate.kicad_pcb").exists(),
        "a refused export must not write a PCB"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_clear_keepout_still_passes_the_preflight() {
    let (dir, design) = scratch("valid");
    let sidecar = dir.join("keepout_gate.placement.layout.toml");
    std::fs::write(&sidecar, SIDECAR.replace("x = 23.5", "x = 30.0")).expect("write clear sidecar");
    let out = registry_isolation::synth()
        .args(["validate", "--format", "json", "--placement-preflight"])
        .arg(&design)
        .output()
        .expect("run synth validate");
    let payload: serde_json::Value = serde_json::from_slice(&out.stdout).expect("validate json");
    assert!(
        payload["diagnostics"]
            .as_array()
            .expect("diagnostics")
            .iter()
            .all(|d| d["code"] != "E-SYNTH-PLACE-004"),
        "{payload}"
    );
    assert_eq!(out.status.code(), Some(0), "{payload}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// BUG-024: a keepout with an explicit `at` is gated the same way, so a part
/// inside it is refused at export.
#[test]
fn a_placement_inside_an_at_keepout_refuses_the_pcb_export() {
    let source = SOURCE.replace(
        "keepout R1 { radius 5mm }",
        "keepout zone { radius 5mm at 20mm 15mm }",
    );
    let (dir, design) = scratch_with("at_export", &source);
    let out_dir = dir.join("out");
    let out = registry_isolation::synth()
        .args([
            "export-kicad",
            "--pcb-only",
            "--force",
            "--allow-incomplete",
            "--out",
        ])
        .arg(&out_dir)
        .arg(&design)
        .args(["--router", "kicad-routing-tools"])
        .args(["--kicad-routing-tools-repo", "/nonexistent/krt"])
        .output()
        .expect("run synth export-kicad");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "stderr:\n{stderr}");
    assert!(stderr.contains("E-SYNTH-PLACE-004"), "stderr:\n{stderr}");
    assert!(
        !out_dir.join("keepout_gate.kicad_pcb").exists(),
        "a refused export must not write a PCB"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
