// SPDX-License-Identifier: Apache-2.0

//! Seats each decoupling capacitor beside the IC pad it decouples.
//!
//! The wire-length solve balances a capacitor between its pad and the rail it
//! shares with other parts, so on a board where three ICs share a supply the
//! capacitor can land anywhere along the rail. A designer puts it against the
//! pin. This pass moves a capacitor to the nearest free spot beside its pad,
//! and only when that spot is nearer the pad than where it is now.

// Counts and grid steps here are small; the casts are exact.
#![allow(clippy::cast_precision_loss)]

use std::collections::HashMap;

use synth_geometry::{Point, Rect, mm_to_nm};
use synth_ir::{Board, ComponentId};

use crate::{PadOffsetLookup, Placement};

/// Grid the candidate spots sit on.
const STEP_MM: f64 = 0.25;

/// A move must bring the capacitor at least this much nearer its pad.
const MIN_GAIN_MM: f64 = 0.5;

/// Move free decoupling capacitors next to their pads. `frozen` is aligned with
/// `placement.components`. Returns how many capacitors moved.
pub(crate) fn attach_decoupling_caps(
    board: &Board,
    placement: &mut Placement,
    frozen: &[bool],
    sizes: &HashMap<ComponentId, (f64, f64)>,
    pad_offsets: &PadOffsetLookup,
    usable: Rect,
    gap_mm: f64,
) -> usize {
    let index_of: HashMap<ComponentId, usize> = placement
        .components
        .iter()
        .enumerate()
        .map(|(i, p)| (p.id, i))
        .collect();
    let is_ground = |net: &synth_ir::Net| -> bool {
        net.name.to_lowercase().contains("gnd")
            || net.endpoints.iter().any(|ep| {
                board
                    .component(ep.component)
                    .and_then(|c| c.part.as_ref())
                    .and_then(|p| p.pins.get(ep.pin.0 as usize))
                    .is_some_and(|pin| {
                        let name = pin.name.to_lowercase();
                        name.contains("gnd") || name.contains("vss")
                    })
            })
    };
    let is_ic = |id: ComponentId| -> bool {
        board.component(id).is_some_and(|c| {
            !matches!(
                c.kind.as_str(),
                "resistor"
                    | "capacitor"
                    | "inductor"
                    | "diode"
                    | "connector"
                    | "jack"
                    | "mounting_hole"
                    | "led"
            ) && c.part.as_ref().is_some_and(|p| p.pins.len() >= 3)
        })
    };
    // (capacitor, candidate IC pads on its supply net)
    let mut candidates_of: Vec<(ComponentId, Vec<(ComponentId, usize)>)> = Vec::new();
    for component in &board.components {
        if component.kind != "capacitor" {
            continue;
        }
        let Some(part) = component.part.as_ref() else {
            continue;
        };
        let (w, h) = sizes.get(&component.id).copied().unwrap_or((0.0, 0.0));
        if part.pins.len() != 2 || w * h >= 40.0 {
            continue;
        }
        let mut ground = false;
        let mut supply: Option<&synth_ir::Net> = None;
        for net in &board.nets {
            if !net.endpoints.iter().any(|ep| ep.component == component.id) {
                continue;
            }
            if is_ground(net) {
                ground = true;
            } else {
                supply = Some(net);
            }
        }
        let (true, Some(supply)) = (ground, supply) else {
            continue;
        };
        let pads: Vec<(ComponentId, usize)> = supply
            .endpoints
            .iter()
            .filter(|ep| is_ic(ep.component))
            .map(|ep| (ep.component, ep.pin.0 as usize))
            .collect();
        if !pads.is_empty() {
            candidates_of.push((component.id, pads));
        }
    }
    candidates_of.sort_by_key(|(cap, _)| *cap);
    // The nearest of a capacitor's candidate pads, as it stands now.
    let mut targets: Vec<(ComponentId, ComponentId, usize)> = Vec::new();
    for (cap, pads) in &candidates_of {
        let (Some(&ci), true) = (index_of.get(cap), !pads.is_empty()) else {
            continue;
        };
        let here = placement.components[ci].center;
        let best = pads
            .iter()
            .filter_map(|(anchor, pin)| {
                let &ai = index_of.get(anchor)?;
                let offset = pad_offsets.lookup(*anchor, *pin).unwrap_or((0, 0));
                let pad = crate::apply_rotation(placement.components[ai], offset);
                Some((distance_mm(here, pad), *anchor, *pin))
            })
            .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        if let Some((_, anchor, pin)) = best {
            targets.push((*cap, anchor, pin));
        }
    }

    let rect_of = |placed: &crate::ComponentPlacement, size: (f64, f64), grow_mm: f64| -> Rect {
        let (w, h) = if placed.rotation.swaps_extents() {
            (size.1, size.0)
        } else {
            size
        };
        Rect::from_center_half_extents(
            placed.center,
            mm_to_nm(f64::midpoint(w, grow_mm)),
            mm_to_nm(f64::midpoint(h, grow_mm)),
        )
    };
    let size_of = |id: ComponentId| sizes.get(&id).copied().unwrap_or((2.0, 2.0));

    let mut moved = 0;
    for (cap, anchor, pin) in targets {
        let (Some(&ci), Some(&ai)) = (index_of.get(&cap), index_of.get(&anchor)) else {
            continue;
        };
        if frozen.get(ci).copied().unwrap_or(false) {
            continue;
        }
        let offset = pad_offsets.lookup(anchor, pin).unwrap_or((0, 0));
        let pad = crate::apply_rotation(placement.components[ai], offset);
        let here = placement.components[ci].center;
        let current = distance_mm(here, pad);
        if current <= MIN_GAIN_MM {
            continue;
        }
        let reach = current - MIN_GAIN_MM;
        let steps = (reach / STEP_MM).ceil() as i64;
        let mut candidates: Vec<(f64, Point)> = Vec::new();
        for ix in -steps..=steps {
            for iy in -steps..=steps {
                let point = Point::new(
                    pad.x_nm + mm_to_nm(ix as f64 * STEP_MM),
                    pad.y_nm + mm_to_nm(iy as f64 * STEP_MM),
                );
                let d = distance_mm(point, pad);
                if d <= reach {
                    candidates.push((d, point));
                }
            }
        }
        candidates.sort_by(|a, b| {
            a.0.partial_cmp(&b.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.1.y_nm.cmp(&b.1.y_nm))
                .then(a.1.x_nm.cmp(&b.1.x_nm))
        });
        let mut moving = placement.components[ci];
        let chosen = candidates.into_iter().find(|(_, point)| {
            moving.center = *point;
            let mine = rect_of(&moving, size_of(cap), 0.0);
            usable.contains(mine.min)
                && usable.contains(mine.max)
                && placement
                    .components
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i != ci)
                    .all(|(_, other)| !mine.intersects(&rect_of(other, size_of(other.id), gap_mm)))
        });
        if let Some((_, point)) = chosen {
            placement.components[ci].center = point;
            moved += 1;
        }
    }
    moved
}

fn distance_mm(a: Point, b: Point) -> f64 {
    let dx = synth_geometry::nm_to_mm(a.x_nm - b.x_nm);
    let dy = synth_geometry::nm_to_mm(a.y_nm - b.y_nm);
    dx.hypot(dy)
}
