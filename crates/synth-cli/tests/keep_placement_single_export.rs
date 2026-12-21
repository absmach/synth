// SPDX-License-Identifier: Apache-2.0

//! A `keep_placement` sidecar takes every part verbatim, so trying other board
//! sizes and seeds cannot change the placement. The export must run once
//! instead of repeating the whole route and check for each size and seed.

#![cfg(unix)]

use std::path::PathBuf;

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("synth_keep_single_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

const SOURCE: &str = r#"board "three_headers" {
  layers 2

  component J1: connector "header_1x4"
  component J2: connector "header_1x4"
  component J3: connector "header_1x4"
  component R1: resistor "r_generic_0805" value "10k"
  component R2: resistor "r_generic_0805" value "10k"

  power "VCC" 5v
  net "VCC" { J1.p1 J2.p1 J3.p1 R1.p1 }
  net "GND" { J1.p4 J2.p4 J3.p4 R2.p2 }
  connect R1.p2 -> R2.p1 as "MID"
  connect J1.p2 -> R1.p2
  connect J2.p2 -> R1.p2
  connect J3.p2 -> R1.p2
}
"#;

// A tight outline the routed board cannot pass the edge check on: without the
// rule, every size and seed would be tried and fail the same way.
const SIDECAR: &str = r#"kind = "placement"
keep_placement = true

[components."R1"]
x = 12.8
y = 1.78
rotation = 0
priority = "hard"

[components."J1"]
x = 1.77
y = 1.87
rotation = 0
priority = "hard"

[components."J2"]
x = 9.15
y = 1.87
rotation = 0
priority = "hard"

[components."J3"]
x = 5.46
y = 1.87
rotation = 0
priority = "hard"

[components."R2"]
x = 12.8
y = 5.24
rotation = 270
priority = "hard"

[[outline]]
x = 0.0
y = 0.0
[[outline]]
x = 13.85
y = 0.0
[[outline]]
x = 13.85
y = 11.36
[[outline]]
x = 0.0
y = 11.36
"#;

#[test]
fn a_kept_placement_is_exported_once_not_once_per_size_and_seed() {
    let dir = scratch("once");
    let design = dir.join("three_headers.synth");
    std::fs::write(&design, SOURCE).expect("write design");
    std::fs::write(dir.join("three_headers.placement.layout.toml"), SIDECAR)
        .expect("write sidecar");

    let output = registry_isolation::synth()
        .arg("export-kicad")
        .arg(&design)
        .arg("--allow-incomplete")
        .arg("--out")
        .arg(dir.join("out"))
        .output()
        .expect("run synth export-kicad");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("placement: size"),
        "a kept placement was exported again for another size or seed:\n{stderr}"
    );
    assert!(
        dir.join("out").join("three_headers.kicad_pcb").exists(),
        "the board was not written:\n{stderr}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
