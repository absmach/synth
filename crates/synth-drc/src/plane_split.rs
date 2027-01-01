// SPDX-License-Identifier: Apache-2.0

//! Reference-plane continuity (`W-SYNTH-DRC-029`).
//!
//! A signal's return current flows in the plane under it. When the trace
//! crosses a gap in that plane — a split between pours, a slot, a cluster of
//! antipads, the edge of the pour — the return has to go around, and the loop
//! that opens radiates and distorts the edge. This rule reads the copper
//! KiCad actually poured (`filled_polygon`) on the plane layers beside each
//! routed signal and reports the runs that have no reference under them.
//!
//! It is the routed counterpart of `E-SYNTH-POWER-017` (the schematic ground
//! domain) and does for copper what `W-SYNTH-DRC-016` does for vias.
//!
//! Advisory: how much of a return-path detour an edge tolerates depends on
//! the signalling, and a 2-layer board with signals on both sides has no
//! continuous plane to keep at all — those boards are skipped with a note
//! rather than failed.
//!
//! A pour that has never been refilled has no `filled_polygon`, so the rule
//! reports the clearance as **not measured** (`W-SYNTH-DRC-029`) instead of
//! reading an empty fill as a clean board.

// Board coordinates are far below f64's mantissa; see `dfm.rs`.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

use std::collections::{BTreeMap, BTreeSet};

use synth_geometry::nm_to_mm;
use synth_ir::{Board, NetId};

use crate::edge_index::EdgeIndex;
use crate::pcb_read::{PcbBoard, Point};
use crate::signal_integrity::{
    ground_net_names, return_path_critical_net_names, return_path_medium_net_names,
};
use crate::{Findings, Violation};

/// Rule code.
pub const CODE: &str = "W-SYNTH-DRC-029";

/// The shortest run of a trace with no reference copper under it that counts
/// as a gap, in nanometres. A pour clears its own pads and vias, so a trace
/// passing beside one of those clearances is uncovered for a fraction of a
/// millimetre: the antipad clips traced on the corpus measured 0.15-0.18 mm.
/// A split, a slot, or the pour edge leaves a run at least this long. 0.30 mm.
/// Below it a run is in the same class as a pour clearance and is not reported;
/// 0.20 mm is therefore quiet (see the `plane_split` tests).
const MIN_GAP_NM: i64 = 300_000;

/// Spacing between coverage probes along a trace, in nanometres.
const PROBE_STEP_NM: i64 = 50_000;

/// A reference plane on one layer: the pours of a ground or power net.
#[derive(Debug, Default)]
struct ReferenceLayer {
    /// The reference nets poured on this layer, for the message.
    nets: BTreeSet<String>,
    /// The poured polygons, in board coordinates.
    polygons: Vec<Polygon>,
    /// A reference zone declares this layer but carries no fill: the copper
    /// that would be under the trace was never poured or measured.
    unfilled: bool,
}

/// A poured polygon with its bounding box, so a probe far outside it skips
/// the even-odd test, and its edges by height, so one inside asks only those
/// it could cross.
#[derive(Debug)]
struct Polygon {
    rows: EdgeIndex,
    points: Vec<Point>,
    min_x: i64,
    max_x: i64,
    min_y: i64,
    max_y: i64,
}

impl Polygon {
    fn new(points: Vec<Point>) -> Self {
        let mut min_x = i64::MAX;
        let mut max_x = i64::MIN;
        let mut min_y = i64::MAX;
        let mut max_y = i64::MIN;
        for point in &points {
            min_x = min_x.min(point.x_nm);
            max_x = max_x.max(point.x_nm);
            min_y = min_y.min(point.y_nm);
            max_y = max_y.max(point.y_nm);
        }
        Self {
            rows: EdgeIndex::new(&points, |p| p.y_nm),
            points,
            min_x,
            max_x,
            min_y,
            max_y,
        }
    }

    fn covers(&self, point: Point) -> bool {
        point.x_nm >= self.min_x
            && point.x_nm <= self.max_x
            && point.y_nm >= self.min_y
            && point.y_nm <= self.max_y
            && crossed(
                &self.points,
                self.rows.near(point.y_nm).iter().map(|&i| i as usize),
                point,
            )
    }
}

impl ReferenceLayer {
    fn covers(&self, point: Point) -> bool {
        self.polygons.iter().any(|polygon| polygon.covers(point))
    }
}

/// Even-odd point-in-polygon test.
pub(crate) fn contains(polygon: &[Point], point: Point) -> bool {
    crossed(polygon, 0..polygon.len(), point)
}

/// [`contains`], asking only the edges given: each that reaches the point's
/// height, once.
fn crossed(polygon: &[Point], edges: impl Iterator<Item = usize>, point: Point) -> bool {
    let n = polygon.len();
    let mut inside = false;
    for i in edges {
        let a = polygon[i];
        let b = polygon[(i + 1) % n];
        if (a.y_nm > point.y_nm) != (b.y_nm > point.y_nm)
            && i128::from(point.x_nm) < crossing_x(a, b, point.y_nm)
        {
            inside = !inside;
        }
    }
    inside
}

/// X of the polygon edge `a`-`b` at height `y`, compared without dividing.
fn crossing_x(a: Point, b: Point, y: i64) -> i128 {
    let dy = i128::from(b.y_nm - a.y_nm);
    if dy == 0 {
        return i128::from(i64::MAX);
    }
    let t = i128::from(y - a.y_nm);
    i128::from(a.x_nm) + t * i128::from(b.x_nm - a.x_nm) / dy
}

