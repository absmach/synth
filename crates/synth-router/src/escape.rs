// SPDX-License-Identifier: Apache-2.0

//! Pad-escape feasibility: can this package be fanned out at the fab floor?
//!
//! Borrowed from TraceMaker's `escape` command, whose framing is the useful
//! part: a fine-pitch package can be *unroutable at the chosen process* long
//! before a router runs, and the failure presents as mysterious necked-down
//! vias rather than as a clear "this cannot escape" answer. Running an
//! authoritative router for two minutes only to learn that the MCU's pins
//! cannot take a fab-floor via is time spent not knowing something we could
//! have computed in milliseconds.
//!
//! This is a *pre-routing* warning, deliberately conservative and deliberately
//! not a gate. A router can still complete such a board by staggering vias,
//! necking tracks, or using via-in-pad when the process allows. What it cannot
//! do is change the arithmetic, so the finding names the arithmetic: the pitch
//! the package offers, the via the floor requires, and the drill that would
//! actually fit.

// Board geometry spans at most ~1e9 nm, far inside f64's 2^52 exact-integer
// range, so every nm<->mm conversion here is exact rather than lossy.
#![allow(clippy::cast_precision_loss)]

use serde::{Deserialize, Serialize};

use crate::contract::FabricationPolicy;
use crate::pcb_read::{Pad, PcbBoard};

/// A footprint is treated as a "dense package" at or above this copper-pad
/// count. Two-pin passives are never dense however close their pads are.
const DENSE_MIN_PADS: usize = 8;

/// Packages coarser than this never need the analysis: at 1.3 mm pitch a
/// fab-floor via fits between adjacent pins with room to spare.
const DENSE_MAX_PITCH_MM: f64 = 1.3;

const NM_PER_MM: f64 = 1_000_000.0;

/// Copper layers a board needs before an inner plane can rescue a dense
/// package's escapes. Two-layer boards have nowhere for a fine-pitch pin to
/// go; four give it a plane to change into.
const PLANE_LAYER_COUNT: usize = 4;

/// Pairs closer than this are coincident, not a pitch.
///
/// Connectors routinely model the same electrical pin twice — primary and
/// mirrored power/data pads for full coverage. Those duplicates sit on top of
/// each other, so a raw "closest pair" reads 0 mm and every such part looks
/// unescapable. They are not a routing barrier; they are one pad.
const COINCIDENT_EPS_NM: i64 = 50_000;

/// What stops a package's pins from reaching the rest of the board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EscapeLimit {
    /// A fab-floor via cannot sit on adjacent pins without breaking clearance.
    /// The usual fine-pitch case: the board routes, but only with vias below
    /// the declared drill floor or with via-in-pad.
    Via,
    /// Not even a fabrication-minimum track passes between adjacent pads, so
    /// they cannot escape on their own layer either.
    Track,
}

/// One dense package that cannot be fanned out at the fabrication floor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackageEscape {
    /// Reference designator, e.g. `U2`.
    pub refdes: String,
    /// Footprint library id, e.g. `Package_QFP:LQFP-48_7x7mm_P0.5mm`.
    pub package: String,
    /// Copper pads on the footprint.
    pub pads: usize,
    /// Smallest centre-to-centre pad spacing, in millimetres.
    pub pitch_mm: f64,
    /// Smallest edge-to-edge pad spacing, in millimetres.
    pub gap_mm: f64,
    /// Centre-to-centre spacing two fab-floor vias need, in millimetres.
    pub via_span_mm: f64,
    /// The largest via drill whose escape vias clear each other at this pitch,
    /// in millimetres. Negative when even a zero-drill via cannot.
    pub max_drill_mm: f64,
    /// Copper layers the board declares; when no declaration is known, the
    /// ones its exported file lists.
    pub layers: usize,
    /// The layer count that would give this package somewhere to escape, when
    /// the board is too thin for one. `None` when it already has enough.
    pub suggested_layers: Option<usize>,
    /// Which limit the package hits.
    pub limit: EscapeLimit,
    /// The arithmetic, in words.
    pub detail: String,
    /// What to change.
    pub remediation: String,
}

impl PackageEscape {
    /// A one-line summary for a terminal.
    #[must_use]
    pub fn summary_line(&self) -> String {
        format!(
            "{} ({}, {} pads, {:.3} mm pitch): {}",
            self.refdes, self.package, self.pads, self.pitch_mm, self.detail
        )
    }
}

/// Analyse the un-routed baseline a request names.
///
/// A missing or unreadable baseline yields no findings rather than an error:
/// the escape analysis is advisory, and the run proper already reports a
/// baseline it cannot read.
///
/// The advice names the board's own layer count ([`crate::contract::RouteRequest::use_board_layers`])
/// when the caller recorded one, because the exported file it would
/// otherwise read can under-report the board it was written from.
#[must_use]
pub fn analyse_baseline(request: &crate::contract::RouteRequest) -> Vec<PackageEscape> {
    let Ok(text) = std::fs::read_to_string(request.baseline_path()) else {
        return Vec::new();
    };
    match PcbBoard::parse(&text) {
        Ok(board) => analyse_with_declared_layers(&board, &request.policy, request.declared_layers),
        Err(_) => Vec::new(),
    }
}

/// The limits the board's areas state where a package's pads are: those of
/// the areas the middle of its pads lies in.
fn area_limits_over(policy: &FabricationPolicy, pads: &[&Pad]) -> synth_ir::DesignLimits {
    if policy.areas.is_empty() || pads.is_empty() {
        return synth_ir::DesignLimits::default();
    }
    let (mut low, mut high) = ((i64::MAX, i64::MAX), (i64::MIN, i64::MIN));
    for pad in pads {
        low = (low.0.min(pad.at.x_nm), low.1.min(pad.at.y_nm));
        high = (high.0.max(pad.at.x_nm), high.1.max(pad.at.y_nm));
    }
    let middle = (i64::midpoint(low.0, high.0), i64::midpoint(low.1, high.1));
    synth_ir::area_limits_for(&policy.areas, middle, middle, 0, None)
}

/// Analyse every dense package on the board against the fabrication floor.
///
/// Returns one finding per package that cannot be escaped at the floor, worst
/// first. An empty result means every package can be fanned out.
#[must_use]
pub fn analyse(board: &PcbBoard, policy: &FabricationPolicy) -> Vec<PackageEscape> {
    analyse_with_declared_layers(board, policy, None)
}

