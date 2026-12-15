// SPDX-License-Identifier: Apache-2.0

//! Hold a board to its `requirements` block (ADR 0003).
//!
//! One pass, [`assess`], judges every line and produces both the report
//! (`synth requirements`) and the diagnostics the validator emits, so the
//! two can never disagree. A line is met only on evidence: a check that ran
//! and passed. Where there is none, the line is unverified and says why.

use serde::Serialize;
use synth_diagnostics::{Diagnostic, DiagnosticBuilder, Location, Severity};
use synth_ir::{Board, Length, Requirements, SizeRequirement};

use crate::{ErcCategory, ErcRule};

/// The report's JSON schema version.
pub const REPORT_SCHEMA: &str = "synth.requirements.v1";

/// Whether the design meets one requirement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// A check ran and passed.
    Met,
    /// A check ran and failed; a blocking diagnostic says where.
    Violated,
    /// No check could decide; `evidence` says why.
    Unverified,
}

/// One requirement line and its verdict.
#[derive(Debug, Clone, Serialize)]
pub struct Line {
    /// The line as `.synth` would state it, e.g. `ambient -20C to 70C`.
    pub requirement: String,
    pub status: Status,
    /// Inferred rather than stated by whoever owns the board.
    pub assumed: bool,
    /// What the verdict rests on.
    pub evidence: Vec<String>,
}

/// Every requirement a board states, judged.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub schema_version: &'static str,
    /// Hashes bind evidence to the elaborated board and resolved registry parts.
    pub evidence_binding: EvidenceBinding,
    pub system: Vec<SystemResult>,
    /// The board has a `requirements` block.
    pub stated: bool,
    /// The brief states a supply, an ambient and a size, with nothing
    /// assumed. A product building the brief stops asking here.
    pub complete: bool,
    /// Lines a complete brief needs and this one lacks.
    pub missing: Vec<String>,
    /// Lines marked `assumed`, waiting for the owner to confirm.
    pub assumed: Vec<String>,
    pub lines: Vec<Line>,
    pub met: usize,
    pub violated: usize,
    pub unverified: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct EvidenceBinding {
    pub source_sha256: Option<String>,
    pub graph_sha256: String,
    pub registry_sha256: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SystemResult {
    pub id: String,
    pub version: u32,
    pub status: &'static str,
    pub evidence: Vec<String>,
    pub source_span: synth_diagnostics::Span,
}

#[must_use]
pub fn digest(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    use std::fmt::Write as _;
    sha2::Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut out, b| {
            write!(out, "{b:02x}").expect("write to string");
            out
        })
}

fn binding(board: &Board) -> EvidenceBinding {
    let parts: Vec<_> = board
        .components
        .iter()
        .map(|c| (&c.refdes, &c.part))
        .collect();
    EvidenceBinding {
        source_sha256: None,
        graph_sha256: digest(&serde_json::to_vec(board).expect("board serialization")),
        registry_sha256: digest(&serde_json::to_vec(&parts).expect("part serialization")),
    }
}

/// Attach the exact root source digest. Imported content is covered by the graph digest.
pub fn bind_source(report: &mut Report, source: &str) {
    report.evidence_binding.source_sha256 = Some(digest(source.as_bytes()));
}

/// The requirements report for `board`. `exported` is the width and height
/// of the exported board, when there is one: without it, and without an
/// `outline`, the size line stays unverified.
#[must_use]
pub fn report(board: &Board, file: &str, exported: Option<(Length, Length)>) -> Report {
    assess(board, file, exported).0
}

