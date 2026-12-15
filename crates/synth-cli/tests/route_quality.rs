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