/// [`analyse`], with the board's declared copper layer count preferred over
/// the one the exported file carries.
///
/// The file is normally right — the exporter writes what the board declares.
/// It is the file, though, not the board: a baseline that was written by
/// something other than the compile that produced the request would name a
/// different layer count, and the advice must not describe a stack the board
/// does not have. `None` falls back to the file.
#[must_use]
pub fn analyse_with_declared_layers(
    board: &PcbBoard,
    policy: &FabricationPolicy,
    declared_layers: Option<u32>,
) -> Vec<PackageEscape> {
    let layers = declared_layers.map_or_else(
        || board.copper_layers().len(),
        |count| usize::try_from(count).unwrap_or(0),
    );
    // Two parallel tracks need their centres `width + clearance` apart; the
    // same holds for two vias, where the width is the via's copper diameter.
    // A package under an area with limits of its own is escaped at those.
    let spans = |pads: &[&Pad]| {
        let own = area_limits_over(policy, pads);
        let clearance = own
            .min_clearance
            .map_or(policy.min_clearance_nm, |own| own.0);
        let track = own
            .min_trace_width
            .map_or(policy.min_track_width_nm, |own| own.0);
        let drill = own
            .min_drill
            .map_or(policy.min_drill_diameter_nm, |own| own.0);
        let ring = own
            .via_ring_nm(policy.min_annular_ring_nm)
            .unwrap_or(policy.min_annular_ring_nm);
        (
            track + clearance,
            drill + 2 * ring + clearance,
            clearance,
            ring,
        )
    };

    let mut findings: Vec<PackageEscape> = board
        .footprints
        .iter()
        .filter_map(|footprint| {
            let copper: Vec<&Pad> = footprint
                .pads
                .iter()
                .filter(|pad| pad.layers.iter().any(|layer| layer.ends_with(".Cu")))
                .collect();
            if copper.len() < DENSE_MIN_PADS {
                return None;
            }
            let (pitch_nm, gap_nm) = closest_pair_nm(&copper)?;
            if pitch_nm > mm(DENSE_MAX_PITCH_MM) {
                return None;
            }
            let (track_span_nm, via_span_nm, clearance_nm, ring_nm) = spans(&copper);
            let via_blocked = pitch_nm < via_span_nm;
            let track_blocked = gap_nm < track_span_nm;
            if !via_blocked && !track_blocked {
                return None;
            }
            let max_drill_nm = pitch_nm - clearance_nm - 2 * ring_nm;
            Some(PackageEscape {
                refdes: footprint.reference.clone(),
                package: footprint.lib_id.clone(),
                pads: copper.len(),
                pitch_mm: as_mm(pitch_nm),
                gap_mm: as_mm(gap_nm),
                via_span_mm: as_mm(via_span_nm),
                max_drill_mm: as_mm(max_drill_nm),
                layers,
                suggested_layers: (layers < PLANE_LAYER_COUNT).then_some(PLANE_LAYER_COUNT),
                limit: if track_blocked {
                    EscapeLimit::Track
                } else {
                    EscapeLimit::Via
                },
                detail: describe(pitch_nm, gap_nm, via_span_nm, track_span_nm, max_drill_nm),
                remediation: remediate(track_blocked, layers),
            })
        })
        .collect();

    // Worst first: a package that cannot even take a track outranks one that
    // merely forces a small via, and a finer pitch outranks a coarser one.
    findings.sort_by(|a, b| {
        let rank = |e: &PackageEscape| match e.limit {
            EscapeLimit::Track => 0,
            EscapeLimit::Via => 1,
        };
        rank(a)
            .cmp(&rank(b))
            .then(a.pitch_mm.total_cmp(&b.pitch_mm))
            .then(a.refdes.cmp(&b.refdes))
    });
    findings
}

/// [`grid_arrays`] for the request's exported baseline board.
///
/// Empty for a baseline that cannot be read. That is only safe because the
/// caller that acts on it refuses such a baseline first; see
/// [`read_baseline`].
#[must_use]
pub fn grid_arrays_in_baseline(request: &crate::contract::RouteRequest) -> Vec<String> {
    read_baseline(request).map_or_default(|board| grid_arrays(&board))
}

/// The request's exported baseline board, or why it cannot be read.
///
/// # Errors
/// Returns a description naming the path when the baseline is missing,
/// unreadable, or does not parse as a board.
pub fn read_baseline(request: &crate::contract::RouteRequest) -> Result<PcbBoard, String> {
    let path = request.baseline_path();
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("the baseline {} cannot be read: {error}", path.display()))?;
    PcbBoard::parse(&text)
        .map_err(|error| format!("the baseline {} does not parse: {error}", path.display()))
}

/// Packages worth handing to a dedicated escape engine: dense grid arrays.
///
/// Returned in reference order, as reference designators.
///
/// Deliberately a different question from [`analyse`]. That one asks whether a
/// package *cannot* be fanned out at the fabrication floor, which the iCE40's
/// 0.8 mm grid passes — 0.8 mm clears the 0.687 mm two vias need between
/// centres — so driving an escape engine from its findings fans out the 0.5 mm
/// connectors and skips the ball grid, which is backwards. What makes a
/// package need a grid escape is being a grid: a connector is one or two rows
/// of pads and a BGA is a lattice, so three distinct rows *and* three distinct
/// columns separates them without naming packages or trusting a library id.
#[must_use]
pub fn grid_arrays(board: &PcbBoard) -> Vec<String> {
    /// Rows and columns a lattice needs before it is one.
    const MIN_LINES: usize = 3;
    /// Pad centres within this distance share a row or a column. A ball grid
    /// is laid out on an exact pitch, so this only has to absorb rounding.
    const LINE_EPS_NM: i64 = 50_000;

    let lines = |values: &mut Vec<i64>| {
        values.sort_unstable();
        values.dedup_by(|a, b| (*a - *b).abs() <= LINE_EPS_NM);
        values.len()
    };

    board
        .footprints
        .iter()
        .filter_map(|footprint| {
            let copper: Vec<&Pad> = footprint
                .pads
                .iter()
                .filter(|pad| pad.layers.iter().any(|layer| layer.ends_with(".Cu")))
                .collect();
            if copper.len() < DENSE_MIN_PADS {
                return None;
            }
            let (pitch_nm, _) = closest_pair_nm(&copper)?;
            if pitch_nm > mm(DENSE_MAX_PITCH_MM) {
                return None;
            }
            // The lattice is the pads on the package's own pitch. A ball
            // always has a neighbour one pitch away; a connector's shield
            // tabs and locating holes have none, and counted with its signal
            // row they made a USB-C receptacle four columns wide.
            let on_pitch: Vec<&Pad> = copper
                .iter()
                .copied()
                .filter(|pad| {
                    copper.iter().any(|other| {
                        let d = ((pad.at.x_nm - other.at.x_nm) as f64)
                            .hypot((pad.at.y_nm - other.at.y_nm) as f64);
                        d >= COINCIDENT_EPS_NM as f64 && d <= (pitch_nm + LINE_EPS_NM) as f64
                    })
                })
                .collect();
            let rows = lines(&mut on_pitch.iter().map(|pad| pad.at.y_nm).collect());
            let columns = lines(&mut on_pitch.iter().map(|pad| pad.at.x_nm).collect());
            (rows >= MIN_LINES && columns >= MIN_LINES && !is_quad_perimeter(&copper, LINE_EPS_NM))
                .then(|| footprint.reference.clone())
        })
        .collect()
}

