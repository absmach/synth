// SPDX-License-Identifier: Apache-2.0

//! Pick-and-Place (PnP) position file CSV exporter.
//!
//! Generates a `pnp.csv` file matching JLCPCB and PCBWay automated SMT assembly formats:
//! `Designator,Val,Package,Mid X,Mid Y,Rotation,Layer`
//!
//! Do-not-populate parts are left out: the assembly house must not
//! place them. (The footprint is still on the PCB and ERC still
//! checks the part.)

use std::collections::HashMap;
use std::fmt::Write as _;

use synth_geometry::{Layer, nm_to_mm};
use synth_ir::Board;
use synth_place::Placement;

/// Build a Pick-and-Place CSV string from `board` and `placement`.
#[must_use]
pub fn build_pnp_csv(board: &Board, placement: &Placement) -> String {
    let mut out = String::from("Designator,Val,Package,Mid X,Mid Y,Rotation,Layer\n");

    let placements_by_id: HashMap<_, _> = placement.components.iter().map(|p| (p.id, p)).collect();

    let mut comps: Vec<_> = board.components.iter().collect();
    comps.sort_by(|a, b| a.refdes.cmp(&b.refdes));

    for component in comps {
        if component.dnp {
            continue;
        }
        let Some(placement) = placements_by_id.get(&component.id) else {
            continue;
        };
        let val = component
            .value
            .as_deref()
            .or_else(|| component.part.as_ref().and_then(|p| p.mpn.as_deref()))
            .unwrap_or(component.kind.as_str());

        let pkg = component
            .part
            .as_ref()
            .and_then(|p| p.kicad_footprint.as_deref())
            .unwrap_or("");

        let mid_x = nm_to_mm(placement.center.x_nm);
        let mid_y = nm_to_mm(placement.center.y_nm);
        // A footprint on the bottom is flipped, which negates its orientation: the
        // angle the board file carries, and the one KiCad's own position export
        // reports, is the negated rotation.
        let rot = if placement.layer == Layer::Bottom {
            (360 - placement.rotation.degrees()).rem_euclid(360)
        } else {
            placement.rotation.degrees()
        };
        let layer_str = match placement.layer {
            Layer::Top => "Top",
            Layer::Bottom
            | Layer::Inner1
            | Layer::Inner2
            | Layer::Inner3
            | Layer::Inner4
            | Layer::Inner5
            | Layer::Inner6 => "Bottom",
        };

        let _ = writeln!(
            out,
            "\"{}\",\"{}\",\"{}\",{:.3},{:.3},{},\"{}\"",
            component.refdes, val, pkg, mid_x, mid_y, rot, layer_str
        );
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use synth_place::{ComponentPlacement, Placement};

    #[test]
    fn dnp_parts_are_excluded() {
        use std::path::Path;
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .canonicalize()
            .unwrap();
        let registry = synth_registry::load_dir(&root.join("registry").join("parts")).unwrap();
        let src = r#"board "b" {
            component R1: resistor "r_generic_0603"
            component R2: resistor "r_generic_0603" dnp
            connect R1.p1 -> R2.p1
            connect R1.p2 -> R2.p2
        }"#;
        let parsed = synth_parser::parse(src, "inline.synth");
        assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
        let board = synth_ir::lower(&parsed.ast.unwrap(), &registry, "inline.synth")
            .board
            .unwrap();
        let placement = Placement {
            board_outline: synth_geometry::Rect::new(
                synth_geometry::Point::new(0, 0),
                synth_geometry::Point::new(10_000_000, 10_000_000),
            ),
            components: board
                .components
                .iter()
                .map(|c| ComponentPlacement {
                    id: c.id,
                    center: synth_geometry::Point::new(1_000_000, 1_000_000),
                    rotation: synth_geometry::Rotation::Zero,
                    layer: Layer::Top,
                })
                .collect(),
        };
        let csv = build_pnp_csv(&board, &placement);
        assert!(csv.contains("\"R1\""), "populated part must be listed");
        assert!(!csv.contains("\"R2\""), "DNP part must be left out:\n{csv}");
    }

    #[test]
    fn a_bottom_part_is_listed_on_the_bottom_with_its_negated_rotation() {
        use std::path::Path;
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .canonicalize()
            .unwrap();
        let registry = synth_registry::load_dir(&root.join("registry").join("parts")).unwrap();
        let src = r#"board "b" {
            component R1: resistor "r_generic_0603"
            component R2: resistor "r_generic_0603"
            connect R1.p1 -> R2.p1
            connect R1.p2 -> R2.p2
        }"#;
        let parsed = synth_parser::parse(src, "inline.synth");
        let board = synth_ir::lower(&parsed.ast.unwrap(), &registry, "inline.synth")
            .board
            .unwrap();
        let placement = Placement {
            board_outline: synth_geometry::Rect::new(
                synth_geometry::Point::new(0, 0),
                synth_geometry::Point::new(10_000_000, 10_000_000),
            ),
            components: board
                .components
                .iter()
                .map(|c| ComponentPlacement {
                    id: c.id,
                    center: synth_geometry::Point::new(1_000_000, 1_000_000),
                    rotation: synth_geometry::Rotation::Ninety,
                    layer: if c.refdes == "R2" {
                        Layer::Bottom
                    } else {
                        Layer::Top
                    },
                })
                .collect(),
        };
        let csv = build_pnp_csv(&board, &placement);
        let row = |refdes: &str| {
            csv.lines()
                .find(|line| line.starts_with(&format!("\"{refdes}\"")))
                .unwrap_or_else(|| panic!("{refdes} listed:\n{csv}"))
                .to_string()
        };
        assert!(row("R1").ends_with(",90,\"Top\""), "{}", row("R1"));
        assert!(row("R2").ends_with(",270,\"Bottom\""), "{}", row("R2"));
    }

    /// The rotation formula is checked against KiCad itself: a small board with a
    /// bottom part at each quarter turn is written as a board file, and
    /// `kicad-cli pcb export pos` reads the side and orientation back from that
    /// file. The file must agree with the CSV, not just with the formula.
    #[test]
    fn bottom_rotation_and_side_match_what_kicad_reads_from_the_board_file() {
        use std::path::Path;
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .canonicalize()
            .unwrap();
        let registry = synth_registry::load_dir(&root.join("registry").join("parts")).unwrap();
        let src = r#"board "b" {
            layers 2
            component R1: resistor "r_generic_0603"
            component R2: resistor "r_generic_0603"
            component R3: resistor "r_generic_0603"
            component R4: resistor "r_generic_0603"
            component R5: resistor "r_generic_0603"
            connect R1.p1 -> R2.p1
            connect R3.p1 -> R4.p1
            connect R1.p2 -> R5.p1
        }"#;
        let parsed = synth_parser::parse(src, "inline.synth");
        assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
        let board = synth_ir::lower(&parsed.ast.unwrap(), &registry, "inline.synth")
            .board
            .unwrap();
        let turns = |refdes: &str| match refdes {
            "R2" | "R5" => synth_geometry::Rotation::Ninety,
            "R3" => synth_geometry::Rotation::OneEighty,
            "R4" => synth_geometry::Rotation::TwoSeventy,
            _ => synth_geometry::Rotation::Zero,
        };
        let placement = Placement {
            board_outline: synth_geometry::Rect::new(
                synth_geometry::Point::new(0, 0),
                synth_geometry::Point::new(30_000_000, 30_000_000),
            ),
            components: board
                .components
                .iter()
                .enumerate()
                .map(|(index, c)| ComponentPlacement {
                    id: c.id,
                    center: synth_geometry::Point::new(
                        5_000_000 + 4_000_000 * i64::try_from(index).unwrap(),
                        10_000_000,
                    ),
                    rotation: turns(&c.refdes),
                    // R5 stays on the top as the control.
                    layer: if c.refdes == "R5" {
                        Layer::Top
                    } else {
                        Layer::Bottom
                    },
                })
                .collect(),
        };
        let pcb = crate::pcb::build_pcb(
            &board,
            &placement,
            &synth_pcb::Routing::default(),
            &uuid::Uuid::nil(),
            &HashMap::new(),
            &[],
            &[],
        )
        .expect("board file")
        .to_string_pretty();
        // Under the crate directory, not /tmp: a sandboxed kicad-cli (flatpak) sees
        // the home directory only.
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let pcb_path = dir.path().join("b.kicad_pcb");
        let pos_path = dir.path().join("pos.csv");
        std::fs::write(&pcb_path, pcb).unwrap();
        let output = std::process::Command::new("kicad-cli")
            .args([
                "pcb", "export", "pos", "--side", "both", "--format", "csv", "--units", "mm",
            ])
            .arg("--output")
            .arg(&pos_path)
            .arg(&pcb_path)
            .output();
        let Ok(output) = output else {
            eprintln!("kicad-cli not installed; skipping the KiCad cross-check");
            return;
        };
        assert!(
            output.status.success(),
            "kicad-cli: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        // Ref,Val,Package,PosX,PosY,Rot,Side
        let columns = |line: &str| -> Vec<String> {
            line.split(',')
                .map(|f| f.trim().trim_matches('"').to_string())
                .collect()
        };
        let kicad = std::fs::read_to_string(&pos_path).unwrap();
        let ours = build_pnp_csv(&board, &placement);
        for refdes in ["R1", "R2", "R3", "R4", "R5"] {
            let find = |text: &str| {
                text.lines()
                    .map(columns)
                    .find(|row| row.first().is_some_and(|r| r == refdes))
                    .unwrap_or_else(|| panic!("{refdes} listed:\n{text}"))
            };
            let (k, o) = (find(&kicad), find(&ours));
            let degrees = |row: &[String]| row[5].parse::<f64>().unwrap().rem_euclid(360.0);
            assert!(
                (degrees(&k) - degrees(&o)).abs() < 1e-6,
                "{refdes}: KiCad reads {} deg from the board file, the CSV says {}",
                k[5],
                o[5]
            );
            assert_eq!(k[6].to_lowercase(), o[6].to_lowercase(), "{refdes} side");
        }
    }
}
