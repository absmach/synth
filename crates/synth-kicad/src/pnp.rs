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

use synth_geometry::{Layer, Point, nm_to_mm};
use synth_ir::Board;
use synth_place::{ComponentPlacement, Placement};

/// The point an assembly file names for `placement`: the footprint origin in
/// the fabrication artwork's frame.
///
/// The Gerbers are RS-274X, whose y grows up, while the board model's y grows
/// down; KiCad's own position export negates y for the same reason. The
/// assembler lays the part out over that artwork, so both writers here go
/// through this instead of [`ComponentPlacement::center`], which is the
/// courtyard centre and not what the board file's `(at x y)` names.
#[must_use]
pub fn assembly_position(
    part: Option<&synth_registry::Part>,
    placement: &ComponentPlacement,
) -> Point {
    let origin = synth_place::footprint_origin(part, placement);
    Point::new(origin.x_nm, -origin.y_nm)
}

/// The angle the part is assembled at, in degrees from 0 to 360, seen from the
/// side it is on: its placed quarter turn and what its imported footprint copy
/// is turned past that.
#[must_use]
pub fn assembly_rotation(
    part: Option<&synth_registry::Part>,
    placement: &ComponentPlacement,
) -> f64 {
    let own = part
        .and_then(|part| part.kicad_footprint.as_deref())
        .and_then(synth_layout::kicad_footprint_loader::inline_body)
        .map_or(0.0, |body| crate::turned_copy::turn_of(&body));
    // Six decimals, so that a turn taken apart and put together reads as it was.
    let turn = f64::from(placement.rotation.degrees()) + own;
    ((turn * 1e6).round() / 1e6).rem_euclid(360.0)
}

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

        let at = assembly_position(component.part.as_ref(), placement);
        let mid_x = nm_to_mm(at.x_nm);
        let mid_y = nm_to_mm(at.y_nm);
        // A footprint on the bottom is flipped, which negates its orientation: the
        // angle the board file carries, and the one KiCad's own position export
        // reports, is the negated rotation.
        let turned = assembly_rotation(component.part.as_ref(), placement);
        let rot = if placement.layer == Layer::Bottom {
            (360.0 - turned).rem_euclid(360.0)
        } else {
            turned
        };
        let layer_str = match placement.layer {
            Layer::Top => "Top",
            _ => "Bottom",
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

    /// Split one CSV row into trimmed, unquoted columns.
    fn columns(line: &str) -> Vec<String> {
        line.split(',')
            .map(|f| f.trim().trim_matches('"').to_string())
            .collect()
    }

    /// BUG-001: the file is laid over the fabrication artwork, so it carries
    /// the Gerber frame (RS-274X, Y up) and the footprint origin. The expected
    /// values are the ones `kicad-cli pcb export pos`, pcbnew and the Gerber
    /// flashes agree on for this board; the board's own y is down.
    #[test]
    fn mid_xy_is_the_footprint_origin_in_the_gerber_frame() {
        use std::path::Path;
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .canonicalize()
            .unwrap();
        let registry = synth_registry::load_dir(&root.join("registry").join("parts")).unwrap();
        let src = r#"board "pnp" {
            layers 2
            component J1: connector "header_1x2"
            component R1: resistor "r_generic_0603" value "10k"
            connect J1.p1 -> R1.p1
            connect J1.p2 -> R1.p2
        }"#;
        let parsed = synth_parser::parse(src, "inline.synth");
        assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
        let board = synth_ir::lower(&parsed.ast.unwrap(), &registry, "inline.synth")
            .board
            .unwrap();
        let placement = synth_place::place(&board).expect("placement");
        let csv = build_pnp_csv(&board, &placement);
        let find = |refdes: &str| {
            csv.lines()
                .map(columns)
                .find(|row| row.first().is_some_and(|r| r == refdes))
                .unwrap_or_else(|| panic!("{refdes} listed:\n{csv}"))
        };
        // J1's pads are at board y 2.770 and 5.310; its courtyard centre sits
        // at 4.045 and its origin at 2.770. R1's origin is its centre.
        for (refdes, x, y) in [("J1", "6.810", "-2.770"), ("R1", "3.810", "-4.045")] {
            let row = find(refdes);
            assert_eq!(
                (row[3].as_str(), row[4].as_str()),
                (x, y),
                "{refdes}: {row:?}"
            );
        }
    }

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
            component J1: connector "header_1x2"
            component R1: resistor "r_generic_0603"
            component R2: resistor "r_generic_0603"
            component R3: resistor "r_generic_0603"
            component R4: resistor "r_generic_0603"
            component R5: resistor "r_generic_0603"
            connect J1.p1 -> R1.p1
            connect J1.p2 -> R1.p2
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
                    // R5 stays on the top as the control, and J1 so its
                    // off-centre origin is read on the top.
                    layer: if c.refdes == "R5" || c.refdes == "J1" {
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
        let kicad = std::fs::read_to_string(&pos_path).unwrap();
        let ours = build_pnp_csv(&board, &placement);
        for refdes in ["J1", "R1", "R2", "R3", "R4", "R5"] {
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
            // KiCad negates the board's y, so its PosX/PosY are the Gerber
            // frame the assembly house lays the part out in.
            let (kx, ky) = (k[3].parse::<f64>().unwrap(), k[4].parse::<f64>().unwrap());
            let (ox, oy) = (o[3].parse::<f64>().unwrap(), o[4].parse::<f64>().unwrap());
            assert!(
                (kx - ox).abs() < 1e-3 && (ky - oy).abs() < 1e-3,
                "{refdes}: KiCad places it at ({kx}, {ky}), the CSV says ({ox}, {oy})"
            );
        }
    }
}
