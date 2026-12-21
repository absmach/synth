// SPDX-License-Identifier: Apache-2.0

//! `synth import kicad` and the MCP tool `synth_import_project` are two
//! surfaces over one import. They must report the same thing: same parts,
//! same counts, same files.

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("synth_cli_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn assert_pinned_fixture_hashes(fixture: &Path) {
    let manifest = std::fs::read_to_string(fixture.join("SOURCE.SHA256SUMS"))
        .expect("the pinned fixture has a source hash manifest");
    let mut hashed = 0;
    for line in manifest.lines() {
        let (expected, path) = line.split_once("  ").expect("each source hash has a path");
        let bytes = std::fs::read(fixture.join(path)).expect("the pinned source file exists");
        let mut actual = String::with_capacity(64);
        for byte in Sha256::digest(bytes) {
            write!(&mut actual, "{byte:02x}").expect("writing to a string cannot fail");
        }
        assert_eq!(actual, expected, "pinned source changed: {path}");
        hashed += 1;
    }
    assert!(hashed >= 20, "the complete KiCad source set is hashed");
}

fn assert_import_validation(root: &Path, source_path: &Path, user_registry: &Path) {
    let validation = registry_isolation::synth()
        .env("SYNTH_USER_REGISTRY_DIR", user_registry)
        .args(["validate"])
        .arg(source_path)
        .args(["--format", "json", "--jobs", "1"])
        .arg("--registry")
        .arg(root.join("registry/parts"))
        .output()
        .expect("Synth validates the imported board");
    assert!(
        validation.status.success(),
        "stderr: {}\nstdout: {}",
        String::from_utf8_lossy(&validation.stderr),
        String::from_utf8_lossy(&validation.stdout)
    );
    let validation: serde_json::Value =
        serde_json::from_slice(&validation.stdout).expect("the validation report is JSON");
    let diagnostics = validation["diagnostics"]
        .as_array()
        .expect("diagnostics are reported");
    assert!(
        diagnostics
            .iter()
            .all(|diagnostic| diagnostic["severity"] != "error"),
        "the imported graph must compile, even while it remains unverified: {validation}"
    );
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic["severity"] == "warning"),
        "unverified parts and missing power evidence must remain visible: {validation}"
    );

    let lowered = registry_isolation::synth()
        .args(["dump-ir"])
        .arg(source_path)
        .arg("--registry")
        .arg(root.join("registry/parts"))
        .arg("--user-registry")
        .arg(user_registry)
        .args(["--jobs", "1", "--quiet"])
        .output()
        .expect("dump-ir lowers the imported board with its explicit Tier-2 registry");
    assert!(
        lowered.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&lowered.stderr)
    );
    let lowered: serde_json::Value =
        serde_json::from_slice(&lowered.stdout).expect("dump-ir writes the canonical IR");
    assert_eq!(lowered["components"].as_array().unwrap().len(), 127);
    assert_eq!(
        lowered["nets"].as_array().unwrap().len(),
        204,
        "only physically connected nets appear in IR"
    );
    assert_eq!(lowered["no_connects"].as_array().unwrap().len(), 131);
}

