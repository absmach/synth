// SPDX-License-Identifier: Apache-2.0

//! `synth electrical-report` end to end: the JSON schema, the exit codes,
//! and simulation evidence from a Rust stub ngspice replaying a real log.

use std::path::{Path, PathBuf};

#[path = "../../synth-sim/tests/support/stub_build.rs"]
mod stub_build;

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root")
}

fn divider() -> PathBuf {
    workspace_root().join("examples/divider/divider.synth")
}

fn stub_ngspice() -> PathBuf {
    let support = Path::new(env!("CARGO_MANIFEST_DIR")).join("../synth-sim/tests");
    let built = stub_build::build_stub(&support.join("support/stub_ngspice.rs"));
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("electrical_report_stub_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("stub dir");
    let mut path = dir.join("ok");
    if let Some(extension) = built.extension() {
        path.set_extension(extension);
    }
    // Tests run in parallel and share the link: another may have made it.
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&built, &path);
    #[cfg(not(unix))]
    let linked = std::fs::copy(&built, &path).map(|_| ());
    if let Err(error) = linked {
        assert_eq!(
            error.kind(),
            std::io::ErrorKind::AlreadyExists,
            "link stub: {error}"
        );
    }
    std::fs::write(
        dir.join("fixtures.path"),
        support.join("fixtures").display().to_string(),
    )
    .expect("write fixtures.path");
    path
}

fn report(args: &[&str], design: &Path) -> (Option<i32>, serde_json::Value) {
    let output = registry_isolation::synth()
        .arg("electrical-report")
        .arg("--json")
        .args(args)
        .arg(design)
        .env("NGSPICE", stub_ngspice())
        .output()
        .expect("run synth electrical-report");
    let json = serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
        panic!(
            "stdout is not JSON ({e}): {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (output.status.code(), json)
}

#[test]
fn a_testbench_not_run_leaves_the_report_incomplete() {
    let (code, json) = report(&[], &divider());
    assert_eq!(json["format"], "synth-electrical-report/1");
    assert_eq!(json["state"], "incomplete");
    assert_eq!(code, Some(3));
    let source = std::fs::read(divider()).unwrap();
    assert_eq!(
        json["design"]["source_sha256"],
        synth_electrical::sha256(&source)
    );
    assert_eq!(json["design"]["testbench"]["path"], "divider.sim.toml");
    let not_run = json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "simulation:not-run")
        .expect("a check for the testbench");
    assert_eq!(not_run["state"], "unknown");
    assert_eq!(not_run["evidence"], "simulation");
    // 12 V across 20 kohm: 1.8 mW in each 10 kohm resistor.
    let r1 = json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["title"] == "Resistor power" && c["subject"]["component"] == "R1")
        .expect("the divider is computed");
    assert!(
        (r1["value"].as_f64().unwrap() - 0.0036).abs() < 1e-9,
        "{r1}"
    );
    assert_eq!(json["coverage"].as_array().unwrap().len(), 4);
}

#[test]
fn a_simulated_measure_is_simulation_evidence_bound_to_the_testbench_hash() {
    let (_, json) = report(&["--simulate"], &divider());
    let vmid = json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["title"] == "Simulated vmid")
        .unwrap_or_else(|| panic!("no simulated measure: {json:#}"));
    assert_eq!(vmid["state"], "pass");
    assert_eq!(vmid["evidence"], "simulation");
    assert_eq!(vmid["category"], "simulation");
    assert_eq!(vmid["value"], 6.0);
    let bench = std::fs::read(divider().with_extension("sim.toml")).unwrap();
    assert_eq!(
        vmid["source"]["model"]["sha256"],
        synth_electrical::sha256(&bench)
    );
}

#[test]
fn a_design_that_does_not_compile_is_not_compiled_and_still_json() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("electrical_report_broken_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let design = dir.join("broken.synth");
    std::fs::write(
        &design,
        "board \"broken\" { component U1: ic \"no_such_part\" }\n",
    )
    .unwrap();
    let (code, json) = report(&[], &design);
    assert_eq!(json["state"], "not_compiled");
    assert_eq!(json["checks"].as_array().unwrap().len(), 0);
    assert!(!json["diagnostics"].as_array().unwrap().is_empty());
    assert_eq!(code, Some(1));
}

#[test]
fn the_erc_sidecar_is_bound_into_the_evidence_hash() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("electrical_report_erc_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let design = dir.join("divider.synth");
    std::fs::copy(divider(), &design).unwrap();
    let (_, plain) = report(&[], &design);
    assert!(plain["design"].get("erc_config").is_none());
    std::fs::write(dir.join("divider.synth.erc.toml"), "# defaults\n").unwrap();
    let (_, with_sidecar) = report(&[], &design);
    assert_eq!(
        with_sidecar["design"]["erc_config"]["path"],
        "divider.synth.erc.toml"
    );
    assert_ne!(
        with_sidecar["design"]["evidence_sha256"],
        plain["design"]["evidence_sha256"]
    );
}
