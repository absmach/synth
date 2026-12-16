// SPDX-License-Identifier: Apache-2.0

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use synth_registry::{
    EvidenceLevel, LoadWarning, PartId, PartTomlMode, PlatformQuery, PlatformRole, Registry,
    load_dir, load_from_strs, load_tiered, overlay::part_to_toml, search_platform_capabilities,
};

fn parts_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registry/parts")
}

fn scratch_dir(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "synth_platform_{label}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn cm4_socket_and_pcie_pin_map_match_independent_datasheet_rows() {
    // Independent reference rows transcribed from Raspberry Pi CM4 datasheet
    // RP-008168-DS-4, Pinout table (pins 101–124):
    // https://pip-assets.raspberrypi.com/categories/634-raspberry-pi-compute-module-4/documents/RP-008168-DS-4-cm4-datasheet.pdf
    let registry = load_dir(&parts_dir()).unwrap();
    let query = PlatformQuery {
        role: Some(PlatformRole::ComputeModuleSocket),
        family: Some("raspberry_pi_cm4".into()),
        min_lanes: Some(1),
        package: Some("DF40C-100DS-0.4V(51) pair".into()),
        pitch_mm: Some(0.4),
        min_evidence: Some(EvidenceLevel::DatasheetBacked),
    };
    let manifest = search_platform_capabilities(&registry, query, 10);
    assert_eq!(manifest.matches.len(), 1, "{manifest:#?}");
    assert_eq!(
        manifest.status, "partial",
        "missing module keepout stays visible"
    );
    assert_eq!(manifest.matches[0].id, "hirose_df40c_100ds_0v4_51_b");
    assert_eq!(manifest.matches[0].revision, 1);
    assert_eq!(
        manifest.matches[0].evidence_level,
        EvidenceLevel::DatasheetBacked
    );
    assert_eq!(
        manifest.matches[0].manufacturer.as_deref(),
        Some("Hirose Electric")
    );
    assert_eq!(
        manifest.matches[0].mpn.as_deref(),
        Some("DF40C-100DS-0.4V(51)")
    );

    let part = registry.lookup(&manifest.matches[0].id).unwrap();
    assert_eq!(
        part.pins.len(),
        100,
        "socket half must map all 100 package pads"
    );
    let pad_numbers: BTreeMap<_, _> = part
        .pins
        .iter()
        .map(|pin| (pin.name.as_str(), pin.number.0.as_str()))
        .collect();
    for pad in 1..=100 {
        let name = format!("p{pad}");
        let expected = pad.to_string();
        assert_eq!(
            pad_numbers.get(name.as_str()).copied(),
            Some(expected.as_str())
        );
    }

    let signals: BTreeMap<_, _> = part
        .provenance
        .as_ref()
        .unwrap()
        .platform
        .as_ref()
        .unwrap()
        .interfaces[0]
        .signals
        .iter()
        .map(|signal| (signal.signal.as_str(), signal.pin.as_str()))
        .collect();
    let official_module_pin = [
        ("PCIe_CLK_nREQ", 102),
        ("PCIe_nRST", 109),
        ("PCIe_CLK_P", 110),
        ("PCIe_CLK_N", 112),
        ("PCIe_RX_P", 116),
        ("PCIe_RX_N", 118),
        ("PCIe_TX_P", 122),
        ("PCIe_TX_N", 124),
    ];
    for (signal, module_pin) in official_module_pin {
        let package_pin = signals
            .get(signal)
            .unwrap_or_else(|| panic!("missing {signal}"));
        let pad = pad_numbers[*package_pin].parse::<u16>().unwrap();
        assert_eq!(
            100 + pad,
            module_pin,
            "{signal} is mapped to the wrong CM4 pin"
        );
    }
    assert!(
        manifest.matches[0]
            .evidence_gaps
            .iter()
            .any(|gap| gap.contains("keepout"))
    );
}

#[test]
fn incorrect_pitch_and_unavailable_am5_return_explicit_gaps() {
    let registry = load_dir(&parts_dir()).unwrap();
    let wrong_pitch = search_platform_capabilities(
        &registry,
        PlatformQuery {
            role: Some(PlatformRole::ComputeModuleSocket),
            family: Some("raspberry_pi_cm4".into()),
            pitch_mm: Some(0.5),
            ..PlatformQuery::default()
        },
        10,
    );
    assert!(wrong_pitch.matches.is_empty());
    assert_eq!(wrong_pitch.gaps[0].code, "PLATFORM-CAPABILITY-MISSING");
    assert!(
        wrong_pitch.gaps[0]
            .remediation
            .contains("exact orderable part")
    );

    let am5 = search_platform_capabilities(
        &registry,
        PlatformQuery {
            role: Some(PlatformRole::ProcessorSocket),
            family: Some("amd_am5".into()),
            package: Some("AM5".into()),
            min_evidence: Some(EvidenceLevel::DatasheetBacked),
            ..PlatformQuery::default()
        },
        10,
    );
    assert!(am5.matches.is_empty());
    assert_eq!(am5.gaps[0].code, "PLATFORM-CAPABILITY-MISSING");
    assert!(
        am5.gaps[0]
            .message
            .contains("No registry entry explicitly declares")
    );
}

