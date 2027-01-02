// SPDX-License-Identifier: Apache-2.0

// Placement geometry is millimetres in `f64`, exactly as in
// `crate::schematic`; the usize/u32 → f64 casts are bounded by pin
// counts and sheet counts, and the integer→float conversions are
// intentional at the layout boundary.
#![allow(clippy::cast_precision_loss)]

//! Hierarchical multi-sheet export (§P26).
//!
//! Reached only for *large splittable* boards: the single-sheet
//! content overflows A2 and the components span at least two sheet
//! boundaries. Everything else takes the historic single-file path
//! byte for byte.
//!
//! Each sub-sheet becomes its own `.kicad_sch` file; the root file
//! keeps the unassigned components plus one `(sheet …)` instance per
//! sub-sheet. Cross-sheet *signal* nets join through hierarchical
//! labels (one per in-sheet endpoint), matching `(pin …)`s on the
//! parent instance, and same-named global labels on the root (one per
//! sheet pin, plus one per root endpoint of the same net). Cross-sheet
//! *power* nets need no labels at all — power symbols already connect
//! globally by value. One `power:PWR_FLAG` drives each undriven rail
//! project-wide (on its anchor's sheet), exactly like the
//! single-sheet path.
//!
//! All uuids derive from sheet + net names, so re-export is
//! byte-identical. Every emitted file is validated by loading it in
//! `kicad-cli sch erc` (see the `multisheet_kicad_loads` test).

use std::collections::{HashMap, HashSet};
use std::path::Path;

use synth_diagnostics::Diagnostic;
use synth_ir::{Board, ComponentId};
use synth_layout::SheetSize;
use synth_layout::route::snap_grid_127;
use synth_layout::sheets::SheetLayout;
use uuid::Uuid;

use crate::export::{ExportError, write_file};
use crate::schematic::{
    PlacedSheetInstance, PowerRefAllocator, RootFurniture, RootWire, SheetRender,
    build_sheet_schematic,
};
use crate::uuid_v5::derive_entity_uuid;

/// Left margin for the sheet-instance rows; gap between rows and
/// columns; instance height; minimum instance width.
const INSTANCE_MARGIN: f64 = 20.0;
const INSTANCE_GAP: f64 = 25.0;
const INSTANCE_H: f64 = 60.0;
const INSTANCE_MIN_W: f64 = 80.0;
/// Pin spacing granularity along the box bottom edge, and channel
/// pitch for root inter-pin wires.
const PIN_PITCH: f64 = 12.0;
/// Stub length from a sheet pin down to its global label (4 grid
/// units, so the label anchor stays on the connection grid).
const PIN_STUB: f64 = 5.08;

/// A sub-sheet ready to write: its file name, uuid, and member set.
#[derive(Debug)]
pub struct SheetFile {
    pub name: String,
    pub uuid: Uuid,
    pub file: String,
    pub members: HashSet<ComponentId>,
}

/// File name for a sub-sheet: `<stem>_<sanitized sheet>.kicad_sch`.
pub fn sheet_filename(stem: &str, sheet: &str) -> String {
    format!("{stem}_{}.kicad_sch", sanitize_sheet(sheet))
}

/// Sheet names may carry spaces and symbols; file names may not.
/// Mirrors the project stem sanitizer.
pub fn sanitize_sheet(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "untitled".to_string()
    } else {
        out
    }
}

/// Stable uuid for a sub-sheet file.
pub fn sheet_uuid(project: &Uuid, sheet: &str) -> Uuid {
    derive_entity_uuid(project, "sheet", sheet)
}

/// The sub-sheet files a hierarchy writes, in sheet order: `(sheet
/// index, uuid, file)` for each named sheet, with a numeric suffix when
/// two names sanitise to one file name. The index is the sheet's
/// position in `sheets`, so a caller can pair it with its layout without
/// walking a second list. The root and the project's sheet table both
/// take their file names from here, so they cannot disagree.
pub fn sheet_files(
    stem: &str,
    project: &Uuid,
    sheets: &[SheetLayout],
) -> Vec<(usize, Uuid, String)> {
    let mut used = HashSet::new();
    let mut out = Vec::new();
    for (index, sheet) in sheets.iter().enumerate() {
        let Some(name) = sheet.name.as_deref() else {
            continue;
        };
        // Two sheet names can sanitise to one file name ("A / B" and
        // "A + B"): the second gets a numeric suffix rather than
        // overwriting the first sheet's file.
        let base = sanitize_sheet(name);
        let mut file = sheet_filename(stem, name);
        let mut suffix = 2;
        while !used.insert(file.clone()) {
            file = format!("{stem}_{base}_{suffix}.kicad_sch");
            suffix += 1;
        }
        out.push((index, sheet_uuid(project, name), file));
    }
    out
}

