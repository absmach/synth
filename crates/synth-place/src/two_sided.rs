// SPDX-License-Identifier: Apache-2.0

//! Balanced two-sided placement (`requires double_sided_assembly`).
//!
//! A board that declares it needs double-sided assembly is placed with its parts
//! split between the top and the bottom so the two sides carry the same
//! courtyard area, not a few parts on the back of a populated front. The split
//! and the packing are separate steps:
//!
//! 1. **Assign sides.** A mounting hole or fiducial occupies both sides and is
//!    charged to both. A part pinned to a side stays there. Inductors,
//!    electrolytics, parts with a through-hole pad and large parts stay on the
//!    top, since the bottom is reflowed upside down. A part with a `priority: hard`
//!    `near` hint follows its anchor; a soft `near` hint leaves it to the balancer. The rest go, largest first, to the side with the
//!    smaller total so far. A part with a through-hole pad still blocks the
//!    other side where it stands. A test point goes to the bottom, as it does in
//!    a single-sided board.
//! 2. **Pack each side.** Fixed parts (mounting holes in their corners, edge
//!    connectors on their edge, a part with a `region` hint) are placed first.
//!    The rest follow, a part after the part it is `near`, each at the free
//!    spot nearest its target on its own side. A courtyard only collides with
//!    courtyards on the same side or with parts that occupy both.
//!
//! The split is as close to equal as the parts allow. A part that is larger than
//! everything else together, such as a 144-pin FPGA, makes exact equality
//! impossible; [`side_fill`] reports the two areas so the shortfall is visible.

// Board coordinates are nanometres, far below 2^52, so converting them to `f64`
// for areas and ring radii loses nothing, and the radii are small positive values.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

use std::collections::{HashMap, HashSet};

use synth_geometry::{Layer, Point, Rect, Rotation, mm_to_nm};
use synth_ir::{Board, Component, ComponentId, PlacementEdge, PlacementRegion};

use crate::{ComponentPlacement, PinnedLayers, PinnedPlacements, PlaceError, Placement};

/// Clear distance kept between two courtyards on one side, in mm.
const GAP_MM: f64 = 0.5;
/// Distance a courtyard keeps from the board edge, in mm.
const EDGE_MARGIN_MM: f64 = 0.7;
/// Distance from a mounting hole's centre to the edges of its corner, in mm.
const HOLE_INSET_MM: f64 = 3.5;
/// Step of the free-spot search, in nm (0.1 mm).
const SEARCH_STEP_NM: i64 = 100_000;
/// Fill an automatically sized outline aims for on each side.
const TARGET_FILL: f64 = 0.30;
/// Growth of an automatically sized outline after a failed attempt.
const GROWTH: f64 = 1.05;
/// Most attempts at growing an automatically sized outline.
const MAX_ATTEMPTS: usize = 60;

/// Whether the board asks for double-sided assembly.
#[must_use]
pub fn requested(board: &Board) -> bool {
    board
        .required_processes
        .contains(&synth_ir::ProcessRequirement::DoubleSidedAssembly)
}

/// One part to place: its courtyard and what its hints ask for.
struct Item<'a> {
    component: &'a Component,
    /// Courtyard width and height before rotation, in nm.
    width_nm: i64,
    height_nm: i64,
    rotation: Rotation,
    /// Drilled through the board, so it blocks both sides.
    both_sides: bool,
    /// A mounting hole, fiducial or test point.
    feature: bool,
}

impl Item<'_> {
    fn area_mm2(&self) -> f64 {
        (self.width_nm as f64 / 1e6) * (self.height_nm as f64 / 1e6)
    }

    /// Courtyard half extents after rotation, in nm.
    fn half(&self, rotation: Rotation) -> (i64, i64) {
        if rotation.swaps_extents() {
            (self.height_nm / 2, self.width_nm / 2)
        } else {
            (self.width_nm / 2, self.height_nm / 2)
        }
    }

    fn rect_at(&self, centre: Point, rotation: Rotation) -> Rect {
        let (hw, hh) = self.half(rotation);
        Rect::from_center_half_extents(centre, hw, hh)
    }
}

/// Whether a part has a pad drilled through the board.
///
/// A hole or fiducial is charged to both sides by `has_no_body`; for anything
/// else the footprint's pads decide, so an SMD USB-C, FPC or JST connector does
/// not block the other side. The kind is only a fallback for a footprint that
/// cannot be read.
#[must_use]
pub fn drilled_through(component: &Component) -> bool {
    if matches!(component.kind.as_str(), "mounting_hole" | "fiducial") {
        return true;
    }
    match component
        .part
        .as_ref()
        .and_then(|part| part.kicad_footprint.as_deref())
        .and_then(synth_layout::kicad_footprint_loader::pads)
    {
        Some(pads) => pads.iter().any(|pad| {
            pad.is_npth
                || matches!(
                    pad.copper_layers,
                    synth_layout::kicad_footprint_loader::PadCopperLayers::Both
                )
        }),
        None => matches!(component.kind.as_str(), "connector" | "jack" | "receptacle"),
    }
}

