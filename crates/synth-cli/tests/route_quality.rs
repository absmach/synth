// SPDX-License-Identifier: Apache-2.0

//! A failed route can have a quality artifact even when there was no
//! candidate to validate. No open-net measurement exists in that case.

use std::path::Path;

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

#[test]
fn unavailable_router_does_not_claim_zero_open_nets() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR")).join("missing-quality-router");
    std::fs::create_dir_all(&tmp).expect("scratch directory");
    let output = registry_isolation::synth()
        .current_dir(root)
        .env("TMPDIR", &tmp)
        .env("SYNTH_FASTROUTE_BIN", tmp.join("missing"))
        .args([
            "route",
            "examples/divider/divider.synth",
            "--router",
            "fastroute",
            // This machine may lack KiCad's footprint libraries.
            "--force",
        ])
        .output()
        .expect("run synth route");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(
        stderr.contains("independent route validation unavailable"),
        "{stderr}"
    );
    assert!(!stderr.contains("open nets 0"), "{stderr}");

    let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run report");
    assert_eq!(report["state"], "router_unavailable");
    assert!(report["validation"].is_null());
    let path = report["artifacts"]["quality_report"]
        .as_str()
        .expect("quality path");
    let quality: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path).expect("quality artifact"))
            .expect("quality JSON");
    assert_eq!(quality["passed"], false);
    assert_eq!(
        quality["unavailable_checks"],
        serde_json::json!(["independent route validation"])
    );
}

/// Guessed pads can sit closer together than the board allows, so a route
/// on them wastes the run. Only a machine without KiCad's footprint
/// libraries can show this.
#[test]
fn route_stops_before_routing_on_guessed_pads_unless_forced() {
    let stock = [
        "/usr/share/kicad/footprints",
        "/usr/local/share/kicad/footprints",
        "/Applications/KiCad/KiCad.app/Contents/SharedSupport/footprints",
    ];
    if stock.iter().any(|dir| std::path::Path::new(dir).is_dir()) {
        return;
    }
    let output = registry_isolation::synth()
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .env_remove("KICAD_FOOTPRINT_DIR")
        .env_remove("KICAD10_FOOTPRINT_DIR")
        .env_remove("KICAD9_FOOTPRINT_DIR")
        .env_remove("SYNTH_USER_FOOTPRINT_DIR")
        .args([
            "route",
            "examples/divider/divider.synth",
            "--router",
            "fastroute",
        ])
        .output()
        .expect("run synth route");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("E-SYNTH-EXPORT-001"), "{stderr}");
    assert!(stderr.contains("r_generic_0805"), "{stderr}");
    assert!(stderr.contains("--force"), "{stderr}");
    assert!(output.stdout.is_empty());
}
