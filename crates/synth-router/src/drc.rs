// SPDX-License-Identifier: Apache-2.0

//! `kicad-cli pcb drc` as the independent physical check.
//!
//! Synth's own DRC engine reasons over the in-memory routing IR, which is
//! the right tool for the router it was written alongside but useless for
//! copper it did not produce. For an externally routed board the authority
//! is KiCad: it knows the board's real geometry, refills zones, and reports
//! shorts, clearances, and unrouted connections against the design's own
//! rules.
//!
//! The important behaviour here is what happens when KiCad is missing.
//! [`run`] returns `None` rather than an empty [`synth_drc::DrcCounts`], because "we
//! could not check" and "we checked and found nothing" must never look
//! the same to the release gate.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::contract::RouteRequest;

/// Budget for a DRC run. Zone refill on a dense board is not fast.
pub(crate) const DRC_BUDGET: std::time::Duration = std::time::Duration::from_secs(600);

/// Cap on the captured DRC output, in bytes.
pub(crate) const DRC_OUTPUT_CAP: usize = 1024 * 1024;

/// A machine-readable DRC finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrcFinding {
    /// KiCad's violation type, e.g. `clearance`.
    pub violation_type: String,
    /// KiCad's severity, `error` or `warning`.
    pub severity: String,
    pub description: String,
    /// Net numbers KiCad attributed the finding to, when it named any.
    #[serde(default)]
    pub nets: Vec<i64>,
    /// Component reference designators KiCad attributed it to.
    #[serde(default)]
    pub references: Vec<String>,
    /// KiCad's description of each item involved, e.g. `Pad 1 [GND] of C3 on
    /// F.Cu` or `Zone [GND] on F.Cu`. Unlike `references`, this keeps items
    /// whose description has no `REF, ` prefix.
    #[serde(default)]
    pub items: Vec<String>,
}

/// `Pad A4_B9 [VBUS] of J15 on F.Cu`: the part and the pad.
fn pad_of(item: &str) -> Option<(String, String)> {
    let rest = ["PTH pad ", "NPTH pad ", "Pad "]
        .iter()
        .find_map(|prefix| item.strip_prefix(prefix))?;
    let (name, rest) = rest.split_once(" [")?;
    let (_, rest) = rest.split_once("] of ")?;
    let part = rest.split_whitespace().next()?;
    (!name.is_empty() && !name.contains(' ')).then(|| (part.to_string(), name.to_string()))
}

impl DrcFinding {
    /// The gap a clearance finding is about, when it is between two pads of
    /// one part: the pads as `REF.PAD`, sorted, and the gap KiCad measured in
    /// nanometres. Nothing for a finding with a track, a zone or a second
    /// part in it.
    #[must_use]
    pub fn pad_gap(&self) -> Option<(Vec<String>, i64)> {
        let [first, second] = self.items.as_slice() else {
            return None;
        };
        let (part, a) = pad_of(first)?;
        let (other, b) = pad_of(second)?;
        if part != other || a == b {
            return None;
        }
        let (_, actual) = self.description.rsplit_once("actual ")?;
        let millimetres: f64 = actual.split_whitespace().next()?.parse().ok()?;
        let mut pads = vec![format!("{part}.{a}"), format!("{part}.{b}")];
        pads.sort();
        Some((pads, synth_geometry::mm_to_nm(millimetres)))
    }

    /// A pad of a part against that part's own drawn copper, which has no
    /// net: the pad as `REF.PAD`, then the part. Nothing for copper of a
    /// track, a zone or another part.
    #[must_use]
    pub fn own_copper(&self) -> Option<Vec<String>> {
        let [first, second] = self.items.as_slice() else {
            return None;
        };
        let drawn = |item: &str| -> Option<String> {
            if pad_of(item).is_some() {
                return None;
            }
            let (_, rest) = item.split_once(" [<no net>] of ")?;
            rest.split_whitespace().next().map(str::to_string)
        };
        let (pad, copper) = match (pad_of(first), pad_of(second)) {
            (Some(pad), None) => (pad, drawn(second)?),
            (None, Some(pad)) => (pad, drawn(first)?),
            _ => return None,
        };
        (pad.0 == copper).then(|| vec![format!("{}.{}", pad.0, pad.1), copper])
    }

    /// A track or same-part pad under a window drawn in the solder mask: the
    /// part, then the copper net. Whether that net is on a pad of the part is
    /// checked where the override is read.
    #[must_use]
    pub fn mask_window(&self) -> Option<Vec<String>> {
        let [first, second] = self.items.as_slice() else {
            return None;
        };
        // `Rectangle of RP1 on B.Mask`: a drawing, so no net, on a mask layer.
        let window = |item: &str| -> Option<String> {
            if item.contains('[') || !item.ends_with(".Mask") {
                return None;
            }
            let (_, rest) = item.split_once(" of ")?;
            rest.split_whitespace().next().map(str::to_string)
        };
        let track = |item: &str| -> Option<String> {
            let rest = item.strip_prefix("Track [")?;
            let (net, _) = rest.split_once("] on ")?;
            Some(net.to_string())
        };
        let pad_net = |item: &str| -> Option<(String, String)> {
            let (part, _) = pad_of(item)?;
            let (_, rest) = item.split_once(" [")?;
            let (net, _) = rest.split_once("] of ")?;
            Some((part, net.to_string()))
        };
        let (part, other) = match (window(first), window(second)) {
            (Some(part), None) => (part, second),
            (None, Some(part)) => (part, first),
            _ => return None,
        };
        let net = if let Some(net) = track(other) {
            net
        } else {
            let (pad_part, net) = pad_net(other)?;
            if pad_part != part {
                return None;
            }
            net
        };
        Some(vec![part, net])
    }

    /// The part whose own pad is near the board edge. Nothing for a track, a
    /// via or a zone, and nothing where the edge runs through the copper.
    #[must_use]
    pub fn edge_pad(&self) -> Option<Vec<String>> {
        let [first, second] = self.items.as_slice() else {
            return None;
        };
        let edge = |item: &str| item.ends_with(" on Edge.Cuts") && !item.contains('[');
        let (part, _) = match (edge(first), edge(second)) {
            (true, false) => pad_of(second)?,
            (false, true) => pad_of(first)?,
            _ => return None,
        };
        (self.actual_nm()? > 0).then(|| vec![part])
    }

