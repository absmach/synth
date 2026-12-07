// SPDX-License-Identifier: Apache-2.0

//! Import an existing KiCad project into Synth source.
//!
//! The inverse of the rest of this crate: instead of writing KiCad files, it
//! reads a `.kicad_pcb` (and optionally a `.kicad_sch`) through the read-only
//! reader in `synth-drc`, maps each footprint to a registry part, and writes a
//! `.synth` project that a normal export turns back into the same board.
//!
//! One function, [`import_kicad_project`], is the whole import. The CLI
//! command and the MCP tool are thin wrappers that resolve the registry and
//! print or return the same [`ImportReport`]; neither holds import logic.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};
use synth_diagnostics::{Diagnostic, DiagnosticBuilder, Location, Severity, Span};
use synth_drc::pcb_read::{Footprint, PcbBoard};

/// Suffix of the import report written beside the source.
pub const IMPORT_REPORT_SUFFIX: &str = ".import-report.json";

/// Why an import could not start or could not finish.
#[derive(Debug, thiserror::Error)]
pub enum ProjectImportError {
    /// The input is not a readable KiCad board. Never treated as an empty one.
    #[error("E-SYNTH-IMPORT-001: `{file}` is not a readable KiCad board: {detail}")]
    NotABoard { file: String, detail: String },
    /// The output directory already holds something. The import never
    /// overwrites work.
    #[error(
        "E-SYNTH-IMPORT-002: output directory `{dir}` is not empty; choose an empty directory or remove it first"
    )]
    OutputNotEmpty { dir: String },
    /// A footprint's part is not in the registry and no part could be made
    /// from it.
    #[error("E-SYNTH-IMPORT-003: footprint `{footprint}` on `{refdes}` matches no registry part")]
    UnmatchedPart { refdes: String, footprint: String },
    #[error("E-SYNTH-IMPORT-001: cannot write `{path}`: {detail}")]
    Write { path: String, detail: String },
}

impl ProjectImportError {
    /// The stable diagnostic code this failure is reported under.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::OutputNotEmpty { .. } => "E-SYNTH-IMPORT-002",
            Self::UnmatchedPart { .. } => "E-SYNTH-IMPORT-003",
            Self::NotABoard { .. } | Self::Write { .. } => "E-SYNTH-IMPORT-001",
        }
    }
}

/// One imported component, as it was matched.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportedPart {
    pub refdes: String,
    pub part: String,
    pub kind: String,
    pub value: String,
    pub footprint: String,
    /// How the registry match was made: `lcsc`, `mpn`, `footprint_value`,
    /// `footprint`, or `generated` for a part the import had to make.
    pub matched_by: String,
}

/// One thing the import skipped or could not map exactly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkippedItem {
    /// The object kind, e.g. `footprint`, `pad`, `stackup`.
    pub what: String,
    /// The object's name, when it has one.
    pub name: String,
    /// Why it was skipped and what it means for the result.
    pub detail: String,
}

/// What one import did: files, parts, and everything it could not carry over.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportReport {
    pub status: String,
    /// The input board path.
    pub board: String,
    pub board_name: String,
    pub layers: u32,
    pub nets: usize,
    /// The `.synth` source written.
    pub source_path: String,
    /// The import report itself.
    pub report_path: String,
    pub files_written: Vec<String>,
    pub parts: Vec<ImportedPart>,
    pub parts_matched: usize,
    pub parts_generated: usize,
    pub skipped: Vec<SkippedItem>,
    pub diagnostics: Vec<Diagnostic>,
}

