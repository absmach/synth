// SPDX-License-Identifier: Apache-2.0

//! V1 DRC rule implementations. Slice 1A shipped the trace /
//! clearance / copper-to-edge trio; slice 1B (this slice) adds
//! the via-aware trio: drill diameter, annular ring,
//! drill-to-copper. Mask sliver and silk overlap follow in
//! slice 1C; courtyard overlap in slice 1D.
//!
//! Every rule returns `Vec<Violation>` so the engine can run
//! them in parallel later (slice 2.x — for V1 they're cheap
//! enough that single-threaded execution stays under the
//! 1-second budget for a sensor_logger-class design).

use synth_diagnostics::{NativeCheckEvidence, UnknownReason};
use synth_geometry::{Point, Rect, Rotation, mm_to_nm, nm_to_mm};
use synth_pcb::{Routing, Segment, Via};
use synth_place::Placement;

use crate::Violation;
use crate::kicad_cli;
use synth_geometry::profile::ManufacturerProfile;

pub const DRC_STAGE: &str = "kicad_drc";

#[derive(Debug, Clone)]
pub struct NativeDrcOutcome {
    pub violations: Vec<Violation>,
    pub counts: DrcCounts,
    pub evidence: NativeCheckEvidence,
}

/// Counts from a KiCad DRC report; only `errors` become `violations`. The `kicad_drc`
/// evidence counts errors plus unconnected pads (`blocking_count`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DrcCounts {
    pub errors: usize,
    pub unconnected: usize,
    pub warnings: usize,
}

impl DrcCounts {
    pub fn is_clean(&self) -> bool {
        self.errors == 0 && self.unconnected == 0 && self.warnings == 0
    }

    pub fn blocking_count(&self) -> usize {
        self.errors + self.unconnected
    }
}

impl std::fmt::Display for DrcCounts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "errors {}, unconnected pads {}, warnings {}",
            self.errors, self.unconnected, self.warnings
        )
    }
}

#[derive(Debug)]
struct DrcReport {
    violations: Vec<Violation>,
    counts: DrcCounts,
}

fn courtyard_rect(
    component: &synth_ir::Component,
    placement: &synth_place::ComponentPlacement,
) -> Option<Rect> {
    let part = component.part.as_ref()?;
    // The exporter puts the footprint origin at center - rot(offset), so the
    // physical courtyard is centred on `center`.
    let (_, (width, height)) = synth_layout::pcb_courtyard_geometry_for_part(part);
    let (rotated_width, rotated_height) = match placement.rotation {
        Rotation::Zero | Rotation::OneEighty => (width, height),
        Rotation::Ninety | Rotation::TwoSeventy => (height, width),
    };
    Some(Rect::from_center_half_extents(
        placement.center,
        mm_to_nm(rotated_width) / 2,
        mm_to_nm(rotated_height) / 2,
    ))
}

/// Connector accessibility/orientation. Courtyard legality alone cannot tell
/// whether a USB-C receptacle can be mated from outside the board.
#[must_use]
pub fn check_connector_orientation(
    board: &synth_ir::Board,
    placement: &Placement,
) -> Vec<Violation> {
    synth_place::floorplan::connector_orientation_issues(
        board,
        placement.board_outline,
        &placement.components,
    )
    .into_iter()
    .map(|issue| {
        let refdes = issue.refdes.clone();
        Violation {
            code: "E-SYNTH-DRC-011".to_string(),
            message: format!(
            "connector {} faces {:?}, but its mating face must point out of the {:?} board edge",
            refdes, issue.actual, issue.edge
        ),
            witness: Vec::new(),
            nets: Vec::new(),
            components: vec![refdes.clone()],
            pos_mm: None,
            suggested_override: Some(crate::SuggestedOverride {
                refdes,
                delta_x_mm: 0.0,
                delta_y_mm: 0.0,
                rotation_deg: u32::try_from(issue.expected.degrees()).unwrap_or(0),
            }),
        }
    })
    .collect()
}

/// Connector mating-plane depth. A receptacle that faces the right way can
/// still sit so far inside the board edge that no plug reaches it, or so far
/// past it that the part hangs off the board. Code: `E-SYNTH-DRC-024`.
#[must_use]
pub fn check_connector_depth(board: &synth_ir::Board, placement: &Placement) -> Vec<Violation> {
    use synth_place::floorplan::BoardEdge;
    synth_place::floorplan::connector_depth_issues(
        board,
        placement.board_outline,
        &placement.components,
    )
    .into_iter()
    .map(|issue| {
        // Moving the connector by this much puts its mating plane in range:
        // flush with the courtyard, or inside the declared overhang range.
        let move_out_mm = nm_to_mm(issue.move_out_nm);
        let (delta_x_mm, delta_y_mm) = match issue.edge {
            BoardEdge::Top => (0.0, -move_out_mm),
            BoardEdge::Bottom => (0.0, move_out_mm),
            BoardEdge::Left => (-move_out_mm, 0.0),
            BoardEdge::Right => (move_out_mm, 0.0),
        };
        let rotation_deg = placement
            .components
            .iter()
            .find(|c| board.component(c.id).is_some_and(|k| k.refdes == issue.refdes))
            .map_or(0, |c| u32::try_from(c.rotation.degrees()).unwrap_or(0));
        let offset_mm = nm_to_mm(issue.offset_nm);
        let where_ = if offset_mm >= 0.0 {
            format!("{offset_mm:.2} mm inside")
        } else {
            format!("{:.2} mm beyond", -offset_mm)
        };
        let message = match issue.overhang_range_nm {
            Some((lo, hi)) => format!(
                "connector {} mating plane is {} the {:?} board edge; its footprint requires an overhang of {:.2} to {:.2} mm past the edge, so move it {:.2} mm {}",
                issue.refdes,
                where_,
                issue.edge,
                nm_to_mm(lo),
                nm_to_mm(hi),
                move_out_mm.abs(),
                if move_out_mm >= 0.0 { "outward" } else { "inward" },
            ),
            None => format!(
                "connector {} mating plane is {} the {:?} board edge; it must be within {:.2} mm of flush (courtyard flush is {:.2} mm inside)",
                issue.refdes,
                where_,
                issue.edge,
                nm_to_mm(issue.tolerance_nm),
                nm_to_mm(issue.flush_nm),
            ),
        };
        Violation {
            code: "E-SYNTH-DRC-024".to_string(),
            message,
            witness: Vec::new(),
            nets: Vec::new(),
            components: vec![issue.refdes.clone()],
            pos_mm: None,
            suggested_override: Some(crate::SuggestedOverride {
                refdes: issue.refdes,
                delta_x_mm,
                delta_y_mm,
                rotation_deg,
            }),
        }
    })
    .collect()
}

/// A part reached from outside the product that is not on a board edge.
/// The orientation and depth rules only judge a connector already on an
/// edge; a USB receptacle in the middle of the board passed both. Code:
/// `E-SYNTH-DRC-031`.
#[must_use]
pub fn check_edge_mount(board: &synth_ir::Board, placement: &Placement) -> Vec<Violation> {
    synth_place::floorplan::edge_mount_issues(board, placement.board_outline, &placement.components)
        .into_iter()
        .map(|issue| Violation {
            code: "E-SYNTH-DRC-031".to_string(),
            message: format!(
                "{} is reached from outside the product (a cable, plug or card goes into it), \
                 but it sits {:.2} mm inside the board; put it on a board edge with its opening \
                 facing out (it now opens toward the {:?} edge)",
                issue.refdes,
                nm_to_mm(issue.inset_nm),
                issue.facing,
            ),
            witness: Vec::new(),
            nets: Vec::new(),
            components: vec![issue.refdes],
            pos_mm: None,
            suggested_override: None,
        })
        .collect()
}

/// A module whose antenna end does not reach the board edge it faces, so
/// the board's copper sits in the antenna's near field. Code:
/// `E-SYNTH-DRC-032`.
#[must_use]
pub fn check_antenna_edge(board: &synth_ir::Board, placement: &Placement) -> Vec<Violation> {
    synth_place::floorplan::antenna_edge_issues(
        board,
        placement.board_outline,
        &placement.components,
    )
    .into_iter()
    .map(|issue| Violation {
        code: "E-SYNTH-DRC-032".to_string(),
        message: format!(
            "{}'s antenna end sits {:.2} mm inside the {:?} board edge it faces; the antenna \
                 must reach the edge (within {:.2} mm) or hang past it, or the board's copper \
                 detunes it",
            issue.refdes,
            nm_to_mm(issue.recess_nm),
            issue.facing,
            synth_place::floorplan::ANTENNA_RECESS_TOLERANCE_MM,
        ),
        witness: Vec::new(),
        nets: Vec::new(),
        components: vec![issue.refdes],
        pos_mm: None,
        suggested_override: None,
    })
    .collect()
}

/// Minimum trace width — every emitted segment's `width_nm`
/// must be ≥ profile's `min_trace_width_nm`. Code:
/// `E-SYNTH-DRC-001`. A track with any part in an `area` that states its own
/// `min_trace_width` is held to that one.
#[must_use]
pub fn check_min_trace_width(
    board: &synth_ir::Board,
    routing: &Routing,
    profile: &ManufacturerProfile,
) -> Vec<Violation> {
    routing
        .segments
        .iter()
        .filter_map(|s| {
            let floor = segment_area_limits(board, s)
                .min_trace_width
                .map_or(profile.min_trace_width_nm, |own| own.0);
            (s.width_nm < floor).then_some((s, floor))
        })
        .map(|(s, floor)| Violation {
            code: "E-SYNTH-DRC-001".to_string(),
            message: format!(
                "net {} trace width {:.3} mm is below the {:.3} mm minimum",
                s.net.0,
                nm_to_mm(s.width_nm),
                nm_to_mm(floor),
            ),
            witness: vec![s.start, s.end],
            nets: vec![s.net],
            components: Vec::new(),
            pos_mm: Some((nm_to_mm(s.start.x_nm), nm_to_mm(s.start.y_nm))),
            suggested_override: None,
        })
        .collect()
}

/// The limits the board's areas state for this track.
fn segment_area_limits(board: &synth_ir::Board, s: &Segment) -> synth_ir::DesignLimits {
    if board.areas.is_empty() {
        return synth_ir::DesignLimits::default();
    }
    board.area_limits_for(
        (s.start.x_nm, s.start.y_nm),
        (s.end.x_nm, s.end.y_nm),
        s.width_nm / 2,
        Some(s.layer.name()),
    )
}

/// The limits the board's areas state for this via.
fn via_area_limits(board: Option<&synth_ir::Board>, v: &Via) -> synth_ir::DesignLimits {
    let Some(board) = board.filter(|board| !board.areas.is_empty()) else {
        return synth_ir::DesignLimits::default();
    };
    let at = (v.at.x_nm, v.at.y_nm);
    board.area_limits_for(at, at, v.pad_diameter_nm / 2, None)
}

/// The clearance each piece of copper brings to a pair it is part of: the
/// position of the last area stating a clearance that it has any part in,
/// and that clearance. A pair keeps the clearance of the later area of its
/// two, as KiCad takes the last rule either item matches, and the board's
/// where neither is in such an area.
type AreaClearance = Option<(usize, i64)>;

fn area_clearance(
    board: &synth_ir::Board,
    start: Point,
    end: Point,
    reach_nm: i64,
    layer: Option<&str>,
) -> AreaClearance {
    board
        .areas
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, area)| {
            let clearance = area.limits.min_clearance?;
            (area.covers_layer(layer)
                && area.meets((start.x_nm, start.y_nm), (end.x_nm, end.y_nm), reach_nm))
            .then_some((index, clearance.0))
        })
}

fn pair_clearance(board_nm: i64, a: AreaClearance, b: AreaClearance) -> i64 {
    match (a, b) {
        (Some(a), Some(b)) => {
            if a.0 >= b.0 {
                a.1
            } else {
                b.1
            }
        }
        (Some(one), None) | (None, Some(one)) => one.1,
        (None, None) => board_nm,
    }
}

