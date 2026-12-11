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

/// Rings of compass and diagonal probe points the passive fallback tries before
/// it walks the grid; 99 rings at 0.5 mm is the 49.5 mm reach.
const RAY_RINGS: i64 = 100;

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
            let (fallback, fallback_probes) = find_legal_slot(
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
                decoupling_targets
                    .get(&comp_id)
                    .map(|(pad, _)| (*pad, decoupling_limit)),
            );
            if let Some((fallback_pt, fallback_rot)) = fallback {
                let fallback = ComponentPlacement {
                    id: comp_id,
                    center: fallback_pt,
                    rotation: fallback_rot,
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
                    retry_refdes: None,
                });
            }
        }
    }
    Ok(())
}

/// Find a legal slot for a passive that no hull candidate accepted.
///
/// Two stages. The eight compass and diagonal probe rays go first, out to
/// 49.5 mm, so a board that already places through this fallback keeps the
/// slot it gets today. With `wrap_rings` set (the retry of a solve that failed
/// as written), every other 0.5 mm grid anchor the canvas allows is then tried
/// nearest first, by `(distance², dy, dx)`, so equal-distance ties resolve the
/// same way on every board. The result is not the globally nearest slot: a ray
/// point beats a closer pocket that sits off the rays.
///
/// A part with a decoupling `target` (pad, limit) prefers a slot within the
/// limit, as the hull candidates do: any slot within it beats a nearer one
/// beyond it. When none is within the limit the nearest legal slot stands, and
/// the review reports the achieved distance against the limit.
///
/// Returns the anchor and rotation, and the number of (position, rotation)
/// probes made.
fn find_legal_slot(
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
    decoupling: Option<(Point, i64)>,
) -> (Option<(Point, Rotation)>, usize) {
    let pitch = 500_000; // 0.5 mm grid step
    let mut tried = 0_usize;
    let passive_gap_nm = mm_to_nm(crate::default_part_margin_mm());
    let placed_rects: HashMap<ComponentId, Rect> = placements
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
    let courtyard_at = |cand: Point, rotation: Rotation| {
        crate::courtyard_rect_at_anchor(
            cand,
            rotation,
            unrot_half_w,
            unrot_half_h,
            passive_offset,
            0,
        )
    };
    // The same gap the hull candidates are held to: courtyard to pin pad.
    let within_decoupling_limit = |rect: Rect| {
        decoupling.is_none_or(|(pad, limit)| {
            let dx = (rect.min.x_nm - pad.x_nm)
                .max(pad.x_nm - rect.max.x_nm)
                .max(0);
            let dy = (rect.min.y_nm - pad.y_nm)
                .max(pad.y_nm - rect.max.y_nm)
                .max(0);
            dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))
                <= limit.saturating_mul(limit)
        })
    };
    let legal = |cand: Point, rotation: Rotation| {
        let cand_rect = courtyard_at(cand, rotation);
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
                placed_rects.get(&pid).copied()
            })
    };

    // A slot within the decoupling limit wins over any nearer one beyond it;
    // with none, the first legal slot beyond stands and the review reports the
    // distance, as it does for a hull candidate.
    let beyond_limit: std::cell::Cell<Option<(Point, Rotation)>> = std::cell::Cell::new(None);
    let take = |cand: Point, rotation: Rotation| -> bool {
        if !legal(cand, rotation) {
            return false;
        }
        if within_decoupling_limit(courtyard_at(cand, rotation)) {
            return true;
        }
        if beyond_limit.get().is_none() {
            beyond_limit.set(Some((cand, rotation)));
        }
        false
    };

    // The eight compass/diagonal probes stay first so a board that already
    // places through this fallback gets the same slot it gets today.
    for ring in 1..RAY_RINGS {
        let offset = ring * pitch;
        // The eight points on the axes and diagonals come first, so a part that
        // found its slot there keeps it. The rest of the ring follows: with
        // only the eight rays, a crowded target could report no slot while
        // open space sat between two rays.
        let mut coords = vec![
            Point::new(target.x_nm + offset, target.y_nm),
            Point::new(target.x_nm - offset, target.y_nm),
            Point::new(target.x_nm, target.y_nm + offset),
            Point::new(target.x_nm, target.y_nm - offset),
            Point::new(target.x_nm + offset, target.y_nm + offset),
            Point::new(target.x_nm - offset, target.y_nm - offset),
            Point::new(target.x_nm + offset, target.y_nm - offset),
            Point::new(target.x_nm - offset, target.y_nm + offset),
        ];
        // The rest of the ring is searched for a board whose author declared a
        // spacing; the others keep the eight rays.
        let full_ring = board.placement_spacing_nm.is_some();
        for step_x in (-ring..=ring).filter(|_| full_ring) {
            for step_y in -ring..=ring {
                if step_x.abs().max(step_y.abs()) != ring
                    || step_x == 0
                    || step_y == 0
                    || step_x.abs() == step_y.abs()
                {
                    continue;
                }
                coords.push(Point::new(
                    target.x_nm + step_x * pitch,
                    target.y_nm + step_y * pitch,
                ));
            }
        }
        for cand in coords {
            tried += 1;
            if take(cand, Rotation::Zero) {
                return (Some((cand, Rotation::Zero)), tried);
            }
        }
    }

    // The eight probes miss the pockets between their rays. A dense board can
    // leave a legal slot only there (E-SYNTH-PLACE-002). This second pass runs
    // only after the ray probes found nothing, so it cannot move a placement
    // that already worked, and only on the retry of a solve that failed as
    // written.
    if !wrap_rings {
        return (beyond_limit.get(), tried);
    }
    // The anchors that keep the courtyard on the canvas are the board's range
    // shifted by the courtyard offset (which a rotation turns), so each
    // rotation has its own range. A part is tried upright first, then turned:
    // a pocket that is long and thin often takes it only at 90 degrees.
    let max_steps = |lo: i64, hi: i64, at: i64| {
        // Grid steps from `target` to the first and last anchor in [lo, hi].
        (
            (lo - at + pitch - 1).div_euclid(pitch),
            (hi - at).div_euclid(pitch),
        )
    };
    let ranges: Vec<(Rotation, (i64, i64), (i64, i64))> = [Rotation::Zero, Rotation::Ninety]
        .into_iter()
        .map(|rotation| {
            let rect = courtyard_at(Point::new(0, 0), rotation);
            // Courtyard extent about its anchor, so an anchor at `a` keeps it
            // in `usable` when `usable.min - rect.min <= a <= usable.max - rect.max`.
            let (min_x, max_x) = (
                usable.min.x_nm - rect.min.x_nm,
                usable.max.x_nm - rect.max.x_nm,
            );
            let (min_y, max_y) = (
                usable.min.y_nm - rect.min.y_nm,
                usable.max.y_nm - rect.max.y_nm,
            );
            (
                rotation,
                max_steps(min_x, max_x, target.x_nm),
                max_steps(min_y, max_y, target.y_nm),
            )
        })
        .collect();
    // Every grid point the canvas allows in either rotation, nearest first.
    let mut points: Vec<(i64, i64)> = Vec::new();
    for &(_, (i_lo, i_hi), (j_lo, j_hi)) in &ranges {
        for i in i_lo..=i_hi {
            for j in j_lo..=j_hi {
                points.push((i, j));
            }
        }
    }
    points.sort_by_key(|&(i, j)| (i * i + j * j, j, i));
    points.dedup();
    for (i, j) in points {
        let cand = Point::new(target.x_nm + i * pitch, target.y_nm + j * pitch);
        // The rays probed these points upright already; only a turned part is new.
        let probed_upright =
            (i == 0 || j == 0 || i.abs() == j.abs()) && i.abs().max(j.abs()) < RAY_RINGS;
        for &(rotation, (i_lo, i_hi), (j_lo, j_hi)) in &ranges {
            let in_range = (i_lo..=i_hi).contains(&i) && (j_lo..=j_hi).contains(&j);
            if !in_range || (rotation == Rotation::Zero && probed_upright) {
                continue;
            }
            tried += 1;
            if take(cand, rotation) {
                return (Some((cand, rotation)), tried);
            }
        }
    }
    (beyond_limit.get(), tried)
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
    ) -> (Option<(Point, Rotation)>, usize) {
        find_legal_slot(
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
            None,
        )
    }

    /// Like [`slot`], for a part whose half extents are `half` (w, h) mm.
    fn slot_for(
        board: &Board,
        placements: &[ComponentPlacement],
        id: ComponentId,
        target: Point,
        usable: Rect,
        sizes: &HashMap<ComponentId, (f64, f64)>,
        half: (f64, f64),
    ) -> (Option<(Point, Rotation)>, usize) {
        find_legal_slot(
            id,
            board,
            target,
            mm(half.0),
            mm(half.1),
            (0.0, 0.0),
            usable,
            placements,
            &placements.iter().map(|p| p.id).collect::<Vec<_>>(),
            sizes,
            &HashMap::new(),
            true,
            true,
            None,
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
        // 99 compass rings of 8, then every grid anchor a 1 mm part can take on
        // a 10 mm board (-4.5..=4.5 mm at 0.5 mm: 19 x 19). Upright, the 73
        // anchors on the eight rays were probed already; turned, all 361 are new.
        let expected = 99 * 8 + (19 * 19 - 73) + 19 * 19;
        assert_eq!(*tried, expected);
        assert!(
            err.to_string()
                .contains(&format!("after {expected} positions tried")),
            "the message must carry the real count: {err}"
        );
    }

    #[test]
    fn the_ring_reaches_the_anchors_a_courtyard_offset_allows() {
        let board = board_with_resistors(3);
        let wall = board.components[0].id;
        let far_wall = board.components[1].id;
        let part = board.components[2].id;
        let sizes = HashMap::from([
            (wall, (33.0, 10.0)),
            (far_wall, (2.0, 10.0)),
            (part, (1.0, 1.0)),
        ]);
        let usable = Rect::new(Point::new(0, 0), Point::new(mm(40.0), mm(10.0)));
        // Two walls leave one pocket, x 33..38, 4 mm of it usable once each
        // wall's 1.5 mm gap is kept. The courtyard sits 20 mm right of its
        // anchor, so the anchors that reach the pocket are 15 to 16 mm, far
        // left of an off-centre target at (30, -1) mm. Its row is off the canvas,
        // so no ray point lands in the pocket.
        let placements = [placed(wall.0, 16.5, 5.0), placed(far_wall.0, 39.0, 5.0)];
        let (found, _) = find_legal_slot(
            part,
            &board,
            Point::new(mm(30.0), mm(-1.0)),
            mm(0.5),
            mm(0.5),
            (20.0, 0.0),
            usable,
            &placements,
            &[wall, far_wall, part],
            &sizes,
            &HashMap::new(),
            true,
            true,
            None,
        );
        // Nearest anchor to the target: the pocket's right-most column, on the
        // canvas row closest to it. A turned part reaches the pocket only from
        // anchors more than 20 mm away in y, so upright wins.
        assert_eq!(found, Some((Point::new(mm(16.0), mm(0.5)), Rotation::Zero)));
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
            find_legal_slot(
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
                None,
            )
        };
        let (slot, tried) = call((-20.0, 0.0));
        assert_eq!(slot, None, "the blocker covers every anchor");
        assert_eq!(tried, call((20.0, 0.0)).1, "the bound is symmetric in sign");
    }

    #[test]
    fn a_pocket_only_a_turned_part_fits_is_found() {
        let board = board_with_resistors(3);
        let left = board.components[0].id;
        let right = board.components[1].id;
        let part = board.components[2].id;
        let sizes = HashMap::from([
            (left, (7.9, 20.0)),
            (right, (7.9, 20.0)),
            (part, (1.6, 0.8)),
        ]);
        let usable = Rect::new(Point::new(0, 0), Point::new(mm(20.0), mm(20.0)));
        // A 4.2 mm slot, x 7.9..12.1. Each wall keeps its 1.5 mm gap, so the
        // 1.6 x 0.8 mm part needs 4.6 mm upright and 3.8 mm turned.
        let placements = [placed(left.0, 3.95, 10.0), placed(right.0, 16.05, 10.0)];
        let target = Point::new(mm(10.0), mm(10.0));
        let (found, _) = slot_for(
            &board,
            &placements,
            part,
            target,
            usable,
            &sizes,
            (0.8, 0.4),
        );
        assert_eq!(found, Some((target, Rotation::Ninety)));
    }

    #[test]
    fn a_decoupling_part_prefers_a_slot_within_its_limit() {
        let board = board_with_resistors(5);
        let ids: Vec<ComponentId> = board.components.iter().map(|c| c.id).collect();
        // Leave the bottom strip (y 31..40 mm) open: it is nearer the target
        // than the pocket, but the pin sits at the pocket.
        let (all, sizes) = pocket_board(&ids);
        let placements = &all[..3];
        let usable = Rect::new(Point::new(0, 0), Point::new(mm(40.0), mm(40.0)));
        let target = Point::new(mm(20.0), mm(20.0));
        let pad = Point::new(mm(34.5), mm(28.5));
        let at = |pad: Point, limit_mm: f64| {
            find_legal_slot(
                ids[4],
                &board,
                target,
                mm(0.5),
                mm(0.5),
                (0.0, 0.0),
                usable,
                placements,
                &placements.iter().map(|p| p.id).collect::<Vec<_>>(),
                &sizes,
                &HashMap::new(),
                true,
                true,
                Some((pad, mm(limit_mm))),
            )
            .0
            .expect("a legal slot exists")
            .0
        };
        let gap_to_pad = |slot: Point| {
            let dx = (slot.x_nm - pad.x_nm).abs() - mm(0.5);
            let dy = (slot.y_nm - pad.y_nm).abs() - mm(0.5);
            dx.max(0).max(dy.max(0))
        };
        let near = at(pad, 2.0);
        assert!(
            gap_to_pad(near) <= mm(2.0),
            "a slot within the limit must win, got ({}, {}) nm",
            near.x_nm,
            near.y_nm
        );
        // A pin in the corner behind the blockers has no slot within 1 mm: the
        // nearest legal slot stands, and the review reports the distance.
        let far = at(Point::new(mm(1.0), mm(1.0)), 1.0);
        assert_ne!(near, far, "the fallback ignores the pocket's pin");
    }

    /// Pinned parts tile a 40 x 40 mm board except for a 5 x 5 mm pocket in
    /// the sector between the +x axis and the +45 diagonal (x 32..37,
    /// y 26..31 mm). The pocket is off every compass and diagonal ray, so the
    /// eight-point ring search never sees it.
    fn pocket_board(
        ids: &[ComponentId],
    ) -> ([ComponentPlacement; 4], HashMap<ComponentId, (f64, f64)>) {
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
        (placements, sizes)
    }

    #[test]
    fn the_fallback_finds_a_slot_between_the_compass_rays() {
        let board = board_with_resistors(5);
        let ids: Vec<ComponentId> = board.components.iter().map(|c| c.id).collect();
        let (placements, sizes) = pocket_board(&ids);
        let usable = Rect::new(Point::new(0, 0), Point::new(mm(40.0), mm(40.0)));
        let target = Point::new(mm(20.0), mm(20.0));
        // The as-written pass stays on the eight rays and cannot reach it.
        let (as_written, _) = slot(&board, &placements, ids[4], target, usable, &sizes, false);
        assert_eq!(as_written, None, "the rays must not see the pocket");
        // The retry walks the grid and finds it.
        let (slot, _) = slot(&board, &placements, ids[4], target, usable, &sizes, true);
        let (slot, _) = slot.expect("the ring finds the pocket");
        assert!(
            (mm(34.0)..=mm(35.0)).contains(&slot.x_nm)
                && (mm(28.0)..=mm(29.0)).contains(&slot.y_nm),
            "expected a point in the pocket, got ({}, {}) nm",
            slot.x_nm,
            slot.y_nm
        );
    }
}