impl ImportReport {
    fn empty(board: &Path, board_name: &str) -> Self {
        Self {
            status: "imported".to_string(),
            board: board.display().to_string(),
            board_name: board_name.to_string(),
            layers: 0,
            nets: 0,
            source_path: String::new(),
            report_path: String::new(),
            files_written: Vec::new(),
            parts: Vec::new(),
            parts_matched: 0,
            parts_generated: 0,
            skipped: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    fn warn(&mut self, code: &str, what: &str, name: &str, detail: impl Into<String>) {
        let detail = detail.into();
        self.skipped.push(SkippedItem {
            what: what.to_string(),
            name: name.to_string(),
            detail: detail.clone(),
        });
        self.diagnostics.push(
            DiagnosticBuilder::new(code, Severity::Warning, detail)
                .location(Location::from_span(self.board.clone(), Span::new(0, 0)))
                .build(),
        );
    }
}

/// An import request. The surfaces resolve the registry; this owns the work.
#[derive(Debug)]
pub struct ProjectImportRequest<'a> {
    pub board: &'a Path,
    pub out_dir: &'a Path,
    pub registry: &'a synth_registry::Registry,
    /// Where generated parts are written. Defaults to `SYNTH_USER_REGISTRY_DIR`
    /// or, when that is unset, `<out>/parts`.
    pub user_registry: Option<&'a Path>,
}

/// Import a KiCad board into a Synth project directory.
///
/// # Errors
/// Returns [`ProjectImportError`] when the input is not a readable board, the
/// output directory is not empty, or a part cannot be placed in the registry.
pub fn import_kicad_project(
    request: &ProjectImportRequest<'_>,
) -> Result<ImportReport, ProjectImportError> {
    let text =
        std::fs::read_to_string(request.board).map_err(|e| ProjectImportError::NotABoard {
            file: request.board.display().to_string(),
            detail: e.to_string(),
        })?;
    let board = PcbBoard::parse(&text).map_err(|e| ProjectImportError::NotABoard {
        file: request.board.display().to_string(),
        detail: e.to_string(),
    })?;
    let stem = request
        .board
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("board")
        .to_string();
    let board_name = stem.replace([' ', '-', '.'], "_");
    let mut report = ImportReport::empty(request.board, &board_name);

    let layers = board.copper_layers().len();
    if layers == 0 {
        return Err(ProjectImportError::NotABoard {
            file: request.board.display().to_string(),
            detail: "the board declares no copper layers".to_string(),
        });
    }
    report.layers = u32::try_from(layers).unwrap_or(u32::MAX);

    refuse_occupied(request.out_dir)?;
    std::fs::create_dir_all(request.out_dir).map_err(|e| ProjectImportError::Write {
        path: request.out_dir.display().to_string(),
        detail: e.to_string(),
    })?;

    let matched = match_parts(&board, request.registry, &mut report)?;

    let source = render_source(&board, &board_name, &matched, &mut report);
    report.nets = matched.nets.len();

    let source_path = request.out_dir.join(format!("{stem}.synth"));
    write_file(&source_path, source.as_bytes())?;
    report.source_path = source_path.display().to_string();
    report.files_written.push(report.source_path.clone());

    report.report_path = request
        .out_dir
        .join(format!("{stem}{IMPORT_REPORT_SUFFIX}"))
        .display()
        .to_string();
    report.files_written.push(report.report_path.clone());
    let report_json =
        serde_json::to_string_pretty(&report).map_err(|e| ProjectImportError::Write {
            path: report.report_path.clone(),
            detail: e.to_string(),
        })?;
    write_file(Path::new(&report.report_path), report_json.as_bytes())?;

    Ok(report)
}

fn refuse_occupied(out_dir: &Path) -> Result<(), ProjectImportError> {
    if !out_dir.exists() {
        return Ok(());
    }
    if !out_dir.is_dir() {
        return Err(ProjectImportError::OutputNotEmpty {
            dir: out_dir.display().to_string(),
        });
    }
    let occupied = std::fs::read_dir(out_dir)
        .map_err(|e| ProjectImportError::Write {
            path: out_dir.display().to_string(),
            detail: e.to_string(),
        })?
        .next()
        .is_some();
    if occupied {
        return Err(ProjectImportError::OutputNotEmpty {
            dir: out_dir.display().to_string(),
        });
    }
    Ok(())
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), ProjectImportError> {
    std::fs::write(path, bytes).map_err(|e| ProjectImportError::Write {
        path: path.display().to_string(),
        detail: e.to_string(),
    })
}

/// The parts and pad-to-net binding the source will be written from.
struct MatchedBoard<'a> {
    /// The parts to write, in board order.
    parts: Vec<MatchedPart<'a>>,
    /// `net name -> [(refdes, pin name)]`, sorted.
    nets: BTreeMap<String, Vec<(String, String)>>,
}

