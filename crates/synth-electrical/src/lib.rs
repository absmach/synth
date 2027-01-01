// SPDX-License-Identifier: Apache-2.0

//! A per-design electrical viability report.
//!
//! The report gathers, in one machine-readable document
//! ([`report::FORMAT`]), every electrical result Synth has for a design:
//!
//! - rule-based checks of the netlist and registry data ([`netlist`]):
//!   regulator load and input range, linear regulator heat, decoupling,
//!   reverse-polarity and ESD protection, ceramic capacitor voltage and DC
//!   bias, resistor power, and the board's power budget;
//! - the electrical findings of `synth validate` (operating limits, supply
//!   ranges, power budget, thermal estimate, capacitor derating, divider
//!   tolerance, power sequencing, LED current);
//! - the routed signal and power integrity rules when a routed board is
//!   given (controlled impedance, trace and via current, IR drop, return
//!   path, voltage clearance, crosstalk, length budgets);
//! - the measures of the design's ngspice testbench when it was run.
//!
//! Every result carries its inputs, limit, value, margin, unit, provenance
//! and subject. A missing figure, model, requirement or review makes a
//! result `unknown`, never `pass`. Simulation evidence is kept apart from
//! rule estimates, and the report is bound by hash to the compiler version,
//! the source, the netlist, every registry entry, the ERC configuration, the
//! testbench and the SPICE model files it used, so a consumer can tell when
//! its evidence is stale.

#![forbid(unsafe_code)]

pub mod netlist;
pub mod report;
pub mod values;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde_json::json;
use sha2::{Digest, Sha256};
use synth_diagnostics::{Diagnostic, Severity};
use synth_ir::Board;

use crate::netlist::{inputs, round6, slug};
pub use crate::report::{
    Category, Check, Counts, Coverage, Design, Evidence, FORMAT, FileHash, ModelHash, PartHash,
    PowerBudget, Report, ReportState, Source, SourceLocation, State, Subject,
};

/// The design's testbench and what became of it.
#[derive(Debug)]
pub enum Simulation {
    /// The design has no `<design>.sim.toml`.
    NoTestbench,
    /// A testbench exists but was not run (`--simulate` not given).
    NotRun { testbench: FileHash },
    /// The testbench could not be read.
    Unreadable {
        testbench: FileHash,
        diagnostic: Box<Diagnostic>,
    },
    /// The testbench ran.
    Ran {
        testbench: FileHash,
        report: synth_sim::SimReport,
    },
}

/// The routed board the report judged, if any.
#[derive(Debug)]
pub struct Routed {
    pub board: FileHash,
    /// Findings of the routed signal and power integrity rules.
    pub violations: Vec<synth_drc::Violation>,
}

/// Everything the report is built from.
#[derive(Debug)]
pub struct Inputs<'a> {
    pub board: &'a Board,
    /// The design's own source text, for its hash and for source lines.
    pub source: &'a str,
    /// The file name diagnostics carry for the design's own source.
    pub file: &'a str,
    /// The diagnostics `synth validate` gives the design.
    pub diagnostics: &'a [Diagnostic],
    pub simulation: Simulation,
    pub routed: Option<Routed>,
    /// Part centres on the placed board, in millimetres, by reference.
    pub placement: BTreeMap<String, (f64, f64)>,
    /// Registry directories a SPICE model file may be found in.
    pub registry_dirs: Vec<PathBuf>,
    /// The `<design>.synth.erc.toml` sidecar the ERC findings were run
    /// with, when the design has one.
    pub erc_config: Option<FileHash>,
}

/// SHA-256 of some bytes, as lowercase hex.
pub fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut hex, b| {
            let _ = write!(hex, "{b:02x}");
            hex
        })
}

/// The hash of one input file, named by its file name only: a report must
/// not carry the directories of the machine that made it.
pub fn file_hash(path: &Path, bytes: &[u8]) -> FileHash {
    FileHash {
        path: path.file_name().map_or_else(
            || path.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        ),
        sha256: sha256(bytes),
    }
}

