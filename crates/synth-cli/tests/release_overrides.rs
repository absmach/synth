// SPDX-License-Identifier: Apache-2.0

#![cfg(unix)]

mod stub_router;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root")
}

fn fixture_root() -> PathBuf {
    workspace_root().join("fixtures").join("release-overrides")
}

fn scratch(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("synth_release_{}_{label}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn kicad_stub(dir: &Path) -> PathBuf {
    let path = dir.join("kicad-cli");
    std::fs::write(
        &path,
        r#"#!/bin/sh
if [ "$1" = version ]; then echo 10.0.1; exit 0; fi
out=""; prev=""
for a in "$@"; do if [ "$prev" = "--output" ]; then out="$a"; fi; prev="$a"; done
case "$1 $2" in
  "sch erc"|"pcb drc") printf '{"kicad_version":"10.0.1","violations":[]}' > "$out"; exit 0 ;;
  "pcb export") exit 0 ;;
esac
exit 0
"#,
    )
    .expect("write stub");
    let mut perms = std::fs::metadata(&path).expect("stat").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&path, perms).expect("chmod");
    path
}

fn design(dir: &Path, part_id: &str) -> PathBuf {
    let path = dir.join("board.synth");
    std::fs::write(
        &path,
        format!(
            "board \"rel\" {{\n  layers 2\n  component R1: resistor \"{part_id}\" value \"10k\"\n  \
             component R2: resistor \"{part_id}\" value \"10k\"\n  connect R1.p1 -> R2.p1\n}}\n"
        ),
    )
    .expect("write design");
    path
}

struct Run {
    code: Option<i32>,
    stderr: String,
    manifest: Option<serde_json::Value>,
}