/// The copper layers, outermost first, as the file declares them.
fn copper_layers(pcb: &PcbBoard) -> Vec<&str> {
    pcb.layers
        .iter()
        .filter(|layer| layer.ends_with(".Cu") && !layer.starts_with('*'))
        .map(String::as_str)
        .collect()
}

pub(crate) fn net_name(
    pcb: &PcbBoard,
    code: Option<u32>,
    named: Option<&String>,
) -> Option<String> {
    code.and_then(|c| pcb.nets.get(&c).cloned())
        .or_else(|| named.cloned())
        .filter(|name| !name.is_empty())
}

fn net_ids(board: &Board, names: &BTreeSet<String>) -> Vec<NetId> {
    board
        .nets
        .iter()
        .filter(|net| names.contains(&net.name))
        .map(|net| net.id)
        .collect()
}

/// Every net the rule treats as reference copper: ground by topology or pin
/// name, and the rails the power-domain inference finds.
pub(crate) fn reference_nets(board: &Board) -> BTreeSet<String> {
    let mut nets: BTreeSet<String> = ground_net_names(board).into_iter().collect();
    let domains = synth_ir::infer_power_domains(board);
    nets.extend(
        board
            .nets
            .iter()
            .filter(|net| {
                domains
                    .get(net.id)
                    .is_some_and(synth_ir::PowerDomainKind::is_rail)
            })
            .map(|net| net.name.clone()),
    );
    nets
}

/// The poured reference copper, by layer.
fn reference_layers(pcb: &PcbBoard, refs: &BTreeSet<String>) -> BTreeMap<String, ReferenceLayer> {
    let mut layers: BTreeMap<String, ReferenceLayer> = BTreeMap::new();
    for zone in pcb
        .zones
        .iter()
        .filter(|zone| zone.filled && !zone.rule_area)
    {
        let Some(net) = net_name(pcb, zone.net, zone.net_name.as_ref()) else {
            continue;
        };
        if !refs.contains(&net) {
            continue;
        }
        let mut poured: BTreeSet<&str> = BTreeSet::new();
        for (layer, polygons) in &zone.fills {
            for polygon in polygons.iter().filter(|polygon| polygon.len() >= 3) {
                let copper = layers.entry(layer.clone()).or_default();
                copper.nets.insert(net.clone());
                copper.polygons.push(Polygon::new(polygon.clone()));
                poured.insert(layer.as_str());
            }
        }
        for (layer, outline) in &zone.outlines {
            if outline.len() < 3 || poured.contains(layer.as_str()) {
                continue;
            }
            let copper = layers.entry(layer.clone()).or_default();
            copper.nets.insert(net.clone());
            copper.unfilled = true;
        }
    }
    layers
}

/// The nets this rule checks: the return-path critical and medium ones. A
/// ground net is the return path itself, not a signal that needs one, and a
/// supply rail has no edge of its own to interrupt.
fn checked_nets(board: &Board) -> BTreeSet<String> {
    let mut names: BTreeSet<String> = return_path_critical_net_names(board).into_iter().collect();
    names.extend(return_path_medium_net_names(board));
    names
}

/// The diff pair a net belongs to, as its two leg names, when it is declared
/// as one. Both legs are reported once per pair.
fn pair_of(board: &Board) -> BTreeMap<NetId, String> {
    let mut pairs = BTreeMap::new();
    for pair in &board.diff_pairs {
        let label = format!("pair `{}`/`{}`", pair.positive, pair.negative);
        for (_, leg) in board.diff_pair_legs(pair) {
            if let Some(net) = leg {
                pairs.insert(net.id, label.clone());
            }
        }
    }
    pairs
}

/// A segment of one checked net, on the layer it was routed on.
#[derive(Debug, Clone, Copy)]
struct Signal {
    start: Point,
    end: Point,
    width_nm: i64,
}

impl Signal {
    fn length_nm(self) -> f64 {
        let dx = (self.end.x_nm - self.start.x_nm) as f64;
        let dy = (self.end.y_nm - self.start.y_nm) as f64;
        dx.hypot(dy)
    }