/// Build the report.
pub fn build(mut inputs: Inputs<'_>) -> Report {
    let board = inputs.board;
    let model = netlist::Model::new(board, std::mem::take(&mut inputs.placement));
    let analysis = model.analyse();
    let mut checks = analysis.checks;
    for check in &mut checks {
        if check.location.is_none()
            && let Some(refdes) = check.subject.component.clone()
        {
            check.location = component_line(board, inputs.source, &refdes);
        }
    }
    checks.extend(diagnostic_checks(
        board,
        inputs.diagnostics,
        inputs.file,
        inputs.source,
    ));
    checks.extend(routed_checks(board, inputs.routed.as_ref()));
    let models = model_hashes(board, &inputs.registry_dirs);
    checks.extend(simulation_checks(&inputs.simulation, &models));

    let design = design_hashes(board, inputs.source, &inputs, models);
    let (counts, state) = Report::verdict(&checks);
    Report {
        format: FORMAT.to_string(),
        compiler: report::Compiler {
            version: env!("CARGO_PKG_VERSION").to_string(),
        },
        design,
        state,
        counts,
        checks,
        power_budget: analysis.power_budget,
        coverage: coverage(),
    }
}

// --- Hashes -----------------------------------------------------------------

fn design_hashes(
    board: &Board,
    source: &str,
    inputs: &Inputs<'_>,
    models: Vec<ModelHash>,
) -> Design {
    let mut parts: BTreeMap<String, String> = BTreeMap::new();
    for component in &board.components {
        if let Some(part) = &component.part {
            let bytes = serde_json::to_vec(part).unwrap_or_default();
            parts.insert(part.id.as_str().to_string(), sha256(&bytes));
        }
    }
    let parts: Vec<PartHash> = parts
        .into_iter()
        .map(|(part, sha256)| PartHash { part, sha256 })
        .collect();
    let registry_sha256 = sha256(
        parts
            .iter()
            .fold(String::new(), |mut lines, p| {
                let _ = writeln!(lines, "{} {}", p.part, p.sha256);
                lines
            })
            .as_bytes(),
    );
    let testbench = match &inputs.simulation {
        Simulation::NoTestbench => None,
        Simulation::NotRun { testbench }
        | Simulation::Unreadable { testbench, .. }
        | Simulation::Ran { testbench, .. } => Some(testbench.clone()),
    };
    let board_file = inputs.routed.as_ref().map(|r| r.board.clone());
    let source_sha256 = sha256(source.as_bytes());
    let netlist_sha256 = sha256(&serde_json::to_vec(board).unwrap_or_default());
    let mut all = format!(
        "compiler {}\nsource {source_sha256}\nnetlist {netlist_sha256}\nregistry {registry_sha256}\n",
        env!("CARGO_PKG_VERSION")
    );
    if let Some(erc) = &inputs.erc_config {
        let _ = writeln!(all, "erc_config {}", erc.sha256);
    }
    for model in &models {
        let _ = writeln!(
            all,
            "model {} {} {}",
            model.part,
            model.file,
            model.sha256.as_deref().unwrap_or("-")
        );
    }
    if let Some(t) = &testbench {
        let _ = writeln!(all, "testbench {}", t.sha256);
    }
    if let Some(b) = &board_file {
        let _ = writeln!(all, "board {}", b.sha256);
    }
    Design {
        name: board.name.clone(),
        revision: board.revision.clone(),
        source_sha256,
        netlist_sha256,
        registry_sha256,
        parts,
        models,
        testbench,
        board: board_file,
        erc_config: inputs.erc_config.clone(),
        evidence_sha256: sha256(all.as_bytes()),
    }
}

/// The SPICE model file each part names, hashed where it can be found.
fn model_hashes(board: &Board, dirs: &[PathBuf]) -> Vec<ModelHash> {
    let mut seen = BTreeMap::new();
    for component in &board.components {
        let Some(part) = &component.part else {
            continue;
        };
        let Some(spice) = &part.spice else {
            continue;
        };
        seen.entry(part.id.as_str().to_string()).or_insert_with(|| {
            let sha = dirs
                .iter()
                .map(|dir| dir.join(&spice.file))
                .find_map(|path| std::fs::read(path).ok())
                .map(|bytes| sha256(&bytes));
            ModelHash {
                part: part.id.as_str().to_string(),
                subckt: spice.subckt.clone(),
                file: spice.file.clone(),
                sha256: sha,
            }
        });
    }
    seen.into_values().collect()
}