    /// The part whose own pad is near its own hole without plating.
    #[must_use]
    pub fn own_hole(&self) -> Option<Vec<String>> {
        let [first, second] = self.items.as_slice() else {
            return None;
        };
        let hole = |item: &str| {
            let (_, part) = item.strip_prefix("NPTH pad ")?.split_once("of ")?;
            part.split_whitespace().next().map(str::to_string)
        };
        let (part, (owner, _)) = match (hole(first), hole(second)) {
            (Some(part), None) => (part, pad_of(second)?),
            (None, Some(part)) => (part, pad_of(first)?),
            _ => return None,
        };
        (part == owner).then(|| vec![part])
    }

    /// Two pads with too little solder mask between them, as `REF.PAD`.
    #[must_use]
    pub fn mask_web(&self) -> Option<Vec<String>> {
        let [first, second] = self.items.as_slice() else {
            return None;
        };
        let (a, b) = (pad_of(first)?, pad_of(second)?);
        (a != b).then(|| vec![format!("{}.{}", a.0, a.1), format!("{}.{}", b.0, b.1)])
    }

    /// The size KiCad measured, in nanometres, for a finding that states one
    /// (`…; actual 0.2000 mm)`).
    #[must_use]
    pub fn actual_nm(&self) -> Option<i64> {
        let (_, actual) = self.description.rsplit_once("actual ")?;
        let mut words = actual.split_whitespace();
        let millimetres: f64 = words.next()?.parse().ok()?;
        // KiCad writes the unit after the figure; anything but millimetres
        // is not read, so nothing is accepted on a figure misunderstood.
        words
            .next()
            .is_some_and(|unit| unit.trim_end_matches(')') == "mm")
            .then(|| synth_geometry::mm_to_nm(millimetres))
    }

    /// The parts the finding is between, each once: taken from KiCad's
    /// description of each item, `Footprint J1` or `PTH pad 5 [GND] of J2`,
    /// and from the references it named.
    #[must_use]
    pub fn parts(&self) -> Vec<String> {
        let mut parts: Vec<String> = self
            .items
            .iter()
            .filter_map(|item| {
                let named = item
                    .strip_prefix("Footprint ")
                    .or_else(|| item.rsplit_once(" of ").map(|(_, rest)| rest))?;
                named.split_whitespace().next().map(str::to_string)
            })
            .chain(self.references.iter().cloned())
            .collect();
        parts.sort();
        parts.dedup();
        parts
    }

    /// Whether this finding blocks fabrication.
    ///
    /// Errors block; warnings and informational severities do not.
    /// `unconnected` is deliberately excluded: it is counted once, in
    /// [`DrcReport::unconnected_items`], and counting it here as well
    /// would double every unconnected pad in the blocking total.
    #[must_use]
    pub fn is_blocking(&self) -> bool {
        !matches!(
            self.severity.as_str(),
            "warning" | "ignore" | "unconnected" | OVERRIDDEN
        )
    }
}

/// The source limit that can accept this KiCad finding. Annular width is
/// checked for both vias and plated through-hole pads, so its item identity
/// is needed to keep the two source limits independent.
fn limit_name_for_finding(finding: &DrcFinding) -> Option<&'static str> {
    match finding.violation_type.as_str() {
        "track_width" => Some("min_trace_width"),
        "via_diameter" => Some("min_via_diameter"),
        "drill_out_of_range" => Some("min_drill"),
        "annular_width" if finding.items.iter().any(|item| item.starts_with("Via ")) => {
            Some("min_annular_ring")
        }
        "annular_width"
            if finding
                .items
                .iter()
                .any(|item| item.starts_with("PTH pad ")) =>
        {
            Some("min_pth_annular_ring")
        }
        _ => None,
    }
}

/// The severity of a finding the design's author accepted with `override`.
/// It stays in the report under this name, and is neither an error nor a
/// warning.
pub const OVERRIDDEN: &str = "overridden";

/// The result of running DRC over a candidate board.
///
/// [`Default`] is deliberately *not* clean: a report that was never
/// produced has to read as unavailable, or constructing one by accident
/// would certify a board nobody checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrcReport {
    pub findings: Vec<DrcFinding>,
    /// Pads KiCad reported as not connected to the rest of their net.
    pub unconnected_items: usize,
    /// Why DRC could not be run, when it could not.
    #[serde(default)]
    pub unavailable_reason: Option<String>,
}

impl Default for DrcReport {
    fn default() -> Self {
        Self {
            findings: Vec::new(),
            unconnected_items: 0,
            unavailable_reason: Some("DRC has not been run".to_string()),
        }
    }
}