/// Minimum copper-to-copper clearance — no two pieces of copper on a shared
/// layer belonging to *different* nets may lie closer than the profile's
/// clearance. A trace is its swept rectangle; a via is its annular pad, which
/// is copper on every layer the barrel passes through. Code:
/// `E-SYNTH-DRC-002`. Where either piece has any part in an `area` that states
/// its own `min_clearance`, the pair keeps that one.
///
/// Slice 1A uses an O(n²) pairwise check via the segment
/// bounding boxes inflated by half the clearance plus half
/// the trace width. Sufficient for designs up to a few
/// thousand segments; slice 2.x adds a grid/sweep accelerator
/// when the corpus needs it.
#[must_use]
pub fn check_min_copper_clearance(
    board: &synth_ir::Board,
    routing: &Routing,
    profile: &ManufacturerProfile,
) -> Vec<Violation> {
    use rayon::prelude::*;
    let board_clearance = profile.min_copper_clearance_nm;
    let segs = &routing.segments;
    let seg_areas: Vec<AreaClearance> = segs
        .iter()
        .map(|s| area_clearance(board, s.start, s.end, s.width_nm / 2, Some(s.layer.name())))
        .collect();
    let via_areas: Vec<AreaClearance> = routing
        .vias
        .iter()
        .map(|v| area_clearance(board, v.at, v.at, v.pad_diameter_nm / 2, None))
        .collect();
    // Pairwise O(n^2) check, parallel over the outer index. Each pair is
    // independent; the final sort restores deterministic order regardless
    // of thread count or scheduling.
    let mut violations: Vec<Violation> = (0..segs.len())
        .into_par_iter()
        .flat_map(|i| {
            let mut local = Vec::new();
            for j in (i + 1)..segs.len() {
                let a = &segs[i];
                let b = &segs[j];
                if a.net == b.net || a.layer != b.layer {
                    continue;
                }
                let clearance = pair_clearance(board_clearance, seg_areas[i], seg_areas[j]);
                let pad_a = i64::midpoint(a.width_nm, clearance) + 1;
                let pad_b = i64::midpoint(b.width_nm, clearance) + 1;
                let inflated_pad = pad_a + pad_b;
                if !bboxes_overlap(a, b, inflated_pad) {
                    continue;
                }
                // Bounding boxes overlap → potential clearance
                // violation. For slice 1A precision we check the
                // actual segment-to-segment distance for the
                // common case (one horizontal + one vertical, or
                // parallel pairs).
                let d = segment_distance_nm(a, b);
                let min_allowed = i64::midpoint(a.width_nm, b.width_nm) + clearance;
                if d < min_allowed {
                    local.push(Violation {
                        code: "E-SYNTH-DRC-002".to_string(),
                        message: format!(
                            "nets {} and {} segments {:.3} mm apart (< {:.3} mm required)",
                            a.net.0,
                            b.net.0,
                            nm_to_mm(d),
                            nm_to_mm(min_allowed),
                        ),
                        witness: vec![a.start, a.end, b.start, b.end],
                        nets: vec![a.net, b.net],
                        components: Vec::new(),
                        pos_mm: Some((nm_to_mm(a.start.x_nm), nm_to_mm(a.start.y_nm))),
                        suggested_override: None,
                    });
                }
            }
            local
        })
        .collect();
    violations.extend(via_clearance_violations(routing, |via, other| {
        let other = match other {
            ViaNeighbour::Segment(index) => seg_areas[index],
            ViaNeighbour::Via(index) => via_areas[index],
        };
        pair_clearance(board_clearance, via_areas[via], other)
    }));
    violations.sort_by(|a, b| a.message.cmp(&b.message).then(a.code.cmp(&b.code)));
    violations
}

/// The via half of [`check_min_copper_clearance`]: a via's annular pad keeps
/// the same clearance from a foreign trace, and from a foreign via, that two
/// traces keep from each other. The distance model matches
/// `check_min_drill_to_copper` with the pad radius in place of the drill
/// radius. A via pad is round, so distances are Euclidean: Manhattan distance
/// overstates a diagonal gap by up to ~41%, enough to pass two foreign vias
/// whose pads physically overlap.
/// What a via is held against, by its place in the routing.
#[derive(Clone, Copy)]
enum ViaNeighbour {
    Segment(usize),
    Via(usize),
}

fn via_clearance_violations(
    routing: &Routing,
    clearance_of: impl Fn(usize, ViaNeighbour) -> i64,
) -> Vec<Violation> {
    let mut violations = Vec::new();
    for (i, v) in routing.vias.iter().enumerate() {
        let pad_r = v.pad_diameter_nm / 2;
        for (at, s) in routing.segments.iter().enumerate() {
            if s.net == v.net {
                continue;
            }
            let clearance = clearance_of(i, ViaNeighbour::Segment(at));
            let edge_dist =
                point_to_segment_euclidean(v.at, s.start, s.end) - pad_r - s.width_nm / 2;
            if edge_dist < clearance {
                violations.push(Violation {
                    code: "E-SYNTH-DRC-002".to_string(),
                    message: format!(
                        "net {} via at ({:.2}, {:.2}) mm is {:.3} mm from a net {} trace \
                         (< {:.3} mm required)",
                        v.net.0,
                        nm_to_mm(v.at.x_nm),
                        nm_to_mm(v.at.y_nm),
                        nm_to_mm(edge_dist),
                        s.net.0,
                        nm_to_mm(clearance),
                    ),
                    witness: vec![v.at, s.start, s.end],
                    nets: vec![v.net, s.net],
                    components: Vec::new(),
                    pos_mm: Some((nm_to_mm(v.at.x_nm), nm_to_mm(v.at.y_nm))),
                    suggested_override: None,
                });
            }
        }
        for (at, w) in routing.vias.iter().enumerate().skip(i + 1) {
            if w.net == v.net {
                continue;
            }
            let clearance = clearance_of(i, ViaNeighbour::Via(at));
            let edge_dist = euclidean(v.at, w.at) - pad_r - w.pad_diameter_nm / 2;
            if edge_dist < clearance {
                violations.push(Violation {
                    code: "E-SYNTH-DRC-002".to_string(),
                    message: format!(
                        "nets {} and {} vias at ({:.2}, {:.2}) and ({:.2}, {:.2}) mm \
                         are {:.3} mm apart (< {:.3} mm required)",
                        v.net.0,
                        w.net.0,
                        nm_to_mm(v.at.x_nm),
                        nm_to_mm(v.at.y_nm),
                        nm_to_mm(w.at.x_nm),
                        nm_to_mm(w.at.y_nm),
                        nm_to_mm(edge_dist),
                        nm_to_mm(clearance),
                    ),
                    witness: vec![v.at, w.at],
                    nets: vec![v.net, w.net],
                    components: Vec::new(),
                    pos_mm: Some((nm_to_mm(v.at.x_nm), nm_to_mm(v.at.y_nm))),
                    suggested_override: None,
                });
            }
        }
    }
    violations
}

/// Copper-to-edge clearance — every trace and via pad must stay at least
/// `min_copper_to_edge_nm` away from the board outline.
/// Code: `E-SYNTH-DRC-003`.
#[must_use]
pub fn check_copper_to_edge(
    routing: &Routing,
    placement: &Placement,
    profile: &ManufacturerProfile,
) -> Vec<Violation> {
    let edge = profile.min_copper_to_edge_nm;
    let outline = placement.board_outline;
    let mut violations = Vec::new();
    for s in &routing.segments {
        let half_w = s.width_nm / 2;
        for &pt in &[s.start, s.end] {
            let min_dist = edge_distance_nm(pt, half_w, outline);
            if min_dist < edge {
                violations.push(Violation {
                    code: "E-SYNTH-DRC-003".to_string(),
                    message: format!(
                        "net {} trace at ({:.2}, {:.2}) mm is {:.3} mm from \
                         board edge (< {:.3} mm required)",
                        s.net.0,
                        nm_to_mm(pt.x_nm),
                        nm_to_mm(pt.y_nm),
                        nm_to_mm(min_dist),
                        nm_to_mm(edge),
                    ),
                    witness: vec![pt],
                    nets: vec![s.net],
                    components: Vec::new(),
                    pos_mm: Some((nm_to_mm(pt.x_nm), nm_to_mm(pt.y_nm))),
                    suggested_override: None,
                });
            }
        }
    }
    // A through via's pad is copper on every layer, so its full pad radius
    // (drill plus annular ring) is measured against the outline.
    for v in &routing.vias {
        let min_dist = edge_distance_nm(v.at, v.pad_diameter_nm / 2, outline);
        if min_dist < edge {
            violations.push(Violation {
                code: "E-SYNTH-DRC-003".to_string(),
                message: format!(
                    "net {} via at ({:.2}, {:.2}) mm is {:.3} mm from \
                     board edge (< {:.3} mm required)",
                    v.net.0,
                    nm_to_mm(v.at.x_nm),
                    nm_to_mm(v.at.y_nm),
                    nm_to_mm(min_dist),
                    nm_to_mm(edge),
                ),
                witness: vec![v.at],
                nets: vec![v.net],
                components: Vec::new(),
                pos_mm: Some((nm_to_mm(v.at.x_nm), nm_to_mm(v.at.y_nm))),
                suggested_override: None,
            });
        }
    }
    violations
}

/// Distance from a point's copper edge (extended `half_extent` nm) to the
/// nearest side of the rectangular board outline.
fn edge_distance_nm(pt: Point, half_extent: i64, outline: Rect) -> i64 {
    let dx_min = pt.x_nm - outline.min.x_nm - half_extent;
    let dx_max = outline.max.x_nm - pt.x_nm - half_extent;
    let dy_min = pt.y_nm - outline.min.y_nm - half_extent;
    let dy_max = outline.max.y_nm - pt.y_nm - half_extent;
    dx_min.min(dx_max).min(dy_min).min(dy_max)
}

/// Minimum drill diameter — every via's `drill_nm` must be ≥
/// the profile's `min_drill_diameter_nm`. Code:
/// `E-SYNTH-DRC-004`. Catches vias the router placed without
/// regard to the manufacturer tier (e.g., a 0.2 mm drill on
/// JLC standard, which incurs a surcharge).
///
/// A filled and capped via in a pad of a component that declares
/// `escape { method underpad }`, on a board that `requires via_in_pad`, is held
/// to the process's via-in-pad hole instead
/// ([`ManufacturerProfile::via_in_pad_drill_nm`]), which a tier may state finer
/// than its ordinary one. The via's hole must lie inside the declared pad;
/// a via merely under the footprint courtyard remains subject to the ordinary
/// drill floor.
#[must_use]
pub fn check_min_drill_diameter(
    board: &synth_ir::Board,
    placement: &Placement,
    routing: &Routing,
    profile: &ManufacturerProfile,
) -> Vec<Violation> {
    let underpad = declared_via_in_pad_pads(board, placement);
    let ring = profile.via_in_pad_land_extra_nm / 2;
    check_min_drill_diameter_on(Some(board), routing, profile, |at, diameter| {
        underpad
            .iter()
            .any(|rect| via_fits_pad_area(*rect, at, diameter, ring))
    })
}

/// [`check_min_drill_diameter`] with the via-in-pad test given: `in_declared_pad`
/// says whether the via's hole lies in a declared pad.
#[cfg(test)]
fn check_min_drill_diameter_in(
    routing: &Routing,
    profile: &ManufacturerProfile,
    in_declared_pad: impl Fn(Point, i64) -> bool,
) -> Vec<Violation> {
    check_min_drill_diameter_on(None, routing, profile, in_declared_pad)
}

/// The same on a board whose areas may state a smallest hole of their own:
/// a via with any part in such an area is held to the area's.
fn check_min_drill_diameter_on(
    board: Option<&synth_ir::Board>,
    routing: &Routing,
    profile: &ManufacturerProfile,
    in_declared_pad: impl Fn(Point, i64) -> bool,
) -> Vec<Violation> {
    routing
        .vias
        .iter()
        .filter_map(|v| {
            if let Some(own) = via_area_limits(board, v).min_drill {
                return (v.drill_nm < own.0).then(|| drill_violation(v, own.0));
            }
            if v.drill_nm >= profile.min_drill_diameter_nm {
                return None;
            }
            // A hole finer than an ordinary via's is one the process drills
            // only for a filled and capped via: where one is declared, and
            // with the land the guide gives it. The same hole anywhere else,
            // or under a land too narrow or too wide to be one, keeps the
            // ordinary floor.
            let mut floor_nm = profile.min_drill_diameter_nm;
            if in_declared_pad(v.at, v.pad_diameter_nm) {
                if profile.builds_via_in_pad(v.drill_nm, v.pad_diameter_nm) {
                    return None;
                }
                // Finer than even a via-in-pad may be: name that floor. A hole
                // the process does drill, under a land that is not a
                // via-in-pad's, is an ordinary via and keeps the ordinary one.
                if v.drill_nm < profile.via_in_pad_drill_nm() {
                    floor_nm = profile.via_in_pad_drill_nm();
                }
            }
            Some(drill_violation(v, floor_nm))
        })
        .collect()
}

fn drill_violation(v: &Via, floor_nm: i64) -> Violation {
    Violation {
        code: "E-SYNTH-DRC-004".to_string(),
        message: format!(
            "net {} via at ({:.2}, {:.2}) mm has drill {:.3} mm \
             (< {:.3} mm minimum)",
            v.net.0,
            nm_to_mm(v.at.x_nm),
            nm_to_mm(v.at.y_nm),
            nm_to_mm(v.drill_nm),
            nm_to_mm(floor_nm),
        ),
        witness: vec![v.at],
        nets: vec![v.net],
        components: Vec::new(),
        pos_mm: Some((nm_to_mm(v.at.x_nm), nm_to_mm(v.at.y_nm))),
        suggested_override: None,
    }
}

