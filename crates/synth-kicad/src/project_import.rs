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

mod accepted;
mod hole_gap;
mod rules;
mod schematic;
mod settings;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use synth_diagnostics::{Diagnostic, DiagnosticBuilder, Location, Severity, Span};
use synth_drc::pcb_read::{Footprint, PcbBoard, StackupEntry};
use synth_layout::sidecar::{
    OverridePriority, OverrideSource, SIDECAR_SCHEMA_VERSION, SidecarLayout, SidecarPlacement,
};

/// Suffix of the import report written beside the source.
pub const IMPORT_REPORT_SUFFIX: &str = ".import-report.json";

/// Why an import could not start or could not finish.
#[derive(Debug, thiserror::Error)]
pub enum ProjectImportError {
    /// The input is not a readable KiCad board. Never treated as an empty one.
    #[error("E-SYNTH-KICAD-101: `{file}` is not a readable KiCad board: {detail}")]
    NotABoard { file: String, detail: String },
    /// The output directory already holds something. The import never
    /// overwrites work.
    #[error(
        "E-SYNTH-KICAD-102: output directory `{dir}` is not empty; choose an empty directory or remove it first"
    )]
    OutputNotEmpty { dir: String },
    #[error("E-SYNTH-KICAD-101: cannot write `{path}`: {detail}")]
    Write { path: String, detail: String },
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

/// One manufacturing limit the import read from the KiCad project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportedLimit {
    /// The limit's name in a `limits` block, e.g. `min_via_diameter`.
    pub name: String,
    /// Its value in millimetres, as written into the source.
    pub mm: f64,
}

/// A named rule area the import wrote as an `area`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportedArea {
    pub name: String,
    /// The copper layers it covers; empty for all of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<String>,
    /// The limits the board's rules state for it; empty for an area no
    /// imported rule names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limits: Vec<ImportedLimit>,
}

/// A Tier-2 part the import wrote for a footprint the registry does not know.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeneratedPart {
    pub part_id: String,
    pub path: String,
}

/// A footprint the board carried itself, written out as a `.kicad_mod` beside
/// its generated part so the export uses the board's own geometry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WrittenFootprint {
    /// The library id the generated part now names, `library:footprint`.
    pub footprint: String,
    pub path: String,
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
    /// The placement sidecar written from the imported footprint positions.
    pub placement_sidecar: String,
    /// The copper sidecar written from the imported tracks, vias and zones.
    pub copper_sidecar: String,
    /// What the copper sidecar holds, by kind.
    pub copper: crate::copper::CopperCounts,
    /// The import report itself.
    pub report_path: String,
    pub files_written: Vec<String>,
    pub parts: Vec<ImportedPart>,
    pub parts_matched: usize,
    pub parts_generated: usize,
    /// Rule areas imported as Synth keepouts.
    pub keepouts: usize,
    /// Copper zones written into the source as `pour` statements with their
    /// outline: the regions of a split layer and the local fills, which no
    /// `plane` declaration covers.
    #[serde(default)]
    pub pours: usize,
    /// Net classes imported from the `.kicad_pro`, in file order.
    pub netclasses: Vec<String>,
    /// Whether the board's stackup was imported.
    pub stackup: bool,
    /// Net classes whose values a `.kicad_dru` rule overrode.
    pub drc_rules: usize,
    /// The named rule areas written into the source as `area` statements.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub areas: Vec<ImportedArea>,
    /// The `.kicad_dru` rules on named areas whose limits were written into
    /// those areas.
    #[serde(default)]
    pub area_rules: usize,
    /// The manufacturing limits read from the `.kicad_pro` design rules and
    /// written into the source as a `limits` block. The imported board names
    /// no manufacturer, so these are the limits it is held to; one the
    /// project does not state is the default profile's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limits: Vec<ImportedLimit>,
    /// The stated limits the board's own copper breaks, each with the
    /// smallest size found and how many items are below the limit. The
    /// limits are written as stated; the owner changes one or writes an
    /// `override` for it (`W-SYNTH-KICAD-110`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limit_mismatches: Vec<settings::LimitMismatch>,
    /// Findings the KiCad project had accepted by switching their check off,
    /// each written into the source as an `override`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accepted_findings: Vec<accepted::AcceptedFinding>,
    /// The schematic read, when one was given.
    pub schematic: Option<String>,
    /// Sheet group names, root first.
    pub sheets: Vec<String>,
    /// Why the source has no groups, when it has none.
    pub no_groups_reason: Option<String>,
    /// The Tier-2 part files this import had to make, one per unknown
    /// footprint.
    pub generated_parts: Vec<GeneratedPart>,
    /// The board's own footprints, written as `.kicad_mod` files beside the
    /// generated parts that name them.
    pub written_footprints: Vec<WrittenFootprint>,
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
            placement_sidecar: String::new(),
            copper_sidecar: String::new(),
            copper: crate::copper::CopperCounts::default(),
            report_path: String::new(),
            files_written: Vec::new(),
            parts: Vec::new(),
            parts_matched: 0,
            parts_generated: 0,
            keepouts: 0,
            pours: 0,
            netclasses: Vec::new(),
            stackup: false,
            drc_rules: 0,
            areas: Vec::new(),
            area_rules: 0,
            limits: Vec::new(),
            limit_mismatches: Vec::new(),
            accepted_findings: Vec::new(),
            schematic: None,
            sheets: Vec::new(),
            no_groups_reason: None,
            generated_parts: Vec::new(),
            written_footprints: Vec::new(),
            skipped: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    fn warn(&mut self, code: &str, what: &str, name: &str, detail: impl Into<String>) {
        let board = self.board.clone();
        self.warn_in(&board, code, what, name, detail);
    }

    /// The same, but the diagnostic points at the file the object lives in.
    fn warn_in(
        &mut self,
        file: &str,
        code: &str,
        what: &str,
        name: &str,
        detail: impl Into<String>,
    ) {
        let detail = detail.into();
        self.skipped.push(SkippedItem {
            what: what.to_string(),
            name: name.to_string(),
            detail: detail.clone(),
        });
        self.diagnostics.push(
            DiagnosticBuilder::new(code, Severity::Warning, detail)
                .location(Location::from_span(file, Span::new(0, 0)))
                .build(),
        );
    }
}

/// An import request. The surfaces resolve the registry; this owns the work.
#[derive(Debug)]
pub struct ProjectImportRequest<'a> {
    pub board: &'a Path,
    /// Optional schematic: adds sheet groups, symbol properties and
    /// no-connects, and is checked against the board.
    pub schematic: Option<&'a Path>,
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
    let mut board = PcbBoard::parse(&text).map_err(|e| ProjectImportError::NotABoard {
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
    // A body with no footprints is what a truncated file and an unsupported
    // format both look like. Importing it would write a project with nothing
    // in it, which reads as success.
    if board.footprints.is_empty() {
        let legacy = text.contains("(module ");
        return Err(ProjectImportError::NotABoard {
            file: request.board.display().to_string(),
            detail: if legacy {
                "the board declares no footprints; it is a KiCad 5 `(module …)` board, which this reader does not support".to_string()
            } else {
                "the board declares no footprints; it is empty or truncated, not a project to import".to_string()
            },
        });
    }
    report.layers = u32::try_from(layers).unwrap_or(u32::MAX);
    name_footprints(&mut board, &mut report);
    leave_boundary_to_the_board(&mut board);

    refuse_occupied(request.out_dir)?;
    std::fs::create_dir_all(request.out_dir).map_err(|e| ProjectImportError::Write {
        path: request.out_dir.display().to_string(),
        detail: e.to_string(),
    })?;

    let generated_dir = generated_dir(request);
    let mut matched = match_parts(&board, request.registry, &generated_dir, &mut report)?;
    if let Some(schematic_path) = request.schematic {
        let drawing = schematic::read(schematic_path, &mut report);
        report.schematic = Some(schematic_path.display().to_string());
        report.sheets.clone_from(&drawing.sheets);
        reconcile(&mut matched, &drawing, &mut report);
    } else {
        report.no_groups_reason =
            Some("no .kicad_sch was given, so the source has no sheet groups".to_string());
    }
    let outline = board_outline(&board, &mut report);
    let stackup = import_stackup(&board, &mut report);
    let mut net_classes = settings::read(request.board, &mut report);
    // The copper the board was built with, held against the limits its
    // project states. Neither is changed to fit the other.
    let copper = copper_sizes(&board);
    // The rules of the board's `.kicad_dru`, and the named areas some of
    // them state limits for: copper inside such an area is held to its limit.
    let drc_rules = rules::read(request.board);
    net_classes.areas = import_areas(&board, &drc_rules, &mut report);
    net_classes.check_limits_against(&copper, &mut report);
    net_classes.check_unstated_hole_gap(&board, &mut report);
    net_classes.raise_class_vias(&mut report);
    report.limits = net_classes
        .limits
        .iter()
        .map(|(name, mm)| ImportedLimit {
            name: (*name).to_string(),
            mm: *mm,
        })
        .collect();
    report.limit_mismatches.clone_from(&net_classes.mismatches);
    net_classes.assign_patterns(&matched.nets.keys().map(String::as_str), &mut report);
    drc_rules.apply(&mut net_classes, &mut report);
    let planes = planes(&board, &matched, outline.as_ref());
    for (net, layers) in &planes {
        net_classes.add_plane(net, layers.clone(), net_voltage(net) == Some(0.0));
    }
    report.netclasses = net_classes
        .classes
        .iter()
        .map(|class| class.name.clone())
        .collect();

    report.accepted_findings = accepted::read(request.board, &board, &mut report);
    let source = render_source(SourceRender {
        board: &board,
        board_name: &board_name,
        matched: &matched,
        outline: outline.as_ref(),
        stackup: stackup.as_deref(),
        net_classes: &net_classes,
        planes: &planes,
        report: &mut report,
    });
    report.nets = matched.nets.len();

    let source_path = request.out_dir.join(format!("{stem}.synth"));
    write_file(&source_path, source.as_bytes())?;
    report.source_path = source_path.display().to_string();
    report.files_written.push(report.source_path.clone());

    let sidecar_path = request
        .out_dir
        .join(format!("{stem}.placement.layout.toml"));
    let sidecar = placement_sidecar(&board, outline.as_ref(), &mut report);
    sidecar
        .save_to_file_sorted(&sidecar_path)
        .map_err(|e| ProjectImportError::Write {
            path: sidecar_path.display().to_string(),
            detail: e.to_string(),
        })?;
    report.placement_sidecar = sidecar_path.display().to_string();
    report.files_written.push(report.placement_sidecar.clone());

    let imported_parts: BTreeMap<String, String> = matched
        .parts
        .iter()
        .map(|part| {
            (
                part.footprint.reference.trim().to_string(),
                part.part_id.clone(),
            )
        })
        .collect();
    let copper = crate::copper::CopperSidecar::from_board(&board, &imported_parts);
    let copper_path = crate::copper::sidecar_path_for(&source_path);
    copper.save(&copper_path).map_err(|e| match e {
        crate::copper::CopperError::Write { path, detail } => {
            ProjectImportError::Write { path, detail }
        }
        other => ProjectImportError::Write {
            path: copper_path.display().to_string(),
            detail: other.to_string(),
        },
    })?;
    report.copper = copper.counts();
    report.copper_sidecar = copper_path.display().to_string();
    report.files_written.push(report.copper_sidecar.clone());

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

/// The board's existing copper dimensions used to compare it with the
/// manufacturing limits in its project. PTH and NPTH pad holes count toward
/// the drill limit; only plated pads have annular copper to check.
#[allow(clippy::cast_precision_loss)] // board dimensions are well below f64's exact-integer limit
fn copper_sizes(board: &PcbBoard) -> settings::CopperSizes {
    let at = |point: &synth_drc::pcb_read::Point| (point.x_nm, point.y_nm);
    let mut copper = settings::CopperSizes {
        vias: board
            .vias
            .iter()
            .map(|via| settings::ViaSize {
                at: at(&via.at),
                diameter: via.size_nm,
                drill: via.drill_nm,
            })
            .collect(),
        tracks: board
            .segments
            .iter()
            .map(|segment| settings::TrackSize {
                path: vec![at(&segment.start), at(&segment.end)],
                width: segment.width_nm,
                layer: segment.layer.clone(),
            })
            .chain(board.arcs.iter().map(|arc| settings::TrackSize {
                path: vec![at(&arc.start), at(&arc.mid), at(&arc.end)],
                width: arc.width_nm,
                layer: arc.layers.first().cloned().unwrap_or_default(),
            }))
            .collect(),
        ..Default::default()
    };

    for pad in board
        .footprints
        .iter()
        .flat_map(|footprint| &footprint.pads)
    {
        if !matches!(pad.kind.as_str(), "thru_hole" | "np_thru_hole") {
            continue;
        }
        let (mut drill_x, mut drill_y) = pad.drill_nm;
        if drill_x <= 0 || drill_y <= 0 {
            (drill_x, drill_y) = (drill_x.max(drill_y), drill_x.max(drill_y));
        }
        if drill_x <= 0 || drill_y <= 0 {
            continue;
        }
        copper.pad_drills.push(drill_x.min(drill_y));

        if pad.kind != "thru_hole" {
            continue;
        }
        // Use the pad's actual copper envelope (including drill offsets and
        // custom/trapezoid bounds) to conservatively measure the narrowest
        // ring around the hole. The dimensions are in the pad's local axes.
        let ((offset_x, offset_y), (width, height)) = pad.frame();
        let ring_x = width / 2.0 - offset_x.abs() - drill_x as f64 / 2.0;
        let ring_y = height / 2.0 - offset_y.abs() - drill_y as f64 / 2.0;
        let ring_nm = ring_x.min(ring_y).max(0.0);
        copper
            .pth_pad_rings
            .push(synth_geometry::mm_to_nm(ring_nm / 1_000_000.0));
    }
    copper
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
    /// Nets the schematic drives through a power symbol.
    power_nets: BTreeSet<String>,
    /// `REFDES.PIN` the schematic marks no-connect.
    no_connects: Vec<String>,
}

struct SourceRender<'a, 'board> {
    board: &'a PcbBoard,
    board_name: &'a str,
    matched: &'a MatchedBoard<'board>,
    outline: Option<&'a BoardOutline>,
    stackup: Option<&'a [StackupEntry]>,
    net_classes: &'a settings::NetClasses,
    planes: &'a BTreeMap<String, Vec<String>>,
    report: &'a mut ImportReport,
}

struct MatchedPart<'a> {
    footprint: &'a Footprint,
    /// `None` for a part this import made for an unknown footprint.
    part: Option<&'a synth_registry::Part>,
    part_id: String,
    kind: String,
    /// Pad number to the pin name the source writes.
    pin_names: BTreeMap<String, String>,
    lcsc_pn: Option<String>,
    mpn: Option<String>,
    /// The sheet group this component belongs to, when a schematic was read.
    sheet: Option<String>,
}

/// Where generated parts are written: the caller's Tier-2 directory, the
/// configured one, or a `parts` directory inside the imported project so the
/// project stays self-contained.
fn generated_dir(request: &ProjectImportRequest<'_>) -> PathBuf {
    request
        .user_registry
        .map(Path::to_path_buf)
        .or_else(synth_registry::user_registry_dir)
        .unwrap_or_else(|| request.out_dir.join("parts"))
}

fn match_parts<'a>(
    board: &'a PcbBoard,
    registry: &'a synth_registry::Registry,
    generated_dir: &Path,
    report: &mut ImportReport,
) -> Result<MatchedBoard<'a>, ProjectImportError> {
    let mut matched = MatchedBoard {
        parts: Vec::new(),
        nets: BTreeMap::new(),
        power_nets: BTreeSet::new(),
        no_connects: Vec::new(),
    };
    let mut copied_footprints: BTreeMap<String, Vec<(Vec<String>, String)>> = BTreeMap::new();
    let mut copy_differs: BTreeMap<String, bool> = BTreeMap::new();
    // Only ids repeated on the board need the extra comparison. If one id has
    // different pad sets, registry matching must not erase those differences.
    let variant_signatures = differing_pad_signatures(board);
    let mut generated: Vec<Generated> = Vec::new();

    for (footprint_index, footprint) in board.footprints.iter().enumerate() {
        // `name_footprints` gave every footprint a name the source can write.
        let refdes = footprint.reference.trim().to_string();
        if footprint.dnp {
            report.warn(
                "W-SYNTH-KICAD-103",
                "footprint",
                &refdes,
                "the footprint is marked do-not-populate (dnp); Synth has no such attribute, so the part is imported as a populated one",
            );
        }

        // A part turned past a quarter turn needs a copy of its own to
        // carry the rest of the turn, which a registry part cannot.
        let odd_turn = is_odd_turn(footprint);
        let variant_pads = variant_signatures.get(&footprint_index);
        // Do not match a stock or registry part when another instance under
        // this id has different pads: exporting that part would restore its
        // library pads and lose the board's per-instance geometry.
        let match_result = if odd_turn || variant_pads.is_some() {
            None
        } else {
            find_part(footprint, registry).filter(|(part, how)| {
                let by_footprint = matches!(*how, "footprint" | "footprint_value");
                let other_pads = by_footprint
                    && *copy_differs
                        .entry(footprint.lib_id.clone())
                        .or_insert_with(|| board_copy_differs(footprint, generated_dir));
                // A match by footprint name stands for the library's pads.
                // When the board's are others, the board's own copy is the
                // part. So does a part matched by its order number whose
                // footprint is that same library footprint.
                let stands_for_library = by_footprint
                    || part
                        .kicad_footprint
                        .as_deref()
                        .is_some_and(|id| id.eq_ignore_ascii_case(&footprint.lib_id));
                let library_pads = stands_for_library && library_has_other_pads(footprint);
                !other_pads && !library_pads
            })
        };
        let (part, part_id, kind, matched_by) = if let Some((part, how)) = match_result {
            (
                Some(part),
                part.id.as_str().to_string(),
                part.kind.clone(),
                how.to_string(),
            )
        } else {
            let pins = footprint_pins(footprint, report);
            // Instances of one footprint id share a copy while their pads
            // are the same, as KiCad's own library would have it. A board
            // edited by hand can carry two different footprints under one
            // id (a pad made larger on one instance, a hole moved); each gets
            // a copy of its own, or one instance would take the other's pads.
            let pads = variant_pads
                .cloned()
                .unwrap_or_else(|| pad_signature(footprint));
            let known = copied_footprints
                .entry(footprint.lib_id.clone())
                .or_default();
            let footprint_id = if let Some((_, id)) = known.iter().find(|(set, _)| *set == pads) {
                id.clone()
            } else {
                let id = copy_board_footprint(
                    footprint,
                    generated_dir,
                    report,
                    odd_turn || variant_pads.is_some(),
                );
                known.push((pads, id.clone()));
                id
            };
            let kind = infer_kind(&refdes, &footprint_id, pins.len());
            let (id, written) = generated_id(
                footprint,
                &footprint_id,
                &kind,
                &pins,
                registry,
                &generated,
                generated_dir,
            )?;
            if let Some((path, wrote)) = written {
                report.generated_parts.push(GeneratedPart {
                    part_id: id.clone(),
                    path: path.display().to_string(),
                });
                if wrote {
                    report.files_written.push(path.display().to_string());
                }
            }
            generated.push(Generated {
                id: id.clone(),
                footprint: footprint_id.clone(),
                kind: kind.clone(),
                pins,
            });
            report.parts_generated += 1;
            (None, id, kind, "generated".to_string())
        };
        if part.is_some() {
            report.parts_matched += 1;
        }
        report.parts.push(ImportedPart {
            refdes: refdes.clone(),
            part: part_id.clone(),
            kind: kind.clone(),
            value: footprint.value.clone(),
            footprint: footprint.lib_id.clone(),
            matched_by: matched_by.clone(),
        });

        // Pad number to pin name. A registry part names its pins; a generated
        // part names each pin after its pad number. Two pads with the same
        // number are one electrical pin.
        let mut number_to_name: BTreeMap<String, String> = BTreeMap::new();
        if let Some(part) = part {
            for pin in &part.pins {
                number_to_name
                    .entry(pin.number.0.clone())
                    .or_insert_with(|| pin.name.clone());
            }
        } else if let Some(entry) = generated.last() {
            for pin in &entry.pins {
                number_to_name.insert(pin.number.clone(), pin.name.clone());
            }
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
                "W-SYNTH-KICAD-103",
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
            part,
            part_id,
            kind,
            pin_names: number_to_name,
            lcsc_pn: property_any(footprint, &["LCSC", "LCSC Part", "LCSC Part #"]),
            mpn: property_any(footprint, &["MPN", "Manufacturer Part Number"]),
            sheet: None,
        });
    }

    for endpoints in matched.nets.values_mut() {
        endpoints.sort();
        endpoints.dedup();
    }
    Ok(matched)
}

/// A generated part already planned by this import.
struct Generated {
    id: String,
    footprint: String,
    kind: String,
    pins: Vec<GeneratedPin>,
}

/// One generated pin: its raw pad number and the identifier the source uses.
#[derive(Debug, Clone, PartialEq, Eq)]
struct GeneratedPin {
    name: String,
    number: String,
}

/// The unique pads a generated part declares as pins, in number order.
///
/// The pin *name* is the pad number when the language accepts it as an
/// identifier (`A1`, `EP`), and `p<number>` otherwise (`1` becomes `p1`):
/// a `.synth` endpoint cannot start with a digit. The pin *number* stays the
/// raw pad number, so the exporter binds the net to the right pad.
fn footprint_pins(footprint: &Footprint, report: &mut ImportReport) -> Vec<GeneratedPin> {
    let mut numbers: Vec<String> = Vec::new();
    for pad in &footprint.pads {
        // A plated pad that is only a hole is written as a plain hole (see
        // `bare_holes_unplated`): nothing lands on it, so it is no pin.
        let bare_hole = pad.kind == "thru_hole"
            && pad.drill_nm.0 > 0
            && pad.size_nm.0 <= pad.drill_nm.0 + 1_000
            && pad.size_nm.1 <= pad.drill_nm.1.max(pad.drill_nm.0) + 1_000
            && pad.net.unwrap_or(0) == 0
            && pad.net_name.as_deref().unwrap_or("").is_empty()
            && pad.copper_extensions.is_empty();
        if bare_hole {
            continue;
        }
        if pad.number.is_empty() {
            report.warn(
                "W-SYNTH-KICAD-103",
                "pad",
                &footprint.reference,
                "a pad with no number was skipped; it has no pin to connect",
            );
        } else if !numbers.contains(&pad.number) {
            numbers.push(pad.number.clone());
        }
    }
    numbers.sort();
    let mut pins: Vec<GeneratedPin> = Vec::new();
    for number in numbers {
        let mut name = if is_identifier(&number) {
            number.clone()
        } else {
            format!("p{}", sanitize_id(&number))
        };
        let mut suffix = 2_u32;
        while pins.iter().any(|pin| pin.name == name) {
            name = format!("p{}_{suffix}", sanitize_id(&number));
            suffix += 1;
        }
        pins.push(GeneratedPin { name, number });
    }
    pins
}

/// The id and file for a generated part, or `None` when this import already
/// wrote one with the same footprint, kind and pins. One footprint can serve
/// two kinds (an 0805 land takes a resistor or a capacitor); each kind gets
/// its own part.
///
/// `lib_id` is the footprint the part names: the board's own id when KiCad
/// carries it, the copy's id when the board does.
fn generated_id(
    footprint: &Footprint,
    lib_id: &str,
    kind: &str,
    pins: &[GeneratedPin],
    registry: &synth_registry::Registry,
    planned: &[Generated],
    dir: &Path,
) -> Result<(String, Option<(PathBuf, bool)>), ProjectImportError> {
    if let Some(existing) = planned.iter().find(|entry| {
        entry.footprint.eq_ignore_ascii_case(lib_id) && entry.kind == kind && entry.pins == pins
    }) {
        return Ok((existing.id.clone(), None));
    }
    let base = format!("imported_{}", sanitize_id(&footprint.lib_id));
    let mut candidate = base.clone();
    let mut suffix = 2_u32;
    loop {
        let path = dir.join(format!("{candidate}.synth.toml"));
        let toml = generated_part_toml(&candidate, kind, lib_id, pins);
        // A file this import would write byte-for-byte is the same part, so a
        // second import of the same board reuses it instead of adding `_2`,
        // `_3`, … to the registry. The registry already holding this id is
        // that same file, so it is not a conflict.
        let reusable_file =
            path.exists() && std::fs::read_to_string(&path).is_ok_and(|text| text == toml);
        if reusable_file {
            return Ok((candidate, Some((path, false))));
        }
        let taken = registry.lookup(&candidate).is_some()
            || planned.iter().any(|entry| entry.id == candidate);
        if !taken && !path.exists() {
            std::fs::create_dir_all(dir).map_err(|e| ProjectImportError::Write {
                path: dir.display().to_string(),
                detail: e.to_string(),
            })?;
            write_file(&path, toml.as_bytes())?;
            return Ok((candidate, Some((path, true))));
        }
        candidate = format!("{base}_{suffix}");
        suffix += 1;
    }
}

/// True when KiCad's own footprint library carries `lib_id`.
///
/// A copy this import wrote earlier does not count: the board's copy is the
/// authority, so an edited board writes its own (numbered) copy instead of
/// resolving to a stale one.
fn footprint_in_kicad_library(lib_id: &str) -> bool {
    synth_layout::kicad_footprint_loader::bundled_footprint_exists(lib_id)
}

