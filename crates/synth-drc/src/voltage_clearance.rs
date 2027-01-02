// SPDX-License-Identifier: Apache-2.0

//! Voltage-aware clearance (`E-SYNTH-DRC-025`).
//!
//! The flat profile minimum (`E-SYNTH-DRC-002`, `kicad-cli`'s clearance rule)
//! is the spacing a fab can etch. It says nothing about the spacing a voltage
//! difference needs. This rule gives every net a working voltage, looks up the
//! spacing the difference needs in the profile's table (IPC-2221B Table 6-1 by
//! default) and measures the routed board against it:
//!
//! - copper to copper of a different net, on every copper layer, including
//!   filled zones and inner layers;
//! - copper to drilled hole walls, on every layer the hole passes through. A
//!   hole with no net (a mounting hole, an NPTH) counts as chassis at 0 V;
//! - copper to the board edge, also taken as chassis at 0 V.
//!
//! A rail that reaches the board through a connector, with no fuse or eFuse
//! in the way, is unprotected and gets the profile's extra margin.
//!
//! The rule reports only where the voltage asks for more than the flat
//! minimum the other rules already enforce. A board with no voltage
//! information therefore gets no finding from it, and a low-voltage board
//! (3.3 V, 5 V USB) needs nothing past the fab floor.
//!
//! The geometry is read from the `.kicad_pcb`, because zone fills, inner
//! layers and hole walls exist only there. A zone that has not been filled
//! yet has no copper to measure, so it is reported (`W-SYNTH-DRC-025`) rather
//! than passed; the exported `.kicad_dru` carries the same spacing as KiCad
//! rules ([`kicad_rules`]), so KiCad's own fill keeps it.

// Board coordinates are far below f64's mantissa; see `dfm.rs`.
#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]

use std::collections::{BTreeMap, BTreeSet};

use synth_geometry::nm_to_mm;
use synth_ir::Board;

use crate::pcb_read::{PcbBoard, Point};
use crate::{ManufacturerProfile, Violation};

/// Rule code.
pub const CODE: &str = "E-SYNTH-DRC-025";
/// A pour on a board with a voltage net that has no fill to measure: the
/// clearance to it is unknown, not passed. A warning, because a board fresh
/// from the export is refilled by KiCad under the `.kicad_dru` rules.
pub const UNFILLED_CODE: &str = "W-SYNTH-DRC-025";
/// Component property whose non-empty value records approval of the
/// manufacturer's pad-to-pad voltage/creepage rating for that component.
pub const APPROVAL_PROPERTY: &str = "voltage_clearance_approval";

/// Component kinds whose power pins bring a rail onto the board from outside.
const INPUT_KINDS: &[&str] = &["connector", "jack", "terminal_block", "terminal"];

/// Sample spacing along a pad outline, in nanometres.
const PAD_OUTLINE_STEP_NM: f64 = 25_000.0;

/// The working voltage of one net, as the rule uses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetVoltage {
    /// Nominal voltage in millivolts.
    pub mv: i64,
    /// The rail enters from a connector with no fuse in the way.
    pub unprotected: bool,
}

/// Every net with a known working voltage, by name.
///
/// A netclass `voltage` wins over the inferred rail voltage. A net is
/// unprotected when its class says `unprotected`, or when it is a rail with
/// a power pin on a connector and its class does not say `protected`.
#[must_use]
pub fn net_voltages(board: &Board) -> BTreeMap<String, NetVoltage> {
    let domains = synth_ir::infer_power_domains(board);
    let mut out = BTreeMap::new();
    for net in &board.nets {
        let class = net
            .netclass
            .as_deref()
            .and_then(|name| board.netclasses.iter().find(|c| c.name == name));
        let declared = class.and_then(|c| c.voltage).map(synth_ir::Voltage::to_v);
        let inferred = domains
            .get(net.id)
            .and_then(synth_ir::PowerDomainKind::nominal_voltage);
        let Some(volts) = declared.or(inferred) else {
            continue;
        };
        let is_rail = volts.abs() > 0.0;
        let from_connector = net.endpoints.iter().any(|ep| {
            board.component(ep.component).is_some_and(|c| {
                INPUT_KINDS.contains(&c.kind.as_str())
                    && board.pin(ep.component, ep.pin).is_some_and(|p| {
                        matches!(
                            p.electrical_type,
                            synth_registry::ElectricalType::PowerInput
                                | synth_registry::ElectricalType::PowerOutput
                                | synth_registry::ElectricalType::Passive
                        )
                    })
            })
        });
        // A fuse splits the rail: the net between the connector and the fuse
        // touches the connector and stays unprotected, and the net past the
        // fuse does not touch it, so it is protected without saying so.
        let unprotected = match class.and_then(|c| c.protected) {
            Some(protected) => !protected,
            None => is_rail && from_connector,
        };
        out.insert(
            net.name.clone(),
            NetVoltage {
                mv: (volts * 1000.0).round() as i64,
                unprotected,
            },
        );
    }
    out
}

/// The spacing two conductors need, in nanometres: the table figure for
/// their difference, plus the unprotected margin when either is an
/// unprotected rail at or above the profile's threshold.
#[must_use]
pub fn required_nm(
    profile: &ManufacturerProfile,
    a: NetVoltage,
    b: NetVoltage,
    internal: bool,
) -> (i64, i64) {
    let rules = &profile.voltage_clearance;
    let table = rules.table_nm(a.mv - b.mv, internal);
    let hot = |v: NetVoltage| v.unprotected && v.mv.abs() >= rules.unprotected_min_mv;
    let margin = if hot(a) || hot(b) {
        rules.unprotected_margin_nm
    } else {
        0
    };
    (table + margin, margin)
}

/// The chassis: a hole with no net and the board edge.
const CHASSIS: NetVoltage = NetVoltage {
    mv: 0,
    unprotected: false,
};

/// What a measured item is, which picks the flat floor it is compared past.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Copper,
    Hole,
    Edge,
}