struct MatchedPart<'a> {
    footprint: &'a Footprint,
    part_id: String,
    kind: String,
}

fn match_parts<'a>(
    board: &'a PcbBoard,
    registry: &'a synth_registry::Registry,
    report: &mut ImportReport,
) -> Result<MatchedBoard<'a>, ProjectImportError> {
    let mut matched = MatchedBoard {
        parts: Vec::new(),
        nets: BTreeMap::new(),
    };
    let mut seen_refdes: BTreeSet<String> = BTreeSet::new();

    for footprint in &board.footprints {
        let refdes = footprint.reference.trim().to_string();
        if refdes.is_empty() {
            report.warn(
                "W-SYNTH-IMPORT-005",
                "footprint",
                &footprint.lib_id,
                "footprint has no Reference property; it was not imported",
            );
            continue;
        }
        if !is_identifier(&refdes) {
            report.warn(
                "W-SYNTH-IMPORT-005",
                "footprint",
                &refdes,
                format!(
                    "reference `{refdes}` is not a valid Synth identifier; it was not imported"
                ),
            );
            continue;
        }
        if !seen_refdes.insert(refdes.clone()) {
            report.warn(
                "W-SYNTH-IMPORT-005",
                "footprint",
                &refdes,
                "duplicate reference designator; only the first footprint was imported",
            );
            continue;
        }

        let Some((part, matched_by)) = find_part(footprint, registry) else {
            return Err(ProjectImportError::UnmatchedPart {
                refdes,
                footprint: footprint.lib_id.clone(),
            });
        };
        let kind = part.kind.clone();
        let part_id = part.id.as_str().to_string();
        report.parts_matched += 1;
        report.parts.push(ImportedPart {
            refdes: refdes.clone(),
            part: part_id.clone(),
            kind: kind.clone(),
            value: footprint.value.clone(),
            footprint: footprint.lib_id.clone(),
            matched_by: matched_by.to_string(),
        });

        // Pad number to pin name. A registry part names its pins; the board
        // names its pads by number. Two pads with the same number are one
        // electrical pin.
        let mut number_to_name: BTreeMap<String, String> = BTreeMap::new();
        for pin in &part.pins {
            number_to_name
                .entry(pin.number.0.clone())
                .or_insert_with(|| pin.name.clone());
        }
        let mut missing: BTreeSet<String> = BTreeSet::new();
        for pad in &footprint.pads {
            let Some(net) = pad.net_name.as_deref().filter(|n| !n.is_empty()) else {
                continue;
            };
            let Some(pin_name) = number_to_name.get(&pad.number) else {
                missing.insert(pad.number.clone());
                continue;
            };
            if !is_identifier(pin_name) {
                missing.insert(pad.number.clone());
                continue;
            }
            matched
                .nets
                .entry(net.to_string())
                .or_default()
                .push((refdes.clone(), pin_name.clone()));
        }
        for number in missing {
            report.warn(
                "W-SYNTH-IMPORT-005",
                "pad",
                &format!("{refdes}.{number}"),
                format!(
                    "`{}` pad `{number}` is not a pin of part `{part_id}`; its net was not imported",
                    footprint.lib_id
                ),
            );
        }
        matched.parts.push(MatchedPart {
            footprint,
            part_id,
            kind,
        });
    }

    for endpoints in matched.nets.values_mut() {
        endpoints.sort();
        endpoints.dedup();
    }
    Ok(matched)
}

