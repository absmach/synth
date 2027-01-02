// SPDX-License-Identifier: Apache-2.0

//! Multi-sheet planning and splitting (§P26).
//!
//! Small boards keep the historic single-sheet layout byte for byte.
//! A board splits only when it is *large* — its single-sheet content
//! no longer fits the biggest standard sheet (A2) — *and* it is
//! *splittable* — its components span at least two sheet boundaries
//! (`sheet` blocks or import files, which lower to implicit sheets).
//!
//! The split plans the page boundaries first, then lays each non-empty
//! partition out as its own small board through the single-sheet
//! pipeline. A page therefore chooses the smallest standard sheet its
//! own content needs and packs its regions on that page, instead of
//! inheriting the long strip the global layout gave them. Cross-sheet
//! wires become [`HierarchicalLabel`] stubs, and captions, boxes,
//! legends, and notes are recomputed per sheet. A design with
//! schematic sidecar overrides keeps the old rigid slice, so a
//! hand-placed page does not move. Component and net ids are never
//! remapped in the result — every sheet reports the parent [`Board`]'s
//! ids, which is what lets ERC, power inference, and the PCB flow stay
//! sheet-agnostic.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use synth_ir::{Board, ComponentId, NetId};

use crate::{
    ComponentPlacement, GROUP_CONTENT_PAD, GROUP_TITLE_BAND_MM, HierarchicalLabel, Layout,
    PAGE_MARGIN, SHEET_BORDER_MM, SheetSize, annotate_groups, clamp_annotations_to_sheet,
    compact_sheet_to_fit, effective_group, grow_sheet_to_fit, place_connector_legends,
    place_design_notes, resolve_text_overlaps, settle_sheet_size, sidecar,
};

/// One sheet's share of a board: `None` is the root sheet, `Some`
/// is a `sheet`-block or import-file boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SheetPartition {
    pub name: Option<String>,
    pub components: Vec<ComponentId>,
}

/// One laid-out sheet: its identity plus its page-local [`Layout`].
/// Positions are rebased per sheet; ids still address the parent
/// [`Board`].
#[derive(Debug, Clone, PartialEq)]
pub struct SheetLayout {
    pub name: Option<String>,
    pub layout: Layout,
}

/// Partition a board along its natural boundaries: an explicit
/// `sheet` block (or an import file, which lowers to one) if the
/// component has one, otherwise its declared `group` — a region
/// already carries a caption, a note and a colour, which is most of a
/// sheet header (Phase C4). Components with neither land on the root
/// sheet; the rest group by boundary name in first-seen component
/// order. The root partition always comes first, even when empty (a
/// board whose components all live in sheets still needs a root file
/// for its sheet instances) — so exporters can rely on
/// `partitions[0]` being root. Empty named partitions never occur.
///
/// Splitting only happens when the board overflows A2 (see
/// [`layout_sheets`]), so a small grouped board stays on one sheet
/// with its regions drawn as boxes; only a board too large for A2
/// falls back to one sheet per region.
///
/// # Panics
///
/// Never in practice: the internal `expect` guards a map entry this
/// function inserted on the line above.
pub fn plan_sheets(board: &Board) -> Vec<SheetPartition> {
    let mut order: Vec<Option<String>> = vec![None];
    let mut members: HashMap<Option<String>, Vec<ComponentId>> = HashMap::new();
    members.insert(None, Vec::new());
    for component in &board.components {
        // Explicit sheet first; a declared group is the implicit
        // boundary when there is none.
        let key = component.sheet.clone().or_else(|| component.group.clone());
        if !members.contains_key(&key) {
            members.insert(key.clone(), Vec::new());
            order.push(key.clone());
        }
        members
            .get_mut(&key)
            .expect("partition exists")
            .push(component.id);
    }
    order
        .into_iter()
        .map(|name| SheetPartition {
            components: members.remove(&name).unwrap_or_default(),
            name,
        })
        .collect()
}

/// True when the laid-out content needs more room than the largest page
/// this design will use on a single sheet, so it must be split into a
/// hierarchy. Measures the content the way `grow_sheet_to_fit` does, through
/// [`crate::content_bounds`], so the two cannot disagree about whether the
/// content fits.
///
/// The threshold follows `schematic { overflow }`: A0 by default, so a
/// board that overflows A4 keeps growing through the standard ladder, or
/// the requested page under `overflow = "hierarchy"`, where more content
/// means more sheets.
pub fn sheet_overflow(board: &Board, layout: &Layout) -> bool {
    let Some((need_w, need_h)) = crate::page_needs(board, layout) else {
        return false;
    };
    let (ceiling_w, ceiling_h) = crate::max_single_sheet(board).dims_mm();
    need_w > ceiling_w || need_h > ceiling_h
}

/// Lay out every sheet of a board: single-sheet layout as today when
/// the board is small or unsplittable, one [`SheetLayout`] per sheet
/// boundary otherwise. The caller renders one KiCad sheet per entry
/// (root first).
///
/// `sidecar` is the schematic layout sidecar, if the design has one.
/// When it pins at least one component, the split keeps the drawn
/// sheet as it is instead of laying each page out again, because
/// re-packing would move parts the author placed on purpose. A sidecar
/// that only records a page fit or forced labels leaves the layout
/// free to re-pack.
pub fn layout_sheets(board: &Board, global: Layout, sidecar: Option<&Path>) -> Vec<SheetLayout> {
    let pinned = sidecar::has_component_overrides(sidecar);
    if !sheet_overflow(board, &global) {
        return vec![SheetLayout {
            name: None,
            layout: global,
        }];
    }
    let planned = plan_sheets(board);
    if planned.iter().filter(|p| !p.components.is_empty()).count() < 2 {
        return vec![SheetLayout {
            name: None,
            layout: global,
        }];
    }
    let mut partitions = planned;
    // A group is a drawing region, not a sheet the author asked for. When
    // every component sits in one, splitting leaves the root with nothing
    // but sheet symbols round empty space; the first group's content takes
    // the root instead. Explicit `sheet` blocks are the author's own
    // hierarchy, so they keep their empty root.
    if partitions[0].components.is_empty() && board.components.iter().all(|c| c.sheet.is_none()) {
        let first = partitions.remove(1);
        partitions[0].components = first.components;
    }
    split_layout_with_pinned(board, &global, &partitions, pinned)
}

/// Split a finished global [`Layout`] into per-sheet page-local
/// layouts.
///
/// Each non-empty partition is laid out again as its own board, so a
/// page is sized from what that sheet draws instead of the strip the
/// global layout gave it. Cross-sheet signal nets become
/// [`HierarchicalLabel`] stubs (power nets keep their global symbols);
/// captions, boxes, legends, and notes are recomputed per sheet.
#[cfg(test)]
fn split_layout(board: &Board, global: &Layout, partitions: &[SheetPartition]) -> Vec<SheetLayout> {
    split_layout_with_pinned(board, global, partitions, false)
}

