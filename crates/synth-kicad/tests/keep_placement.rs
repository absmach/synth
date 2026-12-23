// SPDX-License-Identifier: Apache-2.0

//! `keep_placement = true` in a placement sidecar takes every pinned part
//! verbatim: one hand edit (a rotation, a move) never rearranges the rest of
//! the board, an overlap or an off-board part is reported as a warning rather
//! than repaired, and the outline is not refitted when the sidecar fixes it.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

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

/// A roomy board, so the base floorplan is legal and any difference between
/// two runs is the edit and nothing else.
const OUTLINE: &str = "[[outline]]\nx = 0.0\ny = 0.0\n[[outline]]\nx = 60.0\ny = 0.0\n\
                       [[outline]]\nx = 60.0\ny = 30.0\n[[outline]]\nx = 0.0\ny = 30.0\n";

type Pose = (f64, f64, f64);

fn board() -> synth_ir::Board {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root");
    let registry =
        synth_registry::load_dir(&root.join("registry").join("parts")).expect("registry");
    let parsed = synth_parser::parse(SOURCE, "three_headers.synth");
    synth_ir::lower(&parsed.ast.expect("ast"), &registry, "three_headers.synth")
        .board
        .expect("board")
}

/// The base floorplan: every origin on a half-millimetre the grid keeps, a
/// pad-pitch off the 0.75 mm shift the old pipeline applied.
fn base() -> Vec<(&'static str, Pose)> {
    vec![
        ("J1", (10.0, 10.0, 0.0)),
        ("J2", (22.0, 10.0, 0.0)),
        ("J3", (34.0, 10.0, 0.0)),
        ("R1", (46.0, 10.0, 270.0)),
        ("R2", (46.0, 16.0, 270.0)),
    ]
}

fn sidecar_text(poses: &[(&str, Pose)], keep: bool, outline: bool) -> String {
    let mut text = String::from("schema_version = 1\n");
    if keep {
        text.push_str("keep_placement = true\n");
    }
    for (refdes, (x, y, rotation)) in poses {
        let _ = write!(
            text,
            "[components.{refdes}]\nx = {x}\ny = {y}\nrotation = {rotation}\npriority = \"hard\"\n"
        );
    }
    if outline {
        text.push_str(OUTLINE);
    }
    text
}

struct Exported {
    poses: BTreeMap<String, Pose>,
    edge: (f64, f64, f64, f64),
    warnings: Vec<String>,
}

fn number_after(text: &str, key: &str) -> Vec<f64> {
    let start = text.find(key).expect(key) + key.len();
    text[start..]
        .split(')')
        .next()
        .expect("close")
        .split_whitespace()
        .map(|n| n.parse().expect("number"))
        .collect()
}

fn read_pcb(text: &str) -> (BTreeMap<String, Pose>, (f64, f64, f64, f64)) {
    let mut poses = BTreeMap::new();
    for block in text.split("\n\t(footprint").skip(1) {
        let at = number_after(block, "\n\t\t(at ");
        let refdes = block
            .split("\"Reference\"")
            .nth(1)
            .and_then(|rest| rest.split('"').nth(1))
            .expect("reference")
            .to_string();
        poses.insert(refdes, (at[0], at[1], at.get(2).copied().unwrap_or(0.0)));
    }
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for line in text.split("(gr_line").skip(1) {
        let line = line.split("(uuid").next().expect("line");
        if !line.contains("Edge.Cuts") {
            continue;
        }
        for key in ["(start ", "(end "] {
            let p = number_after(line, key);
            x0 = x0.min(p[0]);
            y0 = y0.min(p[1]);
            x1 = x1.max(p[0]);
            y1 = y1.max(p[1]);
        }
    }
    (poses, (x0, y0, x1, y1))
}

fn export(poses: &[(&str, Pose)], keep: bool, outline: bool, pcb_only: bool) -> Exported {
    export_text(&sidecar_text(poses, keep, outline), pcb_only)
}

fn export_text(text: &str, pcb_only: bool) -> Exported {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("three_headers.placement.layout.toml");
    std::fs::write(&path, text).expect("write sidecar");
    let sidecars = synth_kicad::Sidecars {
        schematic: None,
        placement: Some(path),
        copper: None,
    };
    let board = board();
    let result = if pcb_only {
        synth_kicad::export_pcb_only(&board, dir.path(), &sidecars, false)
    } else {
        synth_kicad::export_with_sidecars(&board, dir.path(), &sidecars, false)
    }
    .expect("export");
    let pcb = std::fs::read_to_string(dir.path().join("three_headers.kicad_pcb")).expect("pcb");
    let (poses, edge) = read_pcb(&pcb);
    let warnings = result
        .warnings
        .iter()
        .map(|w| format!("{} {}", w.code, w.message.as_deref().unwrap_or("")))
        .collect();
    Exported {
        poses,
        edge,
        warnings,
    }
}

fn with(refdes: &str, pose: Pose) -> Vec<(&'static str, Pose)> {
    base()
        .into_iter()
        .map(|(r, p)| if r == refdes { (r, pose) } else { (r, p) })
        .collect()
}

fn assert_only_moved(before: &Exported, after: &Exported, edited: &str) {
    for (refdes, pose) in &before.poses {
        if refdes != edited {
            assert_eq!(
                after.poses.get(refdes),
                Some(pose),
                "{refdes} moved when only {edited} was edited"
            );
        }
    }
}