impl DrcReport {
    /// Whether DRC ran and found nothing blocking.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.unavailable_reason.is_none()
            && self.unconnected_items == 0
            && !self.findings.iter().any(DrcFinding::is_blocking)
    }

    /// Findings that block, plus every unconnected item.
    #[must_use]
    pub fn blocking_reasons(&self) -> Vec<String> {
        if let Some(reason) = &self.unavailable_reason {
            return vec![reason.clone()];
        }
        let mut reasons: Vec<String> = self
            .findings
            .iter()
            .filter(|f| f.is_blocking())
            .map(|f| format!("{}: {}", f.violation_type, f.description))
            .collect();
        if self.unconnected_items > 0 {
            reasons.push(format!(
                "kicad reported {} unconnected item(s)",
                self.unconnected_items
            ));
        }
        reasons
    }

    /// Mark the findings the design accepts with `override`. A finding is
    /// accepted when its type and the parts it is between are those of one
    /// override; every other finding is left as KiCad judged it.
    ///
    /// A clearance is accepted only as the gap between two pads of one part
    /// that the override names, and only at or above `clearance_floor_nm`,
    /// the smallest gap the manufacturer makes. Below it, or with the floor
    /// unknown, the finding blocks whatever the design says.
    pub fn accept(
        &mut self,
        overrides: &[crate::contract::OverriddenFinding],
        clearance_floor_nm: Option<i64>,
    ) {
        for finding in &mut self.findings {
            if !finding.is_blocking() {
                continue;
            }
            let code = finding.violation_type.as_str();
            let own = synth_validate::OWN_COPPER_CODES.contains(&code);
            // Copper under a limit the design states for itself: accepted
            // down to the size its override names, and no further.
            if synth_validate::LIMIT_FINDINGS
                .iter()
                .any(|(code, _)| *code == finding.violation_type)
            {
                let limit = limit_name_for_finding(finding);
                let accepted = finding.actual_nm().is_some_and(|actual| {
                    overrides.iter().any(|accepted| {
                        accepted.code == finding.violation_type
                            && limit.is_some_and(|limit| {
                                accepted.parts.first().is_some_and(|part| part == limit)
                            })
                            && accepted.at_least_nm.is_some_and(|floor| actual >= floor)
                    })
                });
                if accepted {
                    finding.severity = OVERRIDDEN.to_string();
                }
                continue;
            }
            let parts = if code == synth_validate::PAD_GAP_CODE && finding.pad_gap().is_some() {
                match (finding.pad_gap(), clearance_floor_nm) {
                    (Some((pads, actual_nm)), Some(floor)) if actual_nm >= floor => pads,
                    _ => continue,
                }
            } else if own {
                // The part's own drawn copper against its own pad, or nothing.
                let Some(parts) = finding.own_copper() else {
                    continue;
                };
                parts
            } else if code == synth_validate::MASK_WINDOW_CODE {
                let Some(parts) = finding.mask_window().or_else(|| finding.mask_web()) else {
                    continue;
                };
                parts
            } else if code == synth_validate::OWN_HOLE_CODE {
                let Some(parts) = finding.own_hole() else {
                    continue;
                };
                parts
            } else if code == synth_validate::EDGE_PAD_CODE {
                let Some(parts) = finding.edge_pad() else {
                    continue;
                };
                parts
            } else {
                finding.parts()
            };
            if overrides
                .iter()
                .any(|accepted| accepted.accepts(&finding.violation_type, &parts))
            {
                finding.severity = OVERRIDDEN.to_string();
            }
        }
    }

    /// The findings the design accepted with `override`, each once, as the
    /// run's record lists them.
    #[must_use]
    pub fn accepted(&self) -> Vec<String> {
        let mut listed: Vec<String> = self
            .findings
            .iter()
            .filter(|f| f.severity == OVERRIDDEN)
            .map(|f| {
                format!(
                    "accepted by override: {}: {} ({})",
                    f.violation_type,
                    f.description,
                    f.items.join(" / ")
                )
            })
            .collect();
        listed.sort();
        listed.dedup();
        listed
    }

    /// How many findings the design accepted with `override`.
    #[must_use]
    pub fn overridden(&self) -> usize {
        self.findings
            .iter()
            .filter(|f| f.severity == OVERRIDDEN)
            .count()
    }

    /// Counts in the shape the rest of Synth's gates already consume.
    #[must_use]
    pub fn counts(&self) -> synth_drc::DrcCounts {
        let errors = self.findings.iter().filter(|f| f.is_blocking()).count();
        // Unconnected items are reported in `unconnected_items` and already
        // carried in `findings`; adding them here as warnings too would make
        // one pad count twice in the same line.
        let warnings = self
            .findings
            .iter()
            .filter(|f| !f.is_blocking() && f.severity != "unconnected" && f.severity != OVERRIDDEN)
            .count();
        synth_drc::DrcCounts {
            errors,
            unconnected: self.unconnected_items,
            warnings,
        }
    }
}

/// Run DRC over `board_path`, writing the JSON report to the request's
/// declared location.
///
/// Returns `None` — never an empty report — when KiCad could not be run.
/// A caller that cannot distinguish those two cases would treat a missing
/// KiCad install as a clean board.
pub fn run(board_path: &Path, request: &RouteRequest) -> Option<synth_drc::DrcCounts> {
    let report = run_detailed(board_path, request);
    if report.unavailable_reason.is_some() {
        None
    } else {
        Some(report.counts())
    }
}

/// Run DRC and keep the findings, not just the counts.
#[must_use]
pub fn run_detailed(board_path: &Path, request: &RouteRequest) -> DrcReport {
    let cli = request.tools.kicad_cli_binary();
    let report_path = request.drc_report_path();
    if let Some(parent) = report_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    let args = vec![
        "pcb".to_string(),
        "drc".to_string(),
        "--format".to_string(),
        "json".to_string(),
        "--severity-error".to_string(),
        "--severity-warning".to_string(),
        // Refill first: DRC against a board whose zones are still as
        // exported would report clearances to copper that is not there.
        "--refill-zones".to_string(),
        "--output".to_string(),
        report_path.display().to_string(),
        board_path.display().to_string(),
    ];

    let staged = match StagedProject::stage(&request.out_dir, &request.stem, board_path) {
        Ok(staged) => staged,
        Err(reason) => {
            return DrcReport {
                unavailable_reason: Some(format!(
                    "the export's DRC rules could not be put in place ({reason}); an \
                     unperformed DRC is not a clean DRC"
                )),
                ..DrcReport::default()
            };
        }
    };
    let result = crate::process::run(Path::new(&cli), &args, DRC_BUDGET, DRC_OUTPUT_CAP);
    drop(staged);
    let invocation = match result {
        Ok(invocation) => invocation,
        Err(error) => {
            return DrcReport {
                unavailable_reason: Some(format!(
                    "kicad-cli pcb drc could not be run ({}); an unperformed DRC is \
                     not a clean DRC",
                    error.detail
                )),
                ..DrcReport::default()
            };
        }
    };

    if !invocation.succeeded() {
        return DrcReport {
            unavailable_reason: Some(format!(
                "kicad-cli pcb drc did not complete: {}",
                first_line(&invocation.combined_output())
            )),
            ..DrcReport::default()
        };
    }

    parse_report(&report_path).unwrap_or_else(|| DrcReport {
        unavailable_reason: Some(format!(
            "kicad-cli pcb drc wrote no readable report at {}",
            report_path.display()
        )),
        ..DrcReport::default()
    })
}

/// The export's project file and custom rules, copied next to a candidate board
/// for one DRC run.
///
/// `kicad-cli` reads both from files that share the board's name, and the
/// routed candidate is named differently from the export, so without this the
/// DRC runs on KiCad's own defaults, not the rules the export wrote. A file
/// already beside the board (left by an earlier run, or written by KiCad) is
/// moved aside for the run, so it cannot decide the rules, and moved back when
/// the guard is dropped; a file that was not there is removed. Moving, not
/// deleting, means a run that is killed mid-way cannot lose the original.
///
/// Staging does not fail open: if the rules cannot be put in place the run is
/// refused, because the DRC would otherwise use an old sidecar or KiCad's
/// defaults and judge the board by rules the export never wrote. A path that
/// cannot be inspected counts as a failure, not as absent.
///
/// Not safe for two runs on the same candidate path at once; the router runs
/// its DRC one board at a time.
pub(crate) struct StagedProject {
    /// Files this guard wrote; removed on drop.
    created: Vec<PathBuf>,
    /// `(aside, original)` pairs; moved back on drop. Recorded as soon as the
    /// move is made, so an early return restores them.
    moved: Vec<(PathBuf, PathBuf)>,
}

/// Whether a path exists, looking at the link itself, with any error other than
/// "not found" reported instead of read as "absent".
fn exists_or_err(path: &Path) -> Result<bool, String> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("cannot inspect {}: {error}", path.display())),
    }
}

