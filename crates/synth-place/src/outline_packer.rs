// SPDX-License-Identifier: Apache-2.0

//! Outline Island Network-Aware Passive Component Packer.
//!
//! Inspired by tscircuit's `calculate-packing` solver:
//! 1. Macro components (ICs, connectors, regulators) are placed first via CEM.
//! 2. Passives are packed largest-first, then smallest-first; the smaller
//!    envelope wins when it does not lengthen wiring or a decoupling distance.
//! 3. Maintains an outline hull (union of inflated AABBs of placed components).
//! 4. Probes boundary candidate positions that minimize distance to pads sharing `NetId`s.
//! 5. Evaluates 4 orthogonal rotations (0°, 90°, 180°, 270°) and selects the non-overlapping
//!    position with the lowest HPWL cost.

use std::collections::HashMap;

use synth_geometry::{Point, Rect, Rotation, mm_to_nm};
use synth_ir::{Board, ComponentId, NetId};

use crate::{ComponentPlacement, PadOffsetLookup, PlaceError, hpwl_total, overlaps_keepout};

/// Clearance gap kept around a placed macro (IC, connector, regulator) in
/// nanometres (3.0 mm): room for the fan-out of its pads. Dropping this to
/// 2.9 mm or below left `iot_sensor_board` with 17 unrouted nets instead of at
/// most 9 under the built-in router, so it stays.
const CLEARANCE_GAP_NM: i64 = 3_000_000;

/// Gap to keep around the already-placed component `id`.
fn gap_around(id: ComponentId, passives: &[ComponentId], passive_gap_nm: i64) -> i64 {
    if passives.contains(&id) {
        passive_gap_nm
    } else {
        CLEARANCE_GAP_NM
    }
}

/// Grid pitch for boundary probing in nanometres (0.5 mm).
const PROBE_PITCH_NM: i64 = 500_000;

/// Outline Hull tracking placed component extents inflated by clearance gap.
#[derive(Debug, Clone)]
pub struct OutlineHull {
    pub placed_rects: Vec<Rect>,
    exact_contact: bool,
}

impl Default for OutlineHull {
    fn default() -> Self {
        Self::new()
    }
}

impl OutlineHull {
    pub fn new() -> Self {
        Self {
            placed_rects: Vec::new(),
            exact_contact: true,
        }
    }

    /// Add a placed component to the outline hull: inflate its
    /// already-computed courtyard rect by `gap` (the macro or passive
    /// clearance gap) and record it as an obstacle.
    ///
    /// Takes the rect rather than a centre and half-extents because a placement
    /// anchor is footprint-relative: for a DIP or a long header the courtyard
    /// centre sits millimetres away from the anchor, so inflating an
    /// anchor-centred box builds a hull that does not actually cover the part.
    pub fn add_center(&mut self, courtyard: Rect, gap: i64) {
        self.placed_rects.push(Rect::new(
            Point::new(courtyard.min.x_nm - gap, courtyard.min.y_nm - gap),
            Point::new(courtyard.max.x_nm + gap, courtyard.max.y_nm + gap),
        ));
    }

    /// Require full cover against every hull rect instead of allowing exact
    /// contact.
    ///
    /// A board that docks a connector to a hard edge hint needs this: the
    /// boundary slots along that edge are where the solver docks it, so a
    /// passive packed exactly against a macro there can leave the connector
    /// no free slot and the hint is dropped.
    pub fn keep_full_clearance(&mut self) {
        self.exact_contact = false;
    }

    /// Generate candidate probe points along the exposed perimeter of placed components.
    pub fn sample_boundary_candidates(
        &self,
        target: Point,
        usable: Rect,
        half_w: i64,
        half_h: i64,
    ) -> Vec<Point> {
        let mut candidates = Vec::new();
        if self.placed_rects.is_empty() {
            candidates.push(target);
            return candidates;
        }

        // Sample points around the perimeter of each inflated rectangle in the hull
        for rect in &self.placed_rects {
            let min_x = rect.min.x_nm.max(usable.min.x_nm);
            let max_x = rect.max.x_nm.min(usable.max.x_nm);
            let min_y = rect.min.y_nm.max(usable.min.y_nm);
            let max_y = rect.max.y_nm.min(usable.max.y_nm);

            // Top edge (min_y - half_h) & bottom edge (max_y + half_h)
            let mut x = min_x;
            while x <= max_x {
                candidates.push(Point::new(x, min_y - half_h));
                candidates.push(Point::new(x, max_y + half_h));
                x += PROBE_PITCH_NM;
            }

            // Left edge (min_x - half_w) & right edge (max_x + half_w)
            let mut y = min_y;
            while y <= max_y {
                candidates.push(Point::new(min_x - half_w, y));
                candidates.push(Point::new(max_x + half_w, y));
                y += PROBE_PITCH_NM;
            }
        }

        // Sort candidates by Euclidean distance to target pad centroid
        candidates.sort_by_key(|p| (p.x_nm - target.x_nm).pow(2) + (p.y_nm - target.y_nm).pow(2));
        candidates.dedup();
        candidates.retain(|pt| {
            let cand_rect = Rect::from_center_half_extents(*pt, half_w, half_h);
            self.placed_rects.iter().all(|r| {
                if self.exact_contact {
                    !overlaps_interior(cand_rect, *r)
                } else {
                    !cand_rect.intersects(r)
                }
            })
        });
        candidates.truncate(150); // Keep top 150 closest boundary candidates
        candidates
    }
}

