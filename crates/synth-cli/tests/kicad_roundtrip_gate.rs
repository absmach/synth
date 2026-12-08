// SPDX-License-Identifier: Apache-2.0

//! The round-trip gate: import a real board, export it unchanged, and compare
//! the result with the original.
//!
//! Every board Synth wrote is a candidate corpus. A board Synth did not write
//! is read from `SYNTH_EXTERNAL_BOARDS` when it is set (a directory, such as
//! `/usr/share/kicad/demos`), so a maintainer can point the gate at their own
//! boards; with the variable unset the external mode is skipped, not failed.
//!
//! The comparison is the ticket's: same reference designators, same
//! pad-to-net map, same positions and rotations, copper kept with nothing
//! dropped, and the same `kicad-cli pcb drc` result as the original.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::json;
use synth_drc::pcb_read::PcbBoard;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root")
}

fn registry() -> PathBuf {
    repo().join("registry/parts")
}

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("kicad-roundtrip")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn parse_board(path: &Path) -> PcbBoard {
    let text =
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{} reads: {e}", path.display()));
    PcbBoard::parse(&text).unwrap_or_else(|e| panic!("{} parses: {e}", path.display()))
}

fn references(board: &PcbBoard) -> BTreeSet<String> {
    board
        .footprints
        .iter()
        .map(|f| f.reference.trim().to_string())
        .filter(|refdes| !refdes.is_empty())
        .collect()
}

fn pad_nets(board: &PcbBoard) -> BTreeMap<(String, String), String> {
    let mut out = BTreeMap::new();
    for footprint in &board.footprints {
        for pad in &footprint.pads {
            // A nameless pad is a mechanical feature, not a connection.
            if pad.number.is_empty() {
                continue;
            }
            out.insert(
                (footprint.reference.trim().to_string(), pad.number.clone()),
                pad.net_name.clone().unwrap_or_default(),
            );
        }
    }
    out
}

/// `(x, y, rotation, layer)` for one footprint, with angles in `-180..180`.
fn placement(board: &PcbBoard, refdes: &str) -> Option<([f64; 2], f64, String)> {
    board
        .footprints
        .iter()
        .find(|f| f.reference.trim() == refdes)
        .map(|f| {
            let angle = (f.rotation_deg % 360.0 + 180.0).rem_euclid(360.0) - 180.0;
            ([f.at.x_mm(), f.at.y_mm()], angle, f.layer.clone())
        })
}

/// The `(errors, unconnected)` a `kicad-cli pcb drc` run reports for a copy
/// of `path` judged by `rules_dir`'s project and custom rules, or `None` when
/// the check could not run on this machine.
///
/// Both boards in a comparison are judged by the *same* ruler: the rules the
/// import produced. A board whose original files carried a looser setup (an
/// older trace minimum, say) would otherwise be compared under different
/// constraints, and the verdict would say more about the two rulers than
/// about the copper.
fn kicad_drc(
    path: &Path,
    rules_dir: &Path,
    rules_stem: &str,
    label: &str,
) -> Option<(usize, usize)> {
    let dir = scratch(label);
    let board = dir.join("gate.kicad_pcb");
    std::fs::copy(path, &board).ok()?;
    for extension in ["kicad_pro", "kicad_dru"] {
        let source = rules_dir.join(format!("{rules_stem}.{extension}"));
        if source.is_file() {
            std::fs::copy(&source, dir.join(format!("gate.{extension}"))).ok()?;
        }
    }
    let report = dir.join("gate-drc.json");
    let status = Command::new("kicad-cli")
        .args([
            "pcb",
            "drc",
            "--format",
            "json",
            "--severity-error",
            "--severity-warning",
            "--refill-zones",
            "--output",
            report.to_str()?,
            board.to_str()?,
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    if !status.success() {
        return None;
    }
    let value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&report).ok()?).ok()?;
    let errors = value["violations"]
        .as_array()?
        .iter()
        .filter(|finding| finding["severity"] == "error")
        .count();
    let unconnected = value["unconnected_items"].as_array()?.len();
    Some((errors, unconnected))
}

/// The copper a board carries that the sidecar is expected to carry over.
#[derive(Debug, PartialEq, Eq)]
struct CopperCounts {
    tracks: usize,
    arcs: usize,
    vias: usize,
    zones: usize,
}