/// Judge `board` against its requirements: the report and the diagnostics.
#[must_use]
pub fn assess(
    board: &Board,
    file: &str,
    exported: Option<(Length, Length)>,
) -> (Report, Vec<Diagnostic>) {
    let Some(requirements) = board.requirements.as_ref() else {
        return unstated(board);
    };
    let mut diagnostics = Vec::new();
    let mut lines = Vec::new();

    for supply in &requirements.supplies {
        let range = if supply.min == supply.max {
            volts(supply.min.0)
        } else {
            format!("{} to {}", volts(supply.min.0), volts(supply.max.0))
        };
        lines.push(Line {
            requirement: format!("supply {} {range}", supply.name),
            status: Status::Unverified,
            assumed: supply.assumed,
            evidence: vec!["no check holds the parts to a stated supply range yet".to_string()],
        });
    }
    if requirements.ambient.is_some() {
        lines.push(ambient_line(board, file, requirements, &mut diagnostics));
    }
    lines.extend(size_lines(
        board,
        file,
        requirements,
        exported,
        &mut diagnostics,
    ));
    if let Some(layers) = &requirements.layers {
        let requirement = format!("layers {}", layers.count);
        let line = if board.layers == layers.count {
            Line {
                requirement,
                status: Status::Met,
                assumed: layers.assumed,
                evidence: vec![format!("the board declares {} layers", board.layers)],
            }
        } else {
            diagnostics.push(
                DiagnosticBuilder::new(
                    "E-SYNTH-REQ-003",
                    Severity::Error,
                    "board layer count differs from the requirement",
                )
                .location(Location::from_span(file.to_string(), layers.source_span))
                .expected(format!("`layers {}`", layers.count))
                .found(format!("the board declares `layers {}`", board.layers))
                .explanation_url("synth.docs/diagnostics/E-SYNTH-REQ-003")
                .build(),
            );
            Line {
                requirement,
                status: Status::Violated,
                assumed: layers.assumed,
                evidence: vec![format!("the board declares {} layers", board.layers)],
            }
        };
        lines.push(line);
    }
    for must in &requirements.musts {
        lines.push(Line {
            requirement: format!("must {:?}", must.text),
            status: Status::Unverified,
            assumed: must.assumed,
            evidence: vec!["no check can prove this yet; confirm it in review".to_string()],
        });
    }

    let system = assess_system(board, requirements, file, &mut lines, &mut diagnostics);

    let count = |status| lines.iter().filter(|l| l.status == status).count();
    let missing: Vec<String> = requirements
        .missing()
        .into_iter()
        .map(String::from)
        .collect();
    let assumed = requirements.assumed();
    let report = Report {
        schema_version: REPORT_SCHEMA,
        evidence_binding: binding(board),
        system,
        stated: true,
        complete: missing.is_empty() && assumed.is_empty(),
        met: count(Status::Met),
        violated: count(Status::Violated),
        unverified: count(Status::Unverified),
        missing,
        assumed,
        lines,
    };
    (report, diagnostics)
}

fn unstated(board: &Board) -> (Report, Vec<Diagnostic>) {
    (
        Report {
            schema_version: REPORT_SCHEMA,
            evidence_binding: binding(board),
            system: Vec::new(),
            stated: false,
            complete: false,
            missing: ["supply", "ambient"].map(String::from).to_vec(),
            assumed: Vec::new(),
            lines: Vec::new(),
            met: 0,
            violated: 0,
            unverified: 0,
        },
        Vec::new(),
    )
}