impl StagedProject {
    pub(crate) fn stage(
        export_dir: &Path,
        export_stem: &str,
        board_path: &Path,
    ) -> Result<Self, String> {
        let extensions = ["kicad_pro", "kicad_dru"];
        let sources: Vec<PathBuf> = extensions
            .iter()
            .map(|extension| export_dir.join(format!("{export_stem}.{extension}")))
            .collect();
        let mut present = 0;
        for source in &sources {
            present += usize::from(exists_or_err(source)?);
        }
        if present == 1 {
            return Err(format!(
                "the export left only one of its project and rules files in {}",
                export_dir.display()
            ));
        }
        let mut staged = Self {
            created: Vec::new(),
            moved: Vec::new(),
        };
        for (extension, source) in extensions.iter().zip(&sources) {
            let dest = board_path.with_extension(extension);
            // The board being checked is the exported board itself: its
            // project and rules are already in place, and staging would move
            // the source out from under the copy.
            if dest == *source {
                continue;
            }
            if exists_or_err(&dest)? {
                let mut aside = dest.clone().into_os_string();
                aside.push(".synth-aside");
                let aside = PathBuf::from(aside);
                if exists_or_err(&aside)? {
                    return Err(format!(
                        "{} is left from an earlier run that did not finish; \
                         restore or remove it first",
                        aside.display()
                    ));
                }
                std::fs::rename(&dest, &aside)
                    .map_err(|error| format!("cannot move {} aside: {error}", dest.display()))?;
                staged.moved.push((aside, dest.clone()));
            }
            if present == 2 {
                let rules = std::fs::read(source)
                    .map_err(|error| format!("cannot read {}: {error}", source.display()))?;
                staged.created.push(dest.clone());
                std::fs::write(&dest, rules)
                    .map_err(|error| format!("cannot write {}: {error}", dest.display()))?;
            }
        }
        Ok(staged)
    }
}

impl Drop for StagedProject {
    fn drop(&mut self) {
        for path in &self.created {
            let _ = std::fs::remove_file(path);
        }
        for (aside, original) in self.moved.iter().rev() {
            if let Err(error) = std::fs::rename(aside, original) {
                // Never drop this silently: the original is still on disk
                // under the aside name.
                warn!(
                    "could not move {} back to {}: {error}",
                    aside.display(),
                    original.display()
                );
            }
        }
    }
}

pub(crate) fn first_line(text: &str) -> String {
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("no output");
    line.trim().to_string()
}

/// Parse KiCad's DRC JSON.
///
/// Deliberately tolerant of a missing or unexpected shape: a report that
/// cannot be understood is an unavailable check, not a clean one, so every
/// failure path here produces a reason rather than empty findings.
#[must_use]
pub fn parse_report(path: &Path) -> Option<DrcReport> {
    let text = std::fs::read_to_string(path).ok()?;
    parse_report_text(&text)
}