fn split_layout_with_pinned(
    board: &Board,
    global: &Layout,
    partitions: &[SheetPartition],
    pinned: bool,
) -> Vec<SheetLayout> {
    let power_nets: HashSet<NetId> = global.power_flags.iter().map(|f| f.net).collect();
    // Net -> partitions containing at least one endpoint.
    let mut net_partitions: HashMap<NetId, Vec<usize>> = HashMap::new();
    for (pi, partition) in partitions.iter().enumerate() {
        let members: HashSet<ComponentId> = partition.components.iter().copied().collect();
        for net in &board.nets {
            if net.endpoints.iter().any(|e| members.contains(&e.component)) {
                net_partitions.entry(net.id).or_default().push(pi);
            }
        }
    }
    let cross_net: HashSet<NetId> = net_partitions
        .iter()
        .filter_map(|(net, parts)| (parts.len() > 1).then_some(*net))
        .collect();
    // Which rendered sheet each note belongs to: its own `sheet` block, else
    // the partition holding most of its group's components (ties to the root,
    // which comes first). Taken from the partitions actually rendered, so a
    // group merged onto the root keeps its note.
    let note_homes: Vec<Option<String>> = board
        .notes
        .iter()
        .map(|note| {
            if note.sheet.is_some() {
                return note.sheet.clone();
            }
            let group = note.group.as_deref()?;
            let mut best: Option<(&Option<String>, usize)> = None;
            for partition in partitions {
                let count = partition
                    .components
                    .iter()
                    .filter(|&&id| {
                        board.component(id).and_then(|c| c.group.as_deref()) == Some(group)
                    })
                    .count();
                if count > 0 && best.is_none_or(|(_, most)| count > most) {
                    best = Some((&partition.name, count));
                }
            }
            best.and_then(|(name, _)| name.clone())
        })
        .collect();

    partitions
        .iter()
        .enumerate()
        .map(|(pi, partition)| {
            let members: HashSet<ComponentId> = partition.components.iter().copied().collect();
            // Hierarchical stubs for cross-sheet signal nets: one per
            // in-partition endpoint, named by the shared net name.
            // Power nets are skipped — their symbols join globally.
            let stubs: Vec<(&synth_ir::Net, &synth_ir::NetEndpoint)> = board
                .nets
                .iter()
                .filter(|net| cross_net.contains(&net.id) && !power_nets.contains(&net.id))
                .flat_map(|net| net.endpoints.iter().map(move |endpoint| (net, endpoint)))
                .filter(|(_, e)| {
                    members.contains(&e.component) && board.pin(e.component, e.pin).is_some()
                })
                .collect();

            let mut layout = if pinned {
                // A hand-placed page keeps its arrangement: copy the drawn
                // sheet as it is. `anchor_sheet` moves the whole slice onto
                // the page once its boxes exist.
                slice_sheet(global, &members, &net_partitions, pi, &cross_net)
            } else {
                relayout_sheet(
                    board,
                    &members,
                    &global.power_flags,
                    partition.name.as_deref(),
                    &note_homes,
                )
            };
            // `power_nets` are excluded from hierarchical stubs below, and
            // the cross-sheet wire is dropped, so a page that touches a power
            // net must carry a power symbol of its own. The global classifier
            // flags every endpoint, but make that guarantee here: a sheet
            // whose only endpoints are passive pins (a decoupling bank with
            // its regulator on another page) would otherwise lose the net.
            for net in &power_nets {
                if !cross_net.contains(net) || layout.power_flags.iter().any(|f| f.net == *net) {
                    continue;
                }
                let Some(flag) = global.power_flags.iter().find(|f| f.net == *net) else {
                    continue;
                };
                let Some(endpoint) = board
                    .net(*net)
                    .into_iter()
                    .flat_map(|net| net.endpoints.iter())
                    .find(|e| {
                        members.contains(&e.component) && board.pin(e.component, e.pin).is_some()
                    })
                else {
                    continue;
                };
                layout.power_flags.push(crate::PowerFlag {
                    net: *net,
                    component: endpoint.component,
                    pin: endpoint.pin,
                    kind: flag.kind,
                    label: flag.label.clone(),
                });
            }
            // A wire survives only on its net's home sheet: nets touching
            // several partitions lose their wires everywhere (hierarchical
            // stubs take over).
            layout.wires.retain(|w| !cross_net.contains(&w.net));
            layout.net_labels.retain(|l| !cross_net.contains(&l.net));
            layout.hierarchical_labels.clear();
            for (net, endpoint) in &stubs {
                layout.hierarchical_labels.push(HierarchicalLabel {
                    net: net.id,
                    component: endpoint.component,
                    pin: endpoint.pin,
                    // The shared net name is what joins the sheets in
                    // KiCad — identical text on every sheet the net
                    // touches, like local net labels.
                    label: net.name.clone(),
                });
            }
            if pinned {
                // The slice carries no captions or boxes; draw them round
                // the copied parts.
                annotate_groups(board, &mut layout);
                place_connector_legends(board, &mut layout);
                place_sheet_notes(board, &mut layout, partition.name.as_deref(), &note_homes);
            } else if layout.components.is_empty() {
                // An empty root still carries the board's own notes, but not
                // the group notes that already sit on their own sheet.
                let mut root = board.clone();
                root.notes = board
                    .notes
                    .iter()
                    .zip(&note_homes)
                    .filter(|(_, home)| home.as_deref() == partition.name.as_deref())
                    .map(|(note, _)| note.clone())
                    .collect();
                place_design_notes(&root, &mut layout, false);
            }
            // The re-laid-out page already carries this sheet's captions,
            // legends and notes: its sub-board was cut down to those notes
            // before it was laid out.
            grow_boxes_for_stubs(board, &mut layout, &stubs);
            anchor_sheet(board, &mut layout, &stubs);
            resolve_text_overlaps(board, &mut layout);
            if !pinned && pi > 0 {
                fit_one_group_sheet(board, &mut layout);
            }
            if pinned {
                grow_sheet_to_fit(board, &mut layout);
                compact_sheet_to_fit(board, &mut layout);
                // Sub-sheets honour the same `schematic { paper }` request as
                // the root, so a design that asked for A3 does not come back
                // as a hierarchy of A4 pages.
                settle_sheet_size(board, &mut layout);
            }
            // The re-laid-out page already went through the same sizing
            // passes, and its notes were cut down to this sheet's before it
            // was laid out, so its page is already the smallest this content
            // needs. Re-running them here would grow it around the region
            // boxes' bottom edge, so only the annotations are clamped.
            clamp_annotations_to_sheet(&mut layout);
            SheetLayout {
                name: partition.name.clone(),
                layout,
            }
        })
        .collect()
}

/// Copy one partition of a finished [`Layout`] onto its own page.
fn slice_sheet(
    global: &Layout,
    members: &HashSet<ComponentId>,
    net_partitions: &HashMap<NetId, Vec<usize>>,
    pi: usize,
    cross_net: &HashSet<NetId>,
) -> Layout {
    let keep_wire = |net: NetId| -> bool {
        net_partitions
            .get(&net)
            .is_some_and(|parts| parts.len() == 1 && parts[0] == pi)
    };
    let wires: Vec<_> = global
        .wires
        .iter()
        .filter(|w| keep_wire(w.net))
        .cloned()
        .collect();
    // Junctions survive only where kept wires still meet: a dot left by a
    // dropped cross-sheet wire would dangle.
    let junctions = global
        .junctions
        .iter()
        .copied()
        .filter(|&(jx, jy)| {
            wires
                .iter()
                .flat_map(|w| w.points.windows(2))
                .filter(|pair| pair.len() == 2)
                .any(|pair| point_on_segment((jx, jy), pair[0], pair[1], 1e-6))
        })
        .collect();
    Layout {
        components: global
            .components
            .iter()
            .filter(|p| members.contains(&p.id))
            .copied()
            .collect(),
        wires,
        junctions,
        power_flags: global
            .power_flags
            .iter()
            .filter(|f| members.contains(&f.component))
            .cloned()
            .collect(),
        net_labels: global
            .net_labels
            .iter()
            .filter(|l| members.contains(&l.component) && !cross_net.contains(&l.net))
            .cloned()
            .collect(),
        hierarchical_labels: Vec::new(),
        annotations: Vec::new(),
        group_boxes: Vec::new(),
        sheet_size: SheetSize::A4,
    }
}

/// Lay out one partition as its own board, so the page is chosen from what
/// that sheet actually draws rather than from the global strip.
fn relayout_sheet(
    board: &Board,
    members: &HashSet<ComponentId>,
    global_flags: &[crate::PowerFlag],
    sheet: Option<&str>,
    note_homes: &[Option<String>],
) -> Layout {
    let sub = partition_board(board, members, sheet, note_homes);
    if sub.board.components.is_empty() {
        return Layout {
            components: Vec::new(),
            wires: Vec::new(),
            junctions: Vec::new(),
            power_flags: Vec::new(),
            net_labels: Vec::new(),
            hierarchical_labels: Vec::new(),
            annotations: Vec::new(),
            group_boxes: Vec::new(),
            // The page is still the one the design asked for; the root's
            // sheet instances and notes are fitted later.
            sheet_size: crate::requested_sheet(board),
        };
    }
    let power_nets: HashSet<NetId> = global_flags
        .iter()
        .filter_map(|flag| sub.sub_net_ids.get(&flag.net).copied())
        .collect();
    let mut layout = crate::layout_with_power(&sub.board, &power_nets);
    // The global classification knows a rail is power even when this sheet
    // holds only its decoupling pins. Keep it, and re-route if the local
    // one drew a wire the page should draw as a symbol.
    let flags: Vec<crate::PowerFlag> = global_flags
        .iter()
        .filter(|f| members.contains(&f.component))
        .filter_map(|flag| {
            Some(crate::PowerFlag {
                net: *sub.sub_net_ids.get(&flag.net)?,
                component: *sub.sub_component_ids.get(&flag.component)?,
                pin: flag.pin,
                kind: flag.kind,
                label: flag.label.clone(),
            })
        })
        .collect();
    let same = flags.len() == layout.power_flags.len()
        && flags.iter().all(|f| layout.power_flags.contains(f));
    if !same {
        layout.power_flags = flags;
        crate::route_and_label(&sub.board, &mut layout);
    }
    remap_to_parent(&mut layout, &sub);
    layout
}

/// The parent board's ids for the components and nets of one partition.
///
/// [`Board::component`] and [`Board::net`] index their vectors by id, so a
/// sub-board has to renumber what it keeps; [`remap_to_parent`] turns the
/// laid-out sub-board back into the parent's ids before the page leaves this
/// module.
struct PartitionBoard {
    board: Board,
    /// Sub-board index → parent component id.
    parent_components: Vec<ComponentId>,
    /// Sub-board index → parent net id.
    parent_nets: Vec<NetId>,
    /// Parent component id → sub-board index.
    sub_component_ids: HashMap<ComponentId, ComponentId>,
    /// Parent net id → sub-board index.
    sub_net_ids: HashMap<NetId, NetId>,
}

/// The part of the board one sheet holds: same refdes and values, each net cut
/// down to its endpoints on this sheet, and ids renumbered to keep the
/// index-by-id accessors valid.
fn partition_board(
    board: &Board,
    members: &HashSet<ComponentId>,
    sheet: Option<&str>,
    note_homes: &[Option<String>],
) -> PartitionBoard {
    let mut sub = board.clone();
    // Only this page's notes: `place_design_notes` grows a region box to hold
    // its note, so another page's note would inflate this page's paper.
    sub.notes = board
        .notes
        .iter()
        .zip(note_homes)
        .filter(|(_, home)| home.as_deref() == sheet)
        .map(|(note, _)| note.clone())
        .collect();
    let mut parent_components = Vec::new();
    let mut sub_component_ids = HashMap::new();
    let mut local_components = Vec::new();
    for component in &board.components {
        if !members.contains(&component.id) {
            continue;
        }
        let id = ComponentId(parent_components.len() as u32);
        sub_component_ids.insert(component.id, id);
        parent_components.push(component.id);
        let mut local = component.clone();
        local.id = id;
        local_components.push(local);
    }
    sub.components = local_components;

    let mut parent_nets = Vec::new();
    let mut sub_net_ids = HashMap::new();
    let mut local_nets = Vec::new();
    for net in &board.nets {
        let mut local = net.clone();
        local.endpoints.retain(|e| members.contains(&e.component));
        if local.endpoints.is_empty() {
            continue;
        }
        let id = NetId(parent_nets.len() as u32);
        sub_net_ids.insert(net.id, id);
        parent_nets.push(net.id);
        for endpoint in &mut local.endpoints {
            endpoint.component = sub_component_ids[&endpoint.component];
        }
        local.id = id;
        local_nets.push(local);
    }
    sub.nets = local_nets;
    // These name parts and nets of the whole design; the layout pipeline
    // never reads them.
    sub.diff_pairs.clear();
    sub.buses.clear();
    PartitionBoard {
        board: sub,
        parent_components,
        parent_nets,
        sub_component_ids,
        sub_net_ids,
    }
}