fn items<'a>(
    board: &'a Board,
    rotation_overrides: &HashMap<ComponentId, Rotation, impl std::hash::BuildHasher>,
) -> Vec<Item<'a>> {
    board
        .components
        .iter()
        .map(|component| {
            let (w_mm, h_mm) = component.part.as_ref().map_or_else(
                || crate::fallback_courtyard(&component.kind),
                |part| synth_layout::pcb_courtyard_geometry_for_part(part).1,
            );
            Item {
                component,
                width_nm: mm_to_nm(w_mm),
                height_nm: mm_to_nm(h_mm),
                rotation: rotation_overrides
                    .get(&component.id)
                    .copied()
                    .unwrap_or(Rotation::Zero),
                both_sides: drilled_through(component),
                feature: component.kind == "testpoint"
                    || synth_layout::is_board_feature_kind(&component.kind),
            }
        })
        .collect()
}

/// A hole or a fiducial: nothing sits on it, so it is charged to both sides.
/// A connector drilled through the board has a body on one side only; it is
/// balanced like any other part but still blocks the other side.
fn has_no_body(item: &Item<'_>) -> bool {
    matches!(item.component.kind.as_str(), "mounting_hole" | "fiducial")
}

/// Courtyard area from which a part counts as heavy or tall, in mm².
///
/// The registry carries no mass or body height, so the courtyard is the proxy:
/// a part this large stays on the top, where it is not reflowed upside down.
const HEAVY_AREA_MM2: f64 = 100.0;

/// Whether a part is kept on the top side for assembly.
///
/// The bottom goes through the second reflow upside down, so a heavy or tall
/// part there can drop off. Inductors, electrolytics, through-hole parts and
/// parts above [`HEAVY_AREA_MM2`] stay on the top. A ferrite bead is as light as
/// a resistor, so it may go below, beside the pins it filters a supply for.
fn stays_on_top(item: &Item<'_>) -> bool {
    let component = item.component;
    if component.kind == "testpoint" {
        return false;
    }
    let electrolytic = component.part.as_ref().is_some_and(|part| {
        part.id
            .as_str()
            .to_ascii_lowercase()
            .contains("electrolytic")
            || part
                .description
                .as_deref()
                .is_some_and(|text| text.to_ascii_lowercase().contains("electrolytic"))
    });
    let bead = component
        .part
        .as_ref()
        .is_some_and(synth_ir::current::is_ferrite_bead);
    (component.kind == "inductor" && !bead)
        || electrolytic
        || item.both_sides
        || item.area_mm2() >= HEAVY_AREA_MM2
}

/// The part a hard `near` hint names, when the hint exists and resolves. A soft
/// hint returns `None`, so the balancer is free to place the part on either side.
fn near_anchor(board: &Board, item: &Item<'_>) -> Option<ComponentId> {
    let hint = item.component.placement_hint.as_ref()?;
    if hint.priority != synth_ir::PlacementPriority::Hard {
        return None;
    }
    let near = hint.near.as_deref()?;
    crate::resolve_near_target(board, near).map(|(anchor, _)| anchor)
}

