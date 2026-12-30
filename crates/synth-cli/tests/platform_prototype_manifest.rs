// SPDX-License-Identifier: Apache-2.0

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root")
}

fn sha256(path: &Path) -> String {
    let bytes = std::fs::read(path).expect("artifact is readable");
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[test]
fn motherboard_platform_manifest_binds_the_current_unverified_candidate() {
    let root = root();
    let path = root
        .join("qualification/platforms/intel-coffee-lake-i5-9400-rtx-4060/prototype/manifest.toml");
    let text = std::fs::read_to_string(path).expect("prototype manifest");
    let manifest: toml::Value = toml::from_str(&text).expect("valid manifest TOML");
    assert_eq!(
        manifest["schema_version"].as_str(),
        Some("synth.platform-prototype.v1")
    );
    assert_eq!(manifest["class"].as_str(), Some("platform"));
    assert_eq!(manifest["status"].as_str(), Some("unverified-prototype"));
    assert_eq!(manifest["release_matrix"].as_bool(), Some(false));

    let artifacts = &manifest["artifacts"];
    let artifact = |key: &str| -> PathBuf {
        root.join(
            artifacts[key]
                .as_str()
                .unwrap_or_else(|| panic!("manifest artifact {key}")),
        )
    };
    let source = artifact("source");
    let board = artifact("board");
    let parity_path = artifact("parity");
    let drc_path = artifact("drc");
    let schematic_path = artifact("schematic");
    let erc_path = artifact("erc");
    let erc_report_path = artifact("erc_report");
    for required in [
        &source,
        &board,
        &parity_path,
        &drc_path,
        &schematic_path,
        &erc_path,
        &erc_report_path,
    ] {
        assert!(
            required.is_file(),
            "missing prototype artifact: {required:?}"
        );
    }

    let parity: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&parity_path).expect("parity report"))
            .expect("valid parity JSON");
    assert_eq!(parity["pass"].as_bool(), Some(true));
    assert_eq!(parity["synth_component_count"].as_u64(), Some(230));
    assert_eq!(parity["pcb_component_count"].as_u64(), Some(230));
    assert_eq!(
        parity["source_sha256"].as_str(),
        Some(sha256(&source).as_str())
    );
    assert_eq!(
        parity["board_sha256"].as_str(),
        Some(sha256(&board).as_str())
    );
    assert_eq!(
        parity["drc_report_sha256"].as_str(),
        Some(sha256(&drc_path).as_str())
    );

    let erc: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&erc_path).expect("ERC evidence"))
            .expect("valid ERC evidence JSON");
    assert_eq!(
        erc["source_sha256"].as_str(),
        Some(sha256(&source).as_str())
    );
    assert_eq!(
        erc["schematic_sha256"].as_str(),
        Some(sha256(&schematic_path).as_str())
    );
    assert_eq!(
        erc["erc_report_sha256"].as_str(),
        Some(sha256(&erc_report_path).as_str())
    );
}
