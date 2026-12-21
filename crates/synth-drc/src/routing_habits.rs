// SPDX-License-Identifier: Apache-2.0

//! What an experienced engineer does with copper around a converter and along a
//! protected pair, and what no clearance rule asks for.
//!
//! - `W-SYNTH-DRC-040`: a signal of another circuit routed under a switching
//!   converter, between its rows of pins.
//! - `W-SYNTH-DRC-041`: a converter's ground pin that does not reach the
//!   exposed pad on the converter's own layer.
//! - `W-SYNTH-DRC-042`: a protection part that hangs on a fast pair at the end
//!   of a branch, instead of sitting in line with it.
//!
//! All three read the routed board file.

use std::collections::{BTreeMap, BTreeSet};

use synth_geometry::{Point as IrPoint, nm_to_mm};
use synth_ir::{Board, Component, NetId, infer_power_domains};
use synth_registry::PinCapability;

use crate::Violation;
use crate::pcb_read::{Footprint, Pad, PcbBoard, Point, Segment};
use crate::plane_split::{contains, net_name};
use crate::power_layout::crosses;

/// Longest branch from a pair to its protection part, in mm. Synth's own limit:
/// the guides say "no stub" without a number, and a tap inside the pad of a
/// connector pin already measures about a millimetre.
const PROTECTION_STUB_MAX_MM: f64 = 2.0;

/// An exposed pad is at least this many times the area of a pin.
const EXPOSED_PAD_AREA_RATIO: i64 = 4;

/// Signals under a converter. Code `W-SYNTH-DRC-040`.
///
/// The space between the pin rows belongs to the converter's ground. A track
/// there cuts the ground pin off from the exposed pad, and it runs beside the
/// switching node.
#[must_use]
pub fn check_signals_under_converters(board: &Board, pcb: &PcbBoard) -> Vec<Violation> {
    let grounds = ground_names(board);
    let mut out = Vec::new();
    for (converter, footprint) in converters(board, pcb) {
        let Some(between) = pin_centre_box(footprint) else {
            continue;
        };
        let own: BTreeSet<&str> = board
            .nets
            .iter()
            .filter(|net| net.endpoints.iter().any(|e| e.component == converter.id))
            .map(|net| net.name.as_str())
            .collect();
        let mut seen = BTreeSet::new();
        for track in pcb.segments.iter().chain(&pcb.arc_chords) {
            if track.layer != footprint.layer {
                continue;
            }
            let Some(net) = net_name(pcb, track.net, track.net_name.as_ref()) else {
                continue;
            };
            if own.contains(net.as_str()) || grounds.contains(net.as_str()) {
                continue;
            }
            let Some(at) = crosses(track.start, track.end, between, 0) else {
                continue;
            };
            if !seen.insert(net.clone()) {
                continue;
            }
            out.push(finding(
                "W-SYNTH-DRC-040",
                format!(
                    "`{net}` runs under converter {} on {}, between its pins; route it around, and \
                     keep that space for the converter's ground",
                    converter.refdes, track.layer,
                ),
                at,
                net_id(board, &net),
                &converter.refdes,
            ));
        }
    }
    out
}

/// Ground pins that miss the exposed pad. Code `W-SYNTH-DRC-041`.
///
/// Joined only through vias and a plane, the pin's switching current goes down
/// and up again beside the loop the converter's layout is meant to keep small.
#[must_use]
pub fn check_converter_ground_pins(board: &Board, pcb: &PcbBoard) -> Vec<Violation> {
    let grounds = ground_names(board);
    let mut out = Vec::new();
    for (converter, footprint) in converters(board, pcb) {
        let area = |pad: &Pad| (pad.size_nm.0 / 1000) * (pad.size_nm.1 / 1000);
        let ground: Vec<(&Pad, String)> = footprint
            .pads
            .iter()
            .filter_map(|pad| {
                let net = net_name(pcb, pad.net, pad.net_name.as_ref())?;
                (pad.copper_on(&footprint.layer) && grounds.contains(net.as_str()))
                    .then_some((pad, net.clone()))
            })
            .collect();
        let Some((exposed, exposed_net)) = ground.iter().max_by_key(|(pad, _)| area(pad)) else {
            continue;
        };
        for (pin, net) in &ground {
            // An exposed pad drawn as several pieces shares its number.
            if pin.number == exposed.number
                || net != exposed_net
                || area(exposed) < EXPOSED_PAD_AREA_RATIO * area(pin)
                || joined_on_layer(pcb, pin, exposed, net, &footprint.layer)
            {
                continue;
            }
            out.push(finding(
                "W-SYNTH-DRC-041",
                format!(
                    "ground pin {} of converter {} does not reach its exposed pad on {}; join them \
                     with a short, wide track under the chip",
                    pin.number, converter.refdes, footprint.layer,
                ),
                pin.at,
                net_id(board, net),
                &converter.refdes,
            ));
        }
    }
    out
}

