// SPDX-License-Identifier: Apache-2.0

//! Tie a poured plane's islands back to the rest of the plane.
//!
//! Tracks cut a pour into separate regions. Each region is the same net, and
//! the routing report counts the net as connected, but a region with no via to
//! the plane on the other layer is connected to nothing else: KiCad reports it
//! as a zone against itself, and the board is refused for a reason no
//! diagnostic names.
//!
//! The router's own repair step reads KiCad's missing links and bridges them,
//! but KiCad reports a zone-to-zone link at the zone's origin, not at the
//! island, so there is no place on the pour to put the bridge. This pass reads
//! the poured polygons instead. It joins polygons through the vias, plated
//! pads and tracks that touch them, and for every region that holds copper of
//! its own yet is not joined to the main pour, adds a via where the island and
//! a polygon of the main pour on another layer both have room for it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::Path;

use crate::pcb_read::{NM_PER_MM, PcbBoard, Point, mm_to_nm};

/// The via a net takes when it has none to copy: the Default net class.
const DEFAULT_VIA_SIZE_NM: i64 = 600_000;
const DEFAULT_VIA_DRILL_NM: i64 = 300_000;

/// Copper kept between the via's pad and the edge of the pour, on top of the
/// pad radius. The pour edge already stands off foreign copper by the
/// clearance rule, so this is slack against rounding, not a second clearance.
///
/// 0.1 mm left a decoupling capacitor's ground island on a 77-part board
/// untied: its widest circle has a radius of 0.387 mm, against the 0.4 mm
/// that a 0.6 mm via and 0.1 mm of slack asked for.
const EDGE_SLACK_MM: f64 = 0.05;

/// How many fill-and-tie rounds to run. A via added in one round can move the
/// next fill, so the pass repeats until nothing is left to tie.
const MAX_ROUNDS: usize = 3;

/// Rounding tolerance when comparing a distance with the room a via needs.
const EPS: f64 = 1e-6;

/// Copper kept between a new via's pad and any pad, via or foreign track near
/// it. Inside the pour the fill's own clearance already stands off foreign
/// copper; this covers what the fill does not: pads of the net itself, other
/// vias, and copper on layers where there is no pour.
const VIA_GAP_MM: f64 = 0.2;

/// A pad this close to a neighbour in its own footprint (centre to centre) is
/// part of a fine-pitch row: a QFN or connector breakout, where the pads leave
/// no room for a ground via between a signal via and the part.
const FINE_PITCH_MM: f64 = 0.5;

/// How far from a fine-pitch pad a signal via still counts as in its breakout.
const FINE_PITCH_BREAKOUT_MM: f64 = 2.5;

/// The return via tried when the usual one has no room: a smaller pad and drill
/// held off other copper by the board's own clearance, not the 0.2 mm margin.
/// `COMPACT_GAP_MM` is that clearance when no `.kicad_dru` gives the board's own.
const COMPACT_VIA_SIZE_NM: i64 = 460_000;
const COMPACT_VIA_DRILL_NM: i64 = 200_000;
const COMPACT_GAP_MM: f64 = 0.13;

/// Spacing of the points tried for a return via.
const RETURN_STEP_MM: f64 = 0.1;

/// How far a ground pad's copper may be from the nearest ground via or plated
/// ground pin on a board with an inner ground plane. The pour on the pad's own
/// layer joins the pad to ground whatever the distance, so no connectivity check
/// sees a pad whose current has to cross the board to reach the plane.
const GROUND_PAD_REACH_MM: f64 = 2.0;

/// How far a return via may be from a signal via when the board declares no
/// stackup: W-SYNTH-DRC-016's own window on a 1.6 mm board.
const DEFAULT_REACH_MM: f64 = 1.53;

/// Kept off the edge of W-SYNTH-DRC-016's window, so a via on the edge is not
/// lost to rounding.
const REACH_MARGIN_MM: f64 = 0.05;

/// The least copper to board edge the manufacturers ask, in mm, where the board
/// states no rule of its own.
const DEFAULT_EDGE_CLEARANCE_MM: f64 = 0.3;

/// A via the pass wants added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TieVia {
    pub net: String,
    pub at: Point,
    pub size_nm: i64,
    pub drill_nm: i64,
}

/// A track from an island's pad to the tie via placed for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TieStub {
    pub net: String,
    pub layer: String,
    /// The track's corners, from the pad's centre to the tie via.
    pub path: Vec<Point>,
}

/// The width of a tie stub: above the fab's narrowest track, and narrow enough
/// to leave a 0.5 mm pitch pad's neighbours their gap.
const TIE_STUB_WIDTH_MM: f64 = 0.127;

/// What the pass did to a candidate.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TieOutcome {
    /// How many vias were added.
    pub added: usize,
    /// Pads no via fits in: each is a reason the board must not be delivered.
    pub unresolved: Vec<String>,
    /// Islands that hold copper of their own and are still tied to nothing,
    /// and signal vias no ground return via could be placed for: listed for the
    /// review. The board's DRC decides whether an island blocks.
    pub advisory: Vec<String>,
}

/// Fill the candidate's zones, tie every island and give every layer change a
/// ground return via, and write the vias into the candidate.
///
/// Both come from the same fill, so a tie via and a return via cannot land on
/// each other, and a clean board costs one fill, not one per pass. The candidate
/// is left unfilled: the delivery step fills it again once it has been
/// validated. On any failure it is put back exactly as it was, however many
/// rounds had already written.
///
/// `ground_nets` are the nets the design's DRC calls ground, by topology and pin
/// as well as by name; a net whose name does not say so, such as `POWER_RETURN`,
/// is ground only if it is listed. The name rule still applies on top.
///
/// `kicad_cli` is the binary that fills the zones.
///
/// # Errors
/// Returns why the board could not be filled, read or written. A caller must
/// treat that as the repair not having run, never as nothing to repair.
pub fn tie_islands(
    candidate: &Path,
    ground_nets: &[String],
    kicad_cli: &str,
) -> Result<TieOutcome, String> {
    tie_islands_for(candidate, &Ground::new(ground_nets), kicad_cli)
}

/// [`tie_islands`] for a [`Ground`] that may also say which nets must keep a
/// return via, so a slow net is not given one.
///
/// # Errors
/// As [`tie_islands`].
pub fn tie_islands_for(
    candidate: &Path,
    ground: &Ground,
    kicad_cli: &str,
) -> Result<TieOutcome, String> {
    tie_islands_with(candidate, ground, &mut |path| {
        crate::zone_fill::filled_text(path, kicad_cli)
    })
}

/// [`tie_islands`] with the fill supplied, so a failure in a later round can be
/// tested without KiCad.
fn tie_islands_with(
    candidate: &Path,
    ground: &Ground,
    fill: &mut dyn FnMut(&Path) -> Result<Option<String>, String>,
) -> Result<TieOutcome, String> {
    let original = std::fs::read_to_string(candidate)
        .map_err(|e| format!("could not read {}: {e}", candidate.display()))?;
    run_rounds(candidate, ground, fill).inspect_err(|_| {
        // Each round writes the candidate; a later failure must not leave an
        // earlier round's vias in a file that was never checked.
        let _ = std::fs::write(candidate, &original);
    })
}

fn run_rounds(
    candidate: &Path,
    ground: &Ground,
    fill: &mut dyn FnMut(&Path) -> Result<Option<String>, String>,
) -> Result<TieOutcome, String> {
    let mut added = 0;
    for _ in 0..MAX_ROUNDS {
        let Some(filled) = fill(candidate)? else {
            return Ok(TieOutcome {
                added,
                ..TieOutcome::default()
            });
        };
        let board = PcbBoard::parse(&filled).map_err(|e| e.to_string())?;
        let text = std::fs::read_to_string(candidate)
            .map_err(|e| format!("could not read {}: {e}", candidate.display()))?;
        let declared = declared_vias(candidate, &board);
        let plan = plan_all_with(
            &board,
            return_via_window_mm(&text, &board),
            ground,
            &declared,
        );
        if plan.vias.is_empty() {
            return Ok(TieOutcome {
                added,
                unresolved: plan.unresolved,
                advisory: plan.advisory,
            });
        }
        let mut tied = with_vias(&text, &board, &plan.vias)?;
        for stub in &plan.stubs {
            for leg in stub.path.windows(2) {
                tied = add_track(
                    &tied,
                    &board,
                    &stub.net,
                    &stub.layer,
                    (leg[0].x_mm(), leg[0].y_mm()),
                    (leg[1].x_mm(), leg[1].y_mm()),
                    TIE_STUB_WIDTH_MM,
                );
            }
        }
        PcbBoard::parse(&tied).map_err(|e| format!("the tied board does not parse: {e}"))?;
        std::fs::write(candidate, tied)
            .map_err(|e| format!("could not write {}: {e}", candidate.display()))?;
        added += plan.vias.len();
    }
    // The rounds are spent: whatever the last fill still wants tied stays untied.
    let Some(filled) = fill(candidate)? else {
        return Ok(TieOutcome {
            added,
            ..TieOutcome::default()
        });
    };
    let board = PcbBoard::parse(&filled).map_err(|e| e.to_string())?;
    let text = std::fs::read_to_string(candidate)
        .map_err(|e| format!("could not read {}: {e}", candidate.display()))?;
    // The whole plan, not the island ties alone: a signal via that still has no
    // legal return via must be reported with the islands, or a candidate that
    // spent its rounds on island vias would leave with the return path missing.
    let declared = declared_vias(candidate, &board);
    let islands = plan_ties_and_pads(&board, ground, &declared).vias.len();
    let plan = plan_all_with(
        &board,
        return_via_window_mm(&text, &board),
        ground,
        &declared,
    );
    let unresolved = plan.unresolved;
    let mut advisory = plan.advisory;
    for (i, via) in plan.vias.iter().enumerate() {
        let (x, y) = (via.at.x_mm(), via.at.y_mm());
        if i < islands {
            advisory.push(format!(
                "a ground island on net {} near ({x:.2}, {y:.2}) mm is still untied after {MAX_ROUNDS} rounds; the board's DRC decides whether it blocks",
                via.net
            ));
        } else if let Some(m) = plan.signal_returns.iter().find(|m| m.index == i) {
            advisory.push(format!(
                "net {} changes layers at ({:.2}, {:.2}) mm and its return via on net {} was not placed within {MAX_ROUNDS} rounds; the loop is left as an advisory for the signal-integrity review",
                m.signal_net,
                nm_to_mm(m.at_nm.0),
                nm_to_mm(m.at_nm.1),
                via.net
            ));
        } else {
            advisory.push(format!(
                "a ground via for a pad of net {} at ({x:.2}, {y:.2}) mm was not placed within {MAX_ROUNDS} rounds; that pad is far from its plane",
                via.net
            ));
        }
    }
    Ok(TieOutcome {
        added,
        unresolved,
        advisory,
    })
}

/// A poured polygon on one layer.
struct Region {
    layer: String,
    ring: Vec<(f64, f64)>,
    min: (f64, f64),
    max: (f64, f64),
    area: f64,
    /// Where the edges lie, so a point is tested against those near it only.
    edges: EdgeIndex,
}

/// The edges of a polygon by place. A ground pour on a routed board has tens
/// of thousands of them, and the search for a return via asks about thousands
/// of points for each signal via: read in full for every point, that took
/// longer than the routing itself.
struct EdgeIndex {
    /// The side of a square cell, in millimetres.
    cell: f64,
    columns: usize,
    /// For each row of cells, the edges that reach its height. Edge `i` runs
    /// from ring point `i - 1` to ring point `i`.
    rows: Vec<Vec<u32>>,
    /// For each cell, row by row, the edges that pass through it.
    cells: Vec<Vec<u32>>,
}

impl EdgeIndex {
    /// Cells at most, so a large board does not cost memory for nothing.
    const MOST_CELLS: f64 = 65_536.0;

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    fn new(ring: &[(f64, f64)], min: (f64, f64), max: (f64, f64)) -> Self {
        let (wide, tall) = (max.0 - min.0, max.1 - min.1);
        let cell = (wide * tall / Self::MOST_CELLS).sqrt().max(1.0);
        let columns = (wide / cell) as usize + 1;
        let row_count = (tall / cell) as usize + 1;
        let mut index = Self {
            cell,
            columns,
            rows: vec![Vec::new(); row_count],
            cells: vec![Vec::new(); columns * row_count],
        };
        let mut j = ring.len() - 1;
        for i in 0..ring.len() {
            let (a, b) = (ring[j], ring[i]);
            j = i;
            let edge = i as u32;
            let (low, high) = (a.1.min(b.1), a.1.max(b.1));
            for row in index.row(low, min)..=index.row(high, min) {
                index.rows[row].push(edge);
            }
            // In pieces no longer than half a cell, each piece lies in the
            // cells that its own box covers, and no cell it crosses is missed.
            let pieces = ((b.0 - a.0).hypot(b.1 - a.1) / (cell / 2.0))
                .ceil()
                .max(1.0);
            let at = |k: f64| {
                (
                    a.0 + (b.0 - a.0) * k / pieces,
                    a.1 + (b.1 - a.1) * k / pieces,
                )
            };
            for k in 0..pieces as usize {
                let (from, to) = (at(k as f64), at(k as f64 + 1.0));
                for row in index.row(from.1.min(to.1), min)..=index.row(from.1.max(to.1), min) {
                    for column in
                        index.column(from.0.min(to.0), min)..=index.column(from.0.max(to.0), min)
                    {
                        let list = &mut index.cells[row * columns + column];
                        if list.last() != Some(&edge) {
                            list.push(edge);
                        }
                    }
                }
            }
        }
        index
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn column(&self, x: f64, min: (f64, f64)) -> usize {
        (((x - min.0) / self.cell).max(0.0) as usize).min(self.columns - 1)
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn row(&self, y: f64, min: (f64, f64)) -> usize {
        (((y - min.1) / self.cell).max(0.0) as usize).min(self.rows.len() - 1)
    }
}

impl Region {
    fn new(layer: &str, points: &[Point]) -> Option<Self> {
        if points.len() < 3 {
            return None;
        }
        let ring: Vec<(f64, f64)> = points.iter().map(|p| (p.x_mm(), p.y_mm())).collect();
        let mut min = (f64::MAX, f64::MAX);
        let mut max = (f64::MIN, f64::MIN);
        for &(x, y) in &ring {
            min = (min.0.min(x), min.1.min(y));
            max = (max.0.max(x), max.1.max(y));
        }
        let area = ring
            .iter()
            .zip(ring.iter().cycle().skip(1))
            .map(|(a, b)| a.0 * b.1 - b.0 * a.1)
            .sum::<f64>()
            .abs()
            / 2.0;
        let edges = EdgeIndex::new(&ring, min, max);
        Some(Self {
            layer: layer.to_string(),
            ring,
            min,
            max,
            area,
            edges,
        })
    }

    fn contains(&self, p: (f64, f64)) -> bool {
        if p.0 < self.min.0 || p.0 > self.max.0 || p.1 < self.min.1 || p.1 > self.max.1 {
            return false;
        }
        // Only an edge that reaches the point's height can lie beside it.
        let mut inside = false;
        for &i in &self.edges.rows[self.edges.row(p.1, self.min)] {
            let (xi, yi) = self.ring[i as usize];
            let (xj, yj) = self.ring[self.before(i)];
            if (yi > p.1) != (yj > p.1) && p.0 < (xj - xi) * (p.1 - yi) / (yj - yi) + xi {
                inside = !inside;
            }
        }
        inside
    }

    /// The ring point that edge `i` starts from.
    fn before(&self, i: u32) -> usize {
        (if i == 0 { self.ring.len() } else { i as usize }) - 1
    }

    /// Whether a track from `a` to `b`, `half` wide each side, has copper in
    /// the polygon: an end inside it, or the track's body reaching an edge. A
    /// track can cross a thin pour with both ends outside and still be joined
    /// to it.
    fn touches_segment(&self, a: (f64, f64), b: (f64, f64), half: f64) -> bool {
        if a.0.min(b.0) - half > self.max.0
            || a.0.max(b.0) + half < self.min.0
            || a.1.min(b.1) - half > self.max.1
            || a.1.max(b.1) + half < self.min.1
        {
            return false;
        }
        if self.contains(a) || self.contains(b) {
            return true;
        }
        let mut j = self.ring.len() - 1;
        for i in 0..self.ring.len() {
            if segment_distance(a, b, self.ring[j], self.ring[i]) <= half {
                return true;
            }
            j = i;
        }
        false
    }

    /// Whether copper of `radius` round `centre` has any of the polygon: the
    /// centre inside it, or the disc reaching an edge. A via whose centre is
    /// outside a pour still joins it when its pad overlaps the pour's edge.
    fn touches_disc(&self, centre: (f64, f64), radius: f64) -> bool {
        if centre.0 + radius < self.min.0
            || centre.0 - radius > self.max.0
            || centre.1 + radius < self.min.1
            || centre.1 - radius > self.max.1
        {
            return false;
        }
        self.contains(centre) || self.edge_distance(centre) <= radius
    }

    /// Whether the pad's copper has any of the polygon: the polygon holding the
    /// pad's centre or one of its own corners, or one of the polygon's edges
    /// reaching the pad.
    fn touches_pad(&self, pad: &PadBox) -> bool {
        let (low, high) = pad.bounds();
        if high.0 < self.min.0 || low.0 > self.max.0 || high.1 < self.min.1 || low.1 > self.max.1 {
            return false;
        }
        if self.contains(pad.at) {
            return true;
        }
        let mut j = self.ring.len() - 1;
        for i in 0..self.ring.len() {
            if pad.segment_distance(self.ring[j], self.ring[i]) <= 0.0 {
                return true;
            }
            j = i;
        }
        false
    }

    /// Distance from `p` to the nearest edge of the polygon, holes included.
    fn edge_distance(&self, p: (f64, f64)) -> f64 {
        let mut best = f64::MAX;
        let outside = p.0 < self.min.0 || p.0 > self.max.0 || p.1 < self.min.1 || p.1 > self.max.1;
        if outside {
            let mut j = self.ring.len() - 1;
            for i in 0..self.ring.len() {
                best = best.min(point_segment(p, self.ring[j], self.ring[i]));
                j = i;
            }
            return best;
        }
        // Square rings of cells round the point, nearest first. An edge not
        // yet seen after ring `k` passes through no cell that near, so it is
        // more than `k` cells away.
        let index = &self.edges;
        let (column, row) = (index.column(p.0, self.min), index.row(p.1, self.min));
        let (columns, rows) = (index.columns, index.rows.len());
        let near = |column: usize, row: usize, best: &mut f64| {
            for &i in &index.cells[row * columns + column] {
                let d = point_segment(p, self.ring[self.before(i)], self.ring[i as usize]);
                *best = best.min(d);
            }
        };
        for k in 0..columns.max(rows) {
            let (left, right) = (column.checked_sub(k), column + k);
            let (top, bottom) = (row.checked_sub(k), row + k);
            let across = column.saturating_sub(k)..=right.min(columns - 1);
            for row in [top, Some(bottom).filter(|&b| b < rows && k > 0)]
                .into_iter()
                .flatten()
            {
                for column in across.clone() {
                    near(column, row, &mut best);
                }
            }
            let down = (row + 1).saturating_sub(k)..=(bottom.saturating_sub(1)).min(rows - 1);
            if k > 0 {
                for column in [left, Some(right).filter(|&r| r < columns)]
                    .into_iter()
                    .flatten()
                {
                    for row in down.clone() {
                        near(column, row, &mut best);
                    }
                }
            }
            #[allow(clippy::cast_precision_loss)]
            if best <= k as f64 * index.cell {
                break;
            }
        }
        best
    }
}

fn point_segment(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 {
        0.0
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0)
    };
    (p.0 - (a.0 + t * dx)).hypot(p.1 - (a.1 + t * dy))
}

/// Whether segments `p1p2` and `q1q2` cross.
fn segments_cross(p1: (f64, f64), p2: (f64, f64), q1: (f64, f64), q2: (f64, f64)) -> bool {
    let side = |a: (f64, f64), b: (f64, f64), c: (f64, f64)| {
        (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
    };
    let (d1, d2) = (side(q1, q2, p1), side(q1, q2, p2));
    let (d3, d4) = (side(p1, p2, q1), side(p1, p2, q2));
    ((d1 > 0.0) != (d2 > 0.0)) && ((d3 > 0.0) != (d4 > 0.0))
}

/// The shortest distance between two segments; zero when they cross.
fn segment_distance(p1: (f64, f64), p2: (f64, f64), q1: (f64, f64), q2: (f64, f64)) -> f64 {
    if segments_cross(p1, p2, q1, q2) {
        return 0.0;
    }
    point_segment(p1, q1, q2)
        .min(point_segment(p2, q1, q2))
        .min(point_segment(q1, p1, p2))
        .min(point_segment(q2, p1, p2))
}

struct Groups(Vec<usize>);

impl Groups {
    fn find(&mut self, mut a: usize) -> usize {
        while self.0[a] != a {
            self.0[a] = self.0[self.0[a]];
            a = self.0[a];
        }
        a
    }

    fn union(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            self.0[a.max(b)] = a.min(b);
        }
    }
}

/// What the pass would do to a filled board.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TiePlan {
    /// The vias that tie an island to its net's main pour.
    pub vias: Vec<TieVia>,
    /// The tracks that join an island's pad to a tie via that sits outside the
    /// island, for a pad too fine for a via of its own.
    pub stubs: Vec<TieStub>,
    /// Copper-bearing pad ties no via fits in: a finding, not a success.
    pub unresolved: Vec<String>,
    /// Islands no via fits in, and signal vias with no room for a return via:
    /// advisories.
    pub advisory: Vec<String>,
    /// The return vias placed for signal vias.
    pub signal_returns: Vec<SignalReturn>,
}

/// A return via placed for a signal via: its place in `TiePlan::vias`, and the
/// signal net and layer change it was planned for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignalReturn {
    pub index: usize,
    pub signal_net: String,
    /// The layer change, in nanometres.
    pub at_nm: (i64, i64),
}

/// The vias that would tie each unjoined, copper-bearing island of every
/// poured net to that net's main pour. `board` must carry fills.
#[must_use]
pub fn islands_to_tie(board: &PcbBoard) -> Vec<TieVia> {
    plan_ties(board, &ViaDeclarations::new()).vias
}

/// Every poured polygon of the board, by net.
fn pours(board: &PcbBoard) -> BTreeMap<String, Vec<Region>> {
    let mut regions: BTreeMap<String, Vec<Region>> = BTreeMap::new();
    for zone in &board.zones {
        let Some(net) = net_of(board, zone.net, zone.net_name.as_ref()) else {
            continue;
        };
        for (layer, polygons) in &zone.fills {
            for polygon in polygons {
                if let Some(region) = Region::new(layer, polygon) {
                    regions.entry(net.clone()).or_default().push(region);
                }
            }
        }
    }
    regions
}

/// The vias that tie the islands of `board`, and the islands that cannot be tied.
#[must_use]
pub fn plan_ties(board: &PcbBoard, declared: &ViaDeclarations) -> TiePlan {
    let mut regions: BTreeMap<String, Vec<Region>> = pours(board);
    let copper = board.copper_layers();
    let mut plan = TiePlan::default();
    for (net, regions) in &mut regions {
        let (mut groups, attached, via_sizes) = join_copper(board, net, regions, &copper);

        // The main pour is the joined set with the most copper.
        let mut area: BTreeMap<usize, f64> = BTreeMap::new();
        for (i, region) in regions.iter().enumerate() {
            *area.entry(groups.find(i)).or_default() += region.area;
        }
        let Some((&main, _)) = area
            .iter()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
        else {
            continue;
        };
        // The same for every island of the net, so it is built once.
        let mains: Vec<usize> = (0..regions.len())
            .filter(|&i| groups.find(i) == main)
            .collect();

        let (size_nm, drill_nm) = usual_via(
            &via_sizes,
            declared
                .via(net.as_str())
                .unwrap_or((DEFAULT_VIA_SIZE_NM, DEFAULT_VIA_DRILL_NM)),
        );
        let need = nm_to_mm(size_nm) / 2.0 + EDGE_SLACK_MM;
        let keepout = Keepout::from_board(board, net, declared.gap_mm());
        let compact_keepout =
            Keepout::from_board(board, net, declared.clearance_mm.unwrap_or(COMPACT_GAP_MM));

        let via = TieVia {
            net: net.clone(),
            at: Point::default(),
            size_nm,
            drill_nm,
        };
        for &root in area.keys().filter(|&&root| root != main) {
            let members: Vec<usize> = (0..regions.len())
                .filter(|&i| groups.find(i) == root)
                .collect();
            if !members.iter().any(|&i| attached[i]) {
                continue;
            }
            let usual = best_spot(regions, &members, &mains, need, &keepout)
                .map(|at| TieVia { at, ..via.clone() });
            let tie = usual.or_else(|| {
                let (compact_size, compact_drill) = declared.compact_via();
                if size_nm <= compact_size {
                    return None;
                }
                let compact_need = nm_to_mm(compact_size) / 2.0 + EDGE_SLACK_MM;
                best_spot(regions, &members, &mains, compact_need, &compact_keepout).map(|at| {
                    TieVia {
                        at,
                        size_nm: compact_size,
                        drill_nm: compact_drill,
                        ..via.clone()
                    }
                })
            });
            if let Some(tie) = tie {
                plan.vias.push(tie);
            } else if let Some((tie, stub)) = stub_tie(
                board,
                regions,
                &members,
                &mains,
                &via,
                need,
                &keepout,
                declared.edge_gap_mm(),
            ) {
                plan.vias.push(tie);
                plan.stubs.push(stub);
            } else {
                let first = &regions[members[0]];
                plan.advisory.push(format!(
                    "an island of net {net} on {} near ({:.2}, {:.2}) mm holds copper but is tied to nothing, and no spot in it and the main pour holds a {} mm via clear of the pads, vias and tracks beside it; the board's DRC decides whether it blocks",
                    first.layer,
                    f64::midpoint(first.min.0, first.max.0),
                    f64::midpoint(first.min.1, first.max.1),
                    nm_to_mm(size_nm),
                ));
            }
        }
    }
    plan
}

/// The island ties plus the vias for pads the router left joined to nothing.
fn plan_ties_and_pads(board: &PcbBoard, ground: &Ground, declared: &ViaDeclarations) -> TiePlan {
    let mut plan = plan_ties(board, declared);
    if let Some(in_pad) = ground.in_pad_via {
        let pads = plan_pad_ties(board, in_pad, &ground.underpad, declared);
        plan.vias.extend(pads.vias);
        plan.unresolved.extend(pads.unresolved);
    }
    plan
}

/// A via in the pad of a plane net's SMD pad that nothing reaches.
///
/// A net poured on an inner layer reaches its pads through vias. The router
/// can leave one pad of such a net with no via and no track: it sits on the
/// outer layer, where the net has no pour, and the plane never sees it. The
/// connectivity check then reports the pad as an island of one against the
/// rest of the net. The plane via is what the pad needs, so it is put in the
/// pad, at the land the process gives a filled and capped via, when the pad
/// holds it and no other net's copper is within the gap of it.
///
/// A pad that a track or via of its net already touches is not judged here:
/// that copper leads somewhere, and whether it reaches the plane is the
/// connectivity check's question.
#[allow(clippy::cast_precision_loss)]
fn plan_pad_ties(
    board: &PcbBoard,
    in_pad: (i64, i64),
    underpad: &BTreeSet<String>,
    declared: &ViaDeclarations,
) -> TiePlan {
    let (size_nm, drill_nm) = in_pad;
    let radius = nm_to_mm(size_nm) / 2.0;
    // The in-pad via's own gap, as the return via keeps: its ring is the
    // filled and capped land's, not two annular rings.
    let gap = declared.return_gap_mm(size_nm, drill_nm);
    let mut poured: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for zone in &board.zones {
        if let Some(net) = net_of(board, zone.net, zone.net_name.as_ref()) {
            poured
                .entry(net)
                .or_default()
                .extend(zone.layers.iter().cloned());
        }
    }
    let mut plan = TiePlan::default();
    let mut keepouts: HashMap<String, Keepout> = HashMap::new();
    // Only the pads of a component that declares the under-pad escape: a via of
    // this land elsewhere would be judged against the plain annular floor.
    for footprint in board
        .footprints
        .iter()
        .filter(|f| underpad.contains(&f.reference))
    {
        for pad in &footprint.pads {
            if pad.kind != "smd" {
                continue;
            }
            let mut copper = pad.layers.iter().filter(|l| l.ends_with(".Cu"));
            let (Some(layer), None) = (copper.next(), copper.next()) else {
                continue;
            };
            let Some(net) = net_of(board, pad.net, pad.net_name.as_ref()) else {
                continue;
            };
            // A net with no pour has no plane to reach, and one poured on the
            // pad's own layer takes the pad into the pour.
            let Some(layers) = poured.get(&net) else {
                continue;
            };
            if layers.contains(layer) {
                continue;
            }
            let own = |code: Option<u32>, name: Option<&String>| {
                net_of(board, code, name).as_deref() == Some(net.as_str())
            };
            let touched = board.vias.iter().any(|via| {
                own(via.net, via.net_name.as_ref())
                    && pad.signed_distance_nm(via.at) <= (via.size_nm / 2) as f64
            }) || board.segments.iter().any(|segment| {
                own(segment.net, segment.net_name.as_ref())
                    && &segment.layer == layer
                    && [segment.start, segment.end]
                        .iter()
                        .any(|end| pad.signed_distance_nm(*end) <= (segment.width_nm / 2) as f64)
            });
            if touched {
                continue;
            }
            let at = (pad.at.x_mm(), pad.at.y_mm());
            if pad.size_nm.0.min(pad.size_nm.1) < size_nm {
                plan.unresolved.push(format!(
                    "pad {}.{} of net {net} at ({:.2}, {:.2}) mm is joined to nothing, and a {} mm via does not fit in it",
                    footprint.reference,
                    pad.number,
                    at.0,
                    at.1,
                    nm_to_mm(size_nm),
                ));
                continue;
            }
            // The same obstacles a return via keeps off: foreign pads, tracks and
            // vias, and a rule area that refuses vias. The net's own pads are not
            // obstacles, since the via sits in a pad of its own net.
            let others_clear = keepouts
                .entry(net.clone())
                .or_insert_with(|| Keepout::from_board_in_pad(board, &net, gap))
                .clear(at, radius);
            if others_clear {
                plan.vias.push(TieVia {
                    net: net.clone(),
                    at: pad.at,
                    size_nm,
                    drill_nm,
                });
            } else {
                plan.unresolved.push(format!(
                    "pad {}.{} of net {net} at ({:.2}, {:.2}) mm is joined to nothing, and other copper is within {gap} mm of a {} mm via in it",
                    footprint.reference,
                    pad.number,
                    at.0,
                    at.1,
                    nm_to_mm(size_nm),
                ));
            }
        }
    }
    plan
}

/// The island ties, the return vias and the ground pads' vias for one fill. Each
/// is planned knowing where the ones before it will go, so none lands on another.
#[must_use]
pub fn plan_all(board: &PcbBoard, reach_mm: f64) -> TiePlan {
    plan_all_with(board, reach_mm, &Ground::default(), &ViaDeclarations::new())
}

/// [`plan_all`] with the nets the design's DRC calls ground.
#[must_use]
pub fn plan_all_with(
    board: &PcbBoard,
    reach_mm: f64,
    ground: &Ground,
    declared: &ViaDeclarations,
) -> TiePlan {
    let mut plan = plan_ties_and_pads(board, ground, declared);
    let stitched = stitch(board, reach_mm, &plan.vias, ground, declared);
    let first = plan.vias.len();
    plan.signal_returns
        .extend(stitched.returns.into_iter().map(|m| SignalReturn {
            index: first + m.index,
            ..m
        }));
    plan.vias.extend(stitched.vias);
    plan.advisory.extend(stitched.advisory);
    plan
}

/// Which nets are ground. The DRC's return-path check calls a net ground by
/// topology (a ground-reference pin, a declared domain) and by a pin's name, not
/// only by the net's own; the board file carries none of that, so the caller
/// lists them. The name rule is always applied as well.
#[derive(Debug, Clone, Default)]
pub struct Ground {
    /// Resolve fabrication limits against the actual number of copper layers.
    manufacturer: String,
    named: BTreeSet<String>,
    /// The nets that must keep a return via. `None` is every signal net, which
    /// is the strict reading; `Some` lets any other net go without one as an
    /// advisory.
    critical: Option<BTreeSet<String>>,
    /// The `(size, drill)` of a filled and capped via in a pad, in nanometres,
    /// where the process offers one. `None` leaves a pad with no way to the
    /// plane as it is.
    in_pad_via: Option<(i64, i64)>,
    /// The components that declare `escape { method underpad }`: the only places
    /// a filled and capped via in a pad is declared, which is where the DRC and
    /// the `.kicad_dru` exempt its ring. A via in a pad of any other component
    /// is not one the process was asked for.
    underpad: BTreeSet<String>,
    /// The nets that declare a medium edge: they keep the return-via requirement
    /// but look for the via in the wider window of `synth_drc::MEDIUM_EDGE_WINDOW_NM`.
    /// A medium net with no spot for one is an advisory, not blocking.
    medium: BTreeSet<String>,
    /// Opt-in: a missing return via in a fine-pitch pad breakout is listed with
    /// the breakout wording. Every missing return via is an advisory, so this
    /// selects the wording only and does not change the verdict.
    fine_pitch_advisory: bool,
}

impl Ground {
    #[must_use]
    pub fn new(names: &[String]) -> Self {
        Self {
            manufacturer: String::new(),
            named: names.iter().cloned().collect(),
            critical: None,
            in_pad_via: None,
            underpad: BTreeSet::new(),
            medium: BTreeSet::new(),
            fine_pitch_advisory: false,
        }
    }

    #[must_use]
    pub(crate) fn with_manufacturer(mut self, name: &str) -> Self {
        self.manufacturer = name.into();
        self
    }

    /// Nets that declare `edge_rate medium`: their return via may sit in the wider
    /// window of a medium edge.
    #[must_use]
    pub fn with_medium(mut self, medium: &[String]) -> Self {
        self.medium = medium.iter().cloned().collect();
        self
    }

    /// The reach in which `net` looks for a return via, and the search window inside
    /// it: the stackup's `reach_mm`, or the medium-edge window where that is wider
    /// and the net declares one.
    fn reach_and_window(&self, net: &str, reach_mm: f64) -> (f64, f64) {
        let reach = if self.medium.contains(net) {
            reach_mm.max(nm_to_mm(synth_drc::MEDIUM_EDGE_WINDOW_NM))
        } else {
            reach_mm
        };
        (reach, (reach - REACH_MARGIN_MM).max(0.0))
    }

    /// A pad of a poured net that nothing reaches gets a via of this
    /// `(size, drill)` in the pad, the way the process fills and caps one.
    #[must_use]
    pub fn with_in_pad_via(mut self, size_nm: i64, drill_nm: i64) -> Self {
        self.in_pad_via = Some((size_nm, drill_nm));
        self
    }

    /// The components (by reference) that declare an under-pad escape: a via in
    /// a pad is put only in the pad of one of these.
    #[must_use]
    pub fn with_underpad(mut self, references: &[String]) -> Self {
        self.underpad = references.iter().cloned().collect();
        self
    }

    #[must_use]
    pub fn with_fine_pitch_advisory(mut self, on: bool) -> Self {
        self.fine_pitch_advisory = on;
        self
    }

    /// Only `critical` nets are held to a return via: any other net is not
    /// given one, even where there is room, and its layer change is listed as a
    /// warning, not blocking.
    #[must_use]
    pub fn with_critical(mut self, critical: &[String]) -> Self {
        self.critical = Some(critical.iter().cloned().collect());
        self
    }

    fn needs_return(&self, net: &str) -> bool {
        self.critical.as_ref().is_none_or(|set| set.contains(net))
    }

    fn is_ground(&self, net: &str) -> bool {
        synth_drc::is_ground_name(net) || self.named.contains(net)
    }
}

/// The ground vias to add for signal vias and for ground pads far from the plane,
/// and the signal vias and pads that could not be given one.
struct Stitched {
    vias: Vec<TieVia>,
    advisory: Vec<String>,
    /// The return vias placed for signal vias.
    returns: Vec<SignalReturn>,
}

