// SPDX-License-Identifier: Apache-2.0

//! The placement preflight is opt-in: the default `validate` stays cheap and
//! points at `--placement-preflight` when hard hints make a board worth
//! testing. `synth place` uses the same bounded ladder as a fallback when the
//! normal solve fails.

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

struct Run {
    payload: serde_json::Value,
    success: bool,
}

fn validate(path: &Path, root: &Path, extra: &[&str]) -> Run {
    let out = registry_isolation::synth()
        .args(["validate", "--format", "json"])
        .args(extra)
        .arg(path)
        .current_dir(root)
        .output()
        .expect("run synth validate");
    Run {
        payload: serde_json::from_slice(&out.stdout).expect("validate --format json emits json"),
        success: out.status.success(),
    }
}

fn find<'a>(payload: &'a serde_json::Value, code: &str) -> Vec<&'a serde_json::Value> {
    payload["diagnostics"]
        .as_array()
        .expect("diagnostics array")
        .iter()
        .filter(|d| d["code"] == code)
        .collect()
}

/// A design that cannot place on its declared outline: the keepout is
/// anchored to J1 (the first part placed), so its 600 mm circle covers every
/// point C1 could take, and the diagnostic is a proven failure, not a budget
/// cut-off. A declared outline keeps the preflight on canvases it must prove
/// impossible instead of growing the board looking for a point outside the
/// circle. An unanchored keepout would resolve to no zone at all (BUG-003):
/// the exporter writes none for it (`E-SYNTH-KEEPOUT-003`), so it cannot make
/// a board unplaceable.
const UNPLACEABLE: &str = r#"board "unplaceable" {
    layers 2
    outline 60mm x 60mm
    component J1: connector "header_1x20" {
        placement_hint { edge left priority: hard }
    }
    component C1: capacitor "c_generic_0603" {
        placement_hint { near: "J1" priority: hard }
    }
    connect J1.p1 -> C1.p1
    keepout J1 {
        radius 600mm
    }
}"#;

/// Automatic placement fails on this board (the header's hard top edge makes
/// it wider than the board), while the ladder's hint levels place it.
const LADDER_ONLY: &str = r#"board "ladder_only" {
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
}"#;

const PLACEABLE: &str = r#"board "placeable" {
    layers 2
    component U1: regulator "ams1117_3v3"
    component C1: capacitor "c_generic_0603"
    component C2: capacitor "c_generic_0603"
    component R1: resistor "r_generic_0603"
    connect U1.vin -> C1.p1
    connect U1.vout -> C2.p1
    connect U1.gnd -> R1.p1
}"#;

fn write(scratch: &Path, name: &str, source: &str) -> PathBuf {
    std::fs::create_dir_all(scratch).expect("scratch dir");
    let path = scratch.join(name);
    std::fs::write(&path, source).expect("write fixture");
    path
}

