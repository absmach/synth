// SPDX-License-Identifier: Apache-2.0

//! A registry that cannot be loaded must fail the command that asked for it.
//!
//! `validate --registry /nope` printed `ok: …` and exited 0, and `dump-ir`
//! printed `null`, for a design that fails `E-SYNTH-COMP-001` against the real
//! registry: a typo in `--registry`, a malformed part file, or
//! `--strict-registry` rejecting a shadow silently disabled every semantic
//! check. A load failure is a usage error — the tool could not run its checks.

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// `EXIT_USAGE` in `main.rs`: the command could not do its work.
const EXIT_USAGE: i32 = 2;

/// The registry this checkout ships, named explicitly so the test does not
/// depend on the working directory it happens to run from.
fn checkout_registry() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("registry")
        .join("parts")
}

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

/// A design whose only failure is `E-SYNTH-COMP-001` against a real registry.
const UNKNOWN_PART: &str = "board \"bad\" {\n    \
                            layers 2\n    \
                            component U1: regulator \"does_not_exist\"\n}\n";

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "registry_load_failure_{name}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        Self(dir)
    }

    fn file(&self, name: &str, contents: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, contents).expect("write scratch file");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn output(command: &mut Command) -> Output {
    command.output().expect("run synth")
}

fn assert_usage_failure(output: &Output, command: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(EXIT_USAGE),
        "{command} must exit {EXIT_USAGE} when the registry cannot be loaded, \
         not pass:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        !stdout.contains("ok:"),
        "{command} must not report ok without its checks:\n{stdout}"
    );
}

#[test]
fn the_design_fails_against_the_real_registry() {
    // Control: without this, a run whose registry never loaded would prove
    // nothing.
    let scratch = Scratch::new("control");
    let design = scratch.file("case.synth", UNKNOWN_PART);
    let output = output(
        registry_isolation::synth()
            .args(["validate", "--registry"])
            .arg(checkout_registry())
            .arg(&design),
    );
    assert_eq!(
        output.status.code(),
        Some(1),
        "the design must fail against the real registry:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("E-SYNTH-COMP-001"),
        "the real registry must report the unknown part"
    );
}

#[test]
fn validate_fails_when_the_registry_dir_is_missing() {
    let scratch = Scratch::new("missing");
    let design = scratch.file("case.synth", UNKNOWN_PART);
    let output = output(
        registry_isolation::synth()
            .args(["validate", "--registry", "/nope"])
            .arg(&design),
    );
    assert_usage_failure(&output, "validate --registry /nope");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("/nope"),
        "the error must name the registry it could not load:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn validate_fails_when_synth_registry_names_a_missing_dir() {
    let design = fixture("resistor_shadow.synth");
    let output = output(
        registry_isolation::synth()
            .env("SYNTH_REGISTRY", "/nope")
            .arg("validate")
            .arg(&design),
    );
    assert_usage_failure(&output, "validate with SYNTH_REGISTRY=/nope");
}

#[test]
fn strict_registry_rejecting_a_shadow_fails_validate() {
    // The stale fixture part shadows the shipped `r_generic_0603`: without
    // `--strict-registry` that is a warning, with it a load error.
    let design = fixture("resistor_shadow.synth");
    let output = output(
        registry_isolation::synth()
            .env("SYNTH_USER_REGISTRY_DIR", fixture("stale-user-registry"))
            .args(["validate", "--strict-registry"])
            .arg(&design),
    );
    assert_usage_failure(&output, "validate --strict-registry over a shadow");
}

#[test]
fn dump_ir_fails_when_the_registry_dir_is_missing() {
    let scratch = Scratch::new("dump_ir");
    let design = scratch.file("case.synth", UNKNOWN_PART);
    let output = output(
        registry_isolation::synth()
            .args(["dump-ir", "--registry", "/nope"])
            .arg(&design),
    );
    assert_usage_failure(&output, "dump-ir --registry /nope");
    assert!(
        output.stdout.is_empty(),
        "dump-ir must not print a document that reads as valid empty IR: {:?}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn a_malformed_part_file_fails_validate_and_dump_ir() {
    // A missing directory is a typo; a file that does not parse is the other
    // shape of the same load failure. Both must fail closed.
    let scratch = Scratch::new("malformed");
    let registry = scratch.0.join("parts");
    std::fs::create_dir_all(&registry).expect("registry dir");
    std::fs::write(
        registry.join("broken.synth.toml"),
        "this is not toml = [[[\n",
    )
    .expect("write broken part");
    let design = fixture("resistor_shadow.synth");

    for command in ["validate", "dump-ir"] {
        let output = output(
            registry_isolation::synth()
                .args([command, "--registry"])
                .arg(&registry)
                .arg(&design),
        );
        assert_usage_failure(&output, command);
    }
}

#[test]
fn export_kicad_fails_when_the_registry_dir_is_missing() {
    // `export-kicad` already failed closed before this fix; the shared loader
    // must keep it that way through the same path as every other command.
    let scratch = Scratch::new("export");
    let design = fixture("resistor_shadow.synth");
    let output = output(
        registry_isolation::synth()
            .args(["export-kicad", "--out"])
            .arg(scratch.0.join("out"))
            .args(["--registry", "/nope"])
            .arg(&design),
    );
    assert_usage_failure(&output, "export-kicad --registry /nope");
}

#[test]
fn a_successful_load_is_unchanged() {
    let design = fixture("resistor_shadow.synth");
    let output = output(
        registry_isolation::synth()
            .args(["validate", "--registry"])
            .arg(checkout_registry())
            .arg(&design),
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "a registry that loads must still validate clean:\n{stderr}"
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("E-SYNTH-CONNECT-006"),
        "a registry that loads must still run its checks"
    );
}
