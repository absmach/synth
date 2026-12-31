// SPDX-License-Identifier: Apache-2.0

//! A board whose sidecar fixes every part and the edge is the same board at
//! every placement size, so a failed route is not tried again.
#![cfg(unix)]

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

use std::os::unix::fs::PermissionsExt;

const SOURCE: &str = r#"board "fixed" {
  layers 2
  component R1: resistor "r_generic_0603" value "10k"
  component R2: resistor "r_generic_0603" value "10k"
  net "SIG" { R1.p1, R2.p1 }
  power "GND" 0v { R1.p2, R2.p2 }
}
"#;

/// Notes each run and leaves the board unfinished.
const TAU: &str = r#"#!/bin/sh
if [ "$1" = --version ]; then echo "tau 0.1-stub"; exit 0; fi
if [ "$1" = --help ]; then echo "--progress --stop-file"; exit 0; fi
echo run >> "$0.runs"
cp "$2" "$4"
echo '{"status":"incomplete","opens":1,"new_errors":{},"stuck":[]}'
exit 3
"#;

/// How often the router ran, or `None` when no KiCad is installed for it.
fn runs(name: &str, sidecar: &str) -> Option<usize> {
    let dir = std::env::temp_dir().join(format!("synth_fixed_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");
    let input = dir.join("fixed.synth");
    std::fs::write(&input, SOURCE).expect("source");
    std::fs::write(dir.join("fixed.placement.layout.toml"), sidecar).expect("sidecar");
    let tau = dir.join("tau");
    std::fs::write(&tau, TAU).expect("stub");
    std::fs::set_permissions(&tau, std::fs::Permissions::from_mode(0o755)).expect("mode");
    let output = registry_isolation::synth()
        .arg("export-kicad")
        .arg(&input)
        .arg("--out")
        .arg(dir.join("out"))
        .args([
            "--router",
            "tau",
            "--pcb-only",
            "--allow-incomplete",
            "--force",
            "--tau-binary",
        ])
        .arg(&tau)
        .output()
        .expect("run synth");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let log = std::fs::read_to_string(dir.join("tau.runs")).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);
    if log.is_empty() {
        assert!(stderr.contains("cannot run"), "{stderr}");
        return None;
    }
    Some(log.lines().count())
}

#[test]
fn a_board_with_nothing_left_to_place_is_routed_once() {
    let parts = "[components.R1]\nx = 5.0\ny = 5.0\n\n[components.R2]\nx = 12.0\ny = 5.0\n\n";
    let edge: String = [(0, 0), (20, 0), (20, 10), (0, 10)]
        .map(|(x, y)| format!("[[outline]]\nx = {x}.0\ny = {y}.0\n\n"))
        .concat();
    let Some(fixed) = runs("all", &format!("{parts}{edge}")) else {
        return;
    };
    assert_eq!(fixed, 1);
    // With one part left to place, the sizes are worth a try.
    let free = runs("part", "[components.R1]\nx = 5.0\ny = 5.0\n").expect("KiCad is here");
    assert!(free > 1, "{free} run(s)");
}