/// Turn a sub-board layout back into the parent board's ids.
fn remap_to_parent(layout: &mut Layout, sub: &PartitionBoard) {
    // The sub-board's ids are dense, so indexing the maps is exact.
    let component = |id: ComponentId| sub.parent_components[id.0 as usize];
    let net = |id: NetId| sub.parent_nets[id.0 as usize];
    for placement in &mut layout.components {
        placement.id = component(placement.id);
    }
    for wire in &mut layout.wires {
        wire.net = net(wire.net);
    }
    for label in &mut layout.net_labels {
        label.component = component(label.component);
        label.net = net(label.net);
    }
    for flag in &mut layout.power_flags {
        flag.component = component(flag.component);
        flag.net = net(flag.net);
    }
    for label in &mut layout.hierarchical_labels {
        label.component = component(label.component);
        label.net = net(label.net);
    }
}

/// Widen a region box to cover the hierarchical labels its pins get, so a
/// stub that hangs past the part stays inside its region.
fn grow_boxes_for_stubs(
    board: &Board,
    layout: &mut Layout,
    stubs: &[(&synth_ir::Net, &synth_ir::NetEndpoint)],
) {
    let placements: HashMap<ComponentId, &ComponentPlacement> =
        layout.components.iter().map(|p| (p.id, p)).collect();
    for (net, endpoint) in stubs {
        let Some((x0, y0, x1, y1)) = crate::route::net_label_rect(
            board,
            &net.name,
            endpoint.component,
            endpoint.pin,
            &placements,
            crate::LabelSpot::default(),
        ) else {
            continue;
        };
        let Some(group) = effective_group(board, endpoint.component) else {
            continue;
        };
        let Some(box_) = layout.group_boxes.iter_mut().find(|b| b.group == group) else {
            continue;
        };
        box_.min_mm.0 = box_.min_mm.0.min(x0 - GROUP_CONTENT_PAD);
        box_.min_mm.1 = box_.min_mm.1.min(y0 - GROUP_TITLE_BAND_MM);
        box_.max_mm.0 = box_.max_mm.0.max(x1 + GROUP_CONTENT_PAD);
        box_.max_mm.1 = box_.max_mm.1.max(y1 + GROUP_CONTENT_PAD);
    }
}

/// Start the sheet's leftmost drawn thing at the page margin (or the sheet
/// border when it has region boxes). The labels of nets that cross to
/// another sheet hang off a pin and are not part of the routed bounds, so
/// they are measured here too.
fn anchor_sheet(
    board: &Board,
    layout: &mut Layout,
    stubs: &[(&synth_ir::Net, &synth_ir::NetEndpoint)],
) {
    let origin = if layout.group_boxes.is_empty() {
        PAGE_MARGIN
    } else {
        SHEET_BORDER_MM
    };
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    if let Some((x0, _, y0, _)) = crate::content_bounds(board, layout) {
        min_x = min_x.min(x0);
        min_y = min_y.min(y0);
    }
    let placements: HashMap<ComponentId, &ComponentPlacement> =
        layout.components.iter().map(|p| (p.id, p)).collect();
    for (net, endpoint) in stubs {
        if let Some((x0, y0, ..)) = crate::route::net_label_rect(
            board,
            &net.name,
            endpoint.component,
            endpoint.pin,
            &placements,
            crate::LabelSpot::default(),
        ) {
            min_x = min_x.min(x0);
            min_y = min_y.min(y0);
        }
    }
    if !min_x.is_finite() {
        return;
    }
    let (dx, dy) = (
        crate::route::snap_grid_127(origin - min_x),
        crate::route::snap_grid_127(origin - min_y),
    );
    if dx != 0.0 || dy != 0.0 {
        crate::translate_layout(layout, dx, dy);
    }
}

/// Fit a split sheet that holds one group to what it draws.
///
/// The floorplan skips a sheet with fewer than two regions, and the page
/// pipeline sizes the page from the drawing's position before
/// [`anchor_sheet`] slides it onto the sheet border. For a tall drawing that
/// leaves a mostly blank A1 (or A0): no standard page between A2 and A1 holds
/// the content, while a page measured to the drawing does. Only an auto page
/// changes — a `schematic { paper }` request is kept verbatim — and only when
/// the measured page saves at least [`crate::CUSTOM_SHEET_MIN_SAVING`] of the
/// standard page, so a marginal trim keeps the standard frame. The root page
/// and multi-group sheets never reach this pass.
fn fit_one_group_sheet(board: &Board, layout: &mut Layout) {
    if board.schematic_paper.is_some() || layout.group_boxes.len() != 1 {
        return;
    }
    let (have_w, have_h) = layout.sheet_size.dims_mm();
    // A4/A3/A2 are already the compact standard choice; only the roomy rungs
    // need a measured alternative.
    if !matches!(layout.sheet_size, SheetSize::A1 | SheetSize::A0) {
        return;
    }
    let Some((_, max_x, _, max_y)) = crate::content_bounds(board, layout) else {
        return;
    };
    // The page is only as wide as the drawing plus the border, so the title
    // block always sits under the drawing's right edge: reserve its band, as
    // `page_needs` does for a box that overlaps the block's column.
    let grid = crate::CUSTOM_SHEET_QUANTUM_MM;
    let width = ((max_x + SHEET_BORDER_MM).max(crate::TITLE_BLOCK_W + 2.0 * crate::FRAME_INSET)
        / grid)
        .ceil()
        * grid;
    let height = ((max_y + crate::FRAME_INSET + crate::TITLE_BLOCK_H) / grid).ceil() * grid;
    if width * height >= have_w * have_h * crate::CUSTOM_SHEET_MIN_SAVING {
        return;
    }
    layout.sheet_size = SheetSize::Custom {
        width_mm: width,
        height_mm: height,
    };
}

/// Design notes for one sheet: its own `notes` (by sheet name),
/// group notes whose group lands mostly here, and — on the root
/// sheet only — unscoped board notes. Mirrors `place_design_notes`
/// but scoped to a partition instead of the whole board.
///
/// `homes` is one entry per `board.notes`, the sheet each is drawn on, as
/// [`split_layout_with_pinned`] worked it out from the partitions.
fn place_sheet_notes(
    board: &Board,
    layout: &mut Layout,
    sheet: Option<&str>,
    homes: &[Option<String>],
) {
    let scoped = Board {
        groups: Vec::new(),
        legends: board.legends,
        labels: board.labels,
        schematic_paper: board.schematic_paper,
        schematic_overflow: board.schematic_overflow,
        placement_spacing_nm: board.placement_spacing_nm,
        minimum: board.minimum,
        limits: board.limits,
        manufacturer_defs: board.manufacturer_defs.clone(),
        areas: board.areas.clone(),
        signal_layers: board.signal_layers.clone(),
        name: board.name.clone(),
        layers: board.layers,
        manufacturer: board.manufacturer.clone(),
        revision: board.revision.clone(),
        company: board.company.clone(),
        waivers: Vec::new(),
        claims: board.claims.clone(),
        components: board.components.clone(),
        nets: board.nets.clone(),
        diff_pairs: board.diff_pairs.clone(),
        notes: board
            .notes
            .iter()
            .zip(homes)
            .filter(|(_, home)| home.as_deref() == sheet)
            .map(|(note, _)| note.clone())
            .collect(),
        keepouts: board.keepouts.clone(),
        no_connects: Vec::new(),
        ground_domains: Vec::new(),
        pours: Vec::new(),
        stackup: board.stackup.clone(),
        outline: board.outline.clone(),
        netclasses: board.netclasses.clone(),
        buses: vec![],
        modules: vec![],
        variants: vec![],
        required_processes: std::collections::BTreeSet::new(),
        requirements: None,
        source_span: board.source_span,
    };
    // Group boxes were recomputed for this subset already, so group
    // notes resolve against page-local geometry.
    place_design_notes(&scoped, layout, false);
}

/// True when point `p` lies on segment `a→b` within tolerance.
fn point_on_segment(p: (f64, f64), a: (f64, f64), b: (f64, f64), eps: f64) -> bool {
    let cross = (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0);
    if cross.abs() > eps {
        return false;
    }
    let dot = (p.0 - a.0) * (b.0 - a.0) + (p.1 - a.1) * (b.1 - a.1);
    if dot < -eps {
        return false;
    }
    let len_sq = (b.0 - a.0).powi(2) + (b.1 - a.1).powi(2);
    dot <= len_sq + eps
}

#[cfg(test)]
mod tests {
    use synth_diagnostics::Span;
    use synth_ir::{Component, ComponentId, Net, NetEndpoint, NetId, Note, PinId};
    use synth_registry::{ElectricalType, Lifecycle, Part, PartId, Pin as RegPin, PinNumber};

    use super::*;
    use crate::{ComponentPlacement, Rotation, WirePath, body_size_for_part};

    fn pin(name: &str) -> RegPin {
        RegPin {
            name: name.to_string(),
            number: PinNumber(name.to_string()),
            electrical_type: ElectricalType::Passive,
            capabilities: Vec::new(),
            required: false,
            footprint_only: false,
            internal_pull: None,
            joins: None,
            unit: None,
            voltage_max_v: None,
            voltage_min_v: None,
            voltage_nominal_v: None,
            drive: None,
            gate: None,
            pwm: None,
        }
    }