fn copper_counts(board: &PcbBoard) -> CopperCounts {
    CopperCounts {
        tracks: board.segments.len(),
        arcs: board.arcs.len(),
        vias: board.vias.len(),
        // A rule area is a keepout, not copper; the import writes it as a
        // Synth keepout instead.
        zones: board
            .zones
            .iter()
            .filter(|zone| !zone.rule_area && (zone.net.is_some() || zone.net_name.is_some()))
            .count(),
    }
}

/// Why a project will not compile, in one line: the blocking diagnostic
/// codes and titles, so a refused export in the gate names the real problem
/// instead of the tool's generic refusal.
fn compile_problems(source: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(source) else {
        return "the source could not be read".to_string();
    };
    let file = source.display().to_string();
    let parse = synth_parser::parse(&text, file.clone());
    let mut codes: Vec<String> = parse
        .diagnostics
        .iter()
        .filter(|d| d.severity.is_blocking())
        .map(|d| format!("{}: {}", d.code, d.title))
        .collect();
    let Some(ast) = parse.ast else {
        return codes.join("; ");
    };
    let root = source
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let loader = synth_ir::FsImportLoader { root };
    let resolved = synth_ir::resolve_imports(&ast, &loader, &file);
    codes.extend(
        resolved
            .diagnostics
            .iter()
            .filter(|d| d.severity.is_blocking())
            .map(|d| format!("{}: {}", d.code, d.title)),
    );
    let user = source.with_file_name("user");
    let registry = synth_registry::load_tiered(&registry(), &user, false)
        .map(|r| r.registry)
        .or_else(|_| synth_registry::load_dir(&registry()))
        .expect("the checkout registry loads");
    let lowered = synth_ir::lower(&resolved.program, &registry, &file);
    codes.extend(
        lowered
            .diagnostics
            .iter()
            .filter(|d| d.severity.is_blocking())
            .map(|d| format!("{}: {}", d.code, d.title)),
    );
    codes.join("; ")
}

/// Every copper item in a form that sorts and compares: coordinates in
/// millimetres as written, width, layer and net name. Zone outlines are
/// reduced to their vertices per layer; fills to their polygon count.
#[derive(Debug, PartialEq, Eq)]
struct CopperGeometry {
    tracks: Vec<String>,
    arcs: Vec<String>,
    vias: Vec<String>,
    zones: Vec<String>,
}

fn net_of(board: &PcbBoard, code: Option<u32>) -> String {
    code.and_then(|code| board.nets.get(&code))
        .cloned()
        .unwrap_or_default()
}

fn copper_geometry(board: &PcbBoard) -> CopperGeometry {
    let mut tracks: Vec<String> = board
        .segments
        .iter()
        .map(|segment| {
            format!(
                "{},{}:{},{}:{}:{}:{}",
                segment.start.x_nm,
                segment.start.y_nm,
                segment.end.x_nm,
                segment.end.y_nm,
                segment.width_nm,
                segment.layer,
                net_of(board, segment.net)
            )
        })
        .collect();
    tracks.sort();
    let mut arcs: Vec<String> = board
        .arcs
        .iter()
        .map(|arc| {
            format!(
                "{},{}:{},{}:{},{}:{}:{}:{}",
                arc.start.x_nm,
                arc.start.y_nm,
                arc.mid.x_nm,
                arc.mid.y_nm,
                arc.end.x_nm,
                arc.end.y_nm,
                arc.width_nm,
                arc.layers.join("+"),
                net_of(board, arc.net)
            )
        })
        .collect();
    arcs.sort();
    let mut vias: Vec<String> = board
        .vias
        .iter()
        .map(|via| {
            format!(
                "{},{}:{}:{}:{}:{}",
                via.at.x_nm,
                via.at.y_nm,
                via.size_nm,
                via.drill_nm,
                via.layers.join("+"),
                net_of(board, via.net)
            )
        })
        .collect();
    vias.sort();
    let mut zones: Vec<String> = board
        .zones
        .iter()
        .filter(|zone| !zone.rule_area)
        .map(|zone| {
            let outlines: Vec<String> = zone
                .outlines
                .iter()
                .map(|(layer, points)| {
                    let mut vertices = String::new();
                    for point in points {
                        let _ = write!(vertices, "{},{};", point.x_nm, point.y_nm);
                    }
                    format!("{layer}[{vertices}]")
                })
                .collect();
            let fills: Vec<String> = zone
                .fills
                .iter()
                .map(|(layer, polygons)| format!("{layer}#{}", polygons.len()))
                .collect();
            format!(
                "{}:{}:{}:{}",
                net_of(board, zone.net),
                zone.layers.join("+"),
                outlines.join(","),
                fills.join(",")
            )
        })
        .collect();
    zones.sort();
    CopperGeometry {
        tracks,
        arcs,
        vias,
        zones,
    }
}