impl Kind {
    fn floor_nm(self, profile: &ManufacturerProfile) -> i64 {
        match self {
            Self::Copper => profile.min_copper_clearance_nm,
            Self::Hole => profile.min_drill_to_copper_nm,
            Self::Edge => profile.min_copper_to_edge_nm,
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Self::Copper => "copper",
            Self::Hole => "the hole wall",
            Self::Edge => "the board edge",
        }
    }
}

/// One measured shape: straight edges swept by a radius.
struct Item {
    net: Option<String>,
    layer: String,
    kind: Kind,
    label: String,
    edges: Vec<(Point, Point)>,
    radius_nm: f64,
    bbox: (Point, Point),
    /// For a pad's copper, which footprint it belongs to. Pads of one
    /// footprint are exempt only when that component has a recorded approval.
    part: Option<usize>,
    /// The design explicitly attests this component's datasheet-rated
    /// same-footprint pad spacing; absent by default.
    part_voltage_clearance_approved: bool,
}

fn bbox_of(edges: &[(Point, Point)], radius_nm: f64) -> (Point, Point) {
    let r = radius_nm.ceil() as i64;
    let mut min = Point::new(i64::MAX, i64::MAX);
    let mut max = Point::new(i64::MIN, i64::MIN);
    for (a, b) in edges {
        for p in [a, b] {
            min.x_nm = min.x_nm.min(p.x_nm - r);
            min.y_nm = min.y_nm.min(p.y_nm - r);
            max.x_nm = max.x_nm.max(p.x_nm + r);
            max.y_nm = max.y_nm.max(p.y_nm + r);
        }
    }
    (min, max)
}

fn closed(points: &[Point]) -> Vec<(Point, Point)> {
    (0..points.len())
        .map(|i| (points[i], points[(i + 1) % points.len()]))
        .collect()
}

fn item(
    net: Option<String>,
    layer: &str,
    kind: Kind,
    label: String,
    edges: Vec<(Point, Point)>,
    radius_nm: f64,
) -> Item {
    let bbox = bbox_of(&edges, radius_nm);
    Item {
        net,
        layer: layer.to_string(),
        kind,
        label,
        edges,
        radius_nm,
        bbox,
        part: None,
        part_voltage_clearance_approved: false,
    }
}

fn copper_layers(pcb: &PcbBoard) -> Vec<String> {
    let mut layers: Vec<String> = pcb
        .layers
        .iter()
        .filter(|l| l.ends_with(".Cu") && !l.starts_with('*'))
        .cloned()
        .collect();
    if layers.is_empty() {
        layers = vec!["F.Cu".to_string(), "B.Cu".to_string()];
    }
    layers
}

fn is_internal(layer: &str) -> bool {
    layer.starts_with("In")
}

#[allow(clippy::too_many_lines)]
fn collect(pcb: &PcbBoard, approved_refs: &BTreeSet<String>) -> Vec<Item> {
    let layers = copper_layers(pcb);
    // The net table first: the reader fills `net_name` with the code's
    // digits when an item writes only `(net 3)`.
    let name = |code: Option<u32>, named: Option<&String>| -> Option<String> {
        code.and_then(|c| pcb.nets.get(&c).cloned())
            .or_else(|| named.cloned())
            .filter(|n| !n.is_empty())
    };
    let mut items = Vec::new();
    for s in pcb.segments.iter().chain(&pcb.arc_chords) {
        items.push(item(
            name(s.net, s.net_name.as_ref()),
            &s.layer,
            Kind::Copper,
            "track".to_string(),
            vec![(s.start, s.end)],
            s.width_nm as f64 / 2.0,
        ));
    }
    for v in &pcb.vias {
        for layer in v.layers.iter().filter(|l| layers.contains(l)) {
            items.push(item(
                name(v.net, v.net_name.as_ref()),
                layer,
                Kind::Copper,
                "via".to_string(),
                vec![(v.at, v.at)],
                v.size_nm as f64 / 2.0,
            ));
        }
        // A via's barrel is a hole through every layer it spans.
    }
    for (part, fp) in pcb.footprints.iter().enumerate() {
        let part_voltage_clearance_approved = approved_refs.contains(&fp.reference);
        for pad in &fp.pads {
            let net = name(pad.net, pad.net_name.as_ref());
            // A pad's box is larger than the pad where it is drawn with a
            // rounded end or a cut corner, and would read as too close.
            let outlines = pad.copper_outlines_nm(PAD_OUTLINE_STEP_NM);
            let on = layers.iter().filter(|l| pad.copper_on(l));
            for (layer, (outline, half)) in on.flat_map(|l| outlines.iter().map(move |o| (l, o))) {
                items.push(Item {
                    part: Some(part),
                    part_voltage_clearance_approved,
                    ..item(
                        net.clone(),
                        layer,
                        Kind::Copper,
                        format!("pad {}", pad.id()),
                        closed(outline),
                        *half,
                    )
                });
            }
            // A plated hole with a net is measured by its pad's copper. One
            // with no net (an NPTH, a mounting hole) is chassis, and its wall
            // runs through every layer, inner ones included.
            let netless = pad.kind == "np_thru_hole" || net.is_none();
            if let Some(hole) = pad.hole().filter(|_| netless) {
                for layer in &layers {
                    items.push(item(
                        None,
                        layer,
                        Kind::Hole,
                        format!("hole of {}", pad.id()),
                        vec![(hole.a, hole.b)],
                        hole.radius_nm,
                    ));
                }
            }
        }
    }
    for zone in &pcb.zones {
        let net = name(zone.net, zone.net_name.as_ref());
        for (layer, polygons) in &zone.fills {
            for polygon in polygons.iter().filter(|p| p.len() >= 3) {
                items.push(item(
                    net.clone(),
                    layer,
                    Kind::Copper,
                    "zone fill".to_string(),
                    closed(polygon),
                    0.0,
                ));
            }
        }
    }
    if !pcb.edge_cuts.is_empty() {
        for layer in &layers {
            items.push(item(
                None,
                layer,
                Kind::Edge,
                "board edge".to_string(),
                pcb.edge_cuts.clone(),
                0.0,
            ));
        }
    }
    items
}

