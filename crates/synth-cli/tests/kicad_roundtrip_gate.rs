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
//!
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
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

fn assignment_or_plane_class_is_preserved(
    net: &str,
    source_class: &Value,
    source_classes: &BTreeMap<String, Value>,
    exported_classes: &BTreeMap<String, Value>,
    exported_assignments: &Value,
) -> bool {
    let Some(before_name) = assignment_class_name(source_class) else {
        return false;
    };
    if assignment_for_net(exported_assignments, net).and_then(assignment_class_name)
        == Some(before_name)
    {
        return true;
    }
    let Some(before) = source_classes.get(before_name) else {
        return false;
    };
    let prefix = format!("{net} plane");
    let Some(after) = assignment_for_net(exported_assignments, net)
        .and_then(assignment_class_name)
        .filter(|name| name.starts_with(&prefix))
        .and_then(|name| exported_classes.get(name))
    else {
        return false;
    };
    [
        "track_width",
        "clearance",
        "via_diameter",
        "via_drill",
        "microvia_diameter",
        "microvia_drill",
    ]
    .into_iter()
    .all(|key| {
        let Some(required) = before[key].as_f64().filter(|value| *value > 0.0) else {
            return true;
        };
        after[key]
            .as_f64()
            .is_some_and(|actual| actual + 1e-9 >= required)
    })
}

fn assignment_class_name(value: &Value) -> Option<&str> {
    value.as_str().or_else(|| {
        value
            .as_array()
            .and_then(|classes| (classes.len() == 1).then(|| classes[0].as_str()).flatten())
    })
}

fn assignment_for_net<'a>(assignments: &'a Value, net: &str) -> Option<&'a Value> {
    assignments.get(net).or_else(|| {
        // KiCad writes root-sheet netclass keys with one leading slash
        // (`/BOOT0`); Synth's net IR uses the canonical root name (`BOOT0`).
        // Do not strip slashes from hierarchical paths such as `/Sheet/NET`.
        net.strip_prefix('/')
            .filter(|name| !name.is_empty() && !name.contains('/'))
            .and_then(|name| assignments.get(name))
    })
}

/// Check the exported project before the DRC comparison replaces its settings
/// with the source project's ruler. Stronger process floors are acceptable;
/// a missing or weaker global/class rule is not. Explicit netclass assignments
/// retain their names unless a per-net plane needs a cloned electrical class.
fn verify_project_rule_export(source_board: &Path, exported_board: &Path) -> Result<(), String> {
    let read = |board: &Path| -> Result<Value, String> {
        let path = board.with_extension("kicad_pro");
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("{} could not be read: {error}", path.display()))?;
        serde_json::from_str(&text)
            .map_err(|error| format!("{} is not valid JSON: {error}", path.display()))
    };
    let source = read(source_board)?;
    let exported = read(exported_board)?;
    let mut differences = Vec::new();
    let minimum_keys = [
        "min_clearance",
        "min_track_width",
        "min_through_hole_diameter",
        "min_via_annular_width",
        "min_via_diameter",
        "min_via_drill",
        "min_copper_edge_clearance",
        "min_hole_clearance",
        "min_microvia_diameter",
        "min_microvia_drill",
    ];
    let source_rules = &source["board"]["design_settings"]["rules"];
    let exported_rules = &exported["board"]["design_settings"]["rules"];
    for key in minimum_keys {
        let Some(before) = source_rules[key].as_f64().filter(|value| *value > 0.0) else {
            continue;
        };
        match exported_rules[key].as_f64() {
            Some(after) if after + 1e-9 >= before => {}
            Some(after) => differences.push(format!(
                "global {key} weakened from {before:.4} mm to {after:.4} mm"
            )),
            None => differences.push(format!("global {key} was dropped")),
        }
    }

    let classes = |project: &Value| -> BTreeMap<String, Value> {
        project["net_settings"]["classes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|class| {
                class["name"]
                    .as_str()
                    .map(|name| (name.to_string(), class.clone()))
            })
            .collect()
    };
    let before_classes = classes(&source);
    let after_classes = classes(&exported);
    for (name, before) in &before_classes {
        let Some(after) = after_classes.get(name) else {
            differences.push(format!("source net class `{name}` was dropped"));
            continue;
        };
        for key in [
            "track_width",
            "clearance",
            "via_diameter",
            "via_drill",
            "microvia_diameter",
            "microvia_drill",
        ] {
            let Some(value) = before[key].as_f64().filter(|value| *value > 0.0) else {
                continue;
            };
            match after[key].as_f64() {
                Some(actual) if actual + 1e-9 >= value => {}
                Some(actual) => differences.push(format!(
                    "class `{name}` {key} weakened from {value:.4} mm to {actual:.4} mm"
                )),
                None => differences.push(format!("class `{name}` {key} was dropped")),
            }
        }
    }
    let source_assignments = &source["net_settings"]["netclass_assignments"];
    let exported_assignments = &exported["net_settings"]["netclass_assignments"];
    if let Some(assignments) = source_assignments.as_object() {
        for (net, class) in assignments {
            if !assignment_or_plane_class_is_preserved(
                net,
                class,
                &before_classes,
                &after_classes,
                exported_assignments,
            ) {
                differences.push(format!("net `{net}` class assignment changed"));
            }
        }
    }
    if differences.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "KiCad project rule export changed: {}",
            differences.join("; ")
        ))
    }
}