/// The line of a component's declaration in the design's own source, when
/// its span there names it.
fn component_line(board: &Board, source: &str, refdes: &str) -> Option<SourceLocation> {
    let component = board.components.iter().find(|c| c.refdes == refdes)?;
    let span = component.source_span;
    line_of(
        source,
        span.byte_start as usize,
        span.byte_end as usize,
        Some(refdes),
    )
}

fn line_of(
    source: &str,
    start: usize,
    end: usize,
    must_name: Option<&str>,
) -> Option<SourceLocation> {
    if end > source.len() || start > end || start == end {
        return None;
    }
    let text = source.get(start..end)?;
    if must_name.is_some_and(|name| !text.contains(name)) {
        return None;
    }
    let line = source[..start].bytes().filter(|&b| b == b'\n').count() + 1;
    Some(SourceLocation {
        line_start: u32::try_from(line).ok()?,
    })
}

// --- Validation findings ------------------------------------------------------

/// The electrical diagnostic codes of `synth validate`, with their category
/// and what they judge.
const DIAGNOSTICS: &[(&str, Category, &str)] = &[
    ("POWER-001", Category::Power, "Required decoupling"),
    (
        "POWER-002",
        Category::Power,
        "Power outputs shorted together",
    ),
    ("POWER-003", Category::Power, "Power input without a source"),
    ("POWER-005", Category::Power, "Power domain mismatch"),
    ("POWER-006", Category::Power, "Decoupling value"),
    ("POWER-008", Category::Signal, "Pull-up rail"),
    ("POWER-009", Category::Power, "Regulator input range"),
    ("POWER-010", Category::Power, "Regulator current budget"),
    (
        "POWER-011",
        Category::Power,
        "Regulator feedback on a switch node",
    ),
    ("POWER-012", Category::Derating, "Operating envelope"),
    ("POWER-013", Category::Power, "Feedback divider worst case"),
    ("POWER-014", Category::Power, "Feedback divider margin"),
    ("POWER-015", Category::Power, "Feedback divider evidence"),
    ("POWER-016", Category::Signal, "Ground domain join"),
    ("POWER-017", Category::Signal, "Ground domain crossing"),
    ("POWER-018", Category::Power, "Chip supply range"),
    ("POWER-019", Category::Power, "Power sequencing"),
    (
        "POWER-020",
        Category::Derating,
        "Operating envelope (estimated)",
    ),
    ("POWER-021", Category::Power, "Regulator current capability"),
    ("THERMAL-001", Category::Derating, "Junction temperature"),
    ("THERMAL-002", Category::Derating, "Junction temperature"),
    ("CAP-001", Category::Derating, "Ceramic DC bias"),
    ("ESD-001", Category::Signal, "Connector protection"),
    ("LED-001", Category::Derating, "LED current"),
    ("DIVIDER-001", Category::Signal, "Divider ratio"),
    ("ANALOG-001", Category::Signal, "Analog and digital mixing"),
    ("IMPEDANCE-001", Category::Signal, "Impedance target"),
    ("IMPEDANCE-002", Category::Signal, "Impedance target"),
];

/// The category and title of a diagnostic code. A code not listed in
/// [`DIAGNOSTICS`] is still a finding of `synth validate`: it is an "ERC
/// finding", filed by its prefix where the prefix says what it is about,
/// else under power.
fn diagnostic_kind(code: &str) -> (Category, &'static str) {
    let rest = code.splitn(3, '-').nth(2).unwrap_or(code);
    if let Some((_, category, title)) = DIAGNOSTICS.iter().find(|(c, _, _)| *c == rest) {
        return (*category, *title);
    }
    let prefix = rest.split('-').next().unwrap_or(rest);
    let category = match prefix {
        "THERMAL" | "CAP" | "LED" => Category::Derating,
        "ESD" | "DIVIDER" | "ANALOG" | "IMPEDANCE" | "USB" | "CRYSTAL" | "CLOCK" | "I2C"
        | "SPI" | "UART" | "RS485" | "DIFF" | "RF" | "SI" | "STACKUP" => Category::Signal,
        _ => Category::Power,
    };
    (category, "ERC finding")
}

