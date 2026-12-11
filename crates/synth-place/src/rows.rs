// SPDX-License-Identifier: Apache-2.0

//! Lays the small passives out in straight rows beside the part they serve.
//!
//! The wire-length solve leaves each resistor and capacitor wherever the
//! legalizer last nudged it, so a stack of them has uneven gaps and sits off a
//! common line. A designer sets them in a row: one distance from the part, one
//! pitch, one orientation. This pass finds the part each free passive serves,
//! groups the passives by the side of that part they sit on, and rebuilds each
//! group as a row. A passive whose row slot is not free stays where it is.

// Counts and grid steps here are small; the casts are exact.
#![allow(clippy::cast_precision_loss)]

use std::collections::{BTreeMap, HashMap, HashSet};

use synth_geometry::{Point, Rect, Rotation, mm_to_nm};
use synth_ir::{Board, ComponentId};

use crate::{ComponentPlacement, Placement};

/// A passive smaller than this (courtyard, mm squared) is a row member; a part
/// this size or larger, or one with three pins or more, is what a row hangs on.
const SMALL_MM2: f64 = 40.0;

/// A net with more endpoints than this is a rail, not a link to one part.
const LOCAL_NET_ENDPOINTS: usize = 8;

/// Least gap kept inside a row and from the part, in mm.
const MIN_GAP_MM: f64 = 0.6;