/// The side each part goes on, balanced by courtyard area.
///
/// A part drilled through the board is charged to both sides and returned as
/// `None`; every other part is `Some(layer)`. In order:
///
/// 1. A hole or fiducial is charged to both sides.
/// 2. A part pinned to a side stays there and seeds that side's area.
/// 3. A part that must stay on the top (see [`stays_on_top`]) goes there.
/// 4. The rest without a hard `near` anchor are balanced, largest first.
/// 5. A part with a hard `near` anchor follows the anchor's side, so a decoupling
///    capacitor is not a via away from its IC. One whose anchor has no side
///    (a hole, a cycle) is balanced.
fn assign(
    board: &Board,
    items: &[Item<'_>],
    pinned_layers: &PinnedLayers,
) -> HashMap<ComponentId, Option<Layer>> {
    let mut sides: HashMap<ComponentId, Option<Layer>> = HashMap::new();
    let mut area = [0.0_f64; 2];
    let slot = |side: Layer| usize::from(side == Layer::Bottom);
    for item in items.iter().filter(|item| has_no_body(item)) {
        sides.insert(item.component.id, None);
        area[0] += item.area_mm2();
        area[1] += item.area_mm2();
    }
    for item in items.iter().filter(|item| !has_no_body(item)) {
        if let Some(&side) = pinned_layers.get(&item.component.id) {
            sides.insert(item.component.id, Some(side));
            area[slot(side)] += item.area_mm2();
        }
    }
    let mut free: Vec<&Item<'_>> = items
        .iter()
        .filter(|item| !has_no_body(item) && !sides.contains_key(&item.component.id))
        .collect();
    free.sort_by(|a, b| {
        b.area_mm2()
            .total_cmp(&a.area_mm2())
            .then_with(|| a.component.refdes.cmp(&b.component.refdes))
    });
    let (top_only, free): (Vec<_>, Vec<_>) = free.into_iter().partition(|item| stays_on_top(item));
    for item in top_only {
        area[0] += item.area_mm2();
        sides.insert(item.component.id, Some(Layer::Top));
    }
    let (testpoints, free): (Vec<_>, Vec<_>) = free
        .into_iter()
        .partition(|item| item.component.kind == "testpoint");
    let (followers, leaders): (Vec<_>, Vec<_>) = free
        .into_iter()
        .partition(|item| near_anchor(board, item).is_some());
    let balance =
        |item: &Item<'_>, area: &mut [f64; 2], sides: &mut HashMap<ComponentId, Option<Layer>>| {
            let side = if area[0] <= area[1] {
                Layer::Top
            } else {
                Layer::Bottom
            };
            area[slot(side)] += item.area_mm2();
            sides.insert(item.component.id, Some(side));
        };
    for item in &leaders {
        balance(item, &mut area, &mut sides);
    }
    for item in &testpoints {
        sides.insert(item.component.id, Some(Layer::Bottom));
    }
    let mut waiting = followers;
    loop {
        let before = waiting.len();
        waiting.retain(|item| {
            let anchor_side =
                near_anchor(board, item).and_then(|anchor| sides.get(&anchor).copied().flatten());
            match anchor_side {
                Some(side) => {
                    area[slot(side)] += item.area_mm2();
                    sides.insert(item.component.id, Some(side));
                    false
                }
                None => true,
            }
        });
        if waiting.len() == before {
            break;
        }
    }
    for item in &waiting {
        balance(item, &mut area, &mut sides);
    }
    sides
}

/// Courtyard area on the top and on the bottom, in mm², with a part drilled
/// through the board counted on both.
#[must_use]
pub fn side_fill(board: &Board, placement: &Placement) -> (f64, f64) {
    let mut area = (0.0, 0.0);
    for placed in &placement.components {
        let Some(component) = board.component(placed.id) else {
            continue;
        };
        let (w_mm, h_mm) = component.part.as_ref().map_or_else(
            || crate::fallback_courtyard(&component.kind),
            |part| synth_layout::pcb_courtyard_geometry_for_part(part).1,
        );
        let part_area = w_mm * h_mm;
        if component.kind == "testpoint" {
            area.1 += part_area;
        } else if matches!(component.kind.as_str(), "mounting_hole" | "fiducial") {
            area.0 += part_area;
            area.1 += part_area;
        } else if placed.layer == Layer::Bottom {
            area.1 += part_area;
        } else {
            area.0 += part_area;
        }
    }
    area
}

/// Courtyards placed so far, per side.
struct Occupancy {
    outline: Rect,
    gap_nm: i64,
    margin_nm: i64,
    top: Vec<Rect>,
    bottom: Vec<Rect>,
}

impl Occupancy {
    fn rects(&self, side: Layer) -> &[Rect] {
        if side == Layer::Bottom {
            &self.bottom
        } else {
            &self.top
        }
    }

    fn add(&mut self, side: Option<Layer>, rect: Rect) {
        match side {
            None => {
                self.top.push(rect);
                self.bottom.push(rect);
            }
            Some(Layer::Bottom) => self.bottom.push(rect),
            Some(_) => self.top.push(rect),
        }
    }

    fn fits(&self, side: Layer, rect: Rect, flush: bool) -> bool {
        let margin = if flush { 0 } else { self.margin_nm };
        if rect.min.x_nm < self.outline.min.x_nm + margin
            || rect.min.y_nm < self.outline.min.y_nm + margin
            || rect.max.x_nm > self.outline.max.x_nm - margin
            || rect.max.y_nm > self.outline.max.y_nm - margin
        {
            return false;
        }
        self.rects(side).iter().all(|other| {
            rect.min.x_nm >= other.max.x_nm + self.gap_nm
                || rect.max.x_nm <= other.min.x_nm - self.gap_nm
                || rect.min.y_nm >= other.max.y_nm + self.gap_nm
                || rect.max.y_nm <= other.min.y_nm - self.gap_nm
        })
    }