/// Pack passive components along the outline hull of placed macros.
///
/// Two packing orders are tried: largest part first, which gives the big parts
/// the open boundary slots, and smallest part first, which lets them fill the
/// pockets between macros before a large part blocks the approach. The first
/// order is the fallback because it always finishes today; the second is kept
/// only when it leaves a strictly smaller courtyard envelope without
/// lengthening the wiring or the maximum decoupling distance. A board whose parts
/// already pack well therefore comes out of here unchanged.
pub(crate) fn pack_passives_along_outline(
    board: &Board,
    placements: &mut Vec<ComponentPlacement>,
    passives: &[ComponentId],
    courtyard_lookup: &HashMap<ComponentId, (f64, f64)>,
    courtyard_offset_lookup: &HashMap<ComponentId, (f64, f64)>,
    pad_offsets: &PadOffsetLookup,
    usable: Rect,
    wrap_rings: bool,
) -> Result<(), PlaceError> {
    let mut largest_first = passives.to_vec();
    largest_first.sort_by(|a, b| {
        let (wa, ha) = courtyard_lookup[a];
        let (wb, hb) = courtyard_lookup[b];
        (wb * hb).partial_cmp(&(wa * ha)).unwrap()
    });
    let smallest_first: Vec<ComponentId> = largest_first.iter().rev().copied().collect();

    let base = placements.clone();
    let mut best = base.clone();
    pack_passives_in_order(
        board,
        &mut best,
        passives,
        &largest_first,
        courtyard_lookup,
        courtyard_offset_lookup,
        pad_offsets,
        usable,
        wrap_rings,
    )?;
    let best_area = envelope_area_mm2(&best, courtyard_lookup, courtyard_offset_lookup);
    let best_hpwl = hpwl_total(board, &best, pad_offsets);
    let best_decoupling = crate::score::score_placement(
        board,
        &crate::Placement {
            board_outline: usable,
            components: best.clone(),
        },
    )
    .max_decoupling_distance_mm;

    let mut alternative = base;
    if pack_passives_in_order(
        board,
        &mut alternative,
        passives,
        &smallest_first,
        courtyard_lookup,
        courtyard_offset_lookup,
        pad_offsets,
        usable,
        wrap_rings,
    )
    .is_ok()
    {
        let area = envelope_area_mm2(&alternative, courtyard_lookup, courtyard_offset_lookup);
        let hpwl = hpwl_total(board, &alternative, pad_offsets);
        let decoupling = crate::score::score_placement(
            board,
            &crate::Placement {
                board_outline: usable,
                components: alternative.clone(),
            },
        )
        .max_decoupling_distance_mm;
        if area < best_area && hpwl <= best_hpwl && decoupling <= best_decoupling {
            best = alternative;
        }
    }
    *placements = best;
    Ok(())
}

/// Area of the box around every courtyard in `placements`, in square
/// millimetres. The fitted outline is this box plus an edge margin, so it is
/// the size a packing order is judged on.
fn envelope_area_mm2(
    placements: &[ComponentPlacement],
    courtyard_lookup: &HashMap<ComponentId, (f64, f64)>,
    courtyard_offset_lookup: &HashMap<ComponentId, (f64, f64)>,
) -> f64 {
    let mut min_x = i64::MAX;
    let mut min_y = i64::MAX;
    let mut max_x = i64::MIN;
    let mut max_y = i64::MIN;
    for p in placements {
        let (w_mm, h_mm) = courtyard_lookup[&p.id];
        let rect = crate::courtyard_rect_for_placement(
            p,
            w_mm,
            h_mm,
            courtyard_offset_lookup.get(&p.id).copied(),
            0,
        );
        min_x = min_x.min(rect.min.x_nm);
        min_y = min_y.min(rect.min.y_nm);
        max_x = max_x.max(rect.max.x_nm);
        max_y = max_y.max(rect.max.y_nm);
    }
    if min_x > max_x || min_y > max_y {
        return 0.0;
    }
    synth_geometry::nm_to_mm(max_x - min_x) * synth_geometry::nm_to_mm(max_y - min_y)
}