/// The findings of `synth validate`, one check each. A blocking finding
/// fails, whatever its code, so a design `synth validate` refuses never
/// passes here; a warning is unknown, for a person to judge; a waived one
/// passes with the waiver recorded.
fn diagnostic_checks(
    board: &Board,
    diagnostics: &[Diagnostic],
    file: &str,
    source: &str,
) -> Vec<Check> {
    let mut out: Vec<Check> = Vec::new();
    for d in diagnostics {
        if d.severity == Severity::Info {
            continue;
        }
        let (category, title) = diagnostic_kind(&d.code);
        let component = d
            .primary_entity
            .iter()
            .chain(&d.entities)
            .find_map(|e| match e {
                synth_diagnostics::EntityRef::Component { id } => Some(id.clone()),
                _ => None,
            });
        // A finding with no entity is anchored on a component's declaration.
        let component = component.or_else(|| {
            let loc = d.location.as_ref().filter(|l| l.file == file)?;
            board
                .components
                .iter()
                .find(|c| c.source_span == loc.span)
                .map(|c| c.refdes.clone())
        });
        let net = d
            .primary_entity
            .iter()
            .chain(&d.entities)
            .find_map(|e| match e {
                synth_diagnostics::EntityRef::Net { name } => Some(name.clone()),
                _ => None,
            });
        let state = if d.waived.is_some() {
            State::Pass
        } else if d.severity.is_blocking() {
            State::Fail
        } else {
            State::Unknown
        };
        let subject_key = component
            .clone()
            .or_else(|| net.clone())
            .unwrap_or_else(|| "board".to_string());
        let mut id = format!("validate:{}:{subject_key}", d.code);
        let mut n = 2;
        while out.iter().any(|c| c.id == id) {
            id = format!("validate:{}:{subject_key}:{n}", d.code);
            n += 1;
        }
        let mut check = Check::new(id, category, title, state, d.title.clone());
        check.source.code = Some(d.code.clone());
        check.subject = Subject {
            component,
            net,
            components: Vec::new(),
        };
        if let Some(expected) = &d.expected {
            check.inputs.insert("expected".to_string(), json!(expected));
        }
        if let Some(found) = &d.found {
            check.inputs.insert("found".to_string(), json!(found));
        }
        check.detail = d.message.clone().unwrap_or_else(|| d.title.clone());
        check.assumptions = vec![
            "From synth validate: the finding states what it expected and what it found; it computes no margin.".to_string(),
        ];
        if state == State::Unknown {
            check.missing = vec![format!(
                "judge it: {} is a warning, for a person to review",
                d.code
            )];
        }
        if let Some(w) = &d.waived {
            check.waived = Some(report::Waived {
                target: w.target.clone(),
                reason: w.reason.clone(),
            });
            check
                .assumptions
                .push(format!("Waived in the source: {}", w.reason));
        }
        if let Some(loc) = &d.location
            && loc.file == file
        {
            check.location = line_of(
                source,
                loc.span.byte_start as usize,
                loc.span.byte_end.max(loc.span.byte_start + 1) as usize,
                None,
            );
        }
        out.push(check);
    }
    out
}

// --- Routed board -------------------------------------------------------------