/// Minimum annular ring — half the difference between a via's
/// pad and drill diameters must be ≥ profile's
/// `min_annular_ring_nm`. Code: `E-SYNTH-DRC-005`. Catches both
/// undersized pads and oversized drills. Inverted geometry
/// (`pad_diameter_nm < drill_nm`) yields a negative ring and is
/// also flagged.
#[must_use]
pub fn check_min_annular_ring(
    board: &synth_ir::Board,
    placement: &Placement,
    routing: &Routing,
    profile: &ManufacturerProfile,
) -> Vec<Violation> {
    let underpad = declared_via_in_pad_pads(board, placement);
    let ring = profile.via_in_pad_land_extra_nm / 2;
    check_min_annular_ring_on(Some(board), routing, profile, |at, diameter| {
        underpad
            .iter()
            .any(|rect| via_fits_pad_area(*rect, at, diameter, ring))
    })
}

/// The pads a filled and capped via is declared in, or none where the board does
/// not require via-in-pad.
///
/// The filled and capped via is declared by the board's `requires via_in_pad` as
/// well as by the component's escape: an escape alone buys the process nothing,
/// and no one fills or caps a via the board did not ask to.
fn declared_via_in_pad_pads(board: &synth_ir::Board, placement: &Placement) -> Vec<Rect> {
    if board
        .required_processes
        .contains(&synth_ir::ProcessRequirement::ViaInPad)
    {
        underpad_pads(board, placement)
    } else {
        Vec::new()
    }
}

/// The pads of the components that declare `escape { method underpad }`: the only
/// places a filled and capped via in a pad is declared, on a board that requires
/// via-in-pad. A via qualifies only when its hole lies inside one of
/// the component pads, not merely because its centre lies under the courtyard.
fn underpad_pads(board: &synth_ir::Board, placement: &Placement) -> Vec<Rect> {
    let mut out = Vec::new();
    for cp in &placement.components {
        let Some(component) = board.component(cp.id) else {
            continue;
        };
        let declared = component.escape.as_ref().is_some_and(|escape| {
            !escape.off && escape.method == Some(synth_ir::EscapeMethod::Underpad)
        });
        let Some(part) = component.part.as_ref().filter(|_| declared) else {
            continue;
        };
        let Some(pads) = part
            .kicad_footprint
            .as_deref()
            .and_then(synth_layout::kicad_footprint_loader::pads)
            .filter(|pads| !pads.is_empty())
            .or_else(|| synth_layout::kicad_footprint_loader::synth_part_pads(part))
        else {
            continue;
        };
        // The footprint's origin, the point its pad offsets are measured from.
        let origin = synth_place::footprint_origin(Some(part), cp);
        for pad in pads.iter().filter(|pad| !pad.is_npth) {
            let (dx, dy) = synth_place::footprint_board_offset(pad.center_mm, cp);
            // The pad's own angle counts: a library pad may lie turned in
            // its footprint.
            let upright = pad.upright_size_mm();
            let (w, h) = match cp.rotation {
                Rotation::Zero | Rotation::OneEighty => upright,
                Rotation::Ninety | Rotation::TwoSeventy => (upright.1, upright.0),
            };
            out.push(Rect::from_center_half_extents(
                Point::new(origin.x_nm + dx, origin.y_nm + dy),
                mm_to_nm(w) / 2,
                mm_to_nm(h) / 2,
            ));
        }
    }
    out
}

/// Whether the via's hole lies in the pad rectangle: its land fits in the pad
/// grown by the ring of a filled via, `ring_nm`. The hole is what the process
/// fills and caps. On a fine-pitch pad narrower than the smallest land the
/// ring stands past the pad edge, and the clearance rules judge it there like
/// any other copper. The KiCad rule-area export draws the same grown pad.
fn via_fits_pad_area(rect: Rect, at: Point, diameter_nm: i64, ring_nm: i64) -> bool {
    let half = (diameter_nm / 2 - ring_nm).max(0);
    at.x_nm - half >= rect.min.x_nm
        && at.x_nm + half <= rect.max.x_nm
        && at.y_nm - half >= rect.min.y_nm
        && at.y_nm + half <= rect.max.y_nm
}

/// [`check_min_annular_ring`] with the via-in-pad test given: `in_declared_pad`
/// says whether a point lies where a filled and capped via is declared.
#[cfg(test)]
fn check_min_annular_ring_in(
    routing: &Routing,
    profile: &ManufacturerProfile,
    in_declared_pad: impl Fn(Point, i64) -> bool,
) -> Vec<Violation> {
    check_min_annular_ring_on(None, routing, profile, in_declared_pad)
}

/// The same on a board whose areas may state a narrowest ring of their own:
/// a via with any part in such an area is held to the area's. An area that
/// states a smallest via and a smallest hole and no ring states the ring that
/// via leaves round that hole, as the board's own limits do.
fn check_min_annular_ring_on(
    board: Option<&synth_ir::Board>,
    routing: &Routing,
    profile: &ManufacturerProfile,
    in_declared_pad: impl Fn(Point, i64) -> bool,
) -> Vec<Violation> {
    routing
        .vias
        .iter()
        .filter_map(|v| {
            let ring_nm = (v.pad_diameter_nm - v.drill_nm) / 2;
            let own = via_area_limits(board, v);
            let floor_nm = own
                .via_ring_nm(profile.min_annular_ring_nm)
                .unwrap_or(profile.min_annular_ring_nm);
            if ring_nm >= floor_nm {
                return None;
            }
            // A via no wider than the process's via-in-pad land, with its hole
            // inside a declared under-pad component pad, is a
            // filled and capped via, judged by the land the manufacturer's
            // guide gives (drill plus 0.15 mm) and not by the plated-barrel
            // ring. An ordinary small via elsewhere keeps the floor.
            if in_declared_pad(v.at, v.pad_diameter_nm)
                && profile.via_in_pad_land_nm().is_some_and(|land| {
                    v.pad_diameter_nm <= land
                        && v.pad_diameter_nm >= v.drill_nm + profile.via_in_pad_land_extra_nm
                })
            {
                return None;
            }
            Some(Violation {
                code: "E-SYNTH-DRC-005".to_string(),
                message: format!(
                    "net {} via at ({:.2}, {:.2}) mm has annular ring \
                     {:.3} mm (< {:.3} mm minimum)",
                    v.net.0,
                    nm_to_mm(v.at.x_nm),
                    nm_to_mm(v.at.y_nm),
                    nm_to_mm(ring_nm),
                    nm_to_mm(floor_nm),
                ),
                witness: vec![v.at],
                nets: vec![v.net],
                components: Vec::new(),
                pos_mm: Some((nm_to_mm(v.at.x_nm), nm_to_mm(v.at.y_nm))),
                suggested_override: None,
            })
        })
        .collect()
}

/// Drill-to-copper clearance — every via's drilled hole edge
/// must lie ≥ `min_drill_to_copper_nm` from any segment on a
/// *different* net. The drill goes through every layer, so the
/// check ignores `Segment::layer`. Code: `E-SYNTH-DRC-006`.
///
/// Distance model matches slice 1A: Manhattan between the via
/// center and the closest point on the axis-aligned segment
/// center-line, then subtract drill radius + half segment
/// width. Conservative (Manhattan ≥ Euclidean) so we may
/// over-flag at 45° approaches, but the V1 router emits only
/// axis-aligned geometry so this is exact in practice.
#[must_use]
pub fn check_min_drill_to_copper(
    routing: &Routing,
    profile: &ManufacturerProfile,
) -> Vec<Violation> {
    let clearance = profile.min_drill_to_copper_nm;
    let mut violations = Vec::new();
    for v in &routing.vias {
        let drill_r = v.drill_nm / 2;
        for s in &routing.segments {
            if s.net == v.net {
                continue;
            }
            let closest = closest_point_on_segment(s.start, s.end, v.at);
            let center_dist = manhattan(closest, v.at);
            let edge_dist = center_dist - drill_r - s.width_nm / 2;
            if edge_dist < clearance {
                violations.push(via_to_segment_violation(v, s, edge_dist, clearance));
            }
        }
    }
    violations
}

/// Courtyard overlap check — no two placed components' courtyard
/// rectangles may intersect on the PCB. Code: `E-SYNTH-DRC-008`.
///
/// The pair is judged per board side, as KiCad judges it: a part on the
/// bottom and a part on the top may share a courtyard footprint without
/// interfering — the board itself is between them. Where a part's leads come
/// through, its pins are what a part on the other face can meet: the other
/// part's courtyard must clear every drilled pad, not the body, so a clamp may
/// sit under a USB socket between its pins. A part whose footprint cannot be
/// read occupies both faces whole.
#[must_use]
pub fn check_courtyard_overlap(board: &synth_ir::Board, placement: &Placement) -> Vec<Violation> {
    check_courtyards(board, placement, |_, _, _| true)
}

/// [`check_courtyard_overlap`] for the pairs `judged` picks, given both parts
/// and whether they are on one side.
#[allow(clippy::too_many_lines)]
pub(crate) fn check_courtyards(
    board: &synth_ir::Board,
    placement: &Placement,
    judged: impl Fn(&synth_ir::Component, &synth_ir::Component, bool) -> bool,
) -> Vec<Violation> {
    let mut violations = Vec::new();
    // Resolve each footprint once, outside the pairwise geometry checks.
    let drilled: Vec<_> = placement
        .components
        .iter()
        .map(|p| {
            board
                .component(p.id)
                .is_none_or(synth_place::two_sided::drilled_through)
        })
        .collect();
    for i in 0..placement.components.len() {
        for j in (i + 1)..placement.components.len() {
            let cp_i = &placement.components[i];
            let cp_j = &placement.components[j];
            let Some(comp_i) = board.component(cp_i.id) else {
                continue;
            };
            let Some(comp_j) = board.component(cp_j.id) else {
                continue;
            };
            let Some(part_i) = comp_i.part.as_ref() else {
                continue;
            };
            let Some(part_j) = comp_j.part.as_ref() else {
                continue;
            };
            // Match the two-sided placer for both the courtyard and pad checks.
            // A through drill can collide with a part on the opposite face.
            if cp_i.layer != cp_j.layer && !drilled[i] && !drilled[j] {
                continue;
            }
            let ref_i = &comp_i.refdes;
            let ref_j = &comp_j.refdes;
            let Some(rect_i) = courtyard_rect(comp_i, cp_i) else {
                continue;
            };
            let Some(rect_j) = courtyard_rect(comp_j, cp_j) else {
                continue;
            };
            let overlap = if cp_i.layer == cp_j.layer {
                rect_i.intersects(&rect_j)
            } else {
                let meets = |part, cp, other: &Rect| {
                    synth_place::drilled_pad_rects(part, cp).map_or_else(
                        || rect_i.intersects(&rect_j),
                        |pads| pads.iter().any(|pad| pad.intersects(other)),
                    )
                };
                (drilled[i] && meets(part_i, cp_i, &rect_j))
                    || (drilled[j] && meets(part_j, cp_j, &rect_i))
            };
            let same_side = cp_i.layer == cp_j.layer;
            if !judged(comp_i, comp_j, same_side) {
                continue;
            }
            if overlap {
                violations.push(Violation {
                    code: "E-SYNTH-DRC-008".to_string(),
                    message: if cp_i.layer == cp_j.layer {
                        format!("components {ref_i} and {ref_j} courtyards overlap")
                    } else {
                        format!(
                            "components {ref_i} and {ref_j} are on opposite sides and one's pins come \
                             through in the other's courtyard"
                        )
                    },
                    witness: vec![cp_i.center, cp_j.center],
                    nets: Vec::new(),
                    components: vec![ref_i.clone(), ref_j.clone()],
                    pos_mm: Some((nm_to_mm(cp_i.center.x_nm), nm_to_mm(cp_i.center.y_nm))),
                    suggested_override: Some(crate::SuggestedOverride {
                        refdes: ref_j.clone(),
                        delta_x_mm: 1.5,
                        delta_y_mm: 0.0,
                        rotation_deg: 0,
                    }),
                });
            } else if same_side {
                // Pad clearance check: pads are footprint-local, so they are
                // measured from the footprint origin through the placement's
                // rotation (and layer), as `underpad_pads` does. Adding the
                // raw offsets to the courtyard-bbox centre invents overlaps
                // for every part turned a quarter round.
                let pad_rects =
                    |part: &synth_registry::Part, cp: &synth_place::ComponentPlacement| {
                        let origin = synth_place::footprint_origin(Some(part), cp);
                        synth_layout::kicad_footprint_loader::pads(
                            part.kicad_footprint.as_deref().unwrap_or(""),
                        )
                        .map(|pads| {
                            pads.iter()
                                .map(|pad| {
                                    let (dx, dy) =
                                        synth_place::footprint_board_offset(pad.center_mm, cp);
                                    let (w, h) = match cp.rotation {
                                        Rotation::Zero | Rotation::OneEighty => pad.size_mm,
                                        Rotation::Ninety | Rotation::TwoSeventy => {
                                            (pad.size_mm.1, pad.size_mm.0)
                                        }
                                    };
                                    synth_geometry::Rect::from_center_half_extents(
                                        synth_geometry::Point::new(
                                            origin.x_nm + dx,
                                            origin.y_nm + dy,
                                        ),
                                        synth_geometry::mm_to_nm(w) / 2,
                                        synth_geometry::mm_to_nm(h) / 2,
                                    )
                                })
                                .collect::<Vec<_>>()
                        })
                    };
                if let (Some(rects_i), Some(rects_j)) =
                    (pad_rects(part_i, cp_i), pad_rects(part_j, cp_j))
                {
                    'pad_check: for p_rect_i in &rects_i {
                        for p_rect_j in &rects_j {
                            if p_rect_i.intersects(p_rect_j) {
                                violations.push(Violation {
                                    code: "E-SYNTH-DRC-008".to_string(),
                                    message: format!(
                                        "components {ref_i} and {ref_j} pad clearance violation"
                                    ),
                                    witness: vec![cp_i.center, cp_j.center],
                                    nets: Vec::new(),
                                    components: vec![ref_i.clone(), ref_j.clone()],
                                    pos_mm: Some((
                                        nm_to_mm(cp_i.center.x_nm),
                                        nm_to_mm(cp_i.center.y_nm),
                                    )),
                                    suggested_override: Some(crate::SuggestedOverride {
                                        refdes: ref_j.clone(),
                                        delta_x_mm: 1.5,
                                        delta_y_mm: 0.0,
                                        rotation_deg: 0,
                                    }),
                                });
                                break 'pad_check;
                            }
                        }
                    }
                }
            }
        }
    }
    violations
}