/// The gate is fail-closed on routing, so every run here gets a stub router.
/// Without one the export stops at the routing gate and the test would only
/// ever be asserting that refusal, not the override behaviour it is about.
fn export(label: &str, part_dir: &str, part_id: &str, footprints: bool, extra: &[&str]) -> Run {
    let dir = scratch(label);
    // The gate is fail-closed on routing, so every run here gets a stub
    // router. Without one the export stops at the routing gate and the test
    // would only ever be asserting that refusal, not the override behaviour
    // it is actually about.
    let router = stub_router::install(&dir);
    let cli = kicad_stub(&dir);
    let board = design(&dir, part_id);
    let out = dir.join("out");

    let mut command = stub_router::registry_isolation::synth();
    command
        .envs(router.envs())
        .arg("export-kicad")
        .arg(&board)
        .arg("--registry")
        .arg(fixture_root().join(part_dir))
        .arg("--out")
        .arg(&out)
        .args(extra)
        .env("KICAD_CLI", &cli);
    if footprints {
        command.env("KICAD_FOOTPRINT_DIR", fixture_root().join("footprints"));
    } else {
        // A library that is installed but lacks the footprint. Without one
        // the outcome would depend on whether this machine has KiCad's.
        let library = dir.join("other-footprints");
        let other = library.join("Rel.pretty");
        std::fs::create_dir_all(&other).expect("library dir");
        std::fs::copy(
            fixture_root().join("footprints/Rel.pretty/R-0603.kicad_mod"),
            other.join("R-0402.kicad_mod"),
        )
        .expect("copy footprint");
        command.env("KICAD_FOOTPRINT_DIR", library);
    }

    let output = command.output().expect("run synth export-kicad");
    let manifest = std::fs::read_to_string(out.join("release.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    Run {
        code: output.status.code(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        manifest,
    }
}

fn flags(manifest: &serde_json::Value) -> Vec<String> {
    manifest["overrides"].as_array().map_or_default(|o| {
        o.iter()
            .map(|r| r["flag"].as_str().unwrap_or_default().to_string())
            .collect()
    })
}

fn record_reviewed_datasheet(board: &Path, registry: &Path, pdf: &Path, refdes: &str) {
    let source_url = "https://manufacturer.example/REL-R-0603.pdf";
    let evidence_path = synth_mcp::datasheet::evidence_path(board.to_str().unwrap());
    let digest = synth_mcp::datasheet::hash_pdf(pdf).expect("fixture PDF hash");
    let extracted = std::process::Command::new("pdftotext")
        .args(["-layout", "-enc", "UTF-8", "-f", "1", "-l", "1"])
        .arg(pdf)
        .arg("-")
        .output()
        .expect("pdftotext installed for datasheet gate tests");
    assert!(
        extracted.status.success(),
        "{}",
        String::from_utf8_lossy(&extracted.stderr)
    );
    let extracted = String::from_utf8(extracted.stdout).expect("fixture PDF text is UTF-8");
    synth_mcp::datasheet::record_inspection(&evidence_path, &digest, source_url, &[(1, extracted)])
        .expect("record inspected fixture page");

    let record = serde_json::json!({
        "refdes": refdes,
        "classification": "required",
        "status": "reviewed",
        "mpn": "REL-R-0603",
        "package": "Rel:R-0603",
        "source_url": source_url,
        "document_id": "REL-R-0603 datasheet",
        "document_revision": "Rev A",
        "document_sha256": digest,
        "reviewed_pages": [1],
        "reviewed_sections": ["package pin map", "electrical characteristics"],
        "extracted_facts": [
            "Pin p1 is package pin 1.",
            "Pin p2 is package pin 2.",
            "Rated resistance is 10 kOhm."
        ],
        "claim_citations": [
            { "fact": "Pin p1 is package pin 1.", "page": 1, "quote": "Pin p1 is package pin 1." },
            { "fact": "Pin p2 is package pin 2.", "page": 1, "quote": "Pin p2 is package pin 2." },
            { "fact": "Rated resistance is 10 kOhm.", "page": 1, "quote": "Rated resistance is 10 kOhm." }
        ],
        "design_decisions": ["Confirmed package pins and resistor value against the reviewed source."],
        "reviewed_pin_map": { "p1": "1", "p2": "2" },
        "reviewer": "test reviewer"
    });
    synth_mcp::call_tool(
        "synth_record_datasheet_evidence",
        &serde_json::json!({
            "file_path": board,
            "registry_path": registry,
            "document_path": pdf,
            "record": record
        }),
        None,
    )
    .expect("record reviewed fixture evidence");
}

#[test]
fn reviewed_evidence_allows_a_real_board_to_pass_the_cli_release_gate() {
    let dir = scratch("reviewed_release");
    let router = stub_router::install(&dir);
    let cli = kicad_stub(&dir);
    let registry = fixture_root().join("reviewed");
    let board = design(&dir, "rel_reviewed");
    let pdf = dir.join("REL-R-0603.pdf");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../synth-mcp/tests/fixtures/datasheet-review-fixture.pdf"),
        &pdf,
    )
    .unwrap();
    for refdes in ["R1", "R2"] {
        record_reviewed_datasheet(&board, &registry, &pdf, refdes);
    }

    let out = dir.join("out");
    let output = stub_router::registry_isolation::synth()
        .envs(router.envs())
        .arg("export-kicad")
        .arg(&board)
        .arg("--registry")
        .arg(&registry)
        .arg("--out")
        .arg(&out)
        .arg("--gerbers")
        .env("KICAD_CLI", &cli)
        .env("KICAD_FOOTPRINT_DIR", fixture_root().join("footprints"))
        .output()
        .expect("run reviewed fabrication export");
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(out.join("release.json")).expect("release manifest written"),
    )
    .expect("release manifest parses");

    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(manifest["release_ready"], true, "{manifest:#}");
    assert_eq!(manifest["production_status"], "production", "{manifest:#}");
}

#[test]
fn a_clean_looking_export_without_datasheet_review_is_only_a_draft() {
    let run = export("clean", "reviewed", "rel_reviewed", true, &[]);
    let m = run.manifest.expect("draft manifest written");
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert_eq!(m["release_ready"], false, "{m:#}");
    assert_eq!(m["production_status"], "untrusted", "{m:#}");
    assert!(flags(&m).is_empty(), "{m:#}");
    assert!(
        run.stderr.contains("UNTRUSTED / NOT FOR FABRICATION"),
        "an unreviewed package must be labelled as a draft:\n{}",
        run.stderr
    );
}