    fn part(pins: Vec<RegPin>) -> Part {
        Part {
            id: PartId("r".to_string()),
            kind: "resistor".to_string(),
            description: None,
            version: 0,
            lifecycle: Lifecycle::Active,
            signed_by: Vec::new(),
            substitutes: Vec::new(),
            mpn: None,
            lcsc_pn: None,
            provenance: None,
            pins,
            required_decoupling: Vec::new(),
            kicad_symbol: None,
            kicad_footprint: None,
            footprint_dimensions: None,
            operating_conditions: None,
            spice: None,
        }
    }

    fn component(id: u32, refdes: &str, sheet: Option<&str>, pins: Vec<RegPin>) -> Component {
        Component {
            id: ComponentId(id),
            refdes: refdes.to_string(),
            kind: "resistor".to_string(),
            part: Some(part(pins)),
            value: None,
            dnp: false,
            properties: std::collections::BTreeMap::new(),
            placement_hint: None,
            escape: None,
            group: None,
            sheet: sheet.map(str::to_string),
            source_span: Span::new(0, 0),
        }
    }

    fn grouped_component(id: u32, refdes: &str, group: &str, pins: Vec<RegPin>) -> Component {
        let mut c = component(id, refdes, None, pins);
        c.group = Some(group.to_string());
        c
    }

    fn net(id: u32, name: &str, endpoints: &[(u32, u32)]) -> Net {
        Net {
            id: NetId(id),
            name: name.to_string(),
            auto_named: name.starts_with("net_"),
            endpoints: endpoints
                .iter()
                .map(|&(c, p)| NetEndpoint {
                    component: ComponentId(c),
                    pin: PinId(p),
                    source_span: Span::new(0, 0),
                })
                .collect(),
            netclass: None,
            voltage: None,
        }
    }

    fn board(components: Vec<Component>, nets: Vec<Net>) -> Board {
        Board {
            outline: None,
            schematic_overflow: None,
            placement_spacing_nm: None,
            minimum: synth_ir::DesignMinimum::default(),
            limits: synth_ir::DesignLimits::default(),
            manufacturer_defs: Vec::new(),
            areas: Vec::new(),
            signal_layers: Vec::new(),
            schematic_paper: None,
            groups: Vec::new(),
            legends: false,
            labels: true,
            name: "b".to_string(),
            layers: 2,
            manufacturer: None,
            revision: None,
            company: None,
            waivers: Vec::new(),
            claims: Vec::new(),
            components,
            nets,
            diff_pairs: Vec::new(),
            notes: Vec::new(),
            keepouts: Vec::new(),
            no_connects: Vec::new(),
            ground_domains: Vec::new(),
            pours: Vec::new(),
            stackup: None,
            netclasses: vec![],
            buses: vec![],
            modules: vec![],
            variants: vec![],
            required_processes: std::collections::BTreeSet::new(),
            requirements: None,
            source_span: Span::new(0, 0),
        }
    }

    fn placed(id: u32, x: f64, y: f64) -> ComponentPlacement {
        ComponentPlacement {
            id: ComponentId(id),
            center_mm: (x, y),
            rotation: Rotation::Zero,
        }
    }

    fn layout(placements: Vec<ComponentPlacement>, wires: Vec<WirePath>) -> Layout {
        Layout {
            components: placements,
            wires,
            junctions: Vec::new(),
            power_flags: Vec::new(),
            net_labels: Vec::new(),
            hierarchical_labels: Vec::new(),
            annotations: Vec::new(),
            group_boxes: Vec::new(),
            sheet_size: SheetSize::A4,
        }
    }

    #[test]
    fn plan_splits_on_group_when_no_sheet() {
        // Phase C4: a declared `group` is an implicit split boundary
        // when the component has no explicit `sheet`.
        let two = || vec![pin("p1"), pin("p2")];
        let b = board(
            vec![
                grouped_component(0, "R1", "Input", two()),
                grouped_component(1, "R2", "Power", two()),
                grouped_component(2, "R3", "Power", two()),
            ],
            vec![],
        );
        let plan = plan_sheets(&b);
        assert_eq!(plan.len(), 3, "root (empty) + two group sheets");
        assert_eq!(plan[0].name, None);
        assert!(plan[0].components.is_empty(), "no ungrouped components");
        assert_eq!(plan[1].name.as_deref(), Some("Input"));
        assert_eq!(plan[2].name.as_deref(), Some("Power"));
        assert_eq!(plan[2].components, vec![ComponentId(1), ComponentId(2)]);
    }

    #[test]
    fn plan_orders_root_first_then_first_seen_sheets() {
        let two = || vec![pin("p1"), pin("p2")];
        let b = board(
            vec![
                component(0, "R1", None, two()),
                component(1, "R2", Some("Power"), two()),
                component(2, "R3", Some("Input"), two()),
                component(3, "R4", Some("Power"), two()),
            ],
            vec![],
        );
        let plan = plan_sheets(&b);
        assert_eq!(plan.len(), 3);
        assert_eq!(plan[0].name, None);
        assert_eq!(plan[0].components, vec![ComponentId(0)], "root partition");
        assert_eq!(plan[1].name.as_deref(), Some("Power"));
        assert_eq!(plan[2].name.as_deref(), Some("Input"));
    }

    #[test]
    fn split_labels_cross_nets_and_keeps_intra_wires() {
        let two = || vec![pin("p1"), pin("p2")];
        let b = board(
            vec![
                component(0, "R1", None, two()),
                component(1, "R2", Some("Power"), two()),
                component(2, "R3", Some("Power"), two()),
            ],
            vec![
                // Cross-sheet signal net: R1.p1 (root) + R2.p1.
                net(0, "SIG", &[(0, 0), (1, 0)]),
                // Intra-sheet net inside Power.
                net(1, "LOCAL", &[(1, 1), (2, 1)]),
            ],
        );
        let global = layout(
            vec![
                placed(0, 30.0, 30.0),
                placed(1, 100.0, 30.0),
                placed(2, 170.0, 30.0),
            ],
            vec![
                WirePath {
                    net: NetId(0),
                    points: vec![(30.0, 30.0), (100.0, 30.0)],
                    junctions: Vec::new(),
                },
                WirePath {
                    net: NetId(1),
                    points: vec![(100.0, 40.0), (170.0, 40.0)],
                    junctions: Vec::new(),
                },
            ],
        );
        let partitions = plan_sheets(&b);
        // The rigid (pinned) slice keeps the global wires; the re-laid-out
        // path re-routes the sheet and is covered by the fill tests.
        let sheets = split_layout_with_pinned(&b, &global, &partitions, true);
        assert_eq!(sheets.len(), 2);
        let root = &sheets[0];
        let power = &sheets[1];
        assert_eq!(root.name, None);
        assert_eq!(power.name.as_deref(), Some("Power"));
        // Cross net: no wires anywhere, hierarchical stubs on both.
        assert!(root.layout.wires.is_empty());
        assert_eq!(power.layout.wires.len(), 1);
        assert_eq!(root.layout.hierarchical_labels.len(), 1);
        assert_eq!(root.layout.hierarchical_labels[0].label, "SIG");
        assert_eq!(power.layout.hierarchical_labels.len(), 1);
        assert_eq!(power.layout.hierarchical_labels[0].label, "SIG");
        // Intra-sheet local labels survive only where placed... none
        // were set, but the kept wire proves the filter.
        assert!(power.layout.wires.iter().any(|w| w.net == NetId(1)));
        // Page-local rebase: content starts at the margin.
        for sheet in &sheets {
            for placement in &sheet.layout.components {
                assert!(
                    placement.center_mm.0 >= PAGE_MARGIN - 1e-6,
                    "rebased placement off-page: {placement:?}"
                );
            }
        }
    }

    /// The rebase puts what a sheet's parts draw at the margin, not only
    /// their bodies, so no pin end or field starts off the page.
    #[test]
    fn a_split_sheet_starts_what_parts_draw_at_the_margin() {
        let two = || vec![pin("p1"), pin("p2")];
        let b = board(
            vec![
                component(0, "R1", None, two()),
                component(1, "R2", Some("Power"), two()),
            ],
            Vec::new(),
        );
        let global = layout(
            vec![placed(0, 30.0, 30.0), placed(1, 100.0, 30.0)],
            Vec::new(),
        );
        let sheets = split_layout(&b, &global, &plan_sheets(&b));
        assert_eq!(sheets.len(), 2);
        // The offset is rounded to the 1.27 mm connection grid, so content
        // may start up to half a step short of the margin.
        let slack = 0.635 + 1e-6;
        for sheet in &sheets {
            for (id, (x0, y0, ..)) in crate::drawn_beyond_bodies(&b, &sheet.layout) {
                assert!(
                    x0 >= PAGE_MARGIN - slack && y0 >= PAGE_MARGIN - slack,
                    "component {id:?} draws from ({x0:.2}, {y0:.2}), off the margin"
                );
            }
        }
    }