/// Silkscreen overlap check — component reference designator text
/// must not land outside board outline. Code: `E-SYNTH-DRC-009`.
#[must_use]
pub fn check_silkscreen_overlap(board: &synth_ir::Board, placement: &Placement) -> Vec<Violation> {
    let mut violations = Vec::new();
    for cp in &placement.components {
        let Some(comp) = board.component(cp.id) else {
            continue;
        };
        let Some(part) = comp.part.as_ref() else {
            continue;
        };
        let (w, h) = part
            .footprint_dimensions
            .as_ref()
            .map_or((2.0, 2.0), |d| (d.width_mm, d.height_mm));
        let (w, h) = if cp.rotation.swaps_extents() {
            (h, w)
        } else {
            (w, h)
        };
        let half_w = synth_geometry::mm_to_nm(w) / 2;
        let half_h = synth_geometry::mm_to_nm(h) / 2;
        let bounds = synth_geometry::Rect::from_center_half_extents(cp.center, half_w, half_h);
        // A shaped outline judges by the shape: the corners of a round
        // board's bounding square are outside the board the fab cuts, so
        // the rectangle test alone would pass a part that lands in air.
        let outside_shape = board.outline.as_ref().is_some_and(|outline| {
            !outline.shape.is_rect()
                && !outline.rect_inside(
                    bounds.min.x_nm - placement.board_outline.min.x_nm,
                    bounds.min.y_nm - placement.board_outline.min.y_nm,
                    bounds.max.x_nm - placement.board_outline.min.x_nm,
                    bounds.max.y_nm - placement.board_outline.min.y_nm,
                    0,
                )
        });
        if outside_shape
            || bounds.min.x_nm < placement.board_outline.min.x_nm
            || bounds.max.x_nm > placement.board_outline.max.x_nm
            || bounds.min.y_nm < placement.board_outline.min.y_nm
            || bounds.max.y_nm > placement.board_outline.max.y_nm
        {
            violations.push(Violation {
                code: "E-SYNTH-DRC-009".to_string(),
                message: format!(
                    "component {} silkscreen/courtyard extends outside board outline",
                    comp.refdes
                ),
                witness: vec![cp.center],
                nets: Vec::new(),
                components: vec![comp.refdes.clone()],
                pos_mm: Some((nm_to_mm(cp.center.x_nm), nm_to_mm(cp.center.y_nm))),
                suggested_override: Some(crate::SuggestedOverride {
                    refdes: comp.refdes.clone(),
                    delta_x_mm: 0.0,
                    delta_y_mm: 0.0,
                    rotation_deg: 90,
                }),
            });
        }
    }
    violations
}

/// Solder-mask sliver check — adjacent mask openings on the same side of the
/// board closer than the profile's `min_solder_mask_opening_nm`. The openings
/// are the placed pads' copper grown by the profile's board mask clearance
/// (`pad_to_mask_clearance`) and each pad's own `solder_mask_margin`, sourced
/// from the same footprint geometry the export writes. Traces carry no mask
/// opening; copper clearance between them is `E-SYNTH-DRC-002`.
/// Code: `E-SYNTH-DRC-010`.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn check_soldermask_sliver(
    board: &synth_ir::Board,
    placement: &Placement,
    profile: &ManufacturerProfile,
) -> Vec<Violation> {
    if profile.min_solder_mask_opening_nm <= 0 {
        return Vec::new();
    }
    let pads = placed_mask_pads(board, placement);
    let pad_refs: Vec<&crate::pcb_read::Pad> = pads.iter().collect();
    let required_nm = profile.min_solder_mask_opening_nm as f64;
    crate::dfm::mask_slivers(&pad_refs, profile.pad_to_mask_clearance_nm(), required_nm)
        .into_iter()
        .map(|sliver| Violation {
            code: "E-SYNTH-DRC-010".to_string(),
            message: format!(
                "solder-mask openings of pads {} and {} leave a {:.3} mm sliver, \
             under the {:.3} mm minimum",
                sliver.first,
                sliver.second,
                sliver.gap_nm / crate::pcb_read::NM_PER_MM,
                required_nm / crate::pcb_read::NM_PER_MM,
            ),
            witness: vec![Point::new(sliver.at.x_nm, sliver.at.y_nm)],
            nets: Vec::new(),
            components: Vec::new(),
            pos_mm: Some((sliver.at.x_mm(), sliver.at.y_mm())),
            suggested_override: None,
        })
        .collect()
}

/// The placed pads as the exported board draws them, with the mask sides,
/// shape and mask margin the DFM reader would see back from `.kicad_pcb`.
fn placed_mask_pads(board: &synth_ir::Board, placement: &Placement) -> Vec<crate::pcb_read::Pad> {
    let mut out = Vec::new();
    for cp in &placement.components {
        let Some(component) = board.component(cp.id) else {
            continue;
        };
        let Some(part) = component.part.as_ref() else {
            continue;
        };
        let Some(pads) = part
            .kicad_footprint
            .as_deref()
            .and_then(synth_layout::kicad_footprint_loader::pads)
            .filter(|pads| !pads.is_empty())
            .or_else(|| synth_layout::kicad_footprint_loader::synth_part_pads(part))
        else {
            continue;
        };
        let ((court_cx_mm, court_cy_mm), _) = synth_layout::pcb_courtyard_geometry_for_part(part);
        let (court_dx, court_dy) =
            synth_place::footprint_board_offset((court_cx_mm, court_cy_mm), cp);
        let bottom = cp.layer == synth_geometry::Layer::Bottom;
        let rotation_deg = f64::from(cp.rotation.degrees());
        for pad in pads {
            let (mask_front, mask_back) = if bottom {
                (pad.mask_back, pad.mask_front)
            } else {
                (pad.mask_front, pad.mask_back)
            };
            if !mask_front && !mask_back {
                continue;
            }
            let (rot_x, rot_y) = synth_place::footprint_board_offset(pad.center_mm, cp);
            let at_x = cp.center.x_nm - court_dx + rot_x;
            let at_y = cp.center.y_nm - court_dy + rot_y;
            let mut layers = Vec::new();
            if mask_front {
                layers.push("F.Mask".to_string());
            }
            if mask_back {
                layers.push("B.Mask".to_string());
            }
            let angle_deg = if bottom {
                -(pad.angle_deg + rotation_deg)
            } else {
                pad.angle_deg + rotation_deg
            };
            let kind = if pad.is_npth {
                "np_thru_hole"
            } else if matches!(
                pad.copper_layers,
                synth_layout::kicad_footprint_loader::PadCopperLayers::Both
            ) {
                "thru_hole"
            } else {
                "smd"
            };
            out.push(crate::pcb_read::Pad {
                footprint: component.refdes.clone(),
                number: pad.number.clone(),
                kind: kind.to_string(),
                shape: pad.shape.clone(),
                at: crate::pcb_read::Point::new(at_x, at_y),
                size_nm: (mm_to_nm(pad.size_mm.0), mm_to_nm(pad.size_mm.1)),
                angle_deg,
                corner_ratio: pad.corner_ratio,
                drill_nm: (0, 0),
                drill_offset_nm: (0, 0),
                clearance_nm: 0,
                solder_mask_margin_nm: mm_to_nm(pad.solder_mask_margin_mm),
                kept_off_zones: false,
                copper_extensions: Vec::new(),
                copper_polygons: Vec::new(),
                bbox: None,
                layers,
                zone_connect: None,
                net: None,
                net_name: None,
            });
        }
    }
    out
}

fn via_to_segment_violation(v: &Via, s: &Segment, edge_dist: i64, clearance: i64) -> Violation {
    Violation {
        code: "E-SYNTH-DRC-006".to_string(),
        message: format!(
            "via on net {} at ({:.2}, {:.2}) mm is {:.3} mm from net {} \
             segment (< {:.3} mm drill-to-copper required)",
            v.net.0,
            nm_to_mm(v.at.x_nm),
            nm_to_mm(v.at.y_nm),
            nm_to_mm(edge_dist),
            s.net.0,
            nm_to_mm(clearance),
        ),
        witness: vec![v.at, s.start, s.end],
        nets: vec![v.net, s.net],
        components: Vec::new(),
        pos_mm: Some((nm_to_mm(v.at.x_nm), nm_to_mm(v.at.y_nm))),
        suggested_override: None,
    }
}

/// Cheap overlap test: each segment's bbox inflated by
/// `pad_nm`. Used to early-exit the O(n²) clearance loop.
fn bboxes_overlap(a: &Segment, b: &Segment, pad_nm: i64) -> bool {
    let (a_min_x, a_max_x) = sort_pair(a.start.x_nm, a.end.x_nm);
    let (a_min_y, a_max_y) = sort_pair(a.start.y_nm, a.end.y_nm);
    let (b_min_x, b_max_x) = sort_pair(b.start.x_nm, b.end.x_nm);
    let (b_min_y, b_max_y) = sort_pair(b.start.y_nm, b.end.y_nm);
    !(a_max_x + pad_nm < b_min_x
        || b_max_x + pad_nm < a_min_x
        || a_max_y + pad_nm < b_min_y
        || b_max_y + pad_nm < a_min_y)
}

/// Closest-approach distance between two axis-aligned
/// segments. V1 router emits only axis-aligned segments per
/// plan §10.6.
fn segment_distance_nm(a: &Segment, b: &Segment) -> i64 {
    let p1 = closest_point_on_segment(a.start, a.end, b.start);
    let d1 = manhattan(p1, b.start);
    let p2 = closest_point_on_segment(a.start, a.end, b.end);
    let d2 = manhattan(p2, b.end);
    let p3 = closest_point_on_segment(b.start, b.end, a.start);
    let d3 = manhattan(p3, a.start);
    let p4 = closest_point_on_segment(b.start, b.end, a.end);
    let d4 = manhattan(p4, a.end);
    d1.min(d2).min(d3).min(d4)
}

/// Closest point on the axis-aligned segment `[s, e]` to `q`,
/// using Manhattan distance.
fn closest_point_on_segment(s: Point, e: Point, q: Point) -> Point {
    let (sx, ex) = sort_pair(s.x_nm, e.x_nm);
    let (sy, ey) = sort_pair(s.y_nm, e.y_nm);
    Point::new(q.x_nm.clamp(sx, ex), q.y_nm.clamp(sy, ey))
}

fn manhattan(a: Point, b: Point) -> i64 {
    (a.x_nm - b.x_nm).abs() + (a.y_nm - b.y_nm).abs()
}

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn euclidean(a: Point, b: Point) -> i64 {
    ((a.x_nm - b.x_nm) as f64)
        .hypot((a.y_nm - b.y_nm) as f64)
        .round() as i64
}