#[test]
fn the_pinned_intel_processor_mainboard_imports_without_verified_parts() {
    let root = repo();
    let fixture = root.join("qualification/fixtures/m8sbc-486");
    let board = fixture.join("source/homebrew_486.kicad_pcb");
    let schematic = fixture.join("source/homebrew_486.kicad_sch");
    assert_pinned_fixture_hashes(&fixture);

    let out = scratch("m8sbc_import");
    let user_registry = scratch("m8sbc_registry");
    let output = registry_isolation::synth()
        .args(["import", "kicad"])
        .arg(&board)
        .arg("--sch")
        .arg(&schematic)
        .arg("--out")
        .arg(&out)
        .arg("--registry")
        .arg(root.join("registry/parts"))
        .arg("--user-registry")
        .arg(&user_registry)
        .arg("--json")
        .output()
        .expect("the CLI imports the external board");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("the import report is JSON");
    assert_eq!(report["layers"], 4, "{report}");
    assert_eq!(report["nets"], 335, "{report}");
    let parts = report["parts"].as_array().expect("parts are an array");
    assert_eq!(parts.len(), 127, "{report}");
    assert!(
        parts.iter().all(|part| part["matched_by"] == "generated"),
        "the upstream source has no MPN/LCSC data, so no part may be claimed as verified: {report}"
    );
    for (refdes, value) in [
        ("U1", "486Socket"),
        ("U2", "XC2S100TQ144"),
        ("U22", "ATmega128L-8A"),
    ] {
        assert!(
            parts
                .iter()
                .any(|part| part["refdes"] == refdes && part["value"] == value),
            "the Intel CPU socket, FPGA chipset, and configuration MCU must remain distinct: {report}"
        );
    }

    let source_path = out.join("homebrew_486.synth");
    let source = std::fs::read_to_string(&source_path).expect("the import wrote Synth source");
    assert!(source.contains("value \"486Socket\""), "{source}");
    assert!(source.contains("value \"XC2S100TQ144\""), "{source}");
    assert!(source.contains("value \"ATmega128L-8A\""), "{source}");
    assert_eq!(
        std::fs::read_to_string(out.join("homebrew_486.copper.toml"))
            .expect("the import wrote its copper sidecar")
            .matches("kind = \"track\"")
            .count(),
        10_279,
        "the sidecar preserves the source board copper, not a Synth route"
    );

    assert_import_validation(&root, &source_path, &user_registry);

    let _ = std::fs::remove_dir_all(&out);
    let _ = std::fs::remove_dir_all(&user_registry);
}

fn file_names(value: &serde_json::Value) -> Vec<String> {
    value["files_written"]
        .as_array()
        .expect("files_written is an array")
        .iter()
        .map(|path| {
            Path::new(path.as_str().expect("a path"))
                .file_name()
                .expect("a file name")
                .to_string_lossy()
                .to_string()
        })
        .collect()
}

#[test]
fn the_cli_and_the_mcp_tool_agree_when_a_schematic_is_given() {
    let root = repo();
    let board = root.join("fixtures/kicad-import/grouped.kicad_pcb");
    let schematic = root.join("fixtures/kicad-import/grouped.kicad_sch");
    let registry = root.join("registry/parts");
    let cli_out = scratch("grouped_cli");
    let mcp_out = scratch("grouped_mcp");
    let mcp_user_registry = scratch("grouped_mcp_registry");

    let output = registry_isolation::synth()
        .args(["import", "kicad"])
        .arg(&board)
        .arg("--sch")
        .arg(&schematic)
        .arg("--out")
        .arg(&cli_out)
        .arg("--registry")
        .arg(&registry)
        .arg("--json")
        .output()
        .expect("the CLI runs");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cli: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("the CLI prints JSON");

    let mcp = synth_mcp::tools::call_tool(
        "synth_import_project",
        &serde_json::json!({
            "board_path": board.to_str().unwrap(),
            "sch_path": schematic.to_str().unwrap(),
            "out_dir": mcp_out.to_str().unwrap(),
            "registry_path": registry.to_str().unwrap(),
            "user_registry": mcp_user_registry.to_str().unwrap(),
        }),
        None,
    )
    .expect("the MCP tool imports");

    for key in ["status", "parts", "sheets", "skipped", "no_groups_reason"] {
        assert_eq!(cli[key], mcp[key], "`{key}` differs between the surfaces");
    }
    let source = std::fs::read_to_string(cli_out.join("grouped.synth")).unwrap();
    assert!(source.contains("group \"POWER\""), "{source}");
    assert!(
        source.contains("no_connect R1.p2"),
        "the schematic's intentional no-connect must survive in the Synth source: {source}"
    );
    let placement = std::fs::read_to_string(cli_out.join("grouped.placement.layout.toml"))
        .expect("the import writes a placement sidecar");
    assert_eq!(placement.matches("[[outline]]").count(), 4, "{placement}");
    assert!(placement.contains("x = 30.0"), "{placement}");
    assert!(placement.contains("y = 20.0"), "{placement}");

    let mcp_source = std::fs::read_to_string(mcp_out.join("grouped.synth")).unwrap();
    assert_eq!(
        source, mcp_source,
        "CLI and MCP must preserve the same design facts"
    );
    let mcp_placement =
        std::fs::read_to_string(mcp_out.join("grouped.placement.layout.toml")).unwrap();
    assert_eq!(
        placement, mcp_placement,
        "CLI and MCP placement sidecars differ"
    );

    let _ = std::fs::remove_dir_all(&cli_out);
    let _ = std::fs::remove_dir_all(&mcp_out);
    let _ = std::fs::remove_dir_all(&mcp_user_registry);
}