#[test]
fn pinned_origins_are_reproduced_exactly() {
    for pcb_only in [true, false] {
        let out = export(&base(), true, true, pcb_only);
        for (refdes, pose) in base() {
            assert_eq!(out.poses[refdes], pose, "{refdes} pcb_only={pcb_only}");
        }
    }
}

#[test]
fn pinned_origins_are_reproduced_exactly_without_an_outline() {
    for pcb_only in [true, false] {
        let out = export(&base(), true, false, pcb_only);
        for (refdes, pose) in base() {
            assert_eq!(out.poses[refdes], pose, "{refdes} pcb_only={pcb_only}");
        }
    }
}

#[test]
fn rotating_a_header_in_place_moves_nothing_else() {
    for pcb_only in [true, false] {
        let before = export(&base(), true, true, pcb_only);
        for angle in [90.0, 180.0, 270.0] {
            let after = export(&with("J3", (34.0, 10.0, angle)), true, true, pcb_only);
            assert_only_moved(&before, &after, "J3");
            assert_eq!(after.poses["J3"], (34.0, 10.0, angle));
            assert_eq!(before.edge, after.edge, "the outline is not refitted");
        }
    }
}

#[test]
fn rotating_without_an_outline_still_moves_nothing_else() {
    let before = export(&base(), true, false, true);
    for angle in [90.0, 180.0] {
        let after = export(&with("J3", (34.0, 10.0, angle)), true, false, true);
        assert_only_moved(&before, &after, "J3");
    }
}

#[test]
fn an_overlap_is_a_warning_not_a_repair() {
    let out = export(&with("J3", (22.5, 10.0, 0.0)), true, true, true);
    assert_eq!(out.poses["J3"], (22.5, 10.0, 0.0));
    assert_eq!(out.poses["J2"], (22.0, 10.0, 0.0));
    let warning = out
        .warnings
        .iter()
        .find(|w| w.starts_with("W-SYNTH-PLACE-010"))
        .unwrap_or_else(|| panic!("no overlap warning in {:?}", out.warnings));
    assert!(
        warning.contains("J2") && warning.contains("J3"),
        "{warning}"
    );
}

#[test]
fn a_part_off_the_board_is_a_warning_not_a_repair() {
    // Turned 180 degrees at y = 4 the header's body runs past the top edge.
    let out = export(&with("J3", (34.0, 4.0, 180.0)), true, true, true);
    assert_eq!(out.poses["J3"], (34.0, 4.0, 180.0));
    let warning = out
        .warnings
        .iter()
        .find(|w| w.starts_with("W-SYNTH-PLACE-011"))
        .unwrap_or_else(|| panic!("no outside-board warning in {:?}", out.warnings));
    assert!(warning.contains("J3"), "{warning}");
    assert!(!warning.contains("J1"), "{warning}");
}

#[test]
fn a_clean_floorplan_earns_no_overlap_or_outside_warning() {
    let out = export(&base(), true, true, true);
    assert!(
        out.warnings
            .iter()
            .all(|w| !w.starts_with("W-SYNTH-PLACE-010") && !w.starts_with("W-SYNTH-PLACE-011")),
        "{:?}",
        out.warnings
    );
}

#[test]
fn without_the_flag_the_placer_still_owns_the_layout() {
    // Default behaviour is unchanged: no verbatim placement, no new warnings.
    let out = export(&base(), false, true, true);
    assert!(
        out.warnings
            .iter()
            .all(|w| !w.starts_with("W-SYNTH-PLACE-010") && !w.starts_with("W-SYNTH-PLACE-011")),
        "{:?}",
        out.warnings
    );
}

/// A component table that exists but leaves out its x, y or rotation reads
/// back as 0 there. That is not a pin: `keep_placement` is ignored and the
/// placer runs, with or without a declared outline.
#[test]
fn a_component_table_missing_x_y_or_rotation_is_not_kept() {
    for (omitted, pose, expect_warning) in [
        ("x", (34.0, 10.0, 0.0), "W-SYNTH-PLACE-011"),
        ("y", (34.0, 10.0, 0.0), "W-SYNTH-PLACE-011"),
        ("rotation", (22.5, 10.0, 0.0), "W-SYNTH-PLACE-010"),
    ] {
        let complete = sidecar_text(&with("J3", pose), true, true);
        // The complete table is taken verbatim: the warning is the proof.
        let kept = export_text(&complete, true);
        assert!(
            kept.warnings.iter().any(|w| w.starts_with(expect_warning)) || omitted != "rotation",
            "{omitted}: control run {:?}",
            kept.warnings
        );
        let stripped: String = complete
            .split_inclusive('\n')
            .scan(false, |in_j3, line| {
                if line.starts_with('[') {
                    *in_j3 = line.starts_with("[components.J3]");
                }
                Some(if *in_j3 && line.starts_with(&format!("{omitted} =")) {
                    String::new()
                } else {
                    line.to_string()
                })
            })
            .collect();
        assert_ne!(stripped, complete, "{omitted} was not removed");
        for outline in [true, false] {
            let text = if outline {
                stripped.clone()
            } else {
                stripped.replace(OUTLINE, "")
            };
            let out = export_text(&text, true);
            assert!(
                out.warnings
                    .iter()
                    .all(|w| !w.starts_with("W-SYNTH-PLACE-010")
                        && !w.starts_with("W-SYNTH-PLACE-011")),
                "{omitted} omitted (outline {outline}) was taken verbatim: {:?}",
                out.warnings
            );
        }
    }
}