/// True distance from `q` to the segment `s`–`e`, at any segment angle.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn point_to_segment_euclidean(q: Point, s: Point, e: Point) -> i64 {
    let (dx, dy) = ((e.x_nm - s.x_nm) as f64, (e.y_nm - s.y_nm) as f64);
    let len2 = dx.mul_add(dx, dy * dy);
    let t = if len2 == 0.0 {
        0.0
    } else {
        (((q.x_nm - s.x_nm) as f64).mul_add(dx, (q.y_nm - s.y_nm) as f64 * dy) / len2)
            .clamp(0.0, 1.0)
    };
    let (cx, cy) = (t.mul_add(dx, s.x_nm as f64), t.mul_add(dy, s.y_nm as f64));
    (q.x_nm as f64 - cx).hypot(q.y_nm as f64 - cy).round() as i64
}

fn sort_pair(a: i64, b: i64) -> (i64, i64) {
    if a < b { (a, b) } else { (b, a) }
}

/// Reconstruct a DRC outcome from counts another stage already produced.
///
/// The routing pipeline runs `kicad-cli pcb drc` over the board before it
/// decides whether to install that board, and the release gate needs
/// evidence for the board it actually delivers. Re-running the check would
/// be a second opinion on a board that may have changed, so the counts
/// from the run that gated installation are reused instead.
///
/// `counts_performed` is false when the routing pipeline could not run DRC
/// at all; the evidence is then recorded as unknown, because an
/// unperformed check is not a pass.
pub fn replay(counts: &DrcCounts, counts_performed: bool) -> NativeDrcOutcome {
    let tool = kicad_cli::binary();
    let version = kicad_cli::version();
    if !counts_performed {
        return NativeDrcOutcome {
            violations: Vec::new(),
            counts: DrcCounts::default(),
            evidence: NativeCheckEvidence::unknown(
                DRC_STAGE,
                &tool,
                Vec::new(),
                UnknownReason::ReportMissing,
                "the routing pipeline could not run kicad-cli pcb drc; an unperformed \
                 DRC is not a clean DRC",
            )
            .with_version(version),
        };
    }
    let violations: Vec<Violation> = (0..counts.errors)
        .map(|_| Violation {
            code: format!("{DRC_STAGE}-REPLAYED"),
            message: format!(
                "kicad reported {} error(s) over the routed board; see the routing run \
                 record for the full report",
                counts.errors
            ),
            witness: Vec::new(),
            nets: Vec::new(),
            components: Vec::new(),
            pos_mm: None,
            suggested_override: None,
        })
        .chain((0..counts.unconnected).map(|_| Violation {
            code: format!("{DRC_STAGE}-UNCONNECTED"),
            message: format!(
                "kicad reported {} unconnected item(s) over the routed board",
                counts.unconnected
            ),
            witness: Vec::new(),
            nets: Vec::new(),
            components: Vec::new(),
            pos_mm: None,
            suggested_override: None,
        }))
        .collect();
    let blocking = counts.blocking_count();
    let mut evidence = NativeCheckEvidence::concluded(DRC_STAGE, &tool, Vec::new(), blocking)
        .with_version(version);
    // The counts go in `detail` on a failing check, exactly as they do for a
    // live run: the operator has to be told how many unconnected pads there
    // are, not only that the board failed.
    if blocking > 0 {
        evidence.detail = Some(counts.to_string());
    }
    NativeDrcOutcome {
        violations,
        counts: *counts,
        evidence,
    }
}

pub fn run_kicad_cli_drc(kicad_pcb_path: &std::path::Path) -> NativeDrcOutcome {
    let tool = kicad_cli::binary();
    let version = kicad_cli::version();

    let unknown = |reason: UnknownReason, command: Vec<String>, detail: String| NativeDrcOutcome {
        violations: Vec::new(),
        counts: DrcCounts::default(),
        evidence: NativeCheckEvidence::unknown(DRC_STAGE, &tool, command, reason, detail)
            .with_version(version.clone()),
    };

    if let Some((reason, detail)) = kicad_cli::version_rejection(version.as_deref()) {
        return unknown(reason, Vec::new(), detail);
    }

    let analysis_board = kicad_cli::ScratchFile::reserve("synth_drc_board", "kicad_pcb");
    if let Err(e) = std::fs::copy(kicad_pcb_path, analysis_board.path()) {
        return unknown(
            UnknownReason::SpawnFailed,
            Vec::new(),
            format!("could not stage PCB for kicad-cli DRC: {e}"),
        );
    }
    if let Err(e) = analysis_board.stage_custom_rules(kicad_pcb_path) {
        return unknown(
            UnknownReason::SpawnFailed,
            Vec::new(),
            format!("could not stage custom DRC rules beside the PCB: {e}"),
        );
    }
    let report = kicad_cli::ScratchFile::reserve("synth_drc_report", "json");

    let args = vec![
        "pcb".to_string(),
        "drc".to_string(),
        "--refill-zones".to_string(),
        "--save-board".to_string(),
        "--output".to_string(),
        report.arg(),
        "--format".to_string(),
        "json".to_string(),
        analysis_board.arg(),
    ];
    let budget = kicad_cli::timeout();
    let run = match kicad_cli::run(&args, budget) {
        Ok(run) => run,
        Err(failure) => return unknown(failure.reason, failure.command, failure.detail),
    };

    if let Some(reason) = run.failure_reason() {
        return NativeDrcOutcome {
            violations: Vec::new(),
            counts: DrcCounts::default(),
            evidence: NativeCheckEvidence::unknown(
                DRC_STAGE,
                &tool,
                run.command.clone(),
                reason,
                run.failure_detail(budget),
            )
            .with_version(version.clone())
            .with_stderr(&run.stderr),
        };
    }

    let DrcReport { violations, counts } = match read_drc_report(report.path()) {
        Ok(report) => report,
        Err((reason, detail)) => {
            return NativeDrcOutcome {
                violations: Vec::new(),
                counts: DrcCounts::default(),
                evidence: NativeCheckEvidence::unknown(
                    DRC_STAGE,
                    &tool,
                    run.command.clone(),
                    reason,
                    detail,
                )
                .with_version(version.clone())
                .with_stderr(&run.stderr),
            };
        }
    };

    let blocking = counts.blocking_count();
    let mut evidence = NativeCheckEvidence::concluded(DRC_STAGE, &tool, run.command, blocking)
        .with_version(version)
        .with_stderr(&run.stderr);
    if blocking > 0 {
        evidence.detail = Some(counts.to_string());
    }
    NativeDrcOutcome {
        violations,
        counts,
        evidence,
    }
}

fn read_drc_report(path: &std::path::Path) -> Result<DrcReport, (UnknownReason, String)> {
    if !path.exists() {
        return Err((
            UnknownReason::ReportMissing,
            format!(
                "kicad-cli exited cleanly but wrote no report at {}",
                path.display()
            ),
        ));
    }
    let content = std::fs::read_to_string(path).map_err(|e| {
        (
            UnknownReason::ReportUnreadable,
            format!("could not read DRC report {}: {e}", path.display()),
        )
    })?;
    let json: serde_json::Value = serde_json::from_str(&content).map_err(|e| {
        (
            UnknownReason::ReportMalformed,
            format!("DRC report {} is not valid JSON: {e}", path.display()),
        )
    })?;
    parse_drc_report(&json)
}

const DRC_REPORT_KEYS: [&str; 6] = [
    "violations",
    "unconnected_items",
    "schematic_parity",
    "kicad_version",
    "coordinate_units",
    "$schema",
];

fn parse_drc_report(json: &serde_json::Value) -> Result<DrcReport, (UnknownReason, String)> {
    let recognized = json
        .as_object()
        .is_some_and(|map| DRC_REPORT_KEYS.iter().any(|key| map.contains_key(*key)));
    if !recognized {
        return Err((
            UnknownReason::ReportUnrecognized,
            "DRC report JSON has none of the keys a kicad-cli report carries, so an \
             empty result cannot be read as a clean board"
                .to_string(),
        ));
    }

    let mut violations = Vec::new();
    let mut warnings = 0;
    if let Some(v_array) = json.get("violations").and_then(|v| v.as_array()) {
        for v in v_array {
            let severity = v
                .get("severity")
                .and_then(|s| s.as_str())
                .unwrap_or("error");
            if severity == "warning" {
                warnings += 1;
                continue;
            }
            let v_type = v.get("type").and_then(|t| t.as_str()).unwrap_or("unknown");
            let desc = v.get("description").and_then(|d| d.as_str()).unwrap_or("");
            let mut comps = Vec::new();
            let mut pos = None;

            if let Some(items) = v.get("items").and_then(|i| i.as_array()) {
                for item in items {
                    if let Some(refdes) = item.get("reference").and_then(|r| r.as_str())
                        && !refdes.is_empty()
                        && !comps.contains(&refdes.to_string())
                    {
                        comps.push(refdes.to_string());
                    }
                    if let Some(p) = item.get("pos")
                        && let (Some(x), Some(y)) = (
                            p.get("x").and_then(serde_json::Value::as_f64),
                            p.get("y").and_then(serde_json::Value::as_f64),
                        )
                    {
                        pos = Some((x, y));
                    }
                }
            }

            let suggested = comps.first().map(|target_refdes| crate::SuggestedOverride {
                refdes: target_refdes.clone(),
                delta_x_mm: 1.0,
                delta_y_mm: 0.0,
                rotation_deg: 0,
            });

            violations.push(Violation {
                code: format!("E-KICAD-DRC-{v_type}"),
                message: desc.to_string(),
                witness: Vec::new(),
                nets: Vec::new(),
                components: comps,
                pos_mm: pos,
                suggested_override: suggested,
            });
        }
    }
    let counts = DrcCounts {
        errors: violations.len(),
        unconnected: json
            .get("unconnected_items")
            .and_then(|u| u.as_array())
            .map_or(0, Vec::len),
        warnings,
    };
    Ok(DrcReport { violations, counts })
}

#[cfg(test)]
mod tests {
    //! The lib.rs end-to-end test covers slice 1A's three rules
    //! against the sensor_logger fixture. The router doesn't
    //! emit vias yet (Phase 8 stays single-layer per plan
    //! §10.6), so the slice 1B rules need synthetic `Routing`
    //! inputs to exercise.

    use super::*;
    use synth_geometry::{Layer, mm_to_nm};
    use synth_ir::NetId;
    use synth_pcb::{Routing, Segment, Via};

    fn jlc() -> ManufacturerProfile {
        ManufacturerProfile::jlc_standard()
    }

    /// A board with nothing on it but the areas written in `body`.
    fn board_with_areas(body: &str) -> synth_ir::Board {
        let source = format!("board \"b\" {{\n  layers 4\n{body}\n}}\n");
        let parsed = synth_parser::parse(&source, "areas.synth");
        assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
        synth_ir::lower(
            &parsed.ast.expect("an ast"),
            &synth_registry::Registry::default(),
            "areas.synth",
        )
        .board
        .expect("a board")
    }

    fn square_placement() -> Placement {
        Placement {
            board_outline: Rect::new(Point::new(0, 0), Point::new(mm_to_nm(50.0), mm_to_nm(50.0))),
            components: Vec::new(),
        }
    }

    /// Inside an area that states its own smallest hole and via, a via is
    /// held to those: the 0.4 mm via over a 0.2 mm hole the board's limits
    /// refuse is right under the grid, and refused beside it.
    #[test]
    fn a_via_in_an_area_is_held_to_the_areas_hole_and_ring() {
        let board = board_with_areas(
            "area \"underBGA\" { polygon (10mm, 10mm) (20mm, 10mm) (20mm, 20mm) (10mm, 20mm) limits { min_drill 0.2mm min_via_diameter 0.4mm } }",
        );
        let mut profile = jlc();
        profile.min_drill_diameter_nm = 300_000;
        profile.min_annular_ring_nm = 130_000;
        let via = |x: f64, y: f64, drill: f64| Via {
            net: NetId(1),
            at: Point::new(mm_to_nm(x), mm_to_nm(y)),
            drill_nm: mm_to_nm(drill),
            pad_diameter_nm: mm_to_nm(0.4),
        };
        let mut r = empty_routing();
        r.vias.push(via(15.0, 15.0, 0.2));
        r.vias.push(via(30.0, 30.0, 0.2));
        let placement = square_placement();

        let holes = check_min_drill_diameter(&board, &placement, &r, &profile);
        assert_eq!(holes.len(), 1, "{holes:?}");
        assert!(holes[0].message.contains("(30.00, 30.00)"), "{holes:?}");
        // The ring the area's via leaves round its hole, 0.1 mm, holds there;
        // the board's 0.13 mm holds beside it.
        let rings = check_min_annular_ring(&board, &placement, &r, &profile);
        assert_eq!(rings.len(), 1, "{rings:?}");
        assert!(rings[0].message.contains("(30.00, 30.00)"), "{rings:?}");

        // Finer than even the area allows is refused in the area too, and
        // the message names the area's figure.
        let mut r = empty_routing();
        r.vias.push(via(15.0, 15.0, 0.15));
        let holes = check_min_drill_diameter(&board, &placement, &r, &profile);
        assert_eq!(holes.len(), 1, "{holes:?}");
        assert!(holes[0].message.contains("< 0.200 mm minimum"), "{holes:?}");
    }

