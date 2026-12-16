// SPDX-License-Identifier: Apache-2.0

//! `synth brief`, `synth facts` and `synth build-board` on a real example:
//! the pack states the design's parts and bindings, and a layout file that
//! does not fit the design is refused before anything is built.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/env_logger/env_logger.synth")
}

fn scratch(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("synth_pack_{label}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");
    dir
}

#[test]
fn a_placement_that_does_not_fit_the_design_is_refused_and_nothing_is_built() {
    let dir = scratch("refused");
    let placement = dir.join("placement.toml");
    std::fs::write(
        &placement,
        "version = 1\noutline_mm = [[0, 0], [40, 0], [40, 30], [0, 30]]\n\n\
         [[part]]\nref = \"U2\"\nx_mm = 10\ny_mm = 10\nrotation_deg = 45\nside = \"top\"\n\n\
         [[part]]\nref = \"Q7\"\nx_mm = 20\ny_mm = 10\nrotation_deg = 0\nside = \"top\"\n",
    )
    .expect("write");
    let out = dir.join("board.kicad_pcb");
    let output = registry_isolation::synth()
        .arg("build-board")
        .arg(example())
        .arg("--placement")
        .arg(&placement)
        .arg("--out")
        .arg(&out)
        .output()
        .expect("run synth");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(report["built"], false);
    let messages: Vec<&str> = report["errors"]
        .as_array()
        .expect("errors")
        .iter()
        .filter_map(|e| e["message"].as_str())
        .collect();
    assert!(
        messages.contains(&"Q7 is not a part of this design"),
        "{messages:?}"
    );
    assert!(messages.contains(&"J1 is not placed"), "{messages:?}");
    assert!(
        messages
            .iter()
            .any(|m| m.starts_with("rotation_deg 45 is not")),
        "{messages:?}"
    );
    assert!(!out.exists(), "nothing may be written for a refused layout");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_pack_binds_each_decoupling_cap_with_the_limit_the_check_uses() {
    let output = registry_isolation::synth()
        .arg("facts")
        .arg(example())
        .arg("part")
        .arg("C4")
        .output()
        .expect("run synth");
    assert!(output.status.success(), "{output:?}");
    let part: serde_json::Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(part["ref"], "C4");
    let support = part["support"].as_array().expect("support");
    assert_eq!(support.len(), 1, "{support:?}");
    assert_eq!(support[0]["anchor"], "U2");
    assert_eq!(support[0]["role"], "DecouplingCap");
    assert_eq!(support[0]["max_distance_mm"], 3.0);

    let output = registry_isolation::synth()
        .arg("facts")
        .arg(example())
        .arg("rule")
        .arg("E-SYNTH-DRC-031")
        .output()
        .expect("run synth");
    let rule: serde_json::Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(rule["level"], "must");
    assert!(
        rule["page"].as_str().unwrap_or("").contains("board edge"),
        "{rule}"
    );
}

#[test]
fn the_pack_documents_missing_channel_stackup_without_reusing_connector_code() {
    let rule = |code: &str| {
        let output = registry_isolation::synth()
            .arg("facts")
            .arg(example())
            .arg("rule")
            .arg(code)
            .output()
            .expect("run synth");
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice::<serde_json::Value>(&output.stdout).expect("json")
    };

    let stackup = rule("E-SYNTH-DRC-033");
    assert_eq!(stackup["level"], "must");
    assert!(
        stackup["page"]
            .as_str()
            .unwrap_or("")
            .contains("declared fabrication stackup"),
        "{stackup}"
    );

    let connector = rule("E-SYNTH-DRC-024");
    assert!(
        connector["page"]
            .as_str()
            .unwrap_or("")
            .contains("connector mating plane"),
        "existing connector diagnostic remains intact: {connector}"
    );
}

#[test]
fn the_pack_lists_every_part_and_net_and_its_schemas() {
    let dir = scratch("brief");
    let output = registry_isolation::synth()
        .arg("brief")
        .arg(example())
        .arg("--out")
        .arg(&dir)
        .output()
        .expect("run synth");
    // Exit 1 only says some footprint library was not found on this
    // machine; the pack is written either way.
    assert!(matches!(output.status.code(), Some(0 | 1)), "{output:?}");
    let parts: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("parts.json")).expect("parts"))
            .expect("json");
    assert_eq!(parts["parts"].as_array().map(Vec::len), Some(20));
    let j1 = parts["parts"]
        .as_array()
        .and_then(|p| p.iter().find(|p| p["ref"] == "J1"))
        .expect("J1");
    assert_eq!(j1["edge"]["must_be_on_edge"], true);
    let nets: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("nets.json")).expect("nets"))
            .expect("json");
    assert_eq!(nets["nets"].as_array().map(Vec::len), Some(11));
    for schema in ["placement.toml", "copper.toml", "parts", "nets"] {
        assert!(
            dir.join(format!("schema/{schema}.schema.json")).exists(),
            "{schema}"
        );
    }
    let layout = std::fs::read_to_string(dir.join("LAYOUT.md")).expect("LAYOUT.md");
    assert!(layout.contains("synth build-board"), "{layout}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn build_board_draws_every_part_exactly_where_the_placement_puts_it() {
    // The placer would seat J1 on an edge and pull support parts in; a
    // model's placement is the finished one, judged as it is, not legalised.
    let refs = [
        "J1", "R_CC1", "R_CC2", "U1", "C1", "C2", "C3", "C7", "U2", "J2", "C4", "C8", "R1",
        "R_BOOT0", "SW1", "C5", "C6", "U3", "R2", "R3",
    ];
    let dir = scratch("exact");
    let placement = dir.join("placement.toml");
    let mut text = String::from("version = 1\noutline_mm = [[0, 0], [70, 0], [70, 60], [0, 60]]\n");
    let mut asked = Vec::new();
    for (i, r) in (0_u32..).zip(refs) {
        let (x, y) = (8.0 + 13.0 * f64::from(i % 5), 8.0 + 13.0 * f64::from(i / 5));
        let rotation = 90 * (i % 4);
        writeln!(
            text,
            "\n[[part]]\nref = \"{r}\"\nx_mm = {x}\ny_mm = {y}\nrotation_deg = {rotation}\nside = \"top\""
        )
        .expect("write");
        asked.push((r, x, y, rotation));
    }
    std::fs::write(&placement, text).expect("write");
    let out = dir.join("board.kicad_pcb");
    let output = registry_isolation::synth()
        .arg("build-board")
        .arg(example())
        .arg("--placement")
        .arg(&placement)
        .arg("--out")
        .arg(&out)
        .output()
        .expect("run synth");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let board = std::fs::read_to_string(&out).expect("board");
    for (r, x, y, rotation) in asked {
        let block = board
            .split("\n\t(footprint")
            .find(|b| {
                let words: Vec<&str> = b.split_whitespace().collect();
                words.windows(3).any(|w| {
                    w[0] == "(property" && w[1] == "\"Reference\"" && w[2] == format!("\"{r}\"")
                })
            })
            .unwrap_or_else(|| panic!("{r} is not on the board"));
        let at = block
            .lines()
            .find_map(|l| l.strip_prefix("\t\t(at "))
            .expect("at")
            .trim_end_matches(')');
        let v: Vec<f64> = at.split(' ').map(|n| n.parse().expect("number")).collect();
        let angle = v.get(2).copied().unwrap_or(0.0).rem_euclid(360.0);
        assert!(
            (v[0] - x).abs() < 1e-3
                && (v[1] - y).abs() < 1e-3
                && (angle - f64::from(rotation)).abs() < 1e-3,
            "{r}: asked ({x}, {y}) at {rotation}°, drawn at {at}"
        );
    }
}