/// Write the board's embedded copy of a footprint and return the library id
/// the generated part must name. `force_copy` keeps distinct board variants
/// separate even when KiCad's stock library carries the original id.
///
/// The board stores a footprint in the board's frame, which is not what the
/// library holds: a bottom-side part's pads are mirrored and on the back
/// layers, and a pad's angle is the library's angle turned by the instance
/// (added on the front, subtracted on the back). `flip_footprint_body` and
/// `add_footprint_angle_to_pads` are the exporter's inverse, so putting the
/// text through them here makes the exported board reproduce the pads the
/// board had. A copy that cannot be written is the only case that raises
/// W-SYNTH-KICAD-106: the part is still generated, and the export refuses it
/// later rather than guessing its pads.
fn copy_board_footprint(
    footprint: &Footprint,
    user_registry: &Path,
    report: &mut ImportReport,
    force_copy: bool,
) -> String {
    let in_library = footprint_in_kicad_library(&footprint.lib_id);
    if in_library && !force_copy && !library_has_other_pads(footprint) {
        return footprint.lib_id.clone();
    }
    let (library, base) = footprint_copy_id(&footprint.lib_id);
    // The user's footprints are searched before KiCad's. Under the library's
    // own name the copy would stand in for the library's footprint on every
    // board that uses it. A turned copy would do so for the board's other
    // parts too, and may not where KiCad's library is not installed either.
    let base = if in_library || is_odd_turn(footprint) {
        format!("{base}_board")
    } else {
        base
    };
    let dir = footprint_copy_dir(user_registry).join(format!("{library}.pretty"));
    let refuse = |report: &mut ImportReport, lib_id: String, detail: String| {
        report.warn("W-SYNTH-KICAD-106", "footprint", &footprint.lib_id, detail);
        lib_id
    };
    // The user registry is shared by every import, and `safe_component` maps
    // different ids (`a/b`, `a:b`, `a_b`) to one file name. So a file that is
    // already there is reused only when this import would write it
    // byte-for-byte; any other content belongs to another board (or an
    // earlier revision of this one) and takes the next numbered name, so an
    // earlier project's pads never change under it.
    let mut name = base.clone();
    let mut suffix = 2_u32;
    let (lib_id, path, text) = loop {
        let lib_id = format!("{library}:{name}");
        let path = dir.join(format!("{name}.kicad_mod"));
        let Some(text) = footprint_module(footprint, &name) else {
            return refuse(
                report,
                lib_id,
                "the board carries no footprint definition this import can write; export will refuse the generated part until the .kicad_mod is supplied".to_string(),
            );
        };
        match std::fs::read_to_string(&path) {
            Ok(existing) if existing == text => break (lib_id, path, None),
            Ok(_) => {
                name = format!("{base}_{suffix}");
                suffix += 1;
            }
            // Missing, or unreadable: try to write it, and report a failure.
            Err(_) => break (lib_id, path, Some(text)),
        }
    };
    if let Some(text) = text {
        if let Err(error) =
            std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, &text))
        {
            return refuse(
                report,
                lib_id,
                format!(
                    "the board's copy of the footprint could not be written to `{}`: {error}; export will refuse the generated part until the .kicad_mod is supplied",
                    path.display()
                ),
            );
        }
        report.files_written.push(path.display().to_string());
    }
    if !report
        .written_footprints
        .iter()
        .any(|written| Path::new(&written.path) == path)
    {
        report.written_footprints.push(WrittenFootprint {
            footprint: lib_id.clone(),
            path: path.display().to_string(),
        });
    }
    lib_id
}

/// What tells two instances of one footprint id apart: each pad's number,
/// kind, shape, place, size, hole and layers, in the footprint's own frame.
/// Numbers are rounded to a tenth of a micrometre and an angle is taken as a
/// turn from 0 to 360, so the two ways KiCad writes one pad compare equal.
fn pad_signature(footprint: &Footprint) -> Vec<String> {
    footprint_module(footprint, "").map_or_else(Vec::new, |module| {
        // Two instances with the same pads, one with a clearance of its own,
        // are not one footprint either.
        let mut signature = pad_keys(&module);
        signature.extend(own_rules(&module));
        signature
    })
}

/// The key of every pad in a footprint's text, sorted.
fn pad_keys(module: &str) -> Vec<String> {
    let mut pads = Vec::new();
    let mut from = 0;
    while let Some(found) = module[from..].find("(pad ") {
        let start = from + found;
        let Some(end) = list_end(module, start) else {
            break;
        };
        pads.push(pad_key(&module[start..end]));
        from = end;
    }
    pads.sort();
    pads
}

/// Pad signatures for every member of a repeated footprint id whose pads are
/// not all identical. Other footprints need no pre-scan and retain the usual
/// registry-match path.
///
/// A part turned past a quarter turn is left out: it always gets a copy of
/// its own, and its turned pads say nothing about the instances beside it.
fn differing_pad_signatures(board: &PcbBoard) -> BTreeMap<usize, Vec<String>> {
    let mut by_id: BTreeMap<&str, Vec<(usize, &Footprint)>> = BTreeMap::new();
    for (index, footprint) in board.footprints.iter().enumerate() {
        if is_odd_turn(footprint) {
            continue;
        }
        by_id
            .entry(footprint.lib_id.as_str())
            .or_default()
            .push((index, footprint));
    }

    let mut variants = BTreeMap::new();
    for instances in by_id.values().filter(|instances| instances.len() > 1) {
        let signatures: Vec<_> = instances
            .iter()
            .map(|(index, footprint)| (*index, pad_signature(footprint)))
            .collect();
        if signatures
            .iter()
            .map(|(_, signature)| signature)
            .collect::<BTreeSet<_>>()
            .len()
            > 1
        {
            variants.extend(signatures);
        }
    }
    variants
}

/// How far a pad may sit from, or differ in size or hole from, the library's
/// pad of the same number and still be that pad. Library releases nudge pads
/// by a few hundredths of a millimetre (an 0603's by 0.04 mm between two of
/// them); that is the same land pattern, and the part stays the registry's.
const SAME_PAD_MM: f64 = 0.05;

/// True when KiCad's library has a footprint under this id whose pads are not
/// the ones this board has under it.
///
/// A board keeps the footprint as it was when the part was placed, and the
/// library moves on: a pad reshaped, resized or renumbered in a later
/// release. The board was made with its own pads, so they are what comes
/// in. A battery holder whose 8 mm rectangular land has since become a
/// 17.8 mm circle is another footprint under an old name.
fn library_has_other_pads(footprint: &Footprint) -> bool {
    if !footprint_in_kicad_library(&footprint.lib_id) {
        return false;
    }
    let Some(library) = synth_layout::kicad_footprint_loader::inline_body(&footprint.lib_id) else {
        return false;
    };
    footprint_module(footprint, "").is_some_and(|module| {
        pads_differ(&module, &library)
            || courtyards_differ(&module, &library)
            || own_rules(&module) != own_rules(&library)
    })
}

/// The settings a footprint or one of its pads can carry that change how
/// the board is checked or made: a clearance of its own, the mask and paste
/// margins, how it joins a pour.
const OWN_RULES: &[&str] = &[
    "clearance",
    "solder_mask_margin",
    "solder_paste_margin",
    "solder_paste_margin_ratio",
    "solder_paste_ratio",
    "zone_connect",
    "thermal_bridge_width",
    "thermal_width",
    "thermal_gap",
];

/// Every setting of [`OWN_RULES`] a footprint text carries, with its value,
/// sorted, so two texts that set the same things compare equal however they
/// are laid out.
///
/// A designer gives a fine-pitch package a clearance of its own (0.18 mm on
/// a 0.4 mm QFN whose pads stand 0.2 mm apart) because the net class asks
/// for more than the package can give. The library's footprint has no such
/// line, and under it every power pin of the package is a clearance error
/// against its neighbours.
fn own_rules(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for head in OWN_RULES {
        let opener = format!("({head}");
        let mut from = 0;
        while let Some(at) = text[from..].find(&opener) {
            let start = from + at + opener.len();
            from = start;
            let rest = &text[start..];
            // `(clearance` must be the whole head, and the value one atom.
            if !rest.starts_with(char::is_whitespace) {
                continue;
            }
            let Some(end) = rest.find(')') else { break };
            let value = rest[..end].trim();
            if !value.is_empty() && !value.contains(['(', '"']) {
                found.push(format!("{head} {value}"));
            }
        }
    }
    found.sort();
    found
}

/// Whether two footprint texts keep parts at different distances: the box
/// around the courtyard of either side differs by more than [`SAME_PAD_MM`].
///
/// A library release can widen a courtyard and leave the pads alone (a
/// 2.0 x 1.6 mm crystal's grew by 0.1 mm a side). Under the library's
/// courtyard, two parts the board has touching then overlap, a fault the
/// board as drawn does not have.
fn courtyards_differ(a: &str, b: &str) -> bool {
    ["F.CrtYd", "B.CrtYd"].iter().any(|layer| {
        match (courtyard_box(a, layer), courtyard_box(b, layer)) {
            (Some(p), Some(q)) => p.iter().zip(&q).any(|(x, y)| (x - y).abs() > SAME_PAD_MM),
            // A text with no courtyard says nothing about the other's.
            _ => false,
        }
    })
}

/// The box around everything a footprint text draws on a courtyard layer, as
/// least x, least y, most x and most y.
fn courtyard_box(module: &str, layer: &str) -> Option<[f64; 4]> {
    let on_layer = format!("\"{layer}\"");
    let mut found: Option<[f64; 4]> = None;
    let mut from = 0;
    while let Some(at) = module[from..].find("(fp_") {
        let start = from + at;
        let Some(end) = list_end(module, start) else {
            break;
        };
        let drawing = &module[start..end];
        from = end;
        if !drawing.contains(&on_layer) {
            continue;
        }
        let mut reach = |x: f64, y: f64| {
            let b = found.get_or_insert([x, y, x, y]);
            *b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
        };
        let first = |key: &str| -> Option<(f64, f64)> {
            let mut numbers = drawing[drawing.find(key)? + key.len()..]
                .split(')')
                .next()?
                .split_whitespace()
                .filter_map(|token| token.parse::<f64>().ok());
            Some((numbers.next()?, numbers.next()?))
        };
        // A circle is its centre and any one point on it.
        if drawing.starts_with("(fp_circle") {
            if let (Some((x, y)), Some((ex, ey))) = (first("(center "), first("(end ")) {
                let radius = (ex - x).hypot(ey - y);
                reach(x - radius, y - radius);
                reach(x + radius, y + radius);
            }
            continue;
        }
        for key in ["(start ", "(end ", "(xy ", "(mid "] {
            let mut rest = drawing;
            while let Some(at) = rest.find(key) {
                rest = &rest[at + key.len()..];
                let mut numbers = rest
                    .split(')')
                    .next()
                    .unwrap_or_default()
                    .split_whitespace()
                    .filter_map(|token| token.parse::<f64>().ok());
                if let (Some(x), Some(y)) = (numbers.next(), numbers.next()) {
                    reach(x, y);
                }
            }
        }
    }
    found
}

/// Whether two footprint texts have pads that are not the same land pattern:
/// another count, number or kind of pad, another outline, or a place, size,
/// turn, hole or corner further off than a library release nudges one. A
/// rounded rectangle and a square-cornered one of the same size are one
/// outline. Of a surface pad's layers only the side its copper is on is
/// compared: the library and a board write the same layers in different ways.
/// Nor is anything a board adds to a pad that is not its copper, such as the
/// pin it stands for.
fn pads_differ(a: &str, b: &str) -> bool {
    let (a, mut b) = (pad_shapes(a), pad_shapes(b));
    if a.len() != b.len() {
        return true;
    }
    // Pads are paired as a set: two with one number on one spot, or a row of
    // them nudged past each other, need not be written in the same order.
    a.iter().any(
        |pad| match b.iter().position(|other| pad.same_land(other)) {
            Some(index) => {
                b.swap_remove(index);
                false
            }
            None => true,
        },
    )
}

/// How far two pads' turns, in degrees, and corner ratios may differ and
/// still be one pad.
const SAME_PAD_DEGREES: f64 = 0.05;
const SAME_PAD_RATIO: f64 = 0.01;

/// The copper of a pad, for [`pads_differ`].
struct PadShape {
    /// Number, kind and outline, and the sides a surface pad is on.
    identity: String,
    at: Vec<f64>,
    turn: f64,
    /// The turn, in degrees, that brings the pad's copper back onto itself.
    /// Zero for a circle, which no turn changes.
    symmetry: f64,
    size: Vec<f64>,
    drill: Vec<f64>,
    drill_offset: Vec<f64>,
    rect_delta: Vec<f64>,
    corner_ratio: Option<f64>,
    /// Chamfered corners and custom copper, as written.
    details: String,
}

impl PadShape {
    fn same_land(&self, other: &Self) -> bool {
        let near = |x: &[f64], y: &[f64]| {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| (p - q).abs() <= SAME_PAD_MM)
        };
        let same_turn = self.symmetry == 0.0 || {
            let past = (self.turn - other.turn).rem_euclid(self.symmetry);
            past.min(self.symmetry - past) <= SAME_PAD_DEGREES
        };
        self.identity == other.identity
            && self.details == other.details
            && same_turn
            && near(&self.at, &other.at)
            && near(&self.size, &other.size)
            && near(&self.drill, &other.drill)
            && near(&self.drill_offset, &other.drill_offset)
            && near(&self.rect_delta, &other.rect_delta)
            && match (self.corner_ratio, other.corner_ratio) {
                (Some(p), Some(q)) => (p - q).abs() <= SAME_PAD_RATIO,
                _ => true,
            }
    }
}

/// The copper of each pad of a footprint text.
fn pad_shapes(module: &str) -> Vec<PadShape> {
    let mut pads = Vec::new();
    let mut from = 0;
    while let Some(found) = module[from..].find("(pad ") {
        let start = from + found;
        let Some(end) = list_end(module, start) else {
            break;
        };
        let pad = &module[start..end];
        let clause = |head: &str| {
            pad.find(head)
                .and_then(|at| list_end(pad, at).map(|end| &pad[at..end]))
                .unwrap_or_default()
        };
        let numbers = |list: &str, head: &str| -> Vec<f64> {
            list.find(head)
                .map(|at| &list[at + head.len()..])
                .and_then(|rest| rest.split(['(', ')']).next())
                .map_or_else(Vec::new, |values| {
                    values
                        .split_whitespace()
                        .filter_map(|token| token.parse::<f64>().ok())
                        .collect()
                })
        };
        let head: Vec<&str> = pad.split_whitespace().skip(1).take(3).collect();
        let outline = match head.get(2).copied().unwrap_or_default() {
            "roundrect" => "rect",
            other => other,
        };
        let name = head.first().copied().unwrap_or_default().trim_matches('"');
        let kind = head.get(1).copied().unwrap_or_default();
        let details = ["(chamfer_ratio ", "(chamfer ", "(primitives"]
            .iter()
            .flat_map(|head| clause(head).split_whitespace())
            .collect::<Vec<_>>()
            .join(" ");
        let drill = clause("(drill ");
        let drill_offset = numbers(drill, "(offset ");
        let symmetry = match outline {
            _ if !details.is_empty() || !drill_offset.is_empty() => 360.0,
            "circle" => 0.0,
            "rect" | "oval" => 180.0,
            _ => 360.0,
        };
        let layers = clause("(layers ");
        let on = |side: &str| {
            !kind.ends_with("thru_hole")
                && [side, "*.Cu", "F&B.Cu"]
                    .iter()
                    .any(|name| layers.contains(name))
        };
        let (front, back) = (on("F.Cu"), on("B.Cu"));
        let at = numbers(pad, "(at ");
        pads.push(PadShape {
            identity: format!("{name} {kind} {outline} {front} {back}"),
            at: at.iter().take(2).copied().collect(),
            turn: at.get(2).copied().unwrap_or(0.0),
            symmetry,
            size: numbers(pad, "(size "),
            drill: numbers(drill, "(drill "),
            drill_offset,
            rect_delta: numbers(pad, "(rect_delta "),
            corner_ratio: numbers(pad, "(roundrect_rratio ").first().copied(),
            details,
        });
        from = end;
    }
    pads
}

/// One pad of [`pad_signature`].
fn pad_key(pad: &str) -> String {
    let head: Vec<&str> = pad.split_whitespace().take(4).collect();
    let numbers = |key: &str| -> Vec<f64> {
        pad.find(key)
            .map(|at| &pad[at + key.len()..])
            .and_then(|rest| rest.split(')').next())
            .map_or_else(Vec::new, |list| {
                list.split_whitespace()
                    .filter_map(|token| token.parse::<f64>().ok())
                    .collect()
            })
    };
    let rounded =
        |values: &[f64]| -> Vec<i64> { values.iter().map(|v| (v * 1e4).round() as i64).collect() };
    let at = numbers("(at ");
    let turn = at.get(2).copied().unwrap_or(0.0).rem_euclid(360.0);
    let layers = pad
        .find("(layers ")
        .and_then(|at| pad[at..].split(')').next())
        .unwrap_or_default();
    // Keep every other pad field verbatim. In particular this retains custom
    // pad primitives, round-rectangle/chamfer settings, clearances, and mask
    // and paste margins. Nets, ids and the schematic pin a pad stands for
    // belong to the board instance, not the reusable footprint definition: two
    // different chips in one package have the same pads.
    let other = without_list_children(
        pad,
        &[
            "at",
            "size",
            "drill",
            "offset",
            "layers",
            "net",
            "uuid",
            "tstamp",
            "pinfunction",
            "pintype",
        ],
    )
    .unwrap_or_else(|| pad.to_string());
    format!(
        "{} at {:?} turn {} size {:?} drill {:?} offset {:?} {layers} {other}",
        head.join(" "),
        rounded(&at[..at.len().min(2)]),
        (turn * 1e4).round() as i64,
        rounded(&numbers("(size ")),
        rounded(&numbers("(drill ")),
        rounded(&numbers("(offset ")),
    )
}

/// True when the user registry already holds a copy of this board-local
/// footprint id whose pads are not this board's.
///
/// Another board (or an earlier revision of this one) wrote that copy, and the
/// part generated with it names it. Matching that part by footprint alone
/// would put the other board's pads under this board's copper, so the match
/// is refused and this board gets its own copy and part.
fn board_copy_differs(footprint: &Footprint, user_registry: &Path) -> bool {
    if footprint_in_kicad_library(&footprint.lib_id) {
        return false;
    }
    let (library, name) = footprint_copy_id(&footprint.lib_id);
    let path = footprint_copy_dir(user_registry)
        .join(format!("{library}.pretty"))
        .join(format!("{name}.kicad_mod"));
    let Ok(existing) = std::fs::read_to_string(&path) else {
        return false;
    };
    footprint_module(footprint, &name).is_some_and(|text| text != existing)
}

/// Where a generated part's own footprint copy goes: the `footprints`
/// directory of the user registry, the same place `synth part import` writes
/// one, so export resolves both the same way.
fn footprint_copy_dir(user_registry: &Path) -> PathBuf {
    user_registry.join("footprints")
}

/// The library id and file name a board's footprint is written under.
///
/// Both halves of a lib id become path components, so each is reduced to
/// letters, digits and underscores: a hostile id (`../../etc/passwd`), one too
/// long for a file name, or one carrying a quote cannot escape the registry or
/// break the file. The part names the reduced id, so the export resolves the
/// copy like any other footprint.
fn footprint_copy_id(lib_id: &str) -> (String, String) {
    let (library, name) = lib_id.split_once(':').unwrap_or(("imported", lib_id));
    (
        safe_component(library, "library"),
        safe_component(name, "footprint"),
    )
}

/// One path component from untrusted text.
///
/// `-` and `.` are ordinary in a KiCad name (`LED_D5.0mm`), so they stay; a
/// path separator, a quote, a control character or anything else becomes `_`.
/// A name that would still be a directory step (`.`, `..`) or would exceed a
/// file name falls back to `fallback`.
fn safe_component(text: &str, fallback: &str) -> String {
    // Most filesystems cap a name at 255 bytes, and `.pretty`/`.kicad_mod`
    // take some of that; 80 leaves room for the registry's own layout.
    const LIMIT: usize = 80;
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        if character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.') {
            out.push(character);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    let out = out.trim_matches('_').to_string();
    let out = if out.len() > LIMIT {
        out[..LIMIT]
            .trim_end_matches('.')
            .trim_end_matches('_')
            .to_string()
    } else {
        out
    };
    if out.is_empty() || out == "." || out == ".." {
        fallback.to_string()
    } else {
        out
    }
}

/// The `.kicad_mod` text for a board's embedded footprint.
fn footprint_module(footprint: &Footprint, name: &str) -> Option<String> {
    if !footprint.source.trim_start().starts_with("(footprint") {
        return None;
    }
    let body = crate::pcb::strip_footprint_head(&footprint.source);
    let body = strip_instance_placement(&body)?;
    // The placement holds quarter turns only. Whatever the instance is turned
    // past one is turned into the copy itself, so the part placed at the
    // quarter turn has every pad where the board has it.
    let (placed_deg, left_deg) = split_turn(footprint);
    let body = if left_deg.abs() < 1e-6 {
        body
    } else {
        turn_footprint_body(&body, left_deg)
    };
    // Put the body back in the footprint's own frame, the inverse of what the
    // exporter does: mirror it to the front for a bottom-side part, and undo
    // the footprint's turn on every pad angle (KiCad writes a pad's absolute
    // orientation). A back-side part's instance angle is the negated one, so
    // its turn is added rather than subtracted.
    let (body, turn) = if footprint.layer.starts_with('B') {
        (crate::pcb::flip_footprint_body(&body), placed_deg)
    } else {
        (body, -placed_deg)
    };
    let body = crate::pcb::add_footprint_angle_to_pads(&body, turn);
    let body = bare_holes_unplated(&body);
    let body = strip_pad_nets(&body)?;
    let body = without_stacked_pads(&body);
    let mut body = with_closed_courtyards(&with_welded_courtyards(&body));
    if left_deg.abs() >= 1e-6 {
        // In the footprint's own frame a back-side part turns the other way.
        let bottom = footprint.layer.starts_with('B');
        let own_deg = if bottom { -left_deg } else { left_deg };
        body = crate::turned_copy::mark(&body, own_deg);
    }
    Some(format!(
        "(footprint \"{}\"\n\t(version 20240108)\n\t(generator \"synth-import-kicad\")\n{}\n)\n",
        escape(name),
        body.trim_end()
    ))
}

/// Take out of each footprint what it draws of the board's boundary.
///
/// The imported outline already holds those edges. Left in the footprint's
/// copy as well, the exported board would have each of them twice, which
/// KiCad reads as a broken outline.
///
/// A slot or cutout is another matter: the import carries only the outer
/// boundary, so a footprint whose own drawings close inside it keeps them, and
/// the board is cut there as before. Those edges leave the board's list, where
/// they would be reported as cutouts that were not imported.
fn leave_boundary_to_the_board(board: &mut PcbBoard) {
    let (loops, _) = outline_loops(&board.edge_cuts);
    let area = |points: &Vec<(f64, f64)>| {
        let (min_x, max_x, min_y, max_y) = bbox(points);
        (max_x - min_x) * (max_y - min_y)
    };
    let outer = loops.iter().map(area).fold(0.0, f64::max);
    let mut kept = BTreeSet::new();
    for footprint in &mut board.footprints {
        if !footprint.source.contains("\"Edge.Cuts\"") {
            continue;
        }
        // Read alone, the footprint gives the edges it adds to the board.
        let own = PcbBoard::parse(&format!("(kicad_pcb {})", footprint.source))
            .map_or_else(|_| Vec::new(), |alone| alone.edge_cuts);
        let (own_loops, open) = outline_loops(&own);
        let cutouts = open == 0
            && !own_loops.is_empty()
            && own_loops.iter().all(|own| area(own) < outer - 1e-3);
        if cutouts {
            kept.extend(own);
        } else {
            footprint.source = without_edge_drawings(&footprint.source);
        }
    }
    board.edge_cuts.retain(|edge| !kept.contains(edge));
}