    /// Inside an area that states its own clearance and track width, tracks
    /// are held to those, looser or stricter than the board's.
    #[test]
    fn tracks_in_an_area_are_held_to_the_areas_width_and_clearance() {
        let board = board_with_areas(
            "area \"tight\" { polygon (10mm, 10mm) (20mm, 10mm) (20mm, 20mm) (10mm, 20mm) limits { min_clearance 0.09mm min_trace_width 0.09mm } }\n\
             area \"wide\" { polygon (30mm, 30mm) (40mm, 30mm) (40mm, 40mm) (30mm, 40mm) layers \"F.Cu\" limits { min_clearance 0.3mm } }",
        );
        let mut profile = jlc();
        profile.min_copper_clearance_nm = 127_000;
        profile.min_trace_width_nm = 127_000;
        // Two tracks of different nets, 0.1 mm wide, 0.1 mm of gap between.
        let pair = |x: f64, y: f64, layer: Layer| {
            let track = |net: u32, y: f64| Segment {
                net: NetId(net),
                layer,
                start: Point::new(mm_to_nm(x), mm_to_nm(y)),
                end: Point::new(mm_to_nm(x + 5.0), mm_to_nm(y)),
                width_nm: mm_to_nm(0.1),
            };
            [track(1, y), track(2, y + 0.2)]
        };
        let count = |segments: [Segment; 2]| {
            let mut r = empty_routing();
            r.segments.extend(segments);
            (
                check_min_trace_width(&board, &r, &profile).len(),
                check_min_copper_clearance(&board, &r, &profile).len(),
            )
        };
        // In the tight area both are right; outside it both tracks are too
        // narrow and the pair too close.
        assert_eq!(count(pair(12.0, 15.0, Layer::Top)), (0, 0));
        assert_eq!(count(pair(22.0, 25.0, Layer::Top)), (2, 1));
        // One end in the area is in the area.
        assert_eq!(count(pair(18.0, 15.0, Layer::Top)), (0, 0));
        // The wide area asks more than the board, on the layer it is on.
        let apart = |layer| {
            let mut segments = pair(32.0, 35.0, layer);
            segments[1].start.y_nm += mm_to_nm(0.1);
            segments[1].end.y_nm += mm_to_nm(0.1);
            for segment in &mut segments {
                segment.width_nm = mm_to_nm(0.15);
            }
            count(segments)
        };
        assert_eq!(apart(Layer::Top), (0, 1));
        assert_eq!(apart(Layer::Bottom), (0, 0));
    }

    fn empty_routing() -> Routing {
        Routing {
            segments: Vec::new(),
            vias: Vec::new(),
            diff_pair_reports: Vec::new(),
            unrouted_nets: Vec::new(),
            cells_expanded: 0,
            pad_escape_rejections: 0,
        }
    }

    /// A USB-C receptacle on a 40 mm square board, facing the bottom edge, with
    /// its courtyard `gap_mm` inside that edge (negative = hanging past it).
    fn usb_c_at_bottom_edge(gap_mm: f64, rotation: Rotation) -> Vec<Violation> {
        use synth_place::{ComponentPlacement, Placement};
        // The USB-C registry part's footprint dimensions, without its KiCad
        // symbol: loading that checks pins against the installed KiCad library.
        let part = "id = \"usb_c_like\"\nkind = \"connector\"\n\
            [footprint_dimensions]\nwidth_mm = 9.64\nheight_mm = 6.62\n\
            courtyard_margin_mm = 0.25\nmating_face = \"bottom\"\n\
            [[pins]]\nname = \"vbus\"\nnumber = \"1\"\nelectrical_type = \"power_input\"\n";
        let registry = synth_registry::load_from_strs(&[("usb_c_like.synth.toml", part)])
            .expect("test part must load");
        let source = "board \"b\" {\n  layers 2\n  component J1: connector \"usb_c_like\"\n}\n";
        let parsed = synth_parser::parse(source, "depth.synth");
        let board = synth_ir::lower(&parsed.ast.expect("ast"), &registry, "depth.synth")
            .board
            .expect("board");
        let component = board.components.first().expect("J1");
        let part = component.part.as_ref().expect("part");
        let (_, (_, courtyard_h)) = synth_layout::pcb_courtyard_geometry_for_part(part);
        let outline = Rect::new(Point::new(0, 0), Point::new(mm_to_nm(40.0), mm_to_nm(40.0)));
        // Rotation zero opens toward the bottom edge (+Y), so the courtyard
        // half-depth is half the courtyard height.
        let centre_y = mm_to_nm(40.0 - gap_mm - courtyard_h / 2.0);
        let placement = Placement {
            board_outline: outline,
            components: vec![ComponentPlacement {
                id: component.id,
                center: Point::new(mm_to_nm(20.0), centre_y),
                rotation,
                layer: Layer::Top,
            }],
        };
        check_connector_depth(&board, &placement)
    }

    /// A mid-mount USB-C-like part that declares its mating plane at the body
    /// front (3.31 mm from the origin) and needs 0 to 0.6 mm of overhang. The
    /// plane sits `overhang_mm` past the bottom edge of a 40 mm board.
    fn declared_usb_c(overhang_mm: f64) -> Vec<Violation> {
        use synth_place::{ComponentPlacement, Placement};
        let part = "id = \"usb_c_mid\"\nkind = \"connector\"\n\
            [footprint_dimensions]\nwidth_mm = 9.64\nheight_mm = 6.62\n\
            courtyard_margin_mm = 0.25\nmating_face = \"bottom\"\n\
            mating_plane_offset_mm = 3.31\nmating_overhang_mm = [0.0, 0.6]\n\
            [[pins]]\nname = \"vbus\"\nnumber = \"1\"\nelectrical_type = \"power_input\"\n";
        let registry = synth_registry::load_from_strs(&[("usb_c_mid.synth.toml", part)])
            .expect("test part must load");
        let source = "board \"b\" {\n  layers 2\n  component J1: connector \"usb_c_mid\"\n}\n";
        let parsed = synth_parser::parse(source, "depth.synth");
        let board = synth_ir::lower(&parsed.ast.expect("ast"), &registry, "depth.synth")
            .board
            .expect("board");
        let component = board.components.first().expect("J1");
        let outline = Rect::new(Point::new(0, 0), Point::new(mm_to_nm(40.0), mm_to_nm(40.0)));
        // No KiCad footprint, so the origin is the courtyard centre and the
        // plane is 3.31 mm below it.
        let centre_y = mm_to_nm(40.0 + overhang_mm - 3.31);
        let placement = Placement {
            board_outline: outline,
            components: vec![ComponentPlacement {
                id: component.id,
                center: Point::new(mm_to_nm(20.0), centre_y),
                rotation: Rotation::Zero,
                layer: Layer::Top,
            }],
        };
        check_connector_depth(&board, &placement)
    }

    #[test]
    fn a_declared_plane_recessed_1_46_mm_fails_with_the_exact_delta() {
        let violations = declared_usb_c(-1.46);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(
            violations[0].message.contains("1.46 mm inside"),
            "{violations:?}"
        );
        let fix = violations[0].suggested_override.as_ref().expect("fix");
        assert!((fix.delta_y_mm - 1.46).abs() < 1e-6, "{fix:?}");
    }

    #[test]
    fn a_declared_plane_inside_its_overhang_range_passes() {
        assert!(declared_usb_c(0.0).is_empty());
        assert!(declared_usb_c(0.3).is_empty());
        assert!(declared_usb_c(0.6).is_empty());
    }

    #[test]
    fn a_declared_plane_hanging_too_far_is_pulled_back() {
        let violations = declared_usb_c(1.0);
        assert_eq!(violations.len(), 1, "{violations:?}");
        let fix = violations[0].suggested_override.as_ref().expect("fix");
        // Back to the 0.6 mm limit: 0.4 mm inward, which is -y at the bottom.
        assert!((fix.delta_y_mm + 0.4).abs() < 1e-6, "{fix:?}");
        assert!(violations[0].message.contains("inward"), "{violations:?}");
    }

    #[test]
    fn a_recessed_connector_is_flagged_with_the_delta_to_flush() {
        // Courtyard 1.46 + 0.25 mm inside the edge puts the body face 1.71 mm in.
        let violations = usb_c_at_bottom_edge(1.71, Rotation::Zero);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert_eq!(violations[0].code, "E-SYNTH-DRC-024");
        assert!(violations[0].message.contains("inside"), "{violations:?}");
        let fix = violations[0].suggested_override.as_ref().expect("fix");
        assert!((fix.delta_y_mm - 1.71).abs() < 0.01, "{fix:?}");
        assert!(fix.delta_x_mm.abs() < 1e-9);
    }

    #[test]
    fn a_flush_connector_is_not_flagged() {
        assert!(usb_c_at_bottom_edge(0.0, Rotation::Zero).is_empty());
    }

    #[test]
    fn an_overhang_within_the_margin_is_not_flagged_but_a_larger_one_is() {
        // The USB-C part declares a 0.25 mm courtyard margin.
        assert!(usb_c_at_bottom_edge(-0.2, Rotation::Zero).is_empty());
        let violations = usb_c_at_bottom_edge(-1.0, Rotation::Zero);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(violations[0].message.contains("beyond"), "{violations:?}");
    }

    #[test]
    fn a_connector_in_the_board_interior_is_not_judged() {
        // 15 mm from the edge is past the orientation rule's reach.
        assert!(usb_c_at_bottom_edge(15.0, Rotation::Zero).is_empty());
    }

    #[test]
    fn a_connector_facing_inward_is_left_to_the_orientation_rule() {
        assert!(usb_c_at_bottom_edge(1.71, Rotation::OneEighty).is_empty());
    }

    /// A part on the back may sit under a header's body, but not where a pin
    /// comes through.
    #[test]
    fn a_part_behind_a_header_must_clear_its_pins_and_not_its_body() {
        use synth_geometry::{Layer, Point, Rotation};
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let registry = synth_registry::load_dir(&root.join("registry/parts")).expect("registry");
        let source = "board \"b\" {\n  layers 2\n  requires double_sided_assembly\n  \
                      component J1: connector \"header_1x2\"\n  \
                      component R1: resistor \"r_generic_0603\"\n}\n";
        let parsed = synth_parser::parse(source, "b.synth");
        let board = synth_ir::lower(&parsed.ast.expect("ast"), &registry, "b.synth")
            .board
            .expect("board");
        let id = |refdes: &str| {
            board
                .components
                .iter()
                .find(|c| c.refdes == refdes)
                .expect("placed part")
                .id
        };
        let place = |refdes, center, layer| synth_place::ComponentPlacement {
            id: id(refdes),
            center,
            rotation: Rotation::Zero,
            layer,
        };
        let header = place("J1", Point::new(0, 0), Layer::Top);
        let part = board
            .component(header.id)
            .and_then(|c| c.part.as_ref())
            .expect("header part");
        let pins =
            synth_place::drilled_pad_rects(part, &header).expect("the header's pads are readable");
        assert_eq!(pins.len(), 2);
        let clashes = |center, layer| {
            let placement = Placement {
                board_outline: Rect::new(
                    Point::new(-20_000_000, -20_000_000),
                    Point::new(20_000_000, 20_000_000),
                ),
                components: vec![header, place("R1", center, layer)],
            };
            !check_courtyard_overlap(&board, &placement).is_empty()
        };
        let pin = pins[0];
        let on_pin = Point::new(
            i64::midpoint(pin.min.x_nm, pin.max.x_nm),
            i64::midpoint(pin.min.y_nm, pin.max.y_nm),
        );
        assert!(clashes(on_pin, Layer::Bottom), "R1 on a pin");
        // Beside the pins, its courtyard still under the header's own.
        let body = courtyard_rect(board.component(header.id).expect("J1"), &header).expect("body");
        let half = courtyard_rect(
            board.component(id("R1")).expect("R1"),
            &place("R1", Point::new(0, 0), Layer::Bottom),
        )
        .expect("R1 courtyard")
        .max
        .x_nm;
        let right = pins.iter().map(|pad| pad.max.x_nm).max().expect("a pin");
        let beside = Point::new(right + half + 10_000, on_pin.y_nm);
        assert!(
            beside.x_nm - half < body.max.x_nm,
            "the test must overlap the body"
        );
        assert!(!clashes(beside, Layer::Bottom), "R1 beside the pins");
        assert!(clashes(beside, Layer::Top), "the same spot on the top");
    }