    /// The free courtyard centre nearest `target` on `side`.
    fn nearest(
        &self,
        side: Layer,
        item: &Item<'_>,
        rotation: Rotation,
        target: Point,
        flush: bool,
    ) -> Option<(Point, usize)> {
        let reach = (self.outline.width_nm().max(self.outline.height_nm())) / SEARCH_STEP_NM;
        let mut tried = 0_usize;
        for step in 0..=reach {
            let radius = step * SEARCH_STEP_NM;
            let count = if step == 0 {
                1
            } else {
                // About one candidate every 0.4 mm along the ring.
                usize::try_from((2.0 * std::f64::consts::PI * radius as f64 / 400_000.0) as i64)
                    .unwrap_or(8)
                    .max(8)
            };
            for index in 0..count {
                let angle = 2.0 * std::f64::consts::PI * index as f64 / count as f64;
                let centre = Point::new(
                    target.x_nm + (radius as f64 * angle.cos()) as i64,
                    target.y_nm + (radius as f64 * angle.sin()) as i64,
                );
                tried += 1;
                if self.fits(side, item.rect_at(centre, rotation), flush) {
                    return Some((centre, tried));
                }
            }
        }
        None
    }
}

impl Occupancy {
    /// The free courtyard centre nearest `target` that keeps the coordinate
    /// perpendicular to `edge`, so a connector stays on its rim.
    fn along_edge(
        &self,
        side: Layer,
        item: &Item<'_>,
        rotation: Rotation,
        target: Point,
        edge: &PlacementEdge,
    ) -> Option<(Point, usize)> {
        let along_x = matches!(edge, PlacementEdge::Top | PlacementEdge::Bottom);
        let reach = (self.outline.width_nm().max(self.outline.height_nm())) / SEARCH_STEP_NM;
        let mut tried = 0_usize;
        for step in 0..=reach {
            let offset = step * SEARCH_STEP_NM;
            for sign in [1_i64, -1] {
                if step == 0 && sign == -1 {
                    continue;
                }
                let centre = if along_x {
                    Point::new(target.x_nm + sign * offset, target.y_nm)
                } else {
                    Point::new(target.x_nm, target.y_nm + sign * offset)
                };
                tried += 1;
                if self.fits(side, item.rect_at(centre, rotation), true) {
                    return Some((centre, tried));
                }
            }
        }
        None
    }
}

/// Where a part with a `region` or `edge` hint belongs, as a courtyard centre.
fn hinted_target(
    item: &Item<'_>,
    rotation: Rotation,
    outline: Rect,
    margin_nm: i64,
) -> Option<(Point, bool)> {
    let hint = item.component.placement_hint.as_ref()?;
    let (hw, hh) = item.half(rotation);
    let left = outline.min.x_nm + hw;
    let right = outline.max.x_nm - hw;
    let top = outline.min.y_nm + hh;
    let bottom = outline.max.y_nm - hh;
    let mid_x = i64::midpoint(outline.min.x_nm, outline.max.x_nm);
    let mid_y = i64::midpoint(outline.min.y_nm, outline.max.y_nm);
    if let Some(edge) = &hint.edge {
        // A connector sits flush on its edge so its mating face is on the rim; any
        // other part keeps the edge margin, since its pads must clear the outline.
        let flush = crate::is_edge_flush_connector(item.component);
        return Some(match edge {
            PlacementEdge::Left => (Point::new(left, mid_y), flush),
            PlacementEdge::Right => (Point::new(right, mid_y), flush),
            PlacementEdge::Top => (Point::new(mid_x, top), flush),
            PlacementEdge::Bottom => (Point::new(mid_x, bottom), flush),
        });
    }
    let region = hint.region.as_ref()?;
    let inset = |value: i64, low: bool, extent: i64| {
        if low {
            value + margin_nm.max(extent)
        } else {
            value - margin_nm.max(extent)
        }
    };
    let corner_x = |low: bool| {
        if item.feature {
            if low {
                outline.min.x_nm + mm_to_nm(HOLE_INSET_MM)
            } else {
                outline.max.x_nm - mm_to_nm(HOLE_INSET_MM)
            }
        } else {
            inset(
                if low {
                    outline.min.x_nm
                } else {
                    outline.max.x_nm
                },
                low,
                hw,
            )
        }
    };
    let corner_y = |low: bool| {
        if item.feature {
            if low {
                outline.min.y_nm + mm_to_nm(HOLE_INSET_MM)
            } else {
                outline.max.y_nm - mm_to_nm(HOLE_INSET_MM)
            }
        } else {
            inset(
                if low {
                    outline.min.y_nm
                } else {
                    outline.max.y_nm
                },
                low,
                hh,
            )
        }
    };
    let point = match region {
        PlacementRegion::TopLeft => Point::new(corner_x(true), corner_y(true)),
        PlacementRegion::TopRight => Point::new(corner_x(false), corner_y(true)),
        PlacementRegion::BottomLeft => Point::new(corner_x(true), corner_y(false)),
        PlacementRegion::BottomRight => Point::new(corner_x(false), corner_y(false)),
        PlacementRegion::Centre => Point::new(mid_x, mid_y),
        PlacementRegion::TopEdge => Point::new(mid_x, top),
        PlacementRegion::BottomEdge => Point::new(mid_x, bottom),
        PlacementRegion::LeftEdge => Point::new(left, mid_y),
        PlacementRegion::RightEdge => Point::new(right, mid_y),
    };
    Some((point, false))
}