/// Whether `copper` is a quad perimeter package (QFN, QFP): a ring of pads on
/// all four sides with nothing inside it but an exposed pad.
///
/// Such a package has three or more distinct rows and columns, because each
/// side row runs across the other axis, so the lattice test alone called every
/// fine-pitch QFN a ball grid. The router then sent it to a grid escape, which
/// fans out under the package and failed on every signal pin of the RP2350's
/// QFN-60 (rtd-afe). A grid has signal pads inside the ring: a BGA's interior
/// balls, an aQFN's inner row. A perimeter package has only its exposed pad
/// there, one pad number (with any thermal-via pads that share it) and larger
/// than a side pad. Unnumbered pads (paste apertures, mechanical pads) carry
/// no net and are ignored.
fn is_quad_perimeter(copper: &[&Pad], eps_nm: i64) -> bool {
    /// Pads each side of the ring needs.
    const MIN_SIDE_PADS: usize = 3;
    let numbered: Vec<&Pad> = copper
        .iter()
        .copied()
        .filter(|pad| !pad.number.is_empty())
        .collect();
    let (Some(min_x), Some(max_x), Some(min_y), Some(max_y)) = (
        numbered.iter().map(|pad| pad.at.x_nm).min(),
        numbered.iter().map(|pad| pad.at.x_nm).max(),
        numbered.iter().map(|pad| pad.at.y_nm).min(),
        numbered.iter().map(|pad| pad.at.y_nm).max(),
    ) else {
        return false;
    };
    let near = |a: i64, b: i64| (a - b).abs() <= eps_nm;
    let side = |on: &dyn Fn(&Pad) -> bool| numbered.iter().filter(|pad| on(pad)).count();
    if side(&|pad| near(pad.at.x_nm, min_x)) < MIN_SIDE_PADS
        || side(&|pad| near(pad.at.x_nm, max_x)) < MIN_SIDE_PADS
        || side(&|pad| near(pad.at.y_nm, min_y)) < MIN_SIDE_PADS
        || side(&|pad| near(pad.at.y_nm, max_y)) < MIN_SIDE_PADS
    {
        return false;
    }
    let on_ring = |pad: &Pad| {
        near(pad.at.x_nm, min_x)
            || near(pad.at.x_nm, max_x)
            || near(pad.at.y_nm, min_y)
            || near(pad.at.y_nm, max_y)
    };
    let (ring, interior): (Vec<&Pad>, Vec<&Pad>) =
        numbered.iter().copied().partition(|pad| on_ring(pad));
    let Some(first) = interior.first() else {
        return true;
    };
    if interior.iter().any(|pad| pad.number != first.number) {
        return false;
    }
    let area = |pad: &Pad| i128::from(pad.size_nm.0) * i128::from(pad.size_nm.1);
    let largest_side = ring.iter().map(|pad| area(pad)).max().unwrap_or(0);
    interior.iter().map(|pad| area(pad)).max().unwrap_or(0) > largest_side
}

/// Pitch at or under which a perimeter package is escaped before routing.
/// A TSSOP-20 at 0.65 mm leaves 0.25 mm between 0.4 mm pads, which a maze
/// router with 0.2 mm tracks and 0.127 mm clearance cannot always leave
/// through: the same board routed or failed on a 3 % change of scale.
const PERIMETER_MAX_PITCH_MM: f64 = 0.65;

/// Fine-pitch packages that are not lattices: dense rows of pads along the
/// edge of the body (QFN, QFP, TSSOP, fine-pitch connectors).
///
/// [`grid_arrays`] asks whether a package is a lattice, and a perimeter
/// package never is, so it reached the general router with every pad's escape
/// left to chance. The engine's surface stub fan needs no via and no
/// manufacturer allowance, so these are escaped on any board.
///
/// Returned in reference order, excluding the grid arrays.
#[must_use]
pub fn fine_pitch_perimeter(board: &PcbBoard) -> Vec<String> {
    let grids = grid_arrays(board);
    board
        .footprints
        .iter()
        .filter_map(|footprint| {
            let copper: Vec<&Pad> = footprint
                .pads
                .iter()
                .filter(|pad| pad.layers.iter().any(|layer| layer.ends_with(".Cu")))
                .collect();
            if copper.len() < DENSE_MIN_PADS || grids.contains(&footprint.reference) {
                return None;
            }
            let (pitch_nm, _) = closest_pair_nm(&copper)?;
            (pitch_nm <= mm(PERIMETER_MAX_PITCH_MM) + 1_000).then(|| footprint.reference.clone())
        })
        .collect()
}

/// [`fine_pitch_perimeter`] for the request's exported baseline board.
#[must_use]
pub fn fine_pitch_perimeter_in_baseline(request: &crate::contract::RouteRequest) -> Vec<String> {
    read_baseline(request).map_or_default(|board| fine_pitch_perimeter(&board))
}

fn describe(
    pitch_nm: i64,
    gap_nm: i64,
    via_span_nm: i64,
    track_span_nm: i64,
    max_drill_nm: i64,
) -> String {
    use std::fmt::Write as _;
    let mut text = format!(
        "adjacent pins are {:.3} mm apart and the pads leave {:.3} mm between them; \
         a fabrication-floor via needs {:.3} mm between centres",
        as_mm(pitch_nm),
        as_mm(gap_nm),
        as_mm(via_span_nm)
    );
    if max_drill_nm > 0 {
        let _ = write!(
            text,
            ", so the drill that would fit is {:.3} mm",
            as_mm(max_drill_nm)
        );
    } else {
        text.push_str("; no via fits between adjacent pins at all");
    }
    if gap_nm < track_span_nm {
        let _ = write!(
            text,
            "; even a minimum track needs {:.3} mm of gap",
            as_mm(track_span_nm)
        );
    }
    text
}