/// `body` without the through-hole pads that lie wholly under another pad of
/// the same number at the same centre.
///
/// Some footprints draw one pin as several pads on one spot: the same pad
/// twice over, or a small pad under a larger one with a larger hole. The
/// board drills one hole there and the larger pad is the copper. KiCad
/// measures each pad against every hole on the spot, and reports the covered
/// pad as having no ring at all. Taking it out changes no copper.
fn without_stacked_pads(body: &str) -> String {
    struct Stacked {
        start: usize,
        end: usize,
        key: String,
        shape: String,
        turn: f64,
        size: (f64, f64),
        drill: (f64, f64),
        every_layer: bool,
    }
    let numbers = |pad: &str, key: &str| -> Vec<f64> {
        pad.find(key).map_or_else(Vec::new, |at| {
            pad[at + key.len()..]
                .split(')')
                .next()
                .unwrap_or("")
                .split_whitespace()
                .filter_map(|word| word.parse().ok())
                .collect()
        })
    };
    let mut pads: Vec<Stacked> = Vec::new();
    let mut pos = 0;
    while let Some(found) = body[pos..].find("(pad ") {
        let start = pos + found;
        let Some(end) = list_end(body, start) else {
            break;
        };
        pos = end;
        let pad = &body[start..end];
        let mut head = pad[5..].split_whitespace();
        let (Some(number), Some("thru_hole"), Some(shape)) =
            (head.next(), head.next(), head.next())
        else {
            continue;
        };
        // Where the copper is not the plain shape round the hole, the size
        // does not say how far it reaches: such a pad stays.
        if ["(offset ", "(primitives", "(rect_delta ", "(chamfer"]
            .iter()
            .any(|clause| pad.contains(clause))
        {
            continue;
        }
        let (at, size, drill) = (
            numbers(pad, "(at "),
            numbers(pad, "(size "),
            numbers(pad, "(drill "),
        );
        let (Some(x), Some(y), Some(w), Some(d)) =
            (at.first(), at.get(1), size.first(), drill.first())
        else {
            continue;
        };
        pads.push(Stacked {
            start,
            end,
            key: format!("{number} {x} {y}"),
            shape: shape.to_string(),
            turn: at.get(2).copied().unwrap_or(0.0),
            size: (*w, size.get(1).copied().unwrap_or(*w)),
            drill: (*d, drill.get(1).copied().unwrap_or(*d)),
            every_layer: pad.contains("\"*.Cu\""),
        });
    }
    // Whether `over` hides `under`: copper on every layer, a hole at least as
    // large, and copper that reaches at least as far whichever way either is
    // turned (or the very same shape turned the same way, no smaller).
    let hides = |over: &Stacked, under: &Stacked| {
        let reach = (under.size.0 / 2.0).hypot(under.size.1 / 2.0);
        let reach = if under.shape == "circle" {
            under.size.0 / 2.0
        } else {
            reach
        };
        let same = over.shape == under.shape
            && (over.turn - under.turn).rem_euclid(180.0) < 1e-6
            && over.size.0 >= under.size.0
            && over.size.1 >= under.size.1;
        over.every_layer
            && over.drill.0 >= under.drill.0
            && over.drill.1 >= under.drill.1
            && (same || over.size.0.min(over.size.1) / 2.0 >= reach)
    };
    let mut dropped: Vec<usize> = Vec::new();
    for (i, under) in pads.iter().enumerate() {
        let hidden = pads.iter().enumerate().any(|(j, over)| {
            i != j
                && !dropped.contains(&j)
                && over.key == under.key
                && hides(over, under)
                // Of two that hide each other, the first written stays.
                && !(hides(under, over) && i < j)
        });
        if hidden {
            dropped.push(i);
        }
    }
    let mut out = body.to_string();
    for &i in dropped.iter().rev() {
        let from = out[..pads[i].start].trim_end().len();
        out.replace_range(from..pads[i].end, "");
    }
    out
}

/// Whether a pad is on a net: `(net 0 "")` and `(net "")` name none.
fn pad_has_net(pad: &str) -> bool {
    let Some(at) = pad.find("(net ") else {
        return false;
    };
    let named = pad[at + 5..].split(')').next().unwrap_or("");
    named
        .split_whitespace()
        .any(|word| !matches!(word, "0" | "\"\""))
}

/// `body` with every through-hole pad that is only a hole written as one.
///
/// A mounting hole is often drawn as a plated pad the size of its drill: no
/// copper round it, no net on it. A fab drills such a pad as a plain hole,
/// and KiCad, taking the word for it, reports a plated hole with no annular
/// ring. A pad with no copper past its hole and no net is written as the
/// unplated hole it is. One with a net, or with any ring, stays as drawn.
fn bare_holes_unplated(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut pos = 0;
    while let Some(found) = body[pos..].find("(pad ") {
        let start = pos + found;
        let Some(end) = list_end(body, start) else {
            break;
        };
        let pad = &body[start..end];
        let numbers = |key: &str| -> Vec<f64> {
            pad.find(key)
                .map(|at| &pad[at + key.len()..])
                .and_then(|rest| rest.split(')').next())
                .map_or_else(Vec::new, |list| {
                    list.split_whitespace()
                        .filter_map(|token| token.parse::<f64>().ok())
                        .collect()
                })
        };
        let (size, drill) = (numbers("(size "), numbers("(drill "));
        let hole = (
            drill.first().copied().unwrap_or(0.0),
            drill.get(1).or(drill.first()).copied().unwrap_or(0.0),
        );
        let bare = hole.0 > 0.0
            && size.len() == 2
            && size[0] <= hole.0 + 1e-3
            && size[1] <= hole.1 + 1e-3
            && !pad_has_net(pad)
            && !pad.contains("(primitives");
        out.push_str(&body[pos..start]);
        if bare && let Some(kind) = pad.find(" thru_hole ") {
            // A plain hole has no number: nothing lands on it, and the board
            // is written with it unnumbered, so the library copy must match.
            out.push_str("(pad \"\"");
            out.push_str(" np_thru_hole ");
            out.push_str(&pad[kind + " thru_hole ".len()..]);
        } else {
            out.push_str(pad);
        }
        pos = end;
    }
    out.push_str(&body[pos..]);
    out
}

/// How near two ends of courtyard lines must be to count as joined, in
/// hundredths of a millimetre: KiCad's own tolerance for chaining an outline.
const COURTYARD_JOIN: f64 = 100.0;

/// A courtyard line or arc: where its text begins and ends, and its two ends
/// in hundredths of a millimetre.
type Stroke = (usize, usize, (i32, i32), (i32, i32));

/// Corners of a courtyard that miss each other by less than this are one
/// corner, in millimetres.
const COURTYARD_WELD_MM: f64 = 0.02;

/// A footprint with the near-misses of its courtyard welded: two line ends a
/// few microns apart become one point, and a line shorter than that is taken
/// out. Drawn that way the outline looks closed and is not: KiCad reports it
/// as self-intersecting, because the stray ends cross the side they miss.
fn with_welded_courtyards(body: &str) -> String {
    type Ends = [(f64, f64); 2];
    let mut body = body.to_string();
    for layer in ["F.CrtYd", "B.CrtYd"] {
        let marks = [format!("(layer \"{layer}\")"), format!("(layer {layer})")];
        // Each courtyard line: where its text is, and its two ends as written.
        let mut lines: Vec<(usize, usize, Ends)> = Vec::new();
        let mut pos = 0;
        while let Some(found) = body[pos..].find("(fp_line") {
            let start = pos + found;
            let Some(end) = list_end(&body, start) else {
                break;
            };
            pos = end;
            let drawing = &body[start..end];
            if !marks.iter().any(|mark| drawing.contains(mark.as_str())) {
                continue;
            }
            let point = |key: &str| -> Option<(f64, f64)> {
                let rest = &drawing[drawing.find(key)? + key.len()..];
                let mut numbers = rest
                    .split(')')
                    .next()?
                    .split_whitespace()
                    .filter_map(|token| token.parse::<f64>().ok());
                Some((numbers.next()?, numbers.next()?))
            };
            if let (Some(a), Some(b)) = (point("(start "), point("(end ")) {
                lines.push((start, end, [a, b]));
            }
        }
        // Only an end that meets no other is welded, and only to another
        // such end: where lines already meet, the corner is as drawn, and two
        // drawings that pass close by each other stay two drawings.
        let all: Vec<(f64, f64)> = lines.iter().flat_map(|(_, _, ends)| *ends).collect();
        let loose = |p: (f64, f64)| all.iter().filter(|q| **q == p).count() % 2 == 1;
        // The corner a loose end belongs to: the first one written within reach.
        let mut corners: Vec<(f64, f64)> = Vec::new();
        let mut corner_of = |p: (f64, f64)| -> (f64, f64) {
            if !loose(p) {
                return p;
            }
            let near = |c: &&(f64, f64)| (c.0 - p.0).hypot(c.1 - p.1) <= COURTYARD_WELD_MM;
            if let Some(corner) = corners.iter().find(near) {
                return *corner;
            }
            corners.push(p);
            p
        };
        let welded: Vec<Ends> = lines
            .iter()
            .map(|(_, _, ends)| [corner_of(ends[0]), corner_of(ends[1])])
            .collect();
        // A line drawn again over one already there adds no side.
        let again = |index: usize| {
            let to = welded[index];
            welded[..index]
                .iter()
                .any(|was| *was == to || *was == [to[1], to[0]])
        };
        for (index, ((start, end, ends), to)) in lines.iter().zip(&welded).enumerate().rev() {
            if to[0] == to[1] || again(index) {
                let from = body[..*start].trim_end().len();
                body.replace_range(from..*end, "");
            } else if ends != to {
                let mut drawing = body[*start..*end].to_string();
                for (key, point) in [("(start ", to[0]), ("(end ", to[1])] {
                    if let Some(at) = drawing.find(key) {
                        let close = at + drawing[at..].find(')').unwrap_or(0);
                        drawing.replace_range(at..close, &format!("{key}{} {}", point.0, point.1));
                    }
                }
                body.replace_range(*start..*end, &drawing);
            }
        }
    }
    body
}

/// `body` with its courtyards made into closed outlines.
///
/// A courtyard is the closed outline a part keeps other parts out of. Old
/// and home-made footprints often draw it some other way: three sides of a
/// module with the fourth undrawn, corners that stop short of each other,
/// or a closed box with a cross through it to mark an antenna's keep-out.
/// KiCad reports each placed copy of such a footprint as an error, on a board
/// that has nothing wrong with it. The copy Synth keeps is put right:
///
/// - lines that run from one loose end to another across an outline that is
///   closed without them (the cross) are left out;
/// - otherwise each loose end is joined to the loose end nearest to it with
///   a straight line, which is the side the drawing left out.
///
/// A loose end is a point where an odd number of lines end. Nothing is done
/// for a layer with none, with an odd number of them, or with lines that
/// span no area; and arcs written the old way, by centre and angle, are not
/// followed.
fn with_closed_courtyards(body: &str) -> String {
    let mut body = body.trim_end().to_string();
    for layer in ["F.CrtYd", "B.CrtYd"] {
        let marks = [format!("(layer \"{layer}\")"), format!("(layer {layer})")];
        // Each courtyard line or arc: where its text is, and its two ends.
        let mut strokes: Vec<Stroke> = Vec::new();
        let mut template = None;
        let mut followed = true;
        let mut pos = 0;
        while let Some(found) = body[pos..].find("(fp_") {
            let start = pos + found;
            let Some(end) = list_end(&body, start) else {
                break;
            };
            pos = end;
            let drawing = &body[start..end];
            let (line, arc) = (
                drawing.starts_with("(fp_line"),
                drawing.starts_with("(fp_arc"),
            );
            if !(line || arc) || !marks.iter().any(|mark| drawing.contains(mark.as_str())) {
                continue;
            }
            let point = |key: &str| -> Option<(i32, i32)> {
                let rest = &drawing[drawing.find(key)? + key.len()..];
                let mut numbers = rest
                    .split(')')
                    .next()?
                    .split_whitespace()
                    .filter_map(|token| token.parse::<f64>().ok());
                let (x, y) = (numbers.next()?, numbers.next()?);
                Some((
                    (x * COURTYARD_JOIN).round() as i32,
                    (y * COURTYARD_JOIN).round() as i32,
                ))
            };
            let (Some(a), Some(b)) = (point("(start "), point("(end ")) else {
                followed = false;
                continue;
            };
            if arc && drawing.contains("(angle ") {
                followed = false;
            }
            if line && template.is_none() {
                template = Some(drawing.to_string());
            }
            strokes.push((start, end, a, b));
        }
        let Some(template) = template.filter(|_| followed) else {
            continue;
        };
        let loose_of = |strokes: &[Stroke]| {
            let mut ends: Vec<(i32, i32)> = strokes.iter().flat_map(|s| [s.2, s.3]).collect();
            ends.sort_unstable();
            let odd = ends
                .chunk_by(|a, b| a == b)
                .filter(|group| group.len() % 2 == 1);
            odd.map(|group| group[0]).collect::<Vec<_>>()
        };
        let span = |pick: fn(&(i32, i32)) -> i32| {
            let all = strokes.iter().flat_map(|s| [pick(&s.2), pick(&s.3)]);
            all.clone().max().unwrap_or(0) - all.min().unwrap_or(0)
        };
        let mut loose = loose_of(&strokes);
        // Strokes that all lie on one line, or a single stroke, bound no
        // area: a mark left on the layer, not an outline. KiCad reports it as
        // a courtyard that is not closed; without it the part has none.
        let flat = span(|p| p.0) == 0 || span(|p| p.1) == 0 || strokes.len() < 2;
        if flat && !loose.is_empty() {
            for stroke in strokes.iter().rev() {
                let from = body[..stroke.0].trim_end().len();
                body.replace_range(from..stroke.1, "");
            }
            continue;
        }
        if loose.is_empty() || loose.len() % 2 == 1 {
            continue;
        }
        // Lines from loose end to loose end: without them, is it closed?
        let (across, rest): (Vec<Stroke>, Vec<Stroke>) = strokes
            .iter()
            .copied()
            .partition(|s| loose.contains(&s.2) && loose.contains(&s.3));
        // Where the sides themselves run between loose ends (a box with both
        // diagonals), the lines to leave out are those that cut through
        // another: a side meets its neighbours only at its ends.
        let (cutting, kept): (Vec<Stroke>, Vec<Stroke>) = strokes.iter().copied().partition(|s| {
            loose.contains(&s.2)
                && loose.contains(&s.3)
                && strokes
                    .iter()
                    .any(|other| cuts((s.2, s.3), (other.2, other.3)))
        });
        let closed = |left: &[Stroke]| left.len() >= 3 && loose_of(left).is_empty();
        // Lines that end in the open, taken off one after another: a sketch
        // drawn on the courtyard layer beside the outline (a keep-out box
        // left open, a cross). If a closed outline is what remains, they
        // were never part of it.
        let (dangling, outline) = {
            let mut outline = strokes.clone();
            let mut dangling: Vec<Stroke> = Vec::new();
            loop {
                let ends: Vec<(i32, i32)> = outline.iter().flat_map(|s| [s.2, s.3]).collect();
                let alone = |p: &(i32, i32)| ends.iter().filter(|e| *e == p).count() == 1;
                let (off, on): (Vec<Stroke>, Vec<Stroke>) = outline
                    .iter()
                    .copied()
                    .partition(|s| alone(&s.2) || alone(&s.3));
                if off.is_empty() {
                    break;
                }
                dangling.extend(off);
                outline = on;
            }
            dangling.sort_unstable();
            (dangling, outline)
        };
        let extra = if !dangling.is_empty() && closed(&outline) {
            dangling
        } else if !across.is_empty() && closed(&rest) {
            across
        } else if !cutting.is_empty() && closed(&kept) {
            cutting
        } else {
            Vec::new()
        };
        if !extra.is_empty() {
            for (start, end, ..) in extra.iter().rev() {
                let from = body[..*start].trim_end().len();
                body.replace_range(from..*end, "");
            }
            continue;
        }
        while let Some(from) = loose.pop() {
            let far =
                |p: &(i32, i32)| i64::from(p.0 - from.0).pow(2) + i64::from(p.1 - from.1).pow(2);
            let Some(nearest) = (0..loose.len()).min_by_key(|&i| far(&loose[i])) else {
                break;
            };
            let to = loose.swap_remove(nearest);
            let mm = |v: i32| f64::from(v) / COURTYARD_JOIN;
            let side = with_list(
                &template,
                "(start ",
                &format!("(start {} {})", mm(from.0), mm(from.1)),
            );
            let side = with_list(&side, "(end ", &format!("(end {} {})", mm(to.0), mm(to.1)));
            let side = without_list(&without_list(&side, "(uuid "), "(tstamp ");
            body.push_str("\n\t");
            body.push_str(&side);
        }
    }
    body
}

/// Whether two straight lines cross at a point inside both of them.
fn cuts(a: ((i32, i32), (i32, i32)), b: ((i32, i32), (i32, i32))) -> bool {
    let side = |p: (i32, i32), q: (i32, i32), r: (i32, i32)| {
        let turn = i64::from(q.0 - p.0) * i64::from(r.1 - p.1)
            - i64::from(q.1 - p.1) * i64::from(r.0 - p.0);
        turn.signum()
    };
    side(a.0, a.1, b.0) * side(a.0, a.1, b.1) < 0 && side(b.0, b.1, a.0) * side(b.0, b.1, a.1) < 0
}

/// `text` with its first list that begins with `head` replaced by `new`.
fn with_list(text: &str, head: &str, new: &str) -> String {
    let Some(start) = text.find(head) else {
        return text.to_string();
    };
    let Some(end) = list_end(text, start) else {
        return text.to_string();
    };
    format!("{}{new}{}", &text[..start], &text[end..])
}

/// `text` without its first list that begins with `head`.
fn without_list(text: &str, head: &str) -> String {
    with_list(text, head, "")
}

/// `body` less every drawing (`fp_line`, `fp_arc`, …) on Edge.Cuts.
fn without_edge_drawings(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut pos = 0;
    while let Some(found) = body[pos..].find("(fp_") {
        let start = pos + found;
        let Some(end) = list_end(body, start) else {
            break;
        };
        let drawing = &body[start..end];
        let text = drawing.starts_with("(fp_text");
        let keep = text || !drawing.contains("(layer \"Edge.Cuts\"");
        out.push_str(&body[pos..if keep { end } else { start }]);
        pos = end;
    }
    out.push_str(&body[pos..]);
    out
}

/// The turn a footprint instance is placed at, as the board file would write
/// it, and what is left of its real turn past that, both in degrees.
///
/// The placed turn is the quarter turn [`board_positions`] gives the part,
/// which it picks on the angle the exporter writes: the negated one for a
/// back-side part. Taking it from the same function keeps the two in step at
/// 45 degrees, where rounding could go either way.
fn split_turn(footprint: &Footprint) -> (f64, f64) {
    let bottom = footprint.layer.to_ascii_lowercase().starts_with("b.");
    let written = if bottom {
        -footprint.rotation_deg
    } else {
        footprint.rotation_deg
    };
    let (quarter, exact) = quarter_turn(written);
    if exact {
        return (footprint.rotation_deg, 0.0);
    }
    let quarter = f64::from(quarter.degrees());
    let placed = if bottom { -quarter } else { quarter };
    (placed, footprint.rotation_deg - placed)
}

/// Whether an instance is turned by something other than a quarter turn.
fn is_odd_turn(footprint: &Footprint) -> bool {
    split_turn(footprint).1.abs() > 1e-6
}

/// `body` turned by `degrees` about the footprint's origin, as KiCad turns a
/// footprint: a point `(x, y)` goes to `(x cos + y sin, -x sin + y cos)`.
///
/// Every pad, text and drawing moves. A pad's own angle is left as it is,
/// since the board writes it absolute; so is everything inside a pad, which
/// is in the pad's frame and turns with it. A rectangle becomes a polygon
/// first: turned by anything but a quarter it is no longer a rectangle.
pub(crate) fn turn_footprint_body(body: &str, degrees: f64) -> String {
    let body = rectangles_as_polygons(body);
    let (sin, cos) = degrees.to_radians().sin_cos();
    let turned = |x: f64, y: f64| (x * cos + y * sin, -x * sin + y * cos);
    let mut pads: Vec<(usize, usize)> = Vec::new();
    let mut from = 0;
    while let Some(found) = body[from..].find("(pad ") {
        let start = from + found;
        let Some(end) = list_end(&body, start) else {
            break;
        };
        pads.push((start, end));
        from = end;
    }
    let heads = ["(at ", "(start ", "(end ", "(mid ", "(center ", "(xy "];
    let mut out = String::with_capacity(body.len() + 256);
    let mut pos = 0;
    let mut nexts = crate::pcb::NextOf::new(&heads);
    while pos < body.len() {
        let Some((start, head)) = nexts.from(&body, pos) else {
            break;
        };
        let Some(end) = list_end(&body, start) else {
            break;
        };
        out.push_str(&body[pos..start]);
        pos = end;
        let list = &body[start..end];
        // A pad's own place moves; nothing else inside the pad does.
        let inside_pad = pads.iter().find(|(a, b)| *a < start && start < *b);
        let own_place =
            inside_pad.is_some_and(|(a, _)| head == "(at " && !body[*a + 1..start].contains('('));
        if inside_pad.is_some() && !own_place {
            out.push_str(list);
            continue;
        }
        let words: Vec<&str> = list[head.len()..list.len() - 1]
            .split_whitespace()
            .collect();
        let number = |index: usize| words.get(index).and_then(|w| w.parse::<f64>().ok());
        let (Some(x), Some(y)) = (number(0), number(1)) else {
            out.push_str(list);
            continue;
        };
        let point = turned(x, y);
        out.push_str(head);
        out.push_str(&coordinate(point.0));
        out.push(' ');
        out.push_str(&coordinate(point.1));
        for word in &words[2..] {
            out.push(' ');
            out.push_str(word);
        }
        out.push(')');
    }
    out.push_str(&body[pos..]);
    out
}

/// A millimetre value as the board file writes one: six decimals at most,
/// with no trailing zeros and no `-0`.
fn coordinate(value: f64) -> String {
    let text = format!("{value:.6}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0" } else { text }.to_string()
}

/// Every `(fp_rect (start a b) (end c d) …)` of `body` as the `fp_poly` with
/// the same four corners, the rest of the list kept as it is.
fn rectangles_as_polygons(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut pos = 0;
    while let Some(found) = body[pos..].find("(fp_rect") {
        let start = pos + found;
        let Some(end) = list_end(body, start) else {
            break;
        };
        out.push_str(&body[pos..start]);
        pos = end;
        let rect = &body[start..end];
        let corner = |key: &str| -> Option<(usize, usize, f64, f64)> {
            let at = rect.find(key)?;
            let close = at + rect[at..].find(')')?;
            let mut numbers = rect[at + key.len()..close]
                .split_whitespace()
                .map(str::parse::<f64>);
            Some((at, close + 1, numbers.next()?.ok()?, numbers.next()?.ok()?))
        };
        let (Some(first), Some(second)) = (corner("(start "), corner("(end ")) else {
            out.push_str(rect);
            continue;
        };
        let (x0, y0, x1, y1) = (first.2, first.3, second.2, second.3);
        let points = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
            .iter()
            .map(|(x, y)| format!("(xy {} {})", coordinate(*x), coordinate(*y)))
            .collect::<Vec<_>>()
            .join(" ");
        out.push_str("(fp_poly (pts ");
        out.push_str(&points);
        out.push(')');
        // What follows the two corners: stroke, fill, layer, uuid.
        out.push_str(&rect[first.1.max(second.1)..]);
    }
    out.push_str(&body[pos..]);
    out
}

/// The end offset of the list that opens at `start` (one past its `)`),
/// ignoring parentheses inside a quoted string.
fn list_end(text: &str, start: usize) -> Option<usize> {
    if text.as_bytes().get(start) != Some(&b'(') {
        return None;
    }
    let bytes = text.as_bytes();
    let mut depth = 0_i32;
    let mut quoted = false;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if quoted => i += 1,
            b'"' => quoted = !quoted,
            b'(' if !quoted => depth += 1,
            b')' if !quoted => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// `text` with every top-level child list whose head is in `heads` dropped.
fn without_children(text: &str, heads: &[&str]) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    while pos < text.len() {
        let rest = text[pos..].trim_start();
        let gap = text[pos..].len() - rest.len();
        out.push_str(&text[pos..pos + gap]);
        pos += gap;
        if pos >= text.len() {
            break;
        }
        let end = list_end(text, pos)?;
        let head = text[pos + 1..]
            .trim_start()
            .split(|c: char| c.is_whitespace() || c == '(' || c == ')')
            .next()
            .unwrap_or("");
        if !heads.contains(&head) {
            out.push_str(&text[pos..end]);
        }
        pos = end;
    }
    Some(out)
}

/// Remove what belongs to the board's instance rather than the footprint's
/// definition: where it was placed, its uuid on that board, and whether the
/// board locked it.
fn strip_instance_placement(body: &str) -> Option<String> {
    without_children(body, &["at", "uuid", "locked"])
}

/// One parenthesised list with every child list whose head is in `heads`
/// dropped. The list's own head and closing paren are kept.
fn without_list_children(list: &str, heads: &[&str]) -> Option<String> {
    let open = list.find('(')?;
    let head_end = open + 1 + list[open + 1..].find(char::is_whitespace)?;
    // The head is followed by bare atoms (a pad's number, kind and shape)
    // before the first child list; keep them and start the walk there. A
    // quoted atom may itself contain `(`, so the scan ignores quotes.
    let bytes = list.as_bytes();
    let mut quoted = false;
    let mut i = head_end;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if quoted => i += 1,
            b'"' => quoted = !quoted,
            b'(' if !quoted => break,
            _ => {}
        }
        i += 1;
    }
    let body_start = i;
    let close = list.rfind(')')?;
    if body_start >= close {
        return None;
    }
    let body = without_children(&list[body_start..close], heads)?;
    Some(format!("{}{})", &list[..body_start], body))
}

/// Remove every pad's `(net …)`: a library footprint carries none, and the
/// exporter stamps the nets the design has rather than the ones the board had.
fn strip_pad_nets(body: &str) -> Option<String> {
    let mut out = String::with_capacity(body.len());
    let mut pos = 0;
    while let Some(rel) = body[pos..].find("(pad ") {
        let start = pos + rel;
        let end = list_end(body, start)?;
        out.push_str(&body[pos..start]);
        out.push_str(&without_list_children(&body[start..end], &["net"])?);
        pos = end;
    }
    out.push_str(&body[pos..]);
    Some(out)
}