/// One attempt on a fixed outline.
fn pack(
    board: &Board,
    items: &[Item<'_>],
    sides: &HashMap<ComponentId, Option<Layer>>,
    outline: Rect,
    pinned: &PinnedPlacements,
    gap_nm: i64,
) -> Result<Placement, PlaceError> {
    let margin_nm = mm_to_nm(EDGE_MARGIN_MM);
    let mut occupied = Occupancy {
        outline,
        gap_nm,
        margin_nm,
        top: Vec::new(),
        bottom: Vec::new(),
    };
    let mut placed: HashMap<ComponentId, ComponentPlacement> = HashMap::new();
    let mut tried_total = 0_usize;
    let pad_offsets = crate::build_pad_offset_lookup(board);

    let by_id: HashMap<ComponentId, &Item<'_>> =
        items.iter().map(|item| (item.component.id, item)).collect();
    let layer_of = |id: ComponentId| sides.get(&id).copied().flatten().unwrap_or(Layer::Top);

    // 1. Parts the author pinned keep their place.
    for (id, (centre, rotation)) in pinned {
        let Some(item) = by_id.get(id) else {
            continue;
        };
        let side = sides.get(id).copied().flatten();
        let rect = item.rect_at(*centre, *rotation);
        occupied.add(if item.both_sides { None } else { side }, rect);
        placed.insert(
            *id,
            ComponentPlacement {
                id: *id,
                center: *centre,
                rotation: *rotation,
                layer: side.unwrap_or(Layer::Top),
            },
        );
    }

    // 2. Fixed parts: a hole in its corner, an edge connector on its edge, a part
    // with a `region` hint where the region is. Largest first.
    let mut fixed: Vec<&Item<'_>> = items
        .iter()
        .filter(|item| !placed.contains_key(&item.component.id))
        .filter(|item| {
            item.component
                .placement_hint
                .as_ref()
                .is_some_and(|hint| hint.edge.is_some() || hint.region.is_some())
        })
        .collect();
    fixed.sort_by(|a, b| {
        b.area_mm2()
            .total_cmp(&a.area_mm2())
            .then_with(|| a.component.refdes.cmp(&b.component.refdes))
    });
    for item in fixed {
        let side = sides.get(&item.component.id).copied().flatten();
        let layer = side.unwrap_or(Layer::Top);
        let Some((target, flush)) = hinted_target(item, item.rotation, outline, margin_nm) else {
            continue;
        };
        let edge = item
            .component
            .placement_hint
            .as_ref()
            .and_then(|hint| hint.edge.as_ref());
        // A flush connector keeps its mating face on the rim: it slides along
        // its edge and never moves inboard. Any other part takes the nearest
        // free spot in any direction.
        let spot = match edge.filter(|_| flush) {
            Some(edge) => occupied.along_edge(layer, item, item.rotation, target, edge),
            None => occupied.nearest(layer, item, item.rotation, target, flush),
        }
        .ok_or_else(|| no_room(item, outline, tried_total))?;
        tried_total += spot.1;
        occupied.add(
            if item.both_sides { None } else { side },
            item.rect_at(spot.0, item.rotation),
        );
        placed.insert(
            item.component.id,
            ComponentPlacement {
                id: item.component.id,
                center: spot.0,
                rotation: item.rotation,
                layer,
            },
        );
    }

    // 3. Everything else: largest first, after the part it is `near` when that is
    // already placed.
    let mut rest: Vec<&Item<'_>> = items
        .iter()
        .filter(|item| !placed.contains_key(&item.component.id))
        .collect();
    rest.sort_by(|a, b| {
        b.area_mm2()
            .total_cmp(&a.area_mm2())
            .then_with(|| a.component.refdes.cmp(&b.component.refdes))
    });
    let centre = Point::new(
        i64::midpoint(outline.min.x_nm, outline.max.x_nm),
        i64::midpoint(outline.min.y_nm, outline.max.y_nm),
    );
    let mut waiting: Vec<&Item<'_>> = rest;
    while !waiting.is_empty() {
        // Prefer a part whose anchor is already down; otherwise take the largest.
        let position = waiting
            .iter()
            .position(|item| {
                item.component
                    .placement_hint
                    .as_ref()
                    .and_then(|hint| hint.near.as_deref())
                    .and_then(|near| crate::resolve_near_target(board, near))
                    .is_none_or(|(anchor, _)| placed.contains_key(&anchor))
            })
            .unwrap_or(0);
        let item = waiting.remove(position);
        let side = sides.get(&item.component.id).copied().flatten();
        let layer = side.unwrap_or(Layer::Top);
        let target = near_target(board, item, &placed, &pad_offsets, &layer_of)
            .or_else(|| connected_centroid(board, item, &placed))
            .unwrap_or(centre);
        let mut spot = occupied.nearest(layer, item, item.rotation, target, false);
        let mut rotation = item.rotation;
        if spot.is_none() {
            // A quarter turn can open a gap a part could not use upright.
            rotation = if item.rotation.swaps_extents() {
                Rotation::Zero
            } else {
                Rotation::Ninety
            };
            spot = occupied.nearest(layer, item, rotation, target, false);
        }
        let (at, tried) = spot.ok_or_else(|| no_room(item, outline, tried_total))?;
        tried_total += tried;
        occupied.add(
            if item.both_sides { None } else { side },
            item.rect_at(at, rotation),
        );
        placed.insert(
            item.component.id,
            ComponentPlacement {
                id: item.component.id,
                center: at,
                rotation,
                layer,
            },
        );
    }

    let mut components: Vec<ComponentPlacement> = board
        .components
        .iter()
        .filter_map(|component| placed.get(&component.id).copied())
        .collect();
    components.sort_by_key(|placed| placed.id.0);
    Ok(Placement {
        board_outline: outline,
        components,
    })
}

fn no_room(item: &Item<'_>, outline: Rect, tried: usize) -> PlaceError {
    PlaceError::NoLegalPosition {
        refdes: item.component.refdes.clone(),
        board_w_mm: outline.width_nm() as f64 / 1e6,
        board_h_mm: outline.height_nm() as f64 / 1e6,
        tried,
        retry_refdes: None,
    }
}

/// The point a `near` hint names: the anchor's courtyard centre, or the pad of
/// its pin when the hint names one.
fn near_target(
    board: &Board,
    item: &Item<'_>,
    placed: &HashMap<ComponentId, ComponentPlacement>,
    pad_offsets: &crate::PadOffsetLookup,
    _layer_of: &dyn Fn(ComponentId) -> Layer,
) -> Option<Point> {
    let near = item.component.placement_hint.as_ref()?.near.as_deref()?;
    let (anchor, pin) = crate::resolve_near_target(board, near)?;
    let anchor_placement = placed.get(&anchor)?;
    let Some(pin) = pin else {
        return Some(anchor_placement.center);
    };
    let offset = pad_offsets.lookup(anchor, pin.0 as usize)?;
    let (dx, dy) =
        anchor_placement
            .rotation
            .rotate_offset_on(anchor_placement.layer, offset.0, offset.1);
    Some(Point::new(
        anchor_placement.center.x_nm + dx,
        anchor_placement.center.y_nm + dy,
    ))
}

/// The centroid of the placed parts `item` shares a net with.
fn connected_centroid(
    board: &Board,
    item: &Item<'_>,
    placed: &HashMap<ComponentId, ComponentPlacement>,
) -> Option<Point> {
    let mut partners: HashSet<ComponentId> = HashSet::new();
    for net in &board.nets {
        if net
            .endpoints
            .iter()
            .any(|endpoint| endpoint.component == item.component.id)
        {
            for endpoint in &net.endpoints {
                if endpoint.component != item.component.id
                    && placed.contains_key(&endpoint.component)
                {
                    partners.insert(endpoint.component);
                }
            }
        }
    }
    if partners.is_empty() {
        return None;
    }
    let count = i64::try_from(partners.len()).ok()?;
    let (x, y) = partners.iter().fold((0_i64, 0_i64), |(x, y), id| {
        let centre = placed[id].center;
        (x + centre.x_nm, y + centre.y_nm)
    });
    Some(Point::new(x / count, y / count))
}

/// Place `board` with its parts balanced between the two sides.
///
/// A declared outline is the frame and the placement either fits it or fails;
/// without one the outline is sized from the larger side's courtyard area and
/// grown until the parts fit.
///
/// # Errors
/// [`PlaceError::NoLegalPosition`] naming the part that has no room.
pub fn place<S: std::hash::BuildHasher>(
    board: &Board,
    extra_margin_mm: f64,
    rotation_overrides: &HashMap<ComponentId, Rotation, S>,
    pinned: &PinnedPlacements,
    pinned_layers: &PinnedLayers,
) -> Result<Placement, PlaceError> {
    let items = items(board, rotation_overrides);
    let sides = assign(board, &items, pinned_layers);
    let gap_nm = mm_to_nm(
        GAP_MM
            .max(crate::spacing_gap_mm(board).unwrap_or(0.0))
            .max(0.0),
    );
    let _ = extra_margin_mm;

    if let Some(declared) = board.outline.as_ref() {
        let outline = Rect::new(
            Point::new(0, 0),
            Point::new(declared.width.0, declared.height.0),
        );
        return pack(board, &items, &sides, outline, pinned, gap_nm);
    }

    let (top, bottom) = {
        let mut area = [0.0_f64; 2];
        for item in &items {
            match sides
                .get(&item.component.id)
                .copied()
                .flatten()
                .filter(|_| !item.both_sides)
            {
                None => {
                    area[0] += item.area_mm2();
                    area[1] += item.area_mm2();
                }
                Some(Layer::Bottom) => area[1] += item.area_mm2(),
                Some(_) => area[0] += item.area_mm2(),
            }
        }
        (area[0], area[1])
    };
    let side_mm = (top.max(bottom) / TARGET_FILL).sqrt().max(10.0);
    let mut scale = 1.0;
    let mut last = None;
    for _ in 0..MAX_ATTEMPTS {
        let width = mm_to_nm(side_mm * scale * 1.05);
        let height = mm_to_nm(side_mm * scale / 1.05);
        let outline = Rect::new(Point::new(0, 0), Point::new(width, height));
        match pack(board, &items, &sides, outline, pinned, gap_nm) {
            Ok(placement) => return Ok(placement),
            Err(error) => last = Some(error),
        }
        scale *= GROWTH;
    }
    Err(last.unwrap_or(PlaceError::AreaInsufficient {
        placed_mm2: top + bottom,
        board_mm2: 0.0,
    }))
}

/// Pairs of parts whose courtyards intersect on a side they share.
///
/// Two courtyards collide only when they are on the same side, or when one of
/// them is drilled through the board. The placement packs with a gap, so this is
/// empty for any placement [`place`] returns.
#[must_use]
pub fn overlapping_pairs(board: &Board, placement: &Placement) -> Vec<(String, String)> {
    let rects: Vec<(&Component, Layer, bool, Rect)> = placement
        .components
        .iter()
        .filter_map(|placed| {
            let component = board.component(placed.id)?;
            let (w_mm, h_mm) = component.part.as_ref().map_or_else(
                || crate::fallback_courtyard(&component.kind),
                |part| synth_layout::pcb_courtyard_geometry_for_part(part).1,
            );
            let (hw, hh) = if placed.rotation.swaps_extents() {
                (mm_to_nm(h_mm) / 2, mm_to_nm(w_mm) / 2)
            } else {
                (mm_to_nm(w_mm) / 2, mm_to_nm(h_mm) / 2)
            };
            Some((
                component,
                placed.layer,
                drilled_through(component),
                Rect::from_center_half_extents(placed.center, hw, hh),
            ))
        })
        .collect();
    let mut pairs = Vec::new();
    for (index, a) in rects.iter().enumerate() {
        for b in &rects[index + 1..] {
            if a.1 != b.1 && !a.2 && !b.2 {
                continue;
            }
            if a.3.intersects(&b.3) {
                pairs.push((a.0.refdes.clone(), b.0.refdes.clone()));
            }
        }
    }
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lower(body: &str, outline: &str) -> Board {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .canonicalize()
            .unwrap();
        let registry = synth_registry::load_dir(&root.join("registry").join("parts")).unwrap();
        let src =
            format!("board \"b\" {{\n requires double_sided_assembly\n {outline}\n {body}\n}}");
        let parsed = synth_parser::parse(&src, "inline.synth");
        assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
        synth_ir::lower(&parsed.ast.unwrap(), &registry, "inline.synth")
            .board
            .unwrap()
    }

    fn run(board: &Board) -> Result<Placement, PlaceError> {
        place(
            board,
            0.0,
            &HashMap::new(),
            &PinnedPlacements::new(),
            &PinnedLayers::new(),
        )
    }

    fn at<'a>(board: &Board, placement: &'a Placement, refdes: &str) -> &'a ComponentPlacement {
        let id = board
            .components
            .iter()
            .find(|c| c.refdes == refdes)
            .unwrap()
            .id;
        placement.components.iter().find(|p| p.id == id).unwrap()
    }

    #[test]
    fn two_edge_connectors_share_their_edge_or_fail_and_never_move_inboard() {
        let two = "component J1: connector \"header_1x3\" { placement_hint { edge: right priority: hard } }\n\
                   component J2: connector \"header_1x3\" { placement_hint { edge: right priority: hard } }";
        let board = lower(two, "outline 20mm x 30mm");
        let placement = run(&board).expect("two headers fit one 30 mm edge");
        let (j1, j2) = (at(&board, &placement, "J1"), at(&board, &placement, "J2"));
        assert_eq!(j1.center.x_nm, j2.center.x_nm, "{j1:?} {j2:?}");
        assert_ne!(j1.center.y_nm, j2.center.y_nm);
        // Nothing is inboard of the first: the rim coordinate is shared.
        let short = lower(two, "outline 20mm x 12mm");
        assert!(
            matches!(run(&short), Err(PlaceError::NoLegalPosition { .. })),
            "a connector with no room on its edge fails instead of moving inboard"
        );
    }

    #[test]
    fn an_smd_connector_is_not_drilled_through_and_a_header_is() {
        let board = lower(
            "component J1: connector \"header_1x3\"\n component R1: resistor \"r_generic_0603\"",
            "",
        );
        let mut header = board.components[0].clone();
        assert!(drilled_through(&header));
        let smd = "Connector_JST:JST_PH_S2B-PH-SM4-TB_1x02-1MP_P2.00mm_Horizontal";
        if synth_layout::kicad_footprint_loader::pads(smd).is_none() {
            eprintln!("KiCad footprint library absent: SMD case skipped");
            return;
        }
        header.part.as_mut().unwrap().kicad_footprint = Some(smd.to_string());
        assert!(!drilled_through(&header), "SMD pads do not cross the board");
    }

    #[test]
    fn a_part_pinned_to_the_bottom_is_packed_and_balanced_on_the_bottom() {
        let board = lower(
            "component R1: resistor \"r_generic_0603\"\n component R2: resistor \"r_generic_0603\"",
            "outline 10mm x 10mm",
        );
        let id = |r: &str| board.components.iter().find(|c| c.refdes == r).unwrap().id;
        let centre = Point::new(5_000_000, 5_000_000);
        let pinned: PinnedPlacements = [(id("R1"), (centre, Rotation::Zero))].into();
        let layers: PinnedLayers = [(id("R1"), Layer::Bottom)].into();
        let placement = place(&board, 0.0, &HashMap::new(), &pinned, &layers).expect("places");
        let (r1, r2) = (at(&board, &placement, "R1"), at(&board, &placement, "R2"));
        assert_eq!(r1.layer, Layer::Bottom);
        assert_eq!(r1.center, centre);
        // R2 is free and goes to the other side, where nothing is pinned, so it
        // takes the middle of the board that R1 holds on the bottom.
        assert_eq!(r2.layer, Layer::Top);
        assert_eq!(r2.center, centre);
        assert!(overlapping_pairs(&board, &placement).is_empty());
    }

    #[test]
    fn heavy_parts_stay_on_top_and_a_near_part_follows_its_anchor() {
        let board = lower(
            "component E1: capacitor \"c_electrolytic_1000uf\"\n\
             component L1: inductor \"l_1210_10uh\"\n\
             component C1: capacitor \"c_generic_0603\" { placement_hint { near: \"E1\" priority: hard } }\n\
             component R1: resistor \"r_generic_0603\"\n\
             component R2: resistor \"r_generic_0603\"\n\
             component R3: resistor \"r_generic_0603\"",
            "",
        );
        let placement = run(&board).expect("places");
        for refdes in ["E1", "L1", "C1"] {
            assert_eq!(
                at(&board, &placement, refdes).layer,
                Layer::Top,
                "{refdes} follows the heavy part's side"
            );
        }
        assert!(
            ["R1", "R2", "R3"]
                .iter()
                .any(|r| at(&board, &placement, r).layer == Layer::Bottom),
            "the free parts still balance onto the bottom"
        );
    }

    #[test]
    fn a_ferrite_bead_is_not_held_on_top_as_an_inductor_is() {
        let board = lower(
            "component L1: inductor \"l_generic_0603\"\n\
             component FB1: inductor \"ferrite_bead_0603\"",
            "",
        );
        let placement = run(&board).expect("places");
        assert_eq!(at(&board, &placement, "L1").layer, Layer::Top);
        assert_eq!(at(&board, &placement, "FB1").layer, Layer::Bottom);
    }

    #[test]
    fn a_soft_near_part_is_balanced_instead_of_following_its_anchor() {
        let board = lower(
            "component E1: capacitor \"c_electrolytic_1000uf\"\n\
             component C1: capacitor \"c_generic_0603\" { placement_hint { near: \"E1\" } }\n\
             component C2: capacitor \"c_generic_0603\" { placement_hint { near: \"E1\" } }",
            "",
        );
        let placement = run(&board).expect("places");
        assert_eq!(at(&board, &placement, "E1").layer, Layer::Top);
        assert!(
            ["C1", "C2"]
                .iter()
                .any(|r| at(&board, &placement, r).layer == Layer::Bottom),
            "a soft hint leaves the part to the lighter side"
        );
    }
}