/// A pad's copper as a rectangle turned to the pad's own angle.
struct PadBox {
    at: (f64, f64),
    half: (f64, f64),
    cos: f64,
    sin: f64,
}

/// A pad shape and the clearance override it requires from a different net.
struct PadObstacle {
    copper: PadBox,
    clearance_mm: f64,
}

impl PadBox {
    /// The pad's `size`. For a custom pad that is its anchor only: what surely
    /// is copper, so what may count as touching.
    fn new(pad: &crate::pcb_read::Pad) -> Self {
        // The board's y axis points down, so the angle turns the other way.
        let angle = -pad.angle_deg.to_radians();
        Self {
            at: (pad.at.x_mm(), pad.at.y_mm()),
            half: (nm_to_mm(pad.size_nm.0) / 2.0, nm_to_mm(pad.size_nm.1) / 2.0),
            cos: angle.cos(),
            sin: angle.sin(),
        }
    }

    /// The box round all of the pad's copper: what other copper keeps off. A
    /// custom pad can reach far past its anchor. A ground via was put on the
    /// corner pin of a QFN that way.
    fn copper(pad: &crate::pcb_read::Pad) -> Self {
        let anchor = Self::new(pad);
        let ((ox, oy), (w, h)) = pad.frame();
        let mm = |nm: f64| nm / NM_PER_MM;
        let (ox, oy) = (mm(ox), mm(oy));
        Self {
            at: (
                anchor.at.0 + ox * anchor.cos - oy * anchor.sin,
                anchor.at.1 + ox * anchor.sin + oy * anchor.cos,
            ),
            half: (mm(w) / 2.0, mm(h) / 2.0),
            ..anchor
        }
    }

    /// The pad's axis-aligned bounds `(min, max)`.
    fn bounds(&self) -> ((f64, f64), (f64, f64)) {
        let reach = (
            self.half.0 * self.cos.abs() + self.half.1 * self.sin.abs(),
            self.half.0 * self.sin.abs() + self.half.1 * self.cos.abs(),
        );
        (
            (self.at.0 - reach.0, self.at.1 - reach.1),
            (self.at.0 + reach.0, self.at.1 + reach.1),
        )
    }

    /// The point `p` in the pad's own axes, with the pad centred on the origin.
    fn local(&self, p: (f64, f64)) -> (f64, f64) {
        let (dx, dy) = (p.0 - self.at.0, p.1 - self.at.1);
        (
            dx * self.cos + dy * self.sin,
            -dx * self.sin + dy * self.cos,
        )
    }

    /// The shortest distance between the pad's rectangle and the segment from
    /// `a` to `b`, zero when they touch or cross. Exact: the segment is taken
    /// into the pad's axes, where the pad is a box, and is either clipped by it
    /// or nearest to it at one of its ends or one of the pad's corners.
    fn segment_distance(&self, a: (f64, f64), b: (f64, f64)) -> f64 {
        let (a, b) = (self.local(a), self.local(b));
        let (hx, hy) = self.half;
        // Liang-Barsky clip of the segment to the box.
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
        let mut clipped = true;
        for (p, q) in [
            (-dx, a.0 + hx),
            (dx, hx - a.0),
            (-dy, a.1 + hy),
            (dy, hy - a.1),
        ] {
            if p.abs() < 1e-12 {
                if q < 0.0 {
                    clipped = false;
                    break;
                }
            } else {
                let r = q / p;
                if p < 0.0 {
                    t0 = t0.max(r);
                } else {
                    t1 = t1.min(r);
                }
                if t0 > t1 {
                    clipped = false;
                    break;
                }
            }
        }
        if clipped {
            return 0.0;
        }
        let to_box = |p: (f64, f64)| (p.0.abs() - hx).max(0.0).hypot((p.1.abs() - hy).max(0.0));
        let corners = [(-hx, -hy), (hx, -hy), (hx, hy), (-hx, hy)];
        corners
            .iter()
            .map(|&c| point_segment(c, a, b))
            .chain([to_box(a), to_box(b)])
            .fold(f64::MAX, f64::min)
    }

    /// Distance from `p` to the pad's rectangle, zero inside it.
    fn distance(&self, p: (f64, f64)) -> f64 {
        let (dx, dy) = (p.0 - self.at.0, p.1 - self.at.1);
        // Into the pad's own axes.
        let (x, y) = (
            dx * self.cos + dy * self.sin,
            -dx * self.sin + dy * self.cos,
        );
        (x.abs() - self.half.0)
            .max(0.0)
            .hypot((y.abs() - self.half.1).max(0.0))
    }
}

/// `(start, end, half width)` of one track.
type Segment = ((f64, f64), (f64, f64), f64);

/// What a new via has to keep clear of, on every layer it crosses: a through
/// via drills the whole stack, so a pad, a via or a foreign track on any layer
/// counts. Another net's pour is not an obstacle: the fill cuts an antipad
/// round the via when it is refilled.
struct Keepout {
    /// `(min, max)` of each pad's copper.
    pads: Vec<PadObstacle>,
    /// `(start, end, half width)` of each track of another net.
    tracks: Vec<Segment>,
    /// `(centre, radius)` of each via.
    vias: Vec<((f64, f64), f64)>,
    /// The outline of each rule area that keeps vias out.
    no_via_areas: Vec<Region>,
    /// The copper a via keeps between its pad and every obstacle.
    gap_mm: f64,
}

impl Keepout {
    /// The obstacles on `board` for a via of net `own`. Tracks of `own` are not
    /// obstacles, since a via may sit on its own net's copper.
    fn from_board(board: &PcbBoard, own: &str, gap_mm: f64) -> Self {
        Self::build(board, own, gap_mm, false, None)
    }

    /// [`Self::from_board`] without the pads of `own`: a via of `own` filled and
    /// capped in a pad of its own net touches no foreign copper there.
    fn from_board_in_pad(board: &PcbBoard, own: &str, gap_mm: f64) -> Self {
        Self::build(board, own, gap_mm, true, None)
    }

    /// [`Self::from_board_in_pad`] for a track laid on `layer`: only the tracks
    /// on that layer are obstacles, since copper on another layer is not in the
    /// way of a track here.
    fn from_board_on_layer(board: &PcbBoard, own: &str, gap_mm: f64, layer: &str) -> Self {
        Self::build(board, own, gap_mm, true, Some(layer))
    }

    fn build(
        board: &PcbBoard,
        own: &str,
        gap_mm: f64,
        skip_own_pads: bool,
        layer: Option<&str>,
    ) -> Self {
        let mut pads = Vec::new();
        for footprint in &board.footprints {
            for pad in &footprint.pads {
                let own_pad = net_of(board, pad.net, pad.net_name.as_ref()).as_deref() == Some(own);
                if !(skip_own_pads && own_pad) {
                    pads.push(PadObstacle {
                        copper: PadBox::copper(pad),
                        clearance_mm: if own_pad {
                            0.0
                        } else {
                            nm_to_mm(pad.clearance_nm)
                        },
                    });
                }
            }
        }
        let tracks = board
            .segments
            .iter()
            .filter(|segment| {
                net_of(board, segment.net, segment.net_name.as_ref()).as_deref() != Some(own)
                    && layer.is_none_or(|l| segment.layer == l)
            })
            .map(|segment| {
                (
                    (segment.start.x_mm(), segment.start.y_mm()),
                    (segment.end.x_mm(), segment.end.y_mm()),
                    nm_to_mm(segment.width_nm) / 2.0,
                )
            })
            .collect();
        let vias = board
            .vias
            .iter()
            .map(|via| ((via.at.x_mm(), via.at.y_mm()), nm_to_mm(via.size_nm) / 2.0))
            .collect();
        let mut no_via_areas: Vec<Region> = Vec::new();
        let mut seen: BTreeSet<Vec<(i64, i64)>> = BTreeSet::new();
        for zone in board.zones.iter().filter(|zone| zone.keeps_vias_out) {
            for (_, outline) in &zone.outlines {
                // A zone on several layers repeats its outline once per layer.
                let key: Vec<(i64, i64)> = outline.iter().map(|p| (p.x_nm, p.y_nm)).collect();
                if seen.insert(key) {
                    no_via_areas.extend(Region::new("", outline));
                }
            }
        }
        Self {
            pads,
            tracks,
            vias,
            no_via_areas,
            gap_mm,
        }
    }

    /// Whether a via of `radius` mm at `p` keeps the gap of copper from every
    /// obstacle.
    fn clear(&self, p: (f64, f64), radius: f64) -> bool {
        let need = radius + self.gap_mm;
        self.pads
            .iter()
            .all(|pad| pad.copper.distance(p) >= radius + self.gap_mm.max(pad.clearance_mm) - EPS)
            && self
                .tracks
                .iter()
                .all(|(a, b, half)| point_segment(p, *a, *b) >= need + half - EPS)
            && self
                .vias
                .iter()
                .all(|(at, other)| (at.0 - p.0).hypot(at.1 - p.1) >= need + other - EPS)
            && self
                .no_via_areas
                .iter()
                .all(|area| !area.contains(p) && area.edge_distance(p) >= radius - EPS)
    }
}

/// The table names a coded net; a name alone is what a board written without a
/// net table carries.
fn net_of(board: &PcbBoard, code: Option<u32>, name: Option<&String>) -> Option<String> {
    code.and_then(|c| board.nets.get(&c).cloned())
        .or_else(|| name.cloned())
        .filter(|n| !n.is_empty())
}

/// Join the regions of `net` through the vias, plated pads and tracks of that
/// net that touch them. Also returns which regions hold any of that copper, and
/// the sizes of the net's existing vias.
fn join_copper(
    board: &PcbBoard,
    net: &str,
    regions: &[Region],
    copper: &[String],
) -> (Groups, Vec<bool>, Vec<(i64, i64)>) {
    let mut groups = Groups((0..regions.len()).collect());
    let mut attached = vec![false; regions.len()];
    let mut via_sizes: Vec<(i64, i64)> = Vec::new();
    for via in &board.vias {
        if net_of(board, via.net, via.net_name.as_ref()).as_deref() != Some(net) {
            continue;
        }
        via_sizes.push((via.size_nm, via.drill_nm));
        let (at, radius) = ((via.at.x_mm(), via.at.y_mm()), nm_to_mm(via.size_nm) / 2.0);
        let hit: Vec<usize> = via
            .layers
            .iter()
            .flat_map(|layer| {
                (0..regions.len())
                    .filter(|&i| regions[i].layer == *layer && regions[i].touches_disc(at, radius))
            })
            .collect();
        join(&mut groups, &mut attached, &hit);
    }
    for pad in board.pads() {
        if net_of(board, pad.net, pad.net_name.as_ref()).as_deref() != Some(net) {
            continue;
        }
        let layers: Vec<&String> = if pad.kind == "thru_hole" {
            copper.iter().collect()
        } else {
            pad.layers.iter().collect()
        };
        let shape = PadBox::new(pad);
        let hit: Vec<usize> = layers
            .iter()
            .flat_map(|layer| {
                (0..regions.len())
                    .filter(|&i| regions[i].layer == **layer && regions[i].touches_pad(&shape))
            })
            .collect();
        join(&mut groups, &mut attached, &hit);
    }
    for segment in &board.segments {
        if net_of(board, segment.net, segment.net_name.as_ref()).as_deref() != Some(net) {
            continue;
        }
        let (a, b) = (
            (segment.start.x_mm(), segment.start.y_mm()),
            (segment.end.x_mm(), segment.end.y_mm()),
        );
        let half = nm_to_mm(segment.width_nm) / 2.0;
        let hit: Vec<usize> = (0..regions.len())
            .filter(|&i| {
                regions[i].layer == segment.layer && regions[i].touches_segment(a, b, half)
            })
            .collect();
        join(&mut groups, &mut attached, &hit);
    }
    join_through_copper(&mut groups, &pieces_of(board, net, regions, copper));
    (groups, attached, via_sizes)
}

/// One piece of a net's copper that is not a pour, with the pour regions it
/// sits in.
struct Piece {
    layers: Vec<String>,
    shape: PieceShape,
    regions: Vec<usize>,
}

enum PieceShape {
    Pad(PadBox),
    Via((f64, f64), f64),
    /// Both ends and the half width of the copper.
    Track((f64, f64), (f64, f64), f64),
}

fn pieces_of(board: &PcbBoard, net: &str, regions: &[Region], copper: &[String]) -> Vec<Piece> {
    let in_net =
        |n: Option<u32>, name: Option<&String>| net_of(board, n, name).as_deref() == Some(net);
    let mut pieces = Vec::new();
    for pad in board.pads() {
        if !in_net(pad.net, pad.net_name.as_ref()) {
            continue;
        }
        let layers: Vec<String> = if pad.kind == "thru_hole" {
            copper.to_vec()
        } else {
            pad.layers.clone()
        };
        let shape = PadBox::new(pad);
        let regions = layers
            .iter()
            .flat_map(|l| {
                (0..regions.len())
                    .filter(|&i| regions[i].layer == *l && regions[i].touches_pad(&shape))
            })
            .collect();
        pieces.push(Piece {
            layers,
            shape: PieceShape::Pad(shape),
            regions,
        });
    }
    for via in &board.vias {
        if !in_net(via.net, via.net_name.as_ref()) {
            continue;
        }
        let at = (via.at.x_mm(), via.at.y_mm());
        let radius = nm_to_mm(via.size_nm) / 2.0;
        let regions = via
            .layers
            .iter()
            .flat_map(|l| {
                (0..regions.len())
                    .filter(|&i| regions[i].layer == *l && regions[i].touches_disc(at, radius))
            })
            .collect();
        pieces.push(Piece {
            layers: via.layers.clone(),
            shape: PieceShape::Via(at, radius),
            regions,
        });
    }
    for segment in &board.segments {
        if !in_net(segment.net, segment.net_name.as_ref()) {
            continue;
        }
        let (a, b) = (
            (segment.start.x_mm(), segment.start.y_mm()),
            (segment.end.x_mm(), segment.end.y_mm()),
        );
        let half = nm_to_mm(segment.width_nm) / 2.0;
        let regions = (0..regions.len())
            .filter(|&i| {
                regions[i].layer == segment.layer && regions[i].touches_segment(a, b, half)
            })
            .collect();
        pieces.push(Piece {
            layers: vec![segment.layer.clone()],
            shape: PieceShape::Track(a, b, half),
            regions,
        });
    }
    pieces
}

/// Joins the pour regions that the net's pads, vias and tracks connect through
/// copper outside any pour: a track from a pad that sits in a sliver of pour to
/// a pad or via that reaches the main one ties the sliver to it as surely as a
/// via would. KiCad counts that as connected, so the repair must too.
fn join_through_copper(groups: &mut Groups, pieces: &[Piece]) {
    const TOUCH_MM: f64 = 0.02;
    let base = groups.0.len();
    groups.0.extend(base..base + pieces.len());
    for (i, piece) in pieces.iter().enumerate() {
        for &region in &piece.regions {
            groups.union(region, base + i);
        }
    }
    let shares_layer = |a: &Piece, b: &Piece| a.layers.iter().any(|l| b.layers.contains(l));
    // Only pieces whose boxes share a cell of a grid can touch, so a large net
    // is compared locally rather than every piece against every other.
    for (i, j) in neighbouring_pairs(pieces, TOUCH_MM) {
        let (a, b) = (&pieces[i], &pieces[j]);
        if shares_layer(a, b) && copper_gap(&a.shape, &b.shape) <= TOUCH_MM {
            groups.union(base + i, base + j);
        }
    }
}

/// The axis-aligned bounds `(min, max)` of a piece's copper.
fn piece_bounds(shape: &PieceShape) -> ((f64, f64), (f64, f64)) {
    match shape {
        PieceShape::Pad(pad) => pad.bounds(),
        PieceShape::Via(at, radius) => (
            (at.0 - radius, at.1 - radius),
            (at.0 + radius, at.1 + radius),
        ),
        PieceShape::Track(a, b, half) => (
            (a.0.min(b.0) - half, a.1.min(b.1) - half),
            (a.0.max(b.0) + half, a.1.max(b.1) + half),
        ),
    }
}

/// Every pair of pieces (by index, smaller first) whose bounds, grown by
/// `reach`, share a cell of a grid: a superset of the pairs that touch, found
/// in time that follows the copper rather than the square of the piece count.
#[allow(clippy::cast_possible_truncation)]
fn neighbouring_pairs(pieces: &[Piece], reach: f64) -> Vec<(usize, usize)> {
    const CELL_MM: f64 = 2.0;
    let cell = |v: f64| (v / CELL_MM).floor() as i64;
    let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for (i, piece) in pieces.iter().enumerate() {
        let (low, high) = piece_bounds(&piece.shape);
        for x in cell(low.0 - reach)..=cell(high.0 + reach) {
            for y in cell(low.1 - reach)..=cell(high.1 + reach) {
                grid.entry((x, y)).or_default().push(i);
            }
        }
    }
    let mut pairs: BTreeSet<(usize, usize)> = BTreeSet::new();
    for members in grid.values() {
        for (k, &i) in members.iter().enumerate() {
            for &j in &members[k + 1..] {
                pairs.insert((i.min(j), i.max(j)));
            }
        }
    }
    pairs.into_iter().collect()
}

/// The clear distance between two pieces' copper, by their real widths; zero or
/// less when they overlap. Pads join only through a track or a via.
fn copper_gap(first: &PieceShape, second: &PieceShape) -> f64 {
    use PieceShape::{Pad, Track, Via};
    // A track against a pad box: exact, not sampled along the track.
    let track_pad = |start: (f64, f64), end: (f64, f64), half: f64, pad: &PadBox| -> f64 {
        pad.segment_distance(start, end) - half
    };
    match (first, second) {
        (Track(a_start, a_end, a_half), Track(b_start, b_end, b_half)) => {
            segment_distance(*a_start, *a_end, *b_start, *b_end) - a_half - b_half
        }
        (Track(start, end, half), Via(centre, radius))
        | (Via(centre, radius), Track(start, end, half)) => {
            point_segment(*centre, *start, *end) - half - radius
        }
        (Via(a_centre, a_radius), Via(b_centre, b_radius)) => {
            (a_centre.0 - b_centre.0).hypot(a_centre.1 - b_centre.1) - a_radius - b_radius
        }
        (Track(start, end, half), Pad(pad)) | (Pad(pad), Track(start, end, half)) => {
            track_pad(*start, *end, *half, pad)
        }
        (Via(centre, radius), Pad(pad)) | (Pad(pad), Via(centre, radius)) => {
            pad.distance(*centre) - radius
        }
        (Pad(_), Pad(_)) => f64::MAX,
    }
}

/// What the board's net classes declare, read from the `.kicad_pro` beside the
/// candidate: the via each poured net's own class takes, by net name, and the
/// widest copper clearance any class asks for. A net with no entry takes the
/// board's `Default` class, or the 0.6 / 0.3 mm fallback.
#[derive(Debug, Clone, Default)]
pub struct ViaDeclarations {
    vias: BTreeMap<String, (i64, i64)>,
    clearance_mm: Option<f64>,
    /// The least distance from a via's hole to other copper the board's DRC rules
    /// ask (`hole_clearance` in the `.kicad_dru` beside it), in mm.
    hole_clearance_mm: Option<f64>,
    /// The least distance from copper to the board edge the DRC rules ask
    /// (`edge_clearance` in the `.kicad_dru` beside it), in mm.
    edge_clearance_mm: Option<f64>,
    /// The board's own via floors (`design_settings.rules`), 0 when unread.
    min_via_nm: i64,
    min_annular_nm: i64,
    min_hole_nm: i64,
}

impl ViaDeclarations {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The copper kept between a via's land and the board outline: what the
    /// board's DRC rules ask, or the 0.3 mm the manufacturers' floor gives.
    fn edge_gap_mm(&self) -> f64 {
        self.edge_clearance_mm.unwrap_or(DEFAULT_EDGE_CLEARANCE_MM)
    }

    /// The compact return via: the fixed 0.46 / 0.2 mm, grown to the board's
    /// own minimum via diameter, annular ring and hole so KiCad DRC accepts it.
    fn compact_via(&self) -> (i64, i64) {
        let drill = COMPACT_VIA_DRILL_NM.max(self.min_hole_nm);
        let size = COMPACT_VIA_SIZE_NM
            .max(self.min_via_nm)
            .max(drill + 2 * self.min_annular_nm);
        (size, drill)
    }

    fn via(&self, net: &str) -> Option<(i64, i64)> {
        self.vias.get(net).copied()
    }

    /// The copper kept between a new via's pad and other copper: the fixed
    /// 0.2 mm, or the widest clearance a class declares when that is larger,
    /// because KiCad holds two nets apart by the larger of their classes.
    fn gap_mm(&self) -> f64 {
        self.clearance_mm.map_or(VIA_GAP_MM, |c| c.max(VIA_GAP_MM))
    }

    /// The copper kept around a return via of `size_nm` and `drill_nm`: what the
    /// board's own rules ask, not the fixed 0.2 mm. The declared class clearance
    /// governs copper to copper, and the hole clearance, less the ring between
    /// the hole and the land's edge, governs hole to copper; the larger holds.
    /// Without a declared clearance the fixed [`VIA_GAP_MM`] stands. The router's
    /// own KiCad DRC checks the result.
    fn return_gap_mm(&self, size_nm: i64, drill_nm: i64) -> f64 {
        let Some(clearance) = self.clearance_mm else {
            return VIA_GAP_MM;
        };
        let ring = nm_to_mm((size_nm - drill_nm).max(0)) / 2.0;
        let hole = self.hole_clearance_mm.map_or(0.0, |h| h - ring);
        clearance.max(hole)
    }
}

/// The via size each poured net's own class declares, read from the
/// `.kicad_pro` beside the candidate, so an island repair gives every net the
/// geometry of its own class and not that of the first ground net listed.
fn declared_vias(candidate: &Path, board: &PcbBoard) -> ViaDeclarations {
    ViaDeclarations {
        vias: pours(board)
            .keys()
            .filter_map(|net| declared_via_size(candidate, net).map(|via| (net.clone(), via)))
            .collect(),
        clearance_mm: declared_clearance_mm(candidate),
        hole_clearance_mm: declared_hole_clearance_mm(candidate),
        edge_clearance_mm: declared_edge_clearance_mm(candidate),
        ..declared_via_floors(candidate)
    }
}

/// The via diameter, annular ring and hole floors of the `.kicad_pro` beside a
/// board, in nm; 0 for any it does not state.
fn declared_via_floors(candidate: &Path) -> ViaDeclarations {
    let mut floors = ViaDeclarations::default();
    let settings = std::fs::read_to_string(beside(candidate, "kicad_pro"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|value| {
            // KiCad 10 keeps the design settings under `board`; older files and the
            // tests keep them at the top.
            value
                .get("board")
                .and_then(|board| board.get("design_settings"))
                .or_else(|| value.get("design_settings"))
                .cloned()
        });
    // The fab's floor is the larger of the two blocks: the exporter lowers `rules`
    // for a via-in-pad escape and keeps the process floor in `defaults`.
    let nm = |key: &str| {
        ["rules", "defaults"]
            .iter()
            .filter_map(|block| settings.as_ref()?.get(block)?.get(key)?.as_f64())
            .map(mm_to_nm)
            .max()
            .unwrap_or(0)
    };
    floors.min_via_nm = nm("min_via_diameter");
    floors.min_annular_nm = nm("min_via_annular_width");
    floors.min_hole_nm = nm("min_through_hole_diameter");
    floors
}

/// The ring the `.kicad_dru` beside a board asks round a part's plated hole,
/// in mm, rounded up to the micron the rule was written just under. None when
/// the file or the rule is missing.
fn declared_part_hole_ring_mm(candidate: &Path) -> Option<f64> {
    let text = std::fs::read_to_string(beside(candidate, "kicad_dru")).ok()?;
    let rest = text.split("ring around a part's plated hole").nth(1)?;
    let rest = rest.split("annular_width (min ").nth(1)?;
    let ring: f64 = rest.split("mm").next()?.trim().parse().ok()?;
    Some((ring * 1000.0).ceil() / 1000.0)
}

/// The copper to board edge clearance the `.kicad_dru` beside a board states, in
/// mm. None when the file or the rule is missing.
fn declared_edge_clearance_mm(candidate: &Path) -> Option<f64> {
    let text = std::fs::read_to_string(beside(candidate, "kicad_dru")).ok()?;
    let rest = text.split("copper to board edge").nth(1)?;
    let rest = rest.split("edge_clearance (min ").nth(1)?;
    rest.split("mm").next()?.trim().parse().ok()
}

/// The hole clearance the `.kicad_dru` beside a board states, in mm. None when
/// the file or the rule is missing.
fn declared_hole_clearance_mm(candidate: &Path) -> Option<f64> {
    let text = std::fs::read_to_string(beside(candidate, "kicad_dru")).ok()?;
    let rest = text.split("hole_clearance (min ").nth(1)?;
    rest.split("mm").next()?.trim().parse().ok()
}

/// The widest copper clearance the files beside a board declare, in mm: any
/// net class of the `.kicad_pro`, and any clearance rule of the `.kicad_dru`
/// (a voltage rule holds a rail 0.3 mm off ground where every class says
/// 0.2, and a tie via laid by the classes alone fails the board). None when
/// neither file says.
fn declared_clearance_mm(candidate: &Path) -> Option<f64> {
    let classes = std::fs::read_to_string(beside(candidate, "kicad_pro"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|value| {
            value
                .get("net_settings")?
                .get("classes")?
                .as_array()?
                .iter()
                .filter_map(|class| class.get("clearance").and_then(serde_json::Value::as_f64))
                .reduce(f64::max)
        });
    let rules = std::fs::read_to_string(beside(candidate, "kicad_dru"))
        .ok()
        .and_then(|text| widest_rule_clearance_mm(&text));
    match (classes, rules) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

/// The project or rule file that goes with a board: the one of its own name,
/// or, for a router's candidate (`board.fastroute.kicad_pcb`), the one of the
/// board it was routed from (`board.kicad_dru`), which is the only one the
/// export writes.
fn beside(candidate: &Path, extension: &str) -> std::path::PathBuf {
    let own = candidate.with_extension(extension);
    if own.exists() {
        return own;
    }
    let stem = candidate.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    match stem.rsplit_once('.') {
        Some((board, _engine)) => {
            let source = candidate.with_file_name(format!("{board}.{extension}"));
            if source.exists() { source } else { own }
        }
        None => own,
    }
}

/// The widest `(constraint clearance (min N mm))` of a rule file's text.
fn widest_rule_clearance_mm(rules: &str) -> Option<f64> {
    rules
        .split("(constraint clearance (min ")
        .skip(1)
        .filter_map(|rest| rest.split("mm").next()?.trim().parse::<f64>().ok())
        .reduce(f64::max)
}

/// Read a net's class via size from the `.kicad_pro` beside a board, so an
/// island repair on a board that declared a smaller drill uses it instead of
/// the 0.6 / 0.3 mm fallback. The `Default` class answers for a net no class
/// pattern names. Returns None when the file is missing or unreadable.
fn declared_via_size(candidate: &Path, net: &str) -> Option<(i64, i64)> {
    let pro = beside(candidate, "kicad_pro");
    let text = std::fs::read_to_string(&pro).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let ns = value.get("net_settings")?;
    let classes = ns.get("classes")?.as_array()?;
    let mut class_name = "Default".to_string();
    if let Some(patterns) = ns.get("netclass_patterns").and_then(|v| v.as_array()) {
        for pat in patterns {
            if let (Some(name), Some(pattern)) = (
                pat.get("netclass").and_then(|v| v.as_str()),
                pat.get("pattern").and_then(|v| v.as_str()),
            ) && (net == pattern || net.contains(pattern))
            {
                class_name = name.to_string();
                break;
            }
        }
    }
    for class in classes {
        if class.get("name").and_then(|v| v.as_str()) == Some(&class_name) {
            let dia = class.get("via_diameter")?.as_f64()?;
            let drill = class.get("via_drill")?.as_f64()?;
            return Some(((dia * 1_000_000.0) as i64, (drill * 1_000_000.0) as i64));
        }
    }
    for class in classes {
        if class.get("name").and_then(|v| v.as_str()) == Some("Default") {
            let dia = class.get("via_diameter")?.as_f64()?;
            let drill = class.get("via_drill")?.as_f64()?;
            return Some(((dia * 1_000_000.0) as i64, (drill * 1_000_000.0) as i64));
        }
    }
    None
}

/// The via size the net uses most, the larger on a tie. The smallest would
/// copy a router's one escalated via, which is under the board's own minimum.
fn usual_via(sizes: &[(i64, i64)], fallback: (i64, i64)) -> (i64, i64) {
    let mut counts: BTreeMap<(i64, i64), usize> = BTreeMap::new();
    for &size in sizes {
        *counts.entry(size).or_default() += 1;
    }
    counts
        .into_iter()
        .max_by_key(|&(size, count)| (count, size))
        .map_or(fallback, |(size, _)| size)
}

fn join(groups: &mut Groups, attached: &mut [bool], hit: &[usize]) {
    for &i in hit {
        attached[i] = true;
        groups.union(hit[0], i);
    }
}

/// How far from its pad a tie track may run, in millimetres.
const TIE_STUB_REACH_MM: f64 = 6.0;

/// The gap a tie track keeps from other nets' copper: the board's 0.127 mm
/// minimum, with a hair for rounding.
const TIE_STUB_GAP_MM: f64 = 0.13;

/// The step of the tie track's search grid, in millimetres.
const TIE_GRID_MM: f64 = 0.05;

/// A route from `start` over free copper to the first spot `goal` accepts, found
/// by breadth-first search on a grid, so a corridor between other nets' tracks
/// is followed round its bends. The route is returned as the corners of its
/// straight runs. `free` says whether a track may pass a point.
fn maze_route(
    start: (f64, f64),
    reach_mm: f64,
    free: &dyn Fn((f64, f64)) -> bool,
    goal: &dyn Fn((f64, f64)) -> bool,
) -> Option<Vec<(f64, f64)>> {
    use std::collections::VecDeque;
    let limit = (reach_mm / TIE_GRID_MM).round() as i32;
    let at = |node: (i32, i32)| {
        (
            start.0 + f64::from(node.0) * TIE_GRID_MM,
            start.1 + f64::from(node.1) * TIE_GRID_MM,
        )
    };
    let mut parent: HashMap<(i32, i32), (i32, i32)> = HashMap::new();
    let mut queue = VecDeque::from([(0_i32, 0_i32)]);
    parent.insert((0, 0), (0, 0));
    while let Some(node) = queue.pop_front() {
        if node != (0, 0) && goal(at(node)) {
            let mut nodes = vec![node];
            let mut here = node;
            while here != (0, 0) {
                here = parent[&here];
                nodes.push(here);
            }
            nodes.reverse();
            // Keep only the corners: a node whose step differs from the last.
            let mut corners = vec![at(nodes[0])];
            for w in nodes.windows(3) {
                let d1 = (w[1].0 - w[0].0, w[1].1 - w[0].1);
                let d2 = (w[2].0 - w[1].0, w[2].1 - w[1].1);
                if d1 != d2 {
                    corners.push(at(w[1]));
                }
            }
            corners.push(at(node));
            return Some(corners);
        }
        for (dx, dy) in [
            (1, 0),
            (-1, 0),
            (0, 1),
            (0, -1),
            (1, 1),
            (1, -1),
            (-1, 1),
            (-1, -1),
        ] {
            let next = (node.0 + dx, node.1 + dy);
            if next.0.abs() > limit || next.1.abs() > limit || parent.contains_key(&next) {
                continue;
            }
            // A step is checked at its end and at three points along it, so a
            // diagonal step cannot pass an obstacle's corner closer than the
            // spacing of those points, about 0.009 mm, allows.
            let (from, to) = (at(node), at(next));
            let along_clear = [0.25_f64, 0.5, 0.75]
                .iter()
                .all(|t| free((from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t)));
            if free(to) && along_clear {
                parent.insert(next, node);
                queue.push_back(next);
            }
        }
    }
    None
}

/// A tie for an island that holds a fine pad no via fits in: a via on the main
/// pour within a few millimetres of the pad, and a short track from the pad to
/// it. The via keeps the gap from foreign copper, and the track keeps the gap
/// too along its whole length, so the tie never shorts the pad's neighbours.
///
/// A fine pad is boxed in by its neighbours' tracks, so a straight track from
/// its centre rarely reaches open copper. The track follows the free corridor
/// from the pad to the via and bends as often as that corridor does.
#[allow(clippy::too_many_arguments)]
fn stub_tie(
    board: &PcbBoard,
    regions: &[Region],
    island: &[usize],
    main: &[usize],
    via: &TieVia,
    need: f64,
    keepout: &Keepout,
    edge_gap: f64,
) -> Option<(TieVia, TieStub)> {
    let radius = need - EDGE_SLACK_MM;
    let layer = regions.get(*island.first()?)?.layer.clone();
    let track_keepout = Keepout::from_board_on_layer(board, &via.net, TIE_STUB_GAP_MM, &layer);
    let half = TIE_STUB_WIDTH_MM / 2.0;
    // The track keeps the board's copper-to-edge rule as well as its gap to
    // other nets: the search followed free copper along Edge.Cuts and laid
    // ground ties 0.07 mm from the edge.
    let leg_clear = |p: (f64, f64), _q: (f64, f64)| -> bool {
        track_keepout.track_clear(p, half, (f64::MAX, f64::MAX))
            && clear_of_outline(board, p, half, edge_gap)
    };
    let via_spot = |at: (f64, f64)| -> bool {
        keepout.clear(at, radius)
            && clear_of_outline(board, at, radius, edge_gap)
            && main
                .iter()
                .map(|&b| &regions[b])
                .any(|b| b.layer != layer && b.contains(at) && b.edge_distance(at) >= need - EPS)
    };
    let pads: Vec<(f64, f64)> = board
        .pads()
        .filter(|pad| {
            pad.kind == "smd"
                && pad.layers.contains(&layer)
                && net_of(board, pad.net, pad.net_name.as_ref()).as_deref()
                    == Some(via.net.as_str())
                && island
                    .iter()
                    .any(|&i| regions[i].contains((pad.at.x_mm(), pad.at.y_mm())))
        })
        .map(|pad| (pad.at.x_mm(), pad.at.y_mm()))
        .collect();
    for centre in pads {
        let found = maze_route(centre, TIE_STUB_REACH_MM, &|p| leg_clear(p, p), &via_spot);
        if let Some(path) = found {
            let to_point = |p: (f64, f64)| Point::new(mm_to_nm(p.0), mm_to_nm(p.1));
            let end = *path.last()?;
            return Some((
                TieVia {
                    at: to_point(end),
                    ..via.clone()
                },
                TieStub {
                    net: via.net.clone(),
                    layer,
                    path: path.into_iter().map(to_point).collect(),
                },
            ));
        }
    }
    None
}

/// The point inside an island and a region of the main pour on another layer
/// that stands furthest from both of their edges, if any stands at least
/// `need` from them.
/// The point in an island, and in the main pour on another layer, that holds a
/// via with the most copper to spare and clears the pads, vias and tracks near
/// it. Searched coarse to fine: a grid over the island's box, finer each time it
/// finds nothing, then refined round the best point, so a large pour is not
/// scanned at the finest step.
fn best_spot(
    regions: &[Region],
    island: &[usize],
    main: &[usize],
    need: f64,
    keepout: &Keepout,
) -> Option<Point> {
    let radius = need - EDGE_SLACK_MM;
    // The room a via has at `p`, if `p` is a spot for one.
    let margin_at = |a: &Region, p: (f64, f64)| -> Option<f64> {
        if !a.contains(p) {
            return None;
        }
        let from_a = a.edge_distance(p);
        if from_a < need - EPS || !keepout.clear(p, radius) {
            return None;
        }
        let from_main = main
            .iter()
            .map(|&b| &regions[b])
            .filter(|b| b.layer != a.layer && b.contains(p))
            .map(|b| b.edge_distance(p))
            .fold(f64::MIN, f64::max);
        let margin = from_a.min(from_main);
        (margin >= need - EPS).then_some(margin)
    };
    let mut best: Option<(f64, (f64, f64))> = None;
    for &index in island {
        let a = &regions[index];
        // About 2,500 points at the first pass; a small island has few points
        // to try, so its step has a floor, and the pass repeats finer.
        let coarse = ((a.max.0 - a.min.0) * (a.max.1 - a.min.1) / 2_500.0)
            .sqrt()
            .max(0.02);
        let mut step = coarse;
        let mut found: Option<(f64, (f64, f64))> = None;
        while found.is_none() && step >= 0.02 - EPS {
            let mut y = a.min.1 + need;
            while y <= a.max.1 - need {
                let mut x = a.min.0 + need;
                while x <= a.max.0 - need {
                    if let Some(margin) = margin_at(a, (x, y))
                        && found.is_none_or(|(m, _)| margin > m)
                    {
                        found = Some((margin, (x, y)));
                    }
                    x += step;
                }
                y += step;
            }
            step /= 2.0;
        }
        // Refine round the best point found, twice, at a quarter of the step.
        if let Some((mut margin, mut point)) = found {
            let mut window = step * 2.0;
            for _ in 0..2 {
                let fine = window / 4.0;
                for iy in -4..=4 {
                    for ix in -4..=4 {
                        let p = (
                            point.0 + f64::from(ix) * fine,
                            point.1 + f64::from(iy) * fine,
                        );
                        if let Some(m) = margin_at(a, p)
                            && m > margin
                        {
                            margin = m;
                            point = p;
                        }
                    }
                }
                window = fine * 2.0;
            }
            if best.is_none_or(|(m, _)| margin > m) {
                best = Some((margin, point));
            }
        }
    }
    best.map(|(_, (x, y))| Point::new(mm_to_nm(x), mm_to_nm(y)))
}

/// Whether a track or via written into `board` must name its net by code.
///
/// A KiCad 10 board names the net of every track and via, and its pads carry
/// both, `(net 6 "GND")`, so a parsed net table does not say how a track is
/// spelled. A track written with a bare code there joins no net and the pad it
/// was meant to reach reads as open. The board's own tracks and vias decide: if
/// any of them names its net, so does the copper added here.
fn spells_nets_by_code(text: &str, board: &PcbBoard) -> bool {
    !board.nets.is_empty() && !tracks_name_their_nets(text)
}

/// Whether the board's copper writes its nets as names, `(net "GND")`, rather
/// than as codes, `(net 1)`.
///
/// The first real track or via decides: only `(segment` and `(via` followed by
/// whitespace count, so the board setup's `(via_min_size ...)` does not. A board
/// with no tracks or vias yet is decided by its first pad that carries a net,
/// which a KiCad 10 board writes as `(net 6 "GND")` and a name-only board as
/// `(net "GND")`.
pub(crate) fn tracks_name_their_nets(text: &str) -> bool {
    let named = |start: usize| -> Option<bool> {
        let window = &text[start..text.len().min(start + 400)];
        let at = window.find("(net ")?;
        Some(window[at + 5..].starts_with('"'))
    };
    let mut from = 0;
    while let Some(rel) = text[from..]
        .find("(segment")
        .into_iter()
        .chain(text[from..].find("(via"))
        .min()
    {
        let start = from + rel;
        let tag_end = if text[start..].starts_with("(segment") {
            8
        } else {
            4
        };
        let after = text[start + tag_end..].chars().next();
        if after.is_some_and(char::is_whitespace)
            && let Some(answer) = named(start)
        {
            return answer;
        }
        from = start + tag_end;
    }
    let mut from = 0;
    while let Some(rel) = text[from..].find("(pad ") {
        let start = from + rel;
        if let Some(answer) = named(start) {
            return answer;
        }
        from = start + 5;
    }
    false
}

/// `text` with `vias` written in, in the net spelling the board already uses.
fn with_vias(text: &str, board: &PcbBoard, vias: &[TieVia]) -> Result<String, String> {
    let copper = board.copper_layers();
    let (Some(first), Some(last)) = (copper.first(), copper.last()) else {
        return Err("the board declares no copper layers".to_string());
    };
    // A board with a net table spells a net by its code; one without carries
    // names. The parsed table says which, whatever the file's whitespace.
    let numbered = spells_nets_by_code(text, board);
    let close = text
        .rfind(')')
        .ok_or_else(|| "the board has no closing parenthesis".to_string())?;
    let body_end = text[..close].trim_end().len();

    let mut out = String::with_capacity(text.len() + vias.len() * 220);
    out.push_str(&text[..body_end]);
    for via in vias {
        let net = if numbered {
            let code = board
                .nets
                .iter()
                .find(|(_, name)| **name == via.net)
                .map(|(code, _)| *code)
                .ok_or_else(|| format!("net {} has no code", via.net))?;
            code.to_string()
        } else {
            format!("\"{}\"", escape_net_name(&via.net))
        };
        let _ = write!(
            out,
            "\n\t(via\n\t\t(at {} {})\n\t\t(size {})\n\t\t(drill {})\n\t\t(layers \"{first}\" \"{last}\")\n\t\t(net {net})\n\t\t(uuid \"{}\")\n\t)",
            mm(via.at.x_nm),
            mm(via.at.y_nm),
            mm(via.size_nm),
            mm(via.drill_nm),
            uuid_for(via),
        );
    }
    out.push_str(&text[body_end..]);
    Ok(out)
}

/// A net name as the board file writes it inside quotes: a backslash or a quote
/// in it would otherwise end the string early and break the file.
fn escape_net_name(name: &str) -> String {
    name.replace('\\', "\\\\").replace('"', "\\\"")
}

/// The window W-SYNTH-DRC-016 looks in for a ground return via: the stackup's
/// reach, floored at the least distance a ground via can sit from a signal via
/// of the board's widest via pad. The rule applies the same floor.
fn return_via_window_mm(text: &str, board: &PcbBoard) -> f64 {
    let pad_nm = board
        .vias
        .iter()
        .map(|via| via.size_nm)
        .max()
        .unwrap_or(DEFAULT_VIA_SIZE_NM);
    let reach_nm = mm_to_nm(dielectric_reach_mm(text, board.copper_layers().len()));
    nm_to_mm(synth_drc::return_via_window_nm(reach_nm, pad_nm))
}

/// How far from a signal via W-SYNTH-DRC-016 looks for a ground via, along either
/// axis: the thickest dielectric in the board's stackup, as the rule takes it.
/// A board with no stackup gets the rule's own window on a 1.6 mm board.
fn dielectric_reach_mm(text: &str, copper_layers: usize) -> f64 {
    fn block_end(text: &str) -> usize {
        let mut depth = 0_i32;
        for (index, byte) in text.bytes().enumerate() {
            match byte {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return index + 1;
                    }
                }
                _ => {}
            }
        }
        text.len()
    }
    let Some(start) = text.find("(stackup") else {
        return default_reach_mm(copper_layers);
    };
    let stackup = &text[start..start + block_end(&text[start..])];
    let mut dielectrics = Vec::new();
    let mut rest = stackup;
    while let Some(index) = rest.find("(layer ") {
        let layer = &rest[index..index + block_end(&rest[index..])];
        let dielectric = layer.contains("dielectric")
            || layer.contains("(type \"core\")")
            || layer.contains("(type \"prepreg\")");
        if dielectric && let Some(at) = layer.find("(thickness ") {
            let number: String = layer[at + "(thickness ".len()..]
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect();
            if let Ok(value) = number.parse::<f64>() {
                dielectrics.push(value);
            }
        }
        rest = &rest[index + layer.len().max(1)..];
    }
    // The rule reads each copper layer's height: the one dielectric beside an
    // outer layer, the mean of the two around an inner layer.
    let mut thickest = 0.0_f64;
    for (index, below) in dielectrics.iter().enumerate() {
        let above = if index == 0 {
            None
        } else {
            dielectrics.get(index - 1)
        };
        thickest = thickest.max(above.map_or(*below, |above| (above + below) / 2.0));
    }
    if let Some(last) = dielectrics.last() {
        thickest = thickest.max(*last);
    }
    if thickest > 0.0 {
        thickest
    } else {
        default_reach_mm(copper_layers)
    }
}

/// The window of the default stackup for a board of `copper_layers`, as the
/// rule computes it for a board that declares none.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn default_reach_mm(copper_layers: usize) -> f64 {
    let thickest = synth_geometry::StackupProfile::default_for_layers(copper_layers as u32)
        .layers
        .iter()
        .map(|geometry| geometry.dielectric_height.to_mm())
        .fold(0.0_f64, f64::max);
    if thickest > 0.0 {
        thickest
    } else {
        DEFAULT_REACH_MM
    }
}

