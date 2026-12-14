// SPDX-License-Identifier: Apache-2.0

//! `synth requirements` reports how a design meets its `requirements` block
//! (ADR 0003): statuses, the exported board's size, and whether the brief is
//! complete. A product building the brief reads this JSON.

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

use std::path::{Path, PathBuf};

const SOURCE: &str = r#"board "brief" {
  layers 2
  requirements {
    supply usb 4.75V to 5.25V
    ambient -20C to 70C assumed
    size 50mm x 30mm
    layers 4
  }
  component R1: resistor "r_generic_0603" value "10k"
  component R2: resistor "r_generic_0603" value "10k"
  connect R1.p1 -> R2.p1
  connect R1.p2 -> R2.p2
}
"#;

/// A 45 x 25 mm board outline, as KiCad writes one.
const PCB: &str = r#"(kicad_pcb (version 20241229) (generator "pcbnew")
  (layers (0 "F.Cu" signal) (2 "B.Cu" signal) (25 "Edge.Cuts" user))
  (gr_line (start 0 0) (end 45 0) (stroke (width 0.1) (type solid)) (layer "Edge.Cuts"))
  (gr_line (start 45 0) (end 45 25) (stroke (width 0.1) (type solid)) (layer "Edge.Cuts"))
  (gr_line (start 45 25) (end 0 25) (stroke (width 0.1) (type solid)) (layer "Edge.Cuts"))
  (gr_line (start 0 25) (end 0 0) (stroke (width 0.1) (type solid)) (layer "Edge.Cuts"))
)
"#;

fn scratch(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("synth_requirements_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch directory");
    dir
}

/// Run `synth requirements` on `source`; the JSON report and the exit code.
fn report(dir: &Path, source: &str, args: &[&str]) -> (serde_json::Value, Option<i32>) {
    let path = dir.join("brief.synth");
    std::fs::write(&path, source).expect("write the design");
    let output = registry_isolation::synth()
        .arg("requirements")
        .arg(&path)
        .arg("--json")
        .args(args)
        .output()
        .expect("run synth requirements");
    let json = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|e| panic!("JSON output: {e}; {output:?}"));
    (json, output.status.code())
}

fn status_of<'a>(report: &'a serde_json::Value, keyword: &str) -> &'a str {
    report["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .find(|l| l["requirement"].as_str().unwrap_or("").starts_with(keyword))
        .and_then(|l| l["status"].as_str())
        .expect("status")
}

#[test]
fn a_violation_fails_and_the_brief_lists_what_is_open() {
    let dir = scratch("violation");
    let (json, code) = report(&dir, SOURCE, &[]);
    std::fs::remove_dir_all(&dir).ok();
    assert_eq!(code, Some(1), "{json}");
    assert_eq!(status_of(&json, "layers"), "violated");
    assert_eq!(status_of(&json, "supply"), "unverified");
    assert_eq!(json["complete"], false);
    assert_eq!(json["assumed"], serde_json::json!(["ambient"]));
    assert!(
        json["diagnostics"]
            .as_array()
            .is_some_and(|d| d.iter().any(|d| d["code"] == "E-SYNTH-REQ-003")),
        "{json}"
    );
}

#[test]
fn the_exported_board_settles_the_size_line() {
    let dir = scratch("exported");
    let pcb = dir.join("brief.kicad_pcb");
    std::fs::write(&pcb, PCB).expect("write the board");
    let source = SOURCE
        .replace("layers 4", "layers 2")
        .replace(" assumed", "");
    let pcb = pcb.to_string_lossy().into_owned();
    let (met, code) = report(&dir, &source, &["--board", &pcb]);
    assert_eq!(status_of(&met, "size"), "met", "{met}");
    assert_eq!(code, Some(0));
    assert_eq!(met["complete"], true);

    let small = source.replace("size 50mm x 30mm", "size 40mm x 30mm");
    let (over, code) = report(&dir, &small, &["--board", &pcb]);
    std::fs::remove_dir_all(&dir).ok();
    assert_eq!(status_of(&over, "size"), "violated", "{over}");
    assert_eq!(code, Some(1));
}

#[test]
fn a_design_without_the_block_is_unstated() {
    let dir = scratch("unstated");
    let start = SOURCE.find("  requirements {").expect("block");
    let end = SOURCE[start..].find("  }\n").expect("block end") + start + "  }\n".len();
    let source = format!("{}{}", &SOURCE[..start], &SOURCE[end..]);
    let (json, code) = report(&dir, &source, &[]);
    std::fs::remove_dir_all(&dir).ok();
    assert_eq!(json["stated"], false, "{json}");
    assert_eq!(code, Some(0));
}