/// Distance between two segments and the midpoint of their closest points.
fn segment_gap(a: (Point, Point), b: (Point, Point)) -> (f64, Point) {
    let candidates = [
        (a.0, closest(b, a.0)),
        (a.1, closest(b, a.1)),
        (closest(a, b.0), b.0),
        (closest(a, b.1), b.1),
    ];
    let mut best = (f64::INFINITY, a.0);
    for (p, q) in candidates {
        let d = ((p.x_nm - q.x_nm) as f64).hypot((p.y_nm - q.y_nm) as f64);
        if d < best.0 {
            best = (
                d,
                Point::new(i64::midpoint(p.x_nm, q.x_nm), i64::midpoint(p.y_nm, q.y_nm)),
            );
        }
    }
    if segments_cross(a, b) {
        return (0.0, best.1);
    }
    best
}

fn closest(s: (Point, Point), p: Point) -> Point {
    let (ax, ay) = (s.0.x_nm as f64, s.0.y_nm as f64);
    let (dx, dy) = ((s.1.x_nm - s.0.x_nm) as f64, (s.1.y_nm - s.0.y_nm) as f64);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 {
        0.0
    } else {
        (((p.x_nm as f64 - ax) * dx + (p.y_nm as f64 - ay) * dy) / len2).clamp(0.0, 1.0)
    };
    Point::new((ax + t * dx).round() as i64, (ay + t * dy).round() as i64)
}

fn segments_cross(a: (Point, Point), b: (Point, Point)) -> bool {
    let orient = |p: Point, q: Point, r: Point| -> i128 {
        i128::from(q.x_nm - p.x_nm) * i128::from(r.y_nm - p.y_nm)
            - i128::from(q.y_nm - p.y_nm) * i128::from(r.x_nm - p.x_nm)
    };
    let d1 = orient(a.0, a.1, b.0);
    let d2 = orient(a.0, a.1, b.1);
    let d3 = orient(b.0, b.1, a.0);
    let d4 = orient(b.0, b.1, a.1);
    (d1 > 0) != (d2 > 0) && (d3 > 0) != (d4 > 0) && d1 != 0 && d2 != 0 && d3 != 0 && d4 != 0
}

fn boxes_apart(a: (Point, Point), b: (Point, Point), by: i64) -> bool {
    a.1.x_nm + by < b.0.x_nm
        || b.1.x_nm + by < a.0.x_nm
        || a.1.y_nm + by < b.0.y_nm
        || b.1.y_nm + by < a.0.y_nm
}

/// Smallest gap between two items, and where, when it is under `limit_nm`.
fn gap(a: &Item, b: &Item, limit_nm: i64) -> Option<(f64, Point)> {
    if boxes_apart(a.bbox, b.bbox, limit_nm) {
        return None;
    }
    let pad = limit_nm + (a.radius_nm + b.radius_nm).ceil() as i64;
    let mut best: Option<(f64, Point)> = None;
    for ea in &a.edges {
        let ba = bbox_of(std::slice::from_ref(ea), 0.0);
        if boxes_apart(ba, b.bbox, pad) {
            continue;
        }
        for eb in &b.edges {
            let bb = bbox_of(std::slice::from_ref(eb), 0.0);
            if boxes_apart(ba, bb, pad) {
                continue;
            }
            let (d, at) = segment_gap(*ea, *eb);
            let d = (d - a.radius_nm - b.radius_nm).max(0.0);
            if best.is_none_or(|(known, _)| d < known) {
                best = Some((d, at));
            }
        }
    }
    best.filter(|(d, _)| *d < limit_nm as f64)
}

fn show_v(v: NetVoltage) -> String {
    let volts = v.mv as f64 / 1000.0;
    let s = format!("{volts:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if v.unprotected {
        format!("{s} V, unprotected")
    } else {
        format!("{s} V")
    }
}

/// `(hot net, other net or kind label, layer)`.
type Key = (String, String, String);
/// The closest gap found for a key: distance, where, required spacing, the
/// margin part of it, and the two items.
type Worst = (f64, Point, i64, i64, usize, usize);

