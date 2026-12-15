// SPDX-License-Identifier: Apache-2.0

//! `export-kicad --pnp` is the gate for `pnp.csv`: without the flag no file is
//! written on either writer path, and with it the file is the PnP export for
//! the exported placement.

#![cfg(unix)]

mod stub_router;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const SOURCE: &str = r#"board "pnp_gate" {
  layers 2
  component R1: resistor "r_generic_0603" value "10k"
}"#;

const SIDECAR: &str = r#"schema_version = 2
[components.R1]
x = 3.81
y = 0.0
rotation = 0
priority = "hard"
"#;

const EXPECTED_PNP: &str = concat!(
    "Designator,Val,Package,Mid X,Mid Y,Rotation,Layer\n",
    "\"R1\",\"10k\",\"Resistor_SMD:R_0603_1608Metric\",3.810,0.000,0,\"Top\"\n",
);

fn scratch(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("synth_pnp_flag_{}_{label}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn write_design(dir: &Path) -> PathBuf {
    let design = dir.join("pnp_gate.synth");
    std::fs::write(&design, SOURCE).expect("write design");
    std::fs::write(dir.join("pnp_gate.placement.layout.toml"), SIDECAR).expect("write sidecar");
    design
}

/// KiCad's DRC is not what this test measures; a stub keeps the exports
/// fast and independent of the installed `kicad-cli`.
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
    .expect("write kicad stub");
    let mut perms = std::fs::metadata(&path).expect("stat").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&path, perms).expect("chmod");
    path
}

fn run_export(
    design: &Path,
    out: &Path,
    extra: &[&str],
    router: &stub_router::StubRouter,
    kicad: &Path,
) -> std::process::Output {
    stub_router::registry_isolation::synth()
        .envs(router.envs())
        .env("KICAD_CLI", kicad)
        .arg("export-kicad")
        .arg(design)
        .arg("--out")
        .arg(out)
        .args([
            "--allow-incomplete",
            "--force",
            "--router",
            "kicad-routing-tools",
        ])
        .args(extra)
        .output()
        .expect("run synth export-kicad")
}

fn file_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("read {}: {error}", dir.display()))
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

fn assert_other_artifacts_unchanged(without: &Path, with: &Path, names: &[&str]) {
    let mut expected = file_names(without);
    expected.push("pnp.csv".into());
    expected.sort();
    assert_eq!(
        file_names(with),
        expected,
        "--pnp must add only pnp.csv to the output directory"
    );
    for name in names {
        let left = std::fs::read(without.join(name))
            .unwrap_or_else(|error| panic!("{}: {error}", without.join(name).display()));
        let right = std::fs::read(with.join(name))
            .unwrap_or_else(|error| panic!("{}: {error}", with.join(name).display()));
        assert_eq!(left, right, "{name} must not depend on --pnp");
    }
}

#[test]
fn the_pnp_flag_gates_pnp_csv_on_the_full_export() {
    let dir = scratch("full");
    let router = stub_router::install(&dir);
    let kicad = kicad_stub(&dir);
    let design = write_design(&dir);
    let without = dir.join("without");
    let with = dir.join("with");

    let output = run_export(&design, &without, &[], &router, &kicad);
    assert!(
        !without.join("pnp.csv").exists(),
        "without --pnp the full export must not write pnp.csv:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let output = run_export(&design, &with, &["--pnp"], &router, &kicad);
    let csv = std::fs::read_to_string(with.join("pnp.csv")).unwrap_or_else(|error| {
        panic!(
            "with --pnp the full export must write pnp.csv: {error}\n{}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    assert_eq!(csv, EXPECTED_PNP);
    assert_other_artifacts_unchanged(
        &without,
        &with,
        &[
            "bom.csv",
            "pnp_gate.kicad_pro",
            "pnp_gate.kicad_sch",
            "pnp_gate.kicad_sym",
            "pnp_gate.kicad_pcb",
            "pnp_gate.kicad_dru",
        ],
    );

    // A reused output directory must not keep an earlier run's pnp.csv.
    run_export(&design, &with, &[], &router, &kicad);
    assert!(
        !with.join("pnp.csv").exists(),
        "a run without --pnp must remove a stale pnp.csv"
    );
}

#[test]
fn the_pnp_flag_gates_pnp_csv_on_the_pcb_only_export() {
    let dir = scratch("pcb-only");
    let router = stub_router::install(&dir);
    let kicad = kicad_stub(&dir);
    let design = write_design(&dir);
    let without = dir.join("without");
    let with = dir.join("with");

    let output = run_export(&design, &without, &["--pcb-only"], &router, &kicad);
    assert!(
        !without.join("pnp.csv").exists(),
        "without --pnp the PCB-only export must not write pnp.csv:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let output = run_export(&design, &with, &["--pcb-only", "--pnp"], &router, &kicad);
    let csv = std::fs::read_to_string(with.join("pnp.csv")).unwrap_or_else(|error| {
        panic!(
            "with --pnp the PCB-only export must write pnp.csv: {error}\n{}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    assert_eq!(csv, EXPECTED_PNP);
    assert_other_artifacts_unchanged(
        &without,
        &with,
        &[
            "bom.csv",
            "pnp_gate.kicad_pro",
            "pnp_gate.kicad_pcb",
            "pnp_gate.kicad_dru",
        ],
    );
}
