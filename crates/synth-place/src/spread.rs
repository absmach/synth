// SPDX-License-Identifier: Apache-2.0

//! Opens room between groups of parts.
//!
//! The solve packs parts as tightly as the legalizer allows, so on a board
//! with half its area free the parts still touch. This pass takes each group of
//! free parts that sit close together (a row of passives, a part with its
//! capacitors) and slides it as a whole into the open space beside it, until
//! it keeps a gap from its neighbours. Nothing moves relative to the rest of
//! its group, so rows and pitches survive.

use std::collections::{BTreeMap, HashMap};

use synth_geometry::{Point, Rect, mm_to_nm};
use synth_ir::{Board, ComponentId};

use crate::Placement;

/// Parts closer than this, edge to edge, belong to one group.
const GROUP_JOIN_MM: f64 = 0.7;

/// A group tries to keep at least this gap from every other part.
const TARGET_GAP_MM: f64 = 1.0;

/// The farthest a group moves in one round.
const MAX_SHIFT_MM: f64 = 1.5;

/// Step between candidate shifts.
const STEP_MM: f64 = 0.25;

/// Rounds over all groups.
const ROUNDS: usize = 6;

/// Open room between free groups. `frozen` is aligned with
/// `placement.components`. Returns `(groups moved, pairs under half a
/// millimetre before, after)`.
#[allow(
    clippy::items_after_statements,
    clippy::needless_range_loop,
    clippy::cast_precision_loss
)]
pub(crate) fn spread_groups(
    board: &Board,
    placement: &mut Placement,
    frozen: &[bool],
    sizes: &HashMap<ComponentId, (f64, f64)>,
    usable: Rect,
) -> (usize, usize, usize) {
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
    let movable: Vec<bool> = placement
        .components
        .iter()
        .enumerate()
        .map(|(i, p)| {
            !frozen.get(i).copied().unwrap_or(false)
                && board.component(p.id).is_some_and(|c| {
                    !matches!(c.kind.as_str(), "connector" | "jack" | "mounting_hole")
                        && c.placement_hint.is_none()
                })
        })
        .collect();
    let tight_pairs = |components: &[crate::ComponentPlacement]| -> usize {
        let mut n = 0;
        for a in 0..components.len() {
            for b in (a + 1)..components.len() {
                if gap_nm(&rect_of(&components[a]), &rect_of(&components[b])) < mm_to_nm(0.5) {
                    n += 1;
                }
            }
        }
        n
    };
    let before = tight_pairs(&placement.components);

    let mut moved_groups = 0;
    for _ in 0..ROUNDS {
        let mut changed = false;
        // Groups of movable parts that touch.
        let n = placement.components.len();
        let mut parent: Vec<usize> = (0..n).collect();
        fn find(parent: &mut [usize], mut a: usize) -> usize {
            while parent[a] != a {
                parent[a] = parent[parent[a]];
                a = parent[a];
            }
            a
        }
        for a in 0..n {
            if !movable[a] {
                continue;
            }
            for b in (a + 1)..n {
                if !movable[b] {
                    continue;
                }
                if gap_nm(
                    &rect_of(&placement.components[a]),
                    &rect_of(&placement.components[b]),
                ) < mm_to_nm(GROUP_JOIN_MM)
                {
                    let (x, y) = (find(&mut parent, a), find(&mut parent, b));
                    if x != y {
                        parent[x.max(y)] = x.min(y);
                    }
                }
            }
        }
        let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for a in 0..n {
            if movable[a] {
                let root = find(&mut parent, a);
                groups.entry(root).or_default().push(a);
            }
        }
        let mut ordered: Vec<Vec<usize>> = groups.into_values().collect();
        ordered.sort_by_key(|g| std::cmp::Reverse(g.len()));
        for members in ordered {
            let in_group: std::collections::HashSet<usize> = members.iter().copied().collect();
            let clearance = |components: &[crate::ComponentPlacement]| -> i64 {
                let mut least = i64::MAX;
                for &m in &members {
                    let rm = rect_of(&components[m]);
                    for (j, other) in components.iter().enumerate() {
                        if in_group.contains(&j) {
                            continue;
                        }
                        least = least.min(gap_nm(&rm, &rect_of(other)));
                    }
                    // The board edge counts as a neighbour.
                    least = least
                        .min(rm.min.x_nm - usable.min.x_nm)
                        .min(usable.max.x_nm - rm.max.x_nm)
                        .min(rm.min.y_nm - usable.min.y_nm)
                        .min(usable.max.y_nm - rm.max.y_nm);
                }
                least
            };
            let current = clearance(&placement.components);
            if current >= mm_to_nm(TARGET_GAP_MM) {
                continue;
            }
            let mut best: Option<(i64, i64, Point)> = None; // (clearance, shift, delta)
            let steps = (MAX_SHIFT_MM / STEP_MM) as i64;
            for ix in -steps..=steps {
                for iy in -steps..=steps {
                    if ix == 0 && iy == 0 {
                        continue;
                    }
                    let delta =
                        Point::new(mm_to_nm(ix as f64 * STEP_MM), mm_to_nm(iy as f64 * STEP_MM));
                    let mut trial = placement.components.clone();
                    for &m in &members {
                        trial[m].center = Point::new(
                            trial[m].center.x_nm + delta.x_nm,
                            trial[m].center.y_nm + delta.y_nm,
                        );
                    }
                    let c = clearance(&trial);
                    // Legal: no overlap, inside the board.
                    if c <= 0 || c <= current + mm_to_nm(0.1) {
                        continue;
                    }
                    let shift = delta.x_nm.abs() + delta.y_nm.abs();
                    if best.is_none_or(|(bc, bs, _)| c > bc || (c == bc && shift < bs)) {
                        best = Some((c, shift, delta));
                    }
                }
            }
            if let Some((_, _, delta)) = best {
                for &m in &members {
                    let c = placement.components[m].center;
                    placement.components[m].center =
                        Point::new(c.x_nm + delta.x_nm, c.y_nm + delta.y_nm);
                }
                moved_groups += 1;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    (moved_groups, before, tight_pairs(&placement.components))
}

/// Edge-to-edge distance between two rectangles; negative when they overlap.
fn gap_nm(a: &Rect, b: &Rect) -> i64 {
    let dx = (a.min.x_nm - b.max.x_nm).max(b.min.x_nm - a.max.x_nm);
    let dy = (a.min.y_nm - b.max.y_nm).max(b.min.y_nm - a.max.y_nm);
    if dx > 0 && dy > 0 {
        // Diagonal: the corner distance is nearly always larger than either
        // axis gap, and the larger axis gap is what a row cares about.
        dx.max(dy)
    } else {
        dx.max(dy)
    }
}
