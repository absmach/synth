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
