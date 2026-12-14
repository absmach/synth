// SPDX-License-Identifier: Apache-2.0

//! Duplicate `layers` / `manufacturer` statements block validation and lower
//! with the first declaration standing.

use std::path::{Path, PathBuf};

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

fn scratch(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("synth_dup_{label}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn validate_json(path: &Path) -> (std::process::ExitStatus, serde_json::Value) {
    let out = registry_isolation::synth()
        .args(["validate", "--format", "json"])
        .arg(path)
        .output()
        .expect("run synth validate");
    let payload = serde_json::from_slice(&out.stdout).expect("validate --format json emits json");
    (out.status, payload)
}

fn span_of(src: &str, needle: &str) -> (u64, u64) {
    let start = src.find(needle).expect("needle in source");
    (start as u64, (start + needle.len()) as u64)
}

#[test]
fn duplicate_layers_and_manufacturer_block_validate_and_the_first_value_lowers() {
    let dir = scratch("duplicates");
    let source = "board \"dup\" {\n  layers 2\n  layers 4\n  manufacturer \"oshpark\"\n  manufacturer \"jlc-standard\"\n}\n";
    let path = dir.join("dup.synth");
    std::fs::write(&path, source).expect("write source");

    let (status, payload) = validate_json(&path);
    assert_eq!(status.code(), Some(1), "{payload}");
    let diagnostics = payload["diagnostics"]
        .as_array()
        .expect("diagnostics array");

    let layers = diagnostics
        .iter()
        .find(|d| d["code"] == "E-SYNTH-BOARD-004")
        .expect("E-SYNTH-BOARD-004 diagnostic");
    assert_eq!(layers["severity"], "error");
    let (start, end) = span_of(source, "layers 4");
    assert_eq!(layers["location"]["byte_start"], start);
    assert_eq!(layers["location"]["byte_end"], end);
    assert_eq!(
        layers["explanation_url"],
        "synth.docs/diagnostics/E-SYNTH-BOARD-004"
    );

    let manufacturer = diagnostics
        .iter()
        .find(|d| d["code"] == "E-SYNTH-BOARD-005")
        .expect("E-SYNTH-BOARD-005 diagnostic");
    assert_eq!(manufacturer["severity"], "error");
    let (start, end) = span_of(source, "manufacturer \"jlc-standard\"");
    assert_eq!(manufacturer["location"]["byte_start"], start);
    assert_eq!(manufacturer["location"]["byte_end"], end);
    assert_eq!(
        manufacturer["explanation_url"],
        "synth.docs/diagnostics/E-SYNTH-BOARD-005"
    );

    let out = registry_isolation::synth()
        .args(["dump-ir"])
        .arg(&path)
        .output()
        .expect("run synth dump-ir");
    let board: serde_json::Value = serde_json::from_slice(&out.stdout).expect("dump-ir emits json");
    assert_eq!(board["layers"], 2, "the first layer count stands");
    assert_eq!(
        board["manufacturer"], "oshpark",
        "the first manufacturer stands"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn single_distinct_statements_validate_clean() {
    let dir = scratch("clean");
    let source = "board \"clean\" {\n  layers 2\n  manufacturer \"oshpark\"\n}\n";
    let path = dir.join("clean.synth");
    std::fs::write(&path, source).expect("write source");

    let (status, payload) = validate_json(&path);
    assert!(status.success(), "{payload}");
    let diagnostics = payload["diagnostics"]
        .as_array()
        .expect("diagnostics array");
    assert!(
        diagnostics
            .iter()
            .all(|d| { d["code"] != "E-SYNTH-BOARD-004" && d["code"] != "E-SYNTH-BOARD-005" }),
        "{diagnostics:?}"
    );

    let out = registry_isolation::synth()
        .args(["dump-ir"])
        .arg(&path)
        .output()
        .expect("run synth dump-ir");
    let board: serde_json::Value = serde_json::from_slice(&out.stdout).expect("dump-ir emits json");
    assert_eq!(board["layers"], 2);
    assert_eq!(board["manufacturer"], "oshpark");

    let _ = std::fs::remove_dir_all(&dir);
}
