// SPDX-License-Identifier: Apache-2.0

//! Diagnostics inside an imported file name the path the loader opened, so an
//! editor or MCP consumer can resolve the location from any cwd (BUG-029).

use std::path::{Path, PathBuf};

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

fn scratch(label: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("synth_import_paths_{}_{label}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn write_design(dir: &Path) -> PathBuf {
    let design = dir.join("design");
    std::fs::create_dir_all(&design).expect("design dir");
    std::fs::write(
        design.join("root.synth"),
        "import \"sub.synth\"\nboard \"root\" {\n  layers 2\n}\n",
    )
    .expect("write root");
    std::fs::write(
        design.join("sub.synth"),
        "board \"sub\" {\n  layers oops\n}\n",
    )
    .expect("write sub");
    design.join("root.synth")
}

fn validate_from(cwd: &Path, design: &Path) -> serde_json::Value {
    let out = registry_isolation::synth()
        .args(["validate", "--format", "json"])
        .arg(design)
        .current_dir(cwd)
        .output()
        .expect("run synth validate");
    assert_eq!(
        out.status.code(),
        Some(1),
        "the imported parse error must fail validation\nstderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("validate --format json emits json")
}

fn diagnostic<'a>(payload: &'a serde_json::Value, code: &str) -> &'a serde_json::Value {
    payload["diagnostics"]
        .as_array()
        .expect("diagnostics array")
        .iter()
        .find(|d| d["code"] == code)
        .unwrap_or_else(|| panic!("missing {code} in {payload}"))
}

#[test]
fn imported_diagnostic_reports_the_resolved_path_from_another_cwd() {
    let dir = scratch("absolute");
    let design = write_design(&dir);
    let elsewhere = dir.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).expect("elsewhere dir");

    let payload = validate_from(&elsewhere, &design);
    assert_eq!(
        diagnostic(&payload, "E-SYNTH-PARSE-017")["location"]["file"],
        design
            .parent()
            .expect("parent")
            .join("sub.synth")
            .to_string_lossy()
            .as_ref()
    );
    assert_eq!(
        diagnostic(&payload, "W-SYNTH-BOARD-004")["location"]["file"],
        design.to_string_lossy().as_ref()
    );
    std::fs::remove_dir_all(&dir).expect("cleanup");
}

#[test]
fn imported_diagnostic_keeps_the_root_files_relative_form() {
    let dir = scratch("relative");
    write_design(&dir);

    let payload = validate_from(&dir, Path::new("design/root.synth"));
    assert_eq!(
        diagnostic(&payload, "E-SYNTH-PARSE-017")["location"]["file"],
        "design/sub.synth"
    );
    assert_eq!(
        diagnostic(&payload, "W-SYNTH-BOARD-004")["location"]["file"],
        "design/root.synth"
    );
    std::fs::remove_dir_all(&dir).expect("cleanup");
}