/// Parse DRC JSON from text. Split out so it is testable without KiCad.
#[must_use]
pub fn parse_report_text(text: &str) -> Option<DrcReport> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    // A JSON document that is not an object is not a DRC report, even
    // though it parses. Reading it as "no findings" would turn an
    // unreadable report into a clean board.
    if !value.is_object() {
        return None;
    }

    // KiCad keys its sections by category name. Which section an entry
    // came from is what identifies it, because the section is the only
    // reliable discriminator: an unconnected item carries severity `error`
    // in current releases, so severity alone would report every
    // unconnected pad as a rule violation and lose the distinction the
    // counts depend on.
    let mut findings = Vec::new();
    let mut unconnected_items = 0usize;
    let mut unconnected_in_violations = 0usize;

    for key in ["violations", "unconnected_items"] {
        let is_unconnected_section = key == "unconnected_items";
        let Some(items) = value.get(key).and_then(serde_json::Value::as_array) else {
            continue;
        };
        if is_unconnected_section {
            unconnected_items = items.len();
        }
        for item in items {
            let violation_type = item
                .get("type")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown")
                .to_string();
            let severity = item
                .get("severity")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("error")
                .to_string();
            let description = item
                .get("description")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string();
            let nets = item
                .get("nets")
                .and_then(serde_json::Value::as_array)
                .map_or_default(|values| {
                    values
                        .iter()
                        .filter_map(serde_json::Value::as_i64)
                        .collect()
                });
            let references = item
                .get("items")
                .and_then(serde_json::Value::as_array)
                .map_or_default(|values| {
                    values
                        .iter()
                        .filter_map(|v| {
                            v.get("description")
                                .and_then(serde_json::Value::as_str)
                                .and_then(|d| d.split_once(", "))
                                .map(|(reference, _)| reference.to_string())
                        })
                        .collect()
                });
            let mut items_described: Vec<String> = Vec::new();
            for v in item
                .get("items")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(d) = v.get("description").and_then(serde_json::Value::as_str) {
                    // KiCad names both ends of a zone-to-zone link the same.
                    if !items_described.iter().any(|seen| seen == d) {
                        items_described.push(d.to_string());
                    }
                }
            }
            // Mark it by section, not by the severity KiCad happened to
            // write, so `is_blocking` and the counts agree with each other
            // and with what the section actually holds.
            let severity = if is_unconnected_section {
                "unconnected".to_string()
            } else {
                if severity == "unconnected" {
                    unconnected_in_violations += 1;
                }
                severity
            };
            findings.push(DrcFinding {
                violation_type,
                severity,
                description,
                nets,
                references,
                items: items_described,
            });
        }
    }

    // An older release may report unconnected pads inside `violations`
    // with severity `unconnected` rather than in their own section; count
    // those too, so the total is right either way.
    unconnected_items += unconnected_in_violations;

    Some(DrcReport {
        findings,
        unconnected_items,
        unavailable_reason: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn staging_dir(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("synth-drc-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        std::fs::write(dir.join("b.kicad_dru"), "rules").expect("dru");
        std::fs::write(dir.join("b.kicad_pro"), "project").expect("pro");
        dir
    }

    fn read(path: std::path::PathBuf) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    /// `kicad-cli` reads a board's project and custom rules from files that
    /// share the board's name. The candidate board has another name than the
    /// exported one, so the export's rules are staged beside it for the run.
    #[test]
    fn the_exports_rules_are_staged_beside_a_candidate_board() {
        let dir = staging_dir("stage");
        let board = dir.join("b.freerouting.kicad_pcb");
        let staged = StagedProject::stage(&dir, "b", &board).expect("staged");
        assert_eq!(read(dir.join("b.freerouting.kicad_dru")), "rules");
        assert_eq!(read(dir.join("b.freerouting.kicad_pro")), "project");
        drop(staged);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A sidecar left beside the candidate by an earlier run (or by KiCad) must
    /// not decide the rules: this run's export overwrites it, and whatever was
    /// there is put back afterwards. Files that were not there are removed.
    #[test]
    fn a_stale_sidecar_is_overwritten_for_the_run_and_restored_after() {
        let dir = staging_dir("stale");
        std::fs::write(dir.join("b.freerouting.kicad_dru"), "stale rules").unwrap();
        let board = dir.join("b.freerouting.kicad_pcb");

        let staged = StagedProject::stage(&dir, "b", &board).expect("staged");
        assert_eq!(read(dir.join("b.freerouting.kicad_dru")), "rules");
        drop(staged);

        assert_eq!(read(dir.join("b.freerouting.kicad_dru")), "stale rules");
        assert!(!dir.join("b.freerouting.kicad_pro").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Staging must not fail open: if a rules file cannot be put in place, the
    /// run is refused, because the DRC would otherwise use an old sidecar or
    /// KiCad's defaults. Whatever was staged before the failure is undone and
    /// every original is back where it was.
    #[test]
    fn a_failure_part_way_restores_every_original() {
        let dir = staging_dir("blocked");
        std::fs::write(dir.join("b.freerouting.kicad_pro"), "stale project").unwrap();
        // The second file cannot be staged: its export source is unreadable.
        std::fs::remove_file(dir.join("b.kicad_dru")).unwrap();
        std::fs::create_dir(dir.join("b.kicad_dru")).unwrap();
        let board = dir.join("b.freerouting.kicad_pcb");

        assert!(StagedProject::stage(&dir, "b", &board).is_err());

        assert_eq!(read(dir.join("b.freerouting.kicad_pro")), "stale project");
        assert!(!dir.join("b.freerouting.kicad_dru").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An original is moved aside, not deleted, so a run killed mid-way cannot
    /// lose it. If an aside copy is already there, an earlier run died: refuse
    /// rather than overwrite it.
    #[test]
    fn an_aside_copy_left_by_a_dead_run_refuses_the_run() {
        let dir = staging_dir("aside");
        std::fs::write(dir.join("b.freerouting.kicad_dru"), "original").unwrap();
        std::fs::write(
            dir.join("b.freerouting.kicad_dru.synth-aside"),
            "older original",
        )
        .unwrap();
        let board = dir.join("b.freerouting.kicad_pcb");

        assert!(StagedProject::stage(&dir, "b", &board).is_err());

        assert_eq!(read(dir.join("b.freerouting.kicad_dru")), "original");
        assert_eq!(
            read(dir.join("b.freerouting.kicad_dru.synth-aside")),
            "older original"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A symlink sidecar is moved aside as the link, so its target is neither
    /// overwritten during the run nor lost, and the link is back afterwards.
    #[cfg(unix)]
    #[test]
    fn a_symlink_sidecar_is_preserved() {
        let dir = staging_dir("symlink");
        std::fs::write(dir.join("target.dru"), "target rules").unwrap();
        std::os::unix::fs::symlink(dir.join("target.dru"), dir.join("b.freerouting.kicad_dru"))
            .unwrap();
        let board = dir.join("b.freerouting.kicad_pcb");

        let staged = StagedProject::stage(&dir, "b", &board).expect("staged");
        assert_eq!(read(dir.join("b.freerouting.kicad_dru")), "rules");
        assert_eq!(read(dir.join("target.dru")), "target rules");
        drop(staged);

        assert!(
            std::fs::symlink_metadata(dir.join("b.freerouting.kicad_dru"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(read(dir.join("b.freerouting.kicad_dru")), "target rules");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A rules file that cannot even be looked at is not absent: an export
    /// source that is a dangling symlink must refuse the run, not read as
    /// "no rules".
    #[cfg(unix)]
    #[test]
    fn an_unreachable_export_rules_file_refuses_the_run() {
        let dir = staging_dir("dangling");
        std::fs::remove_file(dir.join("b.kicad_dru")).unwrap();
        std::fs::remove_file(dir.join("b.kicad_pro")).unwrap();
        std::os::unix::fs::symlink(dir.join("nowhere"), dir.join("b.kicad_dru")).unwrap();
        std::os::unix::fs::symlink(dir.join("nowhere"), dir.join("b.kicad_pro")).unwrap();
        std::fs::write(dir.join("b.freerouting.kicad_dru"), "stale rules").unwrap();
        let board = dir.join("b.freerouting.kicad_pcb");

        assert!(StagedProject::stage(&dir, "b", &board).is_err());

        assert_eq!(read(dir.join("b.freerouting.kicad_dru")), "stale rules");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn half_an_export_refuses_the_run() {
        let dir = staging_dir("half");
        std::fs::remove_file(dir.join("b.kicad_dru")).unwrap();
        let board = dir.join("b.freerouting.kicad_pcb");
        assert!(StagedProject::stage(&dir, "b", &board).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With no export rules at all there is nothing to stage, but a stale
    /// sidecar beside the candidate must still not decide the rules: it is
    /// hidden for the run and put back after.
    #[test]
    fn without_export_rules_a_stale_sidecar_is_hidden_for_the_run() {
        let dir = staging_dir("none");
        std::fs::remove_file(dir.join("b.kicad_dru")).unwrap();
        std::fs::remove_file(dir.join("b.kicad_pro")).unwrap();
        std::fs::write(dir.join("b.freerouting.kicad_dru"), "stale rules").unwrap();
        let board = dir.join("b.freerouting.kicad_pcb");

        let staged = StagedProject::stage(&dir, "b", &board).expect("nothing to stage");
        assert!(!dir.join("b.freerouting.kicad_dru").exists());
        drop(staged);
        assert_eq!(read(dir.join("b.freerouting.kicad_dru")), "stale rules");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The refusal reaches the caller as an unavailable DRC, never a clean one.
    #[test]
    fn a_staging_failure_makes_the_drc_unavailable_not_clean() {
        let dir = staging_dir("unavailable");
        std::fs::remove_file(dir.join("b.kicad_dru")).unwrap();
        let board = dir.join("b.freerouting.kicad_pcb");
        let mut request =
            RouteRequest::new(&board, &dir, crate::contract::RouterEngine::Freerouting);
        request.stem = "b".to_string();

        let report = run_detailed(&board, &request);

        let reason = report.unavailable_reason.expect("the DRC must not run");
        assert!(reason.contains("could not be put in place"), "{reason}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_clean_report_is_clean() {
        let report =
            parse_report_text(r#"{"violations": [], "unconnected_items": []}"#).expect("parses");
        assert!(report.is_clean());
        assert_eq!(report.counts(), synth_drc::DrcCounts::default());
    }

    #[test]
    fn an_error_blocks_and_a_warning_does_not() {
        let report = parse_report_text(
            r#"{"violations": [
                {"type": "clearance", "severity": "error", "description": "too close"},
                {"type": "silk_over_copper", "severity": "warning", "description": "overlap"}
            ]}"#,
        )
        .expect("parses");
        assert!(!report.is_clean());
        assert_eq!(report.counts().errors, 1);
        assert_eq!(report.counts().warnings, 1);
        assert_eq!(report.blocking_reasons().len(), 1);
        assert!(report.blocking_reasons()[0].contains("too close"));
    }

    #[test]
    fn an_unconnected_section_is_counted_as_unconnected_not_as_a_violation() {
        // KiCad gives an unconnected pad severity `error` inside its own
        // section. Reading severity alone would count each one as a rule
        // violation, so the two counts disagree with the report and the
        // operator is told to fix a clearance problem they do not have.
        let report = parse_report_text(
            r#"{"violations": [],
               "unconnected_items": [
                 {"type": "unconnected_items", "severity": "error", "description": "Missing connection"},
                 {"type": "unconnected_items", "severity": "error", "description": "Missing connection"}
               ]}"#,
        )
        .expect("parses");
        assert_eq!(report.unconnected_items, 2);
        assert_eq!(report.counts().errors, 0, "not rule violations");
        assert_eq!(report.counts().unconnected, 2);
        assert_eq!(report.counts().blocking_count(), 2);
        assert!(!report.is_clean(), "an unconnected pad still blocks");
    }

    #[test]
    fn a_zone_listed_against_itself_at_one_point_is_still_an_open_net() {
        // KiCad lists a zone against itself when two of its fill islands that
        // both reach pads are not joined. The UUID and the position being the
        // same says nothing about the other layers: the usb-uart board had a
        // real GND split that reported exactly this pair. It must block.
        let report = parse_report_text(
            r#"{"violations": [],
               "unconnected_items": [
                 {"type": "unconnected_items", "severity": "error",
                  "description": "Missing connection between items",
                  "items": [
                    {"description": "Zone [GND] on F.Cu, priority 1", "uuid": "z-1",
                     "pos": {"x": 2.05, "y": -0.06}},
                    {"description": "Zone [GND] on F.Cu, priority 1", "uuid": "z-1",
                     "pos": {"x": 2.05, "y": -0.06}}
                  ]}
               ]}"#,
        )
        .expect("parses");
        assert_eq!(report.unconnected_items, 1);
        assert_eq!(report.counts().unconnected, 1);
        assert_eq!(report.counts().blocking_count(), 1);
        assert!(!report.is_clean());
    }

    #[test]
    fn an_unconnected_item_is_not_also_counted_as_a_warning() {
        // It is reported once, in the unconnected column. Counting it in the
        // warning column too makes one pad appear in the same summary line
        // twice, and the total no longer matches the number of pads.
        let report = parse_report_text(
            r#"{"violations": [
                 {"type": "silk_over_copper", "severity": "warning", "description": "overlap"}
               ],
               "unconnected_items": [
                 {"type": "unconnected_items", "severity": "error", "description": "Missing connection"},
                 {"type": "unconnected_items", "severity": "error", "description": "Missing connection"}
               ]}"#,
        )
        .expect("parses");
        assert_eq!(report.counts().warnings, 1, "just the real warning");
        assert_eq!(report.counts().unconnected, 2);
    }

    #[test]
    fn a_violation_and_unconnected_items_are_counted_separately() {
        let report = parse_report_text(
            r#"{"violations": [{"type": "clearance", "severity": "error",
                                "description": "too close"}],
               "unconnected_items": [
                 {"type": "unconnected_items", "severity": "error", "description": "Missing connection"}
               ]}"#,
        )
        .expect("parses");
        assert_eq!(report.counts().errors, 1);
        assert_eq!(report.counts().unconnected, 1);
        assert_eq!(report.blocking_reasons().len(), 2);
    }

    #[test]
    fn an_unconnected_item_blocks() {
        let report = parse_report_text(
            r#"{"violations": [{"type": "unconnected_items", "severity": "unconnected",
               "description": "Pad not connected"}]}"#,
        )
        .expect("parses");
        assert_eq!(report.unconnected_items, 1);
        assert_eq!(report.counts().unconnected, 1);
        assert_eq!(report.counts().blocking_count(), 1);
        assert!(!report.is_clean());
    }

    fn finding(kind: &str, items: &[&str]) -> DrcFinding {
        DrcFinding {
            violation_type: kind.to_string(),
            severity: "error".to_string(),
            description: String::new(),
            nets: Vec::new(),
            references: Vec::new(),
            items: items.iter().map(ToString::to_string).collect(),
        }
    }

    #[test]
    fn a_finding_the_author_overrode_does_not_block_and_the_next_one_does() {
        let mut report = DrcReport {
            findings: vec![
                finding("courtyards_overlap", &["Footprint J601", "Footprint J1"]),
                finding(
                    "pth_inside_courtyard",
                    &["PTH pad 5 [GND] of J2", "Footprint D2"],
                ),
                // The same parts, another finding: not what was accepted.
                finding(
                    "clearance",
                    &["Pad 1 [GND] of J1 on F.Cu", "Pad 2 [VBUS] of J601 on F.Cu"],
                ),
                // The same finding, other parts.
                finding("courtyards_overlap", &["Footprint J1", "Footprint H102"]),
            ],
            unconnected_items: 0,
            unavailable_reason: None,
        };
        let accepted = |code: &str, parts: &[&str]| crate::contract::OverriddenFinding {
            code: code.to_string(),
            parts: parts.iter().map(ToString::to_string).collect(),
            at_least_nm: None,
        };
        report.accept(
            &[
                accepted("courtyards_overlap", &["J1", "J601"]),
                accepted("pth_inside_courtyard", &["D2", "J2"]),
                // A clearance between two parts is nobody's to accept.
                accepted("clearance", &["J1", "J601"]),
            ],
            Some(127_000),
        );
        assert_eq!(report.overridden(), 2);
        let counts = report.counts();
        assert_eq!((counts.errors, counts.warnings), (2, 0));
        assert!(report.findings[2].is_blocking() && report.findings[3].is_blocking());
    }

    /// Copper under a limit the design states for itself is accepted down to
    /// the size its override names, for that finding only, and no further.
    #[test]
    fn copper_under_the_designs_own_limit_is_accepted_down_to_the_size_named() {
        let limit = |code: &str, description: &str| DrcFinding {
            description: description.to_string(),
            ..finding(code, &["Via [GND] on F.Cu - B.Cu"])
        };
        let mut report = DrcReport {
            findings: vec![
                limit(
                    "drill_out_of_range",
                    "Drill out of range (board setup constraints min hole 0.3000 mm; actual 0.2000 mm)",
                ),
                // Smaller than the owner accepted.
                limit(
                    "drill_out_of_range",
                    "Drill out of range (board setup constraints min hole 0.3000 mm; actual 0.1500 mm)",
                ),
                // Another limit, which nobody accepted.
                limit(
                    "annular_width",
                    "Annular width (board setup constraints min annular width 0.1500 mm; actual 0.1000 mm)",
                ),
                DrcFinding {
                    description: "Annular width (board setup constraints min annular width 0.1500 mm; actual 0.0800 mm)".into(),
                    ..finding("annular_width", &["PTH pad 5 [GND] of J2 on F.Cu"])
                },
                limit(
                    "track_width",
                    "Track width (board setup constraints min width 0.1500 mm; actual 0.1000 mm)",
                ),
                // A size that cannot be read is not accepted.
                limit("track_width", "Track width (no figure)"),
            ],
            unconnected_items: 0,
            unavailable_reason: None,
        };
        let accepted =
            |code: &str, limit: &str, at_least_nm: i64| crate::contract::OverriddenFinding {
                code: code.to_string(),
                parts: vec![limit.to_string()],
                at_least_nm: Some(at_least_nm),
            };
        report.accept(
            &[
                accepted("drill_out_of_range", "min_drill", 200_000),
                accepted("track_width", "min_trace_width", 100_000),
                accepted("annular_width", "min_pth_annular_ring", 80_000),
                // An override between parts never accepts a limit finding.
                crate::contract::OverriddenFinding {
                    code: "annular_width".to_string(),
                    parts: vec![],
                    at_least_nm: None,
                },
            ],
            Some(127_000),
        );
        let overridden: Vec<bool> = report
            .findings
            .iter()
            .map(|f| f.severity == OVERRIDDEN)
            .collect();
        assert_eq!(overridden, [true, false, false, true, true, false]);
        assert_eq!(report.counts().errors, 3);
    }

    fn gap(actual: &str, items: &[&str]) -> DrcFinding {
        DrcFinding {
            description: format!(
                "Clearance violation (netclass 'pwrhi' clearance 0.2500 mm; actual {actual} mm)"
            ),
            ..finding("clearance", items)
        }
    }

    #[test]
    fn a_pad_at_the_edge_and_the_mask_between_two_pads_can_be_accepted() {
        let accept = |code: &str, parts: &[&str]| crate::contract::OverriddenFinding {
            code: code.to_string(),
            parts: parts.iter().map(|p| (*p).to_string()).collect(),
            at_least_nm: None,
        };
        let finding = |kind: &str, actual: &str, items: &[&str]| DrcFinding {
            violation_type: kind.to_string(),
            ..gap(actual, items)
        };
        let (edge, mask) = ("copper_edge_clearance", "solder_mask_bridge");
        let cut = "Segment on Edge.Cuts";
        let mut report = DrcReport {
            findings: vec![
                finding(edge, "0.1000", &[cut, "Pad 0 [GND] of J1 on F.Cu"]),
                finding(
                    mask,
                    "0.0000",
                    &["Pad 1 [DM] of R58 on F.Cu", "Pad 1 [DP] of R57 on F.Cu"],
                ),
                // The edge cuts the copper, another part's pad, and copper
                // that was routed or poured: none of them is accepted.
                finding(edge, "0.0000", &[cut, "Pad 0 [GND] of J1 on F.Cu"]),
                finding(edge, "0.1000", &[cut, "Pad 1 [GND] of J2 on F.Cu"]),
                finding(edge, "0.1000", &[cut, "Track [GND] on F.Cu, length 1 mm"]),
                finding(edge, "0.1000", &[cut, "Via [GND] on F.Cu - B.Cu"]),
                finding(edge, "0.1000", &[cut, "Zone [GND] on F.Cu, priority 1"]),
                finding(
                    mask,
                    "0.0000",
                    &["Pad 2 [A] of R58 on F.Cu", "Pad 2 [B] of R57 on F.Cu"],
                ),
                finding(
                    mask,
                    "0.0000",
                    &[
                        "Pad 1 [DM] of R58 on F.Cu",
                        "Track [DP] on F.Cu, length 1 mm",
                    ],
                ),
            ],
            unconnected_items: 0,
            unavailable_reason: None,
        };
        report.accept(
            &[accept(edge, &["J1"]), accept(mask, &["R57.1", "R58.1"])],
            Some(127_000),
        );
        let kept: Vec<bool> = report
            .findings
            .iter()
            .map(DrcFinding::is_blocking)
            .collect();
        assert_eq!(kept[..2], [false, false]);
        let listed = report.accepted();
        assert_eq!(listed.len(), 2, "{listed:?}");
        assert!(listed[0].starts_with("accepted by override: copper_edge_clearance"));
        assert!(kept[2..].iter().all(|blocks| *blocks), "{kept:?}");
    }

    #[test]
    fn a_pad_at_its_own_parts_bare_hole_can_be_accepted_and_nothing_else_there() {
        let code = synth_validate::OWN_HOLE_CODE;
        let hole = "NPTH pad of H5";
        let near = |items: &[&str]| DrcFinding {
            violation_type: code.to_string(),
            ..gap("0.0000", items)
        };
        let mut report = DrcReport {
            findings: vec![
                near(&["Pad 1 [GND] of H5 on F.Cu", hole]),
                near(&["Pad 1 [GND] of H6 on F.Cu", hole]),
                near(&["Track [GND] on F.Cu, length 1 mm", hole]),
                near(&["Zone [GND] on F.Cu, priority 1", hole]),
                near(&["Pad 1 [GND] of H5 on F.Cu", "PTH pad 2 [A] of H5"]),
            ],
            unconnected_items: 0,
            unavailable_reason: None,
        };
        let accepted = crate::contract::OverriddenFinding {
            code: code.to_string(),
            parts: vec!["H5".to_string()],
            at_least_nm: None,
        };
        report.accept(&[accepted], Some(127_000));
        let blocks: Vec<bool> = report
            .findings
            .iter()
            .map(DrcFinding::is_blocking)
            .collect();
        assert_eq!(blocks, [false, true, true, true, true]);
    }

    #[test]
    fn a_closed_jumper_is_accepted_only_between_its_own_copper_pads_and_window() {
        let lines = [
            ("clearance", vec!["RP1.1", "RP1"]),
            ("shorting_items", vec!["RP1", "RP1.2"]),
            ("solder_mask_bridge", vec!["RP1", "+1V1"]),
        ];
        let accepted: Vec<_> = lines
            .iter()
            .map(|(code, parts)| crate::contract::OverriddenFinding {
                code: (*code).to_string(),
                parts: parts.iter().map(|p| (*p).to_string()).collect(),
                at_least_nm: None,
            })
            .collect();
        let finding = |kind: &str, items: &[&str]| DrcFinding {
            violation_type: kind.to_string(),
            ..gap("0.0000", items)
        };
        let own = "Polygon [<no net>] of RP1 on B.Cu";
        let mut report = DrcReport {
            findings: vec![
                finding("clearance", &["Pad 1 [/P1V1] of RP1 on B.Cu", own]),
                finding("shorting_items", &[own, "Pad 2 [+1V1] of RP1 on B.Cu"]),
                finding(
                    "solder_mask_bridge",
                    &[
                        "Segment of RP1 on B.Mask",
                        "Track [+1V1] on B.Cu, length 0.4 mm",
                    ],
                ),
                // KiCad reports the window against the jumper's own pad too.
                finding(
                    "solder_mask_bridge",
                    &["Rectangle of RP1 on F.Mask", "Pad 2 [+1V1] of RP1 on F.Cu"],
                ),
                // A pad on another net is not accepted by this net's waiver.
                finding(
                    "solder_mask_bridge",
                    &["Rectangle of RP1 on F.Mask", "Pad 1 [GND] of RP1 on F.Cu"],
                ),
                // Another pad, a track, another part's copper, a track of
                // another net, and a zone: none of them is named.
                finding("clearance", &["Pad 2 [+1V1] of RP1 on B.Cu", own]),
                finding("clearance", &["Track [GND] on B.Cu, length 1 mm", own]),
                finding(
                    "shorting_items",
                    &[
                        "Pad 2 [+1V1] of RP1 on B.Cu",
                        "Polygon [<no net>] of RP2 on B.Cu",
                    ],
                ),
                finding(
                    "shorting_items",
                    &[
                        "Pad 2 [+1V1] of RP1 on B.Cu",
                        "Track [GND] on B.Cu, length 1 mm",
                    ],
                ),
                finding(
                    "solder_mask_bridge",
                    &[
                        "Segment of RP1 on B.Mask",
                        "Track [GND] on B.Cu, length 0.4 mm",
                    ],
                ),
                finding(
                    "solder_mask_bridge",
                    &[
                        "Segment of RP1 on B.Mask",
                        "Zone [+1V1] on B.Cu, priority 1",
                    ],
                ),
                finding(
                    "solder_mask_bridge",
                    &["Rectangle of RP1 on F.Mask", "Pad 2 [+1V1] of RP2 on F.Cu"],
                ),
            ],
            unconnected_items: 0,
            unavailable_reason: None,
        };
        report.accept(&accepted, Some(127_000));
        assert_eq!(report.overridden(), 4);
        let kept: Vec<bool> = report
            .findings
            .iter()
            .map(DrcFinding::is_blocking)
            .collect();
        assert_eq!(
            kept,
            [
                false, false, false, false, true, true, true, true, true, true, true, true
            ]
        );
    }

    #[test]
    fn a_pad_gap_the_manufacturer_can_make_is_the_only_clearance_accepted() {
        let socket = crate::contract::OverriddenFinding {
            code: "clearance".to_string(),
            parts: vec!["J15.A1_B12".to_string(), "J15.A4_B9".to_string()],
            at_least_nm: None,
        };
        let report = |actual: &str, floor: Option<i64>| {
            let mut report = DrcReport {
                findings: vec![
                    gap(
                        actual,
                        &[
                            "Pad A4_B9 [VBUS] of J15 on F.Cu",
                            "Pad A1_B12 [GND] of J15 on F.Cu",
                        ],
                    ),
                    // Other pads of the part, a track, and a pad of another part.
                    gap(
                        actual,
                        &[
                            "Pad B5 [/CC2] of J15 on F.Cu",
                            "Pad B4_A9 [VBUS] of J15 on F.Cu",
                        ],
                    ),
                    gap(
                        actual,
                        &[
                            "Pad A4_B9 [VBUS] of J15 on F.Cu",
                            "Track [/CC1] on F.Cu, length 0.3889 mm",
                        ],
                    ),
                    gap(
                        actual,
                        &[
                            "Pad A4_B9 [VBUS] of J15 on F.Cu",
                            "Pad A1_B12 [GND] of J16 on F.Cu",
                        ],
                    ),
                ],
                unconnected_items: 0,
                unavailable_reason: None,
            };
            report.accept(std::slice::from_ref(&socket), floor);
            report.overridden()
        };
        assert_eq!(report("0.2000", Some(127_000)), 1);
        // Closer than the manufacturer makes: a board that cannot be built.
        assert_eq!(report("0.1000", Some(127_000)), 0);
        // The manufacturer's figure unknown: nothing is accepted.
        assert_eq!(report("0.2000", None), 0);
    }

    #[test]
    fn nets_and_references_are_carried_through() {
        // Without attribution a routed-board finding cannot be traced back
        // to a net or a part, which is what makes it actionable.
        let report = parse_report_text(
            r#"{"violations": [{"type": "clearance", "severity": "error",
                "description": "Net conflict", "nets": [3, 4],
                "items": [{"description": "U1, pin 3"}, {"description": "R2, pin 1"}]}]}"#,
        )
        .expect("parses");
        assert_eq!(report.findings[0].nets, vec![3, 4]);
        assert_eq!(report.findings[0].references, vec!["U1", "R2"]);
    }

    #[test]
    fn a_report_that_cannot_be_read_is_unavailable_rather_than_clean() {
        // The distinction the whole module exists to preserve.
        assert!(parse_report_text("not json").is_none());
        assert!(parse_report_text("[]").is_none());
        assert!(!DrcReport::default().is_clean());
    }

    #[test]
    fn an_unavailable_check_reports_its_reason_as_a_blocker() {
        let report = DrcReport {
            unavailable_reason: Some("kicad-cli pcb drc could not be run".to_string()),
            ..DrcReport::default()
        };
        assert!(!report.is_clean());
        assert_eq!(report.blocking_reasons().len(), 1);
        assert!(report.blocking_reasons()[0].contains("could not be run"));
    }

    #[test]
    fn a_missing_severity_is_treated_as_blocking() {
        // Defaulting to "error" is the fail-closed choice: an unlabelled
        // finding must not be assumed harmless.
        let report = parse_report_text(
            r#"{"violations": [{"type": "mystery", "description": "no severity"}]}"#,
        )
        .expect("parses");
        assert!(report.findings[0].is_blocking());
    }
}
