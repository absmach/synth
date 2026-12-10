// SPDX-License-Identifier: Apache-2.0

//! The copper of a routed board as the circuit it adds.
//!
//! A schematic joins every pin of a net at one point. A board does not: a
//! capacitor 30 mm from its chip is 30 mm of track away from it, with that
//! track's resistance and inductance between them. This module reads the
//! copper of a `.kicad_pcb` and gives it as a circuit a simulator can use:
//!
//! - every pad is a node of its own;
//! - a track between two nodes is its resistance (from its length, width and
//!   copper thickness) and its inductance (a track over the plane on the next
//!   copper layer, where its current returns, IPC-2141);
//! - a via is the resistance of its plated barrel and its inductance, between
//!   the copper layers it joins;
//! - each piece of a refilled pour is one node, which the pads it reaches join
//!   by their spokes and the tracks and vias that end in it join directly.
//!
//! A track that ends on the middle of another, or crosses a pad or via of its
//! net, is cut there, so the branch joins it where the copper does.
//!
//! What it leaves out, and says so in [`CopperCircuit::assumptions`]: a pour
//! has no resistance of its own, tracks do not couple with each other, and
//! every inductance is that of a track over its nearest plane. Which net is
//! the return path is the simulation's to say: it knows its grounds.

// Board geometry is far below f64's 52-bit mantissa (see `pcb_read`).
#![allow(clippy::cast_precision_loss)]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::pcb_read::{NM_PER_MM, Pad, PcbBoard, Point, StackupEntry};

/// Resistivity of copper at 20 °C, in ohm metres.
const OHM_METRES: f64 = 1.72e-8;
/// Copper thickness when the board declares no stackup: 1 oz.
const COPPER_M: f64 = 35e-6;
/// Copper plated on the wall of a via's hole.
const PLATING_M: f64 = 25e-6;
/// Board thickness when the board declares no stackup.
const BOARD_M: f64 = 1.6e-3;
/// A pad's spokes (or solid joint) into a pour, all of them together.
pub const SPOKE_OHMS: f64 = 0.5e-3;
/// The temperature rise a piece's `rated_amps` is for, in °C: the rise the
/// track width check (`E-SYNTH-DRC-015`) allows by default.
pub const RISE_C: f64 = 10.0;
/// Copper this close is meant to touch: routers round coordinates.
const TOUCH_NM: f64 = 2_000.0;
/// A track shorter than this joins its ends instead of being a piece.
const SHORTEST_NM: f64 = 20_000.0;
/// How far apart the points tried around a pad's outline are, when asking
/// whether a pour reaches it.
const PAD_OUTLINE_STEP_NM: f64 = 100_000.0;

/// What a board's copper adds to its circuit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CopperCircuit {
    /// Copper layers, top first.
    pub layers: Vec<String>,
    /// The circuit's nodes: each where copper of one net meets.
    pub nodes: Vec<CopperNode>,
    /// The node of each pad, by `REF.PAD`.
    pub pads: BTreeMap<String, usize>,
    /// The copper between nodes.
    pub pieces: Vec<CopperPiece>,
    /// Nets whose copper does not join all their pads, with the pads each
    /// separate piece of copper joins.
    pub unfollowed: Vec<Unfollowed>,
    /// What the circuit leaves out.
    pub assumptions: Vec<String>,
}

/// A node of the copper circuit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CopperNode {
    pub net: String,
    pub layer: String,
    pub x_mm: f64,
    pub y_mm: f64,
}

/// What a piece of copper is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PieceKind {
    /// A length of track on one layer.
    Track,
    /// A via's barrel between two copper layers.
    Via,
    /// A pad's joint into a pour.
    Spoke,
}

/// One piece of copper between two nodes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CopperPiece {
    pub kind: PieceKind,
    pub net: String,
    /// The track's layer, the upper layer of a via's span, or the pour's layer.
    pub layer: String,
    pub a: usize,
    pub b: usize,
    /// Along the track, or through the board for a via.
    pub length_mm: f64,
    /// The track's width, or the via's drill.
    pub width_mm: f64,
    pub ohms: f64,
    /// Zero for a spoke.
    pub henries: f64,
    /// The current that warms a track or via by [`RISE_C`] (IPC-2221), in
    /// amperes; none for a spoke.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rated_amps: Option<f64>,
}

/// A net whose copper leaves its pads apart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unfollowed {
    pub net: String,
    /// The pads, by `REF.PAD`, of each separate piece of copper.
    pub groups: Vec<Vec<String>>,
}

