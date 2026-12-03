// SPDX-License-Identifier: Apache-2.0

//! A contributor's registries must not reach the `synth` a test spawns.
//!
//! A stale part in `$XDG_DATA_HOME/synth/registry/parts` (or
//! `$SYNTH_USER_REGISTRY_DIR`) shadows the repo's reviewed part of the same id,
//! and an exported `SYNTH_REGISTRY` replaces the checkout's whole registry.
//! The board then lowers from different data and the test fails on that
//! contributor's machine only. The harness points the child at the checkout
//! alone; these tests prove the Tier-2, XDG and Tier-1 shapes of the override,
//! that the pre-existing diagnostic names the shadowing file, and that no test
//! file spawns `synth` around the harness.

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

use std::path::{Path, PathBuf};
use std::process::Command;

/// The deliberate width of the stale fixture part, not the repo part's own.
const STALE_WIDTH_MM: f64 = 9.0;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

/// A scratch directory under `target/` that is removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("registry_isolation_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `dump-ir` of the shadow board, as `command` was configured.
fn dump_ir(mut command: Command) -> std::process::Output {
    command
        .args(["dump-ir"])
        .arg(fixture("resistor_shadow.synth"))
        .output()
        .expect("run synth dump-ir")
}

/// Run `dump-ir` with `inherited` set in the child's environment, on top of the
/// harness isolation (as every spawn site gets it), and return the resistor
/// width the child resolved.
fn isolated_width(label: &str, inherited: impl FnOnce(&mut Command)) -> f64 {
    let mut command = registry_isolation::synth();
    inherited(&mut command);
    // Isolation is applied last, as it would be over a shell export.
    command.envs(registry_isolation::envs());

    let output = dump_ir(command);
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

/// A Tier-2 directory holding only the stale resistor, laid out as the XDG
/// data home the loader reads.
fn stale_xdg(scratch: &Scratch) -> PathBuf {
    let parts = scratch.0.join("synth").join("registry").join("parts");
    std::fs::create_dir_all(&parts).expect("xdg parts dir");
    std::fs::copy(
        fixture("stale-user-registry/r_generic_0603.synth.toml"),
        parts.join("r_generic_0603.synth.toml"),
    )
    .expect("copy stale part");
    scratch.0.clone()
}

#[test]
fn a_spawned_synth_ignores_an_inherited_user_registry() {
    // What a contributor's shell already exports: a stale 9.0 mm override of
    // the repo resistor.
    let width = isolated_width("user-registry", |command| {
        command.env("SYNTH_USER_REGISTRY_DIR", fixture("stale-user-registry"));
    });
    assert_ne!(
        width, STALE_WIDTH_MM,
        "the empty override must keep the stale part out"
    );
}

#[test]
fn a_spawned_synth_ignores_an_inherited_tier1_registry() {
    // A contributor pointing `SYNTH_REGISTRY` at another checkout replaces the
    // whole shipped registry; the harness must restore the checkout's own.
    let width = isolated_width("tier1", |command| {
        command.env("SYNTH_REGISTRY", fixture("stale-user-registry"));
    });
    assert_ne!(
        width, STALE_WIDTH_MM,
        "an empty SYNTH_REGISTRY must let the checkout registry win"
    );
}

#[test]
fn a_spawned_synth_ignores_a_stale_xdg_registry() {
    // The reported shape: no explicit override, just a part installed under
    // `$XDG_DATA_HOME/synth/registry/parts`.
    let scratch = Scratch::new("xdg");
    let xdg = stale_xdg(&scratch);

    // Control: without the harness the XDG part must win. Otherwise the
    // isolated run below proves nothing about the XDG path.
    let mut bare = registry_isolation::synth();
    bare.env("XDG_DATA_HOME", &xdg)
        // The contributor's own export must not mask the XDG path either.
        .env_remove("SYNTH_USER_REGISTRY_DIR");
    let control = dump_ir(bare);
    assert!(
        String::from_utf8_lossy(&control.stderr).contains("W-SYNTH-REG-001"),
        "control: the stale XDG part was not picked up, so the isolated run proves nothing"
    );

    let width = isolated_width("xdg", |command| {
        command.env("XDG_DATA_HOME", &xdg);
    });
    assert_ne!(
        width, STALE_WIDTH_MM,
        "the empty override must keep the stale part out"
    );
}

#[test]
fn the_shadow_warning_names_the_user_file() {
    // Without the isolation the user part wins, and the diagnostic must say
    // which file did it.
    let mut command = registry_isolation::synth();
    command.env("SYNTH_USER_REGISTRY_DIR", fixture("stale-user-registry"));
    let output = dump_ir(command);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "dump-ir failed:\n{stderr}");
    assert!(stderr.contains("W-SYNTH-REG-001"), "{stderr}");
    assert!(
        stderr.contains("stale-user-registry") && stderr.contains("r_generic_0603.synth.toml"),
        "the warning must name the shadowing file:\n{stderr}"
    );
}

/// Every `.rs` file under `dir`, recursively.
fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read tests dir") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn every_test_that_spawns_synth_isolates_the_registry() {
    // Only the support module may name the binary; everything else must get a
    // command from `registry_isolation::synth()`.
    let needle = ["CARGO_BIN_EXE", "_synth"].concat();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests");
    let support = root.join("support").join("registry_isolation.rs");
    let mut files = Vec::new();
    rust_files(&root, &mut files);

    let offenders: Vec<_> = files
        .iter()
        .filter(|path| **path != support)
        .filter(|path| {
            std::fs::read_to_string(path)
                .expect("read test file")
                .contains(&needle)
        })
        .map(|path| path.strip_prefix(&root).unwrap().display().to_string())
        .collect();
    assert!(
        offenders.is_empty(),
        "spawn synth through registry_isolation::synth(), not the binary directly: {offenders:?}"
    );
}