#[test]
fn an_unknown_value_does_not_inherit_registry_pins_from_a_shared_footprint() {
    let root = repo();
    let original = std::fs::read_to_string(root.join("fixtures/kicad-import/grouped.kicad_pcb"))
        .expect("the grouped fixture exists");
    let input_dir = scratch("foreign_value_input");
    std::fs::create_dir_all(&input_dir).unwrap();
    let stem = format!("foreign_value_{}", std::process::id());
    let input = input_dir.join(format!("{stem}.kicad_pcb"));
    std::fs::write(&input, original.replace("r_generic_0603", "XC2S100TQ144")).unwrap();
    let out = scratch("foreign_value_import");
    let user_registry = scratch("foreign_value_registry");

    let output = registry_isolation::synth()
        .args(["import", "kicad"])
        .arg(&input)
        .arg("--out")
        .arg(&out)
        .arg("--registry")
        .arg(root.join("registry/parts"))
        .arg("--user-registry")
        .arg(&user_registry)
        .arg("--json")
        .output()
        .expect("the CLI runs");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("the CLI prints JSON");
    let parts = report["parts"].as_array().expect("parts are an array");
    assert_eq!(parts.len(), 2, "{report}");
    assert!(
        parts.iter().all(|part| part["matched_by"] == "generated"),
        "a shared resistor footprint cannot establish that XC2S100TQ144 is a resistor: {report}"
    );
    assert!(
        parts.iter().all(|part| part["part"] != "r_generic_0603"),
        "unknown identity must not inherit the registry's pin mapping: {report}"
    );
    let source = std::fs::read_to_string(out.join(format!("{stem}.synth")))
        .expect("the import wrote Synth source");
    assert!(source.contains("value \"XC2S100TQ144\""), "{source}");
    assert!(
        user_registry.exists(),
        "generated parts stay in the requested registry"
    );

    let _ = std::fs::remove_dir_all(&input_dir);
    let _ = std::fs::remove_dir_all(&out);
    let _ = std::fs::remove_dir_all(&user_registry);
}

