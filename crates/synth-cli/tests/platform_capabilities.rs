// SPDX-License-Identifier: Apache-2.0

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

#[test]
fn registry_capabilities_cli_emits_match_and_actionable_gap_manifests() {
    let mut command = registry_isolation::synth();
    command.current_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    let output = command
        .args([
            "registry",
            "capabilities",
            "--role",
            "compute_module_socket",
            "--family",
            "raspberry_pi_cm4",
            "--lanes",
            "1",
            "--pitch-mm",
            "0.4",
            "--min-evidence",
            "datasheet_backed",
            "--limit",
            "10",
        ])
        .output()
        .expect("spawn registry capability query");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let manifest: serde_json::Value = serde_json::from_str(&stdout).expect("manifest json");
    assert_eq!(manifest["schema_version"], "synth.platform-capabilities.v1");
    assert_eq!(
        manifest["matches"].as_array().unwrap().len(),
        1,
        "{manifest}"
    );
    assert_eq!(manifest["matches"][0]["mpn"], "DF40C-100DS-0.4V(51)");
    assert!(manifest["digest"].as_str().unwrap().starts_with("sha256:"));

    let mut command = registry_isolation::synth();
    command.current_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    let output = command
        .args([
            "registry",
            "capabilities",
            "--role",
            "processor_socket",
            "--family",
            "amd_am5",
            "--package",
            "AM5",
            "--min-evidence",
            "datasheet_backed",
        ])
        .output()
        .expect("spawn missing capability query");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let manifest: serde_json::Value = serde_json::from_str(&stdout).expect("gap json");
    assert_eq!(manifest["status"], "gap");
    assert_eq!(manifest["gaps"][0]["code"], "PLATFORM-CAPABILITY-MISSING");
    assert!(
        !manifest["gaps"][0]["remediation"]
            .as_str()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn registry_capabilities_cli_rejects_zero_lanes_and_nonpositive_pitch() {
    for args in [
        ["registry", "capabilities", "--lanes", "0"],
        ["registry", "capabilities", "--pitch-mm", "0"],
        ["registry", "capabilities", "--pitch-mm", "NaN"],
    ] {
        let output = registry_isolation::synth()
            .args(args)
            .output()
            .expect("spawn invalid registry capability query");
        assert!(!output.status.success(), "{args:?} unexpectedly succeeded");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("must be"), "{args:?}: {stderr}");
    }
}
