// SPDX-License-Identifier: Apache-2.0

//! A contributor's Tier-2 registry must not reach the `synth` a test spawns.
//!
//! A stale part in `$XDG_DATA_HOME/synth/registry/parts` (or
//! `$SYNTH_USER_REGISTRY_DIR`) shadows the repo's reviewed part of the same id.
//! The board then lowers from different data and the test fails on that
//! contributor's machine only. The harness points the child at an empty Tier-2
//! directory instead; these tests prove both the inherited and the XDG shape of
//! the override, and that the pre-existing diagnostic names the shadowing file.

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

use std::path::PathBuf;
use std::process::Command;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

/// Run `dump-ir` with `inherited` set in the child's environment, then apply
/// the harness isolation on top (as every spawn site does), and return the
/// resistor width the child resolved.
fn isolated_width(label: &str, inherited: impl FnOnce(&mut Command)) -> f64 {
    let mut command = Command::new(env!("CARGO_BIN_EXE_synth"));
    command
        .args(["dump-ir"])
        .arg(fixture("resistor_shadow.synth"));
    inherited(&mut command);

    let output = command
        .envs(registry_isolation::envs())
        .output()
        .expect("run synth dump-ir");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "{label}: dump-ir failed:\n{stderr}"
    );
    assert!(
        !stderr.contains("W-SYNTH-REG-001"),
        "{label}: the spawned synth loaded the inherited user registry:\n{stderr}"
    );

    let ir: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("dump-ir writes JSON");
    ir["components"][0]["part"]["footprint_dimensions"]["width_mm"]
        .as_f64()
        .unwrap_or_else(|| panic!("{label}: the resistor part carries width_mm: {ir:#}"))
}

#[test]
fn a_spawned_synth_ignores_an_inherited_user_registry() {
    // What a contributor's shell already exports: a stale 9.0 mm override of
    // the 2.96 mm repo resistor.
    let width = isolated_width("user-registry", |command| {
        command.env("SYNTH_USER_REGISTRY_DIR", fixture("stale-user-registry"));
    });
    assert_eq!(
        width, 2.96,
        "the empty override must keep the stale part out"
    );
}

#[test]
fn a_spawned_synth_ignores_a_stale_xdg_registry() {
    // The reported shape: no explicit override, just a part installed under
    // `$XDG_DATA_HOME/synth/registry/parts`.
    let xdg = std::env::temp_dir().join(format!(
        "synth_registry_isolation_xdg_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&xdg);
    let parts = xdg.join("synth").join("registry").join("parts");
    std::fs::create_dir_all(&parts).expect("xdg parts dir");
    std::fs::copy(
        fixture("stale-user-registry/r_generic_0603.synth.toml"),
        parts.join("r_generic_0603.synth.toml"),
    )
    .expect("copy stale part");

    let width = isolated_width("xdg", |command| {
        command.env("XDG_DATA_HOME", &xdg);
    });
    assert_eq!(
        width, 2.96,
        "the empty override must keep the stale part out"
    );
}

#[test]
fn the_shadow_warning_names_the_user_file() {
    // Without the harness override the user part wins, and the diagnostic must
    // say which file did it.
    let output = Command::new(env!("CARGO_BIN_EXE_synth"))
        .args(["dump-ir"])
        .arg(fixture("resistor_shadow.synth"))
        .env("SYNTH_USER_REGISTRY_DIR", fixture("stale-user-registry"))
        .output()
        .expect("run synth dump-ir");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "dump-ir failed:\n{stderr}");
    assert!(stderr.contains("W-SYNTH-REG-001"), "{stderr}");
    assert!(
        stderr.contains("stale-user-registry") && stderr.contains("r_generic_0603.synth.toml"),
        "the warning must name the shadowing file:\n{stderr}"
    );
}