/// Rebuild the free passives as rows. `frozen` is aligned with
/// `placement.components`. Returns how many passives moved.
pub(crate) fn lay_rows(
    board: &Board,
    placement: &mut Placement,
    frozen: &[bool],
    sizes: &HashMap<ComponentId, (f64, f64)>,
    usable: Rect,
    gap_mm: f64,
) -> usize {
    let gap = mm_to_nm(gap_mm.max(MIN_GAP_MM));
    let size_of = |id: ComponentId| sizes.get(&id).copied().unwrap_or((2.0, 2.0));
    let rect_of = |p: &ComponentPlacement, grow_nm: i64| -> Rect {
        let (w, h) = size_of(p.id);
        let (w, h) = if p.rotation.swaps_extents() {
            (h, w)
        } else {
            (w, h)
        };
        Rect::from_center_half_extents(
            p.center,
            mm_to_nm(w / 2.0) + grow_nm / 2,
            mm_to_nm(h / 2.0) + grow_nm / 2,
        )
    };
    let index_of: HashMap<ComponentId, usize> = placement
        .components
        .iter()
        .enumerate()
        .map(|(i, p)| (p.id, i))
        .collect();
    let is_child = |id: ComponentId| -> bool {
        let Some(c) = board.component(id) else {
            return false;
        };
        let (w, h) = size_of(id);
        matches!(c.kind.as_str(), "resistor" | "capacitor" | "diode")
            && c.placement_hint.is_none()
            && w * h < SMALL_MM2
            && c.part.as_ref().is_some_and(|p| p.pins.len() == 2)
    };
    let is_parent = |id: ComponentId| -> bool {
        let Some(c) = board.component(id) else {
            return false;
        };
        let (w, h) = size_of(id);
        c.kind != "mounting_hole"
            && (w * h >= SMALL_MM2 || c.part.as_ref().is_some_and(|p| p.pins.len() >= 3))
    };
    let is_ground = |net: &synth_ir::Net| -> bool {
        net.name.to_lowercase().contains("gnd")
            || net.endpoints.iter().any(|ep| {
                board
                    .component(ep.component)
                    .and_then(|c| c.part.as_ref())
                    .and_then(|p| p.pins.get(ep.pin.0 as usize))
                    .is_some_and(|pin| {
                        let n = pin.name.to_lowercase();
                        n.contains("gnd") || n.contains("vss")
                    })
            })
    };

    // The part each free passive serves: the nearest part on one of its short
    // nets, else the nearest on any signal or supply net.
    let mut children_of: BTreeMap<ComponentId, Vec<ComponentId>> = BTreeMap::new();
    for (&child, &ci) in &index_of {
        if !is_child(child) || frozen.get(ci).copied().unwrap_or(false) {
            continue;
        }
        let here = placement.components[ci].center;
        let mut best: Option<(f64, ComponentId)> = None;
        for pass in 0..2 {
            for net in &board.nets {
                if !net.endpoints.iter().any(|ep| ep.component == child) {
                    continue;
                }
                if (pass == 0 && net.endpoints.len() > LOCAL_NET_ENDPOINTS) || is_ground(net) {
                    continue;
                }
                for ep in &net.endpoints {
                    if ep.component == child || !is_parent(ep.component) {
                        continue;
                    }
                    let Some(&pi) = index_of.get(&ep.component) else {
                        continue;
                    };
                    let d = dist_mm(here, placement.components[pi].center);
                    if best.is_none_or(|(bd, _)| d < bd) {
                        best = Some((d, ep.component));
                    }
                }
            }
            if best.is_some() {
                break;
            }
        }
        if let Some((_, parent)) = best {
            children_of.entry(parent).or_default().push(child);
        }
    }

    let assigned: HashSet<ComponentId> = children_of.values().flatten().copied().collect();
    let mut moved = 0;
    let mut settled: HashSet<ComponentId> = HashSet::new();
    for (parent, kids) in children_of {
        let Some(&pi) = index_of.get(&parent) else {
            continue;
        };
        let p_rect = rect_of(&placement.components[pi], 0);
        let (pcx, pcy) = (
            i64::midpoint(p_rect.min.x_nm, p_rect.max.x_nm),
            i64::midpoint(p_rect.min.y_nm, p_rect.max.y_nm),
        );
        let (phw, phh) = (
            ((p_rect.max.x_nm - p_rect.min.x_nm) / 2).max(1),
            ((p_rect.max.y_nm - p_rect.min.y_nm) / 2).max(1),
        );
        // Side by side, which side of the part the passive leans to.
        let mut sides: BTreeMap<u8, Vec<ComponentId>> = BTreeMap::new();
        for kid in kids {
            let c = placement.components[index_of[&kid]].center;
            let nx = (c.x_nm - pcx) as f64 / phw as f64;
            let ny = (c.y_nm - pcy) as f64 / phh as f64;
            let side = if nx.abs() >= ny.abs() {
                if nx >= 0.0 { 1 } else { 3 } // right, left
            } else if ny >= 0.0 {
                2 // bottom (y grows down on the board)
            } else {
                0
            };
            sides.entry(side).or_default().push(kid);
        }
        for (side, mut members) in sides {
            let along_y = side == 1 || side == 3;
            members.sort_by_key(|id| {
                let c = placement.components[index_of[id]].center;
                if along_y { c.y_nm } else { c.x_nm }
            });
            // One orientation for the row: the commonest among its members.
            let mut counts: HashMap<Rotation, usize> = HashMap::new();
            for m in &members {
                *counts
                    .entry(placement.components[index_of[m]].rotation)
                    .or_default() += 1;
            }
            let rotation = counts
                .into_iter()
                .max_by_key(|(r, n)| (*n, std::cmp::Reverse(format!("{r:?}"))))
                .map_or(Rotation::Zero, |(r, _)| r);
            let ext = |id: ComponentId| -> (i64, i64) {
                let (w, h) = size_of(id);
                let (w, h) = if rotation.swaps_extents() {
                    (h, w)
                } else {
                    (w, h)
                };
                (mm_to_nm(w), mm_to_nm(h))
            };
            let length_cap = (if along_y { phh } else { phw }) * 2 + mm_to_nm(4.0);
            let mut rows: Vec<Vec<ComponentId>> = vec![Vec::new()];
            let mut row_len = 0_i64;
            for m in members {
                let (w, h) = ext(m);
                let len = if along_y { h } else { w };
                if !rows.last().unwrap_or(&Vec::new()).is_empty()
                    && row_len + gap + len > length_cap
                {
                    rows.push(Vec::new());
                    row_len = 0;
                }
                row_len += if row_len == 0 { len } else { gap + len };
                if let Some(last) = rows.last_mut() {
                    last.push(m);
                }
            }
            let mut offset_from_part = gap;
            for row in rows {
                let thickness = row
                    .iter()
                    .map(|m| {
                        let (w, h) = ext(*m);
                        if along_y { w } else { h }
                    })
                    .max()
                    .unwrap_or(0);
                let lens: Vec<i64> = row
                    .iter()
                    .map(|m| {
                        let (w, h) = ext(*m);
                        if along_y { h } else { w }
                    })
                    .collect();
                let total: i64 = lens.iter().sum::<i64>() + gap * (row.len() as i64 - 1);
                let mean: i64 = row
                    .iter()
                    .map(|m| {
                        let c = placement.components[index_of[m]].center;
                        if along_y { c.y_nm } else { c.x_nm }
                    })
                    .sum::<i64>()
                    / row.len() as i64;
                let mut cursor = mean - total / 2;
                let across = match side {
                    1 => p_rect.max.x_nm + offset_from_part + thickness / 2,
                    3 => p_rect.min.x_nm - offset_from_part - thickness / 2,
                    2 => p_rect.max.y_nm + offset_from_part + thickness / 2,
                    _ => p_rect.min.y_nm - offset_from_part - thickness / 2,
                };
                for (m, len) in row.iter().zip(lens) {
                    let along = cursor + len / 2;
                    cursor += len + gap;
                    let target = if along_y {
                        Point::new(across, along)
                    } else {
                        Point::new(along, across)
                    };
                    let mi = index_of[m];
                    let mut trial = placement.components[mi];
                    trial.center = target;
                    trial.rotation = rotation;
                    let mine = rect_of(&trial, 0);
                    let free = usable.contains(mine.min)
                        && usable.contains(mine.max)
                        && placement.components.iter().enumerate().all(|(j, other)| {
                            j == mi
                                || (assigned.contains(&other.id) && !settled.contains(&other.id))
                                || !mine.intersects(&rect_of(other, gap))
                        });
                    settled.insert(*m);
                    if free
                        && (trial.center != placement.components[mi].center
                            || trial.rotation != placement.components[mi].rotation)
                    {
                        placement.components[mi] = trial;
                        moved += 1;
                    }
                }
                offset_from_part += thickness + gap;
            }
        }
    }
    moved
}

fn dist_mm(a: Point, b: Point) -> f64 {
    let dx = synth_geometry::nm_to_mm(a.x_nm - b.x_nm);
    let dy = synth_geometry::nm_to_mm(a.y_nm - b.y_nm);
    dx.hypot(dy)
}