/// The ground vias that give every layer change a return path, for a board whose
/// fill is `board`'s, with `planned` vias about to be added.
///
/// Return current follows the signal's reference plane, and a signal via
/// interrupts it, so the return has to jump layers too. W-SYNTH-DRC-016 flags a
/// via of any net that is not ground, and that has a net, with no ground via
/// within `reach_mm` along either axis; this adds one for each, at the nearest
/// point that lies inside the ground pour on the first and last layers and clears
/// every pad, via and foreign track on every layer. A net named for ground is
/// ground by the DRC's own rule, so `VSSA` is. A via with no net is not seen by
/// the rule and is not given a return. A new via counts for the signal vias after
/// it, so neighbours share one.
#[must_use]
pub fn stitch_vias(board: &PcbBoard, reach_mm: f64, planned: &[TieVia]) -> Vec<TieVia> {
    stitch(
        board,
        reach_mm,
        planned,
        &Ground::default(),
        &ViaDeclarations::new(),
    )
    .vias
}

/// The corners of the box that holds every region of the fill on a layer.
type Bounds = ((f64, f64), (f64, f64));

fn fill_bounds(regions: &[Region], layer: &str) -> Bounds {
    let (mut lo, mut hi) = ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN));
    for r in regions.iter().filter(|r| r.layer == layer) {
        lo = (lo.0.min(r.min.0), lo.1.min(r.min.1));
        hi = (hi.0.max(r.max.0), hi.1.max(r.max.1));
    }
    (lo, hi)
}

/// Whether a via of `radius` at `p` has ground fill under it on `layer`: its centre
/// is inside the fill, and its land stays inside the extent of the copper, which
/// is the board edge inset by its own clearance. The land may reach into the
/// clearance the fill keeps from foreign copper: the fill stands off by the zone's
/// clearance, the board's class clearance is smaller, and the keep-out holds the
/// via to that gap; the zone is refilled around the via. The bounds of the fill on
/// `layer` are given, so a search over thousands of points does not rescan the
/// regions for each.
fn pour_room_within(
    regions: &[Region],
    layer: &str,
    (lo, hi): Bounds,
    p: (f64, f64),
    radius: f64,
) -> bool {
    let here = || regions.iter().filter(|r| r.layer == layer);
    let reach = radius + EDGE_SLACK_MM - EPS;
    p.0 - lo.0 >= reach
        && p.1 - lo.1 >= reach
        && hi.0 - p.0 >= reach
        && hi.1 - p.1 >= reach
        && here().any(|r| r.contains(p) && r.edge_distance(p) >= EDGE_SLACK_MM - EPS)
}

/// Whether a via land of `radius` at `p` stays `edge_gap` off every `Edge.Cuts`
/// segment of the board, a notch or a cutout in the outline included. The fill's
/// own extent holds a via off the outer edge only; a wall of the outline inside
/// it counts as a gap in the fill unless the outline itself is checked, and the
/// board's copper to edge rule, not the slack, is the distance it keeps.
fn clear_of_outline(board: &PcbBoard, p: (f64, f64), radius: f64, edge_gap: f64) -> bool {
    board.edge_cuts.iter().all(|(a, b)| {
        point_segment(p, (a.x_mm(), a.y_mm()), (b.x_mm(), b.y_mm())) >= radius + edge_gap - EPS
    })
}