/// Pack every passive in `order` along the hull built from `placements`.
/// How far a per-pin decoupling capacitor's courtyard may sit from the pad it
/// decouples, when no rule declares its own.
///
/// 3 mm — the loop length a 100 nF cap really wants — is not satisfiable
/// beside an IC: the placer keeps a 3 mm routing channel around every macro's
/// courtyard and an IC's power pads sit about a millimetre inside it, so the
/// closest legal spot is already ~4 mm from the pad. 5 mm is the smallest
/// distance that clears that channel with room to spare, and it is still far
/// inside the 11 mm the HPWL rail centroid used to leave.
pub(crate) const PER_PIN_DECOUPLING_DISTANCE_MM: f64 = 5.0;

/// The pin pad every per-pin decoupling capacitor is bound to, and how far it
/// may sit from that pad, by component.
///
/// The distance is the smallest `max_distance_mm` any `required_decoupling`
/// rule on the anchor part declares for the bound pin, or
/// [`PER_PIN_DECOUPLING_DISTANCE_MM`] when none does. Only placed anchors
/// contribute: the capacitor packs after the macros, so an unplaced anchor
/// has no pad to measure from and the cap takes the ordinary rail centroid.
fn per_pin_decoupling_targets(
    board: &Board,
    placements: &[ComponentPlacement],
    pad_offsets: &PadOffsetLookup,
) -> HashMap<ComponentId, (Point, f64)> {
    let by_id: HashMap<ComponentId, &ComponentPlacement> =
        placements.iter().map(|p| (p.id, p)).collect();
    let mut out = HashMap::new();
    for cluster in synth_ir::recognize_clusters(board) {
        let Some(anchor) = board.component(cluster.anchor) else {
            continue;
        };
        let Some(anchor_placed) = by_id.get(&cluster.anchor) else {
            continue;
        };
        for member in &cluster.members {
            if member.role != synth_ir::MemberRole::DecouplingCap {
                continue;
            }
            let pin = member.binding.anchor_pin.0;
            let offset = pad_offsets
                .lookup(cluster.anchor, pin as usize)
                .unwrap_or((0, 0));
            let pad = crate::apply_rotation(**anchor_placed, offset);
            let pin_name = anchor
                .part
                .as_ref()
                .and_then(|p| p.pins.get(pin as usize))
                .map(|p| p.name.clone());
            let declared = anchor.part.as_ref().and_then(|p| {
                p.required_decoupling
                    .iter()
                    .filter(|rule| {
                        pin_name
                            .as_deref()
                            .is_some_and(|name| rule.net.eq_ignore_ascii_case(name))
                    })
                    .filter_map(|rule| rule.max_distance_mm)
                    .fold(None, |best: Option<f64>, value| {
                        Some(best.map_or(value, |best| best.min(value)))
                    })
            });
            out.insert(
                member.component,
                (pad, declared.unwrap_or(PER_PIN_DECOUPLING_DISTANCE_MM)),
            );
        }
    }
    out
}

