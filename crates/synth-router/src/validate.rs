// SPDX-License-Identifier: Apache-2.0

//! Independent validation of a routed board.
//!
//! A router's exit code is a claim. This module is the check on that
//! claim, and it is deliberately built so the router cannot satisfy it by
//! reporting well:
//!
//! - **Topology** is compared against the baseline the router was given,
//!   read from the file. A router that dropped a footprint, renamed a net,
//!   or lost the board outline fails even if it exited `0`.
//! - **Connectivity** is re-derived from copper geometry with union-find
//!   over pads, tracks, and vias. The router's own "connected nets" count
//!   is recorded for provenance but never used as the verdict.
//! - **DRC** is `kicad-cli pcb drc` against the resolved profile, with
//!   zones refilled. A DRC that could not run is reported as unavailable,
//!   which is *not* a pass.
//!
//! The verdict is fail-closed. Anything blocking, or any required check
//! that could not be performed, means the candidate is not
//! fabrication-ready, and no amount of router-reported success changes
//! that.

// The distance helpers below convert i64 nanometres to f64 before
// squaring. Board geometry spans at most ~1e9 nm, roughly six orders of
// magnitude under f64's 52-bit mantissa, so the conversion is exact.
#![allow(clippy::cast_precision_loss)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use synth_drc::edge_index::EdgeIndex;

use crate::contract::{FabricationPolicy, RouteRequest};
use crate::pcb_read::{Pad, PcbBoard, Point, Segment, entry_is_copper};
/// Distance tolerance, in nanometres, for copper that is *meant* to touch.
///
/// Routers round to four decimal places when they write coordinates, so
/// two shapes that meet exactly on paper routinely miss by a few hundred
/// nanometres. This tolerance absorbs that rounding and nothing more —
/// a real gap is measured in millimetres.
const TOUCH_TOLERANCE_NM: i64 = 2_000;

/// What the candidate board lost or gained relative to its baseline.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TopologyReport {
    /// Footprints present in the baseline but absent from the candidate.
    pub missing_footprints: Vec<String>,
    /// Footprints present in the candidate but absent from the baseline.
    pub extra_footprints: Vec<String>,
    /// Nets declared in the baseline but absent from the candidate.
    pub missing_nets: Vec<String>,
    /// Copper layers declared in the baseline but absent from the
    /// candidate. Losing a layer silently changes the stackup.
    pub missing_layers: Vec<String>,
    /// Pads present in the baseline but absent from the candidate, as
    /// `REF.PAD` identifiers.
    pub missing_pads: Vec<String>,
    /// Pads whose net assignment changed.
    pub renet_pads: Vec<String>,
    /// Footprints that are no longer their library footprint moved, turned
    /// or flipped: redrawn pads, a swapped footprint, a mirror on the wrong
    /// side. One reason per footprint, naming it.
    #[serde(default)]
    pub changed_footprints: Vec<String>,
    /// Locked tracks and vias of the baseline that the candidate moved,
    /// resized, put on another net or dropped.
    #[serde(default)]
    pub lost_locked_copper: Vec<String>,
    /// `true` when the board outline survived.
    pub outline_present: bool,
}

impl TopologyReport {
    /// Every topological defect, as human-readable reasons.
    #[must_use]
    pub fn blocking_reasons(&self) -> Vec<String> {
        let mut reasons = Vec::new();
        for footprint in &self.missing_footprints {
            reasons.push(format!(
                "footprint {footprint} is missing from the routed board"
            ));
        }
        for footprint in &self.extra_footprints {
            reasons.push(format!(
                "footprint {footprint} appears on the routed board but not in the baseline"
            ));
        }
        for net in &self.missing_nets {
            reasons.push(format!("net {net} is missing from the routed board"));
        }
        for layer in &self.missing_layers {
            reasons.push(format!(
                "copper layer {layer} is missing from the routed board"
            ));
        }
        for pad in &self.missing_pads {
            reasons.push(format!("pad {pad} is missing from the routed board"));
        }
        for pad in &self.renet_pads {
            reasons.push(format!(
                "pad {pad} changed net between baseline and routed board"
            ));
        }
        reasons.extend(self.changed_footprints.iter().cloned());
        for copper in &self.lost_locked_copper {
            reasons.push(format!(
                "the locked {copper} is not on the routed board as the design fixed it"
            ));
        }
        if !self.outline_present {
            reasons.push("the routed board has no board outline".to_string());
        }
        reasons
    }

    /// Whether the candidate is topologically faithful to its baseline.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.blocking_reasons().is_empty()
    }
}

/// One pad that is not electrically joined to the rest of its net.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpenConnection {
    /// Net name.
    pub net: String,
    /// The pad on the smaller side of the split.
    pub pad: String,
    /// How many pads share this pad's copper island.
    pub island_size: usize,
    /// Total pads the net requires.
    pub pad_count: usize,
}

/// Connectivity re-derived from copper.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ConnectivityReport {
    /// Nets whose pads all share one copper island.
    pub connected_nets: usize,
    /// Nets split across more than one copper island.
    pub open_nets: usize,
    /// Per-net detail for every open net.
    pub open: Vec<OpenConnection>,
    /// Pads with no net at all.
    pub unconnected_pads: Vec<String>,
    /// Vias landing inside a pad of their own net, which the fabrication
    /// policy may forbid.
    pub via_in_pad: Vec<String>,
    /// Vias whose drill is thinner than the policy allows.
    pub undersized_vias: Vec<String>,
    /// Vias whose annular ring is thinner than the policy allows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub undersized_annular: Vec<String>,
    /// Tracks thinner than the policy allows.
    pub undersized_tracks: Vec<String>,
    /// Signal tracks with no reference-plane copper under them (a plane split).
    /// Advisory: geometry alone cannot say whether the split matters.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plane_splits: Vec<String>,
    /// The poured plane copper itself, per net and layer, so a reader of
    /// [`Self::plane_splits`] can see the pour exists and how much of it there
    /// is. Without it, a list of tracks over gaps reads as "there is no pour".
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reference_planes: Vec<PlaneCoverage>,
}

/// How much copper one plane net poured on one layer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaneCoverage {
    /// The plane's net, e.g. `GND`.
    pub net: String,
    /// The copper layer, e.g. `B.Cu`.
    pub layer: String,
    /// Filled copper area, in square millimetres, from the zone fill.
    pub filled_mm2: f64,
}

impl ConnectivityReport {
    /// Whether every net is fully joined and nothing violates policy.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.open_nets == 0
            && self.unconnected_pads.is_empty()
            && self.via_in_pad.is_empty()
            && self.undersized_vias.is_empty()
            && self.undersized_annular.is_empty()
            && self.undersized_tracks.is_empty()
    }

    /// [`Self::blocking_reasons`], except that a via inside a pad is not a
    /// reason when `policy` approves via-in-pad.
    #[must_use]
    pub fn blocking_reasons_under(&self, policy: &FabricationPolicy) -> Vec<String> {
        let mut report = self.clone();
        if policy.allow_via_in_pad {
            report.via_in_pad.clear();
        }
        report.blocking_reasons()
    }

    /// Every connectivity finding, as reasons.
    #[must_use]
    pub fn blocking_reasons(&self) -> Vec<String> {
        let mut reasons = Vec::new();
        for open in &self.open {
            reasons.push(format!(
                "net {} is not fully connected: pad {} reaches only {} of {} pads",
                open.net, open.pad, open.island_size, open.pad_count
            ));
        }
        for pad in &self.unconnected_pads {
            reasons.push(format!("pad {pad} carries no net"));
        }
        for via in &self.via_in_pad {
            reasons.push(format!(
                "via {via} is inside a pad and via-in-pad is not approved"
            ));
        }
        for via in &self.undersized_vias {
            reasons.push(format!("via {via} is below the fabrication minimum drill"));
        }
        for via in &self.undersized_annular {
            reasons.push(format!(
                "via {via} has an annular ring below the fabrication minimum"
            ));
        }
        for track in &self.undersized_tracks {
            reasons.push(format!(
                "track {track} is below the fabrication minimum width"
            ));
        }
        reasons
    }
}

/// The verdict on a candidate board.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FabricationVerdict {
    /// True only when every required check ran and found nothing
    /// blocking. Fail-closed: an unavailable check yields `false`.
    pub fabrication_ready: bool,
    /// Reasons the candidate is not fabrication-ready.
    pub blocking_reasons: Vec<String>,
    /// KiCad DRC counts for the board the verdict was decided on.
    ///
    /// `None` means DRC could not be performed, which is not a clean result:
    /// that case is also recorded in `unavailable_checks`, so a `routed`
    /// verdict always has counts here.
    pub kicad_drc: Option<crate::result::DrcCounts>,

    /// Checks that could not be performed. Their absence is itself a
    /// reason not to call the board ready.
    #[serde(default)]
    pub unavailable_checks: Vec<String>,
    /// Findings listed for the review that do not hold the board back: a layer
    /// change on a slow net with no room for a ground return via.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub advisories: Vec<String>,
    pub topology: TopologyReport,
    pub connectivity: ConnectivityReport,
}

impl FabricationVerdict {
    /// A verdict that is clean and ready. Used by tests and by callers
    /// that have already validated their input.
    #[must_use]
    pub fn ready() -> Self {
        Self {
            fabrication_ready: true,
            ..Self::default()
        }
    }

    /// A neutral verdict, for constructing test fixtures.
    #[must_use]
    pub fn synthetic() -> Self {
        Self::default()
    }

    /// How many blocking findings stand in the way of fabrication.
    #[must_use]
    pub fn blocking_count(&self) -> usize {
        self.blocking_reasons.len() + self.unavailable_checks.len()
    }

    /// Whether anything blocking was found.
    ///
    /// Distinct from [`FabricationVerdict::fabrication_ready`]: this asks
    /// "did a check find a problem", which is false when a check could
    /// not run at all. That difference is what makes a board with
    /// copper-but-no-verification land in *review* rather than *failed*.
    #[must_use]
    pub fn has_blocking_findings(&self) -> bool {
        !self.blocking_reasons.is_empty()
    }
}

/// Read a board, tolerating absence.
///
/// A missing file is a required check that could not be performed, which
/// is not a pass. Returning the reason rather than a default verdict is
/// what keeps that distinction visible.
fn read_board(path: &std::path::Path) -> Result<PcbBoard, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("{} could not be read: {e}", path.display()))?;
    PcbBoard::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Validate the candidate at `request.candidate_path()` against the
/// baseline it was routed from.
///
/// Both boards are read from disk. Nothing here consults the router's
/// summary, which is the point: the router is the thing being checked.
#[must_use]
pub fn validate_candidate(
    request: &RouteRequest,
    candidate: &crate::freerouting::Candidate,
) -> FabricationVerdict {
    validate_paths(request, &request.baseline_path(), &candidate.candidate_path)
}

/// Validate the board at `candidate_path` against the board at
/// `baseline_path`, independently of who produced either.
///
/// [`validate_candidate`] is the router's entry point; an importer that
/// merged its own copper calls this directly, so imported copper faces the
/// same topology, connectivity and DRC checks as an engine's output.
pub fn validate_paths(
    request: &RouteRequest,
    baseline_path: &Path,
    candidate_path: &Path,
) -> FabricationVerdict {
    let mut verdict = FabricationVerdict::default();

    let baseline = match read_board(baseline_path) {
        Ok(board) => board,
        Err(detail) => {
            verdict
                .unavailable_checks
                .push(format!("baseline topology: {detail}"));
            return verdict;
        }
    };
    let routed = match read_board(candidate_path) {
        Ok(board) => board,
        Err(detail) => {
            verdict
                .unavailable_checks
                .push(format!("routed board topology: {detail}"));
            return verdict;
        }
    };

    verdict.topology = compare_topology(&baseline, &routed);
    verdict.connectivity = check_connectivity(&routed, &request.policy);
    // A pad with no net is only the router's fault if it *had* one in the
    // baseline. A design that leaves a pin unassigned has nothing for a
    // router to have dropped, and counting it would fail every export of such
    // a design for a condition KiCad DRC — the authority on unconnected pads,
    // and the check that does run here — accepts.
    verdict.connectivity.unconnected_pads.retain(|pad| {
        baseline
            .pads()
            .find(|p| p.id() == *pad)
            .and_then(|p| p.net)
            .is_some_and(|net| net != 0)
    });

    let mut blocking = Vec::new();
    blocking.extend(verdict.topology.blocking_reasons());
    blocking.extend(verdict.connectivity.blocking_reasons_under(&request.policy));
    verdict.blocking_reasons = blocking;

    // KiCad DRC is the last required check. A DRC that could not run
    // leaves the board in review, never in `Routed`.
    //
    // The counts are kept on the verdict so the run record reports the same
    // DRC the verdict was decided on. Re-deriving them later would be a
    // second run over the same board, which can disagree if the board
    // changed in between — and would let the summary say `kicad_drc: null`
    // beside a verdict of `routed`.
    let mut drc = crate::drc::run_detailed(candidate_path, request);
    // What the author accepted with `override` does not hold the board back.
    drc.accept(&request.overrides, request.clearance_floor_nm);
    let counts = if drc.unavailable_reason.is_some() {
        None
    } else {
        Some(drc.counts())
    };
    verdict.kicad_drc = counts.map(Into::into);
    match &counts {
        Some(counts) => {
            if counts.blocking_count() > 0 {
                // One reason, not one per finding: the blocking count is the
                // number of reasons, so listing each would inflate it. The
                // findings go in the text, because a bare count leaves the
                // caller no way to tell a clearance from a short.
                verdict
                    .blocking_reasons
                    .push(drc_reason(&drc, counts.blocking_count()));
            }
        }
        None => verdict.unavailable_checks.push(
            "kicad-cli pcb drc could not be run; an unperformed DRC is not a clean DRC".to_string(),
        ),
    }

    verdict.fabrication_ready = verdict.blocking_count() == 0;
    verdict
}

/// Most findings named in the DRC reason before the rest are summarised.
const DRC_REASON_FINDINGS: usize = 8;

/// The single blocking reason for a DRC that found errors: the count, then each
/// finding's type, description and parts.
fn drc_reason(report: &crate::drc::DrcReport, blocking: usize) -> String {
    // Unconnected items count toward the blocking total but are not blocking
    // findings, so they are named here too.
    let mut named: Vec<String> = report
        .findings
        .iter()
        .filter(|f| f.is_blocking() || f.severity == "unconnected")
        .take(DRC_REASON_FINDINGS)
        .map(|f| {
            let who = if f.items.is_empty() {
                f.references.join(", ")
            } else {
                f.items.join(" / ")
            };
            if who.is_empty() {
                format!("{}: {}", f.violation_type, f.description)
            } else {
                format!("{}: {} ({who})", f.violation_type, f.description)
            }
        })
        .collect();
    if blocking > named.len() {
        named.push(format!("and {} more", blocking - named.len()));
    }
    format!(
        "kicad-cli pcb drc reported {blocking} blocking violation(s): {}",
        named.join("; ")
    )
}

/// Compare a routed board against the baseline it was routed from.
///
/// The baseline is the contract: a router may add copper freely, but it
/// may not remove a footprint, a pad, a net, a layer, or the outline.
#[must_use]
pub fn compare_topology(baseline: &PcbBoard, routed: &PcbBoard) -> TopologyReport {
    let baseline_refs: BTreeSet<&String> =
        baseline.footprints.iter().map(|f| &f.reference).collect();
    let routed_refs: BTreeSet<&String> = routed.footprints.iter().map(|f| &f.reference).collect();

    let mut missing_footprints: Vec<String> = baseline_refs
        .difference(&routed_refs)
        .map(|r| (*r).clone())
        .collect();
    let mut extra_footprints: Vec<String> = routed_refs
        .difference(&baseline_refs)
        .map(|r| (*r).clone())
        .collect();
    missing_footprints.sort();
    extra_footprints.sort();

    let baseline_nets = baseline.net_names();
    let routed_nets = routed.net_names();
    let mut missing_nets: Vec<String> = baseline_nets.difference(&routed_nets).cloned().collect();
    missing_nets.sort();

    let baseline_layers: BTreeSet<String> = baseline.copper_layers().into_iter().collect();
    let routed_layers: BTreeSet<String> = routed.copper_layers().into_iter().collect();
    let mut missing_layers: Vec<String> = baseline_layers
        .difference(&routed_layers)
        .cloned()
        .collect();
    missing_layers.sort();

    // Pad-level comparison, keyed by `REF.PAD` so a pad that moved nets
    // under the same designator is caught rather than passing as
    // "still present".
    //
    // A pad's net is compared by *name*, not by numeric code. The code is
    // only meaningful within one file: an engine that writes a board without
    // a net table (KiCadRoutingTools does) numbers its nets by whatever order
    // the names fall in, so an unchanged net can carry a different code in
    // the candidate than in the baseline. Comparing codes would then report
    // every pad as renetted.
    let baseline_nets = baseline.nets.clone();
    let routed_nets = routed.nets.clone();
    let name_of = |table: &BTreeMap<u32, String>, code: Option<u32>| {
        code.and_then(|c| table.get(&c).cloned())
    };

    let baseline_pads: BTreeMap<String, Option<String>> = baseline
        .pads()
        .filter(|p| p.net.is_some_and(|n| n != 0))
        .map(|p| (p.id(), name_of(&baseline_nets, p.net)))
        .collect();
    let routed_pads: BTreeMap<String, Option<String>> = routed
        .pads()
        .filter(|p| p.net.is_some_and(|n| n != 0))
        .map(|p| (p.id(), name_of(&routed_nets, p.net)))
        .collect();

    let mut missing_pads: Vec<String> = baseline_pads
        .keys()
        .filter(|id| !routed_pads.contains_key(*id))
        .cloned()
        .collect();
    missing_pads.sort();

    let mut renet_pads: Vec<String> = baseline_pads
        .iter()
        .filter_map(|(id, net)| {
            let routed_net = routed_pads.get(id)?;
            (routed_net != net).then(|| id.clone())
        })
        .collect();
    renet_pads.sort();

    TopologyReport {
        missing_footprints,
        extra_footprints,
        missing_nets,
        missing_layers,
        missing_pads,
        renet_pads,
        changed_footprints: crate::footprint_identity::changed_footprints(baseline, routed),
        lost_locked_copper: lost_locked_copper(baseline, routed),
        outline_present: !routed.edge_cuts.is_empty(),
    }
}