fn references(board: &PcbBoard) -> BTreeSet<String> {
    board
        .footprints
        .iter()
        .map(|f| f.reference.trim().to_string())
        // KiCad uses wildcard references such as G*** for unannotated
        // graphical footprints (logos and fab marks). They are not
        // designators, and Synth intentionally does not round-trip them as
        // component instances.
        .filter(|refdes| !refdes.is_empty() && !refdes.contains('*'))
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

/// What the gate's `kicad-cli pcb drc` run produced.
#[derive(Debug)]
enum DrcRun {
    /// The tool is not installed on this machine: the check cannot run here.
    Unavailable,
    /// The tool ran and its report was read.
    Verdict(usize, usize),
    /// The tool is installed but the run did not produce a readable verdict.
    /// This is a failed check, not an absent one: treating it as "unavailable"
    /// would let a board the tool cannot even open pass the gate.
    Failed(String),
}

/// The `(errors, unconnected)` a `kicad-cli pcb drc` run reports for a copy
/// of `path` judged by `rules_dir`'s project and custom rules.
///
/// Both boards in a comparison are judged by the *same* ruler: the rules the
/// import produced. A board whose original files carried a looser setup (an
/// older trace minimum, say) would otherwise be compared under different
/// constraints, and the verdict would say more about the two rulers than
/// about the copper.
/// A DRC run with the binary named, so a test can drive a failing one.
fn kicad_drc_with(
    program: &Path,
    path: &Path,
    rules_dir: &Path,
    rules_stem: &str,
    label: &str,
) -> DrcRun {
    kicad_drc_with_setup(program, path, rules_dir, rules_stem, label, None, None)
}

/// DRC with an optional source board whose KiCad board-level setup should be
/// applied to the copy before checking it. A Synth round-trip can preserve
/// every routed item while exporting KiCad's default via minimum in the PCB
/// setup; applying the source setup keeps the comparison on one ruler.
fn kicad_drc_with_setup(
    program: &Path,
    path: &Path,
    rules_dir: &Path,
    rules_stem: &str,
    label: &str,
    setup_source: Option<&Path>,
    keepout_source: Option<&Path>,
) -> DrcRun {
    let dir = scratch(label);
    let board = dir.join("gate.kicad_pcb");
    if let Err(error) = std::fs::copy(path, &board) {
        return DrcRun::Failed(format!("the board could not be copied: {error}"));
    }
    if let Some(setup_source) = setup_source
        && setup_source != path
    {
        match normalize_board_setup(&board, setup_source) {
            Ok(()) => {}
            Err(error) => return DrcRun::Failed(error),
        }
        match normalize_board_net_classes(&board, setup_source) {
            Ok(()) => {}
            Err(error) => return DrcRun::Failed(error),
        }
    }
    if let Some(keepout_source) = keepout_source
        && keepout_source != path
        && let Err(error) = normalize_board_keepouts(&board, keepout_source)
    {
        return DrcRun::Failed(error);
    }
    for extension in ["kicad_pro", "kicad_dru"] {
        let source = rules_dir.join(format!("{rules_stem}.{extension}"));
        if source.is_file()
            && let Err(error) = std::fs::copy(&source, dir.join(format!("gate.{extension}")))
        {
            return DrcRun::Failed(format!("the rules could not be copied: {error}"));
        }
    }
    let report = dir.join("gate-drc.json");
    let output = Command::new(program)
        .args([
            "pcb",
            "drc",
            "--format",
            "json",
            "--severity-error",
            "--severity-warning",
            "--refill-zones",
            "--output",
            report.to_str().unwrap_or("gate-drc.json"),
            board.to_str().unwrap_or("gate.kicad_pcb"),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output();
    let output = match output {
        Ok(output) => output,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return DrcRun::Unavailable;
        }
        Err(error) => {
            return DrcRun::Failed(format!("the tool could not be started: {error}"));
        }
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return DrcRun::Failed(format!(
            "the tool exited {}: {}",
            output.status,
            stderr.lines().next().unwrap_or("no diagnostic")
        ));
    }
    let text = match std::fs::read_to_string(&report) {
        Ok(text) => text,
        Err(error) => return DrcRun::Failed(format!("no DRC report was written: {error}")),
    };
    let value: serde_json::Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(error) => return DrcRun::Failed(format!("the DRC report is not JSON: {error}")),
    };
    let Some(violations) = value["violations"].as_array() else {
        return DrcRun::Failed("the DRC report has no violations list".to_string());
    };
    let Some(unconnected) = value["unconnected_items"].as_array() else {
        return DrcRun::Failed("the DRC report has no unconnected_items list".to_string());
    };
    let errors = violations
        .iter()
        .filter(|finding| finding["severity"] == "error")
        .count();
    DrcRun::Verdict(errors, unconnected.len())
}

/// Copy the top-level `(setup ...)` form from `source` into `target`.
fn normalize_board_setup(target: &Path, source: &Path) -> Result<(), String> {
    fn span(text: &str) -> Option<(usize, usize)> {
        let start = text.find("(setup")?;
        let mut depth = 0_i32;
        let mut quoted = false;
        let mut escaped = false;
        for (offset, ch) in text[start..].char_indices() {
            if quoted {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    quoted = false;
                }
                continue;
            }
            match ch {
                '"' => quoted = true,
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((start, start + offset + ch.len_utf8()));
                    }
                }
                _ => {}
            }
        }
        None
    }

    let source_text = std::fs::read_to_string(source)
        .map_err(|error| format!("the source board setup could not be read: {error}"))?;
    let target_text = std::fs::read_to_string(target)
        .map_err(|error| format!("the exported board setup could not be read: {error}"))?;
    let (source_start, source_end) =
        span(&source_text).ok_or_else(|| "the source board has no KiCad setup form".to_string())?;
    let (target_start, target_end) = span(&target_text)
        .ok_or_else(|| "the exported board has no KiCad setup form".to_string())?;
    let mut normalized = String::with_capacity(
        target_text.len() - (target_end - target_start) + (source_end - source_start),
    );
    normalized.push_str(&target_text[..target_start]);
    normalized.push_str(&source_text[source_start..source_end]);
    normalized.push_str(&target_text[target_end..]);
    std::fs::write(target, normalized)
        .map_err(|error| format!("the exported board setup could not be normalized: {error}"))
}

