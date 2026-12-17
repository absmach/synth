// SPDX-License-Identifier: Apache-2.0

//! Compaction by simulated annealing.
//!
//! The packers before this one place parts one at a time, each into the first
//! legal spot, and nothing after them rearranges the layout: the compaction
//! pass only squeezes it, and refuses any step that lengthens a wire, so a
//! layout that came out as a loose column stays one. Their clearances were
//! also tuned for the built-in router (3 mm round an IC, 1.5 mm round each
//! passive, so 3 mm between two passives), which the external routers do not
//! need.
//!
//! This pass starts from a legal placement and searches it: it shifts, swaps
//! and turns parts, scoring each layout by the area of the box round the
//! parts plus the wire length, with every rule a penalty that grows over the
//! run until the layout keeps it:
//!
//! - no two courtyards closer than the gap their kinds need ([`AnnealGaps`],
//!   raised to the DFM through-hole limit for a through-hole and SMD pair);
//! - an edge connector stays flush: nothing reaches past its outer side;
//! - a part with a hard `near` hint gets no further from its anchor than the
//!   placer put it;
//! - a part hinted hard to a corner region sits in that corner, one hinted
//!   to an edge (or an edge region) stays flush with it, and a mounting hole
//!   sits in the corner it started nearest.
//!
//! The result is accepted only when it keeps every rule, so the caller always
//! gets a legal layout or none. The search is seeded and deterministic.

use std::collections::HashMap;
use synth_geometry::{Point, Rect, Rotation, mm_to_nm, nm_to_mm};

use synth_ir::{Board, ComponentId, PlacementPriority, PlacementSide};

use crate::compact_gaps::pad_kinds;
mod seqpair;

use crate::{HPWL_MAX_NET_MEMBERS, Placement, courtyard_sizes, flush_edge_index, is_dense_part};

/// The clear space each kind of part keeps from its neighbours, courtyard to
/// courtyard, in millimetres. Two parts keep the larger of their two gaps.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnnealGaps {
    /// Between two small passives (resistors, capacitors, diodes).
    pub passive_mm: f64,
    /// Next to any other part.
    pub part_mm: f64,
    /// Next to a part with many pins, whose traces need room to leave.
    pub dense_mm: f64,
}

impl Default for AnnealGaps {
    fn default() -> Self {
        Self {
            passive_mm: 0.5,
            part_mm: 0.75,
            dense_mm: 1.5,
        }
    }
}

impl AnnealGaps {
    /// Every gap scaled by `factor`, for a retry that leaves the router more
    /// room.
    #[must_use]
    pub fn scaled(self, factor: f64) -> Self {
        Self {
            passive_mm: self.passive_mm * factor,
            part_mm: self.part_mm * factor,
            dense_mm: self.dense_mm * factor,
        }
    }
}

/// How a part may move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// Free to move and, if small, to turn.
    Free,
    /// Flush with edge `0..4` (left, top, right, bottom): nothing reaches
    /// past its outer side.
    Edge(usize),
    /// Sits in corner `0..4` (bit 0 right, bit 1 bottom): a mounting hole.
    Corner(usize),
    /// On whichever edge suits: a wired connector with no hint, which the
    /// default rules dock to an edge after placement.
    AnyEdge,
    /// Has its centre in quarter `0..4` of the board, numbered as corners:
    /// a part hinted to a corner region, which shares it with others.
    Quadrant(usize),
    /// Has its centre in the centre quarter of the board: a part hinted to
    /// the centre region.
    Centre,
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy)]
struct Part {
    x: f64,
    y: f64,
    /// Unturned courtyard size.
    w: f64,
    h: f64,
    rotation: Rotation,
    role: Role,
    turnable: bool,
    gap: f64,
    through_hole: bool,
    smd: bool,
    /// The least distance from the courtyard in to the part's through-hole
    /// pads, and to its SMD pads, on any side: the DFM distance is pad to
    /// pad, so a courtyard gap less these is all the rule asks.
    tht_inset: f64,
    smd_inset: f64,
    /// How far the courtyard may reach past the box of the rest on each side
    /// (left, top, right, bottom): an edge connector's overhang, so its mating
    /// face, not its courtyard, meets the board edge past the others' rim.
    out: [f64; 4],
    /// Declares a mating face, so the orientation check judges it against
    /// the edge it is nearest.
    faced: bool,
    /// The least distance from the courtyard in to the pads, on any side.
    inset: f64,
    /// Keeps the fab's escape band round its pads ([`crate::EscapeBand`]).
    escapes: bool,
    /// The band past the rim it keeps from the edge, per board side, for each
    /// rotation (indexed as [`rotation_index`]): only on the sides whose pins
    /// must be routed out, which turn with the part.
    escape_by_rotation: [[f64; 4]; 4],
}

fn rotation_index(rotation: Rotation) -> usize {
    match rotation {
        Rotation::Zero => 0,
        Rotation::Ninety => 1,
        Rotation::OneEighty => 2,
        Rotation::TwoSeventy => 3,
    }
}

impl Part {
    /// The bounds the box and the edge rules see: the courtyard less its
    /// overhang.
    fn held_bounds(&self) -> (f64, f64, f64, f64) {
        let (x0, y0, x1, y1) = self.bounds();
        let band = self.escape_by_rotation[rotation_index(self.rotation)];
        (
            x0 + self.out[0] - band[0],
            y0 + self.out[1] - band[1],
            x1 - self.out[2] + band[2],
            y1 - self.out[3] + band[3],
        )
    }

    fn extents(&self) -> (f64, f64) {
        if self.rotation.swaps_extents() {
            (self.h / 2.0, self.w / 2.0)
        } else {
            (self.w / 2.0, self.h / 2.0)
        }
    }

    fn bounds(&self) -> (f64, f64, f64, f64) {
        let (hw, hh) = self.extents();
        (self.x - hw, self.y - hh, self.x + hw, self.y + hh)
    }
}

/// The clear space `a` and `b` need between them.
fn pair_gap(a: &Part, b: &Part) -> f64 {
    let mut base = a.gap.max(b.gap);
    if a.escapes || b.escapes {
        // Pad to pad, the band; the courtyards already hold both insets.
        base = base.max(crate::escape_band().to_part_mm - a.inset - b.inset);
    }
    if (a.through_hole && b.smd) || (a.smd && b.through_hole) {
        // EXPERIMENT: the courtyard-to-courtyard stand-in for the pad-to-pad
        // DFM limit.
        static THT: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
        let tht = *THT.get_or_init(|| {
            std::env::var("SYNTH_EXP_GAP_THT")
                .ok()
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(crate::compact_gaps::THT_SMD_GAP_MM)
        });
        // The fab measures from a through-hole pad to an SMD pad: the
        // courtyards may come as close as that less how far each sits inside
        // its courtyard (the least inset on any side, so it holds however the
        // pair faces). EXPERIMENT switch: SYNTH_EXP_THT_PADS=0 keeps the
        // courtyard-to-courtyard proxy.
        if std::env::var("SYNTH_EXP_THT_PADS").is_ok_and(|v| v == "0") {
            return base.max(tht);
        }
        let mut need: f64 = 0.0;
        if a.through_hole && b.smd {
            need = need.max(tht - a.tht_inset - b.smd_inset);
        }
        if b.through_hole && a.smd {
            need = need.max(tht - b.tht_inset - a.smd_inset);
        }
        base.max(need)
    } else {
        base
    }
}

/// How far `a` and `b` intrude on the gap they need, as an area in mm²
/// (0 when they keep it).
fn intrusion(a: &Part, b: &Part) -> f64 {
    let gap = pair_gap(a, b);
    let (aw, ah) = a.extents();
    let (bw, bh) = b.extents();
    let dx = aw + bw + gap - (a.x - b.x).abs();
    let dy = ah + bh + gap - (a.y - b.y).abs();
    if dx > 0.0 && dy > 0.0 {
        // The square root keeps a sliver of overlap from looking free next to
        // a wide one, so the search still pushes the last tenth apart.
        (dx * dy).sqrt() + dx.min(dy)
    } else {
        0.0
    }
}

/// Clear distance between two courtyards (0 when they touch or overlap).
fn clear_distance(a: &Part, b: &Part) -> f64 {
    let (aw, ah) = a.extents();
    let (bw, bh) = b.extents();
    let dx = ((a.x - b.x).abs() - aw - bw).max(0.0);
    let dy = ((a.y - b.y).abs() - ah - bh).max(0.0);
    dx.hypot(dy)
}