#[test]
fn a_part_with_no_kicad_symbol_is_listed_as_synthetic() {
    // The release fixture part names a footprint but no KiCad symbol, so
    // its schematic symbol is drawn from the registry pin map.
    let run = export("synthetic", "reviewed", "rel_reviewed", true, &[]);
    let m = run.manifest.expect("manifest");
    assert_eq!(
        m["synthetic_symbols"],
        serde_json::json!(["rel_reviewed"]),
        "{m:#}"
    );
}

#[test]
fn unreviewed_parts_are_recorded_with_their_reviewer_state() {
    let run = export("unreviewed", "unreviewed", "rel_unreviewed", true, &[]);
    let m = run.manifest.expect("manifest");
    assert_eq!(m["release_ready"], false, "{m:#}");
    assert_eq!(m["production_status"], "untrusted", "{m:#}");
    // A draft export is not a fabrication submission, so it does not record
    // the fab-only unverified-parts override. The review state remains visible.
    assert_eq!(m["reviewer_state"][0]["part_id"], "rel_unreviewed");
    assert_eq!(m["reviewer_state"][0]["reviewed"], false);
    assert!(
        run.stderr.contains("UNTRUSTED / NOT FOR FABRICATION"),
        "{}",
        run.stderr
    );
}

#[test]
fn missing_footprints_can_only_produce_an_untrusted_draft_with_force() {
    // `--force` allows a synthesized bounding-box footprint in the preview,
    // but it is recorded as an override and cannot produce a release-ready
    // package. Draft mode also prevents fabrication artifact generation.
    let run = export(
        "bounding_box",
        "reviewed",
        "rel_reviewed",
        false,
        &["--allow-incomplete", "--force"],
    );
    let m = run.manifest.expect("draft manifest written");
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert_eq!(m["release_ready"], false, "{m:#}");
    assert_eq!(m["production_status"], "untrusted", "{m:#}");
    assert!(flags(&m).contains(&"--force".to_string()), "{m:#}");
    assert!(
        run.stderr.contains("DRAFT / NOT FOR FABRICATION"),
        "{}",
        run.stderr
    );
}

#[test]
fn unreviewed_exports_never_claim_release_readiness() {
    for (label, part_dir, part_id, footprints, extra) in [
        (
            "unreviewed_draft",
            "unreviewed",
            "rel_unreviewed",
            true,
            &[][..],
        ),
        (
            // A guessed bounding-box footprint may appear only in an
            // untrusted draft (see the test above).
            "forced_footprint_draft",
            "unreviewed",
            "rel_unreviewed",
            true,
            &["--force"][..],
        ),
    ] {
        let run = export(label, part_dir, part_id, footprints, extra);
        let m = run
            .manifest
            .unwrap_or_else(|| panic!("{label}: manifest\n{}", run.stderr));
        assert_eq!(
            m["release_ready"], false,
            "{label}: an override must never be release ready\n{m:#}"
        );
        assert_eq!(m["production_status"], "untrusted", "{label}\n{m:#}");
    }
}

#[test]
fn safe_mode_refuses_to_sit_beside_an_override_flag() {
    let dir = scratch("safe_conflict");
    // Flag validation happens before any routing, so this one needs no stub.
    let board = design(&dir, "rel_reviewed");
    let output = stub_router::registry_isolation::synth()
        .arg("export-kicad")
        .arg(&board)
        .arg("--out")
        .arg(dir.join("out"))
        .arg("--safe")
        .arg("--force")
        .output()
        .expect("run");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_ne!(output.status.code(), Some(0), "{stderr}");
    assert!(
        stderr.contains("cannot be used with"),
        "safe mode must reject the flag combination outright:\n{stderr}"
    );
}

#[test]
fn safe_mode_fails_when_an_override_would_be_needed() {
    let run = export(
        "safe_needs_override",
        "reviewed",
        "rel_reviewed",
        false,
        &["--safe"],
    );
    assert_ne!(run.code, Some(0), "stderr:\n{}", run.stderr);
}

#[test]
fn safe_mode_succeeds_on_a_clean_package() {
    let run = export(
        "safe_clean",
        "reviewed",
        "rel_reviewed",
        true,
        &["--allow-incomplete", "--safe"],
    );
    let m = run.manifest.expect("manifest");
    assert_eq!(run.code, Some(0), "stderr:\n{}", run.stderr);
    assert_eq!(m["release_ready"], false, "{m:#}");
}

