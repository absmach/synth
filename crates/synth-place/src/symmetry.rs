// SPDX-License-Identifier: Apache-2.0

//! Pins for the copies of a repeated circuit, so they sit as copies.
//!
//! A motor drive has three phase legs, each with two FETs, a gate driver and a
//! bootstrap stage. A wire-length solve scatters them, so the legs do not read
//! as copies. [`crate::repeats::find_repeated_slices`] finds the legs; this
//! module lays one out as a compact block and repeats that block along a row or
//! a column, one identical block per copy. The caller pins those parts, so the
//! solve arranges everything else round them.

// Counts and grid steps here are small; the casts are exact.
#![allow(clippy::cast_precision_loss)]

use std::collections::{HashMap, HashSet};

use synth_geometry::{Point, Rect, Rotation, mm_to_nm};
use synth_ir::{Board, ComponentId};

use crate::PinnedPlacements;
use crate::repeats::{Island, find_repeated_slices};

/// A copy with fewer parts than this is a small circuit, not a leg worth
/// pinning: the solve places those well enough.
const MIN_PARTS_PER_COPY: usize = 6;

/// Courtyard to courtyard, inside a block and between blocks.
const GAP_MM: f64 = 1.0;

/// The copies may take at most this share of the usable width or height, so the
/// rest of the board keeps room for the parts they do not own.
const MAX_SHARE: f64 = 0.97;

/// A part this large (courtyard, mm squared) is placed by this pass when the
/// board carries two or more of it outside the repeated circuit.
const TWIN_MIN_AREA_MM2: f64 = 100.0;