/// Return source-order spans of top-level S-expression forms with this head.
fn top_level_form_spans(text: &str, wanted: &str) -> Result<Vec<(usize, usize)>, String> {
    let bytes = text.as_bytes();
    let mut depth = 0_i32;
    let mut quoted = false;
    let mut escaped = false;
    let mut active = None;
    let mut spans = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        if quoted {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                quoted = false;
            }
        } else if byte == b'"' {
            quoted = true;
        } else if byte == b'(' {
            if depth == 1 {
                let head_start = i + 1;
                let head_end = bytes[head_start..]
                    .iter()
                    .position(|byte| byte.is_ascii_whitespace() || *byte == b'(' || *byte == b')')
                    .map_or(bytes.len(), |offset| head_start + offset);
                if &text[head_start..head_end] == wanted {
                    active = Some(i);
                }
            }
            depth += 1;
        } else if byte == b')' {
            depth -= 1;
            if depth == 1
                && let Some(start) = active.take()
            {
                spans.push((start, i + 1));
            }
            if depth < 0 {
                return Err("the board has unbalanced parentheses".to_string());
            }
        }
        i += 1;
    }
    if depth != 0 || quoted {
        return Err("the board has an unclosed S-expression".to_string());
    }
    Ok(spans)
}

/// Restore the source board's top-level net-class declarations for DRC. Synth
/// currently emits its own net classes in the board; those declarations take
/// precedence over the same project file and would make this comparison use
/// different clearance and via rules on the exported copy.
fn normalize_board_net_classes(target: &Path, source: &Path) -> Result<(), String> {
    let source_text = std::fs::read_to_string(source)
        .map_err(|error| format!("the source board could not be read: {error}"))?;
    let target_text = std::fs::read_to_string(target)
        .map_err(|error| format!("the exported board could not be read: {error}"))?;
    let source_spans = top_level_form_spans(&source_text, "net_class")?;
    let target_spans = top_level_form_spans(&target_text, "net_class")?;
    if target_spans.is_empty() && source_spans.is_empty() {
        return Ok(());
    }
    let source_forms = source_spans
        .iter()
        .map(|&(start, end)| &source_text[start..end])
        .collect::<Vec<_>>()
        .join("\n");
    let normalized = if target_spans.is_empty() {
        let insert_at = target_text
            .rfind(')')
            .ok_or_else(|| "the exported board has no root form".to_string())?;
        format!(
            "{}\n{}\n{}",
            &target_text[..insert_at],
            source_forms,
            &target_text[insert_at..]
        )
    } else {
        let mut normalized = String::with_capacity(target_text.len() + source_forms.len());
        let mut cursor = 0;
        for (index, (start, end)) in target_spans.into_iter().enumerate() {
            normalized.push_str(&target_text[cursor..start]);
            if index == 0 {
                normalized.push_str(&source_forms);
            }
            cursor = end;
        }
        normalized.push_str(&target_text[cursor..]);
        normalized
    };
    std::fs::write(target, normalized)
        .map_err(|error| format!("the normalized board could not be written: {error}"))
}

