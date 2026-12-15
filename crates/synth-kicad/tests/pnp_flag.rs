// SPDX-License-Identifier: Apache-2.0

//! `pnp.csv` is opt-in on every export writer; the export API takes the same
//! switch the CLI's `--pnp` flag passes.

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

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root")
}

fn board_and_sidecars(dir: &Path) -> (synth_ir::Board, synth_kicad::Sidecars) {
    let registry = synth_registry::load_dir(&workspace_root().join("registry").join("parts"))
        .expect("registry");
    let parsed = synth_parser::parse(SOURCE, "pnp_gate.synth");
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let lowered = synth_ir::lower(&parsed.ast.expect("ast"), &registry, "pnp_gate.synth");
    let board = lowered.board.expect("board");
    let sidecar = dir.join("pnp_gate.placement.layout.toml");
    std::fs::write(&sidecar, SIDECAR).expect("write sidecar");
    let sidecars = synth_kicad::Sidecars {
        schematic: None,
        placement: Some(sidecar),
        copper: None,
    };
    (board, sidecars)
}

fn assert_pnp_written_only_when_requested(
    export: impl Fn(&Path, bool) -> synth_kicad::ExportResult,
) {
    let dir = tempfile::tempdir().expect("tempdir");
    let without = dir.path().join("without");
    let with = dir.path().join("with");

    export(&without, false);
    assert!(
        !without.join("pnp.csv").exists(),
        "an export without pnp must not write pnp.csv"
    );

    export(&with, true);
    let csv = std::fs::read_to_string(with.join("pnp.csv")).expect("pnp.csv with pnp enabled");
    assert_eq!(csv, EXPECTED_PNP);

    // A reused output directory must not keep an earlier run's pnp.csv.
    export(&with, false);
    assert!(
        !with.join("pnp.csv").exists(),
        "an export without pnp must remove a stale pnp.csv"
    );
}

#[test]
fn full_export_writes_pnp_csv_only_when_requested() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (board, sidecars) = board_and_sidecars(dir.path());
    assert_pnp_written_only_when_requested(|out, pnp| {
        synth_kicad::export_with_sidecars(&board, out, &sidecars, pnp).expect("export")
    });

    let placement = synth_kicad::placement_for_export(&board, &sidecars).expect("placement");
    assert_pnp_written_only_when_requested(|out, pnp| {
        synth_kicad::export_with_placement(&board, out, &sidecars, &placement, pnp).expect("export")
    });
    assert_pnp_written_only_when_requested(|out, pnp| {
        synth_kicad::export_with_sidecars_default(&board, out, &sidecars, pnp).expect("export")
    });
}

#[test]
fn pcb_only_export_writes_pnp_csv_only_when_requested() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (board, sidecars) = board_and_sidecars(dir.path());
    assert_pnp_written_only_when_requested(|out, pnp| {
        synth_kicad::export_pcb_only(&board, out, &sidecars, pnp).expect("export")
    });
}

#[test]
fn default_export_omits_pnp_csv() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (board, _) = board_and_sidecars(dir.path());
    synth_kicad::export(&board, dir.path()).expect("export");
    assert!(!dir.path().join("pnp.csv").exists());
}