/// Pins that lay the copies of the largest repeated circuit out as identical
/// blocks. Empty when the board has none, a copy carries a placement hint, or
/// the blocks do not fit `usable`.
pub(crate) fn repeated_slice_pins(
    board: &Board,
    usable: Rect,
    sizes: &HashMap<ComponentId, (f64, f64)>,
) -> PinnedPlacements {
    let mut groups: Vec<Vec<Island>> = find_repeated_slices(board)
        .into_iter()
        .filter(|group| group[0].parts.len() >= MIN_PARTS_PER_COPY)
        .filter(|group| {
            group.iter().all(|copy| {
                copy.parts.iter().all(|(id, _)| {
                    board
                        .component(*id)
                        .is_some_and(|c| c.placement_hint.is_none())
                })
            })
        })
        .collect();
    groups.sort_by_key(|group| std::cmp::Reverse(group[0].parts.len() * group.len()));
    let Some(group) = groups.into_iter().next() else {
        return PinnedPlacements::new();
    };
    let reference = &group[0];
    let size_of = |id: ComponentId| sizes.get(&id).copied().unwrap_or((2.0, 2.0));

    // Connectors pinned to the left or right edge own a strip there; the block
    // goes between the strips, so nothing of the legs lands in front of them.
    let (mut left_strip, mut right_strip) = (0.0_f64, 0.0_f64);
    for component in &board.components {
        let Some(hint) = component.placement_hint.as_ref() else {
            continue;
        };
        if hint.priority != synth_ir::PlacementPriority::Hard
            || !matches!(component.kind.as_str(), "connector" | "jack")
        {
            continue;
        }
        let (w, h) = size_of(component.id);
        let depth = w.min(h) + GAP_MM;
        match hint.edge {
            Some(synth_ir::PlacementEdge::Left) => left_strip = left_strip.max(depth),
            Some(synth_ir::PlacementEdge::Right) => right_strip = right_strip.max(depth),
            _ => {}
        }
    }

    // Identical large parts outside the legs (two bulk capacitors) go in a row
    // along the top, level with each other and mirrored about the centre line.
    let in_group: HashSet<ComponentId> = group
        .iter()
        .flat_map(|copy| copy.parts.iter().map(|(id, _)| *id))
        .collect();
    let mut twin_sets: HashMap<String, Vec<ComponentId>> = HashMap::new();
    for component in &board.components {
        let (Some(part), None) = (component.part.as_ref(), component.placement_hint.as_ref())
        else {
            continue;
        };
        let (w, h) = size_of(component.id);
        if in_group.contains(&component.id)
            || matches!(
                component.kind.as_str(),
                "connector" | "jack" | "mounting_hole"
            )
            || w * h < TWIN_MIN_AREA_MM2
        {
            continue;
        }
        twin_sets
            .entry(part.id.as_str().to_string())
            .or_default()
            .push(component.id);
    }
    let mut twins: Vec<ComponentId> = twin_sets
        .into_values()
        .filter(|set| set.len() >= 2)
        .max_by_key(Vec::len)
        .unwrap_or_default();
    twins.sort();
    let band_h = twins
        .iter()
        .map(|id| size_of(*id).1)
        .fold(0.0_f64, f64::max);
    let band = if twins.is_empty() {
        0.0
    } else {
        band_h + GAP_MM * 2.0
    };

    let area_min_x = synth_geometry::nm_to_mm(usable.min.x_nm) + left_strip;
    let area_min_y = synth_geometry::nm_to_mm(usable.min.y_nm) + band;

    // Connected parts sit next to each other in the block.
    let mut order = connected_order(board, reference);
    // Rows follow the schematic's functional groups, so each group's members
    // across the copies line up in one straight row, and each copy is a column.
    let group_index = |id: ComponentId| -> usize {
        board
            .component(id)
            .and_then(|c| c.group.as_ref())
            .and_then(|name| board.groups.iter().position(|g| &g.name == name))
            .unwrap_or(usize::MAX)
    };
    let extras = leg_extras(board, &group, &in_group, &twins, sizes);
    if let Some(first) = extras.first() {
        order.extend(first.iter().copied());
    }
    order.sort_by_key(|id| group_index(*id));
    let total_area: f64 = order
        .iter()
        .map(|id| {
            let (w, h) = size_of(*id);
            (w + GAP_MM) * (h + GAP_MM)
        })
        .sum();
    let widest = order.iter().map(|id| size_of(*id).0).fold(0.0, f64::max);
    let usable_w = synth_geometry::nm_to_mm(usable.width_nm()) - left_strip - right_strip;
    let usable_h = synth_geometry::nm_to_mm(usable.height_nm()) - band;
    let n = group.len() as f64;
    let pad = (n - 1.0) * GAP_MM * 2.0;

    // The block's shape is a choice: try several widths and keep the one whose
    // row or column of copies is the smallest that still fits the board.
    let mut best: Option<(f64, HashMap<ComponentId, (f64, f64)>, f64, f64, bool)> = None;
    for factor in [0.8, 1.0, 1.2, 1.5, 1.8, 2.2, 2.7, 3.3] {
        let row_width = (total_area * factor).sqrt().max(widest);
        let (offsets, block_w, block_h) = shelf_pack(&order, &size_of, &group_index, row_width);
        for along_x in [true, false] {
            let (span_w, span_h) = if along_x {
                (n * block_w + pad, block_h)
            } else {
                (block_w, n * block_h + pad)
            };
            if span_w > usable_w * MAX_SHARE || span_h > usable_h * MAX_SHARE {
                continue;
            }
            let area = span_w * span_h;
            if best.as_ref().is_none_or(|(a, ..)| area < *a) {
                best = Some((area, offsets.clone(), block_w, block_h, along_x));
            }
        }
    }
    let Some((_, offsets, block_w, block_h, along_x)) = best else {
        return PinnedPlacements::new();
    };
    let (span_w, span_h) = if along_x {
        (n * block_w + pad, block_h)
    } else {
        (block_w, n * block_h + pad)
    };
    let origin_x = area_min_x + (usable_w - span_w) / 2.0;
    let origin_y = area_min_y + (usable_h - span_h) / 2.0;

    let mut pins = PinnedPlacements::new();
    // One row, centred on the block, each twin the same distance from the top
    // edge and the row mirrored about the centre line.
    if !twins.is_empty() {
        let total_w: f64 = twins.iter().map(|id| size_of(*id).0).sum::<f64>()
            + GAP_MM * (twins.len() as f64 - 1.0);
        let centre_x = area_min_x + usable_w / 2.0;
        let mut x = centre_x - total_w / 2.0;
        let y = synth_geometry::nm_to_mm(usable.min.y_nm) + GAP_MM + band_h / 2.0;
        for id in &twins {
            let (w, _) = size_of(*id);
            pins.insert(
                *id,
                (
                    Point::new(mm_to_nm(x + w / 2.0), mm_to_nm(y)),
                    Rotation::Zero,
                ),
            );
            x += w + GAP_MM;
        }
    }
    for (k, copy) in group.iter().enumerate() {
        let (dx, dy) = if along_x {
            (k as f64 * (block_w + GAP_MM * 2.0), 0.0)
        } else {
            (0.0, k as f64 * (block_h + GAP_MM * 2.0))
        };
        for (part, ref_part) in pair_parts(copy, reference) {
            let Some((ox, oy)) = offsets.get(&ref_part) else {
                continue;
            };
            let center = Point::new(mm_to_nm(origin_x + dx + ox), mm_to_nm(origin_y + dy + oy));
            pins.insert(part, (center, Rotation::Zero));
        }
        if let (Some(mine), Some(first)) = (extras.get(k), extras.first()) {
            for (part, ref_part) in mine.iter().zip(first) {
                let Some((ox, oy)) = offsets.get(ref_part) else {
                    continue;
                };
                let center = Point::new(mm_to_nm(origin_x + dx + ox), mm_to_nm(origin_y + dy + oy));
                pins.insert(*part, (center, Rotation::Zero));
            }
        }
    }
    pins
}