/// Protection parts at the end of a branch. Code `W-SYNTH-DRC-042`.
///
/// A branch on a fast pair reflects, and its inductance holds the clamp back
/// from the surge it is there for. The pair is meant to run through the pads of
/// the part on its way from the connector.
#[must_use]
pub fn check_protection_stubs(board: &Board, pcb: &PcbBoard) -> Vec<Violation> {
    let mut halves: BTreeMap<&str, &str> = BTreeMap::new();
    for pair in &board.diff_pairs {
        halves.insert(pair.positive.as_str(), pair.positive.as_str());
        halves.insert(pair.negative.as_str(), pair.positive.as_str());
    }
    // (pair, part) -> the longer branch of its two halves.
    let mut worst: BTreeMap<(&str, &str), (f64, Point, NetId)> = BTreeMap::new();
    for net in &board.nets {
        let Some(&pair) = halves.get(net.name.as_str()) else {
            continue;
        };
        let guards: BTreeSet<&str> = net
            .endpoints
            .iter()
            .filter_map(|endpoint| board.component(endpoint.component))
            .filter(|part| is_pair_protection(part))
            .map(|part| part.refdes.as_str())
            .collect();
        if guards.is_empty() {
            continue;
        }
        for (guard, length_nm, at) in branches(pcb, &net.name, &guards) {
            let slot = worst
                .entry((pair, guard))
                .or_insert((length_nm, at, net.id));
            if length_nm > slot.0 {
                *slot = (length_nm, at, net.id);
            }
        }
    }
    worst
        .into_iter()
        .filter_map(|((pair, guard), (length_nm, at, net))| {
            let mm = length_nm / 1e6;
            (mm > PROTECTION_STUB_MAX_MM).then(|| {
                finding(
                    "W-SYNTH-DRC-042",
                    format!(
                        "protection part {guard} hangs on pair `{pair}` by a {mm:.1} mm branch \
                         (limit {PROTECTION_STUB_MAX_MM:.0} mm); place it in line, so the pair runs \
                         through its pads",
                    ),
                    at,
                    Some(net),
                    guard,
                )
            })
        })
        .collect()
}

fn finding(code: &str, message: String, at: Point, net: Option<NetId>, refdes: &str) -> Violation {
    Violation {
        code: code.to_string(),
        message,
        witness: vec![IrPoint::new(at.x_nm, at.y_nm)],
        nets: net.into_iter().collect(),
        components: vec![refdes.to_string()],
        pos_mm: Some((nm_to_mm(at.x_nm), nm_to_mm(at.y_nm))),
        suggested_override: None,
    }
}

fn net_id(board: &Board, name: &str) -> Option<NetId> {
    board
        .nets
        .iter()
        .find(|net| net.name == name)
        .map(|net| net.id)
}

fn ground_names(board: &Board) -> BTreeSet<&str> {
    let domains = infer_power_domains(board);
    board
        .nets
        .iter()
        .filter(|net| {
            domains
                .get(net.id)
                .is_some_and(synth_ir::PowerDomainKind::is_ground)
        })
        .map(|net| net.name.as_str())
        .collect()
}

/// Every part with a switching-node pin, with its footprint on the board.
fn converters<'a>(board: &'a Board, pcb: &'a PcbBoard) -> Vec<(&'a Component, &'a Footprint)> {
    let ids: BTreeSet<_> = board
        .nets
        .iter()
        .flat_map(|net| &net.endpoints)
        .filter(|endpoint| {
            board
                .pin(endpoint.component, endpoint.pin)
                .is_some_and(|pin| pin.capabilities.contains(&PinCapability::SwitchNode))
        })
        .map(|endpoint| endpoint.component)
        .collect();
    ids.into_iter()
        .filter_map(|id| {
            let part = board.component(id)?;
            let footprint = pcb
                .footprints
                .iter()
                .find(|footprint| footprint.reference == part.refdes)?;
            Some((part, footprint))
        })
        .collect()
}

