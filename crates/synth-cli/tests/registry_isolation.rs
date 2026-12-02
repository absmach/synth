// SPDX-License-Identifier: Apache-2.0

//! A contributor's Tier-2 registry must not reach the `synth` a test spawns.
//!
//! A stale part in `$XDG_DATA_HOME/synth/registry/parts` (or
//! `$SYNTH_USER_REGISTRY_DIR`) shadows the repo's reviewed part of the same id.
//! The board then lowers from different data and the test fails on that
//! contributor's machine only. The harness points the child at an empty Tier-2
//! directory instead; this test proves that override wins over an environment
//! the test already holds.

#![cfg(unix)]

mod stub_router;

use std::path::PathBuf;
use std::process::Command;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

#[test]
fn a_spawned_synth_ignores_an_inherited_user_registry() {
    let dir = std::env::temp_dir().join(format!("synth_registry_isolation_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let router = stub_router::install(&dir);

    // What a contributor's shell already exports: a stale 9.0 mm override of
    // the 2.96 mm repo resistor. The harness must neutralise it.
    let inherited = fixture("stale-user-registry");
    let output = Command::new(env!("CARGO_BIN_EXE_synth"))
        .args(["dump-ir"])
        .arg(fixture("resistor_shadow.synth"))
        .env("SYNTH_USER_REGISTRY_DIR", &inherited)
        .envs(router.envs())
        .output()
        .expect("run synth dump-ir");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "dump-ir failed:\n{stderr}");
    assert!(
        !stderr.contains("W-SYNTH-REG-001"),
        "the spawned synth loaded the inherited user registry:\n{stderr}"
    );

    let ir: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("dump-ir writes JSON");
    let width = ir["components"][0]["part"]["footprint_dimensions"]["width_mm"]
        .as_f64()
        .expect("the resistor part carries footprint_dimensions.width_mm");
    assert_eq!(
        width, 2.96,
        "the repo part must win over the stale user-tier part"
    );
}