/// The locked tracks and vias of `baseline` that `routed` does not have as they
/// were. A board can pass every other check without them, but the design put
/// them there on purpose. A router may cut a locked track into pieces.
fn lost_locked_copper(baseline: &PcbBoard, routed: &PcbBoard) -> Vec<String> {
    let locked = |source: &str| {
        let head = source.split_whitespace().nth(1);
        source.contains("(locked yes)") || head == Some("locked")
    };
    let near = |a: Point, b: Point| {
        (a.x_nm - b.x_nm).abs() <= TOUCH_TOLERANCE_NM
            && (a.y_nm - b.y_nm).abs() <= TOUCH_TOLERANCE_NM
    };
    let same = |a: i64, b: i64| (a - b).abs() <= TOUCH_TOLERANCE_NM;
    let net = |board: &PcbBoard, code: Option<u32>, name: Option<&String>| {
        code.and_then(|code| board.nets.get(&code))
            .or(name)
            .cloned()
            .unwrap_or_default()
    };

    let mut lost = Vec::new();
    for via in baseline.vias.iter().filter(|via| locked(&via.source)) {
        let name = net(baseline, via.net, via.net_name.as_ref());
        let layers: BTreeSet<&String> = via.layers.iter().collect();
        let kept = routed.vias.iter().any(|other| {
            near(via.at, other.at)
                && same(via.size_nm, other.size_nm)
                && same(via.drill_nm, other.drill_nm)
                && other.layers.iter().collect::<BTreeSet<_>>() == layers
                && net(routed, other.net, other.net_name.as_ref()) == name
        });
        if !kept {
            lost.push(format!("{via} of net {name}"));
        }
    }
    for track in baseline.segments.iter().filter(|t| locked(&t.source)) {
        let name = net(baseline, track.net, track.net_name.as_ref());
        // The part of the track, as a share of its length, that each piece
        // still covers.
        let (dx, dy) = (
            (track.end.x_nm - track.start.x_nm) as f64,
            (track.end.y_nm - track.start.y_nm) as f64,
        );
        let length = dx.hypot(dy).max(1.0);
        let slack = TOUCH_TOLERANCE_NM as f64 / length;
        let along = |p: Point| {
            let (px, py) = (
                (p.x_nm - track.start.x_nm) as f64,
                (p.y_nm - track.start.y_nm) as f64,
            );
            let off = (px * dy - py * dx).abs() / length;
            (off <= TOUCH_TOLERANCE_NM as f64).then_some((px * dx + py * dy) / (length * length))
        };
        let mut pieces: Vec<(f64, f64)> = routed
            .segments
            .iter()
            .filter(|other| {
                other.layer == track.layer
                    && same(other.width_nm, track.width_nm)
                    && net(routed, other.net, other.net_name.as_ref()) == name
            })
            .filter_map(|other| {
                let (a, b) = (along(other.start)?, along(other.end)?);
                Some((a.min(b), a.max(b)))
            })
            .collect();
        pieces.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut reached = 0.0;
        for (from, to) in pieces {
            if from <= reached + slack && to > reached {
                reached = to;
            }
        }
        if reached < 1.0 - slack {
            lost.push(format!(
                "track from ({:.3}, {:.3}) to ({:.3}, {:.3}) mm on {} of net {name}",
                track.start.x_mm(),
                track.start.y_mm(),
                track.end.x_mm(),
                track.end.y_mm(),
                track.layer
            ));
        }
    }
    lost
}

/// A copper item participating in the connectivity graph.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Item {
    /// Index into the board's pads in [`PcbBoard::pads`] order. Not the
    /// `<ref>.<number>` name: a footprint repeats a number for every copper
    /// area of one pin (a SOT-223 tab, a split thermal pad), so the name
    /// keyed only one of them and the rest vanished from the graph.
    Pad(usize),
    Segment(usize),
    /// One chord of an `(arc …)` track, from `board.arc_chords`. A curved
    /// track is copper like any other; leaving it out of the graph reported a
    /// net routed only through arcs as open however clean the board was.
    ArcChord(usize),
    Via(usize),
}

/// Re-derive connectivity from copper geometry.
///
/// Union-find over pads, tracks, and vias: two items join when their
/// copper shapes touch on a shared layer. A net is connected when all its
/// pads land in one island. Nothing here reads a router-reported count.
///
/// Filled zone copper counts. A ground net is normally routed as stitching
/// vias between plane pours rather than as a trace to every pad, so ignoring
/// zones would report every plane-backed net as open however correctly it
/// was routed.
#[must_use]
pub fn check_connectivity(board: &PcbBoard, policy: &FabricationPolicy) -> ConnectivityReport {
    let mut report = ConnectivityReport::default();

    // Group items by net. Net 0 is KiCad's unconnected net, so its pads are
    // recorded separately rather than as a connected island. Whether they are
    // a *defect* is decided by the caller, which can compare against the
    // baseline: an unassigned pin in the design is not a routing failure.
    let pads: Vec<&Pad> = board.pads().collect();
    let mut by_net: BTreeMap<u32, Vec<Item>> = BTreeMap::new();
    for (index, pad) in pads.iter().enumerate() {
        match pad.net {
            Some(0) | None => report.unconnected_pads.push(pad.id()),
            Some(net) => by_net.entry(net).or_default().push(Item::Pad(index)),
        }
    }
    for (idx, _) in board.segments.iter().enumerate() {
        if let Some(net) = board.segments[idx].net.filter(|n| *n != 0) {
            by_net.entry(net).or_default().push(Item::Segment(idx));
        }
    }
    for (idx, chord) in board.arc_chords.iter().enumerate() {
        if let Some(net) = chord.net.filter(|n| *n != 0) {
            by_net.entry(net).or_default().push(Item::ArcChord(idx));
        }
    }
    for (idx, _) in board.vias.iter().enumerate() {
        if let Some(net) = board.vias[idx].net.filter(|n| *n != 0) {
            by_net.entry(net).or_default().push(Item::Via(idx));
        }
    }

    report.unconnected_pads.sort();
    report.unconnected_pads.dedup();

    for (net, items) in by_net {
        let net_name = board
            .nets
            .get(&net)
            .cloned()
            .unwrap_or_else(|| format!("net_{net}"));
        let mut islands = UnionFind::new(items.len());

        // One entry per pin, not per copper area: the areas of one pin are a
        // single node inside the package, so reaching the tab of a SOT-223
        // reaches its pin 2. Each further area is joined to the pin's first.
        let mut pin_first: BTreeMap<String, usize> = BTreeMap::new();
        for (idx, item) in items.iter().enumerate() {
            if let Item::Pad(pad) = item {
                match pin_first.entry(pads[*pad].id()) {
                    std::collections::btree_map::Entry::Vacant(slot) => {
                        slot.insert(idx);
                    }
                    std::collections::btree_map::Entry::Occupied(first) => {
                        islands.union(*first.get(), idx);
                    }
                }
            }
        }
        let pad_indices: Vec<usize> = pin_first.into_values().collect();

        union_touching_items(board, &items, &mut islands, &pads);

        // Whatever one piece of this net's pour touches is one electrical
        // island. Two pieces of the pour are not joined by being one zone.
        for reached in pour_islands(board, net, &items, &pads) {
            if let Some((&anchor, rest)) = reached.split_first() {
                for &other in rest {
                    islands.union(anchor, other);
                }
            }
        }

        let pad_count = pad_indices.len();
        // A single-pad net has nothing to connect. Counting it as
        // "connected" would inflate the figure with nets that were never
        // a routing problem, which is exactly the number a reader uses to
        // judge whether a route succeeded.
        if pad_count < 2 {
            continue;
        }

        let mut island_sizes: BTreeMap<usize, usize> = BTreeMap::new();
        for &idx in &pad_indices {
            let root = islands.find(idx);
            *island_sizes.entry(root).or_insert(0) += 1;
        }

        if island_sizes.len() == 1 {
            report.connected_nets += 1;
        } else {
            report.open_nets += 1;
            report.open.push(stranded_connection(
                &items,
                &pads,
                &mut islands,
                &island_sizes,
                &pad_indices,
                net_name,
                pad_count,
            ));
        }
    }

    report.open.sort_by(|a, b| a.net.cmp(&b.net));
    apply_policy_findings(board, policy, &mut report);
    report.plane_splits = check_plane_splits(board);
    report.reference_planes = plane_coverage(board);
    report
}

/// The filled area of every plane pour, per net and layer, largest first
/// within a net. Empty on a board whose zones have not been filled.
#[must_use]
pub fn plane_coverage(board: &PcbBoard) -> Vec<PlaneCoverage> {
    let mut area: BTreeMap<(String, String), f64> = BTreeMap::new();
    for zone in &board.zones {
        let Some(net) = zone
            .net_name
            .clone()
            .filter(|name| !name.is_empty())
            .or_else(|| zone.net.and_then(|code| board.nets.get(&code).cloned()))
        else {
            continue;
        };
        for (layer, polygons) in &zone.fills {
            let filled: f64 = polygons.iter().map(|p| polygon_area_mm2(p)).sum();
            *area.entry((net.clone(), layer.clone())).or_default() += filled;
        }
    }
    area.into_iter()
        .filter(|(_, mm2)| *mm2 > 0.0)
        .map(|((net, layer), filled_mm2)| PlaneCoverage {
            net,
            layer,
            filled_mm2: (filled_mm2 * 10.0).round() / 10.0,
        })
        .collect()
}

/// Area of a simple polygon in square millimetres (shoelace). KiCad writes a
/// fill with holes as one fractured outline, so this is the poured area.
fn polygon_area_mm2(points: &[Point]) -> f64 {
    if points.len() < 3 {
        return 0.0;
    }
    let twice: f64 = points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .map(|(a, b)| a.x_mm() * b.y_mm() - b.x_mm() * a.y_mm())
        .sum();
    (twice / 2.0).abs()
}

/// Record the per-feature policy findings: via-in-pad, drill, annular ring
/// and track width, measured from the copper the router wrote.
fn apply_policy_findings(
    board: &PcbBoard,
    policy: &FabricationPolicy,
    report: &mut ConnectivityReport,
) {
    report.via_in_pad = find_via_in_pad(board);
    // A via or a track with any part in an area that states a limit of its
    // own is judged by that limit, looser or stricter than the board's.
    let via_limits = |via: &crate::pcb_read::Via| {
        let at = (via.at.x_nm, via.at.y_nm);
        synth_ir::area_limits_for(&policy.areas, at, at, via.size_nm / 2, None)
    };
    report.undersized_vias = board
        .vias
        .iter()
        .filter(|via| {
            if via.drill_nm <= 0 {
                return false;
            }
            match via_limits(via).min_drill {
                Some(own) => via.drill_nm < own.0,
                None => {
                    via.drill_nm < policy.min_drill_diameter_nm
                        && !filled_via_in_pad(board, policy, via)
                }
            }
        })
        .map(|via| describe_via(board, via))
        .collect();
    report.undersized_annular = board
        .vias
        .iter()
        .filter_map(|via| {
            if via.drill_nm <= 0 {
                return None;
            }
            let ring = (via.size_nm - via.drill_nm) / 2;
            let floor = match via_limits(via).via_ring_nm(policy.min_annular_ring_nm) {
                Some(own) => own,
                None if filled_via_in_pad(board, policy, via) => return None,
                None => policy.min_annular_ring_nm,
            };
            (ring < floor).then(|| describe_annular(board, via, floor))
        })
        .collect();
    report.undersized_tracks = board
        .segments
        .iter()
        .filter(|s| {
            let floor = synth_ir::area_limits_for(
                &policy.areas,
                (s.start.x_nm, s.start.y_nm),
                (s.end.x_nm, s.end.y_nm),
                s.width_nm / 2,
                Some(s.layer.as_str()),
            )
            .min_trace_width
            .map_or(policy.min_track_width_nm, |own| own.0);
            s.width_nm > 0 && s.width_nm < floor
        })
        .map(|s| {
            format!(
                "net {} {:.3} mm on {}",
                board
                    .nets
                    .get(&s.net.unwrap_or(0))
                    .cloned()
                    .unwrap_or_default(),
                s.width_nm as f64 / crate::pcb_read::NM_PER_MM,
                s.layer
            )
        })
        .collect();
}

/// Whether a via is a filled and capped via-in-pad, judged by the land its
/// process guide gives rather than by the plated-barrel ring.
///
/// A via-in-pad's land is the pad's own copper: drill plus the process's land
/// allowance. On `jlc-filled-via` that is a 0.35 mm land on a 0.2 mm drill, a
/// 0.075 mm ring, which is valid even though the tier's through-via floor is
/// 0.13 mm. Its hole may be finer than an ordinary via's too, where the
/// process states one ([`FabricationPolicy::via_in_pad_drill_nm`]): 0.15 mm on
/// `jlc-advanced`. The board's DRC makes a similar distinction
/// (`synth-drc/src/rules.rs`, `check_min_annular_ring_in`), but this check is
/// broader: the DRC exempts a via only when its centre is inside the pad and
/// the board declares `requires via_in_pad` and the component an underpad
/// escape, none of which the router can see, and this one also accepts a via
/// whose centre is within half its drill of the pad's edge. It must not
/// refuse the process's own happy path.
fn filled_via_in_pad(
    board: &PcbBoard,
    policy: &FabricationPolicy,
    via: &crate::pcb_read::Via,
) -> bool {
    if !(policy.allow_via_in_pad
        && policy.process_fills_via_in_pad
        && policy.via_in_pad_land_extra_nm > 0)
    {
        return false;
    }
    let land = policy.min_drill_diameter_nm + policy.via_in_pad_land_extra_nm;
    if via.drill_nm < policy.via_in_pad_drill_nm()
        || via.size_nm > land
        || via.size_nm < via.drill_nm + policy.via_in_pad_land_extra_nm
    {
        return false;
    }
    let Some(net) = via.net else {
        return false;
    };
    board.pads().any(|pad| {
        pad.net == Some(net)
            && shares_layer(pad, &via.layers)
            && pad.signed_distance_nm(via.at) <= (via.drill_nm / 2) as f64
    })
}