fn sanitize_id(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        let character = character.to_ascii_lowercase();
        if character.is_ascii_alphanumeric() {
            out.push(character);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_matches('_').to_string()
}

/// What a part is, from its reference designator where that is telling, else
/// from its footprint's library and name.
///
/// The designator comes first because a land pattern does not say what is
/// soldered to it: capacitors sit on `R_1206` lands, and a board's own
/// library (`footprints:R_1206`) says nothing either. The pin count guards
/// against a designator that is used loosely, such as `R1` for a resistor
/// array.
fn infer_kind(refdes: &str, footprint: &str, pins: usize) -> String {
    let letters: String = refdes
        .trim()
        .chars()
        .take_while(char::is_ascii_alphabetic)
        .collect::<String>()
        .to_ascii_uppercase();
    let by_name = kind_from_footprint(footprint);
    // A footprint with no pad is a drawing: a logo, a label. Its name may
    // say LED or resistor, and it is neither. It is a mechanical item: a part
    // of the board with nothing to connect, as a mounting hole is.
    if pins == 0 && by_name != "mounting_hole" {
        return "mechanical".to_string();
    }
    let by_refdes = match (letters.as_str(), pins) {
        ("R", 2) => Some("resistor"),
        ("C", 2) => Some("capacitor"),
        ("L", 2) => Some("inductor"),
        // An LED is a `D` too; only its footprint tells.
        ("D", 2) if by_name != "led" => Some("diode"),
        ("LED", 2) => Some("led"),
        ("Q", 3..) => Some("transistor"),
        ("X" | "Y", 2..=4) => Some("crystal"),
        ("F", 2) => Some("fuse"),
        ("J" | "P" | "CON", _) => Some("connector"),
        ("SW", 2..) => Some("switch"),
        _ => None,
    };
    by_refdes.unwrap_or(by_name).to_string()
}

/// Conservative kind from the footprint's library and name.
fn kind_from_footprint(footprint: &str) -> &'static str {
    let lower = footprint.to_ascii_lowercase();
    if lower.contains("mountinghole") || lower.contains("mounting_hole") {
        "mounting_hole"
    } else if lower.contains("fiducial") {
        // A mark for the assembly camera: copper, and nothing to connect.
        "fiducial"
    } else if lower.contains("pinheader") || lower.contains("connector") || lower.contains("usb") {
        "connector"
    } else if lower.contains("capacitor") {
        "capacitor"
    } else if lower.contains("resistor") {
        "resistor"
    } else if lower.contains("inductor") {
        "inductor"
    } else if lower.contains("led") {
        "led"
    } else if lower.contains("diode") {
        "diode"
    } else if lower.contains("crystal") {
        "crystal"
    } else if lower.contains("switch") || lower.contains("button") {
        "switch"
    } else if lower.contains("fuse") {
        "fuse"
    } else if lower.contains("relay") {
        "relay"
    } else {
        "ic"
    }
}

/// A generated part in the Tier-2 registry shape: pins named by pad number,
/// `provenance.source = imported`, no reviewer. It names the KiCad footprint
/// rather than a symbol, because a board carries no symbol.
fn generated_part_toml(id: &str, kind: &str, footprint: &str, pins: &[GeneratedPin]) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "id = \"{id}\"");
    let _ = writeln!(out, "kind = \"{kind}\"");
    let _ = writeln!(
        out,
        "description = \"Imported from KiCad footprint {}; pins are named by pad number and are unverified until reviewed\"",
        toml_string(footprint)
    );
    let _ = writeln!(out, "kicad_footprint = \"{}\"", toml_string(footprint));
    let _ = writeln!(out);
    let _ = writeln!(out, "[provenance]");
    let _ = writeln!(out, "source = \"imported\"");
    let _ = writeln!(out, "generator = \"synth-import-kicad 0.1\"");
    let _ = writeln!(out, "reviewed_by = \"\"");
    for pin in pins {
        let _ = writeln!(out);
        let _ = writeln!(out, "[[pins]]");
        let _ = writeln!(out, "name = \"{}\"", toml_string(&pin.name));
        let _ = writeln!(out, "number = \"{}\"", toml_string(&pin.number));
        let _ = writeln!(out, "electrical_type = \"passive\"");
    }
    out
}

/// A value safe inside a TOML basic string. `escape` alone leaves a control
/// character raw, which can end the string or make the file unparseable, so a
/// hostile footprint id could write fields of its own.
fn toml_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            character if character.is_control() => {
                let _ = write!(out, "\\u{:04X}", u32::from(character));
            }
            character => out.push(character),
        }
    }
    out
}

/// Match a footprint to a registry part by LCSC, MPN, part id plus footprint,
/// then footprint alone.
fn find_part<'a>(
    footprint: &Footprint,
    registry: &'a synth_registry::Registry,
) -> Option<(&'a synth_registry::Part, &'static str)> {
    let (part, how) = find_part_any(footprint, registry)?;
    Some((live(registry, part, footprint), how))
}

/// The live part an obsolete match stands for.
///
/// A board that still carries a retired part must import to source that
/// compiles; the registry's own diagnostic tells the user to migrate to the
/// part's substitute. A substitute only stands in when it has every pad the
/// footprint uses — a different pad map is not a drop-in replacement, and
/// swapping it would silently rewire the board.
fn live<'a>(
    registry: &'a synth_registry::Registry,
    part: &'a synth_registry::Part,
    footprint: &Footprint,
) -> &'a synth_registry::Part {
    if part.lifecycle != synth_registry::Lifecycle::Obsolete {
        return part;
    }
    let pads: BTreeSet<&str> = footprint
        .pads
        .iter()
        .filter(|pad| !pad.number.is_empty())
        .map(|pad| pad.number.as_str())
        .collect();
    for id in &part.substitutes {
        if let Some(candidate) = registry.lookup(id.as_str())
            && candidate.lifecycle != synth_registry::Lifecycle::Obsolete
            && pads
                .iter()
                .all(|pad| candidate.pins.iter().any(|pin| pin.number.0 == *pad))
        {
            return candidate;
        }
    }
    part
}

fn find_part_any<'a>(
    footprint: &Footprint,
    registry: &'a synth_registry::Registry,
) -> Option<(&'a synth_registry::Part, &'static str)> {
    if let Some(code) = property_any(footprint, &["LCSC", "LCSC Part", "LCSC Part #"])
        && let Some(part) = find_by(
            registry,
            |p| {
                p.lcsc_pn
                    .as_deref()
                    .is_some_and(|v| v.eq_ignore_ascii_case(&code))
            },
            footprint,
        )
    {
        return Some((part, "lcsc"));
    }
    if let Some(mpn) = property_any(footprint, &["MPN", "Manufacturer Part Number"])
        && let Some(part) = find_by(
            registry,
            |p| {
                p.mpn
                    .as_deref()
                    .is_some_and(|v| v.eq_ignore_ascii_case(&mpn))
            },
            footprint,
        )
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

/// The best candidate for a match, preferring the part whose KiCad footprint
/// is the one on the board.
///
/// One chip is often in the registry twice, once per package (`w25q128_flash`
/// and `w25q128_flash_208mil` share an LCSC number). Picking the first by id
/// imports the board's 208-mil flash as the narrower package, and the export
/// then moves every pad out from under the copper that was routed to it. The
/// board says which package it has; that part wins.
fn find_by<'a>(
    registry: &'a synth_registry::Registry,
    predicate: impl Fn(&synth_registry::Part) -> bool,
    footprint: &Footprint,
) -> Option<&'a synth_registry::Part> {
    let mut candidates: Vec<&synth_registry::Part> = registry
        .iter()
        .filter(|(_, part)| predicate(part))
        .map(|(_, part)| part)
        .collect();
    candidates.sort_by(|a, b| {
        let a_matches = a
            .kicad_footprint
            .as_deref()
            .is_some_and(|f| f.eq_ignore_ascii_case(&footprint.lib_id));
        let b_matches = b
            .kicad_footprint
            .as_deref()
            .is_some_and(|f| f.eq_ignore_ascii_case(&footprint.lib_id));
        (!a_matches, a.id.as_str()).cmp(&(!b_matches, b.id.as_str()))
    });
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

/// Fold the schematic into the board import: sheet groups, symbol
/// properties, no-connects, power nets, and every disagreement reported.
fn reconcile(
    matched: &mut MatchedBoard<'_>,
    drawing: &schematic::Schematic,
    report: &mut ImportReport,
) {
    let board_refs: BTreeSet<String> = matched
        .parts
        .iter()
        .map(|part| part.footprint.reference.trim().to_string())
        .collect();
    for part in &mut matched.parts {
        let refdes = part.footprint.reference.trim().to_string();
        if let Some(symbol) = drawing.symbols.get(&refdes) {
            part.sheet = Some(symbol.sheet.clone());
            if let Some(mpn) = symbol.mpn.as_deref().filter(|mpn| !mpn.is_empty()) {
                part.mpn = Some(mpn.to_string());
            }
            if let Some(lcsc) = symbol.lcsc.as_deref().filter(|lcsc| !lcsc.is_empty()) {
                part.lcsc_pn = Some(lcsc.to_string());
            }
            if let Some(footprint) = symbol
                .footprint
                .as_deref()
                .filter(|footprint| !footprint.is_empty())
                && !footprint.eq_ignore_ascii_case(&part.footprint.lib_id)
            {
                report.warn_in(
                    &drawing.file,
                    "W-SYNTH-KICAD-104",
                    "schematic",
                    &refdes,
                    format!(
                        "the schematic gives footprint `{footprint}` but the board has `{}`; the board wins",
                        part.footprint.lib_id
                    ),
                );
            }
        } else {
            part.sheet = Some("not in schematic".to_string());
            report.warn(
                "W-SYNTH-KICAD-104",
                "schematic",
                &refdes,
                "the component is on the board but not in the schematic; it is grouped under `not in schematic`",
            );
        }
    }
    for refdes in drawing.symbols.keys() {
        if !board_refs.contains(refdes) {
            report.warn_in(
                &drawing.file,
                "W-SYNTH-KICAD-104",
                "schematic",
                refdes,
                "the symbol is in the schematic but not on the board; it was not merged",
            );
        }
    }
    matched.power_nets.clone_from(&drawing.power_nets);
    for (refdes, number) in &drawing.no_connects {
        let Some(part) = matched
            .parts
            .iter()
            .find(|part| part.footprint.reference.trim() == refdes)
        else {
            report.warn_in(
                &drawing.file,
                "W-SYNTH-KICAD-104",
                "schematic",
                refdes,
                format!("a no-connect names `{refdes}`, which is not on the board"),
            );
            continue;
        };
        match part.pin_names.get(number).filter(|pin| is_identifier(pin)) {
            Some(pin) => matched.no_connects.push(format!("{refdes}.{pin}")),
            None => report.warn_in(
                &drawing.file,
                "W-SYNTH-KICAD-104",
                "schematic",
                refdes,
                format!("a no-connect is on pad `{number}`, which is not an imported pin"),
            ),
        }
    }
    matched.no_connects.sort();
    matched.no_connects.dedup();
}

/// The board's stackup, when Synth can express it: 2, 4 or 6 alternating
/// copper and dielectric layers, each with a thickness, and every dielectric
/// with a dielectric constant. Anything else is reported and left out rather
/// than approximated, because a wrong stackup feeds the SI rules.
fn import_stackup(board: &PcbBoard, report: &mut ImportReport) -> Option<Vec<StackupEntry>> {
    let board_name = report.board_name.clone();
    let Some(entries) = board.stackup.as_ref() else {
        report.warn(
            "W-SYNTH-KICAD-103",
            "stackup",
            &board_name,
            "the board declares no stackup; the exporter's default thickness applies",
        );
        return None;
    };
    let copper = entries
        .iter()
        .filter(|entry| matches!(entry, StackupEntry::Copper { .. }))
        .count();
    if !matches!(copper, 2 | 4 | 6) {
        report.warn(
            "W-SYNTH-KICAD-103",
            "stackup",
            &board_name,
            format!(
                "Synth stackups cover 2, 4 or 6 copper layers; this board has {copper}, so its stackup was not imported"
            ),
        );
        return None;
    }
    let starts_and_ends_with_copper = matches!(entries.first(), Some(StackupEntry::Copper { .. }))
        && matches!(entries.last(), Some(StackupEntry::Copper { .. }));
    let alternates = entries.windows(2).all(|pair| {
        matches!(
            (&pair[0], &pair[1]),
            (StackupEntry::Copper { .. }, StackupEntry::Insulator { .. })
                | (StackupEntry::Insulator { .. }, StackupEntry::Copper { .. })
        )
    });
    if !starts_and_ends_with_copper || !alternates {
        report.warn(
            "W-SYNTH-KICAD-103",
            "stackup",
            &board_name,
            "the stackup does not alternate copper and dielectric layers from the top copper to the bottom; it was not imported",
        );
        return None;
    }
    for (index, entry) in entries.iter().enumerate() {
        match entry {
            StackupEntry::Copper { thickness_nm } if *thickness_nm > 0 => {}
            StackupEntry::Insulator {
                thickness_nm,
                er: Some(er),
                ..
            } if *thickness_nm > 0 && er.is_finite() && *er > 0.0 => {}
            _ => {
                report.warn(
                    "W-SYNTH-KICAD-103",
                    "stackup",
                    &board_name,
                    format!(
                        "stackup layer {} has no usable thickness or dielectric constant; the stackup was not imported",
                        index + 1
                    ),
                );
                return None;
            }
        }
    }
    if entries.iter().any(|entry| {
        matches!(
            entry,
            StackupEntry::Insulator {
                loss_tangent: Some(_),
                ..
            }
        )
    }) {
        report.warn(
            "W-SYNTH-KICAD-103",
            "stackup",
            &board_name,
            "loss tangent is not part of Synth's stackup model; it was not imported",
        );
    }
    report.stackup = true;
    Some(entries.clone())
}

fn render_source(input: SourceRender<'_, '_>) -> String {
    let SourceRender {
        board,
        board_name,
        matched,
        outline,
        stackup,
        net_classes,
        planes,
        report,
    } = input;
    let areas = net_classes.areas.as_slice();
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
    // The designer put vias in pads, so the board is built by a process that
    // fills them. Said only where the default process offers it on this many
    // layers: elsewhere it would name a process nobody chose to pay for.
    // Each such part says so itself, where it is declared: the fill is for
    // the pads the designer drilled, not for every pad of the board.
    let filled =
        if synth_drc::ManufacturerProfile::for_layers("jlc-standard", report.layers).via_in_pad {
            parts_with_vias_in_pads(board)
        } else {
            BTreeSet::new()
        };
    if !filled.is_empty() {
        let _ = writeln!(out, "  requires via_in_pad");
    }
    if let Some(outline) = outline {
        match outline.rectangle {
            Some((width, height)) if layout_fits(width, height, matched) => {
                // The frame keeps the placer from compacting the pinned sidecar
                // positions. The edge inset is the placer's: a part whose
                // courtyard comes closer than it would be rejected against a
                // declared outline, so such a board declares none.
                let _ = writeln!(
                    out,
                    "  outline {}mm x {}mm reason \"imported from KiCad\"",
                    trim_mm(width),
                    trim_mm(height)
                );
            }
            Some(_) => report.warn(
                "W-SYNTH-KICAD-103",
                "outline",
                board_name,
                "parts sit inside the placer's edge inset, so the source declares no `outline`; the exact outline is in the placement sidecar and the placer may compact the imported positions",
            ),
            None => report.warn(
                "W-SYNTH-KICAD-103",
                "outline",
                board_name,
                "the board outline is not a rectangle at the origin; it is imported into the placement sidecar but cannot be written as an `outline` statement",
            ),
        }
    }

    if let Some(stackup) = stackup {
        out.push('\n');
        let _ = writeln!(out, "  stackup {{");
        for entry in stackup {
            match entry {
                StackupEntry::Copper { thickness_nm } => {
                    let _ = writeln!(
                        out,
                        "    copper {}mm",
                        trim_mm(synth_geometry::nm_to_mm(*thickness_nm))
                    );
                }
                StackupEntry::Insulator {
                    thickness_nm,
                    er,
                    material,
                    ..
                } => {
                    let mut line = format!(
                        "    insulator {}mm er {}",
                        trim_mm(synth_geometry::nm_to_mm(*thickness_nm)),
                        er.unwrap_or_default()
                    );
                    if let Some(material) = material.as_deref().filter(|m| !m.is_empty()) {
                        let _ = write!(line, " material \"{}\"", escape(material));
                    }
                    let _ = writeln!(out, "{line}");
                }
            }
        }
        let _ = writeln!(out, "  }}");
    }

    // The import names no manufacturer, so the board is held to its own
    // limits, the ones its KiCad project states.
    if !net_classes.limits.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "  limits {{");
        for (name, value) in &net_classes.limits {
            let _ = writeln!(out, "    {name} {}mm", trim_mm(*value));
            // The board's own copper breaks this limit. It is written as
            // stated; the owner settles it one of two ways.
            if let Some(broken) = net_classes
                .mismatches
                .iter()
                .find(|m| m.area.is_none() && m.limit == *name)
            {
                let _ = writeln!(
                    out,
                    "    // W-SYNTH-KICAD-110: {} {} below this limit, the smallest {}mm.",
                    broken.items,
                    broken.what,
                    trim_mm(broken.found_mm)
                );
                if let Some(override_line) = broken.override_line() {
                    let _ = writeln!(
                        out,
                        "    // Either change the line above to:  {}",
                        broken.limit_line()
                    );
                    let _ = writeln!(
                        out,
                        "    // or keep it and add, after this block:  {override_line}"
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "    // The measured ring has no positive width; correct the pad geometry before continuing."
                    );
                }
            }
        }
        let _ = writeln!(out, "  }}");
    }

    if let Some((found_mm, holes)) = net_classes.hole_gap {
        let _ = writeln!(
            out,
            "\n  // W-SYNTH-KICAD-111: {holes} via hole(s) have other copper closer than the default\n  \
             // manufacturer allows, and the project states no limit. To keep the designer's\n  \
             // spacing, add to `limits`:  min_hole_clearance {}mm",
            trim_mm(found_mm)
        );
    }

    // The named rule areas, each with the limits the board's rules state
    // for copper inside it.
    for area in areas {
        out.push('\n');
        let _ = writeln!(out, "  area \"{}\" {{", escape(&area.name));
        let vertices = area
            .polygon
            .iter()
            .map(|(x, y)| format!("({}mm, {}mm)", exact_mm(x.0), exact_mm(y.0)))
            .collect::<Vec<_>>()
            .join(" ");
        let _ = writeln!(out, "    polygon {vertices}");
        if !area.layers.is_empty() {
            let layers = area
                .layers
                .iter()
                .map(|layer| format!("\"{layer}\""))
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(out, "    layers {layers}");
        }
        if !area.limits.is_empty() {
            let _ = writeln!(out, "    limits {{");
            for (name, stated) in area.limits.entries() {
                let Some(stated) = stated else {
                    continue;
                };
                let _ = writeln!(out, "      {name} {}mm", exact_mm(stated.0));
                if let Some(broken) = net_classes
                    .mismatches
                    .iter()
                    .find(|m| m.area.as_deref() == Some(area.name.as_str()) && m.limit == name)
                {
                    let _ = writeln!(
                        out,
                        "      // W-SYNTH-KICAD-110: {} {} in this area below this limit, the smallest {}mm.",
                        broken.items,
                        broken.what,
                        trim_mm(broken.found_mm)
                    );
                }
            }
            let _ = writeln!(out, "    }}");
        }
        let _ = writeln!(out, "  }}");
    }

    for class in &net_classes.classes {
        out.push('\n');
        let _ = writeln!(out, "  netclass \"{}\" {{", escape(&class.name));
        if let Some(width) = class.trace_width_mm {
            let _ = writeln!(out, "    trace_width {}mm", trim_mm(width));
        }
        if let Some(clearance) = class.clearance_mm {
            let _ = writeln!(out, "    clearance {}mm", trim_mm(clearance));
        }
        if let Some(diameter) = class.via_diameter_mm {
            let _ = writeln!(out, "    via_diameter {}mm", trim_mm(diameter));
        }
        if let Some(drill) = class.via_drill_mm {
            let _ = writeln!(out, "    via_drill {}mm", trim_mm(drill));
        }
        if !class.plane_layers.is_empty() {
            let quoted = |layers: &mut dyn Iterator<Item = &str>| {
                layers
                    .map(|layer| format!("\"{layer}\""))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let mut filled = class.plane_layers.iter().map(String::as_str);
            let _ = writeln!(out, "    plane {}", quoted(&mut filled));
            if !class.ground {
                // The faces stay open to the short tracks that reach the plane.
                let mut layers = std::iter::once("F.Cu")
                    .chain(class.plane_layers.iter().map(String::as_str))
                    .chain(std::iter::once("B.Cu"));
                let _ = writeln!(out, "    layers {}", quoted(&mut layers));
            }
        }
        let _ = writeln!(out, "  }}");
    }

    for keepout in import_keepouts(board, areas, report) {
        out.push('\n');
        let _ = writeln!(out, "  keepout {} {{", keepout.name);
        let _ = writeln!(
            out,
            "    at {}mm {}mm",
            trim_mm(keepout.centre.0),
            trim_mm(keepout.centre.1)
        );
        let _ = writeln!(out, "    radius {}mm", trim_mm(keepout.radius));
        if !keepout.layers.is_empty() {
            let layers = keepout
                .layers
                .iter()
                .map(|layer| format!("\"{layer}\""))
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(out, "    layers {layers}");
        }
        let _ = writeln!(out, "  }}");
    }

    let grouped = matched.parts.iter().any(|part| part.sheet.is_some());
    if grouped {
        let mut groups: Vec<String> = report.sheets.clone();
        for part in &matched.parts {
            if let Some(sheet) = &part.sheet
                && !groups.contains(sheet)
            {
                groups.push(sheet.clone());
            }
        }
        for group in groups {
            out.push('\n');
            let _ = writeln!(out, "  group \"{}\" {{", escape(&group));
            for part in matched
                .parts
                .iter()
                .filter(|part| part.sheet.as_deref() == Some(group.as_str()))
            {
                render_component(&mut out, part, &filled, "    ");
            }
            let _ = writeln!(out, "  }}");
        }
    } else {
        for part in &matched.parts {
            out.push('\n');
            render_component(&mut out, part, &filled, "  ");
        }
    }

    let mut lone_pins: BTreeSet<String> = BTreeSet::new();
    // The nets the source declares. A pour can only name one of these.
    let mut written_nets: BTreeSet<&str> = BTreeSet::new();
    let part_no_connects = part_no_connect_pins(&matched.parts);
    for (net, endpoints) in &matched.nets {
        if endpoints.is_empty() {
            continue;
        }
        // KiCad names an unused pad's net `unconnected-(REF-PadN)`. When the
        // schematic marks that pin no-connect, the pin is declared once, as
        // a no-connect: Synth rejects a pin that is also wired.
        if let [(refdes, pin)] = endpoints.as_slice()
            && matched.no_connects.contains(&format!("{refdes}.{pin}"))
        {
            continue;
        }
        // A registry-declared no-connect must stay unwired even when KiCad
        // assigned its pad a net of its own.
        if let [(refdes, pin)] = endpoints.as_slice()
            && part_no_connects.contains(&format!("{refdes}.{pin}"))
        {
            continue;
        }
        // Several pads of one part can share a pin name and each be unused:
        // KiCad then gives every one a net of its own. They are one pin
        // here, and one pin on two nets is a short, so the pin is wired once.
        if net.starts_with("unconnected-(") && lone_pin_again(endpoints, &mut lone_pins) {
            continue;
        }
        let _ = writeln!(out);
        written_nets.insert(net.as_str());
        let list = endpoints
            .iter()
            .map(|(refdes, pin)| format!("{refdes}.{pin}"))
            .collect::<Vec<_>>()
            .join(", ");
        let class = net_classes.assignments.get(net).map_or_else(String::new, |class| {
            if net_classes.declared(class) {
                format!(" class \"{}\"", escape(class))
            } else {
                report.warn(
                    "W-SYNTH-KICAD-103",
                    "netclass",
                    class,
                    format!("net `{net}` is assigned to class `{class}`, which the imported net classes do not declare; the net joins no class"),
                );
                String::new()
            }
        });
        if matched.power_nets.contains(net) {
            match net_voltage(net) {
                Some(voltage) => {
                    let _ = writeln!(
                        out,
                        "  power \"{}\" {}v{class} {{ {list} }}",
                        escape(net),
                        trim_mm(voltage)
                    );
                    continue;
                }
                None => {
                    report.warn(
                        "W-SYNTH-KICAD-103",
                        "power",
                        net,
                        "the schematic drives this net with a power symbol but its name carries no nominal voltage; it is declared as a plain net",
                    );
                }
            }
        }
        let _ = writeln!(out, "  net \"{}\"{class} {{ {list} }}", escape(net));
    }

    // Declared nets nothing on the board touches cannot be represented as
    // pad membership; keep them as empty rails so names survive.
    for net in board.net_names() {
        if net.is_empty() || matched.nets.contains_key(&net) {
            continue;
        }
        report.warn(
            "W-SYNTH-KICAD-103",
            "net",
            &net,
            format!("net `{net}` has no pad on the board; it was not imported"),
        );
    }

    for pour in import_pours(board, &written_nets, planes, outline, report) {
        let _ = writeln!(out);
        let _ = writeln!(out, "  pour \"{}\" {{", escape(&pour.net));
        let vertices = pour
            .polygon
            .iter()
            .map(|point| format!("({}mm, {}mm)", trim_nm(point.x_nm), trim_nm(point.y_nm)))
            .collect::<Vec<_>>()
            .join(" ");
        let _ = writeln!(out, "    polygon {vertices}");
        let layers = pour
            .layers
            .iter()
            .map(|layer| format!("\"{layer}\""))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(out, "    layers {layers}");
        let _ = writeln!(out, "  }}");
    }

    if !matched.no_connects.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "  no_connect {}", matched.no_connects.join(", "));
    }

    if !report.accepted_findings.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "  // Findings the KiCad project had switched off or downgraded, carried\n  // across one by one. Each is the designer's choice; one that appears\n  // later is not covered."
        );
        for finding in &report.accepted_findings {
            let _ = writeln!(out, "  {}", finding.statement());
        }
    }

    out.push_str("}\n");
    out
}