fn pack_passives_in_order(
    board: &Board,
    placements: &mut Vec<ComponentPlacement>,
    passives: &[ComponentId],
    order: &[ComponentId],
    courtyard_lookup: &HashMap<ComponentId, (f64, f64)>,
    courtyard_offset_lookup: &HashMap<ComponentId, (f64, f64)>,
    pad_offsets: &PadOffsetLookup,
    usable: Rect,
    wrap_rings: bool,
) -> Result<(), PlaceError> {
    let mut hull = OutlineHull::new();
    let exact_contact = !board.components.iter().any(crate::is_edge_flush_connector);
    if !exact_contact {
        hull.keep_full_clearance();
    }

    // 1. Build initial hull from placed macro components
    for p in placements.iter() {
        let (w_mm, h_mm) = courtyard_lookup[&p.id];
        let offset = courtyard_offset_lookup.get(&p.id).copied();
        let rect = crate::courtyard_rect_for_placement(p, w_mm, h_mm, offset, 0);
        hull.add_center(rect, CLEARANCE_GAP_NM);
    }

    // 2. Map nets to placed pads for quick target centroid lookup
    let mut net_pad_positions: HashMap<NetId, Vec<Point>> = HashMap::new();
    update_net_pad_positions(board, placements, pad_offsets, &mut net_pad_positions);

    // Per-pin decoupling capacitors (absmach/synth#377): a cap the cluster
    // recognizer bound to an IC's supply/vref pin belongs beside that pad,
    // not at the centroid of the rail it draws from. The macro that carries
    // the pin is already placed, so the pad position is known here.
    let decoupling_targets = per_pin_decoupling_targets(board, placements, pad_offsets);

    // 3. Pack each passive component
    for &comp_id in order {
        let (w_mm, h_mm) = courtyard_lookup[&comp_id];
        let unrot_half_w = mm_to_nm(w_mm) / 2;
        let unrot_half_h = mm_to_nm(h_mm) / 2;
        let passive_offset = courtyard_offset_lookup
            .get(&comp_id)
            .copied()
            .unwrap_or((0.0, 0.0));

        // Find connected target nets for this component
        let comp_nets = get_component_nets(board, comp_id);
        let target_point = decoupling_targets
            .get(&comp_id)
            .map(|(pad, _)| *pad)
            .or_else(|| compute_target_centroid(board, &comp_nets, &net_pad_positions))
            .unwrap_or_else(|| {
                Point::new(
                    i64::midpoint(usable.min.x_nm, usable.max.x_nm),
                    i64::midpoint(usable.min.y_nm, usable.max.y_nm),
                )
            });

        let candidates =
            hull.sample_boundary_candidates(target_point, usable, unrot_half_w, unrot_half_h);

        let mut best_choice: Option<(Point, Rotation, i64)> = None;
        let mut best_near_choice: Option<(Point, Rotation, i64)> = None;
        let decoupling_limit = decoupling_targets
            .get(&comp_id)
            .map_or(i64::MAX, |(_, limit)| mm_to_nm(*limit));
        let limit_nm2 = decoupling_limit.saturating_mul(decoupling_limit);
        // The passive gap follows the part margin so a board placed at a
        // tighter margin is not repacked at the 1.5 mm default.
        let passive_gap_nm = mm_to_nm(crate::default_part_margin_mm());

        for cand in &candidates {
            for &rot in &[
                Rotation::Zero,
                Rotation::Ninety,
                Rotation::OneEighty,
                Rotation::TwoSeventy,
            ] {
                let cand_rect = crate::courtyard_rect_at_anchor(
                    *cand,
                    rot,
                    unrot_half_w,
                    unrot_half_h,
                    passive_offset,
                    0,
                );

                // Check bounds, courtyard collisions, and keepout regions
                if !usable.contains(cand_rect.min) || !usable.contains(cand_rect.max) {
                    continue;
                }
                if intersects_placed(
                    cand_rect,
                    passives,
                    placements,
                    courtyard_lookup,
                    courtyard_offset_lookup,
                    exact_contact,
                    passive_gap_nm,
                ) {
                    continue;
                }
                let temp_placed: Vec<(ComponentId, Rect)> = placements
                    .iter()
                    .map(|p| {
                        let (w, h) = courtyard_lookup[&p.id];
                        (
                            p.id,
                            crate::courtyard_rect_for_placement(
                                p,
                                w,
                                h,
                                courtyard_offset_lookup.get(&p.id).copied(),
                                0,
                            ),
                        )
                    })
                    .collect();
                if overlaps_keepout(cand_rect, comp_id, board, usable, |pid| {
                    temp_placed
                        .iter()
                        .find(|(placed_id, _)| *placed_id == pid)
                        .map(|(_, r)| *r)
                }) {
                    continue;
                }

                // Temporary placement to score HPWL
                let trial = ComponentPlacement {
                    id: comp_id,
                    center: *cand,
                    rotation: rot,
                    layer: synth_geometry::Layer::Top,
                };
                placements.push(trial);
                let cost = hpwl_total(board, placements, pad_offsets);
                placements.pop();

                if best_choice
                    .as_ref()
                    .is_none_or(|(_, _, best_cost)| cost < *best_cost)
                {
                    best_choice = Some((*cand, rot, cost));
                }
                // A spot whose courtyard reaches within the declared distance
                // of the pin pad is a better decoupling spot than any farther
                // one, however well it scores on wire length: the capacitor's
                // job is the local charge, not the average rail.
                if let Some((pad, _)) = decoupling_targets.get(&comp_id) {
                    let dx = (cand_rect.min.x_nm - pad.x_nm)
                        .max(pad.x_nm - cand_rect.max.x_nm)
                        .max(0);
                    let dy = (cand_rect.min.y_nm - pad.y_nm)
                        .max(pad.y_nm - cand_rect.max.y_nm)
                        .max(0);
                    if dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy)) <= limit_nm2
                        && best_near_choice
                            .as_ref()
                            .is_none_or(|(_, _, best_cost)| cost < *best_cost)
                    {
                        best_near_choice = Some((*cand, rot, cost));
                    }
                }
            }
        }

        // Apply best placement or fallback legal position search. A per-pin
        // decoupling capacitor prefers the closest HPWL-winning candidate
        // within its pin's distance; only when no candidate gets that close
        // does the global HPWL winner stand, and the review names the
        // achieved distance.
        let choice = best_near_choice.or(best_choice);
        if let Some((best_pt, best_rot, _)) = choice {
            let placement = ComponentPlacement {
                id: comp_id,
                center: best_pt,
                rotation: best_rot,
                layer: synth_geometry::Layer::Top,
            };
            placements.push(placement);
            hull.add_center(
                crate::courtyard_rect_for_placement(
                    &placement,
                    w_mm,
                    h_mm,
                    Some(passive_offset),
                    0,
                ),
                passive_gap_nm,
            );
            update_net_pad_positions(board, placements, pad_offsets, &mut net_pad_positions);
        } else {
            let (fallback_pt, fallback_probes) = find_nearest_legal_slot(
                comp_id,
                board,
                target_point,
                unrot_half_w,
                unrot_half_h,
                passive_offset,
                usable,
                placements,
                passives,
                courtyard_lookup,
                courtyard_offset_lookup,
                exact_contact,
                wrap_rings,
            );
            if let Some(fallback_pt) = fallback_pt {
                let fallback = ComponentPlacement {
                    id: comp_id,
                    center: fallback_pt,
                    rotation: Rotation::Zero,
                    layer: synth_geometry::Layer::Top,
                };
                placements.push(fallback);
                hull.add_center(
                    crate::courtyard_rect_for_placement(
                        &fallback,
                        w_mm,
                        h_mm,
                        Some(passive_offset),
                        0,
                    ),
                    passive_gap_nm,
                );
                update_net_pad_positions(board, placements, pad_offsets, &mut net_pad_positions);
            } else {
                let refdes = board
                    .component(comp_id)
                    .map_or_else(|| format!("#{}", comp_id.0), |c| c.refdes.clone());
                return Err(PlaceError::NoLegalPosition {
                    refdes,
                    board_w_mm: synth_geometry::nm_to_mm(usable.width_nm()),
                    board_h_mm: synth_geometry::nm_to_mm(usable.height_nm()),
                    tried: candidates.len() + fallback_probes,
                });
            }
        }
    }
    Ok(())
}