mod release_gate {
    use super::*;

    fn check_fab(
        label: &str,
        part_dir: &str,
        part_id: &str,
        extra: &[&str],
    ) -> (Option<i32>, serde_json::Value) {
        let dir = scratch(label);
        // `check --fab` drives `export-kicad` as a subprocess, so the stub
        // has to be in the environment for both.
        let router = stub_router::install(&dir);
        let cli = kicad_stub(&dir);
        let board = design(&dir, part_id);
        let output = stub_router::registry_isolation::synth()
            .envs(router.envs())
            .arg("check")
            .arg(&board)
            .arg("--registry")
            .arg(fixture_root().join(part_dir))
            .arg("--fab")
            .arg("--json")
            .args(extra)
            .env("KICAD_CLI", &cli)
            .env("KICAD_FOOTPRINT_DIR", fixture_root().join("footprints"))
            .output()
            .expect("run synth check");
        let report = serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
            panic!(
                "{label}: check must emit JSON: {e}\nstdout:\n{}\nstderr:\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (output.status.code(), report)
    }

    #[test]
    fn an_unauthorized_override_is_rejected() {
        let (code, report) = check_fab(
            "gate_reject",
            "unreviewed",
            "rel_unreviewed",
            &["--allow-unverified-parts"],
        );
        let m = &report["stages"]["manufacturing"];
        assert_eq!(code, Some(3), "{report:#}");
        assert_eq!(m["status"], "unknown", "{report:#}");
        assert_eq!(m["reason"], "datasheet_evidence_incomplete", "{report:#}");
        assert_eq!(
            m["artifacts"],
            serde_json::json!({}),
            "blocked export wrote artifacts: {report:#}"
        );
        assert_eq!(
            m["native"]["stages"][0]["stage"], "datasheet_evidence",
            "{report:#}"
        );
        assert!(
            m["native"]["stages"][0]["findings"]
                .to_string()
                .contains("missing_classification"),
            "{report:#}"
        );
        assert!(
            report.to_string().contains("datasheet_evidence"),
            "the release gate must identify the missing evidence: {report:#}"
        );
    }

    #[test]
    fn a_recorded_exception_authorizes_the_run_without_cleaning_it() {
        let (code, report) = check_fab(
            "gate_exception",
            "unreviewed",
            "rel_unreviewed",
            &[
                "--allow-unverified-parts",
                "--override-exception",
                "prototype run, not customer hardware",
                "--authorized-by",
                "a release manager",
            ],
        );
        let m = &report["stages"]["manufacturing"];
        assert_eq!(
            code,
            Some(3),
            "an exception cannot waive datasheet review: {report:#}"
        );
        assert_eq!(m["status"], "unknown", "{report:#}");
        assert_eq!(m["reason"], "datasheet_evidence_incomplete", "{report:#}");
        assert!(
            report.to_string().contains("datasheet_evidence"),
            "{report:#}"
        );
    }

    #[test]
    fn an_exception_needs_both_a_reason_and_an_authorizer() {
        let dir = scratch("gate_partial_exception");
        // Argument validation happens before any routing, so no stub needed.
        let board = design(&dir, "rel_unreviewed");
        let output = stub_router::registry_isolation::synth()
            .arg("check")
            .arg(&board)
            .arg("--fab")
            .arg("--override-exception")
            .arg("a reason with nobody behind it")
            .output()
            .expect("run");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_ne!(output.status.code(), Some(0), "{stderr}");
        assert!(
            stderr.contains("authorized-by") || stderr.contains("authorized_by"),
            "the missing authorizer must be named:\n{stderr}"
        );
    }

    #[test]
    fn a_clean_kicad_run_cannot_pass_without_datasheet_evidence() {
        let (code, report) = check_fab("gate_clean", "reviewed", "rel_reviewed", &[]);
        let m = &report["stages"]["manufacturing"];
        assert_eq!(code, Some(3), "{report:#}");
        assert_eq!(m["status"], "unknown", "{report:#}");
        assert_eq!(m["reason"], "datasheet_evidence_incomplete", "{report:#}");
        assert!(
            report.to_string().contains("datasheet_evidence"),
            "{report:#}"
        );
    }
}
