// SPDX-License-Identifier: Apache-2.0

//! The optional `.kicad_sch`: sheet structure, symbol properties and
//! no-connects.
//!
//! A schematic is optional on purpose. Its job here is to add structure and
//! properties to the board import — the sheet a part sits on, its MPN and
//! LCSC number, the pins it leaves unconnected — and to disagree out loud
//! when it describes a different board.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use synth_drc::pcb_read::{Node, parse_sexpr};

use super::ImportReport;

/// Every board component named by the schematic, and where it lives.
#[derive(Debug, Default)]
pub(crate) struct Schematic {
    /// The root schematic file, for the diagnostics.
    pub file: String,
    /// Sheet names in traversal order, root first.
    pub sheets: Vec<String>,
    /// Non-power symbol by reference designator.
    pub symbols: BTreeMap<String, Symbol>,
    /// Power nets the drawing drives (`power:+3V3`, `power:GND`).
    pub power_nets: BTreeSet<String>,
    /// `(refdes, pin number)` pairs the drawing marks no-connect.
    pub no_connects: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub(crate) struct Symbol {
    pub sheet: String,
    pub footprint: Option<String>,
    pub value: Option<String>,
    pub mpn: Option<String>,
    pub lcsc: Option<String>,
}

struct Pin {
    number: String,
    position: (f64, f64),
}

/// Read a schematic and the sheets it instantiates. A malformed file is
/// reported and leaves the board import otherwise unchanged.
pub(crate) fn read(path: &Path, report: &mut ImportReport) -> Schematic {
    let mut schematic = Schematic {
        file: path.display().to_string(),
        ..Schematic::default()
    };
    let mut visited: BTreeSet<std::path::PathBuf> = BTreeSet::new();
    let root_name = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .unwrap_or("root");
    read_file(path, root_name, 0, &mut visited, &mut schematic, report);
    schematic
}

fn read_file(
    path: &Path,
    sheet: &str,
    depth: usize,
    visited: &mut BTreeSet<std::path::PathBuf>,
    schematic: &mut Schematic,
    report: &mut ImportReport,
) {
    const MAX_DEPTH: usize = 16;
    if depth > MAX_DEPTH {
        report.warn_in(
            &path.display().to_string(),
            "W-SYNTH-KICAD-104",
            "schematic",
            sheet,
            "sheet nesting is deeper than 16 levels; the deeper sheets were not read",
        );
        return;
    }
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if !visited.insert(canonical.clone()) {
        report.warn_in(
            &path.display().to_string(),
            "W-SYNTH-KICAD-104",
            "schematic",
            sheet,
            format!(
                "{} is instantiated more than once; the second instance was skipped",
                path.display()
            ),
        );
        return;
    }
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) => {
            report.warn_in(
                &path.display().to_string(),
                "W-SYNTH-KICAD-104",
                "schematic",
                sheet,
                format!(
                    "{} could not be read ({e}); its parts are not grouped",
                    path.display()
                ),
            );
            return;
        }
    };
    let root = match parse_sexpr(&text) {
        Ok(root) => root,
        Err(e) => {
            report.warn_in(
                &path.display().to_string(),
                "W-SYNTH-KICAD-104",
                "schematic",
                sheet,
                format!("{} is not a readable KiCad schematic ({e})", path.display()),
            );
            return;
        }
    };
    if root.head() != Some("kicad_sch") {
        report.warn_in(
            &path.display().to_string(),
            "W-SYNTH-KICAD-104",
            "schematic",
            sheet,
            format!("{} is not a `kicad_sch` document", path.display()),
        );
        return;
    }
    schematic.sheets.push(sheet.to_string());

    let libs: BTreeMap<String, Vec<Pin>> =
        root.find("lib_symbols")
            .map_or_else(BTreeMap::default, |libs| {
                libs.find_all("symbol")
                    .filter_map(|symbol| {
                        let name = symbol.body().first().and_then(Node::as_str)?;
                        let mut pins = Vec::new();
                        collect_pins(symbol, &mut pins);
                        Some((name.to_string(), pins))
                    })
                    .collect()
            });

    // A power symbol is one whose definition says so. KiCad's own live in
    // `power:`; a project may keep its own in any library.
    let power: BTreeSet<&str> = root
        .find("lib_symbols")
        .into_iter()
        .flat_map(|libs| libs.find_all("symbol"))
        .filter(|symbol| symbol.find("power").is_some())
        .filter_map(|symbol| symbol.body().first().and_then(Node::as_str))
        .collect();

    let mut pin_positions: Vec<(f64, f64, String, String)> = Vec::new();
    for instance in root.find_all("symbol") {
        let lib_id = instance
            .find("lib_id")
            .and_then(|node| node.body().first())
            .and_then(Node::as_str)
            .unwrap_or_default();
        let value = instance.property("Value").unwrap_or_default();
        if lib_id.starts_with("power:") || power.contains(lib_id) {
            if value != "PWR_FLAG" && !value.is_empty() {
                schematic.power_nets.insert(value.to_string());
            }
            continue;
        }
        let Some(reference) = symbol_reference(instance) else {
            report.warn_in(
                &path.display().to_string(),
                "W-SYNTH-KICAD-104",
                "schematic",
                sheet,
                format!("a `{lib_id}` symbol in `{sheet}` has no reference and was ignored"),
            );
            continue;
        };
        if let Some(previous) = schematic.symbols.get(&reference) {
            report.warn_in(
                &path.display().to_string(),
                "W-SYNTH-KICAD-104",
                "schematic",
                &reference,
                format!(
                    "the symbol appears on `{}` and `{sheet}`; the first sheet wins",
                    previous.sheet
                ),
            );
            continue;
        }
        let symbol = Symbol {
            sheet: sheet.to_string(),
            footprint: instance.property("Footprint").map(ToString::to_string),
            value: instance.property("Value").map(ToString::to_string),
            mpn: instance.property("MPN").map(ToString::to_string),
            lcsc: instance.property("LCSC").map(ToString::to_string),
        };
        schematic.symbols.insert(reference.clone(), symbol);

        if let Some(pins) = libs.get(lib_id)
            && let Some((x, y, rotation)) = instance_position(instance)
        {
            let mirror = instance_mirror(instance);
            for pin in pins {
                let (px, py) = transform(pin.position, rotation, mirror);
                pin_positions.push((x + px, y - py, reference.clone(), pin.number.clone()));
            }
        }
    }

    for no_connect in root.find_all("no_connect") {
        let Some(at) = no_connect.find("at") else {
            continue;
        };
        let x = at
            .body()
            .first()
            .and_then(Node::as_str)
            .and_then(|v| v.parse::<f64>().ok());
        let y = at
            .body()
            .get(1)
            .and_then(Node::as_str)
            .and_then(|v| v.parse::<f64>().ok());
        let (Some(x), Some(y)) = (x, y) else {
            continue;
        };
        let nearest = pin_positions
            .iter()
            .map(|(px, py, refdes, number)| ((px - x).hypot(py - y), refdes, number))
            .filter(|(distance, _, _)| *distance < 0.01)
            .min_by(|a, b| a.0.total_cmp(&b.0));
        match nearest {
            Some((_, refdes, number)) => {
                schematic.no_connects.push((refdes.clone(), number.clone()));
            }
            None => report.warn_in(
                &path.display().to_string(),
                "W-SYNTH-KICAD-104",
                "schematic",
                sheet,
                format!("a no-connect at ({x}, {y}) matches no symbol pin; it was not imported"),
            ),
        }
    }

    for child in root.find_all("sheet") {
        // KiCad 6 and earlier use display labels with spaces; newer files
        // use the compact property names. Accept both so imported project
        // hierarchy does not silently disappear for older motherboard data.
        let name = child
            .property("Sheetname")
            .or_else(|| child.property("Sheet name"))
            .unwrap_or_default();
        let file = child
            .property("Sheetfile")
            .or_else(|| child.property("Sheet file"))
            .unwrap_or_default();
        if file.is_empty() {
            report.warn_in(
                &path.display().to_string(),
                "W-SYNTH-KICAD-104",
                "schematic",
                name,
                "a sheet instance names no file; it was not read",
            );
            continue;
        }
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let mut child_path = parent.join(file);
        if !child_path.exists() {
            child_path = parent.join(format!("{file}.kicad_sch"));
        }
        let child_name = if name.is_empty() {
            Path::new(file)
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("sheet")
                .to_string()
        } else {
            name.to_string()
        };
        read_file(
            &child_path,
            &child_name,
            depth + 1,
            visited,
            schematic,
            report,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::read;
    use crate::project_import::ImportReport;

    #[test]
    fn reads_legacy_spaced_sheet_properties() {
        let dir = tempfile::tempdir().expect("temporary project directory");
        let root_path = dir.path().join("motherboard.kicad_sch");
        let child_path = dir.path().join("processor.kicad_sch");
        std::fs::write(
            &root_path,
            r#"(kicad_sch
                (version 20211123)
                (sheet
                    (property "Sheet name" "Processor")
                    (property "Sheet file" "processor.kicad_sch")
                )
            )"#,
        )
        .expect("write root schematic");
        std::fs::write(&child_path, "(kicad_sch (version 20211123))")
            .expect("write child schematic");

        let mut report = ImportReport::empty(&root_path, "motherboard");
        let schematic = read(&root_path, &mut report);

        assert_eq!(schematic.sheets, ["motherboard", "Processor"]);
        assert!(report.skipped.is_empty(), "{:?}", report.skipped);
    }
}

