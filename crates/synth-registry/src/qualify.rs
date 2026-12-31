// SPDX-License-Identifier: Apache-2.0

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::part::{Part, PartId};
use crate::registry::Registry;

pub const SCHEMA_VERSION: &str = "synth.registry.qualify.v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PadSide {
    Front,
    Back,
    Both,
    NoCopper,
}

impl PadSide {
    pub fn has_copper(self) -> bool {
        !matches!(self, Self::NoCopper)
    }

    pub fn includes_front(self) -> bool {
        matches!(self, Self::Front | Self::Both)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PadFacts {
    pub number: String,
    pub center_mm: (f64, f64),
    pub size_mm: (f64, f64),
    pub side: PadSide,
    pub is_npth: bool,
}

impl PadFacts {
    pub fn is_signal_pad(&self) -> bool {
        !self.is_npth && self.side.has_copper() && !self.number.trim().is_empty()
    }
}

/// Whether a footprint carries a 3D model file that exists.
///
/// A model committed under a `qualification/**/models/` (or `step-models/`) directory counts,
/// but the exported PCB still points KiCad at the system 3D library, so such a
/// file is only used once the board's 3D export step maps it in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelFacts {
    /// The footprint names a model and the file is there.
    Found,
    /// The footprint names a model file that is not installed.
    FileMissing(String),
    /// The footprint names no 3D model.
    NoneDeclared,
    /// No such footprint is installed.
    NoFootprint,
}

/// Whether an installed KiCad library has a name a part refers to.
///
/// `None` from a lookup means the source cannot tell (the library is not
/// installed): that stays an unknown. `Absent` is a fact about the installed
/// library, and the commonest way a part made up from memory goes wrong: a
/// plausible `LM1117-3.3` where KiCad ships `LM1117DT-3.3`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameLookup {
    Found,
    /// The library is installed and has no such name; the names it has that
    /// come closest, best first, so the finding says what to write instead.
    Absent {
        nearest: Vec<String>,
    },
}

/// Up to `count` of `candidates` closest to `wanted`, best first: the ones a
/// person would recognise as the same name misremembered or cut short. Case
/// and punctuation are ignored. A candidate counts when it is within half the
/// wanted name's length of it, or holds the whole of it (`SOT-223` in
/// `SOT-223-3_TabPin2`); anything else is no suggestion at all. A name that
/// begins the other, the same part with or without a suffix, comes first.
#[must_use]
pub fn nearest_names(wanted: &str, candidates: &[String], count: usize) -> Vec<String> {
    let squash = |text: &str| -> Vec<char> {
        text.chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect()
    };
    let target = squash(wanted);
    let limit = target.len().div_ceil(2).max(2);
    let holds = |name: &[char]| {
        target.len() >= 4
            && name
                .windows(target.len())
                .any(|part| part == target.as_slice())
    };
    let begins = |name: &[char]| {
        name.len().min(target.len()) >= 4 && (name.starts_with(&target) || target.starts_with(name))
    };
    let mut scored: Vec<(bool, usize, &String)> = candidates
        .iter()
        .filter_map(|name| {
            let squashed = squash(name);
            let distance = edit_distance(&target, &squashed);
            (distance <= limit || holds(&squashed)).then_some((!begins(&squashed), distance, name))
        })
        .collect();
    scored.sort();
    scored
        .into_iter()
        .take(count)
        .map(|(_, _, name)| name.clone())
        .collect()
}

fn edit_distance(a: &[char], b: &[char]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = if ca == cb {
                diagonal
            } else {
                1 + diagonal.min(above).min(row[j])
            };
            diagonal = above;
        }
    }
    row[b.len()]
}

pub trait FootprintFacts {
    fn pads(&self, lib_id: &str) -> Option<Vec<PadFacts>>;

    /// Whether the footprint library has `lib_id`, or `None` when this source
    /// cannot tell.
    fn footprint_lookup(&self, _lib_id: &str) -> Option<NameLookup> {
        None
    }

    /// The footprint's 3D model, or `None` when this source cannot tell.
    fn model(&self, _lib_id: &str) -> Option<ModelFacts> {
        None
    }
}

pub trait SymbolFacts {
    fn pin_numbers(&self, lib_id: &str) -> Option<BTreeSet<String>>;

    /// Whether the symbol library has `lib_id`, or `None` when this source
    /// cannot tell.
    fn symbol_lookup(&self, _lib_id: &str) -> Option<NameLookup> {
        None
    }

    /// The symbol's pin names per pad number, when the source can read them.
    fn pin_names(&self, _lib_id: &str) -> Option<BTreeMap<String, BTreeSet<String>>> {
        None
    }
}

#[derive(Debug, Default)]
pub struct NoFacts;

impl FootprintFacts for NoFacts {
    fn pads(&self, _lib_id: &str) -> Option<Vec<PadFacts>> {
        None
    }
}