    /// A page grows its region boxes to hold its notes, so another page's
    /// note must not be laid out here: it would inflate the paper even though
    /// nothing on this sheet refers to it.
    #[test]
    fn a_split_sheet_carries_only_its_own_notes() {
        let two = || vec![pin("p1"), pin("p2")];
        let mut a = component(0, "R1", Some("A"), two());
        a.group = Some("Group A".to_string());
        let mut b = component(1, "R2", Some("B"), two());
        b.group = Some("Group B".to_string());
        let mut board = board(vec![a, b], Vec::new());
        board.notes = vec![
            Note {
                title: "NOTE_A".to_string(),
                lines: vec!["alpha".to_string()],
                group: Some("Group A".to_string()),
                sheet: None,
                source_span: Span::new(0, 0),
            },
            Note {
                title: "NOTE_B".to_string(),
                lines: (0..8).map(|i| format!("beta {i}")).collect(),
                group: Some("Group B".to_string()),
                sheet: None,
                source_span: Span::new(0, 0),
            },
        ];
        let global = layout(
            vec![placed(0, 30.0, 30.0), placed(1, 1200.0, 30.0)],
            Vec::new(),
        );
        let sheets = layout_sheets(&board, global, None);
        let sheet = sheets
            .iter()
            .find(|s| s.name.as_deref() == Some("A"))
            .expect("the A sheet");
        let texts: Vec<&str> = sheet
            .layout
            .annotations
            .iter()
            .map(|a| a.text.as_str())
            .collect();
        assert!(texts.contains(&"NOTE_A"));
        assert!(
            !texts.contains(&"NOTE_B"),
            "the A sheet carries B's note: {texts:?}"
        );
        let root = sheets
            .iter()
            .find(|s| s.name.is_none())
            .expect("the root sheet");
        assert!(
            root.layout
                .annotations
                .iter()
                .all(|a| !a.text.starts_with("NOTE_")),
            "a group note was copied onto the root: {:?}",
            root.layout.annotations
        );
    }

    /// A group's box is drawn round its parts with padding, so the box of a
    /// split sheet starts at the sheet border like a single sheet's regions,
    /// not at the wider page margin.
    #[test]
    fn a_split_sheet_starts_its_group_boxes_at_the_sheet_border() {
        let two = || vec![pin("p1"), pin("p2")];
        let b = board(
            vec![
                component(0, "R1", None, two()),
                grouped_component(1, "R2", "Filter", two()),
            ],
            Vec::new(),
        );
        let global = layout(
            vec![placed(0, 30.0, 30.0), placed(1, 100.0, 30.0)],
            Vec::new(),
        );
        let sheets = split_layout(&b, &global, &plan_sheets(&b));
        let slack = 0.635 + 1e-6;
        let mut boxes = 0;
        for sheet in &sheets {
            let (sheet_w, sheet_h) = sheet.layout.sheet_size.dims_mm();
            for group_box in &sheet.layout.group_boxes {
                boxes += 1;
                let (x, y) = group_box.min_mm;
                assert!(
                    (x - SHEET_BORDER_MM).abs() <= slack && (y - SHEET_BORDER_MM).abs() <= slack,
                    "box {} starts at ({x:.2}, {y:.2}), not on the sheet border",
                    group_box.group
                );
                let (x1, y1) = group_box.max_mm;
                assert!(
                    x1 <= sheet_w - SHEET_BORDER_MM + slack
                        && y1 <= sheet_h - crate::FRAME_INSET + slack,
                    "box {} ends at ({x1:.2}, {y1:.2}), off the {sheet_w} × {sheet_h} page",
                    group_box.group
                );
            }
        }
        assert!(boxes > 0, "no sheet has a group box");
    }

    /// When the leftmost thing a group holds is a label of a net that crosses
    /// to another sheet, the box round it starts at the sheet border too.
    #[test]
    fn a_split_sheet_starts_a_group_box_round_its_stub_label_at_the_sheet_border() {
        let two = || vec![pin("p1"), pin("p2")];
        let b = board(
            vec![
                component(0, "R1", None, two()),
                grouped_component(1, "R2", "Filter", two()),
            ],
            vec![net(
                0,
                "A_LONG_CROSS_SHEET_SIGNAL",
                &[(0, 0), (1, 0), (1, 1)],
            )],
        );
        let global = layout(
            vec![placed(0, 30.0, 30.0), placed(1, 100.0, 30.0)],
            Vec::new(),
        );
        let sheets = split_layout(&b, &global, &plan_sheets(&b));
        let slack = 0.635 + 1e-6;
        let mut boxes = 0;
        for sheet in &sheets {
            let (sheet_w, sheet_h) = sheet.layout.sheet_size.dims_mm();
            for group_box in &sheet.layout.group_boxes {
                boxes += 1;
                let (x, y) = group_box.min_mm;
                assert!(
                    (x - SHEET_BORDER_MM).abs() <= slack && (y - SHEET_BORDER_MM).abs() <= slack,
                    "box {} starts at ({x:.2}, {y:.2}), not on the sheet border",
                    group_box.group
                );
                let (x1, y1) = group_box.max_mm;
                assert!(
                    x1 <= sheet_w - SHEET_BORDER_MM + slack
                        && y1 <= sheet_h - crate::FRAME_INSET + slack,
                    "box {} ends at ({x1:.2}, {y1:.2}), off the {sheet_w} × {sheet_h} page",
                    group_box.group
                );
            }
        }
        assert!(boxes > 0, "no sheet has a group box");
    }

    /// The labels a sheet gets for the nets that cross to another sheet hang
    /// off its pins like any other label, so the rebase counts them too.
    #[test]
    fn a_split_sheet_starts_its_hierarchical_labels_at_the_margin() {
        let two = || vec![pin("p1"), pin("p2")];
        let b = board(
            vec![
                component(0, "R1", None, two()),
                component(1, "R2", Some("Power"), two()),
            ],
            vec![net(
                0,
                "A_LONG_CROSS_SHEET_SIGNAL",
                &[(0, 0), (1, 0), (1, 1)],
            )],
        );
        let global = layout(
            vec![placed(0, 30.0, 30.0), placed(1, 100.0, 30.0)],
            Vec::new(),
        );
        let sheets = split_layout(&b, &global, &plan_sheets(&b));
        let slack = 0.635 + 1e-6;
        let mut labels = 0;
        for sheet in &sheets {
            let placements: HashMap<ComponentId, &ComponentPlacement> =
                sheet.layout.components.iter().map(|p| (p.id, p)).collect();
            for label in &sheet.layout.hierarchical_labels {
                labels += 1;
                let (x0, y0, x1, y1) = crate::route::net_label_rect(
                    &b,
                    &label.label,
                    label.component,
                    label.pin,
                    &placements,
                    crate::LabelSpot::default(),
                )
                .expect("a label has a rectangle");
                assert!(
                    x0 >= PAGE_MARGIN - slack && y0 >= PAGE_MARGIN - slack,
                    "label {} starts at ({x0:.2}, {y0:.2}), off the margin",
                    label.label
                );
                let (sheet_w, sheet_h) = sheet.layout.sheet_size.dims_mm();
                assert!(
                    x1 <= sheet_w - SHEET_BORDER_MM + slack
                        && y1 <= sheet_h - crate::FRAME_INSET + slack,
                    "label {} ends at ({x1:.2}, {y1:.2}), off the {sheet_w} × {sheet_h} page",
                    label.label
                );
            }
        }
        assert!(labels > 0, "the net crosses sheets, so it has labels");
    }

    /// A split sheet is laid out for its own page, not left as the strip the
    /// global layout gave it. Two parts a metre apart on the same sheet come
    /// back packed together on A4.
    #[test]
    fn a_split_sheet_is_relaid_out_to_fit_its_own_page() {
        let two = || vec![pin("p1"), pin("p2")];
        let b = board(
            vec![
                component(0, "R1", Some("Power"), two()),
                component(1, "R2", Some("Power"), two()),
                component(2, "R3", Some("Other"), two()),
            ],
            Vec::new(),
        );
        // The global layout is the strip the bug produced: the same sheet's
        // parts sit a metre apart, which no page below A0 is wide enough for.
        let global = layout(
            vec![
                placed(0, 30.0, 30.0),
                placed(1, 1200.0, 30.0),
                placed(2, 30.0, 60.0),
            ],
            Vec::new(),
        );
        assert!(
            sheet_overflow(&b, &global),
            "the fixture must force a split"
        );

        let sheets = layout_sheets(&b, global, None);
        let power = sheets
            .iter()
            .find(|s| s.name.as_deref() == Some("Power"))
            .expect("the Power sheet");
        assert!(
            power.layout.sheet_size.dims_mm().0 <= SheetSize::A4.dims_mm().0,
            "Power kept the global strip: {:?}",
            power.layout.sheet_size
        );
        let xs: Vec<f64> = power
            .layout
            .components
            .iter()
            .map(|p| p.center_mm.0)
            .collect();
        let spread = xs.iter().copied().fold(f64::MIN, f64::max)
            - xs.iter().copied().fold(f64::MAX, f64::min);
        assert!(spread < 100.0, "the parts are still {spread:.0} mm apart");
    }

    /// A split sheet keeps the paper the design asked for, even though the
    /// page is sized independently.
    #[test]
    fn a_split_sheet_honours_the_requested_paper() {
        let two = || vec![pin("p1"), pin("p2")];
        let mut b = board(
            vec![
                component(0, "R1", Some("A"), two()),
                component(1, "R2", Some("B"), two()),
            ],
            Vec::new(),
        );
        b.schematic_paper = Some(synth_ir::SchematicPaper::A3);
        let global = layout(
            vec![placed(0, 30.0, 30.0), placed(1, 1200.0, 30.0)],
            Vec::new(),
        );
        let sheets = layout_sheets(&b, global, None);
        for sheet in &sheets {
            assert_eq!(
                sheet.layout.sheet_size,
                SheetSize::A3,
                "sheet {:?} ignored the requested paper",
                sheet.name
            );
        }
    }