#[test]
fn the_default_does_not_run_the_placer_and_points_at_the_flag() {
    let root = workspace_root();
    let scratch =
        std::env::temp_dir().join(format!("synth_preflight_default_{}", std::process::id()));
    let path = write(&scratch, "unplaceable.synth", UNPLACEABLE);

    let run = validate(&path, &root, &[]);
    assert!(
        find(&run.payload, "E-SYNTH-PLACE-002").is_empty(),
        "the default validate must not run the placer"
    );
    let hints = find(&run.payload, "W-SYNTH-PLACE-004");
    assert_eq!(hints.len(), 1, "{:?}", run.payload);
    assert_eq!(hints[0]["severity"], "info");
    let message = hints[0]["message"].as_str().expect("message");
    assert!(message.contains("--placement-preflight"), "{message}");

    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn a_board_without_hard_hints_gets_no_preflight_note() {
    let root = workspace_root();
    let scratch =
        std::env::temp_dir().join(format!("synth_preflight_quiet_{}", std::process::id()));
    let path = write(&scratch, "placeable.synth", PLACEABLE);

    let run = validate(&path, &root, &[]);
    assert!(find(&run.payload, "W-SYNTH-PLACE-004").is_empty());
    assert!(find(&run.payload, "E-SYNTH-PLACE-002").is_empty());

    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn the_flag_reports_the_placement_it_gets() {
    let root = workspace_root();
    let scratch = std::env::temp_dir().join(format!("synth_preflight_ok_{}", std::process::id()));
    let path = write(&scratch, "placeable.synth", PLACEABLE);

    let run = validate(&path, &root, &["--placement-preflight"]);
    assert!(
        find(&run.payload, "E-SYNTH-PLACE-002").is_empty(),
        "a board that places must not report a placement failure"
    );
    let reports = find(&run.payload, "W-SYNTH-PLACE-004");
    assert_eq!(reports.len(), 1, "{:?}", run.payload);
    let message = reports[0]["message"].as_str().expect("message");
    assert!(message.contains("legal placement"), "{message}");
    assert!(message.contains("mm2"), "{message}");

    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn an_unplaceable_board_fails_with_the_flag_and_names_the_part() {
    let root = workspace_root();
    let scratch = std::env::temp_dir().join(format!("synth_preflight_bad_{}", std::process::id()));
    let path = write(&scratch, "unplaceable.synth", UNPLACEABLE);

    let run = validate(&path, &root, &["--placement-preflight"]);
    assert!(
        !run.success,
        "a board no canvas can hold must fail validate"
    );
    let failures = find(&run.payload, "E-SYNTH-PLACE-002");
    assert_eq!(failures.len(), 1, "{:?}", run.payload);
    let message = failures[0]["message"].as_str().expect("message");
    assert!(
        message.contains("`J1`") || message.contains("`C1`"),
        "{message}"
    );
    assert!(message.contains("placement_hint"), "{message}");
    assert!(message.contains("need about"), "{message}");
    assert!(message.contains("canvas"), "{message}");

    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn a_sidecar_board_reports_both_placements() {
    let root = workspace_root();
    let scratch = std::env::temp_dir().join(format!("synth_preflight_side_{}", std::process::id()));
    let path = write(&scratch, "placeable.synth", PLACEABLE);
    let sidecar = scratch.join("placeable.placement.layout.toml");
    std::fs::write(
        &sidecar,
        "schema_version = 2\n\n[components.U1]\nx = 20.0\ny = 15.0\nrotation = 0\nsource = \"human_drag\"\npriority = \"hard\"\n",
    )
    .expect("sidecar written");

    let run = validate(&path, &root, &["--placement-preflight"]);
    let reports = find(&run.payload, "W-SYNTH-PLACE-004");
    assert_eq!(
        reports.len(),
        2,
        "one sidecar report and one from-scratch report: {:?}",
        run.payload
    );
    let titles: Vec<&str> = reports
        .iter()
        .map(|report| report["title"].as_str().unwrap_or_default())
        .collect();
    assert!(
        titles.iter().any(|title| title.contains("sidecar")),
        "{titles:?}"
    );
    let sidecar_report = reports
        .iter()
        .find(|report| {
            report["title"]
                .as_str()
                .is_some_and(|title| title.contains("sidecar"))
        })
        .expect("sidecar report");
    let message = sidecar_report["message"].as_str().expect("message");
    assert!(
        message.contains("3 part(s) are missing"),
        "a stale sidecar must say which parts it does not pin: {message}"
    );
    assert!(message.contains("dead area"), "{message}");

    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn synth_place_falls_back_to_the_legal_ladder_but_fails_the_exit_code_on_a_dropped_hard_hint() {
    let root = workspace_root();
    let scratch = std::env::temp_dir().join(format!("synth_place_ladder_{}", std::process::id()));
    let path = write(&scratch, "ladder_only.synth", LADDER_ONLY);

    let out = registry_isolation::synth()
        .args(["place"])
        .arg(&path)
        .current_dir(&root)
        .output()
        .expect("run synth place");
    let stderr = String::from_utf8_lossy(&out.stderr);
    // The placement is still printed, but a relaxed hard hint is a broken
    // contract: the exit code is the validation-error code, not success.
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("W-SYNTH-PLACE-004"), "{stderr}");
    assert!(stderr.contains("J1"), "{stderr}");
    let placement: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("place emits JSON");
    assert_eq!(
        placement["components"]
            .as_array()
            .expect("components")
            .len(),
        4
    );

    let _ = std::fs::remove_dir_all(&scratch);
}