/// The small passives that belong to one copy without being in its slice: a
/// part whose own short net touches exactly one copy. Empty unless every copy
/// gets the same kinds of part, so the copies stay copies.
fn leg_extras(
    board: &Board,
    group: &[Island],
    taken: &HashSet<ComponentId>,
    twins: &[ComponentId],
    sizes: &HashMap<ComponentId, (f64, f64)>,
) -> Vec<Vec<ComponentId>> {
    let copy_of: HashMap<ComponentId, usize> = group
        .iter()
        .enumerate()
        .flat_map(|(k, copy)| copy.parts.iter().map(move |(id, _)| (*id, k)))
        .collect();
    let n = group.len();
    let small = |id: ComponentId| -> bool {
        let (w, h) = sizes.get(&id).copied().unwrap_or((0.0, 0.0));
        w * h < 40.0
    };
    let eligible = |c: &synth_ir::Component| -> bool {
        matches!(c.kind.as_str(), "resistor" | "capacitor" | "diode")
            && c.placement_hint.is_none()
            && !taken.contains(&c.id)
            && !twins.contains(&c.id)
            && small(c.id)
            && c.part.as_ref().is_some_and(|p| p.pins.len() == 2)
    };
    let mut by_copy: Vec<Vec<ComponentId>> = vec![Vec::new(); n];
    let mut claimed: HashSet<ComponentId> = HashSet::new();
    for component in board.components.iter().filter(|c| eligible(c)) {
        let mut owners: HashSet<usize> = HashSet::new();
        for net in &board.nets {
            if net.endpoints.len() > 4
                || !net.endpoints.iter().any(|ep| ep.component == component.id)
            {
                continue;
            }
            for ep in &net.endpoints {
                if let Some(k) = copy_of.get(&ep.component) {
                    owners.insert(*k);
                }
            }
        }
        if owners.len() == 1 {
            let k = owners.into_iter().next().unwrap_or(0);
            by_copy[k].push(component.id);
            claimed.insert(component.id);
        }
    }
    let kind_of = |id: ComponentId| -> String {
        board
            .component(id)
            .and_then(|c| c.part.as_ref())
            .map_or_else(String::new, |p| p.id.as_str().to_string())
    };
    for list in &mut by_copy {
        list.sort_by_key(|id| (kind_of(*id), board.component(*id).map(|c| c.refdes.clone())));
    }
    let signature =
        |list: &Vec<ComponentId>| -> Vec<String> { list.iter().map(|id| kind_of(*id)).collect() };
    let first = signature(&by_copy[0]);
    if by_copy.iter().any(|list| signature(list) != first) {
        return Vec::new();
    }
    by_copy
}