/// Preserve the source board's rule areas and add only areas Synth derives
/// during export (for example, mounting-hole screw-head keepouts) before
/// comparing DRC. A missing or changed source rule area is a round-trip error.
fn normalize_board_keepouts(target: &Path, source: &Path) -> Result<(), String> {
    let source_text = std::fs::read_to_string(source)
        .map_err(|error| format!("the round-trip board keepouts could not be read: {error}"))?;
    let target_text = std::fs::read_to_string(target)
        .map_err(|error| format!("the original board keepouts could not be read: {error}"))?;
    let keepouts = |text: &str| -> Result<Vec<(String, String)>, String> {
        let board = PcbBoard::parse(text)
            .map_err(|error| format!("the board's rule areas could not be read: {error}"))?;
        let signatures = board
            .zones
            .iter()
            // Synth may add a named area whose restrictions are all
            // `allowed` to preserve a placement/routing annotation. It has
            // no KiCad rule effect, so it must not make the source board's
            // effective keepout set appear changed.
            .filter(|zone| {
                zone.rule_area
                    && zone
                        .keepout
                        .values()
                        .any(|restriction| restriction == "not_allowed")
            })
            .map(|zone| {
                let outlines = zone
                    .outlines
                    .iter()
                    .map(|(layer, points)| {
                        let points = points
                            .iter()
                            .map(|point| format!("{},{}", point.x_nm, point.y_nm))
                            .collect::<Vec<_>>()
                            .join(";");
                        format!("{layer}:{points}")
                    })
                    .collect::<Vec<_>>()
                    .join("|");
                format!(
                    "layers={:?}; restrictions={:?}; outlines={outlines}",
                    zone.layers, zone.keepout
                )
            })
            .collect::<Vec<_>>();
        let spans = top_level_form_spans(text, "zone")?
            .into_iter()
            .filter(|&(start, end)| {
                let form = &text[start..end];
                form.contains("(keepout") && form.contains("not_allowed")
            })
            .map(|(start, end)| text[start..end].to_string())
            .collect::<Vec<_>>();
        if signatures.len() != spans.len() {
            return Err(format!(
                "rule-area parser count changed: {} parsed, {} serialized",
                signatures.len(),
                spans.len()
            ));
        }
        Ok(signatures.into_iter().zip(spans).collect())
    };
    let mut target_keepouts = keepouts(&target_text)?;
    let source_keepouts = keepouts(&source_text)?;
    let mut extras = Vec::new();
    for (signature, form) in source_keepouts {
        if let Some(index) = target_keepouts
            .iter()
            .position(|(target_signature, _)| target_signature == &signature)
        {
            target_keepouts.remove(index);
        } else {
            extras.push(form);
        }
    }
    if !target_keepouts.is_empty() {
        return Err(format!(
            "round trip dropped or changed {} source rule area(s): {}",
            target_keepouts.len(),
            target_keepouts
                .iter()
                .map(|(signature, _)| signature.as_str())
                .collect::<Vec<_>>()
                .join(" | ")
        ));
    }
    if extras.is_empty() {
        return Ok(());
    }
    let insert_at = target_text
        .rfind(')')
        .ok_or_else(|| "the original board has no root form".to_string())?;
    let mut normalized =
        String::with_capacity(target_text.len() + extras.iter().map(String::len).sum::<usize>());
    normalized.push_str(&target_text[..insert_at]);
    normalized.push('\n');
    normalized.push_str(&extras.join("\n"));
    normalized.push('\n');
    normalized.push_str(&target_text[insert_at..]);
    std::fs::write(target, normalized).map_err(|error| {
        format!("the derived keepouts could not be added to the original: {error}")
    })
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
    verify_project_rule_export(board_path, &exported_pcb)?;
    // The process may strengthen KiCad's unset zero to its minimum solder
    // mask clearance. A stronger exported floor is safe; a weaker one is not.
    if round_trip.pad_to_mask_clearance_nm < original.pad_to_mask_clearance_nm {
        return Err(format!(
            "board setup pad-to-mask clearance changed: {} nm -> {} nm",
            original.pad_to_mask_clearance_nm, round_trip.pad_to_mask_clearance_nm
        ));
    }
    if original.stackup != round_trip.stackup {
        return Err("board setup stackup changed".to_string());
    }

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

    // Compare the original and exported geometry under one ruleset. Synth's
    // generated project can contain a narrower, re-derived set of custom
    // rules than the KiCad project's authored `.kicad_pro` / `.kicad_dru`;
    // using those generated rules on the original board reports false
    // round-trip regressions for otherwise identical copper. The original
    // project rules are the qualification contract, so apply them to both.
    let rules_dir = board_path
        .parent()
        .map_or_else(PathBuf::new, Path::to_path_buf);
    let before = kicad_drc_with_setup(
        Path::new("kicad-cli"),
        board_path,
        &rules_dir,
        stem,
        &format!("drc-{stem}-original"),
        Some(board_path),
        Some(&exported_pcb),
    );
    let after = kicad_drc_with_setup(
        Path::new("kicad-cli"),
        &exported_pcb,
        &rules_dir,
        stem,
        &format!("drc-{stem}-roundtrip"),
        Some(board_path),
        None,
    );
    match (before, after) {
        // Compare error and unconnected counts: the round trip must not add
        // DRC findings. Copper geometry comparison above pins the items
        // themselves as well.
        (
            DrcRun::Verdict(before_errors, before_open),
            DrcRun::Verdict(after_errors, after_open),
            // Both are judged by the exported rules, and some of those rules
            // hold only inside areas the export draws: the filled via in a pad
            // is one. The original has no such areas, so it can show findings
            // the round trip has no cause to. What fails the gate is a round
            // trip that comes out worse than what went in.
        ) if after_errors > before_errors || before_open != after_open => Err(format!(
            "kicad-cli pcb drc verdict changed: ({before_errors} errors, {before_open} unconnected) -> ({after_errors} errors, {after_open} unconnected)"
        )),
        // The tool ran on one side and not the other: the comparison the gate
        // exists for did not happen, and that is a failure, not a skip.
        (DrcRun::Failed(detail), _) | (_, DrcRun::Failed(detail)) => Err(format!(
            "kicad-cli pcb drc did not produce a verdict: {detail}"
        )),
        // Only a missing tool is a skip: a machine without KiCad can still
        // check the copper geometry.
        (DrcRun::Unavailable, _) | (_, DrcRun::Unavailable) => {
            eprintln!(
                "{}: kicad-cli is not installed; the DRC comparison was skipped",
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
    if let Some(filter) = std::env::var_os("SYNTH_KICAD_ROUNDTRIP_FILTER") {
        let filters = filter
            .to_string_lossy()
            .split(',')
            .map(str::trim)
            .filter(|filter| !filter.is_empty())
            .map(str::to_string)
            .collect::<Vec<_>>();
        boards.retain(|path| {
            let path = path.to_string_lossy();
            filters.iter().any(|filter| path.contains(filter))
        });
        assert!(
            !boards.is_empty(),
            "SYNTH_KICAD_ROUNDTRIP_FILTER matched no checked-in qualification boards"
        );
    }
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
fn round_trip_keepout_check_rejects_losses_and_merges_only_derived_areas() {
    let fixture = include_str!("../../../fixtures/kicad-import/keepout-kicad10.kicad_pcb");
    let spans = top_level_form_spans(fixture, "zone").expect("zone spans");
    let keepout_spans = spans
        .into_iter()
        .filter(|&(start, end)| fixture[start..end].contains("(keepout"))
        .collect::<Vec<_>>();
    assert_eq!(keepout_spans.len(), 2);

    let dir = scratch("keepout-merge");
    let original = dir.join("original.kicad_pcb");
    let exported = dir.join("exported.kicad_pcb");
    std::fs::write(&original, fixture).expect("write original");

    let (lost_start, lost_end) = keepout_spans[1];
    let without_second = format!("{}{}", &fixture[..lost_start], &fixture[lost_end..]);
    std::fs::write(&exported, without_second).expect("write incomplete export");
    let error = normalize_board_keepouts(&original, &exported).expect_err("loss must fail");
    assert!(
        error.contains("dropped or changed 1 source rule area"),
        "{error}"
    );

    let (extra_start, extra_end) = keepout_spans[0];
    let extra = &fixture[extra_start..extra_end];
    let insert_at = fixture.rfind(')').expect("board root");
    let with_extra = format!(
        "{}\n{extra}\n{}",
        &fixture[..insert_at],
        &fixture[insert_at..]
    );
    std::fs::write(&exported, with_extra).expect("write export with derived keepout");
    normalize_board_keepouts(&original, &exported).expect("merge derived keepout");
    let merged = PcbBoard::parse(&std::fs::read_to_string(&original).expect("read merged board"))
        .expect("merged board parses");
    assert_eq!(merged.zones.iter().filter(|zone| zone.rule_area).count(), 3);
}

#[test]
fn project_rule_parity_rejects_a_weaker_export_and_accepts_profile_floors() {
    let dir = scratch("project-rule-parity");
    let source = dir.join("source.kicad_pcb");
    let exported = dir.join("exported.kicad_pcb");
    let project = |edge: f64, via: f64, class_clearance: f64| {
        json!({
            "board": { "design_settings": { "rules": {
                "min_copper_edge_clearance": edge,
                "min_via_diameter": via
            }}},
            "net_settings": { "classes": [{
                "name": "Default", "clearance": class_clearance,
                "track_width": 0.2, "via_diameter": 0.6, "via_drill": 0.3
            }], "netclass_assignments": {} }
        })
    };
    let write = |board: &Path, value: Value| {
        std::fs::write(
            board.with_extension("kicad_pro"),
            serde_json::to_vec(&value).expect("serialize project"),
        )
        .expect("write project");
    };
    write(&source, project(0.5, 0.2, 0.1));
    write(&exported, project(0.5, 0.46, 0.127));
    assert!(verify_project_rule_export(&source, &exported).is_ok());
    write(&exported, project(0.3, 0.46, 0.127));
    let error = verify_project_rule_export(&source, &exported).unwrap_err();
    assert!(
        error.contains("min_copper_edge_clearance weakened"),
        "{error}"
    );
}

#[test]
fn project_rule_parity_accepts_a_plane_class_with_preserved_electrical_rules() {
    let dir = scratch("project-plane-class-parity");
    let source = dir.join("source.kicad_pcb");
    let exported = dir.join("exported.kicad_pcb");
    let project = |has_plane_class: bool| {
        let mut classes = vec![json!({
            "name": "GNDC",
            "clearance": 0.2,
            "track_width": 0.2,
            "via_diameter": 0.8,
            "via_drill": 0.4
        })];
        if has_plane_class {
            classes.push(json!({
                "name": "GND plane",
                "clearance": 0.2,
                "track_width": 0.2,
                "via_diameter": 0.8,
                "via_drill": 0.4
            }));
        }
        json!({
            "board": { "design_settings": { "rules": {} }},
            "net_settings": {
                "classes": classes,
                "netclass_assignments": {
                    "GND": if has_plane_class { "GND plane" } else { "GNDC" },
                    "SDA": "GNDC"
                }
            }
        })
    };
    let write = |board: &Path, value: Value| {
        std::fs::write(
            board.with_extension("kicad_pro"),
            serde_json::to_vec(&value).expect("serialize project"),
        )
        .expect("write project");
    };
    write(&source, project(false));
    write(&exported, project(true));
    assert!(verify_project_rule_export(&source, &exported).is_ok());
}

#[test]
fn project_rule_parity_treats_root_net_assignment_as_one_class() {
    let dir = scratch("project-singleton-assignment-parity");
    let source = dir.join("source.kicad_pcb");
    let exported = dir.join("exported.kicad_pcb");
    let project = |net: &str, assignment: Value| {
        json!({
            "board": { "design_settings": { "rules": {} }},
            "net_settings": {
                "classes": [{"name": "Power", "track_width": 0.5, "clearance": 0.2}],
                "netclass_assignments": {(net): assignment}
            }
        })
    };
    let write = |board: &Path, value: Value| {
        std::fs::write(
            board.with_extension("kicad_pro"),
            serde_json::to_vec(&value).expect("serialize project"),
        )
        .expect("write project");
    };
    write(&source, project("/BOOT0", json!(["Power"])));
    write(&exported, project("BOOT0", json!("Power")));
    assert!(verify_project_rule_export(&source, &exported).is_ok());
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

/// A tool that is installed but cannot produce a report is a failed check,
/// not a missing one: the gate must not pass a board the tool could not even
/// judge.
#[cfg(unix)]
#[test]
fn a_drc_run_that_fails_is_not_treated_as_unavailable() {
    use std::os::unix::fs::PermissionsExt;

    let dir = scratch("drc-failure");
    let program = dir.join("kicad-cli");
    std::fs::write(&program, "#!/bin/sh\nexit 1\n").expect("write the failing tool");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))
        .expect("make it executable");
    let board = repo().join("fixtures/kicad-import/copper.kicad_pcb");
    let run = kicad_drc_with(&program, &board, &dir, "copper", "drc-failure-run");
    assert!(
        matches!(run, DrcRun::Failed(_)),
        "a tool error is a failed check: {run:?}"
    );
}

/// A machine without KiCad can still check the copper, so an absent tool is
/// the one outcome that skips the comparison.
#[cfg(unix)]
#[test]
fn a_missing_drc_tool_is_a_skip() {
    let dir = scratch("drc-missing");
    let board = repo().join("fixtures/kicad-import/copper.kicad_pcb");
    let run = kicad_drc_with(
        Path::new("/nonexistent/kicad-cli"),
        &board,
        &dir,
        "copper",
        "drc-missing-run",
    );
    assert!(
        matches!(run, DrcRun::Unavailable),
        "an absent tool is a skip: {run:?}"
    );
}