fn remediate(track_blocked: bool, layers: usize) -> String {
    use std::fmt::Write as _;
    let mut text = if track_blocked {
        "use via-in-pad if the process allows, or choose a coarser-pitch part".to_string()
    } else {
        "allow via-in-pad, accept a sub-floor via from the router, or choose a coarser-pitch part"
            .to_string()
    };
    if layers < PLANE_LAYER_COUNT {
        let _ = write!(
            text,
            "; this board has {layers} copper layers — an inner plane at {PLANE_LAYER_COUNT} \
             layers gives these pins somewhere to change layers"
        );
    }
    text
}

/// The smallest centre-to-centre distance between two *distinct* pad sites.
/// Centre-to-centre spacing and edge-to-edge clearance of the closest pair
/// of pads, which is the pair an escape has to pass between.
///
/// Both numbers come from the same pair on purpose. Measuring the tightest
/// gap anywhere in the footprint instead reported an HDMI receptacle as
/// "adjacent pins are 0.500 mm apart and the pads leave 0.000 mm between
/// them" — a sentence that cannot be true of 0.3 mm pads, because the gap
/// was between a signal pad and a mounting pad a row away while the pitch
/// was between two signal pins. The verdict was right and the arithmetic
/// supporting it was not, which is the worse half of a diagnostic.
fn closest_pair_nm(pads: &[&Pad]) -> Option<(i64, i64)> {
    let mut best: Option<(i64, i64)> = None;
    for (i, a) in pads.iter().enumerate() {
        for b in &pads[i + 1..] {
            let dx = a.at.x_nm - b.at.x_nm;
            let dy = a.at.y_nm - b.at.y_nm;
            #[allow(clippy::cast_possible_truncation)]
            let distance = ((dx * dx + dy * dy) as f64).sqrt().round() as i64;
            // Connectors routinely model one electrical pin as two coincident
            // pads; that is one pad, not a zero-millimetre pitch.
            if distance < COINCIDENT_EPS_NM {
                continue;
            }
            if best.is_none_or(|(pitch, _)| distance < pitch) {
                best = Some((distance, rect_gap_nm(a, b)));
            }
        }
    }
    best
}

/// Half the pad's extent along the board's x and y axes.
///
/// `size_nm` runs along the pad's own axes, which KiCad turns by `angle_deg`:
/// a USB-C receptacle placed at 90° has its 1.45 mm pad length along the
/// board's x while its row runs along y. Read as if unturned, that length lay
/// across a 0.5 mm pitch and the pads were said to leave 0.000 mm between
/// them. At an angle that is not a quarter turn this is the turned pad's
/// bounding box, which can only make the gap smaller than it is.
fn half_extent_nm(pad: &Pad) -> (i64, i64) {
    let (sin, cos) = pad.angle_deg.to_radians().sin_cos();
    let (w, h) = (pad.size_nm.0 as f64 / 2.0, pad.size_nm.1 as f64 / 2.0);
    (
        (w * cos.abs() + h * sin.abs()).round() as i64,
        (w * sin.abs() + h * cos.abs()).round() as i64,
    )
}

fn rect_gap_nm(a: &Pad, b: &Pad) -> i64 {
    let (ax, ay) = half_extent_nm(a);
    let (bx, by) = half_extent_nm(b);
    let dx = (a.at.x_nm - b.at.x_nm).abs() - (ax + bx);
    let dy = (a.at.y_nm - b.at.y_nm).abs() - (ay + by);
    if dx > 0 && dy > 0 {
        // Diagonal separation: the true rect-to-rect distance.
        ((dx * dx + dy * dy) as f64).sqrt().round() as i64
    } else {
        dx.max(dy).max(0)
    }
}

fn mm(value: f64) -> i64 {
    (value * NM_PER_MM).round() as i64
}