/// The rectangle through the centres of the outer pins. A track that enters it
/// has passed between two pins. `None` for a part with its pins in one row.
fn pin_centre_box(footprint: &Footprint) -> Option<[i64; 4]> {
    let pins = footprint.pads.iter().filter(|pad| !pad.number.is_empty());
    let area = pins.fold(None, |found: Option<[i64; 4]>, pad| {
        let (x, y) = (pad.at.x_nm, pad.at.y_nm);
        Some(found.map_or([x, y, x, y], |b| {
            [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)]
        }))
    })?;
    (area[2] > area[0] && area[3] > area[1]).then_some(area)
}

/// Distance from `p` to the line from `a` to `b`, and how far along it lies.
#[allow(clippy::cast_precision_loss)] // board coordinates are far below 2^52 nm
fn to_line(p: Point, a: Point, b: Point) -> (f64, f64) {
    let (dx, dy) = ((b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64);
    let (px, py) = ((p.x_nm - a.x_nm) as f64, (p.y_nm - a.y_nm) as f64);
    let length = dx.hypot(dy);
    if length == 0.0 {
        return (px.hypot(py), 0.0);
    }
    let along = ((px * dx + py * dy) / length).clamp(0.0, length);
    (
        (px - dx * along / length).hypot(py - dy * along / length),
        along,
    )
}

#[allow(clippy::cast_precision_loss)]
fn half_width(track: &Segment) -> f64 {
    track.width_nm as f64 / 2.0
}

/// Whether copper on `layer` alone joins two pads of `net`.
fn joined_on_layer(pcb: &PcbBoard, from: &Pad, to: &Pad, net: &str, layer: &str) -> bool {
    const PAD_EDGE_STEP_NM: f64 = 50_000.0;
    let same = |code, name| net_name(pcb, code, name).is_some_and(|found| found == net);
    let tracks: Vec<&Segment> = pcb
        .segments
        .iter()
        .chain(&pcb.arc_chords)
        .filter(|t| t.layer == layer && same(t.net, t.net_name.as_ref()))
        .collect();
    let fills: Vec<&Vec<Point>> = pcb
        .zones
        .iter()
        .filter(|zone| !zone.rule_area && same(zone.net, zone.net_name.as_ref()))
        .flat_map(|zone| &zone.fills)
        .filter(|(on, _)| on == layer)
        .flat_map(|(_, pieces)| pieces)
        .collect();
    let on_track =
        |pad: &Pad, t: &Segment| pad.segment_distance_nm(t.start, t.end) <= half_width(t);
    let in_fill = |pad: &Pad, piece: &[Point]| {
        contains(piece, pad.at)
            || pad
                .outline_points_nm(PAD_EDGE_STEP_NM)
                .into_iter()
                .any(|p| contains(piece, p))
    };
    let touch = |a: &Segment, b: &Segment| {
        let reach = half_width(a) + half_width(b);
        to_line(a.start, b.start, b.end).0 <= reach
            || to_line(a.end, b.start, b.end).0 <= reach
            || to_line(b.start, a.start, a.end).0 <= reach
            || to_line(b.end, a.start, a.end).0 <= reach
    };
    let track_touches_fill = |track: &Segment, polygon: &[Point]| {
        let reach = half_width(track);
        let edges = polygon
            .iter()
            .copied()
            .zip(polygon.iter().copied().cycle().skip(1))
            .take(polygon.len());
        contains(polygon, track.start)
            || contains(polygon, track.end)
            || edges.into_iter().any(|(a, b)| {
                segments_intersect(track.start, track.end, a, b)
                    || to_line(track.start, a, b).0 <= reach
                    || to_line(track.end, a, b).0 <= reach
                    || to_line(a, track.start, track.end).0 <= reach
                    || to_line(b, track.start, track.end).0 <= reach
            })
    };
    // Tracks first, then filled areas, in one index.
    let mut reached: Vec<bool> = tracks
        .iter()
        .map(|t| on_track(from, t))
        .chain(fills.iter().map(|piece| in_fill(from, piece)))
        .collect();
    let mut queue: Vec<usize> = (0..reached.len()).filter(|&i| reached[i]).collect();
    while let Some(i) = queue.pop() {
        let arrived = match tracks.get(i) {
            Some(track) => on_track(to, track),
            None => in_fill(to, fills[i - tracks.len()]),
        };
        if arrived {
            return true;
        }
        for j in 0..reached.len() {
            if reached[j] {
                continue;
            }
            let joined = match (tracks.get(i), tracks.get(j)) {
                (Some(a), Some(b)) => touch(a, b),
                (Some(track), None) | (None, Some(track)) => {
                    let piece = fills[i.max(j) - tracks.len()];
                    track_touches_fill(track, piece)
                }
                (None, None) => false,
            };
            if joined {
                reached[j] = true;
                queue.push(j);
            }
        }
    }
    false
}

/// Whether two closed segments intersect, including collinear overlap.
fn segments_intersect(a: Point, b: Point, c: Point, d: Point) -> bool {
    fn orientation(a: Point, b: Point, c: Point) -> i128 {
        let ab_x = i128::from(b.x_nm - a.x_nm);
        let ab_y = i128::from(b.y_nm - a.y_nm);
        let ac_x = i128::from(c.x_nm - a.x_nm);
        let ac_y = i128::from(c.y_nm - a.y_nm);
        ab_x * ac_y - ab_y * ac_x
    }
    fn on_segment(a: Point, b: Point, p: Point) -> bool {
        p.x_nm >= a.x_nm.min(b.x_nm)
            && p.x_nm <= a.x_nm.max(b.x_nm)
            && p.y_nm >= a.y_nm.min(b.y_nm)
            && p.y_nm <= a.y_nm.max(b.y_nm)
    }

    let (o1, o2, o3, o4) = (
        orientation(a, b, c),
        orientation(a, b, d),
        orientation(c, d, a),
        orientation(c, d, b),
    );
    (o1 == 0 && on_segment(a, b, c))
        || (o2 == 0 && on_segment(a, b, d))
        || (o3 == 0 && on_segment(c, d, a))
        || (o4 == 0 && on_segment(c, d, b))
        || (((o1 < 0 && o2 > 0) || (o1 > 0 && o2 < 0))
            && ((o3 < 0 && o4 > 0) || (o3 > 0 && o4 < 0)))
}

/// A part whose job on a pair is to clamp it. Chips and connectors that only
/// mention their own ESD rating are not.
fn is_pair_protection(component: &Component) -> bool {
    matches!(
        component.kind.as_str(),
        "diode" | "protection" | "tvs" | "esd"
    ) && component
        .part
        .as_ref()
        .is_some_and(synth_ir::current::is_protection_part)
}

/// The copper of one net as a graph: a node is a point on a layer, an edge is
/// a length of track.
struct Copper {
    nodes: Vec<(Point, String)>,
    edges: Vec<Vec<(usize, f64)>>,
}

impl Copper {
    fn join(&mut self, a: usize, b: usize, length: f64) {
        self.edges[a].push((b, length));
        self.edges[b].push((a, length));
    }

    /// Length of the shortest way from any of `from` to each node, and the node
    /// before it on that way.
    fn reach(&self, from: &[usize]) -> (Vec<f64>, Vec<Option<usize>>) {
        let mut length = vec![f64::INFINITY; self.nodes.len()];
        let mut before = vec![None; self.nodes.len()];
        for &node in from {
            length[node] = 0.0;
        }
        let mut open: BTreeSet<usize> = from.iter().copied().collect();
        while let Some(node) = open
            .iter()
            .copied()
            .min_by(|a, b| length[*a].total_cmp(&length[*b]))
        {
            open.remove(&node);
            for &(next, step) in &self.edges[node] {
                let total = length[node] + step;
                if total < length[next] {
                    length[next] = total;
                    before[next] = Some(node);
                    open.insert(next);
                }
            }
        }
        (length, before)
    }
}

/// The copper of `net` as a graph, with every pad's part and its nodes.
fn net_copper<'p>(pcb: &'p PcbBoard, net: &str) -> (Copper, Vec<(&'p str, Vec<usize>)>) {
    let same = |code, name| net_name(pcb, code, name).is_some_and(|found| found == net);
    let tracks: Vec<&Segment> = pcb
        .segments
        .iter()
        .chain(&pcb.arc_chords)
        .filter(|t| same(t.net, t.net_name.as_ref()))
        .collect();
    let layers: BTreeSet<&str> = tracks.iter().map(|t| t.layer.as_str()).collect();
    let mut nodes: Vec<(Point, String)> = Vec::new();
    for track in &tracks {
        nodes.push((track.start, track.layer.clone()));
        nodes.push((track.end, track.layer.clone()));
    }
    let mut same_spot: Vec<Vec<usize>> = Vec::new();
    let mut stack = |at: Point, on: &dyn Fn(&str) -> bool| {
        let first = nodes.len();
        nodes.extend(
            layers
                .iter()
                .filter(|layer| on(layer))
                .map(|layer| (at, (*layer).to_string())),
        );
        same_spot.push((first..nodes.len()).collect());
        same_spot.len() - 1
    };
    for via in pcb.vias.iter().filter(|v| same(v.net, v.net_name.as_ref())) {
        stack(via.at, &|_| true);
    }
    let mut pads: Vec<(&str, &Pad, usize)> = Vec::new();
    for footprint in &pcb.footprints {
        for pad in &footprint.pads {
            if same(pad.net, pad.net_name.as_ref()) {
                let spot = stack(pad.at, &|layer| pad.copper_on(layer));
                pads.push((footprint.reference.as_str(), pad, spot));
            }
        }
    }
    let mut copper = Copper {
        edges: vec![Vec::new(); nodes.len()],
        nodes,
    };
    for spot in &same_spot {
        for pair in spot.windows(2) {
            copper.join(pair[0], pair[1], 0.0);
        }
    }
    for track in &tracks {
        let mut on: Vec<(f64, usize)> = copper
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, (_, layer))| *layer == track.layer)
            .filter_map(|(index, (at, _))| {
                let (off, along) = to_line(*at, track.start, track.end);
                (off <= half_width(track)).then_some((along, index))
            })
            .collect();
        on.sort_by(|a, b| a.0.total_cmp(&b.0));
        for pair in on.windows(2) {
            copper.join(pair[0].1, pair[1].1, pair[1].0 - pair[0].0);
        }
    }
    // Everything inside a pad is the pad.
    for (_, pad, spot) in &pads {
        for &centre in &same_spot[*spot] {
            let inside: Vec<usize> = copper
                .nodes
                .iter()
                .enumerate()
                .filter(|(_, (at, layer))| {
                    *layer == copper.nodes[centre].1 && pad.signed_distance_nm(*at) <= 0.0
                })
                .map(|(index, _)| index)
                .collect();
            for index in inside {
                if index != centre {
                    copper.join(centre, index, 0.0);
                }
            }
        }
    }
    let pads = pads
        .into_iter()
        .map(|(reference, _, spot)| (reference, same_spot[spot].clone()))
        .collect();
    (copper, pads)
}