    /// The point `along_nm` into the segment, `offset_nm` across it.
    fn at(self, along_nm: f64, offset_nm: f64) -> Point {
        let length = self.length_nm();
        let t = if length > 0.0 {
            (along_nm / length).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let dx = (self.end.x_nm - self.start.x_nm) as f64;
        let dy = (self.end.y_nm - self.start.y_nm) as f64;
        let (nx, ny) = if length > 0.0 {
            (-dy / length, dx / length)
        } else {
            (0.0, 0.0)
        };
        Point::new(
            self.start.x_nm + (dx * t + nx * offset_nm).round() as i64,
            self.start.y_nm + (dy * t + ny * offset_nm).round() as i64,
        )
    }
}

/// The worst uncovered run found for one report key.
#[derive(Debug, Clone)]
struct Worst {
    length_nm: f64,
    at: Point,
    layers: BTreeSet<String>,
    nets: BTreeSet<String>,
    ids: Vec<NetId>,
}

/// Whether `point` is on copper of `net` on the board: a via's pad or a
/// footprint pad of the same net. An uncovered run that starts or ends at one
/// is the trace entering its own via or pad, where the return current leaves
/// the plane by design, not a gap it crosses.
fn on_net_copper(pcb: &PcbBoard, net: &str, point: Point) -> bool {
    let same = |code: Option<u32>, named: Option<&String>| {
        net_name(pcb, code, named).is_some_and(|name| name == net)
    };
    let on_via = pcb.vias.iter().any(|via| {
        same(via.net, via.net_name.as_ref())
            && ((via.at.x_nm - point.x_nm) as f64).hypot((via.at.y_nm - point.y_nm) as f64)
                <= via.size_nm as f64 / 2.0
    });
    on_via
        || pcb.footprints.iter().any(|footprint| {
            footprint.pads.iter().any(|pad| {
                same(pad.net, pad.net_name.as_ref()) && pad.signed_distance_nm(point) <= 0.0
            })
        })
}

/// Uncovered runs along one segment, as `(start_along_nm, end_along_nm)`.
///
/// The scan is coarse and each run's ends are bisected, so a probe step of
/// 50 µm costs a handful of extra probes and still measures a 0.2 mm slot as
/// 0.2 mm rather than a whole step short.
fn uncovered_runs(
    signal: Signal,
    planes: &[&str],
    references: &BTreeMap<String, ReferenceLayer>,
) -> Vec<(f64, f64)> {
    let length_nm = signal.length_nm();
    if length_nm <= 0.0 {
        return Vec::new();
    }
    let covered_at = |along: f64| {
        let point = signal.at(along, 0.0);
        planes.iter().any(|layer| {
            references
                .get(*layer)
                .is_some_and(|reference| reference.covers(point))
        })
    };
    let steps = (length_nm / PROBE_STEP_NM as f64).ceil().max(1.0) as usize;
    let step_nm = length_nm / steps as f64;
    let mut runs = Vec::new();
    let mut first: Option<usize> = None;
    for k in 0..=steps {
        if covered_at(k as f64 * step_nm) {
            if let Some(start) = first.take() {
                let start_nm = if start == 0 {
                    0.0
                } else {
                    edge_between(
                        &covered_at,
                        (start - 1) as f64 * step_nm,
                        start as f64 * step_nm,
                    )
                };
                runs.push((
                    start_nm,
                    edge_between(&covered_at, (k - 1) as f64 * step_nm, k as f64 * step_nm),
                ));
            }
        } else if first.is_none() {
            first = Some(k);
        }
    }
    if let Some(start) = first {
        let start_nm = if start == 0 {
            0.0
        } else {
            edge_between(
                &covered_at,
                (start - 1) as f64 * step_nm,
                start as f64 * step_nm,
            )
        };
        runs.push((start_nm, length_nm));
    }
    runs
}

/// The point between `a` and `b` where coverage flips, to under half a
/// micrometre. `a` and `b` must be on opposite sides of one crossing.
fn edge_between(covered: &impl Fn(f64) -> bool, a: f64, b: f64) -> f64 {
    let (mut low, mut high) = (a.min(b), a.max(b));
    let low_covered = covered(low);
    while high - low > 500.0 {
        let mid = f64::midpoint(low, high);
        if covered(mid) == low_covered {
            low = mid;
        } else {
            high = mid;
        }
    }
    f64::midpoint(low, high)
}

/// Whether the whole width of the trace is uncovered at `along`, not just its
/// centre line. A void that clips one edge of the trace — a pour clearance
/// around a via or a pad beside the trace — does not break the return path;
/// a slot crossing the trace does.
fn fully_uncovered(
    signal: Signal,
    along_nm: f64,
    planes: &[&str],
    references: &BTreeMap<String, ReferenceLayer>,
) -> bool {
    let half = signal.width_nm as f64 / 2.0;
    [-half, 0.0, half].into_iter().all(|offset| {
        let point = signal.at(along_nm, offset);
        !planes.iter().any(|layer| {
            references
                .get(*layer)
                .is_some_and(|reference| reference.covers(point))
        })
    })
}

/// "GND copper on In1.Cu", or with `or` for several.
fn describe(layers: &BTreeSet<String>, nets: &BTreeSet<String>) -> String {
    format!(
        "{} copper on {}",
        nets.iter().cloned().collect::<Vec<_>>().join(" or "),
        layers.iter().cloned().collect::<Vec<_>>().join(" or ")
    )
}

/// Say, once per net and layer, that a pour on a declared plane layer is not
/// reference copper to this rule: a rail the inference could not resolve
/// would otherwise look like a measured plane. Silent when nothing is
/// checked, because then no trace's measurement depends on that pour.
fn note_non_reference_pours(
    pcb: &PcbBoard,
    refs: &BTreeSet<String>,
    checked: &BTreeSet<String>,
    findings: &mut Findings,
) {
    if checked.is_empty() {
        return;
    }
    let mut not_reference: BTreeSet<(String, String)> = BTreeSet::new();
    for zone in pcb.zones.iter().filter(|zone| !zone.rule_area) {
        let Some(net) = net_name(pcb, zone.net, zone.net_name.as_ref()) else {
            continue;
        };
        if refs.contains(&net) {
            continue;
        }
        for (layer, polygons) in &zone.fills {
            if polygons.is_empty() || !pcb.plane_layers.iter().any(|plane| plane == layer) {
                continue;
            }
            if not_reference.insert((layer.clone(), net.clone())) {
                findings.notes.push(format!(
                    "the {net} pour on {layer} was not treated as a reference plane: its net \
                     is neither ground nor a rail inferred from the design, so traces beside \
                     it were not measured"
                ));
            }
        }
    }
}

/// Reference-plane continuity for every routed signal the return-path rules
/// treat as critical. Advisory (`W-SYNTH-DRC-029`).
///
/// The router's `check_plane_splits` (`synth-router/src/validate.rs`) is the
/// pre-route midpoint test and counts every filled zone as a plane; this rule
/// probes the whole trace's width and only ground or inferred-rail reference
/// nets.
#[allow(clippy::too_many_lines)]
pub fn check_plane_split(board: &Board, pcb: &PcbBoard) -> Findings {
    let mut findings = Findings::default();
    let refs = reference_nets(board);
    if refs.is_empty() {
        return findings;
    }
    let references = reference_layers(pcb, &refs);
    let copper = copper_layers(pcb);
    if copper.is_empty() {
        return findings;
    }
    let checked = checked_nets(board);
    note_non_reference_pours(pcb, &refs, &checked, &mut findings);
    let pairs = pair_of(board);
    let ground: BTreeSet<String> = ground_net_names(board).into_iter().collect();
    let is_plane = |layer: &str| pcb.plane_layers.iter().any(|plane| plane == layer);

    // One finding per net (or pair) per layer, for its worst run.
    let mut worst: BTreeMap<(String, String), Worst> = BTreeMap::new();
    let mut signal_layers: BTreeSet<usize> = BTreeSet::new();
    let mut noted: BTreeSet<String> = BTreeSet::new();
    for segment in &pcb.segments {
        let Some(net) = net_name(pcb, segment.net, segment.net_name.as_ref()) else {
            continue;
        };
        if ground.contains(&net) || !checked.contains(&net) {
            continue;
        }
        // A signal routed on a declared plane layer is its own problem; the
        // premise here is a trace with a reference plane beside it.
        if is_plane(&segment.layer) {
            continue;
        }
        let Some(layer_index) = copper.iter().position(|layer| *layer == segment.layer) else {
            continue;
        };
        let planes: Vec<&str> = [layer_index.checked_sub(1), Some(layer_index + 1)]
            .into_iter()
            .flatten()
            .filter_map(|index| copper.get(index).copied())
            .filter(|layer| is_plane(layer))
            .collect();
        if planes.is_empty() {
            if noted.insert(segment.layer.clone()) {
                findings.notes.push(format!(
                    "{0}: no plane layer beside it, so the reference under its traces was \
                     not checked",
                    segment.layer
                ));
            }
            continue;
        }
        signal_layers.insert(layer_index);
        let signal = Signal {
            start: segment.start,
            end: segment.end,
            width_nm: segment.width_nm,
        };
        let measured: Vec<&str> = planes
            .iter()
            .copied()
            .filter(|layer| {
                references
                    .get(*layer)
                    .is_some_and(|reference| !reference.polygons.is_empty())
            })
            .collect();
        if measured.is_empty() {
            continue;
        }
        for (start_nm, end_nm) in uncovered_runs(signal, &measured, &references) {
            let length_nm = end_nm - start_nm;
            if length_nm < MIN_GAP_NM as f64 {
                continue;
            }
            let at_start = start_nm <= PROBE_STEP_NM as f64;
            let at_end = end_nm >= signal.length_nm() - PROBE_STEP_NM as f64;
            if (at_start && on_net_copper(pcb, &net, signal.start))
                || (at_end && on_net_copper(pcb, &net, signal.end))
            {
                continue;
            }
            if !fully_uncovered(
                signal,
                f64::midpoint(start_nm, end_nm),
                &measured,
                &references,
            ) {
                continue;
            }
            let nets: BTreeSet<String> = measured
                .iter()
                .filter_map(|layer| references.get(*layer))
                .flat_map(|reference| reference.nets.iter().cloned())
                .collect();
            let pair_label = board
                .nets
                .iter()
                .find(|candidate| candidate.name == net)
                .and_then(|candidate| pairs.get(&candidate.id));
            let ids: Vec<NetId> = pair_label.map_or_else(
                || net_ids(board, &BTreeSet::from([net.clone()])),
                |label| {
                    board
                        .nets
                        .iter()
                        .filter(|candidate| pairs.get(&candidate.id) == Some(label))
                        .map(|candidate| candidate.id)
                        .collect()
                },
            );
            let subject = pair_label
                .cloned()
                .unwrap_or_else(|| format!("net `{net}`"));
            let candidate = Worst {
                length_nm,
                at: signal.at(f64::midpoint(start_nm, end_nm), 0.0),
                layers: measured.iter().map(|layer| (*layer).to_string()).collect(),
                nets,
                ids,
            };
            let key = (subject, segment.layer.clone());
            match worst.get(&key) {
                Some(known) if known.length_nm >= candidate.length_nm => {}
                _ => {
                    worst.insert(key, candidate);
                }
            }
        }
    }

    // A pour that declares a plane and carries no fill has no copper to
    // measure. Say so, once per layer, if a checked trace runs beside it.
    for (layer, reference) in &references {
        if !reference.unfilled {
            continue;
        }
        let index = copper.iter().position(|name| *name == layer);
        let beside_checked = index.is_some_and(|index| {
            [index.checked_sub(1), Some(index + 1)]
                .into_iter()
                .flatten()
                .any(|other| signal_layers.contains(&other))
        });
        if !beside_checked {
            continue;
        }
        findings.violations.push(Violation {
            code: CODE.to_string(),
            message: format!(
                "the {} pour on {layer} has no fill, so the reference under the traces beside \
                 it was not measured; refill the zones (KiCad `B`, or `kicad-cli pcb drc \
                 --refill-zones`) and rerun",
                reference
                    .nets
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" or ")
            ),
            witness: Vec::new(),
            nets: net_ids(board, &reference.nets),
            components: Vec::new(),
            pos_mm: None,
            suggested_override: None,
        });
    }