/// Signal tracks with no reference-plane copper under them.
///
/// A track crosses a gap if any interval of its centerline lies outside
/// the union of adjacent plane fills. Only measured fills participate.
/// These findings are advisory and do not determine fabrication readiness.
#[must_use]
pub fn check_plane_splits(board: &PcbBoard) -> Vec<String> {
    // Poured plane copper, per layer. A zone *is* a plane pour, so its net name
    // is not consulted: a plane declared as VCORE or MOTOR_RAIL has a zone just
    // like GND does, and matching on names (gnd/vcc/...) silently skips it. The
    // nets that own a filled zone are the plane nets, and a track on one of them
    // is plane distribution, not a signal that needs a return path.
    let mut plane_copper: BTreeMap<&str, Vec<Fill<'_>>> = BTreeMap::new();
    let mut plane_nets: BTreeSet<String> = BTreeSet::new();
    for zone in &board.zones {
        if zone.fills.is_empty() {
            continue;
        }
        if let Some(name) = zone.net_name.as_deref() {
            plane_nets.insert(name.to_string());
        } else if let Some(name) = zone.net.and_then(|code| board.nets.get(&code)) {
            plane_nets.insert(name.clone());
        }
        for (layer, polygons) in &zone.fills {
            for polygon in polygons {
                plane_copper
                    .entry(layer.as_str())
                    .or_default()
                    .push(Fill::new(polygon));
            }
        }
    }
    if plane_copper.is_empty() {
        return Vec::new();
    }
    let layer_index: BTreeMap<&str, usize> = board
        .layers
        .iter()
        .enumerate()
        .map(|(index, layer)| (layer.as_str(), index))
        .collect();

    let mut out = Vec::new();
    for segment in &board.segments {
        let net_name = segment
            .net
            .and_then(|code| board.nets.get(&code))
            .map(String::as_str)
            .or(segment.net_name.as_deref());
        if net_name.is_some_and(|name| plane_nets.contains(name)) {
            continue;
        }
        let Some(&index) = layer_index.get(segment.layer.as_str()) else {
            continue;
        };
        let adjacent: Vec<&str> = [index.checked_sub(1), Some(index + 1)]
            .into_iter()
            .flatten()
            .filter_map(|neighbour| board.layers.get(neighbour).map(String::as_str))
            .filter(|layer| plane_copper.contains_key(layer))
            .collect();
        if adjacent.is_empty() {
            // No plane adjacent to this layer: nothing is referenced.
            continue;
        }
        let fills = adjacent.iter().flat_map(|layer| &plane_copper[layer]);
        if let Some(uncovered) = first_plane_gap(segment.start, segment.end, fills) {
            // Say the pour is there and the track crosses a gap in it: "no
            // plane copper under it" reads as "the board has no pour" to an
            // agent summarising the report, which is not what this found.
            out.push(format!(
                "net {} track on {} at ({:.2}, {:.2}) mm crosses a gap in the plane pour on {}",
                net_name.unwrap_or("<unnamed>"),
                segment.layer,
                uncovered.x_mm(),
                uncovered.y_mm(),
                adjacent.join(" and "),
            ));
        }
    }
    out
}

fn describe_via(board: &PcbBoard, via: &crate::pcb_read::Via) -> String {
    format!(
        "net {} at ({:.3}, {:.3}) mm",
        board
            .nets
            .get(&via.net.unwrap_or(0))
            .cloned()
            .unwrap_or_default(),
        via.at.x_mm(),
        via.at.y_mm()
    )
}

fn describe_annular(board: &PcbBoard, via: &crate::pcb_read::Via, floor_nm: i64) -> String {
    let ring_mm = (via.size_nm - via.drill_nm) as f64 / 2.0 / crate::pcb_read::NM_PER_MM;
    let minimum_mm = floor_nm as f64 / crate::pcb_read::NM_PER_MM;
    format!(
        "{}: {ring_mm:.3} mm annular ring is below the {minimum_mm:.3} mm floor",
        describe_via(board, via)
    )
}

/// Whether two copper items touch on a shared layer.
/// The smallest island of a split net, as an open connection.
///
/// The smallest island is the net's real symptom, and naming one of its pads
/// is what makes the report actionable — "net GND is open" does not say where.
fn stranded_connection(
    items: &[Item],
    pads: &[&Pad],
    islands: &mut UnionFind,
    island_sizes: &BTreeMap<usize, usize>,
    pad_indices: &[usize],
    net_name: String,
    pad_count: usize,
) -> OpenConnection {
    let (root, size) = island_sizes
        .iter()
        .min_by_key(|(root, size)| (**size, **root))
        .map_or((0, 0), |(root, size)| (*root, *size));
    let stranded = pad_indices
        .iter()
        .find(|idx| islands.find(**idx) == root)
        .and_then(|idx| match &items[*idx] {
            Item::Pad(pad) => Some(pads[*pad].id()),
            _ => None,
        })
        .unwrap_or_else(|| format!("net {net_name}"));
    OpenConnection {
        net: net_name,
        pad: stranded,
        island_size: size,
        pad_count,
    }
}

/// Union every pair of items whose copper touches on a shared layer.
///
/// Quadratic per net, which is fine at the scale a net reaches in practice
/// and keeps the geometry check readable — an off-by-one in a spatial index
/// would misreport opens, which is the failure this pass exists to prevent.
fn union_touching_items(board: &PcbBoard, items: &[Item], islands: &mut UnionFind, pads: &[&Pad]) {
    for i in 0..items.len() {
        for j in (i + 1)..items.len() {
            if items_touch(board, &items[i], &items[j], pads) {
                islands.union(i, j);
            }
        }
    }
}

/// The pieces of this net's pour, each as the items of `items` its copper reaches.
///
/// A refilled zone is the copper KiCad poured (`filled_polygon`), one piece per
/// polygon: a pour that clearances cut in two is two conductors, and a pad
/// that only the cut-off piece reaches is not connected through the other. A
/// zone with no fill in the file yet is judged by its outline, one piece per
/// layer, as the router's candidate is before its refill.
///
/// Only zones carrying the same net count: a pour of a different net is a
/// different conductor, and treating it as one would short nets together.
/// Only zones set to fill are considered, and only on the layers each item
/// actually occupies, so a pour on `In1.Cu` does not join a pad on `B.Cu`.
/// A pad that keeps pours off ([`Pad::kept_off_zones`]) is not reached by one.
fn pour_islands(board: &PcbBoard, net: u32, items: &[Item], pads: &[&Pad]) -> Vec<Vec<usize>> {
    let mut pieces: Vec<(&str, &[Point])> = Vec::new();
    for zone in board
        .zones
        .iter()
        .filter(|zone| zone.filled && zone.net == Some(net))
    {
        if zone.fills.is_empty() {
            pieces.extend(
                zone.outlines
                    .iter()
                    .map(|(layer, outline)| (layer.as_str(), outline.as_slice())),
            );
        } else {
            for (layer, polygons) in &zone.fills {
                pieces.extend(
                    polygons
                        .iter()
                        .map(|polygon| (layer.as_str(), polygon.as_slice())),
                );
            }
        }
    }
    pieces
        .into_iter()
        .map(|(layer, polygon)| {
            items
                .iter()
                .enumerate()
                .filter(|(_, item)| reaches(board, pads, item, layer, polygon))
                .map(|(index, _)| index)
                .collect()
        })
        .collect()
}

/// Whether a piece of pour on `layer` touches an item's copper.
fn reaches(board: &PcbBoard, pads: &[&Pad], item: &Item, layer: &str, polygon: &[Point]) -> bool {
    match item {
        Item::Pad(pad) => {
            let pad = pads[*pad];
            !pad.kept_off_zones
                && pad
                    .layers
                    .iter()
                    .any(|entry| entry_is_copper(entry) && layer_entries_match(entry, layer))
                && (point_in_polygon(&pad.at, polygon)
                    || pad
                        .outline_points_nm(PAD_OUTLINE_STEP_NM)
                        .iter()
                        .any(|point| point_in_polygon(point, polygon)))
        }
        Item::Segment(_) | Item::ArcChord(_) => {
            let segment =
                track_at(board, item).expect("a track item indexes the board it came from");
            layer_entries_match(&segment.layer, layer)
                && (point_in_polygon(&segment.start, polygon)
                    || point_in_polygon(&segment.end, polygon))
        }
        Item::Via(idx) => {
            let via = &board.vias[*idx];
            via.layers
                .iter()
                .any(|entry| layer_entries_match(entry, layer))
                && point_in_polygon(&via.at, polygon)
        }
    }
}

/// How far apart the points tried around a pad's outline are: a pour that
/// meets the pad only at its edge (an offset pad, a thermal spoke) still
/// reaches it.
const PAD_OUTLINE_STEP_NM: f64 = 100_000.0;

/// A filled polygon, with its edges by where they are along the lines tracks
/// run on. A plane has tens of thousands of edges, and a track meets few.
struct Fill<'a> {
    points: &'a [Point],
    low: Point,
    high: Point,
    /// By `y`, for a level track; by `x`, for an upright one; by `y - x` and
    /// `y + x`, for the two diagonals.
    rows: [EdgeIndex; 4],
}

impl<'a> Fill<'a> {
    const AXES: [fn(Point) -> i64; 4] = [
        |p| p.y_nm,
        |p| p.x_nm,
        |p| p.y_nm - p.x_nm,
        |p| p.y_nm + p.x_nm,
    ];

    fn new(points: &'a [Point]) -> Self {
        let end = |pick: fn(i64, i64) -> i64, from: i64| {
            points.iter().fold(Point::new(from, from), |q, p| {
                Point::new(pick(q.x_nm, p.x_nm), pick(q.y_nm, p.y_nm))
            })
        };
        Self {
            points,
            low: end(i64::min, i64::MAX),
            high: end(i64::max, i64::MIN),
            rows: Self::AXES.map(|axis| EdgeIndex::new(points, axis)),
        }
    }

    /// Whether the box round the polygon meets the one round the track.
    fn near(&self, a: Point, b: Point) -> bool {
        a.x_nm.min(b.x_nm) <= self.high.x_nm
            && a.x_nm.max(b.x_nm) >= self.low.x_nm
            && a.y_nm.min(b.y_nm) <= self.high.y_nm
            && a.y_nm.max(b.y_nm) >= self.low.y_nm
    }

    /// The edges that may meet the endless line through `a` and `b`, or all
    /// of them where it runs at another angle.
    fn edges(&self, a: Point, b: Point) -> impl Iterator<Item = (Point, Point)> {
        let along = Self::AXES.iter().position(|axis| axis(a) == axis(b));
        let some = along.map_or(&[][..], |i| self.rows[i].near(Self::AXES[i](a)));
        let all = if along.is_none() {
            self.points.len()
        } else {
            0
        };
        let count = self.points.len();
        some.iter()
            .map(|&i| i as usize)
            .chain(0..all)
            .map(move |i| (self.points[i], self.points[(i + 1) % count]))
    }
}

/// Sweep the trace through the filled polygons. A fixed sampling interval
/// can miss an entire routing channel between two probes.
#[allow(clippy::cast_possible_truncation)]
fn first_plane_gap<'a>(
    start: Point,
    end: Point,
    mut fills: impl Iterator<Item = &'a Fill<'a>>,
) -> Option<Point> {
    let relative = |p: Point| {
        (
            i128::from(p.x_nm) - i128::from(start.x_nm),
            i128::from(p.y_nm) - i128::from(start.y_nm),
        )
    };
    let (dx, dy) = relative(end);
    if dx == 0 && dy == 0 {
        return (!fills.any(|fill| point_in_polygon(&start, fill.points))).then_some(start);
    }
    let project = |(x, y): (i128, i128)| {
        if dx.abs() >= dy.abs() {
            x as f64 / dx as f64
        } else {
            y as f64 / dy as f64
        }
    };
    let side = |(x, y): (i128, i128)| dx * y - dy * x;
    let mut spans = Vec::new();
    let mut crossings = Vec::new();
    // A fill beside the track covers none of it.
    for fill in fills.filter(|fill| fill.near(start, end)) {
        crossings.clear();
        // Sort crossings on the infinite line before clipping. A track
        // entirely inside a pour has no crossings on the finite segment.
        for (a, b) in fill.edges(start, end) {
            let (a, b) = (relative(a), relative(b));
            let (sa, sb) = (side(a), side(b));
            if sa == 0 && sb == 0 {
                // A coincident edge is covered from either direction.
                let (u, v) = (project(a), project(b));
                spans.push((u.min(v), u.max(v)));
            } else if (sa > 0) != (sb > 0) {
                // Half-open edges count a shared vertex once at a crossing
                // and an even number of times at a tangent.
                crossings.push((a.0 * b.1 - a.1 * b.0) as f64 / (sb - sa) as f64);
            }
        }
        crossings.sort_unstable_by(f64::total_cmp);
        spans.extend(crossings.as_chunks::<2>().0.iter().map(|p| (p[0], p[1])));
    }
    spans.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut covered = 0.0_f64;
    let mut limit = 1.0_f64;
    for (lo, hi) in spans {
        if lo > covered {
            limit = lo.min(1.0);
            break;
        }
        covered = covered.max(hi);
        if covered >= 1.0 {
            return None;
        }
    }
    // Report a point inside the gap, rounded to the board's nm grid.
    let t = f64::midpoint(covered, limit);
    Some(Point::new(
        start.x_nm + (t * dx as f64).round() as i64,
        start.y_nm + (t * dy as f64).round() as i64,
    ))
}

/// A point on a polygon edge counts as covered.
fn point_in_polygon(point: &Point, polygon: &[Point]) -> bool {
    let mut inside = false;
    let count = polygon.len();
    for i in 0..count {
        let a = &polygon[i];
        let b = &polygon[(i + 1) % count];
        if point_on_segment(point, a, b) {
            return true;
        }
        let (a_y, b_y) = (a.y_nm, b.y_nm);
        if (a_y > point.y_nm) != (b_y > point.y_nm) {
            // x of the edge at the point's y
            let t = (point.y_nm - a_y) as f64 / (b_y - a_y) as f64;
            let x = a.x_nm as f64 + t * (b.x_nm - a.x_nm) as f64;
            if x > point.x_nm as f64 {
                inside = !inside;
            }
        }
    }
    inside
}

fn point_on_segment(point: &Point, a: &Point, b: &Point) -> bool {
    let cross =
        (b.x_nm - a.x_nm) * (point.y_nm - a.y_nm) - (b.y_nm - a.y_nm) * (point.x_nm - a.x_nm);
    if cross.abs() > TOUCH_TOLERANCE_NM {
        return false;
    }
    let within_x = point.x_nm >= a.x_nm.min(b.x_nm) - TOUCH_TOLERANCE_NM
        && point.x_nm <= a.x_nm.max(b.x_nm) + TOUCH_TOLERANCE_NM;
    let within_y = point.y_nm >= a.y_nm.min(b.y_nm) - TOUCH_TOLERANCE_NM
        && point.y_nm <= a.y_nm.max(b.y_nm) + TOUCH_TOLERANCE_NM;
    within_x && within_y
}

fn items_touch(board: &PcbBoard, a: &Item, b: &Item, pads: &[&Pad]) -> bool {
    // A straight track and one arc chord are the same kind of copper here:
    // both index a track-shaped value, and only which list it comes from
    // differs.
    if let (Item::Pad(x), Item::Pad(y)) = (a, b) {
        return pads_touch(pads[*x], pads[*y]);
    }
    if let Item::Pad(x) = a {
        let pad = pads[*x];
        if let Some(segment) = track_at(board, b) {
            // Matched by name with the wildcard rule, not by set membership:
            // a through-hole pad's `"*.Cu"` is in no `BTreeSet` alongside a
            // literal `B.Cu`.
            return pad_layers(&pad.layers)
                .iter()
                .any(|l| layer_entries_match(l, &segment.layer))
                && pad.segment_distance_nm(segment.start, segment.end)
                    <= segment.width_nm as f64 / 2.0 + TOUCH_TOLERANCE_NM as f64;
        }
        if let Item::Via(v) = b {
            let via = &board.vias[*v];
            return shares_layer(pad, &via.layers)
                && pad.signed_distance_nm(via.at)
                    <= via.size_nm as f64 / 2.0 + TOUCH_TOLERANCE_NM as f64;
        }
    }
    if let Item::Pad(_) = b {
        return items_touch(board, b, a, pads);
    }
    if let (Some(first), Some(second)) = (track_at(board, a), track_at(board, b)) {
        return first.layer == second.layer
            && segment_distance(first.start, first.end, second.start, second.end)
                <= i64::midpoint(first.width_nm, second.width_nm) + TOUCH_TOLERANCE_NM;
    }
    match (a, b) {
        (Item::Via(x), Item::Via(y)) => {
            board.vias[*x]
                .layers
                .iter()
                .any(|l| board.vias[*y].layers.contains(l))
                && point_distance(board.vias[*x].at, board.vias[*y].at)
                    <= board.vias[*x].size_nm / 2 + board.vias[*y].size_nm / 2 + TOUCH_TOLERANCE_NM
        }
        (Item::Via(v), other) | (other, Item::Via(v)) => {
            // A via connects every layer it spans, so a track on any of them
            // touches it.
            let Some(segment) = track_at(board, other) else {
                return false;
            };
            let via = &board.vias[*v];
            via.layers.contains(&segment.layer)
                && point_segment_distance(via.at, segment.start, segment.end)
                    <= via.size_nm / 2 + segment.width_nm / 2 + TOUCH_TOLERANCE_NM
        }
        _ => false,
    }
}

/// The track-shaped value an item names: a straight segment or one arc chord.
fn track_at<'a>(board: &'a PcbBoard, item: &Item) -> Option<&'a Segment> {
    match item {
        Item::Segment(index) => board.segments.get(*index),
        Item::ArcChord(index) => board.arc_chords.get(*index),
        _ => None,
    }
}

/// Whether one layer entry refers to the same layer as another.
///
/// `*.Cu` matches any copper layer, so a through-hole pad and a track on
/// `B.Cu` do share a layer even though neither name contains the other's.
fn layer_entries_match(a: &str, b: &str) -> bool {
    a == b || (a == "*.Cu" && entry_is_copper(b)) || (b == "*.Cu" && entry_is_copper(a))
}