#[test]
fn family_and_lane_constraints_apply_to_the_same_interface() {
    let loaded = load_dir(&parts_dir()).unwrap();
    let mut part = loaded
        .lookup("hirose_df40c_100ds_0v4_51_b")
        .unwrap()
        .clone();
    part.provenance
        .as_mut()
        .unwrap()
        .platform
        .as_mut()
        .unwrap()
        .interfaces
        .push(synth_registry::PlatformInterface {
            name: "unrelated wide bus".into(),
            family: "unrelated_bus".into(),
            lanes: Some(16),
            pins: vec![],
            signals: vec![],
        });
    let mut registry = synth_registry::Registry::new();
    registry.insert(part);
    let query = search_platform_capabilities(
        &registry,
        PlatformQuery {
            family: Some("pcie_gen2".into()),
            min_lanes: Some(16),
            ..PlatformQuery::default()
        },
        10,
    );
    assert!(
        query.matches.is_empty(),
        "family and lane constraints must share one interface"
    );
}

#[test]
fn total_matches_counts_qualified_candidates_before_the_result_limit() {
    let loaded = load_dir(&parts_dir()).unwrap();
    let source = loaded
        .lookup("hirose_df40c_100ds_0v4_51_b")
        .unwrap()
        .clone();
    let mut registry = Registry::new();
    for index in 0..3 {
        let mut part = source.clone();
        part.id = PartId(format!("test_cm4_{index}"));
        if index == 2 {
            let provenance = part.provenance.as_mut().unwrap();
            provenance.reviewed_by = None;
            provenance.reviewed_at = None;
        }
        registry.insert(part);
    }

    let manifest = search_platform_capabilities(
        &registry,
        PlatformQuery {
            family: Some("raspberry_pi_cm4".into()),
            min_evidence: Some(EvidenceLevel::Reviewed),
            ..PlatformQuery::default()
        },
        1,
    );
    assert_eq!(manifest.total_matches, 2);
    assert_eq!(manifest.matches.len(), 1);
}

#[test]
fn loader_rejects_invented_signal_aliases_and_mismatched_contact_counts() {
    let registry = load_dir(&parts_dir()).unwrap();
    let mut part = registry
        .lookup("hirose_df40c_100ds_0v4_51_b")
        .unwrap()
        .clone();
    part.provenance
        .as_mut()
        .unwrap()
        .platform
        .as_mut()
        .unwrap()
        .interfaces[0]
        .signals[0]
        .pin = "p101".into();
    let text = part_to_toml(&part, &[], PartTomlMode::GeneratedOverlay);
    let error = load_from_strs(&[("hirose_df40c_100ds_0v4_51_b.synth.toml", &text)]).unwrap_err();
    assert!(error.to_string().contains("pin not present"), "{error}");

    let mut part = registry
        .lookup("hirose_df40c_100ds_0v4_51_b")
        .unwrap()
        .clone();
    part.provenance
        .as_mut()
        .unwrap()
        .platform
        .as_mut()
        .unwrap()
        .contact_count = Some(99);
    let text = part_to_toml(&part, &[], PartTomlMode::GeneratedOverlay);
    let error = load_from_strs(&[("hirose_df40c_100ds_0v4_51_b.synth.toml", &text)]).unwrap_err();
    assert!(error.to_string().contains("contact count"), "{error}");

    let mut part = registry
        .lookup("hirose_df40c_100ds_0v4_51_b")
        .unwrap()
        .clone();
    part.provenance.as_mut().unwrap().license = Some("invalid/license?".into());
    let text = part_to_toml(&part, &[], PartTomlMode::GeneratedOverlay);
    let error = load_from_strs(&[("hirose_df40c_100ds_0v4_51_b.synth.toml", &text)]).unwrap_err();
    assert!(error.to_string().contains("SPDX-style"), "{error}");
}