/// Measure the routed board against the voltage-derived spacing.
///
/// One violation per pair of nets (or net and hole/edge) per layer, at the
/// closest point found.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn check_voltage_clearance(
    board: &Board,
    pcb: &PcbBoard,
    profile: &ManufacturerProfile,
) -> Vec<Violation> {
    let voltages = net_voltages(board);
    if voltages.is_empty() {
        return Vec::new();
    }
    let voltage_of = |item: &Item| -> Option<NetVoltage> {
        match &item.net {
            Some(n) => voltages.get(n).copied(),
            None => Some(CHASSIS),
        }
    };
    let approved_refs = voltage_clearance_approvals(board);
    let items = collect(pcb, &approved_refs);
    // An item is hot when, against chassis, its voltage needs more than some
    // floor. Only hot items start a comparison, which keeps the pairs few.
    let lowest_floor = [Kind::Copper, Kind::Hole, Kind::Edge]
        .iter()
        .map(|k| k.floor_nm(profile))
        .min()
        .unwrap_or(0);
    let hot_nets: std::collections::BTreeSet<&str> = voltages
        .iter()
        .filter(|(_, v)| {
            [false, true].into_iter().any(|internal| {
                std::iter::once(CHASSIS)
                    .chain(voltages.values().copied())
                    .any(|o| required_nm(profile, **v, o, internal).0 > lowest_floor)
            })
        })
        .map(|(name, _)| name.as_str())
        .collect();
    let hot: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, it)| {
            it.kind == Kind::Copper && it.net.as_deref().is_some_and(|n| hot_nets.contains(n))
        })
        .map(|(i, _)| i)
        .collect();
    let net_ids: BTreeMap<&str, synth_ir::NetId> =
        board.nets.iter().map(|n| (n.name.as_str(), n.id)).collect();
    let unfilled = if hot_nets.is_empty() {
        Vec::new()
    } else {
        unfilled_zones(pcb, &net_ids)
    };
    let mut worst: BTreeMap<Key, Worst> = BTreeMap::new();
    for &i in &hot {
        let a = &items[i];
        let Some(va) = voltage_of(a) else { continue };
        let internal = is_internal(&a.layer);
        for (j, b) in items.iter().enumerate() {
            if i == j || b.layer != a.layer || b.net == a.net {
                continue;
            }
            if a.part.is_some()
                && a.part == b.part
                && a.part_voltage_clearance_approved
                && b.part_voltage_clearance_approved
            {
                continue;
            }
            // An unknown net is measured as 0 V: the conservative difference
            // against a known rail.
            let vb = voltage_of(b).unwrap_or(CHASSIS);
            // Two hot copper items are measured once, from the lower index.
            if b.kind == Kind::Copper && hot.binary_search(&j).is_ok() && j < i {
                continue;
            }
            let (required, margin) = required_nm(profile, va, vb, internal);
            if required <= b.kind.floor_nm(profile) {
                continue;
            }
            let Some((d, at)) = gap(a, b, required) else {
                continue;
            };
            let other = match (&b.net, b.kind) {
                (Some(n), _) => n.clone(),
                (None, Kind::Edge) => "<edge>".to_string(),
                (None, _) => format!("<{}>", b.label),
            };
            let key = (a.net.clone().unwrap_or_default(), other, a.layer.clone());
            if worst.get(&key).is_none_or(|known| d < known.0) {
                worst.insert(key, (d, at, required, margin, i, j));
            }
        }
    }
    worst
        .into_iter()
        .map(|((net_a, _other, layer), (d, at, required, margin, i, j))| {
            let a = &items[i];
            let b = &items[j];
            let va = voltage_of(a).unwrap_or(CHASSIS);
            let vb = voltage_of(b).unwrap_or(CHASSIS);
            let internal = is_internal(&layer);
            let table = required - margin;
            let column = if internal {
                "B1 internal"
            } else if profile.voltage_clearance.coating == crate::Coating::Polymer {
                "B4 coated external"
            } else {
                "B2 external"
            };
            let other = match (&b.net, b.kind) {
                (Some(n), Kind::Copper) => format!(
                    "net `{n}` ({}, {})",
                    voltages.get(n).map_or_else(|| "voltage unknown, taken as 0 V".to_string(), |v| show_v(*v)),
                    b.label
                ),
                (Some(n), _) => format!("{} of net `{n}` ({})", b.kind.noun(), show_v(vb)),
                (None, Kind::Edge) => "the board edge (chassis, 0 V)".to_string(),
                (None, _) => format!("{} (no net, chassis 0 V)", b.label),
            };
            let margin_text = if margin > 0 {
                format!(" + {:.2} mm unprotected-rail margin", nm_to_mm(margin))
            } else {
                String::new()
            };
            let mut nets = Vec::new();
            nets.extend(net_ids.get(net_a.as_str()).copied());
            if let Some(n) = &b.net {
                nets.extend(net_ids.get(n.as_str()).copied());
            }
            Violation {
                code: CODE.to_string(),
                message: format!(
                    "net `{net_a}` ({}, {}) is {:.3} mm from {other} on {layer} at ({:.3}, {:.3}) mm; \
                     a {:.1} V difference needs {:.3} mm ({:.3} mm IPC-2221B {column}{margin_text})",
                    show_v(va),
                    a.label,
                    d / 1e6,
                    at.x_mm(),
                    at.y_mm(),
                    (va.mv - vb.mv).abs() as f64 / 1000.0,
                    nm_to_mm(required),
                    nm_to_mm(table),
                ),
                witness: vec![synth_geometry::Point::new(at.x_nm, at.y_nm)],
                nets,
                components: Vec::new(),
                pos_mm: Some((at.x_mm(), at.y_mm())),
                suggested_override: None,
            }
        })
        .chain(unfilled)
        .collect()
}

/// One warning per pour layer that declares an outline but carries no
/// `filled_polygon`: there is no copper to measure, so the rule cannot say
/// the pour keeps its voltage spacing.
fn unfilled_zones(pcb: &PcbBoard, net_ids: &BTreeMap<&str, synth_ir::NetId>) -> Vec<Violation> {
    let mut out = Vec::new();
    for zone in pcb.zones.iter().filter(|z| z.filled && !z.rule_area) {
        let net = zone
            .net_name
            .clone()
            .or_else(|| zone.net.and_then(|code| pcb.nets.get(&code).cloned()));
        for (layer, outline) in &zone.outlines {
            let poured = zone
                .fills
                .iter()
                .any(|(l, polygons)| l == layer && polygons.iter().any(|p| p.len() >= 3));
            if poured || outline.len() < 3 {
                continue;
            }
            let at = outline[0];
            let label = net.as_deref().map_or_else(
                || "a pour with no net".to_string(),
                |n| format!("the `{n}` pour"),
            );
            out.push(Violation {
                code: UNFILLED_CODE.to_string(),
                message: format!(
                    "{label} on {layer} has no fill, so its voltage clearance was not measured; \
                     refill the zones (KiCad `B`, or `kicad-cli pcb drc --refill-zones`) and rerun"
                ),
                witness: vec![synth_geometry::Point::new(at.x_nm, at.y_nm)],
                nets: net
                    .as_deref()
                    .and_then(|n| net_ids.get(n).copied())
                    .into_iter()
                    .collect(),
                components: Vec::new(),
                pos_mm: Some((at.x_mm(), at.y_mm())),
                suggested_override: None,
            });
        }
    }
    out
}