/// Copper layers a pad participates in.
fn pad_layers(layers: &[String]) -> BTreeSet<&String> {
    layers.iter().filter(|l| entry_is_copper(l)).collect()
}

/// Whether two named layer sets share a layer.
fn layers_intersect(a: &[String], b: &[String]) -> bool {
    a.iter()
        .any(|l| b.iter().any(|other| layer_entries_match(l, other)))
}

fn shares_layer(pad: &Pad, via_layers: &[String]) -> bool {
    pad_layers(&pad.layers)
        .iter()
        .any(|l| via_layers.iter().any(|v| layer_entries_match(l, v)))
}

fn pads_touch(a: &Pad, b: &Pad) -> bool {
    layers_intersect(&a.layers, &b.layers) && a.distance_to_pad_nm(b) <= TOUCH_TOLERANCE_NM as f64
}

fn point_distance(a: Point, b: Point) -> i64 {
    let dx = a.x_nm - b.x_nm;
    let dy = a.y_nm - b.y_nm;
    let squared = (dx as f64) * (dx as f64) + (dy as f64) * (dy as f64);
    squared.sqrt().round() as i64
}

/// Distance from `p` to the segment `a`-`b`, in nanometres.
fn point_segment_distance(p: Point, a: Point, b: Point) -> i64 {
    let abx = (b.x_nm - a.x_nm) as f64;
    let aby = (b.y_nm - a.y_nm) as f64;
    let length_squared = abx * abx + aby * aby;
    if length_squared == 0.0 {
        return point_distance(p, a);
    }
    let t = (((p.x_nm - a.x_nm) as f64) * abx + ((p.y_nm - a.y_nm) as f64) * aby) / length_squared;
    let t = t.clamp(0.0, 1.0);
    let cx = a.x_nm as f64 + t * abx;
    let cy = a.y_nm as f64 + t * aby;
    point_distance(p, Point::new(cx.round() as i64, cy.round() as i64))
}

/// Minimum distance between two segments, in nanometres.
fn segment_distance(a0: Point, a1: Point, b0: Point, b1: Point) -> i64 {
    if segments_intersect(a0, a1, b0, b1) {
        return 0;
    }
    [
        point_segment_distance(a0, b0, b1),
        point_segment_distance(a1, b0, b1),
        point_segment_distance(b0, a0, a1),
        point_segment_distance(b1, a0, a1),
    ]
    .into_iter()
    .min()
    .unwrap_or(0)
}

/// Whether two segments cross or overlap.
fn segments_intersect(a0: Point, a1: Point, b0: Point, b1: Point) -> bool {
    let d1 = cross(a0, a1, b0);
    let d2 = cross(a0, a1, b1);
    let d3 = cross(b0, b1, a0);
    let d4 = cross(b0, b1, a1);

    // A proper crossing needs strictly opposite signs. Accepting zero here
    // made every collinear pair "cross" whatever the gap between them, since
    // all four cross products of a collinear pair are zero (absmach/synth#123).
    let opposite = |x: i64, y: i64| (x < 0 && y > 0) || (x > 0 && y < 0);
    if opposite(d1, d2) && opposite(d3, d4) {
        return true;
    }
    // Touching or collinear overlap: a zero cross product with the point on
    // the span.
    (d1 == 0 && on_span(b0, a0, a1))
        || (d2 == 0 && on_span(b1, a0, a1))
        || (d3 == 0 && on_span(a0, b0, b1))
        || (d4 == 0 && on_span(a1, b0, b1))
}

fn cross(a: Point, b: Point, c: Point) -> i64 {
    let abx = (b.x_nm - a.x_nm) as f64;
    let aby = (b.y_nm - a.y_nm) as f64;
    let acx = (c.x_nm - a.x_nm) as f64;
    let acy = (c.y_nm - a.y_nm) as f64;
    (abx * acy - aby * acx).round() as i64
}

fn on_span(p: Point, a: Point, b: Point) -> bool {
    p.x_nm >= a.x_nm.min(b.x_nm)
        && p.x_nm <= a.x_nm.max(b.x_nm)
        && p.y_nm >= a.y_nm.min(b.y_nm)
        && p.y_nm <= a.y_nm.max(b.y_nm)
}

/// Find vias whose own net has a pad underneath them.
fn find_via_in_pad(board: &PcbBoard) -> Vec<String> {
    let mut hits = Vec::new();
    for via in &board.vias {
        for pad in board.pads() {
            if pad.net != via.net || via.net.is_none() {
                continue;
            }
            if !shares_layer(pad, &via.layers) {
                continue;
            }
            // The via's hole against the pad's real outline, not a disc
            // around it (absmach/synth#178).
            if pad.signed_distance_nm(via.at) <= (via.drill_nm / 2) as f64 {
                hits.push(format!("{via} {}", pad.id()));
            }
        }
    }
    hits.sort();
    hits.dedup();
    hits
}

/// Re-derive each declared pair's intra-pair skew from the delivered copper.
///
/// The check reads only the candidate board file, never the router's report:
/// the total routed copper of each half is measured from its track segments
/// the way KiCad's own length accounting reads it, and a pair whose halves
/// differ by more than its declared `max_skew` is a blocking finding naming
/// the pair (`E-SYNTH-DRC-014`, the same code the design's own DRC reports).
/// A pair with no declared budget is skipped, and a half with no copper is
/// skipped with it — a pair that did not route is the connectivity pass's
/// finding, not this one.
#[must_use]
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
pub fn check_diff_pair_skew(
    board: &PcbBoard,
    pairs: &[crate::contract::DiffPairRequest],
) -> Vec<String> {
    let length_of = |net: &str| -> i64 {
        board
            .segments
            .iter()
            .filter(|segment| {
                let name = segment
                    .net
                    .and_then(|code| board.nets.get(&code))
                    .map(String::as_str)
                    .or(segment.net_name.as_deref());
                name == Some(net)
            })
            .map(|segment| {
                let dx = (segment.end.x_nm - segment.start.x_nm) as f64;
                let dy = (segment.end.y_nm - segment.start.y_nm) as f64;
                dx.hypot(dy).round() as i64
            })
            .sum()
    };
    let mut findings = Vec::new();
    for pair in pairs {
        let Some(max_skew_nm) = pair.max_skew_nm else {
            continue;
        };
        if max_skew_nm <= 0 {
            continue;
        }
        let positive_len = length_of(&pair.positive);
        let negative_len = length_of(&pair.negative);
        if positive_len == 0 || negative_len == 0 {
            continue;
        }
        let skew = (positive_len - negative_len).abs();
        if skew <= max_skew_nm {
            continue;
        }
        findings.push(format!(
            "pair `{}`/`{}` is length-matched to {:.3} mm, longer than the {:.3} mm maximum \
             skew (E-SYNTH-DRC-014)",
            pair.positive,
            pair.negative,
            nm_to_mm_f64(skew),
            nm_to_mm_f64(max_skew_nm),
        ));
    }
    findings
}

/// A length in nanometres, as millimetres.
#[allow(clippy::cast_precision_loss)]
fn nm_to_mm_f64(nm: i64) -> f64 {
    nm as f64 / 1_000_000.0
}

/// Disjoint-set forest with union by rank.
#[derive(Debug, Clone)]
struct UnionFind {
    parent: Vec<usize>,
    rank: Vec<u8>,
}

impl UnionFind {
    fn new(size: usize) -> Self {
        Self {
            parent: (0..size).collect(),
            rank: vec![0; size],
        }
    }

    fn find(&mut self, mut node: usize) -> usize {
        while self.parent[node] != node {
            self.parent[node] = self.parent[self.parent[node]];
            node = self.parent[node];
        }
        node
    }

    fn union(&mut self, a: usize, b: usize) {
        let (mut ra, mut rb) = (self.find(a), self.find(b));
        if ra == rb {
            return;
        }
        if self.rank[ra] < self.rank[rb] {
            std::mem::swap(&mut ra, &mut rb);
        }
        self.parent[rb] = ra;
        if self.rank[ra] == self.rank[rb] {
            self.rank[ra] += 1;
        }
    }
}