/// Read a board's copper as the circuit it adds.
#[must_use]
pub fn extract(board: &PcbBoard) -> CopperCircuit {
    let stack = Stack::of(board);
    let mut build = Build::default();
    let pads: Vec<&Pad> = board.pads().collect();
    let mut nets: Vec<u32> = pads
        .iter()
        .filter_map(|pad| pad.net)
        .chain(board.segments.iter().filter_map(|s| s.net))
        .chain(board.vias.iter().filter_map(|v| v.net))
        .filter(|net| *net != 0)
        .collect();
    nets.sort_unstable();
    nets.dedup();
    let mut unfollowed = Vec::new();
    for net in nets {
        let name = net_name(board, &pads, net);
        if let Some(apart) = build.net(board, &stack, &pads, net, &name) {
            unfollowed.push(apart);
        }
    }
    let mut circuit = build.finish(&stack);
    circuit.unfollowed = unfollowed;
    circuit
}

fn net_name(board: &PcbBoard, pads: &[&Pad], net: u32) -> String {
    board
        .nets
        .get(&net)
        .filter(|name| !name.is_empty())
        .cloned()
        .or_else(|| {
            pads.iter()
                .find(|pad| pad.net == Some(net))
                .and_then(|pad| pad.net_name.clone())
        })
        .unwrap_or_else(|| format!("net_{net}"))
}

/// The board's copper layers top first, and what lies between them.
struct Stack {
    layers: Vec<String>,
    /// Copper thickness of each layer, in metres.
    copper_m: Vec<f64>,
    /// Metres of board between each layer and the next.
    gaps_m: Vec<f64>,
    declared: bool,
}

impl Stack {
    fn of(board: &PcbBoard) -> Self {
        let layers = physical_order(&board.copper_layers());
        let count = layers.len();
        let declared = board.stackup.as_ref().and_then(|entries| {
            let mut copper = Vec::new();
            let mut gaps = Vec::new();
            let mut between = 0.0;
            for entry in entries {
                match entry {
                    StackupEntry::Copper { thickness_nm } => {
                        if !copper.is_empty() {
                            gaps.push(between);
                        }
                        copper.push(*thickness_nm as f64 / NM_PER_MM / 1000.0);
                        between = 0.0;
                    }
                    StackupEntry::Insulator { thickness_nm, .. } => {
                        between += *thickness_nm as f64 / NM_PER_MM / 1000.0;
                    }
                }
            }
            let usable = copper.len() == count
                && copper.iter().all(|t| *t > 0.0)
                && gaps.iter().all(|g| *g > 0.0);
            usable.then_some((copper, gaps))
        });
        match declared {
            Some((copper_m, gaps_m)) => Self {
                layers,
                copper_m,
                gaps_m,
                declared: true,
            },
            None => Self {
                copper_m: vec![COPPER_M; count],
                gaps_m: vec![
                    BOARD_M / count.saturating_sub(1).max(1) as f64;
                    count.saturating_sub(1)
                ],
                layers,
                declared: false,
            },
        }
    }

    fn index(&self, layer: &str) -> Option<usize> {
        self.layers.iter().position(|l| l == layer)
    }

    /// Metres from a layer to the nearest other copper layer: where a track's
    /// current returns.
    fn height_m(&self, layer: usize) -> f64 {
        let above = layer.checked_sub(1).and_then(|i| self.gaps_m.get(i));
        let below = self.gaps_m.get(layer);
        match (above, below) {
            (Some(a), Some(b)) => a.min(*b),
            (Some(g), None) | (None, Some(g)) => *g,
            (None, None) => BOARD_M,
        }
    }
}

/// Copper layers in the order they are stacked: `F.Cu`, the inner layers by
/// number, `B.Cu`. KiCad writes them in the order of their layer ids, which
/// puts `B.Cu` before the inner layers.
fn physical_order(found: &[String]) -> Vec<String> {
    let inner_number = |layer: &str| {
        layer
            .strip_prefix("In")
            .and_then(|rest| rest.split('.').next())
            .and_then(|n| n.parse::<u32>().ok())
    };
    let mut inner: Vec<&String> = found.iter().filter(|l| inner_number(l).is_some()).collect();
    inner.sort_by_key(|l| inner_number(l));
    let mut layers = Vec::new();
    if found.iter().any(|l| l == "F.Cu") {
        layers.push("F.Cu".to_string());
    }
    layers.extend(inner.into_iter().cloned());
    if found.iter().any(|l| l == "B.Cu") {
        layers.push("B.Cu".to_string());
    }
    layers
}

