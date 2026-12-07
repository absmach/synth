// SPDX-License-Identifier: Apache-2.0

//! Puts passives that sit side by side on one centre line.
//!
//! The legalizer leaves two neighbouring resistors a millimetre apart in height
//! because that is where the last overlap pushed them. On a finished board
//! such a pair reads as a mistake. A free passive that sits beside another, and
//! is only slightly off a common line, is moved onto it; likewise for passives
//! stacked above each other and a common vertical line.

use std::collections::HashMap;

use synth_geometry::{Point, Rect, mm_to_nm};
use synth_ir::{Board, ComponentId};

use crate::Placement;

/// Parts closer than this along the row, edge to edge, count as neighbours.
const NEIGHBOUR_GAP_MM: f64 = 3.0;

/// Parts off a common line by no more than this are meant to share it.
const LINE_TOLERANCE_MM: f64 = 1.6;

/// Large parts (the bulk capacitors) are neighbours at a wider gap and a wider
/// line tolerance: they are the most visible pair on the board.
const LARGE_NEIGHBOUR_GAP_MM: f64 = 12.0;
const LARGE_LINE_TOLERANCE_MM: f64 = 8.0;

/// A passive smaller than this (courtyard, mm squared) takes part.
const SMALL_MM2: f64 = 40.0;

fn find(parent: &mut [usize], mut a: usize) -> usize {
    while parent[a] != a {
        parent[a] = parent[parent[a]];
        a = parent[a];
    }
    a
}

/// Level neighbouring free passives. `frozen` is aligned with
/// `placement.components`. Returns how many passives moved.
pub(crate) fn level_neighbours(
    board: &Board,
    placement: &mut Placement,
    frozen: &[bool],
    pinned: &[bool],
    sizes: &HashMap<ComponentId, (f64, f64)>,
    usable: Rect,
    large: bool,
) -> usize {
    let (neighbour_gap_mm, line_tolerance_mm) = if large {
        (LARGE_NEIGHBOUR_GAP_MM, LARGE_LINE_TOLERANCE_MM)
    } else {
        (NEIGHBOUR_GAP_MM, LINE_TOLERANCE_MM)
    };
    let size_of = |id: ComponentId| sizes.get(&id).copied().unwrap_or((2.0, 2.0));
    let rect_of = |p: &crate::ComponentPlacement| -> Rect {
        let (w, h) = size_of(p.id);
        let (w, h) = if p.rotation.swaps_extents() {
            (h, w)
        } else {
            (w, h)
        };
        Rect::from_center_half_extents(p.center, mm_to_nm(w / 2.0), mm_to_nm(h / 2.0))
    };
    let free: Vec<usize> = placement
        .components
        .iter()
        .enumerate()
        .filter(|(i, p)| {
            let (w, h) = size_of(p.id);
            // The twin row's pin is a solver anchor; the dock has moved those
            // parts since, so the large pass may level them too.
            !pinned.get(*i).copied().unwrap_or(false)
                && (large || !frozen.get(*i).copied().unwrap_or(false))
                && ((w * h < SMALL_MM2) != large)
                && board.component(p.id).is_some_and(|c| {
                    matches!(c.kind.as_str(), "resistor" | "capacitor" | "diode")
                        && c.placement_hint.is_none()
                })
        })
        .map(|(i, _)| i)
        .collect();

    let mut moved = 0;
    // Pass 0 levels parts side by side (shared y); pass 1 parts stacked (shared x).
    for pass in 0..2 {
        let side_by_side = pass == 0;
        let mut parent: Vec<usize> = (0..free.len()).collect();
        for a in 0..free.len() {
            for b in (a + 1)..free.len() {
                let (pa, pb) = (placement.components[free[a]], placement.components[free[b]]);
                let (ra, rb) = (rect_of(&pa), rect_of(&pb));
                let (gap_nm, off_nm) = if side_by_side {
                    (
                        (ra.min.x_nm - rb.max.x_nm).max(rb.min.x_nm - ra.max.x_nm),
                        (pa.center.y_nm - pb.center.y_nm).abs(),
                    )
                } else {
                    (
                        (ra.min.y_nm - rb.max.y_nm).max(rb.min.y_nm - ra.max.y_nm),
                        (pa.center.x_nm - pb.center.x_nm).abs(),
                    )
                };
                if gap_nm < mm_to_nm(neighbour_gap_mm) && off_nm <= mm_to_nm(line_tolerance_mm) {
                    let (x, y) = (find(&mut parent, a), find(&mut parent, b));
                    if x != y {
                        parent[y.max(x)] = x.min(y);
                    }
                }
            }
        }
        let mut groups: std::collections::BTreeMap<usize, Vec<usize>> =
            std::collections::BTreeMap::new();
        for (a, &part) in free.iter().enumerate() {
            let root = find(&mut parent, a);
            groups.entry(root).or_default().push(part);
        }
        for members in groups.into_values().filter(|m| m.len() >= 2) {
            let coord = |i: usize| -> i64 {
                if side_by_side {
                    placement.components[i].center.y_nm
                } else {
                    placement.components[i].center.x_nm
                }
            };
            let mut values: Vec<i64> = members.iter().map(|&i| coord(i)).collect();
            values.sort_unstable();
            if values[values.len() - 1] - values[0] < mm_to_nm(0.05) {
                continue;
            }
            // The median first, then each member's own line.
            let mut targets = vec![values[values.len() / 2]];
            targets.extend(values.iter().copied());
            for target in targets {
                let mut trial = placement.components.clone();
                for &i in &members {
                    trial[i].center = if side_by_side {
                        Point::new(trial[i].center.x_nm, target)
                    } else {
                        Point::new(target, trial[i].center.y_nm)
                    };
                }
                let inside = members.iter().all(|&i| {
                    let mine = rect_of(&trial[i]);
                    usable.contains(mine.min) && usable.contains(mine.max)
                });
                // Large parts may push small free passives out of their way;
                // anything else in the way makes the line illegal.
                let mut blockers: Vec<usize> = Vec::new();
                let mut hard = false;
                if inside {
                    for (j, other) in trial.iter().enumerate() {
                        if members.contains(&j) {
                            continue;
                        }
                        let ro = rect_of(other);
                        if members.iter().any(|&i| rect_of(&trial[i]).intersects(&ro)) {
                            let (w, h) = size_of(other.id);
                            let small_free = large
                                && w * h < SMALL_MM2
                                && board.component(other.id).is_some_and(|c| {
                                    matches!(c.kind.as_str(), "resistor" | "capacitor" | "diode")
                                        && c.placement_hint.is_none()
                                });
                            if small_free {
                                blockers.push(j);
                            } else {
                                hard = true;
                            }
                        }
                    }
                }
                let mut legal = inside && !hard;
                if legal && !blockers.is_empty() {
                    for &b in &blockers {
                        let start = trial[b].center;
                        let mut offsets: Vec<(i64, i64)> = Vec::new();
                        for ix in -32_i64..=32 {
                            for iy in -32_i64..=32 {
                                offsets.push((ix * mm_to_nm(0.5), iy * mm_to_nm(0.5)));
                            }
                        }
                        offsets.sort_by_key(|(x, y)| x * x / 1_000 + y * y / 1_000);
                        let mut placed = false;
                        for (ox, oy) in offsets {
                            let mut cand = trial[b];
                            cand.center = Point::new(start.x_nm + ox, start.y_nm + oy);
                            let rc = rect_of(&cand);
                            let ok = usable.contains(rc.min)
                                && usable.contains(rc.max)
                                && trial
                                    .iter()
                                    .enumerate()
                                    .all(|(j, other)| j == b || !rc.intersects(&rect_of(other)));
                            if ok {
                                trial[b] = cand;
                                placed = true;
                                break;
                            }
                        }
                        if !placed {
                            legal = false;
                            break;
                        }
                    }
                }
                let legal = legal
                    && members.iter().all(|&i| {
                        let mine = rect_of(&trial[i]);
                        trial
                            .iter()
                            .enumerate()
                            .all(|(j, other)| j == i || !mine.intersects(&rect_of(other)))
                    });
                if legal {
                    for &i in &members {
                        if trial[i].center != placement.components[i].center {
                            moved += 1;
                        }
                    }
                    placement.components = trial;
                    break;
                }
            }
        }
    }
    moved
}