fn find_nearest_legal_slot(
    id: ComponentId,
    board: &Board,
    target: Point,
    unrot_half_w: i64,
    unrot_half_h: i64,
    passive_offset: (f64, f64),
    usable: Rect,
    placements: &[ComponentPlacement],
    passives: &[ComponentId],
    courtyard_lookup: &HashMap<ComponentId, (f64, f64)>,
    courtyard_offset_lookup: &HashMap<ComponentId, (f64, f64)>,
    exact_contact: bool,
    wrap_rings: bool,
) -> (Option<Point>, usize) {
    let pitch = 500_000; // 0.5 mm grid step
    let mut tried = 0_usize;
    let passive_gap_nm = mm_to_nm(crate::default_part_margin_mm());
    let temp_placed: Vec<(ComponentId, Rect)> = placements
        .iter()
        .map(|p| {
            let (w, h) = courtyard_lookup[&p.id];
            (
                p.id,
                crate::courtyard_rect_for_placement(
                    p,
                    w,
                    h,
                    courtyard_offset_lookup.get(&p.id).copied(),
                    0,
                ),
            )
        })
        .collect();
    let legal = |cand: Point| {
        let cand_rect = crate::courtyard_rect_at_anchor(
            cand,
            Rotation::Zero,
            unrot_half_w,
            unrot_half_h,
            passive_offset,
            0,
        );
        usable.contains(cand_rect.min)
            && usable.contains(cand_rect.max)
            && !intersects_placed(
                cand_rect,
                passives,
                placements,
                courtyard_lookup,
                courtyard_offset_lookup,
                exact_contact,
                passive_gap_nm,
            )
            && !overlaps_keepout(cand_rect, id, board, usable, |pid| {
                temp_placed
                    .iter()
                    .find(|(placed_id, _)| *placed_id == pid)
                    .map(|(_, r)| *r)
            })
    };

    // The eight compass/diagonal probes stay first so a board that already
    // places through this fallback gets the same slot it gets today.
    for ring in 1..100 {
        let offset = ring * pitch;
        let coords = [
            Point::new(target.x_nm + offset, target.y_nm),
            Point::new(target.x_nm - offset, target.y_nm),
            Point::new(target.x_nm, target.y_nm + offset),
            Point::new(target.x_nm, target.y_nm - offset),
            Point::new(target.x_nm + offset, target.y_nm + offset),
            Point::new(target.x_nm - offset, target.y_nm - offset),
            Point::new(target.x_nm + offset, target.y_nm - offset),
            Point::new(target.x_nm - offset, target.y_nm + offset),
        ];
        for cand in coords {
            tried += 1;
            if legal(cand) {
                return (Some(cand), tried);
            }
        }
    }

    // The eight probes miss the pockets between their rays. A dense board can
    // leave a legal slot only there (E-SYNTH-PLACE-002), so walk the whole ring
    // at the same pitch. This second pass runs only after the ray probes found
    // nothing, so it cannot move a placement that already worked, and only on
    // the retry of a solve that failed as written.
    if !wrap_rings {
        return (None, tried);
    }
    // The courtyard sits at anchor + offset, so the anchors that keep it on the
    // canvas are the board's range shifted the other way. Without the shift the
    // ring stops short on the side the offset moves the courtyard toward.
    let off_x = mm_to_nm(passive_offset.0);
    let off_y = mm_to_nm(passive_offset.1);
    let centre_min_x = usable.min.x_nm - off_x + unrot_half_w;
    let centre_max_x = usable.max.x_nm - off_x - unrot_half_w;
    let centre_min_y = usable.min.y_nm - off_y + unrot_half_h;
    let centre_max_y = usable.max.y_nm - off_y - unrot_half_h;
    let reach = (centre_min_x - target.x_nm)
        .abs()
        .max((centre_max_x - target.x_nm).abs())
        .max((centre_min_y - target.y_nm).abs())
        .max((centre_max_y - target.y_nm).abs());
    let max_ring = (reach + pitch - 1) / pitch;
    let mut ring_points = Vec::new();
    for ring in 1..=max_ring {
        let offset = ring * pitch;
        ring_points.clear();
        let mut d = -offset;
        while d <= offset {
            ring_points.push((d, -offset));
            ring_points.push((d, offset));
            d += pitch;
        }
        let mut d = -offset + pitch;
        while d < offset {
            ring_points.push((-offset, d));
            ring_points.push((offset, d));
            d += pitch;
        }
        for (dx, dy) in ring_points.drain(..) {
            tried += 1;
            let cand = Point::new(target.x_nm + dx, target.y_nm + dy);
            if legal(cand) {
                return (Some(cand), tried);
            }
        }
    }
    (None, tried)
}