/// Match a footprint to a registry part by LCSC, MPN, part id plus footprint,
/// then footprint alone.
fn find_part<'a>(
    footprint: &Footprint,
    registry: &'a synth_registry::Registry,
) -> Option<(&'a synth_registry::Part, &'static str)> {
    if let Some(code) = property_any(footprint, &["LCSC", "LCSC Part", "LCSC Part #"])
        && let Some(part) = find_by(registry, |p| {
            p.lcsc_pn
                .as_deref()
                .is_some_and(|v| v.eq_ignore_ascii_case(&code))
        })
    {
        return Some((part, "lcsc"));
    }
    if let Some(mpn) = property_any(footprint, &["MPN", "Manufacturer Part Number"])
        && let Some(part) = find_by(registry, |p| {
            p.mpn
                .as_deref()
                .is_some_and(|v| v.eq_ignore_ascii_case(&mpn))
        })
    {
        return Some((part, "mpn"));
    }
    // The Synth exporter writes the source value into the Value property, and
    // a source that names no value leaves the part id there. That makes
    // "footprint plus value" an exact key for a Synth-made board.
    if let Some(part) = registry.lookup(footprint.value.trim())
        && part
            .kicad_footprint
            .as_deref()
            .is_some_and(|f| f.eq_ignore_ascii_case(&footprint.lib_id))
    {
        return Some((part, "footprint_value"));
    }
    let candidates: Vec<&synth_registry::Part> = registry
        .iter()
        .filter(|(_, p)| {
            p.kicad_footprint
                .as_deref()
                .is_some_and(|f| f.eq_ignore_ascii_case(&footprint.lib_id))
        })
        .map(|(_, p)| p)
        .collect();
    if candidates.len() == 1 {
        return Some((candidates[0], "footprint"));
    }
    None
}

fn find_by(
    registry: &synth_registry::Registry,
    predicate: impl Fn(&synth_registry::Part) -> bool,
) -> Option<&synth_registry::Part> {
    let mut candidates: Vec<&synth_registry::Part> = registry
        .iter()
        .filter(|(_, part)| predicate(part))
        .map(|(_, part)| part)
        .collect();
    candidates.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
    candidates.first().copied()
}

fn property_any(footprint: &Footprint, names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| {
        footprint
            .properties
            .get(*name)
            .map(|v| v.trim())
            .filter(|v| !v.is_empty())
            .map(ToString::to_string)
    })
}

fn render_source(
    board: &PcbBoard,
    board_name: &str,
    matched: &MatchedBoard<'_>,
    report: &mut ImportReport,
) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "// Imported from `{}` by `synth import kicad`.",
        report.board
    );
    let _ = writeln!(
        out,
        "// {} components, {} nets. The import report names everything it could not carry across.",
        matched.parts.len(),
        matched.nets.len()
    );
    let _ = writeln!(out, "board \"{board_name}\" {{");
    let _ = writeln!(out, "  layers {}", report.layers);

    for part in &matched.parts {
        out.push('\n');
        let value = if part.footprint.value.trim().is_empty() {
            String::new()
        } else {
            format!(" value \"{}\"", escape(&part.footprint.value))
        };
        let _ = writeln!(
            out,
            "  component {}: {} \"{}\"{value}",
            part.footprint.reference.trim(),
            part.kind,
            part.part_id
        );
    }

    for (net, endpoints) in &matched.nets {
        if endpoints.is_empty() {
            continue;
        }
        let _ = writeln!(out);
        let list = endpoints
            .iter()
            .map(|(refdes, pin)| format!("{refdes}.{pin}"))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(out, "  net \"{}\" {{ {list} }}", escape(net));
    }

    // Declared nets nothing on the board touches cannot be represented as
    // pad membership; keep them as empty rails so names survive.
    for net in board.net_names() {
        if net.is_empty() || matched.nets.contains_key(&net) {
            continue;
        }
        report.warn(
            "W-SYNTH-IMPORT-005",
            "net",
            &net,
            format!("net `{net}` has no pad on the board; it was not imported"),
        );
    }

    out.push_str("}\n");
    out
}

/// True when `name` is a Synth identifier (the parser's ident rule).
fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '/')
}

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}
