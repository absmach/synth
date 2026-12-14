// SPDX-License-Identifier: Apache-2.0

#![cfg(unix)]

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

fn fixture_root() -> PathBuf {
    workspace_root().join("fixtures").join("registry-qualify")
}

struct Export {
    code: Option<i32>,
    stderr: String,
    out: PathBuf,
}

fn scratch(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("synth_qual_gate_{}_{label}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn export_in(dir: &Path, part_dir: &Path, part_id: &str, extra: &[&str]) -> Export {
    let design = dir.join("board.synth");
    std::fs::write(
        &design,
        format!("board \"gate\" {{\n  layers 2\n  component U1: mcu \"{part_id}\"\n}}\n"),
    )
    .expect("write design");
    let out = dir.join("out");

    let output = registry_isolation::synth()
        .arg("export-kicad")
        .arg(&design)
        .arg("--registry")
        .arg(part_dir)
        .arg("--out")
        .arg(&out)
        .arg("--gerbers")
        .args(extra)
        .env("KICAD_FOOTPRINT_DIR", fixture_root().join("footprints"))
        .output()
        .expect("run synth export-kicad");

    Export {
        code: output.status.code(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        out,
    }
}

fn export_with(label: &str, part_dir: &Path, part_id: &str, extra: &[&str]) -> Export {
    export_in(&scratch(label), part_dir, part_id, extra)
}

fn mutation_dir(id: &str) -> PathBuf {
    fixture_root().join("mutations").join(id)
}

#[test]
fn force_does_not_wave_past_a_pin_map_mismatch() {
    let run = export_with(
        "forced_mismatch",
        &mutation_dir("mut_missing_pad"),
        "mut_missing_pad",
        &["--force"],
    );
    assert_eq!(run.code, Some(1), "stderr:\n{}", run.stderr);
    assert!(
        run.stderr.contains("E-SYNTH-QUAL-000"),
        "the structural gate must refuse:\n{}",
        run.stderr
    );
    assert!(
        run.stderr.contains("E-SYNTH-QUAL-001"),
        "the specific defect must be named:\n{}",
        run.stderr
    );
}

#[test]
fn an_undeclared_exposed_pad_blocks_fab_export() {
    let run = export_with(
        "orphan_pad",
        &mutation_dir("mut_undeclared_exposed_pad"),
        "mut_undeclared_exposed_pad",
        &["--force"],
    );
    assert_eq!(run.code, Some(1), "stderr:\n{}", run.stderr);
    assert!(
        run.stderr.contains("E-SYNTH-QUAL-002"),
        "an undeclared copper pad must block:\n{}",
        run.stderr
    );
    assert!(
        !run.stderr.contains("E-SYNTH-PIN-001"),
        "ERC does not catch this case, which is why the gate exists:\n{}",
        run.stderr
    );
}

#[test]
fn a_structurally_sound_part_passes_the_gate() {
    let run = export_with(
        "sound",
        &fixture_root().join("parts"),
        "qual_mcu_qfn",
        &["--force"],
    );
    assert!(
        !run.stderr.contains("E-SYNTH-QUAL-000"),
        "a sound part must not be refused:\n{}",
        run.stderr
    );
}

#[test]
fn an_unresolved_part_is_never_release_ready() {
    let run = export_with(
        "unresolved",
        &fixture_root().join("parts"),
        "does_not_exist",
        &["--force"],
    );
    assert_eq!(run.code, Some(2), "stderr:\n{}", run.stderr);
    assert!(
        run.stderr.contains("E-SYNTH-COMP-001"),
        "the missing part must be named:\n{}",
        run.stderr
    );
    assert!(
        !run.out.join("release.json").exists(),
        "--force must not leave a release manifest for a design that does not resolve:\n{}",
        run.stderr
    );
    assert!(
        !run.out.join("evidence.json").exists(),
        "a package that was never built must not leave READY evidence:\n{}",
        run.stderr
    );
}

#[test]
fn a_failed_export_withdraws_a_previous_release_record() {
    let dir = scratch("stale_release");
    let out = dir.join("out");
    std::fs::create_dir_all(&out).expect("out dir");
    std::fs::write(out.join("release.json"), "{\"release_ready\": true}\n")
        .expect("stale manifest");
    std::fs::write(out.join("evidence.json"), "{\"verdict\": \"READY\"}\n")
        .expect("stale evidence");

    let run = export_in(&dir, &fixture_root().join("parts"), "does_not_exist", &[]);
    assert_eq!(run.code, Some(2), "stderr:\n{}", run.stderr);
    assert!(
        !run.out.join("release.json").exists(),
        "an earlier release manifest must not outlive a failed export:\n{}",
        run.stderr
    );
    assert!(
        !run.out.join("evidence.json").exists(),
        "an earlier READY verdict must not outlive a failed export:\n{}",
        run.stderr
    );
}

#[test]
fn a_design_that_does_not_parse_withdraws_a_previous_release_record() {
    let dir = scratch("stale_after_parse_error");
    let out = dir.join("out");
    std::fs::create_dir_all(&out).expect("out dir");
    std::fs::write(out.join("release.json"), "{\"release_ready\": true}\n")
        .expect("stale manifest");
    std::fs::write(out.join("evidence.json"), "{\"verdict\": \"READY\"}\n")
        .expect("stale evidence");
    let design = dir.join("board.synth");
    std::fs::write(&design, "board \"broken\" {\n  layers\n").expect("write design");

    let output = registry_isolation::synth()
        .arg("export-kicad")
        .arg(&design)
        .arg("--registry")
        .arg(fixture_root().join("parts"))
        .arg("--out")
        .arg(&out)
        .env("KICAD_FOOTPRINT_DIR", fixture_root().join("footprints"))
        .output()
        .expect("run synth export-kicad");

    assert_ne!(output.status.code(), Some(0));
    assert!(
        !out.join("release.json").exists(),
        "a parse failure must not leave an earlier release manifest behind"
    );
    assert!(
        !out.join("evidence.json").exists(),
        "a parse failure must not leave an earlier READY verdict behind"
    );
}