/// The symbol's reference: the property (KiCad 7+ keeps it there) or, as a
/// fallback, the first instance reference.
fn symbol_reference(instance: &Node) -> Option<String> {
    instance
        .property("Reference")
        .filter(|reference| !reference.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            instance
                .find_all("instances")
                .flat_map(|instances| instances.find_all("project"))
                .flat_map(|project| project.find_all("path"))
                .find_map(|path| path.child_atom("reference").map(ToString::to_string))
        })
}

fn instance_position(instance: &Node) -> Option<(f64, f64, f64)> {
    let at = instance.find("at")?;
    let x = at.body().first()?.as_str()?.parse().ok()?;
    let y = at.body().get(1)?.as_str()?.parse().ok()?;
    let rotation = at
        .body()
        .get(2)
        .and_then(Node::as_str)
        .and_then(|value| value.parse().ok())
        .unwrap_or(0.0);
    Some((x, y, rotation))
}

/// `(mirror x|y)`: which axis the symbol is flipped across, if any.
fn instance_mirror(instance: &Node) -> Option<&'static str> {
    match instance
        .find("mirror")
        .and_then(|mirror| mirror.body().first())
        .and_then(Node::as_str)
    {
        Some("x") => Some("x"),
        Some("y") => Some("y"),
        _ => None,
    }
}

