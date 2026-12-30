// SPDX-License-Identifier: Apache-2.0

//! BUG-030: a read-oriented export must not rewrite the Tier-2 user registry
//! to repair a mistyped footprint unless the operator asks for it.

#![cfg(unix)]

mod stub_router;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn scratch(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("synth_fp_repair_{}_{label}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn kicad_stub(dir: &Path) -> PathBuf {
    let path = dir.join("kicad-cli");
    std::fs::write(
        &path,
        r#"#!/bin/sh
if [ "$1" = version ]; then echo 10.0.1; exit 0; fi
out=""; prev=""
for a in "$@"; do if [ "$prev" = "--output" ]; then out="$a"; fi; prev="$a"; done
case "$1 $2" in
  "sch erc"|"pcb drc") printf '{"kicad_version":"10.0.1","violations":[]}' > "$out"; exit 0 ;;
  "pcb export") exit 0 ;;
esac
exit 0
"#,
    )
    .expect("write stub");
    let mut perms = std::fs::metadata(&path).expect("stat").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&path, perms).expect("chmod");
    path
}

/// A scratch registry whose only part has a one-character slip in its
/// footprint name, plus a local footprint library holding the intended one.
/// The unique names keep the resolver's answer independent of whatever KiCad
/// libraries happen to be installed on the machine running the test.
struct Fixture {
    dir: PathBuf,
    board: PathBuf,
    user_parts: PathBuf,
    part_file: PathBuf,
    overlay: PathBuf,
}

impl Fixture {
    fn new(label: &str) -> Self {
        let dir = scratch(label);
        let user_parts = dir.join("user-parts");
        std::fs::create_dir_all(&user_parts).expect("user parts dir");
        let part_file = user_parts.join("repair_gap.synth.toml");
        std::fs::write(
            &part_file,
            r#"id = "repair_gap"
kind = "connector"
description = "part naming a footprint that does not exist"
kicad_footprint = "TestLib:Widget_Unique_RevA"

[footprint_dimensions]
width_mm = 1.6
height_mm = 0.8
courtyard_margin_mm = 0.25

[[pins]]
name = "p1"
number = "1"
electrical_type = "passive"

[[pins]]
name = "p2"
number = "2"
electrical_type = "passive"
"#,
        )
        .expect("write part");

        let footprint_dir = dir.join("footprints");
        let pretty = footprint_dir.join("TestLib.pretty");
        std::fs::create_dir_all(&pretty).expect("footprint lib dir");
        std::fs::write(
            pretty.join("Widget_Unique_RevB.kicad_mod"),
            r#"(footprint "Widget_Unique_RevB"
  (layer "F.Cu")
  (pad "1" smd roundrect (at -0.7875 0) (size 0.875 0.95) (layers "F.Cu" "F.Paste" "F.Mask"))
  (pad "2" smd roundrect (at 0.7875 0) (size 0.875 0.95) (layers "F.Cu" "F.Paste" "F.Mask"))
)
"#,
        )
        .expect("write footprint");

        let board = dir.join("board.synth");
        std::fs::write(
            &board,
            "board \"repair_gap_test\" {\n  layers 2\n  component J1: connector \"repair_gap\"\n}\n",
        )
        .expect("write board");

        let overlay = user_parts.join("repair_gap.synth.toml");
        Self {
            dir,
            board,
            user_parts,
            part_file,
            overlay,
        }
    }

    fn run(&self, extra: &[&str]) -> std::process::Output {
        let router = stub_router::install(&self.dir);
        let cli = kicad_stub(&self.dir);
        let mut command = stub_router::registry_isolation::synth();
        command
            .envs(router.envs())
            .env("KICAD_FOOTPRINT_DIR", self.dir.join("footprints"))
            .env("KICAD_CLI", &cli)
            .env("SYNTH_USER_REGISTRY_DIR", &self.user_parts)
            .arg("export-kicad")
            .arg(&self.board)
            .arg("--out")
            .arg(self.dir.join("out"))
            .args(extra);
        command.output().expect("run synth export-kicad")
    }
}