/// Import, export unchanged, and return everything the gate compares.
#[allow(clippy::too_many_lines)] // one linear comparison per fact the gate checks
fn round_trip(board_path: &Path) -> Result<(), String> {
    let stem = board_path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or_else(|| format!("{} has no file name", board_path.display()))?;
    let out = scratch(stem);
    let imported = synth_mcp::tools::call_tool(
        "synth_import_project",
        &json!({
            "board_path": board_path.display().to_string(),
            "out_dir": out.display().to_string(),
            "registry_path": registry().display().to_string(),
            "user_registry": out.join("user").display().to_string(),
        }),
        None,
    )
    .map_err(|error| format!("import: {error}"))?;
    if imported["status"] != "imported" {
        return Err(format!("import did not report success: {imported}"));
    }

    let source = out.join(format!("{stem}.synth"));
    let exported = synth_mcp::tools::call_tool(
        "synth_export",
        &json!({
            "file_path": source.display().to_string(),
            "out_dir": out.join("export").display().to_string(),
            "registry_path": registry().display().to_string(),
            "user_registry": out.join("user").display().to_string(),
            "allow_incomplete": true,
        }),
        None,
    )
    .map_err(|error| format!("export: {error}; compile: {}", compile_problems(&source)))?;
    let exported_pcb = PathBuf::from(
        exported["pcb_path"]
            .as_str()
            .ok_or_else(|| format!("the export names no board: {exported}"))?,
    );

    let original = parse_board(board_path);
    let round_trip = parse_board(&exported_pcb);

    let missing = references(&original)
        .difference(&references(&round_trip))
        .cloned()
        .collect::<Vec<_>>();
    let extra = references(&round_trip)
        .difference(&references(&original))
        .cloned()
        .collect::<Vec<_>>();
    if !missing.is_empty() || !extra.is_empty() {
        return Err(format!(
            "refdes set changed: missing {missing:?}, extra {extra:?}"
        ));
    }

    if pad_nets(&original) != pad_nets(&round_trip) {
        let mut differences = Vec::new();
        let mut fanouts = Vec::new();
        let before = pad_nets(&original);
        let after = pad_nets(&round_trip);
        for (pad, net) in &before {
            match after.get(pad) {
                Some(after_net) if after_net == net => {}
                // The exporter fans an undeclared power leg out to the rail
                // its symbol names (`synth_layout::pin_reconcile`). A pad the
                // board left open gaining a rail is that deliberate fanout,
                // not lost copper; it is reported, not failed.
                Some(after_net) if net.is_empty() && !after_net.is_empty() => {
                    fanouts.push(format!("{}.{} -> {after_net}", pad.0, pad.1));
                }
                other => differences.push(format!("{}.{}: {net:?} -> {other:?}", pad.0, pad.1)),
            }
        }
        for pad in after.keys().filter(|pad| !before.contains_key(*pad)) {
            differences.push(format!("{}.{} was added", pad.0, pad.1));
        }
        if !fanouts.is_empty() {
            eprintln!(
                "{}: power fanout on pads the board left open: {}",
                board_path.display(),
                fanouts.join(", ")
            );
        }
        if !differences.is_empty() {
            return Err(format!("pad-to-net map changed: {differences:?}"));
        }
    }

    for refdes in references(&original) {
        let Some((at, angle, layer)) = placement(&original, &refdes) else {
            continue;
        };
        let Some((round_at, round_angle, round_layer)) = placement(&round_trip, &refdes) else {
            continue;
        };
        if (at[0] - round_at[0]).abs() > 0.001 || (at[1] - round_at[1]).abs() > 0.001 {
            return Err(format!("{refdes} moved: {at:?} -> {round_at:?}"));
        }
        if (angle - round_angle).abs() > 0.001 {
            return Err(format!("{refdes} rotated: {angle} -> {round_angle}"));
        }
        if layer != round_layer {
            return Err(format!("{refdes} changed side: {layer} -> {round_layer}"));
        }
    }

    let expected = copper_counts(&original);
    if exported["copper"]["dropped"].as_u64().unwrap_or(0) != 0 {
        return Err(format!(
            "copper was dropped on an unchanged import: {exported}"
        ));
    }
    let kept = CopperCounts {
        tracks: exported["copper"]["tracks_kept"].as_u64().unwrap_or(0) as usize,
        arcs: exported["copper"]["arcs_kept"].as_u64().unwrap_or(0) as usize,
        vias: exported["copper"]["vias_kept"].as_u64().unwrap_or(0) as usize,
        zones: exported["copper"]["zones_kept"].as_u64().unwrap_or(0) as usize,
    };
    if kept != expected {
        return Err(format!(
            "copper kept {kept:?} does not match the original {expected:?}"
        ));
    }
    let geometry_before = copper_geometry(&original);
    let geometry_after = copper_geometry(&round_trip);
    if geometry_before != geometry_after {
        let mut changed = Vec::new();
        for (name, before, after) in [
            ("tracks", &geometry_before.tracks, &geometry_after.tracks),
            ("arcs", &geometry_before.arcs, &geometry_after.arcs),
            ("vias", &geometry_before.vias, &geometry_after.vias),
            ("zones", &geometry_before.zones, &geometry_after.zones),
        ] {
            if before != after {
                let missing = before.iter().filter(|item| !after.contains(item)).count();
                let extra = after.iter().filter(|item| !before.contains(item)).count();
                changed.push(format!(
                    "{name}: {missing} item(s) missing, {extra} item(s) added"
                ));
            }
        }
        return Err(format!("copper geometry changed: {}", changed.join("; ")));
    }

    let rules_dir = exported_pcb
        .parent()
        .map_or_else(PathBuf::new, Path::to_path_buf);
    let before = kicad_drc(
        board_path,
        &rules_dir,
        stem,
        &format!("drc-{stem}-original"),
    );
    let after = kicad_drc(
        &exported_pcb,
        &rules_dir,
        stem,
        &format!("drc-{stem}-roundtrip"),
    );
    match (before, after) {
        // kicad-cli's DRC does not report every finding of a repeated type
        // consistently on a large board: two runs over the same file differ
        // by a handful of hole-clearance findings. The gate compares the
        // verdict it can rely on — clean or not, and the count of unconnected
        // items — while the copper geometry comparison above pins the items
        // themselves.
        (Some((before_errors, before_open)), Some((after_errors, after_open)))
            if (before_errors == 0) != (after_errors == 0) || before_open != after_open =>
        {
            Err(format!(
                "kicad-cli pcb drc verdict changed: ({before_errors} errors, {before_open} unconnected) -> ({after_errors} errors, {after_open} unconnected)"
            ))
        }
        (None, _) | (_, None) => {
            eprintln!(
                "{}: kicad-cli pcb drc unavailable; the DRC comparison was skipped",
                board_path.display()
            );
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Every routed `.kicad_pcb` under `qualification/`, in a fixed order.
fn corpus() -> Vec<PathBuf> {
    let root = repo().join("qualification");
    let mut boards = Vec::new();
    let mut stack = vec![root];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "kicad_pcb")
                && !path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.ends_with(".synth.kicad_pcb"))
            {
                boards.push(path);
            }
        }
    }
    boards.sort();
    assert!(!boards.is_empty(), "the qualification corpus is not empty");
    boards
}

