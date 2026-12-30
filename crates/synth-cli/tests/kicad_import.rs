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

/// BUG-023. The import must write a rule its own validator accepts: a class
/// whose via is under what the process plates is raised to the nearest pair
/// it does plate, the report names the raise, and a class already buildable
/// is untouched. That includes KiCad's stock via, 0.889 mm over a 0.635 mm
/// drill: its 0.127 mm ring is over JLCPCB's 0.125 mm.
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
    // KiCad's stock class: 0.889 mm over a 0.635 mm drill is a 0.127 mm ring,
    // over the 0.125 mm of the smallest via JLCPCB builds without a
    // surcharge. It is left as the designer had it.
    assert!(source.contains("via_diameter 0.889mm"), "{source}");
    // A 0.100 mm drill is under the 0.200 mm floor. 0.450 mm over the new
    // drill is the 0.125 mm ring exactly, so only the drill moves.
    assert!(
        source.contains("via_diameter 0.45mm\n    via_drill 0.2mm"),
        "{source}"
    );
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
                && item["detail"].as_str().unwrap_or_default().contains("0.2")
        })
        .map(|item| item["name"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(snapped, ["PWR"], "{report}");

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

/// A board imported with no manufacturer named keeps its own limits, the ones
/// in its `.kicad_pro`: they are written into the source, reported, and are
/// what validation and a re-export hold the board to, where they are looser
/// than the default profile's (the via and its ring) and where they are
/// stricter (the clearance, the gap to the edge).
#[test]
fn a_board_with_design_rules_keeps_its_own_limits() {
    let root = repo();
    let out = scratch("own_limits");
    let imported = registry_isolation::synth()
        .args(["import", "kicad"])
        .arg(root.join("fixtures/kicad-import/own_limits.kicad_pcb"))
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
    let source_path = out.join("own_limits.synth");
    let source = std::fs::read_to_string(&source_path).expect("the import wrote source");
    assert!(!source.contains("manufacturer"), "{source}");
    let limits = source
        .split("  limits {\n")
        .nth(1)
        .and_then(|rest| rest.split("  }").next())
        .unwrap_or_else(|| panic!("no limits in {source}"));
    // Each limit as the project states it. A rule that is zero is not
    // written.
    assert_eq!(
        limits,
        "    min_trace_width 0.1mm\n    min_clearance 0.125mm\n    min_via_diameter 0.4mm\n    min_drill 0.2mm\n    min_annular_ring 0.1mm\n    min_pth_annular_ring 0.1mm\n    min_hole_clearance 0.25mm\n    min_edge_clearance 0.5mm\n"
    );
    // The class's 0.4 mm via over 0.2 mm is within the board's own limits,
    // so it is left as the designer had it.
    assert!(
        source.contains("via_diameter 0.4mm\n    via_drill 0.2mm"),
        "{source}"
    );

    let report: serde_json::Value = serde_json::from_slice(&imported.stdout).expect("JSON report");
    let written: Vec<(&str, f64)> = report["limits"]
        .as_array()
        .expect("the report lists the limits")
        .iter()
        .map(|limit| {
            (
                limit["name"].as_str().unwrap(),
                limit["mm"].as_f64().unwrap(),
            )
        })
        .collect();
    assert_eq!(written.len(), 8, "{written:?}");
    assert!(written.contains(&("min_via_diameter", 0.4)), "{written:?}");
    assert!(written.contains(&("min_drill", 0.2)), "{written:?}");
    let details: Vec<&str> = report["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["what"] == "limits")
        .filter_map(|item| item["detail"].as_str())
        .collect();
    assert!(
        details
            .iter()
            .any(|d| d.contains("min_hole_to_hole 0.250 mm") && !d.contains("min_connection")),
        "{details:?}"
    );
    assert!(
        !details.iter().any(|d| d.contains("process floor")),
        "{details:?}"
    );
    // The board's copper is within its limits: nothing to settle.
    assert!(report.get("limit_mismatches").is_none(), "{report}");
    assert!(!source.contains("W-SYNTH-KICAD-110"), "{source}");

    let validated = registry_isolation::synth()
        .arg("validate")
        .arg(&source_path)
        .output()
        .expect("the CLI runs");
    let said = String::from_utf8_lossy(&validated.stdout);
    assert!(validated.status.success(), "{said}");
    assert!(
        said.contains("limits: checked against the design's own limits"),
        "{said}"
    );
    assert!(!said.contains("E-SYNTH-PROCESS-003"), "{said}");

    let json = registry_isolation::synth()
        .arg("validate")
        .arg(&source_path)
        .args(["--format", "json"])
        .output()
        .expect("the CLI runs");
    let json: serde_json::Value = serde_json::from_slice(&json.stdout).expect("JSON");
    assert_eq!(json["limits"]["from"]["source"], "design_limits", "{json}");
    assert_eq!(
        json["limits"]["profile"], "design limits over jlc-standard",
        "{json}"
    );

    let _ = std::fs::remove_dir_all(&out);
}

/// A board whose own copper breaks a limit its project states: two of its
/// vias are drilled 0.2 mm under a 0.3 mm hole limit, and one track is
/// 0.1 mm under a 0.15 mm width limit. The import does not choose. The
/// limits are written as stated, each broken one is reported with what the
/// board uses and how many items break it, and the source shows the line for
/// each of the owner's two choices. Both choices then validate.
#[test]
#[allow(clippy::too_many_lines)] // one import, followed through both of the owner's choices
fn a_limit_the_boards_own_copper_breaks_is_flagged_and_left_to_the_owner() {
    let root = repo();
    let out = scratch("limit_mismatch");
    let imported = registry_isolation::synth()
        .args(["import", "kicad"])
        .arg(root.join("fixtures/kicad-import/limit_mismatch.kicad_pcb"))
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
    let source_path = out.join("limit_mismatch.synth");
    let source = std::fs::read_to_string(&source_path).expect("the import wrote source");

    // Stated limits, unchanged, each broken one with both choices beside it.
    let drill = "    min_drill 0.3mm\n    // W-SYNTH-KICAD-110: 2 via(s) on the board are below this limit, the smallest 0.2mm.\n    // Either change the line above to:  min_drill 0.2mm\n    // or keep it and add, after this block:  override \"drill_out_of_range\" \"min_drill 0.2mm\" \"<why the board is right>\"\n";
    assert!(source.contains(drill), "{source}");
    let track = "    min_trace_width 0.15mm\n    // W-SYNTH-KICAD-110: 1 track(s) on the board are below this limit, the smallest 0.1mm.\n    // Either change the line above to:  min_trace_width 0.1mm\n    // or keep it and add, after this block:  override \"track_width\" \"min_trace_width 0.1mm\" \"<why the board is right>\"\n";
    assert!(source.contains(track), "{source}");
    // Limits the copper keeps carry no comment, and the import wrote no
    // override of its own.
    assert!(
        source.contains("    min_via_diameter 0.4mm\n    min_drill"),
        "{source}"
    );
    assert_eq!(source.matches("W-SYNTH-KICAD-110").count(), 2, "{source}");
    assert!(
        !source
            .lines()
            .any(|line| line.trim_start().starts_with("override")),
        "{source}"
    );
    // The class the board's vias bear out is left as the designer had it.
    assert!(
        source.contains("via_diameter 0.4mm\n    via_drill 0.2mm"),
        "{source}"
    );

    let report: serde_json::Value = serde_json::from_slice(&imported.stdout).expect("JSON report");
    let mismatches = report["limit_mismatches"]
        .as_array()
        .expect("the report lists the mismatches");
    let listed: Vec<(&str, &str, f64, f64, u64, &str)> = mismatches
        .iter()
        .map(|m| {
            (
                m["limit"].as_str().unwrap(),
                m["kicad_rule"].as_str().unwrap(),
                m["stated_mm"].as_f64().unwrap(),
                m["found_mm"].as_f64().unwrap(),
                m["items"].as_u64().unwrap(),
                m["finding"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            (
                "min_trace_width",
                "min_track_width",
                0.15,
                0.1,
                1,
                "track_width"
            ),
            (
                "min_drill",
                "min_through_hole_diameter",
                0.3,
                0.2,
                2,
                "drill_out_of_range"
            ),
        ]
    );
    let stated: Vec<(&str, f64)> = report["limits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|limit| {
            (
                limit["name"].as_str().unwrap(),
                limit["mm"].as_f64().unwrap(),
            )
        })
        .collect();
    assert!(stated.contains(&("min_drill", 0.3)), "{stated:?}");
    let warned: Vec<&str> = report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == "W-SYNTH-KICAD-110")
        .filter_map(|d| d["title"].as_str())
        .collect();
    assert_eq!(warned.len(), 2, "{report}");
    assert!(
        warned.iter().any(|w| w.contains("`min_drill`")
            && w.contains("0.300 mm")
            && w.contains("2 via(s)")
            && w.contains("0.200 mm")
            && w.contains("min_drill 0.2mm")
            && w.contains("override \"drill_out_of_range\"")),
        "{warned:?}"
    );

    let validate = |text: &str| {
        std::fs::write(&source_path, text).unwrap();
        let run = registry_isolation::synth()
            .arg("validate")
            .arg(&source_path)
            .output()
            .expect("the CLI runs");
        (
            run.status.success(),
            String::from_utf8_lossy(&run.stdout).into_owned(),
        )
    };
    // As imported the question is open, and validation says so: the class
    // asks for a hole the stated limit does not allow.
    let (ok, said) = validate(&source);
    assert!(!ok && said.contains("E-SYNTH-PROCESS-003"), "{said}");

    // Choice one: the limit becomes what the board uses.
    let changed = source
        .replace("    min_drill 0.3mm\n", "    min_drill 0.2mm\n")
        .replace(
            "    min_trace_width 0.15mm\n",
            "    min_trace_width 0.1mm\n",
        );
    let (ok, said) = validate(&changed);
    assert!(ok, "{said}");
    assert!(!said.contains("OVERRIDE"), "{said}");

    // Choice two: the limit stays, the owner accepts the copper that is
    // there, and what is drawn from here on keeps to the limit.
    let kept = source
        .replace(
            "  }\n\n  netclass",
            "  }\n  override \"drill_out_of_range\" \"min_drill 0.2mm\" \"built and tested with 0.2 mm vias\"\n  override \"track_width\" \"min_trace_width 0.1mm\" \"the neck under U1 was built at 0.1 mm\"\n\n  netclass",
        )
        .replace(
            "via_diameter 0.4mm\n    via_drill 0.2mm",
            "via_diameter 0.5mm\n    via_drill 0.3mm",
        );
    assert!(kept.contains("override \"drill_out_of_range\""), "{source}");
    let (ok, said) = validate(&kept);
    assert!(ok, "{said}");
    assert_eq!(said.matches("I-SYNTH-OVERRIDE-003").count(), 2, "{said}");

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

    // The board's own limits come across. A clearance of 0 asks for nothing.
    let minimum = source
        .split("  limits {")
        .nth(1)
        .and_then(|rest| rest.split('}').next())
        .unwrap_or_else(|| panic!("no limits in {source}"));
    assert!(minimum.contains("min_trace_width 0.15mm"), "{minimum}");
    assert!(minimum.contains("min_drill 0.3mm"), "{minimum}");
    assert!(!minimum.contains("clearance"), "{minimum}");
    assert!(!source.contains("  minimum {"), "{source}");

    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let details: Vec<&str> = report["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["detail"].as_str())
        .collect();
    // A class of this board asks for a smaller via than its limit allows,
    // and no via on the board is that small: the limit stands as stated and
    // the class is raised to it.
    assert!(minimum.contains("min_via_diameter 0.7mm"), "{minimum}");
    assert!(class.contains("via_diameter 0.7mm"), "{class}");
    assert!(
        details
            .iter()
            .any(|detail| detail.contains("written as 0.700 mm")),
        "{details:?}"
    );
    assert!(
        details.iter().any(|detail| detail.contains("`VBAT*`")),
        "a pattern that names no net is reported: {details:?}"
    );
    let _ = std::fs::remove_dir_all(&out);
}
