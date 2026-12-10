// SPDX-License-Identifier: Apache-2.0

//! `synth assembly` reads the placement file Synth writes beside a board and
//! finds it agrees with that board on every part, the one on the bottom
//! included; and it finds a placement file that puts a part on the wrong
//! side. (Without KiCad's libraries the exporter writes stand-in footprints,
//! so the polarity marks are tested on real footprint text in `synth-drc`.)

#![cfg(unix)]

mod stub_router;

use std::path::Path;

const SOURCE: &str = r#"board "assy" {
    layers 2
    outline 40mm x 30mm
    component U1: mcu "stm32f103c8"
    component R1: resistor "r_generic_0603" { value "1k" }
    component D1: led "led_red_0603"
    connect U1.pa0 -> R1.p1
    connect R1.p2 -> D1.anode
    connect D1.cathode -> U1.vss as "GND"
}"#;

const SIDECAR: &str = include_str!("fixtures/assembly.placement.layout.toml");

fn assembly(dir: &Path, placement: &Path) -> serde_json::Value {
    let output = stub_router::registry_isolation::synth()
        .arg("assembly")
        .arg(dir.join("out/assy.kicad_pcb"))
        .arg("--placement")
        .arg(placement)
        .output()
        .expect("run synth assembly");
    serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stderr)))
}

fn placement_findings(report: &serde_json::Value) -> Vec<String> {
    report["findings"]
        .as_array()
        .expect("findings")
        .iter()
        .filter(|finding| finding["code"] != "E-SYNTH-ASSY-001")
        .map(|finding| finding["message"].as_str().unwrap_or_default().to_string())
        .collect()
}

#[test]
fn the_placement_file_synth_writes_agrees_with_its_board() {
    let dir = std::env::temp_dir().join(format!("synth_assembly_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let router = stub_router::install(&dir);
    let source = dir.join("assy.synth");
    std::fs::write(&source, SOURCE).expect("source");
    std::fs::write(dir.join("assy.placement.layout.toml"), SIDECAR).expect("sidecar");
    stub_router::registry_isolation::synth()
        .arg("export-kicad")
        .arg(&source)
        .arg("--out")
        .arg(dir.join("out"))
        .args([
            "--pcb-only",
            "--pnp",
            "--allow-incomplete",
            "--force",
            "--router",
            "kicad-routing-tools",
        ])
        .envs(router.envs())
        .output()
        .expect("run synth export-kicad");
    let pnp = dir.join("out/pnp.csv");
    let csv = std::fs::read_to_string(&pnp).expect("pnp.csv");
    assert!(
        csv.contains(r#""D1""#) && csv.contains(r#""Bottom""#),
        "{csv}"
    );

    let report = assembly(&dir, &pnp);
    assert_eq!(placement_findings(&report), Vec::<String>::new());
    assert_eq!(report["unplaced"], serde_json::json!([]));
    let d1 = report["parts"]
        .as_array()
        .expect("parts")
        .iter()
        .find(|part| part["reference"] == "D1")
        .expect("D1");
    assert_eq!(d1["side"], "bottom");
    assert_eq!(d1["placed"]["side"], "bottom");
    assert_eq!(d1["placed"]["turned"], 0.0);

    // The same file with D1 on the top.
    let wrong = dir.join("wrong.csv");
    std::fs::write(&wrong, csv.replace(r#""Bottom""#, r#""Top""#)).expect("wrong placement");
    let findings = placement_findings(&assembly(&dir, &wrong));
    assert!(
        findings
            .iter()
            .any(|message| message.contains("puts D1 on the top")),
        "{findings:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