    /// Two 0603 resistors turned a quarter, side by side with their courtyards
    /// 0.05 mm apart, have no pad near another: each one's pads run along y.
    /// The check placed them unturned, along x, past the courtyard, and
    /// reported a pad clash that is not there.
    #[test]
    fn turned_passives_with_clear_courtyards_have_no_pad_clash() {
        use synth_place::{ComponentPlacement, Placement};
        let registry = synth_registry::load_dir(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("registry")
                .join("parts"),
        )
        .expect("seed registry must load");
        let source = "board \"b\" {\n  layers 2\n  \
                      component R1: resistor \"r_generic_0603\"\n  \
                      component R2: resistor \"r_generic_0603\"\n}\n";
        let parsed = synth_parser::parse(source, "pads.synth");
        let board = synth_ir::lower(&parsed.ast.expect("ast"), &registry, "pads.synth")
            .board
            .expect("board");
        let part = board.components[0].part.as_ref().expect("part");
        // Skipped when KiCad's bundled libraries are not installed.
        if synth_layout::kicad_footprint_loader::pads(part.kicad_footprint.as_deref().unwrap_or(""))
            .is_none()
        {
            return;
        }
        let (_, (_, courtyard_h)) = synth_layout::pcb_courtyard_geometry_for_part(part);
        // Turned a quarter, the courtyard's height is its width along x.
        let pitch = mm_to_nm(courtyard_h + 0.05);
        let placed = |index: usize, x_nm: i64| ComponentPlacement {
            id: board.components[index].id,
            center: Point::new(x_nm, mm_to_nm(20.0)),
            rotation: Rotation::Ninety,
            layer: Layer::Top,
        };
        let placement = Placement {
            board_outline: Rect::new(Point::new(0, 0), Point::new(mm_to_nm(40.0), mm_to_nm(40.0))),
            components: vec![placed(0, mm_to_nm(20.0)), placed(1, mm_to_nm(20.0) + pitch)],
        };
        let found = check_courtyard_overlap(&board, &placement);
        assert!(
            found.is_empty(),
            "no clash between clear turned passives, got {found:?}"
        );
    }

    /// The ring exemption belongs to a via in a pad of a component that declares the
    /// under-pad escape, on a board that requires via-in-pad: the same 0.35/0.2 mm via
    /// between the balls, or on a board that never asked for via-in-pad, keeps the floor.
    #[test]
    #[allow(clippy::too_many_lines)]
    fn the_ring_exemption_needs_a_via_in_a_declared_pad_on_a_board_that_requires_it() {
        use synth_place::{ComponentPlacement, Placement};
        let registry = synth_registry::load_dir(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("registry")
                .join("parts"),
        )
        .expect("seed registry must load");
        let board_for = |requires: &str| {
            let source = format!(
                "board \"b\" {{\n  layers 6\n  manufacturer \"jlc-advanced\"\n  {requires}\n  \
                 component U1: fpga \"ice40hx4k_bg121\" {{ escape {{ method underpad }} }}\n}}\n"
            );
            let parsed = synth_parser::parse(&source, "ring.synth");
            synth_ir::lower(&parsed.ast.expect("ast"), &registry, "ring.synth")
                .board
                .expect("board")
        };
        let board = board_for("requires via_in_pad");
        let component = board.components.first().expect("U1");
        let cp = ComponentPlacement {
            id: component.id,
            center: Point::new(mm_to_nm(50.0), mm_to_nm(50.0)),
            rotation: Rotation::Zero,
            layer: Layer::Top,
        };
        let placement = Placement {
            board_outline: Rect::from_center_half_extents(
                Point::new(mm_to_nm(50.0), mm_to_nm(50.0)),
                mm_to_nm(20.0),
                mm_to_nm(20.0),
            ),
            components: vec![cp],
        };
        let part = component.part.as_ref().expect("part");
        // Skipped when KiCad's bundled libraries are not installed.
        let Some(pads) = part
            .kicad_footprint
            .as_deref()
            .and_then(synth_layout::kicad_footprint_loader::pads)
        else {
            return;
        };
        let origin = synth_place::footprint_origin(Some(part), &cp);
        let ball = pads.iter().find(|pad| !pad.is_npth).expect("a ball");
        let on_ball = Point::new(
            origin.x_nm + mm_to_nm(ball.center_mm.0),
            origin.y_nm + mm_to_nm(ball.center_mm.1),
        );
        let between = Point::new(on_ball.x_nm + mm_to_nm(0.4), on_ball.y_nm + mm_to_nm(0.4));
        let violations = |board: &synth_ir::Board, at: Point| {
            let mut routing = empty_routing();
            routing.vias.push(Via {
                net: NetId(2),
                at,
                drill_nm: mm_to_nm(0.2),
                pad_diameter_nm: mm_to_nm(0.35),
            });
            check_min_annular_ring(
                board,
                &placement,
                &routing,
                &ManufacturerProfile::jlc_advanced(),
            )
            .len()
        };
        assert_eq!(
            violations(&board, on_ball),
            0,
            "a filled via in a ball's pad"
        );
        assert_eq!(
            violations(&board, between),
            1,
            "a via between the balls, under the courtyard, is an ordinary one"
        );
        assert_eq!(
            violations(&board_for(""), on_ball),
            1,
            "a board that never required via-in-pad keeps the floor"
        );

        // A 0.15 mm hole under a 0.30 mm land: both checks accept it in the
        // pad on `jlc-advanced`, and nowhere else.
        let fine = |board: &synth_ir::Board, at: Point, profile: &ManufacturerProfile| {
            let mut routing = empty_routing();
            routing.vias.push(Via {
                net: NetId(2),
                at,
                drill_nm: mm_to_nm(0.15),
                pad_diameter_nm: mm_to_nm(0.30),
            });
            (
                check_min_drill_diameter(board, &placement, &routing, profile).len(),
                check_min_annular_ring(board, &placement, &routing, profile).len(),
            )
        };
        let advanced = ManufacturerProfile::jlc_advanced();
        assert_eq!(fine(&board, on_ball, &advanced), (0, 0));
        assert_eq!(fine(&board, between, &advanced), (1, 1));
        assert_eq!(fine(&board_for(""), on_ball, &advanced), (1, 1));
        assert_eq!(
            fine(&board, on_ball, &ManufacturerProfile::jlc_filled_via()).0,
            1,
            "the filled-via option alone buys no finer hole"
        );
    }

    fn square_board(size_mm: f64) -> Placement {
        Placement {
            board_outline: Rect::new(
                Point::new(0, 0),
                Point::new(mm_to_nm(size_mm), mm_to_nm(size_mm)),
            ),
            components: Vec::new(),
        }
    }

    /// BUG-015: via centre 0.05 mm inside the outline with a 0.6 mm pad; half
    /// the pad hangs off the 30 mm board.
    #[test]
    fn copper_to_edge_flags_a_via_pad_closer_than_the_edge_clearance() {
        let placement = square_board(30.0);
        let mut r = empty_routing();
        r.vias.push(Via {
            net: NetId(7),
            at: Point::new(mm_to_nm(0.05), mm_to_nm(15.0)),
            drill_nm: mm_to_nm(0.3),
            pad_diameter_nm: mm_to_nm(0.6),
        });
        let vs = check_copper_to_edge(&r, &placement, &jlc());
        assert_eq!(vs.len(), 1, "{vs:?}");
        assert_eq!(vs[0].code, "E-SYNTH-DRC-003");
        assert_eq!(vs[0].nets, vec![NetId(7)]);
        assert!(vs[0].message.contains("-0.250"), "{}", vs[0].message);
        assert!(vs[0].message.contains("0.200"), "{}", vs[0].message);
    }

    /// The copper is the pad, not the barrel: at 0.4 mm from the edge the
    /// 0.3 mm drill alone would clear (0.25 mm), but the 0.6 mm pad leaves
    /// 0.1 mm against a 0.2 mm minimum.
    #[test]
    fn copper_to_edge_measures_the_annular_ring_not_only_the_drill() {
        let placement = square_board(30.0);
        let mut r = empty_routing();
        r.vias.push(Via {
            net: NetId(7),
            at: Point::new(mm_to_nm(0.4), mm_to_nm(15.0)),
            drill_nm: mm_to_nm(0.3),
            pad_diameter_nm: mm_to_nm(0.6),
        });
        let vs = check_copper_to_edge(&r, &placement, &jlc());
        assert_eq!(vs.len(), 1, "{vs:?}");
        assert_eq!(vs[0].code, "E-SYNTH-DRC-003");
        assert!(vs[0].message.contains("0.100"), "{}", vs[0].message);
    }

    #[test]
    fn copper_to_edge_accepts_a_via_at_legal_distance() {
        let placement = square_board(30.0);
        let mut r = empty_routing();
        r.vias.push(Via {
            net: NetId(7),
            at: Point::new(mm_to_nm(0.5), mm_to_nm(15.0)),
            drill_nm: mm_to_nm(0.3),
            pad_diameter_nm: mm_to_nm(0.6),
        });
        // Pad edge exactly 0.2 mm from the outline: the minimum is legal.
        assert!(check_copper_to_edge(&r, &placement, &jlc()).is_empty());
        r.vias[0].at = Point::new(mm_to_nm(15.0), mm_to_nm(29.0));
        assert!(check_copper_to_edge(&r, &placement, &jlc()).is_empty());
    }

    #[test]
    fn copper_to_edge_trace_check_is_unchanged() {
        let placement = square_board(30.0);
        let mut r = empty_routing();
        r.segments.push(Segment {
            net: NetId(1),
            layer: Layer::Top,
            start: Point::new(mm_to_nm(0.2), mm_to_nm(15.0)),
            end: Point::new(mm_to_nm(25.0), mm_to_nm(15.0)),
            width_nm: mm_to_nm(0.15),
        });
        let vs = check_copper_to_edge(&r, &placement, &jlc());
        assert_eq!(vs.len(), 1, "{vs:?}");
        assert_eq!(vs[0].code, "E-SYNTH-DRC-003");
        assert!(vs[0].message.contains("trace"), "{}", vs[0].message);
        assert!(vs[0].message.contains("0.125"), "{}", vs[0].message);
        r.segments[0].start.x_nm = mm_to_nm(0.5);
        assert!(check_copper_to_edge(&r, &placement, &jlc()).is_empty());
    }

    #[test]
    fn drill_diameter_flags_undersized_via() {
        let mut r = empty_routing();
        r.vias.push(Via {
            net: NetId(7),
            at: Point::new(mm_to_nm(10.0), mm_to_nm(10.0)),
            drill_nm: mm_to_nm(0.15),
            pad_diameter_nm: mm_to_nm(0.5),
        });
        let vs = check_min_drill_diameter_in(&r, &jlc(), |_, _| false);
        assert_eq!(vs.len(), 1);
        assert_eq!(vs[0].code, "E-SYNTH-DRC-004");
        assert_eq!(vs[0].nets, vec![NetId(7)]);
    }

    #[test]
    fn drill_diameter_accepts_compliant_via() {
        let mut r = empty_routing();
        r.vias.push(Via {
            net: NetId(7),
            at: Point::new(0, 0),
            drill_nm: mm_to_nm(0.3),
            pad_diameter_nm: mm_to_nm(0.6),
        });
        assert!(check_min_drill_diameter_in(&r, &jlc(), |_, _| false).is_empty());
    }

    #[test]
    fn fine_drill_exception_requires_the_via_hole_inside_the_pad() {
        let mut r = empty_routing();
        r.vias.push(Via {
            net: NetId(7),
            at: Point::new(0, 0),
            drill_nm: mm_to_nm(0.15),
            pad_diameter_nm: mm_to_nm(0.30),
        });
        let profile = ManufacturerProfile::jlc_advanced();
        let ring = profile.via_in_pad_land_extra_nm / 2;
        // A 0.23 mm pad of a 0.4 mm pitch connector: narrower than the land,
        // wider than the hole.
        let pad = |dx: f64| {
            Rect::from_center_half_extents(
                Point::new(mm_to_nm(dx), 0),
                mm_to_nm(0.115),
                mm_to_nm(0.5),
            )
        };
        assert!(
            check_min_drill_diameter_in(&r, &profile, |at, diameter| {
                via_fits_pad_area(pad(0.0), at, diameter, ring)
            })
            .is_empty(),
            "the hole is in the pad, though the land is wider than the pad"
        );
        assert_eq!(
            check_min_drill_diameter_in(&r, &profile, |at, diameter| {
                via_fits_pad_area(pad(0.10), at, diameter, ring)
            })
            .len(),
            1,
            "the same fine via cannot use the exception when its hole leaves the pad"
        );
        assert_eq!(
            check_min_drill_diameter_in(&r, &profile, |at, diameter| {
                via_fits_pad_area(pad(0.30), at, diameter, ring)
            })
            .len(),
            1,
            "nor beside the pad, under the courtyard"
        );
    }