#[allow(clippy::too_many_lines)]
fn stitch(
    board: &PcbBoard,
    reach_mm: f64,
    planned: &[TieVia],
    ground_nets: &Ground,
    declared: &ViaDeclarations,
) -> Stitched {
    let none = || Stitched {
        vias: Vec::new(),
        advisory: Vec::new(),
        returns: Vec::new(),
    };
    let pours = pours(board);
    let Some((net, regions)) = pours
        .iter()
        .filter(|(net, _)| ground_nets.is_ground(net))
        .max_by(|a, b| {
            let area = |r: &Vec<Region>| r.iter().map(|x| x.area).sum::<f64>();
            area(a.1)
                .partial_cmp(&area(b.1))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
    else {
        return none();
    };
    let net_of_via = |via: &crate::pcb_read::Via| net_of(board, via.net, via.net_name.as_ref());
    let is_ground =
        |via: &crate::pcb_read::Via| net_of_via(via).is_some_and(|n| ground_nets.is_ground(&n));

    let sizes: Vec<(i64, i64)> = board
        .vias
        .iter()
        .filter(|via| is_ground(via))
        .map(|via| (via.size_nm, via.drill_nm))
        .collect();
    let (size_nm, drill_nm) = usual_via(&sizes, (DEFAULT_VIA_SIZE_NM, DEFAULT_VIA_DRILL_NM));
    let need = nm_to_mm(size_nm) / 2.0 + EDGE_SLACK_MM;
    let radius = nm_to_mm(size_nm) / 2.0;
    let mut ground: Vec<(f64, f64)> = board
        .vias
        .iter()
        .filter(|via| is_ground(via))
        .map(|via| (via.at.x_mm(), via.at.y_mm()))
        .collect();
    ground.extend(planned.iter().map(|via| (via.at.x_mm(), via.at.y_mm())));

    let copper = board.copper_layers();
    if copper.len() < 2 {
        return none();
    }
    let silk_gap = synth_drc::ManufacturerProfile::for_layers(
        &ground_nets.manufacturer,
        u32::try_from(copper.len()).unwrap_or(u32::MAX),
    )
    .min_silk_to_hole_nm;
    let clear_ink = |p: (f64, f64), drill| {
        synth_drc::dfm::via_clears_silk(
            board,
            Point::new(mm_to_nm(p.0), mm_to_nm(p.1)),
            drill,
            silk_gap,
        )
    };
    let first = &copper[0];
    // Each layer's fill bounds are read once, not for every point searched.
    let bounds: Vec<(&String, Bounds)> = copper
        .iter()
        .map(|layer| (layer, fill_bounds(regions, layer)))
        .collect();
    let room = |layer: &str, p: (f64, f64)| {
        bounds
            .iter()
            .find(|(l, _)| l.as_str() == layer)
            .is_some_and(|(_, b)| pour_room_within(regions, layer, *b, p, need - EDGE_SLACK_MM))
    };
    // A return via carries the return current from one ground plane to another, so
    // it needs ground copper on two layers, whichever they are. Under a ball grid
    // the outer layer is all pads and holds no pour, while the inner planes do.
    let room_both = |p: (f64, f64)| {
        clear_of_outline(board, p, radius, declared.edge_gap_mm())
            && copper.iter().filter(|layer| room(layer, p)).count() >= 2
    };
    // Built once: the signal vias and the keep-out do not change over the loop.
    let keepout = Keepout::from_board(board, net, declared.return_gap_mm(size_nm, drill_nm));
    let signals: Vec<(f64, f64, String)> = board
        .vias
        .iter()
        .filter(|via| !is_ground(via))
        .filter_map(|via| Some((via.at.x_mm(), via.at.y_mm(), net_of_via(via)?)))
        .collect();

    let apart = nm_to_mm(size_nm) + keepout.gap_mm;
    // Where the process fills and caps a via in a pad, a pad of the ground net
    // that holds the via's land is a place for a return via too.
    let in_pad = ground_nets.in_pad_via.unwrap_or((size_nm, drill_nm));
    // The in-pad via has its own ring, so its own gap and spacing: the usual
    // via's would leave its hole too near foreign copper, or turn away a ground
    // ball at the grid's pitch that would fit.
    let in_pad_gap = declared.return_gap_mm(in_pad.0, in_pad.1);
    let in_pad_apart = nm_to_mm(in_pad.0) + in_pad_gap;
    let in_pad_keepout = Keepout::from_board_in_pad(board, net, in_pad_gap);
    let last = &copper[copper.len() - 1];
    let ground_pads = ground_nets.in_pad_via.map_or_else(Vec::new, |(land, _)| {
        ground_pad_spots(
            board,
            net,
            [first, last],
            &ground_nets.underpad,
            nm_to_mm(land),
        )
    });
    // A via in a ground pad joins a plane only where a layer other than the pad's
    // own holds ground fill under it.
    let filled_under = |pad: &GroundPad| {
        clear_ink(pad.at, in_pad.1)
            && copper
                .iter()
                .any(|layer| !pad.layers.contains(layer) && room(layer, pad.at))
    };
    let fine_pads = fine_pitch_pads(board);
    let compact_gap = declared.clearance_mm.unwrap_or(COMPACT_GAP_MM);
    let compact_keepout = Keepout::from_board(board, net, compact_gap);
    let (compact_size, compact_drill) = declared.compact_via();
    let compact_apart = nm_to_mm(compact_size) + compact_gap;
    let mut out = Vec::new();
    let mut offsets_by_window: HashMap<u64, Vec<(f64, f64)>> = HashMap::new();
    let mut advisory = Vec::new();
    let mut returns = Vec::new();
    for &(vx, vy, ref signal_net) in &signals {
        // A net the design declares slow has no fast edge to return, so it is not
        // given a via, and the DRC pass still lists its layer change as
        // W-SYNTH-DRC-016. The search is skipped: a via added for it would take
        // room from the nets that need one and spend the limited rounds.
        if !ground_nets.needs_return(signal_net) {
            continue;
        }
        let (reach_mm, window) = ground_nets.reach_and_window(signal_net, reach_mm);
        // Match W-SYNTH-DRC-016 at the inclusive boundary. Subtracting
        // millimetres can turn 18.80 - 17.27 into a value just above 1.53.
        let limit_nm = mm_to_nm(reach_mm);
        if ground.iter().any(|g| {
            mm_to_nm((g.0 - vx).abs()) <= limit_nm && mm_to_nm((g.1 - vy).abs()) <= limit_nm
        }) {
            continue;
        }
        let offsets = offsets_by_window
            .entry(window.to_bits())
            .or_insert_with(|| return_offsets(window));
        let usual = nearest_return_spot(
            (vx, vy),
            offsets,
            apart,
            &ground,
            &|p| room_both(p) && clear_ink(p, drill_nm),
            &keepout,
            radius,
        )
        .map(|p| (p, size_nm, drill_nm));
        let compact = || {
            if size_nm <= compact_size {
                return None;
            }
            nearest_return_spot(
                (vx, vy),
                offsets,
                compact_apart,
                &ground,
                &|p| room_both(p) && clear_ink(p, compact_drill),
                &compact_keepout,
                nm_to_mm(compact_size) / 2.0,
            )
            .map(|p| (p, compact_size, compact_drill))
        };
        // A free spot first; with none, a ground pad within reach takes the via
        // in the pad, the way the process fills and caps one. The compact via
        // comes last, so a board where in-pad applies behaves as before.
        let in_pad_spot = || {
            let spots = (&ground[..], &ground_pads[..]);
            in_pad_spot(
                (vx, vy),
                (window, in_pad_apart),
                spots,
                &in_pad_keepout,
                &filled_under,
                in_pad,
            )
            .map(|p| (p, in_pad.0, in_pad.1))
        };
        let spot = usual.or_else(in_pad_spot).or_else(compact);
        if let Some((p, size, drill)) = spot {
            ground.push(p);
            returns.push(SignalReturn {
                index: out.len(),
                signal_net: signal_net.clone(),
                at_nm: (mm_to_nm(vx), mm_to_nm(vy)),
            });
            out.push(tie_via_at(net, p, size, drill));
        } else if ground_nets.fine_pitch_advisory && in_fine_pitch_breakout(&fine_pads, vx, vy) {
            advisory.push(format!(
                "net {signal_net} changes layers at ({vx:.2}, {vy:.2}) mm in a fine-pitch pad breakout with no ground return via within {reach_mm:.2} mm and no spot in the {net} pour for one; the pads leave no room, so the loop is left as an advisory for the signal-integrity review"
            ));
        } else {
            advisory.push(format!(
                "net {signal_net} changes layers at ({vx:.2}, {vy:.2}) mm with no ground return via within {reach_mm:.2} mm and no spot in the {net} pour for one; the loop is left as an advisory for the signal-integrity review"
            ));
        }
    }

    // A ground pad that the outer pour joins still needs a short way down to the
    // plane. The signals go first, since their window is the smaller, and a via
    // placed for one serves the pads round it.
    let inner_plane = copper[1..copper.len() - 1]
        .iter()
        .any(|layer| regions.iter().any(|r| &r.layer == layer));
    if inner_plane {
        let own_pads: Vec<(String, &crate::pcb_read::Pad)> = board
            .footprints
            .iter()
            .flat_map(|f| {
                f.pads
                    .iter()
                    .map(move |pad| (format!("{}.{}", f.reference, pad.number), pad))
            })
            .filter(|(_, pad)| {
                net_of(board, pad.net, pad.net_name.as_ref()).as_deref() == Some(net.as_str())
            })
            .collect();
        // A plated pin reaches the plane as a via does.
        let pins: Vec<PadBox> = own_pads
            .iter()
            .filter(|(_, pad)| pad.kind == "thru_hole")
            .map(|(_, pad)| PadBox::new(pad))
            .collect();
        // A pad's via has the whole reach to choose from, so it keeps the usual gap
        // where it can and the board's own minimum only where it must.
        let roomy_keepout = Keepout::from_board(board, net, declared.gap_mm());
        let roomy_apart = nm_to_mm(size_nm) + roomy_keepout.gap_mm;
        let lands: Vec<PadBox> = own_pads
            .iter()
            .filter(|(_, pad)| pad.kind == "smd")
            .map(|(_, pad)| PadBox::copper(pad))
            .collect();
        let mut far = Vec::new();
        for (name, pad) in own_pads.iter().filter(|(_, pad)| pad.kind == "smd") {
            let land = PadBox::copper(pad);
            let near = |p: (f64, f64)| land.distance(p) <= GROUND_PAD_REACH_MM + EPS;
            // Only the pour that meets the pad on its own layer joins a via to it.
            let pour: Vec<&Region> = regions
                .iter()
                .filter(|r| pad.layers.contains(&r.layer) && r.touches_pad(&land))
                .collect();
            let via_in_pour = |p: (f64, f64)| pour.iter().any(|r| r.contains(p));
            // Distance alone does not mean the pad reaches a nearby via: its
            // annular land (or the plated pin's copper) must join this pad's pour.
            let existing_via_serves = board.vias.iter().filter(|via| is_ground(via)).any(|via| {
                let at = (via.at.x_mm(), via.at.y_mm());
                near(at)
                    && pour
                        .iter()
                        .any(|r| r.touches_disc(at, nm_to_mm(via.size_nm) / 2.0))
            });
            let planned_via_serves = ground.iter().any(|g| near(*g) && via_in_pour(*g));
            let pin_serves = pins
                .iter()
                .any(|pin| near(pin.at) && pour.iter().any(|r| r.touches_pad(pin)));
            if existing_via_serves || planned_via_serves || pin_serves {
                continue;
            }
            let joined = |p: (f64, f64)| near(p) && pour.iter().any(|r| r.contains(p));
            let window = land.half.0.hypot(land.half.1) + GROUND_PAD_REACH_MM;
            // The spot that serves the most pads still waiting comes first, and the
            // nearest of equals, so a cluster of parts takes few vias.
            let waiting: Vec<&PadBox> = lands
                .iter()
                .filter(|other| {
                    let served = |at| other.distance(at) <= GROUND_PAD_REACH_MM + EPS;
                    !ground.iter().any(|g| served(*g)) && !pins.iter().any(|pin| served(pin.at))
                })
                .collect();
            let mut offsets: Vec<(f64, f64)> = offsets_by_window
                .entry(window.to_bits())
                .or_insert_with(|| return_offsets(window))
                .iter()
                .copied()
                .filter(|o| joined((land.at.0 + o.0, land.at.1 + o.1)))
                .collect();
            offsets.sort_by_cached_key(|o| {
                let p = (land.at.0 + o.0, land.at.1 + o.1);
                std::cmp::Reverse(
                    waiting
                        .iter()
                        .filter(|other| other.distance(p) <= GROUND_PAD_REACH_MM + EPS)
                        .count(),
                )
            });
            let usual = [(&roomy_keepout, roomy_apart), (&keepout, apart)]
                .into_iter()
                .find_map(|(keepout, apart)| {
                    nearest_return_spot(
                        land.at,
                        &offsets,
                        apart,
                        &ground,
                        &|p| room_both(p) && clear_ink(p, drill_nm),
                        keepout,
                        radius,
                    )
                })
                .map(|p| (p, size_nm, drill_nm));
            let compact = || {
                if size_nm <= compact_size {
                    return None;
                }
                nearest_return_spot(
                    land.at,
                    &offsets,
                    compact_apart,
                    &ground,
                    &|p| room_both(p) && clear_ink(p, compact_drill),
                    &compact_keepout,
                    nm_to_mm(compact_size) / 2.0,
                )
                .map(|p| (p, compact_size, compact_drill))
            };
            // Under a ball grid there is no pour beside the pad: the ball itself
            // takes the via, where its component declares the under-pad escape.
            let in_own_pad = || {
                let at = (pad.at.x_mm(), pad.at.y_mm());
                ground_pads
                    .iter()
                    .filter(|spot| spot.at == at && filled_under(spot))
                    .filter(|_| {
                        ground
                            .iter()
                            .all(|g| (g.0 - at.0).hypot(g.1 - at.1) >= in_pad_apart)
                    })
                    .any(|_| in_pad_keepout.clear(at, nm_to_mm(in_pad.0) / 2.0))
                    .then_some((at, in_pad.0, in_pad.1))
            };
            if let Some((p, size, drill)) = usual.or_else(compact).or_else(in_own_pad) {
                ground.push(p);
                out.push(tie_via_at(net, p, size, drill));
            } else {
                far.push(name.as_str());
            }
        }
        if !far.is_empty() {
            advisory.push(format!(
                "{} pad(s) of net {net} have no ground via within {GROUND_PAD_REACH_MM:.2} mm and no spot in the pour for one, so their current takes a long way to the plane: {}",
                far.len(),
                far.join(", ")
            ));
        }
    }
    Stitched {
        vias: out,
        advisory,
        returns,
    }
}

/// A ground pad that can take a return via: where it is and the copper layers
/// it is on.
struct GroundPad {
    at: (f64, f64),
    layers: Vec<String>,
}

/// The pads of `net`, in components that declare an under-pad escape, on either
/// outer layer, `outer`, that hold a via land of `land_mm`. A through via reaches either side, so a ball grid on
/// the back is as good a place for a return via as one on the front.
fn ground_pad_spots(
    board: &PcbBoard,
    net: &str,
    outer: [&String; 2],
    underpad: &BTreeSet<String>,
    land_mm: f64,
) -> Vec<GroundPad> {
    board
        .footprints
        .iter()
        .filter(|footprint| underpad.contains(&footprint.reference))
        .flat_map(|footprint| &footprint.pads)
        .filter(|pad| {
            net_of(board, pad.net, pad.net_name.as_ref()).as_deref() == Some(net)
                && pad.layers.iter().any(|l| outer.contains(&l))
                && nm_to_mm(pad.size_nm.0.min(pad.size_nm.1)) >= land_mm
        })
        .map(|pad| GroundPad {
            at: (pad.at.x_mm(), pad.at.y_mm()),
            layers: pad.layers.clone(),
        })
        .collect()
}

/// A via of `net` at `p`, in millimetres.
fn tie_via_at(net: &str, p: (f64, f64), size_nm: i64, drill_nm: i64) -> TieVia {
    TieVia {
        net: net.to_string(),
        at: Point::new(mm_to_nm(p.0), mm_to_nm(p.1)),
        size_nm,
        drill_nm,
    }
}

/// Points on the board, in millimetres.
type Spots<'a> = &'a [(f64, f64)];

/// The ground pad nearest the signal via `from`, within `window`, that takes a
/// via of `in_pad` size: clear of the ground vias, and of every foreign pad,
/// track and via, and with ground fill under it on a layer other than its own, so
/// the via joins a plane there.
fn in_pad_spot(
    from: (f64, f64),
    (window, apart): (f64, f64),
    (ground, pads): (Spots<'_>, &[GroundPad]),
    keepout: &Keepout,
    filled: &dyn Fn(&GroundPad) -> bool,
    in_pad: (i64, i64),
) -> Option<(f64, f64)> {
    let radius = nm_to_mm(in_pad.0) / 2.0;
    pads.iter()
        .filter(|pad| filled(pad))
        .map(|pad| pad.at)
        .filter(|p| (p.0 - from.0).abs() <= window && (p.1 - from.1).abs() <= window)
        .filter(|p| (p.0 - from.0).hypot(p.1 - from.1) >= apart)
        .filter(|p| ground.iter().all(|g| (g.0 - p.0).hypot(g.1 - p.1) >= apart))
        .filter(|p| keepout.clear(*p, radius))
        .min_by(|a, b| {
            let da = (a.0 - from.0).hypot(a.1 - from.1);
            let db = (b.0 - from.0).hypot(b.1 - from.1);
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })
}

/// Whether a signal via at (`vx`, `vy`) is within breakout reach of a fine-pitch pad.
fn in_fine_pitch_breakout(fine_pads: &[(f64, f64)], vx: f64, vy: f64) -> bool {
    fine_pads
        .iter()
        .any(|p| (p.0 - vx).hypot(p.1 - vy) <= FINE_PITCH_BREAKOUT_MM)
}

/// The centres of the pads on `board` that sit in a fine-pitch row, through-hole
/// and mounting pads included.
fn fine_pitch_pads(board: &PcbBoard) -> Vec<(f64, f64)> {
    let mut fine = Vec::new();
    for footprint in &board.footprints {
        let centres: Vec<(f64, f64)> = footprint
            .pads
            .iter()
            .map(|pad| (pad.at.x_mm(), pad.at.y_mm()))
            .collect();
        for (i, a) in centres.iter().enumerate() {
            let crowded = centres
                .iter()
                .enumerate()
                .any(|(j, b)| j != i && (a.0 - b.0).hypot(a.1 - b.1) <= FINE_PITCH_MM + EPS);
            if crowded {
                fine.push(*a);
            }
        }
    }
    fine
}

/// The point nearest the signal via `from`, on the search grid, that is clear of
/// the ground vias, inside the pour on both outer layers and clear of every
/// obstacle.
fn nearest_return_spot(
    from: (f64, f64),
    offsets: &[(f64, f64)],
    apart: f64,
    ground: &[(f64, f64)],
    room: &dyn Fn((f64, f64)) -> bool,
    keepout: &Keepout,
    radius: f64,
) -> Option<(f64, f64)> {
    offsets
        .iter()
        .map(|&(dx, dy)| (from.0 + dx, from.1 + dy))
        .find(|p| {
            ground.iter().all(|g| (g.0 - p.0).hypot(g.1 - p.1) >= apart)
                && room(*p)
                && keepout.clear(*p, radius)
        })
}

/// The search grid around a signal via, nearest first, for a window of `window`
/// millimetres: the grid, plus the window's own edges, since a via and its
/// return need `apart` between centres, which inside a narrow window is only
/// reached out on the diagonal, past the last whole grid step. The first spot
/// that fits is the answer, and a wide window holds thousands of points, so the
/// list is sorted once per window and shared by every signal via.
fn return_offsets(window: f64) -> Vec<(f64, f64)> {
    let steps = (window / RETURN_STEP_MM).floor() as i32;
    let axis: Vec<f64> = (-steps..=steps)
        .map(|i| f64::from(i) * RETURN_STEP_MM)
        .chain([-window, window])
        .collect();
    let mut offsets: Vec<(f64, f64)> = axis
        .iter()
        .flat_map(|&dx| axis.iter().map(move |&dy| (dx, dy)))
        .collect();
    offsets.sort_by(|a, b| {
        a.0.hypot(a.1)
            .partial_cmp(&b.0.hypot(b.1))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    offsets
}

#[allow(clippy::cast_precision_loss)]
fn nm_to_mm(nm: i64) -> f64 {
    nm as f64 / NM_PER_MM
}

fn mm(nm: i64) -> String {
    let text = format!("{:.4}", nm_to_mm(nm));
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// A stable id, so a rerun writes the same board.
fn uuid_for(via: &TieVia) -> String {
    let hash = |salt: u64| {
        let mut h = 0xcbf2_9ce4_8422_2325_u64 ^ salt;
        for byte in format!("{} {} {}", via.net, via.at.x_nm, via.at.y_nm).bytes() {
            h = (h ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
        h
    };
    let (a, b) = (hash(1), hash(2));
    format!(
        "{:08x}-{:04x}-4{:03x}-8{:03x}-{:012x}",
        a >> 32,
        (a >> 16) & 0xffff,
        a & 0xfff,
        (b >> 48) & 0xfff,
        b & 0xffff_ffff_ffff
    )
}

/// Moves each via that sits in a pad of its own net off that pad, taking the
/// tracks that end at it along, and returns how many it moved.
///
/// The engine puts a via at the edge of a pad now and then, and the release
/// gate refuses a via in a pad. A via that is a few tenths of a millimetre from
/// where it should be is not a reason to give up a board that otherwise routes:
/// the nearest spot that keeps the via's hole off every pad and clear of other
/// copper is found, the via and the track ends that met it move there, and the
/// caller validates the result as it validates any candidate. A via with no
/// such spot is left where it is.
///
/// # Errors
/// Returns why the board could not be read or written.
pub fn move_vias_off_pads(candidate: &Path) -> Result<usize, String> {
    move_vias_off_pads_with(candidate, &BTreeSet::new())
}

/// [`move_vias_off_pads`] for a board that may use via-in-pad: a via in a pad of
/// a component that declares the under-pad escape, `underpad`, is the pad's
/// escape and stays, and a via in any other pad is moved off it, since only that
/// land is sized for the filled and capped via and exempt from the plain ring.
///
/// A declared escape is not a licence to take the whole pad field. W-SYNTH-DRC-016
/// demands a ground return via within its window of every layer change, and on a
/// dense-pitch part the gaps between pads are narrower than that via, so a via
/// in every pad leaves the return vias nowhere to sit and the board blocks
/// (absmach/synth#439). So an in-pad via on a dense-pitch declared component
/// stays only where a return via can still sit beside it within the rule's
/// window; where it cannot, the via prefers a non-pad layer change and is moved
/// off the pad like any other. A sparse part's in-pad vias are never probed and
/// stay as they did, and a grid array whose pads leave no off-pad room keeps its
/// in-pad vias either way.
///
/// # Errors
/// As [`move_vias_off_pads`].
pub fn move_vias_off_component_pads(
    candidate: &Path,
    underpad: &BTreeSet<String>,
) -> Result<usize, String> {
    move_vias_off_pads_with(candidate, underpad)
}

/// The in-pad budget for one candidate: whether a via in a pad of a declared
/// under-pad component may stay, judged by whether the ground return via
/// W-SYNTH-DRC-016 will demand for that layer change has somewhere to sit
/// within the rule's window.
///
/// The probe searches the same offsets, at the same spacing and with the same
/// clearance the return-via stitcher will use, so a kept in-pad via is one whose
/// return the stitcher can place — the one thing the probe cannot see is the
/// pour itself, which does not exist until the fill runs after this pass. A
/// missing pour blocks the board later for its own reason, the same as it would
/// have without the budget.
struct ReturnBudget {
    /// The return via the probe reserves room for: the size the stitcher will
    /// give it, so the probe's arithmetic is the stitcher's.
    size_nm: i64,
    keepout: Keepout,
    /// Offsets searched around a signal via, nearest first, one per window.
    offsets: Vec<(f64, f64)>,
    /// Return-via spots the budget has already promised to kept in-pad vias.
    /// Later probes keep off them, so the promises do not collide.
    reserved: Vec<(f64, f64)>,
    /// Copper-to-board-edge gap the return via keeps.
    edge_gap_mm: f64,
    /// The board's outline, as `(start, end)` millimetre segments, so the probe
    /// can hold a spot off the edge the way the stitcher's own check does.
    edge_cuts: Vec<((f64, f64), (f64, f64))>,
}

impl ReturnBudget {
    /// The budget for `candidate`, read from the board and the project beside
    /// it. `None` when the board names no return-via window at all, which the
    /// window computation never does in practice; a `None` budget leaves every
    /// in-pad via where it is, the pre-budget behaviour.
    fn read(candidate: &Path, board: &PcbBoard, text: &str) -> Option<Self> {
        let declared = declared_vias(candidate, board);
        let ground_sizes: Vec<(i64, i64)> = board
            .vias
            .iter()
            .filter(|via| {
                net_of(board, via.net, via.net_name.as_ref())
                    .is_some_and(|net| synth_drc::is_ground_name(&net))
            })
            .map(|via| (via.size_nm, via.drill_nm))
            .collect();
        let (size_nm, drill_nm) =
            usual_via(&ground_sizes, (DEFAULT_VIA_SIZE_NM, DEFAULT_VIA_DRILL_NM));
        let reach_mm = return_via_window_mm(text, board);
        let window = reach_mm - REACH_MARGIN_MM;
        if window <= 0.0 {
            return None;
        }
        Some(Self {
            size_nm,
            // The ground net is named after the vias are known, so the probe
            // keeps every pad as an obstacle: a return via beside a dense pad
            // field fits in the gaps, not on the pads. That is stricter than
            // the stitcher, which may yet take a declared ground pad —
            // strictness here only moves a via it need not have.
            keepout: Keepout::from_board(board, "", declared.return_gap_mm(size_nm, drill_nm)),
            offsets: return_offsets(window),
            reserved: Vec::new(),
            edge_gap_mm: declared.edge_gap_mm(),
            edge_cuts: board
                .edge_cuts
                .iter()
                .map(|(a, b)| ((a.x_mm(), a.y_mm()), (b.x_mm(), b.y_mm())))
                .collect(),
        })
    }

    /// The pitch under which a footprint is dense for the return-via window:
    /// the least centre-to-centre spacing at which a return via of the probe's
    /// own geometry still fits between two adjacent pads. Below it the gaps
    /// cannot hold one, so every in-pad via competes for the space around the
    /// field and the budget applies.
    fn dense_pitch_nm(&self) -> i64 {
        self.size_nm + 2 * synth_drc::RETURN_VIA_CLEARANCE_NM
    }

    /// The least centre-to-centre pad spacing of `footprint`.
    fn min_pitch_mm(footprint: &crate::pcb_read::Footprint) -> Option<f64> {
        let centres: Vec<(f64, f64)> = footprint
            .pads
            .iter()
            .map(|pad| (pad.at.x_mm(), pad.at.y_mm()))
            .collect();
        let mut best: Option<f64> = None;
        for (i, a) in centres.iter().enumerate() {
            for b in centres.iter().skip(i + 1) {
                let distance = (a.0 - b.0).hypot(a.1 - b.1);
                if distance < COINCIDENT_PAD_MM {
                    // The same electrical pin modelled twice is one pad.
                    continue;
                }
                best = Some(match best {
                    Some(best) => best.min(distance),
                    None => distance,
                });
            }
        }
        best
    }

    /// Whether a return via for a layer change at `from` has a spot within the
    /// window, clear of every pad, track and via, of the vias this pass has
    /// moved, of the outline, and of the spots already reserved. When it does,
    /// the spot is reserved and the in-pad via may stay.
    fn reserve(&mut self, from: (f64, f64), taken: &[((f64, f64), f64)]) -> bool {
        let radius = nm_to_mm(self.size_nm) / 2.0;
        let gap = self.keepout.gap_mm;
        let apart = nm_to_mm(self.size_nm) + gap;
        let spot =
            self.offsets
                .iter()
                .map(|&(dx, dy)| (from.0 + dx, from.1 + dy))
                .find(|&p| {
                    self.keepout.clear(p, radius)
                        && self.edge_cuts.iter().all(|(a, b)| {
                            point_segment(p, *a, *b) >= radius + self.edge_gap_mm - EPS
                        })
                        && taken.iter().all(|(at, other)| {
                            (at.0 - p.0).hypot(at.1 - p.1) >= radius + other + gap - EPS
                        })
                        && self
                            .reserved
                            .iter()
                            .all(|at| (at.0 - p.0).hypot(at.1 - p.1) >= apart - EPS)
                });
        match spot {
            Some(p) => {
                self.reserved.push(p);
                true
            }
            None => false,
        }
    }
}

/// Pad centres closer than this are coincident, not a pitch: a footprint models
/// the same electrical pin twice, and the duplicate is one pad.
const COINCIDENT_PAD_MM: f64 = 0.05;

#[allow(clippy::cast_precision_loss, clippy::too_many_lines)]
fn move_vias_off_pads_with(candidate: &Path, spare: &BTreeSet<String>) -> Result<usize, String> {
    let text = std::fs::read_to_string(candidate)
        .map_err(|e| format!("could not read {}: {e}", candidate.display()))?;
    let board = PcbBoard::parse(&text).map_err(|e| e.to_string())?;
    let mut out = text.clone();
    let mut moved = 0;
    let mut taken: Vec<((f64, f64), f64)> = Vec::new();
    // The tracks this pass has added, which the board parsed at the start does
    // not hold: a stub to a moved via, and the far end of a track taken along.
    let mut added: Vec<AddedTrack> = Vec::new();
    // The return-via budget for declared under-pad components: dense-pitch parts
    // keep an in-pad via only where the return via the rule demands for it has
    // somewhere to sit. Every spare footprint's pitch is read once, here, so the
    // per-via decision below is a lookup.
    let mut budget = ReturnBudget::read(candidate, &board, &text);
    let dense_pitch = budget
        .as_ref()
        .map_or(i64::MAX, ReturnBudget::dense_pitch_nm);
    let pitches: BTreeMap<String, i64> = board
        .footprints
        .iter()
        .filter_map(|footprint| {
            ReturnBudget::min_pitch_mm(footprint)
                .map(|pitch| (footprint.reference.clone(), (pitch * NM_PER_MM) as i64))
        })
        .collect();
    // The board's own via floors: a via that leaves its pad is no longer a filled
    // and capped via-in-pad, so it takes the size the fab asks of an ordinary via.
    let floors = declared_via_floors(candidate);
    for via in &board.vias {
        let Some(net) = net_of(&board, via.net, via.net_name.as_ref()) else {
            continue;
        };
        let host = board.pads().find(|pad| {
            pad.net == via.net
                && (pad.kind == "thru_hole" || pad.layers.iter().any(|l| via.layers.contains(l)))
                && pad.signed_distance_nm(via.at) <= (via.drill_nm / 2) as f64
        });
        let Some(host) = host else {
            continue;
        };
        if spare.contains(&host.footprint) {
            // A ground via in a pad is a return via itself, not a layer change
            // that needs one, so it is never budgeted. A declared under-pad
            // escape keeps it, unless the part is dense enough that the escape
            // starves the return-via window and the budget finds no room: then
            // the via prefers a non-pad layer change and moves like any other.
            let ground = synth_drc::is_ground_name(&net);
            let dense = !ground
                && pitches
                    .get(&host.footprint)
                    .is_some_and(|&pitch| pitch < dense_pitch);
            let keep = !dense
                || budget
                    .as_mut()
                    .is_some_and(|b| b.reserve((via.at.x_mm(), via.at.y_mm()), &taken));
            if keep {
                continue;
            }
        }
        // A surface pad whose only link was the via keeps one: a short track from
        // the pad's centre to where the via goes.
        let stub_layer = stub_layer_of(host, via);
        let pad_centre = (host.at.x_mm(), host.at.y_mm());
        let stub_keepout = Keepout::from_board_in_pad(&board, &net, VIA_GAP_MM);
        let from = (via.at.x_mm(), via.at.y_mm());
        let from_radius = nm_to_mm(via.size_nm) / 2.0;
        let moved_size_nm = moved_via_size_nm(via.size_nm, via.drill_nm, &floors);
        let radius = nm_to_mm(moved_size_nm) / 2.0;
        // A track of the net on any layer that meets the via's copper but not its
        // centre would be left behind by a move: the via stays.
        if touched_off_centre(&board, &net, from, from_radius) {
            continue;
        }
        let keepout = Keepout::from_board(&board, &net, VIA_GAP_MM);
        let attached: Vec<&crate::pcb_read::Segment> = board
            .segments
            .iter()
            .filter(|segment| {
                net_of(&board, segment.net, segment.net_name.as_ref()).as_deref() == Some(&net)
                    && via.layers.contains(&segment.layer)
                    && (near(segment.start, from) || near(segment.end, from))
            })
            .collect();
        let others: Vec<((f64, f64), f64)> = taken.clone();
        // Spots the return-via budget reserved for in-pad vias that stay: a
        // moved via must not take the spot another via's return is promised.
        let reserved: Vec<(f64, f64)> = budget
            .as_ref()
            .map_or_else(Vec::new, |b| b.reserved.clone());
        let return_radius = budget.as_ref().map_or(0.0, |b| nm_to_mm(b.size_nm) / 2.0);
        let gap_of = budget.as_ref().map_or(VIA_GAP_MM, |b| b.keepout.gap_mm);
        // A via moved earlier in the pass is not in the parsed board where it now
        // sits, so a track must keep off it as it keeps off any via.
        let moved_clear = |q: (f64, f64), need: f64| {
            others
                .iter()
                .all(|(at, r)| (at.0 - q.0).hypot(at.1 - q.1) >= need + r - EPS)
        };
        let earlier =
            |q: (f64, f64), need: f64| added.iter().all(|track| track.clear_of(&net, q, need));
        let Some(to) = nearest_free_spot(from, radius, &keepout, &others, |p| {
            let stub_clear = stub_layer.is_none()
                || (0..=8_u32).all(|i| {
                    let t = f64::from(i) / 8.0;
                    let at = (
                        pad_centre.0 + (p.0 - pad_centre.0) * t,
                        pad_centre.1 + (p.1 - pad_centre.1) * t,
                    );
                    stub_keepout.track_clear(at, STUB_WIDTH_MM / 2.0, from)
                        && moved_clear(at, STUB_WIDTH_MM / 2.0 + TRACK_GAP_MM)
                        && earlier(at, STUB_WIDTH_MM / 2.0 + TRACK_GAP_MM)
                });
            earlier(p, radius + VIA_GAP_MM)
                && reserved.iter().all(|at| {
                    (at.0 - p.0).hypot(at.1 - p.1) >= radius + return_radius + gap_of - EPS
                })
                && stub_clear
                && attached.iter().all(|segment| {
                    let far = if near(segment.start, from) {
                        segment.end
                    } else {
                        segment.start
                    };
                    let far = (far.x_mm(), far.y_mm());
                    // The track from where it was to the new spot must also be clear.
                    let half = nm_to_mm(segment.width_nm) / 2.0;
                    let steps = 8_u32;
                    (0..=steps).all(|i| {
                        let t = f64::from(i) / f64::from(steps);
                        let at = (far.0 + (p.0 - far.0) * t, far.1 + (p.1 - far.1) * t);
                        keepout.track_clear(at, half, from)
                            && moved_clear(at, half + TRACK_GAP_MM)
                            && earlier(at, half + TRACK_GAP_MM)
                    })
                })
        }) else {
            // A nearby via can land on a different island of the same
            // pour. Without refilling and checking connectivity we cannot
            // discard this layer change, even if a track reaches the pad.
            let poured = board.zones.iter().any(|zone| {
                net_of(&board, zone.net, zone.net_name.as_ref()).as_deref() == Some(&net)
            });
            let joined_otherwise = stub_layer
                .as_ref()
                .is_none_or(|layer| pad_otherwise_joined(&board, host, via, &net, layer));
            let spare = attached.is_empty()
                && !poured
                && joined_otherwise
                && board.vias.iter().any(|other| {
                    other != via
                        && net_of(&board, other.net, other.net_name.as_ref()).as_deref()
                            == Some(&net)
                        && (other.at.x_mm() - from.0).hypot(other.at.y_mm() - from.1) < 3.0
                        && !board.pads().any(|pad| {
                            pad.net == other.net
                                && pad.signed_distance_nm(other.at) <= (other.drill_nm / 2) as f64
                        })
                });
            if spare {
                out = remove_via_in_text(&out, from);
                moved += 1;
            }
            continue;
        };
        out = move_via_in_text(&out, from, to);
        if moved_size_nm != via.size_nm {
            out = resize_via_in_text(&out, to, &mm(moved_size_nm));
        }
        if let Some(layer) = &stub_layer {
            out = add_stub(&out, &board, &net, layer, pad_centre, to);
            added.push(AddedTrack::new(&net, pad_centre, to, STUB_WIDTH_MM / 2.0));
        }
        for segment in &attached {
            let far = if near(segment.start, from) {
                segment.end
            } else {
                segment.start
            };
            added.push(AddedTrack::new(
                &net,
                (far.x_mm(), far.y_mm()),
                to,
                nm_to_mm(segment.width_nm) / 2.0,
            ));
        }
        taken.push((to, radius));
        moved += 1;
    }
    if moved > 0 {
        std::fs::write(candidate, out)
            .map_err(|e| format!("could not write {}: {e}", candidate.display()))?;
    }
    Ok(moved)
}

/// Whether the surface pad `host`, which `via` sits in, is joined to its net by
/// something other than that via: a track of the net on `layer` that ends in the
/// pad away from the via, or another via of the net in the pad.
#[allow(clippy::cast_precision_loss)]
fn pad_otherwise_joined(
    board: &PcbBoard,
    host: &crate::pcb_read::Pad,
    via: &crate::pcb_read::Via,
    net: &str,
    layer: &str,
) -> bool {
    let radius_nm = via.size_nm as f64 / 2.0;
    let own = |code: Option<u32>, name: Option<&String>| {
        net_of(board, code, name).as_deref() == Some(net)
    };
    board.segments.iter().any(|segment| {
        own(segment.net, segment.net_name.as_ref())
            && segment.layer == layer
            && [segment.start, segment.end].iter().any(|end| {
                host.signed_distance_nm(*end) <= (segment.width_nm / 2) as f64
                    && ((end.x_nm - via.at.x_nm) as f64).hypot((end.y_nm - via.at.y_nm) as f64)
                        > radius_nm
            })
    }) || board.vias.iter().any(|other| {
        other != via
            && own(other.net, other.net_name.as_ref())
            && host.signed_distance_nm(other.at) <= (other.drill_nm / 2) as f64
    })
}

/// A track this pass has laid, to be kept clear of by the vias and tracks that
/// move after it.
struct AddedTrack {
    net: String,
    from: (f64, f64),
    to: (f64, f64),
    half: f64,
}

impl AddedTrack {
    fn new(net: &str, from: (f64, f64), to: (f64, f64), half: f64) -> Self {
        Self {
            net: net.to_string(),
            from,
            to,
            half,
        }
    }

    /// Whether a point of `net` that needs `need` mm beside a track's copper is
    /// clear of this one. A track of the same net is no obstacle.
    fn clear_of(&self, net: &str, p: (f64, f64), need: f64) -> bool {
        self.net == net || point_segment(p, self.from, self.to) >= need + self.half - EPS
    }
}

/// The layer a surface pad's stub track runs on: the pad's own layer that the via
/// reaches. A through-hole pad needs none.
fn stub_layer_of(pad: &crate::pcb_read::Pad, via: &crate::pcb_read::Via) -> Option<String> {
    (pad.kind == "smd")
        .then(|| pad.layers.iter().find(|l| via.layers.contains(l)).cloned())
        .flatten()
}

/// Whether a track of `net`, on any layer, ends inside the copper of a via of
/// `radius` at `from` without ending at its centre.
fn touched_off_centre(board: &PcbBoard, net: &str, from: (f64, f64), radius: f64) -> bool {
    board.segments.iter().any(|segment| {
        net_of(board, segment.net, segment.net_name.as_ref()).as_deref() == Some(net)
            && [segment.start, segment.end].iter().any(|end| {
                let gap = (end.x_mm() - from.0).hypot(end.y_mm() - from.1);
                gap >= 0.01 && gap <= radius
            })
    })
}

/// The width of the track that keeps a pad joined to its moved via.
const STUB_WIDTH_MM: f64 = 0.2;

/// `text` with a track of net `net` on `layer` from `from` to `to` added.
fn add_stub(
    text: &str,
    board: &PcbBoard,
    net: &str,
    layer: &str,
    from: (f64, f64),
    to: (f64, f64),
) -> String {
    add_track(text, board, net, layer, from, to, STUB_WIDTH_MM)
}

/// [`add_stub`] with the track's width.
fn add_track(
    text: &str,
    board: &PcbBoard,
    net: &str,
    layer: &str,
    from: (f64, f64),
    to: (f64, f64),
    width_mm: f64,
) -> String {
    let Some(close) = text.rfind(')') else {
        return text.to_string();
    };
    let body_end = text[..close].trim_end().len();
    let token = board
        .nets
        .iter()
        .find(|(_, name)| name.as_str() == net)
        .filter(|_| spells_nets_by_code(text, board))
        .map_or_else(
            || format!("\"{}\"", escape_net_name(net)),
            |(code, _)| code.to_string(),
        );
    let id = uuid_for(&TieVia {
        net: net.to_string(),
        at: Point::new(mm_to_nm(to.0), mm_to_nm(to.1)),
        size_nm: mm_to_nm(width_mm),
        drill_nm: 0,
    });
    let mut out = String::with_capacity(text.len() + 200);
    out.push_str(&text[..body_end]);
    let _ = write!(
        out,
        "\n\t(segment\n\t\t(start {} {})\n\t\t(end {} {})\n\t\t(width {})\n\t\t(layer \"{layer}\")\n\t\t(net {token})\n\t\t(uuid \"{id}\")\n\t)",
        mm(mm_to_nm(from.0)),
        mm(mm_to_nm(from.1)),
        mm(mm_to_nm(to.0)),
        mm(mm_to_nm(to.1)),
        mm(mm_to_nm(width_mm)),
    );
    out.push_str(&text[body_end..]);
    out
}

fn near(p: Point, at: (f64, f64)) -> bool {
    (p.x_mm() - at.0).hypot(p.y_mm() - at.1) < 0.01
}

impl Keepout {
    /// Whether a track of half width `half` passing through `p` keeps clear of
    /// every pad, via and foreign track, other than the via at `ignore`, which is
    /// the one being moved and sits where the track starts.
    fn track_clear(&self, p: (f64, f64), half: f64, ignore: (f64, f64)) -> bool {
        let need = half + TRACK_GAP_MM;
        self.pads
            .iter()
            .all(|pad| pad.copper.distance(p) >= half + TRACK_GAP_MM.max(pad.clearance_mm) - EPS)
            && self
                .tracks
                .iter()
                .all(|(a, b, other)| point_segment(p, *a, *b) >= need + other - EPS)
            && self.vias.iter().all(|(at, other)| {
                (at.0 - ignore.0).hypot(at.1 - ignore.1) < 0.01
                    || (at.0 - p.0).hypot(at.1 - p.1) >= need + other - EPS
            })
    }
}

/// The track-to-copper gap a moved track keeps, a little over the board's
/// usual 0.127 mm minimum.
const TRACK_GAP_MM: f64 = 0.15;

/// The nearest point within a millimetre of `from` where a via of `radius` with a
/// hole of `hole` is clear of everything, and `accept` agrees.
fn nearest_free_spot(
    from: (f64, f64),
    radius: f64,
    keepout: &Keepout,
    taken: &[((f64, f64), f64)],
    accept: impl Fn((f64, f64)) -> bool,
) -> Option<(f64, f64)> {
    for step in 1..=12_u32 {
        let r = f64::from(step) * 0.1;
        for k in 0..24_u32 {
            let angle = f64::from(k) * std::f64::consts::TAU / 24.0;
            let p = (from.0 + r * angle.cos(), from.1 + r * angle.sin());
            if keepout.clear_of_pads_only(p, radius, from)
                && taken.iter().all(|(at, other)| {
                    (at.0 - p.0).hypot(at.1 - p.1) >= radius + other + keepout.gap_mm
                })
                && accept(p)
            {
                return Some(p);
            }
        }
    }
    None
}

impl Keepout {
    /// A via of `radius` at `p` keeps the gap from every pad, foreign track and
    /// via other than the one being moved (which is at the same spot it started
    /// from, so it would never be clear of itself).
    fn clear_of_pads_only(&self, p: (f64, f64), radius: f64, ignore: (f64, f64)) -> bool {
        let need = radius + self.gap_mm;
        self.pads
            .iter()
            .all(|pad| pad.copper.distance(p) >= radius + self.gap_mm.max(pad.clearance_mm) - EPS)
            && self
                .tracks
                .iter()
                .all(|(a, b, half)| point_segment(p, *a, *b) >= need + half - EPS)
            && self.vias.iter().all(|(at, other)| {
                (at.0 - ignore.0).hypot(at.1 - ignore.1) < 0.01
                    || (at.0 - p.0).hypot(at.1 - p.1) >= need + other - EPS
            })
            && self
                .no_via_areas
                .iter()
                .all(|area| !area.contains(p) && area.edge_distance(p) >= radius - EPS)
    }
}

/// `text` with the via at `from`, and the ends of the tracks that meet it, put
/// at `to`.
fn move_via_in_text(text: &str, from: (f64, f64), to: (f64, f64)) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = next_block(rest) {
        out.push_str(&rest[..start]);
        let block = &rest[start..];
        let Some(end) = block_end(block) else {
            out.push_str(block);
            rest = "";
            break;
        };
        let (head, body) = block.split_at(end);
        out.push_str(&rewrite_points(head, from, to));
        rest = body;
    }
    out.push_str(rest);
    out
}

/// The size a via takes once it leaves a pad: at least the board's via diameter
/// floor, and large enough that its ring around the drill meets the annular
/// floor. A land sized for a filled via-in-pad (a 0.35 mm land on a 0.2 mm drill)
/// is exempt from that floor only inside a pad, so a moved via keeps no such land.
/// A board that states no floor leaves the size as it is.
fn moved_via_size_nm(size_nm: i64, drill_nm: i64, floors: &ViaDeclarations) -> i64 {
    if floors.min_via_nm == 0 && floors.min_annular_nm == 0 {
        return size_nm;
    }
    size_nm
        .max(floors.min_via_nm)
        .max(drill_nm + 2 * floors.min_annular_nm)
}

/// Enlarge each via that sits in no pad of its own net and falls short of the
/// board's via floor, to that floor, where the copper around it leaves room.
///
/// The router fans a plane net out between the balls of a fine-pitch array with
/// the filled-via land (0.35 mm on a 0.2 mm drill). That land is exempt from the
/// annular floor only inside a pad of the via's own net; a via in the gap between
/// pads is an ordinary via and a fab judges it by the plain 0.13 mm ring. A via
/// with no room to grow is left, and the release gate reports it.
///
/// # Errors
/// When the board cannot be read, parsed or written.
#[allow(clippy::cast_precision_loss)]
pub fn grow_undersized_vias(candidate: &Path) -> Result<usize, String> {
    let text = std::fs::read_to_string(candidate)
        .map_err(|e| format!("could not read {}: {e}", candidate.display()))?;
    let board = PcbBoard::parse(&text).map_err(|e| e.to_string())?;
    let floors = declared_via_floors(candidate);
    let gap = declared_clearance_mm(candidate).unwrap_or(VIA_GAP_MM);
    let edge_gap = declared_edge_clearance_mm(candidate).unwrap_or(DEFAULT_EDGE_CLEARANCE_MM);
    let mut out = text.clone();
    let mut grown: Vec<((f64, f64), f64)> = Vec::new();
    for via in &board.vias {
        let want_nm = moved_via_size_nm(via.size_nm, via.drill_nm, &floors);
        if want_nm <= via.size_nm {
            continue;
        }
        let Some(net) = net_of(&board, via.net, via.net_name.as_ref()) else {
            continue;
        };
        // Nets are compared by name: a KiCad 10 board writes `(net "GND")` with no
        // code, so every pad and via on it has `net == None`.
        let own_pad = |pad: &crate::pcb_read::Pad| {
            net_of(&board, pad.net, pad.net_name.as_ref()).as_deref() == Some(net.as_str())
        };
        let in_own_pad = board.pads().any(|pad| {
            own_pad(pad)
                && (pad.kind == "thru_hole" || pad.layers.iter().any(|l| via.layers.contains(l)))
                && pad.signed_distance_nm(via.at) <= (via.drill_nm / 2) as f64
        });
        if in_own_pad {
            continue;
        }
        let at = (via.at.x_mm(), via.at.y_mm());
        let radius = nm_to_mm(want_nm) / 2.0;
        let keepout = Keepout::from_board(&board, &net, VIA_GAP_MM);
        // The copper clearance the board asks of any net, not the wider margin the
        // repair passes keep when they place a new via: this via is already here.
        let need = radius + gap;
        let room = board
            .pads()
            .all(|pad| own_pad(pad) || pad.signed_distance_nm(via.at) / NM_PER_MM >= need - EPS)
            && keepout
                .tracks
                .iter()
                .all(|(a, b, half)| point_segment(at, *a, *b) >= need + half - EPS)
            && keepout.vias.iter().all(|(other_at, other)| {
                (other_at.0 - at.0).hypot(other_at.1 - at.1) < 0.002
                    || (other_at.0 - at.0).hypot(other_at.1 - at.1) >= need + other - EPS
            })
            && grown.iter().all(|(other_at, other)| {
                (other_at.0 - at.0).hypot(other_at.1 - at.1) >= need + other - EPS
            })
            && clear_of_outline(&board, at, radius, edge_gap)
            && keepout
                .no_via_areas
                .iter()
                .all(|area| !area.contains(at) && area.edge_distance(at) >= radius - EPS);
        if !room {
            continue;
        }
        out = resize_via_in_text(&out, at, &mm(want_nm));
        grown.push((at, radius));
    }
    if !grown.is_empty() {
        std::fs::write(candidate, out)
            .map_err(|e| format!("could not write {}: {e}", candidate.display()))?;
    }
    Ok(grown.len())
}

/// `text` with the size of the via at `at` set to `size_mm`, already formatted.
/// Open each thermal hole a part carries that is finer than the board can be
/// drilled, to the board's smallest hole, and its land with it where the
/// land would no longer leave the ring a part's hole needs.
///
/// A thermal hole is a round plated hole of a part that stands on a surface
/// pad of the same number: copper of one net all round it, there to carry
/// heat down. A designer draws it at the hole their own fabricator drills. On
/// another fabricator's floor the board cannot be built as drawn, and what an
/// engineer does is drill it at that floor.
///
/// # Errors
/// When the board cannot be read or written.
pub fn open_fine_thermal_holes(candidate: &Path) -> Result<usize, String> {
    let text = std::fs::read_to_string(candidate)
        .map_err(|e| format!("could not read {}: {e}", candidate.display()))?;
    let floors = declared_via_floors(candidate);
    if floors.min_hole_nm <= 0 {
        return Ok(0);
    }
    // A part's hole is judged by the ring the board's rules ask of a part's
    // plated hole, which is wider than a via's on some processes.
    let ring_nm = declared_part_hole_ring_mm(candidate).map_or(floors.min_annular_nm, |ring| {
        mm_to_nm(ring).max(floors.min_annular_nm)
    });
    let (out, opened) = open_fine_thermal_holes_in(&text, floors.min_hole_nm, ring_nm);
    if opened > 0 {
        std::fs::write(candidate, out)
            .map_err(|e| format!("could not write {}: {e}", candidate.display()))?;
    }
    Ok(opened)
}

/// [`open_fine_thermal_holes`] on the text of a board.
#[allow(clippy::too_many_lines)]
fn open_fine_thermal_holes_in(text: &str, hole_nm: i64, ring_nm: i64) -> (String, usize) {
    // The numbers that follow `key` in `block`, up to its closing bracket.
    fn numbers(block: &str, key: &str) -> Vec<f64> {
        block.find(key).map_or_else(Vec::new, |i| {
            let rest = &block[i + key.len()..];
            rest[..rest.find(')').unwrap_or(rest.len())]
                .split_whitespace()
                .map_while(|word| word.parse().ok())
                .collect()
        })
    }
    struct Seen<'a> {
        range: std::ops::Range<usize>,
        number: &'a str,
        kind: &'a str,
        shape: &'a str,
        at: Vec<f64>,
        size: Vec<f64>,
        drill: Vec<f64>,
    }
    let (hole, ring) = (nm_to_mm(hole_nm), nm_to_mm(ring_nm));
    let mut out = String::with_capacity(text.len());
    let (mut done, mut opened, mut from) = (0, 0, 0);
    // KiCad writes the name of a footprint on the line of the word, and
    // Synth's own writer on the next: any white space may follow the word.
    while let Some(i) = text[from..].find("(footprint") {
        let start = from + i;
        let follows = text[start + 10..].chars().next();
        if !follows.is_some_and(char::is_whitespace) {
            from = start + 10;
            continue;
        }
        let Some(len) = block_end(&text[start..]) else {
            break;
        };
        let part = &text[start..start + len];
        from = start + len;
        let mut pads = vec![];
        let mut next = 0;
        while let Some(j) = part[next..].find("(pad ") {
            let begin = next + j;
            let Some(len) = block_end(&part[begin..]) else {
                break;
            };
            let pad = &part[begin..begin + len];
            next = begin + len;
            let mut head = pad[5..].split_whitespace();
            let (Some(number), Some(kind), Some(shape)) = (head.next(), head.next(), head.next())
            else {
                continue;
            };
            pads.push(Seen {
                range: start + begin..start + begin + len,
                number,
                kind,
                shape,
                at: numbers(pad, "(at "),
                size: numbers(pad, "(size "),
                drill: numbers(pad, "(drill "),
            });
        }
        let turn = numbers(part, "(at ").get(2).copied().unwrap_or(0.0);
        for pad in &pads {
            let fine = pad.kind == "thru_hole"
                && pad.shape == "circle"
                && pad.drill.len() == 1
                && pad.drill[0] > 0.0
                && pad.drill[0] < hole - EPS
                && !pad.size.is_empty()
                && pad.at.len() >= 2;
            // Its land reaches a surface pad of the same number.
            let stands = fine
                && pads.iter().any(|host| {
                    if host.kind != "smd" || host.number != pad.number || host.at.len() < 2 {
                        return false;
                    }
                    let Some((&w, &h)) = host.size.first().zip(host.size.get(1)) else {
                        return false;
                    };
                    let own = host.at.get(2).copied().unwrap_or(0.0) - turn;
                    let (w, h) = if (own / 90.0).round().rem_euclid(2.0) == 1.0 {
                        (h, w)
                    } else {
                        (w, h)
                    };
                    let (dx, dy) = (
                        ((pad.at[0] - host.at[0]).abs() - w / 2.0).max(0.0),
                        ((pad.at[1] - host.at[1]).abs() - h / 2.0).max(0.0),
                    );
                    dx.hypot(dy) <= pad.size[0] / 2.0
                });
            if !stands {
                continue;
            }
            let block = &text[pad.range.clone()];
            let (Some(k), Some(z)) = (block.find("(drill "), block.find("(size ")) else {
                continue;
            };
            if z > k {
                continue;
            }
            // The land grows with the hole where it is too small to leave
            // the ring: it stands on copper of its own pad, so what it gains
            // is copper the pad already has, but for a sliver at an edge.
            let land = hole + 2.0 * ring;
            if pad.size[0] < land - EPS {
                let after = &block[z + 6..];
                let close = after.find(')').unwrap_or(after.len());
                out.push_str(&text[done..pad.range.start + z + 6]);
                let land = mm(mm_to_nm(land));
                out.push_str(&land);
                out.push(' ');
                out.push_str(&land);
                done = pad.range.start + z + 6 + close;
            }
            let after = &block[k + 7..];
            let close = after.find(')').unwrap_or(after.len());
            out.push_str(&text[done..pad.range.start + k + 7]);
            out.push_str(&mm(hole_nm));
            done = pad.range.start + k + 7 + close;
            opened += 1;
        }
    }
    out.push_str(&text[done..]);
    (out, opened)
}

fn resize_via_in_text(text: &str, at: (f64, f64), size_mm: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("(via") {
        let block = &rest[i..];
        let Some(end) = block_end(block) else {
            break;
        };
        let head = &block[..end];
        out.push_str(&rest[..i]);
        let here = rewrite_points(head, at, (f64::NAN, f64::NAN)).contains("NaN");
        match head.find("(size ") {
            Some(k) if here => {
                let after = &head[k + 6..];
                let close = after.find(')').unwrap_or(after.len());
                let _ = write!(out, "{}{size_mm}{}", &head[..k + 6], &after[close..]);
            }
            _ => out.push_str(head),
        }
        rest = &block[end..];
    }
    out.push_str(rest);
    out
}

/// `text` without the via at `at`.
fn remove_via_in_text(text: &str, at: (f64, f64)) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("(via") {
        let block = &rest[i..];
        let Some(end) = block_end(block) else {
            break;
        };
        let here = rewrite_points(&block[..end], at, (f64::NAN, f64::NAN)).contains("NaN");
        if here {
            // Take the line's leading whitespace with it.
            let head = rest[..i].trim_end_matches([' ', '\t']);
            out.push_str(head);
            rest = block[end..].trim_start_matches('\n');
        } else {
            out.push_str(&rest[..i + end]);
            rest = &block[end..];
        }
    }
    out.push_str(rest);
    out
}

/// The index of the next `(via` or `(segment` block in `text`.
pub(crate) fn next_block(text: &str) -> Option<usize> {
    let via = text.find("(via");
    let segment = text.find("(segment");
    match (via, segment) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// The length of the balanced `(...)` block `text` starts with.
pub(crate) fn block_end(text: &str) -> Option<usize> {
    let mut depth = 0_i32;
    for (i, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// `block` with every `(at X Y)`, `(start X Y)` and `(end X Y)` at `from` put at `to`.
fn rewrite_points(block: &str, from: (f64, f64), to: (f64, f64)) -> String {
    let mut out = String::with_capacity(block.len());
    let mut rest = block;
    'scan: while !rest.is_empty() {
        for tag in ["(at ", "(start ", "(end "] {
            if let Some(after) = rest.strip_prefix(tag) {
                let close = after.find(')').unwrap_or(after.len());
                let mut numbers = after[..close].split_whitespace().map(str::parse::<f64>);
                if let (Some(Ok(x)), Some(Ok(y))) = (numbers.next(), numbers.next())
                    && (x - from.0).abs() < 0.002
                    && (y - from.1).abs() < 0.002
                {
                    let _ = write!(out, "{tag}{:.6} {:.6}", to.0, to.1);
                    rest = &after[close..];
                    continue 'scan;
                }
            }
        }
        let c = rest.chars().next().unwrap_or(' ');
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// Drops each track that is shorter than its own width and has one end in nothing,
/// and returns how many it dropped.
///
/// The engine now and then leaves a sliver of track at the end of a branch: a
/// piece too short to carry anything, whose far end touches no track, via, pad or
/// pour of its net. KiCad reports it as an unconnected track end. Taking it away
/// cannot disconnect anything, because an end that touches nothing joins nothing;
/// a track with both ends in copper, and one longer than it is wide, are left
/// alone. The caller validates the result as it validates any candidate.
///
/// # Errors
/// Returns why the board could not be read or written.
#[allow(clippy::cast_precision_loss)]
pub fn drop_dangling_stubs(candidate: &Path) -> Result<DanglingOutcome, String> {
    let text = std::fs::read_to_string(candidate)
        .map_err(|e| format!("could not read {}: {e}", candidate.display()))?;
    let board = PcbBoard::parse(&text).map_err(|e| e.to_string())?;
    let mut alive = vec![true; board.segments.len()];
    loop {
        let mut dropped = false;
        for (i, segment) in board.segments.iter().enumerate() {
            if !alive[i] {
                continue;
            }
            let (a, b) = (
                (segment.start.x_mm(), segment.start.y_mm()),
                (segment.end.x_mm(), segment.end.y_mm()),
            );
            let width = nm_to_mm(segment.width_nm);
            if (b.0 - a.0).hypot(b.1 - a.1) >= width {
                continue;
            }
            let free = |p: (f64, f64)| !end_touches_copper(&board, &alive, i, p);
            if free(a) != free(b) {
                alive[i] = false;
                dropped = true;
            }
        }
        if !dropped {
            break;
        }
    }
    let mut out = text.clone();
    let mut count = 0;
    for (i, segment) in board.segments.iter().enumerate() {
        if alive[i] {
            continue;
        }
        let ends = (
            (segment.start.x_mm(), segment.start.y_mm()),
            (segment.end.x_mm(), segment.end.y_mm()),
        );
        let next = remove_segment_in_text(&out, ends, &segment.layer);
        if next != out {
            out = next;
            count += 1;
        }
    }
    if count > 0 {
        std::fs::write(candidate, out)
            .map_err(|e| format!("could not write {}: {e}", candidate.display()))?;
    }
    // A long track with one end in nothing is not a sliver: it carries a
    // dangling branch. Report it with enough detail to find it, and let the
    // caller block promotion rather than deliver copper that ends in space.
    let remaining = board
        .segments
        .iter()
        .enumerate()
        .filter(|(i, segment)| {
            alive[*i]
                && (segment.end.x_mm() - segment.start.x_mm())
                    .hypot(segment.end.y_mm() - segment.start.y_mm())
                    >= nm_to_mm(segment.width_nm)
        })
        .filter(|(i, segment)| {
            let (a, b) = (
                (segment.start.x_mm(), segment.start.y_mm()),
                (segment.end.x_mm(), segment.end.y_mm()),
            );
            end_touches_copper(&board, &alive, *i, a) != end_touches_copper(&board, &alive, *i, b)
        })
        .map(|(_, segment)| {
            format!(
                "net {:?} on {:?} from ({:.3}, {:.3}) to ({:.3}, {:.3}) ends in nothing",
                segment.net,
                segment.layer,
                segment.start.x_mm(),
                segment.start.y_mm(),
                segment.end.x_mm(),
                segment.end.y_mm()
            )
        })
        .collect();
    Ok(DanglingOutcome {
        dropped: count,
        remaining,
    })
}

/// What [`drop_dangling_stubs`] did and what it could not fix.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DanglingOutcome {
    /// Slivers shorter than their own width that were removed.
    pub dropped: usize,
    /// Track segments that still end in nothing after the prune.
    pub remaining: Vec<String>,
}

/// A track of a ground net whose copper comes closer to the board outline than the
/// board's copper to edge rule is dropped. The plane repair of the router joins a
/// via in a corner pocket of the pour with a track as wide as the net's class, and
/// the track's centre, not its copper, is what it keeps off the edge; the pour
/// still reaches whatever the track served, and the candidate is judged after.
/// Returns how many tracks it dropped.
pub fn drop_edge_tracks(candidate: &Path, nets: &[String]) -> Result<usize, String> {
    let text = std::fs::read_to_string(candidate)
        .map_err(|e| format!("could not read {}: {e}", candidate.display()))?;
    let board = PcbBoard::parse(&text).map_err(|e| e.to_string())?;
    let floor = declared_edge_clearance_mm(candidate).unwrap_or(DEFAULT_EDGE_CLEARANCE_MM);
    let mut out = text.clone();
    let mut count = 0;
    for segment in &board.segments {
        let named = net_of(&board, segment.net, segment.net_name.as_ref());
        if !named.is_some_and(|net| nets.contains(&net)) {
            continue;
        }
        let (a, b) = (
            (segment.start.x_mm(), segment.start.y_mm()),
            (segment.end.x_mm(), segment.end.y_mm()),
        );
        let half = nm_to_mm(segment.width_nm) / 2.0;
        let near = board.edge_cuts.iter().any(|(p, q)| {
            segment_distance(a, b, (p.x_mm(), p.y_mm()), (q.x_mm(), q.y_mm())) - half < floor - EPS
        });
        if !near {
            continue;
        }
        let next = remove_segment_in_text(&out, (a, b), &segment.layer);
        if next != out {
            out = next;
            count += 1;
        }
    }
    if count > 0 {
        std::fs::write(candidate, out)
            .map_err(|e| format!("could not write {}: {e}", candidate.display()))?;
    }
    Ok(count)
}

/// Whether the end of track `index` at `p` touches copper of its own net: another
/// live track on the layer, a via, a pad, or a pour that covers the point.
#[allow(clippy::cast_precision_loss)]
fn end_touches_copper(board: &PcbBoard, alive: &[bool], index: usize, p: (f64, f64)) -> bool {
    let segment = &board.segments[index];
    let Some(net) = net_of(board, segment.net, segment.net_name.as_ref()) else {
        return true;
    };
    let half = nm_to_mm(segment.width_nm) / 2.0;
    let at = Point::new(mm_to_nm(p.0), mm_to_nm(p.1));
    let ends = [&segment.start, &segment.end].map(|e| (e.x_mm(), e.y_mm()));
    let far = if ends[0] == p { ends[1] } else { ends[0] };
    // A branch can end on the interior of a track at a T-junction, so this
    // measures to the whole centreline. A router may also end a track beside
    // another with only their copper overlapping, and KiCad joins the two. That
    // counts where this end is what reaches the other track: the loose end of a
    // sliver that leaves a track overlaps it too, but its far end is nearer.
    let track = board.segments.iter().enumerate().any(|(j, other)| {
        j != index
            && alive[j]
            && other.layer == segment.layer
            && net_of(board, other.net, other.net_name.as_ref()).as_deref() == Some(net.as_str())
            && {
                let away = |q| {
                    point_segment(
                        q,
                        (other.start.x_mm(), other.start.y_mm()),
                        (other.end.x_mm(), other.end.y_mm()),
                    )
                };
                let here = away(p);
                here < 0.01 || (here < half + nm_to_mm(other.width_nm) / 2.0 && here < away(far))
            }
    });
    let via = board.vias.iter().any(|via| {
        net_of(board, via.net, via.net_name.as_ref()).as_deref() == Some(net.as_str())
            && via.layers.contains(&segment.layer)
            && (via.at.x_mm() - p.0).hypot(via.at.y_mm() - p.1)
                <= nm_to_mm(via.size_nm) / 2.0 + half
    });
    let pad = board.pads().any(|pad| {
        net_of(board, pad.net, pad.net_name.as_ref()).as_deref() == Some(net.as_str())
            && (pad.kind == "thru_hole" || pad.layers.contains(&segment.layer))
            && pad.signed_distance_nm(at) <= half * NM_PER_MM
    });
    let pour = board.zones.iter().any(|zone| {
        net_of(board, zone.net, zone.net_name.as_ref()).as_deref() == Some(net.as_str())
            && zone
                .outlines
                .iter()
                .any(|(layer, outline)| layer == &segment.layer && polygon_contains(outline, p))
    });
    track || via || pad || pour
}

/// Whether `p` is inside the closed polygon `outline` (even-odd).
fn polygon_contains(outline: &[Point], p: (f64, f64)) -> bool {
    let mut inside = false;
    let mut j = outline.len().saturating_sub(1);
    for i in 0..outline.len() {
        let (xi, yi) = (outline[i].x_mm(), outline[i].y_mm());
        let (xj, yj) = (outline[j].x_mm(), outline[j].y_mm());
        if (yi > p.1) != (yj > p.1) && p.0 < (xj - xi) * (p.1 - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// `text` without the track on `layer` between `ends`.
pub(crate) fn remove_segment_in_text(
    text: &str,
    ends: ((f64, f64), (f64, f64)),
    layer: &str,
) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("(segment") {
        let block = &rest[i..];
        let Some(end) = block_end(block) else {
            break;
        };
        let body = &block[..end];
        let numbers = |tag: &str| -> Option<(f64, f64)> {
            let after = &body[body.find(tag)? + tag.len()..];
            let mut values = after[..after.find(')')?]
                .split_whitespace()
                .map(str::parse::<f64>);
            Some((values.next()?.ok()?, values.next()?.ok()?))
        };
        let same = numbers("(start ")
            .zip(numbers("(end "))
            .is_some_and(|(a, b)| {
                (a.0 - ends.0.0).abs() < 0.002
                    && (a.1 - ends.0.1).abs() < 0.002
                    && (b.0 - ends.1.0).abs() < 0.002
                    && (b.1 - ends.1.1).abs() < 0.002
            })
            && body.contains(&format!("\"{layer}\""));
        if same {
            // Take the line's leading whitespace with it.
            let head = rest[..i].trim_end_matches([' ', '\t']);
            out.push_str(head);
            rest = block[end..].trim_start_matches('\n');
        } else {
            out.push_str(&rest[..i + end]);
            rest = &block[end..];
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_tie_keeps_the_widest_clearance_a_rule_asks_not_only_a_class() {
        let rules = "(version 1)\n(rule \"voltage GND to PG clearance outer\"\n  (layer outer)\n  \
                     (constraint clearance (min 0.3mm))\n  (condition \"A.NetName == 'GND'\"))\n\
                     (rule \"voltage GND clearance inner\"\n  (constraint clearance (min 0.2mm)))\n\
                     (rule \"hole\"\n  (constraint hole_clearance (min 0.5mm)))\n";
        assert_eq!(super::widest_rule_clearance_mm(rules), Some(0.3));
        assert_eq!(super::widest_rule_clearance_mm("(version 1)"), None);
    }

    use super::*;

    /// The index of a polygon's edges must not change one answer: inside or
    /// not, and how far the nearest edge is, for points in it, on it and far
    /// outside, on a polygon with long edges, short ones and deep notches.
    #[test]
    fn a_region_answers_as_if_it_read_every_edge() {
        // A ring of teeth of uneven depth, then one long edge across cells.
        let mut ring: Vec<(f64, f64)> = (0..600)
            .map(|i| {
                let turn = f64::from(i) * std::f64::consts::TAU / 600.0;
                let reach = 20.0 + f64::from(i * 7 % 13) * 1.7 + f64::from(i % 2) * 9.0;
                (60.0 + reach * turn.cos(), 45.0 + 0.6 * reach * turn.sin())
            })
            .collect();
        ring.extend([(140.0, 45.0), (140.0, 120.0), (-30.0, 119.0), (100.5, 44.0)]);
        let points: Vec<Point> = ring
            .iter()
            .map(|p| Point::new(mm_to_nm(p.0), mm_to_nm(p.1)))
            .collect();
        let region = Region::new("F.Cu", &points).expect("a region");
        let ring = &region.ring;
        let edges = || ring.iter().zip(ring.iter().cycle().skip(1));
        let inside = |p: (f64, f64)| {
            let cuts = edges().filter(|&(&(xj, yj), &(xi, yi))| {
                (yi > p.1) != (yj > p.1) && p.0 < (xj - xi) * (p.1 - yi) / (yj - yi) + xi
            });
            cuts.count() % 2 == 1
        };
        let nearest = |p: (f64, f64)| {
            edges()
                .map(|(&a, &b)| point_segment(p, a, b))
                .fold(f64::MAX, f64::min)
        };
        let mut seen = [0, 0];
        for i in -45..160 {
            for j in -10..135 {
                let p = (f64::from(i) * 0.97 + 0.013, f64::from(j) * 0.93 + 0.007);
                let within = p.0 >= region.min.0
                    && p.0 <= region.max.0
                    && p.1 >= region.min.1
                    && p.1 <= region.max.1;
                assert_eq!(region.contains(p), within && inside(p), "inside at {p:?}");
                assert_eq!(
                    region.edge_distance(p).to_bits(),
                    nearest(p).to_bits(),
                    "nearest edge at {p:?}"
                );
                seen[usize::from(region.contains(p))] += 1;
            }
        }
        assert!(seen[0] > 1_000 && seen[1] > 1_000, "{seen:?}");
        // A corner of the ring itself, and a point on the box's own rim.
        for p in [ring[3], (region.max.0, 80.0), (region.min.0, region.max.1)] {
            assert_eq!(region.contains(p), inside(p), "inside at {p:?}");
            assert_eq!(region.edge_distance(p).to_bits(), nearest(p).to_bits());
        }
    }

    /// Two layers of GND pour. On F.Cu a track splits it into the main region
    /// (0..20) and an island (25..35) that holds a GND pad; B.Cu is whole.
    fn board(extra: &str) -> PcbBoard {
        PcbBoard::parse(&board_text(extra)).expect("board must parse")
    }

    fn board_text(extra: &str) -> String {
        format!(
            r#"(kicad_pcb
              (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
              (net 0 "")
              (net 1 "GND")
              (net 2 "SIG")
              (segment (start 25 7) (end 30 7) (width 0.25) (layer "F.Cu") (net 1))
              (via (at 5 5) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
              {extra}
              (zone (net 1) (net_name "GND") (layer "F.Cu") (fill yes)
                (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
                (filled_polygon (layer "F.Cu") (pts (xy 0 0) (xy 20 0) (xy 20 20) (xy 0 20)))
                (filled_polygon (layer "F.Cu") (pts (xy 25 0) (xy 35 0) (xy 35 20) (xy 25 20))))
              (zone (net 1) (net_name "GND") (layer "B.Cu") (fill yes)
                (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
                (filled_polygon (layer "B.Cu") (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))))
            "#
        )
    }

    #[test]
    fn a_via_min_size_setting_does_not_decide_how_nets_are_spelled() {
        // KiCad 8/9 setup writes `(via_min_size ...)` before the net table; the
        // first real track names its net by code.
        let text = "(kicad_pcb (setup (via_min_size 0.46) (net 0 \"\"))\n (segment (start 0 0) (end 1 0) (width 0.2) (layer \"F.Cu\") (net 1)))";
        assert!(!tracks_name_their_nets(text));
        let named = "(kicad_pcb (setup (via_min_size 0.46))\n (segment (start 0 0) (end 1 0) (width 0.2) (layer \"F.Cu\") (net \"GND\")))";
        assert!(tracks_name_their_nets(named));
    }

    #[test]
    fn a_board_with_no_copper_yet_is_decided_by_its_pads() {
        let name_only =
            "(kicad_pcb (footprint \"U\" (pad \"1\" smd rect (at 0 0) (size 1 1) (net \"GND\"))))";
        assert!(tracks_name_their_nets(name_only));
        let numbered = "(kicad_pcb (footprint \"U\" (pad \"1\" smd rect (at 0 0) (size 1 1) (net 6 \"GND\"))))";
        assert!(!tracks_name_their_nets(numbered));
    }

    #[test]
    fn a_maze_step_is_checked_along_its_length() {
        // A one-node wall that only a mid-step sample can see: the diagonal from
        // (0,0) to (1,1) passes it, so the route has to go round.
        let wall = |p: (f64, f64)| (p.0 - 0.025).hypot(p.1 - 0.025) > 0.02;
        let route = maze_route((0.0, 0.0), 1.0, &wall, &|p| {
            (p.0 - 0.1).abs() < 1e-9 && (p.1 - 0.1).abs() < 1e-9
        });
        let route = route.expect("a route exists round the wall");
        assert!(
            route.len() > 2,
            "the diagonal through the wall was refused: {route:?}"
        );
    }

    #[test]
    fn a_pad_is_measured_in_its_own_rotated_axes() {
        let pad = PadBox {
            at: (0.0, 0.0),
            half: (1.0, 0.5),
            cos: 0.0,
            sin: 1.0,
        };
        // Turned a quarter, the 2 mm side runs along y.
        assert!((pad.distance((0.0, 1.2)) - 0.2).abs() < 1e-9);
        assert!(pad.distance((0.0, 0.9)).abs() < 1e-9, "inside is zero");
        assert!((pad.distance((1.0, 0.0)) - 0.5).abs() < 1e-9);
    }

    /// The keepout and the board reader have to agree on where a pad's copper
    /// is, at any angle. The pad is a small anchor with a 2 x 1 mm polygon
    /// beside it.
    #[test]
    fn the_keepout_covers_all_of_a_custom_pad_at_any_angle() {
        for angle in ["0", "30", "90", "200"] {
            let text = format!(
                r#"(kicad_pcb (layers (0 "F.Cu" signal) (31 "B.Cu" signal))
  (footprint "X" (layer "F.Cu") (at 10 10)
    (pad "8" smd custom (at 0 0 {angle}) (size 0.2 0.2) (layers "F.Cu") (net 2 "SIG")
      (options (clearance outline) (anchor rect))
      (primitives (gr_poly (pts (xy 0 0) (xy 2 0) (xy 2 1) (xy 0 1)) (width 0) (fill yes))))))"#
            );
            let board = PcbBoard::parse(&text).expect("board");
            let pad = board.pads().next().expect("pad");
            let shape = PadBox::copper(pad);
            for step in 0..36 {
                let turn = f64::from(step * 10).to_radians();
                let p = (10.0 + 1.5 * turn.cos(), 10.0 + 1.5 * turn.sin());
                let at = Point::new(mm_to_nm(p.0), mm_to_nm(p.1));
                let expected = (pad.copper_distance_nm(at) / 1e6).max(0.0);
                assert!(
                    (shape.distance(p) - expected).abs() < 1e-5,
                    "{angle} deg at {p:?}: {} against {expected}",
                    shape.distance(p)
                );
            }
        }
    }

    #[test]
    fn a_pad_turned_forty_five_degrees_is_not_its_axis_aligned_box() {
        let pad = PadBox {
            at: (0.0, 0.0),
            half: (2.0, 0.25),
            cos: std::f64::consts::FRAC_1_SQRT_2,
            sin: std::f64::consts::FRAC_1_SQRT_2,
        };
        // The corner of the unturned box is empty; a point on the diagonal is on copper.
        assert!(pad.distance((1.0, 1.0)).abs() < 1e-9);
        assert!(pad.distance((1.0, -1.0)) > 1.0);
    }

    #[test]
    fn an_island_holding_a_track_gets_a_via_inside_both_pours() {
        let vias = islands_to_tie(&board(""));
        assert_eq!(vias.len(), 1, "{vias:?}");
        let via = &vias[0];
        assert_eq!(via.net, "GND");
        assert!(
            via.at.x_mm() > 25.0 && via.at.x_mm() < 35.0,
            "the via must land in the island: {via:?}"
        );
        assert_eq!((via.size_nm, via.drill_nm), (600_000, 300_000));
    }

    /// A supply ball on the outer layer that the router left with no via and
    /// no track is an island of one against a net poured on an inner layer.
    fn lone_pad_board(extra: &str) -> PcbBoard {
        let text = format!(
            r#"(kicad_pcb
              (layers (0 "F.Cu" signal) (4 "In1.Cu" signal) (2 "B.Cu" signal))
              (net 0 "") (net 1 "+3V3") (net 2 "SIG")
              (footprint "U" (at 0 0) (layer "F.Cu") (property "Reference" "U1")
                (pad "C10" smd circle (at 10 10) (size 0.35 0.35) (layers "F.Cu" "F.Paste" "F.Mask") (net 1 "+3V3"))
                (pad "C11" smd circle (at 10.8 10) (size 0.35 0.35) (layers "F.Cu" "F.Paste" "F.Mask") (net 2 "SIG")))
              {extra}
              (zone (net 1) (net_name "+3V3") (layer "In1.Cu") (fill yes)
                (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
                (filled_polygon (layer "In1.Cu") (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))))"#
        );
        PcbBoard::parse(&text).expect("board must parse")
    }

    /// JLCPCB's via-in-pad land for the 0.2 mm drill is 0.35 mm.
    const IN_PAD: (i64, i64) = (350_000, 200_000);

    /// The components that declare the under-pad escape on the test boards.
    fn declared() -> BTreeSet<String> {
        BTreeSet::from(["U1".to_string()])
    }

    #[test]
    fn a_pad_the_router_left_joined_to_nothing_gets_the_plane_via_in_the_pad() {
        let board = lone_pad_board("");
        let plan = plan_pad_ties(&board, IN_PAD, &declared(), &ViaDeclarations::new());
        assert_eq!(plan.vias.len(), 1, "{plan:?}");
        assert_eq!(plan.vias[0].net, "+3V3");
        assert_eq!(plan.vias[0].at, Point::new(10_000_000, 10_000_000));
        assert_eq!(
            (plan.vias[0].size_nm, plan.vias[0].drill_nm),
            (350_000, 200_000)
        );
        assert!(plan.unresolved.is_empty(), "{plan:?}");
    }

    #[test]
    fn the_pad_via_is_only_planned_where_the_process_offers_one() {
        let board = lone_pad_board("");
        let without = plan_all_with(&board, REACH, &Ground::default(), &ViaDeclarations::new());
        assert!(without.vias.is_empty(), "{without:?}");
        let with = plan_all_with(
            &board,
            REACH,
            &Ground::default()
                .with_in_pad_via(IN_PAD.0, IN_PAD.1)
                .with_underpad(&["U1".to_string()]),
            &ViaDeclarations::new(),
        );
        assert!(
            with.vias.iter().any(|v| v.net == "+3V3"),
            "the ground carries the via the process offers: {with:?}"
        );
    }

    #[test]
    fn a_pad_a_via_of_its_net_already_touches_is_left_alone() {
        let board = lone_pad_board(
            r#"(via (at 10 10) (size 0.35) (drill 0.2) (layers "F.Cu" "B.Cu") (net 1))"#,
        );
        let plan = plan_pad_ties(&board, IN_PAD, &declared(), &ViaDeclarations::new());
        assert!(
            plan.vias.is_empty() && plan.unresolved.is_empty(),
            "{plan:?}"
        );
    }

    #[test]
    fn a_pad_narrower_than_the_via_is_reported_not_given_one() {
        let board = lone_pad_board("");
        let plan = plan_pad_ties(
            &board,
            (450_000, 300_000),
            &declared(),
            &ViaDeclarations::new(),
        );
        assert!(plan.vias.is_empty());
        assert_eq!(plan.unresolved.len(), 1, "{plan:?}");
        assert!(plan.unresolved[0].contains("C10"), "{plan:?}");
    }

    #[test]
    fn a_via_is_not_put_where_another_nets_copper_is_within_the_gap() {
        // A track of SIG passes 0.1 mm from the pad's edge.
        let board = lone_pad_board(
            r#"(segment (start 9 10.3) (end 11 10.3) (width 0.1) (layer "F.Cu") (net 2))"#,
        );
        let plan = plan_pad_ties(&board, IN_PAD, &declared(), &ViaDeclarations::new());
        assert!(plan.vias.is_empty(), "{plan:?}");
        assert_eq!(plan.unresolved.len(), 1, "{plan:?}");
    }

    #[test]
    fn the_usual_via_wins_over_one_escalated_via() {
        let sizes = [(560_000, 300_000), (600_000, 300_000), (600_000, 300_000)];
        assert_eq!(
            usual_via(&sizes, (DEFAULT_VIA_SIZE_NM, DEFAULT_VIA_DRILL_NM)),
            (600_000, 300_000)
        );
        assert_eq!(
            usual_via(&[], (DEFAULT_VIA_SIZE_NM, DEFAULT_VIA_DRILL_NM)),
            (DEFAULT_VIA_SIZE_NM, DEFAULT_VIA_DRILL_NM)
        );
    }

    #[test]
    fn an_island_already_holding_a_via_is_left_alone() {
        let board =
            board(r#"(via (at 30 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))"#);
        assert!(islands_to_tie(&board).is_empty());
    }

    #[test]
    fn an_island_with_no_copper_of_its_own_is_left_alone() {
        // No track or pad touches the island, so KiCad drops it on fill.
        let text = r#"(kicad_pcb
          (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
          (net 0 "") (net 1 "GND")
          (via (at 5 5) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
          (zone (net 1) (net_name "GND") (layer "F.Cu") (fill yes)
            (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
            (filled_polygon (layer "F.Cu") (pts (xy 0 0) (xy 20 0) (xy 20 20) (xy 0 20)))
            (filled_polygon (layer "F.Cu") (pts (xy 25 0) (xy 35 0) (xy 35 20) (xy 25 20))))
          (zone (net 1) (net_name "GND") (layer "B.Cu") (fill yes)
            (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
            (filled_polygon (layer "B.Cu") (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))))"#;
        let board = PcbBoard::parse(text).expect("board must parse");
        let plan = plan_ties(&board, &ViaDeclarations::new());
        assert!(
            plan.vias.is_empty() && plan.unresolved.is_empty(),
            "{plan:?}"
        );
    }

    #[test]
    fn an_island_too_small_for_the_via_is_reported_not_accepted() {
        let text = r#"(kicad_pcb
          (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
          (net 0 "") (net 1 "GND")
          (segment (start 25 7) (end 25.2 7) (width 0.1) (layer "F.Cu") (net 1))
          (via (at 5 5) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
          (zone (net 1) (net_name "GND") (layer "F.Cu") (fill yes)
            (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
            (filled_polygon (layer "F.Cu") (pts (xy 0 0) (xy 20 0) (xy 20 20) (xy 0 20)))
            (filled_polygon (layer "F.Cu") (pts (xy 25 6.5) (xy 25.5 6.5) (xy 25.5 7.5) (xy 25 7.5))))
          (zone (net 1) (net_name "GND") (layer "B.Cu") (fill yes)
            (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
            (filled_polygon (layer "B.Cu") (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))))"#;
        let board = PcbBoard::parse(text).expect("board must parse");
        let plan = plan_ties(&board, &ViaDeclarations::new());
        assert!(plan.vias.is_empty());
        assert!(plan.unresolved.is_empty(), "{plan:?}");
        assert_eq!(
            plan.advisory.len(),
            1,
            "a live island with no room for a via must be listed: {plan:?}"
        );
        assert!(plan.advisory[0].contains("GND"), "{plan:?}");
    }

    const COMPACT_ISLAND_BOARD: &str = r#"(kicad_pcb
        (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
        (net 0 "") (net 1 "GND")
        (segment (start 25.2 7) (end 25.4 7) (width 0.1) (layer "F.Cu") (net 1))
        (via (at 5 5) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
        (zone (net 1) (net_name "GND") (layer "F.Cu") (fill yes)
          (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
          (filled_polygon (layer "F.Cu") (pts (xy 0 0) (xy 20 0) (xy 20 20) (xy 0 20)))
          (filled_polygon (layer "F.Cu") (pts (xy 25 6.69) (xy 26.2 6.69) (xy 26.2 7.31) (xy 25 7.31))))
        (zone (net 1) (net_name "GND") (layer "B.Cu") (fill yes)
          (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
          (filled_polygon (layer "B.Cu") (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))))"#;

    const FINE_PITCH_BREAKOUT: &str = r#"(footprint "U" (at 0 0) (layer "F.Cu")
            (pad "1" smd rect (at 10 10) (size 6 6) (layers "F.Cu") (net 3))
            (pad "2" smd rect (at 11.5 10) (size 0.2 0.8) (layers "F.Cu") (net 3))
            (pad "3" smd rect (at 11.9 10) (size 0.2 0.8) (layers "F.Cu") (net 3)))"#;

    #[test]
    fn an_island_too_small_for_the_usual_via_gets_a_compact_one() {
        // 1.2 x 0.62 mm: its widest circle has a radius of 0.31 mm, short of a
        // 0.6 mm via with the slack (0.35 mm) but enough for a 0.46 mm one.
        let text = COMPACT_ISLAND_BOARD;
        let board = PcbBoard::parse(text).expect("board must parse");
        let plan = plan_ties(&board, &ViaDeclarations::new());
        assert!(plan.unresolved.is_empty(), "{plan:?}");
        assert_eq!(plan.vias.len(), 1, "{plan:?}");
        assert_eq!(plan.vias[0].size_nm, COMPACT_VIA_SIZE_NM);
        assert_eq!(plan.vias[0].drill_nm, COMPACT_VIA_DRILL_NM);
    }

    #[test]
    fn an_island_a_hair_wider_than_the_via_still_gets_one() {
        // 1.5 x 0.75 mm: its widest circle has a radius of 0.375 mm, which a
        // 0.6 mm via (0.3 mm) fits with the 0.05 mm of slack but not with 0.1.
        let text = r#"(kicad_pcb
          (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
          (net 0 "") (net 1 "GND")
          (segment (start 25.2 6.6) (end 25.4 6.6) (width 0.1) (layer "F.Cu") (net 1))
          (via (at 5 5) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
          (zone (net 1) (net_name "GND") (layer "F.Cu") (fill yes)
            (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
            (filled_polygon (layer "F.Cu") (pts (xy 0 0) (xy 20 0) (xy 20 20) (xy 0 20)))
            (filled_polygon (layer "F.Cu") (pts (xy 25 6.25) (xy 26.5 6.25) (xy 26.5 7) (xy 25 7))))
          (zone (net 1) (net_name "GND") (layer "B.Cu") (fill yes)
            (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
            (filled_polygon (layer "B.Cu") (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))))"#;
        let board = PcbBoard::parse(text).expect("board must parse");
        assert_eq!(islands_to_tie(&board).len(), 1);
    }

    /// The net spelling comes from the parsed net table, not from matching two
    /// indentations: a valid board with its table on one line, or indented some
    /// other way, still takes a numeric net code.
    #[test]
    fn a_net_table_in_any_whitespace_gets_a_numeric_via() {
        let board = board("");
        let vias = islands_to_tie(&board);
        for text in [
            "(kicad_pcb (layers (0 \"F.Cu\" signal) (2 \"B.Cu\" signal)) (net 0 \"\") (net 1 \"GND\"))",
            "(kicad_pcb\n    (layers (0 \"F.Cu\" signal) (2 \"B.Cu\" signal))\n    (net 0 \"\")\n    (net 1 \"GND\")\n)",
            "(kicad_pcb\r\n\t\t(layers (0 \"F.Cu\" signal) (2 \"B.Cu\" signal))\r\n\t\t(net  0  \"\")\r\n\t\t(net  1  \"GND\")\r\n)",
        ] {
            let tied = with_vias(text, &board, &vias).expect("tied");
            let back = PcbBoard::parse(&tied).expect("parses");
            assert_eq!(back.vias.len(), 1, "{text}");
            assert_eq!(back.vias[0].net, Some(1), "numeric code for {text}");
        }
    }

    /// KiCad 10 names the net of every track and via but keeps `(net 6 "GND")`
    /// on pads, so a parsed net table must not turn added copper numeric.
    #[test]
    fn copper_added_to_a_board_that_names_its_nets_names_its_net() {
        let text = r#"(kicad_pcb (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
          (footprint "X" (layer "F.Cu") (at 0 0)
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net 6 "GND")))
          (segment (start 5 5) (end 6 5) (width 0.2) (layer "F.Cu") (net "GND")))"#;
        let board = PcbBoard::parse(text).expect("parses");
        assert!(!board.nets.is_empty());
        let stub = add_stub(text, &board, "GND", "F.Cu", (0.0, 0.0), (1.0, 0.0));
        assert!(stub.contains("(net \"GND\")"), "{stub}");
        let via = TieVia {
            net: "GND".to_string(),
            at: Point::new(mm_to_nm(1.0), mm_to_nm(2.0)),
            size_nm: 600_000,
            drill_nm: 300_000,
        };
        let tied = with_vias(text, &board, &[via]).expect("tied");
        assert!(tied.contains("(net \"GND\")"), "{tied}");
        let back = PcbBoard::parse(&stub).expect("parses");
        assert_eq!(back.segments.len(), 2);
        assert!(
            back.segments
                .iter()
                .all(|s| s.net_name.as_deref() == Some("GND"))
        );
    }

    /// A ground pad too fine for a tie via, alone in a pour island, is joined
    /// to a via on the main pour by a short track.
    #[test]
    fn an_island_holding_a_fine_pad_is_tied_by_a_via_and_a_stub() {
        let text = r#"(kicad_pcb
          (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
          (net 0 "") (net 1 "GND")
          (footprint "X" (layer "F.Cu") (at 10 10)
            (property "Reference" "J1")
            (pad "1" smd rect (at 0 0) (size 0.3 1.5) (layers "F.Cu") (net 1 "GND")))
          (zone (net 1) (net_name "GND") (layer "F.Cu") (fill yes)
            (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
            (filled_polygon (layer "F.Cu") (pts (xy 9.6 9) (xy 10.4 9) (xy 10.4 11) (xy 9.6 11))))
          (zone (net 1) (net_name "GND") (layer "B.Cu") (fill yes)
            (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
            (filled_polygon (layer "B.Cu") (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))))"#;
        let board = PcbBoard::parse(text).expect("parses");
        let plan = plan_ties(&board, &ViaDeclarations::new());
        assert_eq!(plan.vias.len(), 1, "{plan:?}");
        assert_eq!(plan.stubs.len(), 1, "{plan:?}");
        let stub = &plan.stubs[0];
        assert_eq!(stub.layer, "F.Cu");
        assert_eq!(
            stub.path.last(),
            Some(&plan.vias[0].at),
            "the track ends at the via"
        );
        let start = stub.path[0];
        assert!(
            (start.x_mm() - 10.0).abs() < 1e-6 && (start.y_mm() - 10.0).abs() < 1e-6,
            "the track starts at the pad: {stub:?}"
        );
        let tied = add_track(
            text,
            &board,
            "GND",
            "F.Cu",
            (10.0, 10.0),
            (12.0, 10.0),
            0.15,
        );
        assert!(PcbBoard::parse(&tied).is_ok());
    }

    #[test]
    fn a_board_without_a_net_table_takes_the_net_by_name() {
        let board = PcbBoard::parse(r#"(kicad_pcb (layers (0 "F.Cu" signal) (2 "B.Cu" signal)))"#)
            .expect("parses");
        assert!(board.nets.is_empty());
        let via = TieVia {
            net: "GND".to_string(),
            at: Point::new(mm_to_nm(1.0), mm_to_nm(2.0)),
            size_nm: 600_000,
            drill_nm: 300_000,
        };
        let text = r#"(kicad_pcb (layers (0 "F.Cu" signal) (2 "B.Cu" signal)))"#;
        let tied = with_vias(text, &board, &[via]).expect("tied");
        assert!(tied.contains("(net \"GND\")"), "{tied}");
    }

    const REACH: f64 = DEFAULT_REACH_MM;

    /// GND pours on both layers, `layers` declared, one signal via at (10, 10)
    /// and `extra`.
    fn stitched_text(layers: &str, extra: &str) -> String {
        format!(
            r#"(kicad_pcb
              (layers {layers})
              (net 0 "") (net 1 "GND") (net 2 "SIG") (net 3 "VSSA")
              (via (at 10 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 2))
              {extra}
              (zone (net 1) (net_name "GND") (layer "F.Cu") (fill yes)
                (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
                (filled_polygon (layer "F.Cu") (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20))))
              (zone (net 1) (net_name "GND") (layer "B.Cu") (fill yes)
                (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
                (filled_polygon (layer "B.Cu") (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))))
            "#
        )
    }

    fn stitched_board(extra: &str) -> PcbBoard {
        PcbBoard::parse(&stitched_text(
            r#"(0 "F.Cu" signal) (2 "B.Cu" signal)"#,
            extra,
        ))
        .expect("board must parse")
    }

    fn at_mm(via: &TieVia) -> (f64, f64) {
        (via.at.x_mm(), via.at.y_mm())
    }

    /// [`stitched_text`] on four layers, with an inner ground plane when `plane`,
    /// a ground via that serves the signal via, and `extra`.
    fn plane_board(plane: bool, extra: &str) -> PcbBoard {
        let inner = if plane {
            r#"(zone (net 1) (net_name "GND") (layer "In1.Cu") (fill yes)
              (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
              (filled_polygon (layer "In1.Cu") (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20))))"#
        } else {
            ""
        };
        PcbBoard::parse(&stitched_text(
            r#"(0 "F.Cu" signal) (4 "In1.Cu" power) (6 "In2.Cu" power) (2 "B.Cu" signal)"#,
            &format!(
                r#"(via (at 11 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1)) {inner} {extra}"#
            ),
        ))
        .expect("board must parse")
    }

    /// A four-layer board whose front ground fill is an isolated island around
    /// the target pad, rather than a continuous pour reaching the nearby via/pin.
    fn isolated_front_pour_board(extra: &str) -> PcbBoard {
        let inner = r#"(zone (net 1) (net_name "GND") (layer "In1.Cu") (fill yes)
          (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
          (filled_polygon (layer "In1.Cu") (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20))))"#;
        let mut board = stitched_text(
            r#"(0 "F.Cu" signal) (4 "In1.Cu" power) (6 "In2.Cu" power) (2 "B.Cu" signal)"#,
            &format!(
                r#"(via (at 11 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1)) {inner} {extra}"#
            ),
        );
        let full_front_fill =
            r#"(filled_polygon (layer "F.Cu") (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))"#;
        let isolated_front_fill =
            r#"(filled_polygon (layer "F.Cu") (pts (xy 24 8) (xy 26 8) (xy 26 12) (xy 24 12)))"#;
        assert!(board.contains(full_front_fill), "fixture changed");
        board = board.replace(full_front_fill, isolated_front_fill);
        PcbBoard::parse(&board).expect("board must parse")
    }

    /// A ground pad of a part `name` at `(x, 10)`.
    fn ground_part(name: &str, x: f64, pad: &str) -> String {
        format!(
            r#"(footprint "p" (layer "F.Cu") (at {x} 10) (property "Reference" "{name}")
              (pad "2" {pad} (net 1 "GND")))"#
        )
    }

    const CHIP_PAD: &str = r#"smd rect (at 0 0) (size 0.6 0.6) (layers "F.Cu")"#;

    #[test]
    fn a_ground_pad_far_from_the_plane_gets_a_via_and_its_neighbour_shares_it() {
        let pads = ground_part("C1", 25.0, CHIP_PAD) + &ground_part("C2", 28.0, CHIP_PAD);
        let board = plane_board(true, &pads);
        let plan = plan_all(&board, REACH);
        assert_eq!(plan.vias.len(), 1, "{plan:?}");
        assert!(plan.advisory.is_empty(), "{plan:?}");
        let at = at_mm(&plan.vias[0]);
        assert_eq!(plan.vias[0].net, "GND");
        for footprint in &board.footprints {
            let gap = PadBox::copper(&footprint.pads[0]).distance(at);
            assert!(gap > 0.0, "beside the pad, not in it: {at:?}");
            assert!(gap <= GROUND_PAD_REACH_MM + EPS, "{at:?}");
        }
        let apart = plan_all(
            &plane_board(
                true,
                &(ground_part("C1", 20.0, CHIP_PAD) + &ground_part("C2", 30.0, CHIP_PAD)),
            ),
            REACH,
        );
        assert_eq!(apart.vias.len(), 2, "{apart:?}");
    }

    #[test]
    fn a_ground_pads_via_keeps_the_usual_gap_where_there_is_room() {
        let board = plane_board(
            true,
            &(ground_part("C1", 25.0, CHIP_PAD)
                + r#"(segment (start 20 10.6) (end 30 10.6) (width 0.2) (layer "B.Cu") (net 2))
                  (segment (start 20 9.4) (end 30 9.4) (width 0.2) (layer "B.Cu") (net 2))"#),
        );
        let tight = ViaDeclarations {
            clearance_mm: Some(0.1),
            ..ViaDeclarations::new()
        };
        let plan = plan_all_with(&board, REACH, &Ground::default(), &tight);
        assert_eq!(plan.vias.len(), 1, "{plan:?}");
        let at = at_mm(&plan.vias[0]);
        let gap = |y: f64| (at.1 - y).abs() - 0.1 - 0.3;
        assert!(gap(10.6).min(gap(9.4)) >= VIA_GAP_MM - EPS, "{at:?}");
    }

    #[test]
    fn a_ground_pad_already_near_the_plane_gets_no_via() {
        let near_via = plane_board(true, &ground_part("C1", 12.5, CHIP_PAD));
        assert!(plan_all(&near_via, REACH).vias.is_empty());
        let pin = r#"thru_hole circle (at 0 0) (size 1.6 1.6) (drill 0.9) (layers "*.Cu")"#;
        let near_pin = plane_board(
            true,
            &(ground_part("J1", 25.0, pin) + &ground_part("C1", 27.0, CHIP_PAD)),
        );
        assert!(plan_all(&near_pin, REACH).vias.is_empty());
    }

    #[test]
    fn a_nearby_ground_via_only_serves_a_pad_when_its_land_joins_the_pad_pour() {
        let board = isolated_front_pour_board(
            &(ground_part("C1", 25.0, CHIP_PAD)
                + r#"(via (at 26.8 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))"#),
        );
        let plan = plan_all(&board, REACH);
        assert_eq!(plan.vias.len(), 1, "{plan:?}");
        let pad = PadBox::copper(&board.footprints[0].pads[0]);
        assert!(pad.distance(at_mm(&plan.vias[0])) <= GROUND_PAD_REACH_MM + EPS);
        assert!(plan.advisory.is_empty(), "{plan:?}");
    }

    #[test]
    fn a_nearby_ground_pin_only_serves_a_pad_when_its_copper_joins_the_pad_pour() {
        let pin = r#"thru_hole circle (at 0 0) (size 1.6 1.6) (drill 0.9) (layers "*.Cu")"#;
        let board = isolated_front_pour_board(
            &(ground_part("C1", 25.0, CHIP_PAD) + &ground_part("J1", 27.0, pin)),
        );
        let plan = plan_all(&board, REACH);
        assert_eq!(plan.vias.len(), 1, "{plan:?}");
        let pad = PadBox::copper(
            &board
                .footprints
                .iter()
                .find(|f| f.reference == "C1")
                .expect("C1")
                .pads[0],
        );
        assert!(pad.distance(at_mm(&plan.vias[0])) <= GROUND_PAD_REACH_MM + EPS);
        assert!(plan.advisory.is_empty(), "{plan:?}");
    }

    #[test]
    fn a_board_with_no_inner_ground_plane_gets_no_pad_via() {
        let board = plane_board(false, &ground_part("C1", 25.0, CHIP_PAD));
        assert_eq!(plan_all(&board, REACH), TiePlan::default());
    }

    #[test]
    fn a_ground_pad_with_no_room_for_a_via_is_reported() {
        let walled = ground_part("C1", 25.0, CHIP_PAD)
            + r#"(zone (net 0) (net_name "") (layers "F.Cu" "B.Cu")
              (keepout (tracks allowed) (vias not_allowed) (pads allowed) (copperpour allowed))
              (polygon (pts (xy 20 5) (xy 30 5) (xy 30 15) (xy 20 15))))"#;
        let plan = plan_all(&plane_board(true, &walled), REACH);
        assert!(plan.vias.is_empty(), "{plan:?}");
        assert!(
            plan.advisory.len() == 1 && plan.advisory[0].contains("C1.2"),
            "{plan:?}"
        );
    }

    #[test]
    fn return_via_skips_ink_and_reports_when_no_clear_site_remains() {
        let ground = Ground::default().with_manufacturer("jlc-standard");
        let plan = |board: &PcbBoard| stitch(board, REACH, &[], &ground, &ViaDeclarations::new());
        let first = &plan(&stitched_board("")).vias[0];
        let (x, y) = at_mm(first);
        let board = stitched_board(&format!(
            r#"(gr_line (start {} {y}) (end {} {y}) (stroke (width 0.15) (type solid)) (layer "B.SilkS"))"#,
            x - 0.1,
            x + 0.1
        ));
        let profile = synth_drc::ManufacturerProfile::jlc_standard();
        let clears = |v: &TieVia| {
            synth_drc::dfm::via_clears_silk(&board, v.at, v.drill_nm, profile.min_silk_to_hole_nm)
        };
        assert!(!clears(first));
        let next = plan(&board);
        assert_eq!(next.vias.len(), 1);
        assert!(clears(&next.vias[0]));
        let blocked = stitched_board(
            r#"(gr_rect (start 5 5) (end 15 15) (stroke (width 0.1) (type solid)) (fill yes) (layer "F.SilkS"))"#,
        );
        let unavailable = plan(&blocked);
        assert!(unavailable.vias.is_empty());
        assert_eq!(unavailable.advisory.len(), 1);
    }

    /// The land of a return via may reach into the clearance the fill keeps from
    /// foreign copper, since the keep-out holds the board's own gap there, but it
    /// may not leave the extent of the copper at the board edge.
    #[test]
    fn a_return_via_may_sit_close_to_a_cutout_in_the_fill_but_not_at_the_board_edge() {
        let l_shape = [
            (0.0, 0.0),
            (20.0, 0.0),
            (20.0, 10.0),
            (10.0, 10.0),
            (10.0, 20.0),
            (0.0, 20.0),
        ];
        let points: Vec<Point> = l_shape
            .iter()
            .map(|&(x, y)| Point::new(mm_to_nm(x), mm_to_nm(y)))
            .collect();
        let region = Region::new("B.Cu", &points).expect("a region");
        let regions = [region];
        let radius = 0.23;
        // 0.1 mm from the notch's wall: inside the fill, far from the board edge.
        assert!(pour_room_within(
            &regions,
            "B.Cu",
            fill_bounds(&regions, "B.Cu"),
            (9.9, 15.0),
            radius
        ));
        // 0.1 mm from the board edge: the land would leave the copper.
        assert!(!pour_room_within(
            &regions,
            "B.Cu",
            fill_bounds(&regions, "B.Cu"),
            (0.1, 5.0),
            radius
        ));
        // Outside the fill, or on another layer, there is no room.
        assert!(!pour_room_within(
            &regions,
            "B.Cu",
            fill_bounds(&regions, "B.Cu"),
            (15.0, 15.0),
            radius
        ));
        assert!(!pour_room_within(
            &regions,
            "F.Cu",
            fill_bounds(&regions, "F.Cu"),
            (5.0, 5.0),
            radius
        ));
    }

    /// A rule area that keeps vias out, such as a mounting hole's screw-head keepout,
    /// is an obstacle to a return via like a pad is: the ground via never sits in it.
    #[test]
    fn a_return_via_stays_out_of_a_keepout_that_refuses_vias() {
        let board = stitched_board("");
        let free = stitch(
            &board,
            REACH,
            &[],
            &Ground::default(),
            &ViaDeclarations::new(),
        )
        .vias;
        assert_eq!(free.len(), 1, "an unobstructed board takes one ground via");
        let keepout = stitched_board(
            r#"(zone (net 0) (net_name "") (layers "F.Cu" "B.Cu") (keepout (tracks not_allowed) (vias not_allowed) (pads allowed) (copperpour not_allowed))
                 (polygon (pts (xy 6 6) (xy 14 6) (xy 14 14) (xy 6 14))))"#,
        );
        let placed = stitch(
            &keepout,
            REACH,
            &[],
            &Ground::default(),
            &ViaDeclarations::new(),
        )
        .vias;
        for via in &placed {
            let (x, y) = at_mm(via);
            assert!(
                !(6.0..=14.0).contains(&x) || !(6.0..=14.0).contains(&y),
                "a ground via at ({x}, {y}) sits in the keepout"
            );
        }
    }

    /// A pad that asks 2 mm of other nets keeps an added via that far off, on
    /// its own net's via no further than the rule's gap.
    #[test]
    fn an_added_via_keeps_the_clearance_a_pad_asks_for_itself() {
        let text = r#"(kicad_pcb (net 1 "SENSE") (net 2 "GND")
          (footprint "S" (layer "F.Cu") (at 10 10)
            (pad "1" smd rect (at 0 0) (size 2 2) (layers "F.Cu") (clearance 2) (net 1 "SENSE")))
          (footprint "C" (layer "F.Cu") (at 30 10) (clearance 1)
            (pad "1" smd rect (at 0 0) (size 2 2) (layers "F.Cu") (net 1 "SENSE"))))"#;
        let board = crate::pcb_read::PcbBoard::parse(text).expect("parses");
        let pads: Vec<_> = board.pads().collect();
        assert_eq!(
            (pads[0].clearance_nm, pads[1].clearance_nm),
            (2_000_000, 1_000_000)
        );
        let gap = 0.2;
        let ground = Keepout::from_board(&board, "GND", gap);
        // The pad's edge is at x = 11. A via of radius 0.3 needs its centre
        // 2.3 mm from it, not the rule's 0.5 mm; the footprint's 1 mm, 1.3 mm.
        let clear = |keepout: &Keepout, x: f64| keepout.clear((x, 10.0), 0.3);
        assert!(!clear(&ground, 13.2) && clear(&ground, 13.35));
        assert!(!clear(&ground, 28.0) && clear(&ground, 27.65));
        // Its own net's via answers to the rule alone.
        let sense = Keepout::from_board(&board, "SENSE", gap);
        assert!(clear(&sense, 11.55) && !clear(&sense, 11.4));
        // Clearance is a rounded offset from the pad, not an enlarged box:
        // this diagonal is 2.305 mm from the pad's corner and clears 2 mm.
        assert!(ground.clear((12.63, 12.63), 0.3));
        assert!(!ground.clear((12.62, 12.62), 0.3));
    }

    /// A return via keeps the copper the board's own rules ask around it: the
    /// declared class clearance, and the hole clearance less the ring. With a 0.127
    /// mm class clearance that is closer than the fixed 0.2 mm, so the ground via
    /// sits nearer the signal via it serves.
    #[test]
    fn a_return_via_follows_the_boards_declared_clearance_not_the_fixed_gap() {
        let board = stitched_board("");
        let nearest = |declared: &ViaDeclarations| {
            let vias = stitch(&board, REACH, &[], &Ground::default(), declared).vias;
            assert_eq!(vias.len(), 1, "{vias:?}");
            let (x, y) = at_mm(&vias[0]);
            (x - 10.0).hypot(y - 10.0)
        };
        let fixed = nearest(&ViaDeclarations::new());
        let declared = ViaDeclarations {
            clearance_mm: Some(0.127),
            hole_clearance_mm: Some(0.2),
            ..ViaDeclarations::new()
        };
        assert!(
            nearest(&declared) < fixed - 0.01,
            "a 0.127 mm clearance lets the ground via sit nearer than the fixed gap's {fixed}"
        );
        // The hole clearance still governs when it asks more than the class does.
        let strict = ViaDeclarations {
            clearance_mm: Some(0.127),
            hole_clearance_mm: Some(0.6),
            ..ViaDeclarations::new()
        };
        assert!((strict.return_gap_mm(600_000, 300_000) - 0.45).abs() < 1e-9);
        assert!((declared.return_gap_mm(460_000, 200_000) - 0.127).abs() < 1e-9);
        assert!((ViaDeclarations::new().return_gap_mm(600_000, 300_000) - VIA_GAP_MM).abs() < 1e-9);
    }

    /// A net that declares a medium edge looks for its return via in a wider window:
    /// a ground via 3 mm away serves it, where a fast net gets a new one beside it.
    #[test]
    fn a_medium_edge_net_is_served_by_a_ground_via_in_the_wider_window() {
        let board = stitched_board(
            r#"(via (at 13 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))"#,
        );
        let fast = stitch(
            &board,
            REACH,
            &[],
            &Ground::default(),
            &ViaDeclarations::new(),
        );
        assert_eq!(
            fast.vias.len(),
            1,
            "a fast net wants a ground via within a dielectric height: {:?}",
            fast.vias
        );
        let medium = Ground::default().with_medium(&["SIG".to_string()]);
        let served = stitch(&board, REACH, &[], &medium, &ViaDeclarations::new());
        assert!(
            served.vias.is_empty() && served.advisory.is_empty(),
            "a medium net accepts the ground via 3 mm away: {:?}",
            served.vias
        );
        let far = stitched_board(
            r#"(via (at 17 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))"#,
        );
        let beyond = stitch(&far, REACH, &[], &medium, &ViaDeclarations::new());
        assert_eq!(
            beyond.vias.len(),
            1,
            "a ground via 7 mm away is outside the medium window: {:?}",
            beyond.vias
        );
    }

    #[test]
    fn a_layer_change_without_a_ground_via_gets_one_beside_it() {
        let vias = stitch_vias(&stitched_board(""), REACH, &[]);
        assert_eq!(vias.len(), 1, "{vias:?}");
        let at = at_mm(&vias[0]);
        assert_eq!(vias[0].net, "GND");
        assert!((at.0 - 10.0).abs() <= REACH && (at.1 - 10.0).abs() <= REACH);
        assert!(
            (at.0 - 10.0).hypot(at.1 - 10.0) >= 0.8,
            "clear of the signal via: {at:?}"
        );
    }

    /// A 0.6 mm via needs 0.8 mm between centres, so inside a window of 0.64 mm
    /// along either axis the only room is out on the diagonal, past the last
    /// grid step. The thin 4-layer stackup the buck board declares has exactly
    /// that window.
    #[test]
    fn a_tight_window_still_gets_a_return_via_on_the_diagonal() {
        const TIGHT: f64 = 0.64;
        let vias = stitch_vias(&stitched_board(""), TIGHT, &[]);
        assert_eq!(vias.len(), 1, "{vias:?}");
        let at = at_mm(&vias[0]);
        assert!(
            (at.0 - 10.0).abs() <= TIGHT && (at.1 - 10.0).abs() <= TIGHT,
            "{at:?}"
        );
        assert!((at.0 - 10.0).hypot(at.1 - 10.0) >= 0.8, "{at:?}");
    }

    /// A slow net is not given a return via and the router reports nothing for
    /// it: the DRC pass lists its layer change as `W-SYNTH-DRC-016`. A critical
    /// net with no room for one is listed for the review.
    #[test]
    fn a_slow_net_with_no_room_for_a_return_via_is_not_reported_and_a_critical_net_is_listed() {
        let blocker = r#"(footprint "R" (at 0 0) (layer "F.Cu")
            (pad "1" smd rect (at 10 10) (size 6 6) (layers "F.Cu") (net 3)))"#;
        let board = stitched_board(blocker);

        let slow = Ground::default().with_critical(&["CLK".to_string()]);
        let plan = plan_all_with(&board, REACH, &slow, &ViaDeclarations::new());
        assert!(plan.unresolved.is_empty(), "{plan:?}");
        assert!(plan.advisory.is_empty(), "{plan:?}");

        let fast = Ground::default().with_critical(&["SIG".to_string()]);
        let plan = plan_all_with(&board, REACH, &fast, &ViaDeclarations::new());
        assert!(plan.unresolved.is_empty(), "{plan:?}");
        assert_eq!(plan.advisory.len(), 1, "{plan:?}");

        let strict = plan_all_with(&board, REACH, &Ground::default(), &ViaDeclarations::new());
        assert_eq!(
            strict.advisory.len(),
            1,
            "no list means every net: {strict:?}"
        );
    }

    /// A net that carries no fast edge is not given a return via even where
    /// there is room for one, and a critical net is.
    #[test]
    fn a_slow_net_with_room_for_a_return_via_is_not_given_one() {
        let board = stitched_board("");

        let slow = Ground::default().with_critical(&["CLK".to_string()]);
        let plan = plan_all_with(&board, REACH, &slow, &ViaDeclarations::new());
        assert!(plan.vias.is_empty(), "{plan:?}");
        assert!(plan.unresolved.is_empty(), "{plan:?}");

        let fast = Ground::default().with_critical(&["SIG".to_string()]);
        let plan = plan_all_with(&board, REACH, &fast, &ViaDeclarations::new());
        assert_eq!(plan.vias.len(), 1, "{plan:?}");

        let strict = plan_all_with(&board, REACH, &Ground::default(), &ViaDeclarations::new());
        assert_eq!(strict.vias.len(), 1, "no list means every net: {strict:?}");
    }

    /// A slow via that sits first must not take the only spot a fast via near it
    /// can use: the fast net still gets its return via within reach.
    #[test]
    fn a_slow_via_does_not_take_the_spot_a_nearby_fast_via_needs() {
        let board = stitched_board(
            r#"(net 4 "RF")
              (via (at 12.5 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 4))"#,
        );
        let critical = Ground::default().with_critical(&["RF".to_string()]);
        let plan = plan_all_with(&board, REACH, &critical, &ViaDeclarations::new());
        // The slow via at (10, 10) is 2.5 mm from the fast one, beyond REACH, so a
        // return via added for the slow net could not serve it: one via means the
        // slow net was not given one.
        assert_eq!(plan.vias.len(), 1, "{plan:?}");
        let (x, y) = at_mm(&plan.vias[0]);
        let to_fast = ((x - 12.5).powi(2) + (y - 10.0).powi(2)).sqrt();
        assert!(
            to_fast <= REACH,
            "return via {to_fast} mm from the fast via: {plan:?}"
        );
    }

    /// A signal via that cannot be given a return must be reported, not skipped:
    /// W-SYNTH-DRC-016 is a warning, so a silent skip would let the candidate be
    /// promoted with the return path still missing.
    #[test]
    fn a_signal_via_with_no_legal_spot_for_a_return_is_reported() {
        // A 6 mm pad round the via covers every spot within the reach.
        let blocker = r#"(footprint "R" (at 0 0) (layer "F.Cu")
            (pad "1" smd rect (at 10 10) (size 6 6) (layers "F.Cu") (net 3)))"#;
        let board = stitched_board(blocker);
        let plan = plan_all(&board, REACH);
        assert!(plan.vias.is_empty(), "{plan:?}");
        assert!(plan.unresolved.is_empty(), "{plan:?}");
        assert_eq!(plan.advisory.len(), 1, "{plan:?}");
        assert!(
            plan.advisory[0].contains("no ground return via"),
            "{plan:?}"
        );
        // The free board resolves it, so the finding is the blockage's.
        assert!(plan_all(&stitched_board(""), REACH).advisory.is_empty());
    }

    /// Beside a fine-pitch pad row (a QFN breakout) the pads leave no room for a
    /// return via, whatever the search tries, so a signal via there is listed
    /// for the review instead of holding the board back.
    #[test]
    fn a_signal_via_in_a_fine_pitch_breakout_with_no_room_is_an_advisory() {
        let breakout = FINE_PITCH_BREAKOUT;
        let ground = Ground::default().with_fine_pitch_advisory(true);
        let plan = plan_all_with(
            &stitched_board(breakout),
            REACH,
            &ground,
            &ViaDeclarations::new(),
        );
        assert!(plan.vias.is_empty(), "{plan:?}");
        assert!(plan.unresolved.is_empty(), "{plan:?}");
        assert_eq!(plan.advisory.len(), 1, "{plan:?}");
        assert!(plan.advisory[0].contains("fine-pitch"), "{plan:?}");
    }

    /// Without the opt-in the same breakout is still an advisory, with the
    /// general wording.
    #[test]
    fn a_fine_pitch_breakout_with_no_room_is_an_advisory_without_the_opt_in() {
        let breakout = FINE_PITCH_BREAKOUT;
        let plan = plan_all(&stitched_board(breakout), REACH);
        assert!(plan.unresolved.is_empty(), "{plan:?}");
        assert_eq!(plan.advisory.len(), 1, "{plan:?}");
        assert!(!plan.advisory[0].contains("fine-pitch"), "{plan:?}");
    }

    /// A ground net the DRC knows by topology, not by name, is ground here too.
    #[test]
    fn a_ground_net_named_for_neither_gnd_nor_vss_is_ground_when_listed() {
        let text = stitched_text(r#"(0 "F.Cu" signal) (2 "B.Cu" signal)"#, "")
            .replace("\"GND\"", "\"POWER_RETURN\"");
        let board = PcbBoard::parse(&text).expect("board must parse");
        assert!(
            stitch_vias(&board, REACH, &[]).is_empty(),
            "by name alone nothing here is ground"
        );
        let ground = Ground::new(&["POWER_RETURN".to_string()]);
        let plan = plan_all_with(&board, REACH, &ground, &ViaDeclarations::new());
        assert_eq!(plan.vias.len(), 1, "{plan:?}");
        assert_eq!(plan.vias[0].net, "POWER_RETURN");
    }

    #[test]
    fn a_layer_change_with_a_ground_via_near_it_gets_nothing() {
        let near = r#"(via (at 11 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))"#;
        assert!(stitch_vias(&stitched_board(near), REACH, &[]).is_empty());
    }

    #[test]
    fn return_window_includes_the_last_nanometre_on_both_axes() {
        let board = |x: &str| {
            let via = format!(
                r#"(via (at {x} 11.53) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))"#
            );
            let text = stitched_text(r#"(0 "F.Cu" signal) (2 "B.Cu" signal)"#, &via)
                .replace("(at 10 10)", "(at 18.80 10)");
            PcbBoard::parse(&text).unwrap()
        };
        assert!(stitch_vias(&board("17.27"), REACH, &[]).is_empty());
        assert_eq!(stitch_vias(&board("17.269999"), REACH, &[]).len(), 1);
    }

    #[test]
    fn two_signal_vias_share_one_return_via() {
        let second = r#"(via (at 10.5 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 2))"#;
        assert_eq!(stitch_vias(&stitched_board(second), REACH, &[]).len(), 1);
    }

    #[test]
    fn no_return_via_is_added_where_one_layer_has_no_pour() {
        let text = r#"(kicad_pcb
          (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
          (net 0 "") (net 1 "GND") (net 2 "SIG")
          (via (at 10 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 2))
          (zone (net 1) (net_name "GND") (layer "B.Cu") (fill yes)
            (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
            (filled_polygon (layer "B.Cu") (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))))"#;
        let board = PcbBoard::parse(text).expect("parses");
        assert!(stitch_vias(&board, REACH, &[]).is_empty());
    }

    /// Foreign pads leave a corridor round the signal via too narrow for the
    /// usual 0.6 mm return via but wide enough for a compact one, which the
    /// board's own 0.127 mm clearance still allows.
    #[test]
    fn a_compact_return_via_fits_where_the_usual_one_does_not() {
        let frame = r#"(footprint "U" (at 0 0) (layer "F.Cu")
            (pad "1" smd rect (at 10 11.475) (size 4 1.05) (layers "F.Cu") (net 3))
            (pad "2" smd rect (at 10 8.525) (size 4 1.05) (layers "F.Cu") (net 3))
            (pad "3" smd rect (at 8.525 10) (size 1.05 1.9) (layers "F.Cu") (net 3))
            (pad "4" smd rect (at 11.475 10) (size 1.05 1.9) (layers "F.Cu") (net 3)))"#;
        let vias = stitch_vias(&stitched_board(frame), REACH, &[]);
        assert_eq!(vias.len(), 1, "{vias:?}");
        assert_eq!(vias[0].net, "GND");
        assert_eq!(vias[0].size_nm, 460_000);
        assert_eq!(vias[0].drill_nm, 200_000);
    }

    /// Under a ball grid the outer layer holds no pour, but two inner planes do: the
    /// return via lands in those, not in an outer pour.
    #[test]
    fn a_return_via_lands_in_two_inner_planes_when_the_outer_layers_hold_no_pour() {
        let plane = |layer: &str| {
            format!(
                r#"(zone (net 1) (net_name "GND") (layer "{layer}") (fill yes)
                  (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
                  (filled_polygon (layer "{layer}") (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20))))"#
            )
        };
        let text = format!(
            r#"(kicad_pcb
              (layers (0 "F.Cu" signal) (1 "In1.Cu" signal) (2 "In2.Cu" signal) (31 "B.Cu" signal))
              (net 0 "") (net 1 "GND") (net 2 "SIG")
              (via (at 10 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 2))
              {} {})"#,
            plane("In1.Cu"),
            plane("In2.Cu")
        );
        let board = PcbBoard::parse(&text).expect("parses");
        assert_eq!(stitch_vias(&board, REACH, &[]).len(), 1);
    }

    /// A net with no spot for a return via is an advisory, whatever edge rate
    /// the design declares for it.
    #[test]
    fn a_net_with_no_room_for_a_return_via_is_an_advisory_whatever_its_edge_rate() {
        let text = r#"(kicad_pcb
          (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
          (net 0 "") (net 1 "GND") (net 2 "SIG")
          (via (at 10 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 2))
          (zone (net 1) (net_name "GND") (layer "B.Cu") (fill yes)
            (polygon (pts (xy 0 0) (xy 3 0) (xy 3 3) (xy 0 3)))
            (filled_polygon (layer "B.Cu") (pts (xy 0 0) (xy 3 0) (xy 3 3) (xy 0 3)))))"#;
        let board = PcbBoard::parse(text).expect("parses");
        let medium = Ground::default().with_medium(&["SIG".to_string()]);
        let plan = stitch(&board, REACH, &[], &medium, &ViaDeclarations::new());
        assert_eq!(plan.advisory.len(), 1, "{:?}", plan.advisory);
        assert!(
            plan.advisory[0].contains("no ground return via"),
            "{:?}",
            plan.advisory
        );
        let fast = stitch(
            &board,
            REACH,
            &[],
            &Ground::default(),
            &ViaDeclarations::new(),
        );
        assert_eq!(fast.advisory.len(), 1, "{:?}", fast.advisory);
    }

    /// With no free spot in reach, a ground pad within reach takes the return via
    /// in the pad where the process fills and caps one, and is left alone where
    /// it does not.
    #[test]
    fn a_return_via_goes_in_a_ground_pad_when_no_free_spot_is_in_reach() {
        let text = r#"(kicad_pcb
          (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
          (net 0 "") (net 1 "GND") (net 2 "SIG")
          (footprint "C" (at 0 0) (layer "F.Cu") (property "Reference" "U1")
            (pad "1" smd rect (at 10.7 10.5) (size 0.5 0.5) (layers "F.Cu") (net 1)))
          (via (at 10 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 2))
          (zone (net 1) (net_name "GND") (layer "B.Cu") (fill yes)
            (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
            (filled_polygon (layer "B.Cu") (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))))"#;
        let board = PcbBoard::parse(text).expect("parses");
        let none = stitch(
            &board,
            REACH,
            &[],
            &Ground::default(),
            &ViaDeclarations::new(),
        );
        assert!(
            none.vias.is_empty(),
            "no free spot, no in-pad process: {:?}",
            none.vias
        );
        let ground = Ground::default()
            .with_in_pad_via(350_000, 200_000)
            .with_underpad(&["U1".to_string()]);
        let placed = stitch(&board, REACH, &[], &ground, &ViaDeclarations::new());
        assert_eq!(placed.vias.len(), 1, "{:?}", placed.vias);
        let via = &placed.vias[0];
        assert_eq!(at_mm(via), (10.7, 10.5));
        assert_eq!((via.size_nm, via.drill_nm), (350_000, 200_000));
    }

    /// The same board with the pad on the back: a through via reaches either side, so
    /// a ground ball on the back of a BGA is as good a place for the return via as
    /// one on the front.
    #[test]
    fn a_return_via_goes_in_a_ground_pad_on_the_back_layer_too() {
        let text = r#"(kicad_pcb
          (layers (0 "F.Cu" signal) (4 "In1.Cu" signal) (6 "In2.Cu" signal) (2 "B.Cu" signal))
          (net 0 "") (net 1 "GND") (net 2 "SIG")
          (footprint "C" (at 0 0) (layer "B.Cu") (property "Reference" "U1")
            (pad "1" smd rect (at 10.7 10.5) (size 0.5 0.5) (layers "B.Cu") (net 1)))
          (via (at 10 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 2))
          (zone (net 1) (net_name "GND") (layer "In1.Cu") (fill yes)
            (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
            (filled_polygon (layer "In1.Cu") (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))))"#;
        let board = PcbBoard::parse(text).expect("parses");
        let ground = Ground::default()
            .with_in_pad_via(350_000, 200_000)
            .with_underpad(&["U1".to_string()]);
        let placed = stitch(&board, REACH, &[], &ground, &ViaDeclarations::new());
        assert_eq!(placed.vias.len(), 1, "{:?}", placed.vias);
        assert_eq!(at_mm(&placed.vias[0]), (10.7, 10.5));
    }

    /// Only a component that declares the under-pad escape has a pad the filled and
    /// capped via may sit in: the DRC exempts no ring anywhere else, so a ground pad
    /// of any other component is not a place for a return via.
    #[test]
    fn a_return_via_does_not_go_in_a_pad_of_a_component_that_declares_no_escape() {
        let text = r#"(kicad_pcb
          (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
          (net 0 "") (net 1 "GND") (net 2 "SIG")
          (footprint "C" (at 0 0) (layer "F.Cu") (property "Reference" "C7")
            (pad "1" smd rect (at 10.7 10.5) (size 0.5 0.5) (layers "F.Cu") (net 1)))
          (via (at 10 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 2))
          (zone (net 1) (net_name "GND") (layer "B.Cu") (fill yes)
            (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
            (filled_polygon (layer "B.Cu") (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))))"#;
        let board = PcbBoard::parse(text).expect("parses");
        let ground = Ground::default()
            .with_in_pad_via(350_000, 200_000)
            .with_underpad(&["U1".to_string()]);
        let placed = stitch(&board, REACH, &[], &ground, &ViaDeclarations::new());
        assert!(placed.vias.is_empty(), "{:?}", placed.vias);
    }

    /// A pad tie goes only in the pad of a component that declares the escape.
    #[test]
    fn a_pad_tie_is_planned_only_for_a_component_that_declares_the_escape() {
        let board = lone_pad_board("");
        let none = plan_pad_ties(
            &board,
            IN_PAD,
            &BTreeSet::from(["C7".to_string()]),
            &ViaDeclarations::new(),
        );
        assert!(
            none.vias.is_empty() && none.unresolved.is_empty(),
            "{none:?}"
        );
    }

    /// A pad tie keeps out of a rule area that refuses vias, and a same-net pad beside
    /// it is not "other copper".
    #[test]
    fn a_pad_tie_keeps_out_of_a_via_keepout_and_ignores_a_pad_of_its_own_net() {
        let keepout = lone_pad_board(
            r#"(zone (net 0) (net_name "") (layers "F.Cu" "B.Cu") (keepout (tracks not_allowed) (vias not_allowed) (pads allowed) (copperpour not_allowed))
                 (polygon (pts (xy 9 9) (xy 11 9) (xy 11 11) (xy 9 11))))"#,
        );
        let plan = plan_pad_ties(&keepout, IN_PAD, &declared(), &ViaDeclarations::new());
        assert!(
            plan.vias.is_empty(),
            "the via would break the rule area: {plan:?}"
        );
        let text = r#"(kicad_pcb
          (layers (0 "F.Cu" signal) (4 "In1.Cu" signal) (2 "B.Cu" signal))
          (net 0 "") (net 1 "+3V3")
          (footprint "U" (at 0 0) (layer "F.Cu") (property "Reference" "U1")
            (pad "1" smd circle (at 10 10) (size 0.35 0.35) (layers "F.Cu") (net 1 "+3V3"))
            (pad "2" smd circle (at 10.45 10) (size 0.35 0.35) (layers "F.Cu") (net 1 "+3V3")))
          (zone (net 1) (net_name "+3V3") (layer "In1.Cu") (fill yes)
            (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
            (filled_polygon (layer "In1.Cu") (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))))"#;
        let board = PcbBoard::parse(text).expect("parses");
        let plan = plan_pad_ties(&board, IN_PAD, &declared(), &ViaDeclarations::new());
        assert!(
            plan.unresolved.is_empty(),
            "a pad of the same net beside it is not other copper: {plan:?}"
        );
    }

    /// A wall of the board outline inside the fill is not a gap in the fill: a return
    /// via keeps its land off it, though the fill's own extent reaches the wall.
    #[test]
    fn a_return_via_keeps_off_a_wall_of_the_board_outline_inside_the_fill() {
        // The signal via at (10, 10) stands inside a 1.6 mm square of outline walls, so
        // the nearest whole-grid spot beside it is within the land of a wall.
        let walls = r#"(gr_line (start 9.2 9.2) (end 10.8 9.2) (layer "Edge.Cuts") (width 0.1))
                       (gr_line (start 10.8 9.2) (end 10.8 10.8) (layer "Edge.Cuts") (width 0.1))
                       (gr_line (start 10.8 10.8) (end 9.2 10.8) (layer "Edge.Cuts") (width 0.1))
                       (gr_line (start 9.2 10.8) (end 9.2 9.2) (layer "Edge.Cuts") (width 0.1))"#;
        let board = stitched_board(walls);
        let vias = stitch_vias(&board, REACH, &[]);
        assert_eq!(vias.len(), 1, "{vias:?}");
        let (x, y) = at_mm(&vias[0]);
        // Land radius 0.3 plus the 0.3 mm copper to edge floor.
        for (a, b) in [
            ((9.2, 9.2), (10.8, 9.2)),
            ((10.8, 9.2), (10.8, 10.8)),
            ((10.8, 10.8), (9.2, 10.8)),
            ((9.2, 10.8), (9.2, 9.2)),
        ] {
            assert!(
                point_segment((x, y), a, b) >= 0.6 - 1e-6,
                "the land of a via at ({x}, {y}) reaches the outline wall {a:?}-{b:?}"
            );
        }
    }

    /// The search grid is sorted nearest first, once per window, and holds the
    /// window's own edges.
    #[test]
    fn the_return_search_grid_is_nearest_first_and_reaches_the_window_edge() {
        let offsets = return_offsets(1.0);
        assert!(
            offsets
                .windows(2)
                .all(|w| w[0].0.hypot(w[0].1) <= w[1].0.hypot(w[1].1)),
            "not nearest first"
        );
        assert_eq!(offsets[0], (0.0, 0.0));
        assert!(offsets.contains(&(1.0, 1.0)) && offsets.contains(&(-1.0, 0.0)));
    }

    /// A stub or track laid earlier in the pass is copper a later move must keep off,
    /// unless it is of the same net.
    #[test]
    fn a_track_laid_earlier_is_clear_only_beyond_its_copper_and_only_for_other_nets() {
        let track = AddedTrack::new("A", (0.0, 0.0), (2.0, 0.0), 0.1);
        assert!(
            !track.clear_of("B", (1.0, 0.3), 0.3),
            "0.3 from the axis is 0.2 from the copper"
        );
        assert!(track.clear_of("B", (1.0, 0.5), 0.3));
        assert!(
            track.clear_of("A", (1.0, 0.0), 0.3),
            "its own net is no obstacle"
        );
    }

    /// A pad sits where the nearest return via would go. Pad copper in the pour
    /// is not an obstacle the fill knows about, so the pass keeps clear of it.
    #[test]
    fn a_return_via_keeps_clear_of_pad_copper() {
        // Pad copper (10.3..11.1, 9.6..10.4), so no via closer than 0.5 mm to it.
        let pad = r#"(footprint "R" (at 0 0) (layer "F.Cu")
            (pad "1" smd rect (at 10.7 10) (size 0.8 0.8) (layers "F.Cu") (net 1)))"#;
        let vias = stitch_vias(&stitched_board(pad), REACH, &[]);
        assert_eq!(vias.len(), 1, "{vias:?}");
        let (x, y) = at_mm(&vias[0]);
        let (dx, dy) = (
            (10.3 - x).max(x - 11.1).max(0.0),
            (9.6 - y).max(y - 10.4).max(0.0),
        );
        assert!(dx.hypot(dy) >= 0.5 - 1e-6, "on or beside the pad: {x} {y}");
    }

    #[test]
    fn the_compact_via_grows_to_the_boards_own_via_minimum() {
        assert_eq!(
            ViaDeclarations::new().compact_via(),
            (COMPACT_VIA_SIZE_NM, COMPACT_VIA_DRILL_NM)
        );
        let declared = ViaDeclarations {
            min_via_nm: 560_000,
            ..ViaDeclarations::new()
        };
        assert_eq!(declared.compact_via().0, 560_000);
    }

    /// `min_through_hole_diameter` is the drill floor: KiCad has no separate
    /// via-drill rule, and the exporter writes the profile's drill minimum there.
    #[test]
    fn via_floors_are_read_from_the_kicad_pro_beside_the_board() {
        let dir = std::env::temp_dir().join(format!("synth_via_floors_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pcb = dir.join("b.kicad_pcb");
        std::fs::write(
            dir.join("b.kicad_pro"),
            r#"{"design_settings":{"rules":{"min_via_diameter":0.56,
               "min_via_annular_width":0.13,"min_through_hole_diameter":0.3}}}"#,
        )
        .unwrap();
        let floors = declared_via_floors(&pcb);
        assert_eq!(floors.compact_via(), (560_000, 300_000));
        assert_eq!(floors.min_annular_nm, 130_000);
        // No project file: no floors.
        let none = declared_via_floors(&dir.join("absent.kicad_pcb"));
        assert_eq!(none.compact_via(), ViaDeclarations::new().compact_via());
        assert_eq!(
            (none.min_via_nm, none.min_annular_nm, none.min_hole_nm),
            (0, 0, 0)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_island_that_only_a_sub_minimum_via_fits_is_reported_not_given_one() {
        // The compact-island board of the test above: room for 0.46 mm, not 0.56.
        let text = COMPACT_ISLAND_BOARD;
        let board = PcbBoard::parse(text).expect("board must parse");
        let declared = ViaDeclarations {
            min_via_nm: 560_000,
            ..ViaDeclarations::new()
        };
        let plan = plan_ties(&board, &declared);
        assert!(plan.vias.is_empty(), "{plan:?}");
        assert_eq!(plan.advisory.len(), 1, "{plan:?}");
    }

    /// The via drills every layer, so a track of another net on an inner layer
    /// counts, though no pour is cut round it there.
    #[test]
    fn a_return_via_keeps_clear_of_a_track_on_an_inner_layer() {
        let track =
            r#"(segment (start 10.8 9) (end 10.8 11) (width 0.2) (layer "In1.Cu") (net 2))"#;
        let text = stitched_text(
            r#"(0 "F.Cu" signal) (4 "In1.Cu" signal) (6 "In2.Cu" signal) (2 "B.Cu" signal)"#,
            track,
        );
        let board = PcbBoard::parse(&text).expect("parses");
        let vias = stitch_vias(&board, REACH, &[]);
        assert_eq!(vias.len(), 1, "{vias:?}");
        let (x, y) = at_mm(&vias[0]);
        let along = ((y - 9.0) / 2.0).clamp(0.0, 1.0);
        let nearest = (10.8, 9.0 + 2.0 * along);
        // Via radius 0.3, gap 0.2, half the track's width 0.1.
        assert!(
            (x - nearest.0).hypot(y - nearest.1) >= 0.6 - 1e-6,
            "too close to the inner track: {x} {y}"
        );
    }

    /// The DRC calls any net named for ground a ground: `VSSA` is one, though the
    /// pass once matched `vss` exactly.
    #[test]
    fn a_ground_by_the_drcs_name_rule_counts_as_a_return() {
        let vssa = r#"(via (at 10.5 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 3))"#;
        assert!(stitch_vias(&stitched_board(vssa), REACH, &[]).is_empty());
    }

    /// The rule does not see a via with no net, so it is not given a return.
    #[test]
    fn a_via_with_no_net_is_not_given_a_return() {
        let text =
            stitched_text(r#"(0 "F.Cu" signal) (2 "B.Cu" signal)"#, "").replace("(net 2))", ")");
        let board = PcbBoard::parse(&text).expect("parses");
        assert!(board.vias.iter().all(|via| via.net.is_none()));
        assert!(stitch_vias(&board, REACH, &[]).is_empty());
    }

    /// The window is the stackup's thickest dielectric, as the rule takes it: a
    /// ground via 1.2 mm away is a return on a 1.51 mm board and not on a 1.0 mm
    /// one.
    #[test]
    fn the_reach_follows_the_stackups_thickest_dielectric() {
        let stackup = |thickness: &str| {
            format!(
                r#"(stackup (layer "F.Cu" (type "copper") (thickness 0.035))
                    (layer "dielectric 1" (type "core") (thickness {thickness}))
                    (layer "B.Cu" (type "copper") (thickness 0.035)))"#
            )
        };
        assert!((dielectric_reach_mm(&stackup("1.51"), 2) - 1.51).abs() < 1e-9);
        assert!((dielectric_reach_mm(&stackup("1.0"), 2) - 1.0).abs() < 1e-9);
        let jlc = r#"(stackup (layer "F.Cu" (type "copper") (thickness 0.035))
            (layer "dielectric 1" (type "prepreg") (thickness 0.2104))
            (layer "In1.Cu" (type "copper") (thickness 0.0152))
            (layer "dielectric 2" (type "core") (thickness 1.065))
            (layer "In2.Cu" (type "copper") (thickness 0.0152))
            (layer "dielectric 3" (type "prepreg") (thickness 0.2104))
            (layer "B.Cu" (type "copper") (thickness 0.035)))"#;
        assert!((dielectric_reach_mm(jlc, 4) - 0.6377).abs() < 1e-9);
        // No stackup: the rule falls back to the default profile of the layer count,
        // whose widest height is half of the prepreg and core on a four-layer board.
        assert!((dielectric_reach_mm("(kicad_pcb)", 4) - 0.6377).abs() < 1e-9);
        let ground = r#"(via (at 11.2 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))"#;
        let board = stitched_board(ground);
        assert!(
            stitch_vias(&board, 1.51, &[]).is_empty(),
            "1.2 mm is inside 1.51"
        );
        assert_eq!(
            stitch_vias(&board, 1.0, &[]).len(),
            1,
            "1.2 mm is outside 1.0"
        );
    }

    /// Island ties and return vias are planned from one fill, each knowing the
    /// other: a tie via is a ground via for the signal vias beside it.
    #[test]
    fn a_planned_tie_via_serves_as_the_return_for_a_signal_via_beside_it() {
        let signal = r#"(via (at 30 9.6) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 2))"#;
        let board = board(signal);
        let tie = plan_ties(&board, &ViaDeclarations::new());
        assert_eq!(tie.vias.len(), 1, "{tie:?}");
        let tie_at = at_mm(&tie.vias[0]);
        let all = plan_all(&board, REACH);
        let near_signal = (tie_at.0 - 30.0).abs() <= REACH && (tie_at.1 - 9.6).abs() <= REACH;
        if near_signal {
            assert_eq!(all.vias.len(), 1, "the tie via is the return: {all:?}");
        } else {
            for pair in all.vias.windows(2) {
                let d = (at_mm(&pair[0]).0 - at_mm(&pair[1]).0)
                    .hypot(at_mm(&pair[0]).1 - at_mm(&pair[1]).1);
                assert!(d >= 0.8, "planned vias must not overlap: {d}");
            }
        }
    }

    fn scratch_file(name: &str, text: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "synth_island_{name}_{}.kicad_pcb",
            std::process::id()
        ));
        std::fs::write(&path, text).expect("scratch board");
        path
    }

    /// Each round writes the candidate, so a failure after the first leaves its
    /// vias in a file nobody checked. The candidate is put back as it was.
    #[test]
    fn a_failure_in_a_later_round_puts_the_candidate_back_as_it_was() {
        let text = board_text("");
        let path = scratch_file("restore", &text);
        let mut rounds = 0;
        let result = tie_islands_with(&path, &Ground::default(), &mut |_| {
            rounds += 1;
            if rounds == 1 {
                Ok(Some(text.clone()))
            } else {
                Err("the fill failed".to_string())
            }
        });
        assert_eq!(result, Err("the fill failed".to_string()));
        assert_eq!(
            rounds, 2,
            "the first round ran and wrote, the second failed"
        );
        assert_eq!(
            std::fs::read_to_string(&path).expect("read back"),
            text,
            "the first round's vias must not survive a later failure"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// A class that asks for 0.25 mm of copper clearance holds a new via 0.25 mm
    /// from a foreign track, not the fixed 0.2 mm: KiCad keeps two nets apart by
    /// the larger of their classes, so a via placed at 0.2 mm fails the board's
    /// own DRC.
    #[test]
    fn a_via_keeps_the_widest_clearance_a_net_class_declares() {
        let board =
            board(r#"(segment (start 5 10) (end 15 10) (width 0.25) (layer "F.Cu") (net 2))"#);
        // A 0.6 mm via 0.65 mm from the track's axis: 0.65 - 0.125 - 0.3 = 0.225 mm of copper.
        let spot = (10.0, 10.65);
        let default = ViaDeclarations::new();
        let wide = ViaDeclarations {
            clearance_mm: Some(0.25),
            ..ViaDeclarations::new()
        };
        assert!((default.gap_mm() - VIA_GAP_MM).abs() < 1e-9);
        assert!((wide.gap_mm() - 0.25).abs() < 1e-9);
        assert!(Keepout::from_board(&board, "GND", default.gap_mm()).clear(spot, 0.3));
        assert!(!Keepout::from_board(&board, "GND", wide.gap_mm()).clear(spot, 0.3));
        // A class asking for less than the fixed gap does not loosen it.
        let narrow = ViaDeclarations {
            clearance_mm: Some(0.127),
            ..ViaDeclarations::new()
        };
        assert!((narrow.gap_mm() - VIA_GAP_MM).abs() < 1e-9);
    }

    /// Two ground nets in two classes with different vias, and an island on
    /// each with no via of its own: the repair gives every island the via its
    /// own class declares, not the first ground net's.
    #[test]
    fn each_island_via_takes_the_via_its_own_netclass_declares() {
        let pour = |net: u32, name: &str, y0: u32| {
            let y1 = y0 + 20;
            format!(
                r#"(segment (start 25 {y}) (end 30 {y}) (width 0.25) (layer "F.Cu") (net {net}))
                (zone (net {net}) (net_name "{name}") (layer "F.Cu") (fill yes)
                  (polygon (pts (xy 0 {y0}) (xy 40 {y0}) (xy 40 {y1}) (xy 0 {y1})))
                  (filled_polygon (layer "F.Cu") (pts (xy 0 {y0}) (xy 20 {y0}) (xy 20 {y1}) (xy 0 {y1})))
                  (filled_polygon (layer "F.Cu") (pts (xy 25 {y0}) (xy 35 {y0}) (xy 35 {y1}) (xy 25 {y1}))))
                (zone (net {net}) (net_name "{name}") (layer "B.Cu") (fill yes)
                  (polygon (pts (xy 0 {y0}) (xy 40 {y0}) (xy 40 {y1}) (xy 0 {y1})))
                  (filled_polygon (layer "B.Cu") (pts (xy 0 {y0}) (xy 40 {y0}) (xy 40 {y1}) (xy 0 {y1}))))"#,
                y = y0 + 7
            )
        };
        let text = format!(
            r#"(kicad_pcb
              (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
              (net 0 "")
              (net 1 "GND_A")
              (net 2 "GND_B")
              {}
              {})"#,
            pour(1, "GND_A", 0),
            pour(2, "GND_B", 30),
        );
        let path = scratch_file("two-classes", &text);
        let project = r#"{"net_settings": {
              "classes": [
                {"name": "Default", "via_diameter": 0.6, "via_drill": 0.2},
                {"name": "CLASS_A", "via_diameter": 0.6, "via_drill": 0.3},
                {"name": "CLASS_B", "via_diameter": 0.8, "via_drill": 0.4}],
              "netclass_patterns": [
                {"netclass": "CLASS_A", "pattern": "GND_A"},
                {"netclass": "CLASS_B", "pattern": "GND_B"}]}}"#;
        std::fs::write(path.with_extension("kicad_pro"), project).expect("write the project");
        let ground = Ground::new(&["GND_A".to_string(), "GND_B".to_string()]);
        let mut fills = 0;
        let outcome = tie_islands_with(&path, &ground, &mut |_| {
            fills += 1;
            Ok((fills == 1).then(|| text.clone()))
        })
        .expect("the repair runs");
        assert_eq!(outcome.added, 2, "one via for each island: {outcome:?}");
        let tied = PcbBoard::parse(&std::fs::read_to_string(&path).expect("read the tied board"))
            .expect("the tied board parses");
        let sized = |net: u32| -> Vec<(i64, i64)> {
            tied.vias
                .iter()
                .filter(|via| via.net == Some(net))
                .map(|via| (via.size_nm, via.drill_nm))
                .collect()
        };
        assert_eq!(sized(1), vec![(600_000, 300_000)], "GND_A takes CLASS_A");
        assert_eq!(sized(2), vec![(800_000, 400_000)], "GND_B takes CLASS_B");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("kicad_pro"));
    }

    /// The rounds are spent on island vias; a signal via that has no legal
    /// return via must still be in the outcome, not dropped with the planning.
    #[test]
    fn an_unresolved_return_is_reported_when_the_repair_rounds_are_spent() {
        // A 6 mm pad round the signal via leaves no spot for its return.
        let extra = r#"(net 3 "BLK")
            (via (at 10 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 2))
            (footprint "R" (at 0 0) (layer "F.Cu")
              (pad "1" smd rect (at 10 10) (size 6 6) (layers "F.Cu") (net 3)))"#;
        let text = board_text(extra);
        let path = scratch_file("spent", &text);
        // The fill never shows the vias written, so the island stays and every
        // round is used up.
        let outcome = tie_islands_with(&path, &Ground::default(), &mut |_| Ok(Some(text.clone())))
            .expect("the repair runs");
        assert!(outcome.unresolved.is_empty(), "{outcome:?}");
        assert!(
            outcome
                .advisory
                .iter()
                .any(|a| a.contains("still untied after")),
            "{outcome:?}"
        );
        assert!(
            outcome
                .advisory
                .iter()
                .any(|a| a.contains("no ground return via")),
            "the unresolved return path was dropped: {outcome:?}"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// A return via the rounds did not place is an advisory, whatever the
    /// net's edge rate.
    #[test]
    fn a_medium_return_via_left_after_the_rounds_is_an_advisory() {
        let text = stitched_text(r#"(0 "F.Cu" signal) (2 "B.Cu" signal)"#, "");
        let path = scratch_file("medium_spent", &text);
        let run = |ground: &Ground| {
            tie_islands_with(&path, ground, &mut |_| Ok(Some(text.clone())))
                .expect("the repair runs")
        };
        let medium = run(&Ground::default().with_medium(&["SIG".to_string()]));
        assert!(medium.unresolved.is_empty(), "{medium:?}");
        assert!(
            medium.advisory.iter().any(|a| a
                .contains("net SIG changes layers at (10.00, 10.00) mm")
                && a.contains("was not placed within")),
            "{medium:?}"
        );
        let fast = run(&Ground::default());
        assert!(fast.unresolved.is_empty(), "{fast:?}");
        assert!(
            fast.advisory
                .iter()
                .any(|a| a.contains("was not placed within")),
            "{fast:?}"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// A clean board costs one fill; one that needs vias costs the fill that
    /// finds them and the fill that confirms nothing is left.
    #[test]
    fn a_clean_board_is_filled_once_and_a_board_with_an_island_twice() {
        let clean = stitched_text(r#"(0 "F.Cu" signal) (2 "B.Cu" signal)"#, "").replace(
            r#"(via (at 10 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 2))"#,
            "",
        );
        let path = scratch_file("clean", &clean);
        let mut fills = 0;
        let outcome = tie_islands_with(&path, &Ground::default(), &mut |_| {
            fills += 1;
            Ok(Some(clean.clone()))
        })
        .expect("a clean board passes");
        assert_eq!((fills, outcome.added), (1, 0));
        let _ = std::fs::remove_file(&path);

        let text = board_text("");
        let path = scratch_file("island", &text);
        let mut fills = 0;
        let outcome = tie_islands_with(&path, &Ground::default(), &mut |path| {
            fills += 1;
            // The first fill is the island's; the second is of the tied board.
            let now = std::fs::read_to_string(path).expect("read");
            Ok(Some(if fills == 1 { text.clone() } else { now }))
        })
        .expect("ties");
        assert!(outcome.added >= 1, "{outcome:?}");
        assert!(fills <= 3, "not a fill per pass: {fills}");
        let _ = std::fs::remove_file(&path);
    }

    /// A quote or backslash in a net name must not end the string early.
    #[test]
    fn a_net_name_with_a_quote_or_backslash_is_escaped() {
        let text = r#"(kicad_pcb (layers (0 "F.Cu" signal) (2 "B.Cu" signal)))"#;
        let board = PcbBoard::parse(text).expect("parses");
        let via = TieVia {
            net: "GN\"D\\X".to_string(),
            at: Point::new(mm_to_nm(1.0), mm_to_nm(2.0)),
            size_nm: 600_000,
            drill_nm: 300_000,
        };
        let tied = with_vias(text, &board, &[via]).expect("tied");
        assert!(tied.contains(r#"(net "GN\"D\\X")"#), "{tied}");
    }

    /// A large pour with a many-vertex outline is searched coarse to fine, not
    /// at the finest step over the whole island: a guard against the scan that
    /// took billions of segment checks.
    #[test]
    fn a_large_island_is_searched_in_reasonable_time() {
        let ring = |cx: f64, cy: f64, r: f64, n: usize| {
            (0..n)
                .map(|i| {
                    let t = std::f64::consts::TAU * f64::from(u32::try_from(i).unwrap())
                        / f64::from(u32::try_from(n).unwrap());
                    format!("(xy {:.3} {:.3})", cx + r * t.cos(), cy + r * t.sin())
                })
                .collect::<Vec<_>>()
                .join(" ")
        };
        let text = format!(
            r#"(kicad_pcb
              (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
              (net 0 "") (net 1 "GND")
              (segment (start 100 50) (end 101 50) (width 0.25) (layer "F.Cu") (net 1))
              (via (at 5 5) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
              (zone (net 1) (net_name "GND") (layer "F.Cu") (fill yes)
                (polygon (pts (xy 0 0) (xy 300 0) (xy 300 100) (xy 0 100)))
                (filled_polygon (layer "F.Cu") (pts (xy 0 0) (xy 20 0) (xy 20 100) (xy 0 100)))
                (filled_polygon (layer "F.Cu") (pts {})))
              (zone (net 1) (net_name "GND") (layer "B.Cu") (fill yes)
                (polygon (pts (xy 0 0) (xy 300 0) (xy 300 100) (xy 0 100)))
                (filled_polygon (layer "B.Cu") (pts (xy 0 0) (xy 300 0) (xy 300 100) (xy 0 100)))))"#,
            ring(100.0, 50.0, 45.0, 4000)
        );
        let board = PcbBoard::parse(&text).expect("parses");
        let started = std::time::Instant::now();
        let plan = plan_ties(&board, &ViaDeclarations::new());
        assert_eq!(plan.vias.len(), 1, "{plan:?}");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "the search took {:?}",
            started.elapsed()
        );
    }

    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn a_via_in_a_pad_of_its_net_is_moved_off_it_with_the_track_that_meets_it() {
        // A ground via 0.025 mm outside a ground pad's edge, with a track to a far pad.
        let text = r#"(kicad_pcb
          (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
          (net 0 "") (net 1 "GND") (net 2 "SIG")
          (footprint "J" (at 10 10) (layer "F.Cu")
            (pad "1" thru_hole rect (at 0 0) (size 1.8 1.8) (drill 0.8) (layers "*.Cu") (net 1 "GND")))
          (via (at 9.0 10.0) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
          (segment (start 9.0 10.0) (end 4.0 10.0) (width 0.25) (layer "F.Cu") (net 1))
        )"#;
        let dir = std::env::temp_dir().join(format!("via-repair-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("board.kicad_pcb");
        std::fs::write(&path, text).unwrap();
        assert_eq!(move_vias_off_pads(&path), Ok(1));
        let moved = PcbBoard::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let via = &moved.vias[0];
        let pad = moved.pads().next().unwrap();
        assert!(
            pad.signed_distance_nm(via.at) > via.drill_nm as f64 / 2.0,
            "the via is off the pad"
        );
        let seg = &moved.segments[0];
        assert!(
            (seg.start.x_mm() - via.at.x_mm()).hypot(seg.start.y_mm() - via.at.y_mm()) < 0.01,
            "the track still meets the via"
        );
        assert_eq!(moved.footprints[0].pads.len(), 1, "nothing else changed");
        // A second pass finds nothing to move.
        assert_eq!(move_vias_off_pads(&path), Ok(0));
    }

    #[test]
    fn a_via_moved_off_a_pad_takes_the_boards_via_floor() {
        // A 0.35 / 0.2 mm filled-via land sits 0.025 mm outside a ground pad. Moved
        // off the pad it is an ordinary via and takes the 0.46 mm floor.
        let text = r#"(kicad_pcb
          (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
          (net 0 "") (net 1 "GND")
          (footprint "J" (at 10 10) (layer "F.Cu")
            (pad "1" thru_hole rect (at 0 0) (size 1.8 1.8) (drill 0.8) (layers "*.Cu") (net 1 "GND")))
          (via (at 9.0 10.0) (size 0.35) (drill 0.2) (layers "F.Cu" "B.Cu") (net 1))
        )"#;
        let dir = std::env::temp_dir().join(format!("via-floor-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("board.kicad_pcb");
        std::fs::write(&path, text).unwrap();
        std::fs::write(
            dir.join("board.kicad_pro"),
            r#"{"design_settings":{"rules":{"min_via_diameter":0.46,"min_via_annular_width":0.13}}}"#,
        )
        .unwrap();
        assert_eq!(move_vias_off_pads(&path), Ok(1));
        let moved = PcbBoard::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            moved.vias[0].size_nm, 460_000,
            "the moved via takes the floor"
        );
        assert_eq!(moved.vias[0].drill_nm, 200_000, "the drill is unchanged");
    }

    #[test]
    fn via_floors_are_read_from_the_boards_own_design_settings() {
        let dir = std::env::temp_dir().join(format!("via-floors-board-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("board.kicad_pcb");
        std::fs::write(
            dir.join("board.kicad_pro"),
            r#"{"board":{"design_settings":{"defaults":{"min_via_diameter":0.46,"min_via_annular_width":0.13},"rules":{"min_via_diameter":0.35,"min_via_annular_width":0.075,"min_through_hole_diameter":0.2}}}}"#,
        )
        .unwrap();
        let floors = declared_via_floors(&path);
        assert_eq!(floors.min_via_nm, 460_000);
        assert_eq!(floors.min_annular_nm, 130_000);
        assert_eq!(floors.min_hole_nm, 200_000);
    }

    /// A KiCad 10 board names every net and writes no net codes, so every pad and
    /// via has `net == None`. A via beside a foreign pad must still be judged
    /// against that pad.
    #[test]
    fn a_fine_via_on_a_name_only_board_is_judged_against_foreign_pads() {
        let pad = |n: &str, x: f64, net: &str| {
            format!(
                "(pad \"{n}\" smd circle (at {x} 0) (size 0.35 0.35) (layers \"F.Cu\") (net \"{net}\"))"
            )
        };
        let board = |gap: f64| {
            format!(
                r#"(kicad_pcb
          (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
          (footprint "U" (at 10 10) (layer "F.Cu") {} {})
          (via (at {} 10.0) (size 0.35) (drill 0.2) (layers "F.Cu" "B.Cu") (net "+3V3"))
          (via (at 20.0 10.0) (size 0.35) (drill 0.2) (layers "F.Cu" "B.Cu") (net "+3V3"))
        )"#,
                pad("1", -0.6, "SIG_A"),
                pad("2", 0.6, "SIG_B"),
                10.0 + gap
            )
        };
        let dir = std::env::temp_dir().join(format!("via-grow-names-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("board.kicad_pro"),
            r#"{"board":{"design_settings":{"defaults":{"min_via_diameter":0.46,"min_via_annular_width":0.13},"rules":{"min_clearance":0.127}}},"net_settings":{"classes":[{"clearance":0.127}]}}"#,
        )
        .unwrap();
        let path = dir.join("board.kicad_pcb");
        // Pads 1.2 mm apart: a 0.35 mm via between them leaves 0.425 mm to each
        // pad edge, but a 0.46 mm via needs 0.23 + 0.127 = 0.357 mm, so it grows.
        std::fs::write(&path, board(0.0)).unwrap();
        assert_eq!(grow_undersized_vias(&path), Ok(2), "both vias have room");
        // Pads 0.8 mm apart leave only 0.225 mm to each pad edge: no room.
        let tight = board(0.0)
            .replace("(at -0.6 0)", "(at -0.4 0)")
            .replace("(at 0.6 0)", "(at 0.4 0)");
        std::fs::write(&path, tight).unwrap();
        assert_eq!(
            grow_undersized_vias(&path),
            Ok(1),
            "only the open via grows"
        );
        let after = PcbBoard::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let size_at = |x: f64| {
            after
                .vias
                .iter()
                .find(|v| (v.at.x_mm() - x).abs() < 0.01)
                .map(|v| v.size_nm)
        };
        assert_eq!(size_at(10.0), Some(350_000), "no room beside foreign pads");
        assert_eq!(size_at(20.0), Some(460_000));
    }

    #[test]
    fn a_grown_via_keeps_clear_of_the_board_outline() {
        let text = r#"(kicad_pcb
          (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
          (gr_line (start 0 0) (end 10 0) (layer "Edge.Cuts"))
          (gr_line (start 0 0) (end 0 10) (layer "Edge.Cuts"))
          (via (at 0.4 5.0) (size 0.35) (drill 0.2) (layers "F.Cu" "B.Cu") (net "GND"))
        )"#;
        let dir = std::env::temp_dir().join(format!("via-grow-edge-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("board.kicad_pcb");
        std::fs::write(&path, text).unwrap();
        std::fs::write(
            dir.join("board.kicad_pro"),
            r#"{"board":{"design_settings":{"defaults":{"min_via_diameter":0.46,"min_via_annular_width":0.13}}}}"#,
        )
        .unwrap();
        // 0.23 + 0.3 mm edge clearance is more than the 0.4 mm to the edge.
        assert_eq!(grow_undersized_vias(&path), Ok(0));
    }

    #[test]
    fn a_fine_via_between_pads_grows_to_the_floor_and_one_in_its_pad_stays() {
        // Two 0.35 / 0.2 mm vias: one in a +3V3 pad, one in the open gap.
        let text = r#"(kicad_pcb
          (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
          (net 0 "") (net 1 "+3V3") (net 2 "SIG")
          (footprint "U" (at 10 10) (layer "F.Cu")
            (pad "1" smd circle (at 0 0) (size 0.35 0.35) (layers "F.Cu") (net 1 "+3V3"))
            (pad "2" smd circle (at 0.8 0) (size 0.35 0.35) (layers "F.Cu") (net 2 "SIG")))
          (via (at 10.0 10.0) (size 0.35) (drill 0.2) (layers "F.Cu" "B.Cu") (net 1))
          (via (at 14.0 14.0) (size 0.35) (drill 0.2) (layers "F.Cu" "B.Cu") (net 1))
        )"#;
        let dir = std::env::temp_dir().join(format!("via-grow-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("board.kicad_pcb");
        std::fs::write(&path, text).unwrap();
        std::fs::write(
            dir.join("board.kicad_pro"),
            r#"{"design_settings":{"rules":{"min_via_diameter":0.46,"min_via_annular_width":0.13}}}"#,
        )
        .unwrap();
        assert_eq!(grow_undersized_vias(&path), Ok(1));
        let after = PcbBoard::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let size_at = |x: f64| {
            after
                .vias
                .iter()
                .find(|v| (v.at.x_mm() - x).abs() < 0.01)
                .map(|v| v.size_nm)
        };
        assert_eq!(
            size_at(10.0),
            Some(350_000),
            "the in-pad via stays filled-via sized"
        );
        assert_eq!(size_at(14.0), Some(460_000), "the gap via takes the floor");
        assert_eq!(grow_undersized_vias(&path), Ok(0));
    }

    #[test]
    fn a_via_with_no_room_to_move_is_dropped_when_a_neighbour_of_its_net_covers_for_it() {
        // The via sits on a ground pad that a ground track also reaches, boxed in
        // by another net's pads, with a second ground via 1.5 mm away that is not
        // in any pad.
        let text = r#"(kicad_pcb
          (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
          (net 0 "") (net 1 "GND") (net 2 "SIG")
          (footprint "J" (at 10 10) (layer "F.Cu")
            (pad "1" smd rect (at 0 0) (size 1.0 1.0) (layers "F.Cu") (net 1 "GND"))
            (pad "2" smd rect (at 0 1.6) (size 3.0 1.2) (layers "F.Cu") (net 2 "SIG"))
            (pad "3" smd rect (at 0 -1.6) (size 3.0 1.2) (layers "F.Cu") (net 2 "SIG"))
            (pad "4" smd rect (at 1.6 0) (size 1.2 3.0) (layers "F.Cu") (net 2 "SIG"))
            (pad "5" smd rect (at -1.6 0) (size 1.2 3.0) (layers "F.Cu") (net 2 "SIG")))
          (via (at 10.0 10.0) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
          (via (at 11.5 12.5) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
          (segment (start 10.45 10.4) (end 10.45 13.0) (width 0.25) (layer "F.Cu") (net 1))
        )"#;
        let dir = std::env::temp_dir().join(format!("via-drop-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("board.kicad_pcb");
        std::fs::write(&path, text).unwrap();
        assert_eq!(move_vias_off_pads(&path), Ok(1));
        let after = PcbBoard::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(after.vias.len(), 1, "the covered-for via is gone");
        assert!(
            (after.vias[0].at.x_mm() - 11.5).abs() < 0.01,
            "the other stays"
        );

        // The pad also connects to a separate island on the back. The
        // neighbouring via is outside that island.
        let poured = format!(
            r#"{} (zone (net 1) (net_name "GND") (layer "B.Cu") (fill yes)
                (polygon (pts (xy 9 9) (xy 11 9) (xy 11 11) (xy 9 11)))))"#,
            text.trim_end().strip_suffix(')').unwrap()
        );
        std::fs::write(&path, &poured).unwrap();
        assert_eq!(move_vias_off_pads(&path), Ok(0));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), poured);
    }

    /// A surface pad whose only link was the via in it stays joined: the via moves
    /// off the pad and a short track keeps the pad connected to it.
    #[test]
    fn a_pad_whose_via_moves_off_it_stays_joined_to_the_via() {
        let text = r#"(kicad_pcb
          (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
          (net 0 "") (net 1 "SIG")
          (footprint "C" (at 0 0) (layer "F.Cu")
            (pad "1" smd rect (at 10 10) (size 0.6 0.6) (layers "F.Cu") (net 1 "SIG")))
          (via (at 10 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
          (segment (start 10 10) (end 4 10) (width 0.25) (layer "B.Cu") (net 1))
        )"#;
        let dir = std::env::temp_dir().join(format!("stub-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("board.kicad_pcb");
        std::fs::write(&path, text).unwrap();
        assert_eq!(move_vias_off_pads(&path), Ok(1));
        let after = PcbBoard::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let via = &after.vias[0];
        assert!(
            after.segments.iter().any(|segment| {
                segment.layer == "F.Cu"
                    && near(segment.start, (10.0, 10.0))
                    && near(segment.end, (via.at.x_mm(), via.at.y_mm()))
            }),
            "a track on the pad's layer joins the pad centre to the moved via"
        );
    }

    /// A stub track must keep off another net's via as it keeps off its pads and
    /// tracks: one drawn across a via on the pad's layer is a short. The via being
    /// moved is where the stub starts, so it is the one via the track ignores.
    #[test]
    fn a_stub_keeps_off_another_nets_via_but_not_off_the_one_it_starts_from() {
        let board = PcbBoard::parse(
            r#"(kicad_pcb
              (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
              (net 0 "") (net 1 "SIG") (net 2 "OTHER")
              (via (at 5 5) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 2))
              (via (at 8 8) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1)))"#,
        )
        .expect("parses");
        let keepout = Keepout::from_board(&board, "SIG", VIA_GAP_MM);
        assert!(
            !keepout.track_clear((5.1, 5.0), STUB_WIDTH_MM / 2.0, (8.0, 8.0)),
            "a track through another net's via is a short"
        );
        assert!(
            keepout.track_clear((8.0, 8.0), STUB_WIDTH_MM / 2.0, (8.0, 8.0)),
            "the via being moved is where the stub starts"
        );
    }

    /// A via that is a surface pad's only link is not "spare": with no spot to move
    /// to it stays, since deleting it opens the pad and nothing else joins it.
    #[test]
    fn a_surface_pads_only_via_is_kept_when_it_has_nowhere_to_go() {
        let text = r#"(kicad_pcb
          (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
          (net 0 "") (net 1 "SIG")
          (footprint "C" (at 0 0) (layer "F.Cu")
            (pad "1" smd rect (at 10 10) (size 0.6 0.6) (layers "F.Cu") (net 1 "SIG")))
          (via (at 10 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
          (via (at 12.5 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
          (zone (net 0) (net_name "") (layers "F.Cu" "B.Cu") (keepout (tracks allowed) (vias not_allowed) (pads allowed) (copperpour allowed))
            (polygon (pts (xy 6 6) (xy 14 6) (xy 14 14) (xy 6 14)))))"#;
        let dir = std::env::temp_dir().join(format!("only-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("board.kicad_pcb");
        std::fs::write(&path, text).unwrap();
        assert_eq!(move_vias_off_pads(&path), Ok(0));
        let after = PcbBoard::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(after.vias.len(), 2, "the pad's only link stays");
    }

    /// The copper to board edge a `.kicad_dru` states is read for the return via's
    /// distance from the outline, the rule for the board and not the NPTH one.
    #[test]
    fn the_declared_edge_clearance_is_read_from_the_boards_design_rules() {
        let dir = std::env::temp_dir().join(format!("edge-rule-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("board.kicad_pcb");
        std::fs::write(
            dir.join("board.kicad_dru"),
            "(version 1)\n(rule \"manufacturer copper to board edge\"\n  (constraint edge_clearance (min 0.45mm)))\n(rule \"manufacturer copper to NPTH hole\"\n  (constraint edge_clearance (min 0.33mm)))\n",
        )
        .unwrap();
        assert_eq!(declared_edge_clearance_mm(&path), Some(0.45));
        assert_eq!(
            declared_edge_clearance_mm(&dir.join("none.kicad_pcb")),
            None
        );
        assert!((ViaDeclarations::new().edge_gap_mm() - DEFAULT_EDGE_CLEARANCE_MM).abs() < 1e-9);
    }

    /// A pad tie keeps the in-pad via's own gap, as a return via in a pad does: the
    /// board's 0.127 mm clearance lets a track 0.39 mm from the ball's centre stay,
    /// where the fixed 0.2 mm gap would refuse the pad.
    #[test]
    fn a_pad_tie_keeps_the_in_pad_vias_own_gap_not_the_fixed_one() {
        let board = lone_pad_board(
            r#"(segment (start 9 10.39) (end 11 10.39) (width 0.1) (layer "F.Cu") (net 2))"#,
        );
        let class = ViaDeclarations {
            clearance_mm: Some(0.127),
            hole_clearance_mm: Some(0.2),
            ..ViaDeclarations::new()
        };
        let plan = plan_pad_ties(&board, IN_PAD, &declared(), &class);
        assert_eq!(plan.vias.len(), 1, "{plan:?}");
        let fixed = plan_pad_ties(&board, IN_PAD, &declared(), &ViaDeclarations::new());
        assert!(
            fixed.vias.is_empty(),
            "no declared gap, the fixed one holds: {fixed:?}"
        );
    }

    /// A ground pad over a void in the plane takes no return via: it would join no
    /// ground copper there, though it would count for the signal vias after it.
    #[test]
    fn a_return_via_does_not_go_in_a_ground_pad_over_a_void_in_the_plane() {
        let text = |pour: &str| {
            format!(
                r#"(kicad_pcb
              (layers (0 "F.Cu" signal) (4 "In1.Cu" signal) (6 "In2.Cu" signal) (2 "B.Cu" signal))
              (net 0 "") (net 1 "GND") (net 2 "SIG")
              (footprint "C" (at 0 0) (layer "F.Cu") (property "Reference" "U1")
                (pad "1" smd rect (at 10.7 10.5) (size 0.5 0.5) (layers "F.Cu") (net 1)))
              (via (at 10 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 2))
              (zone (net 1) (net_name "GND") (layer "In1.Cu") (fill yes)
                (polygon (pts {pour}))
                (filled_polygon (layer "In1.Cu") (pts {pour}))))"#
            )
        };
        let ground = Ground::default()
            .with_in_pad_via(350_000, 200_000)
            .with_underpad(&["U1".to_string()]);
        let place = |pour: &str| {
            let board = PcbBoard::parse(&text(pour)).expect("parses");
            stitch(&board, REACH, &[], &ground, &ViaDeclarations::new()).vias
        };
        let under = place("(xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)");
        assert_eq!(under.len(), 1, "{under:?}");
        assert_eq!(at_mm(&under[0]), (10.7, 10.5), "the plane is under the pad");
        let void = place("(xy 0 0) (xy 5 0) (xy 5 20) (xy 0 20)");
        assert!(
            void.is_empty(),
            "the plane is nowhere near the pad: {void:?}"
        );
    }

    /// A track that meets the via's copper off its centre would be left behind by a
    /// move, so that via is not moved.
    #[test]
    fn a_via_touched_by_a_track_off_its_centre_is_not_moved() {
        let text = r#"(kicad_pcb
          (layers (0 "F.Cu" signal) (1 "In1.Cu" signal) (2 "B.Cu" signal))
          (net 0 "") (net 1 "SIG")
          (footprint "C" (at 0 0) (layer "F.Cu")
            (pad "1" smd rect (at 10 10) (size 0.6 0.6) (layers "F.Cu") (net 1 "SIG")))
          (via (at 10 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
          (segment (start 4 10) (end 9.8 9.8) (width 0.25) (layer "In1.Cu") (net 1))
        )"#;
        let dir = std::env::temp_dir().join(format!("offcentre-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("board.kicad_pcb");
        std::fs::write(&path, text).unwrap();
        assert_eq!(move_vias_off_pads(&path), Ok(0));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }

    /// An island that holds a pad or a track end is connected when a chain of its
    /// own net's tracks leads from it to the main pour through copper that lies
    /// in no pour: KiCad counts that as connected, so no tie via is wanted.
    #[test]
    fn an_island_reached_by_a_track_through_the_gap_is_not_tied_again() {
        // Two tracks meet at (22.5, 7), in the gap between the pours: one ends in
        // the island, the other in the main pour.
        let linked = board(
            r#"(segment (start 25 7) (end 22.5 7) (width 0.25) (layer "F.Cu") (net 1))
               (segment (start 22.5 7) (end 15 7) (width 0.25) (layer "F.Cu") (net 1))"#,
        );
        assert!(
            islands_to_tie(&linked).is_empty(),
            "the island is already tied through the tracks"
        );
        assert!(
            !islands_to_tie(&board("")).is_empty(),
            "the same island without them is not"
        );
    }

    /// A track that crosses a pour with both ends outside it is joined to it in
    /// KiCad, and so is whatever the track leads to.
    #[test]
    fn a_track_crossing_the_island_with_both_ends_outside_it_joins_it() {
        // (22, 3) lies in the gap and (38, 3) beyond the island's far edge; the
        // body crosses the island at x 25 to 35. A second track leads from the
        // gap to the main pour.
        let crossing = board(
            r#"(segment (start 22 3) (end 38 3) (width 0.25) (layer "F.Cu") (net 1))
               (segment (start 22 3) (end 15 3) (width 0.25) (layer "F.Cu") (net 1))"#,
        );
        assert!(islands_to_tie(&crossing).is_empty());
        assert!(!islands_to_tie(&board("")).is_empty());
    }

    /// Track copper has width: a track whose end stops short of the island's own
    /// track by less than their half widths overlaps it, though the centre
    /// lines never meet.
    #[test]
    fn tracks_joined_by_their_width_not_their_centre_lines_are_connected() {
        // The island's track starts at x 25; this one ends at 24.9, 0.1 away
        // centre to centre and 0.025 inside each other's copper.
        let linked =
            board(r#"(segment (start 24.9 7) (end 15 7) (width 0.25) (layer "F.Cu") (net 1))"#);
        assert!(islands_to_tie(&linked).is_empty());
    }

    /// A track that stops at the edge of a pad is on it, and the pad's own copper
    /// leads on to the island.
    #[test]
    fn a_track_ending_at_a_pad_edge_is_joined_through_the_pad() {
        // The pad spans x 22.5 to 24.9, ending 0.1 short of the island's track;
        // the track from the main pour reaches the pad's left edge.
        let linked = board(
            r#"(segment (start 22.5 7) (end 15 7) (width 0.25) (layer "F.Cu") (net 1))
               (footprint "R" (at 0 0) (layer "F.Cu")
                 (pad "1" smd rect (at 23.7 7) (size 2.4 1) (layers "F.Cu") (net 1)))"#,
        );
        assert!(islands_to_tie(&linked).is_empty());
    }

    /// Two vias that overlap join the tracks on their two sides, on a board whose
    /// back pour does not reach the gap.
    #[test]
    fn a_via_chain_joins_the_island_to_the_main_pour() {
        let text = |extra: &str| {
            format!(
                r#"(kicad_pcb
                  (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
                  (net 0 "")
                  (net 1 "GND")
                  (segment (start 25 7) (end 30 7) (width 0.25) (layer "F.Cu") (net 1))
                  (via (at 5 5) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
                  {extra}
                  (zone (net 1) (net_name "GND") (layer "F.Cu") (fill yes)
                    (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
                    (filled_polygon (layer "F.Cu") (pts (xy 0 0) (xy 20 0) (xy 20 20) (xy 0 20)))
                    (filled_polygon (layer "F.Cu") (pts (xy 25 0) (xy 35 0) (xy 35 20) (xy 25 20))))
                  (zone (net 1) (net_name "GND") (layer "B.Cu") (fill yes)
                    (polygon (pts (xy 0 0) (xy 40 0) (xy 40 20) (xy 0 20)))
                    (filled_polygon (layer "B.Cu") (pts (xy 0 0) (xy 20 0) (xy 20 20) (xy 0 20)))))
                "#
            )
        };
        let chain = PcbBoard::parse(&text(
            r#"(segment (start 22 12) (end 15 12) (width 0.25) (layer "F.Cu") (net 1))
               (via (at 22 12) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
               (via (at 22.4 12) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
               (segment (start 22.4 12) (end 26 12) (width 0.25) (layer "F.Cu") (net 1))"#,
        ))
        .expect("parses");
        assert!(islands_to_tie(&chain).is_empty());
    }

    #[test]
    fn the_written_via_parses_back_on_the_net_and_both_layers() {
        let board = board("");
        let vias = islands_to_tie(&board);
        let text = "(kicad_pcb\n\t(layers (0 \"F.Cu\" signal) (2 \"B.Cu\" signal))\n\t(net 0 \"\")\n\t(net 1 \"GND\")\n)";
        let tied = with_vias(text, &board, &vias).expect("tied");
        let back = PcbBoard::parse(&tied).expect("parses");
        assert_eq!(back.vias.len(), 1);
        assert_eq!(back.vias[0].net, Some(1));
        assert_eq!(back.vias[0].layers, ["F.Cu", "B.Cu"]);
        assert_eq!(
            with_vias(text, &board, &vias).expect("again"),
            tied,
            "the same island must give the same board"
        );
    }

    /// A pad whose copper overlaps the edge of a pour joins it though its centre
    /// is outside: the centre-point test left it unattached.
    #[test]
    fn a_pad_overlapping_a_pour_edge_with_its_centre_outside_joins_the_pour() {
        // The pad spans x 19.8 to 22.2 on F.Cu, 0.2 mm into the main pour (x to
        // 20) with its centre at x 21 in the gap. A track leads from the pad into
        // the island (x 25 to 35).
        let linked = board(
            r#"(footprint "R" (at 0 0) (layer "F.Cu")
                 (pad "1" smd rect (at 21 12) (size 2.4 1) (layers "F.Cu") (net 1)))
               (segment (start 22 12) (end 27 12) (width 0.25) (layer "F.Cu") (net 1))"#,
        );
        assert!(
            islands_to_tie(&linked).is_empty(),
            "the island reaches the main pour through the pad"
        );
        let apart = board(
            r#"(footprint "R" (at 0 0) (layer "F.Cu")
                 (pad "1" smd rect (at 23 12) (size 1.2 1) (layers "F.Cu") (net 1)))
               (segment (start 23.5 12) (end 27 12) (width 0.25) (layer "F.Cu") (net 1))"#,
        );
        assert!(
            !islands_to_tie(&apart).is_empty(),
            "a pad clear of the main pour joins only the island"
        );
    }

    /// The same for a via: its pad overlaps the pour's corner, its centre does not.
    #[test]
    fn a_via_overlapping_a_pour_edge_with_its_centre_outside_joins_the_pour() {
        // The via at (20.5, 21) is 2.4 mm across, 1.118 mm from the main pour's
        // corner at (20, 20). A track leads from it into the island.
        let linked = board(
            r#"(via (at 20.5 21) (size 2.4) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
               (segment (start 20.5 21) (end 26 19.5) (width 0.25) (layer "F.Cu") (net 1))"#,
        );
        assert!(islands_to_tie(&linked).is_empty());
        let apart = board(
            r#"(via (at 20.5 24) (size 2.4) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
               (segment (start 20.5 24) (end 26 19.5) (width 0.25) (layer "F.Cu") (net 1))"#,
        );
        assert!(
            !islands_to_tie(&apart).is_empty(),
            "a via clear of every pour's edge joins nothing"
        );
    }

    /// The segment-to-pad distance is exact, not read off points along the track.
    #[test]
    fn a_segment_crossing_a_pad_corner_is_zero_away_however_short_the_overlap() {
        let pad = PadBox {
            at: (0.0, 0.0),
            half: (0.5, 0.5),
            cos: 1.0,
            sin: 0.0,
        };
        // The line y = x - 0.99 clips the corner (0.5, -0.5) over 0.014 mm, far
        // less than the 0.05 mm a sampled walk steps by.
        let a = (0.2, -0.79);
        let b = (1.7, 0.71);
        assert_eq!(pad.segment_distance(a, b), 0.0);
        // The same line moved 0.01 mm clear of the corner (y = x - 1.01) misses
        // the pad by 0.01 / sqrt(2) mm.
        let clear = pad.segment_distance((0.2, -0.81), (1.7, 0.69));
        assert!((clear - 0.01 / 2.0_f64.sqrt()).abs() < 1e-9, "{clear}");
        // And it agrees with a fine brute-force walk on turned pads.
        let turned = PadBox {
            at: (1.0, 2.0),
            half: (0.4, 0.15),
            cos: 0.6,
            sin: 0.8,
        };
        for (p, q) in [
            ((0.0, 0.0), (3.0, 3.0)),
            ((0.2, 2.5), (1.9, 1.1)),
            ((-1.0, 2.0), (-0.2, 2.0)),
            ((1.0, 2.0), (1.0, 2.0)),
        ] {
            let steps = 20_000;
            let walked = (0..=steps)
                .map(|k| {
                    let t = f64::from(k) / f64::from(steps);
                    turned.distance((p.0 + t * (q.0 - p.0), p.1 + t * (q.1 - p.1)))
                })
                .fold(f64::MAX, f64::min);
            let exact = turned.segment_distance(p, q);
            assert!(exact <= walked + 1e-9, "exact {exact} walked {walked}");
            assert!(walked - exact < 1e-3, "exact {exact} walked {walked}");
        }
    }

    /// A large net is joined in time that follows its size: twelve thousand vias
    /// on a grid, each touching its neighbours, would take minutes compared pair
    /// by pair.
    #[test]
    #[allow(clippy::cast_precision_loss)] // grid indices are small
    fn a_large_net_is_joined_in_time_that_follows_its_size() {
        let (columns, rows) = (200_usize, 60_usize);
        let pieces: Vec<Piece> = (0..columns * rows)
            .map(|k| Piece {
                layers: vec!["F.Cu".to_string()],
                shape: PieceShape::Via(
                    ((k % columns) as f64 * 0.5, (k / columns) as f64 * 0.5),
                    0.3,
                ),
                regions: Vec::new(),
            })
            .collect();
        let mut groups = Groups(Vec::new());
        let started = std::time::Instant::now();
        join_through_copper(&mut groups, &pieces);
        let elapsed = started.elapsed();
        let root = groups.find(0);
        assert!(
            (0..pieces.len()).all(|k| groups.find(k) == root),
            "every via touches its neighbour, so the net is one piece"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "joining {} pieces took {elapsed:?}",
            pieces.len()
        );
    }
    /// A board with a 3 mm track of net 1 that ends in a via at (0, 0), a pad of
    /// net 1 at (10, 0) and a pour of net 1 over (20..30, -5..5), and `extra`.
    fn stub_text(extra: &str) -> String {
        format!(
            r#"(kicad_pcb
              (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
              (net 0 "")
              (net 1 "RAIL")
              (footprint "R" (layer "F.Cu") (at 10 0)
                (pad "1" smd rect (at 0 0) (size 1.0 1.0) (layers "F.Cu") (net 1 "RAIL")))
              (via (at 0 0) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
              (segment (start 0 0) (end 3 0) (width 0.4) (layer "F.Cu") (net 1))
              (zone (net 1) (net_name "RAIL") (layer "F.Cu") (fill yes)
                (polygon (pts (xy 20 -5) (xy 30 -5) (xy 30 5) (xy 20 5))))
              {extra}
            )"#
        )
    }

    #[test]
    fn a_long_track_that_ends_in_nothing_is_reported_not_dropped() {
        let text =
            stub_text(r#"(segment (start 5 5) (end 9 5) (width 0.4) (layer "F.Cu") (net 1))"#);
        let dir =
            std::env::temp_dir().join(format!("stub-remaining-{}-{}", std::process::id(), "long"));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("board.kicad_pcb");
        std::fs::write(&path, text).unwrap();
        let outcome = drop_dangling_stubs(&path).unwrap();
        assert_eq!(outcome.remaining.len(), 1, "{outcome:?}");
        assert!(outcome.remaining[0].contains("ends in nothing"));
        assert_eq!(outcome.dropped, 0);
    }

    /// The segments left in `text` after the prune, and how many it dropped.
    fn pruned(text: &str, name: &str) -> (usize, usize) {
        let dir = std::env::temp_dir().join(format!("stub-prune-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("board.kicad_pcb");
        std::fs::write(&path, text).unwrap();
        let dropped = drop_dangling_stubs(&path).unwrap().dropped;
        let after = PcbBoard::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        (dropped, after.segments.len())
    }

    /// A ground track whose copper is 0.05 mm from the outline breaks the 0.3 mm
    /// copper to edge rule although its centre line is 0.45 mm in; it is dropped,
    /// and a track of the same width that keeps the rule, or of another net, stays.
    #[test]
    fn a_ground_track_whose_copper_is_too_near_the_outline_is_dropped() {
        let text = r#"(kicad_pcb
          (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
          (net 0 "")
          (net 1 "GND")
          (net 2 "SIG")
          (gr_line (start 0 0) (end 20 0) (layer "Edge.Cuts"))
          (gr_line (start 20 0) (end 20 20) (layer "Edge.Cuts"))
          (gr_line (start 20 20) (end 0 20) (layer "Edge.Cuts"))
          (gr_line (start 0 20) (end 0 0) (layer "Edge.Cuts"))
          (segment (start 0.45 5) (end 0.45 8) (width 0.8) (layer "F.Cu") (net 1))
          (segment (start 2 5) (end 2 8) (width 0.8) (layer "F.Cu") (net 1))
          (segment (start 0.45 10) (end 0.45 12) (width 0.2) (layer "F.Cu") (net 2))
        )"#;
        let dir = std::env::temp_dir().join(format!("edge-tracks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("board.kicad_pcb");
        std::fs::write(&path, text).unwrap();
        let dropped = drop_edge_tracks(&path, &["GND".to_string()]).unwrap();
        let after = PcbBoard::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(dropped, 1, "only the wide ground track at the edge goes");
        assert_eq!(after.segments.len(), 2);
    }

    /// A sliver shorter than its own width that leaves a junction and ends in nothing
    /// carries nothing and is dropped; the track it hangs from stays.
    #[test]
    fn a_sliver_of_track_that_ends_in_nothing_is_dropped() {
        let text =
            stub_text(r#"(segment (start 3 0) (end 3 0.07) (width 0.4) (layer "F.Cu") (net 1))"#);
        assert_eq!(pruned(&text, "sliver"), (1, 1));
    }

    #[test]
    fn short_bridge_to_a_track_interior_survives_stub_pruning() {
        // Two short segments join the middle of a diagonal trunk to a
        // branch. Dropping the first would make the second look loose too.
        let branch = r#"
          (segment (start 5 5) (end 5.08 5.08) (width 0.127) (layer "F.Cu") (net 1))
          (segment (start 5.08 5.08) (end 5.14 5.08) (width 0.127) (layer "F.Cu") (net 1))
          (segment (start 5.14 5.08) (end 7 5.08) (width 0.127) (layer "F.Cu") (net 1))"#;
        for (name, layer, net, expected) in [
            ("junction", "F.Cu", 1, (0, 5)),
            ("back", "B.Cu", 1, (2, 3)),
            ("foreign", "F.Cu", 2, (2, 3)),
        ] {
            let text = stub_text(&format!(
                r#"(net 2 "OTHER")
                (segment (start 4 6) (end 6 4) (width 0.127) (layer "{layer}") (net {net}))
                {branch}"#
            ));
            assert_eq!(pruned(&text, name), expected, "{name}");
        }
    }

    /// Tau closed a gap with a short track that ends 0.09 mm from the end of
    /// the next one. Both are 0.2 mm wide, so their copper overlaps and KiCad
    /// joins them. The prune took the short one for loose, and opened the net.
    #[test]
    fn a_short_track_whose_copper_overlaps_the_next_is_kept() {
        for (name, start, expected) in [("overlap", 0.22, (0, 3)), ("apart", 0.46, (1, 2))] {
            let text = stub_text(&format!(
                r#"(segment (start 3 0) (end 3 0.15) (width 0.2) (layer "F.Cu") (net 1))
                   (segment (start 3.06 {start}) (end 8 5) (width 0.2) (layer "F.Cu") (net 1))"#
            ));
            assert_eq!(pruned(&text, name), expected, "{name}");
        }
    }

    /// An end in a via, a pad or a pour of the net is joined to it, so the track
    /// is not a stub, however short.
    #[test]
    fn a_short_track_ending_in_a_via_a_pad_or_a_pour_is_kept() {
        for (name, extra) in [
            (
                "via",
                r#"(segment (start 3 0) (end 3 0.3) (width 0.4) (layer "F.Cu") (net 1))
                   (via (at 3 0.3) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))"#,
            ),
            (
                "pad",
                r#"(segment (start 3 0) (end 9.8 0) (width 0.4) (layer "F.Cu") (net 1))
                   (segment (start 9.8 0) (end 9.85 0) (width 0.4) (layer "F.Cu") (net 1))"#,
            ),
            (
                "pour",
                r#"(segment (start 3 0) (end 19.95 0) (width 0.4) (layer "F.Cu") (net 1))
                   (segment (start 19.95 0) (end 20.2 0) (width 0.4) (layer "F.Cu") (net 1))"#,
            ),
        ] {
            let text = stub_text(extra);
            let before = PcbBoard::parse(&text).unwrap().segments.len();
            assert_eq!(pruned(&text, name), (0, before), "{name}");
        }
    }

    /// A track longer than it is wide is a branch of the router's, not a sliver,
    /// and so is a track with copper at both ends.
    #[test]
    fn a_long_dead_end_and_a_track_between_two_junctions_are_kept() {
        let long =
            stub_text(r#"(segment (start 3 0) (end 3 2) (width 0.4) (layer "F.Cu") (net 1))"#);
        assert_eq!(pruned(&long, "long"), (0, 2));
        let bridge = stub_text(
            r#"(segment (start 3 0) (end 3 0.2) (width 0.4) (layer "F.Cu") (net 1))
               (segment (start 3 0.2) (end 0 0.2) (width 0.4) (layer "F.Cu") (net 1))"#,
        );
        assert_eq!(pruned(&bridge, "bridge"), (0, 3));
    }

    // ── Per-component via-in-pad budget (absmach/synth#439) ──────────────────

    /// A TSOP-like row of `count` pads at `pitch`, each pad its own signal net
    /// with the engine-written via in it, declared as a under-pad escape. The
    /// board declares a stackup whose thickest dielectric is `dielectric`, which
    /// sets the return-via window, and both outer layers pour a full-covering
    /// ground zone, so a return via has somewhere to sit wherever the pads do
    /// not crowd it out.
    fn dense_row(count: usize, pitch: f64, dielectric: &str) -> String {
        let mut pads = String::new();
        for i in 0..count {
            let x = 10.0 + f64::from(u32::try_from(i).unwrap()) * pitch;
            let net = i + 2;
            let _ = write!(
                pads,
                "(pad \"{n}\" smd rect (at {x} 10) (size 0.3 1.2) (layers \"F.Cu\") (net {net} \"D{i}\"))",
                n = i + 1
            );
            pads.push('\n');
        }
        let mut vias = String::new();
        for i in 0..count {
            let x = 10.0 + f64::from(u32::try_from(i).unwrap()) * pitch;
            let net = i + 2;
            let _ = write!(
                vias,
                "(via (at {x} 10) (size 0.6) (drill 0.3) (layers \"F.Cu\" \"B.Cu\") (net {net}))"
            );
            vias.push('\n');
        }
        let mut nets = String::new();
        for i in 0..count {
            let _ = write!(nets, "(net {} \"D{i}\")", i + 2);
            nets.push('\n');
        }
        format!(
            r#"(kicad_pcb
              (version 20260206)
              (generator "synth-eda")
              (layers (0 "F.Cu" signal) (31 "B.Cu" signal))
              (stackup
                (layer "F.Cu" (type "copper") (thickness 0.035))
                (layer "dielectric 1" (type "core") (thickness {dielectric}))
                (layer "B.Cu" (type "copper") (thickness 0.035)))
              (net 0 "") (net 1 "GND")
              {nets}
              (footprint "Package_SO:TSOP" (at 0 0) (layer "F.Cu")
                (property "Reference" "U1" (at 0 -2) (layer "F.SilkS"))
                {pads})
              {vias}
              (zone (net 1) (net_name "GND") (layer "F.Cu") (fill yes)
                (polygon (pts (xy 0 0) (xy 40 0) (xy 40 30) (xy 0 30)))
                (filled_polygon (layer "F.Cu") (pts (xy 0 0) (xy 40 0) (xy 40 30) (xy 0 30))))
              (zone (net 1) (net_name "GND") (layer "B.Cu") (fill yes)
                (polygon (pts (xy 0 0) (xy 40 0) (xy 40 30) (xy 0 30)))
                (filled_polygon (layer "B.Cu") (pts (xy 0 0) (xy 40 0) (xy 40 30) (xy 0 30))))
              (gr_line (start 0 0) (end 40 0) (layer "Edge.Cuts") (width 0.1))
              (gr_line (start 40 0) (end 40 30) (layer "Edge.Cuts") (width 0.1))
              (gr_line (start 40 30) (end 0 30) (layer "Edge.Cuts") (width 0.1))
              (gr_line (start 0 30) (end 0 0) (layer "Edge.Cuts") (width 0.1))
            )"#
        )
    }

    /// The in-pad vias of a board text, as their positions in millimetres.
    #[allow(clippy::cast_precision_loss)]
    fn in_pad_via_positions(text: &str) -> Vec<(f64, f64)> {
        let board = PcbBoard::parse(text).expect("board parses");
        board
            .vias
            .iter()
            .filter(|via| {
                board.pads().any(|pad| {
                    pad.net == via.net
                        && pad.signed_distance_nm(via.at) <= (via.drill_nm / 2) as f64
                })
            })
            .map(|via| (via.at.x_mm(), via.at.y_mm()))
            .collect()
    }

    /// Every signal via of the routed board has a ground return via within the
    /// rule's window, per axis, the way W-SYNTH-DRC-016 measures it.
    fn every_return_placed(text: &str) -> bool {
        let board = PcbBoard::parse(text).expect("board parses");
        let window = return_via_window_mm(text, &board);
        let is_ground = |net: Option<u32>| net == Some(1);
        let returns: Vec<(f64, f64)> = board
            .vias
            .iter()
            .filter(|via| is_ground(via.net))
            .map(|via| (via.at.x_mm(), via.at.y_mm()))
            .collect();
        board
            .vias
            .iter()
            .filter(|via| !is_ground(via.net))
            .all(|via| {
                let (vx, vy) = (via.at.x_mm(), via.at.y_mm());
                returns
                    .iter()
                    .any(|&(gx, gy)| (gx - vx).abs() <= window && (gy - vy).abs() <= window)
            })
    }

    /// A dense-pitch under-pad part whose window cannot hold a return via
    /// beside every pad: the budget prefers a non-pad layer change, so the
    /// in-pad vias whose return does not fit move off their pads, and the ones
    /// it can serve stay with their return spot reserved.
    #[test]
    fn a_dense_under_pad_part_keeps_only_the_in_pad_vias_its_window_can_serve() {
        // 0.3 mm of core puts the window at the 0.8 mm floor: the gaps between
        // the long pads and the 0.8 mm pitch leave almost nothing inside it.
        let text = dense_row(8, 0.8, "0.3");
        let path = scratch_file("dense-moves", &text);
        let underpad = std::collections::BTreeSet::from(["U1".to_string()]);
        let moved = move_vias_off_component_pads(&path, &underpad).expect("the repair runs");
        assert!(moved > 0, "a starved window must move some in-pad vias");
        let routed = std::fs::read_to_string(&path).expect("read back");
        let kept = in_pad_via_positions(&routed);
        assert_eq!(
            kept.len(),
            8 - moved,
            "every kept via is one the budget kept"
        );
        // A kept in-pad via is one whose return the probe could place: replay
        // the probe over the kept vias and it must reserve every one.
        let board = PcbBoard::parse(&text).expect("parses");
        let mut budget = ReturnBudget::read(&path, &board, &text).expect("budget");
        for &(x, y) in &kept {
            assert!(
                budget.reserve((x, y), &[]),
                "the in-pad via at ({x}, {y}) has no return spot within the window"
            );
        }
        let _ = std::fs::remove_file(&path);
    }

    /// And the layer changes that stay are served: each one has the ground
    /// return via W-SYNTH-DRC-016 demands within its window, in the room the
    /// budget accounted for, so the board no longer blocks for the rule.
    #[test]
    fn a_dense_part_with_moved_vias_ends_with_every_return_via_placed() {
        let text = dense_row(8, 0.8, "0.3");
        let path = scratch_file("dense-returns", &text);
        let underpad = std::collections::BTreeSet::from(["U1".to_string()]);
        move_vias_off_component_pads(&path, &underpad).expect("the repair runs");
        let ground = Ground::new(&["GND".to_string()]);
        let outcome = tie_islands_with(&path, &ground, &mut |path| {
            Ok(Some(std::fs::read_to_string(path).expect("read")))
        })
        .expect("the fill runs");
        assert!(
            outcome.unresolved.is_empty(),
            "no signal via may be left without a return: {outcome:?}"
        );
        let routed = std::fs::read_to_string(&path).expect("read back");
        assert!(
            every_return_placed(&routed),
            "every layer change must have a ground return via within the window"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// A dense part whose window is wide enough keeps its in-pad layer changes,
    /// but only where a return via can still sit beside each one: the budget
    /// reserves the spots, and the stitcher places the returns there.
    #[test]
    fn a_dense_part_with_room_keeps_in_pad_vias_and_reserves_a_return_spot_each() {
        // 1.2 mm of core widens the window past the 0.8 mm a return via needs
        // from the signal via and past the 1.1 mm the long pads leave.
        let text = dense_row(8, 0.8, "1.2");
        let path = scratch_file("dense-keeps", &text);
        let underpad = std::collections::BTreeSet::from(["U1".to_string()]);
        let moved = move_vias_off_component_pads(&path, &underpad).expect("the repair runs");
        assert_eq!(moved, 0, "a kept in-pad via is one whose return fits");
        let ground = Ground::new(&["GND".to_string()]);
        let outcome = tie_islands_with(&path, &ground, &mut |path| {
            Ok(Some(std::fs::read_to_string(path).expect("read")))
        })
        .expect("the fill runs");
        assert!(
            outcome.unresolved.is_empty(),
            "the reserved return spots must be placeable: {outcome:?}"
        );
        assert!(
            outcome.added > 0,
            "the reserved return spots were not placed"
        );
        let routed = std::fs::read_to_string(&path).expect("read back");
        assert!(
            every_return_placed(&routed),
            "every kept in-pad via must be served within the window"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// A sparse part keeps its in-pad vias whatever the window: the budget
    /// never applies to it, and the board text is untouched.
    #[test]
    fn a_sparse_part_keeps_its_in_pad_vias_untouched() {
        let text = dense_row(6, 1.27, "0.3");
        let path = scratch_file("sparse-keeps", &text);
        let underpad = std::collections::BTreeSet::from(["U1".to_string()]);
        let moved = move_vias_off_component_pads(&path, &underpad).expect("the repair runs");
        assert_eq!(moved, 0, "the budget does not apply to a sparse part");
        assert_eq!(
            std::fs::read_to_string(&path).expect("read back"),
            text,
            "an unaffected part leaves the candidate as it was"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// A ball grid keeps its in-pad vias: the budget probes them and finds the
    /// pockets between the balls, but a ground via in a pad is a return via
    /// itself and is never budgeted; and the part still routes.
    #[test]
    fn a_ball_grid_that_declares_the_escape_keeps_its_in_pad_vias() {
        let text = dense_row(6, 1.27, "1.2").replace("Package_SO:TSOP", "Package_BGA:BGA");
        let path = scratch_file("bga-keeps", &text);
        let underpad = std::collections::BTreeSet::from(["U1".to_string()]);
        let moved = move_vias_off_component_pads(&path, &underpad).expect("the repair runs");
        assert_eq!(moved, 0, "the declared escape keeps its vias");
        let _ = std::fs::remove_file(&path);
    }

    /// The budget applies to a declared component only: the same dense row
    /// without the declaration has its vias moved as before, whatever the
    /// window says.
    #[test]
    fn a_dense_part_without_the_declaration_is_moved_as_before() {
        let text = dense_row(8, 0.8, "1.2");
        let path = scratch_file("undeclared-moves", &text);
        let moved = move_vias_off_component_pads(&path, &std::collections::BTreeSet::new())
            .expect("the repair runs");
        assert_eq!(moved, 8, "an undeclared escape is not exempt");
        let _ = std::fs::remove_file(&path);
    }

    /// A part's thermal hole finer than the board is drilled is opened to the
    /// board's hole. One with too small a land, one that is no thermal hole,
    /// and one already wide enough are all left as drawn.
    #[test]
    fn a_fine_thermal_hole_is_opened_and_its_land_with_it() {
        let text = r#"(kicad_pcb
  (footprint "x:QFN" (layer "F.Cu") (at 10 10 90)
    (pad "9" smd rect (at 0 0 90) (size 2.6 1.75) (layers "F.Cu") (net 1 "GND"))
    (pad "9" thru_hole circle (at -0.5 0.877 90) (size 0.45 0.45) (drill 0.1) (layers "*.Cu") (net 1 "GND"))
    (pad "9" thru_hole circle (at 0.5 0 90) (size 0.3 0.3) (drill 0.1) (layers "*.Cu") (net 1 "GND"))
    (pad "9" thru_hole circle (at 0 0.4 90) (size 0.6 0.6) (drill 0.3) (layers "*.Cu") (net 1 "GND"))
    (pad "1" thru_hole circle (at 5 5 90) (size 0.45 0.45) (drill 0.1) (layers "*.Cu") (net 2 "A"))
    (pad "2" thru_hole circle (at 0 0 90) (size 0.45 0.45) (drill 0.1) (layers "*.Cu") (net 2 "A")))
  (via (at 1 1) (size 0.45) (drill 0.1) (layers "F.Cu" "B.Cu") (net 1)))"#;
        let (out, opened) = open_fine_thermal_holes_in(text, 200_000, 125_000);
        assert_eq!(opened, 2);
        assert!(out.contains("(at -0.5 0.877 90) (size 0.45 0.45) (drill 0.2)"));
        // A land too small for the opened hole grows to leave the ring.
        assert!(out.contains("(at 0.5 0 90) (size 0.45 0.45) (drill 0.2)"));
        assert_eq!(out.matches("(drill 0.1)").count(), 3);
        // A part's hole judged at a wider ring gets the wider land.
        let (wide, _) = open_fine_thermal_holes_in(text, 200_000, 150_000);
        assert!(wide.contains("(at -0.5 0.877 90) (size 0.5 0.5) (drill 0.2)"));
        // Nothing to do on a board whose holes are all wide enough.
        assert_eq!(
            open_fine_thermal_holes_in(&out, 200_000, 125_000),
            (out.clone(), 0)
        );
    }

    /// Synth writes a board with each word on its own line, and the hole is
    /// found there as it is in a board KiCad saved.
    #[test]
    fn a_fine_thermal_hole_is_opened_in_a_board_synth_wrote() {
        let text = "(kicad_pcb\n\t(footprint\n\t\t\"x:QFN\"\n\t\t(layer \"F.Cu\")\n\t\t(at 10 10 180)\n\
\t\t(pad \"9\" smd roundrect\n\t\t\t(at 0 0 270)\n\t\t\t(size 2.6 1.75)\n\t\t\t(layers \"F.Cu\")\n\t\t)\n\
\t\t(pad \"9\" thru_hole circle\n\t\t\t(at -0.5 0.877 180)\n\t\t\t(size 0.45 0.45)\n\t\t\t(drill 0.1)\n\
\t\t\t(layers \"*.Cu\")\n\t\t)\n\t)\n)";
        let (out, opened) = open_fine_thermal_holes_in(text, 200_000, 150_000);
        assert_eq!(opened, 1);
        assert!(out.contains("(size 0.5 0.5)\n\t\t\t(drill 0.2)"), "{out}");
    }
}