/// KiCad custom rules for the spacing each voltage net needs, sized the way
/// [`check_voltage_clearance`] sizes it, so `kicad-cli pcb drc` and KiCad's
/// zone fill agree with `E-SYNTH-DRC-025`.
///
/// The requirement depends on both conductors, so there are two kinds of
/// rule per net and layer class:
///
/// - against every net whose voltage is *not* known, and against a hole or the
///   edge, the net is sized against chassis (0 V), as the checker measures an
///   unknown net;
/// - against each other net whose voltage is known, the pair gets its own rule
///   sized by the real difference. 12 V beside a protected 12 V rail is 0 V
///   apart and needs no more than the flat floor, so it gets no rule; sizing
///   it against chassis instead would fail `kicad-cli` on spacing
///   `E-SYNTH-DRC-025` accepts.
///
/// The chassis rule names every known net it excludes, so the two kinds never
/// overlap and the result does not depend on KiCad's last-match order. No rule
/// is lower than the net's own netclass clearance: a custom rule replaces the
/// netclass value, so a smaller one would loosen it. Only spacings past the
/// flat floors get a rule, so a board with no such net exports as before.
/// Refdes whose authors explicitly attest the component's datasheet rating
/// for its exposed pad spacing. Approval is opt-in and reason-bearing.
fn voltage_clearance_approvals(board: &Board) -> BTreeSet<String> {
    board
        .components
        .iter()
        .filter(|component| {
            component
                .properties
                .get(APPROVAL_PROPERTY)
                .is_some_and(|reason| !reason.trim().is_empty())
        })
        .map(|component| component.refdes.clone())
        .collect()
}

/// KiCad rule condition for excluding only pads of explicitly approved parts.
/// With no approvals the generated rule keeps checking every distinct-net
/// pad pair, including pads on one footprint.
fn approved_within_a_part_condition(board: &Board) -> String {
    let approvals = voltage_clearance_approvals(board);
    if approvals.is_empty() {
        return String::new();
    }
    let refs = approvals
        .iter()
        .map(|reference| {
            let reference = rule_literal(reference);
            format!("(A.Reference == '{reference}' && B.Reference == '{reference}')")
        })
        .collect::<Vec<_>>()
        .join(" || ");
    format!(" && !(A.Type == 'Pad' && B.Type == 'Pad' && A.Parent == B.Parent && ({refs}))")
}

#[must_use]
pub fn kicad_rules(board: &Board, profile: &ManufacturerProfile) -> String {
    use std::fmt::Write as _;
    let voltages = net_voltages(board);
    let class_clearance = |net: &str| -> i64 {
        board
            .nets
            .iter()
            .find(|n| n.name == net)
            .and_then(|n| n.netclass.as_deref())
            .and_then(|class| board.netclasses.iter().find(|c| c.name == class))
            .and_then(|c| c.clearance)
            .map_or(0, |l| l.0)
    };
    let names: Vec<&str> = voltages.keys().map(String::as_str).collect();
    let within_a_part = approved_within_a_part_condition(board);
    let mut out = String::new();
    for (index, (name, &v)) in voltages.iter().enumerate() {
        let a = rule_literal(name);
        let label = sexpr_escape(name);
        let floor_a = class_clearance(name);
        let others_unknown = names.iter().fold(String::new(), |mut acc, other| {
            let _ = write!(acc, " && B.NetName != '{}'", rule_literal(other));
            acc
        });
        for (layer, internal) in [("outer", false), ("inner", true)] {
            let (chassis, _) = required_nm(profile, v, CHASSIS, internal);
            let chassis = chassis.max(floor_a);
            let mm = nm_to_mm(chassis);
            if chassis > profile.min_copper_clearance_nm {
                let _ = writeln!(
                    out,
                    "(rule \"voltage {label} clearance {layer}\"\n  (layer {layer})\n  (constraint clearance (min {mm}mm))\n  (condition \"A.NetName == '{a}'{others_unknown}{within_a_part}\"))"
                );
            }
            if chassis > profile.min_drill_to_copper_nm {
                let _ = writeln!(
                    out,
                    "(rule \"voltage {label} hole {layer}\"\n  (layer {layer})\n  (constraint hole_clearance (min {mm}mm))\n  (condition \"A.NetName == '{a}'{others_unknown}\"))"
                );
            }
            if chassis > profile.min_copper_to_edge_nm {
                let _ = writeln!(
                    out,
                    "(rule \"voltage {label} edge {layer}\"\n  (layer {layer})\n  (constraint edge_clearance (min {mm}mm))\n  (condition \"A.NetName == '{a}'\"))"
                );
            }
            // Each pair once: KiCad tries both orders of A and B.
            for (other, &w) in voltages.iter().skip(index + 1) {
                let (pair, _) = required_nm(profile, v, w, internal);
                let pair = pair.max(floor_a).max(class_clearance(other));
                let mm = nm_to_mm(pair);
                let b = rule_literal(other);
                let other_label = sexpr_escape(other);
                if pair > profile.min_copper_clearance_nm {
                    let _ = writeln!(
                        out,
                        "(rule \"voltage {label} to {other_label} clearance {layer}\"\n  (layer {layer})\n  (constraint clearance (min {mm}mm))\n  (condition \"A.NetName == '{a}' && B.NetName == '{b}'{within_a_part}\"))"
                    );
                }
                if pair > profile.min_drill_to_copper_nm {
                    let _ = writeln!(
                        out,
                        "(rule \"voltage {label} to {other_label} hole {layer}\"\n  (layer {layer})\n  (constraint hole_clearance (min {mm}mm))\n  (condition \"A.NetName == '{a}' && B.NetName == '{b}'\"))"
                    );
                }
            }
        }
    }
    out
}

/// A net name as a single-quoted KiCad rule-expression literal, inside the
/// double-quoted `condition` string.
///
/// The expression language has no escape for `'`, but its `==` on strings is
/// a wildcard match, so a `'` becomes `?`: the rule still matches the net (and
/// at worst a net differing only in that character, which errs strict). The
/// result is then escaped for the surrounding s-expression string.
fn rule_literal(name: &str) -> String {
    sexpr_escape(&name.replace('\'', "?"))
}