/// A symbol-local pin position in schematic millimetres. Library symbols are
/// y-up; the sheet is y-down, so the caller subtracts the transformed y.
fn transform(position: (f64, f64), rotation_deg: f64, mirror: Option<&str>) -> (f64, f64) {
    let (mut px, mut py) = position;
    match mirror {
        Some("x") => py = -py,
        Some("y") => px = -px,
        _ => {}
    }
    let (sin, cos) = rotation_deg.to_radians().sin_cos();
    (px * cos - py * sin, px * sin + py * cos)
}

fn collect_pins(node: &Node, out: &mut Vec<Pin>) {
    for child in node.body() {
        match child.head() {
            Some("pin") => {
                let Some(at) = child.find("at") else {
                    continue;
                };
                let Some(x) = at
                    .body()
                    .first()
                    .and_then(Node::as_str)
                    .and_then(|v| v.parse::<f64>().ok())
                else {
                    continue;
                };
                let Some(y) = at
                    .body()
                    .get(1)
                    .and_then(Node::as_str)
                    .and_then(|v| v.parse::<f64>().ok())
                else {
                    continue;
                };
                let Some(number) = child
                    .find("number")
                    .and_then(|number| number.body().first())
                    .and_then(Node::as_str)
                else {
                    continue;
                };
                out.push(Pin {
                    number: number.to_string(),
                    position: (x, y),
                });
            }
            Some("symbol") => collect_pins(child, out),
            _ => {}
        }
    }
}