fn assess_system(
    board: &Board,
    requirements: &Requirements,
    file: &str,
    lines: &mut Vec<Line>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<SystemResult> {
    let system = requirements
        .system
        .iter()
        .map(|req| {
            use synth_ir::requirements::SystemPredicate;
            let (status, evidence) = match &req.predicate {
                _ if req.version != 1 => {
                    ("unsupported", vec!["unsupported predicate version".into()])
                }
                SystemPredicate::Device { kind, parts, count } => {
                    let matches: Vec<_> = board
                        .components
                        .iter()
                        .filter(|c| {
                            !c.dnp
                                && c.kind == *kind
                                && c.part
                                    .as_ref()
                                    .is_some_and(|p| parts.contains(&p.id.0) && p.kind == *kind)
                        })
                        .map(|c| c.refdes.clone())
                        .collect();
                    let unresolved = board
                        .components
                        .iter()
                        .any(|c| !c.dnp && c.kind == *kind && c.part.is_none());
                    let status = if matches.len() >= *count as usize && *count > 0 {
                        "satisfied"
                    } else if unresolved {
                        "unknown"
                    } else {
                        "violated"
                    };
                    (
                        status,
                        if matches.is_empty() {
                            vec![format!(
                                "missing capability: {kind} / {}",
                                parts.join(" | ")
                            )]
                        } else {
                            matches
                        },
                    )
                }
                SystemPredicate::Link { from, to } => {
                    let endpoint =
                        |name: &str| -> Option<(synth_ir::ComponentId, synth_ir::PinId)> {
                            let (reference, pin) = name.split_once('.')?;
                            let c = board
                                .components
                                .iter()
                                .find(|c| c.refdes == reference && !c.dnp)?;
                            let (pin_id, _) = c.find_pin(pin)?;
                            Some((c.id, pin_id))
                        };
                    match (endpoint(from), endpoint(to)) {
                        (Some(a), Some(b)) if a != b => {
                            let net = board.nets.iter().find(|n| {
                                let has = |p: (synth_ir::ComponentId, synth_ir::PinId)| {
                                    n.endpoints.iter().any(|e| (e.component, e.pin) == p)
                                };
                                has(a) && has(b)
                            });
                            match net {
                                Some(n) => {
                                    ("satisfied", vec![format!("{from} -> {} -> {to}", n.name)])
                                }
                                None => (
                                    "violated",
                                    vec![format!("no shared net for {from} and {to}")],
                                ),
                            }
                        }
                        _ => (
                            "unknown",
                            vec![format!("missing or invalid endpoint: {from} or {to}")],
                        ),
                    }
                }
            };
            SystemResult {
                id: req.id.clone(),
                version: req.version,
                status,
                evidence,
                source_span: req.source_span,
            }
        })
        .collect::<Vec<_>>();

    append_system_lines(requirements, &system, file, lines, diagnostics);
    system
}

fn append_system_lines(
    requirements: &Requirements,
    system: &[SystemResult],
    file: &str,
    lines: &mut Vec<Line>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for (req, result) in requirements.system.iter().zip(system) {
        let status = match result.status {
            "satisfied" => Status::Met,
            "violated" => Status::Violated,
            _ => Status::Unverified,
        };
        if status != Status::Met {
            diagnostics.push(
                DiagnosticBuilder::new(
                    "E-SYNTH-REQ-008",
                    Severity::Error,
                    format!("system requirement {} is {}", req.id, result.status),
                )
                .location(Location::from_span(file.to_string(), req.source_span))
                .found(result.evidence.join("; "))
                .expected("a satisfied system requirement")
                .explanation_url("synth.docs/diagnostics/E-SYNTH-REQ-008")
                .build(),
            );
        }
        lines.push(Line {
            requirement: format!("system {}", req.id),
            status,
            assumed: req.assumed,
            evidence: result.evidence.clone(),
        });
    }
}

/// Every fitted part must be rated for the whole ambient range.
fn ambient_line(
    board: &Board,
    file: &str,
    requirements: &Requirements,
    diagnostics: &mut Vec<Diagnostic>,
) -> Line {
    let ambient = requirements
        .ambient
        .as_ref()
        .expect("called only with an ambient requirement");
    let (low, high) = (ambient.min.celsius(), ambient.max.celsius());
    let requirement = format!("ambient {}C to {}C", trim(low), trim(high));
    // Unrated parts, by part id, with the reference designators using each.
    let mut unrated: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    let mut short: Vec<String> = Vec::new();
    let mut rated = 0usize;
    for component in board.components.iter().filter(|c| !c.dnp) {
        let range = component.part.as_ref().and_then(|part| {
            let oc = part.operating_conditions.as_ref()?;
            Some((part.id.as_str(), oc.ambient_min_c?, oc.ambient_max_c?))
        });
        let Some((part, min, max)) = range else {
            let name = component
                .part
                .as_ref()
                .map_or(component.kind.as_str(), |part| part.id.as_str());
            unrated
                .entry(name.to_string())
                .or_default()
                .push(component.refdes.clone());
            continue;
        };
        rated += 1;
        if min <= low && max >= high {
            continue;
        }
        short.push(format!(
            "{} ({part}) is rated {}C to {}C",
            component.refdes,
            trim(min),
            trim(max)
        ));
        diagnostics.push(
            DiagnosticBuilder::new(
                "E-SYNTH-REQ-006",
                Severity::Error,
                "part is not rated for the board's ambient temperature",
            )
            .location(Location::from_span(file.to_string(), component.source_span))
            .expected(format!(
                "a part rated for at least {}C to {}C (`{requirement}`)",
                trim(low),
                trim(high)
            ))
            .found(format!(
                "{} ({part}) is rated {}C to {}C",
                component.refdes,
                trim(min),
                trim(max)
            ))
            .explanation_url("synth.docs/diagnostics/E-SYNTH-REQ-006")
            .build(),
        );
    }
    let unrated_count: usize = unrated.values().map(Vec::len).sum();
    let (status, mut evidence) = if !short.is_empty() {
        (Status::Violated, short)
    } else if rated == 0 && unrated.is_empty() {
        // No fitted part, so no rating was compared: "all 0 parts are rated"
        // would be a pass with no check behind it.
        (
            Status::Unverified,
            vec!["the board has no fitted parts to compare yet".to_string()],
        )
    } else if unrated.is_empty() {
        (
            Status::Met,
            vec![format!("all {rated} fitted parts are rated for it")],
        )
    } else if rated > 0 {
        (
            Status::Unverified,
            vec![format!("{rated} fitted parts are rated for it")],
        )
    } else {
        (Status::Unverified, Vec::new())
    };
    if !unrated.is_empty() {
        let parts: Vec<String> = unrated
            .iter()
            .map(|(part, refs)| format!("{part} ({})", refs.join(", ")))
            .collect();
        evidence.push(format!(
            "{unrated_count} fitted part(s) have no ambient rating in the registry: {}",
            parts.join("; ")
        ));
    }
    Line {
        requirement,
        status,
        assumed: ambient.assumed,
        evidence,
    }
}

/// The most of a board's area the parts' courtyards can cover and still be
/// placed and routed. Hand layouts reach about 60%; Synth's own placer fitted
/// the 65-part NB-IoT gateway at 38%. Past this a board is not going to fit,
/// and saying so before placement saves a run that cannot succeed.
const MAX_COURTYARD_FILL: f64 = 0.6;

/// The board must fit the size, turned either way: a limit is held, a target
/// (`size about`) only warned about.
/// The brief's size line, if it states one: a limit or target held to the
/// board, or `size fit`, which binds nothing.
fn size_lines(
    board: &Board,
    file: &str,
    requirements: &Requirements,
    exported: Option<(Length, Length)>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<Line> {
    if let Some(size) = &requirements.size {
        return Some(size_line(board, file, size, exported, diagnostics));
    }
    requirements.size_fit.as_ref().map(|fit| Line {
        requirement: "size fit".to_string(),
        status: Status::Met,
        assumed: fit.assumed,
        evidence: vec!["no size binds the board; its outline is fitted to the parts".to_string()],
    })
}

fn size_line(
    board: &Board,
    file: &str,
    size: &SizeRequirement,
    exported: Option<(Length, Length)>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Line {
    let (w_mm, h_mm) = (mm(size.width), mm(size.height));
    let requirement = if size.target {
        format!("size about {w_mm}mm x {h_mm}mm")
    } else {
        format!("size {w_mm}mm x {h_mm}mm")
    };
    // An outline the limit itself implied (it carries the size line's span)
    // fits by construction and proves nothing: the parts are what is checked.
    let declared = board
        .outline
        .as_ref()
        .filter(|outline| outline.source_span != size.source_span);
    let measured = exported
        .map(|(w, h)| ("the exported board", w, h))
        .or_else(|| declared.map(|o| ("the declared outline", o.width, o.height)));
    let (status, evidence) = if let Some((what, w, h)) = measured {
        let found = format!("{what} is {}mm x {}mm", mm(w), mm(h));
        if size.fits(w, h) {
            (Status::Met, found)
        } else {
            diagnostics.push(too_big(file, size, found.clone()));
            if size.target {
                (
                    Status::Met,
                    format!("{found}, larger than the size it aims for"),
                )
            } else {
                (Status::Violated, found)
            }
        }
    } else {
        size_before_placement(board, file, size, diagnostics)
    };
    Line {
        requirement,
        status,
        assumed: size.assumed,
        evidence: vec![evidence],
    }
}

/// Before the board is placed, the parts are all there is to judge the size
/// by: their courtyards, and the board they usually need.
fn size_before_placement(
    board: &Board,
    file: &str,
    size: &SizeRequirement,
    diagnostics: &mut Vec<Diagnostic>,
) -> (Status, String) {
    let estimate = crate::estimate_board_size(board);
    #[allow(clippy::cast_precision_loss)]
    let allowed_mm2 = (size.width.0 as f64 / 1e6) * (size.height.0 as f64 / 1e6);
    let allowed = if size.target { "aimed for" } else { "allowed" };
    if estimate.total_courtyard_mm2 > allowed_mm2 * MAX_COURTYARD_FILL {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let percent = (estimate.total_courtyard_mm2 / allowed_mm2 * 100.0).round() as u32;
        let found = format!(
            "the parts' courtyards alone cover {:.0} mm2, {percent}% of the {allowed_mm2:.0} mm2 {allowed}; no placement packs a board past {:.0}%",
            estimate.total_courtyard_mm2,
            MAX_COURTYARD_FILL * 100.0
        );
        diagnostics.push(too_big(file, size, found.clone()));
        let status = if size.target {
            Status::Unverified
        } else {
            Status::Violated
        };
        return (status, found);
    }
    if estimate.est_area_mm2 > allowed_mm2 {
        let placed = format!(
            "the parts need about {:.0} mm2 placed ({:.1} x {:.1} mm), more than the {allowed_mm2:.0} mm2 {allowed}",
            estimate.est_area_mm2, estimate.est_w_mm, estimate.est_h_mm,
        );
        diagnostics.push(if size.target {
            too_big(file, size, placed)
        } else {
            DiagnosticBuilder::new(
                "W-SYNTH-REQ-005",
                Severity::Warning,
                "the parts probably do not fit the size requirement",
            )
            .location(Location::from_span(file.to_string(), size.source_span))
            .expected(format!(
                "parts that fit within {}mm x {}mm",
                mm(size.width),
                mm(size.height)
            ))
            .found(placed)
            .explanation_url("synth.docs/diagnostics/W-SYNTH-REQ-005")
            .build()
        });
    }
    (
        Status::Unverified,
        format!(
            "the board is not exported yet; the parts need about {:.1} x {:.1} mm",
            estimate.est_w_mm, estimate.est_h_mm
        ),
    )
}

/// A board larger than its size: an error for a limit, a warning for a target.
fn too_big(file: &str, size: &SizeRequirement, found: String) -> Diagnostic {
    let (w_mm, h_mm) = (mm(size.width), mm(size.height));
    let builder = if size.target {
        DiagnosticBuilder::new(
            "W-SYNTH-REQ-007",
            Severity::Warning,
            "board is larger than the size it aims for",
        )
        .expected(format!("a board of about {w_mm}mm x {h_mm}mm"))
        .explanation_url("synth.docs/diagnostics/W-SYNTH-REQ-007")
    } else {
        DiagnosticBuilder::new(
            "E-SYNTH-REQ-004",
            Severity::Error,
            "board is larger than the size requirement",
        )
        .expected(format!("a board within {w_mm}mm x {h_mm}mm"))
        .explanation_url("synth.docs/diagnostics/E-SYNTH-REQ-004")
    };
    builder
        .location(Location::from_span(file.to_string(), size.source_span))
        .found(found)
        .build()
}

/// The validator's view: the violations, without an exported board.
pub(crate) struct RequirementsRule;

impl ErcRule for RequirementsRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-REQ-003"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Board
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        assess(board, file, None).1
    }
}

/// A float without trailing zeros: `5`, `4.75`, `-20`.
fn trim(value: f64) -> String {
    let text = format!("{value:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

#[allow(clippy::cast_precision_loss)]
fn volts(microvolts: i64) -> String {
    format!("{}V", trim(microvolts as f64 / 1e6))
}

#[allow(clippy::cast_precision_loss)]
fn mm(length: Length) -> String {
    trim(length.0 as f64 / 1e6)
}