/// The reference's parts in breadth-first order from its anchor, over the nets
/// that join them, so a part follows the parts it is wired to.
fn connected_order(board: &Board, island: &Island) -> Vec<ComponentId> {
    let members: HashSet<ComponentId> = island.parts.iter().map(|(id, _)| *id).collect();
    let mut order = vec![island.anchor];
    let mut seen: HashSet<ComponentId> = HashSet::from([island.anchor]);
    let mut at = 0;
    while at < order.len() {
        let here = order[at];
        at += 1;
        let mut next: Vec<ComponentId> = board
            .nets
            .iter()
            .filter(|net| net.endpoints.len() <= 8)
            .filter(|net| net.endpoints.iter().any(|ep| ep.component == here))
            .flat_map(|net| net.endpoints.iter().map(|ep| ep.component))
            .filter(|id| members.contains(id) && !seen.contains(id))
            .collect();
        next.sort_by_key(|id| id.0);
        next.dedup();
        for id in next {
            seen.insert(id);
            order.push(id);
        }
    }
    let mut rest: Vec<ComponentId> = members.difference(&seen).copied().collect();
    rest.sort_by_key(|id| id.0);
    order.extend(rest);
    order
}

/// Each part of `copy` with the part of `reference` it corresponds to.
fn pair_parts(copy: &Island, reference: &Island) -> Vec<(ComponentId, ComponentId)> {
    let mut labels: Vec<u64> = reference.parts.iter().map(|(_, l)| *l).collect();
    labels.sort_unstable();
    labels.dedup();
    let mut pairs = Vec::new();
    for label in labels {
        let mut ours: Vec<ComponentId> = copy
            .parts
            .iter()
            .filter(|(_, l)| *l == label)
            .map(|(id, _)| *id)
            .collect();
        let mut theirs: Vec<ComponentId> = reference
            .parts
            .iter()
            .filter(|(_, l)| *l == label)
            .map(|(id, _)| *id)
            .collect();
        ours.sort_by_key(|id| id.0);
        theirs.sort_by_key(|id| id.0);
        pairs.extend(ours.into_iter().zip(theirs));
    }
    pairs
}

/// Shelf-pack `order` into rows no wider than `row_width`. Offsets are
/// courtyard centres from the block's top-left corner; also the block size.
fn shelf_pack(
    order: &[ComponentId],
    size_of: &dyn Fn(ComponentId) -> (f64, f64),
    group_of: &dyn Fn(ComponentId) -> usize,
    row_width: f64,
) -> (HashMap<ComponentId, (f64, f64)>, f64, f64) {
    let mut offsets: HashMap<ComponentId, (f64, f64)> = HashMap::new();
    let (mut x, mut y, mut row_h, mut block_w) = (0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64);
    let mut last_group: Option<usize> = None;
    for id in order {
        let (w, h) = size_of(*id);
        let group = group_of(*id);
        // A new group starts a new row, so rows never mix functions.
        if x > 0.0 && (x + w > row_width || last_group.is_some_and(|g| g != group)) {
            y += row_h + GAP_MM;
            x = 0.0;
            row_h = 0.0;
        }
        last_group = Some(group);
        offsets.insert(*id, (x + w / 2.0, y + h / 2.0));
        x += w + GAP_MM;
        row_h = row_h.max(h);
        block_w = block_w.max(x - GAP_MM);
    }
    (offsets, block_w, y + row_h)
}