/// Escape `\\` and `"` for a double-quoted KiCad s-expression string.
fn sexpr_escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONNECTOR: &str = r#"
id = "t_dc_jack"
kind = "connector"

[[pins]]
name = "vin"
number = "1"
electrical_type = "power_output"

[[pins]]
name = "gnd"
number = "2"
electrical_type = "ground_reference"
"#;

    const LOAD: &str = r#"
id = "t_load"
kind = "ic"

[[pins]]
name = "vin"
number = "1"
electrical_type = "power_input"

[[pins]]
name = "gnd"
number = "2"
electrical_type = "ground_reference"
"#;

    fn board(class: &str) -> Board {
        let registry = synth_registry::load_from_strs(&[
            ("t_dc_jack.synth.toml", CONNECTOR),
            ("t_load.synth.toml", LOAD),
        ])
        .expect("test parts must load");
        let src = format!(
            r#"board "v" {{
  layers 4
  {class}
  component J1: connector "t_dc_jack"
  component U1: ic "t_load"
  power "VIN" 12v {{ J1.vin U1.vin }}
  net "GND" {{ J1.gnd U1.gnd }}
}}"#
        );
        let parse = synth_parser::parse(&src, "v.synth".to_string());
        assert!(
            parse.diagnostics.iter().all(|d| !d.severity.is_blocking()),
            "{:?}",
            parse.diagnostics
        );
        synth_ir::lower(parse.ast.as_ref().expect("ast"), &registry, "v.synth")
            .board
            .expect("board")
    }

    /// A 12 V through-hole pad (2 mm round, 1 mm drill) at (10, 10), an
    /// inner-layer GND fill whose left side is `gap_mm` from the pad's copper,
    /// and an optional mounting hole.
    fn pcb(gap_mm: f64, extra: &str) -> PcbBoard {
        let x0 = 11.0 + gap_mm;
        let text = format!(
            r#"(kicad_pcb
  (version 20260206)
  (generator "test")
  (layers (0 "F.Cu" signal) (1 "In1.Cu" signal) (2 "In2.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
  (net 0 "")
  (net 1 "VIN")
  (net 2 "GND")
  (footprint "Conn:Jack"
    (layer "F.Cu")
    (at 10 10)
    (property "Reference" "J1" (at 0 -1) (layer "F.SilkS"))
    (pad "1" thru_hole circle (at 0 0) (size 2 2) (drill 1) (layers "*.Cu" "*.Mask") (net 1 "VIN"))
  )
  {extra}
  (zone (net 2) (net_name "GND") (layer "In1.Cu")
    (polygon (pts (xy {x0} 5) (xy 30 5) (xy 30 15) (xy {x0} 15)))
    (filled_polygon (layer "In1.Cu") (pts (xy {x0} 5) (xy 30 5) (xy 30 15) (xy {x0} 15))))
  (gr_line (start 0 0) (end 40 0) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 40 0) (end 40 30) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 40 30) (end 0 30) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 0 30) (end 0 0) (layer "Edge.Cuts") (width 0.1))
)
"#
        );
        PcbBoard::parse(&text).expect("board parses")
    }

    fn run(class: &str, gap_mm: f64, extra: &str) -> Vec<Violation> {
        check_voltage_clearance(
            &board(class),
            &pcb(gap_mm, extra),
            &ManufacturerProfile::jlc_standard(),
        )
    }

    /// A chip's pads drawn with a rounded end or a cut corner keep their
    /// distance where the boxes around them would not.
    #[test]
    fn a_custom_pad_is_measured_by_its_copper_not_the_box_around_it() {
        // VIN ends round at x 0.5 and needs 0.3 mm. The GND pad's corner is 0.31 mm
        // from the curve and 0.23 mm from the corner of the box.
        let found = |shape: &str, x: f64, y: f64| {
            let parts = format!(
                r#"(footprint "P:Q" (layer "F.Cu") (at 20 20 90) (property "Reference" "U1" (at 0 -1) (layer "F.SilkS"))
    (pad "1" smd custom (at 0 0 90) (size 0.6 0.4) (layers "F.Cu") (net 1 "VIN")
      (options (clearance outline) (anchor rect)) (primitives {shape}))
    (pad "2" smd rect (at {x} {y} 90) (size 0.2 0.2) (layers "F.Cu") (net 2 "GND")))"#
            );
            run("", 5.0, &parts)
        };
        let round = "(gr_circle (center 0.3 0) (end 0.5 0) (width 0) (fill yes))";
        assert!(found(round, 0.761, 0.461).is_empty());
        assert_eq!(found(round, 0.55, 0.0).len(), 1, "the pads overlap");
        assert_eq!(found(round, 0.65, 0.0).len(), 1, "0.05 mm from the end");
        // A ring round a mounting hole: its line reaches 0.3 mm each way.
        let ring = "(gr_circle (center -1 0) (end 0.2 0) (width 0.6) (fill no))";
        assert!(
            found(ring, 0.385, 1.385).is_empty(),
            "past the curve, in the box"
        );
        assert_eq!(found(ring, 0.65, 0.0).len(), 1);
        // A shape that is not read leaves the box, which is never too small.
        let arc = format!("{round} (gr_arc (start 0.3 0.2) (mid 0.5 0) (end 0.3 -0.2) (width 0))");
        assert_eq!(found(&arc, 0.761, 0.461).len(), 1);
    }

    /// A same-footprint spacing remains checked until that component has an
    /// explicit datasheet-backed approval; approval does not exempt other parts.
    #[test]
    fn same_part_pad_clearance_requires_explicit_component_approval() {
        let pad = |number: &str, x: f64, net: &str| {
            format!("(pad \"{number}\" smd rect (at {x} 0) (size 1 1) (layers \"F.Cu\") {net})")
        };
        let part = |refdes: &str, x: f64, pads: &str| {
            format!(
                "(footprint \"P:Q\" (layer \"F.Cu\") (at {x} 20) (property \"Reference\" \"{refdes}\" (at 0 -1) (layer \"F.SilkS\")) {pads})"
            )
        };
        let vin = pad("1", 0.0, "(net 1 \"VIN\")");
        let one = part("U1", 20.0, &format!("{vin} {}", pad("2", 1.15, "")));
        let pcb_one = pcb(5.0, &one);
        let mut design = board("");
        let found =
            check_voltage_clearance(&design, &pcb_one, &ManufacturerProfile::jlc_standard());
        assert_eq!(found.len(), 1, "unapproved same-part pads must be checked");

        design
            .components
            .iter_mut()
            .find(|component| component.refdes == "U1")
            .unwrap()
            .properties
            .insert(
                APPROVAL_PROPERTY.to_string(),
                "datasheet specifies reinforced insulation at this pin spacing".to_string(),
            );
        let found =
            check_voltage_clearance(&design, &pcb_one, &ManufacturerProfile::jlc_standard());
        assert!(found.is_empty(), "approved same-part pads: {found:?}");

        let two = format!(
            "{} {}",
            part("U1", 20.0, &vin),
            part("U2", 21.15, &pad("1", 0.0, ""))
        );
        let found = check_voltage_clearance(
            &design,
            &pcb(5.0, &two),
            &ManufacturerProfile::jlc_standard(),
        );
        assert_eq!(
            found.len(),
            1,
            "approval of U1 must not exempt U2: {found:?}"
        );

        // KiCad's rule is strict by default, and only names the approved refdes.
        let strict_rules = kicad_rules(&board(""), &ManufacturerProfile::jlc_standard());
        let strict_clearance = strict_rules.matches("(constraint clearance").count();
        assert!(strict_clearance > 0, "{strict_rules}");
        assert!(
            !strict_rules.contains("A.Parent == B.Parent"),
            "{strict_rules}"
        );

        let rules = kicad_rules(&design, &ManufacturerProfile::jlc_standard());
        let clearance = rules.matches("(constraint clearance").count();
        assert!(clearance > 0, "{rules}");
        assert_eq!(
            rules.matches("A.Parent == B.Parent").count(),
            clearance,
            "{rules}"
        );
        assert!(
            rules.contains("A.Reference == 'U1' && B.Reference == 'U1'"),
            "{rules}"
        );
        assert!(!rules.contains("A.Reference == 'U2'"), "{rules}");
    }

    #[test]
    fn ipc_table_rows() {
        let rules = crate::VoltageClearanceRules::default();
        assert_eq!(rules.table_nm(12_000, true), 50_000);
        assert_eq!(rules.table_nm(12_000, false), 100_000);
        assert_eq!(rules.table_nm(48_000, false), 600_000);
        assert_eq!(rules.table_nm(400_000, true), 250_000);
        // Past 500 V: 0.005 mm/V external, so 1000 V needs 5 mm.
        assert_eq!(rules.table_nm(1_000_000, false), 5_000_000);
    }

    #[test]
    fn a_connector_rail_is_unprotected_and_ground_is_not() {
        let v = net_voltages(&board(""));
        assert_eq!(
            v["VIN"],
            NetVoltage {
                mv: 12_000,
                unprotected: true
            }
        );
        assert_eq!(v["GND"].mv, 0);
        assert!(!v["GND"].unprotected);
    }

    /// The acceptance case: a 12 V connector rail with an inner GND pour
    /// 0.1 mm away. B1 gives 0.05 mm, the unprotected margin 0.2 mm, so
    /// 0.25 mm is needed.
    #[test]
    fn an_inner_pour_close_to_an_unprotected_12v_pin_is_flagged() {
        let v = run("", 0.1, "");
        let pour: Vec<_> = v
            .iter()
            .filter(|v| v.message.contains("net `GND`"))
            .collect();
        assert_eq!(pour.len(), 1, "{v:?}");
        let m = &pour[0].message;
        assert!(m.contains("net `VIN` (12 V, unprotected"), "{m}");
        assert!(m.contains("0.100 mm"), "{m}");
        assert!(m.contains("In1.Cu"), "{m}");
        assert!(m.contains("needs 0.250 mm"), "{m}");
        assert_eq!(pour[0].code, CODE);
    }

    #[test]
    fn raising_the_clearance_clears_it() {
        let v = run("", 0.3, "");
        assert!(v.iter().all(|v| !v.message.contains("net `GND`")), "{v:?}");
    }

    #[test]
    fn a_protected_rail_needs_only_the_table() {
        // B1 at 12 V is 0.05 mm, under the 0.127 mm flat floor: nothing to add.
        let class = r#"netclass "FUSED" { protected }"#;
        let mut b = board(class);
        for net in &mut b.nets {
            if net.name == "VIN" {
                net.netclass = Some("FUSED".to_string());
            }
        }
        let v = check_voltage_clearance(&b, &pcb(0.1, ""), &ManufacturerProfile::jlc_standard());
        assert!(v.is_empty(), "{v:?}");
    }

    /// A mounting hole wall 0.22 mm from the 12 V pad clears the 0.2 mm
    /// hole floor, but the voltage needs 0.25 mm on inner layers, so both
    /// inner layers report it.
    #[test]
    fn mounting_hole_clearance_is_enforced_on_inner_layers() {
        // Pad copper edge at x = 11; hole wall at 11.22 (centre 12.82, r 1.6).
        let hole = r#"(footprint "MountingHole:MountingHole_3.2mm_M3"
    (layer "F.Cu") (at 12.82 10)
    (property "Reference" "H1" (at 0 -1) (layer "F.SilkS"))
    (pad "" np_thru_hole circle (at 0 0) (size 3.2 3.2) (drill 3.2) (layers "*.Cu" "*.Mask")))"#;
        let v = run("", 5.0, hole);
        let inner: Vec<_> = v
            .iter()
            .filter(|v| v.message.contains("hole of H1") && v.message.contains(" on In"))
            .collect();
        assert_eq!(inner.len(), 2, "{v:?}");
        assert!(
            inner.iter().all(|v| v.message.contains("needs 0.250 mm")),
            "{inner:?}"
        );
    }

    /// A pour with an outline but no `filled_polygon` has no copper to
    /// measure: it is reported as unmeasured, never read as a pass.
    #[test]
    fn an_unfilled_pour_is_reported_not_passed() {
        // KiCad writes `(fill (thermal_gap …))` without `yes` until a refill.
        let unfilled = r#"(zone (net 2) (net_name "GND") (layer "In2.Cu")
    (fill (thermal_gap 0.5) (thermal_bridge_width 0.5))
    (polygon (pts (xy 10.5 5) (xy 30 5) (xy 30 15) (xy 10.5 15))))
  (zone (net 0) (net_name "") (layer "In2.Cu")
    (keepout (tracks not_allowed) (vias not_allowed) (pads allowed) (copperpour not_allowed) (footprints allowed))
    (fill (thermal_gap 0.5) (thermal_bridge_width 0.5))
    (polygon (pts (xy 32 5) (xy 38 5) (xy 38 15) (xy 32 15))))"#;
        let v = run("", 0.5, unfilled);
        let found: Vec<_> = v.iter().filter(|v| v.code == UNFILLED_CODE).collect();
        assert_eq!(found.len(), 1, "{v:?}");
        assert!(
            found[0].message.contains("`GND` pour on In2.Cu"),
            "{}",
            found[0].message
        );
        assert!(!found[0].is_blocking());
        // The filled In1 pour is measured as before and raises nothing here.
        assert!(v.iter().all(|v| v.code == UNFILLED_CODE), "{v:?}");
    }

    #[test]
    fn a_board_without_voltage_information_gets_nothing() {
        let registry =
            synth_registry::load_from_strs(&[("t_load.synth.toml", LOAD)]).expect("parts");
        let src = r#"board "v" { layers 4 component U1: ic "t_load" net "A" { U1.vin } net "B" { U1.gnd } }"#;
        let parse = synth_parser::parse(src, "v.synth".to_string());
        let b = synth_ir::lower(parse.ast.as_ref().expect("ast"), &registry, "v.synth")
            .board
            .expect("board");
        let v = check_voltage_clearance(&b, &pcb(0.01, ""), &ManufacturerProfile::jlc_standard());
        assert!(v.is_empty(), "{v:?}");
    }

    #[test]
    fn the_export_rules_name_the_hot_net() {
        let rules = kicad_rules(&board(""), &ManufacturerProfile::jlc_standard());
        assert!(
            rules.contains("(rule \"voltage VIN clearance inner\""),
            "{rules}"
        );
        assert!(rules.contains("(min 0.25mm)"), "{rules}");
        // GND is 0 V, so against it VIN needs what it needs against chassis,
        // from a pair rule; the chassis rule leaves GND to that pair rule.
        assert!(
            rules.contains("(rule \"voltage GND to VIN clearance inner\""),
            "{rules}"
        );
        assert!(rules.contains("B.NetName != 'GND'"), "{rules}");
        assert!(!rules.contains("(rule \"voltage GND clearance"), "{rules}");
    }

    /// Two 48 V rails side by side: `E-SYNTH-DRC-025` sizes the pair by its
    /// 0 V difference (B2 0.1 mm, under the floor), so the export must not
    /// hold them to the 0.6 mm each needs against chassis.
    #[test]
    fn the_export_rules_size_two_rails_by_their_difference() {
        let class = r#"netclass "HV" { voltage 48v protected }"#;
        let mut b = board(class);
        let mut twin = b
            .nets
            .iter()
            .find(|n| n.name == "VIN")
            .cloned()
            .expect("VIN");
        twin.name = "VIN_B".to_string();
        twin.id = synth_ir::NetId(b.nets.len() as u32);
        b.nets.push(twin);
        for net in &mut b.nets {
            if net.name.starts_with("VIN") {
                net.netclass = Some("HV".to_string());
            }
        }
        let profile = ManufacturerProfile::jlc_standard();
        let rules = kicad_rules(&b, &profile);
        assert!(!rules.contains("VIN to VIN_B"), "{rules}");
        let chassis = rules
            .split("(rule ")
            .find(|r| r.starts_with("\"voltage VIN clearance outer\""))
            .expect("VIN has a chassis rule");
        assert!(chassis.contains("(min 0.6mm)"), "{chassis}");
        assert!(chassis.contains("B.NetName != 'VIN_B'"), "{chassis}");
        assert!(
            rules.contains("(rule \"voltage GND to VIN clearance outer\""),
            "{rules}"
        );
        // The checker agrees: the pair needs only the flat floor.
        let (pair, _) = required_nm(
            &profile,
            net_voltages(&b)["VIN"],
            net_voltages(&b)["VIN_B"],
            false,
        );
        assert!(pair <= profile.min_copper_clearance_nm, "{pair}");
    }

    /// A custom rule replaces the netclass clearance in KiCad, so a voltage
    /// rule never goes below the class's own value.
    #[test]
    fn the_export_rules_keep_a_larger_netclass_clearance() {
        let class = r#"netclass "WIDE" { clearance 0.4mm }"#;
        let mut b = board(class);
        for net in &mut b.nets {
            if net.name == "VIN" {
                net.netclass = Some("WIDE".to_string());
            }
        }
        let rules = kicad_rules(&b, &ManufacturerProfile::jlc_standard());
        let inner = rules
            .split("(rule ")
            .find(|r| r.starts_with("\"voltage VIN clearance inner\""))
            .expect("VIN has an inner rule");
        assert!(inner.contains("(min 0.4mm)"), "{inner}");
    }

    #[test]
    fn net_names_are_escaped_for_the_rule_file() {
        assert_eq!(rule_literal("VIN"), "VIN");
        // `'` has no escape in a rule expression; `?` is its wildcard.
        assert_eq!(rule_literal("A'B"), "A?B");
        assert_eq!(rule_literal("A\"B"), "A\\\"B");
        assert_eq!(sexpr_escape("A\\B\"C"), "A\\\\B\\\"C");
    }
}