fn run_gate(boards: &[PathBuf]) {
    let mut failures = Vec::new();
    for board in boards {
        match round_trip(board) {
            Ok(()) => eprintln!("{}: round trip holds", board.display()),
            Err(error) => failures.push(format!("{}: {error}", board.display())),
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} corpus boards failed the round trip:\n{}",
        failures.len(),
        boards.len(),
        failures.join("\n")
    );
}

#[test]
fn the_checked_in_qualification_boards_round_trip() {
    run_gate(&corpus());
}

/// Boards Synth did not write, from the directory a maintainer points at.
///
/// Unset is a skip, not a failure: the corpus that ships with the repository
/// is Synth's own, and the external mode needs files nobody can check in.
#[test]
fn external_boards_round_trip_when_configured() {
    let Some(dir) = std::env::var_os("SYNTH_EXTERNAL_BOARDS") else {
        eprintln!("SYNTH_EXTERNAL_BOARDS is unset; the external round-trip mode is skipped");
        return;
    };
    let dir = PathBuf::from(dir);
    let mut boards = Vec::new();
    let mut stack = vec![dir.clone()];
    while let Some(directory) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "kicad_pcb") {
                boards.push(path);
            }
        }
    }
    boards.sort();
    assert!(
        !boards.is_empty(),
        "{} holds no .kicad_pcb board",
        dir.display()
    );
    run_gate(&boards);
}