/// One `component` line at `indent`, with the per-instance sourcing the
/// source can carry. A property the registry part already declares is left
/// out: the registry is the authority for it.
fn render_component(
    out: &mut String,
    part: &MatchedPart<'_>,
    filled: &BTreeSet<String>,
    indent: &str,
) {
    let mut attributes = String::new();
    if !part.footprint.value.trim().is_empty() {
        let _ = write!(attributes, " value \"{}\"", escape(&part.footprint.value));
    }
    if part.part.and_then(|part| part.lcsc_pn.as_deref()).is_none()
        && let Some(lcsc) = part.lcsc_pn.as_deref().filter(|value| !value.is_empty())
    {
        let _ = write!(attributes, " lcsc_pn \"{}\"", escape(lcsc));
    }
    if part.part.and_then(|part| part.mpn.as_deref()).is_none()
        && let Some(mpn) = part.mpn.as_deref().filter(|value| !value.is_empty())
    {
        let _ = write!(attributes, " mpn \"{}\"", escape(mpn));
    }
    let _ = writeln!(
        out,
        "{indent}component {}: {} \"{}\"{attributes}{}",
        part.footprint.reference.trim(),
        part.kind,
        part.part_id,
        // The designer's way out of this part's pads is a via in them.
        if filled.contains(part.footprint.reference.trim()) {
            format!(" {{\n{indent}  escape {{ method underpad }}\n{indent}}}")
        } else {
            String::new()
        }
    );
}

/// The nominal voltage a power-net name carries (`+3V3` → 3.3, `5V` → 5,
/// `GND` → 0). `None` when the name says nothing.
fn net_voltage(name: &str) -> Option<f64> {
    let upper = name.to_ascii_uppercase();
    if upper.starts_with("GND") || upper.starts_with("VSS") || upper.ends_with("GND") {
        return Some(0.0);
    }
    let rest = upper.trim_start_matches('+');
    let (value, fraction) = rest.split_once('V')?;
    if fraction.is_empty() {
        return value.parse().ok();
    }
    if fraction.chars().all(|character| character.is_ascii_digit()) {
        return format!("{value}.{fraction}").parse().ok();
    }
    None
}

/// The board's outer Edge.Cuts boundary, as imported.
struct BoardOutline {
    /// The closed outer boundary in board millimetres, first point not
    /// repeated at the end.
    polygon: Vec<(f64, f64)>,
    /// `Some((width, height))` when the boundary is an axis-aligned rectangle
    /// whose lower-left corner is the origin: the only shape an `outline`
    /// statement can express exactly.
    rectangle: Option<(f64, f64)>,
}

/// How much of the board a supply's zones, or those of all grounds together,
/// cover on a layer that is a plane. Less is a local fill, which stays with the
/// imported copper.
const PLANE_SHARE: f64 = 0.5;

type CoveragePoint = (f64, f64);
type CoveragePolygon = Vec<CoveragePoint>;
type CoverageMap = BTreeMap<(String, String), Vec<CoveragePolygon>>;
type PolygonEdges = Vec<Vec<(CoveragePoint, CoveragePoint)>>;

/// Area covered by the union of the supplied simple polygons.
///
/// A scanline sweep adds every vertex and every crossing between polygon
/// edges as an event. Between consecutive events, the union's horizontal
/// width is linear, so the trapezoid area is exact. This avoids counting
/// overlapping KiCad zone fills more than once.
pub(crate) fn polygon_union_area(polygons: &[CoveragePolygon]) -> f64 {
    let edges: PolygonEdges = polygons
        .iter()
        .map(|polygon| {
            polygon
                .iter()
                .copied()
                .zip(polygon.iter().copied().cycle().skip(1))
                .take(polygon.len())
                .collect()
        })
        .collect();
    let mut events: Vec<f64> = polygons
        .iter()
        .flat_map(|polygon| polygon.iter().map(|point| point.1))
        .collect();

    // Polygon edges can exchange their left-to-right order inside a slab;
    // include those crossings so the union width stays linear there.
    for (first, first_edges) in edges.iter().enumerate() {
        for second_edges in edges.iter().skip(first + 1) {
            for &((ax, ay), (bx, by)) in first_edges {
                for &((cx, cy), (dx, dy)) in second_edges {
                    let (rx, ry, sx, sy) = (bx - ax, by - ay, dx - cx, dy - cy);
                    let denominator = rx * sy - ry * sx;
                    if denominator.abs() <= f64::EPSILON {
                        continue;
                    }
                    let (qx, qy) = (cx - ax, cy - ay);
                    let t = (qx * sy - qy * sx) / denominator;
                    let u = (qx * ry - qy * rx) / denominator;
                    if t > 0.0 && t < 1.0 && u > 0.0 && u < 1.0 {
                        events.push(ay + t * ry);
                    }
                }
            }
        }
    }
    events.sort_by(f64::total_cmp);
    events.dedup_by(|a, b| (*a - *b).abs() <= 1.0e-10);

    let union_width = |y: f64| {
        let mut intervals = Vec::new();
        for polygon_edges in &edges {
            let mut crossings: Vec<f64> = polygon_edges
                .iter()
                .filter_map(|&((ax, ay), (bx, by))| {
                    if (ay <= y && y < by) || (by <= y && y < ay) {
                        Some(ax + (y - ay) * (bx - ax) / (by - ay))
                    } else {
                        None
                    }
                })
                .collect();
            crossings.sort_by(f64::total_cmp);
            intervals.extend(
                crossings
                    .windows(2)
                    .step_by(2)
                    .map(|pair| (pair[0], pair[1])),
            );
        }
        intervals.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
        let mut width = 0.0;
        let mut current: Option<(f64, f64)> = None;
        for (start, end) in intervals {
            match current {
                Some((left, right)) if start <= right => current = Some((left, right.max(end))),
                Some((left, right)) => {
                    width += right - left;
                    current = Some((start, end));
                }
                None => current = Some((start, end)),
            }
        }
        if let Some((left, right)) = current {
            width += right - left;
        }
        width
    };

    events
        .windows(2)
        .filter(|slab| slab[1] > slab[0])
        .map(|slab| {
            let height = slab[1] - slab[0];
            (union_width(slab[0] + height * 0.25) + union_width(slab[0] + height * 0.75)) * height
                / 2.0
        })
        .sum()
}

/// The nets that fill a layer, each with their layers: a supply the inner layers
/// it owns, a ground any layer, faces included.
///
/// The exporter pours ground on every plane layer the design says nothing
/// about. A supply plane that is not declared would come back as ground, and a
/// face the board keeps for signals would be flooded.
fn planes(
    board: &PcbBoard,
    matched: &MatchedBoard<'_>,
    outline: Option<&BoardOutline>,
) -> BTreeMap<String, Vec<String>> {
    let area = |points: &[(f64, f64)]| {
        let next = points.iter().cycle().skip(1);
        let twice: f64 = points
            .iter()
            .zip(next)
            .map(|(a, b)| a.0 * b.1 - b.0 * a.1)
            .sum();
        twice.abs() / 2.0
    };
    let whole = outline.map_or(0.0, |outline| area(&outline.polygon));
    let mut covered = CoverageMap::new();
    // Split grounds share a layer, so measure the union of all ground nets.
    let mut grounded: BTreeMap<String, Vec<CoveragePolygon>> = BTreeMap::new();
    let mut poured = CoverageMap::new();
    for zone in board.zones.iter().filter(|zone| !zone.rule_area) {
        let Some(net) = zone.net_name.as_deref() else {
            continue;
        };
        if !matched.nets.contains_key(net) {
            continue;
        }
        let ground = net_voltage(net) == Some(0.0);
        // What a supply's pour really covers is its fill: the outline of a
        // pour that others are cut out of spans the whole layer, and a layer
        // split between rails would read as a plane of each of them. Separate
        // zones on the same net can overlap, so measure their union below.
        if !ground {
            for (layer, fills) in &zone.fills {
                let polygons = poured.entry((layer.clone(), net.to_string())).or_default();
                polygons.extend(fills.iter().map(|fill| {
                    fill.iter()
                        .map(|p| {
                            (
                                synth_geometry::nm_to_mm(p.x_nm),
                                synth_geometry::nm_to_mm(p.y_nm),
                            )
                        })
                        .collect()
                }));
            }
        }
        for (layer, points) in &zone.outlines {
            if !ground && !layer.starts_with("In") {
                continue;
            }
            let points: CoveragePolygon = points
                .iter()
                .map(|p| {
                    (
                        synth_geometry::nm_to_mm(p.x_nm),
                        synth_geometry::nm_to_mm(p.y_nm),
                    )
                })
                .collect();
            covered
                .entry((layer.clone(), net.to_string()))
                .or_default()
                .push(points.clone());
            if ground {
                grounded.entry(layer.clone()).or_default().push(points);
            }
        }
    }
    let mut planes: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if whole <= 0.0 {
        return planes;
    }
    // A layer is the plane of one supply. Two that both cover half of it by
    // their outlines share it by region, and written as two planes each
    // would be poured over the whole board, one starving the other.
    let mut supply: BTreeMap<String, (f64, String)> = BTreeMap::new();
    for ((layer, net), polygons) in covered {
        if net_voltage(&net) == Some(0.0) {
            let size = grounded.get(&layer).map_or_else(
                || polygon_union_area(&polygons),
                |ground| polygon_union_area(ground),
            );
            if size >= PLANE_SHARE * whole {
                planes.entry(net).or_default().push(layer);
            }
            continue;
        }
        let size = poured
            .get(&(layer.clone(), net.clone()))
            .map(|polygons| polygon_union_area(polygons))
            .filter(|size| *size > 0.0)
            .unwrap_or_else(|| polygon_union_area(&polygons));
        hold_layer(&mut supply, whole, layer, net, size);
    }
    for (layer, (_, net)) in supply {
        planes.entry(net).or_default().push(layer);
    }
    planes
}

/// Give `layer` to `net` as its plane when its copper covers enough of a
/// board of area `whole`, and more than the supply holding the layer so far.
fn hold_layer(
    supply: &mut BTreeMap<String, (f64, String)>,
    whole: f64,
    layer: String,
    net: String,
    size: f64,
) {
    if size >= PLANE_SHARE * whole && supply.get(&layer).is_none_or(|held| size > held.0) {
        supply.insert(layer, (size, net));
    }
}

/// Read the outer Edge.Cuts loop. Cutouts (inner loops) are reported, not
/// silently dropped: the placement sidecar holds one closed outline.
fn board_outline(board: &PcbBoard, report: &mut ImportReport) -> Option<BoardOutline> {
    let board_name = report.board_name.clone();
    if board.edge_cuts.is_empty() {
        report.warn(
            "W-SYNTH-KICAD-103",
            "outline",
            &board_name,
            "the board has no Edge.Cuts line, rectangle, arc, polygon or circle; no outline was imported and the exported board is auto-sized",
        );
        return None;
    }
    let (loops, open) = outline_loops(&board.edge_cuts);
    let cutouts = loops.len().saturating_sub(1);
    let outer = loops
        .into_iter()
        .map(|points| {
            let (min_x, max_x, min_y, max_y) = bbox(&points);
            (points, (max_x - min_x) * (max_y - min_y))
        })
        .max_by(|(_, a), (_, b)| a.total_cmp(b))
        .map(|(points, _)| points);
    // A stray line on Edge.Cuts beside a closed boundary does not take the
    // boundary away: the loop that holds every part is the board. With no
    // such loop there is nothing to tell the board's size from.
    let outer = outer.filter(|points| {
        let (min_x, max_x, min_y, max_y) = bbox(points);
        open == 0
            || board.footprints.iter().all(|footprint| {
                let (x, y) = (footprint.at.x_mm(), footprint.at.y_mm());
                (min_x..=max_x).contains(&x) && (min_y..=max_y).contains(&y)
            })
    });
    let Some(outer) = outer else {
        report.warn(
            "W-SYNTH-KICAD-103",
            "outline",
            &board_name,
            format!(
                "{open} Edge.Cuts chain(s) did not close; no outline was imported and the exported board is auto-sized"
            ),
        );
        return None;
    };
    if open > 0 {
        report.warn(
            "W-SYNTH-KICAD-103",
            "outline",
            &board_name,
            format!(
                "{open} Edge.Cuts chain(s) did not close and were left out; the closed boundary round every part is the outline"
            ),
        );
    }
    if cutouts > 0 {
        report.warn(
            "W-SYNTH-KICAD-103",
            "outline",
            &board_name,
            format!(
                "the board has {cutouts} inner cutout(s) on Edge.Cuts; only the outer boundary is imported"
            ),
        );
    }
    let (min_x, max_x, min_y, max_y) = bbox(&outer);
    let at_origin = min_x.abs() < 0.001 && min_y.abs() < 0.001;
    let rectangle =
        (outer.len() == 4 && at_origin && axis_aligned_rectangle(&outer)).then_some((max_x, max_y));
    Some(BoardOutline {
        polygon: outer,
        rectangle,
    })
}

/// The width and height, in millimetres, of a KiCad board's outer Edge.Cuts
/// boundary: what a board-size requirement is held to (ADR 0003). `None` when
/// the text is not a board or its outline does not close.
#[must_use]
pub fn board_extent_mm(text: &str) -> Option<(f64, f64)> {
    let board = PcbBoard::parse(text).ok()?;
    let (loops, open) = outline_loops(&board.edge_cuts);
    if open > 0 {
        return None;
    }
    loops
        .iter()
        .map(|points| {
            let (min_x, max_x, min_y, max_y) = bbox(points);
            (max_x - min_x, max_y - min_y)
        })
        .max_by(|a, b| (a.0 * a.1).total_cmp(&(b.0 * b.1)))
}

/// Chain Edge.Cuts segments into closed loops of board millimetres. A chain
/// that does not close is left out and counted; it cannot bound a board.
fn outline_loops(
    segments: &[(synth_drc::pcb_read::Point, synth_drc::pcb_read::Point)],
) -> (Vec<Vec<(f64, f64)>>, usize) {
    // KiCad joins outline ends up to 0.01 mm apart (its default chaining
    // tolerance), so a board it reads as closed has gaps up to that size.
    const TOL_NM: i64 = 10_000;
    type P = synth_drc::pcb_read::Point;
    // How far apart two ends are, when that is within the tolerance. An
    // outline can have segments shorter than the tolerance, so a chain goes on
    // from the nearest end, not the first one in reach.
    let gap = |a: &P, b: &P| -> Option<i128> {
        let dx = i128::from(a.x_nm) - i128::from(b.x_nm);
        let dy = i128::from(a.y_nm) - i128::from(b.y_nm);
        if dx.abs() > i128::from(TOL_NM) || dy.abs() > i128::from(TOL_NM) {
            return None;
        }
        let distance_squared = dx * dx + dy * dy;
        (distance_squared <= i128::from(TOL_NM) * i128::from(TOL_NM)).then_some(distance_squared)
    };
    let near = |a: &P, b: &P| gap(a, b).is_some();
    let mut remaining = segments.to_vec();
    let mut loops = Vec::new();
    let mut open = 0_usize;
    while let Some((start, end)) = remaining.pop() {
        let mut points = vec![start, end];
        loop {
            let tip = *points.last().expect("the chain has a tip");
            let next = remaining
                .iter()
                .enumerate()
                .filter_map(|(index, (a, b))| {
                    let (to_a, to_b) = (gap(a, &tip), gap(b, &tip));
                    match (to_a, to_b) {
                        (Some(x), Some(y)) if y < x => Some((y, index, false)),
                        (Some(x), _) => Some((x, index, true)),
                        (None, Some(y)) => Some((y, index, false)),
                        (None, None) => None,
                    }
                })
                .min();
            // Back at the start, unless a segment begins nearer than that.
            let home = (points.len() > 2).then(|| gap(&tip, &points[0])).flatten();
            if home.is_some_and(|home| next.is_none_or(|(far, _, _)| home <= far)) {
                break;
            }
            let Some((_, index, from_a)) = next else {
                break;
            };
            let (a, b) = remaining.swap_remove(index);
            points.push(if from_a { b } else { a });
        }
        if points.len() > 2 && near(points.last().expect("a tip"), &points[0]) {
            points.pop();
            loops.push(
                points
                    .into_iter()
                    .map(|point| (point.x_mm(), point.y_mm()))
                    .collect(),
            );
        } else {
            open += 1;
        }
    }
    (loops, open)
}

fn bbox(points: &[(f64, f64)]) -> (f64, f64, f64, f64) {
    points.iter().fold(
        (
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ),
        |(min_x, max_x, min_y, max_y), (x, y)| {
            (min_x.min(*x), max_x.max(*x), min_y.min(*y), max_y.max(*y))
        },
    )
}

/// Four points whose consecutive sides each run along one axis.
fn axis_aligned_rectangle(points: &[(f64, f64)]) -> bool {
    points.windows(2).all(|pair| {
        let (a, b) = (pair[0], pair[1]);
        (a.0 - b.0).abs() < 0.001 || (a.1 - b.1).abs() < 0.001
    }) && {
        let (first, last) = (points[0], points[points.len() - 1]);
        (first.0 - last.0).abs() < 0.001 || (first.1 - last.1).abs() < 0.001
    }
}

/// Whether every part's courtyard keeps the inset the placer requires of a
/// sidecar inside a declared outline.
fn layout_fits(width: f64, height: f64, matched: &MatchedBoard<'_>) -> bool {
    const INSET_MM: f64 = 0.5;
    matched.parts.iter().all(|matched| {
        let Some(part) = matched.part else {
            // Without registry courtyard geometry there is nothing to measure
            // the fit with; the sidecar outline still frames the export.
            return false;
        };
        let footprint = matched.footprint;
        let bottom = footprint.layer.to_ascii_lowercase().starts_with("b.");
        let effective = if bottom {
            -footprint.rotation_deg
        } else {
            footprint.rotation_deg
        };
        let (rotation, _) = quarter_turn(effective);
        let rotation = match rotation {
            synth_layout::Rotation::Ninety => synth_geometry::Rotation::Ninety,
            synth_layout::Rotation::OneEighty => synth_geometry::Rotation::OneEighty,
            synth_layout::Rotation::TwoSeventy => synth_geometry::Rotation::TwoSeventy,
            synth_layout::Rotation::Zero => synth_geometry::Rotation::Zero,
        };
        let layer = if bottom {
            synth_geometry::Layer::Bottom
        } else {
            synth_geometry::Layer::Top
        };
        let centre = synth_place::courtyard_center_from_origin_on_layer(
            Some(part),
            synth_geometry::Point::new(footprint.at.x_nm, footprint.at.y_nm),
            rotation,
            layer,
        );
        let (_, (w, h)) = synth_layout::pcb_courtyard_geometry_for_part(part);
        let (w, h) = if matches!(
            rotation,
            synth_geometry::Rotation::Ninety | synth_geometry::Rotation::TwoSeventy
        ) {
            (h, w)
        } else {
            (w, h)
        };
        let half_x = synth_geometry::mm_to_nm(w / 2.0);
        let half_y = synth_geometry::mm_to_nm(h / 2.0);
        let inset = synth_geometry::mm_to_nm(INSET_MM);
        centre.x_nm - half_x >= inset
            && centre.y_nm - half_y >= inset
            && centre.x_nm + half_x <= synth_geometry::mm_to_nm(width) - inset
            && centre.y_nm + half_y <= synth_geometry::mm_to_nm(height) - inset
    })
}

/// A rule area as a Synth keepout: the largest circle inside the area's
/// bounding box.
struct ImportedKeepout {
    name: String,
    centre: (f64, f64),
    radius: f64,
    layers: Vec<String>,
}

/// Every rule area on the board that means what a Synth keepout means: tracks
/// and vias excluded, everything else allowed. An area with different
/// restrictions is reported, because Synth's keepout always blocks tracks and
/// vias and a polygon would silently change what is allowed.
fn import_keepouts(
    board: &PcbBoard,
    areas: &[synth_ir::LimitArea],
    report: &mut ImportReport,
) -> Vec<ImportedKeepout> {
    let mut out = Vec::new();
    for (index, zone) in board.zones.iter().filter(|zone| zone.rule_area).enumerate() {
        let allows_tracks = zone.keepout.get("tracks").map(String::as_str) != Some("not_allowed");
        let allows_vias = zone.keepout.get("vias").map(String::as_str) != Some("not_allowed");
        // A named area that forbids nothing is no keepout: it is a place the
        // board's rules name, and was imported as an `area`.
        if forbids_nothing(zone)
            && zone
                .name
                .as_deref()
                .is_some_and(|name| areas.iter().any(|area| area.name == name))
        {
            continue;
        }
        if allows_tracks || allows_vias {
            report.warn(
                "W-SYNTH-KICAD-103",
                "keepout",
                zone.name.as_deref().unwrap_or("rule area"),
                "the rule area allows tracks or vias; a Synth keepout always blocks both, so it was not imported",
            );
            continue;
        }
        // A Synth keepout only blocks tracks and vias. A rule area that also
        // keeps pads, copper pour or footprints out is approximated, and the
        // approximation is named rather than left to chance.
        let extra: Vec<&str> = zone
            .keepout
            .iter()
            .filter(|(what, value)| {
                value.as_str() == "not_allowed" && !matches!(what.as_str(), "tracks" | "vias")
            })
            .map(|(what, _)| what.as_str())
            .collect();
        if !extra.is_empty() {
            report.warn(
                "W-SYNTH-KICAD-103",
                "keepout",
                zone.name.as_deref().unwrap_or("rule area"),
                format!(
                    "the rule area also keeps out {}; a Synth keepout only blocks tracks and vias, so that restriction was not imported",
                    extra.join(", ")
                ),
            );
        }
        if !zone.outlines.is_empty() {
            let base = zone
                .outlines
                .first()
                .map_or_else(Vec::new, |(_, points)| points.clone());
            if zone.outlines.iter().any(|(_, points)| points != &base) {
                report.warn(
                    "W-SYNTH-KICAD-103",
                    "keepout",
                    zone.name.as_deref().unwrap_or("rule area"),
                    "the rule area has different outlines per layer; one circle inside every outline was imported",
                );
            }
        }
        let points: Vec<(f64, f64)> = zone
            .outlines
            .iter()
            .flat_map(|(_, points)| points)
            .map(|point| (point.x_mm(), point.y_mm()))
            .collect();
        if points.len() < 3 {
            report.warn(
                "W-SYNTH-KICAD-103",
                "keepout",
                zone.name.as_deref().unwrap_or("rule area"),
                "the rule area has no polygon; it was not imported",
            );
            continue;
        }
        let (min_x, max_x, min_y, max_y) = bbox(&points);
        let centre = (f64::midpoint(min_x, max_x), f64::midpoint(min_y, max_y));
        // The largest circle that fits inside the box, not the one that wraps
        // it. A wrapping circle reaches past the area's corners and forbids
        // copper the board allowed there, which turns a legal via into a DRC
        // error the moment the imported board is exported again.
        let radius = (max_x - min_x).min(max_y - min_y) / 2.0;
        let copper = board.copper_layers();
        let mut layers: Vec<String> = zone
            .layers
            .iter()
            .filter(|layer| copper.iter().any(|copper| copper == *layer))
            .cloned()
            .collect();
        layers.dedup();
        let name = zone
            .name
            .as_deref()
            .filter(|name| is_identifier(name))
            .map_or_else(
                || format!("imported_keepout_{}", index + 1),
                ToString::to_string,
            );
        report.warn(
            "W-SYNTH-KICAD-103",
            "keepout",
            &name,
            format!(
                "the rule area's polygon is imported as a circle of radius {} mm covering it",
                trim_mm(radius)
            ),
        );
        out.push(ImportedKeepout {
            name,
            centre,
            radius,
            layers,
        });
    }
    report.keepouts = out.len();
    out
}

/// A copper zone as a Synth `pour`: one outline on one or more layers.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ImportedPour {
    net: String,
    layers: Vec<String>,
    /// The outline in board coordinates, exactly as the board has it.
    polygon: Vec<synth_drc::pcb_read::Point>,
}

