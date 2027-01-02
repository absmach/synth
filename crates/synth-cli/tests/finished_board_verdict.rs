// SPDX-License-Identifier: Apache-2.0

//! `synth drc --board` gives one answer: the readiness in its report, its
//! `drc_clean` and its exit code never disagree.

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

use std::path::{Path, PathBuf};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn judge(name: &str, class: &str) -> (serde_json::Value, Option<i32>) {
    let dir = std::env::temp_dir().join(format!("synth-verdict-{name}-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).expect("scratch");
    let board = repo().join("fixtures/kicad-import/copper.kicad_pcb");
    let registry = repo().join("registry/parts");
    let synth = |args: &[&str]| {
        registry_isolation::synth()
            .args(args)
            .args(["--registry", &registry.to_string_lossy()])
            .env("SYNTH_USER_REGISTRY_DIR", dir.join("user"))
            .output()
            .expect("synth runs")
    };
    let (out, pcb) = (dir.join("import"), board.to_string_lossy().into_owned());
    let imported = synth(&["import", "kicad", &pcb, "--out", &out.to_string_lossy()]);
    assert!(
        imported.status.success(),
        "{}",
        String::from_utf8_lossy(&imported.stderr)
    );
    let path = out.join("copper.synth");
    let source = std::fs::read_to_string(&path).expect("source");
    let net = "net \"MID\" {";
    assert!(source.contains(net), "{source}");
    let edited = source.replace(
        net,
        &format!("netclass \"X\" {{ {class} }}\n\n  net \"MID\" class \"X\" {{"),
    );
    std::fs::write(&path, edited).expect("edit");
    let judged = synth(&["drc", &path.to_string_lossy(), "--board", &pcb]);
    let report = serde_json::from_slice(&judged.stdout).unwrap_or_else(|error| {
        panic!("{error}: {}", String::from_utf8_lossy(&judged.stderr));
    });
    std::fs::remove_dir_all(&dir).ok();
    (report, judged.status.code())
}

#[test]
fn a_clean_board_is_ready_everywhere() {
    let (report, code) = judge("clean", "trace_width 0.1mm");
    assert_eq!(report["validation"]["fabrication_ready"], true, "{report}");
    assert_eq!(report["drc_clean"], true, "{report}");
    assert_eq!(code, Some(0), "{report}");
}

/// KiCad passes this board; only Synth's own check knows 8 A is too much for
/// its 0.2 mm track.
#[test]
fn a_board_synths_own_check_blocks_is_ready_nowhere() {
    let (report, code) = judge("ampacity", "current 8A");
    let validation = &report["validation"];
    assert_eq!(validation["kicad_drc"]["errors"], 0, "{report}");
    assert_eq!(validation["fabrication_ready"], false, "{report}");
    assert_eq!(report["state"], "validation_failed", "{report}");
    assert_eq!(report["drc_clean"], false, "{report}");
    assert!(
        validation["blocking_reasons"]
            .to_string()
            .contains("E-SYNTH-DRC-015"),
        "{report}"
    );
    assert_ne!(code, Some(0), "{report}");
}