/// How far one part stands past the role its hint gave it, in
/// millimetres: the quantity the legality slack is measured against.
fn role_excess(p: &Part, envelope: (f64, f64, f64, f64)) -> f64 {
    let beyond = |edge: usize| held_beyond(p, edge, envelope);
    match p.role {
        Role::Edge(edge) => {
            let corner = if p.faced {
                let own = beyond(edge) - p.out[edge];
                [(edge + 1) % 4, (edge + 3) % 4]
                    .iter()
                    .map(|&side| (own + 0.3 - (beyond(side) - p.out[side])).max(0.0))
                    .sum::<f64>()
            } else {
                0.0
            };
            beyond(edge) + corner
        }
        Role::Corner(corner) => {
            let horizontal = if corner & 1 == 0 { 0 } else { 2 };
            let vertical = if corner & 2 == 0 { 1 } else { 3 };
            beyond(horizontal).max(beyond(vertical))
        }
        Role::Quadrant(quarter) => {
            let (mx, my) = (
                f64::midpoint(envelope.0, envelope.2),
                f64::midpoint(envelope.1, envelope.3),
            );
            let off_x = if quarter & 1 == 0 { p.x - mx } else { mx - p.x };
            let off_y = if quarter & 2 == 0 { p.y - my } else { my - p.y };
            off_x.max(off_y).max(0.0)
        }
        Role::Centre => {
            let (mx, my) = (
                f64::midpoint(envelope.0, envelope.2),
                f64::midpoint(envelope.1, envelope.3),
            );
            let half_w = (envelope.2 - envelope.0) / 4.0;
            let half_h = (envelope.3 - envelope.1) / 4.0;
            ((p.x - mx).abs() - half_w).max((p.y - my).abs() - half_h)
        }
        Role::AnyEdge => (0..4).map(beyond).fold(f64::MAX, f64::min),
        Role::Free => 0.0,
    }
}

/// How far `p`'s held bounds reach past `envelope` on `edge` (left 0, top 1,
/// right 2, bottom 3), in millimetres; negative when inside.
fn held_beyond(p: &Part, edge: usize, envelope: (f64, f64, f64, f64)) -> f64 {
    let (x0, y0, x1, y1) = p.held_bounds();
    match edge {
        0 => x0 - envelope.0,
        1 => y0 - envelope.1,
        2 => envelope.2 - x1,
        _ => envelope.3 - y1,
    }
}

/// A small deterministic generator: the search has to give the same board
/// every time it is run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn unit(&mut self) -> f64 {
        #[allow(clippy::cast_precision_loss)]
        let v = (self.next() >> 11) as f64 / (1_u64 << 53) as f64;
        v
    }

    fn below(&mut self, n: usize) -> usize {
        #[allow(clippy::cast_possible_truncation)]
        let v = (self.next() % n as u64) as usize;
        v
    }
}

#[derive(Debug, Clone)]
struct KeepoutZone {
    /// The part whose centre anchors the zone, or `None` for an explicit
    /// board coordinate in `x`/`y` (millimetres).
    anchor: Option<usize>,
    x: f64,
    y: f64,
    radius: f64,
    barred: Vec<usize>,
}

/// A hard `near` hint: `limit` is the clear distance the part may keep from
/// its anchor, and `side` the side of the anchor it must stay on, if any.
#[derive(Debug, Clone)]
struct Near {
    part: usize,
    anchor: usize,
    limit: f64,
    side: Option<PlacementSide>,
}

#[derive(Debug, Clone, Copy)]
struct Reach {
    part: usize,
    anchor: usize,
    /// The anchor pad's offset from the anchor's centre, unturned, in nm.
    pad_nm: (i64, i64),
    layer: synth_geometry::Layer,
    limit_mm: f64,
    /// The support part's own pad on the shared net, from its centre,
    /// unturned, in nm, and the part's layer.
    own_nm: (i64, i64),
    own_layer: synth_geometry::Layer,
}

struct Problem {
    parts: Vec<Part>,
    /// Nets as part indices, each at most `HPWL_MAX_NET_MEMBERS` long.
    nets: Vec<Vec<usize>>,
    /// The nets each part is on.
    nets_of: Vec<Vec<usize>>,
    /// Each net's pins: part, pad offset from the part's centre unturned (nm)
    /// and the part's layer. Empty: the net is measured between centres.
    pins: Vec<Vec<(usize, (i64, i64), synth_geometry::Layer)>>,
    /// Hard `near` hints, held to the clear distance they started at and to
    /// the side of their anchor the author named.
    near: Vec<Near>,
    /// A support part held to its job's reach of the anchor pad it serves,
    /// measured as `W-SYNTH-PLACE-008` measures it: part centre to pad.
    reach: Vec<Reach>,
    wire_weight: f64,
    /// What makes a layout routable beyond short wire: routed rails as
    /// compact chains, clear paths between connected pins, passives at the
    /// pin they serve.
    shape: Shape,
    /// A declared outline the parts must fit, as the box they may fill, and
    /// whether they must fill it exactly (they must when a part is held to an
    /// edge or corner, which is then the outline's edge or corner).
    box_limit: Option<BoxLimit>,
}

/// A pin: part, pad offset from the part's centre unturned (nm), layer.
type Pin = (usize, (i64, i64), synth_geometry::Layer);

/// The routability terms of the cost, in square millimetres of board, at the
/// weights the LLM layouts' author gave for them (starting values).
#[derive(Debug, Clone, Default)]
struct Shape {
    /// Routed nets too large for the half-perimeter term (a rail of 8 to 26
    /// pads that is not poured): charged by their spanning tree, and by each
    /// branch past a chain.
    rails: Vec<Vec<Pin>>,
    /// A two-pin passive's pad and the one chip pin its net serves.
    seats: Vec<(Pin, Pin)>,
    /// Keepouts and the parts they shut out, which have a pad no track may
    /// reach in there.
    keepouts: Vec<KeepoutZone>,
    /// mm2 per mm of a rail's spanning tree; 0 turns the term off.
    rail_weight: f64,
    /// A multiplier on the charge for a courtyard standing between two
    /// connected pins (8 mm2 and 2 mm2 per mm crossed); 0 turns it off.
    block_weight: f64,
    /// mm2 per mm2 of a seat's distance past its free 1.5 mm; 0 turns it off.
    seat_weight: f64,
}

/// A rail branch past a chain costs this much board (mm2).
const RAIL_BRANCH_MM2: f64 = 10.0;
/// A courtyard between two connected pins costs this (mm2), and this per
/// millimetre of the straight path it covers.
const BLOCK_MM2: f64 = 8.0;
const BLOCK_PER_MM: f64 = 2.0;
/// A passive within this of the pin it serves is seated (mm).
const SEAT_FREE_MM: f64 = 1.5;

