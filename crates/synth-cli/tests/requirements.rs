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

#[test]
fn system_requirements_follow_real_components_and_nets() {
    let dir = scratch("system");
    let source = r#"board "system" {
      layers 2
      requirements {
        device "resistors" "resistor" "r_generic_0603" 2
        link "signal" "R1.p1" "R2.p1"
        must "legacy claim"
      }
      component R1: resistor "r_generic_0603" value "10k"
      component R2: resistor "r_generic_0603" value "10k"
      connect R1.p1 -> R2.p1
      connect R1.p2 -> R2.p2
    }"#;
    let (good, code) = report(&dir, source, &[]);
    assert_eq!(code, Some(0), "{good}");
    assert_eq!(good["system"][0]["status"], "satisfied");
    assert_eq!(good["system"][1]["status"], "satisfied");
    assert_eq!(status_of(&good, "must"), "unverified");
    let disconnected = source.replace("connect R1.p1 -> R2.p1", "");
    let (bad, code) = report(&dir, &disconnected, &[]);
    assert_eq!(code, Some(1), "{bad}");
    assert_eq!(bad["system"][1]["status"], "violated");
    assert_ne!(
        good["evidence_binding"]["graph_sha256"],
        bad["evidence_binding"]["graph_sha256"]
    );
    assert_ne!(
        good["evidence_binding"]["source_sha256"],
        bad["evidence_binding"]["source_sha256"]
    );
    let wrong = source.replace(
        "\"resistor\" \"r_generic_0603\"",
        "\"mcu\" \"r_generic_0603\"",
    );
    let (bad, code) = report(&dir, &wrong, &[]);
    assert_eq!(code, Some(1), "{bad}");
    assert_eq!(bad["system"][0]["status"], "violated", "{bad}");
    assert!(
        bad["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "E-SYNTH-REQ-008"),
        "{bad}"
    );
    let duplicate = source.replace("link \"signal\"", "link \"resistors\"");
    let (bad, code) = report(&dir, &duplicate, &[]);
    assert_eq!(code, Some(1), "{bad}");
    assert!(
        bad["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "E-SYNTH-REQ-002"
                || d["title"].as_str().unwrap_or("").contains("duplicate")),
        "{bad}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn exported_board_and_requirements_share_the_connected_design() {
    let dir = scratch("export_system");
    let source = r#"board "system" {
      layers 2
      requirements {
        device "resistors" "resistor" "r_generic_0603" 2
        link "signal" "R1.p1" "R2.p1"
      }
      component R1: resistor "r_generic_0603" value "10k"
      component R2: resistor "r_generic_0603" value "10k"
      connect R1.p1 -> R2.p1 as "SIGNAL"
      connect R1.p2 -> R2.p2 as "RETURN"
    }"#;
    let input = dir.join("board.synth");
    std::fs::write(&input, source).unwrap();
    let out = dir.join("export");
    // Routing may be unavailable. The exporter still writes explicitly
    // untrusted artifacts for inspection in that case.
    let output = registry_isolation::synth()
        .arg("export-kicad")
        .arg(&input)
        .arg("--out")
        .arg(&out)
        .arg("--pcb-only")
        .arg("--allow-incomplete")
        .output()
        .unwrap();
    let pcb = std::fs::read_to_string(out.join("system.kicad_pcb"))
        .unwrap_or_else(|e| panic!("{e}: {output:?}"));
    assert!(pcb.contains("SIGNAL") && pcb.contains("RETURN"));
    let (report, code) = report(&dir, source, &[]);
    assert_eq!(code, Some(0), "{report}");
    assert_eq!(report["system"][1]["status"], "satisfied");
    assert!(
        report["system"][1]["evidence"][0]
            .as_str()
            .unwrap()
            .contains("SIGNAL")
    );
    std::fs::remove_dir_all(&dir).ok();
}