/// Every copper zone that no `plane` declaration reproduces, as a `pour` with
/// the zone's own outline: the regions of a layer split between supplies, and
/// the local fills on signal layers.
///
/// `planes` is what [`planes`] gave each net. A zone on a layer its net holds
/// as a plane is left out, because the exporter floods that layer with the
/// net already; this is also the rule for ground, whose plane layers are
/// declared the same way. Every other zone on a declared net is written,
/// including the zones of a supply that has a plane on some other layer.
///
/// A `pour` is one closed polygon of straight edges. A zone that is more than
/// that is imported as far as the statement reaches and reported with
/// `W-SYNTH-KICAD-109`; so is a zone that cannot be imported at all. Nothing
/// is left out without a line in the report.
///
/// The statements come out sorted by net, layers and outline, so two imports
/// of one board write the same source whatever order the board lists its
/// zones in.
fn import_pours(
    board: &PcbBoard,
    written_nets: &BTreeSet<&str>,
    planes: &BTreeMap<String, Vec<String>>,
    outline: Option<&BoardOutline>,
    report: &mut ImportReport,
) -> Vec<ImportedPour> {
    const CODE: &str = "W-SYNTH-KICAD-109";
    let copper = board.copper_layers();
    let to_mm = |points: &[synth_drc::pcb_read::Point]| -> CoveragePolygon {
        points.iter().map(|p| (p.x_mm(), p.y_mm())).collect()
    };
    let area = |points: &[synth_drc::pcb_read::Point]| polygon_union_area(&[to_mm(points)]);
    let board_area = outline.map_or(0.0, |outline| {
        polygon_union_area(std::slice::from_ref(&outline.polygon))
    });
    let mut out: BTreeSet<ImportedPour> = BTreeSet::new();
    for zone in board.zones.iter().filter(|zone| !zone.rule_area) {
        let label = zone
            .net_name
            .as_deref()
            .or(zone.name.as_deref())
            .unwrap_or("zone")
            .to_string();
        let Some(net) = zone.net_name.as_deref().filter(|net| !net.is_empty()) else {
            report.warn(
                CODE,
                "zone",
                &label,
                "the copper zone is on no net; a `pour` fills a net, so the zone was not imported",
            );
            continue;
        };
        if !written_nets.contains(net) {
            report.warn(
                CODE,
                "zone",
                &label,
                format!(
                    "the copper zone is on net `{net}`, which the imported source does not declare; the zone was not imported"
                ),
            );
            continue;
        }
        let mut layers: Vec<String> = Vec::new();
        for layer in &zone.layers {
            if !copper.contains(layer) {
                report.warn(
                    CODE,
                    "zone",
                    &label,
                    format!(
                        "the zone names layer `{layer}`, which is not one of the board's copper layers; that layer was not imported"
                    ),
                );
            } else if !layers.contains(layer)
                && !planes
                    .get(net)
                    .is_some_and(|held| held.iter().any(|plane| plane == layer))
            {
                layers.push(layer.clone());
            }
        }
        if layers.is_empty() {
            // Every layer of the zone is a declared plane of its net.
            continue;
        }
        // The reader repeats each outline once per layer; one copy is enough.
        let first_layer = zone.outlines.first().map(|(layer, _)| layer.clone());
        let mut loops: Vec<&Vec<synth_drc::pcb_read::Point>> = zone
            .outlines
            .iter()
            .filter(|(layer, _)| Some(layer) == first_layer.as_ref())
            .map(|(_, points)| points)
            .collect();
        if loops.is_empty() {
            report.warn(
                CODE,
                "zone",
                &label,
                format!(
                    "the zone on {} has no outline polygon; it was not imported",
                    layers.join(", ")
                ),
            );
            continue;
        }
        // KiCad writes a cutout as one more polygon of the zone. The largest
        // loop is the outline; a loop inside it is a hole in it.
        loops.sort_by(|a, b| area(b).total_cmp(&area(a)));
        let outer = to_mm(loops[0]);
        let (holes, islands): (Vec<_>, Vec<_>) = loops[1..].iter().partition(|inner| {
            let both = polygon_union_area(&[outer.clone(), to_mm(inner)]);
            both <= polygon_union_area(std::slice::from_ref(&outer)) + POUR_AREA_EPSILON_MM2
        });
        if !holes.is_empty() {
            report.warn(
                CODE,
                "zone",
                &label,
                format!(
                    "the zone on {} has {} cutout(s), which a `pour` cannot express; its outer outline was imported and the pour fills the cutouts",
                    layers.join(", "),
                    holes.len()
                ),
            );
        }
        // Outline text only: the stored fills follow it in the block.
        let declared = zone
            .source
            .split("(filled_polygon")
            .next()
            .unwrap_or_default();
        if declared.contains("(arc") {
            report.warn(
                CODE,
                "zone",
                &label,
                format!(
                    "the zone on {} has curved edges, which a `pour` cannot express; each was imported as a straight edge between its ends",
                    layers.join(", ")
                ),
            );
        }
        for polygon in std::iter::once(&loops[0]).chain(islands) {
            if area(polygon) <= POUR_AREA_EPSILON_MM2 {
                report.warn(
                    CODE,
                    "zone",
                    &label,
                    format!(
                        "an outline of the zone on {} encloses no area; it was not imported",
                        layers.join(", ")
                    ),
                );
                continue;
            }
            if let Some(outline) = outline {
                let both = polygon_union_area(&[outline.polygon.clone(), to_mm(polygon)]);
                if both >= board_area + area(polygon) - POUR_AREA_EPSILON_MM2 {
                    report.warn(
                        CODE,
                        "zone",
                        &label,
                        format!(
                            "the zone on {} lies wholly outside the board outline; it was not imported",
                            layers.join(", ")
                        ),
                    );
                    continue;
                }
            }
            out.insert(ImportedPour {
                net: net.to_string(),
                layers: layers.clone(),
                polygon: trim_retraced_edges(polygon),
            });
        }
    }
    report.pours = out.len();
    out.into_iter().collect()
}

/// A zone can double back over its previous edge, including where the
/// outline closes. The retraced part has zero area. Drop only exact
/// reversals, so even a one-nanometre offset survives for validation.
fn trim_retraced_edges(points: &[synth_drc::pcb_read::Point]) -> Vec<synth_drc::pcb_read::Point> {
    let mut ring = points.to_vec();
    ring.dedup();
    if ring.len() > 1 && ring.first() == ring.last() {
        ring.pop();
    }
    let mut vertex_index = 0;
    while ring.len() > 3 && vertex_index < ring.len() {
        let vertex_count = ring.len();
        let (previous, current, next) = (
            ring[(vertex_index + vertex_count - 1) % vertex_count],
            ring[vertex_index],
            ring[(vertex_index + 1) % vertex_count],
        );
        let offset_x = |coordinate_nm: i64| i128::from(coordinate_nm) - i128::from(current.x_nm);
        let offset_y = |coordinate_nm: i64| i128::from(coordinate_nm) - i128::from(current.y_nm);
        let (previous_x, previous_y, next_x, next_y) = (
            offset_x(previous.x_nm),
            offset_y(previous.y_nm),
            offset_x(next.x_nm),
            offset_y(next.y_nm),
        );
        let same_ray =
            previous_x.signum() == next_x.signum() && previous_y.signum() == next_y.signum();
        if same_ray
            && previous_x
                .checked_mul(next_y)
                .is_some_and(|cross_product| Some(cross_product) == previous_y.checked_mul(next_x))
        {
            ring.remove(vertex_index);
            if previous == next {
                ring.remove(vertex_index % (vertex_count - 1));
            }
            vertex_index = vertex_index.saturating_sub(1);
        } else {
            vertex_index += 1;
        }
    }
    ring
}

/// Below this an area is none: one square micrometre, and the slack the
/// union-area sums above are compared with.
const POUR_AREA_EPSILON_MM2: f64 = 1e-6;