    #[test]
    fn fine_drill_exception_does_not_use_a_diagonal_corner_of_a_turned_pad() {
        let profile = ManufacturerProfile::jlc_advanced();
        let ring = profile.via_in_pad_land_extra_nm / 2;
        // For a 0.23 mm pad turned 45 degrees, the conservative axis-aligned
        // square is inscribed in the pad's 0.23 mm-diameter inner circle.
        let side = mm_to_nm(0.23 / std::f64::consts::SQRT_2);
        let pad = Rect::from_center_half_extents(Point::new(0, 0), side / 2, side / 2);
        let via_land = mm_to_nm(0.30);
        assert!(via_fits_pad_area(pad, Point::new(0, 0), via_land, ring));

        // The hole at this diagonal offset fits the old axis-aligned pad box,
        // but its circular edge lies outside the actual rotated pad.
        let outside = Point::new(mm_to_nm(0.04), mm_to_nm(0.04));
        assert!(!via_fits_pad_area(pad, outside, via_land, ring));
    }

    #[test]
    fn annular_ring_flags_thin_pad() {
        let mut r = empty_routing();
        // 0.3 mm drill, 0.5 mm pad → 0.1 mm ring < 0.13 mm min.
        r.vias.push(Via {
            net: NetId(2),
            at: Point::new(0, 0),
            drill_nm: mm_to_nm(0.3),
            pad_diameter_nm: mm_to_nm(0.5),
        });
        let vs = check_min_annular_ring_in(&r, &jlc(), |_, _| false);
        assert_eq!(vs.len(), 1);
        assert_eq!(vs[0].code, "E-SYNTH-DRC-005");
    }

    #[test]
    fn annular_ring_accepts_generous_pad() {
        let mut r = empty_routing();
        // 0.3 mm drill, 0.6 mm pad → 0.15 mm ring ≥ 0.13 mm min.
        r.vias.push(Via {
            net: NetId(2),
            at: Point::new(0, 0),
            drill_nm: mm_to_nm(0.3),
            pad_diameter_nm: mm_to_nm(0.6),
        });
        assert!(check_min_annular_ring_in(&r, &jlc(), |_, _| false).is_empty());
    }

    /// JLCPCB's via-in-pad guide gives a filled and capped via's land as the
    /// drill plus 0.15 mm, a 0.075 mm ring. On a tier that offers via-in-pad a
    /// via at exactly that land is judged by the guide; on the standard tier,
    /// and for a via wider than the land but short of the plain floor, the
    /// plain ring floor still applies.
    #[test]
    fn a_via_at_the_via_in_pad_land_is_judged_by_the_guide_not_the_barrel_ring() {
        let via = |pad_mm: f64| {
            let mut r = empty_routing();
            r.vias.push(Via {
                net: NetId(2),
                at: Point::new(0, 0),
                drill_nm: mm_to_nm(0.2),
                pad_diameter_nm: mm_to_nm(pad_mm),
            });
            r
        };
        let advanced = ManufacturerProfile::jlc_advanced();
        assert!(check_min_annular_ring_in(&via(0.35), &advanced, |_, _| true).is_empty());
        assert_eq!(
            check_min_annular_ring_in(&via(0.35), &jlc(), |_, _| true).len(),
            1,
            "the standard tier does not fill and cap, so it keeps the floor"
        );
        assert_eq!(
            check_min_annular_ring_in(&via(0.40), &advanced, |_, _| true).len(),
            1,
            "a via wider than the land is an ordinary via"
        );
    }

    /// The via-in-pad land exempts a via only where a filled and capped via is
    /// declared: the same 0.35/0.20 mm via outside such a pad keeps the floor.
    #[test]
    fn an_ordinary_small_via_still_fails_the_annular_ring_floor() {
        let mut r = empty_routing();
        r.vias.push(Via {
            net: NetId(2),
            at: Point::new(0, 0),
            drill_nm: mm_to_nm(0.2),
            pad_diameter_nm: mm_to_nm(0.35),
        });
        let advanced = ManufacturerProfile::jlc_advanced();
        assert!(check_min_annular_ring_in(&r, &advanced, |_, _| true).is_empty());
        assert_eq!(
            check_min_annular_ring_in(&r, &advanced, |_, _| false).len(),
            1,
            "outside a declared under-pad escape the via is an ordinary one"
        );
    }

    #[test]
    fn drill_to_copper_flags_near_segment_on_other_net() {
        let mut r = empty_routing();
        // Via at origin, drill 0.3 mm → drill edge at 0.15 mm.
        // Segment on a *different* net at y = 0.25 mm (centre),
        // width 0.15 mm → segment edge at 0.175 mm. Edge-to-edge
        // gap = 0.025 mm; profile demands 0.2 mm.
        r.vias.push(Via {
            net: NetId(1),
            at: Point::new(0, 0),
            drill_nm: mm_to_nm(0.3),
            pad_diameter_nm: mm_to_nm(0.6),
        });
        r.segments.push(Segment {
            net: NetId(2),
            layer: Layer::Top,
            start: Point::new(mm_to_nm(-1.0), mm_to_nm(0.25)),
            end: Point::new(mm_to_nm(1.0), mm_to_nm(0.25)),
            width_nm: mm_to_nm(0.15),
        });
        let vs = check_min_drill_to_copper(&r, &jlc());
        assert_eq!(vs.len(), 1);
        assert_eq!(vs[0].code, "E-SYNTH-DRC-006");
        assert_eq!(vs[0].nets, vec![NetId(1), NetId(2)]);
    }

    #[test]
    fn drill_to_copper_ignores_same_net() {
        let mut r = empty_routing();
        r.vias.push(Via {
            net: NetId(1),
            at: Point::new(0, 0),
            drill_nm: mm_to_nm(0.3),
            pad_diameter_nm: mm_to_nm(0.6),
        });
        r.segments.push(Segment {
            net: NetId(1),
            layer: Layer::Top,
            start: Point::new(mm_to_nm(-1.0), mm_to_nm(0.25)),
            end: Point::new(mm_to_nm(1.0), mm_to_nm(0.25)),
            width_nm: mm_to_nm(0.15),
        });
        assert!(check_min_drill_to_copper(&r, &jlc()).is_empty());
    }

    #[test]
    fn drill_to_copper_accepts_well_spaced_segment() {
        let mut r = empty_routing();
        // Same setup but segment moved to y = 0.6 mm — gap = 0.375 mm.
        r.vias.push(Via {
            net: NetId(1),
            at: Point::new(0, 0),
            drill_nm: mm_to_nm(0.3),
            pad_diameter_nm: mm_to_nm(0.6),
        });
        r.segments.push(Segment {
            net: NetId(2),
            layer: Layer::Top,
            start: Point::new(mm_to_nm(-1.0), mm_to_nm(0.6)),
            end: Point::new(mm_to_nm(1.0), mm_to_nm(0.6)),
            width_nm: mm_to_nm(0.15),
        });
        assert!(check_min_drill_to_copper(&r, &jlc()).is_empty());
    }

    mod report {
        use super::*;

        fn clean_report() -> serde_json::Value {
            serde_json::json!({
                "$schema": "https://schemas.kicad.org/drc.v1.json",
                "kicad_version": "10.0.1",
                "coordinate_units": "mm",
                "violations": [],
                "unconnected_items": [],
                "schematic_parity": []
            })
        }

        #[test]
        fn a_clean_report_parses_to_no_violations() {
            let report = parse_drc_report(&clean_report()).expect("recognized report");
            assert!(report.violations.is_empty());
        }

        fn counts(errors: usize, unconnected: usize, warnings: usize) -> DrcCounts {
            DrcCounts {
                errors,
                unconnected,
                warnings,
            }
        }

        fn unconnected_item() -> serde_json::Value {
            serde_json::json!({
                "type": "unconnected_items",
                "severity": "error",
                "description": "Missing connection between items",
                "items": [
                    {"description": "Pad 1 [VBUS] of J1", "pos": {"x": 1.0, "y": 2.0}},
                    {"description": "Pad 1 [VBUS] of C1", "pos": {"x": 3.0, "y": 4.0}}
                ]
            })
        }

        fn warning(kind: &str) -> serde_json::Value {
            serde_json::json!({
                "type": kind,
                "severity": "warning",
                "description": "Advisory finding"
            })
        }

        #[test]
        fn unconnected_pads_are_counted_and_the_board_is_not_clean() {
            let mut report = clean_report();
            report["unconnected_items"] =
                serde_json::json!([unconnected_item(), unconnected_item()]);
            let parsed = parse_drc_report(&report).expect("recognized report");
            assert!(parsed.violations.is_empty(), "open nets are not violations");
            assert_eq!(parsed.counts, counts(0, 2, 0));
            assert!(!parsed.counts.is_clean());
        }

        #[test]
        fn warnings_alone_are_counted_and_the_board_is_not_clean() {
            let mut report = clean_report();
            report["violations"] =
                serde_json::json!([warning("silk_overlap"), warning("lib_footprint_issues")]);
            let parsed = parse_drc_report(&report).expect("recognized report");
            assert!(parsed.violations.is_empty(), "warnings are not violations");
            assert_eq!(parsed.counts, counts(0, 0, 2));
            assert!(!parsed.counts.is_clean());
        }

        #[test]
        fn an_all_zero_report_is_the_only_one_called_clean() {
            let parsed = parse_drc_report(&clean_report()).expect("recognized report");
            assert_eq!(parsed.counts, DrcCounts::default());
            assert!(parsed.counts.is_clean());
        }

        #[test]
        fn errors_unconnected_pads_and_warnings_are_counted_separately() {
            let report = serde_json::json!({
                "violations": [
                    {"type": "clearance", "severity": "error", "description": "Clearance"},
                    warning("silk_overlap")
                ],
                "unconnected_items": [unconnected_item()]
            });
            let parsed = parse_drc_report(&report).expect("recognized report");
            assert_eq!(parsed.violations.len(), 1);
            assert_eq!(parsed.counts, counts(1, 1, 1));
            assert!(!parsed.counts.is_clean());
        }

        #[test]
        fn errors_and_unconnected_pads_block_but_warnings_do_not() {
            assert_eq!(counts(0, 0, 3).blocking_count(), 0);
            assert_eq!(counts(1, 0, 0).blocking_count(), 1);
            assert_eq!(counts(0, 3, 0).blocking_count(), 3);
        }

        #[test]
        fn a_sparse_clean_report_is_still_recognized() {
            let sparse = serde_json::json!({ "kicad_version": "10.0.1" });
            assert!(parse_drc_report(&sparse).is_ok());
        }

        #[test]
        fn errors_become_violations_and_warnings_are_skipped() {
            let report = serde_json::json!({
                "violations": [
                    {
                        "type": "clearance",
                        "severity": "error",
                        "description": "Clearance violation",
                        "items": [{"reference": "R1", "pos": {"x": 1.5, "y": 2.5}}]
                    },
                    {
                        "type": "silk_overlap",
                        "severity": "warning",
                        "description": "Silkscreen overlap"
                    }
                ]
            });
            let violations = parse_drc_report(&report)
                .expect("recognized report")
                .violations;
            assert_eq!(violations.len(), 1, "warnings must not become violations");
            assert_eq!(violations[0].code, "E-KICAD-DRC-clearance");
            assert_eq!(violations[0].components, vec!["R1".to_string()]);
            assert_eq!(violations[0].pos_mm, Some((1.5, 2.5)));
        }

        #[test]
        fn a_foreign_document_is_unrecognized_not_clean() {
            for foreign in [
                serde_json::json!({}),
                serde_json::json!({"error": "could not open board"}),
                serde_json::json!([]),
                serde_json::Value::Null,
            ] {
                let (reason, _) = parse_drc_report(&foreign)
                    .expect_err("an unrecognized document must not read as clean");
                assert_eq!(reason, UnknownReason::ReportUnrecognized, "{foreign:?}");
            }
        }

        #[test]
        fn a_missing_report_is_report_missing() {
            let absent = std::env::temp_dir().join("synth_drc_absent_report_test.json");
            let _ = std::fs::remove_file(&absent);
            let (reason, detail) =
                read_drc_report(&absent).expect_err("a missing report is not evidence");
            assert_eq!(reason, UnknownReason::ReportMissing);
            assert!(detail.contains("no report"), "{detail}");
        }

        #[test]
        fn a_truncated_report_is_report_malformed() {
            let path = std::env::temp_dir().join("synth_drc_malformed_report_test.json");
            std::fs::write(&path, b"{\"violations\": [").expect("write truncated report");
            let (reason, _) = read_drc_report(&path).expect_err("invalid JSON is not evidence");
            assert_eq!(reason, UnknownReason::ReportMalformed);
            let _ = std::fs::remove_file(&path);
        }

        #[test]
        fn an_outdated_kicad_is_rejected_before_it_runs() {
            let (reason, _) = kicad_cli::version_rejection(Some("7.0.11"))
                .expect("KiCad 7 predates the JSON reports");
            assert_eq!(reason, UnknownReason::UnsupportedVersion);
        }
    }
}