#[test]
fn export_without_flag_reports_the_gap_and_leaves_the_registry_alone() {
    let fixture = Fixture::new("no_flag");
    let before = std::fs::read(&fixture.part_file).expect("read part before");
    let output = fixture.run(&["--allow-incomplete"]);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_ne!(output.status.code(), Some(0), "stderr:\n{stderr}");
    assert!(stderr.contains("E-SYNTH-FP-001"), "stderr:\n{stderr}");
    assert!(
        stderr.contains("E-SYNTH-EXPORT-001"),
        "the export must refuse on the missing footprint:\n{stderr}"
    );
    let after = std::fs::read(&fixture.part_file).expect("read part after");
    assert_eq!(before, after, "export must not rewrite the user registry");
    let files: Vec<_> = std::fs::read_dir(&fixture.user_parts)
        .expect("list user parts")
        .map(|e| e.expect("dir entry").file_name())
        .collect();
    assert_eq!(
        files,
        vec![std::ffi::OsString::from("repair_gap.synth.toml")]
    );
}

#[test]
fn export_dry_run_previews_the_repair_without_writing() {
    let fixture = Fixture::new("dry_run");
    let before = std::fs::read(&fixture.part_file).expect("read part before");
    let output = fixture.run(&["--repair-footprints", "--dry-run"]);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_ne!(output.status.code(), Some(0), "stderr:\n{stderr}");
    assert!(
        stderr.contains("would auto-repair")
            && stderr.contains(&fixture.overlay.display().to_string()),
        "dry run must warn with the candidate and path:\n{stderr}"
    );
    assert!(
        stderr.contains("WARN"),
        "the preview must be logged at WARN:\n{stderr}"
    );
    let after = std::fs::read(&fixture.part_file).expect("read part after");
    assert_eq!(before, after, "dry run must not rewrite the user registry");
}

#[test]
fn export_with_repair_flag_writes_the_overlay_and_warns_with_the_path() {
    let fixture = Fixture::new("repair_flag");
    let output = fixture.run(&["--repair-footprints", "--allow-incomplete"]);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_eq!(output.status.code(), Some(0), "stderr:\n{stderr}");
    let written = std::fs::read_to_string(&fixture.overlay).expect("overlay written");
    assert!(
        written.contains("kicad_footprint = \"TestLib:Widget_Unique_RevB\""),
        "overlay carries the corrected footprint:\n{written}"
    );
    assert!(
        written.contains("Auto-repaired by `synth-part-resolve-footprint 0.1`"),
        "overlay is stamped as machine-repaired:\n{written}"
    );
    assert!(
        stderr.contains("WARN auto-repaired:")
            && stderr.contains(&fixture.overlay.display().to_string()),
        "the write must be logged at WARN with the path:\n{stderr}"
    );
}

#[test]
fn safe_mode_refuses_repair_footprints() {
    let fixture = Fixture::new("safe_conflict");
    let before = std::fs::read(&fixture.part_file).expect("read part before");
    let output = fixture.run(&["--safe", "--repair-footprints"]);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_ne!(output.status.code(), Some(0), "stderr:\n{stderr}");
    assert!(
        stderr.contains("cannot be used with"),
        "safe mode must reject the flag combination outright:\n{stderr}"
    );
    let after = std::fs::read(&fixture.part_file).expect("read part after");
    assert_eq!(before, after);
}

#[test]
fn force_export_without_repair_flag_leaves_the_registry_alone() {
    let fixture = Fixture::new("force_no_flag");
    let before = std::fs::read(&fixture.part_file).expect("read part before");
    let output = fixture.run(&["--force", "--allow-incomplete"]);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        stderr.contains("synthesized"),
        "--force must still export with a bounding-box footprint:\n{stderr}"
    );
    let after = std::fs::read(&fixture.part_file).expect("read part after");
    assert_eq!(
        before, after,
        "--force must not silently repair the user registry"
    );
}