/// The routed rules by code: category, title, and the approximation each one
/// rests on.
const ROUTED: &[(&str, Category, &str, &str)] = &[
    (
        "DRC-012",
        Category::Signal,
        "Controlled impedance",
        "Analytical microstrip/stripline formulas on the declared stackup; no field solver.",
    ),
    (
        "DRC-033",
        Category::Signal,
        "Channel stackup",
        "Reads the stackup in the board file.",
    ),
    (
        "DRC-015",
        Category::Power,
        "Trace current capacity",
        "IPC-2221 ampacity curve for the declared current and allowed rise.",
    ),
    (
        "DRC-014",
        Category::Signal,
        "Differential pair skew",
        "Routed length difference; no delay or mode-conversion model.",
    ),
    (
        "DRC-013",
        Category::Signal,
        "Crosstalk",
        "Edge-coupling distance screen; no coupled-line simulation.",
    ),
    (
        "DRC-016",
        Category::Signal,
        "Return-path vias",
        "A ground via within a window of each signal via; no return-current solution.",
    ),
    (
        "DRC-017",
        Category::Power,
        "IR drop",
        "DC resistance of the routed copper at the declared current; pours and plane spreading are approximate.",
    ),
    (
        "DRC-018",
        Category::Signal,
        "Net length budget",
        "Routed copper length.",
    ),
    (
        "DRC-019",
        Category::Signal,
        "Group length match",
        "Routed copper length.",
    ),
    (
        "DRC-020",
        Category::Power,
        "Via current",
        "Per-via current from the declared net current.",
    ),
    (
        "DRC-022",
        Category::Signal,
        "Routed board read",
        "The board file must be readable for any routed rule to run.",
    ),
    (
        "DRC-023",
        Category::Signal,
        "Layer restriction",
        "Copper layers of the routed net.",
    ),
    (
        "DRC-025",
        Category::Power,
        "Voltage clearance",
        "Clearance against the working voltage between nets, from IPC-2221 tables.",
    ),
    (
        "DRC-029",
        Category::Signal,
        "Reference plane continuity",
        "Plane copper beside each signal layer.",
    ),
    (
        "DRC-030",
        Category::Power,
        "Thermal relief",
        "Spoke geometry of plane connections.",
    ),
    (
        "DRC-034",
        Category::Power,
        "Switching node layout",
        "Copper area of the switch node.",
    ),
    (
        "DRC-035",
        Category::Power,
        "Switching node layout",
        "Copper area of the switch node.",
    ),
    (
        "DRC-036",
        Category::Power,
        "Switching node layout",
        "Copper area of the switch node.",
    ),
    (
        "DRC-039",
        Category::Signal,
        "Pairs near inductors",
        "Distance from inductors.",
    ),
    (
        "DRC-040",
        Category::Signal,
        "Signals under converters",
        "Copper under a converter.",
    ),
    (
        "DRC-041",
        Category::Power,
        "Converter ground pins",
        "Ground connection of converter pins.",
    ),
    (
        "DRC-042",
        Category::Signal,
        "Protection stubs",
        "Stub length to a protection part.",
    ),
];

fn routed_kind(code: &str) -> (Category, &'static str, &'static str) {
    let rest = code.splitn(3, '-').nth(2).unwrap_or(code);
    ROUTED.iter().find(|(c, ..)| *c == rest).map_or(
        (Category::Signal, "Routed rule", "A routed-copper rule."),
        |(_, cat, title, how)| (*cat, *title, *how),
    )
}

/// Requirements the design states that a routed rule judges: which rules
/// have something to judge on this design.
fn routed_scope(board: &Board) -> Vec<(&'static str, &'static str, Vec<String>)> {
    let mut scope = Vec::new();
    let impedance: Vec<String> = board
        .netclasses
        .iter()
        .filter(|c| c.impedance.is_some())
        .map(|c| format!("netclass {}", c.name))
        .chain(
            board
                .diff_pairs
                .iter()
                .filter(|p| p.impedance.is_some())
                .map(|p| format!("pair {}/{}", p.positive, p.negative)),
        )
        .collect();
    if !impedance.is_empty() {
        scope.push(("DRC-012", "Controlled impedance", impedance));
    }
    let current: Vec<String> = board
        .netclasses
        .iter()
        .filter(|c| c.current.is_some())
        .map(|c| format!("netclass {}", c.name))
        .collect();
    if !current.is_empty() {
        scope.push(("DRC-015", "Trace current capacity", current.clone()));
        scope.push(("DRC-017", "IR drop", current));
    }
    // At 15 V or less the IPC-2221 spacing is below any fab's minimum
    // clearance, which the routed board's own DRC already holds.
    let voltage: Vec<String> = board
        .nets
        .iter()
        .filter(|n| n.voltage.is_some_and(|v| v.to_v().abs() > HIGH_VOLTAGE_V))
        .map(|n| n.name.clone())
        .collect();
    if !voltage.is_empty() {
        scope.push(("DRC-025", "Voltage clearance", voltage));
    }
    scope
}

