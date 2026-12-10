// SPDX-License-Identifier: Apache-2.0

//! Centres the placed parts on the board so the empty margin is even.
//!
//! The solve packs parts toward where the wires are shortest, which leaves a
//! wide empty band on one side and almost none on the other. This pass slides
//! every part but the edge connectors and mounting holes by one shared offset,
//! so nothing moves relative to anything else: the legs stay copies and each
//! passive stays beside its part.

use std::collections::HashMap;

use synth_geometry::{Point, Rect, mm_to_nm};
use synth_ir::{Board, ComponentId};

use crate::Placement;

/// Shifts smaller than this are not worth the churn.
const MIN_SHIFT_MM: f64 = 0.5;

/// Slide the parts so the box around them sits in the middle of `usable`.
/// Returns the shift applied, in mm, or `None` when nothing moved.
pub(crate) fn centre_parts(
    board: &Board,
    placement: &mut Placement,
    sizes: &HashMap<ComponentId, (f64, f64)>,
    usable: Rect,
) -> Option<(f64, f64)> {
    let is_connector = |id: ComponentId| -> bool {
        board
            .component(id)
            .is_some_and(|c| matches!(c.kind.as_str(), "connector" | "jack" | "mounting_hole"))
    };
    let rect = |p: &crate::ComponentPlacement| -> Rect {
        let (w, h) = sizes.get(&p.id).copied().unwrap_or((2.0, 2.0));
        let (w, h) = if p.rotation.swaps_extents() {
            (h, w)
        } else {
            (w, h)
        };
        Rect::from_center_half_extents(p.center, mm_to_nm(w / 2.0), mm_to_nm(h / 2.0))
    };
    let movable = |p: &crate::ComponentPlacement| -> bool { !is_connector(p.id) };
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
    for p in placement.components.iter().filter(|p| movable(p)) {
        let r = rect(p);
        min_x = min_x.min(r.min.x_nm);
        min_y = min_y.min(r.min.y_nm);
        max_x = max_x.max(r.max.x_nm);
        max_y = max_y.max(r.max.y_nm);
    }
    if min_x > max_x || min_y > max_y {
        return None;
    }
    // The room the parts may use is what is left between the connector strips:
    // keep the shift inside the board and out of the connectors' courtyards.
    let mut allowed_min_x = usable.min.x_nm;
    let mut allowed_max_x = usable.max.x_nm;
    let allowed_min_y = usable.min.y_nm;
    let allowed_max_y = usable.max.y_nm;
    for p in placement.components.iter().filter(|p| !movable(p)) {
        let r = rect(p);
        let beside_y = r.max.y_nm > min_y && r.min.y_nm < max_y;
        if !beside_y {
            continue;
        }
        if r.max.x_nm <= min_x {
            allowed_min_x = allowed_min_x.max(r.max.x_nm);
        } else if r.min.x_nm >= max_x {
            allowed_max_x = allowed_max_x.min(r.min.x_nm);
        }
    }
    let want_x = i64::midpoint(allowed_min_x, allowed_max_x) - i64::midpoint(min_x, max_x);
    let want_y = i64::midpoint(allowed_min_y, allowed_max_y) - i64::midpoint(min_y, max_y);
    let dx = want_x.clamp(allowed_min_x - min_x, allowed_max_x - max_x);
    let dy = want_y.clamp(allowed_min_y - min_y, allowed_max_y - max_y);
    let moved_mm = (synth_geometry::nm_to_mm(dx), synth_geometry::nm_to_mm(dy));
    if moved_mm.0.abs() < MIN_SHIFT_MM && moved_mm.1.abs() < MIN_SHIFT_MM {
        return None;
    }
    for p in placement.components.iter_mut().filter(|p| movable(p)) {
        p.center = Point::new(p.center.x_nm + dx, p.center.y_nm + dy);
    }
    Some(moved_mm)
}
