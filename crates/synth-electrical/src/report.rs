// SPDX-License-Identifier: Apache-2.0

//! The electrical report's JSON shape, `synth-electrical-report/1`.
//!
//! The shape is a contract: consumers such as Studio read it field by field.
//! Add fields; do not rename or remove them without a new format version.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The format tag every report carries.
pub const FORMAT: &str = "synth-electrical-report/1";

/// What a check found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// The computed value is inside its limit.
    Pass,
    /// The computed value is outside its limit, or a required part is absent.
    Fail,
    /// Not checked: a figure, a model or a review is missing. Never a pass.
    Unknown,
}

/// What kind of evidence a result rests on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    /// A rule-based calculation from the netlist and registry data.
    Rule,
    /// An ngspice run of the design's testbench.
    Simulation,
    /// A measurement on real hardware. Synth never produces this itself.
    Measured,
}

/// The four groups a check belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Power,
    Derating,
    Signal,
    Simulation,
}

impl Category {
    pub const ALL: [Category; 4] = [
        Category::Power,
        Category::Derating,
        Category::Signal,
        Category::Simulation,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Category::Power => "power",
            Category::Derating => "derating",
            Category::Signal => "signal",
            Category::Simulation => "simulation",
        }
    }
}

/// The part, net or parts a check judges.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Subject {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net: Option<String>,
    /// Several parts judged together, such as every class II ceramic for the
    /// DC-bias check.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<String>,
}

impl Subject {
    pub fn component(refdes: &str) -> Self {
        Self {
            component: Some(refdes.to_string()),
            ..Self::default()
        }
    }

    pub fn net(name: &str) -> Self {
        Self {
            net: Some(name.to_string()),
            ..Self::default()
        }
    }
}

/// The registry figure a result used.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Datasheet {
    /// The part's MPN, or its registry id when it has none.
    pub part: String,
    /// The registry field, such as `max_power_mw`.
    pub field: String,
    /// The value with its unit, such as `1200 mW`.
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The registry id of the part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry: Option<String>,
}

/// A simulation model or testbench a result rests on, with its hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
    pub name: String,
    /// SHA-256 of the file, or `None` when the file could not be read.
    pub sha256: Option<String>,
}

/// Where a result's rule, data and model come from.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Source {
    /// The rule in words, with any house limit it applies.
    pub rule: String,
    /// The Synth diagnostic code the result comes from, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standard: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datasheet: Option<Datasheet>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<Model>,
}

/// Where in the design's source a result points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceLocation {
    /// 1-based line in the design's own file.
    pub line_start: u32,
}

/// A recorded waiver the source carries for a result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waived {
    pub target: String,
    pub reason: String,
}

/// One result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Check {
    /// Stable within a design: the same check of the same subject keeps its id.
    pub id: String,
    pub category: Category,
    pub title: String,
    pub state: State,
    pub evidence: Evidence,
    pub value: Option<f64>,
    pub limit: Option<f64>,
    /// `limit - value` for an upper limit, `value - limit` for a lower one:
    /// negative means outside.
    pub margin: Option<f64>,
    pub unit: Option<String>,
    pub subject: Subject,
    /// The figures the calculation used, by name.
    #[serde(default)]
    pub inputs: BTreeMap<String, serde_json::Value>,
    pub source: Source,
    #[serde(default)]
    pub assumptions: Vec<String>,
    /// What to add before the check can run, in words a designer can act on.
    #[serde(default)]
    pub missing: Vec<String>,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<SourceLocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waived: Option<Waived>,
}

impl Check {
    /// A rule-based check with nothing computed yet.
    pub fn new(
        id: impl Into<String>,
        category: Category,
        title: impl Into<String>,
        state: State,
        rule: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            category,
            title: title.into(),
            state,
            evidence: Evidence::Rule,
            value: None,
            limit: None,
            margin: None,
            unit: None,
            subject: Subject::default(),
            inputs: BTreeMap::new(),
            source: Source {
                rule: rule.into(),
                ..Source::default()
            },
            assumptions: Vec::new(),
            missing: Vec::new(),
            detail: String::new(),
            location: None,
            waived: None,
        }
    }
}

/// Counts by state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts {
    pub pass: usize,
    pub fail: usize,
    pub unknown: usize,
    pub total: usize,
}

/// The report's verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportState {
    /// Every check passed.
    Pass,
    /// At least one check failed.
    Issues,
    /// Nothing failed, but something is not known, or nothing was checked.
    Incomplete,
}

/// A part's registry entry, by its hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartHash {
    pub part: String,
    pub sha256: String,
}

/// A SPICE model file a part names, by its hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelHash {
    pub part: String,
    pub subckt: String,
    pub file: String,
    /// `None` when the file was not found in the registry directories.
    pub sha256: Option<String>,
}

/// A file the report read, by its hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileHash {
    pub path: String,
    pub sha256: String,
}

/// What the report was computed from. Any change here changes
/// [`Design::evidence_sha256`]: a consumer holding an older report compares
/// that one value to know its evidence is stale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Design {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// SHA-256 of the design's own source file.
    pub source_sha256: String,
    /// SHA-256 of the compiled netlist, so a change in an imported file
    /// counts too.
    pub netlist_sha256: String,
    /// SHA-256 over every registry entry the design uses.
    pub registry_sha256: String,
    pub parts: Vec<PartHash>,
    #[serde(default)]
    pub models: Vec<ModelHash>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub testbench: Option<FileHash>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board: Option<FileHash>,
    /// The `<design>.synth.erc.toml` sidecar the ERC findings used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub erc_config: Option<FileHash>,
    /// SHA-256 over the compiler version and every hash above.
    pub evidence_sha256: String,
}

/// The current one rail carries, or what is missing to know it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RailBudget {
    pub net: String,
    pub volts: f64,
    pub current_a: Option<f64>,
    pub power_w: Option<f64>,
    pub missing: Vec<String>,
}

/// What one part dissipates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartPower {
    #[serde(rename = "ref")]
    pub refdes: String,
    pub power_w: f64,
    pub how: String,
}

/// The board's power budget. It has a total only when every part's
/// dissipation is known; otherwise `missing` says what is not.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PowerBudget {
    pub total_w: Option<f64>,
    pub known_w: f64,
    pub rails: Vec<RailBudget>,
    pub parts: Vec<PartPower>,
    pub source: String,
    pub missing: Vec<String>,
    pub assumptions: Vec<String>,
}

/// What one category can and cannot judge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Coverage {
    pub category: Category,
    pub supported: Vec<String>,
    pub not_supported: Vec<String>,
    /// Who or what judges what is not supported: `external SI/PI`,
    /// `bench` or `expert review`.
    pub needs: Vec<String>,
}

/// The compiler that wrote the report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Compiler {
    pub version: String,
}

/// The whole report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub format: String,
    pub compiler: Compiler,
    pub design: Design,
    pub state: ReportState,
    pub counts: Counts,
    pub checks: Vec<Check>,
    pub power_budget: PowerBudget,
    pub coverage: Vec<Coverage>,
}

impl Report {
    /// Counts and verdict from a list of checks.
    pub fn verdict(checks: &[Check]) -> (Counts, ReportState) {
        let mut counts = Counts::default();
        for check in checks {
            match check.state {
                State::Pass => counts.pass += 1,
                State::Fail => counts.fail += 1,
                State::Unknown => counts.unknown += 1,
            }
        }
        counts.total = checks.len();
        let state = if counts.fail > 0 {
            ReportState::Issues
        } else if counts.unknown > 0 || counts.total == 0 {
            ReportState::Incomplete
        } else {
            ReportState::Pass
        };
        (counts, state)
    }
}
