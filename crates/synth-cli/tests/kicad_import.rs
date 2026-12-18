// SPDX-License-Identifier: Apache-2.0

//! `synth import kicad` and the MCP tool `synth_import_project` are two
//! surfaces over one import. They must report the same thing: same parts,
//! same counts, same files.

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

use std::path::{Path, PathBuf};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("synth_cli_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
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
        source.contains("outline 30mm x 20mm"),
        "the imported board outline must survive in the Synth source: {source}"
    );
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
}

#[test]
fn the_cli_and_the_mcp_tool_report_the_same_import() {
    let root = repo();
    let board = root.join("fixtures/kicad-import/led.kicad_pcb");
    let registry = root.join("registry/parts");
    let cli_out = scratch("import_cli");
    let mcp_out = scratch("import_mcp");

    let output = registry_isolation::synth()
        .args(["import", "kicad"])
        .arg(&board)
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
            "out_dir": mcp_out.to_str().unwrap(),
            "registry_path": registry.to_str().unwrap(),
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