/// A raw piece, between raw points before they are merged into nodes.
struct Raw {
    kind: PieceKind,
    net: String,
    layer: String,
    a: usize,
    b: usize,
    length_m: f64,
    width_m: f64,
    ohms: f64,
    henries: f64,
    rated_amps: Option<f64>,
}

/// The current that warms copper of this cross-section by [`RISE_C`], by
/// IPC-2221: `I = k · ΔT^0.44 · A^0.725`, with `A` in square mils, `k` 0.048
/// on an outer layer and 0.024 inside the board, where the heat has further
/// to go. A via's barrel counts as outer copper, as via calculators take it.
fn rated_amps(area_m2: f64, outer: bool) -> f64 {
    let mil = 25.4e-6;
    let k = if outer { 0.048 } else { 0.024 };
    k * RISE_C.powf(0.44) * (area_m2 / (mil * mil)).powf(0.725)
}

/// A track end on a layer: where it is, half its width, and its point.
struct End {
    at: Point,
    half_nm: f64,
    point: usize,
}

/// A via on one layer.
struct ViaOn {
    at: Point,
    radius_nm: f64,
    layer: usize,
    point: usize,
}

#[derive(Default)]
struct Build {
    parent: Vec<usize>,
    points: Vec<CopperNode>,
    raws: Vec<Raw>,
    pads: BTreeMap<String, usize>,
}

impl Build {
    fn point(&mut self, net: &str, layer: &str, at: Point) -> usize {
        let id = self.points.len();
        self.parent.push(id);
        self.points.push(CopperNode {
            net: net.to_string(),
            layer: layer.to_string(),
            x_mm: at.x_mm(),
            y_mm: at.y_mm(),
        });
        id
    }

    fn find(&mut self, mut id: usize) -> usize {
        while self.parent[id] != id {
            self.parent[id] = self.parent[self.parent[id]];
            id = self.parent[id];
        }
        id
    }