/// Moves a free part that overhangs `outline` back inside it, when its
/// spot is free. Connectors and hinted parts stay where the rules put them.
/// Returns how many parts moved.
pub(crate) fn clamp_inside(
    board: &Board,
    placement: &mut Placement,
    pinned: &[bool],
    sizes: &HashMap<ComponentId, (f64, f64)>,
    outline: Rect,
) -> usize {
    let rect_of = |p: &crate::ComponentPlacement| -> Rect {
        let (w, h) = sizes.get(&p.id).copied().unwrap_or((2.0, 2.0));
        let (w, h) = if p.rotation.swaps_extents() {
            (h, w)
        } else {
            (w, h)
        };
        Rect::from_center_half_extents(p.center, mm_to_nm(w / 2.0), mm_to_nm(h / 2.0))
    };
    let mut moved = 0;
    for i in 0..placement.components.len() {
        let free = board
            .component(placement.components[i].id)
            .is_some_and(|c| {
                !matches!(c.kind.as_str(), "connector" | "jack" | "mounting_hole")
                    && c.placement_hint.is_none()
            });
        if !free || pinned.get(i).copied().unwrap_or(false) {
            continue;
        }
        let r = rect_of(&placement.components[i]);
        let dx = (outline.min.x_nm - r.min.x_nm).max(0) - (r.max.x_nm - outline.max.x_nm).max(0);
        let dy = (outline.min.y_nm - r.min.y_nm).max(0) - (r.max.y_nm - outline.max.y_nm).max(0);
        if dx == 0 && dy == 0 {
            continue;
        }
        let mut trial = placement.components[i];
        trial.center = Point::new(trial.center.x_nm + dx, trial.center.y_nm + dy);
        let mine = rect_of(&trial);
        let clear = placement
            .components
            .iter()
            .enumerate()
            .all(|(j, other)| j == i || !mine.intersects(&rect_of(other)));
        if clear {
            placement.components[i] = trial;
            moved += 1;
        }
    }
    moved
}