/// The length of segment `a`-`b` inside the open rectangle `r`
/// (`x0, y0, x1, y1`), by Liang-Barsky clipping.
fn length_inside(a: (f64, f64), b: (f64, f64), r: (f64, f64, f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
    for (p, q) in [
        (-dx, a.0 - r.0),
        (dx, r.2 - a.0),
        (-dy, a.1 - r.1),
        (dy, r.3 - a.1),
    ] {
        if p.abs() < 1e-12 {
            if q <= 0.0 {
                return 0.0;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                t0 = t0.max(t);
            } else {
                t1 = t1.min(t);
            }
        }
    }
    if t1 <= t0 {
        0.0
    } else {
        (t1 - t0) * dx.hypot(dy)
    }
}

/// The edges of a Manhattan minimum spanning tree over `points` (Prim), as
/// index pairs.
fn spanning_tree(points: &[(f64, f64)]) -> Vec<(usize, usize)> {
    let n = points.len();
    let mut edges = Vec::with_capacity(n.saturating_sub(1));
    if n < 2 {
        return edges;
    }
    let dist =
        |i: usize, j: usize| (points[i].0 - points[j].0).abs() + (points[i].1 - points[j].1).abs();
    let mut best: Vec<(f64, usize)> = (0..n).map(|j| (dist(0, j), 0)).collect();
    let mut inside = vec![false; n];
    inside[0] = true;
    for _ in 1..n {
        let Some(next) = (0..n)
            .filter(|&j| !inside[j])
            .min_by(|&x, &y| best[x].0.total_cmp(&best[y].0))
        else {
            break;
        };
        inside[next] = true;
        edges.push((best[next].1, next));
        for j in 0..n {
            if !inside[j] && dist(next, j) < best[j].0 {
                best[j] = (dist(next, j), next);
            }
        }
    }
    edges
}

#[derive(Debug, Clone, Copy)]
struct BoxLimit {
    w: f64,
    h: f64,
    exact: bool,
}

#[derive(Debug, Clone, Copy, Default)]
struct Score {
    area: f64,
    wire: f64,
    penalty: f64,
}

impl Problem {
    fn envelope(&self) -> (f64, f64, f64, f64) {
        self.parts.iter().fold(
            (f64::MAX, f64::MAX, f64::MIN, f64::MIN),
            |(x0, y0, x1, y1), p| {
                let (a, b, c, d) = p.held_bounds();
                (x0.min(a), y0.min(b), x1.max(c), y1.max(d))
            },
        )
    }

    /// Where a pin is, with its part turned as it is now.
    fn pin_at(&self, (i, (dx, dy), layer): Pin) -> (f64, f64) {
        let p = &self.parts[i];
        let (ox, oy) = p.rotation.rotate_offset_on(layer, dx, dy);
        (p.x + nm_to_mm(ox), p.y + nm_to_mm(oy))
    }

    /// The routability terms, in square millimetres: see [`Shape`].
    fn shape_cost(&self) -> f64 {
        let shape = &self.shape;
        let mut cost = 0.0;
        if shape.rail_weight > 0.0 {
            for rail in &shape.rails {
                let points: Vec<(f64, f64)> = rail.iter().map(|&pin| self.pin_at(pin)).collect();
                let mut degree = vec![0_u32; points.len()];
                let mut length = 0.0;
                for (a, b) in spanning_tree(&points) {
                    length += (points[a].0 - points[b].0).abs() + (points[a].1 - points[b].1).abs();
                    degree[a] += 1;
                    degree[b] += 1;
                }
                let branches: u32 = degree.iter().map(|d| d.saturating_sub(2)).sum();
                cost += shape.rail_weight * length
                    + shape.rail_weight / 2.0 * RAIL_BRANCH_MM2 * f64::from(branches);
            }
        }
        if shape.seat_weight > 0.0 {
            for &(passive, pin) in &shape.seats {
                let (a, b) = (self.pin_at(passive), self.pin_at(pin));
                let past = ((a.0 - b.0).hypot(a.1 - b.1) - SEAT_FREE_MM).max(0.0);
                cost += shape.seat_weight * past * past;
            }
        }
        if shape.block_weight > 0.0 {
            let bounds: Vec<(f64, f64, f64, f64)> = self.parts.iter().map(Part::bounds).collect();
            for pins in &self.pins {
                if pins.len() < 2 {
                    continue;
                }
                let points: Vec<(f64, f64)> = pins.iter().map(|&pin| self.pin_at(pin)).collect();
                for (a, b) in spanning_tree(&points) {
                    let (pa, pb) = (points[a], points[b]);
                    let (x0, x1) = (pa.0.min(pb.0), pa.0.max(pb.0));
                    let (y0, y1) = (pa.1.min(pb.1), pa.1.max(pb.1));
                    for (k, r) in bounds.iter().enumerate() {
                        if k == pins[a].0 || k == pins[b].0 {
                            continue;
                        }
                        if r.2 <= x0 || r.0 >= x1 || r.3 <= y0 || r.1 >= y1 {
                            continue;
                        }
                        let inside = length_inside(pa, pb, *r);
                        if inside > 1e-6 {
                            cost += shape.block_weight * (BLOCK_MM2 + BLOCK_PER_MM * inside);
                        }
                    }
                }
            }
        }
        cost
    }

    /// Net `n`'s half perimeter, between its pads as each part is turned:
    /// a part facing its pins away from their partners pays the detour, so
    /// the search turns it (Astra's layouts point every signal pin at its
    /// partner; between centres a turn cost nothing).
    fn net_length(&self, n: usize) -> f64 {
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        match self.pins.get(n).filter(|pins| !pins.is_empty()) {
            Some(pins) => {
                for &(i, (dx, dy), layer) in pins {
                    let p = &self.parts[i];
                    let (ox, oy) = p.rotation.rotate_offset_on(layer, dx, dy);
                    let (x, y) = (p.x + nm_to_mm(ox), p.y + nm_to_mm(oy));
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x);
                    y1 = y1.max(y);
                }
            }
            None => {
                for &i in &self.nets[n] {
                    let p = &self.parts[i];
                    x0 = x0.min(p.x);
                    y0 = y0.min(p.y);
                    x1 = x1.max(p.x);
                    y1 = y1.max(p.y);
                }
            }
        }
        (x1 - x0) + (y1 - y0)
    }

    /// The penalties that depend on the whole layout: an edge part that
    /// something reaches past, and a corner part off its corner.
    fn layout_penalty(&self, envelope: (f64, f64, f64, f64)) -> f64 {
        let beyond = |p: &Part, edge: usize| held_beyond(p, edge, envelope);
        let held: f64 = self
            .parts
            .iter()
            .map(|p| match p.role {
                Role::Edge(edge) => {
                    // A faced connector must read as on its own edge, not a
                    // neighbouring one: the orientation check takes the edge
                    // its courtyard is nearest, and in a corner the two tie.
                    let corner = if p.faced {
                        let own = beyond(p, edge) - p.out[edge];
                        [(edge + 1) % 4, (edge + 3) % 4]
                            .iter()
                            .map(|&side| (own + 0.3 - (beyond(p, side) - p.out[side])).max(0.0))
                            .sum::<f64>()
                    } else {
                        0.0
                    };
                    (beyond(p, edge) + corner) * 4.0
                }
                Role::Corner(corner) => {
                    let horizontal = if corner & 1 == 0 { 0 } else { 2 };
                    let vertical = if corner & 2 == 0 { 1 } else { 3 };
                    (beyond(p, horizontal) + beyond(p, vertical)) * 4.0
                }
                Role::Quadrant(quarter) => {
                    let (mx, my) = (
                        f64::midpoint(envelope.0, envelope.2),
                        f64::midpoint(envelope.1, envelope.3),
                    );
                    let off_x = if quarter & 1 == 0 { p.x - mx } else { mx - p.x };
                    let off_y = if quarter & 2 == 0 { p.y - my } else { my - p.y };
                    (off_x.max(0.0) + off_y.max(0.0)) * 4.0
                }
                Role::Centre => {
                    let (mx, my) = (
                        f64::midpoint(envelope.0, envelope.2),
                        f64::midpoint(envelope.1, envelope.3),
                    );
                    let half_w = (envelope.2 - envelope.0) / 4.0;
                    let half_h = (envelope.3 - envelope.1) / 4.0;
                    (((p.x - mx).abs() - half_w).max(0.0) + ((p.y - my).abs() - half_h).max(0.0))
                        * 4.0
                }
                Role::AnyEdge => {
                    (0..4)
                        .map(|edge| beyond(p, edge).max(0.0))
                        .fold(f64::MAX, f64::min)
                        * 4.0
                }
                Role::Free => 0.0,
            })
            .sum();
        held + self
            .box_limit
            .map_or(0.0, |limit| box_excess(limit, envelope) * 4.0)
    }

    /// How far a hard `near` hint is broken, in millimetres: the clear
    /// distance past its limit plus how far the part sits off the side of
    /// its anchor the author asked for.
    fn near_excess(&self, near: &Near) -> f64 {
        let part = &self.parts[near.part];
        let anchor = &self.parts[near.anchor];
        let distance = (clear_distance(part, anchor) - near.limit).max(0.0);
        let side = match &near.side {
            None => 0.0,
            Some(side) => {
                // The same half-millimetre margin the report allows between
                // two part centres.
                let (dx, dy) = (part.x - anchor.x, part.y - anchor.y);
                let gap = match side {
                    PlacementSide::Above => -dy,
                    PlacementSide::Below => dy,
                    PlacementSide::Left => -dx,
                    PlacementSide::Right => dx,
                };
                (0.5 - gap).max(0.0)
            }
        };
        distance + side
    }

    fn near_penalty(&self, part: usize) -> f64 {
        let near: f64 = self
            .near
            .iter()
            .filter(|near| near.part == part || near.anchor == part)
            .map(|near| self.near_excess(near) * 4.0)
            .sum();
        near + self
            .reach
            .iter()
            .filter(|r| r.part == part || r.anchor == part)
            .map(|r| self.reach_excess(r) * 4.0)
            .sum::<f64>()
            + self.keepout_penalty(Some(part))
    }

    /// How far the hard `near` parts and the support parts are past their
    /// limits, weighted as a penalty.
    fn reach_penalty(&self) -> f64 {
        let near: f64 = self
            .near
            .iter()
            .map(|near| self.near_excess(near) * 4.0)
            .sum();
        near + self
            .reach
            .iter()
            .map(|r| self.reach_excess(r) * 4.0)
            .sum::<f64>()
            + self.keepout_penalty(None)
    }

    /// The hard `near` hints past their limits, and the parts inside a
    /// keepout that shuts them out: an author's contracts.
    fn near_hard_penalty(&self) -> f64 {
        self.near
            .iter()
            .map(|near| self.near_excess(near) * 4.0)
            .sum::<f64>()
            + self.keepout_penalty(None)
    }

    /// How deep the parts a keepout shuts out reach into it, in millimetres,
    /// weighted as a penalty; with `part`, only what that part is in (and
    /// every part it bars, when the part anchors the zone and moving it
    /// moves the zone).
    fn keepout_penalty(&self, part: Option<usize>) -> f64 {
        self.shape
            .keepouts
            .iter()
            .map(|zone| {
                let (cx, cy) = match zone.anchor {
                    Some(anchor) => (self.parts[anchor].x, self.parts[anchor].y),
                    None => (zone.x, zone.y),
                };
                zone.barred
                    .iter()
                    .filter(|&&i| part.is_none_or(|p| p == i || zone.anchor == Some(p)))
                    .map(|&i| {
                        let (x0, y0, x1, y1) = self.parts[i].bounds();
                        let dx = cx - cx.clamp(x0, x1);
                        let dy = cy - cy.clamp(y0, y1);
                        (zone.radius - dx.hypot(dy)).max(0.0) * 4.0
                    })
                    .sum::<f64>()
            })
            .sum()
    }

    /// How far the support parts are past their reach, in millimetres. A
    /// preference, not a rule: Synth warns about a far support part
    /// (`W-SYNTH-PLACE-008`), so it must never make a board unplaceable.
    fn support_excess(&self) -> f64 {
        self.reach.iter().map(|r| self.reach_excess(r)).sum()
    }

    /// How far each support part's own pad is from the pin it serves, in
    /// millimetres, summed. The rail and ground nets of a decoupling cap are
    /// too big for the wire term, so without this nothing pulls a cap to its
    /// pin short of its limit; Astra keeps them 2.3 to 3.1 mm pad to pad,
    /// the cap's rail pad toward the pin.
    fn support_pull(&self) -> f64 {
        self.reach
            .iter()
            .map(|reach| {
                let anchor = &self.parts[reach.anchor];
                let part = &self.parts[reach.part];
                let (ax, ay) =
                    anchor
                        .rotation
                        .rotate_offset_on(reach.layer, reach.pad_nm.0, reach.pad_nm.1);
                let (ox, oy) =
                    part.rotation
                        .rotate_offset_on(reach.own_layer, reach.own_nm.0, reach.own_nm.1);
                (part.x + nm_to_mm(ox) - anchor.x - nm_to_mm(ax))
                    .hypot(part.y + nm_to_mm(oy) - anchor.y - nm_to_mm(ay))
            })
            .sum()
    }

    fn reach_excess(&self, reach: &Reach) -> f64 {
        let anchor = &self.parts[reach.anchor];
        let part = &self.parts[reach.part];
        let (dx, dy) =
            anchor
                .rotation
                .rotate_offset_on(reach.layer, reach.pad_nm.0, reach.pad_nm.1);
        let pad = (anchor.x + nm_to_mm(dx), anchor.y + nm_to_mm(dy));
        ((part.x - pad.0).hypot(part.y - pad.1) - reach.limit_mm).max(0.0)
    }

    fn score(&self) -> Score {
        let envelope = self.envelope();
        let (w, h) = (envelope.2 - envelope.0, envelope.3 - envelope.1);
        let mut penalty = self.layout_penalty(envelope);
        for i in 0..self.parts.len() {
            for j in (i + 1)..self.parts.len() {
                penalty += intrusion(&self.parts[i], &self.parts[j]);
            }
        }
        penalty += self.reach_penalty();
        Score {
            area: area_cost(w, h),
            wire: self.wire_weight
                * (0..self.nets.len())
                    .map(|n| self.net_length(n))
                    .sum::<f64>(),
            penalty,
        }
    }

    /// The part of the score that changes when only `moved` move: their
    /// intrusions, their nets and their `near` limits.
    fn local(&self, moved: &[usize]) -> (f64, f64) {
        let mut penalty = 0.0;
        for (k, &i) in moved.iter().enumerate() {
            for j in 0..self.parts.len() {
                if j == i || moved[..k].contains(&j) {
                    continue;
                }
                penalty += intrusion(&self.parts[i], &self.parts[j]);
            }
            penalty += self.near_penalty(i);
        }
        let mut nets: Vec<usize> = moved
            .iter()
            .flat_map(|&i| self.nets_of[i].iter().copied())
            .collect();
        nets.sort_unstable();
        nets.dedup();
        let wire = self.wire_weight * nets.iter().map(|&n| self.net_length(n)).sum::<f64>();
        (penalty, wire)
    }
}