fn get_component_nets(board: &Board, id: ComponentId) -> Vec<NetId> {
    let mut nets = Vec::new();
    for net in &board.nets {
        if net.endpoints.iter().any(|ep| ep.component == id) {
            nets.push(net.id);
        }
    }
    nets
}

/// Endpoint count above which a net is treated as a distribution rail rather
/// than a local connection when choosing where to pack a passive.
const RAIL_FANOUT: usize = 8;

fn compute_target_centroid(
    board: &Board,
    nets: &[NetId],
    net_pad_positions: &HashMap<NetId, Vec<Point>>,
) -> Option<Point> {
    // A rail's pads are spread across the whole board, so letting it pull on
    // the centroid drags a part toward the middle of the board. Most designs
    // leave nets unnamed (`net_0`, ...), so names alone miss the rails:
    // also recognise declared power nets, ground by pin name, and
    // high-fanout nets (the same structural test the router uses for planes).
    let is_global_rail = |net_id: NetId| -> bool {
        let Some(net) = board.nets.iter().find(|n| n.id == net_id) else {
            return false;
        };
        let name = net.name.to_lowercase();
        let named_rail = matches!(name.as_str(), "gnd" | "vcc" | "vdd" | "3v3" | "5v" | "vbus");
        let ground_pins = net.endpoints.iter().any(|ep| {
            board
                .component(ep.component)
                .and_then(|c| c.part.as_ref())
                .and_then(|p| p.pins.get(ep.pin.0 as usize))
                .is_some_and(|pin| {
                    let pin_name = pin.name.to_lowercase();
                    pin_name.contains("gnd") || pin_name.contains("vss")
                })
        });
        named_rail || net.voltage.is_some() || ground_pins || net.endpoints.len() > RAIL_FANOUT
    };

    let local_nets: Vec<NetId> = nets
        .iter()
        .copied()
        .filter(|&id| !is_global_rail(id))
        .collect();
    let target_nets = if local_nets.is_empty() {
        nets
    } else {
        &local_nets
    };

    let mut sum_x = 0_i64;
    let mut sum_y = 0_i64;
    let mut count = 0_i64;

    for &net_id in target_nets {
        if let Some(pts) = net_pad_positions.get(&net_id) {
            for pt in pts {
                sum_x += pt.x_nm;
                sum_y += pt.y_nm;
                count += 1;
            }
        }
    }

    if count == 0 {
        None
    } else {
        Some(Point::new(sum_x / count, sum_y / count))
    }
}