fn as_mm(nm: i64) -> f64 {
    nm as f64 / NM_PER_MM
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;

    fn board(text: &str) -> PcbBoard {
        PcbBoard::parse(text).expect("fixture parses")
    }

    /// A generic dense package: `count` pads in one row at `pitch` mm, each
    /// `pad_w` x `pad_h` mm, from `origin`.
    fn row(count: usize, pitch: f64, pad_w: f64, pad_h: f64, lib: &str) -> String {
        let mut pads = String::new();
        for index in 0..count {
            let x = index as f64 * pitch;
            let _ = write!(
                pads,
                "    (pad \"{}\" smd roundrect (at {x:.4} 0) (size {pad_w:.3} {pad_h:.3})\n      \
                 (layers \"F.Cu\" \"F.Paste\" \"F.Mask\") (net {} \"N{}\"))\n",
                index + 1,
                index + 1,
                index + 1
            );
        }
        format!(
            "(kicad_pcb\n  (version 20260206)\n  (generator \"synth-eda\")\n  (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal) (44 \"Edge.Cuts\" user))\n  (net 0 \"\")\n  (footprint \"{lib}\"\n    (layer \"F.Cu\")\n    (at 10 20)\n    (property \"Reference\" \"U1\" (at 0 -1) (layer \"F.SilkS\"))\n{pads}  )\n  (gr_line (start 0 0) (end 40 0) (layer \"Edge.Cuts\") (width 0.1))\n  (gr_line (start 0 0) (end 0 30) (layer \"Edge.Cuts\") (width 0.1))\n  (gr_line (start 40 0) (end 40 30) (layer \"Edge.Cuts\") (width 0.1))\n  (gr_line (start 0 30) (end 40 30) (layer \"Edge.Cuts\") (width 0.1))\n)"
        )
    }

    /// A `rows` x `cols` ball grid at `pitch` mm, each ball `ball` mm across.
    fn grid(rows: usize, cols: usize, pitch: f64, ball: f64, lib: &str) -> String {
        let mut pads = String::new();
        for r in 0..rows {
            for c in 0..cols {
                let (x, y) = (c as f64 * pitch, r as f64 * pitch);
                let n = r * cols + c + 1;
                let _ = write!(
                    pads,
                    "    (pad \"{n}\" smd circle (at {x:.4} {y:.4}) (size {ball:.3} {ball:.3})\n      \
                     (layers \"F.Cu\" \"F.Paste\" \"F.Mask\") (net {n} \"N{n}\"))\n"
                );
            }
        }
        format!(
            "(kicad_pcb\n  (version 20260206)\n  (generator \"synth-eda\")\n  (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal) (44 \"Edge.Cuts\" user))\n  (net 0 \"\")\n  (footprint \"{lib}\"\n    (layer \"F.Cu\")\n    (at 10 20)\n    (property \"Reference\" \"U1\" (at 0 -1) (layer \"F.SilkS\"))\n{pads}  )\n  (gr_line (start 0 0) (end 40 0) (layer \"Edge.Cuts\") (width 0.1))\n  (gr_line (start 0 0) (end 0 30) (layer \"Edge.Cuts\") (width 0.1))\n  (gr_line (start 40 0) (end 40 30) (layer \"Edge.Cuts\") (width 0.1))\n  (gr_line (start 0 30) (end 40 30) (layer \"Edge.Cuts\") (width 0.1))\n)"
        )
    }

    /// The distinction the fanout wiring turns on, and the one that was got
    /// backwards first time: a 0.8 mm ball grid passes `analyse` because a via
    /// fits between its balls, and is exactly what needs a grid escape. A
    /// fine-pitch connector fails `analyse` and is not a grid at all.
    #[test]
    fn a_ball_grid_is_a_fanout_candidate_even_though_it_escapes_at_the_floor() {
        let board = board(&grid(11, 11, 0.8, 0.4, "Package_BGA:BGA-121_11x11"));

        assert!(
            analyse(&board, &FabricationPolicy::default()).is_empty(),
            "0.8 mm clears the floor's via span, so nothing is blocked"
        );
        assert_eq!(grid_arrays(&board), vec!["U1".to_string()]);
    }

    /// A TSSOP-20 (0.65 mm) is a row on each side of the body, not a lattice:
    /// it is escaped by the perimeter stage, and a coarser SOIC or a ball grid
    /// is not.
    #[test]
    fn a_fine_pitch_perimeter_package_is_escaped_and_a_coarse_one_is_not() {
        let tssop = board(&row(
            20,
            0.65,
            0.4,
            1.5,
            "Package_SO:TSSOP-20_4.4x6.5mm_P0.65mm",
        ));
        assert_eq!(fine_pitch_perimeter(&tssop), vec!["U1".to_string()]);
        assert!(grid_arrays(&tssop).is_empty(), "a row is not a lattice");

        let soic = board(&row(
            8,
            1.27,
            0.6,
            1.5,
            "Package_SO:SOIC-8_3.9x4.9mm_P1.27mm",
        ));
        assert!(
            fine_pitch_perimeter(&soic).is_empty(),
            "1.27 mm needs no stub"
        );

        let bga = board(&grid(11, 11, 0.8, 0.4, "Package_BGA:BGA-121_11x11"));
        assert!(
            fine_pitch_perimeter(&bga).is_empty(),
            "a ball grid has its own stage"
        );

        let passive = board(&row(2, 0.5, 0.3, 0.3, "Resistor_SMD:R_0201"));
        assert!(
            fine_pitch_perimeter(&passive).is_empty(),
            "two pads are never dense"
        );
    }

    /// A single row is not a lattice however fine its pitch, so the pitch
    /// alone never makes something a fanout candidate.
    ///
    /// A real USB-C or HDMI receptacle has three or more distinct pad rows
    /// once its shield tabs and locating holes are counted, and once did
    /// qualify on them. It no longer does: only pads on the package's own
    /// pitch make the lattice (see
    /// `a_connector_with_shield_tabs_is_not_a_grid`), and such a row is
    /// escaped by the perimeter stage's surface stubs, which need no via.
    #[test]
    fn a_single_row_package_is_not_a_grid_however_fine_its_pitch() {
        let board = board(&row(12, 0.5, 0.23, 1.5, "Connector_USB:USB_C_Receptacle"));

        assert!(
            !analyse(&board, &FabricationPolicy::default()).is_empty(),
            "0.5 mm pitch cannot take a fab-floor via"
        );
        assert!(
            grid_arrays(&board).is_empty(),
            "one row of pads is not a lattice, whatever its pitch"
        );
    }

    /// A USB-C receptacle as KiCad draws HRO TYPE-C-31-M-12: one row of
    /// signal pads, four shield tabs on two lines behind it and two
    /// unnumbered locating holes. Counted with the row, the tabs and holes
    /// made four columns and many rows, so env_logger's J1 was taken for a
    /// ball grid and handed to the BGA fan-out, which dropped six vias into
    /// its pads on a board that does not allow via-in-pad.
    #[test]
    fn a_connector_with_shield_tabs_is_not_a_grid() {
        let mut pads = String::new();
        // Signal row: the outer power and ground pins are pairs of pads on
        // one spot, 0.6 mm wide; the inner pins 0.3 mm on a 0.5 mm pitch.
        let signal: [(&str, f64, f64); 16] = [
            ("A1", -3.25, 0.6),
            ("B12", -3.25, 0.6),
            ("A4", -2.45, 0.6),
            ("B9", -2.45, 0.6),
            ("B8", -1.75, 0.3),
            ("A5", -1.25, 0.3),
            ("B7", -0.75, 0.3),
            ("A6", -0.25, 0.3),
            ("A7", 0.25, 0.3),
            ("B6", 0.75, 0.3),
            ("A8", 1.25, 0.3),
            ("B5", 1.75, 0.3),
            ("B4", 2.45, 0.6),
            ("A9", 2.45, 0.6),
            ("B1", 3.25, 0.6),
            ("A12", 3.25, 0.6),
        ];
        for (index, (number, x, width)) in signal.iter().enumerate() {
            let net = index + 1;
            let _ = write!(
                pads,
                "    (pad \"{number}\" smd roundrect (at {x:.3} -4.045) (size {width:.2} 1.450)\n      \
                 (layers \"F.Cu\" \"F.Paste\" \"F.Mask\") (net {net} \"N{net}\"))\n"
            );
        }
        for (x, y, h) in [
            (-4.32, -3.13, 2.1),
            (4.32, -3.13, 2.1),
            (-4.32, 1.05, 1.6),
            (4.32, 1.05, 1.6),
        ] {
            let _ = write!(
                pads,
                "    (pad \"SH\" thru_hole oval (at {x:.2} {y:.2}) (size 1.0 {h:.1}) (drill oval 0.6 {:.1})\n      \
                 (layers \"*.Cu\" \"*.Mask\") (net 90 \"SHIELD\"))\n",
                h - 0.4
            );
        }
        for x in [-2.89, 2.89] {
            let _ = write!(
                pads,
                "    (pad \"\" np_thru_hole circle (at {x:.2} -2.6) (size 0.65 0.65) (drill 0.65)\n      \
                 (layers \"*.Cu\" \"*.Mask\"))\n"
            );
        }
        let pcb = format!(
            "(kicad_pcb\n  (version 20260206)\n  (generator \"synth-eda\")\n  (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal) (44 \"Edge.Cuts\" user))\n  (net 0 \"\")\n  (footprint \"Connector_USB:USB_C_Receptacle_HRO_TYPE-C-31-M-12\"\n    (layer \"F.Cu\")\n    (at 20 15)\n    (property \"Reference\" \"J1\" (at 0 -1) (layer \"F.SilkS\"))\n{pads}  )\n  (gr_line (start 0 0) (end 40 0) (layer \"Edge.Cuts\") (width 0.1))\n  (gr_line (start 0 0) (end 0 30) (layer \"Edge.Cuts\") (width 0.1))\n  (gr_line (start 40 0) (end 40 30) (layer \"Edge.Cuts\") (width 0.1))\n  (gr_line (start 0 30) (end 40 30) (layer \"Edge.Cuts\") (width 0.1))\n)"
        );
        let board = board(&pcb);

        assert!(
            grid_arrays(&board).is_empty(),
            "a row of signal pads with shield tabs behind it is not a lattice"
        );
        assert_eq!(
            fine_pitch_perimeter(&board),
            vec!["J1".to_string()],
            "the row is still escaped with surface stubs, which need no via"
        );
    }

    /// A connector with mounting pads beside its signal row: the tightest
    /// pair in the footprint is a signal pad against a mounting pad, and the
    /// escape has to pass between two signal pins. Reporting the first as the
    /// gap and the second as the pitch described a geometry that cannot exist.
    /// A connector placed at 90°: KiCad writes each pad's size in the pad's
    /// own frame and its angle in `at`, so a 0.3 x 1.45 mm pad turned 90°
    /// is 1.45 mm along the board's x and 0.3 mm along its y. Read without
    /// the angle, the 1.45 mm side lay across a row 0.5 mm apart and the
    /// USB-C receptacle of env_logger was reported as "0.500 mm apart and
    /// the pads leave 0.000 mm between them" when they leave 0.2 mm.
    #[test]
    fn a_rotated_connector_reports_the_gap_its_pads_leave() {
        for angle in [90, 270] {
            let mut pads = String::new();
            for index in 0..12 {
                // Along the footprint's own x, as KiCad's USB-C receptacles
                // are drawn; the footprint's turn puts the row on the board's y.
                let x = f64::from(index) * 0.5;
                let number = index + 1;
                let _ = write!(
                    pads,
                    "    (pad \"{number}\" smd roundrect (at {x:.4} 0 {angle}) (size 0.300 1.450)\n      \
                     (layers \"F.Cu\" \"F.Paste\" \"F.Mask\") (net {number} \"N{number}\"))\n"
                );
            }
            let pcb = format!(
                "(kicad_pcb\n  (version 20260206)\n  (generator \"synth-eda\")\n  (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal) (44 \"Edge.Cuts\" user))\n  (net 0 \"\")\n  (footprint \"Connector:Test\"\n    (layer \"F.Cu\")\n    (at 10 10 {angle})\n    (property \"Reference\" \"J1\" (at 0 -1) (layer \"F.SilkS\"))\n{pads}  )\n  (gr_line (start 0 0) (end 40 0) (layer \"Edge.Cuts\") (width 0.1))\n  (gr_line (start 0 0) (end 0 30) (layer \"Edge.Cuts\") (width 0.1))\n  (gr_line (start 40 0) (end 40 30) (layer \"Edge.Cuts\") (width 0.1))\n  (gr_line (start 0 30) (end 40 30) (layer \"Edge.Cuts\") (width 0.1))\n)"
            );
            let findings = analyse(&board(&pcb), &FabricationPolicy::default());

            assert_eq!(findings.len(), 1, "{angle}°: {findings:?}");
            let escape = &findings[0];
            assert!((escape.pitch_mm - 0.5).abs() < 1e-6, "{angle}°: {escape:?}");
            assert!(
                (escape.gap_mm - 0.2).abs() < 1e-6,
                "{angle}°: the gap is across the pads' 0.3 mm side: {escape:?}"
            );
            assert!(
                escape.detail.contains("the pads leave 0.200 mm"),
                "{angle}°: {}",
                escape.detail
            );
        }
    }

    #[test]
    fn the_reported_gap_belongs_to_the_pair_that_sets_the_pitch() {
        // Two 0.3 mm signal pads on a 0.5 mm pitch leave 0.2 mm. A mounting
        // pad sits a row away, 0.02 mm from the first signal pad's edge.
        let mut pads = String::new();
        for index in 0..8 {
            let x = f64::from(index) * 0.5;
            let number = index + 1;
            let _ = write!(
                pads,
                "    (pad \"{number}\" smd roundrect (at {x:.4} 0) (size 0.300 1.900)\n      \
                 (layers \"F.Cu\" \"F.Paste\" \"F.Mask\") (net {number} \"N{number}\"))\n"
            );
        }
        let _ = write!(
            pads,
            "    (pad \"MP\" smd roundrect (at 0 -1.920) (size 1.000 1.900)\n      \
             (layers \"F.Cu\" \"F.Paste\" \"F.Mask\") (net 99 \"SHIELD\"))\n"
        );
        let pcb = format!(
            "(kicad_pcb\n  (version 20260206)\n  (generator \"synth-eda\")\n  (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal) (44 \"Edge.Cuts\" user))\n  (net 0 \"\")\n  (footprint \"Connector:Test\"\n    (layer \"F.Cu\")\n    (at 0 0)\n    (property \"Reference\" \"J9\" (at 0 -1) (layer \"F.SilkS\"))\n{pads}  )\n  (gr_line (start 0 0) (end 40 0) (layer \"Edge.Cuts\") (width 0.1))\n  (gr_line (start 0 0) (end 0 30) (layer \"Edge.Cuts\") (width 0.1))\n  (gr_line (start 40 0) (end 40 30) (layer \"Edge.Cuts\") (width 0.1))\n  (gr_line (start 0 30) (end 40 30) (layer \"Edge.Cuts\") (width 0.1))\n)"
        );
        let board = board(&pcb);
        let findings = analyse(&board, &FabricationPolicy::default());

        assert_eq!(findings.len(), 1, "{findings:?}");
        let escape = &findings[0];
        assert!(
            (escape.pitch_mm - 0.5).abs() < 1e-6,
            "pitch is between signal pins: {escape:?}"
        );
        assert!(
            (escape.gap_mm - 0.2).abs() < 1e-6,
            "the gap must belong to that same pair, not to the mounting pad: {escape:?}"
        );
    }

    /// A `side`-pad-per-side quad package at `pitch` mm with a centred exposed
    /// pad `ep` mm across (none when zero), numbered like KiCad's QFN
    /// footprints: the sides 1.., the exposed pad last.
    fn quad(side: usize, pitch: f64, ep: f64, lib: &str) -> String {
        let mut pads = String::new();
        let span = (side as f64 - 1.0) * pitch;
        let reach = span / 2.0 + 0.6;
        let mut n = 0;
        for (dx, dy, w, h) in [
            (0.0, 1.0, 0.2, 0.8),
            (1.0, 0.0, 0.8, 0.2),
            (0.0, -1.0, 0.2, 0.8),
            (-1.0, 0.0, 0.8, 0.2),
        ] {
            for i in 0..side {
                n += 1;
                let along = i as f64 * pitch - span / 2.0;
                let (x, y) = if dx == 0.0 {
                    (along, dy * reach)
                } else {
                    (dx * reach, along)
                };
                let _ = write!(
                    pads,
                    "    (pad \"{n}\" smd roundrect (at {x:.4} {y:.4}) (size {w:.3} {h:.3})\n      \
                     (layers \"F.Cu\" \"F.Paste\" \"F.Mask\") (net {n} \"N{n}\"))\n"
                );
            }
        }
        if ep > 0.0 {
            n += 1;
            let _ = write!(
                pads,
                "    (pad \"{n}\" smd rect (at 0 0) (size {ep:.3} {ep:.3})\n      \
                 (layers \"F.Cu\" \"F.Mask\") (net 0 \"\"))\n    \
                 (pad \"\" smd roundrect (at 0 0) (size 0.9 0.9) (layers \"F.Paste\"))\n"
            );
        }
        format!(
            "(kicad_pcb\n  (version 20260206)\n  (generator \"synth-eda\")\n  (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal) (44 \"Edge.Cuts\" user))\n  (net 0 \"\")\n  (footprint \"{lib}\"\n    (layer \"F.Cu\")\n    (at 10 20)\n    (property \"Reference\" \"U1\" (at 0 -1) (layer \"F.SilkS\"))\n{pads}  )\n  (gr_line (start 0 0) (end 40 0) (layer \"Edge.Cuts\") (width 0.1))\n  (gr_line (start 0 0) (end 0 30) (layer \"Edge.Cuts\") (width 0.1))\n  (gr_line (start 40 0) (end 40 30) (layer \"Edge.Cuts\") (width 0.1))\n  (gr_line (start 0 30) (end 40 30) (layer \"Edge.Cuts\") (width 0.1))\n)"
        )
    }

    /// A QFN is a ring of side rows, not a lattice, even though each side row
    /// gives it many distinct rows and columns. Calling the RP2350's QFN-60 a
    /// grid sent it to the ball-grid escape, which failed on every signal pin.
    /// It is escaped as a fine-pitch perimeter package instead.
    #[test]
    fn a_quad_flat_no_lead_package_is_not_a_grid() {
        for (ep, what) in [(3.4, "with an exposed pad"), (0.0, "without one")] {
            let qfn = board(&quad(
                15,
                0.4,
                ep,
                "Package_DFN_QFN:QFN-60-1EP_7x7mm_P0.4mm",
            ));
            assert!(
                grid_arrays(&qfn).is_empty(),
                "a QFN {what} is not a lattice"
            );
            assert_eq!(
                fine_pitch_perimeter(&qfn),
                vec!["U1".to_string()],
                "a QFN {what} is a fine-pitch perimeter package"
            );
        }
    }

    /// The perimeter test must not swallow a real grid whose outer ring looks
    /// like a QFN's: interior balls with their own pad numbers keep it a grid,
    /// down to the smallest lattice, whose one interior ball is no bigger than
    /// the rest.
    #[test]
    fn a_ball_grid_with_a_full_ring_stays_a_grid() {
        for (rows, cols) in [(11, 11), (3, 3)] {
            let bga = board(&grid(rows, cols, 0.8, 0.4, "Package_BGA:BGA"));
            assert_eq!(grid_arrays(&bga), vec!["U1".to_string()], "{rows}x{cols}");
        }
    }

    #[test]
    fn a_coarse_grid_is_not_a_fanout_candidate() {
        // 2.54 mm through-hole header: a lattice, but nothing a dedicated
        // escape engine is needed for.
        let board = board(&grid(3, 4, 2.54, 1.0, "Connector_PinHeader:PinHeader_3x4"));

        assert!(grid_arrays(&board).is_empty());
    }

    #[test]
    fn a_zero_point_five_millimetre_package_cannot_take_a_fab_floor_via() {
        // 0.5 mm pitch with 0.23 mm pads: a minimum track fits between the
        // pads (0.27 mm gap), but a fab-floor via on adjacent pins does not.
        // This is the case that presents, at run time, as mysterious
        // sub-floor vias rather than as a clear diagnosis.
        let board = board(&row(12, 0.5, 0.23, 1.5, "Package_QFP:LQFP-48_7x7mm_P0.5mm"));
        let findings = analyse(&board, &FabricationPolicy::default());
        assert_eq!(findings.len(), 1, "{findings:?}");
        let escape = &findings[0];
        assert_eq!(escape.limit, EscapeLimit::Via, "{escape:?}");
        assert!((escape.pitch_mm - 0.5).abs() < 1e-6, "{escape:?}");
        assert!(
            escape.max_drill_mm < 0.3,
            "the drill that fits must be below the floor: {escape:?}"
        );
        assert!(escape.detail.contains("0.500"), "{escape:?}");
        assert!(!escape.remediation.is_empty());
        assert!(escape.summary_line().contains("U1"));
        // The fixture is a 2-layer board, so the fix must name the layer count.
        assert_eq!(escape.layers, 2, "{escape:?}");
        assert_eq!(escape.suggested_layers, Some(4), "{escape:?}");
        assert!(escape.remediation.contains("4 layers"), "{escape:?}");
    }

    #[test]
    fn a_four_layer_board_is_not_told_to_add_layers() {
        let text = row(12, 0.5, 0.23, 1.5, "Package_QFP:LQFP-48_7x7mm_P0.5mm").replace(
            r#"(layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))"#,
            r#"(layers (0 "F.Cu" signal) (4 "In1.Cu" power) (6 "In2.Cu" power) (31 "B.Cu" signal) (44 "Edge.Cuts" user))"#,
        );
        let findings = analyse(&board(&text), &FabricationPolicy::default());
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].layers, 4, "{findings:?}");
        assert_eq!(findings[0].suggested_layers, None, "{findings:?}");
        assert!(
            !findings[0].remediation.contains("4 layers"),
            "{findings:?}"
        );
    }

    #[test]
    fn the_advice_names_the_declared_layer_count_not_the_file_s() {
        // #98: a four-layer board whose exported baseline carries only the
        // two outer layers (as one written by something other than the
        // compile that produced the request can) must not be advised about a
        // two-layer stack it does not have. The declared count is the source
        // of truth, so the finding reports four layers and the remediation
        // stays silent about adding any.
        let text = row(12, 0.5, 0.23, 1.5, "Package_QFP:LQFP-48_7x7mm_P0.5mm");
        let findings =
            analyse_with_declared_layers(&board(&text), &FabricationPolicy::default(), Some(4));
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].layers, 4, "{findings:?}");
        assert_eq!(findings[0].suggested_layers, None, "{findings:?}");
        assert!(
            !findings[0].remediation.contains("copper layers"),
            "a four-layer board is not told it has two: {findings:?}"
        );
    }

    /// A package under an area with limits of its own is escaped at those:
    /// the grid the board-wide floor cannot leave is no finding where the
    /// owner's area allows the finer copper, and still one beside the area.
    #[test]
    fn a_package_under_an_area_is_judged_by_the_areas_limits() {
        let board = board(&row(12, 0.5, 0.23, 1.5, "Package_QFP:LQFP-48_7x7mm_P0.5mm"));
        let area = |x1: i64, x2: i64| {
            let mm = |v: i64| synth_ir::Length(v * 1_000_000);
            synth_ir::LimitArea {
                name: "underU1".to_string(),
                polygon: vec![
                    (mm(x1), mm(15)),
                    (mm(x2), mm(15)),
                    (mm(x2), mm(25)),
                    (mm(x1), mm(25)),
                ],
                layers: Vec::new(),
                limits: synth_ir::DesignLimits {
                    min_trace_width: Some(synth_ir::Length(90_000)),
                    min_clearance: Some(synth_ir::Length(50_000)),
                    min_drill: Some(synth_ir::Length(140_000)),
                    min_via_diameter: Some(synth_ir::Length(300_000)),
                    ..Default::default()
                },
                source_span: synth_diagnostics::Span::new(0, 0),
            }
        };
        let with = |areas| FabricationPolicy {
            areas,
            ..FabricationPolicy::default()
        };
        assert!(!analyse(&board, &with(Vec::new())).is_empty());
        // The pads run from x = 10 to 15.5 mm.
        assert!(analyse(&board, &with(vec![area(5, 20)])).is_empty());
        assert!(!analyse(&board, &with(vec![area(20, 30)])).is_empty());
    }

    #[test]
    fn the_advice_reports_a_declared_count_even_when_the_file_disagrees() {
        // The inverse direction: a declared count of two is what the advice
        // reads even on a file that lists four, so the sentence always
        // describes the board the source declared.
        let text = row(12, 0.5, 0.23, 1.5, "Package_QFP:LQFP-48_7x7mm_P0.5mm").replace(
            r#"(layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))"#,
            r#"(layers (0 "F.Cu" signal) (4 "In1.Cu" power) (6 "In2.Cu" power) (31 "B.Cu" signal) (44 "Edge.Cuts" user))"#,
        );
        let findings =
            analyse_with_declared_layers(&board(&text), &FabricationPolicy::default(), Some(2));
        assert_eq!(findings[0].layers, 2, "{findings:?}");
        assert!(
            findings[0]
                .remediation
                .contains("this board has 2 copper layers"),
            "{findings:?}"
        );
    }

    #[test]
    fn mirrored_connector_pins_are_not_a_zero_millimetre_pitch() {
        // Connectors model the same pin twice (primary and mirrored). A raw
        // closest-pair reads 0 mm and every such part looks unescapable; the
        // duplicate is one pad site, so the real 0.5 mm pitch is what counts.
        let text = row(10, 0.5, 0.2, 1.5, "Connector:USB_C_Receptacle").replace(
            "  )\n  (gr_line",
            "    (pad \"99\" smd roundrect (at 0.0000 0) (size 0.200 1.500)\n      \
             (layers \"F.Cu\" \"F.Paste\" \"F.Mask\") (net 99 \"N99\"))\n  )\n  (gr_line",
        );
        let findings = analyse(&board(&text), &FabricationPolicy::default());
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(
            (findings[0].pitch_mm - 0.5).abs() < 1e-6,
            "the duplicate must not collapse the pitch: {findings:?}"
        );
    }

    #[test]
    fn a_coarse_pitch_package_escapes_cleanly() {
        // 0.8 mm pitch is the common coarse QFP/TQFP: the same default floor
        // leaves room, so nothing is reported.
        let board = board(&row(
            12,
            0.8,
            0.4,
            1.5,
            "Package_QFP:TQFP-44_10x10mm_P0.8mm",
        ));
        assert!(analyse(&board, &FabricationPolicy::default()).is_empty());
    }

    #[test]
    fn two_pin_passives_are_never_dense() {
        let board = board(&row(2, 0.4, 0.3, 0.3, "Resistor_SMD:R_0402_1005Metric"));
        assert!(analyse(&board, &FabricationPolicy::default()).is_empty());
    }

    #[test]
    fn a_relaxed_floor_can_make_a_package_escapable() {
        // The finding is a property of the *pair* (package, process): the same
        // 0.5 mm package escapes when the process allows a finer drill and
        // clearance. Without that, the check would be a gate instead of a
        // pre-routing warning.
        let board = board(&row(12, 0.5, 0.23, 1.5, "Package_QFP:LQFP-48_7x7mm_P0.5mm"));
        assert!(!analyse(&board, &FabricationPolicy::default()).is_empty());
        let relaxed = FabricationPolicy {
            min_track_width_nm: 90_000,
            min_clearance_nm: 50_000,
            min_drill_diameter_nm: 140_000,
            min_annular_ring_nm: 130_000,
            allow_via_in_pad: true,
            process_fills_via_in_pad: true,
            process_offers_double_sided_assembly: false,
            process_offers_castellated_holes: false,
            via_in_pad_land_extra_nm: 150_000,
            via_in_pad_min_drill_nm: 0,
            min_copper_to_edge_nm: 150_000,
            areas: Vec::new(),
        };
        assert!(
            analyse(&board, &relaxed).is_empty(),
            "0.5 mm pitch, relaxed floor"
        );
    }

    #[test]
    fn a_package_too_tight_even_for_a_track_is_reported_as_track_limited() {
        // Pads 0.45 mm wide at 0.5 mm pitch leave 0.05 mm — under the 0.127 mm
        // track plus clearance, so the pins cannot escape on their own layer.
        let board = board(&row(12, 0.5, 0.45, 1.5, "Package_QFN:QFN-48_P0.5mm"));
        let findings = analyse(&board, &FabricationPolicy::default());
        assert_eq!(findings[0].limit, EscapeLimit::Track, "{findings:?}");
    }
}