/// Report unrouted nets the way the router claimed them, so a mismatch
/// between the router's own count and the re-derived one is visible.
///
/// Recorded, never used as the verdict: the whole point of the
/// independent pass is that the router's bookkeeping is not evidence.
#[must_use]
pub fn router_claim_disagreements(
    router_connected_nets: usize,
    report: &ConnectivityReport,
) -> Vec<String> {
    if router_connected_nets == report.connected_nets {
        return Vec::new();
    }
    vec![format!(
        "the router reported {router_connected_nets} connected net(s); re-deriving \
         connectivity from copper found {}",
        report.connected_nets
    )]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pcb_read::{PcbParseError, SAMPLE_BOARD, mm_to_nm, parse_sexpr};

    fn board(text: &str) -> PcbBoard {
        PcbBoard::parse(text).expect("fixture parses")
    }

    #[test]
    /// A through via names its first and last layer, not every layer it
    /// crosses. Read as a two-element list, copper it drops onto an inner
    /// layer is invisible and the net reads open.
    fn a_through_via_reaches_a_plane_on_an_inner_layer() {
        let text = r#"(kicad_pcb
  (version 20260206)
  (generator "synth-eda")
  (layers
    (0 "F.Cu" signal)
    (1 "In1.Cu" signal)
    (2 "In2.Cu" signal)
    (31 "B.Cu" signal)
  )
  (net 0 "")
  (net 1 "VDD")
  (footprint "Capacitor_SMD:C_0603"
    (layer "F.Cu")
    (at 10 10)
    (property "Reference" "C1" (at 0 0) (layer "F.SilkS"))
    (pad "1" smd rect (at 0 0) (size 0.9 0.95) (layers "F.Cu") (net 1 "VDD"))
  )
  (footprint "Capacitor_SMD:C_0603"
    (layer "F.Cu")
    (at 30 30)
    (property "Reference" "C2" (at 0 0) (layer "F.SilkS"))
    (pad "1" smd rect (at 0 0) (size 0.9 0.95) (layers "F.Cu") (net 1 "VDD"))
  )
  (via (at 10 10) (size 0.8) (drill 0.4) (layers "F.Cu" "B.Cu") (net 1))
  (via (at 30 30) (size 0.8) (drill 0.4) (layers "F.Cu" "B.Cu") (net 1))
  (zone
    (net 1)
    (layer "In1.Cu")
    (fill yes)
    (polygon (pts (xy 0 0) (xy 40 0) (xy 40 40) (xy 0 40)))
    (filled_polygon (layer "In1.Cu") (pts (xy 0 0) (xy 40 0) (xy 40 40) (xy 0 40)))
  )
)"#;
        let report = check_connectivity(&board(text), &FabricationPolicy::default());
        assert_eq!(report.open_nets, 0, "{:?}", report.open);
        assert_eq!(report.connected_nets, 1);
    }

    /// Two capacitors on one ground pour, with nothing else joining them.
    fn split_pour(fills: &str) -> String {
        format!(
            r#"(kicad_pcb
  (version 20260206)
  (generator "synth-eda")
  (layers (0 "F.Cu" signal) (31 "B.Cu" signal))
  (net 0 "")
  (net 1 "GND")
  (footprint "Capacitor_SMD:C_0603"
    (layer "F.Cu")
    (at 10 10)
    (property "Reference" "C1" (at 0 0) (layer "F.SilkS"))
    (pad "1" smd rect (at 0 0) (size 0.9 0.95) (layers "F.Cu") (net 1 "GND"))
  )
  (footprint "Capacitor_SMD:C_0603"
    (layer "F.Cu")
    (at 30 10)
    (property "Reference" "C2" (at 0 0) (layer "F.SilkS"))
    (pad "1" smd rect (at 0 0) (size 0.9 0.95) (layers "F.Cu") (net 1 "GND"))
  )
  (zone
    (net 1)
    (layer "F.Cu")
    (fill yes)
    (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
    {fills}
  )
)"#
        )
    }

    #[test]
    /// The outline says where a pour may go; the fill says where it went. A
    /// track of another net across the board cuts the fill in two, and a pad on
    /// each piece is not connected, however much the outline covers both.
    fn a_pour_cut_in_two_does_not_join_the_pads_on_its_pieces() {
        let cut = split_pour(
            r#"(filled_polygon (layer "F.Cu") (pts (xy 0 0) (xy 19 0) (xy 19 20) (xy 0 20)))
    (filled_polygon (layer "F.Cu") (pts (xy 21 0) (xy 40 0) (xy 40 20) (xy 21 20)))"#,
        );
        let report = check_connectivity(&board(&cut), &FabricationPolicy::default());
        assert_eq!(report.open_nets, 1, "{:?}", report.open);

        let whole = split_pour(
            r#"(filled_polygon (layer "F.Cu") (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))"#,
        );
        let report = check_connectivity(&board(&whole), &FabricationPolicy::default());
        assert_eq!(report.open_nets, 0, "{:?}", report.open);
    }

    #[test]
    /// A board the router has just written carries no fill yet: its pour is
    /// judged by the outline, as KiCad's refill will pour it.
    fn an_unfilled_pour_is_judged_by_its_outline() {
        let report = check_connectivity(&board(&split_pour("")), &FabricationPolicy::default());
        assert_eq!(report.open_nets, 0, "{:?}", report.open);
    }

    #[test]
    /// A pour that keeps a clearance round a pad reaches it by its spokes, at
    /// the pad's edge, not at its centre.
    fn a_pour_reaching_only_the_edge_of_a_pad_reaches_the_pad() {
        let edge = split_pour(
            r#"(filled_polygon (layer "F.Cu") (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20) (xy 0 10.4) (xy 10.3 10.4) (xy 10.3 9.6) (xy 0 9.6)))"#,
        );
        let report = check_connectivity(&board(&edge), &FabricationPolicy::default());
        assert_eq!(report.open_nets, 0, "{:?}", report.open);
    }

    #[test]
    fn a_correctly_routed_net_is_connected_end_to_end_across_layers() {
        // The sample routes R1.2 through a via to U1.1 on the bottom layer.
        // If the via or the layer check were wrong this net would read as
        // open, which is the failure this pass must not have.
        let report = check_connectivity(&board(SAMPLE_BOARD), &FabricationPolicy::default());
        assert_eq!(report.open_nets, 0, "{:?}", report.open);
        assert_eq!(report.connected_nets, 1, "net 2 must be connected");
        assert!(report.open.is_empty());
    }

    #[test]
    fn a_net_split_by_a_missing_track_is_reported_open() {
        let routed = SAMPLE_BOARD.replace(
            "(segment (start 15 20) (end 15 18)",
            "(segment (start 40 20) (end 15 18)",
        );
        let report = check_connectivity(&board(&routed), &FabricationPolicy::default());
        assert_eq!(report.open_nets, 1, "{:?}", report.open);
        assert_eq!(report.connected_nets, 0);
        let open = &report.open[0];
        assert_eq!(open.net, "SDA");
        assert_eq!(open.pad_count, 2);
    }

    #[test]
    fn the_open_report_names_the_stranded_pad() {
        let routed = SAMPLE_BOARD.replace(
            "(segment (start 15 20) (end 15 18)",
            "(segment (start 40 20) (end 15 18)",
        );
        let report = check_connectivity(&board(&routed), &FabricationPolicy::default());
        let stranded = &report.open[0].pad;
        assert!(
            stranded == "R1.2" || stranded == "U1.1",
            "unexpected stranded pad {stranded}"
        );
        assert_eq!(report.open[0].island_size, 1);
    }

    /// A board of one net and one one-pad footprint per entry in `at`, each
    /// pad `size` mm at `angle` degrees.
    fn pad_board(shape: &str, size: (f64, f64), angle: f64, at: &[(f64, f64)]) -> String {
        let pads = at
            .iter()
            .enumerate()
            .map(|(i, (x, y))| {
                format!(
                    r#"
          (footprint "Test:Pad{i}" (layer "F.Cu") (at {x} {y})
            (property "Reference" "J{i}" (at 0 0) (layer "F.SilkS"))
            (pad "1" smd {shape} (at 0 0 {angle}) (size {} {}) (layers "F.Cu") (net 1 "N1")))"#,
                    size.0, size.1
                )
            })
            .collect::<Vec<_>>()
            .concat();
        format!(
            r#"(kicad_pcb
          (version 20260206)
          (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
          (net 0 "")
          (net 1 "N1")
          {pads}
          (gr_line (start 0 0) (end 40 0) (layer "Edge.Cuts") (width 0.1))
        )"#
        )
    }

    fn pad_connectivity(
        shape: &str,
        size: (f64, f64),
        angle: f64,
        at: &[(f64, f64)],
    ) -> ConnectivityReport {
        check_connectivity(
            &board(&pad_board(shape, size, angle, at)),
            &FabricationPolicy::default(),
        )
    }

    #[test]
    fn elongated_pads_apart_across_their_short_axis_are_not_connected() {
        // BUG-022: two 4 x 0.5 mm pads 3.5 mm apart across their narrow axis
        // leave 3 mm of air. The old disc model gave each pad a 2 mm radius
        // and joined them.
        let report = pad_connectivity("rect", (4.0, 0.5), 0.0, &[(10.0, 10.0), (10.0, 13.5)]);
        assert_eq!(report.open_nets, 1, "{:?}", report.open);
        assert_eq!(report.connected_nets, 0);
    }

    #[test]
    fn elongated_pads_meeting_across_their_short_axis_stay_connected() {
        // Centres 0.45 mm apart on 0.5 mm-tall pads: 0.05 mm of overlap.
        let report = pad_connectivity("rect", (4.0, 0.5), 0.0, &[(10.0, 10.0), (10.0, 10.45)]);
        assert_eq!(report.open_nets, 0, "{:?}", report.open);
        assert_eq!(report.connected_nets, 1);
    }

    #[test]
    fn elongated_pads_overlapping_end_to_end_stay_connected() {
        // 3.5 mm apart along the 4 mm axis is half a millimetre of overlap,
        // the case the bug record's discussion says is a real join.
        let report = pad_connectivity("rect", (4.0, 0.5), 0.0, &[(10.0, 10.0), (13.5, 10.0)]);
        assert_eq!(report.open_nets, 0, "{:?}", report.open);
        assert_eq!(report.connected_nets, 1);
    }

    #[test]
    fn a_pad_turned_forty_five_degrees_is_measured_along_its_own_axes() {
        // 3.5 mm along the pad's long axis overlaps by half a millimetre; the
        // same distance across its short axis leaves 3 mm of air.
        let along = pad_connectivity("rect", (4.0, 0.5), 45.0, &[(10.0, 10.0), (12.475, 7.525)]);
        assert_eq!(along.open_nets, 0, "{:?}", along.open);
        let across = pad_connectivity("rect", (4.0, 0.5), 45.0, &[(10.0, 10.0), (12.475, 12.475)]);
        assert_eq!(across.open_nets, 1, "{:?}", across.open);
    }

    #[test]
    fn rotated_elongated_pads_are_measured_in_their_own_frame() {
        // A 90 degree pad is a vertical bar, so 3.5 mm along x is across its
        // narrow axis: open. The disc model, and a fix that ignores the pad
        // angle, both join these.
        let open = pad_connectivity("rect", (4.0, 0.5), 90.0, &[(10.0, 10.0), (13.5, 10.0)]);
        assert_eq!(open.open_nets, 1, "{:?}", open.open);
        assert_eq!(open.connected_nets, 0);

        let joined = pad_connectivity("rect", (4.0, 0.5), 90.0, &[(10.0, 10.0), (10.45, 10.0)]);
        assert_eq!(joined.open_nets, 0, "{:?}", joined.open);
        assert_eq!(joined.connected_nets, 1);
    }

    #[test]
    fn round_pads_keep_the_disc_distance() {
        // Two 1 mm circles: 1.2 mm centre spacing leaves 0.2 mm of air.
        let open = pad_connectivity("circle", (1.0, 1.0), 0.0, &[(10.0, 10.0), (11.2, 10.0)]);
        assert_eq!(open.open_nets, 1, "{:?}", open.open);
        let joined = pad_connectivity("circle", (1.0, 1.0), 0.0, &[(10.0, 10.0), (10.9, 10.0)]);
        assert_eq!(joined.open_nets, 0, "{:?}", joined.open);
    }

    #[test]
    fn a_pad_on_a_different_layer_does_not_join_the_net() {
        // Two pads on the same net, both on F.Cu, but the track between
        // them is on B.Cu and no via joins the layers: still open.
        let text = r#"(kicad_pcb
          (version 20260206)
          (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
          (net 0 "")
          (net 1 "SIG")
          (footprint "a:1" (layer "F.Cu") (at 0 0)
            (property "Reference" "R1" (at 0 0) (layer "F.SilkS"))
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 1 "SIG")))
          (footprint "a:1" (layer "F.Cu") (at 5 0)
            (property "Reference" "R2" (at 0 0) (layer "F.SilkS"))
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 1 "SIG")))
          (segment (start 0 0) (end 5 0) (width 0.25) (layer "B.Cu") (net 1))
          (gr_line (start 0 0) (end 10 0) (layer "Edge.Cuts") (width 0.1))
        )"#;
        let report = check_connectivity(&board(text), &FabricationPolicy::default());
        assert_eq!(
            report.open_nets, 1,
            "a track on another layer joins nothing"
        );
    }

    #[test]
    fn an_unconnected_pad_is_listed_rather_than_counted_as_a_net() {
        let text = r#"(kicad_pcb
          (version 20260206)
          (layers (0 "F.Cu" signal) (44 "Edge.Cuts" user))
          (net 0 "")
          (footprint "a:1" (layer "F.Cu") (at 0 0)
            (property "Reference" "R1" (at 0 0) (layer "F.SilkS"))
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 0 "")))
          (gr_line (start 0 0) (end 10 0) (layer "Edge.Cuts") (width 0.1))
        )"#;
        let report = check_connectivity(&board(text), &FabricationPolicy::default());
        assert_eq!(report.unconnected_pads, vec!["R1.1".to_string()]);
        assert_eq!(report.connected_nets, 0);
    }

    /// How many via-in-pad findings a GND pad given as `pad` (the text after
    /// `(pad "1" smd`) and a GND via at `(x, y)` mm with a 0.3 mm drill give.
    fn via_in_pad_hits(pad: &str, via_at: (f64, f64)) -> usize {
        let text = format!(
            r#"(kicad_pcb
              (version 20260206)
              (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
              (net 0 "")
              (net 1 "GND")
              (footprint "a:1" (layer "F.Cu") (at 0 0)
                (property "Reference" "U1" (at 0 0) (layer "F.SilkS"))
                (pad "1" smd {pad} (layers "F.Cu") (net 1 "GND")))
              (via (at {} {}) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
              (gr_line (start 0 0) (end 10 0) (layer "Edge.Cuts") (width 0.1))
            )"#,
            via_at.0, via_at.1
        );
        check_connectivity(&board(&text), &FabricationPolicy::default())
            .via_in_pad
            .len()
    }

    #[test]
    fn a_via_beside_a_long_pad_is_not_in_it() {
        // absmach/synth#178: 1.95 x 0.6 pad, via 0.8 mm from the centre
        // and 0.5 mm from the pad edge. The old disc test flagged it.
        let pad = "rect (at 0 0) (size 1.95 0.6)";
        assert_eq!(via_in_pad_hits(pad, (0.0, 0.8)), 0);
    }

    #[test]
    fn a_via_near_the_end_of_a_long_pad_is_in_it() {
        let pad = "rect (at 0 0) (size 1.95 0.6)";
        assert_eq!(via_in_pad_hits(pad, (0.8, 0.0)), 1);
    }

    #[test]
    fn the_pad_angle_turns_the_pad() {
        // The same pad written at 90 degrees is a vertical bar.
        let pad = "rect (at 0 0 90) (size 1.95 0.6)";
        assert_eq!(via_in_pad_hits(pad, (0.0, 0.8)), 1);
        assert_eq!(via_in_pad_hits(pad, (0.8, 0.0)), 0);
    }

    #[test]
    fn the_pad_angle_keeps_its_direction() {
        // A long pad turned 30 degrees counter-clockwise on screen (y down)
        // points along (cos 30, -sin 30). A via 0.8 mm along that axis is in
        // the pad; the mirror image of it, on the other side of x, is not.
        let pad = "rect (at 0 0 30) (size 1.95 0.6)";
        assert_eq!(via_in_pad_hits(pad, (0.693, -0.4)), 1);
        assert_eq!(via_in_pad_hits(pad, (0.693, 0.4)), 0);
    }

    #[test]
    fn a_rotated_footprint_keeps_the_pad_angle_as_written() {
        // KiCad writes a pad's angle as its absolute orientation, so the
        // footprint's own rotation is not added to it. Footprint at 90
        // degrees, pad at (-1 0) in its frame with angle 90: the position
        // turns to (30, 21) and the 2 x 0.6 bar stands vertical there.
        let hits = |via: (f64, f64)| {
            let text = format!(
                r#"(kicad_pcb
                  (version 20260206)
                  (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
                  (net 0 "")
                  (net 1 "GND")
                  (footprint "a:1" (layer "F.Cu") (at 30 20 90)
                    (property "Reference" "U1" (at 0 0) (layer "F.SilkS"))
                    (pad "1" smd rect (at -1 0 90) (size 2 0.6) (layers "F.Cu") (net 1 "GND")))
                  (via (at {} {}) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
                  (gr_line (start 0 0) (end 50 0) (layer "Edge.Cuts") (width 0.1))
                )"#,
                via.0, via.1
            );
            check_connectivity(&board(&text), &FabricationPolicy::default())
                .via_in_pad
                .len()
        };
        // Along the bar (vertical): in. Beside it (where a bar turned a
        // second time to horizontal would reach): out.
        assert_eq!(hits((30.0, 21.9)), 1);
        assert_eq!(hits((30.9, 21.0)), 0);
    }

    #[test]
    fn a_rounded_corner_is_not_copper() {
        // 1 x 1 pad with fully rounded corners (a disc of radius 0.5):
        // a 0.3 mm hole at the square's corner is 0.2 mm off the copper,
        // more than the hole's 0.15 mm radius. A square pad has copper there.
        let pad = "roundrect (at 0 0) (size 1 1) (roundrect_rratio 0.5)";
        assert_eq!(via_in_pad_hits(pad, (0.5, 0.5)), 0);
        assert_eq!(via_in_pad_hits("rect (at 0 0) (size 1 1)", (0.5, 0.5)), 1);
        assert_eq!(via_in_pad_hits(pad, (0.3, 0.3)), 1);
    }

    #[test]
    fn via_in_pad_is_reported_only_when_policy_forbids_it() {
        let text = r#"(kicad_pcb
          (version 20260206)
          (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
          (net 0 "")
          (net 1 "GND")
          (footprint "a:1" (layer "F.Cu") (at 0 0)
            (property "Reference" "R1" (at 0 0) (layer "F.SilkS"))
            (pad "1" smd rect (at 0 0) (size 2 2) (layers "F.Cu") (net 1 "GND"))
            (pad "2" smd rect (at 6 0) (size 1 1) (layers "F.Cu") (net 1 "GND")))
          (via (at 0 0) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
          (segment (start 0 0) (end 6 0) (width 0.25) (layer "F.Cu") (net 1))
          (gr_line (start 0 0) (end 10 0) (layer "Edge.Cuts") (width 0.1))
        )"#;
        let strict = check_connectivity(&board(text), &FabricationPolicy::default());
        assert!(
            !strict.via_in_pad.is_empty(),
            "a via inside a pad must be seen"
        );
        assert!(!strict.is_clean());

        let permissive = check_connectivity(
            &board(text),
            &FabricationPolicy {
                allow_via_in_pad: true,
                ..FabricationPolicy::default()
            },
        );
        // The finding is still recorded; policy decides whether it blocks,
        // and that decision is made by the caller reading the report.
        assert!(!permissive.via_in_pad.is_empty());
        let approved = FabricationPolicy {
            allow_via_in_pad: true,
            ..FabricationPolicy::default()
        };
        assert!(permissive.blocking_reasons_under(&approved).is_empty());
        assert_eq!(
            strict
                .blocking_reasons_under(&FabricationPolicy::default())
                .len(),
            1
        );
    }

    #[test]
    fn undersized_copper_is_reported_against_the_policy_minimums() {
        let routed = SAMPLE_BOARD
            .replace("(width 0.25)", "(width 0.1)")
            .replace("(drill 0.4)", "(drill 0.15)");
        let report = check_connectivity(
            &board(&routed),
            &FabricationPolicy {
                min_track_width_nm: 127_000,
                min_drill_diameter_nm: 300_000,
                ..FabricationPolicy::default()
            },
        );
        assert!(!report.undersized_tracks.is_empty());
        assert!(!report.undersized_vias.is_empty());
        assert!(!report.is_clean());
    }

    #[test]
    fn topology_comparison_passes_on_an_unchanged_board() {
        let baseline = board(SAMPLE_BOARD);
        let report = compare_topology(&baseline, &baseline.clone());
        assert!(report.is_clean(), "{:?}", report.blocking_reasons());
    }

    #[test]
    fn a_dropped_footprint_is_a_topological_failure() {
        let baseline = board(SAMPLE_BOARD);
        let routed = board(&SAMPLE_BOARD.replace("\"U1\"", "\"U9\""));
        let report = compare_topology(&baseline, &routed);
        assert!(!report.is_clean());
        assert!(report.missing_footprints.contains(&"U1".to_string()));
        assert!(report.extra_footprints.contains(&"U9".to_string()));
    }

    #[test]
    fn locked_copper_has_to_survive_the_routing() {
        let with = |copper: &str| {
            let text = SAMPLE_BOARD.trim_end();
            board(&format!("{}\n{copper}\n)", text.strip_suffix(')').unwrap()))
        };
        let via = |x: &str, size: &str, lock: &str| {
            format!(
                "(via (at {x} 5) (size {size}) (drill 0.3) (layers \"F.Cu\" \"B.Cu\") {lock} (net 1))"
            )
        };
        let track = |a: &str, b: &str, lock: &str| {
            format!(
                "(segment (start {a} 6) (end {b} 6) (width 0.2) {lock} (layer \"F.Cu\") (net 1))"
            )
        };
        let locked = "(locked yes)";
        let baseline = with(&format!(
            "{}{}",
            via("5", "0.6", locked),
            track("1", "4", locked)
        ));
        let lost = |copper: &str| compare_topology(&baseline, &with(copper)).lost_locked_copper;

        // The lock itself may go, and the track may come back in pieces.
        let pieces = format!(
            "{}{}{}",
            via("5", "0.6", ""),
            track("4", "2", ""),
            track("1", "2", "")
        );
        assert_eq!(lost(&pieces), Vec::<String>::new());
        // Moved, resized, gone, and cut short.
        let whole = track("1", "4", "");
        assert_eq!(lost(&format!("{whole}{}", via("5.1", "0.6", ""))).len(), 1);
        assert_eq!(lost(&format!("{whole}{}", via("5", "0.5", ""))).len(), 1);
        assert_eq!(lost("").len(), 2);
        let short = format!("{}{}", via("5", "0.6", ""), track("1", "3", ""));
        let reasons = compare_topology(&baseline, &with(&short)).blocking_reasons();
        assert!(
            reasons.iter().any(|r| r.contains("the locked track from")),
            "{reasons:?}"
        );
        // Copper that is not locked may go.
        let free = with(&via("5", "0.6", ""));
        assert!(compare_topology(&free, &with("")).is_clean());
    }

    #[test]
    fn a_dropped_net_or_layer_is_a_topological_failure() {
        let baseline = board(SAMPLE_BOARD);
        let routed = board(&SAMPLE_BOARD.replace("(net 1 \"GND\")\n  ", ""));
        assert!(!compare_topology(&baseline, &routed).is_clean());

        let routed = board(&SAMPLE_BOARD.replace("(31 \"B.Cu\" signal)", "(31 \"In1.Cu\" signal)"));
        let report = compare_topology(&baseline, &routed);
        assert!(report.missing_layers.contains(&"B.Cu".to_string()));
    }

    #[test]
    fn a_renetted_pad_is_reported_separately_from_a_missing_one() {
        // These are different defects: a missing pad is lost copper, a
        // renetted pad is copper that went somewhere it must not. Only
        // U1's pad moves nets, so R1 stays connected and the report names
        // exactly one pad.
        let baseline = board(SAMPLE_BOARD);
        let relocated = SAMPLE_BOARD.replace(
            r#"(pad "1" smd roundrect (at -1 0) (size 0.6 0.3)
      (layers "B.Cu" "B.Paste" "B.Mask") (net 2 "SDA"))"#,
            r#"(pad "1" smd roundrect (at -1 0) (size 0.6 0.3)
      (layers "B.Cu" "B.Paste" "B.Mask") (net 1 "GND"))"#,
        );
        assert_ne!(relocated, SAMPLE_BOARD, "the fixture edit must apply");
        let routed = board(&relocated);
        let report = compare_topology(&baseline, &routed);
        assert!(!report.renet_pads.is_empty(), "{report:?}");
        assert!(
            report
                .blocking_reasons()
                .iter()
                .any(|r| r.contains("changed net"))
        );
    }

    #[test]
    fn a_missing_outline_is_a_topological_failure() {
        let baseline = board(SAMPLE_BOARD);
        let routed = board(&SAMPLE_BOARD.replace("Edge.Cuts", "F.SilkS"));
        let report = compare_topology(&baseline, &routed);
        assert!(!report.outline_present);
        assert!(
            report
                .blocking_reasons()
                .iter()
                .any(|r| r.contains("outline"))
        );
    }

    #[test]
    fn a_verdict_with_no_findings_but_an_unperformed_check_is_not_ready() {
        // The fail-closed rule: "we could not check" is not "it passed".
        let verdict = FabricationVerdict {
            fabrication_ready: false,
            blocking_reasons: Vec::new(),
            unavailable_checks: vec!["kicad-cli pcb drc could not be run".to_string()],
            ..FabricationVerdict::default()
        };
        assert!(!verdict.fabrication_ready);
        assert!(!verdict.has_blocking_findings());
        assert_eq!(verdict.blocking_count(), 1);
        // And that maps to review, not failure: copper exists, nothing
        // blocking was found.
        assert_eq!(
            crate::result::RouteReport::state_for_verdict(&verdict),
            crate::result::RouteState::ReviewRequired
        );
    }

    /// A board where `R1.2` carries no net, so the design left that pin
    /// unassigned and the router has nothing to have dropped.
    const UNASSIGNED_PIN_BOARD: &str = r#"(kicad_pcb
  (version 20260206)
  (generator "synth-eda")
  (layers
    (0 "F.Cu" signal)
    (44 "Edge.Cuts" user)
  )
  (net 0 "")
  (net 1 "GND")
  (footprint "Resistor_SMD:R_0603_1608Metric"
    (layer "F.Cu")
    (at 10 20)
    (property "Reference" "R1" (at 0 -1) (layer "F.SilkS"))
    (pad "1" smd roundrect (at -0.825 0) (size 0.8 0.95)
      (layers "F.Cu" "F.Paste" "F.Mask") (net 1 "GND"))
    (pad "2" smd roundrect (at 0.825 0) (size 0.8 0.95)
      (layers "F.Cu" "F.Paste" "F.Mask") (net 0 ""))
  )
  (footprint "Resistor_SMD:R_0603_1608Metric"
    (layer "F.Cu")
    (at 20 20)
    (property "Reference" "R2" (at 0 -1) (layer "F.SilkS"))
    (pad "1" smd roundrect (at -0.825 0) (size 0.8 0.95)
      (layers "F.Cu" "F.Paste" "F.Mask") (net 1 "GND"))
    (pad "2" smd roundrect (at 0.825 0) (size 0.8 0.95)
      (layers "F.Cu" "F.Paste" "F.Mask") (net 0 ""))
  )
  (segment (start 9.175 20) (end 19.175 20) (width 0.25) (layer "F.Cu") (net 1))
  (gr_line (start 0 0) (end 40 0) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 0 30) (end 40 30) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 0 0) (end 0 30) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 40 0) (end 40 30) (layer "Edge.Cuts") (width 0.1))
)"#;

    // A through-hole pad joined to a pad on the far side, the way KiCad
    // writes a THT net: the pads carry a wildcard copper layer rather than a
    // named one.
    const THROUGH_HOLE_BOARD: &str = r#"(kicad_pcb
  (version 20260206)
  (generator "synth-eda")
  (layers
    (0 "F.Cu" signal)
    (31 "B.Cu" signal)
    (44 "Edge.Cuts" user)
  )
  (net 0 "")
  (net 1 "SIG")
  (footprint "Connector:Pin_1x02"
    (layer "F.Cu")
    (at 10 20)
    (property "Reference" "J1" (at 0 -1) (layer "F.SilkS"))
    (pad "1" thru_hole circle (at 0 0) (size 1.6 1.6) (drill 0.8)
      (layers "*.Cu" "*.Mask") (net 1 "SIG"))
    (pad "2" thru_hole circle (at 2.54 0) (size 1.6 1.6) (drill 0.8)
      (layers "*.Cu" "*.Mask") (net 0 ""))
  )
  (footprint "Package_QFN:QFN-32"
    (layer "B.Cu")
    (at 30 20)
    (property "Reference" "U1" (at 0 -1) (layer "B.SilkS"))
    (pad "1" smd roundrect (at -1 0) (size 0.6 0.3)
      (layers "B.Cu" "B.Paste" "B.Mask") (net 1 "SIG"))
  )
  (segment (start 10 20) (end 29 20) (width 0.25) (layer "B.Cu") (net 1))
  (gr_line (start 0 0) (end 40 0) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 0 0) (end 0 30) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 40 0) (end 40 30) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 0 30) (end 40 30) (layer "Edge.Cuts") (width 0.1))
)"#;

    /// A ground net completed by a plane: two pads joined only by a filled
    /// zone, with the zone naming its net the way a table-less board does.
    const PLANE_BOARD: &str = r#"(kicad_pcb
  (version 20260206)
  (generator "pcbnew")
  (layers
    (0 "F.Cu" signal)
    (44 "Edge.Cuts" user)
  )
  (footprint "Connector:Pin_1x02"
    (layer "F.Cu")
    (at 10 20)
    (property "Reference" "J1" (at 0 -1) (layer "F.SilkS"))
    (pad "1" thru_hole circle (at 0 0) (size 1.6 1.6) (drill 0.8)
      (layers "*.Cu" "*.Mask") (net "GND"))
    (pad "2" thru_hole circle (at 20 20) (size 1.6 1.6) (drill 0.8)
      (layers "*.Cu" "*.Mask") (net "GND"))
  )
  (zone
    (net "GND")
    (layer "F.Cu")
    (fill yes)
    (polygon (pts (xy 0 0) (xy 40 0) (xy 40 40) (xy 0 40)))
  )
  (gr_line (start 0 0) (end 40 0) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 0 0) (end 0 40) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 40 0) (end 40 40) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 0 40) (end 40 40) (layer "Edge.Cuts") (width 0.1))
)"#;

    #[test]
    fn a_filled_plane_connects_its_nets_pads() {
        // A ground net is normally routed as a plane, not as a trace to every
        // pad. Counting only tracks reported every plane-backed net as open
        // however correctly it was routed.
        let report = check_connectivity(&board(PLANE_BOARD), &FabricationPolicy::default());
        assert_eq!(report.connected_nets, 1, "{report:?}");
        assert!(report.open.is_empty(), "{report:?}");
    }

    #[test]
    fn a_zone_whose_net_is_name_only_still_connects_its_pads() {
        // KiCadRoutingTools writes a board with no net table, so the zone
        // binds its net as `(net "GND")` with no code. Reading only the
        // numeric form left the pour unassigned and the net read as open.
        let report = check_connectivity(&board(PLANE_BOARD), &FabricationPolicy::default());
        assert!(report.open.is_empty(), "{report:?}");
    }

    #[test]
    fn a_zone_of_another_net_does_not_join_pads() {
        // The pour is a conductor of its own net; treating it as common
        // copper would short two nets together.
        // Only the zone's net moves; the pads stay on GND.
        let text = PLANE_BOARD.replace("(zone\n    (net \"GND\")", "(zone\n    (net \"OTHER\")");
        let report = check_connectivity(&board(&text), &FabricationPolicy::default());
        assert_eq!(
            report.open_nets, 1,
            "the pour must not join them: {report:?}"
        );
    }

    #[test]
    fn a_zone_does_not_join_a_pad_that_keeps_zones_off() {
        // KiCad leaves a gap round such a pad, so the net is open without a
        // track. A pad's own setting wins over its footprint's.
        let on_pad = PLANE_BOARD.replacen("(net \"GND\"))", "(net \"GND\") (zone_connect 0))", 1);
        let on_footprint = PLANE_BOARD.replace("(at 10 20)", "(at 10 20) (zone_connect 0)");
        let overridden = on_footprint.replace("(net \"GND\"))", "(net \"GND\") (zone_connect 2))");
        for (text, open) in [(on_pad, 1), (on_footprint, 1), (overridden, 0)] {
            assert_ne!(text, PLANE_BOARD);
            let report = check_connectivity(&board(&text), &FabricationPolicy::default());
            assert_eq!(report.open_nets, open, "{report:?}");
        }
    }

    #[test]
    fn an_unfilled_zone_is_not_copper() {
        // `(fill no)` leaves the outline as a drawing, not a conductor.
        let text = PLANE_BOARD.replace("(fill yes)", "(fill no)");
        let report = check_connectivity(&board(&text), &FabricationPolicy::default());
        assert_eq!(report.open_nets, 1, "{report:?}");
    }

    #[test]
    fn a_through_hole_pad_is_routable_from_a_track_on_any_copper_layer() {
        // KiCad writes a through-hole pad's layers as `"*.Cu"`, a wildcard
        // for every copper layer. Reading that as "not copper" put the pad on
        // no layer at all, so no track could touch it and every THT net
        // reported as unroutable however well it was routed.
        let board = board(THROUGH_HOLE_BOARD);
        let report = check_connectivity(&board, &FabricationPolicy::default());
        assert!(
            report.open.is_empty(),
            "a THT pad must join the track on B.Cu: {report:?}"
        );
        assert_eq!(report.connected_nets, 1);
    }

    #[test]
    fn a_through_hole_pad_joins_a_via_from_any_copper_layer() {
        let text = THROUGH_HOLE_BOARD.replace(
            r#"(segment (start 10 20) (end 29 20) (width 0.25) (layer "B.Cu") (net 1))"#,
            r#"(via (at 10 20) (size 0.8) (drill 0.4) (layers "F.Cu" "B.Cu") (net 1))
  (segment (start 10 20) (end 29 20) (width 0.25) (layer "B.Cu") (net 1))"#,
        );
        let report = check_connectivity(&board(&text), &FabricationPolicy::default());
        assert!(report.open.is_empty(), "{report:?}");
    }

    #[test]
    fn a_pad_the_design_left_unassigned_is_not_a_routing_failure() {
        // Net 0 in both boards: the design never assigned the pin, so there is
        // nothing for the router to have dropped. KiCad DRC remains the
        // authority on whether an unassigned pin is acceptable.
        let baseline = board(UNASSIGNED_PIN_BOARD);
        let routed = board(UNASSIGNED_PIN_BOARD);
        let mut report = check_connectivity(&routed, &FabricationPolicy::default());
        assert!(
            !report.unconnected_pads.is_empty(),
            "the fixture must exercise the case"
        );
        report.unconnected_pads.retain(|pad| {
            baseline
                .pads()
                .find(|p| p.id() == *pad)
                .and_then(|p| p.net)
                .is_some_and(|net| net != 0)
        });
        assert!(
            report.unconnected_pads.is_empty(),
            "an unassigned pin must not fail the export: {report:?}"
        );
        assert!(report.blocking_reasons().is_empty(), "{report:?}");
    }

    #[test]
    fn a_pad_that_carried_a_net_in_the_baseline_and_lost_it_is_a_failure() {
        // The counterpart: the baseline *did* bind the pad, so the candidate's
        // net 0 is the router's doing and has to block.
        let baseline = board(&UNASSIGNED_PIN_BOARD.replace(
            r#"(layers "F.Cu" "F.Paste" "F.Mask") (net 0 ""))"#,
            r#"(layers "F.Cu" "F.Paste" "F.Mask") (net 1 "GND"))"#,
        ));
        let routed = board(UNASSIGNED_PIN_BOARD);
        let mut report = check_connectivity(&routed, &FabricationPolicy::default());
        report.unconnected_pads.retain(|pad| {
            baseline
                .pads()
                .find(|p| p.id() == *pad)
                .and_then(|p| p.net)
                .is_some_and(|net| net != 0)
        });
        assert!(
            report
                .blocking_reasons()
                .iter()
                .any(|r| r.contains("carries no net")),
            "a net lost from the baseline is a routing failure: {report:?}"
        );
    }

    #[test]
    fn a_clean_verdict_is_fabrication_ready() {
        let verdict = FabricationVerdict::ready();
        assert!(verdict.fabrication_ready);
        assert_eq!(verdict.blocking_count(), 0);
        assert_eq!(
            crate::result::RouteReport::state_for_verdict(&verdict),
            crate::result::RouteState::Routed
        );
    }

    #[test]
    fn a_router_claim_that_disagrees_with_the_copper_is_recorded() {
        let report = ConnectivityReport {
            connected_nets: 3,
            ..ConnectivityReport::default()
        };
        assert!(router_claim_disagreements(3, &report).is_empty());
        let disagreements = router_claim_disagreements(9, &report);
        assert_eq!(disagreements.len(), 1);
        assert!(disagreements[0].contains('9'));
    }

    #[test]
    fn copper_that_is_meant_to_touch_survives_coordinate_rounding() {
        // Routers write four decimal places, so a track that ends exactly
        // on a pad centre lands a few hundred nanometres away. Missing
        // that would report every routed net as open.
        let text = r#"(kicad_pcb
          (version 20260206)
          (layers (0 "F.Cu" signal) (44 "Edge.Cuts" user))
          (net 0 "")
          (net 1 "SIG")
          (footprint "a:1" (layer "F.Cu") (at 10 10)
            (property "Reference" "R1" (at 0 0) (layer "F.SilkS"))
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 1 "SIG")))
          (footprint "a:1" (layer "F.Cu") (at 20 10)
            (property "Reference" "R2" (at 0 0) (layer "F.SilkS"))
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 1 "SIG")))
          (segment (start 10.5001 10.0001) (end 20 10) (width 0.25) (layer "F.Cu") (net 1))
          (gr_line (start 0 0) (end 30 0) (layer "Edge.Cuts") (width 0.1))
        )"#;
        let report = check_connectivity(&board(text), &FabricationPolicy::default());
        assert_eq!(report.open_nets, 0, "{:?}", report.open);
        assert_eq!(report.connected_nets, 1);
    }

    #[test]
    fn a_gap_wider_than_the_tolerance_is_reported_open() {
        let text = r#"(kicad_pcb
          (version 20260206)
          (layers (0 "F.Cu" signal) (44 "Edge.Cuts" user))
          (net 0 "")
          (net 1 "SIG")
          (footprint "a:1" (layer "F.Cu") (at 10 10)
            (property "Reference" "R1" (at 0 0) (layer "F.SilkS"))
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 1 "SIG")))
          (footprint "a:1" (layer "F.Cu") (at 20 10)
            (property "Reference" "R2" (at 0 0) (layer "F.SilkS"))
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 1 "SIG")))
          (segment (start 12 10) (end 18 10) (width 0.25) (layer "F.Cu") (net 1))
          (gr_line (start 0 0) (end 30 0) (layer "Edge.Cuts") (width 0.1))
        )"#;
        let report = check_connectivity(&board(text), &FabricationPolicy::default());
        assert_eq!(report.open_nets, 1, "a real gap must not be forgiven");
    }

    #[test]
    fn union_find_merges_transitively() {
        let mut uf = UnionFind::new(4);
        uf.union(0, 1);
        uf.union(1, 2);
        assert_eq!(uf.find(0), uf.find(2));
        assert_ne!(uf.find(0), uf.find(3));
        uf.union(0, 3);
        assert_eq!(uf.find(0), uf.find(3));
    }

    #[test]
    fn intersecting_segments_report_zero_distance() {
        let a0 = Point::new(mm_to_nm(0.0), mm_to_nm(0.0));
        let a1 = Point::new(mm_to_nm(10.0), mm_to_nm(0.0));
        let b0 = Point::new(mm_to_nm(5.0), mm_to_nm(-5.0));
        let b1 = Point::new(mm_to_nm(5.0), mm_to_nm(5.0));
        assert_eq!(segment_distance(a0, a1, b0, b1), 0);
    }

    /// Two pads 20 mm apart on one net, joined by `tracks`.
    fn two_pads_with(tracks: &str) -> PcbBoard {
        board(&format!(
            r#"(kicad_pcb
              (version 20260206)
              (layers (0 "F.Cu" signal) (31 "B.Cu" signal))
              (net 0 "")
              (net 1 "SIG")
              (footprint "a:1" (layer "F.Cu") (at 0 0)
                (property "Reference" "R1" (at 0 0) (layer "F.SilkS"))
                (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 1 "SIG")))
              (footprint "a:1" (layer "F.Cu") (at 20 0)
                (property "Reference" "R2" (at 0 0) (layer "F.SilkS"))
                (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 1 "SIG")))
              {tracks}
            )"#
        ))
    }

    #[test]
    /// Every cross product of a collinear pair is zero, so a crossing test
    /// that accepts zero on both sides joined any two tracks on one line,
    /// however far apart (absmach/synth#123).
    fn collinear_tracks_with_a_gap_between_them_do_not_touch() {
        let a0 = Point::new(mm_to_nm(0.0), mm_to_nm(0.0));
        let a1 = Point::new(mm_to_nm(7.0), mm_to_nm(0.0));
        let b0 = Point::new(mm_to_nm(13.0), mm_to_nm(0.0));
        let b1 = Point::new(mm_to_nm(20.0), mm_to_nm(0.0));
        assert!(!segments_intersect(a0, a1, b0, b1));
        assert_eq!(segment_distance(a0, a1, b0, b1), mm_to_nm(6.0));
    }

    #[test]
    fn a_net_missing_a_collinear_span_is_reported_open() {
        let board = two_pads_with(
            r#"(segment (start 0 0) (end 7 0) (width 0.25) (layer "F.Cu") (net 1))
               (segment (start 13 0) (end 20 0) (width 0.25) (layer "F.Cu") (net 1))"#,
        );
        let report = check_connectivity(&board, &FabricationPolicy::default());
        assert_eq!(report.open_nets, 1, "a 6 mm gap is not copper: {report:?}");
        assert_eq!(report.connected_nets, 0);
    }

    #[test]
    fn overlapping_and_end_to_end_collinear_tracks_still_touch() {
        let overlapping = two_pads_with(
            r#"(segment (start 0 0) (end 12 0) (width 0.25) (layer "F.Cu") (net 1))
               (segment (start 8 0) (end 20 0) (width 0.25) (layer "F.Cu") (net 1))"#,
        );
        let end_to_end = two_pads_with(
            r#"(segment (start 0 0) (end 10 0) (width 0.25) (layer "F.Cu") (net 1))
               (segment (start 10 0) (end 20 0) (width 0.25) (layer "F.Cu") (net 1))"#,
        );
        for board in [overlapping, end_to_end] {
            let report = check_connectivity(&board, &FabricationPolicy::default());
            assert_eq!(report.open_nets, 0, "{:?}", report.open);
            assert_eq!(report.connected_nets, 1);
        }
    }

    /// A SOT-223 whose pin 2 and tab are both numbered `2`, the tab far from
    /// the pin, and a capacitor on the same net. The tab is written first, so
    /// a map keyed by `<ref>.<number>` keeps the pin and drops the tab.
    fn sot223_with(track: &str) -> PcbBoard {
        board(&format!(
            r#"(kicad_pcb
              (version 20260206)
              (layers (0 "F.Cu" signal) (31 "B.Cu" signal))
              (net 0 "")
              (net 1 "VOUT")
              (footprint "Package_TO_SOT_SMD:SOT-223-3_TabPin2" (layer "F.Cu") (at 10 10)
                (property "Reference" "U3" (at 0 0) (layer "F.SilkS"))
                (pad "2" smd rect (at 0 -3.15) (size 3.5 2) (layers "F.Cu") (net 1 "VOUT"))
                (pad "2" smd rect (at 0 3.15) (size 2 1.5) (layers "F.Cu") (net 1 "VOUT")))
              (footprint "a:1" (layer "F.Cu") (at 10 0)
                (property "Reference" "C1" (at 0 0) (layer "F.SilkS"))
                (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 1 "VOUT")))
              {track}
            )"#
        ))
    }

    #[test]
    /// Reaching the tab reaches pin 2: the two copper areas share a number
    /// and are one node inside the package. Keyed by `<ref>.<number>`, one
    /// area was dropped and the net read open though DRC found no
    /// unconnected pad.
    fn a_track_to_the_tab_of_a_repeated_pad_number_reaches_the_pin() {
        // C1 at (10, 0) to the tab at (10, 6.85).
        let board = sot223_with(
            r#"(segment (start 10 0) (end 10 6.85) (width 0.25) (layer "F.Cu") (net 1))"#,
        );
        let report = check_connectivity(&board, &FabricationPolicy::default());
        assert_eq!(report.open_nets, 0, "{:?}", report.open);
        assert_eq!(report.connected_nets, 1);
    }

    #[test]
    fn every_copper_area_of_a_repeated_pad_number_is_in_the_graph() {
        // The track lands only on the tab's copper at (10, 6.85), which is
        // the area a name-keyed map dropped in favour of the pin at y 13.15.
        let routed = sot223_with(
            r#"(segment (start 10 0) (end 10 6.85) (width 0.25) (layer "F.Cu") (net 1))"#,
        );
        let unrouted = sot223_with("");
        assert_eq!(
            check_connectivity(&routed, &FabricationPolicy::default()).open_nets,
            0
        );
        let open = check_connectivity(&unrouted, &FabricationPolicy::default());
        assert_eq!(open.open_nets, 1, "no track: still open");
        assert_eq!(
            open.open[0].pad_count, 2,
            "the pin counts once however many copper areas it has"
        );
    }

    #[test]
    fn a_malformed_candidate_is_reported_as_an_unperformed_check() {
        let err: PcbParseError = parse_sexpr("(kicad_pcb").expect_err("unclosed");
        assert!(err.to_string().contains("malformed .kicad_pcb"));
    }

    fn board_with_track(text_track: &str) -> PcbBoard {
        let text = format!(
            r#"(kicad_pcb
              (layers (0 "F.Cu" signal) (1 "In1.Cu" power) (2 "B.Cu" signal))
              (net 0 "")
              (net 1 "SIG")
              (net 2 "GND")
              {text_track}
              (zone (net 2) (net_name "GND") (layer "In1.Cu") (fill yes)
                (polygon (pts (xy 0 0) (xy 10 0) (xy 10 10) (xy 0 10)))
                (filled_polygon (layer "In1.Cu") (pts (xy 0 0) (xy 10 0) (xy 10 10) (xy 0 10)))))
            "#
        );
        PcbBoard::parse(&text).expect("board must parse")
    }

    #[test]
    fn plane_split_between_probes_on_a_short_track() {
        let mut board = board_with_track(
            r#"(segment (start 9 2) (end 9 6) (width 0.2) (layer "F.Cu") (net 1))"#,
        );
        // The endpoints and the old midpoint probe are all covered.
        let rect = |lo, hi| {
            vec![
                Point::new(0, lo),
                Point::new(10_000_000, lo),
                Point::new(10_000_000, hi),
                Point::new(0, hi),
            ]
        };
        board.zones[0].fills[0].1 = vec![rect(0, 3_000_000), rect(3_400_000, 10_000_000)];
        let splits = check_plane_splits(&board);
        assert_eq!(splits.len(), 1);
        assert!(splits[0].contains("(9.00, 3.20)"), "{splits:?}");
    }

    #[test]
    fn plane_coverage_unions_touching_and_overlapping_fills() {
        let p = |x: i64, y: i64| Point::new(x * 1_000_000, y * 1_000_000);
        let left = [p(0, 0), p(5, 0), p(5, 10), p(0, 10)];
        let right = [p(5, 0), p(10, 0), p(10, 10), p(5, 10)];
        let fills = [&left, &right, &left].map(|points| Fill::new(points));
        for (start, end) in [
            (p(10, 10), p(0, 0)),
            (p(0, 0), p(10, 0)),
            (p(5, 10), p(5, 0)),
            (p(3, 3), p(3, 3)),
        ] {
            assert_eq!(first_plane_gap(start, end, fills.iter()), None);
        }
        assert_eq!(
            first_plane_gap(p(12, 5), p(12, 5), fills.iter()),
            Some(p(12, 5))
        );
    }

    /// The sweep as it was, through every edge of every fill.
    #[allow(clippy::cast_possible_truncation)]
    fn gap_by_all_edges<'a>(
        start: Point,
        end: Point,
        mut fills: impl Iterator<Item = &'a [Point]>,
    ) -> Option<Point> {
        let relative = |p: Point| {
            (
                i128::from(p.x_nm) - i128::from(start.x_nm),
                i128::from(p.y_nm) - i128::from(start.y_nm),
            )
        };
        let (dx, dy) = relative(end);
        if dx == 0 && dy == 0 {
            return (!fills.any(|polygon| point_in_polygon(&start, polygon))).then_some(start);
        }
        let project = |(x, y): (i128, i128)| {
            if dx.abs() >= dy.abs() {
                x as f64 / dx as f64
            } else {
                y as f64 / dy as f64
            }
        };
        let side = |(x, y): (i128, i128)| dx * y - dy * x;
        let mut spans = Vec::new();
        let mut crossings = Vec::new();
        for polygon in fills {
            crossings.clear();
            // Sort crossings on the infinite line before clipping. A track
            // entirely inside a pour has no crossings on the finite segment.
            for (&a, &b) in polygon.iter().zip(polygon.iter().cycle().skip(1)) {
                let (a, b) = (relative(a), relative(b));
                let (sa, sb) = (side(a), side(b));
                if sa == 0 && sb == 0 {
                    // A coincident edge is covered from either direction.
                    let (u, v) = (project(a), project(b));
                    spans.push((u.min(v), u.max(v)));
                } else if (sa > 0) != (sb > 0) {
                    // Half-open edges count a shared vertex once at a crossing
                    // and an even number of times at a tangent.
                    crossings.push((a.0 * b.1 - a.1 * b.0) as f64 / (sb - sa) as f64);
                }
            }
            crossings.sort_unstable_by(f64::total_cmp);
            spans.extend(crossings.as_chunks::<2>().0.iter().map(|p| (p[0], p[1])));
        }
        spans.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let mut covered = 0.0_f64;
        let mut limit = 1.0_f64;
        for (lo, hi) in spans {
            if lo > covered {
                limit = lo.min(1.0);
                break;
            }
            covered = covered.max(hi);
            if covered >= 1.0 {
                return None;
            }
        }
        // Report a point inside the gap, rounded to the board's nm grid.
        let t = f64::midpoint(covered, limit);
        Some(Point::new(
            start.x_nm + (t * dx as f64).round() as i64,
            start.y_nm + (t * dy as f64).round() as i64,
        ))
    }

    /// Asking only the edges near a track gives the gap that asking all of
    /// them gives, at every angle and with ends on the fill's own corners.
    #[test]
    fn a_plane_gap_is_the_same_by_its_near_edges_as_by_all() {
        let mut seed = 11_u64;
        let mut next = |below: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            i64::try_from((seed >> 33) % below).unwrap()
        };
        let mut gaps = 0;
        for _ in 0..200 {
            let shapes: Vec<Vec<Point>> = (0..3)
                .map(|_| (0..30).map(|_| Point::new(next(40), next(40))).collect())
                .collect();
            let fills: Vec<Fill<'_>> = shapes.iter().map(|s| Fill::new(s)).collect();
            for _ in 0..50 {
                let (a, far) = (Point::new(next(50), next(50)), next(30));
                let (dx, dy) = [(far, 0), (0, far), (far, far), (far, -far), (far, 3)]
                    [usize::try_from(next(5)).unwrap()];
                let b = Point::new(a.x_nm + dx, a.y_nm + dy);
                let all = gap_by_all_edges(a, b, shapes.iter().map(Vec::as_slice));
                assert_eq!(first_plane_gap(a, b, fills.iter()), all, "{a:?} {b:?}");
                gaps += usize::from(all.is_some());
            }
        }
        assert!((500..9500).contains(&gaps), "both answers occur: {gaps}");
    }

    #[test]
    fn plane_gap_inside_concave_fill_in_both_directions() {
        let p = |x: i64, y: i64| Point::new(x * 1_000_000, y * 1_000_000);
        let shape = [
            p(0, 0),
            p(10, 0),
            p(10, 10),
            p(6, 10),
            p(6, 4),
            p(4, 4),
            p(4, 10),
            p(0, 10),
        ];
        for (start, end) in [(p(1, 1), p(9, 9)), (p(9, 9), p(1, 1))] {
            assert_eq!(
                first_plane_gap(start, end, [Fill::new(&shape)].iter()),
                Some(p(5, 5))
            );
        }
    }

    #[test]
    fn a_signal_track_over_a_plane_gap_is_flagged() {
        // The reference plane (In1.Cu) pours over x 0..10; the track at x 20
        // has no copper under it.
        let board = board_with_track(
            r#"(segment (start 20 5) (end 21 5) (width 0.25) (layer "F.Cu") (net 1))"#,
        );
        let splits = check_plane_splits(&board);
        assert_eq!(splits.len(), 1, "{splits:?}");
        assert!(
            splits[0].contains("crosses a gap in the plane pour on In1.Cu"),
            "the finding names the pour it crosses, so it is not read as no pour: {splits:?}"
        );
    }

    /// The report lists the pour itself, so a reader of the gap findings can
    /// see the board has one and how large it is.
    #[test]
    fn the_report_lists_each_plane_pour_and_its_area() {
        let board = board_with_track(
            r#"(segment (start 20 5) (end 21 5) (width 0.25) (layer "F.Cu") (net 1))"#,
        );
        let planes = plane_coverage(&board);
        assert_eq!(planes.len(), 1, "{planes:?}");
        assert_eq!(planes[0].net, "GND");
        assert_eq!(planes[0].layer, "In1.Cu");
        assert!((planes[0].filled_mm2 - 100.0).abs() < 1e-6, "{planes:?}");
    }

    #[test]
    fn a_signal_track_over_plane_copper_is_not_flagged() {
        let board = board_with_track(
            r#"(segment (start 2 5) (end 3 5) (width 0.25) (layer "F.Cu") (net 1))"#,
        );
        assert!(check_plane_splits(&board).is_empty());
    }

    fn finding(kind: &str, description: &str, references: &[&str]) -> crate::drc::DrcFinding {
        crate::drc::DrcFinding {
            violation_type: kind.to_string(),
            severity: "error".to_string(),
            description: description.to_string(),
            nets: Vec::new(),
            references: references.iter().map(ToString::to_string).collect(),
            items: Vec::new(),
        }
    }

    #[test]
    fn the_drc_reason_names_each_finding_and_its_parts() {
        let report = crate::drc::DrcReport {
            findings: vec![
                finding(
                    "clearance",
                    "Clearance violation (0.2 mm; actual 0.1 mm)",
                    &["U1", "R3"],
                ),
                finding("hole_clearance", "Hole to hole", &[]),
            ],
            unconnected_items: 0,
            unavailable_reason: None,
        };
        let reason = drc_reason(&report, 2);
        assert!(reason.starts_with("kicad-cli pcb drc reported 2 blocking violation(s): "));
        assert!(reason.contains("clearance: Clearance violation (0.2 mm; actual 0.1 mm) (U1, R3)"));
        assert!(reason.contains("hole_clearance: Hole to hole"));
    }

    #[test]
    fn the_drc_reason_caps_how_many_findings_it_lists() {
        let report = crate::drc::DrcReport {
            findings: (0..12)
                .map(|n| finding("clearance", &format!("f{n}"), &[]))
                .collect(),
            unconnected_items: 0,
            unavailable_reason: None,
        };
        let reason = drc_reason(&report, 12);
        assert!(reason.contains("f7") && !reason.contains("f8"), "{reason}");
        assert!(reason.ends_with("and 4 more"), "{reason}");
    }

    #[test]
    fn the_drc_reason_names_an_unconnected_item() {
        let mut zone = finding("unconnected_items", "Missing connection between items", &[]);
        zone.severity = "unconnected".to_string();
        zone.items = vec!["Zone [GND] on F.Cu, priority 1".to_string()];
        let report = crate::drc::DrcReport {
            findings: vec![zone],
            unconnected_items: 1,
            unavailable_reason: None,
        };
        let reason = drc_reason(&report, 1);
        assert!(
            reason.contains("Missing connection between items (Zone [GND] on F.Cu, priority 1)"),
            "{reason}"
        );
        assert!(!reason.contains("and "), "{reason}");
    }

    #[test]
    fn a_track_can_land_on_a_custom_pad_finger_but_not_in_the_gap() {
        let text = r#"(kicad_pcb
          (layers (0 "F.Cu" signal) (31 "B.Cu" signal))
          (net 0 "") (net 1 "SUPPLY")
          (footprint "Power" (layer "F.Cu") (at 10 10)
            (property "Reference" "Q1")
            (pad "5" smd custom (at 0 0) (size 1.71 2.37)
              (layers "F.Cu") (net 1 "SUPPLY") (options (anchor rect))
              (primitives
                (gr_poly (pts (xy 1.395 -0.765) (xy 0.855 -0.765)
                              (xy 0.855 -1.185) (xy 1.395 -1.185)) (width 0) (fill yes))
                (gr_poly (pts (xy 0.855 0.765) (xy 0.855 1.185)
                              (xy 1.395 1.185) (xy 1.395 0.765)) (width 0) (fill yes)))))
          (footprint "Load" (layer "F.Cu") (at 16 10)
            (property "Reference" "R1")
            (pad "1" smd rect (at 0 0) (size 1 3) (layers "F.Cu") (net 1 "SUPPLY")))
          (segment (start 11.395 8.815) (end 16 8.815) (width 0.8) (layer "F.Cu") (net 1))
        )"#;
        let opens =
            |s: &str| check_connectivity(&board(s), &FabricationPolicy::default()).open_nets;
        assert_eq!(opens(text), 0);
        assert_eq!(opens(&text.replace("8.815", "11.1")), 0);
        // Same bounding box, but no copper at the track end.
        assert_eq!(opens(&text.replace("8.815", "10")), 1);
        assert_eq!(opens(&text.replace("(fill yes)", "(fill no)")), 1);
        // Separate rectangles cannot provide an electrical path to the anchor.
        assert_eq!(opens(&text.replace("0.855", "0.955")), 1);
        assert_eq!(opens(&text.replace("11.395", "11.80")), 1);
    }

    /// A track may land in a rectangular pad's corner rather than at its
    /// centre. The corner is copper; a disc of the pad's larger half-size
    /// around its centre does not reach it, and the net then reads open even
    /// though the router's own geometry check and KiCad both see the join.
    #[test]
    fn a_track_ending_in_a_rectangular_pads_corner_is_connected() {
        let text = r#"(kicad_pcb
          (version 20260206)
          (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
          (net 0 "") (net 1 "+12V")
          (footprint "a:1" (layer "F.Cu") (at 8.1 41.4 -90)
            (property "Reference" "J1" (at 0 0) (layer "F.SilkS"))
            (pad "1" thru_hole roundrect (at 0 0 270) (size 1.7 2) (drill 1)
              (layers "*.Cu" "*.Mask") (net 1 "+12V"))
          )
          (footprint "a:1" (layer "F.Cu") (at 15.3625 44.5)
            (property "Reference" "F1" (at 0 0) (layer "F.SilkS"))
            (pad "1" smd rect (at 0 0) (size 1.125 3.4)
              (layers "F.Cu" "F.Mask" "F.Paste") (net 1 "+12V"))
          )
          (segment (start 8.9 42.2) (end 9.1 42.2) (width 0.2) (layer "F.Cu") (net 1))
          (segment (start 9.1 42.2) (end 10.3 43.4) (width 0.2) (layer "F.Cu") (net 1))
          (segment (start 10.3 43.4) (end 15.4 43.4) (width 0.2) (layer "F.Cu") (net 1))
          (gr_line (start 0 0) (end 20 50) (layer "Edge.Cuts") (width 0.1))
        )"#;
        let report = check_connectivity(&board(text), &FabricationPolicy::default());
        assert_eq!(report.open_nets, 0, "{:?}", report.open);
        assert_eq!(report.connected_nets, 1);
    }

    #[test]
    fn a_via_below_the_annular_floor_is_reported() {
        let text = r#"(kicad_pcb
          (version 20260206)
          (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
          (net 0 "") (net 1 "SIG")
          (footprint "a:1" (layer "F.Cu") (at 0 0)
            (property "Reference" "R1" (at 0 0) (layer "F.SilkS"))
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 1 "SIG"))
          )
          (footprint "a:1" (layer "F.Cu") (at 10 0)
            (property "Reference" "R2" (at 0 0) (layer "F.SilkS"))
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 1 "SIG"))
          )
          (segment (start 0 0) (end 5 0) (width 0.25) (layer "F.Cu") (net 1))
          (via (at 5 0) (size 0.25) (drill 0.15) (layers "F.Cu" "B.Cu") (net 1))
          (segment (start 5 0) (end 10 0) (width 0.25) (layer "F.Cu") (net 1))
          (gr_line (start 0 0) (end 20 10) (layer "Edge.Cuts") (width 0.1))
        )"#;
        let policy = FabricationPolicy {
            min_drill_diameter_nm: 100_000,
            min_annular_ring_nm: 75_000,
            ..FabricationPolicy::default()
        };
        let report = check_connectivity(&board(text), &policy);
        assert_eq!(report.undersized_annular.len(), 1, "{report:?}");
        assert!(report.undersized_annular[0].contains("SIG"), "{report:?}");
        assert!(report.undersized_annular[0].contains("0.050"), "{report:?}");
        assert!(
            report
                .blocking_reasons()
                .iter()
                .any(|reason| reason.contains("annular")),
            "{report:?}"
        );
    }

    /// Copper in an area with limits of its own is judged by those: the
    /// 0.4 mm via over a 0.2 mm hole and the 0.1 mm track the board-wide floor
    /// refuses are right inside the area and still refused outside it.
    #[test]
    fn copper_in_an_area_is_judged_by_the_areas_limits() {
        let text = r#"(kicad_pcb
          (version 20260206)
          (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
          (net 0 "") (net 1 "SIG")
          (footprint "a:1" (layer "F.Cu") (at 0 0)
            (property "Reference" "R1" (at 0 0) (layer "F.SilkS"))
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 1 "SIG"))
          )
          (footprint "a:1" (layer "F.Cu") (at 30 0)
            (property "Reference" "R2" (at 0 0) (layer "F.SilkS"))
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 1 "SIG"))
          )
          (segment (start 0 0) (end 5 0) (width 0.25) (layer "F.Cu") (net 1))
          (via (at 5 0) (size 0.4) (drill 0.2) (layers "F.Cu" "B.Cu") (net 1))
          (segment (start 5 0) (end 8 0) (width 0.1) (layer "F.Cu") (net 1))
          (segment (start 8 0) (end 20 0) (width 0.25) (layer "F.Cu") (net 1))
          (via (at 20 0) (size 0.4) (drill 0.2) (layers "F.Cu" "B.Cu") (net 1))
          (segment (start 20 0) (end 25 0) (width 0.1) (layer "F.Cu") (net 1))
          (segment (start 25 0) (end 30 0) (width 0.25) (layer "F.Cu") (net 1))
          (gr_line (start 0 0) (end 40 10) (layer "Edge.Cuts") (width 0.1))
        )"#;
        let mm = |v: i64| synth_ir::Length(v * 1_000_000);
        let area = synth_ir::LimitArea {
            name: "underBGA".to_string(),
            polygon: vec![
                (mm(3), mm(-2)),
                (mm(9), mm(-2)),
                (mm(9), mm(2)),
                (mm(3), mm(2)),
            ],
            layers: Vec::new(),
            limits: synth_ir::DesignLimits {
                min_trace_width: Some(synth_ir::Length(100_000)),
                min_drill: Some(synth_ir::Length(200_000)),
                min_via_diameter: Some(synth_ir::Length(400_000)),
                ..Default::default()
            },
            source_span: synth_diagnostics::Span::new(0, 0),
        };
        let board = board(text);
        let without = check_connectivity(&board, &FabricationPolicy::default());
        assert_eq!(without.undersized_vias.len(), 2, "{without:?}");
        assert_eq!(without.undersized_annular.len(), 2, "{without:?}");
        assert_eq!(without.undersized_tracks.len(), 2, "{without:?}");

        let policy = FabricationPolicy {
            areas: vec![area],
            ..FabricationPolicy::default()
        };
        let report = check_connectivity(&board, &policy);
        assert_eq!(report.undersized_vias.len(), 1, "{report:?}");
        assert!(report.undersized_vias[0].contains("(20.000"), "{report:?}");
        assert_eq!(report.undersized_annular.len(), 1, "{report:?}");
        assert!(
            report.undersized_annular[0].contains("(20.000"),
            "{report:?}"
        );
        assert_eq!(report.undersized_tracks.len(), 1, "{report:?}");
    }

    /// `jlc-filled-via`'s own happy path: a 0.35 mm land on a 0.2 mm drill is
    /// a 0.075 mm ring, valid for a filled and capped via-in-pad even though
    /// the tier's through-via floor is 0.13 mm.
    #[test]
    fn a_filled_via_in_pad_is_judged_by_its_land_not_the_barrel_ring() {
        let text = r#"(kicad_pcb
          (version 20260206)
          (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
          (net 0 "") (net 1 "SIG")
          (footprint "a:1" (layer "F.Cu") (at 0 0)
            (property "Reference" "R1" (at 0 0) (layer "F.SilkS"))
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 1 "SIG"))
          )
          (footprint "a:1" (layer "F.Cu") (at 10 0)
            (property "Reference" "R2" (at 0 0) (layer "F.SilkS"))
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 1 "SIG"))
          )
          (via (at 0 0) (size 0.35) (drill 0.2) (layers "F.Cu" "B.Cu") (net 1))
          (segment (start 0 0) (end 5 0) (width 0.25) (layer "F.Cu") (net 1))
          (segment (start 5 0) (end 10 0) (width 0.25) (layer "F.Cu") (net 1))
          (gr_line (start 0 0) (end 20 10) (layer "Edge.Cuts") (width 0.1))
        )"#;
        let policy = FabricationPolicy {
            allow_via_in_pad: true,
            process_fills_via_in_pad: true,
            via_in_pad_land_extra_nm: 150_000,
            min_drill_diameter_nm: 200_000,
            min_annular_ring_nm: 130_000,
            ..FabricationPolicy::default()
        };
        let report = check_connectivity(&board(text), &policy);
        assert!(report.undersized_annular.is_empty(), "{report:?}");
    }

    /// JLCPCB drills 0.15 mm on a multilayer board, and `jlc-advanced` allows
    /// it for a filled via-in-pad only: in the pad, with the 0.30 mm land that
    /// hole needs. The same via on a bare track, a finer hole, and the same via
    /// on a tier that states no finer hole are all still reported.
    #[test]
    fn a_fine_hole_is_accepted_only_in_a_filled_via_in_pad() {
        let template = r#"(kicad_pcb
          (version 20260206)
          (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
          (net 0 "") (net 1 "SIG")
          (footprint "a:1" (layer "F.Cu") (at 0 0)
            (property "Reference" "R1" (at 0 0) (layer "F.SilkS"))
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 1 "SIG"))
          )
          (footprint "a:1" (layer "F.Cu") (at 10 0)
            (property "Reference" "R2" (at 0 0) (layer "F.SilkS"))
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 1 "SIG"))
          )
          (via (at AT 0) (size SIZE) (drill DRILL) (layers "F.Cu" "B.Cu") (net 1))
          (segment (start 0 0) (end 5 0) (width 0.25) (layer "F.Cu") (net 1))
          (segment (start 5 0) (end 10 0) (width 0.25) (layer "F.Cu") (net 1))
          (gr_line (start 0 0) (end 20 10) (layer "Edge.Cuts") (width 0.1))
        )"#;
        let undersized = |profile: &str, at: &str, size: &str, drill: &str| {
            let mut policy = FabricationPolicy::from_profile_name(profile);
            policy.allow_via_in_pad = true;
            let text = template
                .replace("AT", at)
                .replace("SIZE", size)
                .replace("DRILL", drill);
            let report = check_connectivity(&board(&text), &policy);
            (
                report.undersized_vias.len(),
                report.undersized_annular.len(),
            )
        };
        assert_eq!(undersized("jlc-advanced", "0", "0.30", "0.15"), (0, 0));
        assert_eq!(undersized("jlc-advanced", "5", "0.30", "0.15"), (1, 1));
        assert_eq!(undersized("jlc-advanced", "0", "0.25", "0.10"), (1, 1));
        assert_eq!(undersized("jlc-filled-via", "0", "0.30", "0.15"), (1, 1));
    }

    /// The exemption is the land the guide gives, not any via in a pad: a
    /// 0.25/0.15 via is below the 0.30 mm land its 0.15 mm drill needs, so its
    /// 0.05 mm ring is still reported.
    #[test]
    fn a_via_in_pad_below_the_process_land_is_still_reported() {
        let text = r#"(kicad_pcb
          (version 20260206)
          (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
          (net 0 "") (net 1 "SIG")
          (footprint "a:1" (layer "F.Cu") (at 0 0)
            (property "Reference" "R1" (at 0 0) (layer "F.SilkS"))
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 1 "SIG"))
          )
          (footprint "a:1" (layer "F.Cu") (at 10 0)
            (property "Reference" "R2" (at 0 0) (layer "F.SilkS"))
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 1 "SIG"))
          )
          (via (at 0 0) (size 0.25) (drill 0.15) (layers "F.Cu" "B.Cu") (net 1))
          (segment (start 0 0) (end 5 0) (width 0.25) (layer "F.Cu") (net 1))
          (segment (start 5 0) (end 10 0) (width 0.25) (layer "F.Cu") (net 1))
          (gr_line (start 0 0) (end 20 10) (layer "Edge.Cuts") (width 0.1))
        )"#;
        let policy = FabricationPolicy {
            allow_via_in_pad: true,
            process_fills_via_in_pad: true,
            via_in_pad_land_extra_nm: 150_000,
            min_drill_diameter_nm: 100_000,
            min_annular_ring_nm: 75_000,
            ..FabricationPolicy::default()
        };
        let report = check_connectivity(&board(text), &policy);
        assert_eq!(report.undersized_annular.len(), 1, "{report:?}");
        assert!(report.undersized_annular[0].contains("0.050"), "{report:?}");
    }
}