fn update_net_pad_positions(
    board: &Board,
    placements: &[ComponentPlacement],
    pad_offsets: &PadOffsetLookup,
    net_pad_positions: &mut HashMap<NetId, Vec<Point>>,
) {
    net_pad_positions.clear();
    let place_map: HashMap<ComponentId, &ComponentPlacement> =
        placements.iter().map(|p| (p.id, p)).collect();

    for net in &board.nets {
        let mut pts = Vec::new();
        for ep in &net.endpoints {
            if let Some(p) = place_map.get(&ep.component) {
                let (off_x, off_y) = pad_offsets
                    .lookup(ep.component, ep.pin.0 as usize)
                    .unwrap_or((0, 0));
                let (rx, ry) = p.rotation.rotate_offset(off_x, off_y);
                pts.push(Point::new(p.center.x_nm + rx, p.center.y_nm + ry));
            }
        }
        if !pts.is_empty() {
            net_pad_positions.insert(net.id, pts);
        }
    }
}

/// True when the two rectangles share interior area. Merely touching along an
/// edge or at a corner is not an overlap: a courtyard sitting exactly at the
/// required gap is legal. Testing full intersection instead rejected every
/// boundary probe the hull generates (they all land exactly on the inflated
/// edge), so each passive fell through to the ring search.
fn overlaps_interior(a: Rect, b: Rect) -> bool {
    a.min.x_nm < b.max.x_nm
        && a.max.x_nm > b.min.x_nm
        && a.min.y_nm < b.max.y_nm
        && a.max.y_nm > b.min.y_nm
}

