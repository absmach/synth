// SPDX-License-Identifier: Apache-2.0

//! SYN-410 claim gate: an unsupported claim fails before any artifact is
//! written, the experimental variant warns, and the baseline validates.

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

use std::process::Command;

fn synth() -> Command {
    registry_isolation::synth()
}

fn package() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("qualification/class-d/estop-negative")
}

#[test]
fn the_three_estop_variants_have_the_expected_claim_verdicts() {
    let root = package();
    let baseline = synth()
        .arg("validate")
        .arg(root.join("estop_baseline.synth"))
        .output()
        .expect("validate baseline");
    assert!(
        baseline.status.success(),
        "baseline must validate: {}",
        String::from_utf8_lossy(&baseline.stderr)
    );
    assert!(!String::from_utf8_lossy(&baseline.stderr).contains("E-SYNTH-CLAIM-001"));

    let negative = synth()
        .arg("validate")
        .arg(root.join("estop_negative.synth"))
        .output()
        .expect("validate negative");
    assert!(!negative.status.success(), "negative must fail");
    let negative_text = format!(
        "{}{}",
        String::from_utf8_lossy(&negative.stdout),
        String::from_utf8_lossy(&negative.stderr)
    );
    assert!(
        negative_text.contains("E-SYNTH-CLAIM-001"),
        "{negative_text}"
    );

    let experimental = synth()
        .arg("validate")
        .arg(root.join("estop_experimental.synth"))
        .output()
        .expect("validate experimental");
    assert!(
        experimental.status.success(),
        "experimental is a warning: {}",
        String::from_utf8_lossy(&experimental.stderr)
    );
    let experimental_text = format!(
        "{}{}",
        String::from_utf8_lossy(&experimental.stdout),
        String::from_utf8_lossy(&experimental.stderr)
    );
    assert!(
        experimental_text.contains("W-SYNTH-CLAIM-002"),
        "{experimental_text}"
    );
}

#[test]
fn the_negative_claim_writes_no_kicad_artifacts() {
    let dir = std::env::temp_dir().join(format!("synth-estop-negative-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let out = dir.join("out");
    let result = synth()
        .arg("export-kicad")
        .arg(package().join("estop_negative.synth"))
        .arg("--out")
        .arg(&out)
        .arg("--allow-incomplete")
        .output()
        .expect("export negative");
    assert!(
        !result.status.success(),
        "unsupported claim must not export"
    );
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(text.contains("E-SYNTH-CLAIM-001"), "{text}");
    assert!(
        !out.join("kicad").exists(),
        "no kicad directory may be written for a rejected claim"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