#[cfg(test)]
mod diff_pair_skew_tests {
    use super::*;
    use crate::contract::DiffPairRequest;
    use crate::pcb_read::PcbBoard;

    fn pair(positive: &str, negative: &str, max_skew_nm: i64) -> DiffPairRequest {
        DiffPairRequest {
            positive: positive.to_string(),
            negative: negative.to_string(),
            max_skew_nm: Some(max_skew_nm),
        }
    }

    /// A board whose halves carry the copper given: `positive_mm` and
    /// `negative_mm` of straight track on net `USB_DP` / `USB_DN`.
    fn routed_board(positive_mm: f64, negative_mm: f64) -> PcbBoard {
        let text = format!(
            r#"(kicad_pcb
              (version 20260206)
              (generator "synth-eda")
              (layers (0 "F.Cu" signal) (31 "B.Cu" signal))
              (net 0 "") (net 1 "USB_DP") (net 2 "USB_DN")
              (segment (start 10 10) (end {p} 10) (width 0.25) (layer "F.Cu") (net 1))
              (segment (start 10 12) (end {n} 12) (width 0.25) (layer "F.Cu") (net 2))
              (gr_line (start 0 0) (end 40 40) (layer "Edge.Cuts") (width 0.1))
            )"#,
            p = 10.0 + positive_mm,
            n = 10.0 + negative_mm,
        );
        PcbBoard::parse(&text).expect("fixture parses")
    }

    #[test]
    fn a_pair_inside_its_budget_is_not_a_finding() {
        let board = routed_board(10.0, 10.0);
        let pairs = [pair("USB_DP", "USB_DN", 300_000)];
        assert!(check_diff_pair_skew(&board, &pairs).is_empty());
    }

    #[test]
    fn a_pair_outside_its_budget_blocks_and_names_the_pair() {
        let board = routed_board(10.0, 10.4);
        let pairs = [pair("USB_DP", "USB_DN", 150_000)];
        let findings = check_diff_pair_skew(&board, &pairs);
        assert_eq!(findings.len(), 1, "{findings:?}");
        let finding = &findings[0];
        assert!(finding.contains("pair `USB_DP`/`USB_DN`"), "{finding}");
        assert!(finding.contains("0.400 mm"), "{finding}");
        assert!(finding.contains("0.150 mm"), "{finding}");
        assert!(finding.contains("E-SYNTH-DRC-014"), "{finding}");
    }

    #[test]
    fn a_half_without_copper_is_skipped_not_blocked() {
        // Only the positive half routed: the connectivity pass reports the
        // open net; a skew against nothing is not this check's finding.
        let board = routed_board(10.0, 0.0);
        let pairs = [pair("USB_DP", "USB_DN", 150_000)];
        assert!(check_diff_pair_skew(&board, &pairs).is_empty());
    }

    #[test]
    fn a_pair_with_no_declared_budget_is_not_enforced() {
        let board = routed_board(10.0, 10.4);
        let pairs = [DiffPairRequest {
            positive: "USB_DP".to_string(),
            negative: "USB_DN".to_string(),
            max_skew_nm: None,
        }];
        assert!(check_diff_pair_skew(&board, &pairs).is_empty());
    }

    #[test]
    fn a_board_without_the_pair_copper_has_no_finding() {
        let board = routed_board(10.0, 10.4);
        let pairs = [pair("DP", "DN", 150_000)];
        assert!(check_diff_pair_skew(&board, &pairs).is_empty());
    }

    #[test]
    fn skew_uses_the_segments_euclidean_length_not_manhattan() {
        // A 10 x 10 mm diagonal carries 14.142 mm of copper, not the 20 mm
        // Manhattan measuring would call it. The negative half is 15 mm
        // straight, so the halves are 0.858 mm apart and inside a 1 mm
        // budget; a Manhattan count would report 5 mm of skew.
        let text = r#"(kicad_pcb
          (version 20260206)
          (generator "synth-eda")
          (layers (0 "F.Cu" signal) (31 "B.Cu" signal))
          (net 0 "") (net 1 "USB_DP") (net 2 "USB_DN")
          (segment (start 10 10) (end 20 20) (width 0.25) (layer "F.Cu") (net 1))
          (segment (start 10 12) (end 25 12) (width 0.25) (layer "F.Cu") (net 2))
          (gr_line (start 0 0) (end 40 40) (layer "Edge.Cuts") (width 0.1))
        )"#;
        let board = PcbBoard::parse(text).expect("fixture parses");
        let pairs = [pair("USB_DP", "USB_DN", 1_000_000)];
        let findings = check_diff_pair_skew(&board, &pairs);
        assert!(findings.is_empty(), "{findings:?}");
    }

    #[test]
    fn the_budget_is_measured_from_copper_not_from_the_router_s_claim() {
        // 0.15 mm of declared skew on a pair delivering exactly 0.15 mm:
        // measured, inside, released.
        let board = routed_board(10.0, 10.15);
        let pairs = [pair("USB_DP", "USB_DN", 150_000)];
        assert!(check_diff_pair_skew(&board, &pairs).is_empty());
    }
}