/// Above this working voltage the spacing between nets is a requirement of
/// its own rather than the fab minimum.
const HIGH_VOLTAGE_V: f64 = 15.0;

#[allow(clippy::too_many_lines)] // one table of routed rules, read top to bottom
fn routed_checks(board: &Board, routed: Option<&Routed>) -> Vec<Check> {
    let scope = routed_scope(board);
    let Some(routed) = routed else {
        if scope.is_empty() {
            return Vec::new();
        }
        let mut check = Check::new(
            "routed:not-run",
            Category::Signal,
            "Routed copper checks",
            State::Unknown,
            "Requirements the routed copper must meet are judged on the routed board.",
        );
        let names: Vec<String> = scope.iter().map(|(_, t, _)| (*t).to_string()).collect();
        check.detail = format!(
            "The design states requirements the routed copper must meet ({}), and no routed board was given.",
            names.join(", ")
        );
        check.missing =
            vec!["route the board and pass it with --board <file.kicad_pcb>".to_string()];
        return vec![check];
    };
    let mut out = Vec::new();
    let nets: BTreeMap<_, _> = board.nets.iter().map(|n| (n.id, n.name.clone())).collect();
    for (i, v) in routed.violations.iter().enumerate() {
        let (category, title, how) = routed_kind(&v.code);
        let unreadable = v.code.ends_with("DRC-022");
        let state = if unreadable {
            State::Unknown
        } else if v.is_blocking() {
            State::Fail
        } else {
            State::Unknown
        };
        let mut check = Check::new(
            format!("routed:{}:{i}", v.code),
            category,
            title,
            state,
            format!("Synth's routed rule {}.", v.code),
        );
        check.source.code = Some(v.code.clone());
        check.subject = Subject {
            component: v.components.first().cloned(),
            net: v.nets.first().and_then(|id| nets.get(id).cloned()),
            components: v.components.iter().skip(1).cloned().collect(),
        };
        check.detail.clone_from(&v.message);
        check.assumptions = vec![how.to_string()];
        if let Some((x, y)) = v.pos_mm {
            check
                .inputs
                .insert("position_mm".to_string(), json!([x, y]));
        }
        if unreadable {
            check.missing = vec!["pass a readable routed .kicad_pcb with --board".to_string()];
        } else if state == State::Unknown {
            check.missing = vec![format!(
                "judge it: {} is advisory, for a person to review",
                v.code
            )];
        }
        out.push(check);
    }
    if routed
        .violations
        .iter()
        .any(|v| v.code.ends_with("DRC-022"))
    {
        return out;
    }
    for (code, title, subjects) in scope {
        if routed.violations.iter().any(|v| v.code.ends_with(code)) {
            continue;
        }
        let (category, _, how) = routed_kind(code);
        let mut check = Check::new(
            format!("routed:{}", slug(title)),
            category,
            title,
            State::Pass,
            format!("Synth's routed rule {code}: no finding on the routed board."),
        );
        check.value = Some(0.0);
        check.limit = Some(0.0);
        check.margin = Some(0.0);
        check.unit = Some("findings".to_string());
        check.inputs = inputs(&[("requirements", json!(subjects))]);
        check.detail = format!(
            "The routed board meets the stated requirement ({}).",
            subjects.join(", ")
        );
        check.assumptions = vec![
            how.to_string(),
            "An analytical estimate, not a field-solver or measured result.".to_string(),
        ];
        if code == "DRC-012" && board.stackup.is_none() {
            check.state = State::Unknown;
            check.value = None;
            check.limit = None;
            check.margin = None;
            check.detail =
                "Impedance targets are stated, but no stackup is declared, so the impedance is not calculated.".to_string();
            check.missing = vec![
                "declare the layer stack (stackup { ... }) so the impedance can be calculated"
                    .to_string(),
            ];
        }
        out.push(check);
    }
    out
}

// --- Simulation ---------------------------------------------------------------