fn intersects_placed(
    rect: Rect,
    passives: &[ComponentId],
    placements: &[ComponentPlacement],
    courtyard_lookup: &HashMap<ComponentId, (f64, f64)>,
    courtyard_offset_lookup: &HashMap<ComponentId, (f64, f64)>,
    exact_contact: bool,
    passive_gap_nm: i64,
) -> bool {
    for p in placements {
        let (w_mm, h_mm) = courtyard_lookup[&p.id];
        let p_rect = crate::courtyard_rect_for_placement(
            p,
            w_mm,
            h_mm,
            courtyard_offset_lookup.get(&p.id).copied(),
            gap_around(p.id, passives, passive_gap_nm),
        );
        let overlap = if exact_contact {
            overlaps_interior(rect, p_rect)
        } else {
            rect.intersects(&p_rect)
        };
        if overlap {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use synth_geometry::Layer;

    fn mm(value: f64) -> i64 {
        mm_to_nm(value)
    }

    fn placed(id: u32, x_mm: f64, y_mm: f64) -> ComponentPlacement {
        ComponentPlacement {
            id: ComponentId(id),
            center: Point::new(mm(x_mm), mm(y_mm)),
            rotation: Rotation::Zero,
            layer: Layer::Top,
        }
    }

    fn board_with_resistors(count: usize) -> Board {
        use std::fmt::Write as _;
        let mut components = String::new();
        for n in 1..=count {
            let _ = writeln!(components, " component R{n}: resistor \"r_generic_0603\"");
        }
        crate::tests::board_from_source(
            &format!("board \"blocked\" {{\n layers 2\n{components}}}"),
            "blocked.synth",
        )
    }

    fn slot(
        board: &Board,
        placements: &[ComponentPlacement],
        id: ComponentId,
        target: Point,
        usable: Rect,
        sizes: &HashMap<ComponentId, (f64, f64)>,
        wrap_rings: bool,
    ) -> (Option<Point>, usize) {
        find_nearest_legal_slot(
            id,
            board,
            target,
            mm(0.5),
            mm(0.5),
            (0.0, 0.0),
            usable,
            placements,
            &placements.iter().map(|p| p.id).collect::<Vec<_>>(),
            sizes,
            &HashMap::new(),
            true,
            wrap_rings,
        )
    }

    #[test]
    fn the_error_reports_the_positions_it_actually_tried() {
        let board = board_with_resistors(2);
        let blocker = board.components[0].id;
        let part = board.components[1].id;
        let sizes = HashMap::from([(blocker, (10.0, 10.0)), (part, (1.0, 1.0))]);
        let usable = Rect::new(Point::new(0, 0), Point::new(mm(10.0), mm(10.0)));
        let mut placements = vec![placed(blocker.0, 5.0, 5.0)];
        let err = pack_passives_along_outline(
            &board,
            &mut placements,
            &[part],
            &sizes,
            &HashMap::new(),
            &crate::build_pad_offset_lookup(&board),
            usable,
            true,
        )
        .unwrap_err();
        let PlaceError::NoLegalPosition { tried, .. } = &err else {
            panic!("expected NoLegalPosition, got {err:?}");
        };
        // 99 compass rings of 8, then the whole ring at 0.5 mm pitch out to the
        // 4.5 mm a 1 mm part can still reach on a 10 mm board: 8 * (1 + .. + 9).
        let expected = 99 * 8 + 8 * (1 + 2 + 3 + 4 + 5 + 6 + 7 + 8 + 9);
        assert_eq!(*tried, expected);
        assert!(
            err.to_string()
                .contains(&format!("after {expected} positions tried")),
            "the message must carry the real count: {err}"
        );
    }

    #[test]
    fn the_ring_bound_follows_the_courtyard_offset() {
        let board = board_with_resistors(2);
        let blocker = board.components[0].id;
        let part = board.components[1].id;
        let sizes = HashMap::from([(blocker, (10.0, 10.0)), (part, (1.0, 1.0))]);
        let usable = Rect::new(Point::new(0, 0), Point::new(mm(10.0), mm(10.0)));
        let placements = [placed(blocker.0, 5.0, 5.0)];
        // A courtyard 20 mm right of its anchor only fits at anchors -19.5 to
        // -10.5 mm. The ring must reach that range, not stop at the board's.
        let (slot, tried) = find_nearest_legal_slot(
            part,
            &board,
            Point::new(mm(5.0), mm(5.0)),
            mm(0.5),
            mm(0.5),
            (20.0, 0.0),
            usable,
            &placements,
            &[part],
            &sizes,
            &HashMap::new(),
            true,
            true,
        );
        assert_eq!(slot, None, "the blocker covers every anchor");
        let expected = 99 * 8 + 8 * (1..=49).sum::<usize>();
        assert_eq!(tried, expected);
    }

    #[test]
    fn a_negative_courtyard_offset_shifts_the_ring_bound_the_other_way() {
        let board = board_with_resistors(2);
        let blocker = board.components[0].id;
        let part = board.components[1].id;
        let sizes = HashMap::from([(blocker, (10.0, 10.0)), (part, (1.0, 1.0))]);
        let usable = Rect::new(Point::new(0, 0), Point::new(mm(10.0), mm(10.0)));
        let placements = [placed(blocker.0, 5.0, 5.0)];
        let call = |offset: (f64, f64)| {
            find_nearest_legal_slot(
                part,
                &board,
                Point::new(mm(5.0), mm(5.0)),
                mm(0.5),
                mm(0.5),
                offset,
                usable,
                &placements,
                &[part],
                &sizes,
                &HashMap::new(),
                true,
                true,
            )
        };
        let (slot, tried) = call((-20.0, 0.0));
        assert_eq!(slot, None, "the blocker covers every anchor");
        assert_eq!(tried, call((20.0, 0.0)).1, "the bound is symmetric in sign");
    }

    #[test]
    fn the_fallback_finds_a_slot_between_the_compass_rays() {
        let board = board_with_resistors(5);
        let ids: Vec<ComponentId> = board.components.iter().map(|c| c.id).collect();
        // Pinned parts tile a 40 x 40 mm board except for a 5 x 5 mm pocket in
        // the sector between the +x axis and the +45 diagonal (x 32..37,
        // y 26..31 mm). The pocket is off every compass and diagonal ray, so
        // the eight-point ring search never sees it.
        let placements = [
            placed(ids[0].0, 20.0, 13.0),
            placed(ids[1].0, 16.0, 28.5),
            placed(ids[2].0, 38.5, 28.5),
            placed(ids[3].0, 20.0, 35.5),
        ];
        let sizes = HashMap::from([
            (ids[0], (40.0, 26.0)),
            (ids[1], (32.0, 5.0)),
            (ids[2], (3.0, 5.0)),
            (ids[3], (40.0, 9.0)),
            (ids[4], (1.0, 1.0)),
        ]);
        let usable = Rect::new(Point::new(0, 0), Point::new(mm(40.0), mm(40.0)));
        let target = Point::new(mm(20.0), mm(20.0));
        // The as-written pass stays on the eight rays and cannot reach it.
        let (as_written, _) = slot(&board, &placements, ids[4], target, usable, &sizes, false);
        assert_eq!(as_written, None, "the rays must not see the pocket");
        // The retry walks the ring and finds it.
        let (slot, _) = slot(&board, &placements, ids[4], target, usable, &sizes, true);
        let slot = slot.expect("the ring finds the pocket");
        assert!(
            (mm(34.0)..=mm(35.0)).contains(&slot.x_nm)
                && (mm(28.0)..=mm(29.0)).contains(&slot.y_nm),
            "expected a point in the pocket, got ({}, {}) nm",
            slot.x_nm,
            slot.y_nm
        );
    }
}
