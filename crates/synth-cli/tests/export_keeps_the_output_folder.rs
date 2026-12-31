// SPDX-License-Identifier: Apache-2.0

//! An export writes into the folder it is given and removes nothing from it.
//!
//! Each board size is tried in a folder of its own and the one kept was moved
//! over the output folder, which was deleted first. With `--out .` the tries'
//! folder was the project itself, and the export deleted the design.

use std::path::{Path, PathBuf};

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

fn design(capacitor: &str) -> String {
    format!(
        r#"board "kept" {{
    layers 2
    component R1: resistor "r_generic_0603" value "10k"
    component C1: capacitor "{capacitor}" value "100nF"
    net "SIG" {{
        R1.p1
        C1.p1
    }}
    connect R1.p2 -> C1.p2
}}
"#
    )
}

/// A project folder with a design, and a file of the operator's in it and in
/// its output folder.
fn project(name: &str, capacitor: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(name)
        .join("project");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("out/mine")).expect("project dir");
    std::fs::write(dir.join("kept.synth"), design(capacitor)).expect("design");
    std::fs::write(dir.join("notes.txt"), "mine").expect("notes");
    std::fs::write(dir.join("out/mine/notes.txt"), "mine").expect("notes");
    dir
}

fn export(dir: &Path, out: &str) -> String {
    let registry = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registry");
    let output = registry_isolation::synth()
        .args([
            "export-kicad",
            "--pcb-only",
            "--allow-incomplete",
            "--registry",
        ])
        .arg(registry)
        .args(["--out", out, "kept.synth"])
        .current_dir(dir)
        .output()
        .expect("run synth export-kicad");
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn assert_kept(dir: &Path, stderr: &str) {
    for file in ["kept.synth", "notes.txt", "out/mine/notes.txt"] {
        assert!(dir.join(file).is_file(), "{file} was deleted\n{stderr}");
    }
}

#[test]
fn a_refused_export_into_the_project_deletes_nothing() {
    let dir = project("keeps-refused", "c_no_such_part_in_any_registry");
    let stderr = export(&dir, ".");
    assert_kept(&dir, &stderr);
    assert!(stderr.contains("E-SYNTH-COMP-001"), "{stderr}");
}

#[test]
fn an_export_into_the_project_deletes_nothing_and_writes_the_board() {
    let dir = project("keeps-project", "c_generic_0603");
    let stderr = export(&dir, ".");
    assert_kept(&dir, &stderr);
    assert!(dir.join("kept.kicad_pcb").is_file(), "no board\n{stderr}");
}

#[test]
fn an_export_keeps_what_else_is_in_the_output_folder() {
    let dir = project("keeps-out", "c_generic_0603");
    let stderr = export(&dir, "out");
    assert_kept(&dir, &stderr);
    assert!(
        dir.join("out/kept.kicad_pcb").is_file(),
        "no board\n{stderr}"
    );
}