#[allow(clippy::too_many_lines)] // each simulation outcome is one arm
fn simulation_checks(simulation: &Simulation, models: &[ModelHash]) -> Vec<Check> {
    let rule =
        "The design's ngspice testbench (<design>.sim.toml): each measure inside its min and max.";
    match simulation {
        Simulation::NoTestbench => Vec::new(),
        Simulation::NotRun { testbench } => {
            let mut check = Check::new(
                "simulation:not-run",
                Category::Simulation,
                "Testbench",
                State::Unknown,
                rule,
            );
            check.evidence = Evidence::Simulation;
            check.source.model = Some(report::Model {
                name: testbench.path.clone(),
                sha256: Some(testbench.sha256.clone()),
            });
            check.detail =
                "The design has a testbench, and it was not run for this report.".to_string();
            check.missing = vec!["run the testbench: pass --simulate (needs ngspice)".to_string()];
            vec![check]
        }
        Simulation::Unreadable {
            testbench,
            diagnostic,
        } => {
            let mut check = Check::new(
                "simulation:testbench",
                Category::Simulation,
                "Testbench",
                State::Unknown,
                rule,
            );
            check.evidence = Evidence::Simulation;
            check.source.code = Some(diagnostic.code.clone());
            check.source.model = Some(report::Model {
                name: testbench.path.clone(),
                sha256: Some(testbench.sha256.clone()),
            });
            check.detail = diagnostic
                .message
                .clone()
                .unwrap_or_else(|| diagnostic.title.clone());
            check.missing = vec!["fix the testbench so it can be read".to_string()];
            vec![check]
        }
        Simulation::Ran { testbench, report } => {
            let mut out = Vec::new();
            let model = report::Model {
                name: testbench.path.clone(),
                sha256: Some(testbench.sha256.clone()),
            };
            let mut assumptions = vec![
                "ngspice on the netlist Synth emits for the testbench; the result holds only for the models used.".to_string(),
            ];
            if !report.coverage.ignored.is_empty() {
                assumptions.push(format!(
                    "Left out of the simulation by the testbench: {}.",
                    report.coverage.ignored.join(", ")
                ));
            }
            let models_used: Vec<String> = models
                .iter()
                .map(|m| {
                    format!(
                        "{} ({} in {}, sha256 {})",
                        m.part,
                        m.subckt,
                        m.file,
                        m.sha256.as_deref().unwrap_or("not found")
                    )
                })
                .collect();
            for (i, measure) in report.measures.iter().enumerate() {
                let mut check = Check::new(
                    format!("simulation:{}", slug(&measure.name)),
                    Category::Simulation,
                    format!("Simulated {}", measure.name),
                    State::Unknown,
                    rule,
                );
                if out.iter().any(|c: &Check| c.id == check.id) {
                    check.id = format!("simulation:{}:{i}", slug(&measure.name));
                }
                check.evidence = Evidence::Simulation;
                check.source.model = Some(model.clone());
                check.value = Some(measure.value);
                check.unit = Some(measure.unit.to_string());
                check.inputs = inputs(&[
                    ("min", json!(measure.min)),
                    ("max", json!(measure.max)),
                    ("modelled", json!(report.coverage.modelled)),
                    ("models", json!(models_used)),
                ]);
                check.assumptions.clone_from(&assumptions);
                let below = measure.min.map(|min| measure.value - min);
                let above = measure.max.map(|max| max - measure.value);
                if let (None, None) = (measure.min, measure.max) {
                    check.detail = format!(
                        "{} = {} {}; the testbench states no limit for it.",
                        measure.name, measure.value, measure.unit
                    );
                    check.missing = vec![format!(
                        "give the measure {} a min or max in the testbench",
                        measure.name
                    )];
                } else {
                    // The nearer limit decides the margin.
                    let (limit, margin) = match (below, above) {
                        (Some(b), Some(a)) if b < a => (measure.min, b),
                        (Some(b), None) => (measure.min, b),
                        (Some(_) | None, Some(a)) => (measure.max, a),
                        (None, None) => (None, 0.0),
                    };
                    check.limit = limit;
                    check.margin = Some(round6(margin));
                    check.state = if measure.passed() {
                        State::Pass
                    } else {
                        State::Fail
                    };
                    check.detail = format!(
                        "{} = {} {} (min {}, max {}).",
                        measure.name,
                        measure.value,
                        measure.unit,
                        measure.min.map_or("-".to_string(), |v| v.to_string()),
                        measure.max.map_or("-".to_string(), |v| v.to_string())
                    );
                }
                if !report.coverage.unmodelled.is_empty() && check.state == State::Pass {
                    check.state = State::Unknown;
                    check.missing.push(format!(
                        "give a SPICE model to {} or ignore them in the testbench",
                        report.coverage.unmodelled.join(", ")
                    ));
                }
                out.push(check);
            }
            let blocking: Vec<&Diagnostic> = report
                .diagnostics
                .iter()
                .filter(|d| d.severity.is_blocking() && !d.code.starts_with("E-SYNTH-SIM-004"))
                .collect();
            if out.is_empty() || (!blocking.is_empty() && report.measures.is_empty()) {
                let mut check = Check::new(
                    "simulation:run",
                    Category::Simulation,
                    "Testbench",
                    State::Unknown,
                    rule,
                );
                check.evidence = Evidence::Simulation;
                check.source.model = Some(model);
                check.detail = if blocking.is_empty() {
                    "The testbench ran and measured nothing.".to_string()
                } else {
                    blocking
                        .iter()
                        .map(|d| {
                            format!("{}: {}", d.code, d.message.as_deref().unwrap_or(&d.title))
                        })
                        .collect::<Vec<_>>()
                        .join("; ")
                };
                check.missing =
                    vec!["make the testbench run and measure (is ngspice installed?)".to_string()];
                out.push(check);
            }
            out
        }
    }
}