/// A nanometre coordinate in millimetres, exact, without trailing zeros. A
/// zone outline is written to the nanometre so that the exported zone lands
/// where the imported one was.
fn trim_nm(value_nm: i64) -> String {
    let sign = if value_nm < 0 { "-" } else { "" };
    let magnitude = value_nm.unsigned_abs();
    let text = format!(
        "{sign}{}.{:06}",
        magnitude / 1_000_000,
        magnitude % 1_000_000
    );
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Whether a rule area keeps nothing out: a place with a name, for rules to
/// refer to.
fn forbids_nothing(zone: &synth_drc::pcb_read::Zone) -> bool {
    zone.keepout.values().all(|value| value != "not_allowed")
}

/// The board's named rule areas as Synth areas, each with the limits the
/// rules of the `.kicad_dru` state for it.
///
/// An area is imported when a rule that maps names it, or when it forbids
/// nothing: such an area exists only to be named. Its limits are those of
/// the rules that name it, a later rule over an earlier one, as KiCad takes
/// the last rule that matches. Whatever cannot be carried is reported.
fn import_areas(
    board: &PcbBoard,
    rules: &rules::DrcRules,
    report: &mut ImportReport,
) -> Vec<synth_ir::LimitArea> {
    let copper = board.copper_layers();
    let named = |name: &str| {
        rules
            .area_rules
            .iter()
            .any(|rule| rule.areas.iter().any(|area| area == name))
    };
    let mut out: Vec<synth_ir::LimitArea> = Vec::new();
    for zone in board.zones.iter().filter(|zone| zone.rule_area) {
        let Some(name) = zone.name.as_deref().filter(|name| !name.is_empty()) else {
            continue;
        };
        if !forbids_nothing(zone) && !named(name) {
            continue;
        }
        if out.iter().any(|area| area.name == name) {
            report.warn(
                "W-SYNTH-KICAD-103",
                "area",
                name,
                "a second rule area of this name; a Synth area's name is its own, so only the first was imported and the rules that name it do not hold in this one",
            );
            continue;
        }
        let Some((_, first)) = zone.outlines.first() else {
            report.warn(
                "W-SYNTH-KICAD-103",
                "area",
                name,
                "the rule area has no polygon; it was not imported",
            );
            continue;
        };
        if zone.outlines.iter().any(|(_, points)| points != first) {
            report.warn(
                "W-SYNTH-KICAD-103",
                "area",
                name,
                "the rule area has different outlines per layer; the first was imported for all its layers",
            );
        }
        let mut polygon: Vec<(synth_ir::Length, synth_ir::Length)> = first
            .iter()
            .map(|point| (synth_ir::Length(point.x_nm), synth_ir::Length(point.y_nm)))
            .collect();
        // A polygon written closed names its first vertex twice.
        if polygon.len() > 1 && polygon.first() == polygon.last() {
            polygon.pop();
        }
        if polygon.len() < 3 {
            report.warn(
                "W-SYNTH-KICAD-103",
                "area",
                name,
                "the rule area's polygon has fewer than three vertices; it was not imported",
            );
            continue;
        }
        let mut layers: Vec<String> = copper
            .iter()
            .filter(|layer| zone.layers.iter().any(|own| own == *layer))
            .cloned()
            .collect();
        if layers.len() == copper.len() {
            // Every copper layer is what an area with no `layers` covers.
            layers.clear();
        } else if layers.is_empty() {
            report.warn(
                "W-SYNTH-KICAD-103",
                "area",
                name,
                "the rule area is on no copper layer; it was not imported",
            );
            continue;
        }
        let mut limits = synth_ir::DesignLimits::default();
        for rule in rules
            .area_rules
            .iter()
            .filter(|rule| rule.areas.iter().any(|area| area == name))
        {
            for (limit, mm) in &rule.limits {
                let stated = Some(synth_ir::Length(synth_geometry::mm_to_nm(*mm)));
                match *limit {
                    "min_trace_width" => limits.min_trace_width = stated,
                    "min_clearance" => limits.min_clearance = stated,
                    "min_via_diameter" => limits.min_via_diameter = stated,
                    "min_drill" => limits.min_drill = stated,
                    _ => limits.min_annular_ring = stated,
                }
            }
        }
        out.push(synth_ir::LimitArea {
            name: name.to_string(),
            polygon,
            layers,
            limits,
            source_span: Span::new(0, 0),
        });
    }
    // A rule that names an area the board does not have as a rule area
    // holds nowhere in the import, and says so.
    let mut rules_imported = 0;
    for rule in &rules.area_rules {
        let missing: Vec<&str> = rule
            .areas
            .iter()
            .map(String::as_str)
            .filter(|name| !out.iter().any(|area| area.name == *name))
            .collect();
        if missing.len() < rule.areas.len() {
            rules_imported += 1;
        }
        if !missing.is_empty() {
            report.warn_in(
                &rules.file,
                "W-SYNTH-KICAD-103",
                "drc_rule",
                &rule.name,
                format!(
                    "the rule names `{}`, which is not a rule area with a polygon on this board; its limits were not imported there",
                    missing.join("`, `")
                ),
            );
        }
    }
    report.area_rules = rules_imported;
    report.areas = out
        .iter()
        .map(|area| ImportedArea {
            name: area.name.clone(),
            layers: area.layers.clone(),
            limits: area
                .limits
                .entries()
                .iter()
                .filter_map(|(name, stated)| {
                    Some(ImportedLimit {
                        name: (*name).to_string(),
                        mm: (*stated)?.to_mm(),
                    })
                })
                .collect(),
        })
        .collect();
    out
}

/// A length in millimetres to the nanometre, without a trailing run of
/// zeros: a polygon is written where the board has it.
fn exact_mm(nm: i64) -> String {
    let text = format!("{:.6}", synth_geometry::nm_to_mm(nm));
    let trimmed = text.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "-" {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

/// A millimetre value without a trailing run of zeros, which keeps the
/// generated source readable and stable.
fn trim_mm(value: f64) -> String {
    let text = format!("{value:.4}");
    let trimmed = text.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

/// The reference label of a part as its board has it: hidden, or printed at
/// one place in one size. A reference on any layer but the silkscreen is not
/// printed, and Synth prints references nowhere else, so that is hidden too.
fn board_label(footprint: &Footprint) -> Option<synth_layout::sidecar::SidecarLabel> {
    let source = &footprint.source;
    let start = ["(property \"Reference\"", "(fp_text reference "]
        .iter()
        .find_map(|head| source.find(head))?;
    let text = &source[start..list_end(source, start)?];
    let numbers = |head: &str| -> Option<Vec<f64>> {
        let at = text.find(head)?;
        let words = &text[at + head.len()..list_end(text, at)? - 1];
        Some(
            words
                .split_whitespace()
                .map_while(|word| word.parse().ok())
                .collect(),
        )
    };
    let mut label = synth_layout::sidecar::SidecarLabel {
        dx: None,
        dy: None,
        angle: 0.0,
        hide: Some(true),
        priority: OverridePriority::Hard,
        from: synth_layout::sidecar::LabelFrom::Origin,
        size: None,
        stroke: None,
    };
    let hidden = text
        .split(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .skip_while(|word| *word != "hide")
        .nth(1)
        .is_some_and(|word| word != "no");
    if hidden || !text.contains(".SilkS") {
        return Some(label);
    }
    let place = numbers("(at ")?;
    let (x, y) = (*place.first()?, *place.get(1)?);
    let written = place.get(2).copied().unwrap_or(0.0);
    // As the board file has them, on either side: the footprint turned by its
    // own angle. Text on the back is written mirrored, half a turn round.
    let (sin, cos) = footprint.rotation_deg.to_radians().sin_cos();
    let bottom = footprint.layer.starts_with('B');
    label.hide = Some(false);
    label.dx = Some(rounded(x * cos + y * sin));
    label.dy = Some(rounded(-x * sin + y * cos));
    label.angle = if bottom { 180.0 - written } else { written }.rem_euclid(360.0);
    label.size = numbers("(size ").and_then(|size| size.first().copied());
    label.stroke = numbers("(thickness ").and_then(|stroke| stroke.first().copied());
    Some(label)
}

/// A millimetre value to the nanometre.
fn rounded(mm: f64) -> f64 {
    (mm * 1e6).round() / 1e6
}

/// The imported footprint origins, rotations and sides in the existing
/// placement sidecar, so a normal export reproduces the layout it came from.
fn placement_sidecar(
    board: &PcbBoard,
    outline: Option<&BoardOutline>,
    report: &mut ImportReport,
) -> SidecarLayout {
    let (mut sidecar, snapped) = board_positions(board);
    for (footprint, refdes) in board.footprints.iter().zip(footprint_names(board)) {
        if let Some(label) = board_label(footprint) {
            sidecar.labels.entry(refdes).or_insert(label);
        }
    }
    if let Some(outline) = outline {
        sidecar.outline = outline
            .polygon
            .iter()
            .map(|(x, y)| synth_layout::sidecar::SidecarPoint { x: *x, y: *y })
            .collect();
    }
    for (refdes, degrees) in snapped {
        let rotation = sidecar
            .components
            .get(&refdes)
            .map_or(0, |p| p.rotation.degrees());
        report.warn(
            "W-SYNTH-KICAD-105",
            "footprint",
            &refdes,
            format!(
                "rotation {degrees}° is not a quarter turn; the part is placed at {rotation}° and its own footprint copy carries the rest of the turn"
            ),
        );
    }
    sidecar
}

/// Every footprint's origin, quarter turn and side on `board`, as a placement
/// sidecar whose positions the placer keeps exactly (`source = "imported"`,
/// hard priority).
///
/// An export through it reproduces the board's arrangement with Synth's own
/// footprints and no placement search: what `synth drc --board` judges a
/// finished board against, which must not depend on Synth's placer finding
/// a layout of its own. The outline is left to the placer's fitted rectangle.
#[must_use]
pub fn placement_sidecar_for_board(board: &PcbBoard) -> SidecarLayout {
    board_positions(board).0
}

/// The positions sidecar, and each footprint whose angle was snapped to a
/// quarter turn with the angle it had.
fn board_positions(board: &PcbBoard) -> (SidecarLayout, Vec<(String, f64)>) {
    let mut sidecar = SidecarLayout {
        schema_version: SIDECAR_SCHEMA_VERSION,
        ..SidecarLayout::default()
    };
    let mut snapped = Vec::new();
    for (footprint, refdes) in board.footprints.iter().zip(footprint_names(board)) {
        let refdes = refdes.as_str();
        // KiCad negates a back-side footprint's angle when it flips the part
        // to B.Cu; the exporter negates it back. Store the exporter's value so
        // a re-export carries the angle the KiCad file had.
        let bottom = footprint.layer.to_ascii_lowercase().starts_with("b.");
        let effective = if bottom {
            -footprint.rotation_deg
        } else {
            footprint.rotation_deg
        };
        let (rotation, exact) = quarter_turn(effective);
        if !exact {
            snapped.push((refdes.to_string(), footprint.rotation_deg));
        }
        sidecar
            .components
            .entry(refdes.to_string())
            .or_insert(SidecarPlacement {
                x: footprint.at.x_mm(),
                y: footprint.at.y_mm(),
                rotation,
                sheet: None,
                source: OverrideSource::Imported,
                priority: OverridePriority::Hard,
                timestamp: None,
                relative_to: None,
                dx: 0.0,
                dy: 0.0,
                layer: bottom.then(|| "bottom".to_string()),
            });
    }
    (sidecar, snapped)
}

/// The name each footprint of `board` takes in the Synth source, in the
/// board's own order: its reference when that is a name the source can write
/// and no earlier footprint has it, else the nearest free name.
///
/// A mounting hole left at `REF**`, a logo, `LED 1` and a second `H1` are
/// all on the board, with pads and holes a router has to keep clear of, so
/// none of them is left out for its name. A board whose names are already
/// usable and distinct gets them back unchanged.
fn footprint_names(board: &PcbBoard) -> Vec<String> {
    let mut taken: BTreeSet<String> = BTreeSet::new();
    let mut names: Vec<Option<String>> = board
        .footprints
        .iter()
        .map(|footprint| {
            let refdes = footprint.reference.trim();
            (is_identifier(refdes) && taken.insert(refdes.to_string())).then(|| refdes.to_string())
        })
        .collect();
    for (name, footprint) in names.iter_mut().zip(&board.footprints) {
        if name.is_some() {
            continue;
        }
        let base = usable_name(footprint.reference.trim());
        // At most one name per footprint is taken, so one of these is free.
        let free = (1..=board.footprints.len() + 1)
            .map(|n| {
                if n == 1 {
                    base.clone()
                } else {
                    format!("{base}_{n}")
                }
            })
            .find(|candidate| !taken.contains(candidate))
            .unwrap_or(base);
        taken.insert(free.clone());
        *name = Some(free);
    }
    names.into_iter().flatten().collect()
}

/// `reference` with every character a Synth name cannot hold turned into an
/// underscore: `LED 1` is `LED_1`, `REF**` is `REF`, `2R1` is `_2R1`, and a
/// reference with nothing left is `REF`, KiCad's own placeholder.
fn usable_name(reference: &str) -> String {
    let mut name = String::new();
    for c in reference.chars() {
        if c.is_ascii_alphanumeric() {
            name.push(c);
        } else if !name.ends_with('_') {
            name.push('_');
        }
    }
    let name = name.trim_matches('_');
    match name.chars().next() {
        None => "REF".to_string(),
        Some(first) if first.is_ascii_digit() => format!("_{name}"),
        Some(_) => name.to_string(),
    }
}

/// Give every footprint the name [`footprint_names`] chose for it, and say
/// which ones changed.
fn name_footprints(board: &mut PcbBoard, report: &mut ImportReport) {
    let names = footprint_names(board);
    for (footprint, name) in board.footprints.iter_mut().zip(names) {
        let reference = footprint.reference.trim().to_string();
        if reference != name {
            let detail = if reference.is_empty() {
                format!("the footprint has no reference; it is imported as `{name}`")
            } else if is_identifier(&reference) {
                format!(
                    "reference `{reference}` is on the board more than once; this one is imported as `{name}`"
                )
            } else {
                format!(
                    "reference `{reference}` is not a name Synth can write; it is imported as `{name}`"
                )
            };
            report.warn("W-SYNTH-KICAD-103", "footprint", &name, detail);
        }
        footprint.reference = name;
    }
}

/// The sidecar's rotation is a quarter turn. A footprint at any other angle is
/// snapped to the nearest one, and the caller reports it.
fn quarter_turn(degrees: f64) -> (synth_layout::Rotation, bool) {
    let normalized = degrees.rem_euclid(360.0);
    for (turn, rotation) in [
        (0.0, synth_layout::Rotation::Zero),
        (90.0, synth_layout::Rotation::Ninety),
        (180.0, synth_layout::Rotation::OneEighty),
        (270.0, synth_layout::Rotation::TwoSeventy),
    ] {
        if (normalized - turn).abs() < 0.01 {
            return (rotation, true);
        }
    }
    let snapped = (normalized / 90.0).round() as i64;
    let degrees = u32::try_from(snapped.rem_euclid(4) * 90).unwrap_or(0);
    (
        synth_layout::Rotation::from_degrees(degrees).unwrap_or_default(),
        false,
    )
}

/// The parts whose surface pads fully contain the copper land of a via on
/// the pad's own net.
fn parts_with_vias_in_pads(board: &PcbBoard) -> BTreeSet<String> {
    let mut vias: BTreeMap<u32, Vec<&synth_drc::pcb_read::Via>> = BTreeMap::new();
    for via in &board.vias {
        if let Some(net) = via.net {
            vias.entry(net).or_default().push(via);
        }
    }
    let holds = |pad: &synth_drc::pcb_read::Pad| {
        pad.kind == "smd"
            && pad.net.and_then(|net| vias.get(&net)).is_some_and(|own| {
                own.iter().any(|via| {
                    // Require the via's whole copper land to fit inside the
                    // pad copper, using its rotated shape rather than only
                    // checking the via centre against the pad's bounding box.
                    pad.signed_distance_nm(via.at) / 1_000_000.0
                        <= -(synth_geometry::nm_to_mm(via.size_nm) / 2.0)
                })
            })
    };
    board
        .footprints
        .iter()
        .filter(|footprint| footprint.pads.iter().any(holds))
        .map(|footprint| footprint.reference.trim().to_string())
        .collect()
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

/// Whether a net holds one pin alone that an earlier such net already held.
fn lone_pin_again(endpoints: &[(String, String)], seen: &mut BTreeSet<String>) -> bool {
    match endpoints {
        [(refdes, pin)] => !seen.insert(format!("{refdes}.{pin}")),
        _ => false,
    }
}

/// `REFDES.PIN` of every pin its registry part declares no-connect.
fn part_no_connect_pins(parts: &[MatchedPart<'_>]) -> BTreeSet<String> {
    parts
        .iter()
        .filter_map(|matched| Some((matched, matched.part?)))
        .flat_map(|(matched, part)| {
            let refdes = matched.footprint.reference.trim();
            part.pins
                .iter()
                .filter(|pin| pin.electrical_type.is_no_connect())
                .map(move |pin| format!("{refdes}.{}", pin.name))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        PcbBoard, copper_sizes, footprint_module, footprint_names, infer_kind, outline_loops,
        pad_signature, split_turn, turn_footprint_body,
    };

    /// A board with one footprint on `layer`, turned by `turn`, with one pad
    /// two millimetres along its own x axis.
    fn board_with_turned_part(layer: &str, turn: f64) -> PcbBoard {
        PcbBoard::parse(&format!(
            "(kicad_pcb (version 20240108) (generator \"pcbnew\")\n\
             (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal))\n\
             (footprint \"Lib:Part\" (layer \"{layer}\") (at 10 10 {turn})\n  \
             (property \"Reference\" \"SP1\" (at 0 0 {turn}) (layer \"F.SilkS\"))\n  \
             (pad \"1\" smd rect (at 2 0 {turn}) (size 1 0.5) (layers \"{layer}\"))))"
        ))
        .expect("the board parses")
    }

    /// The first two numbers after `key` in `text`.
    fn pair(text: &str, key: &str) -> (f64, f64) {
        let rest = &text[text.find(key).expect("the key is there") + key.len()..];
        let mut numbers = rest
            .split(|c: char| c.is_whitespace() || c == ')')
            .filter_map(|word| word.parse::<f64>().ok());
        (numbers.next().expect("x"), numbers.next().expect("y"))
    }

    #[test]
    fn a_part_at_an_odd_angle_keeps_its_pads_where_the_board_has_them() {
        // Turned 20 degrees, the pad is at (2 cos 20, -2 sin 20) from the
        // origin on the board. The part is placed at 0, so the copy has to
        // hold the pad there itself.
        let board = board_with_turned_part("F.Cu", 20.0);
        let footprint = &board.footprints[0];
        assert_eq!(split_turn(footprint), (0.0, 20.0));
        let module = footprint_module(footprint, "Part").expect("a copy");
        let (x, y) = pair(&module, "(pad \"1\" smd rect (at ");
        let (sin, cos) = 20f64.to_radians().sin_cos();
        assert!(
            (x - 2.0 * cos).abs() < 1e-5 && (y + 2.0 * sin).abs() < 1e-5,
            "({x}, {y})"
        );
        // Placed at 0 the pad keeps its whole 20 degrees.
        assert!(
            module.contains("(pad \"1\" smd rect (at 1.879385 -0.68404 20)"),
            "{module}"
        );
    }

    #[test]
    fn a_label_is_imported_as_the_board_has_it() {
        let label = |layer: &str, turn: f64, text: &str| {
            let board = PcbBoard::parse(&format!(
                "(kicad_pcb (version 20240108) (generator \"pcbnew\")\n\
                 (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal))\n\
                 (footprint \"Lib:Part\" (layer \"{layer}\") (at 10 10 {turn})\n\
                 {text}\n(pad \"1\" smd rect (at 2 0 {turn}) (size 1 0.5) (layers \"{layer}\"))))"
            ))
            .expect("the board parses");
            super::board_label(&board.footprints[0]).expect("a label")
        };
        let font = "(effects (font (size 0.6 0.6) (thickness 0.1)))";
        // Turned a quarter, the label's own (0, -1.5) is to the left.
        let shown = label(
            "F.Cu",
            90.0,
            &format!("(property \"Reference\" \"U1\" (at 0 -1.5 90) (layer \"F.SilkS\") {font})"),
        );
        assert_eq!((shown.dx, shown.dy), (Some(-1.5), Some(0.0)));
        assert_eq!((shown.angle, shown.hide), (90.0, Some(false)));
        assert_eq!((shown.size, shown.stroke), (Some(0.6), Some(0.1)));
        // On the back the text is written half a turn round.
        let back = label(
            "B.Cu",
            0.0,
            &format!("(property \"Reference\" \"U1\" (at 0 -1.5 180) (layer \"B.SilkS\") {font})"),
        );
        assert_eq!((back.dx, back.dy, back.angle), (Some(0.0), Some(-1.5), 0.0));
        for hidden in [
            format!(
                "(property \"Reference\" \"U1\" (at 0 0) (layer \"F.SilkS\") (hide yes) {font})"
            ),
            format!("(property \"Reference\" \"U1\" (at 0 0) (layer \"F.Fab\") {font})"),
            format!("(fp_text reference \"U1\" (at 0 0) (layer \"F.SilkS\") hide {font})"),
        ] {
            let label = label("F.Cu", 0.0, &hidden);
            assert_eq!((label.hide, label.dx), (Some(true), None), "{hidden}");
        }
    }

    #[test]
    fn a_turned_copy_says_by_how_much_and_turns_back() {
        // On the back the same turn goes the other way in the footprint's own
        // frame, so the two sides give opposite signs.
        for (layer, turn, own) in [("F.Cu", 20.0, 20.0), ("B.Cu", 20.0, -20.0)] {
            let board = board_with_turned_part(layer, turn);
            let module = footprint_module(&board.footprints[0], "Part").expect("a copy");
            let (back, degrees) = crate::turned_copy::undone(&module);
            assert!((degrees - own).abs() < 1e-9, "{layer}: {degrees}");
            assert!(back.contains("(pad \"1\" smd rect (at 2 0 0)"), "{back}");
            assert!(!back.contains("Synth turn"), "{back}");
        }
    }

    #[test]
    fn a_part_at_a_quarter_turn_is_copied_as_before() {
        let board = board_with_turned_part("F.Cu", 90.0);
        let footprint = &board.footprints[0];
        assert_eq!(split_turn(footprint), (90.0, 0.0));
        let module = footprint_module(footprint, "Part").expect("a copy");
        assert_eq!(pair(&module, "(pad \"1\" smd rect (at "), (2.0, 0.0));
    }

    #[test]
    fn two_parts_at_different_odd_angles_do_not_share_a_copy() {
        let twenty = board_with_turned_part("F.Cu", 20.0);
        let thirty = board_with_turned_part("F.Cu", 30.0);
        assert_ne!(
            pad_signature(&twenty.footprints[0]),
            pad_signature(&thirty.footprints[0])
        );
    }

    #[test]
    fn a_part_at_an_odd_angle_does_not_make_variants_of_the_others() {
        let part = |reference: &str, turn: f64| {
            format!(
                "(footprint \"Lib:Part\" (layer \"F.Cu\") (at 10 10 {turn})\n  \
                 (property \"Reference\" \"{reference}\" (at 0 0 {turn}) (layer \"F.SilkS\"))\n  \
                 (pad \"1\" smd rect (at 2 0 {turn}) (size 1 0.5) (layers \"F.Cu\")))"
            )
        };
        let board = PcbBoard::parse(&format!(
            "(kicad_pcb (version 20240108) (generator \"pcbnew\")\n\
             (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal))\n{}\n{}\n{})",
            part("R1", 0.0),
            part("R2", 90.0),
            part("R3", 45.0)
        ))
        .expect("the board parses");
        assert!(super::differing_pad_signatures(&board).is_empty());
    }

    #[test]
    fn turning_a_body_moves_drawings_and_leaves_a_pads_inside_alone() {
        let body = "(fp_rect (start -1 -2) (end 1 2) (layer \"F.CrtYd\"))\n\
                    (pad \"1\" smd custom (at 2 0) (size 1 1) \
                    (primitives (gr_poly (pts (xy 0.5 0.5) (xy 1 0)))))";
        let turned = turn_footprint_body(body, 90.0);
        // A quarter turn takes (x, y) to (y, -x).
        assert!(
            turned.contains("(fp_poly (pts (xy -2 1) (xy -2 -1) (xy 2 -1) (xy 2 1))"),
            "{turned}"
        );
        assert!(
            turned.contains("(pad \"1\" smd custom (at 0 -2)"),
            "{turned}"
        );
        assert!(turned.contains("(xy 0.5 0.5) (xy 1 0)"), "{turned}");
    }

    /// A board with one footprint `Lib:Hole` per entry of `pads`, each with
    /// the pad text given.
    fn board_of_holes(pads: &[&str]) -> PcbBoard {
        let footprints = pads
            .iter()
            .enumerate()
            .map(|(index, pad)| {
                format!(
                    "(footprint \"Lib:Hole\" (layer \"F.Cu\") (at {index}0 10)\n  \
                     (property \"Reference\" \"H{index}\" (at 0 0) (layer \"F.SilkS\"))\n  {pad})"
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        PcbBoard::parse(&format!(
            "(kicad_pcb (version 20240108) (generator \"pcbnew\")\n\
             (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal))\n{footprints})"
        ))
        .expect("the board parses")
    }

    #[test]
    fn a_back_side_footprint_of_many_drawings_is_copied_in_good_time() {
        // A logo: forty thousand polygons and no arc, so one of the heads the
        // mirroring looks for never comes. Searching for it afresh at every
        // list took minutes; it has to take a moment.
        let polygons =
            "(fp_poly (pts (xy 0 0) (xy 1 0) (xy 1 1)) (layer \"B.SilkS\"))\n".repeat(40_000);
        let board = PcbBoard::parse(&format!(
            "(kicad_pcb (version 20240108) (generator \"pcbnew\")\n\
             (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal))\n\
             (footprint \"Lib:Logo\" (layer \"B.Cu\") (at 10 10)\n  \
             (property \"Reference\" \"G1\" (at 0 0) (layer \"B.SilkS\"))\n{polygons}))"
        ))
        .expect("the board parses");
        let started = std::time::Instant::now();
        let module = footprint_module(&board.footprints[0], "Logo").expect("a copy");
        assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
        // Mirrored to the front: y negated, layers swapped.
        assert!(module.contains("(xy 1 -1)") && module.contains("F.SilkS"));
    }

    #[test]
    fn a_pad_the_library_nudged_is_the_same_and_one_it_reshaped_is_not() {
        let board = "(pad \"1\" smd roundrect (at -0.7875 0) (size 0.8 0.95) \
                     (roundrect_rratio 0.2439) (layers \"F.Cu\" \"F.Paste\" \"F.Mask\"))";
        // Two releases of one 0603: 0.04 mm apart, corners rounded a shade more.
        let nudged = "(pad \"1\" smd roundrect (at -0.825 0) (size 0.8 0.95) \
                      (layers \"F.Cu\" \"F.Mask\" \"F.Paste\") (roundrect_rratio 0.25))";
        assert!(!super::pads_differ(board, nudged));
        // Square corners in an older release are the same land.
        let square = "(pad \"1\" smd rect (at -0.8 0) (size 0.8 0.95) (layers \"F.Cu\"))";
        assert!(!super::pads_differ(board, square));
        // A battery land that became a large circle is another footprint.
        let land = "(pad \"2\" smd rect (at 0 0) (size 8 5.56) (layers \"F.Cu\"))";
        let circle = "(pad \"2\" smd circle (at 0 0) (size 17.8 17.8) (layers \"F.Cu\"))";
        assert!(super::pads_differ(land, circle));
        // So is one that moved, grew, changed its hole or gained a pad.
        for other in [
            "(pad \"1\" smd rect (at -0.9 0) (size 0.8 0.95) (layers \"F.Cu\"))",
            "(pad \"1\" smd rect (at -0.8 0) (size 1.0 0.95) (layers \"F.Cu\"))",
            "(pad \"1\" thru_hole rect (at -0.8 0) (size 0.8 0.95) (drill 0.4) (layers \"*.Cu\"))",
            "(pad \"1\" smd rect (at -0.8 0) (size 0.8 0.95) (layers \"F.Cu\")) (pad \"2\" smd rect (at 0.8 0) (size 0.8 0.95) (layers \"F.Cu\"))",
            "(pad \"1\" smd rect (at -0.8 0 90) (size 0.8 0.95) (layers \"F.Cu\"))",
            "(pad \"1\" smd roundrect (at -0.8 0) (size 0.8 0.95) (layers \"F.Cu\") (roundrect_rratio 0.4))",
        ] {
            assert!(super::pads_differ(board, other), "{other}");
        }
        let pairs = [
            (
                "smd custom (at 0 0) (size 1 1) (primitives (gr_poly (pts (xy 0 0) (xy 1 0) (xy 1 1))))",
                "smd custom (at 0 0) (size 1 1) (primitives (gr_poly (pts (xy 0 0) (xy 2 0) (xy 2 1))))",
            ),
            (
                "smd trapezoid (at 0 0) (size 1 1) (rect_delta 0.1 0)",
                "smd trapezoid (at 0 0) (size 1 1) (rect_delta 0.3 0)",
            ),
            (
                "thru_hole circle (at 0 0) (size 1 1) (drill 0.4 (offset 0 0))",
                "thru_hole circle (at 0 0) (size 1 1) (drill 0.4 (offset 0.1 0))",
            ),
        ];
        let front = "(pad \"1\" smd rect (at 0 0) (size 1 1) (layers \"F.Cu\" \"F.Mask\"))";
        assert!(super::pads_differ(front, &front.replace("F.", "B.")));
        assert!(!super::pads_differ(
            front,
            &front.replace("\"F.Cu\" \"F.Mask\"", "F.Mask F.Cu")
        ));
        for (one, other) in pairs {
            let pad = |rest: &str| format!("(pad \"1\" {rest} (layers \"F.Cu\"))");
            assert!(super::pads_differ(&pad(one), &pad(other)), "{other}");
        }
    }

    #[test]
    fn a_pad_whose_copper_is_the_same_is_the_same_pad() {
        // The pin a board says a pad stands for is not copper.
        let library = "(pad \"1\" smd rect (at 0 0) (size 1 2) (layers \"F.Cu\"))";
        let wired = "(pad \"1\" smd rect (at 0 0) (size 1 2) (layers \"F.Cu\") \
                     (pinfunction \"K\") (pintype \"passive\"))";
        assert!(!super::pads_differ(library, wired));
        // Neither is half a turn of a rectangle, or any turn of a circle.
        let half = "(pad \"1\" smd rect (at 0 0 180) (size 1 2) (layers \"F.Cu\"))";
        assert!(!super::pads_differ(library, half));
        let circle = "(pad \"1\" thru_hole circle (at 0 0) (size 2 2) (drill 1))";
        let turned = "(pad \"1\" thru_hole circle (at 0 0 45) (size 2 2) (drill 1))";
        assert!(!super::pads_differ(circle, turned));
        // Two pads of one number on one spot, written the other way round.
        let small = "(pad \"1\" thru_hole rect (at 0 0) (size 1.5 1.5) (drill 1))";
        let large = "(pad \"1\" thru_hole rect (at 0 0) (size 3 3) (drill 1))";
        assert!(!super::pads_differ(
            &format!("{small} {large}"),
            &format!("{large} {small}")
        ));
    }

    /// A closed courtyard with a sketch drawn beside it on the same layer
    /// (an antenna keep-out left open, with a cross through it) keeps its
    /// outline and loses the sketch: nothing is joined.
    #[test]
    fn a_sketch_on_the_courtyard_layer_leaves_a_closed_outline() {
        let line = |a: (f64, f64), b: (f64, f64)| {
            format!(
                "  (fp_line (start {} {}) (end {} {}) (layer \"F.CrtYd\") (width 0.05))\n",
                a.0, a.1, b.0, b.1
            )
        };
        let mut body = String::from("(footprint \"M\"\n");
        let outline = [(-2.0, -8.0), (16.0, -8.0), (16.0, 16.0), (-2.0, 16.0)];
        for i in 0..4 {
            body.push_str(&line(outline[i], outline[(i + 1) % 4]));
        }
        // The sketch: three sides of a box and both of its diagonals.
        body.push_str(&line((-1.0, -7.5), (15.0, -7.5)));
        body.push_str(&line((-1.0, -7.5), (-1.0, -1.0)));
        body.push_str(&line((15.0, -7.5), (15.0, -1.0)));
        body.push_str(&line((-1.01, -7.6), (15.01, -2.6)));
        body.push_str(&line((15.01, -7.6), (-1.01, -2.6)));
        body.push(')');
        let repaired = super::with_closed_courtyards(&body);
        assert_eq!(repaired.matches("F.CrtYd").count(), 4, "{repaired}");
        for corner in [
            "(start -2 -8)",
            "(start 16 -8)",
            "(start 16 16)",
            "(start -2 16)",
        ] {
            assert!(repaired.contains(corner), "{corner} in {repaired}");
        }
    }

    /// One line on the courtyard layer bounds nothing: it is taken out.
    #[test]
    fn a_lone_line_on_the_courtyard_layer_is_no_courtyard() {
        let body = "(footprint \"J\"\n  (fp_line (start 15.74 6.32) (end 15.74 -3.78) (layer \"B.CrtYd\") (width 0.05))\n  (fp_line (start 0 0) (end 1 0) (layer \"B.SilkS\") (width 0.1))\n)";
        let cleared = super::with_closed_courtyards(body);
        assert!(!cleared.contains("CrtYd"), "{cleared}");
        assert!(cleared.contains("B.SilkS"), "{cleared}");
    }

    /// Corners a few microns apart, and a stub between them, are one corner.
    #[test]
    fn courtyard_corners_that_miss_by_microns_are_welded() {
        let line = |a: (f64, f64), b: (f64, f64)| {
            format!(
                "  (fp_line (start {} {}) (end {} {}) (layer \"F.CrtYd\") (width 0.05))\n",
                a.0, a.1, b.0, b.1
            )
        };
        let body = String::from("(footprint \"J\"\n")
            + &line((-3.3, 4.3), (3.3, 4.3))
            + &line((3.3, -1.74), (3.3, -1.75))
            + &line((-3.3, -1.75), (-3.3, 4.3))
            + &line((-3.3, -1.75), (3.3, -1.74244))
            + &line((3.3, -1.75), (3.3, 4.3))
            + ")";
        let welded = super::with_welded_courtyards(&body);
        // The two ends that met nothing now meet each other; the corners
        // that were drawn true are as drawn.
        assert_eq!(welded.matches("F.CrtYd").count(), 5, "{welded}");
        assert!(!welded.contains("-1.74244"), "{welded}");
        for side in [
            "(start -3.3 -1.75) (end 3.3 -1.74)",
            "(start 3.3 -1.74) (end 3.3 -1.75)",
            "(start 3.3 -1.75) (end 3.3 4.3)",
        ] {
            assert!(welded.contains(side), "{side}: {welded}");
        }
        // Two drawings whose corners pass within the weld of each other, each
        // closed on its own, are left as two.
        let near = String::from("(footprint \"U\"\n")
            + &line((-1.016, -8.382), (14.986, -8.382))
            + &line((14.986, -8.382), (-1.016, -1.0))
            + &line((-1.016, -1.0), (-1.016, -8.382))
            + &line((-1.008, -8.4), (14.992, -2.6))
            + &line((14.992, -2.6), (-1.008, -2.6))
            + &line((-1.008, -2.6), (-1.008, -8.4))
            + ")";
        assert_eq!(super::with_welded_courtyards(&near), near);
        // A side drawn four times over is one side.
        let side = line((0.0, 0.0), (1.0, 0.0));
        let back = line((1.0, 0.0), (0.0, 0.0));
        let twice = format!("(footprint \"L\"\n{side}{side}{back}{side})");
        assert_eq!(
            super::with_welded_courtyards(&twice)
                .matches("F.CrtYd")
                .count(),
            1
        );
        // An outline drawn true is left as written.
        let exact = String::from("(footprint \"K\"\n")
            + &line((0.0, 0.0), (1.0, 0.0))
            + &line((1.0, 0.0), (0.0, 1.0))
            + &line((0.0, 1.0), (0.0, 0.0))
            + ")";
        assert_eq!(super::with_welded_courtyards(&exact), exact);
    }

    #[test]
    fn a_plated_pad_that_is_only_a_hole_becomes_a_plain_hole() {
        let pad = |rest: &str| {
            format!("(pad \"1\" thru_hole circle (at 0 0) {rest} (layers \"*.Cu\" \"*.Mask\"))")
        };
        // No copper past the drill and no net: a mounting hole.
        let hole = super::bare_holes_unplated(&pad("(size 3.2 3.2) (drill 3.2)"));
        assert!(hole.starts_with("(pad \"\" np_thru_hole circle"), "{hole}");
        let unnamed = super::bare_holes_unplated(&pad("(size 3.2 3.2) (drill 3.2) (net 0 \"\")"));
        assert!(unnamed.contains(" np_thru_hole "), "{unnamed}");
        let slot = super::bare_holes_unplated(&pad("(size 1 2) (drill oval 1 2)"));
        assert!(slot.contains(" np_thru_hole "), "{slot}");
        // A ring, however thin, or a net, and it stays the plated pad it is.
        for kept in [
            pad("(size 3.4 3.4) (drill 3.2)"),
            pad("(size 3.2 3.2) (drill 3.2) (net 2 \"GND\")"),
            pad("(size 1 2.4) (drill oval 1 2)"),
            "(pad \"1\" smd rect (at 0 0) (size 1 1) (layers \"F.Cu\"))".to_string(),
        ] {
            assert_eq!(super::bare_holes_unplated(&kept), kept);
        }
    }

    /// One pin drawn as several pads on one spot keeps the pad that is the
    /// copper: the same pad four times over is one pad, and a small pad under
    /// a larger one with a larger hole is gone.
    #[test]
    fn pads_stacked_on_one_spot_leave_the_one_that_is_the_copper() {
        let pad = |number: &str, shape: &str, at: &str, size: f64, drill: f64| {
            format!(
                "  (pad \"{number}\" thru_hole {shape} (at {at}) (size {size} {size}) (drill {drill}) (layers \"*.Cu\" \"*.Mask\"))\n"
            )
        };
        let same = pad("1", "rect", "-13.97 -3.175 270", 1.7272, 1.016);
        let body = format!("(footprint \"J\"\n{same}{same}{same}{same})");
        let kept = super::without_stacked_pads(&body);
        assert_eq!(kept.matches("(pad ").count(), 1, "{kept}");
        let small = pad("1", "rect", "0 0 90", 1.578, 1.29794);
        let large = pad("1", "circle", "0 0 90", 2.79, 1.778);
        let kept = super::without_stacked_pads(&format!("(footprint \"JP\"\n{small}{large})"));
        assert_eq!(kept.matches("(pad ").count(), 1, "{kept}");
        assert!(kept.contains("(size 2.79 2.79)"), "{kept}");
        // Another pin, another spot, or a pad that sticks out: all stay.
        let apart = format!(
            "(footprint \"K\"\n{}{}{}{})",
            pad("1", "circle", "0 0", 2.0, 1.0),
            pad("2", "circle", "0 0", 1.5, 0.8),
            pad("1", "circle", "2.54 0", 1.5, 0.8),
            pad("1", "rect", "0 0", 1.9, 0.8),
        );
        assert_eq!(super::without_stacked_pads(&apart), apart);
        // A cross of two long pads, and a pad whose copper is off its hole,
        // each reach where the other does not.
        let long = |at: &str, drill: &str| {
            format!(
                "  (pad \"1\" thru_hole oval (at {at}) (size 1 3) (drill {drill}) (layers \"*.Cu\"))\n"
            )
        };
        for pair in [
            long("0 0", "0.8") + &long("0 0 90", "0.8"),
            long("0 0", "0.8") + &long("0 0", "0.8 (offset 0 1)"),
        ] {
            let body = format!("(footprint \"X\"\n{pair})");
            assert_eq!(super::without_stacked_pads(&body), body);
        }
    }

    #[test]
    fn an_open_courtyard_gets_its_missing_sides() {
        let line = |a: (f64, f64), b: (f64, f64), layer: &str| {
            format!(
                "(fp_line (start {} {}) (end {} {}) (stroke (width 0.05) (type solid)) \
                 (layer \"{layer}\") (uuid \"u\"))\n",
                a.0, a.1, b.0, b.1
            )
        };
        // A module drawn on three sides, the antenna end left open; and a
        // second gap where two corners stop short of each other.
        let open = line((-8.0, -6.0), (-8.0, 6.0), "F.CrtYd")
            + &line((-8.0, 6.0), (8.0, 6.0), "F.CrtYd")
            + &line((8.0, 6.0), (8.0, 0.5), "F.CrtYd")
            + &line((8.0, -0.5), (8.0, -6.0), "F.CrtYd")
            + &line((-8.0, -6.0), (-7.0, -6.0), "F.SilkS");
        let closed = super::with_closed_courtyards(&open);
        // Two sides added: across the open end, and over the short gap.
        assert_eq!(closed.matches("\"F.CrtYd\"").count(), 6, "{closed}");
        assert!(
            closed.contains("(start 8 -6) (end -8 -6)")
                || closed.contains("(start -8 -6) (end 8 -6)")
        );
        assert!(
            closed.contains("(start 8 -0.5) (end 8 0.5)")
                || closed.contains("(start 8 0.5) (end 8 -0.5)")
        );
        // The added sides carry no identity of the line they were modelled on.
        assert_eq!(closed.matches("(uuid").count(), 5);
        // A box with a cross through it, as a module marks its antenna's
        // keep-out: the box is the courtyard, and the cross goes.
        let crossed = line((0.0, -8.4), (16.0, -8.4), "F.CrtYd")
            + &line((16.0, -8.4), (16.0, -2.6), "F.CrtYd")
            + &line((16.0, -2.6), (0.0, -2.6), "F.CrtYd")
            + &line((0.0, -2.6), (0.0, -8.4), "F.CrtYd")
            + &line((0.0, -8.4), (16.0, -2.6), "F.CrtYd")
            + &line((16.0, -8.4), (0.0, -2.6), "F.CrtYd");
        let boxed = super::with_closed_courtyards(&crossed);
        assert_eq!(boxed.matches("\"F.CrtYd\"").count(), 4, "{boxed}");
        assert!(!boxed.contains("(start 0 -8.4) (end 16 -2.6)"), "{boxed}");
        assert!(!boxed.contains("(start 16 -8.4) (end 0 -2.6)"), "{boxed}");
        // Closed already, it is left as it is. A lone line, which no side
        // can make into an area, is taken out.
        assert_eq!(super::with_closed_courtyards(&closed), closed.trim_end());
        let single = line((0.0, 0.0), (5.0, 0.0), "F.CrtYd");
        assert_eq!(super::with_closed_courtyards(&single), "");
    }

    #[test]
    fn instances_of_one_footprint_with_different_pads_are_told_apart() {
        let board = board_of_holes(&[
            "(pad \"0\" thru_hole circle (at 0 0) (size 0.8382 0.8382) (drill 0.7) (layers \"*.Cu\" \"*.Mask\"))",
            // The same pad, with its turn written out and a trailing zero.
            "(pad \"0\" thru_hole circle (at 0 0 360) (size 0.83820 0.8382) (drill 0.7) (layers \"*.Cu\" \"*.Mask\"))",
            // A larger pad, moved: another footprint under the same id.
            "(pad \"0\" thru_hole circle (at 0 -0.0635) (size 0.9 0.9) (drill 0.7) (layers \"*.Cu\" \"*.Mask\"))",
        ]);
        let [first, same, other] = [0, 1, 2].map(|i| pad_signature(&board.footprints[i]));
        assert!(!first.is_empty());
        assert_eq!(first, same);
        assert_ne!(first, other);
    }

    #[test]
    fn retraced_zone_edge_at_the_seam_has_no_area() {
        use synth_drc::pcb_read::Point;
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        let mut ring = vec![p(0, 0), p(100, 0), p(100, 100), p(0, 100), p(0, -10)];
        assert_eq!(super::trim_retraced_edges(&ring), ring[..4]);
        ring[4].x_nm = 1;
        assert_eq!(super::trim_retraced_edges(&ring), ring);
    }

    #[test]
    fn what_a_pad_is_wired_to_does_not_make_another_footprint() {
        // Two chips in one package, and the per-pad ids of a KiCad 6 board.
        let pad = "(pad \"1\" smd rect (at 0 0) (size 1 1) (layers \"F.Cu\")";
        let board = board_of_holes(&[
            &format!("{pad} (net 1 \"A\") (pinfunction \"OUT\") (pintype \"output\") (tstamp a1))"),
            &format!("{pad} (net 2 \"B\") (pinfunction \"A0\") (pintype \"input\") (tstamp b2))"),
        ]);
        assert_eq!(
            pad_signature(&board.footprints[0]),
            pad_signature(&board.footprints[1])
        );
        assert!(super::differing_pad_signatures(&board).is_empty());
    }

    #[test]
    fn pad_signature_includes_pad_geometry_modifiers_and_custom_primitives() {
        let board = board_of_holes(&[
            "(pad \"0\" smd roundrect (at 0 0) (size 1 1) (layers \"F.Cu\") (roundrect_rratio 0.1))",
            "(pad \"0\" smd roundrect (at 0 0) (size 1 1) (layers \"F.Cu\") (roundrect_rratio 0.8))",
            "(pad \"0\" smd custom (at 0 0) (size 1 1) (layers \"F.Cu\") (options (clearance outline) (anchor rect)) (primitives (gr_poly (pts (xy -0.5 -0.5) (xy 0.5 -0.5) (xy 0.5 0.5) (xy -0.5 0.5)) (width 0) (fill yes))))",
            "(pad \"0\" smd custom (at 0 0) (size 1 1) (layers \"F.Cu\") (options (clearance outline) (anchor rect)) (primitives (gr_poly (pts (xy -0.5 -0.5) (xy 0.5 -0.5) (xy 0.5 0.5) (xy -0.5 0.5)) (width 0.1) (fill yes))))",
        ]);
        let signatures: Vec<_> = board.footprints.iter().map(pad_signature).collect();
        assert_ne!(signatures[0], signatures[1]);
        assert_ne!(signatures[2], signatures[3]);
    }

    /// A board whose footprints carry `references`, in that order.
    fn board_with(references: &[&str]) -> PcbBoard {
        let footprints = references
            .iter()
            .map(|reference| {
                format!(
                    "(footprint \"Lib:Part\" (layer \"F.Cu\") (at 10 10)\n  \
                     (property \"Reference\" \"{reference}\" (at 0 0) (layer \"F.SilkS\")))"
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        PcbBoard::parse(&format!(
            "(kicad_pcb (version 20240108) (generator \"pcbnew\")\n\
             (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal))\n{footprints})"
        ))
        .expect("the board parses")
    }

    /// A 10 mm square on Edge.Cuts whose last corner misses by `gap` mm.
    fn square_with_gap(gap: f64) -> PcbBoard {
        let end = 10.0 - gap;
        PcbBoard::parse(&format!(
            "(kicad_pcb (version 20240108) (generator \"pcbnew\")\n\
             (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal) (44 \"Edge.Cuts\" user))\n\
             (gr_line (start 0 0) (end 10 0) (layer \"Edge.Cuts\"))\n\
             (gr_line (start 10 0) (end 10 10) (layer \"Edge.Cuts\"))\n\
             (gr_line (start 10 10) (end 0 10) (layer \"Edge.Cuts\"))\n\
             (gr_line (start 0 10) (end 0 {end}) (layer \"Edge.Cuts\")))"
        ))
        .expect("the board parses")
    }

    #[test]
    fn limit_measurement_includes_pth_and_npth_holes_and_pth_rings() {
        let board = PcbBoard::parse(
            r#"(kicad_pcb (version 20240108) (generator "pcbnew")
              (layers (0 "F.Cu" signal) (31 "B.Cu" signal))
              (footprint "Test:holes" (layer "F.Cu") (at 10 10)
                (property "Reference" "J1" (at 0 0) (layer "F.SilkS"))
                (pad "1" thru_hole circle (at 0 0) (size 0.6 0.6) (drill 0.3) (layers "*.Cu"))
                (pad "2" thru_hole oval (at 2 0) (size 0.8 0.6) (drill oval 0.4 0.2) (layers "*.Cu"))
                (pad "3" np_thru_hole circle (at 4 0) (size 0.7 0.7) (drill 0.25) (layers "*.Cu"))
                (pad "4" smd rect (at 6 0) (size 0.6 0.6) (layers "F.Cu"))))"#,
        )
        .expect("the board parses");

        let sizes = copper_sizes(&board);
        assert_eq!(sizes.pad_drills, [300_000, 200_000, 250_000]);
        assert_eq!(sizes.pth_pad_rings, [150_000, 200_000]);
    }

    #[test]
    fn an_outline_of_segments_shorter_than_the_join_gap_is_one_loop() {
        // A fine curve: 400 points 5 um apart round a small circle. Each end
        // has several others within the 0.01 mm KiCad joins, and only the
        // nearest is the next point of the outline.
        let count = 400;
        let radius = 0.005 * f64::from(count) / std::f64::consts::TAU;
        let point = |i: i32| {
            let turn = std::f64::consts::TAU * f64::from(i % count) / f64::from(count);
            format!(
                "{:.6} {:.6}",
                10.0 + radius * turn.cos(),
                10.0 + radius * turn.sin()
            )
        };
        let lines: String = (0..count)
            .map(|i| {
                format!(
                    "(gr_line (start {}) (end {}) (layer \"Edge.Cuts\"))\n",
                    point(i),
                    point(i + 1)
                )
            })
            .collect::<Vec<_>>()
            .concat();
        let board = PcbBoard::parse(&format!(
            "(kicad_pcb (version 20240108) (generator \"pcbnew\")\n\
             (layers (0 \"F.Cu\" signal) (44 \"Edge.Cuts\" user))\n{lines})"
        ))
        .expect("the board parses");
        let (loops, open) = outline_loops(&board.edge_cuts);
        assert_eq!((loops.len(), open), (1, 0));
        assert_eq!(loops[0].len(), 400);
    }

    #[test]
    fn a_slot_drawn_inside_a_footprint_stays_in_its_copy() {
        let mut board = PcbBoard::parse(
            "(kicad_pcb (version 20240108) (generator \"pcbnew\")\n\
             (layers (0 \"F.Cu\" signal) (44 \"Edge.Cuts\" user))\n\
             (gr_rect (start 0 0) (end 20 10) (layer \"Edge.Cuts\"))\n\
             (footprint \"Lib:Slotted\" (layer \"F.Cu\") (at 10 5 90)\n  \
             (property \"Reference\" \"D1\" (at 0 0) (layer \"F.SilkS\"))\n  \
             (fp_rect (start -1 -2) (end 1 2) (layer \"Edge.Cuts\"))))",
        )
        .expect("the board parses");
        super::leave_boundary_to_the_board(&mut board);
        let module = footprint_module(&board.footprints[0], "Slotted").expect("a copy");
        assert!(module.contains("Edge.Cuts"), "{module}");
        // The outline is the board's own, and nothing is reported as lost.
        let mut report = super::ImportReport::empty(std::path::Path::new("b.kicad_pcb"), "b");
        let outline = super::board_outline(&board, &mut report).expect("an outline");
        assert_eq!(outline.rectangle, Some((20.0, 10.0)));
        assert!(report.skipped.is_empty(), "{:?}", report.skipped);
    }

    #[test]
    fn a_board_drawn_as_one_footprint_gives_its_edge_to_the_board() {
        let mut board = PcbBoard::parse(
            "(kicad_pcb (version 20240108) (generator \"pcbnew\")\n\
             (layers (0 \"F.Cu\" signal) (44 \"Edge.Cuts\" user))\n\
             (footprint \"Lib:Board\" (layer \"F.Cu\") (at 0 0)\n  \
             (property \"Reference\" \"B1\" (at 0 0) (layer \"F.SilkS\"))\n  \
             (fp_rect (start 0 0) (end 20 10) (layer \"Edge.Cuts\"))))",
        )
        .expect("the board parses");
        super::leave_boundary_to_the_board(&mut board);
        assert_eq!(outline_loops(&board.edge_cuts).0.len(), 1);
        let module = footprint_module(&board.footprints[0], "Board").expect("a copy");
        assert!(!module.contains("Edge.Cuts"), "{module}");
    }

    #[test]
    fn an_outline_drawn_inside_a_footprint_is_the_boards_outline() {
        // Three sides drawn on the board, the fourth by a footprint turned a
        // quarter and placed at (10, 10): its line from (0, 0) to (10, 0)
        // runs from (10, 10) to (10, 0) on the board, the missing side.
        let mut board = PcbBoard::parse(
            "(kicad_pcb (version 20240108) (generator \"pcbnew\")\n\
             (layers (0 \"F.Cu\" signal) (44 \"Edge.Cuts\" user))\n\
             (gr_line (start 0 0) (end 10 0) (layer \"Edge.Cuts\"))\n\
             (gr_line (start 0 0) (end 0 10) (layer \"Edge.Cuts\"))\n\
             (gr_line (start 0 10) (end 10 10) (layer \"Edge.Cuts\"))\n\
             (footprint \"Lib:Edge\" (layer \"F.Cu\") (at 10 10 90)\n  \
             (property \"Reference\" \"J1\" (at 0 0) (layer \"F.SilkS\"))\n  \
             (fp_line (start 0 0) (end 10 0) (layer \"Edge.Cuts\"))\n  \
             (fp_line (start 1 1) (end 2 1) (layer \"F.SilkS\"))))",
        )
        .expect("the board parses");
        let (loops, open) = outline_loops(&board.edge_cuts);
        assert_eq!((loops.len(), open), (1, 0), "{:?}", board.edge_cuts);
        // The copy leaves the edge to the board and keeps the silk.
        super::leave_boundary_to_the_board(&mut board);
        let module = footprint_module(&board.footprints[0], "Edge").expect("a copy");
        assert!(!module.contains("Edge.Cuts"), "{module}");
        assert!(module.contains("F.SilkS"), "{module}");
    }

    #[test]
    fn a_stray_line_beside_a_closed_boundary_does_not_take_the_outline_away() {
        let board = PcbBoard::parse(
            "(kicad_pcb (version 20240108) (generator \"pcbnew\")\n\
             (layers (0 \"F.Cu\" signal) (44 \"Edge.Cuts\" user))\n\
             (gr_rect (start 0 0) (end 20 10) (layer \"Edge.Cuts\"))\n\
             (gr_line (start 30 0) (end 35 0) (layer \"Edge.Cuts\"))\n\
             (footprint \"Lib:Part\" (layer \"F.Cu\") (at 5 5)\n  \
             (property \"Reference\" \"R1\" (at 0 0) (layer \"F.SilkS\"))))",
        )
        .expect("the board parses");
        let mut report = super::ImportReport::empty(std::path::Path::new("b.kicad_pcb"), "b");
        let outline = super::board_outline(&board, &mut report).expect("an outline");
        assert_eq!(outline.polygon.len(), 4);
        assert!(
            report
                .skipped
                .iter()
                .any(|s| s.detail.contains("were left out")),
            "{:?}",
            report.skipped
        );
    }

    #[test]
    fn an_outline_kicad_reads_as_closed_is_closed_here_too() {
        // Ends 2.5 um apart, as old boards have them: inside the 0.01 mm
        // KiCad joins, so the board has an outline and keeps its size.
        let (loops, open) = outline_loops(&square_with_gap(10.0 - 0.0025).edge_cuts);
        assert_eq!((loops.len(), open), (1, 0));
        // A gap KiCad would not join is still an open outline.
        let (loops, open) = outline_loops(&square_with_gap(10.0 - 0.05).edge_cuts);
        assert!(loops.is_empty() && open > 0, "{loops:?}, {open} open");
    }

    #[test]
    fn a_diagonal_outline_gap_outside_kicads_tolerance_stays_open() {
        // Each coordinate is within 10 um, but the Euclidean gap is about
        // 11.3 um, so KiCad does not chain these ends.
        let board = PcbBoard::parse(
            "(kicad_pcb (version 20240108) (generator \"pcbnew\")\n\
             (layers (0 \"F.Cu\" signal) (44 \"Edge.Cuts\" user))\n\
             (gr_line (start 0 0) (end 10 0) (layer \"Edge.Cuts\"))\n\
             (gr_line (start 10 0) (end 10 10) (layer \"Edge.Cuts\"))\n\
             (gr_line (start 10 10) (end 0 10) (layer \"Edge.Cuts\"))\n\
             (gr_line (start 0 10) (end 0.008 0.008) (layer \"Edge.Cuts\")))",
        )
        .expect("the board parses");
        let (loops, open) = outline_loops(&board.edge_cuts);
        assert!(loops.is_empty() && open > 0, "{loops:?}, {open} open");
    }

    #[test]
    fn a_footprint_whose_reference_is_no_name_is_kept_under_one_that_is() {
        // KiCad's placeholder on a mounting hole, a reference with a space,
        // one that starts with a digit, one with nothing in it, and a logo.
        let board = board_with(&["REF**", "LED 1", "2R1", "", "G***", "nRF24L01+"]);
        assert_eq!(
            footprint_names(&board),
            ["REF", "LED_1", "_2R1", "REF_2", "G", "nRF24L01"]
        );
    }

    #[test]
    fn two_footprints_with_one_reference_are_both_kept() {
        // The second `H1` is a second hole in the board, not a mistake to drop.
        // `H1_2` is taken by a part of its own, so the second `H1` moves on.
        let board = board_with(&["H1", "R1", "H1", "H1_2", "REF**", "REF**"]);
        assert_eq!(
            footprint_names(&board),
            ["H1", "R1", "H1_3", "H1_2", "REF", "REF_2"]
        );
    }

    #[test]
    fn usable_and_distinct_references_come_back_unchanged() {
        let board = board_with(&["R1", "U1", "C12", "J_USB"]);
        assert_eq!(footprint_names(&board), ["R1", "U1", "C12", "J_USB"]);
    }

    /// A layer goes to the one supply that covers most of it, and to none
    /// when each rail on it holds less than half the board.
    #[test]
    fn a_layer_is_the_plane_of_one_supply() {
        let mut supply = std::collections::BTreeMap::new();
        for (layer, net, size) in [
            ("In4.Cu", "+1V8", 60.0),
            ("In4.Cu", "+5V", 75.0),
            ("In4.Cu", "+12V", 70.0),
            ("In5.Cu", "VCC", 30.0),
            ("In5.Cu", "+1V8", 49.0),
            ("In2.Cu", "+3V3", 95.0),
        ] {
            super::hold_layer(&mut supply, 100.0, layer.into(), net.into(), size);
        }
        let held: Vec<_> = supply
            .iter()
            .map(|(layer, held)| (layer.as_str(), held.1.as_str()))
            .collect();
        assert_eq!(held, [("In2.Cu", "+3V3"), ("In4.Cu", "+5V")]);
    }

    /// A via of the pad's own net inside the pad is the designer's via in
    /// pad. One beside it, or one of another net, is not.
    #[test]
    fn a_via_inside_a_pad_of_its_net_is_counted() {
        let board = |via: &str| {
            let text = format!(
                r#"(kicad_pcb (version 20240108) (generator "t")
  (layers (0 "F.Cu" signal) (31 "B.Cu" signal))
  (net 0 "") (net 1 "A") (net 2 "B")
  (footprint "x:R" (layer "F.Cu") (at 10 10)
    (property "Reference" "R1")
    (pad "1" smd rect (at -1 0) (size 0.8 0.5) (layers "F.Cu") (net 1 "A"))
    (pad "2" smd rect (at 1 0) (size 0.8 0.5) (layers "F.Cu") (net 2 "B")))
  {via})"#
            );
            super::parts_with_vias_in_pads(&super::PcbBoard::parse(&text).expect("board")).len()
        };
        let via = |x: f64, net: u32| {
            format!(
                "(via (at {x} 10) (size 0.45) (drill 0.2) (layers \"F.Cu\" \"B.Cu\") (net {net}))"
            )
        };
        assert_eq!(board(&via(9.0, 1)), 1);
        assert_eq!(board(&via(9.1, 1)), 1);
        assert_eq!(board(&via(9.0, 2)), 0);
        assert_eq!(board(&via(8.0, 1)), 0);
        assert_eq!(board(""), 0);
    }

    #[test]
    fn a_designator_outranks_a_footprint_that_does_not_tell() {
        // A capacitor on a resistor's land, and lands from a board's own
        // library, whose name says nothing.
        assert_eq!(
            infer_kind("C1", "Resistor_SMD:R_1206_3216Metric", 2),
            "capacitor"
        );
        assert_eq!(infer_kind("R13", "footprints:R_1206", 2), "resistor");
        assert_eq!(infer_kind("L1", "footprints:R_1812", 2), "inductor");
        assert_eq!(infer_kind("Q1", "footprints:SOT23EBC", 3), "transistor");
        assert_eq!(infer_kind("D1", "footprints:DO-34", 2), "diode");
    }

    #[test]
    fn an_led_keeps_its_kind_under_a_diode_designator() {
        assert_eq!(infer_kind("D6", "footprints:LED_D3.0mm", 2), "led");
        // A silkscreen drawing named after an LED has no pad and is no LED.
        assert_eq!(
            infer_kind("G1", "logos:LED_smile_silkscreen_3mm", 0),
            "mechanical"
        );
        assert_eq!(infer_kind("R9", "logos:Resistor_art", 0), "mechanical");
        // A fiducial has copper and nothing to connect: it is no IC.
        assert_eq!(
            infer_kind("Noname_3", "OLIMEX_Other-FP:Fiducial1x3_transp", 1),
            "fiducial"
        );
        assert_eq!(
            infer_kind("H2", "MountingHole:MountingHole_3.2mm_M3", 0),
            "mounting_hole"
        );
    }

    #[test]
    fn a_connector_with_mounting_holes_is_a_connector() {
        assert_eq!(
            infer_kind(
                "J4",
                "footprints:DSUB-9_Female_Housed_MountingHolesOffset15.98mm",
                9
            ),
            "connector"
        );
        assert_eq!(
            infer_kind("H1", "MountingHole:MountingHole_3.2mm_M3", 1),
            "mounting_hole"
        );
    }

    #[test]
    fn a_loosely_used_designator_falls_back_to_the_footprint() {
        assert_eq!(infer_kind("R1", "footprints:SIP9", 9), "ic");
        assert_eq!(infer_kind("U8", "footprints:PLCC84", 84), "ic");
        assert_eq!(infer_kind("", "Capacitor_SMD:C_0402", 2), "capacitor");
    }

    #[test]
    fn unused_pads_that_share_a_pin_are_wired_once() {
        // A connector's two mounting pads, both named `MP` and both unused,
        // come from KiCad on two nets. As two nets of one pin they read as
        // a short and stopped the board.
        let pin = |refdes: &str, pin: &str| (refdes.to_string(), pin.to_string());
        let mut seen = std::collections::BTreeSet::new();
        assert!(!super::lone_pin_again(&[pin("J502", "MP")], &mut seen));
        assert!(super::lone_pin_again(&[pin("J502", "MP")], &mut seen));
        // Another pin, and a net that joins pins, are untouched.
        assert!(!super::lone_pin_again(&[pin("J502", "1")], &mut seen));
        assert!(!super::lone_pin_again(
            &[pin("J502", "MP"), pin("R1", "1")],
            &mut seen
        ));
    }

    #[test]
    fn a_pin_its_part_declares_no_connect_is_not_wired() {
        // KiCad puts the unused pad of a regulator on a net of its own
        // (`unconnected-(U3-NC-Pad4)`). Written as a net, it wired the pin
        // the registry part declares no-connect, and the board was stopped.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let registry = synth_registry::load_dir(&root.join("registry").join("parts")).unwrap();
        let part = registry.lookup("ap2112k_1v8").expect("the regulator");
        let board = synth_drc::pcb_read::PcbBoard::parse(
            r#"(kicad_pcb (version 20240108) (generator "pcbnew")
  (layers (0 "F.Cu" signal) (31 "B.Cu" signal))
  (net 0 "")
  (footprint "Package_TO_SOT_SMD:SOT-23-5" (layer "F.Cu") (at 10 20)
    (property "Reference" "U3" (at 0 0) (layer "F.SilkS"))
    (pad "4" smd rect (at 1.1 0.95) (size 1.06 0.65) (layers "F.Cu"))))"#,
        )
        .expect("the board parses");
        let matched = super::MatchedPart {
            footprint: &board.footprints[0],
            part: Some(part),
            part_id: "ap2112k_1v8".to_string(),
            kind: "regulator".to_string(),
            pin_names: std::collections::BTreeMap::new(),
            lcsc_pn: None,
            mpn: None,
            sheet: None,
        };
        let pins = super::part_no_connect_pins(&[matched]);
        assert!(pins.contains("U3.nc"), "{pins:?}");
        assert_eq!(pins.len(), 1, "{pins:?}");
    }

    #[test]
    fn a_courtyard_the_library_has_widened_is_another_footprint() {
        let crystal = |half: f64| {
            format!(
                "(footprint \"Crystal_SMD_2016-4Pin_2.0x1.6mm\"\n  \
                 (fp_line (start -{half} -1.3) (end {half} -1.3) (stroke (width 0.05) (type solid)) (layer \"F.CrtYd\"))\n  \
                 (fp_line (start {half} -1.3) (end {half} 1.3) (stroke (width 0.05) (type solid)) (layer \"F.CrtYd\"))\n  \
                 (fp_line (start {half} 1.3) (end -{half} 1.3) (stroke (width 0.05) (type solid)) (layer \"F.CrtYd\"))\n  \
                 (fp_line (start -{half} 1.3) (end -{half} -1.3) (stroke (width 0.05) (type solid)) (layer \"F.CrtYd\"))\n  \
                 (fp_line (start -9 -9) (end 9 9) (stroke (width 0.1) (type solid)) (layer \"F.Fab\"))\n  \
                 (pad \"1\" smd rect (at -0.7 0.55) (size 0.9 0.8) (layers \"F.Cu\")))"
            )
        };
        assert_eq!(
            super::courtyard_box(&crystal(1.4), "F.CrtYd"),
            Some([-1.4, -1.3, 1.4, 1.3])
        );
        // 0.1 mm a side wider: two parts that touched now overlap.
        assert!(super::courtyards_differ(&crystal(1.4), &crystal(1.5)));
        // A redraw within a few hundredths is the same courtyard, and a text
        // with no courtyard says nothing.
        assert!(!super::courtyards_differ(&crystal(1.4), &crystal(1.43)));
        assert!(!super::courtyards_differ(
            &crystal(1.4),
            "(footprint \"X\")"
        ));
        // A circle is one circle whichever point on it is written down.
        let round = |end: &str| format!("(fp_circle (center 0 0) (end {end}) (layer \"F.CrtYd\"))");
        assert_eq!(
            super::courtyard_box(&round("0 2"), "F.CrtYd"),
            Some([-2.0, -2.0, 2.0, 2.0])
        );
        assert!(!super::courtyards_differ(&round("0 2"), &round("-2 0")));
        assert!(super::courtyards_differ(&round("0 2"), &round("0 2.5")));
    }

    /// A board's footprint with a clearance of its own is not the library's,
    /// whose pads and courtyard are the same: under the library's every power
    /// pin of a 0.4 mm QFN failed its net class's clearance to its neighbours.
    #[test]
    fn a_footprint_with_a_clearance_of_its_own_is_not_the_librarys() {
        let library = "(footprint \"QFN\" (layer \"F.Cu\")\n (pad \"1\" smd rect (at 0 0) (size 0.9 0.2) (layers \"F.Cu\") (solder_mask_margin 0.05)))";
        let board = "(footprint \"QFN\" (layer \"F.Cu\")\n\t(clearance 0.18)\n (pad \"1\" smd rect (at 0 0) (size 0.9 0.2) (layers \"F.Cu\")\n\t\t(solder_mask_margin 0.05)))";
        assert_eq!(super::own_rules(library), ["solder_mask_margin 0.05"]);
        assert_eq!(
            super::own_rules(board),
            ["clearance 0.18", "solder_mask_margin 0.05"]
        );
        // Two instances that differ only so do not share a copy.
        let placed = |rule: &str| {
            super::PcbBoard::parse(&format!(
                "(kicad_pcb (version 20240108) (generator \"pcbnew\")\n (layers (0 \"F.Cu\" signal))\n \
                 (footprint \"L:QFN\" (layer \"F.Cu\") (at 5 5) {rule}\n  \
                 (pad \"1\" smd rect (at 0 0) (size 0.9 0.2) (layers \"F.Cu\"))))"
            ))
            .expect("the board parses")
        };
        assert_ne!(
            pad_signature(&placed("(clearance 0.18)").footprints[0]),
            pad_signature(&placed("").footprints[0])
        );
        // The same settings laid out another way are the same footprint.
        assert_eq!(
            super::own_rules(library),
            super::own_rules(&library.replace(
                " (solder_mask_margin 0.05)",
                "\n(solder_mask_margin   0.05)"
            ))
        );
        // A pour's `(clearance …)` inside a zone and a head that only starts
        // the same way are read for what they are.
        assert_eq!(
            super::own_rules("(zone (connect_pads (clearance 0.5)) (clearance_extra 1))"),
            ["clearance 0.5"]
        );
    }
}