    fn union(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            self.parent[b.max(a)] = a.min(b);
        }
    }

    /// Read one net's copper. Returns the net when its copper leaves its
    /// pads apart.
    #[allow(clippy::too_many_lines)]
    fn net(
        &mut self,
        board: &PcbBoard,
        stack: &Stack,
        pads: &[&Pad],
        net: u32,
        name: &str,
    ) -> Option<Unfollowed> {
        // Pads: one point each, however many layers or areas the pin has.
        let mut pad_points: Vec<(&Pad, usize)> = Vec::new();
        for pad in pads.iter().filter(|pad| pad.net == Some(net)) {
            let Some(layer) = stack.layers.iter().find(|l| pad.copper_on(l)) else {
                continue;
            };
            let point = if let Some(&first) = self.pads.get(&pad.id()) {
                first
            } else {
                let point = self.point(name, layer, pad.at);
                self.pads.insert(pad.id(), point);
                point
            };
            pad_points.push((pad, point));
        }

        // Vias: a point on each layer they span, and the barrel between.
        let mut vias: Vec<ViaOn> = Vec::new();
        for via in board.vias.iter().filter(|via| via.net == Some(net)) {
            let spanned: Vec<usize> = via.layers.iter().filter_map(|l| stack.index(l)).collect();
            let (Some(&top), Some(&bottom)) = (spanned.iter().min(), spanned.iter().max()) else {
                continue;
            };
            let mut above: Option<usize> = None;
            for layer in top..=bottom {
                let point = self.point(name, &stack.layers[layer], via.at);
                vias.push(ViaOn {
                    at: via.at,
                    radius_nm: via.size_nm as f64 / 2.0,
                    layer,
                    point,
                });
                if let Some(upper) = above {
                    let h = stack.gaps_m[layer - 1] + stack.copper_m[layer];
                    let drill = via.drill_nm as f64 / NM_PER_MM / 1000.0;
                    self.raws.push(Raw {
                        kind: PieceKind::Via,
                        net: name.to_string(),
                        layer: stack.layers[layer - 1].clone(),
                        a: upper,
                        b: point,
                        length_m: h,
                        width_m: drill,
                        ohms: OHM_METRES * h
                            / (std::f64::consts::PI * (drill + PLATING_M) * PLATING_M),
                        henries: barrel_henries(h, drill),
                        rated_amps: Some(rated_amps(
                            std::f64::consts::PI * (drill + PLATING_M) * PLATING_M,
                            true,
                        )),
                    });
                }
                above = Some(point);
            }
        }
        // A via in a pad joins it.
        for via in &vias {
            for (pad, point) in &pad_points {
                if pad.copper_on(&stack.layers[via.layer])
                    && pad.signed_distance_nm(via.at) <= via.radius_nm + TOUCH_NM
                {
                    self.union(via.point, *point);
                }
            }
        }

        // Tracks, cut where copper of the net meets them.
        let tracks: Vec<(usize, Point, Point, f64)> = board
            .segments
            .iter()
            .chain(&board.arc_chords)
            .filter(|s| s.net == Some(net))
            .filter_map(|s| Some((stack.index(&s.layer)?, s.start, s.end, s.width_nm as f64)))
            .collect();
        let mut ends: Vec<Vec<End>> = (0..stack.layers.len()).map(|_| Vec::new()).collect();
        for (index, &(layer, start, end, width)) in tracks.iter().enumerate() {
            let half = width / 2.0;
            let layer_name = &stack.layers[layer];
            // Where along the track other copper meets it, and the point it joins there.
            let mut cuts: Vec<(f64, Point, Option<usize>)> = Vec::new();
            for (other, &(other_layer, a, b, other_width)) in tracks.iter().enumerate() {
                if other == index || other_layer != layer {
                    continue;
                }
                for p in [a, b] {
                    if let Some((t, at)) = interior(start, end, p, half + other_width / 2.0) {
                        cuts.push((t, at, None));
                    }
                }
            }
            for (pad, point) in &pad_points {
                if pad.copper_on(layer_name)
                    && pad.segment_distance_nm(start, end) <= half + TOUCH_NM
                    && let Some((t, at)) = interior(start, end, pad.at, f64::INFINITY)
                {
                    cuts.push((t, at, Some(*point)));
                }
            }
            for via in vias.iter().filter(|v| v.layer == layer) {
                if let Some((t, at)) = interior(start, end, via.at, half + via.radius_nm) {
                    cuts.push((t, at, Some(via.point)));
                }
            }
            cuts.sort_by(|x, y| x.0.total_cmp(&y.0));
            let mut corners: Vec<(Point, Option<usize>)> = vec![(start, None)];
            corners.extend(cuts.into_iter().map(|(_, at, joins)| (at, joins)));
            corners.push((end, None));
            corners.dedup_by(|x, y| {
                distance(x.0, y.0) <= TOUCH_NM && {
                    y.1 = y.1.or(x.1);
                    true
                }
            });

            let points: Vec<usize> = corners
                .iter()
                .map(|(at, joins)| {
                    let point = self.point(name, layer_name, *at);
                    if let Some(other) = joins {
                        self.union(point, *other);
                    }
                    point
                })
                .collect();
            for (&(at, _), &point) in corners.iter().zip(&points) {
                self.attach(at, half, point, layer, layer_name, &pad_points, &vias);
                ends[layer].push(End {
                    at,
                    half_nm: half,
                    point,
                });
            }
            for (pair, ids) in corners.windows(2).zip(points.windows(2)) {
                let long = distance(pair[0].0, pair[1].0);
                if long < SHORTEST_NM {
                    self.union(ids[0], ids[1]);
                    continue;
                }
                let (long_m, width_m) = (long / NM_PER_MM / 1000.0, width / NM_PER_MM / 1000.0);
                let t = stack.copper_m[layer];
                self.raws.push(Raw {
                    kind: PieceKind::Track,
                    net: name.to_string(),
                    layer: layer_name.clone(),
                    a: ids[0],
                    b: ids[1],
                    length_m: long_m,
                    width_m,
                    ohms: OHM_METRES * long_m / (width_m * t),
                    henries: track_henries(long_m, width_m, t, stack.height_m(layer)),
                    rated_amps: Some(rated_amps(
                        width_m * t,
                        layer == 0 || layer + 1 == stack.layers.len(),
                    )),
                });
            }
        }
        // Track copper that overlaps is joined.
        for on_layer in &ends {
            for (i, first) in on_layer.iter().enumerate() {
                for second in &on_layer[i + 1..] {
                    if distance(first.at, second.at) <= first.half_nm + second.half_nm + TOUCH_NM {
                        self.union(first.point, second.point);
                    }
                }
            }
        }

        // Pours: each piece a node.
        for zone in board
            .zones
            .iter()
            .filter(|z| z.filled && z.net == Some(net))
        {
            let pieces: Vec<(&str, &[Point])> = if zone.fills.is_empty() {
                zone.outlines
                    .iter()
                    .map(|(l, o)| (l.as_str(), o.as_slice()))
                    .collect()
            } else {
                zone.fills
                    .iter()
                    .flat_map(|(l, polygons)| {
                        polygons.iter().map(move |p| (l.as_str(), p.as_slice()))
                    })
                    .collect()
            };
            for (layer_name, polygon) in pieces {
                let Some(layer) = stack.index(layer_name) else {
                    continue;
                };
                let Some(&corner) = polygon.first() else {
                    continue;
                };
                let middle = self.point(name, layer_name, corner);
                for (pad, point) in &pad_points {
                    let reached = !pad.kept_off_zones
                        && pad.copper_on(layer_name)
                        && (inside(polygon, pad.at)
                            || pad
                                .outline_points_nm(PAD_OUTLINE_STEP_NM)
                                .iter()
                                .any(|p| inside(polygon, *p)));
                    if reached {
                        self.raws.push(Raw {
                            kind: PieceKind::Spoke,
                            net: name.to_string(),
                            layer: layer_name.to_string(),
                            a: *point,
                            b: middle,
                            length_m: 0.0,
                            width_m: 0.0,
                            ohms: SPOKE_OHMS,
                            henries: 0.0,
                            rated_amps: None,
                        });
                    }
                }
                for via in vias.iter().filter(|v| v.layer == layer) {
                    if inside(polygon, via.at) {
                        self.union(via.point, middle);
                    }
                }
                for end in &ends[layer] {
                    if inside(polygon, end.at) {
                        self.union(end.point, middle);
                    }
                }
            }
        }

        self.apart(name, &pad_points)
    }

    /// Join a track's end to the pads and vias its round copper touches.
    #[allow(clippy::too_many_arguments)]
    fn attach(
        &mut self,
        at: Point,
        half: f64,
        point: usize,
        layer: usize,
        layer_name: &str,
        pads: &[(&Pad, usize)],
        vias: &[ViaOn],
    ) {
        for (pad, other) in pads {
            if pad.copper_on(layer_name) && pad.signed_distance_nm(at) <= half + TOUCH_NM {
                self.union(point, *other);
            }
        }
        for via in vias.iter().filter(|v| v.layer == layer) {
            if distance(at, via.at) <= via.radius_nm + half + TOUCH_NM {
                self.union(point, via.point);
            }
        }
    }

    /// The net, when its copper leaves its pads in more than one piece.
    fn apart(&mut self, name: &str, pads: &[(&Pad, usize)]) -> Option<Unfollowed> {
        let mut linked: BTreeMap<usize, usize> = BTreeMap::new();
        let edges: Vec<(usize, usize)> = self
            .raws
            .iter()
            .filter(|raw| raw.net == name)
            .map(|raw| (raw.a, raw.b))
            .collect();
        let group = |id: usize, linked: &BTreeMap<usize, usize>| {
            let mut id = id;
            while let Some(&up) = linked.get(&id) {
                if up == id {
                    break;
                }
                id = up;
            }
            id
        };
        for (a, b) in edges {
            let (a, b) = (self.find(a), self.find(b));
            let (ga, gb) = (group(a, &linked), group(b, &linked));
            if ga != gb {
                linked.insert(ga.max(gb), ga.min(gb));
            }
        }
        let mut groups: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        for (pad, point) in pads {
            let root = self.find(*point);
            groups
                .entry(group(root, &linked))
                .or_default()
                .push(pad.id());
        }
        if groups.len() < 2 {
            return None;
        }
        let mut groups: Vec<Vec<String>> = groups
            .into_values()
            .map(|mut pads| {
                pads.sort();
                pads.dedup();
                pads
            })
            .collect();
        groups.sort_by_key(|pads| std::cmp::Reverse(pads.len()));
        Some(Unfollowed {
            net: name.to_string(),
            groups,
        })
    }

    fn finish(mut self, stack: &Stack) -> CopperCircuit {
        let mut index: BTreeMap<usize, usize> = BTreeMap::new();
        let mut nodes = Vec::new();
        let mut node_of = |build: &mut Self, id: usize| {
            let root = build.find(id);
            *index.entry(root).or_insert_with(|| {
                nodes.push(build.points[root].clone());
                nodes.len() - 1
            })
        };
        let pads: BTreeMap<String, usize> = self
            .pads
            .clone()
            .into_iter()
            .map(|(id, point)| (id, node_of(&mut self, point)))
            .collect();
        let raws = std::mem::take(&mut self.raws);
        let mut pieces = Vec::new();
        for raw in raws {
            let (a, b) = (node_of(&mut self, raw.a), node_of(&mut self, raw.b));
            if a == b {
                continue;
            }
            pieces.push(CopperPiece {
                kind: raw.kind,
                net: raw.net,
                layer: raw.layer,
                a,
                b,
                length_mm: raw.length_m * 1000.0,
                width_mm: raw.width_m * 1000.0,
                ohms: raw.ohms,
                henries: raw.henries,
                rated_amps: raw.rated_amps,
            });
        }
        let mut assumptions = vec![
            "A pour has no resistance of its own: each piece of it is one node.".to_string(),
            format!("A pad joins a pour through {SPOKE_OHMS} Ω of spokes."),
            "Tracks do not couple with each other.".to_string(),
            "A track's inductance is that of a track over the nearest other copper layer, \
             where its current returns (IPC-2141); the return path's own copper should be \
             given resistance only."
                .to_string(),
            "Copper resistance is at 20 °C.".to_string(),
        ];
        if !stack.declared {
            assumptions.push(format!(
                "The board declares no stackup: {} µm copper on every layer and a {} mm board, \
                 its layers evenly spaced.",
                COPPER_M * 1e6,
                BOARD_M * 1e3
            ));
        }
        CopperCircuit {
            layers: stack.layers.clone(),
            nodes,
            pads,
            pieces,
            unfollowed: Vec::new(),
            assumptions,
        }
    }
}