// --- Coverage -----------------------------------------------------------------

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

/// What each category judges and what it leaves to others.
pub fn coverage() -> Vec<Coverage> {
    vec![
        Coverage {
            category: Category::Power,
            supported: strings(&[
                "regulator load current against 80 % of max_current_ma",
                "regulator input voltage against min_voltage_v and max_voltage_v",
                "chip supply range and operating envelope (synth validate)",
                "power budget per rail and per part, with what is missing",
                "decoupling capacitor to ground on each IC power net, with registry count and value",
                "reverse-polarity protection on supply-input connectors",
                "feedback divider worst case (synth validate)",
                "power-good and enable startup cycles (synth validate)",
                "routed trace and via current, IR drop and voltage clearance (with --board)",
            ]),
            not_supported: strings(&[
                "switching regulator efficiency, ripple and loop stability",
                "inrush current, hot-plug and power sequencing timing",
                "PDN impedance and plane resonance",
                "transient load response",
            ]),
            needs: strings(&["external SI/PI", "bench"]),
        },
        Coverage {
            category: Category::Derating,
            supported: strings(&[
                "linear regulator heat (Vin - Vout) x Iload against max_power_mw",
                "ceramic capacitor voltage: class II at 50 %, class I at 80 % of rating",
                "resistor power at 50 % of rating, V^2/R between declared voltages or I^2 R in an LED chain",
                "junction temperature from max_power_mw and theta-JA (synth validate)",
                "LED current (synth validate)",
            ]),
            not_supported: strings(&[
                "ceramic DC-bias capacitance loss (no curve data in the registry)",
                "junction temperature limit (not in the registry)",
                "thermal behaviour inside an enclosure or with airflow",
                "transient and surge ratings",
            ]),
            needs: strings(&["expert review", "bench"]),
        },
        Coverage {
            category: Category::Signal,
            supported: strings(&[
                "ESD or TVS part on each external connector net",
                "controlled impedance, crosstalk screen, return-path vias and length budgets (with --board)",
                "pull-up rail, ground domain and analog/digital mixing (synth validate)",
            ]),
            not_supported: strings(&[
                "eye diagrams, jitter and channel loss",
                "IEC 61000-4-2 ESD levels and clamping performance",
                "EMI and radiated emissions",
                "field-solver impedance",
            ]),
            needs: strings(&["external SI/PI", "expert review"]),
        },
        Coverage {
            category: Category::Simulation,
            supported: strings(&[
                "measures of the design's <design>.sim.toml testbench in ngspice (with --simulate)",
            ]),
            not_supported: strings(&[
                "parts without a SPICE model",
                "corners and Monte Carlo runs the testbench does not state",
                "measured hardware results",
            ]),
            needs: strings(&["bench"]),
        },
    ]
}