    /// A sidecar override is a position the author chose, so a pinned design
    /// keeps the rigid slice instead of re-packing the page.
    #[test]
    fn a_pinned_design_keeps_the_rigid_split() {
        let two = || vec![pin("p1"), pin("p2")];
        let b = board(
            vec![
                component(0, "R1", Some("Power"), two()),
                component(1, "R2", Some("Power"), two()),
                component(2, "R3", Some("Other"), two()),
            ],
            Vec::new(),
        );
        let global = layout(
            vec![
                placed(0, 30.0, 30.0),
                placed(1, 1200.0, 30.0),
                placed(2, 30.0, 60.0),
            ],
            Vec::new(),
        );
        let sheets = split_layout_with_pinned(&b, &global, &plan_sheets(&b), true);
        let power = sheets
            .iter()
            .find(|s| s.name.as_deref() == Some("Power"))
            .expect("the Power sheet");
        assert_eq!(power.layout.sheet_size, SheetSize::A0);
    }

    /// The public entry decides the pinned path from the sidecar itself, so a
    /// caller cannot forget to pass the flag.
    #[test]
    fn a_schematic_sidecar_with_a_placement_pins_the_split() {
        use crate::sidecar::{
            OverridePriority, OverrideSource, SIDECAR_SCHEMA_VERSION, SidecarLayout,
            SidecarPlacement,
        };
        let two = || vec![pin("p1"), pin("p2")];
        let b = board(
            vec![
                component(0, "R1", Some("Power"), two()),
                component(1, "R2", Some("Power"), two()),
                component(2, "R3", Some("Other"), two()),
            ],
            Vec::new(),
        );
        let global = layout(
            vec![
                placed(0, 30.0, 30.0),
                placed(1, 1200.0, 30.0),
                placed(2, 30.0, 60.0),
            ],
            Vec::new(),
        );
        let free = layout_sheets(&b, global.clone(), None);
        let power = free
            .iter()
            .find(|s| s.name.as_deref() == Some("Power"))
            .expect("the Power sheet");
        assert_ne!(power.layout.sheet_size, SheetSize::A0);

        let mut sidecar = SidecarLayout {
            schema_version: SIDECAR_SCHEMA_VERSION,
            ..Default::default()
        };
        sidecar.merge_override(
            "R1".to_string(),
            SidecarPlacement {
                layer: None,
                x: 30.0,
                y: 30.0,
                rotation: Rotation::Zero,
                sheet: None,
                source: OverrideSource::Agent,
                priority: OverridePriority::Hard,
                timestamp: None,
                relative_to: None,
                dx: 0.0,
                dy: 0.0,
            },
        );
        let path = std::env::temp_dir().join(format!("synth-sidecar-{}.toml", std::process::id()));
        sidecar.save_to_file(&path).expect("write the sidecar");
        let pinned = layout_sheets(&b, global, Some(&path));
        let _ = std::fs::remove_file(&path);
        let power = pinned
            .iter()
            .find(|s| s.name.as_deref() == Some("Power"))
            .expect("the Power sheet");
        assert_eq!(power.layout.sheet_size, SheetSize::A0);
    }

    /// The regions of a re-laid-out sheet tile the page the sheet chose, so
    /// the page is not just smaller but actually used.
    #[test]
    fn a_relaid_out_sheet_fills_its_page() {
        let two = || vec![pin("p1"), pin("p2")];
        let mut input = component(0, "R1", Some("S"), two());
        input.group = Some("Input".to_string());
        let mut input2 = component(1, "R2", Some("S"), two());
        input2.group = Some("Input".to_string());
        let mut output = component(2, "R3", Some("S"), two());
        output.group = Some("Output".to_string());
        let mut output2 = component(3, "R4", Some("S"), two());
        output2.group = Some("Output".to_string());
        let b = board(
            vec![
                input,
                input2,
                output,
                output2,
                component(4, "R5", Some("T"), two()),
            ],
            Vec::new(),
        );
        let global = layout(
            vec![
                placed(0, 30.0, 30.0),
                placed(1, 1200.0, 30.0),
                placed(2, 30.0, 300.0),
                placed(3, 1200.0, 300.0),
                placed(4, 30.0, 60.0),
            ],
            Vec::new(),
        );
        let sheets = layout_sheets(&b, global, None);
        let sheet = sheets
            .iter()
            .find(|s| s.name.as_deref() == Some("S"))
            .expect("the S sheet");
        // The smallest standard sheet that holds the content; A5 is not on
        // the ladder.
        assert_eq!(sheet.layout.sheet_size, SheetSize::A4);
        let (min_x, max_x, min_y, max_y) =
            crate::drawing_bounds(&b, &sheet.layout).expect("the sheet draws something");
        let (sheet_w, sheet_h) = sheet.layout.sheet_size.dims_mm();
        let fill = (max_x - min_x) * (max_y - min_y) / (sheet_w * sheet_h);
        assert!(
            fill >= 0.45,
            "the page is only {:.0}% filled: {:.0} × {:.0} mm on {sheet_w} × {sheet_h}",
            fill * 100.0,
            max_x - min_x,
            max_y - min_y
        );
    }

    /// Four declared sheets, one of them a strip in the global layout: every
    /// page is laid out from its own content, not left as a slice of the
    /// global one.
    #[test]
    fn a_four_sheet_board_reuses_each_pages_space() {
        let two = || vec![pin("p1"), pin("p2")];
        let mut input = component(0, "R1", Some("S"), two());
        input.group = Some("Input".to_string());
        let mut input2 = component(1, "R2", Some("S"), two());
        input2.group = Some("Input".to_string());
        let mut output = component(2, "R3", Some("S"), two());
        output.group = Some("Output".to_string());
        let mut output2 = component(3, "R4", Some("S"), two());
        output2.group = Some("Output".to_string());
        let b = board(
            vec![
                input,
                input2,
                output,
                output2,
                component(4, "R5", Some("T"), two()),
                component(5, "R6", Some("U"), two()),
                component(6, "R7", Some("V"), two()),
            ],
            Vec::new(),
        );
        let global = layout(
            vec![
                placed(0, 30.0, 30.0),
                placed(1, 1200.0, 30.0),
                placed(2, 30.0, 300.0),
                placed(3, 1200.0, 300.0),
                placed(4, 30.0, 60.0),
                placed(5, 60.0, 60.0),
                placed(6, 90.0, 60.0),
            ],
            Vec::new(),
        );
        let sheets = layout_sheets(&b, global, None);
        assert_eq!(sheets.len(), 5, "root + four declared sheets");
        let sheet = sheets
            .iter()
            .find(|s| s.name.as_deref() == Some("S"))
            .expect("the S sheet");
        assert_eq!(
            sheet.layout.sheet_size,
            SheetSize::A4,
            "the S page is the smallest ladder page, not the global strip"
        );
        let (min_x, max_x, min_y, max_y) =
            crate::drawing_bounds(&b, &sheet.layout).expect("the sheet draws something");
        let (sheet_w, sheet_h) = sheet.layout.sheet_size.dims_mm();
        let fill = (max_x - min_x) * (max_y - min_y) / (sheet_w * sheet_h);
        assert!(
            fill >= 0.45,
            "the S page is only {:.0}% filled: {:.0} × {:.0} mm on {sheet_w} × {sheet_h}",
            fill * 100.0,
            max_x - min_x,
            max_y - min_y
        );
    }

    /// A region box may reach close to the sheet border, so a layout whose box
    /// ends inside the border must fit the largest single page rather than be
    /// reported as overflow.
    #[test]
    fn region_boxes_out_to_the_sheet_border_do_not_overflow() {
        let two = || vec![pin("p1"), pin("p2")];
        let mut b = board(
            vec![grouped_component(0, "R1", "Filter", two())],
            Vec::new(),
        );
        b.schematic_overflow = Some(synth_ir::SchematicOverflow::Hierarchy);
        let (ceiling_w, _) = crate::max_single_sheet(&b).dims_mm();
        let mut layout = layout(vec![placed(0, 40.0, 40.0)], Vec::new());
        layout.group_boxes.push(crate::GroupBox {
            group: "Filter".to_string(),
            min_mm: (SHEET_BORDER_MM, SHEET_BORDER_MM),
            max_mm: (ceiling_w - SHEET_BORDER_MM - 0.5, 80.0),
            color: [0, 0, 0],
            caption_inside: true,
        });
        assert!(
            !sheet_overflow(&b, &layout),
            "a box 0.5 mm inside the border fits the page"
        );
    }

    /// The bottom row runs on beside the title block, so a box whose right
    /// edge clears the block may reach the sheet border; that is not overflow.
    #[test]
    fn a_box_beside_the_title_block_reaches_the_sheet_border() {
        let two = || vec![pin("p1"), pin("p2")];
        let mut b = board(
            vec![grouped_component(0, "R1", "Filter", two())],
            Vec::new(),
        );
        b.schematic_overflow = Some(synth_ir::SchematicOverflow::Hierarchy);
        let (ceiling_w, ceiling_h) = crate::max_single_sheet(&b).dims_mm();
        let (block_x, _) = crate::title_block_origin((ceiling_w, ceiling_h));
        // The part sits in the bottom-left corner of the frame, like a tiled
        // region that runs on beside the title block.
        let mut layout = layout(vec![placed(0, 40.0, ceiling_h - 30.0)], Vec::new());
        layout.group_boxes.push(crate::GroupBox {
            group: "Filter".to_string(),
            min_mm: (SHEET_BORDER_MM, 60.0),
            max_mm: (block_x - 10.0, ceiling_h - SHEET_BORDER_MM),
            color: [0, 0, 0],
            caption_inside: true,
        });
        assert!(
            !sheet_overflow(&b, &layout),
            "a box beside the title block may reach the sheet border"
        );
    }