#[cfg(unix)]
#[test]
fn build_board_fails_when_zone_refill_fails_instead_of_reporting_built() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("zone_fail");
    let placement = dir.join("placement.toml");
    std::fs::write(
        &placement,
        "version = 1\noutline_mm = [[0, 0], [30, 0], [30, 20], [0, 20]]\n\n\
         [[part]]\nref = \"R1\"\nx_mm = 8\ny_mm = 10\nrotation_deg = 0\nside = \"top\"\n\n\
         [[part]]\nref = \"LED1\"\nx_mm = 20\ny_mm = 10\nrotation_deg = 0\nside = \"top\"\n",
    )
    .expect("write");
    let copper = dir.join("copper.toml");
    std::fs::write(
        &copper,
        "version = 1\n\n[[zone]]\nnet = \"GND\"\nlayer = \"B.Cu\"\n\
         outline_mm = [[1, 1], [29, 1], [29, 19], [1, 19]]\n",
    )
    .expect("write");
    // A kicad-cli that cannot refill zones.
    let failing = dir.join("kicad-cli-failing");
    std::fs::write(&failing, "#!/bin/sh\nexit 1\n").expect("write stub");
    std::fs::set_permissions(&failing, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let out = dir.join("board.kicad_pcb");
    let led = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/led/led.synth");
    let output = registry_isolation::synth()
        .arg("build-board")
        .arg(&led)
        .arg("--placement")
        .arg(&placement)
        .arg("--copper")
        .arg(&copper)
        .arg("--out")
        .arg(&out)
        .env("KICAD_CLI", &failing)
        .output()
        .expect("run synth");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(report["built"], false, "{report:#}");
    assert_eq!(report["board_written"], true, "{report:#}");
    assert_eq!(report["zones_filled"], false, "{report:#}");
    assert!(out.exists(), "the board file is still written");
}