#[test]
fn tier_two_override_wins_but_stale_override_warns_and_keeps_shipped_part() {
    let shipped = parts_dir();
    let overlay = scratch_dir("overlay");
    let file = shipped.join("connectors/hirose_df40c_100ds_0v4_51_b.synth.toml");
    let mut contents = std::fs::read_to_string(file).unwrap();
    contents = contents.replace("version = 1", "version = 2").replace(
        "families = [\"raspberry_pi_cm4\"]",
        "families = [\"private_cm4\"]",
    );
    std::fs::write(
        overlay.join("hirose_df40c_100ds_0v4_51_b.synth.toml"),
        &contents,
    )
    .unwrap();
    let resolved = load_tiered(&shipped, &overlay, false).unwrap().registry;
    let private = search_platform_capabilities(
        &resolved,
        PlatformQuery {
            family: Some("private_cm4".into()),
            ..PlatformQuery::default()
        },
        10,
    );
    assert_eq!(private.matches.len(), 1);
    assert_eq!(private.matches[0].id, "hirose_df40c_100ds_0v4_51_b");

    contents = contents.replace("version = 2", "version = 0");
    std::fs::write(
        overlay.join("hirose_df40c_100ds_0v4_51_b.synth.toml"),
        contents,
    )
    .unwrap();
    let stale = load_tiered(&shipped, &overlay, false).unwrap();
    assert!(matches!(
        &stale.warnings[0],
        LoadWarning::StaleOverlay {
            id,
            overlay_revision: 0,
            shipped_revision: 1,
            ..
        } if id == "hirose_df40c_100ds_0v4_51_b"
    ));
    let cm4 = search_platform_capabilities(
        &stale.registry,
        PlatformQuery {
            family: Some("raspberry_pi_cm4".into()),
            ..PlatformQuery::default()
        },
        10,
    );
    assert_eq!(cm4.matches.len(), 2, "shipped records remain available");
    let private = search_platform_capabilities(
        &stale.registry,
        PlatformQuery {
            family: Some("private_cm4".into()),
            ..PlatformQuery::default()
        },
        10,
    );
    assert!(private.matches.is_empty(), "stale overlay must be ignored");
    let error = load_tiered(&shipped, &overlay, true).unwrap_err();
    assert!(error.to_string().contains("older than shipped revision"));

    let stale_memory =
        synth_registry::load_user_overlay(load_dir(&shipped).unwrap(), &overlay, false).unwrap();
    assert_eq!(stale_memory.warnings.len(), 1);
    assert_eq!(
        stale_memory
            .registry
            .lookup("hirose_df40c_100ds_0v4_51_b")
            .unwrap()
            .version,
        1
    );
    assert!(
        synth_registry::load_user_overlay(load_dir(&shipped).unwrap(), &overlay, true).is_err()
    );
    std::fs::remove_dir_all(overlay).unwrap();
}

#[test]
fn result_digest_ignores_unrelated_private_parts_and_changes_on_override() {
    let shipped = parts_dir();
    let query = PlatformQuery {
        family: Some("raspberry_pi_cm4".into()),
        ..PlatformQuery::default()
    };
    let base = load_dir(&shipped).unwrap();
    let base_manifest = search_platform_capabilities(&base, query.clone(), 100);
    let overlay = scratch_dir("digest");
    std::fs::write(
        overlay.join("private_device.synth.toml"),
        "id = \"private_device\"\nkind = \"connector\"\nversion = 1\n[platform]\nroles = [\"off_board_device\"]\nfamilies = [\"private_device\"]\n",
    ).unwrap();
    let with_unrelated = load_tiered(&shipped, &overlay, false).unwrap().registry;
    assert_eq!(
        base_manifest.digest,
        search_platform_capabilities(&with_unrelated, query.clone(), 100).digest,
        "private registry contents outside this result must not leak into the digest",
    );

    let mut override_text =
        std::fs::read_to_string(shipped.join("connectors/hirose_df40c_100ds_0v4_51_b.synth.toml"))
            .unwrap();
    override_text = override_text.replace("version = 1", "version = 2").replace(
        "mpn = \"DF40C-100DS-0.4V(51)\"",
        "mpn = \"PRIVATE-ORDERABLE-1\"",
    );
    std::fs::write(
        overlay.join("hirose_df40c_100ds_0v4_51_b.synth.toml"),
        override_text,
    )
    .unwrap();
    let overridden = load_tiered(&shipped, &overlay, false).unwrap().registry;
    assert_ne!(
        base_manifest.digest,
        search_platform_capabilities(&overridden, query, 100).digest,
        "the digest must bind the visible exact orderable identity",
    );
    std::fs::remove_dir_all(overlay).unwrap();
}