/// The area cost of a `w` × `h` box. Only area: a board whose connectors fill
/// one long edge is smallest as a strip, and the wire length already keeps a
/// board with no such row from stretching.
/// The box's area, with a mild charge for a long thin box: at the same area
/// a strip routes worse (longer nets across it, one channel along it).
/// Square to 1.6:1 is free; past that each step of aspect costs a share of
/// the area, so a strip wins only when it is clearly smaller.
fn area_cost(w: f64, h: f64) -> f64 {
    static WEIGHT: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    let weight = *WEIGHT.get_or_init(|| {
        std::env::var("SYNTH_EXP_ASPECT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0.25)
    });
    let aspect = w.max(h) / w.min(h).max(1e-6);
    w * h * (1.0 + weight * (aspect / 1.6 - 1.0).max(0.0))
}

/// How far `envelope` misses `limit`: past it on either axis, or, when the
/// box must be filled exactly, short of it too.
fn box_excess(limit: BoxLimit, envelope: (f64, f64, f64, f64)) -> f64 {
    let (w, h) = (envelope.2 - envelope.0, envelope.3 - envelope.1);
    if limit.exact {
        (w - limit.w).abs() + (h - limit.h).abs()
    } else {
        (w - limit.w).max(0.0) + (h - limit.h).max(0.0)
    }
}

/// The role a hard hint gives a part that is not an edge connector: a corner
/// region puts it in that corner, an edge or edge region keeps it flush.
fn hinted_role(hint: &synth_ir::PlacementConstraint) -> Option<Role> {
    use synth_ir::{PlacementEdge, PlacementRegion};
    if let Some(edge) = &hint.edge {
        return Some(Role::Edge(match edge {
            PlacementEdge::Left => 0,
            PlacementEdge::Top => 1,
            PlacementEdge::Right => 2,
            PlacementEdge::Bottom => 3,
        }));
    }
    Some(match hint.region.as_ref()? {
        PlacementRegion::TopLeft => Role::Quadrant(0),
        PlacementRegion::TopRight => Role::Quadrant(1),
        PlacementRegion::BottomLeft => Role::Quadrant(2),
        PlacementRegion::BottomRight => Role::Quadrant(3),
        PlacementRegion::LeftEdge => Role::Edge(0),
        PlacementRegion::TopEdge => Role::Edge(1),
        PlacementRegion::RightEdge => Role::Edge(2),
        PlacementRegion::BottomEdge => Role::Edge(3),
        PlacementRegion::Centre => Role::Centre,
    })
}

fn build(board: &Board, start: &Placement, gaps: AnnealGaps) -> Option<Problem> {
    let sizes = courtyard_sizes(board, start);
    let kinds = pad_kinds(board, start);
    let index: std::collections::HashMap<synth_ir::ComponentId, usize> = start
        .components
        .iter()
        .enumerate()
        .map(|(i, p)| (p.id, i))
        .collect();
    let refdes_index: std::collections::HashMap<&str, usize> = start
        .components
        .iter()
        .enumerate()
        .filter_map(|(i, p)| board.component(p.id).map(|c| (c.refdes.as_str(), i)))
        .collect();
    let docked = crate::wired_free_connectors(board);
    let rim_mm = crate::tight_edge_margin_mm(board).max(crate::passive_edge_margin_mm(board));
    if std::env::var("SYNTH_EXP_SIZES").is_ok() {
        for (placed, (w, h)) in start.components.iter().zip(courtyard_sizes(board, start)) {
            if let Some(c) = board.component(placed.id) {
                eprintln!("size {} {w:.2} {h:.2}", c.refdes);
            }
        }
    }
    let mut parts = Vec::with_capacity(start.components.len());
    for ((placed, &(w, h)), kind) in start.components.iter().zip(&sizes).zip(&kinds) {
        let component = board.component(placed.id)?;
        let passive = matches!(component.kind.as_str(), "capacitor" | "resistor" | "diode");
        let hint = component.placement_hint.as_ref();
        let hard = hint.is_some_and(|h| h.priority == PlacementPriority::Hard);
        let hinted = hint.filter(|_| hard).and_then(hinted_role);
        let plane_side =
            crate::floorplan::mating_plane(component, placed).map(|plane| match plane.side {
                crate::floorplan::BoardEdge::Left => 0,
                crate::floorplan::BoardEdge::Top => 1,
                crate::floorplan::BoardEdge::Right => 2,
                crate::floorplan::BoardEdge::Bottom => 3,
            });
        let role = if let Some(edge) = flush_edge_index(board, placed.id) {
            Role::Edge(edge)
        } else if component.kind.as_str() == "mounting_hole" {
            // A hole goes right into its corner: the hinted one, or else the
            // one it started nearest, fixed below once the box round the
            // start is known.
            match hinted {
                Some(Role::Quadrant(corner)) => Role::Corner(corner),
                _ => Role::Corner(usize::MAX),
            }
        } else if let Some(role) = hinted {
            role
        } else if docked.contains(&placed.id) {
            plane_side.map_or(Role::AnyEdge, Role::Edge)
        } else {
            Role::Free
        };
        let gap = if is_dense_part(board, placed.id) {
            gaps.dense_mm
        } else if passive {
            gaps.passive_mm
        } else {
            gaps.part_mm
        };
        // An edge connector's courtyard reaches past the others' box by its
        // mating face's distance inside the courtyard plus the rim the others
        // keep, so the outline fit docks the face on the edge.
        let mut out = [0.0; 4];
        if let Role::Edge(side) = role
            && (crate::is_edge_flush_connector(component) || docked.contains(&placed.id))
        {
            let real = crate::sidecar_courtyard_rect(board, component, placed);
            let copper = crate::exported_pad_bounds(component, placed).unwrap_or(real);
            let face = crate::mating_reach(component, placed, real, copper);
            let inside = nm_to_mm(match side {
                0 => face.min.x_nm - real.min.x_nm,
                1 => face.min.y_nm - real.min.y_nm,
                2 => real.max.x_nm - face.max.x_nm,
                _ => real.max.y_nm - face.max.y_nm,
            });
            out[side] = (inside + rim_mm).max(0.0);
        }
        let real = crate::sidecar_courtyard_rect(board, component, placed);
        let inset = crate::exported_pad_bounds(component, placed).map_or(0.0, |copper| {
            nm_to_mm(
                (copper.min.x_nm - real.min.x_nm)
                    .min(copper.min.y_nm - real.min.y_nm)
                    .min(real.max.x_nm - copper.max.x_nm)
                    .min(real.max.y_nm - copper.max.y_nm),
            )
            .max(0.0)
        });
        let inset_to = |keep: &dyn Fn(&synth_layout::kicad_footprint_loader::Pad) -> bool| {
            crate::exported_pad_bounds_where(component, placed, keep).map_or(0.0, |copper| {
                nm_to_mm(
                    (copper.min.x_nm - real.min.x_nm)
                        .min(copper.min.y_nm - real.min.y_nm)
                        .min(real.max.x_nm - copper.max.x_nm)
                        .min(real.max.y_nm - copper.max.y_nm),
                )
                .max(0.0)
            })
        };
        let tht_inset = inset_to(&|pad| !pad.is_npth && crate::pad_is_through_hole(pad));
        let smd_inset = inset_to(&|pad| !pad.is_npth && !crate::pad_is_through_hole(pad));
        let escapes = matches!(role, Role::Free | Role::Quadrant(_))
            && crate::keeps_escape_band(board, component);
        let mut escape_by_rotation = [[0.0; 4]; 4];
        if escapes {
            // Held back from the edge past the rim, to the band, on each side
            // whose pins are routed out; the sides turn with the part.
            let extra = (crate::escape_band().to_edge_mm - inset - rim_mm).max(0.0);
            let sides = crate::routed_sides(board, component);
            for (r, rotation) in [
                Rotation::Zero,
                Rotation::Ninety,
                Rotation::OneEighty,
                Rotation::TwoSeventy,
            ]
            .into_iter()
            .enumerate()
            {
                for (local, routed) in sides.into_iter().enumerate() {
                    if routed {
                        escape_by_rotation[r][crate::board_side(rotation, placed.layer, local)] =
                            extra;
                    }
                }
            }
        }
        parts.push(Part {
            out,
            faced: component
                .part
                .as_ref()
                .and_then(|part| part.footprint_dimensions.as_ref())
                .is_some_and(|dimensions| dimensions.mating_face.is_some()),
            inset,
            escapes,
            escape_by_rotation,
            x: nm_to_mm(placed.center.x_nm),
            y: nm_to_mm(placed.center.y_nm),
            w: w.max(0.1),
            h: h.max(0.1),
            rotation: placed.rotation,
            role,
            // A passive, or a connector no hint orients (a pin header lying
            // across instead of along is an ordinary layout choice).
            // Every free part: an IC turned to face its partners is the
            // biggest wire saving there is. EXPERIMENT switch to compare.
            turnable: role == Role::Free
                && !hard
                && if std::env::var("SYNTH_EXP_TURN_ALL").is_ok_and(|v| v == "0") {
                    {
                        passive
                            || (matches!(component.kind.as_str(), "connector" | "jack")
                                && hint.is_none())
                    }
                } else {
                    true
                },
            gap,
            through_hole: kind.through_hole,
            smd: kind.smd,
            tht_inset,
            smd_inset,
        });
    }
    let pad_offsets = crate::build_pad_offset_lookup(board);
    let pin_aware = !std::env::var("SYNTH_EXP_PIN_WIRE").is_ok_and(|v| v == "0");
    let (nets, pins): (
        Vec<Vec<usize>>,
        Vec<Vec<(usize, (i64, i64), synth_geometry::Layer)>>,
    ) = board
        .nets
        .iter()
        .map(|net| {
            let mut members: Vec<usize> = net
                .endpoints
                .iter()
                .filter_map(|e| index.get(&e.component).copied())
                .collect();
            members.sort_unstable();
            members.dedup();
            let pins = if pin_aware {
                net.endpoints
                    .iter()
                    .filter_map(|e| {
                        let i = *index.get(&e.component)?;
                        let pad = pad_offsets
                            .lookup(e.component, e.pin.0 as usize)
                            .unwrap_or((0, 0));
                        Some((i, pad, start.components[i].layer))
                    })
                    .collect()
            } else {
                Vec::new()
            };
            (members, pins)
        })
        .filter(|(m, _)| m.len() >= 2 && m.len() <= HPWL_MAX_NET_MEMBERS)
        .unzip();
    // The routability terms. Ground is poured and costs nothing; every other
    // net past the half-perimeter term's size is a rail somebody has to
    // route. A net of one chip pin and one or two two-pin parts seats those
    // parts at that pin.
    let weight = |name: &str, default: f64| {
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(default)
    };
    let domains = synth_ir::infer_power_domains(board);
    let pin_count = |id| {
        board
            .component(id)
            .and_then(|c| c.part.as_ref())
            .map_or(0, |part| part.pins.len())
    };
    let mut shape = Shape {
        rails: Vec::new(),
        seats: Vec::new(),
        keepouts: board
            .keepouts
            .iter()
            .filter_map(|keepout| {
                let radius = keepout.radius?.to_mm();
                if radius <= 0.0 {
                    return None;
                }
                let anchor =
                    crate::keepout_anchor(board, keepout).and_then(|id| index.get(&id).copied());
                let (x, y) = if let Some((ax, ay)) = keepout.at {
                    (ax.to_mm(), ay.to_mm())
                } else {
                    let anchor = anchor?;
                    (
                        nm_to_mm(start.components[anchor].center.x_nm),
                        nm_to_mm(start.components[anchor].center.y_nm),
                    )
                };
                let anchor_id = anchor.map(|i| start.components[i].id);
                let barred: Vec<usize> = start
                    .components
                    .iter()
                    .enumerate()
                    .filter(|(_, placed)| {
                        Some(placed.id) != anchor_id
                            && crate::keepout_bars(board, keepout, placed.id)
                    })
                    .map(|(i, _)| i)
                    .collect();
                Some(KeepoutZone {
                    anchor: keepout.at.is_none().then_some(anchor).flatten(),
                    x,
                    y,
                    radius,
                    barred,
                })
            })
            .collect(),
        rail_weight: weight("SYNTH_EXP_RAIL", 0.0),
        block_weight: weight("SYNTH_EXP_BLOCK", 0.0),
        seat_weight: weight("SYNTH_EXP_SEAT", 0.0),
    };
    for net in &board.nets {
        let domain = domains.get(net.id);
        if domain.is_some_and(synth_ir::PowerDomainKind::is_ground) {
            continue;
        }
        let ends: Vec<(ComponentId, Pin)> = net
            .endpoints
            .iter()
            .filter_map(|e| {
                let i = *index.get(&e.component)?;
                let pad = pad_offsets
                    .lookup(e.component, e.pin.0 as usize)
                    .unwrap_or((0, 0));
                Some((e.component, (i, pad, start.components[i].layer)))
            })
            .collect();
        let mut members: Vec<usize> = ends.iter().map(|(_, pin)| pin.0).collect();
        members.sort_unstable();
        members.dedup();
        if members.len() > HPWL_MAX_NET_MEMBERS {
            shape.rails.push(ends.iter().map(|(_, pin)| *pin).collect());
            continue;
        }
        if domain.is_some() || !(2..=3).contains(&ends.len()) {
            continue;
        }
        let chips: Vec<Pin> = ends
            .iter()
            .filter(|(id, _)| {
                pin_count(*id) >= 3
                    && board
                        .component(*id)
                        .is_some_and(|c| !matches!(c.kind.as_str(), "connector" | "jack"))
            })
            .map(|(_, pin)| *pin)
            .collect();
        let passives: Vec<Pin> = ends
            .iter()
            .filter(|(id, _)| pin_count(*id) == 2)
            .map(|(_, pin)| *pin)
            .collect();
        if chips.len() == 1 && passives.len() + 1 == ends.len() {
            shape
                .seats
                .extend(passives.into_iter().map(|p| (p, chips[0])));
        }
    }
    let mut nets_of = vec![Vec::new(); parts.len()];
    for (n, net) in nets.iter().enumerate() {
        for &i in net {
            nets_of[i].push(n);
        }
    }
    let mut near = Vec::new();
    for (i, placed) in start.components.iter().enumerate() {
        let Some(component) = board.component(placed.id) else {
            continue;
        };
        let Some(hint) = component.placement_hint.as_ref() else {
            continue;
        };
        if hint.priority != PlacementPriority::Hard {
            continue;
        }
        let Some(target) = hint.near.as_deref() else {
            continue;
        };
        let anchor_refdes = target.split('.').next().unwrap_or(target);
        if let Some(&anchor) = refdes_index.get(anchor_refdes)
            && anchor != i
        {
            let slack = std::env::var("SYNTH_EXP_NEAR_SLACK")
                .ok()
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(0.0);
            // Never past the halo the hint is judged by, less the part's own
            // half: a start that left the part far does not make far its limit.
            let limit = (clear_distance(&parts[i], &parts[anchor]).max(0.5) + slack)
                .min(crate::HARD_NEAR_HALO_MM - 1.0);
            near.push(Near {
                part: i,
                anchor,
                limit,
                side: hint.side.clone(),
            });
        }
    }
    let index_of: HashMap<ComponentId, usize> = start
        .components
        .iter()
        .enumerate()
        .map(|(i, placed)| (placed.id, i))
        .collect();
    let reach = crate::support_parts::support_seats(board)
        .iter()
        .filter_map(|seat| {
            let (&part, &anchor) = (index_of.get(&seat.part)?, index_of.get(&seat.anchor)?);
            let reach = Reach {
                part,
                anchor,
                pad_nm: seat.anchor_pad,
                layer: start.components[anchor].layer,
                limit_mm: seat.limit_mm,
                own_nm: seat.own_pad,
                own_layer: start.components[part].layer,
            };
            Some(reach)
        })
        .collect();
    let mut problem = Problem {
        parts,
        nets,
        nets_of,
        pins,
        near,
        reach,
        wire_weight: crate::wire_weight(),
        shape,
        box_limit: None,
    };
    let envelope = problem.envelope();
    for p in &mut problem.parts {
        if p.role != Role::Corner(usize::MAX) {
            continue;
        }
        let right = (envelope.2 - p.x) < (p.x - envelope.0);
        let bottom = (envelope.3 - p.y) < (p.y - envelope.1);
        p.role = Role::Corner(usize::from(right) | (usize::from(bottom) << 1));
    }
    Some(problem)
}

/// Scale the layout about its middle to a box of `target_area` and
/// width-to-height `aspect`, so a run starts near the size and shape it is
/// after rather than from the packer's spread. Overlaps this makes are what
/// the search then clears; [`spread_rows`] clears the ones along an edge.
fn pull_in(problem: &mut Problem, target_area: f64, aspect: f64) {
    let envelope = problem.envelope();
    let (w, h) = (envelope.2 - envelope.0, envelope.3 - envelope.1);
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let (fx, fy) = (
        (target_area * aspect).sqrt() / w,
        (target_area / aspect).sqrt() / h,
    );
    let (mx, my) = (
        f64::midpoint(envelope.0, envelope.2),
        f64::midpoint(envelope.1, envelope.3),
    );
    for p in &mut problem.parts {
        p.x = mx + (p.x - mx) * fx;
        p.y = my + (p.y - my) * fy;
    }
}

/// Lay each edge's row out again in its order along the edge, each part
/// clear of the one before by the gap they need. The squeeze in [`pull_in`]
/// moves a row's parts together with everything else, and parts that may
/// only slide along their edge cannot then pass through one another to
/// separate.
fn spread_rows(problem: &mut Problem) {
    for edge in 0..4 {
        let along_x = edge % 2 == 1;
        let mut row: Vec<usize> = (0..problem.parts.len())
            .filter(|&i| match problem.parts[i].role {
                Role::Edge(e) => e == edge,
                Role::Corner(c) => match edge {
                    0 => c & 1 == 0,
                    1 => c & 2 == 0,
                    2 => c & 1 == 1,
                    _ => c & 2 == 2,
                },
                Role::Free | Role::Quadrant(_) | Role::Centre | Role::AnyEdge => false,
            })
            .collect();
        let key = |p: &Part| if along_x { p.x } else { p.y };
        row.sort_by(|&a, &b| key(&problem.parts[a]).total_cmp(&key(&problem.parts[b])));
        // Push apart around the row's middle, so it grows both ways evenly.
        let mid = row.len() / 2;
        for k in (mid + 1)..row.len() {
            let (prev, cur) = (problem.parts[row[k - 1]], problem.parts[row[k]]);
            let need =
                half_along(&prev, along_x) + half_along(&cur, along_x) + pair_gap(&prev, &cur);
            let have = key(&cur) - key(&prev);
            if have < need {
                shift_along(&mut problem.parts[row[k]], along_x, need - have);
            }
        }
        for k in (0..mid).rev() {
            let (next, cur) = (problem.parts[row[k + 1]], problem.parts[row[k]]);
            let need =
                half_along(&next, along_x) + half_along(&cur, along_x) + pair_gap(&next, &cur);
            let have = key(&next) - key(&cur);
            if have < need {
                shift_along(&mut problem.parts[row[k]], along_x, -(need - have));
            }
        }
    }
}

fn half_along(p: &Part, along_x: bool) -> f64 {
    let (hw, hh) = p.extents();
    if along_x { hw } else { hh }
}

fn shift_along(p: &mut Part, along_x: bool, by: f64) {
    if along_x {
        p.x += by;
    } else {
        p.y += by;
    }
}

/// `rotation` turned by one, two or three quarter turns (`steps` 0, 1, 2):
/// the anneal tries every orientation, a half turn included, since the pins
/// a part faces its partners with decide its wire. No rule ties a part to a
/// half turn: the polarity check reads the silk, which turns with the part.
fn any_turn(rotation: Rotation, steps: usize) -> Rotation {
    let order = [
        Rotation::Zero,
        Rotation::Ninety,
        Rotation::OneEighty,
        Rotation::TwoSeventy,
    ];
    let at = order.iter().position(|r| *r == rotation).unwrap_or(0);
    order[(at + 1 + steps % 3) % 4]
}

/// Turn each free part to the orientation that shortens its nets most, where
/// the turn breaks nothing and grows nothing: a deterministic finish after
/// the search, which seldom tries every turn of every part.
fn polish_rotations(problem: &mut Problem) {
    let saved = problem.parts.clone();
    let envelope = problem.envelope();
    let edge = problem.layout_penalty(envelope);
    for i in 0..problem.parts.len() {
        if !problem.parts[i].turnable {
            continue;
        }
        let original = problem.parts[i].rotation;
        let (penalty, wire) = problem.local(&[i]);
        let mut best = (original, wire);
        for rotation in [
            Rotation::Zero,
            Rotation::Ninety,
            Rotation::OneEighty,
            Rotation::TwoSeventy,
        ] {
            if rotation == original {
                continue;
            }
            problem.parts[i].rotation = rotation;
            let (p, w) = problem.local(&[i]);
            let e = problem.envelope();
            let inside = e.0 >= envelope.0 - 1e-9
                && e.1 >= envelope.1 - 1e-9
                && e.2 <= envelope.2 + 1e-9
                && e.3 <= envelope.3 + 1e-9;
            if p <= penalty + 1e-9
                && inside
                && problem.layout_penalty(e) <= edge + 1e-9
                && w < best.1 - 1e-6
            {
                best = (rotation, w);
            }
        }
        problem.parts[i].rotation = best.0;
    }
    if !legal(problem) {
        problem.parts = saved;
    }
}

/// One annealing run from `problem`'s current layout.
#[allow(clippy::too_many_lines)]
fn run(problem: &mut Problem, rng: &mut Rng, moves: usize) {
    let n = problem.parts.len();
    let movable: Vec<usize> = (0..n).collect();
    let envelope = problem.envelope();
    let span = (envelope.2 - envelope.0)
        .max(envelope.3 - envelope.1)
        .max(5.0);
    let score = problem.score();
    // Start hot enough that about half the worsening moves pass.
    let t0 = (score.area * 0.02).max(1.0);
    // The box and the edge penalties of the accepted layout, kept so each
    // move computes them once, for the layout it tries.
    let total_area: f64 = problem.parts.iter().map(|p| p.w * p.h).sum();
    let mut envelope_now = problem.envelope();
    let mut layout_now = problem.layout_penalty(envelope_now);
    let t_end = t0 * 1e-4;
    for step in 0..moves {
        #[allow(clippy::cast_precision_loss)]
        let progress = step as f64 / moves as f64;
        let temperature = t0 * (t_end / t0).powf(progress);
        // The rules start soft, so the layout can pass through a crowded
        // state, and end hard enough that no saving pays for breaking one.
        let weight = 20.0 * (1000.0_f64).powf(progress);
        let reach = (span * 0.25 * (1.0 - progress)).max(0.05);

        let choice = rng.unit();
        // A jump takes a part by its area: the large ones are those that get
        // boxed in.
        let i = if (0.22..0.27).contains(&choice) {
            let pick = rng.unit() * total_area;
            let mut acc = 0.0;
            movable
                .iter()
                .copied()
                .find(|&k| {
                    acc += problem.parts[k].w * problem.parts[k].h;
                    acc >= pick
                })
                .unwrap_or(movable[movable.len() - 1])
        } else {
            movable[rng.below(movable.len())]
        };
        let mut moved = vec![i];
        let saved_i = problem.parts[i];
        let mut saved_j = None;
        if choice < 0.12 && n > 1 {
            // Swap two free parts, or two parts on the same edge.
            let j = movable[rng.below(movable.len())];
            let same_edge =
                matches!(saved_i.role, Role::Edge(_)) && problem.parts[j].role == saved_i.role;
            if j == i
                || !(same_edge
                    || (problem.parts[j].role == Role::Free && saved_i.role == Role::Free))
            {
                continue;
            }
            saved_j = Some((j, problem.parts[j]));
            moved.push(j);
        }

        let before_envelope = envelope_now;
        let before_layout = layout_now;
        let (before_penalty, before_wire) = problem.local(&moved);
        let before_area = area_cost(
            before_envelope.2 - before_envelope.0,
            before_envelope.3 - before_envelope.1,
        );

        if let Some((j, pj)) = saved_j {
            let (xi, yi) = (problem.parts[i].x, problem.parts[i].y);
            problem.parts[i].x = pj.x;
            problem.parts[i].y = pj.y;
            problem.parts[j].x = xi;
            problem.parts[j].y = yi;
        } else if choice < 0.22 && saved_i.turnable {
            problem.parts[i].rotation = any_turn(saved_i.rotation, rng.below(3));
        } else if choice < 0.27 && saved_i.role == Role::Free {
            // A jump anywhere in the box: a large part boxed in by others
            // cannot reach open space by small steps once the run has cooled.
            let (x0, y0, x1, y1) = envelope_now;
            let (hw, hh) = saved_i.extents();
            let p = &mut problem.parts[i];
            p.x = x0 + hw + rng.unit() * (x1 - x0 - 2.0 * hw).max(0.0);
            p.y = y0 + hh + rng.unit() * (y1 - y0 - 2.0 * hh).max(0.0);
        } else {
            let p = &mut problem.parts[i];
            let dx = (rng.unit() * 2.0 - 1.0) * reach;
            let dy = (rng.unit() * 2.0 - 1.0) * reach;
            match p.role {
                // An edge connector slides along its edge, and toward or away
                // from it only a little, so its row keeps its order.
                Role::Edge(edge) if edge % 2 == 0 => {
                    p.x += dx * 0.25;
                    p.y += dy;
                }
                Role::Edge(_) => {
                    p.x += dx;
                    p.y += dy * 0.25;
                }
                _ => {
                    p.x += dx;
                    p.y += dy;
                }
            }
        }

        let after_envelope = problem.envelope();
        let after_layout = problem.layout_penalty(after_envelope);
        let (after_penalty, after_wire) = problem.local(&moved);
        let after_area = area_cost(
            after_envelope.2 - after_envelope.0,
            after_envelope.3 - after_envelope.1,
        );
        let delta = (after_area - before_area)
            + (after_wire - before_wire)
            + weight * ((after_penalty + after_layout) - (before_penalty + before_layout));
        if delta <= 0.0 || rng.unit() < (-delta / temperature).exp() {
            envelope_now = after_envelope;
            layout_now = after_layout;
        } else {
            problem.parts[i] = saved_i;
            if let Some((j, pj)) = saved_j {
                problem.parts[j] = pj;
            }
        }
    }
}

/// Whether `problem` keeps every rule. Courtyards get a tolerance only for
/// rounding to nanometres; an edge or corner part may stop a quarter
/// millimetre short of its edge, which the outline fit round the parts
/// takes up.
fn legal(problem: &Problem) -> bool {
    const TOLERANCE: f64 = 1e-3;
    const EDGE_SLACK_MM: f64 = 0.25;
    let envelope = problem.envelope();
    let box_ok = problem.box_limit.is_none_or(|limit| {
        let (w, h) = (envelope.2 - envelope.0, envelope.3 - envelope.1);
        if limit.exact {
            (w - limit.w).abs() <= EDGE_SLACK_MM && (h - limit.h).abs() <= EDGE_SLACK_MM
        } else {
            w - limit.w <= EDGE_SLACK_MM && h - limit.h <= EDGE_SLACK_MM
        }
    });
    if !box_ok {
        return false;
    }
    if problem
        .parts
        .iter()
        .any(|p| role_excess(p, envelope) > EDGE_SLACK_MM)
    {
        return false;
    }
    if problem.keepout_penalty(None) > TOLERANCE {
        return false;
    }
    for i in 0..problem.parts.len() {
        for j in (i + 1)..problem.parts.len() {
            if intrusion(&problem.parts[i], &problem.parts[j]) > TOLERANCE {
                return false;
            }
        }
    }
    problem
        .near
        .iter()
        .all(|near| problem.near_excess(near) <= 0.05)
}

/// Compact `start` by annealing with `gaps` between parts. Returns the
/// smallest legal layout found, with its parts at their new centres and the
/// outline left for the caller to fit, or `None` when no run ended legal or
/// none beat `start`'s box.
#[must_use]
pub fn anneal_compact(
    board: &Board,
    start: &Placement,
    gaps: AnnealGaps,
    seed: u64,
) -> Option<Placement> {
    anneal_with(board, start, gaps, seed, None)
}

/// Fit `start` into a declared outline of `width_mm` × `height_mm`, held
/// `rim_mm` in from its edges, by annealing. Parts held to an edge or corner
/// end on the outline's. Returns the layout with the outline set, or `None`
/// when no run fits it legally.
#[must_use]
pub fn anneal_into(
    board: &Board,
    start: &Placement,
    gaps: AnnealGaps,
    seed: u64,
    (width_mm, height_mm, rim_mm): (f64, f64, f64),
) -> Option<Placement> {
    let limit = (width_mm - 2.0 * rim_mm, height_mm - 2.0 * rim_mm);
    let mut out = anneal_with(board, start, gaps, seed, Some(limit))?;
    // Move the box the parts fill to the rim inside the outline.
    let (dx, dy) = (
        mm_to_nm(rim_mm) - out.board_outline.min.x_nm,
        mm_to_nm(rim_mm) - out.board_outline.min.y_nm,
    );
    for placed in &mut out.components {
        placed.center = Point::new(placed.center.x_nm + dx, placed.center.y_nm + dy);
    }
    out.board_outline = Rect::new(
        Point::new(0, 0),
        Point::new(mm_to_nm(width_mm), mm_to_nm(height_mm)),
    );
    Some(out)
}

/// Each run starts from another board shape, wide and tall: annealing
/// seldom turns a square into a strip, and a board whose connectors fill
/// one edge is smallest as one.
const ASPECTS: [f64; 8] = [1.0, 1.6, 0.625, 2.6, 0.385, 4.0, 0.25, 1.0];

fn anneal_with(
    board: &Board,
    start: &Placement,
    gaps: AnnealGaps,
    seed: u64,
    limit: Option<(f64, f64)>,
) -> Option<Placement> {
    let mut base = build(board, start, gaps)?;
    base.box_limit = limit.map(|(w, h)| BoxLimit {
        w,
        h,
        exact: base.parts.iter().any(|p| p.role != Role::Free),
    });
    if base.parts.len() < 3 {
        return None;
    }
    let start_envelope = base.envelope();
    let start_area = area_cost(
        start_envelope.2 - start_envelope.0,
        start_envelope.3 - start_envelope.1,
    );
    // What the parts need with their gaps: the box can get no smaller.
    let needed: f64 = base
        .parts
        .iter()
        .map(|p| (p.w + p.gap) * (p.h + p.gap))
        .sum();
    let exp = |name: &str, default: usize| {
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(default)
    };
    // Into a declared outline the runs all start from its shape, so fewer
    // and shorter ones do.
    let per_part = if limit.is_some() { 3000 } else { 6000 };
    let moves = exp("SYNTH_EXP_ANNEAL_MOVES", per_part) * base.parts.len();
    let default_attempts = if limit.is_some() { 4 } else { ASPECTS.len() };
    let attempts = exp("SYNTH_EXP_ANNEAL_ATTEMPTS", default_attempts).min(ASPECTS.len()) as u64;
    let mut best: Option<(f64, Problem)> = None;
    for attempt in 0..attempts {
        let mut problem = Problem {
            parts: base.parts.clone(),
            nets: base.nets.clone(),
            nets_of: base.nets_of.clone(),
            pins: base.pins.clone(),
            near: base.near.clone(),
            reach: base.reach.clone(),
            wire_weight: base.wire_weight,
            shape: base.shape.clone(),
            box_limit: base.box_limit,
        };
        #[allow(clippy::cast_possible_truncation)]
        let (aspect, area) = if let Some(limit) = problem.box_limit {
            // Into a declared outline: its shape, filled as it must be.
            let fill = if limit.exact {
                1.0
            } else {
                #[allow(clippy::cast_precision_loss)]
                let step = attempt as f64;
                0.9 + 0.02 * step
            };
            (limit.w / limit.h, limit.w * limit.h * fill.min(1.0))
        } else {
            // The last run repeats the square a little looser.
            let squeeze = if attempt + 1 == attempts && attempts > 1 {
                1.5
            } else {
                1.2
            };
            (ASPECTS[attempt as usize], needed * squeeze)
        };
        let mut rng = Rng(seed ^ (0x9E37_79B9_7F4A_7C15_u64.wrapping_mul(attempt + 1)) | 1);
        if std::env::var("SYNTH_EXP_ENGINE").is_ok_and(|v| v == "push") {
            pull_in(&mut problem, area, aspect);
            spread_rows(&mut problem);
            run(&mut problem, &mut rng, moves);
        } else {
            // Each later run starts from the layout's orderings shuffled a
            // little more.
            #[allow(clippy::cast_possible_truncation)]
            let shuffle = (attempt as usize) * problem.parts.len() / 4;
            let sp_moves = exp("SYNTH_EXP_SP_MOVES", 5000) * problem.parts.len();
            seqpair::run(&mut problem, &mut rng, sp_moves, shuffle);
            let _ = (area, aspect);
        }
        if std::env::var("SYNTH_EXP_ANNEAL_DEBUG").is_ok() {
            let e = problem.envelope();
            let sc = problem.score();
            let n = problem.parts.len();
            let mut worst = Vec::new();
            for i in 0..n {
                for j in (i + 1)..n {
                    let v = intrusion(&problem.parts[i], &problem.parts[j]);
                    if v > 1e-3 {
                        worst.push((v, i, j));
                    }
                }
            }
            worst.sort_by(|a, b| b.0.total_cmp(&a.0));
            let layout: Vec<String> = problem
                .parts
                .iter()
                .enumerate()
                .filter_map(|(i, p)| {
                    let one = Problem {
                        parts: vec![*p],
                        nets: vec![],
                        nets_of: vec![vec![]],
                        pins: Vec::new(),
                        near: vec![],
                        reach: Vec::new(),
                        wire_weight: 0.0,
                        shape: Shape::default(),
                        box_limit: None,
                    };
                    let _ = one;
                    let pen = if p.role == Role::Free {
                        0.0
                    } else {
                        let mut solo = Problem {
                            parts: problem.parts.clone(),
                            nets: vec![],
                            nets_of: vec![vec![]; n],
                            pins: Vec::new(),
                            near: vec![],
                            reach: Vec::new(),
                            wire_weight: 0.0,
                            shape: Shape::default(),
                            box_limit: None,
                        };
                        for (k, q) in solo.parts.iter_mut().enumerate() {
                            if k != i {
                                q.role = Role::Free;
                            }
                        }
                        solo.layout_penalty(problem.envelope())
                    };
                    (pen > 1e-3)
                        .then(|| format!("{}:{:?}={:.2}", start.components[i].id.0, p.role, pen))
                })
                .collect();
            eprintln!(
                "anneal attempt {attempt}: {:.1} x {:.1} mm, penalty {:.3}, wire {:.0}, legal {}, needed {:.0} mm2, start {:.0} mm2\n   overlaps {:?}\n   layout {:?}",
                e.2 - e.0, e.3 - e.1, sc.penalty, sc.wire, legal(&problem), needed, start_area,
                worst.iter().take(4).map(|(v, i, j)| { let (a, b) = (&problem.parts[*i], &problem.parts[*j]); format!("{}-{}={:.2} [{:.1}x{:.1}@({:.1},{:.1}) {:?} tht{} | {:.1}x{:.1}@({:.1},{:.1}) {:?} tht{}]", start.components[*i].id.0, start.components[*j].id.0, v, a.w, a.h, a.x, a.y, a.role, a.through_hole, b.w, b.h, b.x, b.y, b.role, b.through_hole) }).collect::<Vec<_>>(),
                layout
            );
        }
        if !legal(&problem) {
            continue;
        }
        let envelope = problem.envelope();
        let area = area_cost(envelope.2 - envelope.0, envelope.3 - envelope.1);
        if best.as_ref().is_none_or(|(a, _)| area < *a) {
            best = Some((area, problem));
        }
    }
    let (area, mut problem) = best?;
    if limit.is_none() && area >= start_area {
        return None;
    }
    if !std::env::var("SYNTH_EXP_POLISH").is_ok_and(|v| v == "0") {
        polish_rotations(&mut problem);
    }
    let mut out = start.clone();
    for (placed, part) in out.components.iter_mut().zip(&problem.parts) {
        placed.center = Point::new(mm_to_nm(part.x), mm_to_nm(part.y));
        placed.rotation = part.rotation;
    }
    let envelope = problem.envelope();
    out.board_outline = Rect::new(
        Point::new(mm_to_nm(envelope.0), mm_to_nm(envelope.1)),
        Point::new(mm_to_nm(envelope.2), mm_to_nm(envelope.3)),
    );
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_charged_only_for_the_courtyard_it_crosses() {
        let courtyard = (2.0, -1.0, 4.0, 1.0);
        // Straight through: 2 mm inside.
        assert!((length_inside((0.0, 0.0), (10.0, 0.0), courtyard) - 2.0).abs() < 1e-9);
        // Past it, along its edge, and stopping short of it: nothing.
        assert!(length_inside((0.0, 3.0), (10.0, 3.0), courtyard) < 1e-9);
        assert!(length_inside((0.0, 1.0), (10.0, 1.0), courtyard) < 1e-9);
        assert!(length_inside((0.0, 0.0), (1.5, 0.0), courtyard) < 1e-9);
        // Diagonal through a corner region.
        let d = length_inside((2.0, -1.0), (4.0, 1.0), courtyard);
        assert!((d - 8.0_f64.sqrt()).abs() < 1e-9);
    }

    #[test]
    fn a_rail_in_a_row_is_a_chain_and_a_star_has_branches() {
        let degrees = |points: &[(f64, f64)]| {
            let mut degree = vec![0; points.len()];
            for (a, b) in spanning_tree(points) {
                degree[a] += 1;
                degree[b] += 1;
            }
            degree
        };
        let row = [(0.0, 0.0), (3.0, 0.0), (1.0, 0.0), (2.0, 0.0)];
        assert_eq!(spanning_tree(&row).len(), 3);
        assert!(degrees(&row).iter().all(|&d| d <= 2));
        let star = [(0.0, 0.0), (5.0, 0.0), (-5.0, 0.0), (0.0, 5.0), (0.0, -5.0)];
        assert_eq!(degrees(&star)[0], 4);
    }

    fn part(x: f64, y: f64, w: f64, h: f64) -> Part {
        Part {
            out: [0.0; 4],
            faced: false,
            inset: 0.0,
            escapes: false,
            escape_by_rotation: [[0.0; 4]; 4],
            x,
            y,
            w,
            h,
            rotation: Rotation::Zero,
            role: Role::Free,
            turnable: true,
            gap: 0.5,
            through_hole: false,
            tht_inset: 0.0,
            smd_inset: 0.0,
            smd: true,
        }
    }

    #[test]
    fn parts_that_keep_their_gap_do_not_intrude() {
        let a = part(0.0, 0.0, 2.0, 1.0);
        let b = part(2.6, 0.0, 2.0, 1.0);
        assert_eq!(intrusion(&a, &b), 0.0);
        let c = part(2.4, 0.0, 2.0, 1.0);
        assert!(
            intrusion(&a, &c) > 0.0,
            "0.4 mm apart is inside the 0.5 mm gap"
        );
    }

    #[test]
    fn a_through_hole_part_keeps_the_dfm_gap_from_an_smd_part() {
        let a = part(0.0, 0.0, 2.0, 2.0);
        let mut b = part(3.0, 0.0, 2.0, 2.0);
        assert_eq!(intrusion(&a, &b), 0.0);
        b.through_hole = true;
        b.smd = false;
        assert!(
            intrusion(&a, &b) > 0.0,
            "1 mm apart is inside the 2.1 mm DFM gap"
        );
    }

    #[test]
    fn a_turned_part_swaps_its_extents() {
        let mut a = part(0.0, 0.0, 4.0, 1.0);
        a.rotation = Rotation::Ninety;
        assert_eq!(a.extents(), (0.5, 2.0));
    }

    #[test]
    fn the_same_seed_gives_the_same_numbers() {
        let (mut a, mut b) = (Rng(7), Rng(7));
        for _ in 0..100 {
            assert_eq!(a.next(), b.next());
        }
    }
}