#[test]
fn an_unresolved_explicit_part_number_does_not_fall_back_to_registry_value() {
    let root = repo();
    let original = std::fs::read_to_string(root.join("fixtures/kicad-import/grouped.kicad_pcb"))
        .expect("the grouped fixture exists");
    let input_dir = scratch("unresolved_identity_input");
    std::fs::create_dir_all(&input_dir).unwrap();
    let stem = format!("unresolved_identity_{}", std::process::id());
    let input = input_dir.join(format!("{stem}.kicad_pcb"));
    let original = original.replacen(
        "(pad \"1\" smd roundrect",
        "(property \"LCSC\" \"C000000\" (at 0 0 0) (layer \"F.Fab\") (effects (font (size 1 1))))\n\t\t(pad \"1\" smd roundrect",
        1,
    );
    std::fs::write(&input, original).unwrap();
    let out = scratch("unresolved_identity_import");
    let user_registry = scratch("unresolved_identity_registry");
    let output = registry_isolation::synth()
        .args(["import", "kicad"])
        .arg(&input)
        .arg("--out")
        .arg(&out)
        .arg("--registry")
        .arg(root.join("registry/parts"))
        .arg("--user-registry")
        .arg(&user_registry)
        .arg("--json")
        .output()
        .expect("the CLI runs");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("the CLI prints JSON");
    let resistor = report["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["refdes"] == "R1")
        .expect("R1 is imported");
    assert_eq!(resistor["matched_by"], "generated", "{report}");
    assert_ne!(resistor["part"], "r_generic_0603", "{report}");

    let _ = std::fs::remove_dir_all(&input_dir);
    let _ = std::fs::remove_dir_all(&out);
    let _ = std::fs::remove_dir_all(&user_registry);
}

#[test]
fn an_obsolete_substitute_with_a_different_package_does_not_move_imported_pads() {
    let root = repo();
    let original = std::fs::read_to_string(
        root.join("qualification/class-a/i2c-sensor-node/kicad/i2c_sensor_node.kicad_pcb"),
    )
    .expect("the BME680 KiCad fixture exists");
    let current = "Package_LGA:Bosch_LGA-8_3x3mm_P0.8mm_ClockwisePinNumbering";
    let obsolete = "Package_LGA:Bosch_LGA-8_2.5x2.5mm_P0.65mm_ClockwisePinNumbering";
    assert_eq!(original.matches(current).count(), 1);

    let input_dir = scratch("obsolete_package_input");
    std::fs::create_dir_all(&input_dir).unwrap();
    let input = input_dir.join("obsolete_package.kicad_pcb");
    std::fs::write(&input, original.replace(current, obsolete)).unwrap();
    let out = scratch("obsolete_package_import");
    let user_registry = scratch("obsolete_package_registry");
    let output = registry_isolation::synth()
        .args(["import", "kicad"])
        .arg(&input)
        .arg("--out")
        .arg(&out)
        .arg("--registry")
        .arg(root.join("registry/parts"))
        .arg("--user-registry")
        .arg(&user_registry)
        .arg("--json")
        .output()
        .expect("the CLI runs");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("the CLI prints JSON");
    let sensor = report["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["refdes"] == "U3")
        .expect("the BME680 is imported");
    assert_eq!(sensor["matched_by"], "lcsc");
    assert_eq!(sensor["part"], "bme680_env");
    assert_eq!(sensor["footprint"], obsolete);

    let _ = std::fs::remove_dir_all(&input_dir);
    let _ = std::fs::remove_dir_all(&out);
    let _ = std::fs::remove_dir_all(&user_registry);
}

#[test]
fn ambiguous_cm4_connector_pin_maps_are_left_unverified() {
    let root = repo();
    let board = root.join("qualification/class-d/cm4-carrier/kicad/cm4_carrier.kicad_pcb");
    let out = scratch("cm4_ambiguous_identity_import");
    let user_registry = scratch("cm4_ambiguous_identity_registry");
    let output = registry_isolation::synth()
        .args(["import", "kicad"])
        .arg(&board)
        .arg("--out")
        .arg(&out)
        .arg("--registry")
        .arg(root.join("registry/parts"))
        .arg("--user-registry")
        .arg(&user_registry)
        .arg("--json")
        .output()
        .expect("the CLI runs");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("the CLI prints JSON");
    for refdes in ["J_CM4A", "J_CM4B"] {
        let part = report["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|part| part["refdes"] == refdes)
            .unwrap_or_else(|| panic!("{refdes} is imported: {report}"));
        assert_eq!(
            part["matched_by"], "generated",
            "ambiguous connector pin semantics must remain unverified: {part}"
        );
    }

    let _ = std::fs::remove_dir_all(&out);
    let _ = std::fs::remove_dir_all(&user_registry);
}

#[test]
fn schematic_identity_matches_a_registry_part_when_board_value_is_generic() {
    let root = repo();
    let input_dir = scratch("schematic_identity_input");
    std::fs::create_dir_all(&input_dir).unwrap();
    let board = std::fs::read_to_string(root.join("fixtures/kicad-import/grouped.kicad_pcb"))
        .expect("the grouped fixture exists");
    let schematic = std::fs::read_to_string(root.join("fixtures/kicad-import/grouped.kicad_sch"))
        .expect("the grouped schematic exists");
    let board_value = "property \"Value\" \"r_generic_0603\"";
    assert_eq!(board.matches(board_value).count(), 2);
    std::fs::write(
        input_dir.join("grouped.kicad_pcb"),
        board.replacen(board_value, "property \"Value\" \"10\"", 1),
    )
    .unwrap();
    let schematic = schematic
        .replace("\"RC0603FR-071KL\"", "\"CRCW060310R0JNEAHP\"")
        .replace("\"C843814\"", "\"C844519\"")
        .replace("\"1k\"", "\"10\"");
    std::fs::write(input_dir.join("grouped.kicad_sch"), schematic).unwrap();
    std::fs::copy(
        root.join("fixtures/kicad-import/grouped_power.kicad_sch"),
        input_dir.join("grouped_power.kicad_sch"),
    )
    .unwrap();

    let out = scratch("schematic_identity_import");
    let user_registry = scratch("schematic_identity_registry");
    let output = registry_isolation::synth()
        .args(["import", "kicad"])
        .arg(input_dir.join("grouped.kicad_pcb"))
        .arg("--sch")
        .arg(input_dir.join("grouped.kicad_sch"))
        .arg("--out")
        .arg(&out)
        .arg("--registry")
        .arg(root.join("registry/parts"))
        .arg("--user-registry")
        .arg(&user_registry)
        .arg("--json")
        .output()
        .expect("the CLI runs");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("the CLI prints JSON");
    let r1 = report["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["refdes"] == "R1")
        .expect("R1 is imported");
    assert_eq!(r1["part"], "r_pulse_10r_0603");
    assert_eq!(r1["matched_by"], "lcsc");
    assert_eq!(r1["value"], "10");

    let _ = std::fs::remove_dir_all(&input_dir);
    let _ = std::fs::remove_dir_all(&out);
    let _ = std::fs::remove_dir_all(&user_registry);
}

#[test]
fn the_cli_and_the_mcp_tool_report_the_same_import() {
    let root = repo();
    let board = root.join("fixtures/kicad-import/led.kicad_pcb");
    let registry = root.join("registry/parts");
    let cli_out = scratch("import_cli");
    let mcp_out = scratch("import_mcp");
    let cli_user_registry = scratch("import_cli_user_registry");
    let mcp_user_registry = scratch("import_mcp_user_registry");

    let output = registry_isolation::synth()
        .args(["import", "kicad"])
        .arg(&board)
        .arg("--out")
        .arg(&cli_out)
        .arg("--registry")
        .arg(&registry)
        .arg("--user-registry")
        .arg(&cli_user_registry)
        .arg("--json")
        .output()
        .expect("the CLI runs");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cli: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("the CLI prints JSON");

    let mcp = synth_mcp::tools::call_tool(
        "synth_import_project",
        &serde_json::json!({
            "board_path": board.to_str().unwrap(),
            "out_dir": mcp_out.to_str().unwrap(),
            "registry_path": registry.to_str().unwrap(),
            "user_registry": mcp_user_registry.to_str().unwrap(),
        }),
        None,
    )
    .expect("the MCP tool imports");

    for key in [
        "status",
        "parts_matched",
        "parts_generated",
        "parts",
        "skipped",
        "layers",
        "nets",
        "board_name",
    ] {
        assert_eq!(cli[key], mcp[key], "`{key}` differs between the surfaces");
    }
    assert_eq!(file_names(&cli), file_names(&mcp));
    // The source, the placement sidecar, the report, and the copper sidecar
    // (the LED board carries a track).
    let mut written = file_names(&cli);
    written.sort();
    assert_eq!(
        written,
        [
            "imported_resistor_smd_r_0805_2012metric.synth.toml",
            "led.copper.toml",
            "led.import-report.json",
            "led.placement.layout.toml",
            "led.synth",
        ],
        "{cli}"
    );
    assert!(
        std::fs::read_to_string(cli_out.join("led.synth")).is_ok(),
        "the CLI wrote the source"
    );
    assert!(
        std::fs::read_to_string(mcp_out.join("led.synth")).is_ok(),
        "the MCP tool wrote the source"
    );
    assert!(
        std::fs::read_to_string(cli_out.join("led.placement.layout.toml")).is_ok(),
        "the CLI wrote the placement sidecar"
    );

    let _ = std::fs::remove_dir_all(&cli_out);
    let _ = std::fs::remove_dir_all(&mcp_out);
    let _ = std::fs::remove_dir_all(&cli_user_registry);
    let _ = std::fs::remove_dir_all(&mcp_user_registry);
}

/// BUG-023. A stock KiCad net class carries KiCad's default via, 0.889 mm
/// over a 0.635 mm drill — a 0.127 mm annular ring, 3 µm under the
/// `jlc-standard` floor an imported board is judged against. The import must
/// write a rule its own validator accepts: the class is raised to the
/// nearest pair the process plates, the report names the raise, and a class
/// already at the floor is untouched.
#[test]
fn a_stock_netclass_below_the_process_floor_validates_after_import() {
    let root = repo();
    let board = root.join("fixtures/kicad-import/netclass_floor.kicad_pcb");
    let out = scratch("netclass_floor");

    let imported = registry_isolation::synth()
        .args(["import", "kicad"])
        .arg(&board)
        .arg("--out")
        .arg(&out)
        .arg("--registry")
        .arg(root.join("registry/parts"))
        .arg("--json")
        .output()
        .expect("the CLI runs");
    assert!(
        imported.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&imported.stderr)
    );

    let source =
        std::fs::read_to_string(out.join("netclass_floor.synth")).expect("the import wrote source");
    // 0.635 mm drill + 2 × 0.130 mm ring; 0.889 mm would leave 0.127 mm.
    assert!(source.contains("via_diameter 0.895mm"), "{source}");
    // A 0.100 mm drill is under the 0.200 mm floor, and 0.450 mm over the new
    // drill leaves 0.125 mm, so both move: 0.200 + 2 × 0.130 mm.
    assert!(source.contains("via_diameter 0.46mm"), "{source}");
    assert!(source.contains("via_drill 0.2mm"), "{source}");
    // Already manufacturable: left alone.
    assert!(
        source.contains("via_diameter 0.6mm\n    via_drill 0.3mm"),
        "{source}"
    );

    let report: serde_json::Value = serde_json::from_slice(&imported.stdout).expect("JSON report");
    let snapped: Vec<&str> = report["skipped"]
        .as_array()
        .expect("skipped is an array")
        .iter()
        .filter(|item| {
            item["what"] == "netclass"
                && item["detail"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("0.895")
        })
        .map(|item| item["name"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(snapped, ["Default"], "{report}");

    let validated = registry_isolation::synth()
        .arg("validate")
        .arg(out.join("netclass_floor.synth"))
        .output()
        .expect("the CLI runs");
    assert!(
        validated.status.success(),
        "validate rejected the imported source: {}",
        String::from_utf8_lossy(&validated.stderr)
    );

    let _ = std::fs::remove_dir_all(&out);
}

/// A supply that fills an inner layer has to be declared, or the export pours
/// ground there and every pin of the supply needs a track.
#[test]
fn a_supply_plane_and_a_class_given_by_pattern_reach_the_source() {
    let root = repo();
    let out = scratch("import_planes");
    let output = registry_isolation::synth()
        .args(["import", "kicad"])
        .arg(root.join("fixtures/kicad-import/planes.kicad_pcb"))
        .arg("--sch")
        .arg(root.join("fixtures/kicad-import/planes.kicad_sch"))
        .arg("--out")
        .arg(&out)
        .arg("--registry")
        .arg(root.join("registry/parts"))
        .arg("--json")
        .output()
        .expect("the CLI runs");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let source = std::fs::read_to_string(out.join("planes.synth")).unwrap();
    // The supply gets a class of its own, with the widths of the class that
    // the pattern `+*` gave it.
    let class = source
        .split("netclass \"+3V3 plane\" {")
        .nth(1)
        .and_then(|rest| rest.split('}').next())
        .unwrap_or_else(|| panic!("no plane class in {source}"));
    assert!(class.contains("trace_width 0.5mm"), "{class}");
    assert!(class.contains("plane \"In2.Cu\"\n"), "{class}");
    assert!(
        class.contains("layers \"F.Cu\", \"In2.Cu\", \"B.Cu\""),
        "{class}"
    );
    // The board's own power symbol, from a library not called `power`, makes
    // the net a supply.
    assert!(
        source.contains("power \"+3V3\" 3.3v class \"+3V3 plane\""),
        "{source}"
    );
    // Ground fills one inner layer and neither face, which the export would
    // flood if the source did not say so.
    let ground = source
        .split("netclass \"GND plane\" {")
        .nth(1)
        .and_then(|rest| rest.split('}').next())
        .unwrap_or_else(|| panic!("no ground class in {source}"));
    assert!(ground.contains("plane \"In1.Cu\"\n"), "{ground}");
    assert!(!ground.contains("layers"), "{ground}");

    // The board's own limits come across where they are stricter than the
    // process. A clearance of 0 asks for nothing.
    let minimum = source
        .split("  minimum {")
        .nth(1)
        .and_then(|rest| rest.split('}').next())
        .unwrap_or_else(|| panic!("no minimum in {source}"));
    assert!(minimum.contains("trace_width 0.15mm"), "{minimum}");
    assert!(minimum.contains("via_drill 0.3mm"), "{minimum}");
    assert!(!minimum.contains("clearance"), "{minimum}");

    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let details: Vec<&str> = report["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["detail"].as_str())
        .collect();
    // A class of this board uses a smaller via than its minimum allows.
    assert!(minimum.contains("via_diameter 0.6mm"), "{minimum}");
    assert!(
        details
            .iter()
            .any(|detail| detail.contains("written as 0.600 mm")),
        "{details:?}"
    );
    assert!(
        details.iter().any(|detail| detail.contains("`VBAT*`")),
        "a pattern that names no net is reported: {details:?}"
    );
    let _ = std::fs::remove_dir_all(&out);
}