/// For each protection part on `net`, the length of track between its nearest
/// pad and the way the signal takes between the other parts.
fn branches<'a>(
    pcb: &PcbBoard,
    net: &str,
    guards: &BTreeSet<&'a str>,
) -> Vec<(&'a str, f64, Point)> {
    let (copper, pads) = net_copper(pcb, net);
    let of = |wanted: &dyn Fn(&str) -> bool| -> Vec<usize> {
        pads.iter()
            .filter(|(reference, _)| wanted(reference))
            .flat_map(|(_, spots)| spots.iter().copied())
            .collect()
    };
    let served: BTreeSet<&str> = pads
        .iter()
        .map(|(reference, _)| *reference)
        .filter(|reference| !guards.contains(reference))
        .collect();
    let mut served = served.into_iter();
    let Some(source) = served.next() else {
        return Vec::new();
    };
    let (length, before) = copper.reach(&of(&|r| r == source));
    let mut way: BTreeSet<usize> = BTreeSet::new();
    for reference in served {
        let arrival = of(&|r| r == reference)
            .into_iter()
            .filter(|&node| length[node].is_finite())
            .min_by(|a, b| length[*a].total_cmp(&length[*b]));
        let mut node = arrival;
        while let Some(at) = node {
            way.insert(at);
            node = before[at];
        }
    }
    if way.is_empty() {
        return Vec::new();
    }
    let (off, _) = copper.reach(&way.into_iter().collect::<Vec<_>>());
    guards
        .iter()
        .filter_map(|guard| {
            let pads = of(&|r| r == *guard);
            let nearest = pads
                .into_iter()
                .filter(|&node| off[node].is_finite())
                .min_by(|a, b| off[*a].total_cmp(&off[*b]))?;
            Some((*guard, off[nearest], copper.nodes[nearest].0))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESIGN: &str = r#"board "habits" { layers 4
        power "VIN" 12v
        power "+5V" 5v
        component U1: regulator "lmr33640"
        component L1: inductor "l_bourns_srn6045ta_6r8m"
        component J1: connector "header_1x2"
        component J2: connector "header_1x2"
        component D1: diode "prtr5v0u2x"
        net "VIN" { U1.vin }
        net "SW" { U1.sw L1.p1 }
        net "+5V" { L1.p2 D1.vcc }
        net "FB" { U1.fb }
        net "D_P" { J1.p1 J2.p1 D1.io1 }
        net "D_N" { J1.p2 J2.p2 D1.io2 }
        net "GND" { U1.gnd D1.gnd }
        diff_pair D_P D_N { impedance 90ohm }
    }"#;

    fn design() -> Board {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let registry = synth_registry::load_dir(&root.join("registry/parts")).expect("registry");
        let file = "habits.synth".to_string();
        let parse = synth_parser::parse(DESIGN, file.clone());
        synth_ir::lower(parse.ast.as_ref().expect("parses"), &registry, &file)
            .board
            .expect("lowers")
    }

    fn read(copper: &str) -> PcbBoard {
        let text = format!(
            "(kicad_pcb (version 20241229) (generator \"test\")\n (net 0 \"\")\n (net 1 \"GND\")\n \
             (net 2 \"CLK\")\n (net 3 \"FB\")\n (net 4 \"D_P\")\n (net 5 \"SW\")\n{copper}\n)"
        );
        PcbBoard::parse(&text).expect("board parses")
    }

    /// An eight-pin converter at (20, 20): pins at x = 17.3 and 22.7, a 2.4 mm
    /// wide exposed pad between them.
    const CONVERTER: &str = r#"(footprint "U" (layer "F.Cu") (at 20 20)
        (property "Reference" "U1" (at 0 0) (layer "F.SilkS"))
        (pad "1" smd rect (at -2.7 -1.9) (size 1.6 0.6) (layers "F.Cu") (net 1 "GND"))
        (pad "4" smd rect (at -2.7 1.9) (size 1.6 0.6) (layers "F.Cu") (net 3 "FB"))
        (pad "8" smd rect (at 2.7 -1.9) (size 1.6 0.6) (layers "F.Cu") (net 5 "SW"))
        (pad "9" smd rect (at 0 0) (size 2.4 3.1) (layers "F.Cu") (net 1 "GND")))"#;

    fn under(copper: &str) -> Vec<Violation> {
        check_signals_under_converters(&design(), &read(&format!("{CONVERTER}\n{copper}")))
    }

    #[test]
    fn a_foreign_signal_between_the_pins_of_a_converter_is_reported_once() {
        let found = under(
            r#"(segment (start 21.6 10) (end 21.6 19) (width 0.127) (layer "F.Cu") (net 2))
               (segment (start 21.6 19) (end 21.6 30) (width 0.127) (layer "F.Cu") (net 2))"#,
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].code, "W-SYNTH-DRC-040");
        assert!(found[0].message.contains("`CLK`"), "{found:?}");
    }

    #[test]
    fn its_own_signal_ground_another_layer_and_a_track_beside_it_are_clean() {
        let found = under(
            r#"(segment (start 17.3 21.9) (end 18.4 18) (width 0.2) (layer "F.Cu") (net 3))
               (segment (start 18.4 18) (end 18.4 22) (width 0.4) (layer "F.Cu") (net 1))
               (segment (start 21.6 10) (end 21.6 30) (width 0.127) (layer "B.Cu") (net 2))
               (segment (start 24 10) (end 24 30) (width 0.127) (layer "F.Cu") (net 2))"#,
        );
        assert!(found.is_empty(), "{found:?}");
    }

    fn ground(copper: &str) -> Vec<Violation> {
        check_converter_ground_pins(&design(), &read(&format!("{CONVERTER}\n{copper}")))
    }

    #[test]
    fn a_ground_pin_joined_only_through_vias_is_reported() {
        let found = ground(
            r#"(segment (start 17.3 18.1) (end 16 18.1) (width 0.4) (layer "F.Cu") (net 1))
               (via (at 16 18.1) (size 0.46) (drill 0.2) (layers "F.Cu" "B.Cu") (net 1))
               (segment (start 16 18.1) (end 20 20) (width 0.4) (layer "B.Cu") (net 1))
               (via (at 20 20) (size 0.46) (drill 0.2) (layers "F.Cu" "B.Cu") (net 1))"#,
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].code, "W-SYNTH-DRC-041");
        assert!(found[0].message.contains("ground pin 1"), "{found:?}");
    }

    #[test]
    fn a_track_or_a_filled_area_under_the_chip_joins_the_ground_pin() {
        let track = ground(
            r#"(segment (start 17.3 18.1) (end 18.6 18.1) (width 0.4) (layer "F.Cu") (net 1))
               (segment (start 18.6 18.1) (end 18.6 19) (width 0.4) (layer "F.Cu") (net 1))"#,
        );
        assert!(track.is_empty(), "{track:?}");
        let fill = ground(
            r#"(zone (net 1) (net_name "GND") (layer "F.Cu") (fill yes)
                 (polygon (pts (xy 16 17) (xy 21 17) (xy 21 22) (xy 16 22)))
                 (filled_polygon (layer "F.Cu")
                   (pts (xy 16 17) (xy 21 17) (xy 21 22) (xy 16 22))))"#,
        );
        assert!(fill.is_empty(), "{fill:?}");
    }

    #[test]
    fn a_track_crossing_a_filled_area_connects_it_even_with_both_ends_outside() {
        let found = ground(
            r#"(segment (start 17.3 18.1) (end 23 20) (width 0.4) (layer "F.Cu") (net 1))
               (zone (net 1) (net_name "GND") (layer "F.Cu") (fill yes)
                 (polygon (pts (xy 18.8 18.45) (xy 21.2 18.45) (xy 21.2 21.55) (xy 18.8 21.55)))
                 (filled_polygon (layer "F.Cu")
                   (pts (xy 18.8 18.45) (xy 21.2 18.45) (xy 21.2 21.55) (xy 18.8 21.55))))"#,
        );
        assert!(
            found.is_empty(),
            "the track cuts through the filled GND area: {found:?}"
        );
    }

    /// `D_P` from J1 at (0, 0) to J2 at (20, 0), with the clamp's pad at
    /// (10, `y`).
    fn protected(y: f64, copper: &str) -> Vec<Violation> {
        let part = |name: &str, x: f64, y: f64| {
            format!(
                "(footprint \"P\" (layer \"F.Cu\") (at {x} {y})\n (property \"Reference\" \
                 \"{name}\" (at 0 0) (layer \"F.SilkS\"))\n (pad \"1\" smd rect (at 0 0) (size 0.6 \
                 0.6) (layers \"F.Cu\") (net 4 \"D_P\")))"
            )
        };
        let board = format!(
            "{}\n{}\n{}\n{copper}",
            part("J1", 0.0, 0.0),
            part("J2", 20.0, 0.0),
            part("D1", 10.0, y)
        );
        check_protection_stubs(&design(), &read(&board))
    }

    #[test]
    fn a_clamp_at_the_end_of_a_branch_is_reported_with_its_length() {
        let found = protected(
            5.0,
            r#"(segment (start 0 0) (end 20 0) (width 0.15) (layer "F.Cu") (net 4))
               (via (at 10 0) (size 0.46) (drill 0.2) (layers "F.Cu" "B.Cu") (net 4))
               (segment (start 10 0) (end 10 4) (width 0.15) (layer "B.Cu") (net 4))
               (via (at 10 4) (size 0.46) (drill 0.2) (layers "F.Cu" "B.Cu") (net 4))
               (segment (start 10 4) (end 10 5) (width 0.15) (layer "F.Cu") (net 4))"#,
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].code, "W-SYNTH-DRC-042");
        assert!(found[0].message.contains("5.0 mm branch"), "{found:?}");
    }

    #[test]
    fn a_clamp_the_pair_runs_through_is_clean() {
        let found = protected(
            5.0,
            r#"(segment (start 0 0) (end 10 5) (width 0.15) (layer "F.Cu") (net 4))
               (segment (start 10 5) (end 20 0) (width 0.15) (layer "F.Cu") (net 4))"#,
        );
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_pair_that_is_not_routed_yet_is_not_judged() {
        let found = protected(5.0, "");
        assert!(found.is_empty(), "{found:?}");
    }
}