    for ((subject, layer), run) in worst {
        findings.violations.push(Violation {
            code: CODE.to_string(),
            message: format!(
                "{subject} on {layer} runs {:.2} mm at ({:.2}, {:.2}) mm with no {} under it, \
                 so its return current has to go around the gap",
                nm_to_mm(run.length_nm.round() as i64),
                nm_to_mm(run.at.x_nm),
                nm_to_mm(run.at.y_nm),
                describe(&run.layers, &run.nets),
            ),
            witness: vec![synth_geometry::Point::new(run.at.x_nm, run.at.y_nm)],
            nets: run.ids,
            components: Vec::new(),
            pos_mm: Some((nm_to_mm(run.at.x_nm), nm_to_mm(run.at.y_nm))),
            suggested_override: None,
        });
    }
    findings
        .violations
        .sort_by(|a, b| a.message.cmp(&b.message));
    findings
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOARD_SOURCE: &str = r#"board "plane" { layers 4
        component U1: regulator "ams1117_3v3"
        component U2: mcu "stm32g030f6p6"
        component R1: resistor "r_generic_0603" value "10k"
        component R2: resistor "r_generic_0603" value "10k"
        power "+5V" 5v { U1.vin }
        power "+3V3" 3.3v { U1.vout U2.vdd }
        net "GND" { U1.gnd U2.vss }
        net "SIG" { U2.pa0 R1.p1 }
        net "P" { U2.pa1 R1.p2 }
        net "N" { U2.pa2 R2.p1 }
    }"#;

    fn board() -> Board {
        let registry =
            synth_registry::load_dir(&std::path::Path::new("../..").join("registry").join("parts"))
                .expect("registry loads");
        let parse = synth_parser::parse(BOARD_SOURCE, "plane.synth".to_string());
        synth_ir::lower(
            parse.ast.as_ref().expect("parse ok"),
            &registry,
            "plane.synth",
        )
        .board
        .expect("board lowered")
    }

    fn id(board: &Board, name: &str) -> NetId {
        board
            .nets
            .iter()
            .find(|net| net.name == name)
            .expect("net")
            .id
    }

    const FOUR_LAYERS: &str = r#"(layers
        (0 "F.Cu" signal) (4 "In1.Cu" power) (6 "In2.Cu" power) (2 "B.Cu" signal)
        (35 "F.Paste" user) (44 "Edge.Cuts" user))"#;

    const SIX_LAYERS: &str = r#"(layers
        (0 "F.Cu" signal) (4 "In1.Cu" power) (6 "In2.Cu" signal)
        (8 "In3.Cu" power) (10 "In4.Cu" signal) (2 "B.Cu" signal)
        (35 "F.Paste" user) (44 "Edge.Cuts" user))"#;

    fn pcb(layers: &str, zones: &str, segments: &str) -> PcbBoard {
        let text = format!(
            r#"(kicad_pcb
  (version 20260206)
  (generator "test")
  {layers}
  (net 0 "")
  (net 1 "SIG")
  (net 2 "GND")
  (net 3 "+3V3")
  (net 4 "P")
  (net 5 "N")
  {segments}
  {zones}
)"#
        );
        PcbBoard::parse(&text).expect("board parses")
    }

    /// A pour on `layer` of `net`, `filled` or not; the polygon covers the
    /// whole 40 × 40 mm board.
    fn zone(layer: &str, code: u32, net: &str, filled: bool) -> String {
        let fill = if filled {
            format!(
                r#"(filled_polygon (layer "{layer}")
                     (pts (xy 0 0) (xy 40 0) (xy 40 40) (xy 0 40)))"#
            )
        } else {
            String::new()
        };
        format!(
            r#"(zone (net {code}) (net_name "{net}") (layer "{layer}")
                 (fill yes)
                 (polygon (pts (xy 0 0) (xy 40 0) (xy 40 40) (xy 0 40)))
                 {fill})"#
        )
    }

    /// A pour on `layer` split into two fills with a `gap_mm` slot at x = 10.
    fn slotted_zone(layer: &str, code: u32, net: &str, gap_mm: f64) -> String {
        let left = 10.0 - gap_mm / 2.0;
        let right = 10.0 + gap_mm / 2.0;
        format!(
            r#"(zone (net {code}) (net_name "{net}") (layer "{layer}")
                 (fill yes)
                 (polygon (pts (xy 0 0) (xy 40 0) (xy 40 40) (xy 0 40)))
                 (filled_polygon (layer "{layer}")
                     (pts (xy 0 0) (xy {left} 0) (xy {left} 40) (xy 0 40)))
                 (filled_polygon (layer "{layer}")
                     (pts (xy {right} 0) (xy 40 0) (xy 40 40) (xy {right} 40))))"#
        )
    }

    fn segment(net: u32, layer: &str, start: (f64, f64), end: (f64, f64)) -> String {
        format!(
            r#"(segment (start {} {}) (end {} {}) (width 0.15) (layer "{layer}") (net {net}))"#,
            start.0, start.1, end.0, end.1
        )
    }

    /// The one `W-SYNTH-DRC-029` gap finding, or a panic.
    fn gap(findings: &Findings) -> &Violation {
        let gaps: Vec<&Violation> = findings
            .violations
            .iter()
            .filter(|violation| !violation.message.contains("has no fill"))
            .collect();
        assert_eq!(gaps.len(), 1, "{findings:?}");
        assert_eq!(gaps[0].code, CODE);
        assert!(!gaps[0].is_blocking());
        gaps[0]
    }

    #[test]
    fn a_probe_outside_a_pour_bounding_box_is_not_covered() {
        let layer = ReferenceLayer {
            polygons: vec![Polygon::new(vec![
                Point::new(0, 0),
                Point::new(10, 0),
                Point::new(10, 10),
                Point::new(0, 10),
            ])],
            ..ReferenceLayer::default()
        };

        assert!(layer.covers(Point::new(5, 5)));
        assert!(!layer.covers(Point::new(15, 5)));
        assert!(!layer.covers(Point::new(5, -5)));
    }

    #[test]
    fn a_probe_on_the_pour_bounding_box_edge_is_inside_it() {
        // The bounding box is inclusive: a probe exactly on min_x or min_y
        // must reach the even-odd test rather than be rejected by the prefilter.
        let layer = ReferenceLayer {
            polygons: vec![Polygon::new(vec![
                Point::new(0, 0),
                Point::new(10, 0),
                Point::new(10, 10),
                Point::new(0, 10),
            ])],
            ..ReferenceLayer::default()
        };

        assert!(layer.covers(Point::new(0, 5)), "left edge");
        assert!(layer.covers(Point::new(5, 0)), "bottom edge");
    }

    #[test]
    fn a_degenerate_pour_polygon_never_covers() {
        // reference_layers drops polygons with fewer than three points; the
        // type must still answer safely if one reaches it.
        let empty = Polygon::new(Vec::new());
        assert!(!empty.covers(Point::new(0, 0)));

        let collinear = Polygon::new(vec![Point::new(0, 0), Point::new(5, 0), Point::new(10, 0)]);
        assert!(!collinear.covers(Point::new(5, 0)));
        assert!(!collinear.covers(Point::new(5, 1)));
    }

    #[test]
    fn a_two_layer_board_has_no_plane_to_measure_and_says_so() {
        let pcb = pcb(
            r#"(layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))"#,
            &zone("B.Cu", 2, "GND", true),
            &segment(1, "F.Cu", (5.0, 10.0), (15.0, 10.0)),
        );

        let findings = check_plane_split(&board(), &pcb);

        assert!(findings.violations.is_empty(), "{findings:?}");
        assert_eq!(findings.notes.len(), 1, "{findings:?}");
        assert!(findings.notes[0].contains("F.Cu"), "{findings:?}");
        assert!(findings.notes[0].contains("no plane layer"), "{findings:?}");
    }

    #[test]
    fn a_trace_fully_over_its_ground_plane_is_quiet() {
        let pcb = pcb(
            FOUR_LAYERS,
            &zone("In1.Cu", 2, "GND", true),
            &segment(1, "F.Cu", (5.0, 10.0), (15.0, 10.0)),
        );

        let findings = check_plane_split(&board(), &pcb);

        assert!(findings.violations.is_empty(), "{findings:?}");
        assert!(findings.notes.is_empty(), "{findings:?}");
    }

    #[test]
    fn a_trace_over_a_zero_point_one_mm_gap_is_quiet() {
        let pcb = pcb(
            FOUR_LAYERS,
            &slotted_zone("In1.Cu", 2, "GND", 0.1),
            &segment(1, "F.Cu", (5.0, 10.0), (15.0, 10.0)),
        );

        let findings = check_plane_split(&board(), &pcb);

        assert!(findings.violations.is_empty(), "{findings:?}");
    }

    #[test]
    fn a_trace_over_a_zero_point_two_mm_gap_is_quiet() {
        // Below the 0.30 mm threshold a run cannot be told apart from the
        // pour's clearance around a via or pad; the corpus's antipad clips
        // measured 0.15-0.18 mm. See MIN_GAP_NM.
        let pcb = pcb(
            FOUR_LAYERS,
            &slotted_zone("In1.Cu", 2, "GND", 0.2),
            &segment(1, "F.Cu", (5.0, 10.0), (15.0, 10.0)),
        );

        let findings = check_plane_split(&board(), &pcb);

        assert!(findings.violations.is_empty(), "{findings:?}");
    }

    #[test]
    fn a_via_antipad_clip_is_quiet() {
        // A trace skirting a 0.6 mm via's antipad is fully uncovered for
        // 0.16 mm of its length: the same clearance class as a pour that
        // clears a pad, not a plane split across the trace.
        let zones = format!(
            "{}\n{}",
            slotted_zone("In1.Cu", 2, "GND", 0.16),
            r#"(via (at 10 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 2))"#
        );
        let pcb = pcb(
            FOUR_LAYERS,
            &zones,
            &segment(1, "F.Cu", (5.0, 10.0), (15.0, 10.0)),
        );

        let findings = check_plane_split(&board(), &pcb);

        assert!(findings.violations.is_empty(), "{findings:?}");
    }

    #[test]
    fn a_trace_over_a_zero_point_three_mm_slot_warns_with_its_length() {
        let pcb = pcb(
            FOUR_LAYERS,
            &slotted_zone("In1.Cu", 2, "GND", 0.32),
            &segment(1, "F.Cu", (5.0, 10.0), (15.0, 10.0)),
        );

        let findings = check_plane_split(&board(), &pcb);

        let violation = gap(&findings);
        assert!(violation.message.contains("net `SIG`"), "{violation:?}");
        assert!(violation.message.contains("0.32 mm"), "{violation:?}");
        assert!(
            violation.message.contains("no GND copper on In1.Cu"),
            "{violation:?}"
        );
        assert_eq!(violation.nets, vec![id(&board(), "SIG")], "{violation:?}");
        let (x, y) = violation.pos_mm.expect("position");
        assert!(
            (x - 10.0).abs() < 0.1 && (y - 10.0).abs() < 0.1,
            "{violation:?}"
        );
    }

    #[test]
    fn a_power_plane_is_reference_copper_with_its_own_evidence() {
        let board = board();
        let covered = pcb(
            FOUR_LAYERS,
            &zone("In1.Cu", 3, "+3V3", true),
            &segment(1, "F.Cu", (5.0, 10.0), (15.0, 10.0)),
        );
        assert!(
            check_plane_split(&board, &covered).violations.is_empty(),
            "a power plane is a reference plane"
        );

        let slotted = pcb(
            FOUR_LAYERS,
            &slotted_zone("In1.Cu", 3, "+3V3", 0.32),
            &segment(1, "F.Cu", (5.0, 10.0), (15.0, 10.0)),
        );
        let findings = check_plane_split(&board, &slotted);
        let violation = gap(&findings);
        assert!(
            violation.message.contains("no +3V3 copper on In1.Cu"),
            "{violation:?}"
        );
    }

    #[test]
    fn a_trace_that_ends_on_its_own_via_is_not_crossing_a_gap() {
        // A 0.9 mm void where the via's antipad sits; the trace ends there.
        let zones = format!(
            "{}\n{}",
            slotted_zone("In1.Cu", 2, "GND", 0.9),
            r#"(via (at 10 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))"#
        );
        let pcb = pcb(
            FOUR_LAYERS,
            &zones,
            &segment(1, "F.Cu", (5.0, 10.0), (10.0, 10.0)),
        );

        let findings = check_plane_split(&board(), &pcb);

        assert!(findings.violations.is_empty(), "{findings:?}");
    }

    #[test]
    fn a_void_that_clips_one_edge_of_the_trace_is_not_a_gap() {
        // The pour has a notch open to the board edge below the trace: it
        // reaches y = 10.04, so only the trace's lower edge is over the void
        // and its centre and upper edge are over copper. A pour clearance
        // beside the trace, not a slot across it.
        let zones = r#"(zone (net 2) (net_name "GND") (layer "In1.Cu")
                 (fill yes)
                 (polygon (pts (xy 0 0) (xy 40 0) (xy 40 40) (xy 0 40)))
                 (filled_polygon (layer "In1.Cu")
                     (pts (xy 0 0) (xy 40 0) (xy 40 40) (xy 10.5 40)
                           (xy 10.5 10.04) (xy 9.5 10.04) (xy 9.5 40) (xy 0 40))))"#;
        let pcb = pcb(
            FOUR_LAYERS,
            zones,
            &segment(1, "F.Cu", (5.0, 10.0), (15.0, 10.0)),
        );

        let findings = check_plane_split(&board(), &pcb);

        assert!(findings.violations.is_empty(), "{findings:?}");
    }

    #[test]
    fn a_trace_on_the_bottom_layer_reads_the_plane_above_it() {
        let board = board();
        let covered = pcb(
            FOUR_LAYERS,
            &zone("In2.Cu", 2, "GND", true),
            &segment(1, "B.Cu", (5.0, 10.0), (15.0, 10.0)),
        );
        assert!(
            check_plane_split(&board, &covered).violations.is_empty(),
            "In2 is the reference for B.Cu"
        );

        let slotted = pcb(
            FOUR_LAYERS,
            &slotted_zone("In2.Cu", 2, "GND", 0.32),
            &segment(1, "B.Cu", (5.0, 10.0), (15.0, 10.0)),
        );
        let findings = check_plane_split(&board, &slotted);
        assert!(
            gap(&findings).message.contains("no GND copper on In2.Cu"),
            "{findings:?}"
        );
    }

    #[test]
    fn an_inner_signal_layer_takes_a_plane_from_either_side() {
        let board = board();
        let one_side = pcb(
            SIX_LAYERS,
            &format!(
                "{}\n{}",
                slotted_zone("In1.Cu", 2, "GND", 1.0),
                zone("In3.Cu", 2, "GND", true)
            ),
            &segment(1, "In2.Cu", (5.0, 10.0), (15.0, 10.0)),
        );
        assert!(
            check_plane_split(&board, &one_side).violations.is_empty(),
            "In3 covers the trace, so one plane is enough"
        );

        let both = pcb(
            SIX_LAYERS,
            &format!(
                "{}\n{}",
                slotted_zone("In1.Cu", 2, "GND", 1.0),
                slotted_zone("In3.Cu", 2, "GND", 1.0)
            ),
            &segment(1, "In2.Cu", (5.0, 10.0), (15.0, 10.0)),
        );
        let findings = check_plane_split(&board, &both);
        assert!(
            gap(&findings).message.contains("In1.Cu or In3.Cu"),
            "{findings:?}"
        );
    }

    #[test]
    fn both_legs_of_a_diff_pair_are_one_warning() {
        let mut board = board();
        board.diff_pairs.push(synth_ir::DiffPair {
            positive: "P".to_string(),
            negative: "N".to_string(),
            positive_net: None,
            negative_net: None,
            impedance: None,
            max_skew: None,
            couple: None,
            source_span: synth_diagnostics::Span::new(0, 0),
        });
        let pcb = pcb(
            FOUR_LAYERS,
            &slotted_zone("In1.Cu", 2, "GND", 0.5),
            &format!(
                "{}\n{}",
                segment(4, "F.Cu", (5.0, 10.0), (15.0, 10.0)),
                segment(5, "F.Cu", (5.0, 10.4), (15.0, 10.4))
            ),
        );

        let findings = check_plane_split(&board, &pcb);

        let violation = gap(&findings);
        assert!(violation.message.contains("pair `P`/`N`"), "{violation:?}");
        assert_eq!(
            violation.nets,
            vec![id(&board, "P"), id(&board, "N")],
            "both legs are named"
        );
    }

    #[test]
    fn an_unfilled_pour_is_reported_as_not_measured() {
        let pcb = pcb(
            FOUR_LAYERS,
            &zone("In1.Cu", 2, "GND", false),
            &segment(1, "F.Cu", (5.0, 10.0), (15.0, 10.0)),
        );

        let findings = check_plane_split(&board(), &pcb);

        assert_eq!(findings.violations.len(), 1, "{findings:?}");
        let violation = &findings.violations[0];
        assert!(violation.message.contains("not measured"), "{violation:?}");
        assert!(violation.message.contains("In1.Cu"), "{violation:?}");
        assert!(!violation.is_blocking());
    }

    #[test]
    fn a_pour_whose_net_is_not_a_reference_plane_is_noted_not_measured() {
        // A poured signal net on a declared plane layer is not reference
        // copper; the rule says so instead of treating the layer as measured.
        let pcb = pcb(
            FOUR_LAYERS,
            &zone("In1.Cu", 1, "SIG", true),
            &segment(1, "F.Cu", (5.0, 10.0), (15.0, 10.0)),
        );

        let findings = check_plane_split(&board(), &pcb);

        assert!(findings.violations.is_empty(), "{findings:?}");
        assert_eq!(findings.notes.len(), 1, "{findings:?}");
        assert!(
            findings.notes[0].contains("not treated as a reference plane"),
            "{findings:?}"
        );
        assert!(findings.notes[0].contains("SIG"), "{findings:?}");
        assert!(findings.notes[0].contains("In1.Cu"), "{findings:?}");
    }

    #[test]
    fn a_non_reference_pour_is_not_noted_when_no_signal_is_checked() {
        // With every signal declared slow there is no checked trace to measure,
        // so the unreferenced pour did not cost any trace its measurement.
        let mut board = board();
        board.netclasses.push(slow_class());
        for net in &mut board.nets {
            if net.name != "GND" {
                net.netclass = Some("SLOW".to_string());
            }
        }
        let pcb = pcb(FOUR_LAYERS, &zone("In1.Cu", 1, "SIG", true), "");

        let findings = check_plane_split(&board, &pcb);

        assert!(findings.violations.is_empty(), "{findings:?}");
        assert!(findings.notes.is_empty(), "{findings:?}");
    }

    #[test]
    fn a_signal_on_a_plane_layer_is_not_measured_against_its_neighbour() {
        // The router may route on In1, which the board declares a plane. The
        // pour on that layer is cut by those traces; this rule's premise does
        // not hold there, so it says nothing.
        let pcb = pcb(
            FOUR_LAYERS,
            &slotted_zone("In2.Cu", 2, "GND", 1.0),
            &segment(1, "In1.Cu", (5.0, 10.0), (15.0, 10.0)),
        );

        let findings = check_plane_split(&board(), &pcb);

        assert!(findings.violations.is_empty(), "{findings:?}");
        assert!(findings.notes.is_empty(), "{findings:?}");
    }

    #[test]
    fn a_ground_trace_and_a_declared_slow_net_are_not_checked() {
        let mut board = board();
        board.netclasses.push(slow_class());
        for net in &mut board.nets {
            if net.name == "SIG" {
                net.netclass = Some("SLOW".to_string());
            }
        }
        let pcb = pcb(
            FOUR_LAYERS,
            &slotted_zone("In1.Cu", 2, "GND", 0.5),
            &format!(
                "{}\n{}",
                segment(2, "F.Cu", (5.0, 10.0), (15.0, 10.0)),
                segment(1, "F.Cu", (5.0, 12.0), (15.0, 12.0))
            ),
        );

        let findings = check_plane_split(&board, &pcb);

        assert!(findings.violations.is_empty(), "{findings:?}");
    }

    fn slow_class() -> synth_ir::NetClass {
        synth_ir::NetClass {
            name: "SLOW".to_string(),
            trace_width: None,
            clearance: None,
            color: None,
            impedance: None,
            current: None,
            via_diameter: None,
            via_drill: None,
            plane: false,
            plane_layers: Vec::new(),
            max_length: None,
            max_skew: None,
            edge_rate: Some(synth_ir::EdgeRate::Slow),
            layers: Vec::new(),
            voltage: None,
            protected: None,
            target_length: None,
            length_reference: None,
            source_span: synth_diagnostics::Span::new(0, 0),
        }
    }
}
