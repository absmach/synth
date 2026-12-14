// SPDX-License-Identifier: Apache-2.0

//! A design that does not compile builds no board.
//!
//! Lowering reports a part the registry does not know and leaves that
//! component off the board it returns. `synth route` and `synth export-kicad`
//! went on with that board: ble_node without its user registry lost 28 of its
//! 39 parts, routed, and failed minutes later with "net RF_FEED is missing
//! from the routed board". Both now stop on the compile error itself.
//!
//! Only the errors that leave a part off the board stop it: a design with an
//! obsolete part still has that part on its board, and builds.

use std::path::{Path, PathBuf};

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root")
}

const MISSING_PART: &str = r#"board "missing_part" {
    layers 2
    component R1: resistor "r_generic_0603" value "10k"
    component C1: capacitor "c_no_such_part_in_any_registry" value "100nF"
    net "SIG" {
        R1.p1
        C1.p1
    }
    connect R1.p2 -> C1.p2
}
"#;

fn write_design(dir: &Path, text: &str) -> PathBuf {
    std::fs::create_dir_all(dir).expect("design dir");
    let path = dir.join("design.synth");
    std::fs::write(&path, text).expect("write design");
    path
}

fn boards_in(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir).map_or_default(|entries| {
        entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "kicad_pcb"))
            .collect()
    })
}

fn assert_refused(out: &std::process::Output, doing: &str) {
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "{doing}: a design that does not compile must fail\n{stderr}"
    );
    assert!(
        stderr.contains("off the board") && stderr.contains("E-SYNTH-COMP-001"),
        "{doing}: the refusal names the compile error\n{stderr}"
    );
}

#[test]
fn route_stops_on_an_unknown_part() {
    let root = workspace_root();
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR")).join("compile-errors-route");
    let design = write_design(&tmp, MISSING_PART);
    let out = registry_isolation::synth()
        .args(["route", "--router", "kicad-routing-tools"])
        .arg(&design)
        .current_dir(&root)
        .env("TMPDIR", &tmp)
        .output()
        .expect("run synth route");

    assert_refused(&out, "route");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("kicad-cli pcb drc"),
        "route stops before a board is exported or checked\n{stderr}"
    );
}

#[test]
fn export_stops_on_an_unknown_part() {
    let root = workspace_root();
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR")).join("compile-errors-export");
    let design = write_design(&tmp, MISSING_PART);
    let out_dir = tmp.join("out");
    let _ = std::fs::remove_dir_all(&out_dir);
    let out = registry_isolation::synth()
        .args(["export-kicad", "--out"])
        .arg(&out_dir)
        .arg(&design)
        .current_dir(&root)
        .output()
        .expect("run synth export-kicad");

    assert_refused(&out, "export-kicad");
    assert!(
        boards_in(&out_dir).is_empty(),
        "no board is written for a design that does not compile"
    );
}

#[test]
fn a_design_that_compiles_still_exports() {
    let root = workspace_root();
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR")).join("compile-errors-control");
    let design = write_design(
        &tmp,
        &MISSING_PART.replace("c_no_such_part_in_any_registry", "c_generic_0603"),
    );
    let out_dir = tmp.join("out");
    let _ = std::fs::remove_dir_all(&out_dir);
    let out = registry_isolation::synth()
        .args(["export-kicad", "--out"])
        .arg(&out_dir)
        .arg(&design)
        .current_dir(&root)
        .output()
        .expect("run synth export-kicad");

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("off the board"),
        "a design with no compile error is not refused\n{stderr}"
    );
}

/// env_logger's BME680 entry is marked obsolete (`E-SYNTH-COMP-005`). The
/// error stays on the report, but the part is on the board, so the export
/// is not refused: refusing it stopped env_logger from exporting at all.
#[test]
fn an_obsolete_part_is_reported_but_still_builds() {
    let root = workspace_root();
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR")).join("compile-errors-obsolete");
    let design = write_design(
        &tmp,
        &MISSING_PART
            .replace("c_no_such_part_in_any_registry", "c_generic_0603")
            .replace(
                "    connect R1.p2 -> C1.p2\n",
                "    connect R1.p2 -> C1.p2\n    component U1: sensor \"bme680_env\"\n",
            ),
    );
    let out_dir = tmp.join("out");
    let _ = std::fs::remove_dir_all(&out_dir);
    let out = registry_isolation::synth()
        .args(["export-kicad", "--out"])
        .arg(&out_dir)
        .arg(&design)
        .current_dir(&root)
        .output()
        .expect("run synth export-kicad");

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("E-SYNTH-COMP-005"),
        "the obsolete part is still reported\n{stderr}"
    );
    assert!(
        !stderr.contains("not exporting a board"),
        "an obsolete part is on the board, so the export is not refused\n{stderr}"
    );
}