    /// A design whose bodies fit the largest single page, but whose pin ends
    /// and fields hang past it, still has to split into sheets.
    #[test]
    fn what_parts_draw_past_their_bodies_counts_toward_overflow() {
        let two = || vec![pin("p1"), pin("p2")];
        let mut b = board(vec![component(0, "R1", None, two())], Vec::new());
        b.schematic_overflow = Some(synth_ir::SchematicOverflow::Hierarchy);
        let (ceiling_w, _) = crate::max_single_sheet(&b).dims_mm();
        let (body_w, body_h) = body_size_for_part(b.components[0].part.as_ref().unwrap());
        // The body's right edge sits half a millimetre inside the limit.
        let (x, y) = (ceiling_w - PAGE_MARGIN - 0.5 - body_w / 2.0, 60.0);
        let layout = layout(vec![placed(0, x, y)], Vec::new());
        let (need_w, _) = crate::sheet_needs(
            x - body_w / 2.0,
            x + body_w / 2.0,
            y - body_h / 2.0,
            y + body_h / 2.0,
        );
        assert!(need_w <= ceiling_w, "the body alone must fit: {need_w}");
        assert!(
            sheet_overflow(&b, &layout),
            "the pin ends hang past the page"
        );
    }

    /// A split made only because the page is too small must not leave the
    /// root holding nothing but sheet symbols: groups are drawing regions,
    /// so the first one's parts take the root page.
    #[test]
    fn a_split_grouped_design_puts_its_first_group_on_the_root() {
        let two = || vec![pin("p1"), pin("p2")];
        let b = board(
            vec![
                grouped_component(0, "R1", "Input", two()),
                grouped_component(1, "R2", "Input", two()),
                grouped_component(2, "R3", "Power", two()),
                grouped_component(3, "R4", "Power", two()),
            ],
            Vec::new(),
        );
        let (ceiling_w, _) = crate::max_single_sheet(&b).dims_mm();
        let global = layout(
            vec![
                placed(0, 30.0, 30.0),
                placed(1, 60.0, 30.0),
                placed(2, ceiling_w * 2.0, 30.0),
                placed(3, ceiling_w * 2.0 + 30.0, 30.0),
            ],
            Vec::new(),
        );
        assert!(sheet_overflow(&b, &global));
        let sheets = layout_sheets(&b, global, None);
        assert_eq!(sheets.len(), 2, "root + one sub-sheet");
        assert_eq!(sheets[0].name, None);
        assert_eq!(sheets[0].layout.components.len(), 2, "Input on the root");
        assert_eq!(sheets[1].name.as_deref(), Some("Power"));
        for sheet in &sheets {
            assert!(
                !sheet.layout.components.is_empty(),
                "a sheet symbol with no content behind it"
            );
        }
    }

    /// A design whose content ends exactly on the page limit is not over
    /// it: `sheet_overflow` is a strict `>`.
    #[test]
    fn a_design_exactly_at_the_sheet_limit_stays_single_sheet() {
        let two = || vec![pin("p1"), pin("p2")];
        let b = board(
            vec![grouped_component(0, "R1", "Filter", two())],
            Vec::new(),
        );
        let (ceiling_w, ceiling_h) = crate::max_single_sheet(&b).dims_mm();
        let mut l = layout(vec![placed(0, 40.0, 40.0)], Vec::new());
        l.group_boxes.push(crate::GroupBox {
            group: "Filter".to_string(),
            min_mm: (SHEET_BORDER_MM, SHEET_BORDER_MM),
            // Both edges land exactly on the limit page_needs folds in.
            max_mm: (
                ceiling_w - SHEET_BORDER_MM,
                ceiling_h - crate::FRAME_INSET - crate::TITLE_BLOCK_H,
            ),
            color: [0, 0, 0],
            caption_inside: true,
        });
        assert!(
            !sheet_overflow(&b, &l),
            "content exactly at the limit is not over it"
        );
        assert_eq!(layout_sheets(&b, l, None).len(), 1);
    }

    /// A part with both a `sheet` and a `group` is partitioned by the
    /// sheet: an explicit block outranks the drawing region.
    #[test]
    fn a_sheet_block_outranks_the_group_on_the_same_part() {
        let two = || vec![pin("p1"), pin("p2")];
        let mut c = component(0, "R1", Some("Power"), two());
        c.group = Some("Filter".to_string());
        let b = board(vec![c], Vec::new());
        let plan = plan_sheets(&b);
        assert_eq!(plan.len(), 2, "root + Power, no Filter partition");
        assert!(plan[0].components.is_empty());
        assert_eq!(plan[1].name.as_deref(), Some("Power"));
    }

    /// A mix of explicit `sheet` parts and grouped parts keeps an empty
    /// root: the sheets are the author's hierarchy, and the root is its
    /// table of contents.
    #[test]
    fn a_mixed_sheet_and_group_split_keeps_its_empty_root() {
        let two = || vec![pin("p1"), pin("p2")];
        let b = board(
            vec![
                component(0, "R1", Some("A"), two()),
                grouped_component(1, "R2", "Filter", two()),
            ],
            Vec::new(),
        );
        let (ceiling_w, _) = crate::max_single_sheet(&b).dims_mm();
        let global = layout(
            vec![placed(0, 30.0, 30.0), placed(1, ceiling_w * 2.0, 30.0)],
            Vec::new(),
        );
        let sheets = layout_sheets(&b, global, None);
        assert_eq!(sheets.len(), 3, "root + A + Filter");
        assert!(
            sheets[0].layout.components.is_empty(),
            "an explicit sheet keeps the root as its table of contents"
        );
    }

    /// A note whose group has no components lands on the root and does not
    /// panic.
    #[test]
    fn a_note_for_a_group_with_no_parts_lands_on_the_root() {
        let two = || vec![pin("p1"), pin("p2")];
        let mut b = board(
            vec![
                grouped_component(0, "R1", "Filter", two()),
                component(1, "R2", Some("A"), two()),
            ],
            Vec::new(),
        );
        b.notes = vec![synth_ir::Note {
            title: "Ghost".to_string(),
            lines: vec!["nothing is here".to_string()],
            group: Some("Ghost".to_string()),
            sheet: None,
            source_span: Span::new(0, 0),
        }];
        let (ceiling_w, _) = crate::max_single_sheet(&b).dims_mm();
        let global = layout(
            vec![placed(0, 30.0, 30.0), placed(1, ceiling_w * 2.0, 30.0)],
            Vec::new(),
        );
        let sheets = layout_sheets(&b, global, None);
        assert_eq!(sheets.len(), 3);
        assert!(
            sheets[0]
                .layout
                .annotations
                .iter()
                .any(|a| a.text == "nothing is here"),
            "an orphan note stays on the root"
        );
        for sheet in &sheets[1..] {
            assert!(
                !sheet
                    .layout
                    .annotations
                    .iter()
                    .any(|a| a.text == "nothing is here"),
                "no other sheet draws it"
            );
        }
    }

    /// A group merged onto the root keeps its note. The note follows the
    /// partition that holds the group, and that partition is now the root.
    #[test]
    fn a_group_note_survives_being_merged_onto_the_root() {
        let two = || vec![pin("p1"), pin("p2")];
        let mut b = board(
            vec![
                grouped_component(0, "R1", "Input", two()),
                grouped_component(1, "R2", "Input", two()),
                grouped_component(2, "R3", "Power", two()),
                grouped_component(3, "R4", "Power", two()),
            ],
            Vec::new(),
        );
        b.notes = vec![synth_ir::Note {
            title: "Input".to_string(),
            lines: vec!["fused 5 V input".to_string()],
            group: Some("Input".to_string()),
            sheet: None,
            source_span: Span::new(0, 0),
        }];
        let (ceiling_w, _) = crate::max_single_sheet(&b).dims_mm();
        let global = layout(
            vec![
                placed(0, 30.0, 30.0),
                placed(1, 60.0, 30.0),
                placed(2, ceiling_w * 2.0, 30.0),
                placed(3, ceiling_w * 2.0 + 30.0, 30.0),
            ],
            Vec::new(),
        );
        let sheets = layout_sheets(&b, global, None);
        assert_eq!(sheets.len(), 2);
        assert!(
            sheets[0]
                .layout
                .annotations
                .iter()
                .any(|a| a.text == "fused 5 V input"),
            "the merged group's note is drawn on the root that holds it"
        );
    }

    /// A group with one part still draws a box round everything that part
    /// draws, not just round its body.
    #[test]
    fn a_one_part_group_box_holds_that_part() {
        let two = || vec![pin("p1"), pin("p2")];
        let b = board(
            vec![grouped_component(0, "C1", "Filter", two())],
            Vec::new(),
        );
        let l = crate::layout(&b);
        let bx = l
            .group_boxes
            .iter()
            .find(|b| b.group == "Filter")
            .expect("the group has a box");
        let mut checked = 0;
        for (id, (x0, y0, x1, y1)) in crate::drawn_beyond_bodies(&b, &l) {
            if id != ComponentId(0) {
                continue;
            }
            checked += 1;
            assert!(
                x0 >= bx.min_mm.0 - 1e-6
                    && x1 <= bx.max_mm.0 + 1e-6
                    && y0 >= bx.min_mm.1 - 1e-6
                    && y1 <= bx.max_mm.1 + 1e-6,
                "drawn at ({x0:.1}, {y0:.1})..({x1:.1}, {y1:.1}) is outside \
                 ({:.1}, {:.1})..({:.1}, {:.1})",
                bx.min_mm.0,
                bx.min_mm.1,
                bx.max_mm.0,
                bx.max_mm.1
            );
        }
        assert!(checked > 0, "the part draws past its body");
    }