impl SymbolFacts for NoFacts {
    fn pin_numbers(&self, _lib_id: &str) -> Option<BTreeSet<String>> {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Pass,
    Fail,
    Unknown,
    NotApplicable,
}

impl CheckStatus {
    pub fn is_pass(self) -> bool {
        matches!(self, Self::Pass | Self::NotApplicable)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Unknown => "unknown",
            Self::NotApplicable => "not_applicable",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingLevel {
    Review,
    Blocking,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub code: String,
    pub level: FindingLevel,
    pub message: String,
    pub expected: String,
    pub found: String,
}

/// Blocking codes that say a part definition is simply wrong about the
/// physical package, rather than being a judgement call.
///
/// These are the only findings that refuse a fab export with no override, so
/// an allow-list rather than a deny-list: a new code has to be added here
/// deliberately instead of inheriting that power by default.
///
/// - `001` a declared pin is not a pad, or lands on a pad with no copper
/// - `002` the footprint has copper pads no pin declares
/// - `003` two pins claim one pad number
/// - `004` two pins share one logical name
/// - `005` a declared pin is not on the referenced KiCad symbol
/// - `011` a do-not-connect pin is marked required, so every design using the
///   part is forced to connect a pin the manufacturer says must float
/// - `012` copper pads sit on the back layer on a top-side part
/// - `013` a pin carries no pad number at all
/// - `018` the footprint the part names is not in the installed library, so
///   whatever copper the board would get for it is made up
///
/// [`NON_STRUCTURAL_BLOCKING`] carries the blocking codes deliberately left
/// out, with the reason. Between them the two lists must cover every blocking
/// code the engine emits; `every_blocking_code_is_classified` enforces that,
/// because the omission of `013` from an earlier version of this list was
/// invisible until a reviewer read it.
pub const STRUCTURAL_CODES: [&str; 9] = [
    "E-SYNTH-QUAL-001",
    "E-SYNTH-QUAL-002",
    "E-SYNTH-QUAL-003",
    "E-SYNTH-QUAL-004",
    "E-SYNTH-QUAL-005",
    "E-SYNTH-QUAL-011",
    "E-SYNTH-QUAL-012",
    "E-SYNTH-QUAL-013",
    "E-SYNTH-QUAL-018",
];

/// Blocking codes that are deliberately not structural, and why.
///
/// `006` and `007` judge `footprint_dimensions`, which is declared metadata the
/// exporter consults only when it has to synthesize a footprint. When a real
/// footprint resolves — the case for anything heading to fabrication — those
/// values touch no copper, so refusing a fab submission over them, under a
/// message about the pin map, blames the wrong thing.
///
/// `008` and `015` are provenance: nobody has reviewed the part, or the review
/// metadata is incomplete. That is a judgement call about trust, and it already
/// has its own gate in `--allow-unverified-parts`.
///
/// `017` is a declared pin name that appears on no pad of the named symbol. The
/// name may be a legitimate alias the synonym table in `kicad_pin_check.rs`
/// does not know yet, so refusing a fab submission on a spelling suspicion
/// blames the wrong thing; the registry qualifier reports it per part, and
/// extending the table or correcting the name clears it.
///
/// `019` is a symbol the installed library does not have. The exported
/// schematic draws a plain box for it, which touches no copper; what it costs
/// is every check against the symbol's pins, and the part is blocked for that.
/// `020`, `021` and `022` say the LCSC number orders no part, another part,
/// or the part in another package. They are about what is ordered, not the
/// copper, and they need the network, which a fabrication export does not
/// wait on; `synth registry qualify --lcsc` and `synth_author_part` ask.
pub const NON_STRUCTURAL_BLOCKING: [&str; 9] = [
    "E-SYNTH-QUAL-006",
    "E-SYNTH-QUAL-007",
    "E-SYNTH-QUAL-008",
    "E-SYNTH-QUAL-015",
    "E-SYNTH-QUAL-017",
    "E-SYNTH-QUAL-019",
    "E-SYNTH-QUAL-020",
    "E-SYNTH-QUAL-021",
    "E-SYNTH-QUAL-022",
];

impl Finding {
    pub fn is_structural(&self) -> bool {
        STRUCTURAL_CODES.contains(&self.code.as_str())
    }

    fn blocking(
        code: &str,
        message: impl Into<String>,
        expected: impl Into<String>,
        found: impl Into<String>,
    ) -> Self {
        Self {
            code: code.to_string(),
            level: FindingLevel::Blocking,
            message: message.into(),
            expected: expected.into(),
            found: found.into(),
        }
    }

    fn review(
        code: &str,
        message: impl Into<String>,
        expected: impl Into<String>,
        found: impl Into<String>,
    ) -> Self {
        Self {
            code: code.to_string(),
            level: FindingLevel::Review,
            message: message.into(),
            expected: expected.into(),
            found: found.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub name: String,
    pub status: CheckStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<Finding>,
}

impl Check {
    fn pass(name: &str) -> Self {
        Self {
            name: name.to_string(),
            status: CheckStatus::Pass,
            unknown_reason: None,
            findings: Vec::new(),
        }
    }

    fn not_applicable(name: &str, reason: impl Into<String>) -> Self {
        Self {
            name: name.to_string(),
            status: CheckStatus::NotApplicable,
            unknown_reason: Some(reason.into()),
            findings: Vec::new(),
        }
    }

    fn unknown(name: &str, reason: impl Into<String>) -> Self {
        Self {
            name: name.to_string(),
            status: CheckStatus::Unknown,
            unknown_reason: Some(reason.into()),
            findings: Vec::new(),
        }
    }

    fn from_findings(name: &str, findings: Vec<Finding>) -> Self {
        let status = if findings.iter().any(|f| f.level == FindingLevel::Blocking) {
            CheckStatus::Fail
        } else {
            CheckStatus::Pass
        };
        Self {
            name: name.to_string(),
            status,
            unknown_reason: None,
            findings,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartQualification {
    pub part_id: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mpn: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kicad_symbol: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kicad_footprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub datasheet_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviewed_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviewed_at: Option<String>,
    pub status: CheckStatus,
    pub checks: Vec<Check>,
}

impl PartQualification {
    pub fn findings(&self) -> impl Iterator<Item = &Finding> {
        self.checks.iter().flat_map(|c| c.findings.iter())
    }

    pub fn blocking_findings(&self) -> impl Iterator<Item = &Finding> {
        self.findings()
            .filter(|f| f.level == FindingLevel::Blocking)
    }

    pub fn review_findings(&self) -> impl Iterator<Item = &Finding> {
        self.findings().filter(|f| f.level == FindingLevel::Review)
    }

    pub fn is_fabrication_safe(&self) -> bool {
        self.status.is_pass()
    }

    pub fn structural_defects(&self) -> impl Iterator<Item = &Finding> {
        self.findings()
            .filter(|f| f.level == FindingLevel::Blocking && f.is_structural())
    }

    pub fn has_structural_defect(&self) -> bool {
        self.structural_defects().next().is_some()
    }

    pub fn unknown_checks(&self) -> impl Iterator<Item = &Check> {
        self.checks
            .iter()
            .filter(|c| c.status == CheckStatus::Unknown)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    pub total: usize,
    pub qualified: usize,
    pub blocked: usize,
    pub unproven: usize,
    pub with_review_findings: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualificationReport {
    pub schema_version: String,
    pub tool_version: String,
    pub summary: Summary,
    pub parts: Vec<PartQualification>,
}

impl QualificationReport {
    pub fn is_clean(&self) -> bool {
        self.summary.blocked == 0 && self.summary.unproven == 0
    }

    pub fn part(&self, id: &str) -> Option<&PartQualification> {
        self.parts.iter().find(|p| p.part_id == id)
    }

    pub fn unsafe_for_fabrication(&self) -> impl Iterator<Item = &PartQualification> {
        self.parts.iter().filter(|p| !p.is_fabrication_safe())
    }

    pub fn structurally_defective(&self) -> impl Iterator<Item = &PartQualification> {
        self.parts.iter().filter(|p| p.has_structural_defect())
    }
}

/// Mils in one millimetre. Not 25.4 — that is millimetres per inch, and
/// using it here meant a real mil/mm mix-up produced a 39.37x ratio that the
/// hint band never matched, while a genuine inch/mm error was mislabelled.
const MILS_PER_MM: f64 = 39.370_078_740_157_48;

/// Millimetres in one inch, for the other direction of the same mistake.
const MM_PER_INCH: f64 = 25.4;
const DIMENSION_RATIO_FLOOR: f64 = 0.2;
const DIMENSION_RATIO_CEILING: f64 = 8.0;
const MAX_COURTYARD_MARGIN_MM: f64 = 5.0;

pub fn qualify_registry(
    registry: &Registry,
    footprints: &dyn FootprintFacts,
    symbols: &dyn SymbolFacts,
    tool_version: &str,
) -> QualificationReport {
    let mut ordered: Vec<(&PartId, &Part)> = registry.iter().collect();
    ordered.sort_by(|a, b| a.0.0.cmp(&b.0.0));

    let parts: Vec<PartQualification> = ordered
        .into_iter()
        .map(|(_, part)| qualify_part(part, footprints, symbols))
        .collect();

    QualificationReport {
        schema_version: SCHEMA_VERSION.to_string(),
        tool_version: tool_version.to_string(),
        summary: summarize(&parts),
        parts,
    }
}

/// The report with each part's LCSC number checked against what LCSC sells
/// under it (`check_lcsc_record`), asked of `lookup`, and counted again.
#[must_use]
pub fn with_lcsc_checks(
    mut report: QualificationReport,
    registry: &Registry,
    lookup: &dyn Fn(&str) -> Result<LcscLookup, String>,
) -> QualificationReport {
    report.parts = std::mem::take(&mut report.parts)
        .into_iter()
        .map(|q| {
            let Some(part) = registry.lookup(&q.part_id) else {
                return q;
            };
            let answer = part
                .lcsc_pn
                .as_deref()
                .map_or_else(|| Err(String::new()), |code| lookup(code.trim()));
            q.with_check(check_lcsc_record(part, answer))
        })
        .collect();
    report.summary = summarize(&report.parts);
    report
}

fn summarize(parts: &[PartQualification]) -> Summary {
    let mut summary = Summary {
        total: parts.len(),
        qualified: 0,
        blocked: 0,
        unproven: 0,
        with_review_findings: 0,
    };
    for part in parts {
        match part.status {
            CheckStatus::Pass | CheckStatus::NotApplicable => summary.qualified += 1,
            CheckStatus::Fail => summary.blocked += 1,
            CheckStatus::Unknown => summary.unproven += 1,
        }
        if part.review_findings().next().is_some() {
            summary.with_review_findings += 1;
        }
    }
    summary
}

pub fn qualify_part(
    part: &Part,
    footprints: &dyn FootprintFacts,
    symbols: &dyn SymbolFacts,
) -> PartQualification {
    let pads = part
        .kicad_footprint
        .as_deref()
        .and_then(|lib_id| footprints.pads(lib_id));

    let checks = vec![
        check_kicad_names(part, pads.is_some(), footprints, symbols),
        check_pin_numbering(part),
        check_pin_pad_coverage(part, pads.as_deref()),
        check_pad_pin_coverage(part, pads.as_deref()),
        check_footprint_side(part, pads.as_deref()),
        check_symbol_pin_coverage(part, symbols),
        check_declared_dimensions(part),
        check_package_dimensions(part, pads.as_deref()),
        check_pin_classification(part),
        check_3d_model(
            part,
            part.kicad_footprint
                .as_deref()
                .and_then(|lib_id| footprints.model(lib_id)),
        ),
        check_provenance(part),
    ];

    // A name the library does not have leaves the checks that read it
    // unknown; say why, rather than "install KiCad".
    let mut checks = checks;
    let absent: Vec<String> = checks[0]
        .findings
        .iter()
        .filter(|f| matches!(f.code.as_str(), "E-SYNTH-QUAL-018" | "E-SYNTH-QUAL-019"))
        .filter_map(|f| f.found.split('`').nth(1).map(str::to_string))
        .collect();
    for check in checks.iter_mut().skip(1) {
        if check.status != CheckStatus::Unknown {
            continue;
        }
        if let Some(id) = absent.iter().find(|id| {
            check
                .unknown_reason
                .as_deref()
                .is_some_and(|r| r.contains(id.as_str()))
        }) {
            check.unknown_reason = Some(format!(
                "`{id}` is not in the installed KiCad library (see kicad_names)"
            ));
        }
    }

    let status = if checks.iter().any(|c| c.status == CheckStatus::Fail) {
        CheckStatus::Fail
    } else if checks.iter().any(|c| c.status == CheckStatus::Unknown) {
        CheckStatus::Unknown
    } else {
        CheckStatus::Pass
    };

    PartQualification {
        part_id: part.id.0.clone(),
        kind: part.kind.clone(),
        mpn: part.mpn.clone(),
        kicad_symbol: part.kicad_symbol.clone(),
        kicad_footprint: part.kicad_footprint.clone(),
        datasheet_url: part
            .provenance
            .as_ref()
            .and_then(|p| p.datasheet_url.clone()),
        reviewed_by: part.provenance.as_ref().and_then(|p| p.reviewed_by.clone()),
        reviewed_at: part.provenance.as_ref().and_then(|p| p.reviewed_at.clone()),
        status,
        checks,
    }
}

/// Whether the symbol and footprint the part names exist in the installed
/// KiCad libraries.
///
/// Without this a name that resolves to nothing turns every check against the
/// libraries into `unknown`, which reads as "KiCad is not installed" when the
/// truth is that the part refers to something KiCad does not ship.
fn check_kicad_names(
    part: &Part,
    footprint_read: bool,
    footprints: &dyn FootprintFacts,
    symbols: &dyn SymbolFacts,
) -> Check {
    const NAME: &str = "kicad_names";
    // A name the same source has just read exists, whether or not that source
    // can also search its library.
    let found = |read: bool| read.then_some(NameLookup::Found);
    let named = [
        (
            part.kicad_footprint.as_deref(),
            "footprint",
            part.kicad_footprint
                .as_deref()
                .and_then(|id| footprints.footprint_lookup(id))
                .or_else(|| found(footprint_read)),
        ),
        (
            part.kicad_symbol.as_deref(),
            "symbol",
            part.kicad_symbol.as_deref().and_then(|id| {
                symbols
                    .symbol_lookup(id)
                    .or_else(|| found(symbols.pin_numbers(id).is_some()))
            }),
        ),
    ];
    if named.iter().all(|(id, ..)| id.is_none()) {
        return Check::not_applicable(NAME, "part names no KiCad symbol or footprint");
    }
    let mut findings = Vec::new();
    let mut unknown = Vec::new();
    for (lib_id, what, lookup) in named {
        let Some(lib_id) = lib_id else { continue };
        match lookup {
            Some(NameLookup::Found) => {}
            Some(NameLookup::Absent { nearest }) => {
                let library = lib_id.split_once(':').map_or(lib_id, |(lib, _)| lib);
                let message = format!("the KiCad {what} the part names does not exist");
                let expected = format!("a {what} that KiCad's `{library}` library has");
                let found = if nearest.is_empty() {
                    format!("`{lib_id}` is not there, and nothing there is close to it")
                } else {
                    format!(
                        "`{lib_id}` is not there; the closest it has: {}",
                        nearest
                            .iter()
                            .map(|n| format!("`{n}`"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                };
                findings.push(if what == "footprint" {
                    Finding::blocking("E-SYNTH-QUAL-018", message, expected, found)
                } else {
                    Finding::blocking("E-SYNTH-QUAL-019", message, expected, found)
                });
            }
            None => unknown.push(format!(
                "could not look `{lib_id}` up; install KiCad's {what} library or set {}",
                if what == "footprint" {
                    "KICAD_FOOTPRINT_DIR"
                } else {
                    "KICAD_SYMBOL_DIR"
                }
            )),
        }
    }
    if !findings.is_empty() {
        return Check::from_findings(NAME, findings);
    }
    if !unknown.is_empty() {
        return Check::unknown(NAME, unknown.join("; "));
    }
    Check::pass(NAME)
}

/// What LCSC lists under a part number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LcscRecord {
    pub code: String,
    /// The manufacturer's part number LCSC sells under the code.
    pub mpn: String,
    pub maker: String,
    /// LCSC's package text, such as `TSSOP-16` or `SOIC-8-208mil`.
    pub package: String,
    pub title: String,
}

/// What LCSC answered for a part number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LcscLookup {
    Found(LcscRecord),
    /// LCSC has no part under the number: made up, or no longer listed.
    NoSuchPart,
}

/// Whether the part's LCSC number orders the part: the one its `mpn` names,
/// in the package its footprint draws. `Err` carries why LCSC could not be
/// asked, which leaves the check unknown.
///
/// A made-up LCSC number is as easy to write as a made-up footprint name, and
/// worse: the board is assembled with whatever the number buys. In the shipped
/// registry it bought a tantalum capacitor for an LDO and an op-amp for an
/// ESP32 module.
#[must_use]
pub fn check_lcsc_record(part: &Part, lookup: Result<LcscLookup, String>) -> Check {
    const NAME: &str = "lcsc_record";
    let Some(code) = part
        .lcsc_pn
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
    else {
        return Check::not_applicable(NAME, "part names no LCSC number");
    };
    let record = match lookup {
        Err(why) => {
            return Check::unknown(NAME, format!("LCSC could not be asked about {code}: {why}"));
        }
        Ok(LcscLookup::NoSuchPart) => {
            return Check::from_findings(
                NAME,
                vec![Finding::blocking(
                    "E-SYNTH-QUAL-020",
                    "the LCSC number orders no part",
                    format!(
                        "the LCSC number of {}",
                        part.mpn
                            .as_deref()
                            .map_or_else(|| format!("`{}`", part.id.0), |m| format!("`{m}`"))
                    ),
                    format!("LCSC has no part {code}: it is made up, or no longer listed"),
                )],
            );
        }
        Ok(LcscLookup::Found(record)) => record,
    };
    let sold = format!(
        "{code} is `{}` by {}, {} ({})",
        record.mpn, record.maker, record.title, record.package
    );
    let mut findings = Vec::new();
    match part.mpn.as_deref() {
        None => findings.push(Finding::review(
            "E-SYNTH-QUAL-023",
            "the part names no MPN to compare with what LCSC sells",
            "an `mpn` for the part the LCSC number orders",
            sold.clone(),
        )),
        Some(mpn) => match same_part_number(mpn, &record.mpn) {
            PartNumbers::Same => {}
            PartNumbers::Variant => findings.push(Finding::review(
                "E-SYNTH-QUAL-023",
                "LCSC sells a variant of the part, or another maker's",
                format!("`{mpn}`, or a part that is the same in every way the board needs"),
                sold.clone(),
            )),
            PartNumbers::Different => findings.push(Finding::blocking(
                "E-SYNTH-QUAL-021",
                "the LCSC number orders another part",
                format!("the LCSC number of `{mpn}`"),
                sold.clone(),
            )),
        },
    }
    if let Some(footprint) = part.kicad_footprint.as_deref() {
        let drawn = footprint
            .split_once(':')
            .map_or(footprint, |(_, name)| name);
        if let Some(how) = crate::package::package_disagreement(&record.package, drawn) {
            findings.push(Finding::blocking(
                "E-SYNTH-QUAL-022",
                "LCSC sells the part in another package than the footprint draws",
                format!("{code} in the package of `{footprint}`"),
                format!("{sold}: {how}"),
            ));
        }
    }
    if findings.is_empty() {
        return Check::pass(NAME);
    }
    Check::from_findings(NAME, findings)
}

#[derive(Debug, PartialEq, Eq)]
enum PartNumbers {
    Same,
    /// The same part in another grade, temperature range or reel, or another
    /// maker's version of it: worth a look, not a refusal.
    Variant,
    Different,
}

/// Whether two manufacturer part numbers name the same part. Case and
/// punctuation do not count, and a suffix does not either (`BZT52C3V3-7-F`
/// is `BZT52C3V3` on a reel). A long shared stem is a variant, unless what
/// follows it is a value in both: `AMS1117-1.8` and `AMS1117-ADJ` share a
/// stem, and one regulates to 1.8 V while the other, in its place, gives
/// 1.25 V. Anything else is another part.
fn same_part_number(a: &str, b: &str) -> PartNumbers {
    let squash = |text: &str| -> Vec<char> {
        text.chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect()
    };
    let (a, b) = (squash(a), squash(b));
    if a.is_empty() || b.is_empty() {
        return PartNumbers::Different;
    }
    if a.starts_with(&b) || b.starts_with(&a) {
        return PartNumbers::Same;
    }
    let shared = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let shorter = a.len().min(b.len());
    let value = |tail: &[char]| {
        tail.first().is_some_and(char::is_ascii_digit) || tail.starts_with(&['a', 'd', 'j'])
    };
    let (rest_a, rest_b) = (&a[shared..], &b[shared..]);
    let another_value = value(rest_a)
        && value(rest_b)
        && (rest_a.first().is_some_and(char::is_ascii_digit)
            || rest_b.first().is_some_and(char::is_ascii_digit));
    if shared >= 5 && shared * 5 >= shorter * 3 && !another_value {
        PartNumbers::Variant
    } else {
        PartNumbers::Different
    }
}

impl PartQualification {
    /// The qualification with one more check, and its status judged again.
    #[must_use]
    pub fn with_check(mut self, check: Check) -> Self {
        self.checks.push(check);
        self.status = if self.checks.iter().any(|c| c.status == CheckStatus::Fail) {
            CheckStatus::Fail
        } else if self.checks.iter().any(|c| c.status == CheckStatus::Unknown) {
            CheckStatus::Unknown
        } else {
            CheckStatus::Pass
        };
        self
    }
}

/// Whether the part's footprint has a 3D model a render can load.
///
/// Review-level only: a model is not needed to fabricate a board, so a gap
/// never fails the part. A source that cannot look at models says so rather
/// than passing.
fn check_3d_model(part: &Part, model: Option<ModelFacts>) -> Check {
    const NAME: &str = "three_d_model";
    const CODE: &str = "E-SYNTH-QUAL-016";
    const EXPECTED: &str = "a KiCad footprint whose 3D model file is installed";
    let gap = |message: &str, found: String| {
        Check::from_findings(NAME, vec![Finding::review(CODE, message, EXPECTED, found)])
    };
    let Some(lib_id) = part.kicad_footprint.as_deref() else {
        return gap(
            "part has no KiCad footprint, so no 3D model",
            "no kicad_footprint".to_string(),
        );
    };
    match model {
        None => Check::not_applicable(NAME, "3D models were not checked"),
        Some(ModelFacts::Found) => Check::pass(NAME),
        Some(ModelFacts::FileMissing(file)) => gap(
            "footprint names a 3D model file that is not installed",
            format!("`{lib_id}` names `{file}`"),
        ),
        Some(ModelFacts::NoneDeclared) => gap(
            "footprint declares no 3D model",
            format!("`{lib_id}` has no model"),
        ),
        Some(ModelFacts::NoFootprint) => gap(
            "KiCad footprint is not installed, so its 3D model is unknown",
            format!("`{lib_id}` not found"),
        ),
    }
}

fn check_pin_numbering(part: &Part) -> Check {
    const NAME: &str = "pin_numbering";
    let mut findings = Vec::new();

    let mut by_number: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut by_name: BTreeMap<&str, usize> = BTreeMap::new();
    let mut blank = Vec::new();

    for pin in &part.pins {
        let number = pin.number.0.trim();
        if number.is_empty() {
            blank.push(pin.name.as_str());
        } else {
            by_number.entry(number).or_default().push(pin.name.as_str());
        }
        *by_name.entry(pin.name.as_str()).or_default() += 1;
    }

    for (number, names) in &by_number {
        if names.len() > 1 {
            findings.push(Finding::blocking(
                "E-SYNTH-QUAL-003",
                "two pins share one pad number",
                format!("each pin of `{}` to claim a distinct pad", part.id.0),
                format!("pad {number} claimed by {}", names.join(", ")),
            ));
        }
    }

    for (name, count) in &by_name {
        if *count > 1 {
            findings.push(Finding::blocking(
                "E-SYNTH-QUAL-004",
                "two pins share one logical name",
                format!("each pin name of `{}` to be unique", part.id.0),
                format!("`{name}` declared {count} times"),
            ));
        }
    }

    if !blank.is_empty() {
        findings.push(Finding::blocking(
            "E-SYNTH-QUAL-013",
            "pin has no pad number",
            "every pin to carry the pad number printed in the datasheet",
            format!("blank number on: {}", blank.join(", ")),
        ));
    }

    Check::from_findings(NAME, findings)
}

fn check_pin_pad_coverage(part: &Part, pads: Option<&[PadFacts]>) -> Check {
    const NAME: &str = "pin_pad_coverage";
    let Some(lib_id) = part.kicad_footprint.as_deref() else {
        return Check::not_applicable(NAME, "part declares no kicad_footprint");
    };
    let Some(pads) = pads else {
        return Check::unknown(
            NAME,
            format!(
                "footprint `{lib_id}` could not be read; install KiCad or set KICAD_FOOTPRINT_DIR"
            ),
        );
    };

    let signal_pads: BTreeSet<&str> = pads
        .iter()
        .filter(|p| p.is_signal_pad())
        .map(|p| p.number.trim())
        .collect();
    let inert_pads: BTreeSet<&str> = pads
        .iter()
        .filter(|p| !p.is_signal_pad())
        .map(|p| p.number.trim())
        .collect();

    let declared: Vec<&str> = part
        .pins
        .iter()
        .map(|p| p.number.0.trim())
        .filter(|n| !n.is_empty())
        .collect();

    // A pin wired to a mechanical hole is a pin-map error, not a missing pad,
    // and saying so is the difference between a fixable report and a puzzle.
    let on_inert: Vec<&str> = declared
        .iter()
        .copied()
        .filter(|n| !signal_pads.contains(n) && inert_pads.contains(n))
        .collect();
    let missing: Vec<&str> = declared
        .iter()
        .copied()
        .filter(|n| !signal_pads.contains(n) && !inert_pads.contains(n))
        .collect();

    let mut findings = Vec::new();
    if !missing.is_empty() {
        findings.push(Finding::blocking(
            "E-SYNTH-QUAL-001",
            "declared pin number does not exist as a pad",
            format!("every pin of `{}` to be a pad of `{lib_id}`", part.id.0),
            format!(
                "{} of {} pin(s) unmatched: {}",
                missing.len(),
                part.pins.len(),
                sample(&missing)
            ),
        ));
    }
    if !on_inert.is_empty() {
        findings.push(Finding::blocking(
            "E-SYNTH-QUAL-001",
            "declared pin is mapped to a pad with no copper",
            format!(
                "every pin of `{}` to land on a copper pad of `{lib_id}`",
                part.id.0
            ),
            format!(
                "{} pin(s) map to a non-plated or copperless pad: {} — a net routed there \
                 connects to nothing",
                on_inert.len(),
                sample(&on_inert)
            ),
        ));
    }
    Check::from_findings(NAME, findings)
}

fn check_pad_pin_coverage(part: &Part, pads: Option<&[PadFacts]>) -> Check {
    const NAME: &str = "pad_pin_coverage";
    let Some(lib_id) = part.kicad_footprint.as_deref() else {
        return Check::not_applicable(NAME, "part declares no kicad_footprint");
    };
    let Some(pads) = pads else {
        return Check::unknown(NAME, format!("footprint `{lib_id}` could not be read"));
    };

    let declared: BTreeSet<&str> = part.pins.iter().map(|p| p.number.0.trim()).collect();
    let orphans: Vec<&str> = pads
        .iter()
        .filter(|p| p.is_signal_pad())
        .map(|p| p.number.trim())
        .filter(|n| !declared.contains(n))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    if orphans.is_empty() {
        return Check::pass(NAME);
    }
    Check::from_findings(
        NAME,
        vec![Finding::blocking(
            "E-SYNTH-QUAL-002",
            "footprint has copper pads no pin declares",
            format!(
                "every copper pad of `{lib_id}` to be declared by `{}`",
                part.id.0
            ),
            format!(
                "{} undeclared pad(s): {} — an exposed or thermal pad left out of the pin map is a short waiting to happen",
                orphans.len(),
                sample(&orphans)
            ),
        )],
    )
}

fn check_footprint_side(part: &Part, pads: Option<&[PadFacts]>) -> Check {
    const NAME: &str = "footprint_side";
    let Some(lib_id) = part.kicad_footprint.as_deref() else {
        return Check::not_applicable(NAME, "part declares no kicad_footprint");
    };
    let Some(pads) = pads else {
        return Check::unknown(NAME, format!("footprint `{lib_id}` could not be read"));
    };

    let copper: Vec<&PadFacts> = pads.iter().filter(|p| p.side.has_copper()).collect();
    if copper.is_empty() {
        return Check::pass(NAME);
    }

    // Any pad without front copper is unsolderable on a top-side part. Asking
    // only whether *some* pad reaches F.Cu passed the realistic case — a
    // partial mirror from a bad edit or merge, where a subset of pads moved.
    let back_only: Vec<&str> = copper
        .iter()
        .filter(|p| !p.side.includes_front())
        .map(|p| p.number.trim())
        .collect();
    if back_only.is_empty() {
        return Check::pass(NAME);
    }

    let all = back_only.len() == copper.len();
    Check::from_findings(
        NAME,
        vec![Finding::blocking(
            "E-SYNTH-QUAL-012",
            if all {
                "every copper pad sits on the back layer"
            } else {
                "some copper pads sit only on the back layer"
            },
            format!("`{lib_id}` to present every pad on F.Cu for a top-side placement"),
            format!(
                "{} of {} copper pad(s) are B.Cu only, which is how a {} footprint reads: {}",
                back_only.len(),
                copper.len(),
                if all {
                    "mirrored"
                } else {
                    "partially mirrored"
                },
                sample(&back_only)
            ),
        )],
    )
}

/// Compare pin names through [`crate::kicad_pin_check::normalize_pin_name`]
/// and [`crate::kicad_pin_check::pin_names_match`], which document the
/// normalization and the synonym table they apply.
/// The declared pin names the symbol contradicts, as `(swapped,
/// unverifiable)` sample strings: a name the symbol prints on a *different*
/// pad is swapped, and a name that appears on no pad of the symbol — under
/// no spelling the synonym table knows — cannot be verified at all.
///
/// The comparison base is the symbol's own names. A symbol that prints no
/// names (every pin is KiCad's unnamed marker) exposes nothing to disagree
/// with, so both lists come back empty and the name check stays silent.
/// A declared number the symbol does not have is skipped here: the
/// unmatched-number finding already reports it, and names cannot add to
/// that.
fn name_disagreements(
    part: &Part,
    lib_id: &str,
    symbol_pins: &std::collections::BTreeSet<String>,
    symbols: &dyn SymbolFacts,
) -> (Vec<String>, Vec<String>) {
    let mut swapped = Vec::new();
    let mut unverifiable = Vec::new();
    let Some(names_by_number) = symbols.pin_names(lib_id) else {
        return (swapped, unverifiable);
    };
    if !names_by_number
        .values()
        .flatten()
        .any(|n| !crate::kicad_pin_check::normalize_pin_name(n).is_empty())
    {
        return (swapped, unverifiable);
    }
    for pin in part.pins.iter().filter(|p| !p.footprint_only) {
        let number = pin.number.0.trim();
        if number.is_empty() || !symbol_pins.contains(number) {
            continue;
        }
        if crate::kicad_pin_check::normalize_pin_name(&pin.name).is_empty() {
            continue;
        }
        let names_match = |n: &String| crate::kicad_pin_check::pin_names_match(&pin.name, n);
        let here = names_by_number
            .get(number)
            .is_some_and(|names| names.iter().any(names_match));
        if here {
            continue;
        }
        // A pad the symbol itself calls reserved/no-connect carries no signal
        // name to contradict. The MPU-6050 symbol prints `RESV` on pin 22
        // while the datasheet calls it CLKOUT; that is a library annotation,
        // not evidence that the registry pin is on the wrong pad.
        let placeholder = names_by_number.get(number).is_some_and(|names| {
            names.iter().all(|name| {
                matches!(
                    crate::kicad_pin_check::normalize_pin_name(name).as_str(),
                    "resv" | "nc" | "noconnect" | "reserved" | "dnu" | "na"
                )
            })
        });
        if placeholder {
            continue;
        }
        if let Some((other, _)) = names_by_number
            .iter()
            .find(|(other, names)| *other != number && names.iter().any(names_match))
        {
            swapped.push(format!("`{}` on pad {other} not {number}", pin.name));
            continue;
        }
        // The name appears on no pad of the symbol — not here, not
        // elsewhere, under any spelling the synonym table knows. Nothing
        // the symbol says can verify it, so it is reported rather than
        // silently skipped: the check cannot be defeated by an unusual
        // pin name.
        unverifiable.push(format!("`{}` on pad {number}", pin.name));
    }
    (swapped, unverifiable)
}

fn check_symbol_pin_coverage(part: &Part, symbols: &dyn SymbolFacts) -> Check {
    const NAME: &str = "symbol_pin_coverage";
    let Some(lib_id) = part.kicad_symbol.as_deref() else {
        return Check::not_applicable(
            NAME,
            "part declares no kicad_symbol; the exporter synthesizes the symbol, so there is no external pin map to disagree with",
        );
    };
    // A symbol that exists and has no pins (a fiducial, a mounting hole) is
    // read as none at all; the lookup tells the two apart.
    let symbol_pins = symbols
        .pin_numbers(lib_id)
        .or_else(|| (symbols.symbol_lookup(lib_id) == Some(NameLookup::Found)).then(BTreeSet::new));
    let Some(symbol_pins) = symbol_pins else {
        return Check::unknown(
            NAME,
            format!("symbol `{lib_id}` could not be read; install KiCad or set KICAD_SYMBOL_DIR"),
        );
    };

    // Footprint-only pads are excluded for the same reason the loader skips
    // them: there is no symbol pin for them to match, and demanding one would
    // make an exposed pad unqualifiable rather than merely undeclared.
    let mislabelled: Vec<&str> = part
        .pins
        .iter()
        .filter(|p| p.footprint_only)
        .map(|p| p.number.0.trim())
        .filter(|n| !n.is_empty() && symbol_pins.contains(*n))
        .collect();
    let missing: Vec<&str> = part
        .pins
        .iter()
        .filter(|p| !p.footprint_only)
        .map(|p| p.number.0.trim())
        .filter(|n| !n.is_empty() && !symbol_pins.contains(*n))
        .collect();

    // A pad-number check alone passes a pin map that puts the right numbers on
    // the wrong signals. When the symbol names its pins, a registry pin whose
    // name lives on a different symbol pad is a swapped pin, not a pass — and
    // one whose name appears on no pad at all is unverifiable, not a pass.
    let (swapped, unverifiable) = name_disagreements(part, lib_id, &symbol_pins, symbols);

    let mut findings = Vec::new();
    if !swapped.is_empty() {
        findings.push(Finding::blocking(
            "E-SYNTH-QUAL-005",
            "declared pin name sits on another KiCad symbol pad",
            format!("each pin of `{}` to keep its signal name", part.id.0),
            format!(
                "{} swapped: {}",
                swapped.len(),
                sample(&swapped.iter().map(String::as_str).collect::<Vec<_>>())
            ),
        ));
    }
    if !unverifiable.is_empty() {
        findings.push(Finding::review(
            "E-SYNTH-QUAL-017",
            "declared pin name exists on no KiCad symbol pad; cannot verify",
            format!(
                "every pin name of `{}` to appear on a pad of `{lib_id}` (spelled as the \
                 symbol prints it, or as one of the synonym groups in \
                 kicad_pin_check.rs)",
                part.id.0
            ),
            format!(
                "{} unverifiable: {}",
                unverifiable.len(),
                sample(&unverifiable.iter().map(String::as_str).collect::<Vec<_>>())
            ),
        ));
    }
    if !mislabelled.is_empty() {
        findings.push(Finding::blocking(
            "E-SYNTH-QUAL-005",
            "footprint_only pin exists on the KiCad symbol",
            format!(
                "footprint-only pins of `{}` to be absent from `{lib_id}`",
                part.id.0
            ),
            format!(
                "{} mislabelled: {}",
                mislabelled.len(),
                sample(&mislabelled)
            ),
        ));
    }
    if !missing.is_empty() {
        findings.push(Finding::blocking(
            "E-SYNTH-QUAL-005",
            "declared pin number does not exist on the KiCad symbol",
            format!("every pin of `{}` to exist on `{lib_id}`", part.id.0),
            format!("{} unmatched: {}", missing.len(), sample(&missing)),
        ));
    }
    if findings.is_empty() {
        return Check::pass(NAME);
    }
    Check::from_findings(NAME, findings)
}

/// Dimension values judged on their own, with no footprint involved.
///
/// Kept separate from the pad cross-check because it needs no pads. Folding
/// the two together made a part with an implausible courtyard *qualify* while
/// the same part with a sane one stayed unproven: the pads-unavailable branch
/// had to choose one status for two unrelated questions, and a finding was
/// enough to make it a Pass.
fn check_declared_dimensions(part: &Part) -> Check {
    const NAME: &str = "declared_dimensions";
    let Some(declared) = part.footprint_dimensions.as_ref() else {
        return Check::not_applicable(NAME, "part declares no footprint_dimensions");
    };

    let mut findings = Vec::new();

    if declared.width_mm <= 0.0 || declared.height_mm <= 0.0 {
        findings.push(Finding::blocking(
            "E-SYNTH-QUAL-007",
            "declared package dimensions are not positive",
            "width_mm and height_mm to be positive millimetre values",
            format!(
                "width_mm = {}, height_mm = {}",
                declared.width_mm, declared.height_mm
            ),
        ));
    }

    if let Some(margin) = declared.courtyard_margin_mm
        && (margin < 0.0 || margin > MAX_COURTYARD_MARGIN_MM)
    {
        findings.push(Finding::review(
            "E-SYNTH-QUAL-014",
            "courtyard margin is outside the plausible range",
            format!("0 .. {MAX_COURTYARD_MARGIN_MM} mm"),
            format!("{margin} mm"),
        ));
    }

    Check::from_findings(NAME, findings)
}

fn check_package_dimensions(part: &Part, pads: Option<&[PadFacts]>) -> Check {
    const NAME: &str = "package_dimensions";
    let Some(declared) = part.footprint_dimensions.as_ref() else {
        return Check::not_applicable(NAME, "part declares no footprint_dimensions");
    };
    if part.kicad_footprint.is_none() {
        return Check::not_applicable(NAME, "part declares no kicad_footprint to cross-check");
    }
    let Some(pads) = pads else {
        return Check::unknown(
            NAME,
            "footprint pads unavailable, so declared dimensions cannot be cross-checked",
        );
    };

    let mut findings = Vec::new();

    if let Some((pad_w, pad_h)) = pad_extent(pads) {
        for (axis, declared_mm, actual_mm) in [
            ("width", declared.width_mm, pad_w),
            ("height", declared.height_mm, pad_h),
        ] {
            if actual_mm <= 0.0 || declared_mm <= 0.0 {
                continue;
            }
            let ratio = declared_mm / actual_mm;
            if (DIMENSION_RATIO_FLOOR..=DIMENSION_RATIO_CEILING).contains(&ratio) {
                continue;
            }
            findings.push(Finding::blocking(
                "E-SYNTH-QUAL-006",
                "declared package size disagrees with the footprint's pad extent",
                format!(
                    "declared {axis} within {DIMENSION_RATIO_FLOOR}x..{DIMENSION_RATIO_CEILING}x of the {actual_mm:.3} mm pad extent"
                ),
                format!(
                    "declared {declared_mm} mm ({ratio:.2}x){}",
                    unit_hint(ratio)
                ),
            ));
        }
    }

    Check::from_findings(NAME, findings)
}

fn check_pin_classification(part: &Part) -> Check {
    const NAME: &str = "pin_classification";
    let mut findings = Vec::new();

    let mut unclassified = Vec::new();
    let mut required_dnc = Vec::new();

    for pin in &part.pins {
        match pin.electrical_type {
            crate::capability::ElectricalType::Unclassified => unclassified.push(pin.name.as_str()),
            crate::capability::ElectricalType::DoNotConnect if pin.required => {
                required_dnc.push(pin.name.as_str());
            }
            _ => {}
        }
    }

    if !required_dnc.is_empty() {
        findings.push(Finding::blocking(
            "E-SYNTH-QUAL-011",
            "no-connect pin is marked required",
            "a do_not_connect pin to stay floating, never required",
            format!("required no-connect pin(s): {}", required_dnc.join(", ")),
        ));
    }

    if !unclassified.is_empty() {
        findings.push(Finding::review(
            "E-SYNTH-QUAL-010",
            "pin electrical type is unclassified",
            "every pin to declare an electrical_type",
            format!(
                "{} unclassified pin(s): {}",
                unclassified.len(),
                sample(&unclassified)
            ),
        ));
    }

    Check::from_findings(NAME, findings)
}

fn check_provenance(part: &Part) -> Check {
    const NAME: &str = "provenance";
    let mut findings = Vec::new();

    let Some(provenance) = part.provenance.as_ref() else {
        return Check::from_findings(
            NAME,
            vec![Finding::blocking(
                "E-SYNTH-QUAL-008",
                "part carries no provenance",
                "a [provenance] table naming the reviewer and datasheet",
                "no provenance recorded".to_string(),
            )],
        );
    };

    let reviewer = provenance
        .reviewed_by
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty());

    if reviewer.is_none() {
        findings.push(Finding::blocking(
            "E-SYNTH-QUAL-008",
            "part has no reviewer",
            "[provenance].reviewed_by to name whoever checked this part against its datasheet",
            "reviewed_by is empty".to_string(),
        ));
    }

    match provenance
        .datasheet_url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        None => findings.push(Finding::review(
            "E-SYNTH-QUAL-009",
            "part has no datasheet URL",
            "[provenance].datasheet_url so a reviewer can re-derive the pin map",
            "datasheet_url is empty".to_string(),
        )),
        Some(url) if !(url.starts_with("http://") || url.starts_with("https://")) => {
            findings.push(Finding::review(
                "E-SYNTH-QUAL-009",
                "datasheet URL is not resolvable",
                "an http(s) URL",
                format!("`{url}`"),
            ));
        }
        Some(_) => {}
    }

    let review_date = provenance
        .reviewed_at
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty());

    if reviewer.is_some() {
        match review_date {
            None => findings.push(Finding::blocking(
                "E-SYNTH-QUAL-015",
                "review metadata is incomplete",
                "[provenance].reviewed_at to date the review that reviewed_by claims",
                "reviewed_by is set but reviewed_at is empty".to_string(),
            )),
            Some(date) if !is_iso_8601_date(date) => findings.push(Finding::blocking(
                "E-SYNTH-QUAL-015",
                "review date is not a usable ISO-8601 date",
                "an ISO-8601 date such as 2026-10-02",
                format!("`{date}`"),
            )),
            Some(_) => {}
        }
    }

    Check::from_findings(NAME, findings)
}

fn pad_extent(pads: &[PadFacts]) -> Option<(f64, f64)> {
    let mut min_x = f64::MAX;
    let mut max_x = f64::MIN;
    let mut min_y = f64::MAX;
    let mut max_y = f64::MIN;
    let mut seen = false;

    for pad in pads.iter().filter(|p| p.side.has_copper()) {
        seen = true;
        let (cx, cy) = pad.center_mm;
        let (w, h) = pad.size_mm;
        min_x = min_x.min(cx - w / 2.0);
        max_x = max_x.max(cx + w / 2.0);
        min_y = min_y.min(cy - h / 2.0);
        max_y = max_y.max(cy + h / 2.0);
    }

    seen.then_some((max_x - min_x, max_y - min_y))
}

fn unit_hint(ratio: f64) -> &'static str {
    let near = |target: f64| (ratio / target - 1.0).abs() < 0.25;
    if near(MILS_PER_MM) {
        " — about 39.4x, which is a millimetre measurement recorded as mils"
    } else if near(1.0 / MILS_PER_MM) {
        " — about 1/39.4x, which is a mil measurement recorded as millimetres"
    } else if near(MM_PER_INCH) {
        " — about 25.4x, which is an inch measurement recorded as millimetres"
    } else if near(1.0 / MM_PER_INCH) {
        " — about 1/25.4x, which is a millimetre measurement recorded as inches"
    } else if near(10.0) || near(0.1) {
        " — about a factor of ten, which is a misplaced decimal point"
    } else {
        ""
    }
}

fn is_iso_8601_date(value: &str) -> bool {
    let date = value.split(['T', ' ']).next().unwrap_or(value);
    let mut parts = date.split('-');
    let (Some(year), Some(month), Some(day), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let digits = |s: &str, len: usize| s.len() == len && s.chars().all(|c| c.is_ascii_digit());
    if !(digits(year, 4) && digits(month, 2) && digits(day, 2)) {
        return false;
    }
    let month: u32 = month.parse().unwrap_or(0);
    let day: u32 = day.parse().unwrap_or(0);
    (1..=12).contains(&month) && (1..=31).contains(&day)
}

fn sample(items: &[&str]) -> String {
    const LIMIT: usize = 6;
    let shown = items
        .iter()
        .take(LIMIT)
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    let rest = items.len().saturating_sub(LIMIT);
    if rest == 0 {
        shown
    } else {
        format!("{shown}, +{rest} more")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::ElectricalType;
    use crate::part::{Pin, PinNumber, Provenance};

    struct Pads(Vec<PadFacts>);

    impl FootprintFacts for Pads {
        fn pads(&self, _lib_id: &str) -> Option<Vec<PadFacts>> {
            Some(self.0.clone())
        }
    }

    struct Symbol(BTreeSet<String>);

    impl SymbolFacts for Symbol {
        fn pin_numbers(&self, _lib_id: &str) -> Option<BTreeSet<String>> {
            Some(self.0.clone())
        }
    }

    fn pad(number: &str, cx: f64, cy: f64) -> PadFacts {
        PadFacts {
            number: number.to_string(),
            center_mm: (cx, cy),
            size_mm: (0.5, 0.5),
            side: PadSide::Front,
            is_npth: false,
        }
    }

    fn pin(name: &str, number: &str) -> Pin {
        Pin {
            name: name.to_string(),
            number: PinNumber(number.to_string()),
            electrical_type: ElectricalType::Bidirectional,
            capabilities: Vec::new(),
            required: false,
            footprint_only: false,
            internal_pull: None,
            joins: None,
            unit: None,
            voltage_max_v: None,
            voltage_min_v: None,
            voltage_nominal_v: None,
            drive: None,
            gate: None,
            pwm: None,
        }
    }

    fn reviewed() -> Provenance {
        Provenance {
            reviewed_by: Some("a reviewer".into()),
            reviewed_at: Some("2026-10-02".into()),
            datasheet_url: Some("https://example.invalid/ds.pdf".into()),
            ..Provenance::default()
        }
    }

    fn part_with(pins: Vec<Pin>) -> Part {
        Part {
            id: crate::part::PartId("subject".into()),
            kind: "mcu".into(),
            description: None,
            version: 0,
            lifecycle: crate::part::Lifecycle::Active,
            signed_by: Vec::new(),
            substitutes: Vec::new(),
            mpn: Some("SUBJECT-1".into()),
            lcsc_pn: None,
            provenance: Some(reviewed()),
            pins,
            required_decoupling: Vec::new(),
            kicad_symbol: Some("Lib:SUBJECT".into()),
            kicad_footprint: Some("Lib:SUBJECT".into()),
            footprint_dimensions: Some(crate::part::FootprintDimensions {
                width_mm: PAD_EXTENT_MM.0,
                height_mm: PAD_EXTENT_MM.1,
                center_offset_x_mm: None,
                center_offset_y_mm: None,
                courtyard_margin_mm: Some(0.25),
                mating_face: None,
                mating_plane_offset_mm: None,
                mating_overhang_mm: None,
                mating_seat_mm: None,
                edge_mount: false,
                antenna_face: None,
                antenna_plane_offset_mm: None,
                label_side: None,
                label_hidden: None,
                mount: None,
            }),
            operating_conditions: None,
            spice: None,
        }
    }

    const PAD_EXTENT_MM: (f64, f64) = (1.5, 0.5);

    fn two_pads() -> Pads {
        Pads(vec![pad("1", -0.5, 0.0), pad("2", 0.5, 0.0)])
    }

    fn two_pin_symbol() -> Symbol {
        Symbol(["1".to_string(), "2".to_string()].into_iter().collect())
    }

    /// A symbol whose pads carry the same numbers but the signals swapped.
    struct NamedSymbol(BTreeMap<String, BTreeSet<String>>);

    impl SymbolFacts for NamedSymbol {
        fn pin_numbers(&self, _lib_id: &str) -> Option<BTreeSet<String>> {
            Some(self.0.keys().cloned().collect())
        }

        fn pin_names(&self, _lib_id: &str) -> Option<BTreeMap<String, BTreeSet<String>>> {
            Some(self.0.clone())
        }
    }

    #[test]
    fn a_pin_name_on_another_symbol_pad_is_a_swapped_map() {
        let part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        let symbol = NamedSymbol(BTreeMap::from([
            ("1".to_string(), ["b".to_string()].into_iter().collect()),
            ("2".to_string(), ["a".to_string()].into_iter().collect()),
        ]));
        let q = qualify_part(&part, &two_pads(), &symbol);
        assert!(
            findings(&q).contains(&"E-SYNTH-QUAL-005"),
            "a swapped pin name must block: {:#?}",
            q.checks
        );
    }

    #[test]
    fn a_declared_name_matching_no_symbol_pad_is_reported_not_skipped() {
        // The 24LC256 shape taken one step further: the symbol carries no
        // pad the declared name could have been swapped with, so the old
        // swapped-only check passed silently. It must not.
        let part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        let symbol = NamedSymbol(BTreeMap::from([
            ("1".to_string(), ["c".to_string()].into_iter().collect()),
            ("2".to_string(), ["d".to_string()].into_iter().collect()),
        ]));
        let q = qualify_part(&part, &two_pads(), &symbol);
        assert!(
            findings(&q).contains(&"E-SYNTH-QUAL-017"),
            "a name on no symbol pad cannot be verified: {:#?}",
            q.checks
        );
        assert_eq!(
            q.status,
            CheckStatus::Pass,
            "an unverifiable name is a review finding, not a wrong-pad failure: {:#?}",
            q.checks
        );
        let f = q
            .findings()
            .find(|f| f.code == "E-SYNTH-QUAL-017")
            .expect("an unverifiable-name finding");
        assert!(f.found.contains("`a` on pad 1"), "{f:?}");
        assert!(f.found.contains("`b` on pad 2"), "{f:?}");
    }

    #[test]
    fn a_symbol_reserved_pad_does_not_disprove_a_declared_name() {
        let part = part_with(vec![pin("clkout", "22")]);
        let symbol = NamedSymbol(BTreeMap::from([(
            "22".to_string(),
            ["RESV".to_string()].into_iter().collect(),
        )]));
        let q = qualify_part(&part, &two_pads(), &symbol);
        assert!(
            !findings(&q).contains(&"E-SYNTH-QUAL-017"),
            "a reserved symbol pad cannot disprove the declared signal: {:#?}",
            q.checks
        );
    }

    #[test]
    fn a_name_matching_through_a_synonym_is_not_blocked() {
        // `vdd`/`VCC` and `gnd`/`VSS` are the same pads spelled the way
        // datasheets and KiCad libraries each spell them.
        let part = part_with(vec![pin("vdd", "1"), pin("gnd", "2")]);
        let symbol = NamedSymbol(BTreeMap::from([
            ("1".to_string(), ["VCC".to_string()].into_iter().collect()),
            ("2".to_string(), ["VSS".to_string()].into_iter().collect()),
        ]));
        let q = qualify_part(&part, &two_pads(), &symbol);
        assert!(
            findings(&q).is_empty(),
            "synonym spellings are the same pad: {:#?}",
            q.checks
        );
        assert_eq!(q.status, CheckStatus::Pass);
    }

    #[test]
    fn a_symbol_that_prints_no_names_skips_the_name_check() {
        // Conn_01x02-style symbols whose pins carry KiCad's unnamed
        // marker expose no names to disagree with; the number checks are
        // the only ones that can speak, as before.
        let part = part_with(vec![pin("p1", "1"), pin("p2", "2")]);
        let symbol = NamedSymbol(BTreeMap::from([
            ("1".to_string(), ["~".to_string()].into_iter().collect()),
            ("2".to_string(), ["~".to_string()].into_iter().collect()),
        ]));
        let q = qualify_part(&part, &two_pads(), &symbol);
        assert!(
            findings(&q).is_empty(),
            "no names, no name findings: {:#?}",
            q.checks
        );
        assert_eq!(q.status, CheckStatus::Pass);
    }

    fn findings(q: &PartQualification) -> Vec<&str> {
        q.findings().map(|f| f.code.as_str()).collect()
    }

    /// Footprint facts with a fixed answer about the 3D model.
    struct Model(Option<ModelFacts>);

    impl FootprintFacts for Model {
        fn pads(&self, _lib_id: &str) -> Option<Vec<PadFacts>> {
            Some(two_pads().0)
        }

        fn model(&self, _lib_id: &str) -> Option<ModelFacts> {
            self.0.clone()
        }
    }

    fn qualify_with_model(model: Option<ModelFacts>) -> PartQualification {
        let part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        qualify_part(&part, &Model(model), &two_pin_symbol())
    }

    fn model_check(q: &PartQualification) -> &Check {
        q.checks
            .iter()
            .find(|c| c.name == "three_d_model")
            .expect("a three_d_model check")
    }

    #[test]
    fn a_footprint_with_its_model_installed_passes_the_model_check() {
        let q = qualify_with_model(Some(ModelFacts::Found));
        assert_eq!(model_check(&q).status, CheckStatus::Pass);
        assert!(!findings(&q).contains(&"E-SYNTH-QUAL-016"));
    }

    #[test]
    fn a_missing_model_file_is_a_review_finding_that_names_it() {
        let q = qualify_with_model(Some(ModelFacts::FileMissing("Conn.step".into())));
        let f = q
            .findings()
            .find(|f| f.code == "E-SYNTH-QUAL-016")
            .expect("a model finding");
        assert_eq!(f.level, FindingLevel::Review);
        assert!(f.found.contains("Conn.step"), "{f:?}");
        assert_eq!(
            q.status,
            CheckStatus::Pass,
            "a model gap must not fail the part"
        );
    }

    #[test]
    fn a_footprint_with_no_model_is_a_review_finding() {
        for facts in [ModelFacts::NoneDeclared, ModelFacts::NoFootprint] {
            let q = qualify_with_model(Some(facts.clone()));
            assert!(findings(&q).contains(&"E-SYNTH-QUAL-016"), "{facts:?}");
            assert_eq!(q.status, CheckStatus::Pass);
        }
    }

    #[test]
    fn a_part_with_no_kicad_footprint_has_no_model() {
        let mut part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        part.kicad_footprint = None;
        let q = qualify_part(&part, &Model(Some(ModelFacts::Found)), &two_pin_symbol());
        assert!(
            findings(&q).contains(&"E-SYNTH-QUAL-016"),
            "{:#?}",
            q.checks
        );
    }

    #[test]
    fn a_source_that_cannot_see_models_says_so_instead_of_passing() {
        let q = qualify_with_model(None);
        assert_eq!(model_check(&q).status, CheckStatus::NotApplicable);
        assert!(!findings(&q).contains(&"E-SYNTH-QUAL-016"));
    }

    #[test]
    fn a_coherent_part_qualifies() {
        let part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        let q = qualify_part(&part, &two_pads(), &two_pin_symbol());
        assert_eq!(q.status, CheckStatus::Pass, "{:#?}", q.checks);
        assert!(q.is_fabrication_safe());
    }

    #[test]
    fn a_missing_pad_blocks() {
        let part = part_with(vec![pin("a", "1"), pin("b", "2"), pin("c", "99")]);
        let q = qualify_part(&part, &two_pads(), &two_pin_symbol());
        assert!(
            findings(&q).contains(&"E-SYNTH-QUAL-001"),
            "{:#?}",
            q.checks
        );
        assert_eq!(q.status, CheckStatus::Fail);
        assert!(!q.is_fabrication_safe());
    }

    #[test]
    fn an_undeclared_exposed_pad_blocks() {
        let pads = Pads(vec![
            pad("1", -0.5, 0.0),
            pad("2", 0.5, 0.0),
            pad("3", 0.0, 0.0),
        ]);
        let part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        let q = qualify_part(&part, &pads, &two_pin_symbol());
        assert!(
            findings(&q).contains(&"E-SYNTH-QUAL-002"),
            "{:#?}",
            q.checks
        );
    }

    #[test]
    fn a_mechanical_npth_pad_is_not_an_orphan() {
        let mut npth = pad("MP", 0.0, 1.0);
        npth.is_npth = true;
        npth.side = PadSide::NoCopper;
        let pads = Pads(vec![pad("1", -0.5, 0.0), pad("2", 0.5, 0.0), npth]);
        let part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        let q = qualify_part(&part, &pads, &two_pin_symbol());
        assert!(
            !findings(&q).contains(&"E-SYNTH-QUAL-002"),
            "{:#?}",
            q.checks
        );
    }

    #[test]
    fn swapped_pins_sharing_a_pad_block() {
        let part = part_with(vec![pin("a", "1"), pin("b", "1")]);
        let q = qualify_part(&part, &two_pads(), &two_pin_symbol());
        assert!(
            findings(&q).contains(&"E-SYNTH-QUAL-003"),
            "{:#?}",
            q.checks
        );
    }

    #[test]
    fn a_duplicate_pin_name_blocks() {
        let part = part_with(vec![pin("a", "1"), pin("a", "2")]);
        let q = qualify_part(&part, &two_pads(), &two_pin_symbol());
        assert!(
            findings(&q).contains(&"E-SYNTH-QUAL-004"),
            "{:#?}",
            q.checks
        );
    }

    #[test]
    fn stray_whitespace_in_a_pad_number_is_not_a_pin_map_error() {
        let mut part = part_with(vec![pin("a", "1 "), pin("b", "2")]);
        part.pins[0].number = PinNumber(" 1 ".to_string());
        let q = qualify_part(&part, &two_pads(), &two_pin_symbol());
        let codes: Vec<&str> = q.findings().map(|f| f.code.as_str()).collect();
        assert!(
            !codes.contains(&"E-SYNTH-QUAL-001") && !codes.contains(&"E-SYNTH-QUAL-002"),
            "a space must not fabricate a structural defect: {codes:?}\n{:#?}",
            q.checks
        );
        assert!(!q.has_structural_defect());
    }

    #[test]
    fn a_pin_mapped_to_a_copperless_pad_blocks() {
        let mut hole = pad("MP1", 0.0, 1.0);
        hole.is_npth = true;
        hole.side = PadSide::NoCopper;
        let pads = Pads(vec![pad("1", -0.5, 0.0), pad("2", 0.5, 0.0), hole]);

        let part = part_with(vec![pin("a", "1"), pin("b", "2"), pin("shield", "MP1")]);
        let q = qualify_part(&part, &pads, &two_pin_symbol());
        let f: Vec<&Finding> = q
            .findings()
            .filter(|f| f.code == "E-SYNTH-QUAL-001")
            .collect();
        assert!(
            f.iter().any(|f| f.found.contains("non-plated")),
            "a pin on a mechanical hole must be named as such: {:#?}",
            q.checks
        );
        assert!(q.has_structural_defect());
    }

    #[test]
    fn a_partially_mirrored_footprint_blocks() {
        let mut pads = Pads(vec![
            pad("1", -0.5, -0.5),
            pad("2", 0.5, -0.5),
            pad("3", 0.5, 0.5),
            pad("4", -0.5, 0.5),
        ]);
        pads.0[2].side = PadSide::Back;
        pads.0[3].side = PadSide::Back;

        let part = part_with(vec![
            pin("a", "1"),
            pin("b", "2"),
            pin("c", "3"),
            pin("d", "4"),
        ]);
        let q = qualify_part(&part, &pads, &two_pin_symbol());
        let f: Vec<&Finding> = q
            .findings()
            .filter(|f| f.code == "E-SYNTH-QUAL-012")
            .collect();
        assert_eq!(f.len(), 1, "{:#?}", q.checks);
        assert!(f[0].found.contains("partially mirrored"), "{:#?}", f[0]);
        assert!(f[0].found.contains("2 of 4"), "{:#?}", f[0]);
    }

    /// Structural is an allow-list so a future code cannot inherit the power
    /// to refuse a fab export with no override.
    /// Every blocking code the engine emits must be classified, in exactly one
    /// of STRUCTURAL_CODES or NON_STRUCTURAL_BLOCKING.
    ///
    /// The emitted set is read out of this file rather than hand-listed, so a
    /// new `Finding::blocking` fails the test until somebody decides whether it
    /// refuses a fab export. E-SYNTH-QUAL-013 was emitted as blocking and
    /// missing from the allow-list, which silently made a blank pad number
    /// overrideable; nothing cross-checked the two, so only a reviewer caught
    /// it.
    #[test]
    fn every_blocking_code_is_classified() {
        let source = include_str!("qualify.rs");
        let mut emitted: BTreeSet<&str> = BTreeSet::new();
        let mut rest = source;
        while let Some(at) = rest.find("Finding::blocking(") {
            rest = &rest[at + "Finding::blocking(".len()..];
            let Some(open) = rest.find('"') else { break };
            let after = &rest[open + 1..];
            let Some(close) = after.find('"') else { break };
            let code = &after[..close];
            if code.starts_with("E-SYNTH-QUAL-") {
                emitted.insert(code);
            }
        }

        assert!(
            emitted.len() >= 10,
            "the scan should find every blocking site, found {}: {emitted:?}",
            emitted.len()
        );

        for code in &emitted {
            let structural = STRUCTURAL_CODES.contains(code);
            let excluded = NON_STRUCTURAL_BLOCKING.contains(code);
            assert!(
                structural || excluded,
                "{code} is emitted as blocking but classified nowhere. Add it to \
                 STRUCTURAL_CODES if a wrong part definition must refuse a fab \
                 export with no override, or to NON_STRUCTURAL_BLOCKING with the \
                 reason it should not."
            );
            assert!(
                !(structural && excluded),
                "{code} is in both classification lists"
            );
        }

        for code in STRUCTURAL_CODES {
            assert!(
                emitted.contains(code),
                "{code} is listed as structural but never emitted as blocking"
            );
        }
    }

    /// A blank pad number is a pin-map defect, so it refuses a fab export.
    /// Regression for the omission reported on #78.
    #[test]
    fn a_blank_pad_number_is_structural() {
        let mut part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        part.pins[1].number = PinNumber("   ".to_string());
        let q = qualify_part(&part, &two_pads(), &two_pin_symbol());
        let codes: Vec<&str> = q.structural_defects().map(|f| f.code.as_str()).collect();
        assert!(
            codes.contains(&"E-SYNTH-QUAL-013"),
            "a pin with no pad number must block a fab export: {:#?}",
            q.checks
        );
        assert!(q.has_structural_defect());
    }

    /// A do-not-connect pin marked required forces every design to connect a
    /// pin the manufacturer says must float, so it refuses a fab export too.
    #[test]
    fn a_required_no_connect_pin_is_structural() {
        let mut dnc = pin("nc", "2");
        dnc.electrical_type = ElectricalType::DoNotConnect;
        dnc.required = true;
        let part = part_with(vec![pin("a", "1"), dnc]);
        let q = qualify_part(&part, &two_pads(), &two_pin_symbol());
        let codes: Vec<&str> = q.structural_defects().map(|f| f.code.as_str()).collect();
        assert!(codes.contains(&"E-SYNTH-QUAL-011"), "{:#?}", q.checks);
    }

    /// A library that knows its own names, for the name checks.
    struct Library {
        footprints: Vec<String>,
        symbols: Vec<String>,
    }

    impl Library {
        fn lookup(names: &[String], lib_id: &str) -> NameLookup {
            let (_, name) = lib_id.split_once(':').unwrap();
            if names.iter().any(|n| n == name) {
                NameLookup::Found
            } else {
                NameLookup::Absent {
                    nearest: nearest_names(name, names, 3)
                        .into_iter()
                        .map(|n| format!("Lib:{n}"))
                        .collect(),
                }
            }
        }
    }

    impl FootprintFacts for Library {
        fn pads(&self, lib_id: &str) -> Option<Vec<PadFacts>> {
            (Self::lookup(&self.footprints, lib_id) == NameLookup::Found).then(|| two_pads().0)
        }
        fn footprint_lookup(&self, lib_id: &str) -> Option<NameLookup> {
            Some(Self::lookup(&self.footprints, lib_id))
        }
    }

    impl SymbolFacts for Library {
        fn pin_numbers(&self, lib_id: &str) -> Option<BTreeSet<String>> {
            (Self::lookup(&self.symbols, lib_id) == NameLookup::Found).then(|| two_pin_symbol().0)
        }
        fn symbol_lookup(&self, lib_id: &str) -> Option<NameLookup> {
            Some(Self::lookup(&self.symbols, lib_id))
        }
    }

    fn library() -> Library {
        Library {
            footprints: vec!["SOT-223-3_TabPin2".into(), "SUBJECT".into()],
            symbols: vec![
                "LM1117DT-3.3".into(),
                "LM1117LD-3.3".into(),
                "SUBJECT".into(),
            ],
        }
    }

    fn names_check(q: &PartQualification) -> &Check {
        q.checks.iter().find(|c| c.name == "kicad_names").unwrap()
    }

    #[test]
    fn names_the_installed_library_has_pass() {
        let part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        let q = qualify_part(&part, &library(), &library());
        assert_eq!(names_check(&q).status, CheckStatus::Pass);
        assert_eq!(q.status, CheckStatus::Pass, "{:#?}", q.checks);
    }

    /// The commonest made-up part: a plausible name KiCad does not ship. It
    /// used to leave every library check `unknown`, as if KiCad were missing.
    #[test]
    fn a_symbol_the_library_does_not_have_blocks_and_names_the_real_ones() {
        let mut part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        part.kicad_symbol = Some("Lib:LM1117-3.3".into());
        let q = qualify_part(&part, &library(), &library());
        let check = names_check(&q);
        assert_eq!(check.status, CheckStatus::Fail);
        let finding = &check.findings[0];
        assert_eq!(finding.code, "E-SYNTH-QUAL-019");
        assert!(
            finding.found.contains("`Lib:LM1117-3.3` is not there"),
            "{}",
            finding.found
        );
        assert!(
            finding
                .found
                .contains("`Lib:LM1117DT-3.3`, `Lib:LM1117LD-3.3`"),
            "{}",
            finding.found
        );
        assert_eq!(q.status, CheckStatus::Fail);
        // The schematic draws a box for it; the copper is not in question.
        assert!(!q.has_structural_defect());
    }

    /// A footprint that is not in the library means the board's copper for
    /// the part is made up, so it refuses fabrication like a wrong pin map.
    #[test]
    fn a_footprint_the_library_does_not_have_is_structural() {
        let mut part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        part.kicad_footprint = Some("Lib:SOT-223".into());
        let q = qualify_part(&part, &library(), &library());
        let finding = &names_check(&q).findings[0];
        assert_eq!(finding.code, "E-SYNTH-QUAL-018");
        assert!(
            finding.found.contains("`Lib:SOT-223-3_TabPin2`"),
            "{}",
            finding.found
        );
        assert!(q.has_structural_defect());
    }

    #[test]
    fn checks_that_need_a_missing_name_say_so_not_install_kicad() {
        let mut part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        part.kicad_symbol = Some("Lib:LM1117-3.3".into());
        let q = qualify_part(&part, &library(), &library());
        let symbol = q
            .checks
            .iter()
            .find(|c| c.name == "symbol_pin_coverage")
            .unwrap();
        assert_eq!(
            symbol.unknown_reason.as_deref(),
            Some("`Lib:LM1117-3.3` is not in the installed KiCad library (see kicad_names)")
        );
    }

    #[test]
    fn a_name_far_from_everything_suggests_nothing() {
        let mut part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        part.kicad_footprint = Some("Lib:Completely_Different_Package".into());
        let q = qualify_part(&part, &library(), &library());
        assert!(
            names_check(&q).findings[0]
                .found
                .contains("nothing there is close to it")
        );
    }

    /// Without the libraries installed nothing can be said either way.
    #[test]
    fn names_stay_unknown_without_the_libraries() {
        let part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        let q = qualify_part(&part, &NoFacts, &NoFacts);
        assert_eq!(names_check(&q).status, CheckStatus::Unknown);
    }

    #[test]
    fn the_nearest_names_ignore_case_and_punctuation() {
        let names: Vec<String> = ["LM1117DT-3.3", "lm1117mp_3v3", "AMS1117-3.3", "LM317"]
            .map(String::from)
            .to_vec();
        assert_eq!(
            nearest_names("LM1117-3.3", &names, 2),
            ["AMS1117-3.3", "LM1117DT-3.3"]
        );
        assert!(nearest_names("XYZ", &names, 3).is_empty());
        // The same part without its suffix comes before a closer spelling.
        let opamps: Vec<String> = ["MCP6002-xP", "MCP6022"].map(String::from).to_vec();
        assert_eq!(nearest_names("MCP6022-x_DIP", &opamps, 1), ["MCP6022"]);
    }

    fn lcsc(mpn: &str, package: &str) -> LcscLookup {
        LcscLookup::Found(LcscRecord {
            code: "C7227".into(),
            mpn: mpn.into(),
            maker: "A Maker".into(),
            package: package.into(),
            title: "a part".into(),
        })
    }

    fn with_lcsc(mpn: &str, footprint: &str) -> Part {
        let mut part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        part.mpn = Some(mpn.into());
        part.lcsc_pn = Some("C7227".into());
        part.kicad_footprint = Some(footprint.into());
        part
    }

    #[test]
    fn an_lcsc_number_for_the_part_in_its_package_passes() {
        let part = with_lcsc("LM1117IMPX-3.3", "Package_TO_SOT_SMD:SOT-223-3_TabPin2");
        let check = check_lcsc_record(&part, Ok(lcsc("LM1117IMPX-3.3/NOPB", "SOT-223")));
        assert_eq!(check.status, CheckStatus::Pass, "{check:#?}");
    }

    /// The shipped `lm1117_3v3` named C7227, a tantalum capacitor.
    #[test]
    fn an_lcsc_number_for_another_part_blocks_and_says_what_it_buys() {
        let part = with_lcsc("LM1117IMPX-3.3", "Package_TO_SOT_SMD:SOT-223-3_TabPin2");
        let check = check_lcsc_record(&part, Ok(lcsc("TAJD476K016RNJ", "CASE-D-7343-31(mm)")));
        assert_eq!(check.status, CheckStatus::Fail);
        assert_eq!(check.findings[0].code, "E-SYNTH-QUAL-021");
        assert!(
            check.findings[0]
                .found
                .contains("`TAJD476K016RNJ` by A Maker"),
            "{check:#?}"
        );
    }

    #[test]
    fn an_lcsc_number_lcsc_does_not_have_blocks() {
        let part = with_lcsc("W5500", "Package_QFP:LQFP-48_7x7mm_P0.5mm");
        let check = check_lcsc_record(&part, Ok(LcscLookup::NoSuchPart));
        assert_eq!(check.findings[0].code, "E-SYNTH-QUAL-020");
        assert!(check.findings[0].found.contains("LCSC has no part C7227"));
    }

    /// The shipped shift registers ordered TSSOP-16 for a DIP-16 footprint.
    #[test]
    fn the_right_part_in_another_package_blocks() {
        let part = with_lcsc("SN74HC595", "Package_DIP:DIP-16_W7.62mm");
        let check = check_lcsc_record(&part, Ok(lcsc("SN74HC595PWR", "TSSOP-16")));
        assert_eq!(check.findings.len(), 1, "{check:#?}");
        assert_eq!(check.findings[0].code, "E-SYNTH-QUAL-022");
        assert!(
            check.findings[0]
                .found
                .ends_with("it is sold surface-mount, and the footprint is through-hole")
        );
    }

    #[test]
    fn part_numbers_that_differ_in_a_value_are_different_parts() {
        for (a, b, same) in [
            ("AMS1117-1.8", "AMS1117-ADJ", PartNumbers::Different),
            ("AP2112K-1.8TRG1", "AP2112K-3.3TRG1", PartNumbers::Different),
            ("CL31A226KAHNNNE", "CL31A106KAHNNNE", PartNumbers::Different),
            ("MCP6022-I/SN", "MCP6002T-I/SN", PartNumbers::Different),
            ("LP5907MFX-3.3", "LP5907MFX-3.3/NOPB", PartNumbers::Same),
            ("G5V-1-DC3", "G5V-1 DC3", PartNumbers::Same),
            ("2N3904", "2N3904BU", PartNumbers::Same),
            (
                "MMBT3904LT1G",
                "MMBT3904(RANGE:100-300)",
                PartNumbers::Variant,
            ),
            ("2450AT43F0100E", "2450AT43F0100001E", PartNumbers::Variant),
        ] {
            assert_eq!(same_part_number(a, b), same, "{a} / {b}");
        }
    }

    #[test]
    fn a_variant_is_for_review_not_a_refusal() {
        let part = with_lcsc("MMBT3904LT1G", "Package_TO_SOT_SMD:SOT-23");
        let check = check_lcsc_record(&part, Ok(lcsc("MMBT3904(RANGE:100-300)", "SOT-23")));
        assert_eq!(check.status, CheckStatus::Pass);
        assert_eq!(check.findings[0].code, "E-SYNTH-QUAL-023");
        assert_eq!(check.findings[0].level, FindingLevel::Review);
    }

    #[test]
    fn without_lcsc_the_check_is_unknown_and_without_a_number_it_does_not_apply() {
        let part = with_lcsc("X", "Lib:SUBJECT");
        let check = check_lcsc_record(&part, Err("no network".into()));
        assert_eq!(check.status, CheckStatus::Unknown);
        assert!(check.unknown_reason.unwrap().contains("no network"));
        let none = part_with(vec![pin("a", "1")]);
        assert_eq!(
            check_lcsc_record(&none, Err(String::new())).status,
            CheckStatus::NotApplicable
        );
    }

    #[test]
    fn a_failed_lcsc_check_fails_the_part() {
        let part = with_lcsc("LM1117IMPX-3.3", "Lib:SUBJECT");
        let q = qualify_part(&part, &two_pads(), &two_pin_symbol());
        assert_eq!(q.status, CheckStatus::Pass, "{:#?}", q.checks);
        let q = q.with_check(check_lcsc_record(&part, Ok(lcsc("TAJD476K016RNJ", ""))));
        assert_eq!(q.status, CheckStatus::Fail);
    }

    #[test]
    fn a_report_with_lcsc_checks_is_counted_again() {
        let mut registry = Registry::new();
        registry.insert(with_lcsc("LM1117IMPX-3.3", "Lib:SUBJECT"));
        let report = qualify_registry(&registry, &two_pads(), &two_pin_symbol(), "test");
        assert_eq!((report.summary.qualified, report.summary.blocked), (1, 0));
        let asked = std::cell::Cell::new(0);
        let report = with_lcsc_checks(report, &registry, &|code| {
            asked.set(asked.get() + 1);
            assert_eq!(code, "C7227");
            Ok(lcsc("TAJD476K016RNJ", ""))
        });
        assert_eq!(asked.get(), 1);
        assert_eq!((report.summary.qualified, report.summary.blocked), (0, 1));
    }

    #[test]
    fn only_pin_map_codes_are_structural() {
        for code in STRUCTURAL_CODES {
            let f = Finding::blocking(code, "m", "e", "f");
            assert!(f.is_structural(), "{code} should be structural");
        }
        for code in [
            "E-SYNTH-QUAL-006",
            "E-SYNTH-QUAL-007",
            "E-SYNTH-QUAL-008",
            "E-SYNTH-QUAL-014",
            "E-SYNTH-QUAL-999",
        ] {
            let f = Finding::blocking(code, "m", "e", "f");
            assert!(!f.is_structural(), "{code} must not block fab export");
        }
    }

    #[test]
    fn a_pin_absent_from_the_symbol_blocks() {
        let part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        let symbol = Symbol(["1".to_string()].into_iter().collect());
        let q = qualify_part(&part, &two_pads(), &symbol);
        assert!(
            findings(&q).contains(&"E-SYNTH-QUAL-005"),
            "{:#?}",
            q.checks
        );
    }

    #[test]
    fn a_mirrored_footprint_blocks() {
        let mut back = two_pads();
        for p in &mut back.0 {
            p.side = PadSide::Back;
        }
        let part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        let q = qualify_part(&part, &back, &two_pin_symbol());
        assert!(
            findings(&q).contains(&"E-SYNTH-QUAL-012"),
            "{:#?}",
            q.checks
        );
    }

    #[test]
    fn millimetres_recorded_as_mils_block_with_a_unit_hint() {
        let mut part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        part.footprint_dimensions.as_mut().unwrap().width_mm = PAD_EXTENT_MM.0 * MILS_PER_MM;
        part.footprint_dimensions.as_mut().unwrap().height_mm = PAD_EXTENT_MM.1 * MILS_PER_MM;
        let q = qualify_part(&part, &two_pads(), &two_pin_symbol());
        let hinted: Vec<&Finding> = q
            .findings()
            .filter(|f| f.code == "E-SYNTH-QUAL-006")
            .collect();
        assert!(!hinted.is_empty(), "{:#?}", q.checks);
        assert!(
            hinted.iter().any(|f| f.found.contains("recorded as mils")),
            "{hinted:#?}"
        );
    }

    #[test]
    fn a_tenfold_dimension_typo_blocks() {
        let mut part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        part.footprint_dimensions.as_mut().unwrap().width_mm = PAD_EXTENT_MM.0 * 10.0;
        let q = qualify_part(&part, &two_pads(), &two_pin_symbol());
        assert!(
            q.findings()
                .any(|f| f.code == "E-SYNTH-QUAL-006" && f.found.contains("factor of ten")),
            "{:#?}",
            q.checks
        );
    }

    #[test]
    fn a_required_no_connect_pin_blocks() {
        let mut dnc = pin("nc", "2");
        dnc.electrical_type = ElectricalType::DoNotConnect;
        dnc.required = true;
        let part = part_with(vec![pin("a", "1"), dnc]);
        let q = qualify_part(&part, &two_pads(), &two_pin_symbol());
        assert!(
            findings(&q).contains(&"E-SYNTH-QUAL-011"),
            "{:#?}",
            q.checks
        );
    }

    #[test]
    fn an_unreviewed_part_blocks() {
        let mut part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        part.provenance.as_mut().unwrap().reviewed_by = None;
        let q = qualify_part(&part, &two_pads(), &two_pin_symbol());
        assert!(
            findings(&q).contains(&"E-SYNTH-QUAL-008"),
            "{:#?}",
            q.checks
        );
        assert!(!q.is_fabrication_safe());
    }

    #[test]
    fn stale_review_metadata_blocks() {
        let mut part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        part.provenance.as_mut().unwrap().reviewed_at = None;
        let q = qualify_part(&part, &two_pads(), &two_pin_symbol());
        assert!(
            findings(&q).contains(&"E-SYNTH-QUAL-015"),
            "{:#?}",
            q.checks
        );

        let mut garbled = part_with(vec![pin("a", "1"), pin("b", "2")]);
        garbled.provenance.as_mut().unwrap().reviewed_at = Some("last tuesday".into());
        let q = qualify_part(&garbled, &two_pads(), &two_pin_symbol());
        assert!(
            findings(&q).contains(&"E-SYNTH-QUAL-015"),
            "{:#?}",
            q.checks
        );
    }

    #[test]
    fn a_missing_datasheet_is_review_not_blocking() {
        let mut part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        part.provenance.as_mut().unwrap().datasheet_url = None;
        let q = qualify_part(&part, &two_pads(), &two_pin_symbol());
        let f: Vec<&Finding> = q
            .findings()
            .filter(|f| f.code == "E-SYNTH-QUAL-009")
            .collect();
        assert_eq!(f.len(), 1, "{:#?}", q.checks);
        assert_eq!(f[0].level, FindingLevel::Review);
        assert_eq!(
            q.status,
            CheckStatus::Pass,
            "a documentation gap is reported, not failed: {:#?}",
            q.checks
        );
        assert!(
            q.is_fabrication_safe(),
            "a review gap must not make a part unfabricable"
        );
        assert_eq!(q.review_findings().count(), 1);
        assert_eq!(q.blocking_findings().count(), 0);
    }

    #[test]
    fn review_only_findings_leave_a_part_qualified() {
        let mut part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        part.provenance.as_mut().unwrap().datasheet_url = None;
        part.pins[1].electrical_type = ElectricalType::Unclassified;

        let q = qualify_part(&part, &two_pads(), &two_pin_symbol());
        let codes: Vec<&str> = q.review_findings().map(|f| f.code.as_str()).collect();
        assert!(codes.contains(&"E-SYNTH-QUAL-009"), "{codes:?}");
        assert!(codes.contains(&"E-SYNTH-QUAL-010"), "{codes:?}");
        assert_eq!(q.status, CheckStatus::Pass, "{:#?}", q.checks);

        let mut registry = Registry::new();
        registry.insert(part);
        let report = qualify_registry(&registry, &two_pads(), &two_pin_symbol(), "test");
        assert_eq!(report.summary.blocked, 0, "{report:#?}");
        assert_eq!(report.summary.qualified, 1, "{report:#?}");
        assert_eq!(report.summary.with_review_findings, 1, "{report:#?}");
        assert!(
            report.is_clean(),
            "review gaps must not make the command exit non-zero"
        );
    }

    #[test]
    fn a_blocking_finding_beside_a_review_one_still_fails() {
        let mut part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        part.provenance.as_mut().unwrap().datasheet_url = None;
        part.provenance.as_mut().unwrap().reviewed_by = None;

        let q = qualify_part(&part, &two_pads(), &two_pin_symbol());
        assert_eq!(q.status, CheckStatus::Fail, "{:#?}", q.checks);
        assert!(q.review_findings().any(|f| f.code == "E-SYNTH-QUAL-009"));
        assert!(q.blocking_findings().any(|f| f.code == "E-SYNTH-QUAL-008"));
    }

    /// Regression: the pads-unavailable branch of the dimensions check used to
    /// pick one status for two unrelated questions, so a part with an
    /// implausible courtyard qualified while the same part with a sane one
    /// stayed unproven. Adding a defect must never improve a verdict.
    #[test]
    fn adding_a_defect_never_improves_a_verdict() {
        let mut sane = part_with(vec![pin("a", "1"), pin("b", "2")]);
        sane.kicad_footprint = None;
        sane.kicad_symbol = None;
        sane.footprint_dimensions
            .as_mut()
            .unwrap()
            .courtyard_margin_mm = Some(0.25);
        let a = qualify_part(&sane, &NoFacts, &NoFacts);

        let mut broken = part_with(vec![pin("a", "1"), pin("b", "2")]);
        broken.kicad_footprint = None;
        broken.kicad_symbol = None;
        broken
            .footprint_dimensions
            .as_mut()
            .unwrap()
            .courtyard_margin_mm = Some(50.0);
        let b = qualify_part(&broken, &NoFacts, &NoFacts);

        eprintln!(
            "sane courtyard        -> {:?} fab_safe={}",
            a.status,
            a.is_fabrication_safe()
        );
        eprintln!(
            "implausible courtyard -> {:?} fab_safe={}",
            b.status,
            b.is_fabrication_safe()
        );
        assert!(
            !b.is_fabrication_safe() || a.is_fabrication_safe(),
            "adding a defect flipped the part from unproven to fabrication-safe"
        );
        assert_eq!(
            a.status, b.status,
            "a review-level finding must not change the part's status"
        );
        assert!(
            b.review_findings().any(|f| f.code == "E-SYNTH-QUAL-014"),
            "the implausible courtyard must still be reported: {:#?}",
            b.checks
        );
    }

    #[test]
    fn a_review_finding_survives_an_unreadable_footprint() {
        let mut part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        part.footprint_dimensions
            .as_mut()
            .unwrap()
            .courtyard_margin_mm = Some(99.0);
        let q = qualify_part(&part, &NoFacts, &NoFacts);
        let codes: Vec<&str> = q.findings().map(|f| f.code.as_str()).collect();
        assert!(
            codes.contains(&"E-SYNTH-QUAL-014"),
            "an implausible courtyard must still be reported when pads are unavailable: {:#?}",
            q.checks
        );
        assert_eq!(
            q.status,
            CheckStatus::Unknown,
            "a declared footprint that cannot be read leaves the part unproven: {:#?}",
            q.checks
        );
        assert!(!q.is_fabrication_safe());
    }

    #[test]
    fn an_unreadable_footprint_is_unknown_not_pass() {
        let part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        let q = qualify_part(&part, &NoFacts, &NoFacts);
        assert_eq!(q.status, CheckStatus::Unknown, "{:#?}", q.checks);
        assert!(
            !q.is_fabrication_safe(),
            "an unproven part must not be fabrication safe"
        );
        assert!(q.findings().next().is_none(), "unknown is not a finding");
        let names: Vec<&str> = q.unknown_checks().map(|c| c.name.as_str()).collect();
        assert!(names.contains(&"pin_pad_coverage"), "{names:?}");
        assert!(names.contains(&"symbol_pin_coverage"), "{names:?}");
    }

    #[test]
    fn the_report_orders_parts_and_counts_outcomes() {
        let mut registry = Registry::new();
        let mut good = part_with(vec![pin("a", "1"), pin("b", "2")]);
        good.id = crate::part::PartId("zeta".into());
        let mut bad = part_with(vec![pin("a", "1"), pin("b", "1")]);
        bad.id = crate::part::PartId("alpha".into());
        registry.insert(good);
        registry.insert(bad);

        let report = qualify_registry(&registry, &two_pads(), &two_pin_symbol(), "test 0.0.1");
        assert_eq!(
            report
                .parts
                .iter()
                .map(|p| p.part_id.as_str())
                .collect::<Vec<_>>(),
            vec!["alpha", "zeta"]
        );
        assert_eq!(report.summary.total, 2);
        assert_eq!(report.summary.qualified, 1);
        assert_eq!(report.summary.blocked, 1);
        assert!(!report.is_clean());
        assert_eq!(report.unsafe_for_fabrication().count(), 1);
    }

    #[test]
    fn provenance_findings_are_not_structural_defects() {
        let mut part = part_with(vec![pin("a", "1"), pin("b", "2")]);
        part.provenance.as_mut().unwrap().reviewed_by = None;
        let q = qualify_part(&part, &two_pads(), &two_pin_symbol());
        assert_eq!(q.status, CheckStatus::Fail);
        assert!(
            !q.has_structural_defect(),
            "an unreviewed part is not structurally wrong: {:#?}",
            q.structural_defects().collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_wrong_pin_map_is_a_structural_defect() {
        let part = part_with(vec![pin("a", "1"), pin("b", "99")]);
        let q = qualify_part(&part, &two_pads(), &two_pin_symbol());
        assert!(q.has_structural_defect());
        let codes: Vec<&str> = q.structural_defects().map(|f| f.code.as_str()).collect();
        assert!(codes.contains(&"E-SYNTH-QUAL-001"), "{codes:?}");
    }

    #[test]
    fn the_report_round_trips_through_json() {
        let mut registry = Registry::new();
        registry.insert(part_with(vec![pin("a", "1"), pin("b", "2")]));
        let report = qualify_registry(&registry, &two_pads(), &two_pin_symbol(), "test 0.0.1");
        let json = serde_json::to_string(&report).expect("serialize");
        let back: QualificationReport = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(report, back);
        assert_eq!(back.schema_version, SCHEMA_VERSION);
    }
}