/// Write one `.kicad_sch` per sheet: the root file plus one file
/// per sub-sheet. Power-symbol references share one allocator across
/// all files so `#PWR…` refdes stay unique project-wide. The root
/// file additionally carries the sheet instances and pin labels from
/// [`plan_multisheet`], and grows to fit them.
pub(crate) fn export_sheets(
    board: &Board,
    out_dir: &Path,
    stem: &str,
    project: &Uuid,
    mut sheets: Vec<SheetLayout>,
    warnings: &mut Vec<Diagnostic>,
) -> Result<(), ExportError> {
    let root_bounds = content_bounds(board, &sheets[0].layout);
    let plan = plan_multisheet(board, project, stem, &sheets, root_bounds);
    // The plan picks the smallest ladder page that holds the wrapped rows.
    // Only when even A0 cannot (a very tall hierarchy) does the root page
    // have to grow past the ladder; then the bounds decide the custom size.
    if let Some(size) = plan.sheet_size {
        sheets[0].layout.sheet_size = size;
    } else {
        let root = &mut sheets[0].layout;
        let (mut min_x, mut max_x, mut min_y, mut max_y) = root_bounds;
        for instance in &plan.furniture.instances {
            min_x = min_x.min(instance.at_mm.0);
            max_x = max_x.max(instance.at_mm.0 + instance.size_mm.0);
            min_y = min_y.min(instance.at_mm.1);
            max_y = max_y.max(instance.at_mm.1 + instance.size_mm.1);
        }
        for wire in &plan.furniture.wires {
            for (x, y) in [wire.a_mm, wire.b_mm] {
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
        root.sheet_size = root_page(board, root.sheet_size, (min_x, max_x, min_y, max_y));
    }

    let mut power_refs = PowerRefAllocator::default();
    // Root first (index 0), matching `drivers_per_sheet` order.
    let root_drivers = plan.drivers_per_sheet.first();
    let root_members: HashSet<ComponentId> =
        sheets[0].layout.components.iter().map(|p| p.id).collect();
    let root_uuid = derive_entity_uuid(project, "sheet", "root");
    let root_text = build_sheet_schematic(
        board,
        project,
        &sheets[0].layout,
        &SheetRender {
            name: None,
            uuid: root_uuid,
            project_name: stem,
            // A hierarchy gives *every* symbol an instance block,
            // including the root's (dev-docs symbol section: "Every
            // symbol will have at least one instance"). The single
            // sheet path leaves this `None`, which is what keeps it
            // byte-identical to the pre-§P26 output.
            symbol_path: Some(format!("/{root_uuid}")),
            members: Some(&root_members),
            power_drivers: root_drivers.map(Vec::as_slice),
            root_furniture: Some(&plan.furniture),
        },
        &mut power_refs,
        warnings,
    )
    .to_string_pretty();
    write_file(&out_dir.join(format!("{stem}.kicad_sch")), &root_text)?;

    for (file, sheet) in plan.files.iter().zip(sheets.iter().skip(1)) {
        let members: HashSet<ComponentId> = sheet.layout.components.iter().map(|p| p.id).collect();
        let drivers = plan
            .drivers_per_sheet
            .get(
                sheets
                    .iter()
                    .position(|s| s.name.as_deref() == Some(file.name.as_str()))
                    .unwrap_or(0),
            )
            .map(Vec::as_slice);
        let sub_uuid = file.uuid;
        let text = build_sheet_schematic(
            board,
            project,
            &sheet.layout,
            &SheetRender {
                name: Some(&file.name),
                uuid: sub_uuid,
                project_name: stem,
                symbol_path: Some(format!(
                    "/{}/{sub_uuid}",
                    derive_entity_uuid(project, "sheet", "root")
                )),
                members: Some(&members),
                power_drivers: drivers,
                root_furniture: None,
            },
            &mut power_refs,
            warnings,
        )
        .to_string_pretty();
        write_file(&out_dir.join(&file.file), &text)?;
    }
    Ok(())
}

/// Content bounds `(min_x, max_x, min_y, max_y)` of a laid-out sheet, as the
/// layout measures them for every other page. An empty sheet gives an
/// inverted box, so folding the root furniture into it still works.
fn content_bounds(board: &Board, layout: &synth_layout::Layout) -> (f64, f64, f64, f64) {
    synth_layout::content_bounds(board, layout).unwrap_or((
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ))
}

/// The page the root file needs, from its content plus the sheet-instance
/// rows and wire channels below it.
///
/// A root that no longer holds the split content inherits the global layout's
/// page — A0, for a design big enough to split — and kept it: notes and a row
/// of sheet symbols on a mostly empty A0. Without an explicit
/// `schematic { paper }` request the page tracks what the root draws; one is
/// still honoured (the page may grow past it, never shrink below it).
fn root_page(
    board: &Board,
    current: synth_layout::SheetSize,
    bounds: (f64, f64, f64, f64),
) -> synth_layout::SheetSize {
    let needed = synth_layout::fit_sheet_size(bounds.0, bounds.1, bounds.2, bounds.3);
    let (have_w, have_h) = current.dims_mm();
    let (want_w, want_h) = needed.dims_mm();
    if board.schematic_paper.is_none() || want_w > have_w || want_h > have_h {
        needed
    } else {
        current
    }
}

/// One named sub-sheet's fixed layout inputs. Its box width and pins do
/// not depend on the root page, so a candidate page only has to place the
/// boxes.
struct SheetBox {
    name: String,
    uuid: Uuid,
    file: String,
    width: f64,
    pins: Vec<String>,
    members: HashSet<ComponentId>,
}

/// Place every sub-sheet box on the root, left to right then top to
/// bottom, wrapping at `wrap_limit`. All coordinates that carry copper
/// (pins, stubs) snap to the 1.27 mm connection grid, so KiCad ERC can
/// exact-match wire ends to pins.
fn place_instances(
    boxes: &[SheetBox],
    wrap_limit: f64,
    row_start: f64,
    box_y: f64,
    row_h: f64,
    project: &Uuid,
) -> Vec<PlacedSheetInstance> {
    let mut cursor_x = row_start;
    let mut row_y = box_y;
    let mut instances = Vec::new();
    for b in boxes {
        if cursor_x > row_start && cursor_x + b.width > wrap_limit {
            cursor_x = row_start;
            row_y = snap_grid_127(row_y + row_h + INSTANCE_GAP);
        }
        let pin_y = snap_grid_127(row_y + INSTANCE_H);
        let box_h = pin_y - row_y;
        let mut pins = Vec::new();
        for (pi, net) in b.pins.iter().enumerate() {
            let px =
                snap_grid_127(cursor_x + (pi + 1) as f64 * b.width / (b.pins.len() + 1) as f64);
            let pin_uuid = derive_entity_uuid(project, "sheet_pin", &format!("{}/{net}", b.name));
            pins.push((net.clone(), (px, pin_y), pin_uuid));
        }
        instances.push(PlacedSheetInstance {
            name: b.name.clone(),
            file: b.file.clone(),
            uuid: b.uuid,
            at_mm: (cursor_x, row_y),
            size_mm: (b.width, box_h),
            pins,
        });
        cursor_x += b.width + INSTANCE_GAP;
    }
    instances
}

/// The ladder pages the root may use, smallest first. A requested
/// `schematic { paper }` is a floor: A5 joins the ladder only when asked
/// for, and a larger request starts at that size.
fn page_candidates(board: &Board) -> Vec<SheetSize> {
    let ladder = [
        SheetSize::A4,
        SheetSize::A3,
        SheetSize::A2,
        SheetSize::A1,
        SheetSize::A0,
    ];
    match board.schematic_paper.map(SheetSize::from) {
        None => ladder.to_vec(),
        Some(SheetSize::A5) => std::iter::once(SheetSize::A5).chain(ladder).collect(),
        Some(requested) => ladder
            .iter()
            .copied()
            .skip_while(|size| *size != requested)
            .collect(),
    }
}

/// Bounds of the root content plus the placed boxes and their pin stubs.
fn instance_bounds(
    root: (f64, f64, f64, f64),
    instances: &[PlacedSheetInstance],
) -> (f64, f64, f64, f64) {
    let (mut min_x, mut max_x, mut min_y, mut max_y) = root;
    for instance in instances {
        min_x = min_x.min(instance.at_mm.0);
        max_x = max_x.max(instance.at_mm.0 + instance.size_mm.0);
        min_y = min_y.min(instance.at_mm.1);
        max_y = max_y.max(instance.at_mm.1 + instance.size_mm.1);
        for (_, (x, y), _) in &instance.pins {
            min_x = min_x.min(*x);
            max_x = max_x.max(*x);
            max_y = max_y.max(y + PIN_STUB);
        }
    }
    (min_x, max_x, min_y, max_y)
}

/// Everything the multi-sheet export needs: per-sheet files and
/// members, root furniture, and per-sheet power drivers.
#[derive(Debug)]
pub struct MultiSheetPlan {
    pub files: Vec<SheetFile>,
    pub furniture: RootFurniture,
    /// Power drivers per sheet index (root first), deduped by net so
    /// one flag drives each merged hierarchical rail.
    pub drivers_per_sheet: Vec<Vec<crate::pin_reconcile::PowerDriver>>,
    /// The smallest ladder page that holds the wrapped row, or `None`
    /// when even A0 cannot and the page has to grow past the ladder.
    pub sheet_size: Option<SheetSize>,
}

/// Plan root furniture and per-sheet drivers for `sheets` (root
/// first). `stem` names the sub-sheet files; `root_bounds` is the
/// root layout's content `(min_x, max_x, min_y, max_y)`.
pub fn plan_multisheet(
    board: &Board,
    project: &Uuid,
    stem: &str,
    sheets: &[SheetLayout],
    root_bounds: (f64, f64, f64, f64),
) -> MultiSheetPlan {
    // Cross-sheet signal nets: hierarchical labels exist exactly for
    // these (power rails join globally and carry none), so the label
    // sets are the authoritative cross-net inventory.
    let mut cross: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, sheet) in sheets.iter().enumerate() {
        if sheet.name.is_none() {
            continue;
        }
        let members: HashSet<ComponentId> = sheet.layout.components.iter().map(|p| p.id).collect();
        for hier in &sheet.layout.hierarchical_labels {
            if members.contains(&hier.component) {
                cross.entry(hier.label.clone()).or_default().push(index);
            }
        }
    }
    let mut cross_nets: Vec<String> = cross.keys().cloned().collect();
    cross_nets.sort();

    // Instance boxes below the root content (or at the margin when the
    // root sheet holds no components of its own). They read left to right,
    // then top to bottom. Each ladder page is tried with its own width as
    // the wrap width; the first (smallest) that holds the resulting rows
    // is the root page. Past A0 the page has to grow, so the fallback
    // wraps at A0 and lets `root_page` choose the custom size.
    let (_min_x, _max_x, _min_y, root_max_y) = root_bounds;
    let row_start = snap_grid_127(INSTANCE_MARGIN);
    let box_y = snap_grid_127(if root_max_y.is_finite() {
        root_max_y + INSTANCE_GAP
    } else {
        INSTANCE_MARGIN
    });
    // Pin row is snapped independently; the box height is then
    // derived from it so the bottom edge lands exactly on the pins.
    let row_h = snap_grid_127(box_y + INSTANCE_H) - box_y;

    let mut planned: HashMap<usize, (Uuid, String)> = sheet_files(stem, project, sheets)
        .into_iter()
        .map(|(index, uuid, file)| (index, (uuid, file)))
        .collect();
    let mut boxes = Vec::new();
    for (index, sheet) in sheets.iter().enumerate() {
        let Some(name) = sheet.name.as_deref() else {
            continue;
        };
        let Some((uuid, file)) = planned.remove(&index) else {
            continue;
        };
        let members: HashSet<ComponentId> = sheet.layout.components.iter().map(|p| p.id).collect();
        let pins: Vec<String> = cross_nets
            .iter()
            .filter(|net| cross[net.as_str()].contains(&index))
            .cloned()
            .collect();
        let width =
            snap_grid_127(INSTANCE_MIN_W.max(pins.len() as f64 * PIN_PITCH + 2.0 * PIN_PITCH));
        boxes.push(SheetBox {
            name: name.to_string(),
            uuid,
            file,
            width,
            pins,
            members,
        });
    }

    let mut chosen = None;
    let mut chosen_instances = Vec::new();
    for size in page_candidates(board) {
        let (page_w, page_h) = size.dims_mm();
        let candidate = place_instances(
            &boxes,
            page_w - INSTANCE_MARGIN,
            row_start,
            box_y,
            row_h,
            project,
        );
        let (min_x, max_x, min_y, max_y) = instance_bounds(root_bounds, &candidate);
        let (need_w, need_h) = synth_layout::sheet_needs(min_x, max_x, min_y, max_y);
        if need_w <= page_w && need_h <= page_h {
            chosen = Some(size);
            chosen_instances = candidate;
            break;
        }
    }
    let (instances, sheet_size) = if let Some(size) = chosen {
        (chosen_instances, Some(size))
    } else {
        (
            place_instances(
                &boxes,
                SheetSize::A0.dims_mm().0 - INSTANCE_MARGIN,
                row_start,
                box_y,
                row_h,
                project,
            ),
            None,
        )
    };
    let files = boxes
        .iter()
        .map(|b| SheetFile {
            name: b.name.clone(),
            uuid: b.uuid,
            file: b.file.clone(),
            members: b.members.clone(),
        })
        .collect();

    // Root wires: one channel per net below the boxes, vertical stubs
    // from each pin plus a horizontal span. Channels never collide
    // (distinct y) and clear all content (below everything).
    // Each sheet pin gets a short stub plus a global label carrying the
    // net name. Same-named global labels are one net board-wide, so a
    // pin joins both the root's own cross-sheet endpoints (which the
    // schematic emits as global labels) and every other pin of the
    // same net. This replaces an earlier wire-channel scheme that
    // silently dropped nets with fewer than two sheet pins — i.e. any
    // signal crossing between the root and a single sub-sheet.
    let mut wires = Vec::new();
    let mut pin_labels = Vec::new();
    for instance in &instances {
        for (pin_net, (px, py), _) in &instance.pins {
            let stub_end = snap_grid_127(py + PIN_STUB);
            wires.push(RootWire {
                net: pin_net.clone(),
                a_mm: (*px, *py),
                b_mm: (*px, stub_end),
            });
            pin_labels.push((pin_net.clone(), (*px, stub_end)));
        }
    }

    // One project-wide undriven-rail pass per sheet, deduped by net
    // (root first): a rail driven anywhere must not gain a second
    // PWR_FLAG on another sheet.
    let mut claimed: HashSet<synth_ir::NetId> = HashSet::new();
    let mut drivers_per_sheet = Vec::new();
    for sheet in sheets {
        let placements: HashMap<ComponentId, &synth_layout::ComponentPlacement> =
            sheet.layout.components.iter().map(|p| (p.id, p)).collect();
        let mut drivers = Vec::new();
        for driver in crate::pin_reconcile::undriven_power_nets(board, &placements) {
            if claimed.insert(driver.net) {
                drivers.push(driver);
            }
        }
        drivers_per_sheet.push(drivers);
    }

    MultiSheetPlan {
        files,
        furniture: RootFurniture {
            instances,
            wires,
            junctions: Vec::new(),
            pin_labels,
        },
        drivers_per_sheet,
        sheet_size,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use synth_diagnostics::Span;
    use synth_ir::{
        Component, ComponentId, Net, NetEndpoint, NetId, PinId, SchematicOverflow, SchematicPaper,
    };
    use synth_layout::sheets::layout_sheets;
    use synth_layout::{ComponentPlacement, Layout, Rotation, SheetSize};
    use synth_registry::{ElectricalType, Lifecycle, Part, PartId, Pin as RegPin, PinNumber};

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

    fn component(id: u32, sheet: Option<&str>) -> Component {
        Component {
            id: ComponentId(id),
            refdes: format!("R{id}"),
            kind: "resistor".to_string(),
            part: Some(part(vec![pin("p1"), pin("p2")])),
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
            name: "test".to_string(),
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

    /// Global layout with components at the given centres (no wires).
    fn layout_at(centres: &[(u32, f64, f64)]) -> Layout {
        Layout {
            components: centres
                .iter()
                .map(|&(id, x, y)| ComponentPlacement {
                    id: ComponentId(id),
                    center_mm: (x, y),
                    rotation: Rotation::Zero,
                })
                .collect(),
            wires: Vec::new(),
            junctions: Vec::new(),
            power_flags: Vec::new(),
            net_labels: Vec::new(),
            hierarchical_labels: Vec::new(),
            annotations: Vec::new(),
            group_boxes: Vec::new(),
            sheet_size: SheetSize::A2,
        }
    }

    /// A power net spanning two sheets must keep a power symbol on a sheet
    /// that holds only passive pins of it: the split drops the cross-sheet
    /// wire and skips hierarchical stubs for power nets, so the symbol is
    /// the only connection.
    #[test]
    fn a_cross_sheet_power_net_exports_a_power_symbol_on_a_passive_only_sheet() {
        use synth_registry::ElectricalType as Et;
        let power_out = RegPin {
            name: "vcc".to_string(),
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
        let mut components = Vec::new();
        for id in 0..40 {
            components.push(component(id, Some("A")));
        }
        for id in 40..80 {
            components.push(component(id, Some("B")));
        }
        components[0].refdes = "U1".to_string();
        components[0].part = Some(part(vec![power_out]));
        components[40].refdes = "C1".to_string();
        components[40].part = Some(part(vec![pin("p1")]));
        let mut b = board(
            components,
            vec![Net {
                id: NetId(0),
                name: "VCC".to_string(),
                auto_named: false,
                endpoints: vec![
                    NetEndpoint {
                        component: ComponentId(0),
                        pin: PinId(0),
                        source_span: Span::new(0, 0),
                    },
                    NetEndpoint {
                        component: ComponentId(40),
                        pin: PinId(0),
                        source_span: Span::new(0, 0),
                    },
                ],
                netclass: None,
                voltage: None,
            }],
        );
        // A tiny requested page forces the split without a huge fixture.
        b.schematic_paper = Some(SchematicPaper::A5);
        b.schematic_overflow = Some(SchematicOverflow::Hierarchy);
        let dir = tempfile::tempdir().expect("temp dir");
        let out = crate::export_schematic_only(&b, dir.path(), None).expect("export");
        assert!(out.sheet_count >= 3, "root + A + B");
        let a = std::fs::read_to_string(dir.path().join("test_A.kicad_sch")).expect("A sheet");
        let load = std::fs::read_to_string(dir.path().join("test_B.kicad_sch")).expect("B sheet");
        assert!(a.contains("power:VCC"), "driver sheet lost VCC:\n{a}");
        assert!(
            load.contains("power:VCC"),
            "passive-only sheet lost VCC:\n{load}"
        );
    }

    #[test]
    fn small_board_stays_single_file() {
        let b = board(
            vec![component(0, None), component(1, Some("Power"))],
            vec![],
        );
        let global = layout_at(&[(0, 50.0, 50.0), (1, 100.0, 50.0)]);
        let sheets = layout_sheets(&b, global, None);
        assert_eq!(sheets.len(), 1, "small boards keep the single-file path");
        assert_eq!(sheets[0].name, None);
    }

    #[test]
    fn large_unsplittable_board_stays_single_file() {
        // Overflows A2 (components far past the page) but has no
        // sheet boundaries, so §P26 leaves it alone.
        let b = board(
            vec![component(0, None), component(1, None), component(2, None)],
            vec![],
        );
        let global = layout_at(&[(0, 50.0, 50.0), (1, 900.0, 50.0), (2, 1700.0, 50.0)]);
        let sheets = layout_sheets(&b, global, None);
        assert_eq!(
            sheets.len(),
            1,
            "an unsplittable large board keeps one (overflowing) sheet"
        );
    }

    #[test]
    fn large_splittable_board_splits_per_sheet() {
        let b = board(
            vec![
                component(0, Some("A")),
                component(1, Some("A")),
                component(2, Some("B")),
                component(3, Some("B")),
            ],
            vec![],
        );
        // Spread the two sheets' parts wider than the largest single
        // sheet. `overflow = "grow"` (the default) tops out at A0, so the
        // fixture has to clear 841 mm of page width to force a split.
        let global = layout_at(&[
            (0, 50.0, 50.0),
            (1, 120.0, 50.0),
            (2, 1400.0, 50.0),
            (3, 1500.0, 50.0),
        ]);
        let sheets = layout_sheets(&b, global, None);
        assert_eq!(sheets.len(), 3, "root + A + B");
        assert_eq!(sheets[0].name, None);
        let names: Vec<_> = sheets[1..].iter().map(|s| s.name.clone()).collect();
        assert_eq!(names, vec![Some("A".to_string()), Some("B".to_string())]);
        for sheet in &sheets {
            for placement in &sheet.layout.components {
                assert!(placement.center_mm.0 >= 20.0 - 1e-6);
                assert!(placement.center_mm.1 >= 20.0 - 1e-6);
            }
        }
    }

    #[test]
    fn split_is_deterministic() {
        let b = board(
            vec![
                component(0, None),
                component(1, Some("A")),
                component(2, Some("B")),
            ],
            vec![],
        );
        let mk = || layout_at(&[(0, 50.0, 50.0), (1, 800.0, 50.0), (2, 900.0, 50.0)]);
        let a = layout_sheets(&b, mk(), None);
        let z = layout_sheets(&b, mk(), None);
        assert_eq!(a, z, "split output must be byte-deterministic");
    }

    #[test]
    fn sheet_filename_sanitizes() {
        assert_eq!(sheet_filename("board", "Power"), "board_Power.kicad_sch");
        assert_eq!(
            sheet_filename("board", "+3V3 rails"),
            "board__3V3_rails.kicad_sch"
        );
    }

    /// End-to-end: a real multi-sheet board writes one file per sheet
    /// and KiCad loads the hierarchy with zero ERC violations.
    /// Skips when `kicad-cli` is unavailable so the suite stays green
    /// on machines without KiCad.
    /// A KiCad configuration home under `dir` whose library tables list the
    /// stock libraries the environment points at (`KICAD10_SYMBOL_DIR` /
    /// `KICAD10_FOOTPRINT_DIR`, or the unversioned names). `None` when the
    /// environment names none, or already names a configuration home.
    fn stock_library_config(dir: &std::path::Path) -> Option<std::path::PathBuf> {
        if std::env::var_os("KICAD_CONFIG_HOME").is_some() {
            return None;
        }
        let stock = |names: [&str; 2]| {
            names
                .iter()
                .find_map(std::env::var_os)
                .map(std::path::PathBuf::from)
                .filter(|path| path.is_dir())
        };
        let symbols = stock(["KICAD10_SYMBOL_DIR", "KICAD_SYMBOL_DIR"])?;
        let footprints = stock(["KICAD10_FOOTPRINT_DIR", "KICAD_FOOTPRINT_DIR"])?;
        // KiCad reads `<home>/<major>.<minor>/`.
        let version = std::process::Command::new("kicad-cli")
            .arg("version")
            .output()
            .ok()?;
        let version = String::from_utf8_lossy(&version.stdout);
        let mut numbers = version.trim().split('.');
        let series = format!("{}.{}", numbers.next()?, numbers.next()?);
        let home = dir.join("kicad-config");
        let table = |head: &str, from: &std::path::Path, suffix: &str| {
            use std::fmt::Write as _;
            let mut libraries: Vec<_> = std::fs::read_dir(from)
                .ok()?
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.to_string_lossy().ends_with(suffix))
                .collect();
            libraries.sort();
            let mut text = format!("({head}\n  (version 7)\n");
            for path in libraries {
                let name = path.file_stem()?.to_string_lossy().into_owned();
                let _ = writeln!(
                    text,
                    "  (lib (name \"{name}\") (type \"KiCad\") (uri \"{}\") (options \"\") (descr \"\"))",
                    path.display()
                );
            }
            text.push_str(")\n");
            Some(text)
        };
        std::fs::create_dir_all(home.join(&series)).ok()?;
        std::fs::write(
            home.join(&series).join("sym-lib-table"),
            table("sym_lib_table", &symbols, ".kicad_sym")?,
        )
        .ok()?;
        std::fs::write(
            home.join(&series).join("fp-lib-table"),
            table("fp_lib_table", &footprints, ".pretty")?,
        )
        .ok()?;
        Some(home)
    }

    #[test]
    fn multisheet_kicad_loads() {
        use std::fmt::Write as _;
        if std::process::Command::new("kicad-cli")
            .arg("version")
            .output()
            .is_err()
        {
            eprintln!("skipping: kicad-cli not on PATH");
            return;
        }
        // Generated rather than stored: the board must be large
        // enough to overflow A2 (the §P26 split trigger), which makes
        // a fixture file big and its IR snapshot bigger.
        //
        // It deliberately mixes every multi-sheet feature: root
        // components (a regulator + its decoupling), a declared power
        // rail consumed on a sub-sheet (cross-sheet power, no pins),
        // and cross-sheet *signal* links (hierarchical labels on
        // sub-sheets, global labels on the root).
        let mut src = String::from("board \"multisheet\" {\n  layers 2\n");
        src.push_str("  component U1: regulator \"ams1117_3v3\"\n");
        src.push_str("  component C1: capacitor \"c_generic_0805\" value \"10u\"\n");
        src.push_str("  component C2: capacitor \"c_generic_0805\" value \"10u\"\n");
        src.push_str("  power \"+3V3\" 3.3v\n");
        src.push_str("  connect U1.vout -> C1.p1 as \"+3V3\"\n");
        src.push_str("  connect U1.vin -> C2.p1\n");
        src.push_str("  connect U1.gnd -> C1.p2\n");
        src.push_str("  connect U1.gnd -> C2.p2\n");
        // A root component whose two pins cross into a sub-sheet on
        // *signal* (not power) nets: the case that used to leave the
        // root pins and their sheet pins dangling.
        src.push_str("  component R900: resistor \"r_generic_0603\"\n");
        src.push_str("  connect R900.p1 -> R20.p2\n");
        src.push_str("  connect R900.p2 -> R21.p2\n");
        for sheet in 0..4 {
            let _ = writeln!(src, "  sheet \"S{sheet}\" {{");
            for i in 0..45 {
                let n = sheet * 45 + i;
                let _ = writeln!(src, "    component R{n}: resistor \"r_generic_0603\"");
            }
            for i in 0..44 {
                let (a, b) = (sheet * 45 + i, sheet * 45 + i + 1);
                let _ = writeln!(src, "    connect R{a}.p2 -> R{b}.p1");
            }
            let (first, last) = (sheet * 45, sheet * 45 + 44);
            let _ = writeln!(src, "    connect R{first}.p1 -> R{last}.p2");
            src.push_str("  }\n");
        }
        // Cross-sheet signal links exercise hierarchical labels/pins.
        src.push_str("  connect R0.p1 -> R45.p1\n");
        src.push_str("  connect R45.p2 -> R90.p1\n");
        src.push_str("  connect R90.p2 -> R135.p1\n");
        // Cross-sheet power: joins the root rail to a sub-sheet part
        // through global power symbols, never through sheet pins.
        src.push_str("  connect R135.p2 -> U1.vout as \"+3V3\"\n}\n");

        let parsed = synth_parser::parse(&src, "multisheet.synth");
        assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let registry = synth_registry::load_dir(&root.join("registry/parts")).unwrap();
        let board = synth_ir::lower(&parsed.ast.unwrap(), &registry, "multisheet.synth")
            .board
            .unwrap();
        let global = synth_layout::layout(&board);
        let sheets = synth_layout::sheets::layout_sheets(&board, global, None);
        assert!(
            sheets.len() > 1,
            "board must be large enough to split, got {} sheet(s)",
            sheets.len()
        );
        let dir = std::env::temp_dir().join(format!("synth-ms-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let project = crate::uuid_v5::project_namespace(&board.name);
        export_sheets(&board, &dir, &board.name, &project, sheets, &mut Vec::new()).unwrap();
        // A minimal `.kicad_pro` is required for KiCad to treat the
        // directory as a project and load `sym-lib-table` /
        // `${KIPRJMOD}` — without it every `synth:` power-flag symbol
        // reports `lib_symbol_issues`. `export.rs` always writes one.
        let project_doc = format!(
            "{{\n  \"meta\": {{\n    \"filename\": \"multisheet.kicad_pro\",\n    \
             \"version\": 1,\n    \"uuid\": \"{project}\"\n  }},\n  \
             \"sheets\": []\n}}\n"
        );
        std::fs::write(dir.join("multisheet.kicad_pro"), project_doc).unwrap();
        // The symbol library and its sym-lib-table must sit beside
        // the sheets, exactly as `export.rs` writes them, or KiCad
        // warns that the `synth` nickname is unresolvable for the
        // power-flag symbols the schematic references.
        let layout = synth_layout::layout(&board);
        let library = crate::symbol_lib::build_library(&board, &layout).to_string_pretty();
        std::fs::write(dir.join("multisheet.kicad_sym"), library).unwrap();
        std::fs::write(
            dir.join("sym-lib-table"),
            "(sym_lib_table\n  (version 7)\n  (lib\n    (name \"synth\")\n    \
             (uri \"${KIPRJMOD}/multisheet.kicad_sym\")\n    (type \"KiCad\")\n    \
             (options \"\")\n    (descr \"Synth synthesized symbol library\")\n  )\n)\n",
        )
        .unwrap();
        let mut erc = std::process::Command::new("kicad-cli");
        // A machine whose own KiCad setup names no stock libraries reports
        // every stock symbol and footprint as a library issue. Where the
        // environment says where the stock libraries are, the check runs
        // against a setup written from them.
        if let Some(config) = stock_library_config(&dir) {
            erc.env("KICAD_CONFIG_HOME", config);
        }
        let output = erc
            .args(["sch", "erc"])
            .arg(dir.join("multisheet.kicad_sch"))
            .args(["--output"])
            .arg(dir.join("erc.json"))
            .args(["--format", "json"])
            .output()
            .expect("kicad-cli runs");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("Found 0 violations"),
            "multi-sheet export must be ERC-clean:\n{stdout}\n{}\nERC report:\n{}",
            String::from_utf8_lossy(&output.stderr),
            std::fs::read_to_string(dir.join("erc.json")).unwrap_or_default()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A hierarchy needs `instances` on *every* symbol, root's
    /// included (dev-docs symbol section). Regression guard for the
    /// mixed root+sheets case, where a root symbol without its
    /// instance block makes KiCad refuse the whole project.
    #[test]
    fn hierarchical_export_gives_root_symbols_instance_paths() {
        use synth_diagnostics::Span;
        let b = board(
            vec![
                component(0, None),
                component(1, Some("A")),
                component(2, Some("A")),
            ],
            vec![],
        );
        // Wider than A0, the ceiling for `overflow = "grow"`, so the
        // board genuinely splits and this test exercises a multi-sheet
        // root rather than a single sheet.
        let global = layout_at(&[(0, 50.0, 50.0), (1, 1400.0, 50.0), (2, 1500.0, 50.0)]);
        let sheets = layout_sheets(&b, global, None);
        assert!(sheets.len() > 1, "precondition: the board splits");
        let project = crate::uuid_v5::project_namespace(&b.name);
        let root_uuid = derive_entity_uuid(&project, "sheet", "root");

        // Multi-sheet root: instances present, keyed to the root path.
        let multi = crate::schematic::build_sheet_schematic(
            &b,
            &project,
            &sheets[0].layout,
            &crate::schematic::SheetRender {
                name: None,
                uuid: root_uuid,
                project_name: &b.name,
                symbol_path: Some(format!("/{root_uuid}")),
                members: None,
                power_drivers: None,
                root_furniture: None,
            },
            &mut crate::schematic::PowerRefAllocator::default(),
            &mut Vec::new(),
        )
        .to_string_pretty();
        assert_eq!(
            multi.matches("(instances").count(),
            1,
            "the root symbol must carry an instance block:\n{multi}"
        );
        assert!(multi.contains(&root_uuid.to_string()), "root path present");

        // Single-sheet export stays bare — this is what keeps it
        // byte-identical to the pre-§P26 output.
        let single = crate::schematic::build_schematic(&b, &project).to_string_pretty();
        assert_eq!(single.matches("(instances").count(), 0);
        let _ = Span::new(0, 0);
    }

    /// Every sheet a cross-sheet net touches gets exactly one pin for it,
    /// however many endpoints it has there; a net that stays on one sheet
    /// gets none.
    #[test]
    fn a_cross_sheet_net_gets_one_pin_per_sheet() {
        use synth_diagnostics::Span;
        use synth_ir::{Net, NetEndpoint, NetId, PinId};

        let ep = |c: u32, p: u32| NetEndpoint {
            component: ComponentId(c),
            pin: PinId(p),
            source_span: Span::new(0, 0),
        };
        let b = board(
            vec![
                component(0, Some("A")),
                component(1, Some("A")),
                component(2, Some("B")),
                component(3, Some("C")),
            ],
            vec![
                Net {
                    id: NetId(0),
                    name: "SIG".to_string(),
                    auto_named: false,
                    // Two endpoints on A, one each on B and C.
                    endpoints: vec![ep(0, 0), ep(1, 0), ep(2, 0), ep(3, 0)],
                    netclass: None,
                    voltage: None,
                },
                Net {
                    id: NetId(1),
                    name: "LOCAL".to_string(),
                    auto_named: false,
                    endpoints: vec![ep(0, 1), ep(1, 1)],
                    netclass: None,
                    voltage: None,
                },
            ],
        );
        let (ceiling_w, _) = synth_layout::max_single_sheet(&b).dims_mm();
        let global = layout_at(&[
            (0, 30.0, 30.0),
            (1, 60.0, 30.0),
            (2, ceiling_w * 2.0, 30.0),
            (3, ceiling_w * 2.0 + 60.0, 30.0),
        ]);
        let sheets = layout_sheets(&b, global, None);
        assert_eq!(sheets.len(), 4, "root + A + B + C");
        let root_bounds = content_bounds(&b, &sheets[0].layout);
        let project = crate::uuid_v5::project_namespace(&b.name);
        let plan = plan_multisheet(&b, &project, "stem", &sheets, root_bounds);
        assert_eq!(plan.files.len(), 3);
        for instance in &plan.furniture.instances {
            let nets: Vec<&str> = instance.pins.iter().map(|(net, ..)| net.as_str()).collect();
            assert_eq!(
                nets,
                vec!["SIG"],
                "sheet {} gets one SIG pin, no LOCAL pin",
                instance.name
            );
        }
    }

    /// Two sheet names that sanitise to the same file must not write the
    /// same `.kicad_sch`: the root would point two instances at one file
    /// and one sheet's content would be lost.
    #[test]
    fn colliding_sheet_file_names_are_disambiguated() {
        let b = board(
            vec![
                component(0, Some("I2C + EEPROM")),
                component(1, Some("I2C / EEPROM")),
            ],
            vec![],
        );
        let (ceiling_w, _) = synth_layout::max_single_sheet(&b).dims_mm();
        let global = layout_at(&[(0, 30.0, 30.0), (1, ceiling_w * 2.0, 30.0)]);
        let sheets = layout_sheets(&b, global, None);
        assert_eq!(sheets.len(), 3, "root + two named sheets");
        let root_bounds = content_bounds(&b, &sheets[0].layout);
        let project = crate::uuid_v5::project_namespace(&b.name);
        let plan = plan_multisheet(&b, &project, "stem", &sheets, root_bounds);
        let files: Vec<&str> = plan.files.iter().map(|f| f.file.as_str()).collect();
        assert_ne!(files[0], files[1], "two sheets, two files: {files:?}");
        let instances: Vec<&str> = plan
            .furniture
            .instances
            .iter()
            .map(|i| i.file.as_str())
            .collect();
        assert_eq!(instances, files, "instances point at their own files");
    }

    /// Nine sub-sheets must wrap into a readable block. Laid out as one row
    /// they span 928 mm and force the root page to A0; the index is then
    /// 94% blank and unreadable at a zoom that fits it.
    #[test]
    fn a_large_hierarchy_wraps_its_sheet_instances_into_rows() {
        let names: Vec<String> = (0..9).map(|index| format!("G{index}")).collect();
        let components: Vec<_> = names
            .iter()
            .enumerate()
            .map(|(index, name)| component(u32::try_from(index).unwrap(), Some(name)))
            .collect();
        let b = board(components, vec![]);
        let (ceiling_w, _) = synth_layout::max_single_sheet(&b).dims_mm();
        let positions: Vec<_> = (0..9)
            .map(|index| {
                (
                    u32::try_from(index).unwrap(),
                    ceiling_w * 2.0 + f64::from(index) * 60.0,
                    30.0,
                )
            })
            .collect();
        let global = layout_at(&positions);
        let sheets = layout_sheets(&b, global, None);
        assert_eq!(sheets.len(), 10, "root + nine named sheets");
        let root_bounds = content_bounds(&b, &sheets[0].layout);
        let project = crate::uuid_v5::project_namespace(&b.name);
        let plan = plan_multisheet(&b, &project, "stem", &sheets, root_bounds);
        let first_row = plan.furniture.instances[0].at_mm.1;
        assert!(
            plan.furniture
                .instances
                .iter()
                .any(|instance| (instance.at_mm.1 - first_row).abs() > 1.0),
            "nine boxes must wrap, not sit in one row"
        );
        // Use the same bounds `export_sheets` feeds to `root_page`: root
        // content plus the real instance and wire extents, not a made-up y.
        let (mut min_x, mut max_x, mut min_y, mut max_y) = root_bounds;
        for instance in &plan.furniture.instances {
            min_x = min_x.min(instance.at_mm.0);
            max_x = max_x.max(instance.at_mm.0 + instance.size_mm.0);
            min_y = min_y.min(instance.at_mm.1);
            max_y = max_y.max(instance.at_mm.1 + instance.size_mm.1);
        }
        for wire in &plan.furniture.wires {
            for (x, y) in [wire.a_mm, wire.b_mm] {
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
        // The plan wraps at the smallest ladder page that holds the rows, and
        // the page those real bounds need is no larger than that.
        let planned = plan.sheet_size.expect("nine boxes fit a ladder page");
        assert_ne!(planned, SheetSize::A0, "the plan must not need an A0 index");
        let page = root_page(
            &b,
            sheets[0].layout.sheet_size,
            (min_x, max_x, min_y, max_y),
        );
        assert_ne!(page, SheetSize::A0, "wrapping must not need an A0 index");
        assert!(
            max_x <= page.dims_mm().0,
            "wrapped rows stay on the page: {max_x} mm on {page:?}"
        );
    }

    /// A sheet literally named with the suffix a disambiguated sheet took
    /// (`A_2`) still gets its own file.
    #[test]
    fn a_literal_suffix_does_not_collide_with_a_disambiguated_name() {
        let b = board(
            vec![
                component(0, Some("A/B")),
                component(1, Some("A B")),
                component(2, Some("A_B_2")),
            ],
            vec![],
        );
        let (ceiling_w, _) = synth_layout::max_single_sheet(&b).dims_mm();
        let global = layout_at(&[
            (0, 30.0, 30.0),
            (1, ceiling_w * 2.0, 30.0),
            (2, ceiling_w * 2.0 + 60.0, 30.0),
        ]);
        let sheets = layout_sheets(&b, global, None);
        assert_eq!(sheets.len(), 4, "root + three named sheets");
        let root_bounds = content_bounds(&b, &sheets[0].layout);
        let project = crate::uuid_v5::project_namespace(&b.name);
        let plan = plan_multisheet(&b, &project, "stem", &sheets, root_bounds);
        let files: Vec<&str> = plan.files.iter().map(|f| f.file.as_str()).collect();
        let unique: HashSet<&&str> = files.iter().collect();
        assert_eq!(unique.len(), files.len(), "one file per sheet: {files:?}");
        let instances: Vec<&str> = plan
            .furniture
            .instances
            .iter()
            .map(|i| i.file.as_str())
            .collect();
        assert_eq!(instances, files);
    }

    /// A sub-sheet prints the same Value the root does. `(no value)` is the
    /// documented value -> MPN sentinel, not something a split adds.
    #[test]
    fn a_sub_sheet_prints_the_same_value_as_the_root() {
        let mut valued = component(0, None);
        valued.value = Some("330".to_string());
        let mut unset = component(1, None);
        unset.refdes = "DZ9".to_string();
        let mut sub_valued = component(2, Some("A"));
        sub_valued.value = Some("330".to_string());
        let mut sub_unset = component(3, Some("A"));
        sub_unset.refdes = "DZ10".to_string();
        let b = board(vec![valued, unset, sub_valued, sub_unset], vec![]);
        let (ceiling_w, _) = synth_layout::max_single_sheet(&b).dims_mm();
        let global = layout_at(&[
            (0, 30.0, 30.0),
            (1, 60.0, 30.0),
            (2, ceiling_w * 2.0, 30.0),
            (3, ceiling_w * 2.0 + 30.0, 30.0),
        ]);
        let sheets = layout_sheets(&b, global, None);
        assert_eq!(sheets.len(), 2);
        let project = crate::uuid_v5::project_namespace(&b.name);
        let render = |layout: &Layout, name: Option<&str>| {
            crate::schematic::build_sheet_schematic(
                &b,
                &project,
                layout,
                &crate::schematic::SheetRender {
                    name,
                    uuid: derive_entity_uuid(&project, "sheet", name.unwrap_or("root")),
                    project_name: &b.name,
                    symbol_path: Some("/x".to_string()),
                    members: None,
                    power_drivers: None,
                    root_furniture: None,
                },
                &mut crate::schematic::PowerRefAllocator::default(),
                &mut Vec::new(),
            )
            .to_string_pretty()
        };
        let root = render(&sheets[0].layout, None);
        let sub = render(&sheets[1].layout, Some("A"));
        for text in [&root, &sub] {
            assert!(text.contains("\"330\""), "the value is drawn:\n{text}");
            assert_eq!(
                text.matches("(no value)").count(),
                1,
                "one part has no value, on every sheet:\n{text}"
            );
        }
    }

    /// A root that no longer holds the split content gives back the A0 it
    /// inherited from the global layout and keeps only the page it draws.
    #[test]
    fn the_root_page_tracks_its_content() {
        let b = board(vec![component(0, None)], vec![]);
        let page = root_page(&b, SheetSize::A0, (20.0, 120.0, 20.0, 120.0));
        assert_eq!(
            page,
            SheetSize::A4,
            "one part and a sheet-symbol row fit A4"
        );

        // An explicit paper request is honoured: the page may grow past it,
        // never shrink below it.
        let mut asked = board(vec![component(0, None)], vec![]);
        asked.schematic_paper = Some(synth_ir::SchematicPaper::A3);
        assert_eq!(
            root_page(&asked, SheetSize::A3, (20.0, 120.0, 20.0, 120.0)),
            SheetSize::A3
        );
    }

    /// The root sheet is sized from the same content bounds as every other
    /// page, so what its parts draw past their bodies is not left out.
    #[test]
    fn the_root_sheet_is_sized_from_the_layout_content_bounds() {
        let b = board(vec![component(0, None)], vec![]);
        let layout = layout_at(&[(0, 40.0, 40.0)]);
        let (body_w, _) = synth_layout::body_size_for_part(b.components[0].part.as_ref().unwrap());
        let (min_x, ..) = content_bounds(&b, &layout);
        assert!(
            min_x < 40.0 - body_w / 2.0,
            "the pin ends left of the body are not in the bounds: {min_x}"
        );
    }

    #[test]
    fn an_empty_root_sheet_has_an_inverted_box() {
        let b = board(vec![], vec![]);
        let (min_x, max_x, min_y, max_y) = content_bounds(&b, &layout_at(&[]));
        assert!(
            min_x > max_x && min_y > max_y,
            "{min_x} {max_x} {min_y} {max_y}"
        );
    }

    /// A signal label on a sheet of a hierarchy is still a `global_label`.
    /// A local `label` would be prefixed with its sheet path in KiCad's
    /// netlist, so the schematic and the PCB would disagree on the net name.
    #[test]
    fn hierarchical_sheet_net_labels_are_global() {
        use synth_ir::{NetId, PinId};

        let b = board(vec![component(0, None)], vec![]);
        let mut layout = layout_at(&[(0, 40.0, 40.0)]);
        layout.net_labels = vec![synth_layout::NetLabel {
            net: NetId(0),
            component: ComponentId(0),
            pin: PinId(0),
            label: "SIG".to_string(),
            spot: synth_layout::LabelSpot::default(),
        }];
        let project = crate::uuid_v5::project_namespace(&b.name);
        let root_uuid = derive_entity_uuid(&project, "sheet", "root");
        let text = crate::schematic::build_sheet_schematic(
            &b,
            &project,
            &layout,
            &crate::schematic::SheetRender {
                name: None,
                uuid: root_uuid,
                project_name: &b.name,
                symbol_path: Some(format!("/{root_uuid}")),
                members: None,
                power_drivers: None,
                root_furniture: None,
            },
            &mut crate::schematic::PowerRefAllocator::default(),
            &mut Vec::new(),
        )
        .to_string_pretty();
        assert!(
            text.contains("\n\t(global_label\n\t\t\"SIG\""),
            "global label present:\n{text}"
        );
        assert!(!text.contains("\n\t(label\n"), "no sheet-local name");
    }

    /// A cross-sheet **signal** net with a root endpoint must be
    /// labelled on the root too. Regression guard: the root used to
    /// get no label (hierarchical labels were emitted for sub-sheets
    /// only), leaving the root pin and the sub-sheet's sheet pin
    /// `pin_not_connected`.
    #[test]
    fn root_cross_signal_nets_get_root_labels() {
        use synth_diagnostics::Span;
        use synth_ir::{Net, NetEndpoint, NetId, PinId};

        let mut r0 = component(0, None);
        r0.refdes = "R0".to_string();
        let mut r1 = component(1, Some("A"));
        r1.refdes = "R1".to_string();
        let b = board(
            vec![r0, r1],
            vec![Net {
                id: NetId(0),
                name: "SIG".to_string(),
                auto_named: false,
                endpoints: vec![
                    NetEndpoint {
                        component: ComponentId(0),
                        pin: PinId(0),
                        source_span: Span::new(0, 0),
                    },
                    NetEndpoint {
                        component: ComponentId(1),
                        pin: PinId(0),
                        source_span: Span::new(0, 0),
                    },
                ],
                netclass: None,
                voltage: None,
            }],
        );
        // A root layout carrying the cross-sheet label for R0.
        let mut root = layout_at(&[(0, 40.0, 40.0)]);
        root.hierarchical_labels = vec![synth_layout::HierarchicalLabel {
            net: NetId(0),
            component: ComponentId(0),
            pin: PinId(0),
            label: "SIG".to_string(),
        }];
        let project = crate::uuid_v5::project_namespace(&b.name);
        let text = crate::schematic::build_sheet_schematic(
            &b,
            &project,
            &root,
            &crate::schematic::SheetRender {
                name: None,
                uuid: derive_entity_uuid(&project, "sheet", "root"),
                project_name: &b.name,
                symbol_path: None,
                members: None,
                power_drivers: None,
                root_furniture: None,
            },
            &mut crate::schematic::PowerRefAllocator::default(),
            &mut Vec::new(),
        )
        .to_string_pretty();
        assert!(
            text.contains("(global_label"),
            "root cross-sheet endpoint must carry a global label:\n{text}"
        );
        assert!(text.contains("\"SIG\""));
        assert_eq!(
            text.matches("hierarchical_label").count(),
            0,
            "root has no parent sheet pin, so it names the net directly"
        );
    }
}