/// A track's inductance over a plane `height_m` below it (IPC-2141 microstrip):
/// 0.2 nH per mm times ln(5.98 h / (0.8 w + t)), the logarithm held at 0.1 or
/// more for a track much wider than its height.
fn track_henries(long_m: f64, width_m: f64, copper_m: f64, height_m: f64) -> f64 {
    2e-7 * long_m * (5.98 * height_m / (0.8 * width_m + copper_m)).ln().max(0.1)
}

/// A via barrel's own inductance: 0.2 nH per mm times (ln(4 h / d) + 1).
fn barrel_henries(long_m: f64, drill_m: f64) -> f64 {
    if drill_m <= 0.0 {
        return 0.0;
    }
    2e-7 * long_m * ((4.0 * long_m / drill_m).ln() + 1.0)
}

fn distance(a: Point, b: Point) -> f64 {
    ((a.x_nm - b.x_nm) as f64).hypot((a.y_nm - b.y_nm) as f64)
}

/// Where along `start`-`end` copper at `p` meets the track: the share of the
/// way and the point on the track, when it is within `reach` of the line and
/// clear of both ends.
fn interior(start: Point, end: Point, p: Point, reach: f64) -> Option<(f64, Point)> {
    let (dx, dy) = (
        (end.x_nm - start.x_nm) as f64,
        (end.y_nm - start.y_nm) as f64,
    );
    let long = dx.hypot(dy);
    if long < SHORTEST_NM {
        return None;
    }
    let t = ((p.x_nm - start.x_nm) as f64 * dx + (p.y_nm - start.y_nm) as f64 * dy) / (long * long);
    if t <= 0.0 || t >= 1.0 || t.min(1.0 - t) * long <= TOUCH_NM {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    let at = Point::new(
        start.x_nm + (t * dx).round() as i64,
        start.y_nm + (t * dy).round() as i64,
    );
    (distance(at, p) <= reach).then_some((t, at))
}

/// Whether a point is inside a polygon (even-odd), its edge counting as inside.
fn inside(polygon: &[Point], p: Point) -> bool {
    let mut within = false;
    let count = polygon.len();
    for i in 0..count {
        let (a, b) = (polygon[i], polygon[(i + 1) % count]);
        if on_edge(p, a, b) {
            return true;
        }
        if (a.y_nm > p.y_nm) != (b.y_nm > p.y_nm) {
            let t = (p.y_nm - a.y_nm) as f64 / (b.y_nm - a.y_nm) as f64;
            if a.x_nm as f64 + t * (b.x_nm - a.x_nm) as f64 > p.x_nm as f64 {
                within = !within;
            }
        }
    }
    within
}

fn on_edge(p: Point, a: Point, b: Point) -> bool {
    let (dx, dy) = ((b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64);
    let long = dx.hypot(dy);
    if long == 0.0 {
        return distance(p, a) <= TOUCH_NM;
    }
    let t = ((p.x_nm - a.x_nm) as f64 * dx + (p.y_nm - a.y_nm) as f64 * dy) / (long * long);
    if !(0.0..=1.0).contains(&t) {
        return false;
    }
    let cross = (dx * (p.y_nm - a.y_nm) as f64 - dy * (p.x_nm - a.x_nm) as f64).abs() / long;
    cross <= TOUCH_NM
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two resistors on a two-layer board, `R1.1` and `R2.1` on net `A`, with
    /// `copper` added.
    fn board(copper: &str) -> CopperCircuit {
        let text = format!(
            r#"(kicad_pcb
  (version 20260206)
  (generator "synth-eda")
  (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
  (net 0 "")
  (net 1 "A")
  (footprint "Resistor_SMD:R_0603"
    (layer "F.Cu")
    (at 10 10)
    (property "Reference" "R1" (at 0 0) (layer "F.SilkS"))
    (pad "1" smd rect (at 0 0) (size 0.8 0.9) (layers "F.Cu") (net 1 "A"))
  )
  (footprint "Resistor_SMD:R_0603"
    (layer "F.Cu")
    (at 20 10)
    (property "Reference" "R2" (at 0 0) (layer "F.SilkS"))
    (pad "1" smd rect (at 0 0) (size 0.8 0.9) (layers "F.Cu") (net 1 "A"))
  )
  {copper}
)"#
        );
        extract(&PcbBoard::parse(&text).expect("board parses"))
    }

    fn close(found: f64, expected: f64) -> bool {
        (found - expected).abs() <= expected.abs() * 1e-3
    }

    #[test]
    /// 10 mm of 0.2 mm track in 35 µm copper is 24.6 mΩ, and over a plane
    /// 1.6 mm below it about 12 nH.
    fn a_track_between_two_pads_is_its_resistance_and_inductance() {
        let circuit =
            board(r#"(segment (start 10 10) (end 20 10) (width 0.2) (layer "F.Cu") (net 1))"#);
        assert!(circuit.unfollowed.is_empty(), "{:?}", circuit.unfollowed);
        assert_eq!(circuit.pieces.len(), 1, "{:?}", circuit.pieces);
        let track = &circuit.pieces[0];
        assert_eq!(track.kind, PieceKind::Track);
        assert!(
            close(track.ohms, 1.72e-8 * 0.01 / (0.2e-3 * 35e-6)),
            "{}",
            track.ohms
        );
        let henries = 2e-7 * 0.01 * (5.98_f64 * 1.6e-3 / (0.8 * 0.2e-3 + 35e-6)).ln();
        assert!(close(track.henries, henries), "{}", track.henries);
        let ends = [circuit.pads["R1.1"], circuit.pads["R2.1"]];
        assert!(ends.contains(&track.a) && ends.contains(&track.b) && track.a != track.b);
    }

    /// The current a track is rated for is the one the track width check
    /// would size it at: about 0.74 A for 0.2 mm of 35 µm outer copper.
    #[test]
    fn a_track_is_rated_for_what_the_width_check_sizes_it_at() {
        let circuit =
            board(r#"(segment (start 10 10) (end 20 10) (width 0.2) (layer "F.Cu") (net 1))"#);
        let amps = circuit.pieces[0].rated_amps.expect("a track is rated");
        assert!((amps - 0.744).abs() < 0.005, "{amps}");
        #[allow(clippy::cast_possible_truncation)]
        let width = crate::signal_integrity::required_width_nm((amps * 1e6) as i64, 35_000, RISE_C);
        assert!((width - 200_000).abs() < 1_000, "{width}");
    }

    #[test]
    /// A branch that ends on the middle of a track joins it there: the track
    /// is cut in two, and the pad on the branch is reached.
    fn a_branch_joins_the_middle_of_a_track() {
        let circuit = board(
            r#"(segment (start 10 10) (end 20 10) (width 0.2) (layer "F.Cu") (net 1))
  (footprint "Resistor_SMD:R_0603"
    (layer "F.Cu")
    (at 15 20)
    (property "Reference" "R3" (at 0 0) (layer "F.SilkS"))
    (pad "1" smd rect (at 0 0) (size 0.8 0.9) (layers "F.Cu") (net 1 "A"))
  )
  (segment (start 15 10) (end 15 20) (width 0.2) (layer "F.Cu") (net 1))"#,
        );
        assert!(circuit.unfollowed.is_empty(), "{:?}", circuit.unfollowed);
        let tracks: Vec<_> = circuit
            .pieces
            .iter()
            .filter(|p| p.kind == PieceKind::Track)
            .collect();
        assert_eq!(tracks.len(), 3, "{tracks:?}");
        let lengths: Vec<f64> = tracks.iter().map(|t| t.length_mm).collect();
        assert!(
            lengths.iter().filter(|l| close(**l, 5.0)).count() == 2,
            "{lengths:?}"
        );
    }

    #[test]
    /// A via is its barrel between the layers, and a track on each side.
    fn a_via_joins_a_track_on_each_layer() {
        let circuit = board(
            r#"(segment (start 10 10) (end 15 10) (width 0.2) (layer "F.Cu") (net 1))
  (via (at 15 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
  (segment (start 15 10) (end 18 10) (width 0.2) (layer "B.Cu") (net 1))
  (via (at 18 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
  (segment (start 18 10) (end 20 10) (width 0.2) (layer "F.Cu") (net 1))"#,
        );
        assert!(circuit.unfollowed.is_empty(), "{:?}", circuit.unfollowed);
        let vias: Vec<_> = circuit
            .pieces
            .iter()
            .filter(|p| p.kind == PieceKind::Via)
            .collect();
        assert_eq!(vias.len(), 2, "{:?}", circuit.pieces);
        let h: f64 = 1.6e-3 + 35e-6;
        let ohms = 1.72e-8 * h / (std::f64::consts::PI * (0.3e-3 + 25e-6) * 25e-6);
        assert!(close(vias[0].ohms, ohms), "{}", vias[0].ohms);
        assert!(close(
            vias[0].henries,
            2e-7 * h * ((4.0 * h / 0.3e-3).ln() + 1.0)
        ));
    }

    #[test]
    /// A gap in the copper leaves the pads apart, and says which.
    fn a_gap_leaves_the_pads_apart() {
        let circuit =
            board(r#"(segment (start 10 10) (end 14 10) (width 0.2) (layer "F.Cu") (net 1))"#);
        assert_eq!(
            circuit.unfollowed,
            vec![Unfollowed {
                net: "A".into(),
                groups: vec![vec!["R1.1".into()], vec!["R2.1".into()]],
            }]
        );
    }

    #[test]
    /// A pour is a node that each pad it reaches joins by its spokes; a pour cut
    /// in two is two nodes, and the pads on each piece are apart.
    fn each_piece_of_a_pour_is_a_node() {
        let whole = board(
            r#"(zone (net 1) (layer "F.Cu") (fill yes)
    (polygon (pts (xy 0 0) (xy 30 0) (xy 30 20) (xy 0 20)))
    (filled_polygon (layer "F.Cu") (pts (xy 0 0) (xy 30 0) (xy 30 20) (xy 0 20))))"#,
        );
        assert!(whole.unfollowed.is_empty(), "{:?}", whole.unfollowed);
        let spokes: Vec<_> = whole
            .pieces
            .iter()
            .filter(|p| p.kind == PieceKind::Spoke)
            .collect();
        assert_eq!(spokes.len(), 2);
        assert_eq!(spokes[0].b, spokes[1].b, "both spokes go to the one pour");

        let cut = board(
            r#"(zone (net 1) (layer "F.Cu") (fill yes)
    (polygon (pts (xy 0 0) (xy 30 0) (xy 30 20) (xy 0 20)))
    (filled_polygon (layer "F.Cu") (pts (xy 0 0) (xy 14 0) (xy 14 20) (xy 0 20)))
    (filled_polygon (layer "F.Cu") (pts (xy 16 0) (xy 30 0) (xy 30 20) (xy 16 20))))"#,
        );
        assert_eq!(cut.unfollowed.len(), 1, "{:?}", cut.unfollowed);
    }

    #[test]
    /// A pad that keeps pours off is not joined by one.
    fn a_pad_that_keeps_pours_off_is_not_joined() {
        let text = r#"(kicad_pcb
  (version 20260206)
  (generator "synth-eda")
  (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
  (net 1 "A")
  (footprint "R" (layer "F.Cu") (at 10 10)
    (property "Reference" "R1" (at 0 0) (layer "F.SilkS"))
    (pad "1" smd rect (at 0 0) (size 0.8 0.9) (layers "F.Cu") (net 1 "A") (zone_connect 0)))
  (footprint "R" (layer "F.Cu") (at 20 10)
    (property "Reference" "R2" (at 0 0) (layer "F.SilkS"))
    (pad "1" smd rect (at 0 0) (size 0.8 0.9) (layers "F.Cu") (net 1 "A")))
  (zone (net 1) (layer "F.Cu") (fill yes)
    (polygon (pts (xy 0 0) (xy 30 0) (xy 30 20) (xy 0 20)))
    (filled_polygon (layer "F.Cu") (pts (xy 0 0) (xy 30 0) (xy 30 20) (xy 0 20))))
)"#;
        let circuit = extract(&PcbBoard::parse(text).expect("board parses"));
        assert_eq!(circuit.unfollowed.len(), 1, "{:?}", circuit.unfollowed);
    }

    #[test]
    /// KiCad writes `B.Cu` before the inner layers; the stack is top first.
    fn layers_are_in_the_order_they_are_stacked() {
        let found: Vec<String> = ["F.Cu", "B.Cu", "In2.Cu", "In1.Cu"]
            .map(String::from)
            .to_vec();
        assert_eq!(physical_order(&found), ["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"]);
    }
}