    /// A long group note is measured into the box it is drawn in, so the
    /// text never hangs out of its region.
    #[test]
    fn a_group_note_stays_inside_its_box() {
        let two = || vec![pin("p1"), pin("p2")];
        let mut b = board(
            vec![grouped_component(0, "R1", "Filter", two())],
            Vec::new(),
        );
        b.notes = vec![synth_ir::Note {
            title: "Filter".to_string(),
            lines: vec!["series termination on every line of the bus ".repeat(4)],
            group: Some("Filter".to_string()),
            sheet: None,
            source_span: Span::new(0, 0),
        }];
        let l = crate::layout(&b);
        let bx = l
            .group_boxes
            .iter()
            .find(|b| b.group == "Filter")
            .expect("the group has a box");
        let mut notes = 0;
        for annotation in &l.annotations {
            if !matches!(annotation.kind, crate::TextKind::NoteLine) {
                continue;
            }
            notes += 1;
            let (x0, y0, x1, y1) = crate::text_run_rect(annotation);
            assert!(
                x0 >= bx.min_mm.0 && x1 <= bx.max_mm.0 && y0 >= bx.min_mm.1 && y1 <= bx.max_mm.1,
                "note text at ({x0:.1}, {y0:.1})..({x1:.1}, {y1:.1}) is outside the box"
            );
        }
        assert_eq!(notes, 1);
    }

    /// Explicit `sheet` blocks are the author's own hierarchy, so they keep
    /// a root that may be empty: it is the table of contents they asked for.
    #[test]
    fn an_explicit_sheet_split_keeps_an_empty_root() {
        let two = || vec![pin("p1"), pin("p2")];
        let b = board(
            vec![
                component(0, "R1", Some("Power"), two()),
                component(1, "R2", Some("Power"), two()),
                component(2, "R3", Some("Signal"), two()),
                component(3, "R4", Some("Signal"), two()),
            ],
            Vec::new(),
        );
        let (ceiling_w, _) = crate::max_single_sheet(&b).dims_mm();
        let global = layout(
            vec![
                placed(0, 30.0, 30.0),
                placed(1, 60.0, 30.0),
                placed(2, ceiling_w * 2.0, 30.0),
                placed(3, ceiling_w * 2.0 + 30.0, 30.0),
            ],
            Vec::new(),
        );
        assert!(sheet_overflow(&b, &global));
        let sheets = layout_sheets(&b, global, None);
        assert_eq!(sheets.len(), 3);
        assert!(sheets[0].layout.components.is_empty());
        assert_eq!(sheets[1].name.as_deref(), Some("Power"));
    }

    /// A group's note belongs on the sheet that group was given, not on the
    /// root: the note homes counted only the components' explicit `sheet`,
    /// and a grouped part has none, so every group note landed on the root
    /// page while its own sheet drew the box without the note.
    #[test]
    fn a_group_note_lands_on_the_groups_sheet() {
        let two = || vec![pin("p1"), pin("p2")];
        let mut b = board(
            vec![
                grouped_component(0, "R1", "Filter", two()),
                grouped_component(1, "R2", "Filter", two()),
                component(2, "R3", Some("Power"), two()),
                component(3, "R4", Some("Power"), two()),
            ],
            Vec::new(),
        );
        b.notes = vec![synth_ir::Note {
            title: "Filter".to_string(),
            lines: vec!["330 ohm series resistor".to_string()],
            group: Some("Filter".to_string()),
            sheet: None,
            source_span: Span::new(0, 0),
        }];
        let (ceiling_w, _) = crate::max_single_sheet(&b).dims_mm();
        let global = layout(
            vec![
                placed(0, 30.0, 30.0),
                placed(1, 60.0, 30.0),
                placed(2, ceiling_w * 2.0, 30.0),
                placed(3, ceiling_w * 2.0 + 30.0, 30.0),
            ],
            Vec::new(),
        );
        let sheets = layout_sheets(&b, global, None);
        assert_eq!(sheets.len(), 3);
        let note = "330 ohm series resistor";
        let has_note = |s: &SheetLayout| {
            s.layout
                .annotations
                .iter()
                .any(|annotation| annotation.text == note)
        };
        assert!(has_note(&sheets[1]), "the Filter sheet carries its note");
        assert!(
            !has_note(&sheets[0]),
            "the root must not carry a group note"
        );
    }

    #[test]
    fn power_nets_get_no_hierarchical_labels() {
        use synth_registry::ElectricalType as Et;
        let power_pin = |name: &str| RegPin {
            name: name.to_string(),
            number: PinNumber(name.to_string()),
            electrical_type: Et::PowerInput,
            capabilities: Vec::new(),
            required: false,
            footprint_only: false,
            internal_pull: None,
            joins: None,
            unit: None,
            voltage_max_v: None,
            voltage_min_v: None,
            voltage_nominal_v: None,
            drive: None,
            gate: None,
            pwm: None,
        };
        let b = board(
            vec![
                component(0, "U1", None, vec![power_pin("vcc"), pin("gnd")]),
                component(1, "U2", Some("Power"), vec![power_pin("vcc"), pin("gnd")]),
            ],
            vec![net(0, "VCC", &[(0, 0), (1, 0)])],
        );
        // Global flags as the pipeline would classify them.
        let mut global = layout(vec![placed(0, 30.0, 30.0), placed(1, 100.0, 30.0)], vec![]);
        global.power_flags = crate::classify_power_flags(&b);
        assert_eq!(global.power_flags.len(), 2);
        let partitions = plan_sheets(&b);
        let sheets = split_layout(&b, &global, &partitions);
        for sheet in &sheets {
            assert!(
                sheet.layout.hierarchical_labels.is_empty(),
                "power rails join globally, no stubs"
            );
            assert_eq!(sheet.layout.power_flags.len(), 1);
        }
    }

    #[test]
    fn a_passive_only_sheet_keeps_the_global_power_symbol() {
        use synth_registry::ElectricalType as Et;
        let out = RegPin {
            name: "vout".to_string(),
            number: PinNumber("1".to_string()),
            electrical_type: Et::PowerOutput,
            capabilities: Vec::new(),
            required: false,
            footprint_only: false,
            internal_pull: None,
            joins: None,
            unit: None,
            voltage_max_v: None,
            voltage_min_v: None,
            voltage_nominal_v: None,
            drive: None,
            gate: None,
            pwm: None,
        };
        let b = board(
            vec![
                component(0, "U1", Some("Driver"), vec![out]),
                component(1, "C1", Some("Load"), vec![pin("p1")]),
            ],
            vec![net(0, "VCC", &[(0, 0), (1, 0)])],
        );
        let mut global = layout(vec![placed(0, 30.0, 30.0), placed(1, 1200.0, 30.0)], vec![]);
        global.power_flags = crate::classify_power_flags(&b);
        assert_eq!(global.power_flags.len(), 2);
        let sheets = split_layout(&b, &global, &plan_sheets(&b));
        let load = sheets
            .iter()
            .find(|s| s.name.as_deref() == Some("Load"))
            .expect("the Load sheet");
        assert_eq!(
            load.layout
                .power_flags
                .iter()
                .filter(|f| f.net == NetId(0) && f.component == ComponentId(1))
                .count(),
            1,
            "the passive-only Load sheet lost the VCC symbol: {:?}",
            load.layout.power_flags
        );
        // The pinned path copies the global flags instead of re-laying out;
        // it must keep the same local symbol.
        let pinned = split_layout_with_pinned(&b, &global, &plan_sheets(&b), true);
        let load = pinned
            .iter()
            .find(|s| s.name.as_deref() == Some("Load"))
            .expect("the pinned Load sheet");
        assert_eq!(
            load.layout
                .power_flags
                .iter()
                .filter(|f| f.net == NetId(0) && f.component == ComponentId(1))
                .count(),
            1,
            "the pinned Load sheet lost the VCC symbol: {:?}",
            load.layout.power_flags
        );
        // Even a global layout that flags only the driver must not leave the
        // passive-only page without a symbol.
        let mut partial = layout(vec![placed(0, 30.0, 30.0), placed(1, 1200.0, 30.0)], vec![]);
        partial.power_flags = vec![crate::PowerFlag {
            net: NetId(0),
            component: ComponentId(0),
            pin: PinId(0),
            kind: crate::PowerFlagKind::Vcc,
            label: "VCC".to_string(),
        }];
        let sheets = split_layout(&b, &partial, &plan_sheets(&b));
        let load = sheets
            .iter()
            .find(|s| s.name.as_deref() == Some("Load"))
            .expect("the partial-flag Load sheet");
        assert_eq!(
            load.layout
                .power_flags
                .iter()
                .filter(|f| f.net == NetId(0) && f.component == ComponentId(1))
                .count(),
            1,
            "a partial global flag set left the Load sheet isolated: {:?}",
            load.layout.power_flags
        );
    }

    #[test]
    fn a_narrow_page_that_only_grows_its_height_still_fits() {
        let b = board(
            vec![component(0, "R1", None, vec![pin("p1"), pin("p2")])],
            vec![],
        );
        let mut page = layout(vec![placed(0, 75.0, 275.0)], vec![]);
        page.group_boxes.push(crate::GroupBox {
            group: "G".to_string(),
            min_mm: (0.0, 0.0),
            max_mm: (150.0, 550.0),
            color: [0, 0, 0],
            caption_inside: true,
        });
        page.sheet_size = SheetSize::A1;

        fit_one_group_sheet(&b, &mut page);

        assert_ne!(
            page.sheet_size,
            SheetSize::A1,
            "a 150 x 550 mm page on A1 was left blank; the fit refused because the measured height rounded 1 mm over A1"
        );
        let (width, height) = page.sheet_size.dims_mm();
        assert!(
            width < 841.0 && height <= 600.0,
            "the fitted page is {width} x {height}, not the measured narrow page"
        );
    }
}
